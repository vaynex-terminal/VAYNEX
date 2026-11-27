//! BTC options open interest from Deribit's free public API (no key). Same method as the
//! BTCFlow pipeline (`btc_walls_export.py`):
//! - OI per strike summed over every expiry 1..35 days out (OI is counted in BTC);
//! - 1 sd daily expected move from DVOL (Deribit's 30-day BTC vol index), ATM IV as fallback;
//! - VRP = DVOL - 20-day realised vol of BTC-PERPETUAL daily closes (annualised with √365);
//! - gamma flip = first strike where cumulative call-minus-put gamma exposure changes sign.

use super::{
    DAY_MS, HORIZON_DAYS, MIN_DAYS, Snapshot, StrikeOi, add_strike, bs_gamma, gamma_flip,
    heaviest_strike,
};
use serde_json::Value;

const API: &str = "https://www.deribit.com/api/v2/public/";
const MIN_STRIKE_OI: f64 = 50.0;

async fn get(client: &reqwest::Client, method: &str, query: &str) -> Result<Value, String> {
    let url = format!("{API}{method}?{query}");
    let value: Value = client
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("{method}: {e}"))?
        .json()
        .await
        .map_err(|e| format!("{method}: {e}"))?;
    value
        .get("result")
        .cloned()
        .ok_or_else(|| format!("{method}: no result"))
}

/// "14NOV26" -> expiry at 08:00 UTC, in Unix ms (Deribit and Bybit option codes).
pub(super) fn expiry_ms(code: &str) -> Option<f64> {
    if code.len() < 6 {
        return None;
    }
    let (day, rest) = code.split_at(code.len() - 5);
    let (month, year) = rest.split_at(3);
    let day: i64 = day.parse().ok()?;
    let year: i64 = 2000 + year.parse::<i64>().ok()?;
    let month = match month {
        "JAN" => 1,
        "FEB" => 2,
        "MAR" => 3,
        "APR" => 4,
        "MAY" => 5,
        "JUN" => 6,
        "JUL" => 7,
        "AUG" => 8,
        "SEP" => 9,
        "OCT" => 10,
        "NOV" => 11,
        "DEC" => 12,
        _ => return None,
    };
    Some(super::days_from_civil(year, month, day) as f64 * DAY_MS + 8.0 * 3_600_000.0)
}

/// One option row in any exchange's chain: expiry, strike, side, OI in BTC, IV (fraction).
pub(super) struct OptionRow {
    pub expiry_ms: f64,
    pub strike: f64,
    pub is_call: bool,
    pub oi: f64,
    pub iv: f64,
    /// The venue's own gamma per contract (Bybit); 0 = modelled from the IV.
    pub gamma: f64,
}

/// "BTC-14NOV26-70000-C" (Bybit adds "-USDT" / "-USDC") -> (expiry ms, strike, is call).
pub(super) fn parse_instrument(name: &str) -> Option<(f64, f64, bool)> {
    let mut parts = name.split('-');
    let (_, exp, strike, cp) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    let is_call = match cp {
        "C" => true,
        "P" => false,
        _ => return None,
    };
    Some((expiry_ms(exp)?, strike.parse().ok()?, is_call))
}

/// Rows within the horizon, summed per strike into a snapshot (reference, IV and gamma filled
/// in by the caller where it has them).
pub(super) fn strikes_in_horizon<'a>(rows: &'a [OptionRow], now_ms: f64) -> Vec<&'a OptionRow> {
    rows_in_horizon(rows, now_ms, MIN_DAYS)
}

/// Rows expiring `min_days`..35 days out. The strikes keep the expiring dailies too (from 0
/// days), for the OI Zones "Nearest" expiry choice; the longer choices drop them again.
pub(super) fn rows_in_horizon<'a>(
    rows: &'a [OptionRow],
    now_ms: f64,
    min_days: f64,
) -> Vec<&'a OptionRow> {
    rows.iter()
        .filter(|r| (min_days..=HORIZON_DAYS).contains(&((r.expiry_ms - now_ms) / DAY_MS)))
        .filter(|r| r.oi > 0.0 && r.strike > 0.0)
        .collect()
}

