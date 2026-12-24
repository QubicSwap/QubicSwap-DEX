//! Native transaction review, password prompts and readonly recovery seed display. AppKit controls
//! and temporary NSString values are outside Rust's guaranteed zeroization boundary.

use crate::{secure_memory::ProtectedBytes, transaction, wallet::SigningTimeout};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use tauri::Window;
use tokio::sync::{oneshot, watch};
use zeroize::Zeroizing;

mod liquidity;
mod offer;
#[cfg(any(target_os = "windows", target_os = "linux", test))]
mod presentation;
mod swap;
#[cfg(any(target_os = "windows", target_os = "linux"))]
mod transaction_cards;

pub const AVAILABLE: bool = cfg!(target_os = "macos");
static INTERACTION: AtomicBool = AtomicBool::new(false);

pub struct Guard(());

impl Drop for Guard {
    fn drop(&mut self) {
        INTERACTION.store(false, Ordering::Release);
    }
}

/// The host must not transfer focus away from an active native operation.
pub fn is_interacting() -> bool {
    INTERACTION.load(Ordering::Acquire)
}

/// Hold this across the whole operation, including native prompts and persistence.
pub fn interaction() -> Result<Guard, String> {
    INTERACTION
        .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
        .map(|_| Guard(()))
        .map_err(|_| "Another wallet operation is in progress".into())
}

const SIGNING_TIMEOUTS: [SigningTimeout; 6] = [
    SigningTimeout::EachTransaction,
    SigningTimeout::TwoMinutes,
    SigningTimeout::FiveMinutes,
    SigningTimeout::ThirtyMinutes,
    SigningTimeout::TwentyFourHours,
    SigningTimeout::NoInactivityLock,
];

static NEXT_PROMPT: AtomicUsize = AtomicUsize::new(1);
static TRANSACTION_PROMPT: AtomicUsize = AtomicUsize::new(0);

pub fn transaction_prompt() -> usize {
    TRANSACTION_PROMPT.load(Ordering::Acquire)
}

/// Called on the UI thread before changing the views restored by this prompt.
pub fn dismiss_transaction_prompt(id: usize) {
    if id == 0 {
        return;
    }
    #[cfg(target_os = "macos")]
    unsafe {
        macos::qs_cancel_transaction_dialog(id);
    }
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    transaction_cards::cancel(id);
}

struct Prompt<'a> {
    id: usize,
    authority: &'a watch::Receiver<()>,
}

impl Drop for Prompt<'_> {
    fn drop(&mut self) {
        TRANSACTION_PROMPT.store(0, Ordering::Release);
    }
}

impl<'a> Prompt<'a> {
    fn new(authority: &'a watch::Receiver<()>) -> Self {
        let id = NEXT_PROMPT.fetch_add(1, Ordering::Relaxed);
        TRANSACTION_PROMPT.store(id, Ordering::Release);
        Self { id, authority }
    }

