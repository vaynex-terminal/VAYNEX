//! Years of daily history in one request: Yahoo Finance's public chart feed, for the markets
//! Binance (or another venue) listed only recently. Only the days before the listing are used,
//! which never change, so each market is asked once and kept in the data folder.

use super::AdapterError;
use crate::unit::Qty;
use crate::{Kline, Timeframe, Volume};

use std::collections::HashMap;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

const DAY_MS: u64 = 86_400_000;

#[derive(Debug, Clone, Copy)]
struct Day {
    /// the exchange's local trading date, as a UTC midnight
    time: u64,
    open: f64,
    high: f64,
    low: f64,
    close: f64,
    volume: f64,
}

type Days = Arc<Vec<Day>>;

/// One download at a time per symbol, shared by every chart that asks meanwhile.
static STORE: LazyLock<tokio::sync::Mutex<HashMap<&'static str, Days>>> =
    LazyLock::new(Default::default);

/// A symbol made at run time ("BTC-USD"), kept for the program's life (a handful of coins).
pub fn intern(symbol: &str) -> &'static str {
    static NAMES: LazyLock<std::sync::Mutex<std::collections::HashSet<&'static str>>> =
        LazyLock::new(Default::default);
    let mut names = NAMES.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(name) = names.get(symbol) {
        return name;
    }
    let name: &'static str = Box::leak(symbol.to_owned().into_boxed_str());
    names.insert(name);
    name
}

/// The days before each market's listing, packed into the program (tools/bundle_history.py):
/// a new PC shows them at once, without asking anyone.
#[cfg(feature = "bundled-history")]
static BUNDLED: &[u8] = include_bytes!("../../assets/history_1d.lzma");
#[cfg(not(feature = "bundled-history"))]
static BUNDLED: &[u8] = &[];

fn bundled(symbol: &str) -> Option<Vec<Day>> {
    static UNPACKED: LazyLock<Vec<u8>> = LazyLock::new(|| {
        let mut raw = Vec::new();
        let _ = lzma_rs::lzma_decompress(&mut std::io::Cursor::new(BUNDLED), &mut raw);
        raw
    });
    let raw = &*UNPACKED;
    let mut at = 0;
    while at < raw.len() {
        let len = usize::from(raw[at]);
        let name = raw.get(at + 1..at + 1 + len)?;
        let count =
            u32::from_le_bytes(raw.get(at + 1 + len..at + 5 + len)?.try_into().ok()?) as usize;
        let start = at + 5 + len;
        let end = start + count * 48;
        if name == symbol.as_bytes() {
            return Some(decode(raw.get(start..end)?));
        }
        at = end;
    }
    None
}

fn cache_path(symbol: &str) -> Option<std::path::PathBuf> {
    let safe: String = symbol
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    Some(
        super::data_dir()?
            .join("market_data/yahoo")
            .join(format!("{safe}_1d.bin")),
    )
}

fn encode(days: &[Day]) -> Vec<u8> {
    let mut out = Vec::with_capacity(days.len() * 48);
    for d in days {
        out.extend_from_slice(&d.time.to_le_bytes());
        for v in [d.open, d.high, d.low, d.close, d.volume] {
            out.extend_from_slice(&v.to_le_bytes());
        }
    }
    out
}

fn decode(raw: &[u8]) -> Vec<Day> {
    raw.chunks_exact(48)
        .map(|r| {
            let f = |i: usize| f64::from_le_bytes(r[i..i + 8].try_into().unwrap_or([0; 8]));
            Day {
                time: u64::from_le_bytes(r[0..8].try_into().unwrap_or([0; 8])),
                open: f(8),
                high: f(16),
                low: f(24),
                close: f(32),
                volume: f(40),
            }
        })
        .collect()
}

/// The chart reply's days: timestamps are the session open, moved to the exchange's local date.
fn parse(reply: &serde_json::Value) -> Option<Vec<Day>> {
    let result = reply.get("chart")?.get("result")?.get(0)?;
    let offset = result.get("meta")?.get("gmtoffset")?.as_i64().unwrap_or(0);
    let times = result.get("timestamp")?.as_array()?;
    let quote = result.get("indicators")?.get("quote")?.get(0)?;
    let column = |name: &str| {
        quote
            .get(name)
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default()
    };
    let (open, high, low, close, volume) = (
        column("open"),
        column("high"),
        column("low"),
        column("close"),
        column("volume"),
    );
    let mut out = Vec::with_capacity(times.len());
    for (i, t) in times.iter().enumerate() {
        let (Some(t), Some(o), Some(h), Some(l), Some(c)) = (
            t.as_i64(),
            open.get(i).and_then(|v| v.as_f64()),
            high.get(i).and_then(|v| v.as_f64()),
            low.get(i).and_then(|v| v.as_f64()),
            close.get(i).and_then(|v| v.as_f64()),
        ) else {
            continue;
        };
        if !(o > 0.0 && h > 0.0 && l > 0.0 && c > 0.0) {
            continue;
        }
        let local = u64::try_from(t + offset).unwrap_or(0) * 1000;
        let day = local - local % DAY_MS;
        let v = volume
            .get(i)
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0)
            .max(0.0);
        match out.last_mut() {
            Some(Day { time, .. }) if *time == day => {}
            _ => out.push(Day {
                time: day,
                open: o,
                high: h.max(o).max(c),
                low: l.min(o).min(c),
                close: c,
                volume: v,
            }),
        }
    }
    Some(out)
}

