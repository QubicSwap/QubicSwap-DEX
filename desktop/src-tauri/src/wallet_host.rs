//! Keeps the exchange and restricted wallet in one native window.

use crate::native_ui;
use tauri::{
    webview::{Color, NewWindowResponse, WebviewBuilder},
    AppHandle, Emitter, Manager, PhysicalPosition, Url, WebviewUrl,
};
use tokio::sync::Mutex;

// Concurrent open/close commands must not create two wallet views or reorder visibility.
static TRANSITION: Mutex<()> = Mutex::const_new(());

// Keep the native entry distinct from the exchange's /wallet route when reloading.
fn wallet_navigation(url: &Url, development_url: Option<&Url>) -> bool {
    let bundled = (url.scheme() == "tauri" && url.host_str() == Some("localhost"))
        || (url.scheme() == "http" && url.host_str() == Some("tauri.localhost"));
    let development = development_url.is_some_and(|origin| url.origin() == origin.origin());
    (bundled || development) && url.path() == "/native-wallet.html" && url.query().is_none()
}

pub async fn show(
    app: &AppHandle,
    overlay: bool,
    request: Option<(String, u64)>,
) -> Result<(), String> {
    let _transition = TRANSITION.lock().await;
    let app = app.clone();
    // WebView2 child creation must run outside a synchronous command/main-thread handler.
    tauri::async_runtime::spawn_blocking(move || {
        if native_ui::is_interacting() {
            return Err("Finish the native wallet operation first".into());
        }
        let window = app.get_window("main").ok_or("Main window is unavailable")?;
        let exchange = app
            .get_webview("main")
            .ok_or("Exchange view is unavailable")?;
        let wallet = match app.get_webview("wallet") {
            Some(wallet) => wallet,
            None => {
                let development_url = if cfg!(debug_assertions) {
                    app.config().build.dev_url.clone()
                } else {
                    None
                };
                let size = window.inner_size().map_err(|error| error.to_string())?;
                window
                    .add_child(
                        WebviewBuilder::new("wallet", WebviewUrl::App("native-wallet.html".into()))
                            .general_autofill_enabled(false)
                            .initialization_script(include_str!("text-field-suggestions.js"))
                            .initialization_script(include_str!("context-menu.js"))
                            .transparent(true)
                            .background_color(Color(0, 0, 0, 0))
                            .on_navigation(move |url| {
                                wallet_navigation(url, development_url.as_ref())
                            })
                            .on_new_window(|_, _| NewWindowResponse::Deny)
                            .auto_resize(),
                        PhysicalPosition::new(0, 0),
                        size,
                    )
                    .map_err(|error| format!("Could not open wallet view: {error}"))?
            }
        };
        let (sender, receiver) = std::sync::mpsc::channel();
        let presentation_app = app.clone();
        app.run_on_main_thread(move || {
            let result = (|| {
                // Opening may have queued before a native input took ownership of focus.
                if native_ui::is_interacting() {
                    return Err("Finish the native wallet operation first".into());
                }
                if let Some((request_id, generation)) = request {
                    crate::wallet::check_transaction_presentation(
                        &presentation_app,
                        &request_id,
                        generation,
                    )?;
                }
                if overlay {
                    exchange.show().map_err(|error| error.to_string())?;
                } else {
                    exchange.hide().map_err(|error| error.to_string())?;
                }
                wallet.show().map_err(|error| error.to_string())?;
                let _ = wallet.emit("wallet-shown", ());
                window.set_focus().map_err(|error| error.to_string())?;
                wallet.set_focus().map_err(|error| error.to_string())
            })();
            let _ = sender.send(result);
        })
        .map_err(|error| error.to_string())?;
        receiver.recv().map_err(|error| error.to_string())?
    })
    .await
    .map_err(|error| error.to_string())?
}

pub async fn hide(app: &AppHandle) -> Result<(), String> {
    hide_view(app, None).await.map(|_| ())
}

pub async fn dismiss_transaction(app: &AppHandle, generation: u64) -> Result<bool, String> {
    hide_view(app, Some(generation)).await
}

async fn hide_view(app: &AppHandle, generation: Option<u64>) -> Result<bool, String> {
    let _transition = TRANSITION.lock().await;
    let window = app.get_window("main").ok_or("Main window is unavailable")?;
    let exchange = app
        .get_webview("main")
        .ok_or("Exchange view is unavailable")?;
    let wallet = app.get_webview("wallet");
    let (sender, receiver) = tokio::sync::oneshot::channel();
    let dismissal_app = app.clone();
    app.run_on_main_thread(move || {
        let dismiss = || {
            // Native teardown restores old view visibility before this host changes it.
            native_ui::cancel_dialogs();
            if let Some(wallet) = wallet {
                wallet.hide().map_err(|error| error.to_string())?;
            }
            exchange.show().map_err(|error| error.to_string())?;
            window.set_focus().map_err(|error| error.to_string())?;
            exchange.set_focus().map_err(|error| error.to_string())
        };
        let result = match generation {
            Some(generation) => {
                crate::wallet::complete_transaction_dismissal(&dismissal_app, generation, dismiss)
            }
            None => dismiss().map(|()| true),
        };
        let _ = sender.send(result);
    })
    .map_err(|error| error.to_string())?;
    receiver.await.map_err(|error| error.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wallet_navigation_keeps_the_restricted_entry_and_origin() {
        let development = Url::parse("http://localhost:1420").unwrap();
        for url in [
            "tauri://localhost/native-wallet.html",
            "http://tauri.localhost/native-wallet.html",
            "http://localhost:1420/native-wallet.html",
        ] {
            assert!(wallet_navigation(
                &Url::parse(url).unwrap(),
                Some(&development)
            ));
        }
        for url in [
            "tauri://localhost/index.html",
            "tauri://localhost/wallet",
            "tauri://localhost/wallet.html",
            "http://tauri.localhost/wallet",
            "http://localhost:1420/wallet",
            "tauri://localhost/native-wallet.html?entry=exchange",
            "tauri://other/native-wallet.html",
            "http://localhost:1421/native-wallet.html",
            "https://localhost:1420/native-wallet.html",
            "https://example.com/native-wallet.html",
        ] {
            assert!(!wallet_navigation(
                &Url::parse(url).unwrap(),
                Some(&development)
            ));
        }
        assert!(!wallet_navigation(
            &Url::parse("http://localhost:1420/native-wallet.html").unwrap(),
            None,
        ));
    }
}
