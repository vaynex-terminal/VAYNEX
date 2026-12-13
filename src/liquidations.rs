//! Forced liquidations per bar for the footprint's LIQ row: Binance USD-M futures'
//! `!forceOrder@arr` stream (public, no login; see `exchange::adapter::liquidations`).
//!
//! The stream starts on the first ask. Every event is appended to a daily file under
//! `liquidations/` (kept 7 days) so bars from earlier runs keep their totals; a heartbeat line
//! each minute records when the stream was up, so a bar the app was closed for reads "no data"
//! instead of a false zero.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

const DAY_MS: u64 = 86_400_000;
const KEEP_DAYS: u64 = 7;
const HEARTBEAT_MS: u64 = 60_000;
/// Two heartbeats further apart than this leave a gap (the app or the stream was down).
const GAP_MS: u64 = 150_000;

#[derive(Default)]
struct Store {
    /// symbol -> second (Unix s) -> liquidated value in quote currency [longs, shorts]
    seconds: HashMap<String, BTreeMap<u64, [f64; 2]>>,
    /// times (Unix ms) the stream was known up, sorted
    alive: Vec<u64>,
}

fn store() -> &'static Mutex<Store> {
    static STORE: OnceLock<Mutex<Store>> = OnceLock::new();
    STORE.get_or_init(|| {
        let mut store = Store::default();
        load(&mut store, exchange::clock::now_ms());
        start();
        Mutex::new(store)
    })
}

fn dir() -> std::path::PathBuf {
    data::market_cache_path("liquidations")
}

fn day_file(day_start: u64) -> std::path::PathBuf {
    let name = chrono::DateTime::from_timestamp_millis(day_start as i64).map_or_else(
        || "unknown".to_owned(),
        |t| t.format("%Y-%m-%d").to_string(),
    );
    dir().join(format!("{name}.csv"))
}

