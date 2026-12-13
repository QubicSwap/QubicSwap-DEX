use crate::{
    input, keys,
    transaction::{asset_symbol, Field},
};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::json;
use std::collections::HashSet;

const DEAL_SIZE: usize = 464;
const CAPACITIES: [usize; 3] = [8, 32, 64];
const RESPONSE_SIZE: usize = 24 + (8 + 32 + 64) * DEAL_SIZE;
const MAX_AMOUNT: u64 = 1_000_000_000_000_000;
const FEE_PER_SHARE: u64 = 1_500_000;

#[derive(Clone, PartialEq, Eq)]
struct Asset {
    issuer: [u8; 32],
    name: [u8; 8],
    amount: u64,
}
#[derive(Clone, PartialEq, Eq)]
pub struct Snapshot {
    index: u64,
    procedure: u16,
    maker: [u8; 32],
    acceptor: Option<[u8; 32]>,
    offered_qu: u64,
    requested_qu: u64,
    offered: Vec<Asset>,
    requested: Vec<Asset>,
    creation_epoch: u16,
    share_fee: u64,
}

fn number(data: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(data[offset..offset + 8].try_into().unwrap())
}
fn identity(data: &[u8], offset: usize) -> [u8; 32] {
    data[offset..offset + 32].try_into().unwrap()
}
fn assets(data: &[u8], offset: usize, count: u64) -> Result<Vec<Asset>, String> {
    if count > 4 {
        return Err("Invalid Escrow asset count".into());
    }
    let mut result = Vec::new();
    let mut seen = HashSet::new();
    for slot in 0..count as usize {
        let position = offset + slot * 48;
        let issuer = identity(data, position);
        let name: [u8; 8] = data[position + 32..position + 40].try_into().unwrap();
        let amount = number(data, position + 40);
        if asset_symbol(&name).is_err() || amount >= MAX_AMOUNT || !seen.insert((issuer, name)) {
            return Err("Invalid Escrow asset terms".into());
        }
        result.push(Asset {
            issuer,
            name,
            amount,
        });
    }
    Ok(result)
}

// GetDeals replaces acceptorId with maker in proposed/public buckets; owned retains its recipient.
fn parse_response(
    data: &[u8],
    source: [u8; 32],
    index: u64,
    procedure: u16,
) -> Result<Snapshot, String> {
    if data.len() != RESPONSE_SIZE {
        return Err("Invalid Escrow GetDeals response size".into());
    }
    if ![2, 3, 4].contains(&procedure) || index == 0 || index > i64::MAX as u64 {
        return Err("Invalid indexed Escrow operation".into());
    }
    let mut position = 24;
    let mut indexes = HashSet::new();
    let mut found = None;
    for (bucket, capacity) in CAPACITIES.iter().enumerate() {
        let count = number(data, bucket * 8);
        if count > *capacity as u64 {
            return Err("Invalid Escrow deal count".into());
        }
        let mut populated = 0;
        for _ in 0..*capacity {
            let deal = &data[position..position + DEAL_SIZE];
            position += DEAL_SIZE;
            let deal_index = number(deal, 0);
            if deal_index == 0 {
                continue;
            }
            if deal_index > i64::MAX as u64 || !indexes.insert(deal_index) {
                return Err("Invalid or duplicate Escrow deal index".into());
            }
            populated += 1;
            let offered_qu = number(deal, 40);
            let requested_qu = number(deal, 248);
            let offered_count = number(deal, 48);
            let requested_count = number(deal, 256);
            let offered = assets(deal, 56, offered_count)?;
            let requested = assets(deal, 264, requested_count)?;
            let creation_epoch = u16::from_le_bytes(deal[456..458].try_into().unwrap());
            if offered_qu >= MAX_AMOUNT
                || requested_qu >= MAX_AMOUNT
                || offered_count + requested_count == 0
                || creation_epoch == 0
            {
                return Err("Invalid Escrow deal terms".into());
            }
            let eligible = if procedure == 2 {
                bucket != 0
            } else {
                bucket == 0
            };
            if deal_index != index || !eligible {
                continue;
            }
            let participant = identity(deal, 8);
            let mut escrow_key = [0; 32];
            escrow_key[0] = 27;
            let (maker, acceptor) = if bucket == 0 {
                (
                    source,
                    if participant == escrow_key {
                        None
                    } else {
                        Some(participant)
                    },
                )
            } else {
                (participant, if bucket == 2 { None } else { Some(source) })
            };
            let share_fee = offered
                .iter()
                .chain(&requested)
                .filter(|asset| asset.issuer == [0; 32])
                .try_fold(0u64, |total, asset| {
                    asset
                        .amount
                        .checked_mul(FEE_PER_SHARE)
                        .and_then(|fee| total.checked_add(fee))
                })
                .ok_or("Escrow share fee exceeds the supported range")?;
            found = Some(Snapshot {
                index,
                procedure,
                maker,
                acceptor,
                offered_qu,
                requested_qu,
                offered,
                requested,
                creation_epoch,
                share_fee,
            });
        }
        if populated != count {
            return Err("Escrow deal count does not match its payload".into());
        }
    }
    found.ok_or_else(|| "Escrow deal is no longer available for this wallet".into())
}