    async fn wait<T>(
        &self,
        mut result: oneshot::Receiver<Result<T, String>>,
        dismiss: impl FnOnce(usize) -> Result<(), String>,
    ) -> Result<T, String> {
        let mut authority = self.authority.clone();
        let closed = || "Native security dialog closed unexpectedly".to_string();
        tokio::select! {
            response = &mut result => response.map_err(|_| closed())?,
            _ = authority.changed() => {
                dismiss(self.id)?;
                result.await.map_err(|_| closed())?
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use super::*;
    use block2::RcBlock;
    use objc2_foundation::NSOperationQueue;
    use std::cell::Cell;
    use std::ffi::{c_char, c_int, c_void, CString};
    use tauri::Manager;

    pub enum PasswordEntry {
        Recovery(Zeroizing<String>),
        Transaction(Zeroizing<String>, SigningTimeout),
    }

    pub enum DialogResult {
        Accepted(Option<PasswordEntry>),
        Cancelled,
    }

    struct PasswordOutput {
        transaction: bool,
        entry: Option<Result<PasswordEntry, String>>,
    }

    // Native modal loops must start outside Tauri's event callback so quitting can reenter it.
    fn queue_dialog(task: impl FnOnce() + Send + 'static) {
        let task = Cell::new(Some(task));
        let block = RcBlock::new(move || task.take().expect("Native dialog started twice")());
        // The main queue copies this Send capture and invokes it once on the UI thread.
        unsafe { NSOperationQueue::mainQueue().addOperationWithBlock(&block) };
    }

    extern "C" {
        fn qs_security_dialog(
            parent: *mut c_void,
            background: *mut c_void,
            public_json: *const c_char,
            callback: extern "C" fn(*mut c_void, *const u8, usize, c_int),
            context: *mut c_void,
        ) -> c_int;
        fn qs_seed_dialog(
            parent: *mut c_void,
            initial_seed: *const u8,
            initial_len: usize,
            public_context: *const c_char,
        ) -> c_int;
        pub fn qs_cancel_seed_dialog();
        pub fn qs_cancel_security_dialog();
        pub fn qs_cancel_transaction_dialog(prompt: usize);
        pub fn qs_update_transaction_listing(prompt: usize, listing: c_int);
    }

    extern "C" fn receive_password(
        context: *mut c_void,
        bytes: *const u8,
        length: usize,
        choice: c_int,
    ) {
        // The native buffer lives until this callback returns and is then wiped.
        let output = unsafe { &mut *(context as *mut PasswordOutput) };
        let bytes = unsafe { std::slice::from_raw_parts(bytes, length) };
        output.entry = Some((|| {
            let value = std::str::from_utf8(bytes)
                .map_err(|_| "Native password entry returned invalid text")?;
            if output.transaction {
                let timeout = SIGNING_TIMEOUTS
                    .get(choice as usize)
                    .ok_or("Native password entry returned an invalid signing timeout")?;
                Ok(PasswordEntry::Transaction(
                    Zeroizing::new(value.to_owned()),
                    *timeout,
                ))
            } else if choice == -1 {
                Ok(PasswordEntry::Recovery(Zeroizing::new(value.to_owned())))
            } else {
                Err("Unexpected signing timeout in recovery password entry".into())
            }
        })());
    }

    pub async fn dialog(
        window: &Window,
        mut public: serde_json::Value,
        prompt: Option<Prompt<'_>>,
        check: impl FnOnce() -> Result<(), String> + Send + 'static,
    ) -> Result<DialogResult, String> {
        let transaction = prompt.is_some();
        if let Some(prompt) = &prompt {
            public["promptId"] = serde_json::json!(prompt.id);
        }
        let background = if transaction {
            let exchange = window
                .app_handle()
                .get_webview("main")
                .ok_or("Exchange view is unavailable")?;
            let (sender, receiver) = oneshot::channel();
            exchange
                .with_webview(move |view| {
                    let _ = sender.send(view.inner() as usize);
                })
                .map_err(|error| error.to_string())?;
            receiver
                .await
                .map_err(|_| "Exchange view is unavailable".to_string())?
        } else {
            0
        };
        let json = CString::new(public.to_string()).map_err(|_| "Invalid native dialog text")?;
        let native_window = window.clone();
        let (sender, receiver) = oneshot::channel();
        queue_dialog(move || {
            let result = (|| {
                // A lock or dismissal can precede this queued opening.
                check()?;
                let parent = native_window
                    .ns_window()
                    .map_err(|error| error.to_string())?;
                let mut password = PasswordOutput {
                    transaction,
                    entry: None,
                };
                let status = unsafe {
                    qs_security_dialog(
                        parent,
                        background as *mut c_void,
                        json.as_ptr(),
                        receive_password,
                        &mut password as *mut _ as *mut c_void,
                    )
                };
                match status {
                    1 => password.entry.transpose().map(DialogResult::Accepted),
                    0 => Ok(DialogResult::Cancelled),
                    _ => Err("Native security dialog failed".into()),
                }
            })();
            let _ = sender.send(result);
        });
        if let Some(prompt) = prompt {
            prompt
                .wait(receiver, |id| {
                    unsafe { qs_cancel_transaction_dialog(id) };
                    Ok(())
                })
                .await
        } else {
            receiver
                .await
                .map_err(|_| "Native security dialog closed unexpectedly".to_string())?
        }
    }

    pub async fn seed_dialog(
        window: &Window,
        mut seed: ProtectedBytes,
        account_name: &str,
        public_address: &str,
        check: impl FnOnce() -> Result<(), String> + Send + 'static,
    ) -> Result<(), String> {
        let public =
            serde_json::json!({"accountName": account_name, "publicAddress": public_address});
        let json = CString::new(public.to_string()).map_err(|_| "Invalid native seed context")?;
        let native_window = window.clone();
        let (sender, receiver) = oneshot::channel();
        queue_dialog(move || {
            let result = (|| {
                check()?;
                let parent = native_window
                    .ns_window()
                    .map_err(|error| error.to_string())?;
                let status = seed.with_read(|bytes| {
                    Ok(unsafe {
                        qs_seed_dialog(parent, bytes.as_ptr(), bytes.len(), json.as_ptr())
                    })
                })?;
                match status {
                    0 | 1 => Ok(()),
                    _ => Err("Native seed dialog failed".into()),
                }
            })();
            let _ = sender.send(result);
        });
        receiver
            .await
            .map_err(|_| "Native seed dialog closed unexpectedly".to_string())?
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn native_password_callback_rejects_invalid_utf8() {
            let mut output = PasswordOutput {
                transaction: false,
                entry: None,
            };
            let context = &mut output as *mut _ as *mut c_void;
            receive_password(context, [0xff].as_ptr(), 1, -1);
            assert!(matches!(output.entry, Some(Err(_))));
        }

        #[test]
        fn native_password_callback_checks_transaction_timeout_choice() {
            let mut output = PasswordOutput {
                transaction: true,
                entry: None,
            };
            let context = &mut output as *mut _ as *mut c_void;
            let password = b"synthetic-password";
            for (index, expected) in [
                SigningTimeout::EachTransaction,
                SigningTimeout::TwoMinutes,
                SigningTimeout::FiveMinutes,
                SigningTimeout::ThirtyMinutes,
                SigningTimeout::TwentyFourHours,
                SigningTimeout::NoInactivityLock,
            ]
            .into_iter()
            .enumerate()
            {
                receive_password(context, password.as_ptr(), password.len(), index as c_int);
                assert!(matches!(
                    output.entry.take(),
                    Some(Ok(PasswordEntry::Transaction(value, timeout)))
                        if value.as_bytes() == password && timeout == expected
                ));
            }
            for index in [-1, 6] {
                receive_password(context, password.as_ptr(), password.len(), index);
                assert!(matches!(output.entry.take(), Some(Err(_))));
            }
            output.transaction = false;
            receive_password(context, password.as_ptr(), password.len(), -1);
            assert!(matches!(
                output.entry.take(),
                Some(Ok(PasswordEntry::Recovery(value))) if value.as_bytes() == password
            ));
        }
    }
}

/// Dismiss native inputs when wallet authority or account selection changes.
pub fn cancel_dialogs() {
    #[cfg(target_os = "macos")]
    unsafe {
        macos::qs_cancel_seed_dialog();
        macos::qs_cancel_security_dialog();
    }
}

pub async fn show_seed(
    window: &Window,
    seed: ProtectedBytes,
    account_name: &str,
    public_address: &str,
    check: impl FnOnce() -> Result<(), String> + Send + 'static,
) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        macos::seed_dialog(window, seed, account_name, public_address, check).await
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (window, seed, account_name, public_address, check);
        Err("Native seed backup is only available on macOS".into())
    }
}

pub async fn transaction_password(
    window: &Window,
    context: &str,
    signing_timeout: SigningTimeout,
    authority: &watch::Receiver<()>,
    check: impl FnOnce() -> Result<(), String> + Send + 'static,
) -> Result<Option<(Zeroizing<String>, SigningTimeout)>, String> {
    let prompt = Prompt::new(authority);
    let choice = SIGNING_TIMEOUTS
        .iter()
        .position(|timeout| *timeout == signing_timeout)
        .expect("Every signing timeout has a native option");
    #[cfg(target_os = "macos")]
    {
        match macos::dialog(
            window,
            serde_json::json!({
                "title": "Unlock wallet",
                "context": context,
                "password": true,
                "transaction": true,
                "signingTimeoutIndex": choice,
            }),
            Some(prompt),
            check,
        )
        .await?
        {
            macos::DialogResult::Accepted(Some(macos::PasswordEntry::Transaction(
                password,
                timeout,
            ))) => Ok(Some((password, timeout))),
            macos::DialogResult::Accepted(_) => {
                Err("Native password entry returned no password".into())
            }
            macos::DialogResult::Cancelled => Ok(None),
        }
    }
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    {
        match transaction_cards::show(
            window,
            prompt,
            transaction_cards::Card::Password {
                profile: context.replace('\0', "�"),
                choice,
            },
            check,
        )
        .await?
        {
            transaction_cards::Answer::Password(password, choice) => {
                Ok(Some((password, SIGNING_TIMEOUTS[choice])))
            }
            transaction_cards::Answer::Cancelled => Ok(None),
            transaction_cards::Answer::Approved => {
                Err("Native password entry returned no password".into())
            }
        }
    }
}

pub async fn recovery_password(
    window: &Window,
    account_name: &str,
    public_address: &str,
    check: impl FnOnce() -> Result<(), String> + Send + 'static,
) -> Result<Option<Zeroizing<String>>, String> {
    #[cfg(target_os = "macos")]
    {
        match macos::dialog(
            window,
            serde_json::json!({
                "accountName": account_name,
                "publicAddress": public_address,
                "password": true,
                "recovery": true,
            }),
            None,
            check,
        )
        .await?
        {
            macos::DialogResult::Accepted(Some(macos::PasswordEntry::Recovery(password))) => {
                Ok(Some(password))
            }
            macos::DialogResult::Accepted(_) => {
                Err("Native password entry returned no password".into())
            }
            macos::DialogResult::Cancelled => Ok(None),
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (window, account_name, public_address, check);
        Err("Native seed backup is only available on macOS".into())
    }
}

const EXECUTION_FEE: u128 = 100_000;

#[derive(serde::Deserialize)]
#[serde(untagged, rename_all_fields = "camelCase")]
pub(crate) enum QswapPreview {
    Swap {
        quoted_amount: String,
        slippage_bps: u16,
        price_impact: Option<f64>,
        market: bool,
    },
    Add {
        used_qu: String,
        used_asset: String,
        estimated_lp: String,
        slippage_bps: u16,
    },
    Remove {
        expected_qu: String,
        expected_asset: String,
        slippage_bps: u16,
    },
}

fn grouped(number: u128) -> String {
    let digits = number.to_string();
    let mut output = String::new();
    for (index, digit) in digits.bytes().enumerate() {
        if index != 0 && (digits.len() - index) % 3 == 0 {
            output.push(',');
        }
        output.push(char::from(digit));
    }
    output
}

fn review_field<'a>(summary: &'a transaction::Summary, label: &str) -> Result<&'a str, String> {
    summary
        .fields
        .iter()
        .find(|field| field.label == label)
        .map(|field| field.value.as_str())
        .ok_or_else(|| format!("Missing transaction review term: {label}"))
}