/// Lines: `time_ms,SYMBOL,L|S,value` for an event, `time_ms,#` for a heartbeat.
fn load(store: &mut Store, now: u64) {
    let today = now - now % DAY_MS;
    if let Ok(entries) = std::fs::read_dir(dir()) {
        for entry in entries.flatten() {
            let old = entry
                .path()
                .file_stem()
                .and_then(|s| s.to_str())
                .and_then(|s| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
                .and_then(|d| d.and_hms_opt(0, 0, 0))
                .is_some_and(|t| {
                    (t.and_utc().timestamp_millis() as u64) + KEEP_DAYS * DAY_MS < today
                });
            if old {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    for day in (0..3).rev() {
        let Ok(text) = std::fs::read_to_string(day_file(today.saturating_sub(day * DAY_MS))) else {
            continue;
        };
        for line in text.lines() {
            apply_line(store, line);
        }
    }
    store.alive.sort_unstable();
}

fn apply_line(store: &mut Store, line: &str) {
    let mut parts = line.split(',');
    let Some(time) = parts.next().and_then(|t| t.parse::<u64>().ok()) else {
        return;
    };
    match (
        parts.next(),
        parts.next(),
        parts.next().and_then(|v| v.parse::<f64>().ok()),
    ) {
        (Some("#"), _, _) => store.alive.push(time),
        (Some(symbol), Some(side), Some(value)) => {
            let slot = store
                .seconds
                .entry(symbol.to_owned())
                .or_default()
                .entry(time / 1000)
                .or_default();
            slot[usize::from(side != "L")] += value;
        }
        _ => {}
    }
}

fn append(line: &str, now: u64) {
    use std::io::Write;
    let _ = std::fs::create_dir_all(dir());
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(day_file(now - now % DAY_MS))
    {
        let _ = writeln!(file, "{line}");
    }
}

fn record(line: &str, time: u64) {
    append(line, time);
    if let Ok(mut store) = store().lock() {
        apply_line(&mut store, line);
    }
}

fn start() {
    let _ = std::thread::Builder::new()
        .name("vaynex-liquidations".into())
        .spawn(|| {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            loop {
                let reason = runtime.block_on(async {
                    let mut last_beat = 0u64;
                    let mut beat = move || {
                        let now = exchange::clock::now_ms();
                        if now >= last_beat + HEARTBEAT_MS {
                            last_beat = now;
                            record(&format!("{now},#"), now);
                        }
                    };
                    // a quiet market sends nothing for minutes: a timer keeps the heartbeat going
                    let mut timer = tokio::time::interval(Duration::from_secs(20));
                    let stream = exchange::adapter::liquidations::stream(|event| {
                        let value = event.price * event.qty;
                        let side = if event.long { "L" } else { "S" };
                        record(
                            &format!("{},{},{side},{value:.2}", event.time, event.symbol),
                            event.time,
                        );
                    });
                    let mut stream = std::pin::pin!(stream);
                    loop {
                        tokio::select! {
                            reason = &mut stream => return reason,
                            _ = timer.tick() => beat(),
                        }
                    }
                });
                log::warn!("liquidation stream: {reason}; reconnecting in 10 s");
                std::thread::sleep(Duration::from_secs(10));
            }
        });
}

/// Liquidated value (quote currency) of `symbol` in [from, to) Unix ms as (longs, shorts), or
/// None when the stream was not running over that whole span.
pub fn totals(symbol: &str, from: u64, to: u64) -> Option<(f64, f64)> {
    let store = store().lock().ok()?;
    if !covered(&store.alive, from, to, exchange::clock::now_ms()) {
        return None;
    }
    let Some(seconds) = store.seconds.get(symbol) else {
        return Some((0.0, 0.0));
    };
    let (mut long, mut short) = (0.0, 0.0);
    for (_, [l, s]) in seconds.range(from / 1000..to.div_ceil(1000)) {
        long += l;
        short += s;
    }
    Some((long, short))
}

/// True when heartbeats run without a gap from `from` to `to` (or to `now` for a forming bar).
fn covered(alive: &[u64], from: u64, to: u64, now: u64) -> bool {
    let first = alive.partition_point(|t| *t + GAP_MS < from);
    let Some(&start) = alive.get(first) else {
        return false;
    };
    // the first heartbeat must come before the bar starts (with one interval of slack)
    if start > from + HEARTBEAT_MS {
        return false;
    }
    let end = to.min(now);
    let mut previous = start;
    for &time in &alive[first + 1..] {
        if previous >= end {
            return true;
        }
        if time - previous > GAP_MS {
            return false;
        }
        previous = time;
    }
    previous + GAP_MS >= end
}

/// The Binance USD-M symbol whose liquidations belong to this chart, if any.
pub fn symbol_for(ticker: &exchange::Ticker) -> Option<String> {
    use exchange::adapter::Exchange;
    if exchange::adapter::convert::is_convert(ticker) {
        return Some("XAUUSDT".to_owned());
    }
    matches!(
        ticker.exchange,
        Exchange::BinanceLinear | Exchange::BinanceSpot
    )
    .then(|| ticker.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coverage_needs_unbroken_heartbeats() {
        let alive = vec![0, 60_000, 120_000, 180_000, 600_000, 660_000];
        let now = 700_000;
        assert!(covered(&alive, 30_000, 150_000, now));
        // the app was closed between 180 s and 600 s
        assert!(!covered(&alive, 200_000, 500_000, now));
        assert!(!covered(&alive, 100_000, 650_000, now));
        // the forming bar: covered up to now
        assert!(covered(&alive, 640_000, 760_000, now));
        assert!(!covered(&[], 0, 1, now));
    }

    #[test]
    fn lines_add_up_per_side() {
        let mut store = Store::default();
        apply_line(&mut store, "1000,BTCUSDT,L,100.5");
        apply_line(&mut store, "1500,BTCUSDT,S,50");
        apply_line(&mut store, "2000,#");
        let seconds = &store.seconds["BTCUSDT"];
        assert_eq!(seconds[&1], [100.5, 50.0]);
        assert_eq!(store.alive, vec![2000]);
    }
}
