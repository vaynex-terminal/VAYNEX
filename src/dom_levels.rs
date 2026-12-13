//! DOM Levels (ATAS): the largest resting orders of a market's order book drawn as lines on its
//! candle / footprint chart. Chart panes do not stream the book, so a worker thread reads
//! Binance's order-book snapshot every few seconds for the markets a chart asked for.
//!
//! Binance serves 1000 price levels a side; on gold (0.01 tick) that is about $15-30 around the
//! price, so the live walls sit near it. Where the walls stood before is kept as runs (a wall
//! at one price from the snapshot it appeared in to the one it left), saved per day for
//! KEEP_DAYS, so the chart shows them across its whole history, as Bookmap does.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_secs(3);
/// A market no chart asked about for this long is no longer polled.
const FORGET_AFTER: Duration = Duration::from_secs(30);
/// Largest levels kept per side, within this fraction of the mid price.
const PER_SIDE: usize = 6;
const BAND: f64 = 0.02;
/// A wall missing from a snapshot for longer than this ends its run.
const RUN_GAP_MS: u64 = 10_000;
const KEEP_DAYS: u64 = 3;
const DAY_MS: u64 = 86_400_000;

/// A wall that stood at one price from `start` to `end` (ms), with its largest size.
#[derive(Debug, Clone, Copy)]
pub struct Run {
    pub price: f64,
    pub is_bid: bool,
    pub start: u64,
    pub end: u64,
    pub qty: f64,
}

#[derive(Debug, Clone, Copy)]
pub struct Level {
    pub price: f64,
    pub qty: f64,
    pub is_bid: bool,
}

#[derive(Default)]
struct Store {
    /// Binance USD-M symbol -> (last asked, levels)
    markets: HashMap<String, (Instant, Vec<Level>)>,
    /// symbol -> wall runs, oldest first (loaded from disk on the first ask)
    runs: HashMap<String, Vec<Run>>,
}

fn record_dir(symbol: &str) -> std::path::PathBuf {
    let safe: String = symbol.chars().filter(char::is_ascii_alphanumeric).collect();
    data::market_cache_path("dom_record").join(safe)
}

fn day_file(symbol: &str, day_start: u64) -> std::path::PathBuf {
    let name = chrono::DateTime::from_timestamp_millis(day_start as i64).map_or_else(
        || "unknown".to_owned(),
        |t| t.format("%Y-%m-%d").to_string(),
    );
    record_dir(symbol).join(format!("{name}.bin"))
}

/// Snapshots on disk: time u64, count u8, then count x (price f64, qty f64, side u8).
fn encode(time: u64, levels: &[Level]) -> Vec<u8> {
    let mut out = Vec::with_capacity(9 + levels.len() * 17);
    out.extend_from_slice(&time.to_le_bytes());
    out.push(levels.len().min(255) as u8);
    for l in levels.iter().take(255) {
        out.extend_from_slice(&l.price.to_le_bytes());
        out.extend_from_slice(&l.qty.to_le_bytes());
        out.push(u8::from(l.is_bid));
    }
    out
}

fn decode(bytes: &[u8]) -> Vec<(u64, Vec<Level>)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 9 <= bytes.len() {
        let time = u64::from_le_bytes(bytes[i..i + 8].try_into().unwrap_or_default());
        let n = bytes[i + 8] as usize;
        i += 9;
        if i + n * 17 > bytes.len() {
            break;
        }
        let mut levels = Vec::with_capacity(n);
        for k in 0..n {
            let at = i + k * 17;
            let price = f64::from_le_bytes(bytes[at..at + 8].try_into().unwrap_or_default());
            let qty = f64::from_le_bytes(bytes[at + 8..at + 16].try_into().unwrap_or_default());
            levels.push(Level {
                price,
                qty,
                is_bid: bytes[at + 16] != 0,
            });
        }
        i += n * 17;
        out.push((time, levels));
    }
    out
}

/// Fold a snapshot into the runs: a wall at a price that stood in the last snapshot extends.
fn extend_runs(runs: &mut Vec<Run>, time: u64, levels: &[Level]) {
    for level in levels {
        let open = runs.iter_mut().rev().take(64).find(|r| {
            r.is_bid == level.is_bid
                && (r.price - level.price).abs() < 1e-9
                && time.saturating_sub(r.end) <= RUN_GAP_MS
        });
        match open {
            Some(run) => {
                run.end = time;
                run.qty = run.qty.max(level.qty);
            }
            None => runs.push(Run {
                price: level.price,
                is_bid: level.is_bid,
                start: time,
                end: time,
                qty: level.qty,
            }),
        }
    }
}

fn load_runs(symbol: &str, now: u64) -> Vec<Run> {
    let mut runs = Vec::new();
    let today = now - now % DAY_MS;
    for back in (0..KEEP_DAYS).rev() {
        let day = today - back * DAY_MS;
        if let Ok(bytes) = std::fs::read(day_file(symbol, day)) {
            for (time, levels) in decode(&bytes) {
                extend_runs(&mut runs, time, &levels);
            }
        }
    }
    runs
}

