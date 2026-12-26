//! The Exchange can request a Desktop upgrade. Only the installed app chooses and verifies it.
use semver::Version;
use std::{sync::Mutex, time::Duration};
use tauri::{ipc::Channel, AppHandle, Webview};
use tauri_plugin_updater::{Error, Update, UpdaterExt};
use tokio::sync::watch;

static ACTIVE: Mutex<Option<watch::Sender<bool>>> = Mutex::new(None);
const RELEASES: &str = "https://github.com/QubicSwap/QubicSwap-DEX/releases/download";

pub fn available(app: &AppHandle) -> bool {
    !tauri::is_dev()
        && !option_env!("QUBIC_EXCHANGE_FEED_URL").is_some_and(|url| url.starts_with("http://"))
        && app.config().plugins.0["updater"]["pubkey"]
            .as_str()
            .is_some_and(|key| !key.is_empty())
}

#[derive(serde::Serialize)]
#[serde(tag = "phase", rename_all = "camelCase")]
pub enum Progress {
    Downloading {
        version: String,
        percent: Option<u64>,
    },
    Verifying,
    Installing,
}

fn check_release(version: &str, minimum: &str, url: &str) -> Result<(), &'static str> {
    let release = Version::parse(version).map_err(|_| "verification")?;
    if !release.pre.is_empty() || !release.build.is_empty() {
        return Err("verification");
    }
    if release < Version::parse(minimum).map_err(|_| "unavailable")? {
        return Err("unavailable");
    }
    let suffix = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "aarch64.app.tar.gz",
        ("windows", "x86_64") => "x64-setup.exe",
        ("linux", "x86_64") => "amd64.deb",
        _ => return Err("unavailable"),
    };
    if url != format!("{RELEASES}/v{version}/QubicSwap_{version}_{suffix}") {
        return Err("verification");
    }
    Ok(())
}

async fn download(
    app: &AppHandle,
    minimum: &str,
    progress: &Channel<Progress>,
) -> Result<(Update, Vec<u8>), &'static str> {
    let update = app
        .updater_builder()
        .timeout(Duration::from_secs(15))
        .configure_client(|client| {
            client
                .connect_timeout(Duration::from_secs(15))
                .read_timeout(Duration::from_secs(60))
        })
        .build()
        .map_err(|_| "unavailable")?
        .check()
        .await
        .map_err(|err| match err {
            Error::Reqwest(error) if !error.is_decode() => "network",
            _ => "unavailable",
        })?
        .ok_or("unavailable")?;
    check_release(&update.version, minimum, update.download_url.as_str())?;
    let mut downloaded = 0;
    let mut last = None;
    let report = |percent| {
        progress.send(Progress::Downloading {
            version: update.version.clone(),
            percent,
        })
    };
    report(None).map_err(|_| "cancelled")?;
    let bytes = update
        .download(
            |length, total| {
                downloaded += length as u64;
                let percent = total.and_then(|size| (downloaded * 100).checked_div(size));
                if percent != last {
                    let _ = report(percent);
                    last = percent;
                }
            },
            || {
                let _ = progress.send(Progress::Verifying);
            },
        )
        .await
        .map_err(|err| match err {
            Error::Network(_) | Error::Reqwest(_) => "network",
            _ => "verification",
        })?;
    Ok((update, bytes))
}

#[tauri::command]
pub fn cancel_desktop_update(webview: Webview) -> Result<(), &'static str> {
    if webview.label() != "main" {
        return Err("unavailable");
    }
    if let Some(sender) = ACTIVE.lock().map_err(|_| "busy")?.as_ref() {
        let _ = sender.send(true);
    }
    Ok(())
}

#[tauri::command]
pub async fn desktop_update(
    webview: Webview,
    app: AppHandle,
    minimum: String,
    progress: Channel<Progress>,
) -> Result<(), &'static str> {
    if webview.label() != "main" || !available(&app) {
        return Err("unavailable");
    }
    let (cancel, mut cancelled) = watch::channel(false);
    {
        let mut active = ACTIVE.lock().map_err(|_| "busy")?;
        if active.as_ref().is_some_and(|sender| !sender.is_closed()) {
            return Err("busy");
        }
        *active = Some(cancel);
    }
    let (update, bytes) = tokio::select! {
        biased;
        _ = cancelled.changed() => return Err("cancelled"),
        result = download(&app, &minimum, &progress) => result?,
    };
    let _guard = crate::wallet_host::begin_update()
        .await
        .map_err(|_| "busy")?;
    if *cancelled.borrow() {
        return Err("cancelled");
    }
    progress
        .send(Progress::Installing)
        .map_err(|_| "cancelled")?;
    crate::wallet::disconnect_for_update(&app);
    tauri::async_runtime::spawn_blocking(move || install(update, bytes))
        .await
        .map_err(|_| "install")??;
    app.restart()
}

#[cfg(not(target_os = "linux"))]
fn install(update: Update, bytes: Vec<u8>) -> Result<(), &'static str> {
    update.install(bytes).map_err(|_| "install")
}

// Only PolicyKit may ask for credentials. Never retry a dismissed prompt through sudo.
#[cfg(target_os = "linux")]
fn install(_update: Update, bytes: Vec<u8>) -> Result<(), &'static str> {
    if !bytes.starts_with(b"!<arch>\n") {
        return Err("verification");
    }
    let dir = tempfile::tempdir().map_err(|_| "install")?;
    let package = dir.path().join("qubicswap.deb");
    std::fs::write(&package, bytes).map_err(|_| "install")?;
    let status = std::process::Command::new("/usr/bin/pkexec")
        .args(["--disable-internal-agent", "/usr/bin/dpkg", "-i"])
        .arg(package)
        .status()
        .map_err(|_| "install")?;
    match status.code() {
        Some(0) => Ok(()),
        Some(126) => Err("cancelled"),
        _ => Err("install"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_expected_stable_github_package_meets_the_minimum() {
        let version = "0.1.10";
        let suffix = if cfg!(target_os = "macos") {
            "aarch64.app.tar.gz"
        } else if cfg!(windows) {
            "x64-setup.exe"
        } else {
            "amd64.deb"
        };
        let url = format!("{RELEASES}/v{version}/QubicSwap_{version}_{suffix}");
        assert_eq!(check_release(version, "0.1.9", &url), Ok(()));
        assert_eq!(check_release(version, "0.2.0", &url), Err("unavailable"));
        for other in [
            url.replace("github.com", "example.org"),
            url.replace("v0.1.10", "v0.1.9"),
            url.replace(suffix, "other.zip"),
        ] {
            assert_eq!(check_release(version, "0.1.9", &other), Err("verification"));
        }
    }
}
