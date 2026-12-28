#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod chain_review;
mod escrow;
mod exchange_assets;
mod exchange_signing;
mod exchange_trust;
mod input;
mod keys;
mod lifecycle;
mod native_ui;
mod secure_memory;
mod storage;
mod transaction;
mod updater;
mod wallet;
mod wallet_crypto;
mod wallet_file;
mod wallet_host;
use tauri::{Manager, WebviewWindowBuilder};
use wallet::*;
fn main() {
    let mut builder = tauri::Builder::default();
    if !tauri::is_dev() {
        builder = builder.register_asynchronous_uri_scheme_protocol(
            exchange_assets::SCHEME,
            exchange_assets::serve,
        );
    }
    builder
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_http::init())
        .setup(|app| {
            let state = match wallet::install_security(app.handle()) {
                Err(error) => WalletState::Unavailable(error),
                Ok(()) => match app.path().app_data_dir() {
                    Ok(directory) => WalletState::initialize(directory.join("wallet")),
                    Err(error) => {
                        WalletState::Unavailable(format!("Wallet storage unavailable: {error}"))
                    }
                },
            };
            app.manage(state);
            let config = &app.config().app.windows[0];
            let window = WebviewWindowBuilder::from_config(app, config)?
                .general_autofill_enabled(false)
                .initialization_script(include_str!("text-field-suggestions.js"))
                .initialization_script(include_str!("context-menu.js"));
            // Keep the Exchange and Wallet inside the desktop on small or scaled displays.
            #[cfg(any(target_os = "windows", target_os = "linux"))]
            let window = if let Some(monitor) = app.primary_monitor()? {
                let available = monitor
                    .work_area()
                    .size
                    .to_logical::<f64>(monitor.scale_factor());
                window.maximized(
                    config.maximized
                        || config.width >= available.width
                        || config.height >= available.height,
                )
            } else {
                window
            };
            let window = if tauri::is_dev() {
                window
            } else {
                app.manage(exchange_assets::ExchangeAssets::new(
                    app.path().app_data_dir().ok(),
                ));
                window
                    .on_navigation(exchange_assets::allows_navigation)
                    .on_new_window(|_, _| tauri::webview::NewWindowResponse::Deny)
                    .initialization_script(include_str!("exchange-startup.js"))
            };
            let window = if updater::available(app.handle()) {
                window.initialization_script("window.__QUBIC_DESKTOP_UPDATER__ = true;")
            } else {
                window
            };
            window.build()?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            updater::check_desktop_update,
            updater::desktop_update,
            updater::cancel_desktop_update,
            wallet_status,
            wallet_open,
            wallet_close,
            wallet_disconnect,
            wallet_cancel_sign,
            wallet_sign,
            wallet_screen,
            wallet_generate_seed,
            wallet_preview_seed,
            wallet_check_password_strength,
            wallet_pick_import_file,
            wallet_connect,
            wallet_lock,
            wallet_remove_wallet,
            wallet_show_wallet_file,
            wallet_restore_wallet_file,
            wallet_unlock,
            wallet_change_password,
            wallet_import_wallet,
            wallet_create_wallet,
            wallet_rename_profile,
            wallet_select_account,
            wallet_create_account,
            wallet_rename_account,
            wallet_remove_account,
            wallet_backup_seed,
            wallet_save_backup_copy,
        ])
        .on_window_event(|window, event| {
            if matches!(event, tauri::WindowEvent::Destroyed) {
                wallet::window_closed(window.app_handle(), window.label());
            }
        })
        .run(tauri::generate_context!())
        .expect("error while running QubicSwap");
}