fn review_number(summary: &transaction::Summary, label: &str) -> Result<u128, String> {
    review_field(summary, label)?
        .parse::<u64>()
        .map(u128::from)
        .map_err(|_| format!("Invalid transaction review amount: {label}"))
}

#[derive(serde::Serialize)]
struct OrderIssuer {
    label: String,
    hint: String,
    url: String,
}

/// The indexer's answer for a QX order card. The values cross to AppKit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Listing {
    Listed = 1,
    Delisted = 2,
    Unknown = 3,
}

impl From<Option<bool>> for Listing {
    fn from(delisted: Option<bool>) -> Self {
        match delisted {
            Some(false) => Self::Listed,
            Some(true) => Self::Delisted,
            None => Self::Unknown,
        }
    }
}

fn order_issuer(summary: &transaction::Summary) -> Result<Option<OrderIssuer>, String> {
    use transaction::Kind::*;
    if !matches!(
        summary.kind,
        PlaceAskOrder | PlaceBidOrder | CancelAskOrder | CancelBidOrder
    ) {
        return Ok(None);
    }

    // The decoder derives the 60-letter identity from the order's public key.
    let issuer = review_field(summary, "Asset issuer")?;
    Ok(Some(OrderIssuer {
        label: format!("{}...{}", &issuer[..5], &issuer[55..]),
        hint: format!("View issuer {issuer} on Qubic Explorer"),
        url: format!("https://explorer.qubic.org/network/address/{issuer}"),
    }))
}