pub async fn fetch(source: &str, deal_index: u64, procedure: u16) -> Result<Snapshot, String> {
    let source = keys::decode_identity(source)?;
    let mut request = [0; 48];
    request[..32].copy_from_slice(&source);
    let response = crate::chain_review::client()?
        .post("https://rpc.qubic.org/live/v1/querySmartContract")
        .json(&json!({"contractIndex":27,"inputType":1,"inputSize":48,"requestData":STANDARD.encode(request)}))
        .send().await.map_err(|_| "Could not read canonical Escrow deal")?
        .error_for_status().map_err(|_| "Escrow query failed")?;
    let response = input::response_json(response).await?;
    let data = decode_response(
        response["responseData"]
            .as_str()
            .ok_or("Missing Escrow response data")?,
    )?;
    parse_response(&data, source, deal_index, procedure)
}

fn decode_response(encoded: &str) -> Result<Vec<u8>, String> {
    // GetDeals has fixed bucket capacities, so larger or shorter envelopes cannot be valid.
    if encoded.len() != RESPONSE_SIZE.div_ceil(3) * 4 {
        return Err("Invalid Escrow GetDeals response size".into());
    }
    STANDARD
        .decode(encoded)
        .map_err(|_| "Invalid Escrow response encoding".into())
}

impl Snapshot {
    pub fn deal_index(&self) -> u64 {
        self.index
    }
    pub fn check_amount(&self, amount: u64) -> Result<(), String> {
        if self.procedure == 2 {
            let minimum = self
                .requested_qu
                .checked_add(self.share_fee)
                .ok_or("Escrow invocation amount exceeds the supported range")?;
            if amount < minimum {
                return Err(
                    "Escrow transaction does not cover the requested QU and share fees".into(),
                );
            }
        }
        Ok(())
    }
    pub fn fields(&self) -> Vec<Field> {
        let mut fields = vec![
            Field {
                label: "Offer maker".into(),
                value: keys::identity(&self.maker),
            },
            Field {
                label: "Offer recipient".into(),
                value: self
                    .acceptor
                    .as_ref()
                    .map(|key| keys::identity(key))
                    .unwrap_or_else(|| "Public offer".into()),
            },
            Field {
                label: "Created in epoch".into(),
                value: self.creation_epoch.to_string(),
            },
        ];
        let accepting = self.procedure == 2;
        fields.push(Field {
            label: if accepting {
                "You provide QU (gross)"
            } else {
                "Offer requests QU"
            }
            .into(),
            value: self.requested_qu.to_string(),
        });
        fields.push(Field {
            label: if accepting {
                "You receive QU (after 1% fee)"
            } else {
                "Offer provides QU"
            }
            .into(),
            value: if accepting {
                self.offered_qu - self.offered_qu / 100
            } else {
                self.offered_qu
            }
            .to_string(),
        });
        for (side, entries) in [
            (
                if accepting {
                    "You provide"
                } else {
                    "Offer requests"
                },
                &self.requested,
            ),
            (
                if accepting {
                    "You receive"
                } else {
                    "Offer provides"
                },
                &self.offered,
            ),
        ] {
            for (position, asset) in entries.iter().filter(|asset| asset.amount > 0).enumerate() {
                let symbol = asset_symbol(&asset.name).unwrap();
                let share = asset.issuer == [0; 32];
                let amount = if accepting && side == "You receive" && !share {
                    asset.amount - asset.amount / 100
                } else {
                    asset.amount
                };
                fields.push(Field {
                    label: format!("{side} asset {} {symbol} (raw units)", position + 1),
                    value: amount.to_string(),
                });
                fields.push(Field {
                    label: format!("{side} asset {} issuer", position + 1),
                    value: keys::identity(&asset.issuer),
                });
            }
        }
        if accepting {
            fields.push(Field {
                label: "Share execution fees (QU)".into(),
                value: self.share_fee.to_string(),
            });
            fields.push(Field {
                label: "Token and QU settlement fee".into(),
                value: "1% of each non-share asset and QU amount; shares transfer in full".into(),
            });
        }
        fields
    }
}