fn prune_days(symbol: &str, now: u64) {
    let oldest = now - now % DAY_MS - (KEEP_DAYS - 1) * DAY_MS;
    let keep: Vec<std::path::PathBuf> = (0..KEEP_DAYS)
        .map(|k| day_file(symbol, oldest + k * DAY_MS))
        .collect();
    if let Ok(entries) = std::fs::read_dir(record_dir(symbol)) {
        for entry in entries.flatten() {
            if !keep.contains(&entry.path()) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}

/// The wall runs of `symbol` that overlap `[from, to]` (ms).
pub fn runs(symbol: &str, from: u64, to: u64) -> Vec<Run> {
    let Ok(store) = store().lock() else {
        return Vec::new();
    };
    store
        .runs
        .get(symbol)
        .map(|runs| {
            runs.iter()
                .filter(|r| r.end >= from && r.start <= to)
                .copied()
                .collect()
        })
        .unwrap_or_default()
}

fn store() -> &'static Mutex<Store> {
    static STORE: OnceLock<Mutex<Store>> = OnceLock::new();
    STORE.get_or_init(|| {
        start();
        Mutex::new(Store::default())
    })
}

/// The latest big levels of `symbol` (a Binance USD-M perpetual), registering interest.
pub fn levels(symbol: &str) -> Vec<Level> {
    let Ok(mut store) = store().lock() else {
        return Vec::new();
    };
    let entry = store
        .markets
        .entry(symbol.to_string())
        .or_insert_with(|| (Instant::now(), Vec::new()));
    entry.0 = Instant::now();
    entry.1.clone()
}

/// The largest `PER_SIDE` levels per side within `BAND` of the mid, from a depth reply.
fn biggest(value: &serde_json::Value) -> Vec<Level> {
    let side = |key: &str, is_bid: bool| -> Vec<Level> {
        value
            .get(key)
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
            .filter_map(|row| {
                let row = row.as_array()?;
                Some(Level {
                    price: row.first()?.as_str()?.parse().ok()?,
                    qty: row.get(1)?.as_str()?.parse().ok()?,
                    is_bid,
                })
            })
            .collect()
    };
    let bids = side("bids", true);
    let asks = side("asks", false);
    let (Some(best_bid), Some(best_ask)) = (bids.first(), asks.first()) else {
        return Vec::new();
    };
    let mid = (best_bid.price + best_ask.price) * 0.5;
    let mut out = Vec::new();
    for mut levels in [bids, asks] {
        levels.retain(|l| (l.price - mid).abs() <= mid * BAND);
        levels.sort_by(|a, b| b.qty.total_cmp(&a.qty));
        levels.truncate(PER_SIDE);
        out.extend(levels);
    }
    out
}

fn start() {
    let _ = std::thread::Builder::new()
        .name("vaynex-dom-levels".into())
        .spawn(|| {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            let client = reqwest::Client::builder()
                .timeout(Duration::from_secs(5))
                .build()
                .unwrap_or_default();
            loop {
                std::thread::sleep(POLL);
                let symbols: Vec<String> = {
                    let Ok(mut store) = store().lock() else {
                        continue;
                    };
                    store
                        .markets
                        .retain(|_, (asked, _)| asked.elapsed() < FORGET_AFTER);
                    store.markets.keys().cloned().collect()
                };
                for symbol in symbols {
                    let url = format!(
                        "https://fapi.binance.com/fapi/v1/depth?symbol={symbol}&limit=1000"
                    );
                    let reply = runtime.block_on(async {
                        client
                            .get(&url)
                            .send()
                            .await
                            .ok()?
                            .json::<serde_json::Value>()
                            .await
                            .ok()
                    });
                    let Some(value) = reply else { continue };
                    let levels = biggest(&value);
                    let now = exchange::clock::now_ms();
                    let first_time = store().lock().is_ok_and(|s| !s.runs.contains_key(&symbol));
                    let loaded = first_time.then(|| {
                        prune_days(&symbol, now);
                        load_runs(&symbol, now)
                    });
                    if !levels.is_empty() {
                        let dir = record_dir(&symbol);
                        let _ = std::fs::create_dir_all(&dir);
                        if let Ok(mut file) = std::fs::OpenOptions::new()
                            .create(true)
                            .append(true)
                            .open(day_file(&symbol, now - now % DAY_MS))
                        {
                            use std::io::Write;
                            let _ = file.write_all(&encode(now, &levels));
                        }
                    }
                    if let Ok(mut store) = store().lock() {
                        if let Some(loaded) = loaded {
                            store.runs.insert(symbol.clone(), loaded);
                        }
                        if let Some(runs) = store.runs.get_mut(&symbol) {
                            extend_runs(runs, now, &levels);
                            let oldest = now.saturating_sub(KEEP_DAYS * DAY_MS);
                            runs.retain(|r| r.end >= oldest);
                        }
                        if let Some(entry) = store.markets.get_mut(&symbol) {
                            entry.1 = levels;
                        }
                    }
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_largest_near_the_price() {
        let v: serde_json::Value = serde_json::from_str(
            r#"{"bids":[["100.0","1"],["99.5","50"],["99.0","5"],["50.0","999"]],
                "asks":[["100.1","2"],["100.5","40"]]}"#,
        )
        .unwrap();
        let levels = biggest(&v);
        assert_eq!(levels[0].price, 99.5);
        assert!(levels.iter().all(|l| l.price > 90.0), "far levels dropped");
        assert_eq!(levels.iter().filter(|l| !l.is_bid).count(), 2);
    }

    #[test]
    fn walls_become_runs() {
        let wall = |price, qty| Level {
            price,
            qty,
            is_bid: true,
        };
        let mut runs = Vec::new();
        extend_runs(&mut runs, 0, &[wall(100.0, 5.0), wall(99.0, 3.0)]);
        extend_runs(&mut runs, 3_000, &[wall(100.0, 8.0)]);
        extend_runs(&mut runs, 6_000, &[wall(100.0, 6.0)]);
        // gone 20 s, back: a new run
        extend_runs(&mut runs, 26_000, &[wall(99.0, 4.0)]);
        assert_eq!(runs.len(), 3);
        assert_eq!((runs[0].start, runs[0].end, runs[0].qty), (0, 6_000, 8.0));
        let bytes = encode(42, &[wall(100.0, 5.0)]);
        let back = decode(&bytes);
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].0, 42);
        assert_eq!(back[0].1[0].price, 100.0);
    }
}
