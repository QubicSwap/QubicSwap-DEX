//! Install a signed update outside Downloads or a read-only App Translocation mount.
use semver::Version;
use std::{
    env, fs, io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::Command,
};
use tauri_plugin_updater::{Update, UpdaterBuilder};

const EXECUTABLE: &str = "Contents/MacOS/qubic-swap-desktop";

// Keep local paths private. Only suggest deleting the exact copy we ran.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Relocation {
    Downloads,
    UnknownSource,
}

fn relocation_source(exe: &Path, home: &Path) -> Option<Relocation> {
    let downloads = home.join("Downloads");
    if exe == downloads.join("QubicSwap.app").join(EXECUTABLE) {
        Some(Relocation::Downloads)
    } else if exe.starts_with(downloads) || exe.iter().any(|part| part == "AppTranslocation") {
        Some(Relocation::UnknownSource)
    } else {
        None
    }
}

pub(super) fn relocation() -> Result<Option<(PathBuf, Relocation)>, &'static str> {
    let exe = env::current_exe().map_err(|_| "install")?;
    let home = env::home_dir()
        .filter(|p| p.is_absolute())
        .ok_or("install")?;
    Ok(relocation_source(&exe, &home).map(|source| (home, source)))
}

// Only replace our own bundle. A second copy may already be newer than this update.
fn check_existing(bundle: &Path, version: &str) -> Result<(), Box<dyn std::error::Error>> {
    if !bundle.symlink_metadata()?.is_dir() {
        return Err("Unexpected application path".into());
    }
    // A first install interrupted before the swap leaves an empty directory.
    if fs::read_dir(bundle)?.next().is_none() {
        return Ok(());
    }
    let info = bundle.join("Contents/Info.plist");
    if !bundle.join("Contents").symlink_metadata()?.is_dir()
        || !bundle.join("Contents/MacOS").symlink_metadata()?.is_dir()
        || !info.symlink_metadata()?.is_file()
        || !bundle.join(EXECUTABLE).symlink_metadata()?.is_file()
    {
        return Err("Unexpected application layout".into());
    }
    let metadata: plist::Dictionary = plist::from_file(info)?;
    let field = |name| metadata.get(name).and_then(plist::Value::as_string);
    if field("CFBundleIdentifier") != Some("com.qubicswap.desktop")
        || field("CFBundleExecutable") != Some("qubic-swap-desktop")
        || Version::parse(field("CFBundleShortVersionString").ok_or("Missing version")?)?
            > Version::parse(version)?
    {
        return Err("Different or newer application".into());
    }
    Ok(())
}

pub(super) fn install(
    home: &Path,
    builder: UpdaterBuilder,
    update: Update,
    bytes: Vec<u8>,
) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let applications = home.join("Applications");
    fs::create_dir_all(&applications)?;
    let directory = applications.symlink_metadata()?;
    if !directory.is_dir()
        || directory.uid() != home.metadata()?.uid()
        || directory.mode() & 0o002 != 0
    {
        return Err("Unsafe Applications directory".into());
    }
    let bundle = applications.join("QubicSwap.app");
    // Reuse the checked manifest offline. Tauri verifies the bytes and signed version
    // again when installing, and swaps the whole bundle rather than merging files.
    let installer = builder
        .executable_path(bundle.join(EXECUTABLE))
        .build()?
        .restore_update(update.raw_json)?
        .ok_or("No newer release")?;
    // Tauri needs an existing directory to determine the destination volume.
    let created = match fs::create_dir(&bundle) {
        Ok(()) => true,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            check_existing(&bundle, &installer.version)?;
            false
        }
        Err(e) => return Err(e.into()),
    };
    if let Err(error) = installer.install(bytes) {
        if created {
            let _ = fs::remove_dir(&bundle);
        }
        return Err(error.into());
    }
    Ok(bundle)
}

pub(super) fn launch(bundle: &Path) -> Result<(), Box<dyn std::error::Error>> {
    if !Command::new("/usr/bin/open")
        .arg("-n")
        .arg(bundle)
        .status()?
        .success()
    {
        return Err("Could not launch the installed update".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn only_downloads_and_translocated_apps_move() {
        let home = Path::new("/Users/test");
        let source = |bundle: &str| relocation_source(&Path::new(bundle).join(EXECUTABLE), home);
        assert_eq!(
            source("/Users/test/Downloads/QubicSwap.app"),
            Some(Relocation::Downloads)
        );
        for path in [
            "/Users/test/Downloads/QubicSwap 2.app",
            "/Users/test/Downloads/sub/QubicSwap.app",
            "/private/var/folders/x/T/AppTranslocation/id/d/QubicSwap.app",
        ] {
            assert_eq!(source(path), Some(Relocation::UnknownSource));
        }
        assert_eq!(source("/Users/test/Applications/QubicSwap.app"), None);
        assert_eq!(source("/Applications/QubicSwap.app"), None);
        assert_eq!(source("/Users/test/Downloads-old/QubicSwap.app"), None);
    }

    #[test]
    fn accepts_an_interrupted_install_but_preserves_unrelated_files() {
        let dir = tempfile::tempdir().unwrap();
        assert!(check_existing(dir.path(), "0.1.6").is_ok());
        fs::write(dir.path().join("notes"), b"keep").unwrap();
        assert!(check_existing(dir.path(), "0.1.6").is_err());
    }

    #[test]
    fn replacement_checks_bundle_identity_and_version() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join("QubicSwap.app");
        fs::create_dir_all(bundle.join("Contents/MacOS")).unwrap();
        fs::write(bundle.join(EXECUTABLE), b"existing").unwrap();
        let info = bundle.join("Contents/Info.plist");
        let mut fields = plist::Dictionary::new();
        fields.insert("CFBundleIdentifier".into(), "com.qubicswap.desktop".into());
        fields.insert("CFBundleExecutable".into(), "qubic-swap-desktop".into());
        fields.insert("CFBundleShortVersionString".into(), "0.1.10".into());
        plist::to_file_xml(&info, &fields).unwrap();
        assert!(check_existing(&bundle, "0.1.11").is_ok());
        assert!(check_existing(&bundle, "0.1.10").is_ok());
        assert!(check_existing(&bundle, "0.1.9").is_err());

        let alias = dir.path().join("alias.app");
        symlink(&bundle, &alias).unwrap();
        assert!(check_existing(&alias, "0.1.11").is_err());
        fields.insert("CFBundleIdentifier".into(), "com.example.other".into());
        plist::to_file_xml(&info, &fields).unwrap();
        assert!(check_existing(&bundle, "0.1.11").is_err());
    }
}
