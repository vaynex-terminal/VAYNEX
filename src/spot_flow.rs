//! Spot buying and selling for the Spot & Perp CVD indicator: Binance spot candles of the
//! chart's asset (BTCUSDT spot for BTC, PAXGUSDT spot for gold), with their taker-buy value,
//! fetched in the background (one request of weight 2 per refresh) and kept per market and
//! time frame. The chart only reads the finished bars.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// One spot candle: open time (ms), value bought and sold aggressively (quote, $).
pub type SpotBar = (u64, f64, f64);

/// Fresh bars are fetched again after this long (the live candle moves).
const REFRESH: Duration = Duration::from_secs(20);

struct Entry {
    bars: Arc<Vec<SpotBar>>,
    fetched: Option<Instant>,
    busy: bool,
}

fn store() -> &'static Mutex<HashMap<(String, String), Entry>> {
    static STORE: OnceLock<Mutex<HashMap<(String, String), Entry>>> = OnceLock::new();
    STORE.get_or_init(Default::default)
}

/// The Binance spot market that stands for a chart symbol's asset.
pub fn spot_symbol(symbol: &str) -> Option<String> {
    let s = symbol.to_ascii_uppercase();
    if s.contains("XAU") || s.contains("GOLD") || s.contains("PAXG") {
        return Some("PAXGUSDT".into());
    }
    // builder-deployed markets (xyz:SP500) and stocks have no spot coin
    if s.contains(':') {
        return None;
    }
    let joined: String = s.chars().filter(char::is_ascii_alphanumeric).collect();
    let joined = joined.trim_end_matches("SWAP").trim_end_matches("PERP");
    let base = joined
        .strip_suffix("USDT")
        .or_else(|| joined.strip_suffix("USDC"))
        .or_else(|| joined.strip_suffix("USD"))
        // Hyperliquid names the coin alone ("BTC")
        .unwrap_or(joined);
    (!base.is_empty()
        && base.len() <= 10
        && base
            .chars()
            .all(|c| c.is_ascii_alphabetic() || c.is_ascii_digit()))
    .then(|| format!("{base}USDT"))
}

/// The latest spot bars of `spot` on `interval` (Binance names: "1m", "4h", "1w"...), asking for
/// a refresh when they are old. Empty until the first answer.
pub fn bars(spot: &str, interval: &str) -> Arc<Vec<SpotBar>> {
    let key = (spot.to_owned(), interval.to_owned());
    let Ok(mut map) = store().lock() else {
        return Arc::default();
    };
    let entry = map.entry(key.clone()).or_insert(Entry {
        bars: Arc::default(),
        fetched: None,
        busy: false,
    });
    let stale = entry.fetched.is_none_or(|at| at.elapsed() >= REFRESH);
    if stale && !entry.busy {
        entry.busy = true;
        let _ = std::thread::Builder::new()
            .name("vaynex-spot-flow".into())
            .spawn(move || {
                let got = fetch(&key.0, &key.1);
                if let Ok(mut store) = store().lock()
                    && let Some(entry) = store.get_mut(&key)
                {
                    entry.busy = false;
                    entry.fetched = Some(Instant::now());
                    if let Some(bars) = got {
                        entry.bars = Arc::new(bars);
                    }
                }
            });
    }
    entry.bars.clone()
}

fn fetch(spot: &str, interval: &str) -> Option<Vec<SpotBar>> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()?;
    let url = format!(
        "https://api.binance.com/api/v3/klines?symbol={spot}&interval={interval}&limit=1000"
    );
    let rows: Vec<Vec<serde_json::Value>> = runtime.block_on(async {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) VAYNEX")
            .build()
            .ok()?;
        client.get(url).send().await.ok()?.json().await.ok()
    })?;
    let num = |v: &serde_json::Value| {
        v.as_str()
            .and_then(|s| s.parse::<f64>().ok())
            .or_else(|| v.as_f64())
    };
    Some(
        rows.iter()
            .filter_map(|r| {
                let time = r.first()?.as_u64()?;
                let quote = num(r.get(7)?)?;
                let buy = num(r.get(10)?)?;
                Some((time, buy, (quote - buy).max(0.0)))
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::spot_symbol;

    #[test]
    fn spot_market_of_a_chart_symbol() {
        assert_eq!(spot_symbol("BTCUSDT").as_deref(), Some("BTCUSDT"));
        assert_eq!(spot_symbol("ETHUSDT").as_deref(), Some("ETHUSDT"));
        assert_eq!(spot_symbol("XAUUSD_CFD").as_deref(), Some("PAXGUSDT"));
        assert_eq!(spot_symbol("BTC-USDT-SWAP").as_deref(), Some("BTCUSDT"));
        assert_eq!(spot_symbol("BTC").as_deref(), Some("BTCUSDT"));
        assert_eq!(spot_symbol("xyz:SP500"), None);
    }
}
