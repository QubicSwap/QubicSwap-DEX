//! Wallet plaintext and keys live only in scoped protected allocations. Numeric seed JSON is
//! borrowed as RawValue rather than copied into serde_json::Value. Argon2's large work area
//! is Zeroizing. Native signing explicitly wipes its named scratch arrays; compiler-created
//! stack spills/register copies and cryptographic crate scratch remain outside that guarantee.

use crate::keys::random_bytes as random;
use crate::{
    keys,
    secure_memory::{FragmentedKey, ProtectedBytes},
};
use aes_gcm::{aead::AeadInPlace, Aes256Gcm, KeyInit, Nonce, Tag};
use argon2::{Algorithm, Argon2, Params, Version};
use hkdf::Hkdf;
use serde::{
    de::{DeserializeSeed, MapAccess, Visitor},
    ser::{SerializeMap, SerializeSeq},
    Deserialize, Serialize, Serializer,
};
use serde_json::{json, value::RawValue, Map, Value};
use sha2::Sha256;
use std::{
    fmt,
    io::{self, Write},
};
use zeroize::Zeroizing;

#[path = "dotnet_import.rs"]
mod dotnet;
#[path = "legacy_import.rs"]
mod legacy;

#[derive(Clone, PartialEq, Eq)]
pub struct Account {
    pub identity: String,
    pub name: String,
    pub watch_only: bool,
}

/// A temporary password-derived key for one encrypted backup.
pub struct ExportKey {
    salt: [u8; 32],
    key: ProtectedBytes,
}
impl ExportKey {
    pub fn derive(password: &str) -> Result<Self, String> {
        if password.is_empty() {
            return Err("Export password is required".into());
        }
        let salt = random()?;
        let key = derive(password, &salt)?;
        Ok(Self { salt, key })
    }
}

pub struct Unlocked {
    ciphertext: Vec<u8>,
    key: FragmentedKey,
    accounts: Vec<Account>,
}

// Borrow secret JSON strings where possible and wipe owned, unescaped copies.
enum SecretString<'a> {
    Borrowed(&'a str),
    Owned(Zeroizing<String>),
}
impl SecretString<'_> {
    fn as_str(&self) -> &str {
        match self {
            Self::Borrowed(value) => value,
            Self::Owned(value) => value,
        }
    }
}
impl<'de: 'a, 'a> Deserialize<'de> for SecretString<'a> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct StringVisitor;
        impl<'de> Visitor<'de> for StringVisitor {
            type Value = SecretString<'de>;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a secret JSON string")
            }
            fn visit_borrowed_str<E: serde::de::Error>(
                self,
                value: &'de str,
            ) -> Result<Self::Value, E> {
                Ok(SecretString::Borrowed(value))
            }
            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Self::Value, E> {
                Ok(SecretString::Owned(Zeroizing::new(value.to_owned())))
            }
            fn visit_string<E: serde::de::Error>(self, value: String) -> Result<Self::Value, E> {
                Ok(SecretString::Owned(Zeroizing::new(value)))
            }
        }
        deserializer.deserialize_str(StringVisitor)
    }
}
#[derive(Deserialize, Serialize)]
struct Entry<'a> {
    #[serde(
        rename = "encryptedSeed",
        borrow,
        skip_serializing_if = "Option::is_none"
    )]
    secret: Option<&'a RawValue>,
    #[serde(flatten)]
    details: Map<String, Value>,
}

#[derive(Deserialize, Serialize)]
struct Payload<'a> {
    version: u8,
    #[serde(borrow)]
    seeds: Vec<Entry<'a>>,
    metadata: Value,
    #[serde(flatten)]
    extra: Map<String, Value>,
}

fn derive_argon2(password: &str, salt: &[u8], lanes: u32) -> Result<ProtectedBytes, String> {
    let mut master = ProtectedBytes::allocate(32)?;
    let params = Params::new(65536, 3, lanes, Some(32)).map_err(|_| "Invalid Argon2 parameters")?;
    let mut memory = Zeroizing::new(vec![argon2::Block::default(); params.block_count()]);
    master.with_write(|master| {
        Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
            .hash_password_into_with_memory(password.as_bytes(), salt, master, &mut memory)
            .map_err(|_| "Key derivation failed".into())
    })?;
    drop(memory);
    Ok(master)
}

pub fn derive(password: &str, salt: &[u8]) -> Result<ProtectedBytes, String> {
    let mut master = derive_argon2(password, salt, 4)?;
    let mut key = ProtectedBytes::allocate(32)?;
    master.with_read(|master| {
        key.with_write(|key| {
            Hkdf::<Sha256>::new(None, master)
                .expand(b"enc_key", key)
                .map_err(|_| "Key derivation failed".into())
        })
    })?;
    Ok(key)
}

fn pbkdf(password: &str, salt: &[u8]) -> Result<ProtectedBytes, String> {
    let mut key = ProtectedBytes::allocate(32)?;
    key.with_write(|key| {
        pbkdf2::pbkdf2_hmac::<Sha256>(password.as_bytes(), salt, 100000, key);
        Ok(())
    })?;
    Ok(key)
}

fn decrypt(
    key: &[u8],
    iv: &[u8],
    data: &[u8],
    tag: &[u8],
    aad: &[u8],
) -> Result<ProtectedBytes, String> {
    if iv.len() != 12 || tag.len() != 16 {
        return Err("Invalid wallet IV or tag".into());
    }
    let mut plain = ProtectedBytes::from_slice(data)?;
    plain.with_write(|plain| {
        Aes256Gcm::new_from_slice(key)
            .map_err(|_| "Invalid key")?
            .decrypt_in_place_detached(Nonce::from_slice(iv), aad, plain, Tag::from_slice(tag))
            .map_err(|_| "Wrong password or corrupt profile file".into())
    })?;
    Ok(plain)
}

