use crate::keys;
use serde::Serialize;
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Kind {
    #[serde(rename = "Send QUBIC")]
    SendQubic,
    #[serde(rename = "Transfer management rights")]
    TransferManagementRights,
    #[serde(rename = "Issue asset")]
    IssueAsset,
    #[serde(rename = "Transfer asset")]
    TransferAsset,
    #[serde(rename = "Place ask order")]
    PlaceAskOrder,
    #[serde(rename = "Place bid order")]
    PlaceBidOrder,
    #[serde(rename = "Cancel ask order")]
    CancelAskOrder,
    #[serde(rename = "Cancel bid order")]
    CancelBidOrder,
    #[serde(rename = "Create QSwap pool")]
    CreateQSwapPool,
    #[serde(rename = "Add liquidity")]
    AddLiquidity,
    #[serde(rename = "Remove liquidity")]
    RemoveLiquidity,
    #[serde(rename = "Swap exact QU for assets")]
    SwapExactQuForAssets,
    #[serde(rename = "Swap QU for exact assets")]
    SwapQuForExactAssets,
    #[serde(rename = "Swap exact assets for QU")]
    SwapExactAssetsForQu,
    #[serde(rename = "Swap assets for exact QU")]
    SwapAssetsForExactQu,
    #[serde(rename = "Transfer NFT")]
    TransferNft,
    #[serde(rename = "Create Escrow offer")]
    CreateEscrowOffer,
    #[serde(rename = "Accept Escrow offer")]
    AcceptEscrowOffer,
    #[serde(rename = "Make Escrow offer public")]
    MakeEscrowOfferPublic,
    #[serde(rename = "Cancel Escrow offer")]
    CancelEscrowOffer,
    #[serde(rename = "IPO bid")]
    IpoBid,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub id: String,
    pub kind: Kind,
    pub source: String,
    pub destination: String,
    pub amount: String,
    pub tick: u32,
    pub contract_index: Option<u32>,
    pub procedure: u16,
    pub fields: Vec<Field>,
}
#[derive(Clone, Serialize)]
pub struct Field {
    pub label: String,
    pub value: String,
}
struct Reader<'a> {
    data: &'a [u8],
    offset: usize,
    fields: Vec<Field>,
}
impl<'a> Reader<'a> {
    fn take(&mut self, size: usize) -> Result<&'a [u8], String> {
        let next = self.offset.checked_add(size).ok_or("Invalid input size")?;
        let bytes = self
            .data
            .get(self.offset..next)
            .ok_or("Truncated procedure input")?;
        self.offset = next;
        Ok(bytes)
    }
    fn field(&mut self, label: &str, value: String) {
        self.fields.push(Field {
            label: label.into(),
            value,
        });
    }
    fn identity(&mut self, label: &str) -> Result<(), String> {
        let value = keys::identity(self.take(32)?);
        self.field(label, value);
        Ok(())
    }
    fn number(&mut self, label: &str) -> Result<u64, String> {
        let bytes = self.take(8)?;
        let value = i64::from_le_bytes(bytes.try_into().unwrap());
        if value < 0 {
            return Err(format!("{label} cannot be negative"));
        }
        self.field(label, value.to_string());
        Ok(value as u64)
    }
    fn asset(&mut self, label: &str) -> Result<(), String> {
        self.identity(&format!("{label} issuer"))?;
        let symbol = asset_symbol(self.take(8)?.try_into().unwrap())?;
        self.field(label, symbol.into());
        Ok(())
    }
    fn padding(&mut self, n: usize) -> Result<(), String> {
        if self.take(n)?.iter().any(|b| *b != 0) {
            return Err("Nonzero procedure padding".into());
        }
        Ok(())
    }
    fn finish(self) -> Result<Vec<Field>, String> {
        if self.offset != self.data.len() {
            return Err("Unexpected procedure bytes".into());
        }
        Ok(self.fields)
    }
}
// Asset symbols share one wire format across transactions and Escrow responses.
pub(crate) fn asset_symbol(name: &[u8; 8]) -> Result<&str, String> {
    let end = name.iter().position(|b| *b == 0).unwrap_or(8);
    if end == 0
        || !name[..end]
            .iter()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        || name[end..].iter().any(|b| *b != 0)
    {
        return Err("Invalid asset name".into());
    }
    Ok(std::str::from_utf8(&name[..end]).unwrap())
}

