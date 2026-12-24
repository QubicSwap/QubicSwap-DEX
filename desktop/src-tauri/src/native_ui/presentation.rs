//! Public review terms shared by the Win32 and GTK transaction cards.

use super::{grouped, offer::Offer};
use crate::transaction::{Kind, Summary};
use std::{cell::Cell, time::Instant};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Side {
    Buy,
    Sell,
}

impl Side {
    pub fn label(self) -> &'static str {
        match self {
            Self::Buy => "BUY",
            Self::Sell => "SELL",
        }
    }
}

pub(super) struct SwapIssuer {
    pub label: String,
    pub address: String,
}

pub(super) struct Review {
    pub title: String,
    pub headline: String,
    pub side: Option<Side>,
    pub ipo_badge: Option<String>,
    pub swap_issuer: Option<SwapIssuer>,
    pub offer: Option<Offer>,
    pub expanded: Cell<Option<usize>>,
    pub address_motion: Cell<Option<(Instant, [f64; 2])>>,
    pub issuer: Option<super::OrderIssuer>,
    /// `None` until Rust has the indexer answer for a QX order.
    pub listing: std::cell::Cell<Option<super::Listing>>,
    pub rows: Vec<(String, String)>,
    pub divider: Option<usize>,
    pub footer_divider: bool,
    pub cancel: &'static str,
    pub confirm: String,
    pub fee: Option<String>,
    pub impact_color: Option<u32>,
}

fn quantity(number: u128, symbol: &str) -> String {
    if symbol.is_empty() {
        grouped(number)
    } else {
        format!("{} {symbol}", grouped(number))
    }
}

fn contract_name(index: u32) -> Option<&'static str> {
    Some(match index {
        1 => "QX",
        2 => "Quottery",
        4 => "QUtil",
        10 => "QVault",
        11 => "MSVAULT",
        12 => "QBay",
        13 => "QSWAP",
        14 => "Nostromo",
        18 => "QIP",
        19 => "QRaffle",
        24 => "Pulse",
        26 => "QUsino",
        27 => "Escrow",
        30 => "QTreat",
        _ => return None,
    })
}

impl Review {
    pub fn addresses(&self) -> impl Iterator<Item = &str> {
        self.swap_issuer
            .iter()
            .map(|issuer| issuer.address.as_str())
            .chain(
                self.rows
                    .iter()
                    .filter(|(label, value)| Self::is_transfer_address(label, value))
                    .map(|(_, value)| value.as_str()),
            )
            .chain(
                self.offer
                    .iter()
                    .filter_map(|offer| offer.recipient.as_deref()),
            )
            .chain(
                self.offer
                    .iter()
                    .flat_map(|offer| &offer.sides)
                    .flat_map(|side| &side.assets)
                    .map(|asset| asset.issuer.as_str())
                    .filter(|id| id.len() == 60),
            )
    }

    pub fn is_transfer_address(label: &str, value: &str) -> bool {
        // Contract switches use the same labels with contract names.
        matches!(label, "From" | "To") && value.len() == 60
    }

    pub fn toggle_address(&self, index: usize, animate: bool) {
        let transfer = self
            .rows
            .iter()
            .any(|(label, value)| Self::is_transfer_address(label, value));
        let motion = (transfer && animate).then(|| (Instant::now(), self.address_progress()));
        self.expanded
            .set((self.expanded.get() != Some(index)).then_some(index));
        self.address_motion.set(motion);
    }

    // Both rows use one clock so switching between them keeps the card height steady.
    pub fn address_progress(&self) -> [f64; 2] {
        let target = [0, 1].map(|index| {
            if self.expanded.get() == Some(index) {
                1.0
            } else {
                0.0
            }
        });
        let Some((start, from)) = self.address_motion.get() else {
            return target;
        };
        let time = start.elapsed().as_secs_f64() / 0.2;
        if time >= 1.0 {
            self.address_motion.set(None);
            return target;
        }
        // The web transition uses cubic-bezier(.4, 0, .2, 1).
        let (mut lo, mut hi) = (0.0, 1.0);
        for _ in 0..12 {
            let t = (lo + hi) / 2.0;
            if t * (1.2 + t * (-1.8 + 1.6 * t)) < time {
                lo = t
            } else {
                hi = t
            }
        }
        let eased = lo * lo * (3.0 - 2.0 * lo);
        [0, 1].map(|i| from[i] + (target[i] - from[i]) * eased)
    }