// Encryption consumes the protected plaintext, so its bytes are ciphertext before copying out.
fn encrypt(
    key: &[u8],
    iv: &[u8],
    mut plain: ProtectedBytes,
    aad: &[u8],
) -> Result<Vec<u8>, String> {
    if iv.len() != 12 {
        return Err("Invalid wallet IV".into());
    }
    let tag = plain.with_write(|plain| {
        Aes256Gcm::new_from_slice(key)
            .map_err(|_| "Invalid key")?
            .encrypt_in_place_detached(Nonce::from_slice(iv), aad, plain)
            .map_err(|_| "Wallet encryption failed".into())
    })?;
    plain.with_read(|cipher| {
        let mut data = Vec::with_capacity(cipher.len() + 16);
        data.extend_from_slice(cipher);
        data.extend_from_slice(&tag);
        Ok(data)
    })
}

fn decrypt_v3(data: &[u8], key: &[u8]) -> Result<ProtectedBytes, String> {
    if data.len() < 61 || data[0] != 3 {
        return Err("Truncated v3 profile file".into());
    }
    decrypt(key, &data[33..45], &data[61..], &data[45..61], &[3])
}

fn encode_v3(key: &[u8], salt: &[u8; 32], plain: ProtectedBytes) -> Result<Vec<u8>, String> {
    let iv: [u8; 12] = random()?;
    let cipher = encrypt(key, &iv, plain, &[3])?;
    let body_len = cipher.len() - 16;
    let mut data = Vec::with_capacity(61 + body_len);
    data.push(3);
    data.extend_from_slice(salt);
    data.extend_from_slice(&iv);
    data.extend_from_slice(&cipher[body_len..]);
    data.extend_from_slice(&cipher[..body_len]);
    Ok(data)
}

struct CountWriter(usize);
impl Write for CountWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 = self
            .0
            .checked_add(bytes.len())
            .ok_or_else(|| io::Error::other("Wallet is too large"))?;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
struct ProtectedWriter<'a> {
    bytes: &'a mut [u8],
    offset: usize,
}
impl Write for ProtectedWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let end = self
            .offset
            .checked_add(bytes.len())
            .ok_or_else(|| io::Error::other("Wallet is too large"))?;
        let output = self
            .bytes
            .get_mut(self.offset..end)
            .ok_or_else(|| io::Error::other("Wallet size changed during encoding"))?;
        output.copy_from_slice(bytes);
        self.offset = end;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn serialize_protected(value: &impl Serialize) -> Result<ProtectedBytes, String> {
    let mut count = CountWriter(0);
    serde_json::to_writer(&mut count, value).map_err(|_| "Could not size wallet payload")?;
    let mut plain = ProtectedBytes::allocate(count.0)?;
    plain.with_write(|bytes| {
        let mut writer = ProtectedWriter { bytes, offset: 0 };
        serde_json::to_writer(&mut writer, value).map_err(|_| "Could not encode wallet payload")?;
        if writer.offset != count.0 {
            return Err("Wallet size changed during encoding".into());
        }
        Ok(())
    })?;
    Ok(plain)
}

fn parse_payload(bytes: &[u8]) -> Result<Payload<'_>, String> {
    let payload: Payload<'_> =
        serde_json::from_slice(bytes).map_err(|_| "Malformed wallet payload")?;
    if payload.version != 3
        || !payload.metadata.is_object()
        || payload.metadata["schemaVersion"] != 3
    {
        return Err("Invalid v3 wallet metadata or version".into());
    }
    Ok(payload)
}

// Decode each integer directly into the same protected 55-byte scratch allocation. Neither
// serde Value nor a regular Vec ever holds the numeric seed or its reconstructed bytes.
struct SeedDecoder<'a>(&'a mut [u8]);
impl<'de> DeserializeSeed<'de> for SeedDecoder<'_> {
    type Value = ();
    fn deserialize<D: serde::Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_map(self)
    }
}
impl<'de> Visitor<'de> for SeedDecoder<'_> {
    type Value = ();
    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("55 indexed seed bytes")
    }
    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<(), M::Error> {
        let mut seen = [false; 55];
        while let Some((index, byte)) = map.next_entry::<String, u8>()? {
            let i: usize = index
                .parse()
                .map_err(|_| serde::de::Error::custom("Invalid seed index"))?;
            if i >= 55 || index != i.to_string() || seen[i] {
                return Err(serde::de::Error::custom("Invalid seed index"));
            }
            self.0[i] = byte;
            seen[i] = true;
        }
        if !seen.iter().all(|seen| *seen) {
            return Err(serde::de::Error::custom("Invalid seed length"));
        }
        Ok(())
    }
}
fn decode_seed(raw: &RawValue, scratch: &mut ProtectedBytes) -> Result<(), String> {
    scratch.with_write(|bytes| {
        let mut decoder = serde_json::Deserializer::from_str(raw.get());
        SeedDecoder(bytes)
            .deserialize(&mut decoder)
            .map_err(|_| "Invalid v3 seed encoding")?;
        decoder.end().map_err(|_| "Invalid v3 seed encoding".into())
    })
}

fn account(details: &Map<String, Value>) -> Result<Account, String> {
    let identity = details
        .get("publicId")
        .and_then(Value::as_str)
        .ok_or("Missing wallet identity")?
        .to_owned();
    keys::decode_identity(&identity)?;
    Ok(Account {
        identity,
        name: details
            .get("alias")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        watch_only: details.get("isOnlyWatch") == Some(&Value::Bool(true)),
    })
}
fn validate_seed(identity: &str, seed: &mut ProtectedBytes) -> Result<(), String> {
    seed.with_read(|seed| {
        if keys::identity(&keys::public_key(seed)?) != identity {
            return Err("Wallet seed does not match its public identity".into());
        }
        Ok(())
    })
}
fn validate_payload(payload: &Payload<'_>) -> Result<Vec<Account>, String> {
    let mut scratch = ProtectedBytes::allocate(55)?;
    let mut accounts = Vec::with_capacity(payload.seeds.len());
    for entry in &payload.seeds {
        let account = account(&entry.details)?;
        if !account.watch_only {
            decode_seed(entry.secret.ok_or("Missing wallet seed")?, &mut scratch)?;
            validate_seed(&account.identity, &mut scratch)?;
            scratch.with_write(|bytes| {
                bytes.fill(0);
                Ok(())
            })?;
        }
        accounts.push(account);
    }
    Ok(accounts)
}

