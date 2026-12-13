use crate::secure_memory::ProtectedBytes;
use ring::rand::{SecureRandom, SystemRandom};
use zeroize::Zeroizing;
extern "C" {
    fn qubic_public(digits: *const u8, output: *mut u8);
    fn qubic_hash(bytes: *const u8, len: u32, output: *mut u8, size: u32);
    fn qubic_sign(digits: *const u8, bytes: *const u8, len: u32, signature: *mut u8) -> bool;
}
pub fn seed_digits(seed: &[u8]) -> Result<ProtectedBytes, String> {
    if seed.len() != 55 || !seed.iter().all(u8::is_ascii_lowercase) {
        return Err("Seed must contain 55 lowercase letters".into());
    }
    let mut digits = ProtectedBytes::allocate(55)?;
    digits.with_write(|bytes| {
        for (i, letter) in seed.iter().enumerate() {
            bytes[i] = letter - b'a';
        }
        Ok(())
    })?;
    Ok(digits)
}
pub fn random_bytes<const N: usize>() -> Result<[u8; N], String> {
    let mut bytes = [0; N];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| "Wallet randomness failed")?;
    Ok(bytes)
}

pub fn random_seed() -> Result<ProtectedBytes, String> {
    let mut seed = ProtectedBytes::allocate(55)?;
    seed.with_write(|bytes| {
        let rng = SystemRandom::new();
        let mut byte = Zeroizing::new([0]);
        for letter in bytes {
            loop {
                rng.fill(&mut *byte)
                    .map_err(|_| "Could not generate a wallet seed")?;
                if byte[0] < 234 {
                    *letter = b'a' + byte[0] % 26;
                    break;
                }
            }
        }
        Ok(())
    })?;
    Ok(seed)
}
pub fn public_key(seed: &[u8]) -> Result<[u8; 32], String> {
    let mut digits = seed_digits(seed)?;
    let mut key = [0; 32];
    digits.with_read(|digits| {
        unsafe {
            qubic_public(digits.as_ptr(), key.as_mut_ptr());
        }
        Ok(())
    })?;
    Ok(key)
}
pub fn identity(key: &[u8]) -> String {
    let mut result = String::with_capacity(60);
    for chunk in key.chunks_exact(8) {
        let mut part = u64::from_le_bytes(chunk.try_into().unwrap());
        for _ in 0..14 {
            result.push((b'A' + (part % 26) as u8) as char);
            part /= 26;
        }
    }
    let mut checksum = [0u8; 4];
    unsafe {
        qubic_hash(key.as_ptr(), 32, checksum.as_mut_ptr(), 3);
    }
    let mut value = u32::from_le_bytes(checksum) & 0x3ffff;
    for _ in 0..4 {
        result.push((b'A' + (value % 26) as u8) as char);
        value /= 26;
    }
    result
}
pub fn decode_identity(value: &str) -> Result<[u8; 32], String> {
    if value.len() != 60 || !value.bytes().all(|b| b.is_ascii_uppercase()) {
        return Err("Invalid Qubic identity".into());
    }
    let mut key = [0; 32];
    for (i, chunk) in value.as_bytes()[..56].chunks_exact(14).enumerate() {
        let mut part = 0u64;
        for letter in chunk.iter().rev() {
            part = part
                .checked_mul(26)
                .and_then(|p| p.checked_add((letter - b'A') as u64))
                .ok_or("Invalid identity encoding")?;
        }
        key[i * 8..i * 8 + 8].copy_from_slice(&part.to_le_bytes());
    }
    if identity(&key) != value {
        return Err("Identity checksum mismatch".into());
    }
    Ok(key)
}
pub fn sign(seed: &[u8], bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut digits = seed_digits(seed)?;
    let mut signature = [0; 64];
    if !digits.with_read(|digits| {
        Ok(unsafe {
            qubic_sign(
                digits.as_ptr(),
                bytes.as_ptr(),
                bytes.len() as u32,
                signature.as_mut_ptr(),
            )
        })
    })? {
        return Err("Native signature verification failed".into());
    }
    let mut result = bytes.to_vec();
    result.extend(signature);
    Ok(result)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn identity_decoding_rejects_body_checksum_and_noncanonical_encodings() {
        let value = "BZBQFLLBNCXEMGLOBHUVFTLUPLVCPQUASSILFABOFFBCADQSSUPNWLZBQEXK";
        assert_eq!(
            decode_identity(value).unwrap(),
            public_key(&[b'a'; 55]).unwrap()
        );
        for position in 0..60 {
            let mut changed = value.as_bytes().to_vec();
            changed[position] = if changed[position] == b'A' {
                b'B'
            } else {
                b'A'
            };
            assert!(decode_identity(std::str::from_utf8(&changed).unwrap()).is_err());
        }
        for invalid in [
            value.to_lowercase(),
            format!(" {value}"),
            format!("{value}\n"),
            value[1..].to_owned(),
            format!("{value}A"),
            "QQMUYSXMZCXHLHAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAFXIB".into(),
        ] {
            assert!(decode_identity(&invalid).is_err());
        }
        assert_eq!(
            decode_identity("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAFXIB")
                .unwrap(),
            [0; 32]
        );
    }
    #[test]
    fn canonical_identity_and_signature() {
        let seed = [b'a'; 55];
        let key = public_key(&seed).unwrap();
        assert_eq!(
            identity(&key),
            "BZBQFLLBNCXEMGLOBHUVFTLUPLVCPQUASSILFABOFFBCADQSSUPNWLZBQEXK"
        );
        assert_eq!(decode_identity(&identity(&key)).unwrap(), key);
        assert_eq!(sign(&seed, &[1; 80]).unwrap().len(), 144);
        let mut unsigned = vec![0; 80];
        unsigned[..32].copy_from_slice(&key);
        unsigned[32..64].copy_from_slice(&key);
        unsigned[64..72].copy_from_slice(&123i64.to_le_bytes());
        unsigned[72..76].copy_from_slice(&100000u32.to_le_bytes());
        let directory = std::env::temp_dir().join("qubicswap-native-wallet-tests");
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(
            directory.join("rust-signed-transaction.bin"),
            sign(&seed, &unsigned).unwrap(),
        )
        .unwrap();
    }
}
