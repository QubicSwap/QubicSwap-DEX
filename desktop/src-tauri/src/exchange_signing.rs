//! A pinned recovery key authorizes the Mac that signs Exchange manifests.
use crate::exchange_trust::{Authorization, Trust};
use base64::{engine::general_purpose::STANDARD, Engine};
use ring::signature::{UnparsedPublicKey, ECDSA_P256_SHA256_FIXED};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{ErrorKind, Write},
    path::Path,
};

const TRUST: &[u8] = include_bytes!("exchange-trust.json");
const INVALID: &str = "Invalid Exchange release signature";
const STORAGE: &str = "Cannot verify Exchange release history";
const ROLLBACK: &str = "Refusing an older or conflicting Exchange release";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Proof {
    authorization: Authorization,
    published_at: u64,
    signature: String,
}

#[derive(Serialize, Deserialize, PartialEq)]
pub struct VerifiedRelease {
    authority: String,
    generation: u64,
    published_at: u64,
    digest: String,
}

pub fn verify(manifest: &[u8], proof: &[u8]) -> Result<VerifiedRelease, &'static str> {
    verify_with(TRUST, manifest, proof)
}

fn verify_with(
    pinned: &[u8],
    manifest: &[u8],
    proof: &[u8],
) -> Result<VerifiedRelease, &'static str> {
    let trust = Trust::parse(pinned)?;
    let proof: Proof = serde_json::from_slice(proof).map_err(|_| INVALID)?;
    let auth = proof.authorization;
    let generation = auth.generation;
    let published_at = proof.published_at;
    if generation < trust.authorization.generation
        || (generation == trust.authorization.generation
            && auth.public_key != trust.authorization.public_key)
        || published_at < generation
    {
        return Err(INVALID);
    }

    let key = auth.verify(&trust.root_key)?;
    let signature = STANDARD.decode(&proof.signature).map_err(|_| INVALID)?;
    let mut message =
        format!("QubicSwap Exchange release v1\n{generation}\n{published_at}\n").into_bytes();
    message.extend_from_slice(manifest);
    UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, key)
        .verify(&message, &signature)
        .map_err(|_| INVALID)?;
    Ok(VerifiedRelease {
        authority: format!("{:x}", Sha256::digest(trust.root_key)),
        generation,
        published_at,
        digest: format!("{:x}", Sha256::digest(manifest)),
    })
}

impl VerifiedRelease {
    // Serialize concurrent app launches. Only a newer recovery authorization can
    // supersede a retired signer, regardless of the timestamps it signed.
    pub fn accept(&self, directory: &Path) -> Result<(), &'static str> {
        let dir = directory.join("exchange").join(&self.authority);
        fs::create_dir_all(&dir).map_err(|_| STORAGE)?;
        let lock = File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join("release.lock"))
            .map_err(|_| STORAGE)?;
        lock.lock().map_err(|_| STORAGE)?;
        let path = dir.join("accepted.json");
        match fs::read(&path) {
            Ok(bytes) => {
                let current: Self = serde_json::from_slice(&bytes).map_err(|_| STORAGE)?;
                if self == &current {
                    return Ok(());
                }
                if (self.generation, self.published_at)
                    <= (current.generation, current.published_at)
                {
                    return Err(ROLLBACK);
                }
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(_) => return Err(STORAGE),
        }
        let temp = dir.join("accepted.tmp");
        let mut file = File::create(&temp).map_err(|_| STORAGE)?;
        file.write_all(&serde_json::to_vec(self).map_err(|_| STORAGE)?)
            .and_then(|_| file.sync_all())
            .map_err(|_| STORAGE)?;
        drop(file);
        fs::rename(temp, path).map_err(|_| STORAGE)?;
        crate::wallet_file::sync_directory(&dir).map_err(|_| STORAGE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Public CryptoKit vector generated after rotating a disposable Secure Enclave key.
    #[test]
    fn original_install_accepts_rotated_signer_only_for_the_signed_release() {
        let mut sample: serde_json::Value =
            serde_json::from_str(include_str!("../tests/fixtures/exchange-signing.json")).unwrap();
        let pinned = serde_json::to_vec(&sample["trust"]).unwrap();
        let proof = serde_json::to_vec(&sample["proof"]).unwrap();
        let bytes = b"Example release\n";
        assert!(verify_with(&pinned, bytes, &proof).is_ok());
        assert!(verify_with(&pinned, b"Example release", &proof).is_err());
        assert!(verify_with(&pinned, bytes, b"").is_err());

        for field in ["publishedAt", "signature", "authorization"] {
            let mut changed = sample["proof"].clone();
            changed[field] = match field {
                "publishedAt" => (changed[field].as_u64().unwrap() + 1).into(),
                "authorization" => sample["trust"]["authorization"].clone(),
                _ => "".into(),
            };
            assert!(verify_with(&pinned, bytes, &serde_json::to_vec(&changed).unwrap()).is_err());
        }
        assert!(Trust::parse(b"{}").is_err());
        assert!(Trust::parse(b"").is_err());
        sample["trust"]["rootKey"] = sample["proof"]["authorization"]["publicKey"].clone();
        assert!(verify_with(
            &serde_json::to_vec(&sample["trust"]).unwrap(),
            bytes,
            &proof
        )
        .is_err());
    }

    #[test]
    fn remembers_rotations_and_rejects_rollbacks_across_launches() {
        let dir = std::env::temp_dir().join(format!(
            "exchange-{}",
            u128::from_ne_bytes(crate::keys::random_bytes().unwrap())
        ));
        let accept = |generation, published_at, digest: &str| {
            VerifiedRelease {
                authority: "first-root".into(),
                generation,
                published_at,
                digest: digest.to_owned(),
            }
            .accept(&dir)
        };
        accept(1, 10, "first").unwrap();
        accept(1, 10, "first").unwrap();
        assert_eq!(accept(1, 10, "different"), Err(ROLLBACK));
        accept(1, 12, "second").unwrap();
        assert_eq!(accept(1, 10, "first"), Err(ROLLBACK));
        accept(2, 15, "rotated").unwrap();
        assert_eq!(accept(1, 20, "retired"), Err(ROLLBACK));
        VerifiedRelease {
            authority: "replacement-root".into(),
            generation: 1,
            published_at: 5,
            digest: "replacement".into(),
        }
        .accept(&dir)
        .unwrap();
        assert_eq!(accept(1, 20, "retired"), Err(ROLLBACK));
        fs::write(dir.join("exchange/first-root/accepted.json"), b"").unwrap();
        assert_eq!(accept(1, 10, "first"), Err(STORAGE));
        fs::remove_dir_all(dir).unwrap();
    }
}
