//! The installed app chooses and verifies Desktop upgrades for both views.
use semver::Version;
use std::{sync::Mutex, time::Duration};
use tauri::{ipc::Channel, AppHandle, Webview};
use tauri_plugin_updater::{Error, Update, UpdaterExt};
use tokio::sync::watch;

#[cfg(target_os = "macos")]
mod macos;

struct Download {
    owner: String,
    cancel: watch::Sender<bool>,
}

static ACTIVE: Mutex<Option<Download>> = Mutex::new(None);
const RELEASES: &str = "https://github.com/QubicSwap/QubicSwap-DEX/releases/download";

// Reloading would discard the Wallet's progress channel and cancellation control.
pub fn wallet_updating() -> bool {
    ACTIVE.lock().is_ok_and(|active| {
        active
            .as_ref()
            .is_some_and(|job| job.owner == "wallet" && !job.cancel.is_closed())
    })
}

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
    Installing {
        #[cfg(target_os = "macos")]
        #[serde(skip_serializing_if = "Option::is_none")]
        relocation: Option<macos::Relocation>,
    },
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

async fn latest(app: &AppHandle, minimum: &str) -> Result<Option<Update>, &'static str> {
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
        })?;
    if let Some(release) = &update {
        check_release(&release.version, minimum, release.download_url.as_str())?;
    }
    Ok(update)
}

#[tauri::command]
pub async fn check_desktop_update(
    webview: Webview,
    app: AppHandle,
) -> Result<Option<String>, &'static str> {
    if webview.label() != "wallet" || !available(&app) {
        return Err("disabled");
    }
    let installed = app.package_info().version.to_string();
    Ok(latest(&app, &installed).await?.map(|update| update.version))
}

async fn download(
    app: &AppHandle,
    minimum: &str,
    owner: &str,
    progress: &Channel<Progress>,
) -> Result<(Update, Vec<u8>), &'static str> {
    let update = latest(app, minimum).await?.ok_or("unavailable")?;
    // The wallet offers one specific version. Exchange supplies a minimum.
    if owner == "wallet" && update.version != minimum {
        return Err("unavailable");
    }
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
    if let Some(download) = ACTIVE.lock().map_err(|_| "busy")?.as_ref() {
        if download.owner != webview.label() {
            return Err("unavailable");
        }
        let _ = download.cancel.send(true);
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
    let owner = webview.label();
    if !matches!(owner, "main" | "wallet") || !available(&app) {
        return Err("unavailable");
    }
    let (cancel, mut cancelled) = watch::channel(false);
    {
        let mut active = ACTIVE.lock().map_err(|_| "busy")?;
        if active.as_ref().is_some_and(|job| !job.cancel.is_closed()) {
            return Err("busy");
        }
        *active = Some(Download {
            owner: owner.to_owned(),
            cancel,
        });
    }
    let (update, bytes) = tokio::select! {
        biased;
        _ = cancelled.changed() => return Err("cancelled"),
        result = download(&app, &minimum, owner, &progress) => result?,
    };
    let _guard = crate::wallet_host::begin_update(owner)
        .await
        .map_err(|_| "busy")?;
    if *cancelled.borrow() {
        return Err("cancelled");
    }
    #[cfg(target_os = "macos")]
    let relocation = macos::relocation();
    progress
        .send(Progress::Installing {
            #[cfg(target_os = "macos")]
            relocation: match &relocation {
                Ok(Some((_, source))) => Some(*source),
                _ => None,
            },
        })
        .map_err(|_| "cancelled")?;
    crate::wallet::disconnect_for_update(&app);
    #[cfg(target_os = "macos")]
    if let Some((home, _)) = relocation? {
        let builder = app.updater_builder();
        tauri::async_runtime::spawn_blocking(move || {
            macos::install(&home, builder, update, bytes)
                .and_then(|bundle| macos::launch(&bundle))
                .map_err(|_| "install")
        })
        .await
        .map_err(|_| "install")??;
        // A normal restart would reopen the downloaded copy.
        app.exit(0);
        // Keep the wallet interlock until the queued exit completes.
        return std::future::pending().await;
    }
    tauri::async_runtime::spawn_blocking(move || install(update, bytes))
        .await
        .map_err(|_| "install")?
        .map_err(|cause| match (owner, cause) {
            ("wallet", "cancelled") => "installCancelled",
            ("wallet", _) => "install",
            _ => cause,
        })?;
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
