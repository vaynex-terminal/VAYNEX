//! BTC options open interest from OKX's public API (no key). `oiCcy` is the OI in BTC, the same
//! unit as Deribit and Bybit. www.okx.com is DNS-blocked in some countries (Thailand among
//! them): `okx_origin` then goes through my.okx.com; a failure is not fatal, the other sources
//! carry on.

use super::deribit::{OptionRow, rows_in_horizon, sum_strikes};
use super::{DAY_MS, Snapshot, days_from_civil, num};
use serde_json::Value;

const PATH: &str = "/api/v5/public/open-interest?instType=OPTION&instFamily=BTC-USD";

pub async fn fetch(client: &reqwest::Client, now_ms: f64) -> Result<Snapshot, String> {
    let value: Value = client
        .get(format!("{}{PATH}", exchange::adapter::okx_origin()))
        .send()
        .await
        .map_err(|_| "unreachable".to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    parse(&value, now_ms)
}

/// "BTC-USD-261120-70000-C" -> (expiry at 08:00 UTC in ms, strike, is call).
fn parse_inst(id: &str) -> Option<(f64, f64, bool)> {
    let mut parts = id.split('-');
    let (_, _, date, strike, cp) = (
        parts.next()?,
        parts.next()?,
        parts.next()?,
        parts.next()?,
        parts.next()?,
    );
    if date.len() != 6 {
        return None;
    }
    let (y, m, d): (i64, i64, i64) = (
        2000 + date[0..2].parse::<i64>().ok()?,
        date[2..4].parse().ok()?,
        date[4..6].parse().ok()?,
    );
    let is_call = match cp {
        "C" => true,
        "P" => false,
        _ => return None,
    };
    Some((
        days_from_civil(y, m, d) as f64 * DAY_MS + 8.0 * 3_600_000.0,
        strike.parse().ok()?,
        is_call,
    ))
}

fn parse(value: &Value, now_ms: f64) -> Result<Snapshot, String> {
    if value.get("code").and_then(Value::as_str) != Some("0") {
        let msg = value
            .get("msg")
            .and_then(Value::as_str)
            .unwrap_or("bad reply");
        return Err(msg.to_string());
    }
    let rows: Vec<OptionRow> = value
        .get("data")
        .and_then(Value::as_array)
        .ok_or("no data")?
        .iter()
        .filter_map(|r| {
            let (expiry_ms, strike, is_call) = parse_inst(r.get("instId")?.as_str()?)?;
            Some(OptionRow {
                expiry_ms,
                strike,
                is_call,
                oi: num(r, "oiCcy")?,
                iv: 0.0,
                gamma: 0.0,
            })
        })
        .collect();
    let used = rows_in_horizon(&rows, now_ms, 0.0);
    Ok(Snapshot {
        name: "OKX",
        proxy: false,
        updated_epoch_s: Some(now_ms / 1000.0),
        reference: None,
        em_day: None,
        vrp: None,
        gamma_flip: None,
        strikes: sum_strikes(&used, 0.0, now_ms)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_open_interest() {
        let (exp, strike, call) = parse_inst("BTC-USD-261120-70000-C").unwrap();
        assert_eq!((strike, call), (70_000.0, true));
        assert_eq!(
            exp,
            (days_from_civil(2026, 11, 20) as f64 + 8.0 / 24.0) * DAY_MS
        );
        let json = r#"{"code":"0","msg":"","data":[
            {"instId":"BTC-USD-261120-70000-C","instType":"OPTION","oi":"9000","oiCcy":"90","ts":"1"},
            {"instId":"BTC-USD-261120-60000-P","instType":"OPTION","oi":"5000","oiCcy":"50","ts":"1"}]}"#;
        let s = parse(&serde_json::from_str(json).unwrap(), exp - 4.0 * DAY_MS).unwrap();
        assert_eq!(s.strikes.len(), 2);
        assert!(s.strikes.iter().any(|k| k.is_put && k.oi == 50.0));
    }
}
