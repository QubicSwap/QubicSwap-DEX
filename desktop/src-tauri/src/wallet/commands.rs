//! Tauri command authorization and native wallet operation sequencing.

use super::*;
use crate::chain_review::{check_ipo, fresh_tick};
use crate::seed_phrase;

#[tauri::command]
pub fn wallet_status(window: Webview, state: State<WalletState>) -> Result<Status, String> {
    authorized(window.label(), &["main", "wallet"])?;
    Ok(state.wallet()?.status())
}
#[tauri::command]
pub fn wallet_screen(window: Webview, state: State<WalletState>) -> Result<Screen, String> {
    wallet_only(&window)?;
    Ok(state.wallet()?.screen())
}
#[tauri::command]
pub async fn wallet_open(
    window: Webview,
    app: AppHandle,
    state: State<'_, WalletState>,
    page: String,
) -> Result<(), String> {
    authorized(window.label(), &["main", "wallet"])?;
    if !["connect", "settings"].contains(&page.as_str()) {
        return Err("Unknown account page".into());
    }
    if let Ok(mut w) = state.wallet() {
        w.page = page;
        emit(&app, &w);
    }
    show(&app).await
}
#[tauri::command]
pub async fn wallet_close(
    window: Webview,
    app: AppHandle,
    state: State<'_, WalletState>,
    return_home: Option<bool>,
) -> Result<(), String> {
    wallet_only(&window)?;
    let prompt = if let Ok(mut w) = state.wallet() {
        let prompt = native_ui::transaction_prompt();
        w.signer_generation += 1;
        w.pending_import = None;
        w.cancel("Signing cancelled");
        emit(&app, &w);
        prompt
    } else {
        0
    };
    hide(&app, prompt).await?;
    if return_home == Some(true) {
        if let Some(exchange) = app.get_webview("main") {
            exchange
                .emit("wallet-return-home", ())
                .map_err(|error| error.to_string())?;
        }
    }
    Ok(())
}
#[tauri::command]
pub fn wallet_disconnect(
    window: Webview,
    app: AppHandle,
    state: State<WalletState>,
) -> Result<(), String> {
    authorized(window.label(), &["main", "wallet"])?;
    let mut w = state.wallet()?;
    w.disconnect();
    emit(&app, &w);
    drop(w);
    native_ui::cancel_dialogs();
    Ok(())
}
#[tauri::command]
pub async fn wallet_cancel_sign(
    window: Webview,
    app: AppHandle,
    state: State<'_, WalletState>,
) -> Result<(), String> {
    authorized(window.label(), &["main"])?;
    let mut w = state.wallet()?;
    w.signer_generation += 1;
    w.reject();
    emit(&app, &w);
    Ok(())
}
#[derive(Serialize, zeroize::ZeroizeOnDrop)]
pub struct SeedPreview {
    seed: String,
    #[zeroize(skip)]
    address: String,
}

fn protected_seed(seed: Zeroizing<String>) -> Result<ProtectedBytes, String> {
    if seed.len() != 55 || !seed.bytes().all(|letter| letter.is_ascii_lowercase()) {
        return Err("Seed must contain 55 lowercase letters".into());
    }
    ProtectedBytes::from_slice(seed.as_bytes())
}

fn resolve_seed(
    seed: Option<Zeroizing<String>>,
    seed_phrase: Option<Zeroizing<String>>,
) -> Result<ProtectedBytes, String> {
    match (seed, seed_phrase) {
        (Some(seed), None) => protected_seed(seed),
        (None, Some(phrase)) => seed_phrase::first_qubic_seed(&phrase),
        _ => Err("Provide either a Qubic seed or a 12- or 24-word seed phrase".into()),
    }
}

#[tauri::command]
pub fn wallet_generate_seed(window: Webview) -> Result<SeedPreview, String> {
    wallet_only(&window)?;
    keys::random_seed()?.with_read(|bytes| {
        let address = keys::identity(&keys::public_key(bytes)?);
        let seed = std::str::from_utf8(bytes)
            .map_err(|_| "Invalid generated seed")?
            .to_owned();
        Ok(SeedPreview { seed, address })
    })
}

#[tauri::command]
pub fn wallet_preview_seed(
    window: Webview,
    seed: Option<String>,
    seed_phrase: Option<String>,
) -> Result<String, String> {
    wallet_only(&window)?;
    resolve_seed(seed.map(Zeroizing::new), seed_phrase.map(Zeroizing::new))?
        .with_read(|bytes| Ok(keys::identity(&keys::public_key(bytes)?)))
}

