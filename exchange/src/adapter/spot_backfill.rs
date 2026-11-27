//! Binance's coin perpetuals began in 2019-2020, its spot markets years earlier (BTC, ETH:
//! August 2017). Before a perpetual's first bar the chart continues with the same coin's spot
//! bars (every time frame), and before those with Yahoo's daily history (D / W / M).

use super::AdapterError;
use crate::unit::Qty;
use crate::{Kline, Ticker, Timeframe, Volume};

use std::collections::HashSet;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

/// The spot symbol and the Yahoo symbol of a Binance USD-M coin perpetual ("BTCUSDT" ->
/// "BTCUSDT", "BTC-USD"). Not for "1000PEPEUSDT"-style contracts (another price unit).
pub fn coin_of(ticker: &Ticker) -> Option<(String, String)> {
    if ticker.exchange != super::Exchange::BinanceLinear {
        return None;
    }
    let symbol = ticker.as_str();
    let base = symbol.strip_suffix("USDT")?;
    if base.is_empty()
        || base.starts_with(|c: char| c.is_ascii_digit())
        || !base.chars().all(|c| c.is_ascii_alphanumeric())
    {
        return None;
    }
    Some((symbol.to_owned(), format!("{base}-USD")))
}

const CURRENCIES: &[&str] = &[
    "EUR", "GBP", "AUD", "NZD", "CAD", "CHF", "JPY", "BRL", "TRY", "MXN", "ZAR", "CNH", "CNY",
    "HKD", "SGD", "KRW", "INR", "SEK", "NOK", "DKK", "PLN", "THB", "IDR", "HUF", "CZK", "ILS",
    "PHP", "TWD", "RUB",
];

/// The Yahoo pair of a currency perpetual listed only recently: MEXC "AUD_USDT" (dollars per
/// Australian dollar) -> "AUDUSD=X", Bybit "EURUSDUSDT" / "USDJPYUSDT" -> "EURUSD=X" / "USDJPY=X".
pub fn forex_of(ticker: &Ticker) -> Option<String> {
    let symbol = ticker.as_str();
    match ticker.exchange {
        super::Exchange::MexcLinear => {
            let base = symbol.strip_suffix("_USDT")?;
            CURRENCIES.contains(&base).then(|| format!("{base}USD=X"))
        }
        super::Exchange::BybitLinear | super::Exchange::BinanceLinear => {
            let pair = symbol.strip_suffix("USDT")?;
            let (a, b) = (pair.get(..3)?, pair.get(3..)?);
            (pair.len() == 6
                && (CURRENCIES.contains(&a) || a == "USD")
                && (CURRENCIES.contains(&b) || b == "USD")
                && a != b)
                .then(|| format!("{pair}=X"))
        }
        _ => None,
    }
}

fn interval(tf: Timeframe) -> Option<&'static str> {
    Some(match tf {
        Timeframe::M1 => "1m",
        Timeframe::M3 => "3m",
        Timeframe::M5 => "5m",
        Timeframe::M15 => "15m",
        Timeframe::M30 => "30m",
        Timeframe::H1 => "1h",
        Timeframe::H2 => "2h",
        Timeframe::H4 => "4h",
        Timeframe::H12 => "12h",
        Timeframe::D1 => "1d",
        Timeframe::W1 => "1w",
        Timeframe::MN1 => "1M",
        _ => return None,
    })
}

/// Symbols Binance has no spot market for (asked once).
static NO_SPOT: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Default::default);

fn client() -> &'static reqwest::Client {
    static CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) VAYNEX")
            .build()
            .unwrap_or_default()
    });
    &CLIENT
}

/// Binance spot bars of `symbol` keyed in `[from, to)`, a thousand per request.
pub async fn spot_klines(
    symbol: &str,
    tf: Timeframe,
    from: u64,
    to: u64,
    tick: f32,
) -> Result<Vec<Kline>, AdapterError> {
    let Some(interval) = interval(tf) else {
        return Ok(Vec::new());
    };
    if NO_SPOT.lock().is_ok_and(|s| s.contains(symbol)) {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    let mut start = from;
    while start < to {
        let url = format!(
            "https://api.binance.com/api/v3/klines?symbol={symbol}&interval={interval}&startTime={start}&endTime={}&limit=1000",
            to - 1
        );
        let reply = client()
            .get(&url)
            .send()
            .await
            .map_err(|e| AdapterError::InvalidRequest(e.to_string()))?;
        if reply.status() == reqwest::StatusCode::BAD_REQUEST {
            // no such spot market
            if let Ok(mut s) = NO_SPOT.lock() {
                s.insert(symbol.to_owned());
            }
            return Ok(out);
        }
        if !reply.status().is_success() {
            return Err(AdapterError::InvalidRequest(format!(
                "Binance spot {symbol}: HTTP {}",
                reply.status()
            )));
        }
        let rows: Vec<serde_json::Value> = reply
            .json()
            .await
            .map_err(|e| AdapterError::InvalidRequest(e.to_string()))?;
        let Some(last) = rows.last().and_then(|r| r.get(0)?.as_u64()) else {
            break;
        };
        for r in &rows {
            let num = |i: usize| {
                r.get(i)
                    .and_then(|v| v.as_str())
                    .and_then(|s| s.parse::<f64>().ok())
            };
            let (Some(t), Some(o), Some(h), Some(l), Some(c), Some(v)) = (
                r.get(0).and_then(|v| v.as_u64()),
                num(1),
                num(2),
                num(3),
                num(4),
                num(5),
            ) else {
                continue;
            };
            if t >= from && t < to {
                out.push(Kline::new(
                    t,
                    o,
                    h,
                    l,
                    c,
                    Volume::TotalOnly(Qty::from_f64(v)),
                    crate::unit::MinTicksize::from(tick),
                ));
            }
        }
        if rows.len() < 1000 {
            break;
        }
        start = last + 1;
    }
    Ok(out)
}