// Keep the wallet's UTC offset and millisecond, microsecond or nanosecond precision.
fn timestamp() -> String {
    let now = time::OffsetDateTime::now_utc();
    let mut stamp = format!(
        "{}T{:02}:{:02}:{:02}",
        now.date(),
        now.hour(),
        now.minute(),
        now.second()
    );
    let nanos = now.nanosecond();
    if nanos != 0 {
        let fraction = format!("{nanos:09}");
        stamp.push('.');
        stamp.push_str(fraction.trim_end_matches("000"));
    }
    stamp.push_str("+00:00");
    stamp
}

fn metadata() -> Value {
    json!({"createdAt":timestamp(),"updatedAt":timestamp(),"appVersion":"QubicSwap Desktop 0.1.0","schemaVersion":3})
}
struct SeedNumbers<'a>(&'a [u8]);
impl Serialize for SeedNumbers<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (i, byte) in self.0.iter().enumerate() {
            map.serialize_entry(&i.to_string(), byte)?;
        }
        map.end()
    }
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct NewEntry<'a> {
    public_id: &'a str,
    alias: &'a str,
    is_only_watch: bool,
    taint_status: u8,
    created_at: String,
    encrypted_seed: SeedNumbers<'a>,
}
struct AddedEntries<'a, 'b> {
    existing: &'a [Entry<'b>],
    added: NewEntry<'a>,
}
impl Serialize for AddedEntries<'_, '_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut entries = serializer.serialize_seq(Some(self.existing.len() + 1))?;
        for entry in self.existing {
            entries.serialize_element(entry)?;
        }
        entries.serialize_element(&self.added)?;
        entries.end()
    }
}
#[derive(Serialize)]
struct WrittenPayload<'a, T: Serialize> {
    version: u8,
    seeds: T,
    metadata: &'a Value,
    #[serde(flatten)]
    extra: &'a Map<String, Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportFormat {
    V3,
    OfficialLegacy,
    DotNetV2,
}

impl ImportFormat {
    pub fn conversion_prompt(self) -> Option<(&'static str, &'static str, &'static str)> {
        match self {
            Self::V3 => None,
            Self::OfficialLegacy => Some((
                "Upgrade older wallet file to v3?",
                "v3 provides better password protection and preserves your wallets and their addresses. Your original file stays unchanged. Choose Upgrade to v3 to import, then save a v3 backup.",
                "Upgrade to v3",
            )),
            Self::DotNetV2 => Some((
                "Import Qubic.NET v2 wallet?",
                "Import seed accounts and watch-only addresses as wallets in a QubicSwap v3 profile with the same password. Your original file stays unchanged. Contacts, send templates and network-use history are not imported. Save and verify a v3 backup after importing.",
                "Import as v3",
            )),
        }
    }
}

/// Identify public format bytes before requesting conversion consent or deriving keys.
pub fn import_format(data: &[u8]) -> Result<ImportFormat, String> {
    if data.first() == Some(&3) {
        return Ok(ImportFormat::V3);
    }
    if dotnet::is_format(data) {
        return Ok(ImportFormat::DotNetV2);
    }
    if legacy::is_format(data) {
        return Ok(ImportFormat::OfficialLegacy);
    }
    Err("Unsupported backup file format".into())
}

/// Decode an import after the caller obtains any required native conversion consent.
pub fn import(data: &[u8], password: &str) -> Result<Unlocked, String> {
    match import_format(data)? {
        ImportFormat::V3 => unlock(data, password),
        ImportFormat::OfficialLegacy => legacy::unlock(data, password),
        ImportFormat::DotNetV2 => dotnet::unlock(data, password),
    }
}

/// Stored wallets are v3. Reject other formats before any password-derived work.
pub fn unlock(data: &[u8], password: &str) -> Result<Unlocked, String> {
    if data.first() != Some(&3) {
        return Err("Profile files must use v3 format".into());
    }
    if data.len() < 61 {
        return Err("Truncated v3 profile file".into());
    }
    let mut secret = derive(password, &data[1..33])?;
    let mut plain = secret.with_read(|key| decrypt_v3(data, key))?;
    let accounts = plain.with_read(|bytes| validate_payload(&parse_payload(bytes)?))?;
    drop(plain);
    let key = FragmentedKey::from_secret(&mut secret)?;
    Ok(Unlocked {
        ciphertext: data.to_vec(),
        key,
        accounts,
    })
}

pub fn new(password: &str, mut seed: ProtectedBytes, name: String) -> Result<Unlocked, String> {
    if password.is_empty() {
        return Err("Profile password is required".into());
    }
    let identity = seed.with_read(|seed| Ok(keys::identity(&keys::public_key(seed)?)))?;
    let account = Account {
        identity,
        name,
        watch_only: false,
    };
    let created_at = timestamp();
    let salt = random()?;
    let mut secret = derive(password, &salt)?;
    let plain = seed.with_read(|seed| {
        serialize_protected(&WrittenPayload {
            version: 3,
            seeds: [NewEntry {
                public_id: &account.identity,
                alias: &account.name,
                is_only_watch: false,
                taint_status: 0,
                created_at,
                encrypted_seed: SeedNumbers(seed),
            }],
            metadata: &metadata(),
            extra: &Map::new(),
        })
    })?;
    drop(seed);
    let ciphertext = secret.with_read(|key| encode_v3(key, &salt, plain))?;
    let key = FragmentedKey::from_secret(&mut secret)?;
    Ok(Unlocked {
        ciphertext,
        key,
        accounts: vec![account],
    })
}

