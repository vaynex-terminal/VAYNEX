//! BTC options open interest from Binance's public options API (no key). `sumOpenInterest` is
//! the OI in BTC, the same unit as Deribit, Bybit and OKX. The OI endpoint answers one expiry at
//! a time, so the expiries come from the mark prices (which also carry each contract's IV).

use super::deribit::{
    OptionRow, atm_iv, flip_from_rows, rows_in_horizon, strikes_in_horizon, sum_strikes,
};
use super::{DAY_MS, HORIZON_DAYS, Snapshot, days_from_civil, num};
use serde_json::Value;

const API: &str = "https://eapi.binance.com/eapi/v1";

async fn get(client: &reqwest::Client, path: &str) -> Result<Value, String> {
    let resp = client
        .get(format!("{API}/{path}"))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status()));
    }
    resp.json().await.map_err(|e| e.to_string())
}

/// "BTC-261127-71000-C" -> (expiry at 08:00 UTC in ms, strike, is call, "261127").
fn parse_symbol(symbol: &str) -> Option<(f64, f64, bool, &str)> {
    let mut parts = symbol.split('-');
    let (coin, date, strike, cp) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    if coin != "BTC" || date.len() != 6 || parts.next().is_some() {
        return None;
    }
    let field = |range: std::ops::Range<usize>| date.get(range)?.parse::<i64>().ok();
    let days = days_from_civil(2000 + field(0..2)?, field(2..4)?, field(4..6)?);
    let is_call = match cp {
        "C" => true,
        "P" => false,
        _ => return None,
    };
    Some((
        days as f64 * DAY_MS + 8.0 * 3_600_000.0,
        strike.parse().ok()?,
        is_call,
        date,
    ))
}

pub async fn fetch(client: &reqwest::Client, now_ms: f64) -> Result<Snapshot, String> {
    let marks = get(client, "mark").await?;
    let marks = marks.as_array().ok_or("no mark prices")?;
    let mut ivs = std::collections::HashMap::new();
    let mut dates: Vec<&str> = Vec::new();
    for m in marks {
        let Some(symbol) = m.get("symbol").and_then(Value::as_str) else {
            continue;
        };
        let Some((expiry_ms, _, _, date)) = parse_symbol(symbol) else {
            continue;
        };
        ivs.insert(symbol, num(m, "markIV").unwrap_or(0.0));
        let days = (expiry_ms - now_ms) / DAY_MS;
        if (0.0..=HORIZON_DAYS).contains(&days) && !dates.contains(&date) {
            dates.push(date);
        }
    }
    let mut rows = Vec::new();
    for date in dates {
        let oi = get(
            client,
            &format!("openInterest?underlyingAsset=BTC&expiration={date}"),
        )
        .await?;
        rows.extend(parse_open_interest(&oi, &ivs));
    }
    let index = get(client, "index?underlying=BTCUSDT").await?;
    let reference = num(&index, "indexPrice")
        .filter(|p| *p > 0.0)
        .ok_or("no index price")?;
    snapshot(&rows, reference, now_ms)
}

fn parse_open_interest(
    value: &Value,
    ivs: &std::collections::HashMap<&str, f64>,
) -> Vec<OptionRow> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| {
            let symbol = r.get("symbol")?.as_str()?;
            let (expiry_ms, strike, is_call, _) = parse_symbol(symbol)?;
            Some(OptionRow {
                expiry_ms,
                strike,
                is_call,
                oi: num(r, "sumOpenInterest")?,
                iv: ivs.get(symbol).copied().unwrap_or(0.0),
                gamma: 0.0,
            })
        })
        .collect()
}

fn snapshot(rows: &[OptionRow], reference: f64, now_ms: f64) -> Result<Snapshot, String> {
    let used = strikes_in_horizon(rows, now_ms);
    let strikes = sum_strikes(&rows_in_horizon(rows, now_ms, 0.0), reference, now_ms)?;
    let iv = atm_iv(&used, reference);
    Ok(Snapshot {
        name: "Binance",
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

    #[test]
    fn parses_open_interest() {
        let (exp, strike, call, date) = parse_symbol("BTC-261127-71000-C").unwrap();
        assert_eq!((strike, call, date), (71_000.0, true, "261127"));
        assert_eq!(
            exp,
            (days_from_civil(2026, 11, 27) as f64 + 8.0 / 24.0) * DAY_MS
        );
        assert!(parse_symbol("XAU-261120-3575-C").is_none());
        let json = r#"[{"symbol":"BTC-261127-71000-C","sumOpenInterest":"82.66","sumOpenInterestUsd":"5310691.88","timestamp":"1"},
            {"symbol":"BTC-261127-60000-P","sumOpenInterest":"140.5","sumOpenInterestUsd":"1","timestamp":"1"}]"#;
        let ivs = std::collections::HashMap::from([("BTC-261127-71000-C", 0.47)]);
        let rows = parse_open_interest(&serde_json::from_str(json).unwrap(), &ivs);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].iv, 0.47);
        let s = snapshot(&rows, 64_000.0, exp - 5.0 * DAY_MS).unwrap();
        assert!(s.strikes.iter().any(|k| k.is_put && k.oi == 140.5));
        assert!(s.em_day.unwrap() > 0.0);
    }
}
