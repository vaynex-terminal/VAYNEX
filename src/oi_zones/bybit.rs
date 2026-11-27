//! BTC options open interest from Bybit's public v5 API (`market/tickers`, category=option, no
//! key). Bybit counts option OI in BTC, the same unit as Deribit. USDT- and USDC-settled
//! contracts at the same strike are separate positions, so both are summed.

use super::deribit::{
    OptionRow, atm_iv, flip_from_rows, parse_instrument, rows_in_horizon, strikes_in_horizon,
    sum_strikes,
};
use super::{Snapshot, num};
use serde_json::Value;

const URL: &str = "https://api.bybit.com/v5/market/tickers?category=option&baseCoin=BTC";

pub async fn fetch(client: &reqwest::Client, now_ms: f64) -> Result<Snapshot, String> {
    let value: Value = client
        .get(URL)
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    parse(&value, now_ms)
}

fn parse(value: &Value, now_ms: f64) -> Result<Snapshot, String> {
    if value.get("retCode").and_then(Value::as_i64) != Some(0) {
        let msg = value
            .get("retMsg")
            .and_then(Value::as_str)
            .unwrap_or("bad reply");
        return Err(msg.to_string());
    }
    let list = value
        .pointer("/result/list")
        .and_then(Value::as_array)
        .ok_or("no ticker list")?;
    let mut reference = None;
    let mut rows = Vec::new();
    for t in list {
        let Some((expiry_ms, strike, is_call)) = t
            .get("symbol")
            .and_then(Value::as_str)
            .and_then(parse_instrument)
        else {
            continue;
        };
        if reference.is_none() {
            reference = num(t, "indexPrice").filter(|p| *p > 0.0);
        }
        rows.push(OptionRow {
            expiry_ms,
            strike,
            is_call,
            oi: num(t, "openInterest").unwrap_or(0.0),
            iv: num(t, "markIv").unwrap_or(0.0),
            // Bybit publishes each contract's gamma, so the exposure needs no model
            gamma: num(t, "gamma").unwrap_or(0.0),
        });
    }
    let reference = reference.ok_or("no index price")?;
    let used = strikes_in_horizon(&rows, now_ms);
    let strikes = sum_strikes(&rows_in_horizon(&rows, now_ms, 0.0), reference, now_ms)?;
    let iv = atm_iv(&used, reference);
    Ok(Snapshot {
        name: "Bybit",
        proxy: false,
        updated_epoch_s: Some(now_ms / 1000.0),
        reference: Some(reference),
        em_day: (iv > 0.0).then(|| reference * iv * (1.0_f64 / 365.0).sqrt()),
        vrp: None,
        gamma_flip: flip_from_rows(&used, reference, now_ms),
        strikes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oi_zones::DAY_MS;
    use crate::oi_zones::deribit::expiry_ms;

    #[test]
    fn parses_tickers() {
        let now = expiry_ms("17NOV26").unwrap() - 3.0 * DAY_MS;
        let json = r#"{"retCode":0,"retMsg":"SUCCESS","result":{"category":"option","list":[
            {"symbol":"BTC-17NOV26-67000-C-USDT","indexPrice":"66100.5","markIv":"0.48","openInterest":"60.5","gamma":"0.0001"},
            {"symbol":"BTC-17NOV26-67000-C","indexPrice":"66100.5","markIv":"0.48","openInterest":"10","gamma":"0.0001"},
            {"symbol":"BTC-17NOV26-64000-P-USDT","indexPrice":"66100.5","markIv":"0.52","openInterest":"70","gamma":"0.0001"},
            {"symbol":"BTC-26MAR27-200000-P-USDT","indexPrice":"66100.5","markIv":"0.55","openInterest":"500","gamma":"0"}]}}"#;
        let s = parse(&serde_json::from_str(json).unwrap(), now).unwrap();
        assert_eq!(s.reference, Some(66_100.5));
        let call = s.strikes.iter().find(|k| !k.is_put).unwrap();
        assert_eq!((call.price, call.oi), (67_000.0, 70.5));
        assert_eq!(s.strikes.len(), 2, "March is past the horizon");
        assert!(s.em_day.unwrap() > 0.0);
    }

    #[test]
    fn error_reply_is_an_error() {
        let v: Value =
            serde_json::from_str(r#"{"retCode":10001,"retMsg":"params error"}"#).unwrap();
        assert_eq!(parse(&v, 0.0).unwrap_err(), "params error");
    }
}
