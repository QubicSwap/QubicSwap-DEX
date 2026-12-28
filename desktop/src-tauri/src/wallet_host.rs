//! Keeps the exchange and restricted wallet in one native window.

use crate::native_ui;
use tauri::{
    webview::{Color, NewWindowResponse, WebviewBuilder},
    AppHandle, Emitter, Manager, PhysicalPosition, Url, WebviewUrl,
};
use tokio::sync::Mutex;

// Concurrent open/close commands must not create two wallet views or reorder visibility.
static WALLET_VISIBLE: Mutex<bool> = Mutex::const_new(false);

fn update_owner_visible(owner: &str, wallet_visible: bool) -> bool {
    matches!((owner, wallet_visible), ("main", false) | ("wallet", true))
}

pub async fn begin_update(owner: &str) -> Result<native_ui::Guard, String> {
    let visible = WALLET_VISIBLE.lock().await;
    if !update_owner_visible(owner, *visible) {
        return Err("The view requesting the update is no longer active.".into());
    }
    native_ui::interaction()
}

// Keep the native entry distinct from the exchange's /wallet route when reloading.
fn wallet_navigation(url: &Url, development_url: Option<&Url>) -> bool {
    let bundled = (url.scheme() == "tauri" && url.host_str() == Some("localhost"))
        || (url.scheme() == "http" && url.host_str() == Some("tauri.localhost"));
    let development = development_url.is_some_and(|origin| url.origin() == origin.origin());
    (bundled || development) && url.path() == "/native-wallet.html" && url.query().is_none()
}

pub async fn show(app: &AppHandle) -> Result<(), String> {
    let mut visible = WALLET_VISIBLE.lock().await;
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
                                    && !crate::updater::wallet_updating()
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
        app.run_on_main_thread(move || {
            let result = (|| {
                // Opening may have queued before a native input took ownership of focus.
                if native_ui::is_interacting() {
                    return Err("Finish the native wallet operation first".into());
                }
                exchange.hide().map_err(|error| error.to_string())?;
                wallet.show().map_err(|error| error.to_string())?;
                *visible = true;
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

pub async fn hide(app: &AppHandle, prompt: usize) -> Result<(), String> {
    let mut visible = WALLET_VISIBLE.lock().await;
    let window = app.get_window("main").ok_or("Main window is unavailable")?;
    let exchange = app
        .get_webview("main")
        .ok_or("Exchange view is unavailable")?;
    let wallet = app.get_webview("wallet");
    let (sender, receiver) = tokio::sync::oneshot::channel();
    app.run_on_main_thread(move || {
        let result = (|| {
            native_ui::dismiss_transaction_prompt(prompt);
            native_ui::cancel_dialogs();
            if let Some(wallet) = wallet {
                wallet.hide().map_err(|error| error.to_string())?;
            }
            *visible = false;
            exchange.show().map_err(|error| error.to_string())?;
            window.set_focus().map_err(|error| error.to_string())?;
            exchange.set_focus().map_err(|error| error.to_string())
        })();
        let _ = sender.send(result);
    })
    .map_err(|error| error.to_string())?;
    receiver.await.map_err(|error| error.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_visible_update_owner_can_install() {
        assert!(update_owner_visible("wallet", true));
        assert!(!update_owner_visible("main", true));
        assert!(update_owner_visible("main", false));
        assert!(!update_owner_visible("wallet", false));
        assert!(!update_owner_visible("other", false));
    }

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
