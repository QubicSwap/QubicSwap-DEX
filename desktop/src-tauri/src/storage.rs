//! Public wallet settings and one encrypted file per wallet.

use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::Write,
    path::{Component, Path, PathBuf},
};

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub identity: String,
    pub name: String,
    pub watch_only: bool,
    pub wallet_id: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct WalletInfo {
    pub id: String,
    pub name: String,
    pub format: String,
    pub file_name: String,
    pub file_hash: String,
}

#[derive(Clone, Default)]
#[cfg_attr(test, derive(Serialize))]
pub struct WalletData {
    pub wallets: Vec<WalletInfo>,
    pub accounts: Vec<Account>,
    pub active_identity: Option<String>,
    pub active_wallet_id: Option<String>,
    pub wallet_data: HashMap<String, String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedSettings {
    wallet: WalletSettings,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WalletSettings {
    wallets: Vec<WalletInfo>,
    accounts: Vec<Account>,
    active_identity: Option<String>,
    active_wallet_id: Option<String>,
}

fn validate_selection(data: &WalletData) -> Result<(), String> {
    let ids: HashSet<_> = data.wallets.iter().map(|wallet| &wallet.id).collect();
    if ids.len() != data.wallets.len()
        || data
            .accounts
            .iter()
            .any(|account| !ids.contains(&account.wallet_id))
    {
        return Err("Invalid wallet references".into());
    }
    if data.active_identity.is_some() != data.active_wallet_id.is_some()
        || data.active_identity.as_ref().is_some_and(|identity| {
            !data.accounts.iter().any(|account| {
                &account.identity == identity
                    && Some(&account.wallet_id) == data.active_wallet_id.as_ref()
            })
        })
    {
        return Err("Invalid wallet selection".into());
    }
    Ok(())
}

fn validate_filename(file_name: &str) -> Result<(), String> {
    let mut components = Path::new(file_name).components();
    if !matches!(components.next(), Some(Component::Normal(_)))
        || components.next().is_some()
        || file_name.contains('\\')
        || !file_name.ends_with(".qubic-wallet")
    {
        return Err("Invalid managed wallet filename".into());
    }
    Ok(())
}

/// Resolve only a native-owned basename inside the managed wallet directory.
pub fn managed_wallet_path(directory: &Path, wallet: &WalletInfo) -> Result<PathBuf, String> {
    validate_filename(&wallet.file_name)?;
    let folder = managed_wallet_folder(directory)?;
    let path = folder.join(&wallet.file_name);
    if fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.is_symlink()) {
        return Err("Managed wallet paths cannot be symbolic links".into());
    }
    Ok(path)
}

fn managed_wallet_folder(directory: &Path) -> Result<PathBuf, String> {
    let folder = directory.join("wallets");
    if fs::symlink_metadata(&folder).is_ok_and(|metadata| metadata.is_symlink()) {
        return Err("Managed wallet paths cannot be symbolic links".into());
    }
    Ok(folder)
}

pub fn ciphertext_hash(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub fn read_wallet_file(directory: &Path, wallet: &WalletInfo) -> Result<Vec<u8>, String> {
    crate::input::read_wallet_file(&managed_wallet_path(directory, wallet)?)
}

fn wallet_file_stem(name: &str) -> String {
    let name: String = name
        .chars()
        .take(48)
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == '_' {
                character
            } else {
                '-'
            }
        })
        .collect();
    let name = name.trim_matches('-');
    if name.is_empty() {
        "Wallet".into()
    } else {
        name.into()
    }
}