async fn download(symbol: &str) -> Result<Vec<Day>, String> {
    static CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) VAYNEX")
            .build()
            .unwrap_or_default()
    });
    let now = crate::clock::now_ms() / 1000;
    let path = symbol.replace('^', "%5E").replace('=', "%3D");
    let url = format!(
        "https://query1.finance.yahoo.com/v8/finance/chart/{path}?period1=0&period2={now}&interval=1d&events=split"
    );
    let reply = CLIENT.get(&url).send().await.map_err(|e| e.to_string())?;
    if !reply.status().is_success() {
        return Err(format!("HTTP {} for {symbol}", reply.status()));
    }
    let json: serde_json::Value = reply.json().await.map_err(|e| e.to_string())?;
    parse(&json)
        .filter(|d| !d.is_empty())
        .ok_or_else(|| format!("no days for {symbol}"))
}

/// Every day of `symbol` up to now: from memory, the data folder or one download. The kept
/// copy is enough as long as it reaches `needed_until` (the listing).
async fn days(symbol: &'static str, needed_until: u64) -> Result<Days, AdapterError> {
    let mut store = STORE.lock().await;
    if let Some(days) = store.get(symbol)
        && days.last().is_some_and(|d| d.time + DAY_MS >= needed_until)
    {
        return Ok(Arc::clone(days));
    }
    if let Some(path) = cache_path(symbol)
        && let Ok(raw) = std::fs::read(&path)
    {
        let days = decode(&raw);
        if days.last().is_some_and(|d| d.time + DAY_MS >= needed_until) {
            let days = Arc::new(days);
            store.insert(symbol, Arc::clone(&days));
            return Ok(days);
        }
    }
    if let Some(days) = bundled(symbol)
        && days.last().is_some_and(|d| d.time + DAY_MS >= needed_until)
    {
        let days = Arc::new(days);
        store.insert(symbol, Arc::clone(&days));
        return Ok(days);
    }
    let days = download(symbol).await.map_err(|err| {
        log::warn!("Yahoo {symbol}: {err}");
        AdapterError::FetchError(crate::error::FetchError::new(
            err,
            "Yahoo daily history did not load.",
        ))
    })?;
    if let Some(path) = cache_path(symbol) {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(&path, encode(&days));
    }
    log::info!("Yahoo {symbol}: {} days of history", days.len());
    let days = Arc::new(days);
    store.insert(symbol, Arc::clone(&days));
    Ok(days)
}

/// D1 / W1 / MN1 bars of `symbol` keyed in `[from, to)` (UTC days, Binance's week and month).
pub async fn klines(
    symbol: &'static str,
    timeframe: Timeframe,
    from: u64,
    to: u64,
    tick: f32,
) -> Result<Vec<Kline>, AdapterError> {
    let all = days(symbol, to.min(crate::clock::now_ms())).await?;
    let mut out: Vec<Day> = Vec::new();
    for d in all.iter() {
        let key = timeframe.bucket_start(d.time);
        match out.last_mut() {
            Some(last) if last.time == key => {
                last.high = last.high.max(d.high);
                last.low = last.low.min(d.low);
                last.close = d.close;
                last.volume += d.volume;
            }
            _ => out.push(Day { time: key, ..*d }),
        }
    }
    Ok(out
        .into_iter()
        .filter(|d| d.time >= from && d.time < to)
        .map(|d| {
            Kline::new(
                d.time,
                d.open,
                d.high,
                d.low,
                d.close,
                Volume::TotalOnly(Qty::from_f64(d.volume)),
                crate::unit::MinTicksize::from(tick),
            )
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_days_on_the_local_date() {
        // NVDA 2025-04-01 and 04-02 (session open 13:30 UTC, New York -4 h), a null holiday row
        let reply = serde_json::json!({"chart": {"result": [{
            "meta": {"gmtoffset": -14400},
            "timestamp": [1743514200, 1743600600, 1743687000],
            "indicators": {"quote": [{
                "open": [108.5, 107.2, null], "high": [110.9, 111.0, null],
                "low": [108.0, 106.5, null], "close": [110.15, 110.42, null],
                "volume": [222000000, 210000000, null]
            }]}
        }]}});
        let days = parse(&reply).unwrap();
        assert_eq!(days.len(), 2);
        assert_eq!(days[0].time, 1_743_465_600_000); // 2025-04-01 00:00 UTC
        assert_eq!(days[1].time, 1_743_552_000_000);
        assert!((days[1].close - 110.42).abs() < 1e-9);
        assert_eq!(decode(&encode(&days)).len(), 2);
    }

    #[test]
    #[cfg(feature = "bundled-history")]
    fn bundled_history_reaches_the_listing() {
        let nvda = bundled("NVDA").unwrap();
        assert!(nvda.len() > 6_000);
        // NVDA listed on Binance 2026-03-26: the packed days reach it
        assert!(nvda.last().unwrap().time >= 1_774_483_200_000);
        let close_2025_04_01 = nvda
            .iter()
            .find(|d| d.time == 1_743_465_600_000)
            .unwrap()
            .close;
        assert!((close_2025_04_01 - 110.15).abs() < 0.01);
        assert!(bundled("^N225").is_some() && bundled("NOPE").is_none());
    }
}
