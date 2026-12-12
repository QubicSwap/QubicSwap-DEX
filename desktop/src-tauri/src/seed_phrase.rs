use crate::secure_memory::ProtectedBytes;
use bip32::{ChildNumber, XPrv};
use bip39::{Language, Mnemonic};
use zeroize::Zeroizing;

#[derive(Debug)]
pub enum Error {
    InvalidPhrase,
    InvalidAccount,
    Derivation(String),
}

pub fn first_qubic_seed(phrase: &str) -> Result<ProtectedBytes, String> {
    let invalid = "Enter a valid 12- or 24-word seed phrase";
    if !matches!(phrase.split_whitespace().count(), 12 | 24) {
        return Err(invalid.into());
    }
    qubic_seed(phrase.as_bytes(), 0).map_err(|error| match error {
        Error::InvalidPhrase | Error::InvalidAccount => invalid.into(),
        Error::Derivation(message) => message,
    })
}

/// Recovers the Qubic Snap account at the zero-based MetaMask account index.
pub fn qubic_seed(phrase: &[u8], account_index: u32) -> Result<ProtectedBytes, Error> {
    if account_index >= ChildNumber::HARDENED_FLAG {
        return Err(Error::InvalidAccount);
    }
    let phrase = std::str::from_utf8(phrase).map_err(|_| Error::InvalidPhrase)?;
    let mnemonic = Mnemonic::parse_in_normalized(Language::English, phrase)
        .map_err(|_| Error::InvalidPhrase)?;
    let seed = Zeroizing::new(mnemonic.to_seed_normalized(""));
    drop(mnemonic);
    let derivation_error =
        |_| Error::Derivation("Recovery phrase account derivation failed".into());
    let mut account = XPrv::new(&*seed).map_err(derivation_error)?;
    drop(seed);

    // The official Snap uses m/44'/83293'/0'/0/index with no BIP39 passphrase.
    for (index, hardened) in [
        (44, true),
        (83293, true),
        (0, true),
        (0, false),
        (account_index, false),
    ] {
        let child = ChildNumber::new(index, hardened).map_err(derivation_error)?;
        account = account.derive_child(child).map_err(derivation_error)?;
    }
    let mut private_key = Zeroizing::new(account.to_bytes());
    drop(account);
    let mut result = ProtectedBytes::allocate(55).map_err(Error::Derivation)?;
    result
        .with_write(|letters| {
            // Snap treats the key's hex bytes as one big-endian integer and pads with z.
            letters.fill(b'z');
            for letter in letters.iter_mut().rev() {
                if private_key.iter().all(|byte| *byte == 0) {
                    break;
                }
                let mut remainder = 0u16;
                for byte in private_key.iter_mut() {
                    let value = (remainder << 8) | u16::from(*byte);
                    *byte = (value / 26) as u8;
                    remainder = value % 26;
                }
                *letter = b'a' + remainder as u8;
            }
            Ok(())
        })
        .map_err(Error::Derivation)?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PHRASE: &str = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";
    const PHRASE_24: &str = "zoo zoo zoo zoo zoo zoo zoo zoo zoo zoo zoo zoo zoo zoo zoo zoo zoo zoo zoo zoo zoo zoo zoo vote";

    #[test]
    fn imports_only_valid_12_or_24_word_phrases_for_the_first_account() {
        for (phrase, expected) in [
            (
                PHRASE,
                b"bfgbxgveounyfdeguzpdbobmyrgyhnkcgkxoevborijidnndrdmgtik",
            ),
            (
                PHRASE_24,
                b"zravkhmvoxzabwlahkhllgavqspraiaiyhqffeqnnnbfuwtnhfugvzt",
            ),
        ] {
            let mut seed = first_qubic_seed(phrase).unwrap();
            seed.with_read(|actual| {
                assert_eq!(actual, expected);
                Ok(())
            })
            .unwrap();
        }
        let unsupported_length = "abandon ".repeat(17) + "agent";
        assert!(Mnemonic::parse_in_normalized(Language::English, &unsupported_length).is_ok());
        let invalid_24_word_checksum = "zoo ".repeat(23) + "zoo";
        for invalid in [
            unsupported_length.as_str(),
            invalid_24_word_checksum.as_str(),
            "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon",
            "notaword abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about",
        ] {
            assert!(first_qubic_seed(invalid).is_err());
        }
    }

    #[test]
    fn matches_official_metamask_key_tree_vectors() {
        // @metamask/key-tree 7.0.0: BIP44CoinTypeNode + getBIP44AddressKeyDeriver,
        // then Qubic Snap hexToBase26(privateKey).padStart(55, 'z'). Public BIP39 fixtures.
        for (phrase, expected) in [
            (
                PHRASE,
                [
                    "bfgbxgveounyfdeguzpdbobmyrgyhnkcgkxoevborijidnndrdmgtik",
                    "dosulmagmjawhgozijupedlwymnjlbprrphtikkfzelwidqpiyeumfu",
                    "dnpwfjsuructvfmfylghhsvlxywvryqoyjtpwazgrtjyfvwpvhboopu",
                ],
            ),
            (
                "legal winner thank year wave sausage worth useful legal winner thank yellow",
                [
                    "drxxoaejdlpjeuxuidzkpmmjobbyoclzscssoouyccxflrzufideobn",
                    "brhlgrfsadwlruirjuoqnfmwbowacrxjlhrdnksxdcpzekapfivpywz",
                    "ziownnogzgabfjvdyqnckfjpkkknawrhjppuilbptycaiyjawednaqa",
                ],
            ),
            (
                "letter advice cage absurd amount doctor acoustic avoid letter advice cage above",
                [
                    "chxviejnulcjahhudlpkjkezdebqmupzwgjullozfqeutqptekbtyvv",
                    "zxpueuyntpaelutnmfiimswcjezraudgpehxfqbhpmibvorshlgkzkh",
                    "bqqcsvupmgqyygeccaxbsqvsvzwqzjohzakadlkxrrogmqswebendtc",
                ],
            ),
            (
                PHRASE_24,
                [
                    "zravkhmvoxzabwlahkhllgavqspraiaiyhqffeqnnnbfuwtnhfugvzt",
                    "bttxlcsgoxdeozllfpxfdtmammgxufvbnzkvshymimgnkfvrhqzgtta",
                    "zqlvweqmjqpdtmmzepoqnvfpzgmfjnugajhewogxocptrsvkknoihqn",
                ],
            ),
        ] {
            for (index, expected) in [0, 1, 42].into_iter().zip(expected) {
                let mut seed = qubic_seed(phrase.as_bytes(), index).unwrap();
                seed.with_read(|actual| {
                    assert_eq!(actual, expected.as_bytes());
                    Ok(())
                })
                .unwrap();
            }
        }
    }

    #[test]
    fn preserves_leading_zero_private_key_and_maximum_account() {
        // Index 697 has private key 0x0091cfb2...ad75ec7 in key-tree 7.0.0.
        for (index, expected) in [
            (
                697,
                "zzgutkgqdotqjujnqunpdvxjkmwxqlnxthfegmnskeyjdxlydyrcjit",
            ),
            (
                2_147_483_647,
                "bwrhqcetwowigyqeegkwupcmzvpceskvnacbnvqbiwnoiekvxhdumpg",
            ),
        ] {
            let mut seed = qubic_seed(PHRASE.as_bytes(), index).unwrap();
            seed.with_read(|actual| {
                assert_eq!(actual, expected.as_bytes());
                Ok(())
            })
            .unwrap();
        }
    }

    #[test]
    fn rejects_invalid_phrases_and_hardened_accounts() {
        for phrase in [
            b"".as_slice(),
            b"abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon",
            b"notaword abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about",
            b"abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about",
            &[0xff],
        ] {
            assert!(matches!(qubic_seed(phrase, 0), Err(Error::InvalidPhrase)));
        }
        for index in [2_147_483_648, u32::MAX] {
            assert!(matches!(
                qubic_seed(PHRASE.as_bytes(), index),
                Err(Error::InvalidAccount)
            ));
        }
    }

    #[test]
    fn accepts_phrase_whitespace_without_changing_account() {
        let phrase = format!(" \n{}\t", PHRASE.replace(' ', "  "));
        let mut seed = qubic_seed(phrase.as_bytes(), 0).unwrap();
        seed.with_read(|actual| {
            assert_eq!(
                actual,
                b"bfgbxgveounyfdeguzpdbobmyrgyhnkcgkxoevborijidnndrdmgtik"
            );
            Ok(())
        })
        .unwrap();
    }
}
