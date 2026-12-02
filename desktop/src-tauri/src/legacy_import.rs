//! Import-only legacy conversion uses the rsa crate's ordinary-heap arithmetic and
//! OAEP output. OAEP plaintext and base64/BigUint temporaries are immediately Zeroizing;
//! retained seed bytes and decoded JWK JSON use protected memory. RsaPrivateKey's native
//! Drop zeroizes d, primes, and precomputed values (it does not implement Zeroize, so it
//! cannot be placed in Zeroizing). Internal arithmetic scratch and reallocations are
//! library-controlled; JSON unescaping may also use parser scratch. This path does not
//! claim comprehensive guarded RSA arithmetic or parser scratch.

use super::*;
use base64::{
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
    Engine,
};
use rsa::{BigUint, Oaep, RsaPrivateKey};
use std::cell::RefCell;

fn b64(value: &Value) -> Result<Vec<u8>, String> {
    STANDARD
        .decode(value.as_str().ok_or("Invalid wallet field")?)
        .map_err(|_| "Invalid base64 wallet field".into())
}
fn decrypt_appended(key: &[u8], iv: &[u8], data: &[u8]) -> Result<ProtectedBytes, String> {
    if data.len() < 16 {
        return Err("Truncated legacy ciphertext".into());
    }
    let split = data.len() - 16;
    decrypt(key, iv, &data[..split], &data[split..], &[])
}

#[derive(Deserialize)]
struct Jwk<'a> {
    #[serde(borrow)]
    n: &'a RawValue,
    #[serde(borrow)]
    e: &'a RawValue,
    #[serde(borrow)]
    d: &'a RawValue,
    #[serde(borrow)]
    p: &'a RawValue,
    #[serde(borrow)]
    q: &'a RawValue,
}
fn big(raw: &RawValue) -> Result<Zeroizing<BigUint>, String> {
    let encoded: SecretString<'_> =
        serde_json::from_str(raw.get()).map_err(|_| "Invalid RSA field")?;
    let mut bytes = Zeroizing::new(vec![
        0;
        base64::decoded_len_estimate(encoded.as_str().len())
    ]);
    let length = URL_SAFE_NO_PAD
        .decode_slice(encoded.as_str(), &mut *bytes)
        .map_err(|_| "Invalid RSA encoding")?;
    Ok(Zeroizing::new(BigUint::from_bytes_be(&bytes[..length])))
}
fn rsa_key(bytes: &[u8]) -> Result<RsaPrivateKey, String> {
    let jwk: Jwk<'_> = serde_json::from_slice(bytes).map_err(|_| "Malformed legacy key")?;
    let mut n = big(jwk.n)?;
    let mut e = big(jwk.e)?;
    let mut d = big(jwk.d)?;
    let mut p = big(jwk.p)?;
    let mut q = big(jwk.q)?;
    // With both primes supplied, from_components constructs a key before validation;
    // its own ZeroizeOnDrop handles private values on validation failure as well.
    RsaPrivateKey::from_components(
        std::mem::take(&mut *n),
        std::mem::take(&mut *e),
        std::mem::take(&mut *d),
        vec![std::mem::take(&mut *p), std::mem::take(&mut *q)],
    )
    .map_err(|_| "Invalid legacy RSA key".into())
}

fn legacy_account(entry: &Value) -> Result<Account, String> {
    account(entry.as_object().ok_or("Invalid legacy account")?)
}
fn decode_seed(
    rsa: &RsaPrivateKey,
    entry: &Value,
    scratch: &mut ProtectedBytes,
) -> Result<(), String> {
    let bytes = Zeroizing::new(
        rsa.decrypt(Oaep::new::<Sha256>(), &b64(&entry["encryptedSeed"])?)
            .map_err(|_| "Corrupt legacy account")?,
    );
    if bytes.len() != 55 {
        return Err("Seed must contain 55 lowercase letters".into());
    }
    scratch.with_write(|seed| {
        seed.copy_from_slice(&bytes);
        Ok(())
    })
}