/// Reserve listed filenames even when their files are missing.
fn clean_wallet_filename(
    directory: &Path,
    wallet: &WalletInfo,
    reserved: &HashSet<String>,
) -> Result<String, String> {
    let folder = managed_wallet_folder(directory)?;
    let occupied: HashSet<_> = fs::read_dir(&folder)
        .map_err(|error| format!("Could not list wallet files: {error}"))?
        .map(|entry| entry.map(|entry| entry.file_name().to_string_lossy().to_ascii_lowercase()))
        .collect::<Result<_, _>>()
        .map_err(|error| format!("Could not list wallet files: {error}"))?;
    let stem = wallet_file_stem(&wallet.name);
    // Windows reserves these names even with a file extension.
    let upper = stem.to_ascii_uppercase();
    let stem = if matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ["COM", "LPT"].iter().any(|prefix| {
            upper.strip_prefix(prefix).is_some_and(|number| {
                number.len() == 1 && matches!(number.as_bytes()[0], b'1'..=b'9')
            })
        }) {
        format!("_{stem}")
    } else {
        stem
    };
    for number in 1u64.. {
        let name = if number == 1 {
            format!("{stem}.qubic-wallet")
        } else {
            format!("{stem}-{number}.qubic-wallet")
        };
        let key = name.to_ascii_lowercase();
        if reserved.contains(&key) {
            continue;
        }
        if !occupied.contains(&key) {
            return Ok(name);
        }
    }
    Err("No available wallet filename".into())
}

/// Create a separate encrypted wallet before adding it to settings.
pub fn create_wallet_file(
    directory: &Path,
    listed: &[WalletInfo],
    wallet: &mut WalletInfo,
    bytes: &[u8],
) -> Result<(), String> {
    let mut prepared = wallet.clone();
    let folder = managed_wallet_folder(directory)?;
    fs::create_dir_all(folder).map_err(|_| "Could not create wallet storage")?;
    let reserved = listed
        .iter()
        .map(|wallet| wallet.file_name.to_ascii_lowercase())
        .collect();
    prepared.file_name = clean_wallet_filename(directory, wallet, &reserved)?;
    let path = managed_wallet_path(directory, &prepared)?;
    crate::wallet_file::write_managed(&path, bytes, crate::wallet_file::WriteMode::CreateNew)?;
    prepared.file_hash = ciphertext_hash(bytes);
    *wallet = prepared;
    Ok(())
}

/// Replace one wallet without rewriting any other encrypted file.
pub fn replace_wallet_file(
    directory: &Path,
    wallet: &mut WalletInfo,
    bytes: &[u8],
) -> Result<(), String> {
    let path = managed_wallet_path(directory, wallet)?;
    crate::wallet_file::replace_managed(&path, bytes, &wallet.file_hash)?;
    wallet.file_hash = ciphertext_hash(bytes);
    Ok(())
}

pub fn remove_wallet_file(directory: &Path, wallet: &WalletInfo) -> Result<(), String> {
    fs::remove_file(managed_wallet_path(directory, wallet)?)
        .map_err(|error| format!("Could not remove managed wallet file: {error}"))
}

impl WalletData {
    /// Load public settings and cache only the wallet files with matching ciphertext.
    pub fn load(directory: &Path) -> Result<Option<Self>, String> {
        fs::create_dir_all(directory).map_err(|_| "Could not create wallet storage")?;
        let settings_path = directory.join("settings.json");
        match fs::symlink_metadata(&settings_path) {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err("Could not locate wallet settings".into()),
        }
        let bytes = fs::read(settings_path).map_err(|_| "Could not read wallet settings")?;
        let saved: SavedSettings =
            serde_json::from_slice(&bytes).map_err(|_| "Invalid wallet settings")?;
        let mut data = Self {
            wallets: saved.wallet.wallets,
            accounts: saved.wallet.accounts,
            active_identity: saved.wallet.active_identity,
            active_wallet_id: saved.wallet.active_wallet_id,
            wallet_data: HashMap::new(),
        };
        validate_selection(&data)?;
        let mut filenames = HashSet::new();
        for wallet in &data.wallets {
            validate_filename(&wallet.file_name)?;
            if !filenames.insert(wallet.file_name.to_ascii_lowercase()) {
                return Err("Duplicate managed wallet filename".into());
            }
            if let Ok(bytes) = read_wallet_file(directory, wallet) {
                if ciphertext_hash(&bytes) == wallet.file_hash {
                    data.wallet_data
                        .insert(wallet.id.clone(), STANDARD.encode(bytes));
                }
            }
        }
        Ok(Some(data))
    }

