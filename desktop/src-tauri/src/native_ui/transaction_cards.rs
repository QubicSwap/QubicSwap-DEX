//! Native transaction cards. Only a public description crosses to the UI thread.

mod layout;
#[cfg(target_os = "linux")]
#[path = "transaction_cards/linux.rs"]
mod platform;
#[cfg(target_os = "windows")]
#[path = "transaction_cards/windows.rs"]
mod platform;

use super::{presentation::Review, Prompt};
use tauri::{Manager, Window};
use tokio::sync::oneshot;
use zeroize::Zeroizing;

pub(super) use platform::{cancel, update};

pub(super) enum Card {
    Password { profile: String, choice: usize },
    Review(Review),
}

impl Card {
    /// QX order approval waits for the indexer to confirm the asset's status.
    fn ready(&self) -> bool {
        use super::Listing::*;
        match self {
            Card::Review(review) => {
                review.issuer.is_none() || matches!(review.listing.get(), Some(Listed | Delisted))
            }
            Card::Password { .. } => true,
        }
    }

    fn set_listing(&self, listing: super::Listing) {
        if let Card::Review(review) = self {
            review.listing.set(Some(listing));
        }
    }

    fn animating_address(&self) -> bool {
        matches!(self, Card::Review(review) if review.address_motion.get().is_some())
    }

    fn copy_control(&self) -> Option<layout::Control> {
        let Card::Review(review) = self else {
            return None;
        };
        review
            .expanded
            .get()
            .map(|index| review.copy_control(index))
    }

    fn expanded_address(&self, control: layout::Control) -> Option<&str> {
        if self.copy_control() != Some(control) {
            return None;
        }
        let Card::Review(review) = self else {
            return None;
        };
        review.addresses().nth(review.expanded.get()?)
    }

    fn open_issuer(&self) {
        let Card::Review(review) = self else { return };
        let Some(issuer) = &review.issuer else { return };
        if tauri_plugin_opener::open_url(&issuer.url, None::<&str>).is_err() {
            eprintln!("Could not open the issuer in Qubic Explorer");
        }
    }
}

pub(super) enum Answer {
    Password(Zeroizing<String>, usize),
    Approved,
    Cancelled,
}

type Completion = oneshot::Sender<Result<Answer, String>>;

pub(super) async fn show(
    window: &Window,
    prompt: Prompt<'_>,
    card: Card,
    check: impl FnOnce() -> Result<(), String> + Send + 'static,
) -> Result<Answer, String> {
    let app = window.app_handle();
    let exchange = app
        .get_webview("main")
        .ok_or("Exchange view is unavailable")?;
    let host = window.clone();
    let id = prompt.id;
    let (sender, receiver) = oneshot::channel();
    exchange
        .with_webview(move |view| {
            if let Err(error) = check() {
                let _ = sender.send(Err(error));
                return;
            }
            platform::show(id, &host, view, card, sender);
        })
        .map_err(|error| error.to_string())?;
    prompt
        .wait(receiver, |id| {
            app.run_on_main_thread(move || cancel(id))
                .map_err(|error| error.to_string())
        })
        .await
}