// A single protected seed scratch is reused while counting and then writing normalized v3
// JSON. RSA output is wiped after each decode rather than retaining one seed per account.
struct ImportedEntries<'a> {
    entries: &'a [Value],
    rsa: &'a RsaPrivateKey,
    scratch: RefCell<ProtectedBytes>,
}
struct ImportedEntry<'a, 'b> {
    entry: &'a Value,
    owner: &'a ImportedEntries<'b>,
}
struct ImportedNumbers<'a, 'b> {
    entry: &'a Value,
    owner: &'a ImportedEntries<'b>,
}
impl Serialize for ImportedNumbers<'_, '_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut scratch = self.owner.scratch.borrow_mut();
        decode_seed(self.owner.rsa, self.entry, &mut scratch).map_err(serde::ser::Error::custom)?;
        scratch
            .with_read(|seed| {
                SeedNumbers(seed)
                    .serialize(serializer)
                    .map_err(|_| "Could not encode imported seed".into())
            })
            .map_err(serde::ser::Error::custom)
    }
}
impl Serialize for ImportedEntry<'_, '_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let account = legacy_account(self.entry).map_err(serde::ser::Error::custom)?;
        let mut entry = serializer.serialize_map(Some(if account.watch_only { 4 } else { 5 }))?;
        entry.serialize_entry("publicId", &account.identity)?;
        entry.serialize_entry("alias", &account.name)?;
        entry.serialize_entry("isOnlyWatch", &account.watch_only)?;
        entry.serialize_entry("taintStatus", &0)?;
        if !account.watch_only {
            entry.serialize_entry(
                "encryptedSeed",
                &ImportedNumbers {
                    entry: self.entry,
                    owner: self.owner,
                },
            )?;
        }
        entry.end()
    }
}
impl Serialize for ImportedEntries<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut entries = serializer.serialize_seq(Some(self.entries.len()))?;
        for entry in self.entries {
            entries.serialize_element(&ImportedEntry { entry, owner: self })?;
        }
        entries.end()
    }
}

// Recognize only the public encrypted envelope; this never derives keys or decrypts RSA.
pub(super) fn is_format(data: &[u8]) -> bool {
    let Ok(envelope) = serde_json::from_slice::<Value>(data) else {
        return false;
    };
    let cipher = envelope
        .get("cipher")
        .or_else(|| envelope.get("ciphertext"));
    b64(&envelope["salt"]).is_ok_and(|bytes| bytes.len() == 16)
        && b64(&envelope["iv"]).is_ok_and(|bytes| bytes.len() == 12)
        && cipher.is_some_and(|value| b64(value).is_ok_and(|bytes| bytes.len() >= 16))
}

pub(super) fn unlock(data: &[u8], password: &str) -> Result<Unlocked, String> {
    let envelope: Value = serde_json::from_slice(data).map_err(|_| "Unsupported wallet format")?;
    let salt = b64(&envelope["salt"])?;
    if salt.len() != 16 {
        return Err("Invalid legacy salt".into());
    }
    let cipher = b64(envelope
        .get("cipher")
        .or_else(|| envelope.get("ciphertext"))
        .ok_or("Missing legacy ciphertext")?)?;
    let iv = b64(&envelope["iv"])?;
    let mut outer = pbkdf(password, &salt)?;
    let mut plain = outer.with_read(|key| decrypt_appended(key, &iv, &cipher))?;
    drop(outer);
    // This Value contains public configuration and ciphertext only, never plaintext JWK/seeds.
    let payload: Value = plain.with_read(|plain| {
        serde_json::from_slice(plain).map_err(|_| "Malformed legacy payload".into())
    })?;
    drop(plain);
    let mut wrap = pbkdf(password, &[0; 16])?;
    let mut private =
        wrap.with_read(|key| decrypt_appended(key, &[0; 12], &b64(&payload["privateKey"])?))?;
    drop(wrap);
    let rsa = private.with_read(rsa_key)?;
    drop(private);
    let entries = payload["configuration"]["seeds"]
        .as_array()
        .ok_or("Missing legacy accounts")?;
    let mut scratch = ProtectedBytes::allocate(55)?;
    let mut accounts = Vec::with_capacity(entries.len());
    for entry in entries {
        let account = legacy_account(entry)?;
        if !account.watch_only {
            decode_seed(&rsa, entry, &mut scratch)?;
            validate_seed(&account.identity, &mut scratch)?;
            scratch.with_write(|bytes| {
                bytes.fill(0);
                Ok(())
            })?;
        }
        accounts.push(account);
    }
    // Legacy imports previously normalized through new(), which requires a password.
    if password.is_empty() {
        return Err("Wallet password is required".into());
    }
    let salt = random()?;
    let mut secret = derive(password, &salt)?;
    let imported = ImportedEntries {
        entries,
        rsa: &rsa,
        scratch: RefCell::new(scratch),
    };
    let normalized = serialize_protected(&WrittenPayload {
        version: 3,
        seeds: &imported,
        metadata: &metadata(),
        extra: &Map::new(),
    })?;
    drop(imported);
    drop(rsa);
    let ciphertext = secret.with_read(|key| encode_v3(key, &salt, normalized))?;
    let key = FragmentedKey::from_secret(&mut secret)?;
    Ok(Unlocked {
        ciphertext,
        key,
        accounts,
    })
}
