//! Native writes for portable encrypted wallet files.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::Path,
};

pub enum WriteMode {
    CreateNew,
    Replace,
}

fn reserved(path: &Path, storage: &Path) -> bool {
    if path.starts_with(storage.join("wallets")) {
        return true;
    }
    if path.parent() == Some(storage)
        && path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| {
                ["settings.json", "settings.tmp"]
                    .iter()
                    .any(|reserved| name.eq_ignore_ascii_case(reserved))
            })
    {
        return true;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let Ok(candidate) = fs::metadata(path) {
            let same_file = |protected: &Path| {
                fs::metadata(protected).is_ok_and(|metadata| {
                    candidate.dev() == metadata.dev() && candidate.ino() == metadata.ino()
                })
            };
            if ["settings.json", "settings.tmp"]
                .iter()
                .any(|name| same_file(&storage.join(name)))
                || fs::read_dir(storage.join("wallets")).is_ok_and(|entries| {
                    entries
                        .filter_map(Result::ok)
                        .any(|entry| same_file(&entry.path()))
                })
            {
                return true;
            }
        }
    }
    false
}

#[cfg(unix)]
fn preserve_security(existing: &File, staged: &File, _output: &Path) -> io::Result<()> {
    use std::os::unix::fs::{fchown, MetadataExt};
    let metadata = existing.metadata()?;
    fchown(staged, Some(metadata.uid()), Some(metadata.gid()))?;
    staged.set_permissions(metadata.permissions())?;
    copy_acl(existing, staged)
}