#[derive(Serialize)]
pub struct PasswordStrength {
    score: u8,
    strong: bool,
    feedback: Option<String>,
}

impl PasswordStrength {
    pub(super) fn estimate(password: &str) -> Self {
        let estimate = zxcvbn::zxcvbn(password, &[]);
        let strong = estimate.score() >= zxcvbn::Score::Four;
        let feedback = estimate.feedback().and_then(|feedback| {
            feedback
                .warning()
                .map(|warning| warning.to_string())
                .or_else(|| feedback.suggestions().first().map(ToString::to_string))
        });
        Self {
            score: estimate.score() as u8,
            strong,
            feedback: feedback.or_else(|| (!strong).then(|| NEW_PASSWORD_ERROR.into())),
        }
    }
}

#[tauri::command]
pub async fn wallet_check_password_strength(
    window: Webview,
    password: String,
) -> Result<PasswordStrength, String> {
    wallet_only(&window)?;
    let password = Zeroizing::new(password);
    password_work(move || Ok(PasswordStrength::estimate(&password))).await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PickedImportFile {
    import_token: String,
    file_name: String,
    suggested_name: String,
    requires_consent: bool,
    consent_description: Option<&'static str>,
}

#[tauri::command]
pub async fn wallet_pick_import_file(
    window: Webview,
    state: State<'_, WalletState>,
) -> Result<Option<PickedImportFile>, String> {
    wallet_only(&window)?;
    let _interaction = native_ui::interaction()?;
    let generation = {
        let w = state.wallet()?;
        w.signed_out()?;
        w.signer_generation
    };
    let Some(file) = rfd::AsyncFileDialog::new()
        .set_parent(&window.window())
        .add_filter("Qubic wallet", &["qubic-wallet", "qubic-vault", "dat"])
        .add_filter("All files", &["*"])
        .pick_file()
        .await
    else {
        return Ok(None);
    };
    let bytes = input::read_wallet_file(file.path())?;
    let format = wallet_crypto::import_format(&bytes)?;
    let file_name = file.file_name();
    let suggested_name = file
        .path()
        .file_stem()
        .and_then(|name| name.to_str())
        .unwrap_or(&file_name)
        .to_owned();
    let token = id()?;
    let consent = format.conversion_prompt();
    let mut w = state.wallet()?;
    w.check_signer_generation(generation)?;
    w.pending_import = Some(PendingImport {
        token: token.clone(),
        bytes,
        format,
    });
    Ok(Some(PickedImportFile {
        import_token: token,
        file_name,
        suggested_name,
        requires_consent: consent.is_some(),
        consent_description: consent.map(|(_, description, _)| description),
    }))
}

#[tauri::command]
pub async fn wallet_create_wallet(
    window: Webview,
    app: AppHandle,
    state: State<'_, WalletState>,
    name: String,
    password: String,
    seed: Option<String>,
    seed_phrase: Option<String>,
    accept_weak_password: Option<bool>,
) -> Result<Status, String> {
    let (seed, seed_phrase) = (seed.map(Zeroizing::new), seed_phrase.map(Zeroizing::new));
    wallet_only(&window)?;
    let password = Zeroizing::new(password);
    let _interaction = native_ui::interaction()?;
    let generation = {
        let w = state.wallet()?;
        w.signed_out()?;
        w.signer_generation
    };
    ensure_name(&name)?;
    let seed = resolve_seed(seed, seed_phrase)?;
    let unlocked =
        password_work(move || create_profile(&password, seed, accept_weak_password)).await?;
    let mut w = state.wallet()?;
    w.check_signer_generation(generation)?;
    w.add_wallet(name, unlocked)?;
    emit(&app, &w);
    Ok(w.status())
}

#[tauri::command]
pub async fn wallet_import_wallet(
    window: Webview,
    app: AppHandle,
    state: State<'_, WalletState>,
    name: String,
    password: String,
    import_token: String,
) -> Result<WalletImportResult, String> {
    wallet_only(&window)?;
    let password = Zeroizing::new(password);
    let _interaction = native_ui::interaction()?;
    let (generation, bytes, format) = {
        let w = state.wallet()?;
        w.signed_out()?;
        ensure_name(&name)?;
        let pending = w
            .pending_import
            .as_ref()
            .filter(|pending| pending.token == import_token)
            .ok_or("Choose the backup file again")?;
        (w.signer_generation, pending.bytes.clone(), pending.format)
    };
    if let Some((title, description, confirm)) = format.conversion_prompt() {
        let decision = rfd::AsyncMessageDialog::new()
            .set_parent(&window.window())
            .set_title(title)
            .set_description(description)
            .set_buttons(rfd::MessageButtons::OkCancelCustom(
                confirm.into(),
                "Cancel".into(),
            ))
            .show()
            .await;
        if decision != rfd::MessageDialogResult::Ok
            && decision != rfd::MessageDialogResult::Custom(confirm.into())
        {
            return Err("Wallet import cancelled".into());
        }
        state.wallet()?.check_signer_generation(generation)?;
    }
    let unlocked = password_work(move || wallet_crypto::import(&bytes, &password)).await?;
    let mut w = state.wallet()?;
    w.check_signer_generation(generation)?;
    w.add_wallet(name, unlocked)?;
    w.pending_import = None;
    emit(&app, &w);
    Ok(WalletImportResult {
        status: w.status(),
        upgraded_legacy: format != wallet_crypto::ImportFormat::V3,
    })
}

#[tauri::command]
pub async fn wallet_connect(
    window: Webview,
    app: AppHandle,
    state: State<'_, WalletState>,
    wallet_id: String,
    password: String,
    signing_timeout: Option<SigningTimeout>,
) -> Result<Status, String> {
    wallet_only(&window)?;
    let password = Zeroizing::new(password);
    let _interaction = native_ui::interaction()?;
    let (generation, unlock) = {
        let mut w = state.wallet()?;
        w.signed_out()?;
        let unlock = w.begin_wallet_unlock(&wallet_id);
        emit(&app, &w);
        (w.signer_generation, unlock?)
    };
    let authenticated = password_work(move || unlock.unlock(&password)).await?;
    let mut w = state.wallet()?;
    w.check_signer_generation(generation)?;
    let result = w.finish_wallet_unlock(
        &wallet_id,
        authenticated,
        true,
        signing_timeout.map(UnlockTimeout::Profile),
    );
    emit(&app, &w);
    result?;
    Ok(w.status())
}

#[tauri::command]
pub fn wallet_lock(
    window: Webview,
    app: AppHandle,
    state: State<WalletState>,
    wallet_id: Option<String>,
) -> Result<Status, String> {
    wallet_only(&window)?;
    let mut w = state.wallet()?;
    w.lock_wallet(wallet_id)?;
    emit(&app, &w);
    let status = w.status();
    drop(w);
    native_ui::cancel_dialogs();
    Ok(status)
}
#[tauri::command]
pub async fn wallet_remove_wallet(
    window: Webview,
    app: AppHandle,
    state: State<'_, WalletState>,
    wallet_id: String,
    delete_file: bool,
    password: Option<String>,
) -> Result<Option<Status>, String> {
    wallet_only(&window)?;
    let password = password.map(Zeroizing::new);
    let _interaction = native_ui::interaction()?;
    let (generation, name, file_name, accounts, unlock) = {
        let w = state.wallet()?;
        w.signed_out()?;
        let wallet = w.wallet_info(&wallet_id)?;
        let unlock = if delete_file {
            Some(w.begin_profile_management(&wallet_id)?)
        } else {
            None
        };
        let accounts: Vec<_> = w
            .data
            .as_ref()
            .unwrap()
            .accounts
            .iter()
            .filter(|account| account.wallet_id == wallet_id)
            .cloned()
            .collect();
        (
            w.signer_generation,
            wallet.name.clone(),
            wallet.file_name.clone(),
            accounts,
            unlock,
        )
    };
    let expected_hash = if let Some(unlock) = unlock {
        let password = password.ok_or("Enter this wallet's password")?;
        Some(password_work(move || Ok(unlock.unlock(&password)?.into_hash())).await?)
    } else {
        None
    };
    state
        .wallet()?
        .check_profile_removal(generation, &wallet_id, expected_hash.as_deref())?;
    let expected_id = wallet_id.clone();
    let dialog_hash = expected_hash.clone();
    let check_app = app.clone();
    let confirmed = !native_ui::AVAILABLE
        || native_ui::confirm_wallet_removal(
            &window.window(),
            &name,
            &file_name,
            &accounts,
            delete_file,
            move || {
                check_app
                    .state::<WalletState>()
                    .wallet()?
                    .check_profile_removal(generation, &expected_id, dialog_hash.as_deref())
            },
        )
        .await?;
    if !confirmed {
        return Ok(None);
    }
    let mut w = state.wallet()?;
    let result = w.remove_wallet(generation, &wallet_id, expected_hash.as_deref());
    emit(&app, &w);
    result?;
    Ok(Some(w.status()))
}
#[tauri::command]
pub async fn wallet_show_wallet_file(
    window: Webview,
    app: AppHandle,
    state: State<'_, WalletState>,
    wallet_id: String,
) -> Result<(), String> {
    wallet_only(&window)?;
    let path = {
        let w = state.wallet()?;
        let signed_in = w.profile_id.is_some();
        if signed_in {
            w.active_profile(&wallet_id)?;
        }
        let path = storage::managed_wallet_path(&w.directory, w.wallet_info(&wallet_id)?)?;
        if !path
            .try_exists()
            .map_err(|error| format!("Could not locate encrypted file: {error}"))?
        {
            emit(&app, &w);
            return Err(if signed_in {
                "Wallet file is missing. Choose Restore from backup…".into()
            } else {
                "Wallet file is missing.".into()
            });
        }
        path
    };
    #[cfg(target_os = "macos")]
    {
        let shown = tauri::async_runtime::spawn_blocking(move || {
            std::process::Command::new("/usr/bin/open")
                .arg("-R")
                .arg(path)
                .output()
        })
        .await
        .map_err(|error| format!("Could not show encrypted file in Finder: {error}"))?
        .map_err(|error| format!("Could not show encrypted file in Finder: {error}"))?;
        if !shown.status.success() {
            return Err("Could not show encrypted file in Finder".into());
        }
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        app.opener()
            .reveal_item_in_dir(path)
            .map_err(|error| format!("Could not show encrypted file: {error}"))
    }
}
#[tauri::command]
pub async fn wallet_restore_wallet_file(
    window: Webview,
    app: AppHandle,
    state: State<'_, WalletState>,
    wallet_id: String,
) -> Result<Option<Status>, String> {
    wallet_only(&window)?;
    let _interaction = native_ui::interaction()?;
    let generation = {
        let w = state.wallet()?;
        w.check_restore_target(&wallet_id)?;
        w.signer_generation
    };
    let file = rfd::AsyncFileDialog::new()
        .set_parent(&window.window())
        .add_filter("Qubic wallet", &["qubic-wallet"])
        .pick_file()
        .await;
    let Some(file) = file else { return Ok(None) };
    let mut w = state.wallet()?;
    w.check_signer_generation(generation)?;
    w.restore_wallet_file(&wallet_id, file.path())?;
    emit(&app, &w);
    Ok(Some(w.status()))
}
#[tauri::command]
pub async fn wallet_unlock(
    window: Webview,
    app: AppHandle,
    state: State<'_, WalletState>,
    password: String,
    wallet_id: String,
    signing_timeout: Option<SigningTimeout>,
) -> Result<Status, String> {
    wallet_only(&window)?;
    let password = Zeroizing::new(password);
    let _interaction = native_ui::interaction()?;
    authenticate_for_management(&app, &state, &wallet_id, password, signing_timeout)
        .await
        .map(|(status, _)| status)
}

async fn authenticate_for_management(
    app: &AppHandle,
    state: &WalletState,
    wallet_id: &str,
    password: Zeroizing<String>,
    signing_timeout: Option<SigningTimeout>,
) -> Result<(Status, u64), String> {
    let (unlock, generation, active) = {
        let mut w = state.wallet()?;
        w.active_profile(wallet_id)?;
        let active = w.active_selection();
        w.check_settings_unlock(w.signer_generation, &active)?;
        let unlock = w.begin_wallet_unlock(wallet_id);
        emit(app, &w);
        (unlock?, w.signer_generation, active)
    };
    let authenticated = password_work(move || unlock.unlock(&password)).await?;
    let mut w = state.wallet()?;
    w.check_settings_unlock(generation, &active)?;
    let result = w.finish_wallet_unlock(
        wallet_id,
        authenticated,
        false,
        signing_timeout.map(UnlockTimeout::Profile),
    );
    emit(app, &w);
    result?;
    Ok((w.status(), w.signer_generation))
}

/// Authenticate only the request and phase that opened the native password card.
async fn unlock_for_signing(
    window: &Webview,
    app: &AppHandle,
    state: &WalletState,
    request_id: &str,
    generation: u64,
    phase: PendingPhase,
    authority: &watch::Receiver<()>,
) -> Result<bool, String> {
    let (wallet_id, active, context, unlock, timeout) = {
        let mut w = state.wallet()?;
        w.check_request_unlock(request_id, generation, phase)?;
        let wallet_id = w.session()?.to_owned();
        let context = w.wallet_info(&wallet_id)?.name.clone();
        let unlock = w.begin_wallet_unlock(&wallet_id);
        emit(app, &w);
        let unlock = unlock?;
        w.check_request_unlock(request_id, generation, phase)?;
        (
            wallet_id,
            w.active_selection(),
            context,
            unlock,
            w.signing_timeout,
        )
    };
    let check_app = app.clone();
    let check_request = request_id.to_owned();
    let entered = native_ui::transaction_password(
        &window.window(),
        &context,
        timeout,
        authority,
        move || {
            check_app
                .state::<WalletState>()
                .wallet()?
                .check_request_unlock(&check_request, generation, phase)
        },
    )
    .await?;
    let Some((password, timeout)) = entered else {
        return Ok(false);
    };
    state
        .wallet()?
        .check_request_unlock(request_id, generation, phase)?;
    let authenticated = password_work(move || unlock.unlock(&password)).await?;
    let mut w = state.wallet()?;
    w.check_request_unlock(request_id, generation, phase)?;
    let result = w.finish_wallet_unlock(
        &wallet_id,
        authenticated,
        false,
        Some(UnlockTimeout::NativeTransaction(timeout)),
    );
    emit(app, &w);
    result?;
    w.finish_request_unlock(request_id, generation, &active)?;
    Ok(true)
}
#[tauri::command]
pub async fn wallet_change_password(
    window: Webview,
    app: AppHandle,
    state: State<'_, WalletState>,
    wallet_id: String,
    old_password: String,
    new_password: String,
    accept_weak_password: Option<bool>,
) -> Result<Status, String> {
    wallet_only(&window)?;
    let old_password = Zeroizing::new(old_password);
    let new_password = Zeroizing::new(new_password);
    let _interaction = native_ui::interaction()?;
    let (generation, active, saved) = {
        let w = state.wallet()?;
        w.active_profile(&wallet_id)?;
        (
            w.signer_generation,
            w.active_selection(),
            w.saved_wallet_file(&wallet_id)?,
        )
    };
    let encrypted = password_work(move || {
        let mut authenticated = saved.unlock(&old_password)?;
        drop(old_password);
        encrypt_with_new_password(&mut authenticated, &new_password, accept_weak_password)
    })
    .await?;
    let mut w = state.wallet()?;
    let result = w.finish_password_change(generation, &active, &wallet_id, encrypted);
    emit(&app, &w);
    result?;
    Ok(w.status())
}

#[tauri::command]
pub fn wallet_rename_profile(
    window: Webview,
    app: AppHandle,
    state: State<WalletState>,
    wallet_id: String,
    name: String,
) -> Result<Status, String> {
    wallet_only(&window)?;
    let mut w = state.wallet()?;
    w.rename_profile(&wallet_id, &name)?;
    emit(&app, &w);
    Ok(w.status())
}

#[tauri::command]
pub fn wallet_select_account(
    window: Webview,
    app: AppHandle,
    state: State<WalletState>,
    wallet_id: String,
    identity: String,
) -> Result<Status, String> {
    authorized(window.label(), &["main", "wallet"])?;
    let mut w = state.wallet()?;
    w.select_account(&wallet_id, &identity)?;
    emit(&app, &w);
    let status = w.status();
    drop(w);
    native_ui::cancel_dialogs();
    Ok(status)
}
// Return the generation that authorized this edit.
async fn unlock_for_edit(
    app: &AppHandle,
    state: &WalletState,
    wallet_id: &str,
    password: Option<String>,
) -> Result<u64, String> {
    let password = password.map(Zeroizing::new);
    {
        let w = state.wallet()?;
        w.active_profile(wallet_id)?;
        if w.unlocked
            .get(wallet_id)
            .is_some_and(|signer| signer.is_live(Instant::now()))
            && w.check_wallet_file(wallet_id).is_ok()
        {
            return Ok(w.signer_generation);
        }
    }
    let password = password.ok_or("Wallet password is required")?;
    let (_, generation) =
        authenticate_for_management(app, state, wallet_id, password, None).await?;
    Ok(generation)
}

#[tauri::command]
pub async fn wallet_create_account(
    window: Webview,
    app: AppHandle,
    state: State<'_, WalletState>,
    wallet_id: String,
    name: String,
    seed: Option<String>,
    seed_phrase: Option<String>,
    password: Option<String>,
) -> Result<Status, String> {
    let (seed, seed_phrase) = (seed.map(Zeroizing::new), seed_phrase.map(Zeroizing::new));
    wallet_only(&window)?;
    let seed = resolve_seed(seed, seed_phrase)?;
    let _interaction = native_ui::interaction()?;
    ensure_name(&name)?;
    let generation = unlock_for_edit(&app, &state, &wallet_id, password).await?;
    let mut w = state.wallet()?;
    w.check_signer_generation(generation)?;
    let result = w.add_seed(wallet_id, seed, name);
    emit(&app, &w);
    result?;
    Ok(w.status())
}

#[tauri::command]
pub async fn wallet_rename_account(
    window: Webview,
    app: AppHandle,
    state: State<'_, WalletState>,
    wallet_id: String,
    identity: String,
    name: String,
    password: Option<String>,
) -> Result<Status, String> {
    wallet_only(&window)?;
    let _interaction = native_ui::interaction()?;
    ensure_name(&name)?;
    let generation = unlock_for_edit(&app, &state, &wallet_id, password).await?;
    let mut w = state.wallet()?;
    w.check_signer_generation(generation)?;
    let result = w.rename_account(&wallet_id, &identity, name);
    emit(&app, &w);
    result?;
    Ok(w.status())
}

#[tauri::command]
pub async fn wallet_remove_account(
    window: Webview,
    app: AppHandle,
    state: State<'_, WalletState>,
    wallet_id: String,
    identity: String,
    password: String,
) -> Result<Option<Status>, String> {
    wallet_only(&window)?;
    let password = Zeroizing::new(password);
    let _interaction = native_ui::interaction()?;
    let (generation, active, saved) = {
        let w = state.wallet()?;
        w.active_profile(&wallet_id)?;
        (
            w.signer_generation,
            w.active_selection(),
            w.saved_wallet_file(&wallet_id)?,
        )
    };
    let (encrypted, removed) = password_work(move || {
        let mut authenticated = saved.unlock(&password)?;
        drop(password);
        authenticated.prepare_account_removal(&identity)
    })
    .await?;
    let (wallet_name, file_name, file_path) = {
        let w = state.wallet()?;
        w.check_wallet_edit(generation, &active, &wallet_id)?;
        let wallet = w.wallet_info(&wallet_id)?;
        let path = storage::managed_wallet_path(&w.directory, wallet)?;
        (wallet.name.clone(), wallet.file_name.clone(), path)
    };
    let check_app = app.clone();
    let expected_active = active.clone();
    let expected_wallet_id = wallet_id.clone();
    let confirmed = !native_ui::AVAILABLE
        || native_ui::confirm_account_removal(
            &window.window(),
            &wallet_name,
            &file_name,
            &file_path,
            &removed,
            move || {
                check_app
                    .state::<WalletState>()
                    .wallet()?
                    .check_wallet_edit(generation, &expected_active, &expected_wallet_id)
            },
        )
        .await?;
    if !confirmed {
        return Ok(None);
    }
    let mut w = state.wallet()?;
    let result = w.finish_account_removal(generation, &active, &wallet_id, &removed, encrypted);
    emit(&app, &w);
    result?;
    Ok(Some(w.status()))
}

#[tauri::command]
pub async fn wallet_backup_seed(
    window: Webview,
    app: AppHandle,
    state: State<'_, WalletState>,
    wallet_id: String,
    identity: String,
) -> Result<(), String> {
    wallet_only(&window)?;
    if !native_ui::AVAILABLE {
        return Err("Native seed backup is only available on macOS".into());
    }
    let _interaction = native_ui::interaction()?;
    let (account, generation, active, saved) = {
        let w = state.wallet()?;
        w.active_profile(&wallet_id)?;
        let data = w.data.as_ref().ok_or("Wallet not configured")?;
        let account = data
            .accounts
            .iter()
            .find(|a| a.identity == identity && a.wallet_id == wallet_id && !a.watch_only)
            .ok_or("This account has no saved seed")?
            .clone();
        (
            account,
            w.signer_generation,
            w.active_selection(),
            w.saved_wallet_file(&wallet_id)?,
        )
    };
    let password_app = app.clone();
    let password_active = active.clone();
    let password_wallet_id = wallet_id.clone();
    let password = native_ui::recovery_password(
        &window.window(),
        &account.name,
        &account.identity,
        move || {
            password_app
                .state::<WalletState>()
                .wallet()?
                .check_wallet_edit(generation, &password_active, &password_wallet_id)
        },
    )
    .await?;
    let Some(password) = password else {
        return state
            .wallet()?
            .check_wallet_edit(generation, &active, &wallet_id);
    };
    let seed = password_work(move || {
        // Reauthentication never installs a signer or extends an existing unlock.
        let mut wallet = saved.unlock(&password)?;
        drop(password);
        wallet.seed(&identity)
    })
    .await?;
    {
        let w = state.wallet()?;
        w.check_seed_context(generation, &active)?;
        w.check_wallet_file(&wallet_id)?;
    }
    let seed_app = app.clone();
    let expected_active = active.clone();
    let expected_wallet_id = wallet_id.clone();
    native_ui::show_seed(
        &window.window(),
        seed,
        &account.name,
        &account.identity,
        move || {
            let state = seed_app.state::<WalletState>();
            let w = state.wallet()?;
            w.check_seed_context(generation, &expected_active)?;
            w.check_wallet_file(&expected_wallet_id)
        },
    )
    .await?;
    let w = state.wallet()?;
    w.check_seed_context(generation, &active)?;
    w.check_wallet_file(&wallet_id)?;
    Ok(())
}
#[tauri::command]
pub async fn wallet_save_backup_copy(
    window: Webview,
    state: State<'_, WalletState>,
    wallet_id: String,
    password: Option<String>,
) -> Result<bool, String> {
    wallet_only(&window)?;
    let password = password.map(Zeroizing::new);
    let _interaction = native_ui::interaction()?;
    let (generation, name, mut expected_hash, unlock) = {
        let w = state.wallet()?;
        let unlock = if w.profile_id.is_some() {
            w.active_profile(&wallet_id)?;
            w.check_wallet_file(&wallet_id)?;
            None
        } else {
            Some(w.begin_profile_management(&wallet_id)?)
        };
        let profile = w.wallet_info(&wallet_id)?;
        (
            w.signer_generation,
            profile.name.clone(),
            profile.file_hash.clone(),
            unlock,
        )
    };
    if let Some(unlock) = unlock {
        let password = password.ok_or("Enter this wallet's password")?;
        expected_hash = password_work(move || Ok(unlock.unlock(&password)?.into_hash())).await?;
    }
    {
        let w = state.wallet()?;
        w.check_signer_generation(generation)?;
        w.check_file_hash(&wallet_id, &expected_hash)?;
    }
    let file = rfd::AsyncFileDialog::new()
        .set_title("Save backup copy")
        .set_parent(&window.window())
        .set_file_name(format!("{name}.qubic-wallet"))
        .add_filter("Qubic wallet", &["qubic-wallet"])
        .save_file()
        .await;
    let Some(file) = file else { return Ok(false) };
    state
        .wallet()?
        .save_backup_copy(generation, &wallet_id, &expected_hash, file.path())?;
    Ok(true)
}
#[tauri::command]
pub async fn wallet_sign(
    window: Webview,
    app: AppHandle,
    state: State<'_, WalletState>,
    transaction: String,
    tick_offset: Option<u32>,
) -> Result<Option<String>, String> {
    authorized(window.label(), &["main"])?;
    let bytes = input::decode_transaction(&transaction)?;
    let summary = transaction::decode(&bytes, id()?)?;
    transaction::check_schedule(summary.tick, tick_offset)?;
    let request_id = summary.id.clone();
    let interaction = native_ui::interaction()?;
    let (sender, mut response) = oneshot::channel();
    let (prompt_authority, authority) = watch::channel(());
    let (generation, phase) = {
        let mut w = state.wallet()?;
        w.check_sign_request(&summary)?;
        let generation = w.signer_generation;
        let phase = if w.signer_is_live() {
            PendingPhase::Review
        } else {
            PendingPhase::UnlockForReview(generation)
        };
        w.pending = Some(Pending {
            bytes,
            summary,
            escrow: None,
            tick_offset,
            active: w.active_selection(),
            phase,
            response: sender,
            _prompt_authority: prompt_authority,
        });
        (generation, phase)
    };
    let outcome = async {
        let mut generation = generation;
        if phase != PendingPhase::Review {
            if !unlock_for_signing(
                &window,
                &app,
                &state,
                &request_id,
                generation,
                phase,
                &authority,
            )
            .await?
            {
                return Ok(None);
            }
            generation += 1;
        }
        prepare_request_review(&state, &request_id, generation).await?;
        let summary = state
            .wallet()?
            .review_for_confirmation(&request_id, generation)?
            .summary
            .clone();
        let review_app = app.clone();
        let review_id = request_id.clone();
        if !native_ui::approve(&window.window(), &summary, &authority, move || {
            review_app
                .state::<WalletState>()
                .wallet()?
                .review_for_confirmation(&review_id, generation)?;
            Ok(())
        })
        .await?
        {
            return Ok(None);
        }
        let needs_unlock = {
            let mut w = state.wallet()?;
            let result = w.confirm_review(&request_id, generation);
            emit(&app, &w);
            result?
        };
        if needs_unlock {
            if !unlock_for_signing(
                &window,
                &app,
                &state,
                &request_id,
                generation,
                PendingPhase::Approved(generation),
                &authority,
            )
            .await?
            {
                return Ok(None);
            }
            generation += 1;
        }
        check_signing_tick(&state, &request_id, generation)
            .await
            .map(|tick| Some((generation, tick)))
    }
    .await;
    let mut w = state.wallet()?;
    // Revocation may have settled this request while native input or a worker was active.
    let outcome = if w
        .pending
        .as_ref()
        .is_some_and(|p| p.summary.id == request_id)
    {
        let outcome = outcome.and_then(|approved| {
            approved
                .map(|(generation, tick)| {
                    w.sign_approved(&request_id, generation, tick)
                        .map(|bytes| STANDARD.encode(bytes))
                })
                .transpose()
        });
        w.pending.take();
        outcome
    } else {
        response
            .try_recv()
            .unwrap_or(Err("Signing request was cancelled".into()))
    };
    emit(&app, &w);
    drop(interaction);
    outcome
}

/// Resolve canonical Escrow terms before making this request available for review.
async fn prepare_request_review(
    state: &WalletState,
    request_id: &str,
    generation: u64,
) -> Result<(), String> {
    let escrow_request = {
        let w = state.wallet()?;
        let pending = w.request(request_id, generation)?;
        if pending.phase != PendingPhase::Review {
            return Err("Unlock this wallet before reviewing".into());
        }
        (needs_escrow_review(&pending.summary) && pending.escrow.is_none()).then(|| {
            (
                pending.summary.source.clone(),
                u64::from_le_bytes(pending.bytes[80..88].try_into().unwrap()),
                pending.summary.procedure,
                pending.summary.amount.parse::<u64>().unwrap(),
            )
        })
    };
    if let Some((source, index, procedure, amount)) = escrow_request {
        let snapshot = escrow::fetch(&source, index, procedure).await?;
        snapshot.check_amount(amount)?;
        let mut w = state.wallet()?;
        w.request(request_id, generation)?;
        let pending = w.pending.as_mut().unwrap();
        pending.summary.fields.extend(snapshot.fields());
        pending.escrow = Some(snapshot);
    }
    state.wallet()?.review(request_id, generation)?;
    Ok(())
}
/// Refresh live evidence after explicit confirmation.
async fn check_signing_tick(
    state: &WalletState,
    request_id: &str,
    generation: u64,
) -> Result<u32, String> {
    let (summary, escrow_review) = {
        let w = state.wallet()?;
        let pending = w.approval(request_id, generation)?;
        (pending.summary.clone(), pending.escrow.clone())
    };
    if let Some(review) = &escrow_review {
        let current =
            escrow::fetch(&summary.source, review.deal_index(), summary.procedure).await?;
        current.check_amount(summary.amount.parse().unwrap())?;
        if &current != review {
            return Err("Escrow deal terms changed; create a new transaction review".into());
        }
    }
    let (mut tick, epoch) = fresh_tick().await?;
    check_ipo(&summary, epoch).await?;
    if summary.kind == transaction::Kind::IpoBid {
        (tick, _) = fresh_tick().await?;
    }
    Ok(tick)
}
