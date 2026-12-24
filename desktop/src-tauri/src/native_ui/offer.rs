//! Both native layouts use the same decoded offer, in the signer's order.
use super::{grouped, review_field};
use crate::transaction::{Kind::*, Summary};
use serde::Serialize;

const ZERO: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAFXIB";

#[derive(Serialize)]
pub(super) struct Offer {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recipient: Option<String>,
    pub sides: [Side; 2],
}

#[derive(Serialize)]
pub(super) struct Side {
    pub title: &'static str,
    pub note: &'static str,
    pub assets: Vec<Asset>,
}

#[derive(Serialize)]
pub(super) struct Asset {
    pub symbol: String,
    pub amount: String,
    pub issuer: String,
}

pub(super) fn review(summary: &Summary) -> Result<Option<Offer>, String> {
    let field = |label: &str| review_field(summary, label);
    let creating = summary.kind == CreateEscrowOffer;
    let accepting = summary.kind == AcceptEscrowOffer;
    if !matches!(
        summary.kind,
        CreateEscrowOffer | AcceptEscrowOffer | MakeEscrowOfferPublic | CancelEscrowOffer
    ) {
        return Ok(None);
    }
    let side = |title, prefix: &str, qu: &str, note| -> Result<Side, String> {
        let mut assets = Vec::new();
        let mut add = |name: &str, amount: &str, issuer: &str| -> Result<(), String> {
            let units = amount.parse::<u64>().map_err(|_| "Invalid offer amount")?;
            assets.push(Asset {
                symbol: name.into(),
                amount: grouped(units.into()),
                issuer: if issuer == ZERO {
                    "Contract shares"
                } else {
                    issuer
                }
                .into(),
            });
            Ok(())
        };
        let qu = field(qu)?;
        if creating {
            let count = field(&format!("{prefix} assets"))?
                .parse::<usize>()
                .map_err(|_| "Invalid offer asset count")?;
            if qu != "0" || count == 0 {
                add("QUS", qu, "")?;
            }
            for slot in 1..=count {
                let key = format!("{prefix} asset {slot}");
                add(
                    field(&key)?,
                    field(&format!("{key} units"))?,
                    field(&format!("{key} issuer"))?,
                )?;
            }
        } else {
            add("QUS", qu, "")?;
            let prefix = format!("{prefix} asset ");
            for term in &summary.fields {
                // The snapshot pairs each quantity and issuer by side and slot, not symbol.
                let Some(key) = term
                    .label
                    .strip_prefix(&prefix)
                    .and_then(|s| s.strip_suffix(" (raw units)"))
                else {
                    continue;
                };
                let (slot, symbol) = key.split_once(' ').ok_or("Invalid offer asset")?;
                add(
                    symbol,
                    &term.value,
                    field(&format!("{prefix}{slot} issuer"))?,
                )?;
            }
        }
        Ok(Side {
            title,
            note,
            assets,
        })
    };
    let sides = if creating {
        [
            side("You provide", "Provided", "Provided QU", "")?,
            side("You receive", "Requested", "Requested QU", "")?,
        ]
    } else if accepting {
        [
            side(
                "You provide",
                "You provide",
                "You provide QU (gross)",
                "Gross",
            )?,
            side(
                "You receive",
                "You receive",
                "You receive QU (after 1% fee)",
                "After fees",
            )?,
        ]
    } else {
        [
            side("Offer provides", "Offer provides", "Offer provides QU", "")?,
            side("Offer requests", "Offer requests", "Offer requests QU", "")?,
        ]
    };
    let recipient = if creating {
        let acceptor = field("Acceptor (zero identity means public)")?;
        (acceptor != ZERO).then(|| acceptor.to_owned())
    } else {
        None
    };
    Ok(Some(Offer { recipient, sides }))
}