    pub fn from_summary(
        summary: &Summary,
        qswap_preview: Option<&super::QswapPreview>,
    ) -> Result<Self, String> {
        use Kind::*;

        let kind = summary.kind;
        let field = |label: &str| super::review_field(summary, label);
        let number = |label: &str| super::review_number(summary, label);
        let qty = |label: &str, symbol: &str| -> Result<String, String> {
            Ok(quantity(number(label)?, symbol))
        };
        let amount = number("Amount (QU)")?;
        let amount_qu = |symbol| quantity(amount, symbol);
        let mut rows = Vec::new();
        let mut row = |label: &str, value: String| rows.push((label.to_owned(), value));
        let mut fee = None;
        let mut impact_color = None;
        let mut attached_shown = false;
        let mut side = None;
        let mut ipo_badge = None;
        let mut issuer_asset = None;
        let mut title_case = false;
        let mut footer_divider = true;
        let offer = super::offer::review(summary)?;

        let (title, headline, confirm) = match kind {
            PlaceAskOrder | PlaceBidOrder | CancelAskOrder | CancelBidOrder => {
                let buy = matches!(kind, PlaceBidOrder | CancelBidOrder);
                let cancel = matches!(kind, CancelAskOrder | CancelBidOrder);
                title_case = kind == PlaceBidOrder;
                side = Some(if buy { Side::Buy } else { Side::Sell });
                footer_divider = cancel;
                let asset = field("Asset")?;
                let total = number("Price per share (QU)")? * number("Shares")?;
                row("Price", qty("Price per share (QU)", "QUS")?);
                row("Quantity", qty("Shares", asset)?);
                row(
                    if title_case { "Total cost" } else { "Total" },
                    quantity(total, "QUS"),
                );
                if amount != if title_case { total } else { 0 } {
                    row("Transaction amount", amount_qu("QUS"));
                }
                if !buy && !cancel {
                    // QX estimates commission on a full fill with this overflow threshold.
                    let commission = if total < 3_074_457_345_618 {
                        total * 3 / 1_000
                    } else {
                        total / 333
                    };
                    fee = Some(quantity(commission + 1, "QU"));
                }
                attached_shown = true;
                (
                    if title_case {
                        "Confirm order"
                    } else {
                        "Order Confirmation"
                    }
                    .into(),
                    format!("{asset}/QUS"),
                    if cancel {
                        "Cancel order".into()
                    } else if buy {
                        format!("Buy {asset}")
                    } else {
                        format!("Sell {asset}")
                    },
                )
            }
            SendQubic | TransferAsset | TransferNft => {
                row("From", summary.source.clone());
                match kind {
                    SendQubic => {
                        row("To", summary.destination.clone());
                        row("Amount", amount_qu("QUS"));
                        attached_shown = true;
                    }
                    TransferAsset => {
                        let asset = field("Asset")?;
                        issuer_asset = Some(asset);
                        row("To", field("Recipient")?.into());
                        row("Amount", qty("Shares", asset)?);
                        if amount == 100 {
                            fee = Some(amount_qu("QUBIC"));
                        }
                    }
                    _ => {
                        row("To", field("NFT recipient")?.into());
                        row("Amount", "1 NFT".into());
                        row("NFT ID", field("NFT ID")?.into());
                    }
                }
                ("Transfer Confirmation".into(), String::new(), "Send".into())
            }
            SwapExactQuForAssets | SwapQuForExactAssets | SwapExactAssetsForQu
            | SwapAssetsForExactQu => {
                issuer_asset = Some(field("Asset")?);
                let swap = super::swap::review(summary, qswap_preview)?;
                for (label, value) in swap.rows {
                    row(&label, value);
                }
                attached_shown = swap.from_qu;
                fee = swap.fee;
                impact_color = swap.impact_color;
                ("Swap Confirmation".into(), swap.headline, swap.confirm)
            }
            AddLiquidity | RemoveLiquidity => {
                let asset = field("Asset")?;
                issuer_asset = Some(asset);
                let liquidity = super::liquidity::review(summary, qswap_preview)?;
                for (label, value) in liquidity.rows {
                    row(&label, value);
                }
                fee = liquidity.fee;
                attached_shown = kind == AddLiquidity;
                if kind == AddLiquidity {
                    (
                        "Add Liquidity".into(),
                        format!("{asset}/QUS"),
                        format!("Add {asset}"),
                    )
                } else {
                    (
                        "Remove Liquidity".into(),
                        format!("{asset}/QUS"),
                        "Remove".into(),
                    )
                }
            }
            TransferManagementRights => {
                let from = summary.contract_index.ok_or("Missing managing contract")?;
                let to = u32::try_from(number("New managing contract")?)
                    .map_err(|_| "Invalid managing contract")?;
                let pulse = summary
                    .fields
                    .iter()
                    .any(|field| field.label == "QHEART shares");
                let asset = if pulse { "QHEART" } else { field("Asset")? };
                if !pulse {
                    issuer_asset = Some(asset);
                }
                let from_name = contract_name(from);
                let to_name = contract_name(to);
                let contract = |name: Option<&str>, index| match name {
                    Some(name) => format!("{name} (#{index})"),
                    None => format!("Contract #{index}"),
                };
                row("Token", asset.into());
                row("From", contract(from_name, from));
                row("To", contract(to_name, to));
                row(
                    "Amount",
                    qty(if pulse { "QHEART shares" } else { "Shares" }, asset)?,
                );
                let fee_bearing = from_name.is_some()
                    && to_name.is_some()
                    && from != to
                    && !matches!(from, 1 | 2)
                    && if from == 24 {
                        to == 1
                    } else {
                        to != 24 || asset == "QHEART"
                    };
                if fee_bearing && amount == 100 {
                    fee = Some(amount_qu("QUBIC"));
                }
                ("Switch Contract".into(), String::new(), "Switch".into())
            }
            IpoBid => {
                let contract = summary.contract_index.ok_or("Missing IPO contract")?;
                row(
                    "Maximum price per share",
                    qty("IPO bid price (QU)", "QUBIC")?,
                );
                row("Number of shares", qty("IPO shares", "")?);
                row(
                    "Cost",
                    quantity(
                        number("IPO bid price (QU)")? * number("IPO shares")?,
                        "QUBIC",
                    ),
                );
                if amount != 0 {
                    row("Transaction amount", amount_qu("QUBIC"));
                }
                attached_shown = true;
                ipo_badge = Some(format!("Contract #{contract}"));
                ("Place bid".into(), "IPO bid".into(), "Place bid".into())
            }
            CreateQSwapPool => {
                let asset = field("Asset")?;
                row("Asset", asset.into());
                row("Issuer", field("Asset issuer")?.into());
                row("Total creation fee", amount_qu("QUS"));
                attached_shown = true;
                (
                    "Create Pool".into(),
                    format!("{asset}/QUS"),
                    "Create pool".into(),
                )
            }
            IssueAsset => {
                let asset = field("Asset name")?;
                row("Symbol", asset.into());
                row("Issued by", summary.source.clone());
                row("Total shares", qty("Issued units", "")?);
                row("Decimal places", field("Decimal places")?.into());
                row("Managing contract", "QX (#1)".into());
                row("Network issuance fee", amount_qu("QUBIC"));
                attached_shown = true;
                (
                    "Review the permanent record".into(),
                    asset.into(),
                    format!("Issue {asset}"),
                )
            }
            CreateEscrowOffer => ("Review offer".into(), String::new(), "Create offer".into()),
            AcceptEscrowOffer | MakeEscrowOfferPublic | CancelEscrowOffer => {
                let index = field("Deal index")?;
                if kind == AcceptEscrowOffer {
                    row(
                        "Settlement fee",
                        field("Token and QU settlement fee")?.into(),
                    );
                    row(
                        "Share execution fees",
                        qty("Share execution fees (QU)", "QUS")?,
                    );
                }
                let (title, confirm) = match kind {
                    AcceptEscrowOffer => (format!("Accept offer #{index}"), "Proceed"),
                    MakeEscrowOfferPublic => (format!("Make offer #{index} public"), "Make public"),
                    _ => (format!("Cancel offer #{index}"), "Cancel offer"),
                };
                (title, String::new(), confirm.into())
            }
        };
        if !attached_shown && fee.is_none() && amount != 0 {
            if offer.is_some() {
                row("QU sent (trade amount and fees)", amount_qu("QUS"));
            } else {
                row("Transaction amount", amount_qu("QUBIC"));
            }
        }
        let mut swap_issuer = None;
        if let Some(asset) = issuer_asset {
            let address = field("Asset issuer")?;
            if matches!(
                kind,
                TransferAsset | AddLiquidity | RemoveLiquidity | TransferManagementRights
            ) && address == "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAFXIB"
            {
                rows.insert(0, ("Asset type".into(), "Contract shares".into()));
            } else if kind != TransferAsset {
                swap_issuer = Some(SwapIssuer {
                    label: format!("{asset} issuer"),
                    address: address.into(),
                });
            }
        }
        let divider = [
            if title_case { "Total cost" } else { "Total" },
            "Amount",
            "QU sent (trade amount and fees)",
        ]
        .iter()
        .find_map(|target| rows.iter().position(|(label, _)| label == target));
        Ok(Self {
            title,
            headline,
            side,
            ipo_badge,
            swap_issuer,
            offer,
            expanded: Default::default(),
            address_motion: Default::default(),
            issuer: super::order_issuer(summary)?,
            listing: Default::default(),
            rows,
            divider,
            footer_divider,
            fee,
            impact_color,
            cancel: if title_case { "Cancel" } else { "CANCEL" },
            confirm: if title_case {
                confirm
            } else {
                confirm.to_ascii_uppercase()
            },
        })
    }