pub async fn approve(
    window: &Window,
    summary: &transaction::Summary,
    qswap_preview: Option<&QswapPreview>,
    authority: &watch::Receiver<()>,
    check: impl FnOnce() -> Result<(), String> + Send + 'static,
) -> Result<bool, String> {
    let prompt = Prompt::new(authority);
    let prompt_id = prompt.id;
    let issuer = order_issuer(summary)?;
    // A QX order card opens first. Rust then asks the indexer; only a confirmed answer enables approval.
    let lookup = match issuer {
        Some(_) => Some((
            review_field(summary, "Asset")?,
            review_field(summary, "Asset issuer")?,
        )),
        None => None,
    };
    let (opened, card_open) = oneshot::channel();
    let check = move || {
        check()?;
        let _ = opened.send(());
        Ok(())
    };
    let answered = AtomicBool::new(lookup.is_none());
    let listing = async {
        if let Some((symbol, issuer)) = lookup {
            if card_open.await.is_ok() {
                let listing = Listing::from(crate::chain_review::delisted(symbol, issuer).await);
                answered.store(listing != Listing::Unknown, Ordering::Release);
                #[cfg(target_os = "macos")]
                unsafe {
                    macos::qs_update_transaction_listing(prompt_id, listing as std::ffi::c_int);
                }
                #[cfg(any(target_os = "windows", target_os = "linux"))]
                {
                    use tauri::Manager;
                    let _ = window
                        .app_handle()
                        .run_on_main_thread(move || transaction_cards::update(prompt_id, listing));
                }
            }
        }
        std::future::pending::<std::convert::Infallible>().await
    };
    let review = async {
        let approved: Result<bool, String> = {
            #[cfg(target_os = "macos")]
            {
                use transaction::Kind::*;
                let swap = match summary.kind {
                    SwapExactQuForAssets | SwapQuForExactAssets | SwapExactAssetsForQu
                    | SwapAssetsForExactQu => Some(swap::review(summary, qswap_preview)?),
                    _ => None,
                };
                match macos::dialog(
                    window,
                    serde_json::json!({
                        "title": "Transaction Confirmation",
                        "context": "Review and confirm your transaction",
                        "kind": summary.kind,
                        "contractIndex": summary.contract_index,
                        "transaction": true,
                        "password": false,
                        "fields": summary.fields,
                        "offer": offer::review(summary)?,
                        "swap": swap,
                        "liquidity": if matches!(summary.kind, AddLiquidity | RemoveLiquidity) {
                            Some(liquidity::review(summary, qswap_preview)?)
                        } else { None },
                        "issuer": issuer,
                    }),
                    Some(prompt),
                    check,
                )
                .await
                {
                    Ok(macos::DialogResult::Accepted(None)) => Ok(true),
                    Ok(macos::DialogResult::Accepted(Some(_))) => {
                        Err("Unexpected password in transaction review".into())
                    }
                    Ok(macos::DialogResult::Cancelled) => Ok(false),
                    Err(error) => Err(error),
                }
            }
            #[cfg(any(target_os = "windows", target_os = "linux"))]
            {
                let card = transaction_cards::Card::Review(presentation::Review::from_summary(
                    summary,
                    qswap_preview,
                )?);
                match transaction_cards::show(window, prompt, card, check).await? {
                    transaction_cards::Answer::Approved => Ok(true),
                    transaction_cards::Answer::Cancelled => Ok(false),
                    transaction_cards::Answer::Password(..) => {
                        Err("Unexpected password in transaction review".into())
                    }
                }
            }
        };
        approved
    };
    // Closing the card drops the lookup and its request.
    let approved = tokio::select! {
        approved = review => approved?,
        never = listing => match never {},
    };
    // The card enables approval only after the answer; hold Rust to the same rule.
    if approved && !answered.load(Ordering::Acquire) {
        return Err("Asset delisting status is not confirmed".into());
    }
    Ok(approved)
}