    /// Atomically replace public settings without touching encrypted wallet files.
    pub fn save(&self, directory: &Path) -> Result<(), String> {
        validate_selection(self)?;
        let mut filenames = HashSet::new();
        for wallet in &self.wallets {
            validate_filename(&wallet.file_name)?;
            if !filenames.insert(wallet.file_name.to_ascii_lowercase())
                || wallet.file_hash.len() != 64
            {
                return Err("Invalid managed wallet metadata".into());
            }
        }
        let bytes = serde_json::to_vec(&SavedSettings {
            wallet: WalletSettings {
                wallets: self.wallets.clone(),
                accounts: self.accounts.clone(),
                active_identity: self.active_identity.clone(),
                active_wallet_id: self.active_wallet_id.clone(),
            },
        })
        .map_err(|_| "Could not encode wallet settings")?;
        let mut options = fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(directory.join("settings.tmp"))
            .map_err(|_| "Could not save wallet settings")?;
        file.write_all(&bytes)
            .and_then(|_| file.sync_all())
            .map_err(|_| "Could not save wallet settings")?;
        fs::rename(
            directory.join("settings.tmp"),
            directory.join("settings.json"),
        )
        .map_err(|_| "Could not save wallet settings")?;
        crate::wallet_file::sync_directory(directory)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn data() -> WalletData {
        WalletData {
            wallets: vec![WalletInfo {
                id: "wallet".into(),
                name: "Wallet".into(),
                format: "v3".into(),
                file_name: String::new(),
                file_hash: String::new(),
            }],
            accounts: vec![Account {
                identity: "synthetic identity".into(),
                name: "Account".into(),
                watch_only: false,
                wallet_id: "wallet".into(),
            }],
            active_identity: Some("synthetic identity".into()),
            active_wallet_id: Some("wallet".into()),
            wallet_data: HashMap::from([(
                "wallet".into(),
                STANDARD.encode(b"synthetic ciphertext"),
            )]),
        }
    }
    fn temporary_directory() -> PathBuf {
        let directory = std::env::temp_dir().join(format!(
            "qubicswap-storage-{}-{}",
            std::process::id(),
            u64::from_ne_bytes(crate::keys::random_bytes().unwrap())
        ));
        fs::create_dir_all(&directory).unwrap();
        directory
    }

    #[test]
    fn settings_use_wallet_keys_and_never_rewrite_wallet_files() {
        let directory = temporary_directory();
        assert!(WalletData::load(&directory).unwrap().is_none());
        let mut original = data();
        let ciphertext = STANDARD.decode(&original.wallet_data["wallet"]).unwrap();
        create_wallet_file(&directory, &[], &mut original.wallets[0], &ciphertext).unwrap();
        original.save(&directory).unwrap();

        let settings_path = directory.join("settings.json");
        let saved = fs::read(&settings_path).unwrap();
        let settings: serde_json::Value = serde_json::from_slice(&saved).unwrap();
        assert_eq!(
            settings["wallet"],
            serde_json::json!({
                "wallets": original.wallets,
                "accounts": [{
                    "identity": "synthetic identity",
                    "name": "Account",
                    "watchOnly": false,
                    "walletId": "wallet"
                }],
                "activeIdentity": "synthetic identity",
                "activeWalletId": "wallet"
            })
        );
        let loaded = WalletData::load(&directory).unwrap().unwrap();
        assert_eq!(loaded.wallet_data, original.wallet_data);

        let path = managed_wallet_path(&directory, &loaded.wallets[0]).unwrap();
        fs::write(&path, b"externally changed encrypted wallet").unwrap();
        loaded.save(&directory).unwrap();
        assert_eq!(
            fs::read(&path).unwrap(),
            b"externally changed encrypted wallet"
        );
        let changed = WalletData::load(&directory).unwrap().unwrap();
        assert!(changed.wallet_data.is_empty());
        assert_eq!(changed.accounts.len(), 1);
        fs::remove_file(&path).unwrap();
        assert!(WalletData::load(&directory).unwrap().is_some());
        assert!(!path.exists());

        for (key, value) in [
            ("activeWalletId", serde_json::json!("missing")),
            (
                "accounts",
                serde_json::json!([{
                    "identity": "synthetic identity",
                    "name": "Account",
                    "watchOnly": false,
                    "walletId": "missing"
                }]),
            ),
        ] {
            let mut invalid = settings.clone();
            invalid["wallet"][key] = value;
            let bytes = serde_json::to_vec(&invalid).unwrap();
            fs::write(&settings_path, &bytes).unwrap();
            assert!(WalletData::load(&directory).is_err());
            assert_eq!(fs::read(&settings_path).unwrap(), bytes);
        }
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn managed_filenames_are_native_basenames_and_replacement_updates_only_its_file() {
        let directory = temporary_directory();
        let mut wallet = data().wallets.remove(0);
        wallet.name = "../../Trading / wallet".into();
        create_wallet_file(&directory, &[], &mut wallet, b"first ciphertext").unwrap();
        let path = managed_wallet_path(&directory, &wallet).unwrap();
        assert_eq!(path.parent(), Some(directory.join("wallets").as_path()));
        assert_eq!(wallet.file_name, "Trading---wallet.qubic-wallet");
        assert_eq!(wallet.file_hash, ciphertext_hash(b"first ciphertext"));
        replace_wallet_file(&directory, &mut wallet, b"replacement ciphertext").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"replacement ciphertext");
        assert_eq!(wallet.file_hash, ciphertext_hash(b"replacement ciphertext"));
        fs::write(&path, b"external replacement").unwrap();
        assert!(
            replace_wallet_file(&directory, &mut wallet, b"stale update")
                .unwrap_err()
                .contains("changed")
        );
        assert_eq!(fs::read(&path).unwrap(), b"external replacement");
        assert_eq!(wallet.file_hash, ciphertext_hash(b"replacement ciphertext"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        for name in [
            "../outside.qubic-wallet",
            "/outside.qubic-wallet",
            "nested/outside.qubic-wallet",
            "settings.json",
            "nested\\outside.qubic-wallet",
        ] {
            wallet.file_name = name.into();
            assert!(managed_wallet_path(&directory, &wallet).is_err());
        }
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn clean_names_reserve_missing_listings_and_retained_files_without_overwriting() {
        let directory = temporary_directory();
        let mut first = data().wallets.remove(0);
        create_wallet_file(&directory, &[], &mut first, b"first").unwrap();
        assert_eq!(first.file_name, "Wallet.qubic-wallet");
        fs::remove_file(managed_wallet_path(&directory, &first).unwrap()).unwrap();
        let retained = directory.join("wallets/WALLET-2.qubic-wallet");
        fs::write(&retained, b"retained unlisted copy").unwrap();
        let mut duplicate = first.clone();
        duplicate.id = "other-id".into();
        duplicate.name = "wallet".into();
        create_wallet_file(&directory, &[first], &mut duplicate, b"second").unwrap();
        assert_eq!(duplicate.file_name, "wallet-3.qubic-wallet");
        assert_eq!(fs::read(&retained).unwrap(), b"retained unlisted copy");
        assert_eq!(read_wallet_file(&directory, &duplicate).unwrap(), b"second");
        let mut windows_name = duplicate;
        windows_name.name = "CON".into();
        create_wallet_file(&directory, &[], &mut windows_name, b"third").unwrap();
        assert_eq!(windows_name.file_name, "_CON.qubic-wallet");
        fs::remove_dir_all(directory).unwrap();
    }
}
