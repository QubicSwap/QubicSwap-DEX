//! Native chain freshness, IPO auction review and QX asset delisting status.

use crate::{
    input,
    transaction::{Kind, Summary},
};
use serde_json::{json, Value};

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

/// The indexer's delisted flag for a decoded QX asset. `None` when it cannot be confirmed.
pub(crate) async fn delisted(symbol: &str, issuer: &str) -> Option<bool> {
    let response = client()
        .ok()?
        .post("https://qubicswap.com/api/v1/assets/resolve")
        // Approval waits on this answer, so it must not take the shared 15 s limit.
        .timeout(std::time::Duration::from_secs(5))
        .json(&json!({"assets": [{"symbol": symbol, "issuer": issuer}]}))
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?;
    delisted_flag(&input::response_json(response).await.ok()?, symbol, issuer)
}

/// Only the resolved asset that was asked for is confirmed; `missing` also covers ambiguous identities.
fn delisted_flag(response: &Value, symbol: &str, issuer: &str) -> Option<bool> {
    let asset = &response["items"][0]["asset"];
    if response["items"][0]["status"] != "resolved"
        || asset["symbol"] != symbol
        || asset["issuer"] != issuer
    {
        return None;
    }
    let flags: Option<Vec<&str>> = asset["flags"]
        .as_array()?
        .iter()
        .map(Value::as_str)
        .collect();
    Some(flags?.contains(&"delisted"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delisted_flag_reads_the_indexer_resolve_response() {
        let issuer = "CODEDBUUDDYHECBVSUONSSWTOJRCLZSWHFHZIUWVFGNWVCKIWJCSDSWGQAAI";
        let item = |status: &str, symbol: &str, flags: Value| json!({"items": [{"status": status, "asset": {"symbol": symbol, "issuer": issuer, "flags": flags}}]});
        let flag = |response: Value| delisted_flag(&response, "CODED", issuer);
        assert_eq!(
            flag(item("resolved", "CODED", json!(["delisted"]))),
            Some(true)
        );
        assert_eq!(flag(item("resolved", "CODED", json!([]))), Some(false));
        assert_eq!(flag(item("missing", "CODED", json!([]))), None);
        assert_eq!(flag(item("resolved", "GARTH", json!([]))), None);
        assert_eq!(flag(item("resolved", "CODED", json!([null]))), None);
        assert_eq!(flag(item("resolved", "CODED", Value::Null)), None);
        assert_eq!(flag(json!({"items": []})), None);
    }
}
