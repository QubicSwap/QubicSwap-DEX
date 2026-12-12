//! Wallet session, signing authority and ordered state transitions.

mod commands;
mod files;
pub use commands::*;

use crate::wallet_host::{hide, show};
use crate::{
    escrow, input, keys,
    lifecycle::LockEvent,
    native_ui,
    secure_memory::ProtectedBytes,
    storage::{self, Account, WalletData, WalletInfo},
    transaction::{self, Summary},
    wallet_crypto::{self, Unlocked},
    wallet_file,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use rand::{rngs::OsRng, RngCore};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, Manager, State, Webview};
#[cfg(not(target_os = "macos"))]
use tauri_plugin_opener::OpenerExt;
use tokio::sync::oneshot;
use zeroize::Zeroizing;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    native_ui: bool,
    configured: bool,
    connected: bool,
    wallets: Vec<WalletStatus>,
    accounts: Vec<Account>,
    active_identity: Option<String>,
    active_wallet_id: Option<String>,
    signer_unlocked: bool,
    unlocked_wallet_ids: Vec<String>,
    signing_timeout: SigningTimeout,
}
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct WalletStatus {
    #[serde(flatten)]
    info: WalletInfo,
    file_error: Option<String>,
    file_missing: bool,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WalletImportResult {
    status: Status,
    upgraded_legacy: bool,
}
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Screen {
    page: String,
    request: Option<Summary>,
    status: Status,
}
struct PendingImport {
    token: String,
    bytes: Vec<u8>,
    format: wallet_crypto::ImportFormat,
}
struct Pending {
    bytes: Vec<u8>,
    summary: Summary,
    escrow: Option<escrow::Snapshot>,
    tick_offset: Option<u32>,
    active: (Option<String>, Option<String>),
    phase: PendingPhase,
    response: oneshot::Sender<Result<Option<String>, String>>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PendingPhase {
    UnlockForReview(u64),
    Review,
    Approved(u64),
}
fn needs_escrow_review(summary: &Summary) -> bool {
    summary.contract_index == Some(27) && matches!(summary.procedure, 2..=4)
}
impl Pending {
    fn approved_generation(&self) -> Result<u64, String> {
        match self.phase {
            PendingPhase::Approved(generation) => Ok(generation),
            PendingPhase::UnlockForReview(_) | PendingPhase::Review => {
                Err("Confirm the transaction before signing".into())
            }
        }
    }
    fn unlock_generation(&self) -> Result<u64, String> {
        match self.phase {
            PendingPhase::UnlockForReview(generation) | PendingPhase::Approved(generation) => {
                Ok(generation)
            }
            PendingPhase::Review => Err("Confirm the transaction before unlocking again".into()),
        }
    }
    fn review_ready(&self) -> bool {
        !needs_escrow_review(&self.summary) || self.escrow.is_some()
    }
    fn signing_bytes(&self, current_tick: u32) -> Result<Vec<u8>, String> {
        let mut bytes = self.bytes.clone();
        let target = match self.tick_offset {
            Some(offset) => {
                let target = current_tick
                    .checked_add(offset)
                    .ok_or("Transaction target tick overflow")?;
                bytes[72..76].copy_from_slice(&target.to_le_bytes());
                target
            }
            None => self.summary.tick,
        };
        transaction::check_tick(target, current_tick)?;
        Ok(bytes)
    }
}
const DEFAULT_SIGNER_IDLE: Duration = Duration::from_secs(120);
const SIGNER_IDLE_ERROR: &str = "Wallet locked after inactivity";

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SigningTimeout {
    EachTransaction,
    #[default]
    TwoMinutes,
    FiveMinutes,
    ThirtyMinutes,
    TwentyFourHours,
    NoInactivityLock,
}

enum UnlockTimeout {
    Profile(SigningTimeout),
    NativeTransaction(SigningTimeout),
}

impl SigningTimeout {
    fn duration(self) -> Option<Duration> {
        match self {
            Self::TwoMinutes => Some(DEFAULT_SIGNER_IDLE),
            Self::FiveMinutes => Some(Duration::from_secs(5 * 60)),
            Self::ThirtyMinutes => Some(Duration::from_secs(30 * 60)),
            Self::TwentyFourHours => Some(Duration::from_secs(24 * 60 * 60)),
            Self::EachTransaction | Self::NoInactivityLock => None,
        }
    }
}

/// One unlocked wallet: only ciphertext, public metadata and protected key shares survive operations.
struct SigningWallet {
    wallet: Unlocked,
    last_used: Instant,
    timeout: SigningTimeout,
}
impl SigningWallet {
    fn new(wallet: Unlocked, timeout: SigningTimeout) -> Self {
        Self {
            wallet,
            last_used: Instant::now(),
            timeout,
        }
    }
    fn is_live(&self, now: Instant) -> bool {
        self.timeout
            .duration()
            .is_none_or(|idle| now.duration_since(self.last_used) < idle)
    }
    fn signer(&mut self) -> Result<&mut Unlocked, String> {
        if !self.is_live(Instant::now()) {
            return Err(SIGNER_IDLE_ERROR.into());
        }
        Ok(&mut self.wallet)
    }
    fn used(&mut self) {
        self.last_used = Instant::now();
    }
}

/// Password derivation must not keep OS-lock handling waiting for the wallet mutex.
async fn password_work<T: Send + 'static>(
    operation: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(operation)
        .await
        .map_err(|_| "Wallet password operation failed")?
}

pub struct Wallet {
    directory: PathBuf,
    data: Option<WalletData>,
    profile_id: Option<String>,
    signing_timeout: SigningTimeout,
    unlocked: HashMap<String, SigningWallet>,
    signer_generation: u64,
    pending: Option<Pending>,
    pending_import: Option<PendingImport>,
    page: String,
}
pub enum WalletState {
    Ready(Mutex<Wallet>),
    Unavailable(String),
}
impl WalletState {
    pub fn initialize(directory: PathBuf) -> Self {
        match Wallet::load(directory) {
            Ok(wallet) => Self::Ready(Mutex::new(wallet)),
            Err(error) => Self::Unavailable(error),
        }
    }
    fn wallet(&self) -> Result<std::sync::MutexGuard<'_, Wallet>, String> {
        match self {
            Self::Ready(wallet) => Ok(wallet.lock().unwrap()),
            Self::Unavailable(error) => Err(error.clone()),
        }
    }
}
fn id() -> String {
    let mut bytes = [0; 16];
    OsRng.fill_bytes(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
fn authorized(label: &str, labels: &[&str]) -> Result<(), String> {
    if labels.contains(&label) {
        Ok(())
    } else {
        Err("This view cannot access the wallet command".into())
    }
}
fn wallet_only(window: &Webview) -> Result<(), String> {
    authorized(window.label(), &["wallet"])
}
fn ensure_name(value: &str) -> Result<(), String> {
    if value.trim().is_empty() {
        Err("Name is required".into())
    } else {
        Ok(())
    }
}
pub(crate) const NEW_PASSWORD_ERROR: &str =
    "Use a stronger profile password: several unrelated words or a long random password";

/// New wallets and password changes require a strong password; imports retain their original policy.
pub(crate) fn ensure_new_password(password: &str) -> Result<(), String> {
    if zxcvbn::zxcvbn(password, &[]).score() < zxcvbn::Score::Four {
        return Err(NEW_PASSWORD_ERROR.into());
    }
    Ok(())
}
impl Wallet {
    pub fn load(directory: PathBuf) -> Result<Self, String> {
        let data = WalletData::load(&directory)?;
        Ok(Self {
            directory,
            data,
            profile_id: None,
            signing_timeout: SigningTimeout::default(),
            unlocked: HashMap::new(),
            signer_generation: 0,
            pending: None,
            pending_import: None,
            page: "connect".into(),
        })
    }
    fn active_account(&self) -> Option<&Account> {
        let profile_id = self.profile_id.as_ref()?;
        let data = self.data.as_ref()?;
        if data.active_wallet_id.as_ref() != Some(profile_id) {
            return None;
        }
        data.accounts.iter().find(|account| {
            &account.wallet_id == profile_id
                && Some(&account.identity) == data.active_identity.as_ref()
        })
    }
    fn wallet_info(&self, wallet_id: &str) -> Result<&WalletInfo, String> {
        self.data
            .as_ref()
            .ok_or("Wallet not configured")?
            .wallets
            .iter()
            .find(|wallet| wallet.id == wallet_id)
            .ok_or_else(|| "Unknown profile".into())
    }
    fn status(&self) -> Status {
        let now = Instant::now();
        let visible = |wallet_id: &str| self.profile_id.as_deref().is_none_or(|id| id == wallet_id);
        let unlocked_wallet_ids: Vec<String> = self
            .profile_id
            .iter()
            .filter(|id| {
                self.unlocked
                    .get(*id)
                    .is_some_and(|signer| signer.is_live(now))
                    && self.check_wallet_file(id).is_ok()
            })
            .cloned()
            .collect();
        let active = self.active_account();
        Status {
            native_ui: native_ui::AVAILABLE,
            configured: self
                .data
                .as_ref()
                .is_some_and(|data| !data.wallets.is_empty()),
            connected: self.profile_id.is_some(),
            wallets: self
                .data
                .as_ref()
                .map(|p| {
                    p.wallets
                        .iter()
                        .filter(|info| visible(&info.id))
                        .map(|info| WalletStatus {
                            info: info.clone(),
                            file_error: self.check_wallet_file(&info.id).err(),
                            file_missing: self.wallet_file_missing(&info.id).unwrap_or(false),
                        })
                        .collect()
                })
                .unwrap_or_default(),
            accounts: self
                .data
                .as_ref()
                .map(|p| {
                    p.accounts
                        .iter()
                        .filter(|account| visible(&account.wallet_id))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default(),
            active_identity: active.map(|account| account.identity.clone()),
            active_wallet_id: self.profile_id.clone(),
            signer_unlocked: active.is_some_and(|account| !account.watch_only)
                && !unlocked_wallet_ids.is_empty(),
            unlocked_wallet_ids,
            signing_timeout: self.signing_timeout,
        }
    }
    fn screen(&self) -> Screen {
        Screen {
            page: if self.pending.as_ref().is_some_and(|pending| {
                !pending.review_ready()
                    || matches!(pending.phase, PendingPhase::UnlockForReview(_))
                    || (matches!(pending.phase, PendingPhase::Approved(_))
                        && !self.signer_is_live())
            }) {
                "unlock".into()
            } else if self.pending.is_some() {
                "approve".into()
            } else {
                self.page.clone()
            },
            request: self.pending.as_ref().map(|p| p.summary.clone()),
            status: self.status(),
        }
    }
    fn session(&self) -> Result<&str, String> {
        self.profile_id
            .as_deref()
            .ok_or_else(|| "Sign in to a profile first".into())
    }
    fn signed_out(&self) -> Result<(), String> {
        if self.profile_id.is_some() {
            return Err("Sign out of the current profile first".into());
        }
        Ok(())
    }
    fn active_profile(&self, wallet_id: &str) -> Result<(), String> {
        if self.session()? != wallet_id {
            return Err("This profile is outside the current session".into());
        }
        Ok(())
    }
    fn enter_profile(&mut self, wallet_id: &str, signing_timeout: SigningTimeout) {
        self.signer_generation += 1;
        self.pending_import = None;
        self.profile_id = Some(wallet_id.into());
        self.signing_timeout = signing_timeout;
    }
    /// Async completion cannot reinstall/renew signing authority invalidated by a later lock.
    fn check_signer_generation(&self, generation: u64) -> Result<(), String> {
        if self.signer_generation != generation {
            return Err("Wallet was locked while this operation was in progress; try again".into());
        }
        Ok(())
    }
    fn active_selection(&self) -> (Option<String>, Option<String>) {
        self.data
            .as_ref()
            .map(|p| (p.active_wallet_id.clone(), p.active_identity.clone()))
            .unwrap_or_default()
    }
    /// Seed screens apply to the same connected wallet and account selection.
    fn check_seed_context(
        &self,
        generation: u64,
        active: &(Option<String>, Option<String>),
    ) -> Result<(), String> {
        self.check_signer_generation(generation)?;
        self.session()?;
        if self.active_selection() != *active {
            return Err("Wallet selection changed while this operation was in progress".into());
        }
        Ok(())
    }
    /// Opening the host may yield; the request must still match the connected account afterward.
    fn check_sign_request(&self, summary: &transaction::Summary) -> Result<(), String> {
        self.session()?;
        if self.pending.is_some() {
            return Err("Another signing request is awaiting approval".into());
        }
        let account = self.active_account().ok_or("Select a wallet")?;
        if account.watch_only {
            return Err("Watch-only wallets cannot sign".into());
        }
        if account.identity != summary.source {
            return Err("Transaction source does not match the selected wallet".into());
        }
        self.check_wallet_file(&account.wallet_id)?;
        Ok(())
    }
    fn can_dismiss_transaction(&self, generation: u64) -> bool {
        self.signer_generation == generation && self.pending.is_none()
    }
    fn signer_is_live(&self) -> bool {
        self.active_account()
            .and_then(|account| self.unlocked.get(&account.wallet_id))
            .is_some_and(|signer| signer.is_live(Instant::now()))
    }
    /// Unlock completion applies only to the original session, selection and request.
    fn check_unlock_context(
        &self,
        generation: u64,
        active: &(Option<String>, Option<String>),
        request_id: Option<&str>,
    ) -> Result<(), String> {
        self.check_seed_context(generation, active)?;
        if let Some(request_id) = request_id {
            if !self.pending.as_ref().is_some_and(|p| {
                p.summary.id == request_id
                    && p.active == *active
                    && match p.phase {
                        PendingPhase::Review => true,
                        PendingPhase::UnlockForReview(expected)
                        | PendingPhase::Approved(expected) => expected == generation,
                    }
            }) {
                return Err("Signing request was cancelled".into());
            }
        }
        Ok(())
    }
    /// Public request context stays bound to the original account and working wallet file.
    fn request(&self, request_id: &str, generation: u64) -> Result<&Pending, String> {
        let pending = self
            .pending
            .as_ref()
            .filter(|p| p.summary.id == request_id)
            .ok_or("Signing request was cancelled")?;
        self.check_seed_context(generation, &pending.active)?;
        let account = self
            .active_account()
            .filter(|a| a.identity == pending.summary.source && !a.watch_only)
            .ok_or("Signing wallet changed")?;
        self.check_wallet_file(&account.wallet_id)?;
        Ok(pending)
    }
    /// Review stays open without keeping keys alive after its initial unlock.
    fn review(&self, request_id: &str, generation: u64) -> Result<&Pending, String> {
        let pending = self.request(request_id, generation)?;
        if matches!(pending.phase, PendingPhase::UnlockForReview(_)) {
            return Err("Unlock this wallet before reviewing".into());
        }
        if !pending.review_ready() {
            return Err("Canonical Escrow review is still loading".into());
        }
        Ok(pending)
    }
    /// Signing additionally requires a live signer for the reviewed account.
    fn approval(&self, request_id: &str, generation: u64) -> Result<&Pending, String> {
        let pending = self.review(request_id, generation)?;
        if !self.signer_is_live() {
            return Err("Unlock this wallet before approving".into());
        }
        Ok(pending)
    }
    /// Sign the approved bytes and apply the profile's lock policy before releasing the wallet.
    fn sign_approved(
        &mut self,
        request_id: &str,
        generation: u64,
        tick: u32,
    ) -> Result<Vec<u8>, String> {
        let pending = self.approval(request_id, generation)?;
        if pending.phase != PendingPhase::Approved(generation) {
            return Err("Confirm the transaction before signing".into());
        }
        let bytes = pending.signing_bytes(tick)?;
        let wallet_id = pending.active.0.clone().ok_or("Select a wallet")?;
        let source = pending.summary.source.clone();
        let signer = self
            .unlocked
            .get_mut(&wallet_id)
            .ok_or("Wallet is locked")?;
        let signed = signer.signer()?.sign(&source, &bytes)?;
        if signer.timeout == SigningTimeout::EachTransaction {
            self.unlocked.remove(&wallet_id);
        } else {
            signer.used();
        }
        Ok(signed)
    }
    /// Only this request's successful unlock can advance its signing generation.
    fn finish_request_unlock(
        &mut self,
        request_id: &str,
        generation: u64,
        active: &(Option<String>, Option<String>),
    ) -> Result<PendingPhase, String> {
        self.check_seed_context(generation + 1, active)?;
        let pending = self
            .pending
            .as_mut()
            .filter(|p| p.summary.id == request_id && p.active == *active)
            .ok_or("Signing request was cancelled")?;
        let phase = match pending.phase {
            PendingPhase::UnlockForReview(expected) if expected == generation => {
                PendingPhase::Review
            }
            PendingPhase::Approved(expected) if expected == generation => {
                PendingPhase::Approved(generation + 1)
            }
            _ => return Err("Signing request was cancelled".into()),
        };
        pending.phase = phase;
        self.request(request_id, generation + 1)?;
        if !self.signer_is_live() {
            return Err("Wallet locked before unlock completed".into());
        }
        Ok(phase)
    }
    fn save_data(&mut self, data: WalletData) -> Result<(), String> {
        data.save(&self.directory)?;
        self.data = Some(data);
        Ok(())
    }
    fn cancel(&mut self, reason: &str) {
        if let Some(p) = self.pending.take() {
            let _ = p.response.send(Err(reason.into()));
        }
    }
    fn reject(&mut self) {
        if let Some(p) = self.pending.take() {
            let _ = p.response.send(Ok(None));
        }
    }
    fn disconnect(&mut self) {
        self.lock_all("Wallet disconnected");
        self.profile_id = None;
        self.signing_timeout = SigningTimeout::default();
        self.page = "connect".into();
    }
    fn rename_profile(&mut self, wallet_id: &str, name: &str) -> Result<(), String> {
        self.active_profile(wallet_id)?;
        let name = name.trim();
        ensure_name(name)?;
        let mut data = self.data.clone().ok_or("Wallet not configured")?;
        let profile = data
            .wallets
            .iter_mut()
            .find(|profile| profile.id == wallet_id)
            .ok_or("Unknown profile")?;
        if profile.name == name {
            return Ok(());
        }
        profile.name = name.into();
        self.save_data(data)
    }
    fn select_account(&mut self, wallet_id: &str, identity: &str) -> Result<(), String> {
        self.active_profile(wallet_id)?;
        let mut data = self.data.clone().ok_or("Wallet not configured")?;
        if !data
            .accounts
            .iter()
            .any(|a| a.wallet_id == wallet_id && a.identity == identity)
        {
            return Err("Unknown wallet".into());
        }
        data.active_identity = Some(identity.into());
        data.active_wallet_id = Some(wallet_id.into());
        self.save_data(data)?;
        native_ui::cancel_dialogs();
        self.signer_generation += 1;
        self.cancel("Wallet changed");
        Ok(())
    }
    fn selected_wallet(&self, wallet_id: Option<String>) -> Result<String, String> {
        let active = self.session()?;
        let wallet_id = wallet_id.unwrap_or_else(|| active.into());
        self.active_profile(&wallet_id)?;
        Ok(wallet_id)
    }
    fn lock_wallet(&mut self, wallet_id: Option<String>) -> Result<(), String> {
        let wallet_id = self.selected_wallet(wallet_id)?;
        native_ui::cancel_dialogs();
        self.signer_generation += 1;
        self.cancel("Wallet locked");
        self.unlocked.remove(&wallet_id);
        self.pending_import = None;
        Ok(())
    }
    fn add_wallet(&mut self, name: String, unlocked: Unlocked) -> Result<(), String> {
        self.signed_out()?;
        ensure_name(&name)?;
        let wallet_id = id();
        let encrypted = unlocked.encode();
        let accounts = unlocked
            .accounts()
            .iter()
            .map(|s| Account {
                identity: s.identity.clone(),
                name: s.name.clone(),
                watch_only: s.watch_only,
                wallet_id: wallet_id.clone(),
            })
            .collect::<Vec<_>>();
        let mut p = self.data.clone().unwrap_or_default();
        let mut info = WalletInfo {
            id: wallet_id.clone(),
            name,
            format: "v3".into(),
            file_name: String::new(),
            file_hash: String::new(),
        };
        storage::create_wallet_file(&self.directory, &p.wallets, &mut info, &encrypted)?;
        p.wallet_data
            .insert(wallet_id.clone(), STANDARD.encode(encrypted));
        let path = storage::managed_wallet_path(&self.directory, &info)?;
        p.wallets.push(info);
        p.active_identity = accounts.first().map(|account| account.identity.clone());
        p.active_wallet_id = accounts.first().map(|account| account.wallet_id.clone());
        p.accounts.extend(accounts);
        self.save_data(p).map_err(|error| format!("Encrypted profile file saved at {} but app settings could not be confirmed. Reopen the app and import this file if the profile is missing. {error}", path.display()))?;
        self.enter_profile(&wallet_id, SigningTimeout::default());
        self.unlocked.insert(
            wallet_id,
            SigningWallet::new(unlocked, self.signing_timeout),
        );
        Ok(())
    }
    /// Save the authoritative encrypted file before its public cache and live signer.
    fn add_seed(
        &mut self,
        wallet_id: String,
        seed: ProtectedBytes,
        name: String,
    ) -> Result<(), String> {
        self.active_profile(&wallet_id)?;
        self.check_wallet_file(&wallet_id)?;
        let (encrypted, added) = self
            .unlocked
            .get_mut(&wallet_id)
            .ok_or("Unlock signing with the profile password first")?
            .signer()?
            .prepare_account(seed, name)?;
        let mut data = self.data.clone().ok_or("Wallet not configured")?;
        if data
            .accounts
            .iter()
            .any(|a| a.wallet_id == wallet_id && a.identity == added.identity)
        {
            return Err("Wallet already exists".into());
        }
        data.accounts.push(Account {
            identity: added.identity.clone(),
            name: added.name.clone(),
            watch_only: added.watch_only,
            wallet_id: wallet_id.clone(),
        });
        if data.active_identity.is_none() {
            data.active_identity = Some(added.identity.clone());
            data.active_wallet_id = Some(wallet_id.clone());
        }
        data.wallet_data
            .insert(wallet_id.clone(), STANDARD.encode(&encrypted));
        let info = data
            .wallets
            .iter_mut()
            .find(|wallet| wallet.id == wallet_id)
            .ok_or("Unknown profile")?;
        storage::replace_wallet_file(&self.directory, info, &encrypted)?;
        if let Err(error) = self.save_data(data) {
            self.invalidate_wallet(&wallet_id);
            return Err(format!("Wallet saved in the encrypted profile file, but app settings could not be updated. Unlock signing to reload the profile: {error}"));
        }
        let signer = self.unlocked.get_mut(&wallet_id).unwrap();
        signer.wallet.commit_account(encrypted, added);
        signer.used();
        Ok(())
    }
    /// Save the encrypted alias before publishing its public name, without renewing signing.
    fn rename_account(
        &mut self,
        wallet_id: &str,
        identity: &str,
        name: String,
    ) -> Result<(), String> {
        self.active_profile(wallet_id)?;
        ensure_name(&name)?;
        self.check_wallet_file(wallet_id)?;
        let mut data = self.data.clone().ok_or("Wallet not configured")?;
        let account = data
            .accounts
            .iter_mut()
            .find(|account| account.wallet_id == wallet_id && account.identity == identity)
            .ok_or("Unknown wallet")?;
        let (encrypted, renamed) = self
            .unlocked
            .get_mut(wallet_id)
            .ok_or("Unlock signing with the profile password first")?
            .signer()?
            .prepare_account_rename(identity, name.trim().into())?;
        account.name = renamed.name.clone();
        data.wallet_data
            .insert(wallet_id.into(), STANDARD.encode(&encrypted));
        let info = data
            .wallets
            .iter_mut()
            .find(|wallet| wallet.id == wallet_id)
            .ok_or("Unknown profile")?;
        let published_help =
            "Wallet renamed in the encrypted profile file. Unlock signing with the profile password to reload it";
        if let Err(error) = storage::replace_wallet_file(&self.directory, info, &encrypted) {
            if self
                .read_wallet_file(wallet_id)
                .is_ok_and(|bytes| bytes == encrypted)
            {
                self.invalidate_wallet(wallet_id);
                return Err(format!(
                    "{published_help}. Saving could not be completed: {error}"
                ));
            }
            return Err(error);
        }
        if let Err(error) = self.save_data(data) {
            self.invalidate_wallet(wallet_id);
            return Err(format!(
                "{published_help}. Wallet settings could not be updated: {error}"
            ));
        }
        self.unlocked
            .get_mut(wallet_id)
            .unwrap()
            .wallet
            .commit_account_rename(encrypted, renamed);
        Ok(())
    }
    /// Expiration destroys signing keys; it does not disconnect the wallet session.
    fn expire_signers(&mut self, now: Instant) -> bool {
        let cancels_request = self
            .pending
            .as_ref()
            .filter(|pending| {
                pending.tick_offset.is_none()
                    && !matches!(pending.phase, PendingPhase::UnlockForReview(_))
            })
            .and_then(|pending| {
                let data = self.data.as_ref()?;
                data.accounts.iter().find(|a| {
                    a.identity == pending.summary.source
                        && Some(&a.wallet_id) == data.active_wallet_id.as_ref()
                })
            })
            .and_then(|account| self.unlocked.get(&account.wallet_id))
            .is_some_and(|signer| !signer.is_live(now));
        let count = self.unlocked.len();
        self.unlocked.retain(|_, signer| signer.is_live(now));
        let expired = count != self.unlocked.len();
        if cancels_request {
            native_ui::cancel_dialogs();
            self.cancel(SIGNER_IDLE_ERROR);
        }
        expired
    }
    fn cancel_lock_operations(&mut self, reason: &str) {
        native_ui::cancel_dialogs();
        self.signer_generation += 1;
        self.cancel(reason);
    }
    fn lock_all(&mut self, reason: &str) {
        self.cancel_lock_operations(reason);
        self.unlocked.clear();
        self.pending_import = None;
    }
    fn apply_os_lock(&mut self, event: LockEvent) {
        match event {
            LockEvent::FullLock => self.lock_all("Wallet locked by the operating system"),
            #[cfg(target_os = "macos")]
            LockEvent::MacScreenLocked => {
                self.cancel_lock_operations("Screen locked");
                self.unlocked
                    .retain(|_, signer| signer.timeout == SigningTimeout::NoInactivityLock);
                self.pending_import = None;
            }
        }
    }
}
fn emit(app: &AppHandle, wallet: &Wallet) {
    let _ = app.emit("wallet-state-changed", wallet.status());
    if let Some(w) = app.get_webview("wallet") {
        let _ = w.emit("wallet-screen-changed", wallet.screen());
    }
}
/// A queued wallet view may expose only the same still-current transaction request.
pub(crate) fn check_transaction_presentation(
    app: &AppHandle,
    request_id: &str,
    generation: u64,
) -> Result<(), String> {
    app.state::<WalletState>()
        .wallet()?
        .request(request_id, generation)?;
    Ok(())
}
/// Publish dismissal only while no newer signing request owns the wallet view.
pub(crate) fn complete_transaction_dismissal(
    app: &AppHandle,
    generation: u64,
    dismiss: impl FnOnce() -> Result<(), String>,
) -> Result<bool, String> {
    let state = app.state::<WalletState>();
    let w = state.wallet()?;
    if !w.can_dismiss_transaction(generation) {
        return Ok(false);
    }
    dismiss()?;
    emit(app, &w);
    Ok(true)
}
/// Installs process-lifetime locking before wallet commands become available.
/// A startup failure disables the wallet; loss of an installed listener exits after erasing keys.
pub fn install_security(app: &AppHandle) -> Result<(), String> {
    let lock_app = app.clone();
    let failure_app = app.clone();
    crate::lifecycle::install(
        std::sync::Arc::new(move |event| lock_for_os_event(&lock_app, event)),
        std::sync::Arc::new(move |reason| {
            eprintln!("Wallet lifecycle monitoring failed: {reason}");
            lock_for_os_event(&failure_app, LockEvent::FullLock);
            failure_app.exit(1);
        }),
    )?;
    let timer_app = app.clone();
    std::thread::Builder::new()
        .name("wallet-idle-lock".into())
        .spawn(move || loop {
            std::thread::sleep(Duration::from_secs(1));
            let Some(state) = timer_app.try_state::<WalletState>() else {
                continue;
            };
            if let Ok(mut wallet) = state.wallet() {
                if wallet.expire_signers(Instant::now()) {
                    emit(&timer_app, &wallet);
                }
            };
        })
        .map_err(|error| format!("Could not start wallet idle lock: {error}"))?;
    Ok(())
}
fn lock_for_os_event(app: &AppHandle, event: LockEvent) {
    // No wallet exists during early setup; no signing secret can exist yet either.
    let Some(state) = app.try_state::<WalletState>() else {
        return;
    };
    if let Ok(mut wallet) = state.wallet() {
        wallet.apply_os_lock(event);
        emit(app, &wallet);
        if let Some(w) = app.get_webview("wallet") {
            let _ = w.emit("wallet-os-locked", ());
        }
    };
}
pub fn window_closed(app: &AppHandle, label: &str) {
    {
        let state = app.state::<WalletState>();
        if let Ok(mut w) = state.wallet() {
            if label == "main" {
                w.disconnect();
            } else if label == "wallet" {
                native_ui::cancel_dialogs();
                w.signer_generation += 1;
                w.pending_import = None;
                w.cancel("Wallet window closed");
            }
            emit(app, &w);
        };
    }
    if label == "main" {
        app.exit(0);
    }
}
#[cfg(test)]
mod tests;
