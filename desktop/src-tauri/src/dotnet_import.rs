//! Import Qubic.NET's v2 envelope, then retain only encrypted Qubic SDK v3 data.

use super::*;
use base64::{engine::general_purpose::STANDARD, Engine};

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Envelope {
    version: u8,
    kdf: String,
    kdf_params: KdfParams,
    salt: String,
    nonce: String,
    tag: String,
    data: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct KdfParams {
    #[serde(rename = "MemoryKiB")]
    memory_kib: u32,
    time_cost: u32,
    parallelism: u32,
}

impl Envelope {
    fn supported(&self) -> bool {
        self.version == 2
            && self.kdf == "argon2id"
            && self.kdf_params.memory_kib == 65536
            && self.kdf_params.time_cost == 3
            && self.kdf_params.parallelism == 1
            && STANDARD.decode(&self.salt).is_ok_and(|v| v.len() == 32)
            && STANDARD.decode(&self.nonce).is_ok_and(|v| v.len() == 12)
            && STANDARD.decode(&self.tag).is_ok_and(|v| v.len() == 16)
            && STANDARD.decode(&self.data).is_ok_and(|v| !v.is_empty())
    }
}

pub(super) fn is_format(data: &[u8]) -> bool {
    serde_json::from_slice::<Envelope>(data).is_ok_and(|e| e.supported())
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Seed<'a> {
    label: String,
    #[serde(borrow)]
    seed: SecretString<'a>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Watch {
    label: String,
    address: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Contents<'a> {
    #[serde(borrow)]
    seeds: Vec<Seed<'a>>,
    #[serde(default)]
    watchlist: Vec<Watch>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ImportedEntry<'a> {
    public_id: &'a str,
    alias: &'a str,
    is_only_watch: bool,
    taint_status: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    encrypted_seed: Option<SeedNumbers<'a>>,
}

pub(super) fn unlock(data: &[u8], password: &str) -> Result<Unlocked, String> {
    let envelope: Envelope =
        serde_json::from_slice(data).map_err(|_| "Invalid Qubic.NET v2 wallet")?;
    // Only accept the settings written by Qubic.NET 0.8.1, never file-selected work costs.
    if !envelope.supported() {
        return Err("Unsupported Qubic.NET wallet version or encryption settings".into());
    }
    if password.is_empty() {
        return Err("Wallet password is required".into());
    }
    let decode = |s: &str| {
        STANDARD
            .decode(s)
            .map_err(|_| "Invalid Qubic.NET wallet encoding")
    };
    let salt = decode(&envelope.salt)?;
    let nonce = decode(&envelope.nonce)?;
    let tag = decode(&envelope.tag)?;
    let ciphertext = decode(&envelope.data)?;
    let mut key = derive_argon2(password, &salt, 1)?;
    let mut plain = key.with_read(|key| decrypt(key, &nonce, &ciphertext, &tag, &[]))?;
    drop(key);
    let (accounts, normalized) = plain.with_read(|bytes| {
        let contents: Contents<'_> =
            serde_json::from_slice(bytes).map_err(|_| "Malformed Qubic.NET wallet contents")?;
        let mut accounts = Vec::with_capacity(contents.seeds.len() + contents.watchlist.len());
        for entry in &contents.seeds {
            let identity = keys::identity(&keys::public_key(entry.seed.as_str().as_bytes())?);
            if accounts.iter().any(|a: &Account| a.identity == identity) {
                return Err("Qubic.NET wallet contains duplicate seed accounts".into());
            }
            accounts.push(Account {
                identity,
                name: entry.label.clone(),
                watch_only: false,
            });
        }
        for entry in &contents.watchlist {
            keys::decode_identity(&entry.address)?;
            // A watchlist address already owned by a seed remains one signing account.
            if accounts.iter().any(|a| a.identity == entry.address) {
                continue;
            }
            accounts.push(Account {
                identity: entry.address.clone(),
                name: entry.label.clone(),
                watch_only: true,
            });
        }
        let entries: Vec<_> = accounts
            .iter()
            .enumerate()
            .map(|(i, account)| ImportedEntry {
                public_id: &account.identity,
                alias: &account.name,
                is_only_watch: account.watch_only,
                taint_status: 0,
                encrypted_seed: contents
                    .seeds
                    .get(i)
                    .map(|s| SeedNumbers(s.seed.as_str().as_bytes())),
            })
            .collect();
        let normalized = serialize_protected(&WrittenPayload {
            version: 3,
            seeds: entries,
            metadata: &metadata(),
            extra: &Map::new(),
        })?;
        Ok((accounts, normalized))
    })?;
    drop(plain);
    let salt = random()?;
    let mut key = derive(password, &salt)?;
    let ciphertext = key.with_read(|key| encode_v3(key, &salt, normalized))?;
    Ok(Unlocked {
        ciphertext,
        key: FragmentedKey::from_secret(&mut key)?,
        accounts,
    })
}
