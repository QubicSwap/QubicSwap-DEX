//! Native chain freshness and IPO auction review.

use crate::{
    input,
    transaction::{Kind, Summary},
};

// Native chain queries share one timeout policy; request-specific checks stay with their owner.
pub(crate) fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .map_err(|_| "Could not create native chain client".into())
}

pub(crate) async fn fresh_tick() -> Result<(u32, u32), String> {
    let response = client()?
        .get("https://rpc.qubic.org/live/v1/tick-info")
        .send()
        .await
        .map_err(|_| "Could not verify live network tick")?
        .error_for_status()
        .map_err(|_| "RPC tick request failed")?;
    let value = input::response_json(response).await?;
    let tick = value["tickInfo"]["tick"]
        .as_u64()
        .filter(|n| *n > 0 && *n <= u32::MAX as u64)
        .ok_or("Invalid RPC tick")? as u32;
    let epoch = value["tickInfo"]["epoch"]
        .as_u64()
        .filter(|n| *n <= u32::MAX as u64)
        .ok_or("Invalid RPC epoch")? as u32;
    Ok((tick, epoch))
}
pub(crate) async fn check_ipo(summary: &Summary, epoch: u32) -> Result<(), String> {
    if summary.kind != Kind::IpoBid {
        return Ok(());
    }
    if summary.amount != "0" {
        return Err("IPO bid invocation amount must be zero".into());
    }
    let response = client()?
        .get("https://qubicswap.com/api/ipos")
        .send()
        .await
        .map_err(|_| "Could not verify IPO auction")?
        .error_for_status()
        .map_err(|_| "IPO request failed")?;
    let value = input::response_json(response).await?;
    let start = time::OffsetDateTime::parse(
        value["epochStart"]
            .as_str()
            .ok_or("Invalid IPO epoch start")?,
        &time::format_description::well_known::Rfc3339,
    )
    .map_err(|_| "Invalid IPO epoch start")?;
    let elapsed = time::OffsetDateTime::now_utc() - start;
    if !(time::Duration::ZERO..time::Duration::days(7)).contains(&elapsed) {
        return Err("IPO bidding is closed".into());
    }
    if value["stale"] != false
        || value["epoch"].as_u64() != Some(epoch as u64)
        || !value["auctions"]
            .as_array()
            .ok_or("Invalid IPO auctions")?
            .iter()
            .any(|a| {
                a["contract"]["contractIndex"].as_u64() == summary.contract_index.map(u64::from)
            })
    {
        return Err("Contract is not a current verified IPO auction".into());
    }
    Ok(())
}
