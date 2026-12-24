//! Liquidity terms shared by AppKit, Win32 and GTK.
use super::{grouped, review_field, review_number, QswapPreview, EXECUTION_FEE};
use crate::transaction::{Kind, Summary};

#[derive(serde::Serialize)]
pub(super) struct LiquidityReview {
    pub rows: Vec<(String, String)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fee: Option<String>,
}

// Match the form's rounding, including withdrawals that return zero on one side.
fn checked_amount(raw: &str, bps: u16, minimum: u128) -> Option<u128> {
    if bps > 5000 {
        return None;
    }
    let amount = u128::from(raw.parse::<u64>().ok()?);
    let rounded = amount * (10_000 - u128::from(bps)) / 10_000;
    let expected = if amount == 0 { 0 } else { rounded.max(1) };
    (expected == minimum).then_some(amount)
}

pub(super) fn review(
    summary: &Summary,
    preview: Option<&QswapPreview>,
) -> Result<LiquidityReview, String> {
    let asset = review_field(summary, "Asset")?;
    let sent = review_number(summary, "Amount (QU)")?;
    let add = summary.kind == Kind::AddLiquidity;
    let (min_qu, min_shares) = if add {
        (
            review_number(summary, "Minimum QU deposit")?,
            review_number(summary, "Minimum asset deposit")?,
        )
    } else {
        (
            review_number(summary, "Minimum QU received")?,
            review_number(summary, "Minimum assets received")?,
        )
    };
    let mut rows = Vec::new();
    let mut fee = None;
    let mut slippage = None;
    if !add {
        let burn = review_number(summary, "Liquidity shares burned")?;
        rows.push(("LP to burn".into(), format!("{} LP", grouped(burn))));
        if sent == EXECUTION_FEE {
            fee = Some(format!("{} QUS", grouped(sent)));
        }
        if let Some(QswapPreview::Remove {
            expected_qu,
            expected_asset,
            slippage_bps,
        }) = preview
        {
            if let (Some(qu), Some(shares)) = (
                checked_amount(expected_qu, *slippage_bps, min_qu),
                checked_amount(expected_asset, *slippage_bps, min_shares),
            ) {
                rows.push(("Estimated QUS out".into(), format!("{} QUS", grouped(qu))));
                rows.push((
                    format!("Estimated {asset} out"),
                    format!("{} {asset}", grouped(shares)),
                ));
                slippage = Some(*slippage_bps);
            }
        }
    } else {
        let shares = review_number(summary, "Asset deposit")?;
        if sent > EXECUTION_FEE {
            let qu = sent - EXECUTION_FEE;
            fee = Some(format!("{} QUS", grouped(EXECUTION_FEE)));
            let deposit = |qu, shares| format!("{} QUS + {} {asset}", grouped(qu), grouped(shares));
            let quote = preview.and_then(|p| {
                let QswapPreview::Add {
                    used_qu,
                    used_asset,
                    estimated_lp,
                    slippage_bps,
                } = p
                else {
                    return None;
                };
                let used_qu = checked_amount(used_qu, *slippage_bps, min_qu)?;
                let used_shares = checked_amount(used_asset, *slippage_bps, min_shares)?;
                let lp = estimated_lp.parse::<u64>().ok()?;
                (used_qu > 0 && used_qu <= qu && used_shares > 0 && used_shares <= shares && lp > 0)
                    .then_some((used_qu, used_shares, lp, *slippage_bps))
            });
            if let Some((used_qu, used_shares, lp, bps)) = quote {
                rows.push(("You deposit".into(), deposit(used_qu, used_shares)));
                // A quote can leave funds unused. Keep the signed maximum visible.
                if used_qu != qu || used_shares != shares {
                    rows.push(("Max deposit".into(), deposit(qu, shares)));
                }
                rows.push(("Estimated LP minted".into(), grouped(lp.into())));
                slippage = Some(bps);
            } else {
                rows.push(("You deposit".into(), deposit(qu, shares)));
            }
        } else {
            rows.push(("QU sent".into(), format!("{} QUS", grouped(sent))));
            rows.push((
                "Asset deposit".into(),
                format!("{} {asset}", grouped(shares)),
            ));
        }
    }
    rows.push(("Min QUS".into(), format!("{} QUS", grouped(min_qu))));
    rows.push((
        format!("Min {asset}"),
        format!("{} {asset}", grouped(min_shares)),
    ));
    if let Some(bps) = slippage {
        rows.push((
            "Slippage used".into(),
            format!("{}.{:02}%", bps / 100, bps % 100),
        ));
    }
    Ok(LiquidityReview { rows, fee })
}
