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
        return Err("Unknown wallet page".into());
    }
    if let Ok(mut w) = state.wallet() {
        w.page = page;
        emit(&app, &w);
    }
    show(&app, false, None).await
}
#[tauri::command]
pub async fn wallet_close(
    window: Webview,
    app: AppHandle,
    state: State<'_, WalletState>,
    return_home: Option<bool>,
) -> Result<(), String> {
    wallet_only(&window)?;
    native_ui::cancel_dialogs();
    if let Ok(mut w) = state.wallet() {
        w.signer_generation += 1;
        w.pending_import = None;
        w.cancel("Signing cancelled");
        emit(&app, &w);
    }
    hide(&app).await?;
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
    Ok(())
}
#[tauri::command]
pub async fn wallet_cancel_sign(
    window: Webview,
    app: AppHandle,
    state: State<'_, WalletState>,
) -> Result<(), String> {
    authorized(window.label(), &["main"])?;
    let request_id = {
        let mut w = state.wallet()?;
        // Cancellation also invalidates a request still awaiting host presentation.
        w.signer_generation += 1;
        let Some(pending) = &w.pending else {
            return Ok(());
        };
        let request_id = pending.summary.id.clone();
        native_ui::cancel_dialogs();
        request_id
    };
    finish_signing_request(&app, &state, &request_id, Ok(None), None).await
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
pub fn wallet_preview_seed(window: Webview, seed: String) -> Result<String, String> {
    wallet_only(&window)?;
    protected_seed(Zeroizing::new(seed))?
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
    let token = id();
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
    let unlocked = password_work(move || {
        ensure_new_password(&password)?;
        wallet_crypto::new(&password, seed, "Wallet 1".into())
    })
    .await?;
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
            return Err("Profile import cancelled".into());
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
    Ok(w.status())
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
        let password = password.ok_or("Enter this profile's password")?;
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
            .map_err(|error| format!("Could not locate profile file: {error}"))?
        {
            emit(&app, &w);
            return Err(if signed_in {
                "Profile file is missing. Choose Restore from backup…".into()
            } else {
                "Profile file is missing.".into()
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
        .map_err(|error| format!("Could not show profile file in Finder: {error}"))?
        .map_err(|error| format!("Could not show profile file in Finder: {error}"))?;
        if !shown.status.success() {
            return Err("Could not show profile file in Finder".into());
        }
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        app.opener()
            .reveal_item_in_dir(path)
            .map_err(|error| format!("Could not show profile file: {error}"))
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
    let interaction = native_ui::interaction()?;
    let request = {
        let w = state.wallet()?;
        w.active_profile(&wallet_id)?;
        if let Some(pending) = &w.pending {
            let generation = pending.unlock_generation()?;
            w.request(&pending.summary.id, generation)?;
            if Some(&wallet_id) != pending.active.0.as_ref() || native_ui::AVAILABLE {
                return Err("Unlock signing for the selected wallet's profile".into());
            }
            Some((
                pending.summary.id.clone(),
                generation,
                pending.active.clone(),
            ))
        } else {
            None
        }
    };
    let (status, _) = unlock_wallet(
        &window,
        &app,
        &state,
        Some(password),
        Some(wallet_id),
        request.as_ref().map(|(id, _, _)| id.as_str()),
        false,
        signing_timeout,
    )
    .await?
    .ok_or("Operation cancelled")?;
    if let Some((request_id, generation, active)) = request {
        let completion = state
            .wallet()?
            .finish_request_unlock(&request_id, generation, &active);
        let phase = match completion {
            Ok(phase) => phase,
            Err(error) => {
                return finish_signing_request(
                    &app,
                    &state,
                    &request_id,
                    Err(error),
                    Some(interaction),
                )
                .await
                .map(|()| status);
            }
        };
        if phase == PendingPhase::Review {
            let result = prepare_request_review(&state, &request_id, generation + 1).await;
            if let Err(error) = result {
                return finish_signing_request(
                    &app,
                    &state,
                    &request_id,
                    Err(error),
                    Some(interaction),
                )
                .await
                .map(|()| status);
            }
            let w = state.wallet()?;
            emit(&app, &w);
        } else {
            sign_approved_request(&app, &state, &request_id, interaction).await?;
            return Ok(state.wallet()?.status());
        }
    }
    Ok(status)
}

/// Authenticate a wallet without holding the wallet lock during native input or derivation.
async fn unlock_wallet(
    window: &Webview,
    app: &AppHandle,
    state: &WalletState,
    provided: Option<Zeroizing<String>>,
    wallet_id: Option<String>,
    request_id: Option<&str>,
    transaction: bool,
    signing_timeout: Option<SigningTimeout>,
) -> Result<Option<(Status, u64)>, String> {
    let (wallet_id, generation, active, context, unlock, current_timeout) = {
        let mut w = state.wallet()?;
        let wallet_id = w.selected_wallet(wallet_id)?;
        let name = w.wallet_info(&wallet_id)?.name.clone();
        let unlock = w.begin_wallet_unlock(&wallet_id);
        emit(app, &w);
        let unlock = unlock?;
        let active = w.active_selection();
        w.check_unlock_context(w.signer_generation, &active, request_id)?;
        (
            wallet_id,
            w.signer_generation,
            active,
            name,
            unlock,
            w.signing_timeout,
        )
    };
    let (password, timeout) = if transaction {
        let check_app = app.clone();
        let check_active = active.clone();
        let check_request = request_id.map(str::to_owned);
        let entered = native_ui::transaction_password(
            &window.window(),
            &context,
            current_timeout,
            move || {
                check_app
                    .state::<WalletState>()
                    .wallet()?
                    .check_unlock_context(generation, &check_active, check_request.as_deref())
            },
        )
        .await?;
        let Some((password, timeout)) = entered else {
            return Ok(None);
        };
        (password, Some(UnlockTimeout::NativeTransaction(timeout)))
    } else {
        (
            provided.ok_or("Profile password is required")?,
            signing_timeout.map(UnlockTimeout::Profile),
        )
    };
    state
        .wallet()?
        .check_unlock_context(generation, &active, request_id)?;
    let authenticated = password_work(move || unlock.unlock(&password)).await?;
    let mut w = state.wallet()?;
    w.check_unlock_context(generation, &active, request_id)?;
    let result = w.finish_wallet_unlock(&wallet_id, authenticated, false, timeout);
    emit(app, &w);
    result?;
    Ok(Some((w.status(), w.signer_generation)))
}
#[tauri::command]
pub async fn wallet_change_password(
    window: Webview,
    app: AppHandle,
    state: State<'_, WalletState>,
    wallet_id: String,
    old_password: String,
    new_password: String,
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
        ensure_new_password(&new_password)?;
        let export = wallet_crypto::ExportKey::derive(&new_password)?;
        authenticated.export(export)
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
    Ok(w.status())
}
// Return the generation that authorized this edit.
async fn unlock_for_edit(
    window: &Webview,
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
    let (_, generation) = unlock_wallet(
        window,
        app,
        state,
        password,
        Some(wallet_id.into()),
        None,
        false,
        None,
    )
    .await?
    .ok_or("Operation cancelled")?;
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
    let generation = unlock_for_edit(&window, &app, &state, &wallet_id, password).await?;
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
    let generation = unlock_for_edit(&window, &app, &state, &wallet_id, password).await?;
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
            .ok_or("This wallet has no saved seed")?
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
        let password = password.ok_or("Enter this profile's password")?;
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
    let summary = transaction::decode(&bytes, id())?;
    transaction::check_schedule(summary.tick, tick_offset)?;
    let request_id = summary.id.clone();
    let interaction = if native_ui::AVAILABLE {
        Some(native_ui::interaction()?)
    } else {
        None
    };
    let (sender, receiver) = oneshot::channel();
    let (generation, active, needs_unlock) = {
        let mut w = state.wallet()?;
        w.check_sign_request(&summary)?;
        let generation = w.signer_generation;
        let active = w.active_selection();
        let needs_unlock = !w.signer_is_live();
        w.pending = Some(Pending {
            bytes,
            summary,
            escrow: None,
            tick_offset,
            active: active.clone(),
            phase: if needs_unlock {
                PendingPhase::UnlockForReview(generation)
            } else {
                PendingPhase::Review
            },
            response: sender,
        });
        (generation, active, needs_unlock)
    };
    let result = async {
        let mut review_generation = generation;
        if native_ui::AVAILABLE && needs_unlock {
            if unlock_wallet(
                &window,
                &app,
                &state,
                None,
                None,
                Some(&request_id),
                true,
                None,
            )
            .await?
            .is_none()
            {
                let mut w = state.wallet()?;
                if w.pending
                    .as_ref()
                    .is_some_and(|p| p.summary.id == request_id)
                {
                    w.reject();
                    emit(&app, &w);
                }
                return Ok(());
            }
            state
                .wallet()?
                .finish_request_unlock(&request_id, generation, &active)?;
            review_generation += 1;
        }
        if native_ui::AVAILABLE || !needs_unlock {
            prepare_request_review(&state, &request_id, review_generation).await?;
        }
        {
            let w = state.wallet()?;
            w.request(&request_id, review_generation)?;
            emit(&app, &w);
        }
        if !native_ui::AVAILABLE {
            show(&app, true, Some((request_id.clone(), review_generation))).await?;
        }
        if let Some(interaction) = interaction {
            approve_request(&window, &app, &state, &request_id, interaction).await?;
        }
        Ok::<(), String>(())
    }
    .await;
    if let Err(error) = result {
        let _ = finish_signing_request(&app, &state, &request_id, Err(error), None).await;
    }
    receiver.await.map_err(|_| "Signing cancelled")?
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
#[tauri::command]
pub async fn wallet_approve(
    window: Webview,
    app: AppHandle,
    state: State<'_, WalletState>,
    request_id: String,
) -> Result<(), String> {
    wallet_only(&window)?;
    let interaction = native_ui::interaction()?;
    approve_request(&window, &app, &state, &request_id, interaction).await
}

/// Native confirmation authorizes only the immutable request held by this process.
async fn approve_request(
    window: &Webview,
    app: &AppHandle,
    state: &WalletState,
    request_id: &str,
    interaction: native_ui::Guard,
) -> Result<(), String> {
    let (summary, generation, active) = {
        let w = state.wallet()?;
        let generation = w.signer_generation;
        let pending = w.review(request_id, generation)?;
        if pending.phase != PendingPhase::Review {
            return Err("Transaction was already confirmed".into());
        }
        (pending.summary.clone(), generation, pending.active.clone())
    };
    let review_app = app.clone();
    let review_id = request_id.to_owned();
    if native_ui::AVAILABLE
        && !native_ui::approve(&window.window(), &summary, move || {
            review_app
                .state::<WalletState>()
                .wallet()?
                .review(&review_id, generation)?;
            Ok(())
        })
        .await?
    {
        let mut w = state.wallet()?;
        if w.pending
            .as_ref()
            .is_some_and(|p| p.summary.id == request_id)
        {
            w.reject();
            emit(app, &w);
        }
        return Ok(());
    }
    let needs_unlock = {
        let mut w = state.wallet()?;
        w.review(request_id, generation)?;
        w.pending.as_mut().unwrap().phase = PendingPhase::Approved(generation);
        let needs_unlock = !w.signer_is_live();
        emit(app, &w);
        needs_unlock
    };
    if needs_unlock {
        if !native_ui::AVAILABLE {
            // The restricted wallet now asks for this approved request's password.
            return Ok(());
        }
        if unlock_wallet(window, app, state, None, None, Some(request_id), true, None)
            .await?
            .is_none()
        {
            let mut w = state.wallet()?;
            if w.pending
                .as_ref()
                .is_some_and(|p| p.summary.id == request_id)
            {
                w.reject();
                emit(app, &w);
            }
            return Ok(());
        }
        state
            .wallet()?
            .finish_request_unlock(request_id, generation, &active)?;
    }
    sign_approved_request(app, state, request_id, interaction).await
}

/// Refresh live evidence, choose a draft's tick and sign only after explicit confirmation.
async fn sign_approved_request(
    app: &AppHandle,
    state: &WalletState,
    request_id: &str,
    interaction: native_ui::Guard,
) -> Result<(), String> {
    let result = async {
        let (summary, escrow_review, generation) = {
            let w = state.wallet()?;
            let pending = w.pending.as_ref().ok_or("Signing request was cancelled")?;
            let generation = pending.approved_generation()?;
            let pending = w.approval(request_id, generation)?;
            (pending.summary.clone(), pending.escrow.clone(), generation)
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
        let signed = {
            let mut w = state.wallet()?;
            STANDARD.encode(w.sign_approved(request_id, generation, tick)?)
        };
        Ok(Some(signed))
    }
    .await;
    finish_signing_request(app, state, request_id, result, Some(interaction)).await
}
#[tauri::command]
pub async fn wallet_reject(
    window: Webview,
    app: AppHandle,
    state: State<'_, WalletState>,
    request_id: String,
) -> Result<(), String> {
    wallet_only(&window)?;
    {
        let mut w = state.wallet()?;
        if !w
            .pending
            .as_ref()
            .is_some_and(|p| p.summary.id == request_id)
        {
            return Err("Signing request no longer exists".into());
        }
        w.signer_generation += 1;
        native_ui::cancel_dialogs();
    }
    finish_signing_request(&app, &state, &request_id, Ok(None), None).await
}

/// Revoke this request before yielding, then dismiss its view before publishing completion.
async fn finish_signing_request(
    app: &AppHandle,
    state: &WalletState,
    request_id: &str,
    outcome: Result<Option<String>, String>,
    interaction: Option<native_ui::Guard>,
) -> Result<(), String> {
    let (response, generation) = {
        let mut w = state.wallet()?;
        if !w
            .pending
            .as_ref()
            .is_some_and(|p| p.summary.id == request_id)
        {
            return outcome.map(|_| ());
        }
        let pending = w.pending.take().unwrap();
        (pending.response, w.signer_generation)
    };
    let dismissal = if native_ui::AVAILABLE {
        complete_transaction_dismissal(app, generation, || Ok(()))
    } else {
        crate::wallet_host::dismiss_transaction(app, generation).await
    };
    let outcome = match (outcome, dismissal) {
        (Err(error), Err(dismissal)) => {
            Err(format!("{error}. Could not close the wallet: {dismissal}"))
        }
        (_, Err(error)) => Err(error),
        (outcome, Ok(_)) => outcome,
    };
    let error = outcome.as_ref().err().cloned();
    drop(interaction);
    let _ = response.send(outcome);
    error.map_or(Ok(()), Err)
}