    #[cfg(any(target_os = "windows", target_os = "linux"))]
    pub fn emphasis(&self, index: usize) -> bool {
        let label = self.rows[index].0.as_str();
        self.divider == Some(index)
            || label == "Transaction amount"
            || label.starts_with("You pay")
            || label.starts_with("You receive")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{engine::general_purpose::STANDARD, Engine};
    use serde_json::{json, Value};

    fn appkit_terms(name: &str, review: Review) -> Value {
        let button = match review.fee {
            Some(fee) => format!("{}\n+ {fee} fee", review.confirm),
            None => review.confirm,
        };
        json!([
            name,
            review.title,
            review.headline,
            review
                .ipo_badge
                .as_deref()
                .unwrap_or_else(|| review.side.map_or("", Side::label)),
            if let Some(offer) = review.offer {
                json!([offer, review.rows])
            } else {
                json!(review.rows)
            },
            review.divider,
            review.footer_divider,
            review.cancel,
            button
        ])
    }

    #[test]
    fn qx_order_issuer_comes_from_the_encoded_asset() {
        let fixtures: Vec<Value> = serde_json::from_str(include_str!(
            "../../tests/fixtures/frontend-transactions.json"
        ))
        .unwrap();
        let bid = fixtures
            .iter()
            .find(|f| f["name"] == "AddToBidOrder")
            .unwrap();
        let mut bytes = STANDARD
            .decode(bid["transaction"].as_str().unwrap())
            .unwrap();
        for (symbol, address, label) in [
            (
                "CODED",
                "CODEDBUUDDYHECBVSUONSSWTOJRCLZSWHFHZIUWVFGNWVCKIWJCSDSWGQAAI",
                "CODED...GQAAI",
            ),
            (
                "GARTH",
                "PHOENIXCLQOBHDZCHJOCKCPZVTKALQBMXYOEDBUHSDCJRMTUCUBPLSUFNBIE",
                "PHOEN...FNBIE",
            ),
        ] {
            bytes[80..112].copy_from_slice(&crate::keys::decode_identity(address).unwrap());
            bytes[112..117].copy_from_slice(symbol.as_bytes());
            let summary = crate::transaction::decode(&bytes, "order".into()).unwrap();
            let review = Review::from_summary(&summary, None).unwrap();
            // Approval stays disabled until Rust has the indexer answer.
            assert_eq!(review.listing.get(), None);
            let issuer = review.issuer.unwrap();
            assert_eq!(issuer.label, label);
            assert_eq!(
                issuer.hint,
                format!("View issuer {address} on Qubic Explorer")
            );
            assert_eq!(
                issuer.url,
                format!("https://explorer.qubic.org/network/address/{address}")
            );
        }
    }

    #[test]
    fn add_liquidity_keeps_the_fee_and_limits_separate_from_the_quote() {
        let mut draft = [0u8; 144];
        draft[32] = 13;
        draft[64..72].copy_from_slice(&100_100u64.to_le_bytes());
        draft[76] = 4;
        draft[78] = 64;
        draft[80..112].fill(1);
        draft[112..117].copy_from_slice(b"GARTH");
        draft[120] = 14;
        draft[128] = 99;
        draft[136] = 13;
        let summary = crate::transaction::decode(&draft, "add".into()).unwrap();
        let preview = serde_json::from_value(json!({
            "usedQu": "100", "usedAsset": "14", "estimatedLp": "36", "slippageBps": 50
        }))
        .unwrap();
        let review = Review::from_summary(&summary, Some(&preview)).unwrap();
        assert_eq!(review.swap_issuer.unwrap().label, "GARTH issuer");
        assert_eq!(review.fee.as_deref(), Some("100,000 QUS"));
        assert_eq!(
            json!(review.rows),
            json!([
                ["You deposit", "100 QUS + 14 GARTH"],
                ["Estimated LP minted", "36"],
                ["Min QUS", "99 QUS"],
                ["Min GARTH", "13 GARTH"],
                ["Slippage used", "0.50%"],
            ])
        );

        draft[120] = 15;
        let partial = crate::transaction::decode(&draft, "partial".into()).unwrap();
        let review = Review::from_summary(&partial, Some(&preview)).unwrap();
        assert_eq!(review.rows[0].1, "100 QUS + 14 GARTH");
        assert_eq!(review.rows[1].1, "100 QUS + 15 GARTH");

        draft[128] = 98;
        let changed = crate::transaction::decode(&draft, "changed".into()).unwrap();
        let review = Review::from_summary(&changed, Some(&preview)).unwrap();
        assert_eq!(
            review.rows,
            Review::from_summary(&changed, None).unwrap().rows
        );
        assert_eq!(review.rows[1].1, "98 QUS");
    }

    #[test]
    fn decoded_transaction_reviews_match_appkit_terms() {
        let fixtures: Vec<Value> = serde_json::from_str(include_str!(
            "../../tests/fixtures/frontend-transactions.json"
        ))
        .unwrap();
        let expected: Vec<Value> = serde_json::from_str(include_str!(
            "../../tests/fixtures/appkit-review-terms.json"
        ))
        .unwrap();
        assert_eq!(fixtures.len(), expected.len());
        let mut kinds = Vec::new();
        for (fixture, terms) in fixtures.iter().zip(expected) {
            let name = fixture["name"].as_str().unwrap();
            let bytes = STANDARD
                .decode(fixture["transaction"].as_str().unwrap())
                .unwrap();
            let mut summary = crate::transaction::decode(&bytes, name.into()).unwrap();
            if !kinds.contains(&summary.kind) {
                kinds.push(summary.kind);
            }
            if summary.contract_index == Some(27) && matches!(summary.procedure, 2..=4) {
                summary
                    .fields
                    .extend(crate::escrow::review_fixture(summary.procedure).fields());
            }
            let review = Review::from_summary(&summary, None).unwrap();
            assert_eq!(review.issuer.is_some(), review.side.is_some(), "{name}");
            if name.starts_with("Swap")
                || name.ends_with("Liquidity")
                || name.starts_with("Management ")
            {
                let issuer = review.swap_issuer.as_ref().unwrap();
                assert_eq!(issuer.label, "QMINE issuer");
                assert_eq!(
                    issuer.address,
                    "BZBQFLLBNCXEMGLOBHUVFTLUPLVCPQUASSILFABOFFBCADQSSUPNWLZBQEXK"
                );
                assert_eq!(review.expanded.get(), None);
            } else {
                assert!(review.swap_issuer.is_none(), "{name}");
            }
            let recipient = match summary.kind {
                Kind::SendQubic => Some(summary.destination.as_str()),
                Kind::TransferAsset => {
                    Some(super::super::review_field(&summary, "Recipient").unwrap())
                }
                Kind::TransferNft => {
                    Some(super::super::review_field(&summary, "NFT recipient").unwrap())
                }
                _ => None,
            };
            if let Some(recipient) = recipient {
                assert!(review.addresses().eq([summary.source.as_str(), recipient]));
                review.toggle_address(0, false);
                assert_eq!(review.address_progress(), [1.0, 0.0]);
                review.toggle_address(1, true);
                assert_eq!(review.expanded.get(), Some(1));
                assert_eq!(review.address_motion.get().unwrap().1, [1.0, 0.0]);
                review.toggle_address(1, false);
                assert_eq!(review.address_progress(), [0.0, 0.0]);
            }
            assert_eq!(appkit_terms(name, review), terms, "{name}");

            // Give the four swap fixtures a normal fee and a quote at 0.5% slippage.
            let swap = match summary.kind {
                Kind::SwapExactQuForAssets => {
                    Some((110_000u64, "101", "10,000 QUS", "101 QMINE", "100 QMINE"))
                }
                Kind::SwapQuForExactAssets => {
                    Some((101_007, "1001", "1,001 QUS", "123 QMINE", "1,007 QUS"))
                }
                Kind::SwapExactAssetsForQu => {
                    Some((100_000, "1006", "123 QMINE", "1,006 QUS", "1,000 QUS"))
                }
                Kind::SwapAssetsForExactQu => {
                    Some((100_000, "122", "122 QMINE", "1,000 QUS", "123 QMINE"))
                }
                _ => None,
            };
            if let Some((amount, quote, pay, receive, limit)) = swap {
                let mut draft = bytes.clone();
                draft[64..72].copy_from_slice(&amount.to_le_bytes());
                let swap = crate::transaction::decode(&draft, name.into()).unwrap();
                let market = swap.kind == Kind::SwapQuForExactAssets;
                let preview = serde_json::from_value(json!({
                    "quotedAmount": quote, "slippageBps": 50, "priceImpact": 0.34, "market": market
                }))
                .unwrap();
                let card = Review::from_summary(&swap, Some(&preview)).unwrap();
                assert_eq!(card.fee.as_deref(), Some("100,000 QUS execution"));
                let (impact, color) = if market {
                    ("0.3400%", 0x05df72)
                } else {
                    ("0.34%", 0x28a745)
                };
                assert_eq!(card.impact_color, Some(color));
                assert_eq!(
                    card.rows.iter().map(|r| r.1.as_str()).collect::<Vec<_>>(),
                    [pay, receive, limit, impact]
                );
            }

            if summary.kind == Kind::RemoveLiquidity {
                let preview = serde_json::from_value(json!({
                    "expectedQu": "1006", "expectedAsset": "31", "slippageBps": 50
                }))
                .unwrap();
                let quoted = Review::from_summary(&summary, Some(&preview)).unwrap();
                assert_eq!(
                    json!(quoted.rows),
                    json!([
                        ["LP to burn", "100 LP"],
                        ["Estimated QUS out", "1,006 QUS"],
                        ["Estimated QMINE out", "31 QMINE"],
                        ["Min QUS", "1,000 QUS"],
                        ["Min QMINE", "30 QMINE"],
                        ["Slippage used", "0.50%"],
                    ])
                );
            }

            if summary.kind == Kind::CreateEscrowOffer {
                let mut public = bytes.clone();
                public[80..112].fill(0);
                let summary = crate::transaction::decode(&public, name.into()).unwrap();
                let review = Review::from_summary(&summary, None).unwrap();
                assert!(review.offer.as_ref().unwrap().recipient.is_none());
                assert_eq!(review.addresses().count(), 2);
            }

            if summary.kind == Kind::AcceptEscrowOffer {
                // Issuers belong to slots even when two assets have the same symbol.
                let other = crate::keys::identity(&[8; 32]);
                for (slot, issuer) in [(2, other.clone()), (3, crate::keys::identity(&[0; 32]))] {
                    summary.fields.push(crate::transaction::Field {
                        label: format!("You receive asset {slot} QMINE (raw units)"),
                        value: slot.to_string(),
                    });
                    summary.fields.push(crate::transaction::Field {
                        label: format!("You receive asset {slot} issuer"),
                        value: issuer,
                    });
                }
                let offer = Review::from_summary(&summary, None).unwrap().offer.unwrap();
                let [_, received] = offer.sides;
                assert_eq!(received.assets[1].issuer, crate::keys::identity(&[5; 32]));
                assert_eq!(received.assets[2].issuer, other);
                assert_eq!(received.assets[3].issuer, "Contract shares");
            }

            if summary.kind == Kind::PlaceAskOrder {
                // Both commission branches, including a total beyond u64.
                for (price, shares, fee, total) in [
                    (
                        3_074_457_345_617i64,
                        1i64,
                        "9,223,372,037 QU",
                        "3,074,457,345,617 QUS",
                    ),
                    (
                        3_074_457_345_618,
                        1,
                        "9,232,604,642 QU",
                        "3,074,457,345,618 QUS",
                    ),
                    (
                        i64::MAX,
                        i64::MAX,
                        "255,467,242,433,136,984,526,717,440,793,490,995 QU",
                        "85,070,591,730,234,615,847,396,907,784,232,501,249 QUS",
                    ),
                ] {
                    let mut order = bytes.clone();
                    order[120..128].copy_from_slice(&price.to_le_bytes());
                    order[128..136].copy_from_slice(&shares.to_le_bytes());
                    let review = Review::from_summary(
                        &crate::transaction::decode(&order, name.into()).unwrap(),
                        None,
                    )
                    .unwrap();
                    assert_eq!(review.fee.as_deref(), Some(fee));
                    assert_eq!(review.rows[2].1, total);
                }
            }
        }
        assert_eq!(kinds.len(), 21);
    }
}