#[cfg(target_os = "macos")]
fn copy_acl(existing: &File, staged: &File) -> io::Result<()> {
    use std::{ffi::c_void, os::fd::AsRawFd};
    extern "C" {
        fn acl_get_fd(fd: i32) -> *mut c_void;
        fn acl_init(count: i32) -> *mut c_void;
        fn acl_set_fd(fd: i32, acl: *mut c_void) -> i32;
        fn acl_free(acl: *mut c_void) -> i32;
    }
    let mut acl = unsafe { acl_get_fd(existing.as_raw_fd()) };
    if acl.is_null() && io::Error::last_os_error().kind() == io::ErrorKind::NotFound {
        // No source ACL means any inherited staging ACL must be cleared.
        acl = unsafe { acl_init(0) };
    }
    if acl.is_null() {
        return Err(io::Error::last_os_error());
    }
    let copied = unsafe { acl_set_fd(staged.as_raw_fd(), acl) };
    let error = io::Error::last_os_error();
    unsafe { acl_free(acl) };
    if copied != 0 {
        return Err(error);
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn copy_acl(existing: &File, staged: &File) -> io::Result<()> {
    use std::{
        ffi::{c_char, c_void},
        os::fd::AsRawFd,
        ptr,
    };
    extern "C" {
        fn fgetxattr(fd: i32, name: *const c_char, value: *mut c_void, size: usize) -> isize;
        fn fsetxattr(
            fd: i32,
            name: *const c_char,
            value: *const c_void,
            size: usize,
            flags: i32,
        ) -> i32;
        fn fremovexattr(fd: i32, name: *const c_char) -> i32;
    }
    const ENODATA: i32 = 61;
    const ENOTSUP: i32 = 95;
    let name = b"system.posix_acl_access\0".as_ptr().cast();
    let size = unsafe { fgetxattr(existing.as_raw_fd(), name, ptr::null_mut(), 0) };
    if size < 0 {
        return match io::Error::last_os_error().raw_os_error() {
            // Staging is on the same filesystem, so unsupported ACLs cannot be inherited.
            Some(ENOTSUP) => Ok(()),
            Some(ENODATA) => {
                // No source ACL means any inherited staging ACL must be cleared.
                if unsafe { fremovexattr(staged.as_raw_fd(), name) } == 0 {
                    return Ok(());
                }
                let error = io::Error::last_os_error();
                if error.raw_os_error() == Some(ENODATA) {
                    Ok(())
                } else {
                    Err(error)
                }
            }
            _ => Err(io::Error::last_os_error()),
        };
    }
    let mut acl = vec![0u8; size as usize];
    let read = unsafe {
        fgetxattr(
            existing.as_raw_fd(),
            name,
            acl.as_mut_ptr().cast(),
            acl.len(),
        )
    };
    if read < 0 {
        return Err(io::Error::last_os_error());
    }
    if read != size {
        return Err(io::Error::other("Wallet file ACL changed while saving"));
    }
    if unsafe { fsetxattr(staged.as_raw_fd(), name, acl.as_ptr().cast(), acl.len(), 0) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(windows)]
fn preserve_security(existing: &File, _staged: &File, output: &Path) -> io::Result<()> {
    use std::{
        ffi::c_void,
        os::windows::{ffi::OsStrExt, io::AsRawHandle},
        ptr,
    };
    #[link(name = "advapi32")]
    extern "system" {
        fn GetSecurityInfo(
            handle: *mut c_void,
            object_type: i32,
            information: u32,
            owner: *mut *mut c_void,
            group: *mut *mut c_void,
            dacl: *mut *mut c_void,
            sacl: *mut *mut c_void,
            descriptor: *mut *mut c_void,
        ) -> u32;
        fn GetSecurityDescriptorControl(
            descriptor: *mut c_void,
            control: *mut u16,
            revision: *mut u32,
        ) -> i32;
        fn SetNamedSecurityInfoW(
            path: *const u16,
            object_type: i32,
            information: u32,
            owner: *mut c_void,
            group: *mut c_void,
            dacl: *const c_void,
            sacl: *const c_void,
        ) -> u32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn LocalFree(memory: *mut c_void) -> *mut c_void;
    }
    const OWNER_GROUP_DACL: u32 = 0x7;
    const SE_FILE_OBJECT: i32 = 1;
    const SE_DACL_PROTECTED: u16 = 0x1000;
    const PROTECTED_DACL_SECURITY_INFORMATION: u32 = 0x80000000;
    const UNPROTECTED_DACL_SECURITY_INFORMATION: u32 = 0x20000000;
    let (mut owner, mut group, mut dacl, mut descriptor) = (
        ptr::null_mut(),
        ptr::null_mut(),
        ptr::null_mut(),
        ptr::null_mut(),
    );
    let status = unsafe {
        GetSecurityInfo(
            existing.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_GROUP_DACL,
            &mut owner,
            &mut group,
            &mut dacl,
            ptr::null_mut(),
            &mut descriptor,
        )
    };
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    let result = (|| {
        let (mut control, mut revision) = (0u16, 0u32);
        if unsafe { GetSecurityDescriptorControl(descriptor, &mut control, &mut revision) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let inheritance = if control & SE_DACL_PROTECTED != 0 {
            PROTECTED_DACL_SECURITY_INFORMATION
        } else {
            UNPROTECTED_DACL_SECURITY_INFORMATION
        };
        let path = output
            .as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect::<Vec<_>>();
        let status = unsafe {
            SetNamedSecurityInfoW(
                path.as_ptr(),
                SE_FILE_OBJECT,
                OWNER_GROUP_DACL | inheritance,
                owner,
                group,
                dacl,
                ptr::null(),
            )
        };
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        Ok(())
    })();
    unsafe { LocalFree(descriptor) };
    result
}

/// Finish an encrypted backup before publishing it at the selected path.
pub fn write(
    path: &Path,
    storage_directory: &Path,
    bytes: &[u8],
    mode: WriteMode,
) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or("Choose a wallet file location")?
        .canonicalize()
        .map_err(|error| format!("Could not open backup folder: {error}"))?;
    let name = path.file_name().ok_or("Choose a wallet filename")?;
    let path = parent.join(name);
    let storage = storage_directory
        .canonicalize()
        .map_err(|_| "Could not locate wallet storage")?;
    let resolved = if fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.is_symlink()) {
        Some(
            path.canonicalize()
                .map_err(|error| format!("Could not resolve wallet file location: {error}"))?,
        )
    } else {
        None
    };
    if reserved(&path, &storage)
        || resolved
            .as_deref()
            .is_some_and(|target| reserved(target, &storage))
    {
        return Err(
            "Choose a different filename; that path is reserved for wallet storage.".into(),
        );
    }

    let destination = match (&mode, &resolved) {
        (WriteMode::Replace, Some(target)) => target,
        _ => &path,
    };
    write_at(destination, bytes, mode, None)
}

/// Write a path already constrained to the native managed-wallet directory.
pub(crate) fn write_managed(path: &Path, bytes: &[u8], mode: WriteMode) -> Result<(), String> {
    write_at(path, bytes, mode, None)?;
    sync_directory(path.parent().ok_or("Invalid managed wallet path")?)
}

pub(crate) fn sync_directory(directory: &Path) -> Result<(), String> {
    #[cfg(unix)]
    File::open(directory)
        .and_then(|file| file.sync_all())
        .map_err(|error| format!("Could not flush wallet folder: {error}"))?;
    #[cfg(not(unix))]
    let _ = directory;
    Ok(())
}

pub(crate) fn replace_managed(
    path: &Path,
    bytes: &[u8],
    expected_hash: &str,
) -> Result<(), String> {
    write_at(path, bytes, WriteMode::Replace, Some(expected_hash))?;
    sync_directory(path.parent().ok_or("Invalid managed wallet path")?)
}

fn write_at(
    destination: &Path,
    bytes: &[u8],
    mode: WriteMode,
    expected_hash: Option<&str>,
) -> Result<(), String> {
    let existing = if matches!(mode, WriteMode::Replace) {
        match OpenOptions::new().write(true).open(destination) {
            Ok(existing) => {
                let permissions = existing
                    .metadata()
                    .map_err(|error| format!("Could not read wallet file permissions: {error}"))?
                    .permissions();
                if permissions.readonly() {
                    return Err(
                        "Could not replace wallet file: the existing file is read-only".into(),
                    );
                }
                Some(existing)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(format!("Could not open existing wallet file: {error}")),
        }
    } else {
        None
    };
    let output = match mode {
        WriteMode::CreateNew => destination.to_path_buf(),
        WriteMode::Replace => destination.with_file_name(format!(
            ".qubic-wallet-{:016x}.tmp",
            u64::from_ne_bytes(crate::keys::random_bytes()?)
        )),
    };
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&output).map_err(|error| match error.kind() {
        std::io::ErrorKind::AlreadyExists => {
            "That file already exists. Choose a new filename so it stays unchanged.".to_owned()
        }
        _ => format!("Could not save wallet file: {error}"),
    })?;
    let written = match existing.as_ref() {
        Some(existing) => preserve_security(existing, &file, &output),
        None => Ok(()),
    }
    .and_then(|_| file.write_all(bytes))
    .and_then(|_| file.sync_all());
    drop(file);
    if let Err(error) = written {
        let _ = fs::remove_file(&output);
        return Err(format!("Could not finish saving wallet file: {error}"));
    }
    if matches!(mode, WriteMode::Replace) {
        if let Some(expected_hash) = expected_hash {
            let unchanged = crate::input::read_wallet_file(destination)
                .map(|bytes| crate::storage::ciphertext_hash(&bytes) == expected_hash);
            if !matches!(unchanged, Ok(true)) {
                let _ = fs::remove_file(&output);
                return Err("The profile file changed or is unavailable. Enter its password again before saving.".into());
            }
        }
        if let Err(error) = fs::rename(&output, destination) {
            let _ = fs::remove_file(&output);
            return Err(format!("Could not replace wallet file: {error}"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let directory = std::env::temp_dir().join(format!(
                "qubicswap-wallet-file-{}-{}",
                std::process::id(),
                u64::from_ne_bytes(crate::keys::random_bytes().unwrap())
            ));
            fs::create_dir_all(directory.join("wallet")).unwrap();
            Self(directory)
        }

        fn storage(&self) -> PathBuf {
            self.0.join("wallet")
        }

        fn entries(&self) -> Vec<std::ffi::OsString> {
            let mut entries = fs::read_dir(&self.0)
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect::<Vec<_>>();
            entries.sort();
            entries
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn writes_exact_bytes_and_preserves_existing_create_new_files() {
        let fixture = Fixture::new();
        let path = fixture.0.join("backup.qubic-wallet");
        let original = b"synthetic encrypted wallet\0\xff";
        write(&path, &fixture.storage(), original, WriteMode::CreateNew).unwrap();
        assert_eq!(fs::read(&path).unwrap(), original);
        let entries = fixture.entries();
        assert!(write(&path, &fixture.storage(), b"new", WriteMode::CreateNew).is_err());
        assert_eq!(fs::read(&path).unwrap(), original);
        write(
            &path,
            &fixture.storage(),
            b"replacement\0",
            WriteMode::Replace,
        )
        .unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"replacement\0");
        assert_eq!(fixture.entries(), entries);
        let new_path = fixture.0.join("new.qubic-wallet");
        write(&new_path, &fixture.storage(), original, WriteMode::Replace).unwrap();
        assert_eq!(fs::read(new_path).unwrap(), original);
    }

    #[test]
    fn directory_destination_failure_preserves_contents_without_staging() {
        let fixture = Fixture::new();
        let path = fixture.0.join("backup.qubic-wallet");
        fs::create_dir(&path).unwrap();
        fs::write(path.join("existing-backup"), b"old encrypted bytes").unwrap();
        let entries = fixture.entries();
        assert!(write(&path, &fixture.storage(), b"new", WriteMode::Replace).is_err());
        assert_eq!(
            fs::read(path.join("existing-backup")).unwrap(),
            b"old encrypted bytes"
        );
        assert_eq!(fixture.entries(), entries);
    }

    #[test]
    fn refuses_storage_names_for_both_modes() {
        let fixture = Fixture::new();
        for name in [
            "settings.json",
            "SETTINGS.JSON",
            "settings.tmp",
            "SETTINGS.TMP",
        ] {
            let path = fixture.storage().join(name);
            fs::write(&path, b"saved wallet").unwrap();
            for mode in [WriteMode::CreateNew, WriteMode::Replace] {
                assert!(write(&path, &fixture.storage(), b"wallet", mode)
                    .unwrap_err()
                    .contains("reserved"));
                assert_eq!(fs::read(&path).unwrap(), b"saved wallet");
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn replacement_preserves_restrictive_permissions_and_refuses_readonly_files() {
        use std::os::unix::fs::PermissionsExt;
        let fixture = Fixture::new();
        let path = fixture.0.join("backup.qubic-wallet");
        fs::write(&path, b"original encrypted bytes").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        write(
            &path,
            &fixture.storage(),
            b"new encrypted bytes",
            WriteMode::Replace,
        )
        .unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new encrypted bytes");
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );

        fs::set_permissions(&path, fs::Permissions::from_mode(0o400)).unwrap();
        let entries = fixture.entries();
        assert!(write(
            &path,
            &fixture.storage(),
            b"replacement",
            WriteMode::Replace
        )
        .is_err());
        assert_eq!(fs::read(&path).unwrap(), b"new encrypted bytes");
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o400
        );
        assert_eq!(fixture.entries(), entries);
    }

    #[cfg(unix)]
    #[test]
    fn replaces_a_symlink_target_without_replacing_the_link() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let fixture = Fixture::new();
        let backup_directory = fixture.0.join("backups");
        fs::create_dir(&backup_directory).unwrap();
        let target = backup_directory.join("backup.qubic-wallet");
        fs::write(&target, b"original encrypted bytes").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
        let alias = fixture.0.join("backup-link.qubic-wallet");
        let relative_target = Path::new("backups/backup.qubic-wallet");
        symlink(relative_target, &alias).unwrap();

        assert!(write(&alias, &fixture.storage(), b"new", WriteMode::CreateNew).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"original encrypted bytes");
        write(
            &alias,
            &fixture.storage(),
            b"new encrypted bytes",
            WriteMode::Replace,
        )
        .unwrap();
        assert_eq!(fs::read_link(&alias).unwrap(), relative_target);
        assert_eq!(fs::read(&alias).unwrap(), b"new encrypted bytes");
        assert_eq!(fs::read(&target).unwrap(), b"new encrypted bytes");
        assert_eq!(
            fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(fs::read_dir(backup_directory).unwrap().count(), 1);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn replacement_clears_inherited_acl_when_original_has_none() {
        use std::{os::unix::fs::PermissionsExt, process::Command};
        let fixture = Fixture::new();
        let path = fixture.0.join("backup.qubic-wallet");
        fs::write(&path, b"original encrypted bytes").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(Command::new("/bin/chmod")
            .args(["+a", "everyone allow read,file_inherit"])
            .arg(&fixture.0)
            .status()
            .unwrap()
            .success());
        let inherited = fixture.0.join("inherited-acl-check");
        fs::write(&inherited, b"synthetic").unwrap();
        let inherited_acl = Command::new("/bin/ls")
            .arg("-le")
            .arg(&inherited)
            .output()
            .unwrap();
        assert!(String::from_utf8(inherited_acl.stdout)
            .unwrap()
            .contains("inherited"));
        write(
            &path,
            &fixture.storage(),
            b"new encrypted bytes",
            WriteMode::Replace,
        )
        .unwrap();
        let output = Command::new("/bin/ls")
            .arg("-le")
            .arg(&path)
            .output()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(String::from_utf8(output.stdout).unwrap().lines().count(), 1);
        assert_eq!(fs::read(path).unwrap(), b"new encrypted bytes");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn replacement_preserves_owner_group_and_acl() {
        use std::{os::unix::fs::MetadataExt, process::Command};
        let fixture = Fixture::new();
        let path = fixture.0.join("backup.qubic-wallet");
        fs::write(&path, b"original encrypted bytes").unwrap();
        assert!(Command::new("/bin/chmod")
            .args(["+a", "everyone deny read"])
            .arg(&path)
            .status()
            .unwrap()
            .success());
        let before = fs::metadata(&path).unwrap();
        assert_eq!(
            fs::read(&path).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        let acl = || {
            let output = Command::new("/bin/ls")
                .arg("-le")
                .arg(&path)
                .output()
                .unwrap();
            assert!(output.status.success());
            String::from_utf8(output.stdout)
                .unwrap()
                .lines()
                .skip(1)
                .collect::<Vec<_>>()
                .join("\n")
        };
        let previous_acl = acl();
        assert!(!previous_acl.is_empty());
        write(
            &path,
            &fixture.storage(),
            b"new encrypted bytes",
            WriteMode::Replace,
        )
        .unwrap();
        let after = fs::metadata(&path).unwrap();
        assert_eq!((after.uid(), after.gid()), (before.uid(), before.gid()));
        assert_eq!(acl(), previous_acl);
        assert_eq!(
            fs::read(&path).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert!(Command::new("/bin/chmod")
            .arg("-N")
            .arg(&path)
            .status()
            .unwrap()
            .success());
        assert_eq!(fs::read(&path).unwrap(), b"new encrypted bytes");
    }

    #[cfg(unix)]
    #[test]
    fn refuses_storage_through_parent_and_file_symlinks() {
        use std::os::unix::fs::symlink;
        let fixture = Fixture::new();
        let target = fixture.storage().join("settings.json");
        fs::write(&target, b"saved wallet").unwrap();
        let alias = fixture.0.join("backup.qubic-wallet");
        symlink(&target, &alias).unwrap();
        let parent_alias = fixture.0.join("wallet-alias");
        symlink(fixture.storage(), &parent_alias).unwrap();
        for path in [&alias, &parent_alias.join("settings.json")] {
            for mode in [WriteMode::CreateNew, WriteMode::Replace] {
                assert!(write(path, &fixture.storage(), b"wallet", mode)
                    .unwrap_err()
                    .contains("reserved"));
                assert_eq!(fs::read(&target).unwrap(), b"saved wallet");
            }
        }
        let dangling = fixture.0.join("pending-backup.qubic-wallet");
        symlink(fixture.storage().join("settings.tmp"), &dangling).unwrap();
        assert!(write(&dangling, &fixture.storage(), b"wallet", WriteMode::Replace).is_err());
        assert!(!fixture.storage().join("settings.tmp").exists());
    }

    #[cfg(unix)]
    #[test]
    fn refuses_managed_wallets_and_their_file_and_directory_aliases() {
        use std::os::unix::fs::symlink;
        let fixture = Fixture::new();
        let managed = fixture.storage().join("wallets");
        fs::create_dir(&managed).unwrap();
        let target = managed.join("Trading-wallet.qubic-wallet");
        fs::write(&target, b"managed ciphertext").unwrap();
        let alias = fixture.0.join("file-alias.qubic-wallet");
        symlink(&target, &alias).unwrap();
        let hardlink = fixture.0.join("hardlink.qubic-wallet");
        fs::hard_link(&target, &hardlink).unwrap();
        let folder_alias = fixture.0.join("folder-alias");
        symlink(&managed, &folder_alias).unwrap();
        for path in [
            target.clone(),
            managed.join("new.qubic-wallet"),
            alias,
            hardlink,
            folder_alias.join("new.qubic-wallet"),
        ] {
            for mode in [WriteMode::CreateNew, WriteMode::Replace] {
                assert!(write(&path, &fixture.storage(), b"new", mode)
                    .unwrap_err()
                    .contains("reserved"));
                assert_eq!(fs::read(&target).unwrap(), b"managed ciphertext");
            }
        }
        let settings = fixture.storage().join("settings.json");
        fs::write(&settings, b"metadata").unwrap();
        let alias = fixture.0.join("settings-hardlink.qubic-wallet");
        fs::hard_link(&settings, &alias).unwrap();
        assert!(
            write(&alias, &fixture.storage(), b"new", WriteMode::Replace)
                .unwrap_err()
                .contains("reserved")
        );
    }
}