impl Unlocked {
    pub fn accounts(&self) -> &[Account] {
        &self.accounts
    }
    pub fn encode(&self) -> Vec<u8> {
        self.ciphertext.clone()
    }

    fn plaintext(&mut self) -> Result<ProtectedBytes, String> {
        self.key.with_key(|key| decrypt_v3(&self.ciphertext, key))
    }

    /// Extract one validated account seed for a scoped native operation.
    pub fn seed(&mut self, identity: &str) -> Result<ProtectedBytes, String> {
        let mut plain = self.plaintext()?;
        let mut seed = plain.with_read(|plain| {
            let payload = parse_payload(plain)?;
            let entry = payload
                .seeds
                .iter()
                .find(|entry| {
                    entry.details.get("publicId").and_then(Value::as_str) == Some(identity)
                })
                .ok_or("Unknown wallet")?;
            if account(&entry.details)?.watch_only {
                return Err("Watch-only wallets have no seed".into());
            }
            let mut seed = ProtectedBytes::allocate(55)?;
            decode_seed(entry.secret.ok_or("Missing wallet seed")?, &mut seed)?;
            Ok(seed)
        })?;
        drop(plain);
        validate_seed(identity, &mut seed)?;
        Ok(seed)
    }

    pub fn sign(&mut self, identity: &str, bytes: &[u8]) -> Result<Vec<u8>, String> {
        let mut seed = self.seed(identity)?;
        seed.with_read(|seed| keys::sign(seed, bytes))
    }

    /// Builds an encrypted update without mutating the signer. Commit only after wallet save.
    pub fn prepare_account(
        &mut self,
        mut seed: ProtectedBytes,
        name: String,
    ) -> Result<(Vec<u8>, Account), String> {
        let identity = seed.with_read(|seed| Ok(keys::identity(&keys::public_key(seed)?)))?;
        let account = Account {
            identity,
            name,
            watch_only: false,
        };
        let created_at = timestamp();
        let mut original = self.plaintext()?;
        let updated = original.with_read(|plain| {
            let mut payload = parse_payload(plain)?;
            payload.metadata["updatedAt"] = json!(timestamp());
            seed.with_read(|seed| {
                serialize_protected(&WrittenPayload {
                    version: payload.version,
                    seeds: AddedEntries {
                        existing: &payload.seeds,
                        added: NewEntry {
                            public_id: &account.identity,
                            alias: &account.name,
                            is_only_watch: false,
                            taint_status: 0,
                            created_at,
                            encrypted_seed: SeedNumbers(seed),
                        },
                    },
                    metadata: &payload.metadata,
                    extra: &payload.extra,
                })
            })
        })?;
        drop(seed);
        drop(original);
        let salt: [u8; 32] = self.ciphertext[1..33]
            .try_into()
            .map_err(|_| "Truncated v3 profile file")?;
        let data = self.key.with_key(|key| encode_v3(key, &salt, updated))?;
        Ok((data, account))
    }

    pub fn commit_account(&mut self, data: Vec<u8>, account: Account) {
        self.ciphertext = data;
        self.accounts.push(account);
    }

    /// Rename one account without changing its seed or other wallet details.
    pub fn prepare_account_rename(
        &mut self,
        identity: &str,
        name: String,
    ) -> Result<(Vec<u8>, Account), String> {
        let index = self
            .accounts
            .iter()
            .position(|account| account.identity == identity)
            .ok_or("Unknown wallet")?;
        let mut renamed = self.accounts[index].clone();
        renamed.name = name;
        let mut original = self.plaintext()?;
        let updated = original.with_read(|plain| {
            let mut payload = parse_payload(plain)?;
            payload.seeds[index]
                .details
                .insert("alias".into(), json!(renamed.name));
            payload.metadata["updatedAt"] = json!(timestamp());
            serialize_protected(&payload)
        })?;
        drop(original);
        let salt: [u8; 32] = self.ciphertext[1..33]
            .try_into()
            .map_err(|_| "Truncated v3 profile file")?;
        let data = self.key.with_key(|key| encode_v3(key, &salt, updated))?;
        Ok((data, renamed))
    }

    pub fn commit_account_rename(&mut self, data: Vec<u8>, renamed: Account) {
        let account = self
            .accounts
            .iter_mut()
            .find(|account| account.identity == renamed.identity)
            .unwrap();
        *account = renamed;
        self.ciphertext = data;
    }

    /// Prepare removal without changing the saved wallet or retaining its plaintext.
    pub fn prepare_account_removal(
        &mut self,
        identity: &str,
    ) -> Result<(Vec<u8>, Account), String> {
        let index = self
            .accounts
            .iter()
            .position(|account| account.identity == identity)
            .ok_or("Unknown wallet")?;
        let removed = self.accounts[index].clone();
        let mut original = self.plaintext()?;
        let updated = original.with_read(|plain| {
            let mut payload = parse_payload(plain)?;
            payload.seeds.remove(index);
            payload.metadata["updatedAt"] = json!(timestamp());
            serialize_protected(&payload)
        })?;
        drop(original);
        let salt: [u8; 32] = self.ciphertext[1..33]
            .try_into()
            .map_err(|_| "Truncated v3 profile file")?;
        let data = self.key.with_key(|key| encode_v3(key, &salt, updated))?;
        Ok((data, removed))
    }

