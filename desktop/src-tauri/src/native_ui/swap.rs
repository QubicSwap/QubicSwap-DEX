//! Swap amounts, limits and the execution fee come from the unsigned draft.
use super::{grouped, review_field, review_number, QswapPreview, EXECUTION_FEE};
use crate::transaction::{Kind::*, Summary};

#[derive(serde::Serialize)]
pub(super) struct SwapReview {
    pub headline: String,
    pub confirm: String,
    pub rows: Vec<(String, String)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fee: Option<String>,
    pub from_qu: bool,
    pub impact_color: Option<u32>,
}

// Exact input rounds minimum output down. Exact output rounds maximum spend up.
fn checked_quote(
    preview: &QswapPreview,
    exact_input: bool,
    limit: u128,
) -> Option<(u128, Option<f64>, bool)> {
    let QswapPreview::Swap {
        quoted_amount,
        slippage_bps,
        price_impact,
        market,
    } = preview
    else {
        return None;
    };
    let quote = u128::from(quoted_amount.parse::<u64>().ok()?);
    let bps = u128::from(*slippage_bps);
    if bps > 5000 || quote == 0 {
        return None;
    }
    let expected = if exact_input {
        quote * (10_000 - bps) / 10_000
    } else {
        (quote * (10_000 + bps)).div_ceil(10_000)
    };
    (expected == limit).then_some((quote, *price_impact, *market))
}

pub(super) fn review(
    summary: &Summary,
    preview: Option<&QswapPreview>,
) -> Result<SwapReview, String> {
    let asset = review_field(summary, "Asset")?;
    let number = |label: &str| review_number(summary, label);
    let amount = number("Amount (QU)")?;
    let from_qu = matches!(summary.kind, SwapExactQuForAssets | SwapQuForExactAssets);
    let (sell, buy, has_fee) = if from_qu {
        ("QUS", asset, amount > EXECUTION_FEE)
    } else {
        (asset, "QUS", amount == EXECUTION_FEE)
    };
    let qu = if from_qu && has_fee {
        amount - EXECUTION_FEE
    } else {
        amount
    };
    let (exact_input, fixed, limit) = match summary.kind {
        SwapExactQuForAssets => (true, qu, number("Minimum assets received")?),
        SwapQuForExactAssets => (false, number("Exact assets received")?, qu),
        SwapExactAssetsForQu => (true, number("Assets sent")?, number("Minimum QU received")?),
        SwapAssetsForExactQu => (
            false,
            number("Exact QU received")?,
            number("Maximum assets sent")?,
        ),
        _ => return Err("Expected swap transaction".into()),
    };
    let quote = preview
        .filter(|_| has_fee)
        .and_then(|p| checked_quote(p, exact_input, limit));
    let mut rows = Vec::new();
    let mut row = |label: &str, value: u128, symbol: &str| {
        rows.push((label.to_owned(), format!("{} {symbol}", grouped(value))));
    };
    if exact_input {
        row("You pay", fixed, sell);
        if let Some((estimate, _, _)) = quote {
            row("You receive (est.)", estimate, buy);
        }
        row("Min. received", limit, buy);
    } else {
        if let Some((estimate, _, _)) = quote {
            row("You pay (est.)", estimate, sell);
        }
        row("You receive", fixed, buy);
        row("Max. sold", limit, sell);
    }

    let mut impact_color = None;
    if let Some((_, Some(impact), market)) = quote {
        // The market panel and standalone swap use different precision and thresholds.
        let (label, color) = match market {
            true if impact <= 1.0 => ("Price impact", 0x05df72),
            true if impact < 5.0 => ("Price impact", 0xfdc700),
            true => ("Price impact", 0xfb2c36),
            false if impact < 1.0 => ("Price impact", 0x28a745),
            false if impact < 3.0 => ("Price impact", 0xf8f9fa),
            false if impact < 5.0 => ("Price impact", 0xffc107),
            false => ("Price impact high", 0xff6b6b),
        };
        let decimals = if market { 4 } else { 2 };
        rows.push((label.into(), format!("{impact:.decimals$}%")));
        impact_color = Some(color);
    }
    if exact_input && limit == 0 {
        rows.push((
            String::new(),
            "No minimum amount is guaranteed for this swap.".into(),
        ));
    }
    let confirm = match quote {
        Some((_, _, true)) if exact_input => format!("Sell {sell}"),
        Some((_, _, true)) => format!("Buy {buy}"),
        _ => format!("Swap {sell}"),
    };
    Ok(SwapReview {
        headline: format!("{sell} → {buy}"),
        confirm,
        rows,
        fee: has_fee.then(|| format!("{} QUS execution", grouped(EXECUTION_FEE))),
        from_qu,
        impact_color,
    })
}
