//! Keeps the trades of the markets whose exchange has no trade history (Hyperliquid, MEXC,
//! Bybit, OKX) while VAYNEX runs, so their footprints have history like Binance markets.
//! Bookmap and ATAS do the same: they record what they see.
//!
//! The watchlist's markets of those venues are listened to in the background (their own
//! subscription, so the charts never see a trade twice) and written to
//! `footprint_record/<market>/<YYYY-MM-DD>.bin` (25 bytes a trade: time, price, size in base units, side).
//! Days older than KEEP_DAYS are deleted. Bars from before the first recording, or from while
//! VAYNEX was closed, have no footprint (they stay plain candles).

pub mod agg;

use exchange::adapter::Exchange;
use exchange::unit::price::Price;
use exchange::unit::qty::Qty;
use exchange::{Ticker, TickerInfo, Trade, UnixMs};
use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Mutex, OnceLock};

const KEEP_DAYS: u64 = 60;
const DAY_MS: u64 = 86_400_000;
const RECORD_BYTES: usize = 25;

static ENABLED: AtomicBool = AtomicBool::new(true);

const OFF_MARKER: &str = "trade-recorder-off";

/// Read the switch (off when the marker file exists).
pub fn init() {
    ENABLED.store(
        !data::data_path(Some(OFF_MARKER)).exists(),
        Ordering::Relaxed,
    );
    agg::install();
}

pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
    let marker = data::data_path(Some(OFF_MARKER));
    if on {
        let _ = std::fs::remove_file(marker);
    } else {
        let _ = std::fs::write(marker, b"1");
    }
}

pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// Venues whose trade history the exchange does not serve (Binance and MT5 do).
pub fn needs_recording(exchange: Exchange) -> bool {
    !matches!(
        exchange,
        Exchange::BinanceSpot
            | Exchange::BinanceLinear
            | Exchange::BinanceInverse
            | Exchange::Mt5Cfd
            | Exchange::DukascopySpot
    )
}

fn root() -> PathBuf {
    // v2: sizes in base units (the first build stored the display unit)
    data::market_cache_path("footprint_record")
}

/// Sizes on disk are in base units; the app shows them in the unit chosen in Settings.
fn quote_mode() -> bool {
    exchange::unit::qty::volume_size_unit() == exchange::unit::qty::SizeUnit::Quote
}

fn market_dir(ticker: &Ticker) -> PathBuf {
    let (symbol, _) = ticker.to_full_symbol_and_type();
    let safe: String = format!("{:?}_{symbol}", ticker.exchange)
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    root().join(safe)
}

/// First retained UTC day, including the current day in the cache window.
pub(crate) fn oldest_kept_day(now: u64) -> u64 {
    (now - now % DAY_MS).saturating_sub((KEEP_DAYS - 1) * DAY_MS)
}

fn day_name(day_start_ms: u64) -> String {
    chrono::DateTime::from_timestamp_millis(day_start_ms as i64)
        .map(|t| t.format("%Y-%m-%d").to_string())
        .unwrap_or_else(|| "unknown".to_owned())
}

fn encode(trade: &Trade, out: &mut Vec<u8>) {
    out.extend_from_slice(&trade.time.as_u64().to_le_bytes());
    out.extend_from_slice(&trade.price.to_f64().to_le_bytes());
    let qty = trade.qty.to_f64();
    let price = trade.price.to_f64();
    let base = if quote_mode() && price > 0.0 {
        qty / price
    } else {
        qty
    };
    out.extend_from_slice(&base.to_le_bytes());
    out.push(u8::from(trade.is_sell));
}

fn decode(chunk: &[u8]) -> Option<Trade> {
    let time = u64::from_le_bytes(chunk.get(0..8)?.try_into().ok()?);
    let price = f64::from_le_bytes(chunk.get(8..16)?.try_into().ok()?);
    let qty = f64::from_le_bytes(chunk.get(16..24)?.try_into().ok()?);
    let is_sell = *chunk.get(24)? != 0;
    let qty = if quote_mode() { qty * price } else { qty };
    (price.is_finite() && qty.is_finite()).then(|| Trade {
        aggregate_id: 0,
        time: UnixMs::new(time),
        is_sell,
        price: Price::from_f64(price),
        qty: Qty::from_f64(qty),
    })
}

fn writer() -> &'static Mutex<Sender<(Ticker, Vec<Trade>)>> {
    static WRITER: OnceLock<Mutex<Sender<(Ticker, Vec<Trade>)>>> = OnceLock::new();
    WRITER.get_or_init(|| {
        let (tx, rx) = channel::<(Ticker, Vec<Trade>)>();
        let _ = std::thread::Builder::new()
            .name("vaynex-trade-recorder".into())
            .spawn(move || {
                prune();
                let mut files: HashMap<(Ticker, u64), std::fs::File> = HashMap::new();
                // newest recorded trade time per market: a stream (re)connecting replays recent
                // trades (Hyperliquid sends a snapshot), those must not be written twice
                let mut last_time: HashMap<Ticker, u64> = HashMap::new();
                let session_start = exchange::clock::now_ms().saturating_sub(5_000);
                for (ticker, trades) in rx {
                    let newest_written = *last_time
                        .entry(ticker)
                        .or_insert_with(|| newest_recorded(&ticker).unwrap_or(0));
                    // trades from before this session (the replay on connect is only the last few,
                    // not all of them) would give old bars a thin, wrong footprint: left out
                    let trades: Vec<Trade> = trades
                        .into_iter()
                        .filter(|t| {
                            t.time.as_u64() > newest_written && t.time.as_u64() >= session_start
                        })
                        .collect();
                    if let Some(newest) = trades.iter().map(|t| t.time.as_u64()).max() {
                        last_time.insert(ticker, newest);
                    }
                    let mut by_day: HashMap<u64, Vec<u8>> = HashMap::new();
                    for trade in &trades {
                        let day = trade.time.as_u64() - trade.time.as_u64() % DAY_MS;
                        encode(trade, by_day.entry(day).or_default());
                    }
                    for (day, bytes) in by_day {
                        let file = match files.entry((ticker, day)) {
                            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                            std::collections::hash_map::Entry::Vacant(e) => {
                                let dir = market_dir(&ticker);
                                let _ = std::fs::create_dir_all(&dir);
                                match std::fs::OpenOptions::new()
                                    .create(true)
                                    .append(true)
                                    .open(dir.join(format!("{}.bin", day_name(day))))
                                {
                                    Ok(file) => e.insert(file),
                                    Err(err) => {
                                        log::warn!("trade recorder: {err}");
                                        continue;
                                    }
                                }
                            }
                        };
                        if let Err(err) = file.write_all(&bytes) {
                            log::warn!("trade recorder: {err}");
                        }
                    }
                    // keep only today's and yesterday's files open
                    if files.len() > 64 {
                        let newest = files.keys().map(|(_, d)| *d).max().unwrap_or(0);
                        files.retain(|(_, d), _| *d + DAY_MS >= newest);
                    }
                }
            });
        Mutex::new(tx)
    })
}