/// Signed gamma exposure of one row at `reference` (0 without a reference or an IV).
fn row_gex(r: &OptionRow, reference: f64, now_ms: f64) -> f64 {
    let t = ((r.expiry_ms - now_ms) / DAY_MS).max(1.0) / 365.0;
    let gamma = if r.gamma != 0.0 {
        r.gamma
    } else {
        bs_gamma(reference, r.strike, r.iv, t)
    };
    let g = gamma * r.oi * reference * reference * 0.01;
    if r.is_call { g } else { -g }
}

/// OI summed per strike, side and expiry, each with its gamma exposure at `reference`.
pub(super) fn sum_strikes(
    used: &[&OptionRow],
    reference: f64,
    now_ms: f64,
) -> Result<Vec<StrikeOi>, String> {
    let mut strikes = Vec::new();
    for r in used {
        let gex = row_gex(r, reference, now_ms);
        add_strike(
            &mut strikes,
            r.strike,
            r.oi,
            !r.is_call,
            r.expiry_ms / 1000.0,
            gex,
            r.iv,
        );
    }
    let strongest = heaviest_strike(&strikes);
    if strongest < MIN_STRIKE_OI {
        return Err(format!("strongest strike OI {strongest:.0} looks empty"));
    }
    Ok(strikes)
}

/// Gamma flip from per-row IVs, each expiry with its own time to expiry.
pub(super) fn flip_from_rows(used: &[&OptionRow], reference: f64, now_ms: f64) -> Option<f64> {
    gamma_flip(
        used.iter()
            .map(|r| (r.strike, row_gex(r, reference, now_ms)))
            .collect(),
    )
}

/// Mean IV of the four strikes nearest the money on the front expiry in use.
pub(super) fn atm_iv(used: &[&OptionRow], reference: f64) -> f64 {
    let front = used
        .iter()
        .map(|r| r.expiry_ms)
        .fold(f64::INFINITY, f64::min);
    let mut atm: Vec<&&OptionRow> = used
        .iter()
        .filter(|r| r.expiry_ms == front && r.iv > 0.0)
        .collect();
    atm.sort_by(|a, b| {
        (a.strike - reference)
            .abs()
            .total_cmp(&(b.strike - reference).abs())
    });
    let take: Vec<f64> = atm.iter().take(4).map(|r| r.iv).collect();
    if take.is_empty() {
        0.0
    } else {
        take.iter().sum::<f64>() / take.len() as f64
    }
}

pub async fn fetch(client: &reqwest::Client, now_ms: f64) -> Result<Snapshot, String> {
    let book = get(
        client,
        "get_book_summary_by_currency",
        "currency=BTC&kind=option",
    )
    .await?;
    let reference = get(client, "get_index_price", "index_name=btc_usd")
        .await?
        .get("index_price")
        .and_then(Value::as_f64)
        .ok_or("index price missing")?;
    let end = now_ms as i64;
    let dvol = get(
        client,
        "get_volatility_index_data",
        &format!(
            "currency=BTC&start_timestamp={}&end_timestamp={end}&resolution=3600",
            end - 6 * 3_600_000
        ),
    )
    .await
    .ok()
    .and_then(|v| {
        v.get("data")?
            .as_array()?
            .last()?
            .as_array()?
            .get(4)?
            .as_f64()
    })
    .unwrap_or(0.0);
    let closes: Vec<f64> = get(
        client,
        "get_tradingview_chart_data",
        &format!(
            "instrument_name=BTC-PERPETUAL&resolution=1D&start_timestamp={}&end_timestamp={end}",
            end - 40 * 86_400_000
        ),
    )
    .await
    .ok()
    .and_then(|v| {
        Some(
            v.get("close")?
                .as_array()?
                .iter()
                .filter_map(Value::as_f64)
                .filter(|c| *c > 0.0)
                .collect(),
        )
    })
    .unwrap_or_default();

    let rows = parse_book(&book)?;
    let used = strikes_in_horizon(&rows, now_ms);
    let strikes = sum_strikes(&rows_in_horizon(&rows, now_ms, 0.0), reference, now_ms)?;
    let gamma_flip = flip_from_rows(&used, reference, now_ms);
    let iv = if dvol > 0.0 {
        dvol / 100.0
    } else {
        atm_iv(&used, reference)
    };
    let em_day = reference * iv * (1.0_f64 / 365.0).sqrt();

    let rv = if closes.len() >= 21 {
        let returns: Vec<f64> = closes[closes.len() - 21..]
            .windows(2)
            .map(|w| (w[1] / w[0]).ln())
            .collect();
        let mean = returns.iter().sum::<f64>() / returns.len() as f64;
        let var =
            returns.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (returns.len() - 1) as f64;
        var.sqrt() * 365.0_f64.sqrt() * 100.0
    } else {
        0.0
    };
    let vrp = (dvol > 0.0 && rv > 0.0).then_some(dvol - rv);

    Ok(Snapshot {
        name: "Deribit",
        proxy: false,
        updated_epoch_s: Some(now_ms / 1000.0),
        reference: Some(reference),
        em_day: (em_day > 0.0).then_some(em_day),
        vrp,
        gamma_flip,
        strikes,
    })
}

