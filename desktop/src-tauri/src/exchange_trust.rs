//! Build and runtime checks for the recovery key's authorization of a release key.
use base64::{engine::general_purpose::STANDARD, Engine};
use ring::signature::{UnparsedPublicKey, ECDSA_P256_SHA256_FIXED};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Trust {
    pub root_key: String,
    pub authorization: Authorization,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Authorization {
    pub generation: u64,
    pub public_key: String,
    signature: String,
}

impl Trust {
    pub fn parse(bytes: &[u8]) -> Result<Self, &'static str> {
        let trust: Self =
            serde_json::from_slice(bytes).map_err(|_| "Missing or malformed Exchange trust")?;
        trust.authorization.verify(&trust.root_key)?;
        Ok(trust)
    }
}

impl Authorization {
    pub fn verify(&self, root: &str) -> Result<Vec<u8>, &'static str> {
        const INVALID: &str = "Invalid Exchange key authorization";
        let decode = |value: &str| STANDARD.decode(value).map_err(|_| INVALID);
        let key = decode(&self.public_key)?;
        if self.generation == 0 || key.len() != 65 || key[0] != 4 {
            return Err(INVALID);
        }
        let mut message = format!("QubicSwap Exchange key v1\n{}\n", self.generation).into_bytes();
        message.extend_from_slice(&key);
        UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, decode(root)?)
            .verify(&message, &decode(&self.signature)?)
            .map_err(|_| INVALID)?;
        Ok(key)
    }
}