fn management_procedure(index: u32) -> Option<u16> {
    match index {
        1 => Some(9),
        2 => Some(13),
        4 => Some(10),
        10 => Some(13),
        12 => Some(16),
        13 => Some(11),
        14 => Some(4),
        18 => Some(3),
        19 => Some(8),
        26 | 27 => Some(5),
        _ => None,
    }
}
pub fn decode(bytes: &[u8], id: String) -> Result<Summary, String> {
    if bytes.len() < 80 {
        return Err("Truncated transaction".into());
    }
    let source = keys::identity(&bytes[..32]);
    let destination = keys::identity(&bytes[32..64]);
    let amount = i64::from_le_bytes(bytes[64..72].try_into().unwrap());
    if amount < 0 {
        return Err("Negative transaction amount".into());
    }
    let tick = u32::from_le_bytes(bytes[72..76].try_into().unwrap());
    let procedure = u16::from_le_bytes(bytes[76..78].try_into().unwrap());
    let input_size = u16::from_le_bytes(bytes[78..80].try_into().unwrap()) as usize;
    if bytes.len() != 80 + input_size {
        return Err("Unsigned transaction length does not match header".into());
    }
    let destination_key = &bytes[32..64];
    let index = if destination_key[4..].iter().all(|b| *b == 0) {
        Some(u32::from_le_bytes(destination_key[..4].try_into().unwrap()))
    } else {
        None
    };
    let mut reader = Reader {
        data: &bytes[80..],
        offset: 0,
        fields: vec![
            Field {
                label: "Source".into(),
                value: source.clone(),
            },
            Field {
                label: "Destination".into(),
                value: destination.clone(),
            },
            Field {
                label: "Amount (QU)".into(),
                value: amount.to_string(),
            },
            Field {
                label: "Target tick".into(),
                value: tick.to_string(),
            },
            Field {
                label: "Procedure".into(),
                value: procedure.to_string(),
            },
        ],
    };
    let kind;
    if procedure == 0 {
        if input_size == 1 {
            reader.padding(1)?;
        } else if input_size != 0 {
            return Err("Unsupported transfer payload".into());
        }
        if amount == 0 {
            return Err("Transfer amount must be positive".into());
        }
        kind = Kind::SendQubic;
    } else if index.is_some_and(|i| management_procedure(i) == Some(procedure)) {
        reader.asset("Asset")?;
        reader.number("Shares")?;
        let target = u32::from_le_bytes(reader.take(4)?.try_into().unwrap());
        if management_procedure(target).is_none() && !matches!(target, 11 | 24) {
            return Err("Unsupported management destination".into());
        }
        reader.field("New managing contract", target.to_string());
        kind = Kind::TransferManagementRights;
    } else {
        match (index, procedure) {
            (Some(11), 25) | (Some(30), 10) => {
                reader.asset("Asset")?;
                reader.number("Shares")?;
                reader.field("New managing contract", "1".into());
                kind = Kind::TransferManagementRights;
            }
            (Some(24), 12) => {
                reader.number("QHEART shares")?;
                let target = u16::from_le_bytes(reader.take(2)?.try_into().unwrap());
                if !matches!(target, 1 | 13) {
                    return Err("Unsupported management destination".into());
                }
                reader.field("New managing contract", target.to_string());
                kind = Kind::TransferManagementRights;
            }
            (Some(1), 1) if input_size == 25 => {
                let symbol = asset_symbol(reader.take(8)?.try_into().unwrap())?;
                reader.field("Asset name", symbol.into());
                reader.number("Issued units")?;
                let unit = reader.take(8)?;
                reader.field(
                    "Unit of measurement",
                    format!(
                        "0x{}",
                        unit.iter().map(|b| format!("{b:02x}")).collect::<String>()
                    ),
                );
                let decimals = reader.take(1)?[0];
                reader.field("Decimal places", decimals.to_string());
                kind = Kind::IssueAsset;
            }
            (Some(1), 2) => {
                reader.identity("Asset issuer")?;
                reader.identity("Recipient")?;
                let symbol = asset_symbol(reader.take(8)?.try_into().unwrap())?;
                reader.field("Asset", symbol.into());
                reader.number("Shares")?;
                kind = Kind::TransferAsset;
            }
            (Some(1), p @ 5..=8) => {
                reader.asset("Asset")?;
                reader.number("Price per share (QU)")?;
                reader.number("Shares")?;
                kind = match p {
                    5 => Kind::PlaceAskOrder,
                    6 => Kind::PlaceBidOrder,
                    7 => Kind::CancelAskOrder,
                    _ => Kind::CancelBidOrder,
                };
            }
            (Some(13), 3) => {
                reader.asset("Asset")?;
                kind = Kind::CreateQSwapPool;
            }
            (Some(13), p @ 4..=9) => {
                reader.asset("Asset")?;
                kind = match p {
                    4 => {
                        reader.number("Asset deposit")?;
                        reader.number("Minimum QU deposit")?;
                        reader.number("Minimum asset deposit")?;
                        Kind::AddLiquidity
                    }
                    5 => {
                        reader.number("Liquidity shares burned")?;
                        reader.number("Minimum QU received")?;
                        reader.number("Minimum assets received")?;
                        Kind::RemoveLiquidity
                    }
                    6 => {
                        reader.number("Minimum assets received")?;
                        Kind::SwapExactQuForAssets
                    }
                    7 => {
                        reader.number("Exact assets received")?;
                        Kind::SwapQuForExactAssets
                    }
                    8 => {
                        reader.number("Assets sent")?;
                        reader.number("Minimum QU received")?;
                        Kind::SwapExactAssetsForQu
                    }
                    _ => {
                        reader.number("Maximum assets sent")?;
                        reader.number("Exact QU received")?;
                        Kind::SwapAssetsForExactQu
                    }
                };
            }
            (Some(12), 5) => {
                reader.identity("NFT recipient")?;
                let nft = u32::from_le_bytes(reader.take(4)?.try_into().unwrap());
                reader.field("NFT ID", nft.to_string());
                kind = Kind::TransferNft;
            }
            (Some(27), 1) => {
                reader.identity("Acceptor (zero identity means public)")?;
                for side in ["Provided", "Requested"] {
                    reader.number(&format!("{side} QU"))?;
                    let count = reader.number(&format!("{side} assets"))?;
                    if count > 4 {
                        return Err("Too many escrow assets".into());
                    }
                    for index in 0..count {
                        reader.asset(&format!("{side} asset {}", index + 1))?;
                        reader.number(&format!("{side} asset {} units", index + 1))?;
                    }
                    reader.padding((4 - count as usize) * 48)?;
                }
                kind = Kind::CreateEscrowOffer;
            }
            (Some(27), p @ 2..=4) => {
                reader.number("Deal index")?;
                kind = match p {
                    2 => Kind::AcceptEscrowOffer,
                    3 => Kind::MakeEscrowOfferPublic,
                    _ => Kind::CancelEscrowOffer,
                };
            }
            (Some(i), 1) if i > 0 && input_size == 16 => {
                let price = reader.number("IPO bid price (QU)")?;
                if price == 0 || price > 1_000_000_000_000_000 / 676 {
                    return Err("Invalid IPO price".into());
                }
                let quantity = u16::from_le_bytes(reader.take(2)?.try_into().unwrap());
                if quantity == 0 || quantity > 676 {
                    return Err("Invalid IPO quantity".into());
                }
                reader.field("IPO shares", quantity.to_string());
                reader.padding(6)?;
                kind = Kind::IpoBid;
            }
            _ => {
                return Err(
                    "Unsupported transaction procedure; native wallet cannot review it".into(),
                )
            }
        }
    }
    Ok(Summary {
        id,
        kind,
        source,
        destination,
        amount: amount.to_string(),
        tick,
        contract_index: index,
        procedure,
        fields: reader.finish()?,
    })
}
// A zero-tick draft delegates scheduling only; economic terms remain immutable.
pub fn check_schedule(tick: u32, offset: Option<u32>) -> Result<(), String> {
    match (tick, offset) {
        (0, Some(offset)) if offset > 0 => Ok(()),
        (1.., None) => Ok(()),
        _ => {
            Err("Use a zero-tick draft with a positive tick offset, or an exact target tick".into())
        }
    }
}
pub fn check_tick(target: u32, current: u32) -> Result<(), String> {
    if target <= current {
        return Err("Transaction tick expired; rebuild and review transaction".into());
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    fn transaction(index: u32, procedure: u16, input: &[u8]) -> Vec<u8> {
        let mut bytes = vec![0; 80];
        bytes[32..36].copy_from_slice(&index.to_le_bytes());
        bytes[64..72].copy_from_slice(&100i64.to_le_bytes());
        bytes[72..76].copy_from_slice(&100u32.to_le_bytes());
        bytes[76..78].copy_from_slice(&procedure.to_le_bytes());
        bytes[78..80].copy_from_slice(&(input.len() as u16).to_le_bytes());
        bytes.extend(input);
        bytes
    }

    #[test]
    fn scheduling_requires_an_explicit_draft_or_an_unchanged_exact_tick() {
        assert!(check_schedule(0, Some(34)).is_ok());
        assert!(check_schedule(100, None).is_ok());
        assert!(check_schedule(0, None).is_err());
        assert!(check_schedule(0, Some(0)).is_err());
        assert!(check_schedule(100, Some(34)).is_err());
    }
    #[test]
    fn decodes_every_existing_frontend_builder() {
        use base64::{engine::general_purpose::STANDARD, Engine};
        let fixtures: serde_json::Value =
            serde_json::from_str(include_str!("../tests/fixtures/frontend-transactions.json"))
                .unwrap();
        for fixture in fixtures.as_array().unwrap() {
            let bytes = STANDARD
                .decode(fixture["transaction"].as_str().unwrap())
                .unwrap();
            let result = decode(&bytes, "fixture".into());
            let summary = result.unwrap_or_else(|error| panic!("{}: {error}", fixture["name"]));
            let mut labels = std::collections::HashSet::new();
            assert!(
                summary
                    .fields
                    .iter()
                    .all(|field| labels.insert(&field.label)),
                "{} duplicate review labels",
                fixture["name"]
            );
        }
    }
    #[test]
    fn management_reviews_msvault_grants_and_fixed_qx_returns() {
        let mut input = vec![0; 32];
        input.extend(b"BITE\0\0\0\0");
        input.extend(7i64.to_le_bytes());
        for (index, procedure) in [(1, 9), (13, 11), (14, 4)] {
            let mut grant = input.clone();
            grant.extend(11u32.to_le_bytes());
            let summary = decode(&transaction(index, procedure, &grant), "grant".into()).unwrap();
            assert_eq!(summary.kind, Kind::TransferManagementRights);
            assert!(summary
                .fields
                .iter()
                .any(|field| { field.label == "New managing contract" && field.value == "11" }));
        }

        for (index, procedure) in [(11, 25), (30, 10)] {
            let summary = decode(&transaction(index, procedure, &input), "release".into()).unwrap();
            assert_eq!(summary.kind, Kind::TransferManagementRights);
            for (label, value) in [
                ("Asset", "BITE"),
                ("Shares", "7"),
                ("New managing contract", "1"),
            ] {
                assert!(summary
                    .fields
                    .iter()
                    .any(|field| { field.label == label && field.value == value }));
            }
            assert!(decode(
                &transaction(index, procedure, &input[..47]),
                "release".into()
            )
            .is_err());
            let mut invalid = input.clone();
            invalid.extend(13u32.to_le_bytes());
            assert!(decode(&transaction(index, procedure, &invalid), "release".into()).is_err());
        }
    }

    #[test]
    fn pulse_management_reviews_the_encoded_destination() {
        for target in [1u16, 13] {
            let mut input = 89983i64.to_le_bytes().to_vec();
            input.extend(target.to_le_bytes());
            let summary = decode(&transaction(24, 12, &input), "pulse".into()).unwrap();
            assert_eq!(summary.kind, Kind::TransferManagementRights);
            assert!(summary
                .fields
                .iter()
                .any(|field| { field.label == "QHEART shares" && field.value == "89983" }));
            assert!(summary.fields.iter().any(|field| {
                field.label == "New managing contract" && field.value == target.to_string()
            }));
            input.push(0);
            assert!(decode(&transaction(24, 12, &input), "pulse".into()).is_err());
        }
        let shares = 89983i64.to_le_bytes();
        assert!(decode(&transaction(24, 12, &shares), "pulse".into()).is_err());
        for target in [0u16, 24, 27] {
            let mut input = shares.to_vec();
            input.extend(target.to_le_bytes());
            assert!(decode(&transaction(24, 12, &input), "pulse".into()).is_err());
        }
    }

    #[test]
    fn rejects_unknown_and_extra_bytes() {
        assert!(decode(&transaction(13, 99, &[]), "x".into()).is_err());
        let mut bytes = transaction(1, 0, &[0]);
        bytes.push(1);
        assert!(decode(&bytes, "x".into()).is_err());
    }
    #[test]
    fn asset_symbols_require_uppercase_alphanumeric_and_zero_padding() {
        assert_eq!(asset_symbol(b"QX123\0\0\0").unwrap(), "QX123");
        assert_eq!(asset_symbol(b"ABCDEFG8").unwrap(), "ABCDEFG8");
        for invalid in [
            b"\0\0\0\0\0\0\0\0",
            b"lower\0\0\0",
            b"A\0B\0\0\0\0\0",
            b"A-1\0\0\0\0\0",
            b"\xff\0\0\0\0\0\0\0",
        ] {
            assert!(asset_symbol(invalid).is_err());
        }
    }

    #[test]
    fn ipo_kind_is_typed_and_keeps_its_review_label() {
        let mut input = vec![0; 16];
        input[..8].copy_from_slice(&100u64.to_le_bytes());
        input[8..10].copy_from_slice(&1u16.to_le_bytes());
        let summary = decode(&transaction(28, 1, &input), "x".into()).unwrap();
        assert_eq!(summary.kind, Kind::IpoBid);
        assert_eq!(serde_json::to_value(summary).unwrap()["kind"], "IPO bid");
    }

    #[test]
    fn native_zero_payload_and_tick() {
        assert_eq!(
            decode(&transaction(1, 0, &[0]), "x".into()).unwrap().kind,
            Kind::SendQubic
        );
        assert!(check_tick(100, 100).is_err());
        assert!(check_tick(101, 100).is_ok());
    }
}