#[cfg(test)]
pub(crate) fn review_fixture(procedure: u16) -> Snapshot {
    Snapshot {
        index: 12,
        procedure,
        maker: [3; 32],
        acceptor: Some([4; 32]),
        offered_qu: 100,
        requested_qu: 0,
        offered: vec![Asset {
            issuer: [5; 32],
            name: *b"QMINE\0\0\0",
            amount: 1000,
        }],
        requested: vec![Asset {
            issuer: [6; 32],
            name: *b"QCAP\0\0\0\0",
            amount: 50,
        }],
        creation_epoch: 186,
        share_fee: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn response() -> Vec<u8> {
        let mut bytes = vec![0; RESPONSE_SIZE];
        // Public deal #42: acceptor pays 700 valuable tokens, receives 1000 token units and 100 QU.
        bytes[16..24].copy_from_slice(&1u64.to_le_bytes());
        let offset = 24 + (8 + 32) * DEAL_SIZE;
        let deal = &mut bytes[offset..offset + DEAL_SIZE];
        deal[..8].copy_from_slice(&42u64.to_le_bytes());
        deal[8] = 9; // Maker public key, substituted by GetDeals.
        deal[40..48].copy_from_slice(&100u64.to_le_bytes());
        deal[48..56].copy_from_slice(&1u64.to_le_bytes());
        deal[56] = 8;
        deal[88..92].copy_from_slice(b"GOLD");
        deal[96..104].copy_from_slice(&1000u64.to_le_bytes());
        deal[256..264].copy_from_slice(&1u64.to_le_bytes());
        deal[264] = 7;
        deal[296..300].copy_from_slice(b"GOLD");
        deal[304..312].copy_from_slice(&700u64.to_le_bytes());
        deal[456..458].copy_from_slice(&227u16.to_le_bytes());
        bytes
    }
    #[test]
    fn escrow_rejects_noncanonical_asset_symbols() {
        let mut bytes = response();
        let symbol_offset = 24 + (8 + 32) * DEAL_SIZE + 88;
        bytes[symbol_offset..symbol_offset + 8].copy_from_slice(b"A\0B\0\0\0\0\0");
        assert!(parse_response(&bytes, [1; 32], 42, 2).is_err());
    }

    #[test]
    fn response_encoding_is_bounded_before_decoding() {
        let bytes = response();
        let encoded = STANDARD.encode(&bytes);
        assert_eq!(decode_response(&encoded).unwrap(), bytes);
        assert!(decode_response(&encoded[..encoded.len() - 4]).is_err());
        assert!(decode_response(&(encoded + "AAAA")).is_err());
        assert!(decode_response(&"!".repeat(RESPONSE_SIZE.div_ceil(3) * 4)).is_err());
    }
    #[test]
    fn zero_qu_acceptance_reviews_hidden_asset_debits_and_net_receipts() {
        let snapshot = parse_response(&response(), [1; 32], 42, 2).unwrap();
        snapshot.check_amount(0).unwrap();
        let fields = snapshot.fields();
        assert!(fields.iter().any(
            |field| field.label == "You provide asset 1 GOLD (raw units)" && field.value == "700"
        ));
        assert!(fields.iter().any(
            |field| field.label == "You receive asset 1 GOLD (raw units)" && field.value == "990"
        ));
        assert!(fields
            .iter()
            .any(|field| field.label == "You receive QU (after 1% fee)" && field.value == "99"));
        let labels: HashSet<_> = fields.iter().map(|field| &field.label).collect();
        assert_eq!(labels.len(), fields.len());
        let mut maker = [0; 32];
        maker[0] = 9;
        assert!(fields
            .iter()
            .any(|field| field.label == "Offer maker" && field.value == keys::identity(&maker)));
    }
    #[test]
    fn canonical_terms_change_and_wrong_account_bucket_cannot_pass_review() {
        let bytes = response();
        let original = parse_response(&bytes, [1; 32], 42, 2).unwrap();
        let mut changed = bytes.clone();
        let amount_offset = 24 + (8 + 32) * DEAL_SIZE + 304;
        changed[amount_offset..amount_offset + 8].copy_from_slice(&701u64.to_le_bytes());
        assert!(original != parse_response(&changed, [1; 32], 42, 2).unwrap());
        assert!(parse_response(&bytes, [1; 32], 42, 4).is_err());
        assert!(parse_response(&bytes, [1; 32], 43, 2).is_err());
    }
    #[test]
    fn rejects_truncation_count_mismatch_and_share_fee_shortfall() {
        let mut bytes = response();
        assert!(parse_response(&bytes[..bytes.len() - 1], [1; 32], 42, 2).is_err());
        bytes[16..24].copy_from_slice(&2u64.to_le_bytes());
        assert!(parse_response(&bytes, [1; 32], 42, 2).is_err());
        bytes[16..24].copy_from_slice(&1u64.to_le_bytes());
        let offset = 24 + (8 + 32) * DEAL_SIZE + 264;
        bytes[offset..offset + 32].fill(0); // Requested GOLD is a contract share.
        let snapshot = parse_response(&bytes, [1; 32], 42, 2).unwrap();
        assert!(snapshot.check_amount(700 * FEE_PER_SHARE - 1).is_err());
        snapshot.check_amount(700 * FEE_PER_SHARE).unwrap();
    }
}