/// Live trades of a recorded market.
pub fn record(ticker_info: &TickerInfo, trades: &[Trade]) {
    if !enabled() || trades.is_empty() || !needs_recording(ticker_info.exchange()) {
        return;
    }
    if let Ok(tx) = writer().lock() {
        let _ = tx.send((ticker_info.ticker, trades.to_vec()));
    }
}

/// The newest trade time in today's or yesterday's file.
fn newest_recorded(ticker: &Ticker) -> Option<u64> {
    let now = exchange::clock::now_ms();
    let today = now - now % DAY_MS;
    for day in [today, today - DAY_MS] {
        let path = market_dir(ticker).join(format!("{}.bin", day_name(day)));
        if let Ok(bytes) = std::fs::read(&path) {
            let newest = bytes
                .chunks_exact(RECORD_BYTES)
                .filter_map(decode)
                .map(|t| t.time.as_u64())
                .max();
            if newest.is_some() {
                return newest;
            }
        }
    }
    None
}

/// Delete days older than KEEP_DAYS.
fn prune() {
    // the first build's folder (sizes in the display unit)
    let _ = std::fs::remove_dir_all(data::data_path(Some("trade_record")));
    let oldest_kept = day_name(oldest_kept_day(exchange::clock::now_ms()));
    let Ok(markets) = std::fs::read_dir(root()) else {
        return;
    };
    for market in markets.flatten() {
        let Ok(days) = std::fs::read_dir(market.path()) else {
            continue;
        };
        for day in days.flatten() {
            let name = day
                .file_name()
                .to_string_lossy()
                .trim_end_matches(".bin")
                .to_owned();
            if name.len() == 10 && name < oldest_kept {
                let _ = std::fs::remove_file(day.path());
            }
        }
    }
}

/// Whether anything was recorded for this market.
pub fn has_record(ticker: &Ticker) -> bool {
    std::fs::read_dir(market_dir(ticker)).is_ok_and(|mut entries| entries.next().is_some())
}

/// The recorded trades of `[from, to)`, one day per item, newest day first.
pub fn days_newest_first(ticker: &Ticker, from: UnixMs, to: UnixMs) -> Vec<Vec<Trade>> {
    let (from, to) = (from.as_u64(), to.as_u64());
    if to <= from {
        return Vec::new();
    }
    let dir = market_dir(ticker);
    let mut out = Vec::new();
    let mut day = (to - 1) - (to - 1) % DAY_MS;
    loop {
        let path = dir.join(format!("{}.bin", day_name(day)));
        let read = std::fs::File::open(&path).and_then(|file| {
            let len = file.metadata()?.len();
            data::background::read_stored(file, len)
        });
        if let Ok(bytes) = read {
            let mut trades: Vec<Trade> = bytes
                .chunks_exact(RECORD_BYTES)
                .filter_map(decode)
                .filter(|t| t.time.as_u64() >= from && t.time.as_u64() < to)
                .collect();
            // identical fills at the same moment are real (exchanges report them so): no dedup;
            // replays on reconnect are kept out when writing
            trades.sort_by_key(|t| t.time);
            if !trades.is_empty() {
                out.push(trades);
            }
        }
        if day <= from - from % DAY_MS || day < DAY_MS {
            break;
        }
        day -= DAY_MS;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn footprint_cache_retains_sixty_utc_days_including_today() {
        let today = 100 * DAY_MS;
        assert_eq!(oldest_kept_day(today + DAY_MS - 1), today - 59 * DAY_MS);
        assert_eq!(oldest_kept_day(today + DAY_MS), today - 58 * DAY_MS);
    }

    #[test]
    fn round_trip() {
        let trade = Trade {
            aggregate_id: 0,
            time: UnixMs::new(1_790_000_000_123),
            is_sell: true,
            price: Price::from_f64(27_101.5),
            qty: Qty::from_f64(0.25),
        };
        let mut bytes = Vec::new();
        encode(&trade, &mut bytes);
        assert_eq!(bytes.len(), RECORD_BYTES);
        let back = decode(&bytes).unwrap();
        assert_eq!(back.time, trade.time);
        assert!(back.is_sell);
        assert!((back.price.to_f64() - 27_101.5).abs() < 1e-6);
        // sizes round-trip in the unit the app shows
        assert!((back.qty.to_f64() - 0.25).abs() < 1e-6);
    }
}