pub async fn confirm_account_removal(
    window: &Window,
    wallet_name: &str,
    file_name: &str,
    file_path: &Path,
    account: &crate::wallet_crypto::Account,
    check: impl FnOnce() -> Result<(), String> + Send + 'static,
) -> Result<bool, String> {
    #[cfg(target_os = "macos")]
    {
        let removed = if account.watch_only {
            "watch-only account"
        } else {
            "account and its recovery seed"
        };
        let recovery = if account.watch_only {
            "Watch-only entries contain no recovery seed."
        } else {
            "Keep its recovery seed or an older backup if you may need access again."
        };
        let warning = format!("Removes the {removed} from the encrypted wallet file. Other accounts and the wallet password stay unchanged. Existing backups still contain this account. {recovery} Its on-chain address and funds are unchanged.");
        match macos::dialog(
            window,
            serde_json::json!({
                "title": "Remove account?",
                "context": "Review the account and backup consequences",
                "kind": "Remove account",
                "password": false,
                "profileFilePath": file_path.to_str(),
                "fields": [
                    {"label": "Wallet", "value": wallet_name},
                    {"label": "Encrypted file", "value": file_name},
                    {"label": "Account", "value": account.name},
                    {"label": "Identity", "value": account.identity},
                    {"label": "What happens", "value": warning},
                ],
            }),
            None,
            check,
        )
        .await?
        {
            macos::DialogResult::Accepted(None) => Ok(true),
            macos::DialogResult::Accepted(Some(_)) => {
                Err("Unexpected password in account removal".into())
            }
            macos::DialogResult::Cancelled => Ok(false),
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (window, wallet_name, file_name, file_path, account, check);
        Err("Native removal confirmation is only available on macOS".into())
    }
}

pub async fn confirm_wallet_removal(
    window: &Window,
    name: &str,
    file_name: &str,
    accounts: &[crate::storage::Account],
    delete_file: bool,
    check: impl FnOnce() -> Result<(), String> + Send + 'static,
) -> Result<bool, String> {
    #[cfg(target_os = "macos")]
    {
        let warning = if delete_file {
            "Removes this wallet and deletes the encrypted file below. To restore access, you need an up-to-date backup and its password or your Qubic seeds."
        } else {
            "Removes this wallet from QubicSwap. Any encrypted file stays in place."
        };
        let action = if delete_file {
            "Remove and delete file"
        } else {
            "Remove from QubicSwap"
        };
        let mut fields = vec![
            serde_json::json!({"label": "Wallet", "value": name}),
            serde_json::json!({"label": "Encrypted file", "value": file_name}),
            serde_json::json!({"label": "Accounts removed", "value": accounts.len().to_string()}),
            serde_json::json!({"label": "What happens", "value": warning}),
        ];
        fields.extend(accounts.iter().map(|a| {
            serde_json::json!({
                "label": a.name, "value": a.identity,
            })
        }));
        match macos::dialog(
            window,
            serde_json::json!({
                "title": "Remove wallet?",
                "context": "Review the encrypted file and accounts below",
                "kind": action,
                "password": false,
                "fields": fields,
            }),
            None,
            check,
        )
        .await?
        {
            macos::DialogResult::Accepted(None) => Ok(true),
            macos::DialogResult::Accepted(Some(_)) => {
                Err("Unexpected password in wallet removal".into())
            }
            macos::DialogResult::Cancelled => Ok(false),
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (window, name, file_name, accounts, delete_file, check);
        Err("Native removal confirmation is only available on macOS".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interaction_excludes_another_operation_until_drop() {
        let guard = interaction().unwrap();
        assert!(std::thread::spawn(interaction).join().unwrap().is_err());
        drop(guard);
        assert!(interaction().is_ok());
    }
}