    pub fn export(&mut self, mut export: ExportKey) -> Result<Vec<u8>, String> {
        let plain = self.plaintext()?;
        export
            .key
            .with_read(|key| encode_v3(key, &export.salt, plain))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const PASSWORD: &str = "test1234";
    const LEGACY: &[u8] = include_bytes!("../tests/fixtures/official-legacy.qubic-vault");
    const V3: &[u8] = include_bytes!("../tests/fixtures/official-v3.qubic-vault");

    #[test]
    fn classifies_only_recognized_wallet_envelopes() {
        assert_eq!(import_format(LEGACY), Ok(ImportFormat::OfficialLegacy));
        assert_eq!(import_format(V3), Ok(ImportFormat::V3));
        let mut envelope: Value = serde_json::from_slice(LEGACY).unwrap();
        let cipher = envelope.as_object_mut().unwrap().remove("cipher").unwrap();
        envelope["ciphertext"] = cipher;
        assert_eq!(
            import_format(&serde_json::to_vec(&envelope).unwrap()),
            Ok(ImportFormat::OfficialLegacy)
        );
        for data in [
            b"".as_slice(),
            b"{}",
            b"[]",
            b"not a wallet",
            br#"{"salt":"bad","iv":"bad","cipher":"bad"}"#,
        ] {
            assert!(import_format(data).is_err());
        }
    }

    const DOTNET: &[u8] = include_bytes!("../tests/fixtures/dotnet-v2.dat");

    #[test]
    fn imports_dotnet_v2_accounts_watchlist_and_restores_as_v3() {
        assert_eq!(import_format(DOTNET), Ok(ImportFormat::DotNetV2));
        let (title, description, confirm) = ImportFormat::DotNetV2.conversion_prompt().unwrap();
        assert!(title.contains("Qubic.NET v2"));
        assert!(description.contains("same password"));
        assert!(description.contains("original file stays unchanged"));
        assert!(description.contains("network-use history are not imported"));
        assert_eq!(confirm, "Import as v3");
        assert!(ImportFormat::V3.conversion_prompt().is_none());

        let mut imported = import(DOTNET, PASSWORD).unwrap();
        assert_eq!(imported.accounts().len(), 3);
        for (i, (letter, name)) in [
            (b'a', "Main account"),
            (b'b', "Savings \"two\""),
            (b'c', "Watch only"),
        ]
        .into_iter()
        .enumerate()
        {
            let account = imported.accounts()[i].clone();
            assert_eq!(
                account.identity,
                keys::identity(&keys::public_key(&[letter; 55]).unwrap())
            );
            assert_eq!(account.name, name);
            assert_eq!(account.watch_only, i == 2);
            if account.watch_only {
                assert!(imported.seed(&account.identity).is_err());
            } else {
                imported
                    .seed(&account.identity)
                    .unwrap()
                    .with_read(|seed| {
                        assert_eq!(seed, &[letter; 55]);
                        Ok(())
                    })
                    .unwrap();
                assert_eq!(
                    imported.sign(&account.identity, &[1; 80]).unwrap(),
                    keys::sign(&[letter; 55], &[1; 80]).unwrap()
                );
            }
        }
        let encoded = imported.encode();
        assert_eq!(encoded[0], 3);
        let restored = unlock(&encoded, PASSWORD).unwrap();
        assert!(restored.accounts() == imported.accounts());
        let directory = std::env::temp_dir().join("qubicswap-native-wallet-tests");
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(directory.join("dotnet-migrated-v3.qubic-wallet"), encoded).unwrap();
    }

    #[test]
    fn dotnet_v2_rejects_wrong_password_tampering_and_file_selected_work_costs() {
        assert!(import(DOTNET, "wrong password").is_err());
        assert!(unlock(DOTNET, PASSWORD).is_err());
        let original: Value = serde_json::from_slice(DOTNET).unwrap();
        for (field, value) in [
            ("MemoryKiB", 2_000_000_000),
            ("TimeCost", 2_000_000_000),
            ("Parallelism", 4),
        ] {
            let mut changed = original.clone();
            changed["KdfParams"][field] = json!(value);
            let bytes = serde_json::to_vec(&changed).unwrap();
            assert!(import_format(&bytes).is_err());
            assert!(import(&bytes, PASSWORD).is_err());
        }
        for (field, value) in [
            ("Version", json!(1)),
            ("Kdf", json!("pbkdf2-sha256")),
            ("Nonce", json!("bad")),
        ] {
            let mut changed = original.clone();
            changed[field] = value;
            assert!(import_format(&serde_json::to_vec(&changed).unwrap()).is_err());
        }
        use base64::{engine::general_purpose::STANDARD, Engine};
        let mut changed = original;
        let mut ciphertext = STANDARD.decode(changed["Data"].as_str().unwrap()).unwrap();
        ciphertext[0] ^= 1;
        changed["Data"] = json!(STANDARD.encode(ciphertext));
        assert!(import(&serde_json::to_vec(&changed).unwrap(), PASSWORD).is_err());
    }

    #[test]
    fn dotnet_v2_rejects_invalid_seeds_without_downgrading_and_reads_json_escapes() {
        assert!(import(
            include_bytes!("../tests/fixtures/dotnet-v2-invalid-seed.dat"),
            PASSWORD
        )
        .is_err());
        let mut imported = import(
            include_bytes!("../tests/fixtures/dotnet-v2-escaped-seed.dat"),
            PASSWORD,
        )
        .unwrap();
        assert_eq!(imported.accounts().len(), 1);
        let identity = imported.accounts()[0].identity.clone();
        imported
            .seed(&identity)
            .unwrap()
            .with_read(|seed| {
                assert_eq!(seed, &[b'a'; 55]);
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn rejects_malformed_numeric_seed_objects() {
        let mut scratch = ProtectedBytes::allocate(55).unwrap();
        let identity = keys::identity(&keys::public_key(&[b'a'; 55]).unwrap());
        let entries: Vec<String> = (0..55).map(|i| format!("\"{i}\":97")).collect();
        let valid = RawValue::from_string(format!("{{{}}}", entries.join(","))).unwrap();
        decode_seed(&valid, &mut scratch).unwrap();
        validate_seed(&identity, &mut scratch).unwrap();
        let mut duplicate = entries.clone();
        duplicate.push("\"0\":97".into());
        let mut out_of_range = entries.clone();
        out_of_range[54] = "\"54\":256".into();
        let mut non_lowercase = entries.clone();
        non_lowercase[54] = "\"54\":90".into();
        let mut noncanonical_index = entries.clone();
        noncanonical_index[0] = "\"00\":97".into();
        let mut non_index = entries.clone();
        non_index[0] = "\"notAnIndex\":97".into();
        let mut index_55 = entries.clone();
        index_55[54] = "\"55\":97".into();
        for malformed in [
            entries[..54].to_vec(),
            duplicate,
            out_of_range,
            non_lowercase,
            noncanonical_index,
            non_index,
            index_55,
        ] {
            let raw = RawValue::from_string(format!("{{{}}}", malformed.join(","))).unwrap();
            assert!(decode_seed(&raw, &mut scratch)
                .and_then(|()| validate_seed(&identity, &mut scratch))
                .is_err());
        }
    }

    #[test]
    fn account_rename_preserves_seeds_watch_accounts_and_extension_details() {
        let mut wallet = unlock(
            include_bytes!("../tests/fixtures/valid-watch-v3.qubic-vault"),
            PASSWORD,
        )
        .unwrap();
        let mut plain = wallet.plaintext().unwrap();
        let updated = plain
            .with_read(|bytes| {
                let mut payload = parse_payload(bytes)?;
                for entry in &mut payload.seeds {
                    entry
                        .details
                        .insert("unknownDetail".into(), json!({"kept": true}));
                }
                payload
                    .extra
                    .insert("extensions".into(), json!({"kept": [1, 2]}));
                payload.metadata["unknownMetadata"] = json!({"kept": true});
                serialize_protected(&payload)
            })
            .unwrap();
        drop(plain);
        let salt = wallet.ciphertext[1..33].try_into().unwrap();
        wallet.ciphertext = wallet
            .key
            .with_key(|key| encode_v3(key, &salt, updated))
            .unwrap();
        let original = wallet.encode();
        let accounts = wallet.accounts().to_vec();
        assert!(accounts.iter().any(|account| account.watch_only));
        assert!(accounts.iter().any(|account| !account.watch_only));
        assert!(wallet
            .prepare_account_rename("unknown", "Name".into())
            .is_err());
        for target in &accounts {
            let (encrypted, renamed) = wallet
                .prepare_account_rename(&target.identity, "Renamed account".into())
                .unwrap();
            assert_eq!(wallet.encode(), original);
            assert!(wallet.accounts() == accounts);
            let mut restored = import(&encrypted, PASSWORD).unwrap();
            assert_eq!(restored.accounts().len(), accounts.len());
            for (before, after) in accounts.iter().zip(restored.accounts()) {
                assert_eq!(before.identity, after.identity);
                assert_eq!(before.watch_only, after.watch_only);
                assert_eq!(
                    after.name,
                    if before.identity == target.identity {
                        "Renamed account"
                    } else {
                        &before.name
                    }
                );
            }
            for account in accounts.iter().filter(|account| !account.watch_only) {
                assert_eq!(
                    restored.sign(&account.identity, &[1; 80]).unwrap(),
                    wallet.sign(&account.identity, &[1; 80]).unwrap()
                );
                let mut old_seed = wallet.seed(&account.identity).unwrap();
                let mut new_seed = restored.seed(&account.identity).unwrap();
                old_seed
                    .with_read(|old| {
                        new_seed.with_read(|new| {
                            assert_eq!(old, new);
                            Ok(())
                        })
                    })
                    .unwrap();
            }
            let mut before = wallet.plaintext().unwrap();
            let mut after = restored.plaintext().unwrap();
            before
                .with_read(|before| {
                    after.with_read(|after| {
                        let before = parse_payload(before)?;
                        let after = parse_payload(after)?;
                        assert_eq!(before.extra, after.extra);
                        for (name, value) in before.metadata.as_object().unwrap() {
                            if name != "updatedAt" {
                                assert_eq!(&after.metadata[name], value);
                            }
                        }
                        for (before, after) in before.seeds.iter().zip(&after.seeds) {
                            assert_eq!(
                                before.secret.map(RawValue::get),
                                after.secret.map(RawValue::get)
                            );
                            for (name, value) in &before.details {
                                if name != "alias" || before.details["publicId"] != target.identity
                                {
                                    assert_eq!(&after.details[name], value);
                                }
                            }
                        }
                        Ok(())
                    })
                })
                .unwrap();
            restored.commit_account_rename(encrypted.clone(), renamed);
            assert_eq!(restored.encode(), encrypted);
        }
    }

    #[test]
    fn account_removal_preserves_remaining_seeds_and_can_leave_a_valid_empty_wallet() {
        let mut wallet = unlock(
            include_bytes!("../tests/fixtures/valid-watch-v3.qubic-vault"),
            PASSWORD,
        )
        .unwrap();
        let original = wallet.encode();
        let accounts = wallet.accounts().to_vec();
        assert!(accounts.iter().any(|account| account.watch_only));
        assert!(accounts.iter().any(|account| !account.watch_only));
        assert!(wallet.prepare_account_removal("missing").is_err());
        for removed in &accounts {
            let (encrypted, actual) = wallet.prepare_account_removal(&removed.identity).unwrap();
            assert!(actual == *removed);
            assert_eq!(wallet.encode(), original);
            let mut restored = unlock(&encrypted, PASSWORD).unwrap();
            assert!(restored
                .accounts()
                .iter()
                .all(|account| account.identity != removed.identity));
            assert_eq!(restored.accounts().len(), accounts.len() - 1);
            for kept in accounts
                .iter()
                .filter(|account| account.identity != removed.identity)
            {
                assert!(restored.accounts().contains(kept));
                if !kept.watch_only {
                    assert_eq!(
                        restored.sign(&kept.identity, &[1; 80]).unwrap(),
                        wallet.sign(&kept.identity, &[1; 80]).unwrap()
                    );
                }
            }
        }
        while let Some(account) = wallet.accounts().first().cloned() {
            let (encrypted, _) = wallet.prepare_account_removal(&account.identity).unwrap();
            wallet = unlock(&encrypted, PASSWORD).unwrap();
        }
        assert!(unlock(&wallet.encode(), PASSWORD)
            .unwrap()
            .accounts()
            .is_empty());
        let mut original_plain = unlock(&original, PASSWORD).unwrap().plaintext().unwrap();
        let mut empty_plain = wallet.plaintext().unwrap();
        original_plain
            .with_read(|original| {
                empty_plain.with_read(|empty| {
                    let original = parse_payload(original)?;
                    let empty = parse_payload(empty)?;
                    assert_eq!(original.extra, empty.extra);
                    for (name, value) in original.metadata.as_object().unwrap() {
                        if name != "updatedAt" {
                            assert_eq!(&empty.metadata[name], value);
                        }
                    }
                    Ok(())
                })
            })
            .unwrap();
    }

    #[test]
    fn multiple_accounts_borrow_seed_json_from_the_protected_payload() {
        let mut wallet = new(
            PASSWORD,
            ProtectedBytes::from_slice(&[b'a'; 55]).unwrap(),
            "A".into(),
        )
        .unwrap();
        for letter in b'b'..=b'd' {
            let (data, account) = wallet
                .prepare_account(
                    ProtectedBytes::from_slice(&[letter; 55]).unwrap(),
                    char::from(letter).to_string(),
                )
                .unwrap();
            wallet.commit_account(data, account);
        }
        let mut restored = unlock(&wallet.encode(), PASSWORD).unwrap();
        assert_eq!(restored.accounts().len(), 4);
        restored
            .plaintext()
            .unwrap()
            .with_read(|bytes| {
                let payload = parse_payload(bytes)?;
                let start = bytes.as_ptr() as usize;
                let end = start + bytes.len();
                for entry in &payload.seeds {
                    time::OffsetDateTime::parse(
                        entry.details["createdAt"].as_str().unwrap(),
                        &time::format_description::well_known::Rfc3339,
                    )
                    .unwrap();
                    let raw = entry.secret.unwrap().get();
                    let address = raw.as_ptr() as usize;
                    assert!(address >= start && address + raw.len() <= end);
                }
                Ok(())
            })
            .unwrap();
        for letter in b'a'..=b'd' {
            let identity = keys::identity(&keys::public_key(&[letter; 55]).unwrap());
            assert_eq!(
                restored.sign(&identity, &[1; 80]).unwrap(),
                keys::sign(&[letter; 55], &[1; 80]).unwrap()
            );
        }
    }

    #[test]
    fn selected_seed_is_validated_and_watch_only_accounts_have_no_seed() {
        let mut wallet = new(
            PASSWORD,
            ProtectedBytes::from_slice(&[b'a'; 55]).unwrap(),
            "A".into(),
        )
        .unwrap();
        let (data, account) = wallet
            .prepare_account(ProtectedBytes::from_slice(&[b'b'; 55]).unwrap(), "B".into())
            .unwrap();
        wallet.commit_account(data, account.clone());
        let before = wallet.encode();
        wallet
            .seed(&account.identity)
            .unwrap()
            .with_read(|bytes| {
                assert_eq!(bytes, &[b'b'; 55]);
                Ok(())
            })
            .unwrap();
        assert_eq!(wallet.encode(), before);
        assert!(wallet
            .seed(&keys::identity(&keys::public_key(&[b'c'; 55]).unwrap()))
            .is_err());
        let mut watch = unlock(
            include_bytes!("../tests/fixtures/valid-watch-v3.qubic-vault"),
            PASSWORD,
        )
        .unwrap();
        let identity = watch
            .accounts()
            .iter()
            .find(|a| a.watch_only)
            .unwrap()
            .identity
            .clone();
        assert!(watch.seed(&identity).is_err());
    }

    #[test]
    fn imports_official_formats_and_signs_the_same_identity() {
        let mut legacy = import(LEGACY, PASSWORD).unwrap();
        let mut v3 = import(V3, PASSWORD).unwrap();
        assert!(!v3.accounts().is_empty());
        assert_eq!(legacy.accounts().len(), v3.accounts().len());
        let identity = v3.accounts()[0].identity.clone();
        assert_eq!(
            legacy.sign(&identity, &[1; 80]).unwrap(),
            v3.sign(&identity, &[1; 80]).unwrap()
        );
        let directory = std::env::temp_dir().join("qubicswap-native-wallet-tests");
        std::fs::create_dir_all(&directory).unwrap();
        let backup = legacy.export(ExportKey::derive(PASSWORD).unwrap()).unwrap();
        assert_eq!(backup.first(), Some(&3));
        let mut restored = unlock(&backup, PASSWORD).unwrap();
        assert!(restored.accounts() == legacy.accounts());
        assert_eq!(
            restored.sign(&identity, &[1; 80]).unwrap(),
            v3.sign(&identity, &[1; 80]).unwrap()
        );
        std::fs::write(directory.join("rust-migrated-v3.qubic-wallet"), backup).unwrap();
        for data in [
            include_bytes!("../tests/fixtures/valid-watch-legacy.qubic-vault").as_slice(),
            include_bytes!("../tests/fixtures/valid-watch-v3.qubic-vault").as_slice(),
        ] {
            let mut wallet = import(data, PASSWORD).unwrap();
            let identity = wallet
                .accounts()
                .iter()
                .find(|account| account.watch_only)
                .unwrap()
                .identity
                .clone();
            assert!(wallet.sign(&identity, &[1; 80]).is_err());
            let backup = wallet
                .export(ExportKey::derive("a different backup password").unwrap())
                .unwrap();
            let mut restored = unlock(&backup, "a different backup password").unwrap();
            assert!(restored.accounts() == wallet.accounts());
            assert!(restored.sign(&identity, &[1; 80]).is_err());
            for account in wallet
                .accounts()
                .to_vec()
                .into_iter()
                .filter(|account| !account.watch_only)
            {
                assert_eq!(
                    restored.sign(&account.identity, &[1; 80]).unwrap(),
                    wallet.sign(&account.identity, &[1; 80]).unwrap()
                );
            }
        }
    }

    #[test]
    fn ordinary_unlock_rejects_legacy_before_password_work() {
        for password in [PASSWORD, "wrong", ""] {
            assert_eq!(
                unlock(LEGACY, password).err(),
                Some("Profile files must use v3 format".into())
            );
        }
    }

    #[test]
    fn rejects_wrong_password_tamper_and_claimed_identity() {
        assert!(unlock(
            include_bytes!("../tests/fixtures/official-watch-v3.qubic-vault"),
            PASSWORD
        )
        .is_err());
        for data in [LEGACY, V3] {
            assert!(import(data, "wrong").is_err());
            let mut bad = data.to_vec();
            let n = bad.len();
            bad[n - 1] ^= 1;
            assert!(import(&bad, PASSWORD).is_err());
        }
        let mut wallet = unlock(V3, PASSWORD).unwrap();
        let mut plain = wallet.plaintext().unwrap();
        let changed = plain
            .with_read(|bytes| {
                let mut payload = parse_payload(bytes)?;
                payload.seeds[0].details.insert(
                    "publicId".into(),
                    json!(keys::identity(&keys::public_key(&[b'z'; 55])?)),
                );
                serialize_protected(&payload)
            })
            .unwrap();
        let salt = wallet.ciphertext[1..33].try_into().unwrap();
        let bad = wallet
            .key
            .with_key(|key| encode_v3(key, &salt, changed))
            .unwrap();
        assert!(unlock(&bad, PASSWORD).is_err());
    }

    #[test]
    fn staged_addition_changes_state_only_after_commit() {
        let mut wallet = unlock(V3, PASSWORD).unwrap();
        let original = wallet.encode();
        let count = wallet.accounts().len();
        let seed = ProtectedBytes::from_slice(&[b'z'; 55]).unwrap();
        let (data, account) = wallet.prepare_account(seed, "Added".into()).unwrap();
        assert_eq!(wallet.encode(), original);
        assert_eq!(wallet.accounts().len(), count);
        let reread = unlock(&data, PASSWORD).unwrap();
        assert_eq!(reread.accounts().len(), count + 1);
        let identity = account.identity.clone();
        wallet.commit_account(data, account);
        assert_eq!(
            wallet.sign(&identity, &[1; 80]).unwrap(),
            keys::sign(&[b'z'; 55], &[1; 80]).unwrap()
        );
    }

    #[test]
    fn exports_v3_and_preserves_public_details() {
        let mut wallet = unlock(V3, PASSWORD).unwrap();
        let mut plain = wallet.plaintext().unwrap();
        let updated = plain
            .with_read(|bytes| {
                let mut payload = parse_payload(bytes)?;
                payload.seeds[0]
                    .details
                    .insert("taintStatus".into(), json!(1));
                payload.seeds[0]
                    .details
                    .insert("createdAt".into(), json!("2026-01-01T00:00:00Z"));
                payload.seeds[0]
                    .details
                    .insert("unknownDetail".into(), json!({"preserved":true}));
                payload
                    .extra
                    .insert("extensions".into(), json!({"syntheticInterop":true}));
                serialize_protected(&payload)
            })
            .unwrap();
        let salt = wallet.ciphertext[1..33].try_into().unwrap();
        wallet.ciphertext = wallet
            .key
            .with_key(|key| encode_v3(key, &salt, updated))
            .unwrap();
        let identity = wallet.accounts()[0].identity.clone();
        let expected = wallet.sign(&identity, &[1; 80]).unwrap();
        let original_metadata = wallet
            .plaintext()
            .unwrap()
            .with_read(|bytes| Ok(parse_payload(bytes)?.metadata))
            .unwrap();
        let directory = std::env::temp_dir().join("qubicswap-native-wallet-tests");
        std::fs::create_dir_all(&directory).unwrap();
        let data = wallet.export(ExportKey::derive(PASSWORD).unwrap()).unwrap();
        let mut reread = unlock(&data, PASSWORD).unwrap();
        assert!(reread.accounts() == wallet.accounts());
        assert_eq!(reread.sign(&identity, &[1; 80]).unwrap(), expected);
        reread
            .plaintext()
            .unwrap()
            .with_read(|bytes| {
                let payload = parse_payload(bytes)?;
                assert_eq!(payload.metadata, original_metadata);
                assert_eq!(payload.seeds[0].details["taintStatus"], 1);
                assert_eq!(
                    payload.seeds[0].details["createdAt"],
                    "2026-01-01T00:00:00Z"
                );
                assert_eq!(
                    payload.seeds[0].details["unknownDetail"],
                    json!({"preserved":true})
                );
                assert_eq!(
                    payload.extra["extensions"],
                    json!({"syntheticInterop":true})
                );
                Ok(())
            })
            .unwrap();
        std::fs::write(directory.join("rust-v3.qubic-wallet"), data).unwrap();
    }
}