fn parse_book(book: &Value) -> Result<Vec<OptionRow>, String> {
    Ok(book
        .as_array()
        .ok_or("book is not a list")?
        .iter()
        .filter_map(|b| {
            let (expiry_ms, strike, is_call) =
                parse_instrument(b.get("instrument_name")?.as_str()?)?;
            Some(OptionRow {
                expiry_ms,
                strike,
                is_call,
                oi: b
                    .get("open_interest")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0),
                iv: b.get("mark_iv").and_then(Value::as_f64).unwrap_or(0.0) / 100.0,
                gamma: 0.0,
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expiry_code_to_utc_8am() {
        // 14 Nov 2026 08:00 UTC
        assert_eq!(expiry_ms("14NOV26"), Some(1_794_643_200_000.0));
        assert_eq!(
            expiry_ms("1JAN27").map(|ms| (ms / DAY_MS).floor()),
            Some(20_819.0)
        );
        assert_eq!(expiry_ms("BAD"), None);
    }

    #[test]
    fn parses_book_and_sums_strikes_in_horizon() {
        let now = expiry_ms("14NOV26").unwrap() - 5.0 * DAY_MS;
        let book: Value = serde_json::from_str(
            r#"[{"instrument_name":"BTC-14NOV26-70000-C","open_interest":120.5,"mark_iv":45.0},
                {"instrument_name":"BTC-21NOV26-70000-C","open_interest":30,"mark_iv":44.0},
                {"instrument_name":"BTC-14NOV26-60000-P","open_interest":80,"mark_iv":50.0},
                {"instrument_name":"BTC-26MAR27-70000-C","open_interest":999,"mark_iv":50.0},
                {"instrument_name":"BTC-PERPETUAL","open_interest":5}]"#,
        )
        .unwrap();
        let rows = parse_book(&book).unwrap();
        assert_eq!(rows.len(), 4, "perpetual is not an option");
        let used = strikes_in_horizon(&rows, now);
        assert_eq!(used.len(), 3, "March is past the 35-day horizon");
        let strikes = sum_strikes(&used, 66_000.0, now).unwrap();
        let calls: Vec<_> = strikes.iter().filter(|s| !s.is_put).collect();
        assert_eq!(calls.len(), 2, "one per expiry");
        assert_eq!(calls.iter().map(|s| s.oi).sum::<f64>(), 150.5);
        assert!(calls.iter().all(|s| s.price == 70_000.0 && s.gex > 0.0));
        assert_eq!(calls[0].expiry_s, expiry_ms("14NOV26").unwrap() / 1000.0);
        assert!(strikes.iter().any(|s| s.is_put && s.price == 60_000.0));
        assert!((atm_iv(&used, 66_000.0) - 0.475).abs() < 1e-9);
    }
}
