//! "XAUUSD CFD · VAYNEX Convert": Binance's gold perpetual (XAUUSDT) shifted onto a broker CFD's
//! price level, so a CFD trader sees their broker's numbers without running MetaTrader.
//!
//! Over four weeks of minute bars, IUX XAUUSD and Binance XAUUSDT moved together (1-minute
//! changes correlate 0.987, 15-minute 0.998); what differs is a level gap of a few dollars that
//! drifts slowly (about 2-3 USD over weeks). The gap ("offset") is calibrated live against
//! Swissquote's public gold quotes (see `start`), with a measured default until the first
//! sample. Bars, trades, the order book and stats are Binance's, every price plus the offset.

use super::convert_us100 as US;
use super::{
    AdapterError, Event, Exchange, KlinePage, MarketKind, StreamConfig, StreamKind, Venue,
    client::AdapterHandles,
};
use crate::{Kline, OpenInterest, Ticker, TickerInfo, TickerStats, Timeframe, Trade, UnixMs};
use futures::{StreamExt, stream, stream::BoxStream};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::Arc,
    sync::OnceLock,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};

pub const SYMBOL: &str = "XAUUSD_CFD";
const SOURCE: &str = "XAUUSDT";
const DISPLAY: &str = "XAUUSD CFD";
/// CFD gold minus Binance XAUUSDT mid when no live calibration is available: the mean of six
/// brokers on TradingView (Pepperstone, IC Markets, OANDA, Capital.com, FOREX.com, ICE) on
/// 2026-11-17, between -6.2 and -6.8.
const DEFAULT_OFFSET: f64 = -6.4;
/// Swissquote's public quote feed: a bank's live XAU/USD bid / ask, no key.
const REFERENCE_URL: &str =
    "https://forex-data-feed.swissquote.com/public-quotes/bboquotes/instrument/XAU/USD";
const BINANCE_BOOK_URL: &str = "https://fapi.binance.com/fapi/v1/ticker/bookTicker?symbol=XAUUSDT";
const BINANCE_INDEX_URL: &str = "https://eapi.binance.com/eapi/v1/index?underlying=XAUUSDT";
const INDEX_PAIR_MAX_SKEW_MS: u64 = 3_000;
const INDEX_PAIR_MAX_AGE_MS: u64 = 60_000;

#[derive(Clone, Copy)]
struct OptionIndexPair {
    perp_mid: f64,
    index_price: f64,
    /// The perpetual's distance to the index, eased like the CFD offset: it jumps by tenths of a
    /// dollar from one sample to the next, and every strike line with it.
    premium: f64,
    time_ms: u64,
}

static OPTION_INDEX_PAIR: std::sync::Mutex<Option<OptionIndexPair>> = std::sync::Mutex::new(None);
/// One sample every 20 s, smoothed over about five minutes: the perpetual's premium to spot gold
/// moves several dollars within minutes on fast markets (on 27 Nov 2026 it went from -7.3 to
/// -11.8), and a half-hour average left the CFD a few dollars off the brokers meanwhile.
const CALIBRATE_EVERY: std::time::Duration = std::time::Duration::from_secs(20);
const SMOOTHING: f64 = 1.0 / 15.0;

/// Binance's XAUUSDT perpetual trades from December 2025; bars before this are Dukascopy's.
const LISTED_BY_MS: u64 = 1_767_225_600_000; // 2026-01-01 00:00 UTC
static OFFSET_BITS: AtomicU64 = AtomicU64::new(0);
static CALIBRATED: AtomicBool = AtomicBool::new(false);
static LIVE_REFERENCE_MS: AtomicU64 = AtomicU64::new(0);
const BOOKMAP_REFERENCE_MAX_AGE_MS: u64 = 60_000;
static REFERENCE_PAIR: std::sync::Mutex<Option<ReferencePair>> = std::sync::Mutex::new(None);

#[derive(Clone, Copy)]
pub struct ReferencePair {
    pub cfd_bid: f64,
    pub perpetual_mid: f64,
    pub cfd_time_ms: u64,
    pub perpetual_time_ms: u64,
    pub applied_gap: f64,
}

pub fn last_reference_pair() -> Option<ReferencePair> {
    *REFERENCE_PAIR.lock().ok()?
}

/// A saved or fallback offset can keep the chart usable, but cannot certify new CFD history.
pub fn bookmap_reference_live_at(time: UnixMs) -> bool {
    bookmap_reference_is_fresh(time.as_u64(), LIVE_REFERENCE_MS.load(Ordering::Acquire))
}

fn bookmap_reference_is_fresh(time_ms: u64, reference_ms: u64) -> bool {
    reference_ms != 0
        && time_ms.abs_diff(reference_ms) <= BOOKMAP_REFERENCE_MAX_AGE_MS
        && !cfd_closed(time_ms)
        && !cfd_closed(reference_ms)
}

fn bookmap_calibration_time(
    book: &serde_json::Value,
    reference_ms: u64,
    now_ms: u64,
) -> Option<u64> {
    let book_ms = book.get("time")?.as_u64()?;
    (bookmap_reference_is_fresh(now_ms, reference_ms)
        && now_ms.abs_diff(book_ms) <= BOOKMAP_REFERENCE_MAX_AGE_MS
        && book_ms.abs_diff(reference_ms) <= BOOKMAP_REFERENCE_MAX_AGE_MS)
        .then_some(reference_ms)
}

/// The offset now applied to Binance prices: the live one, else the last one saved (a restart
/// starts on the level the CFD had), else the built-in mean.
pub fn offset() -> f64 {
    if CALIBRATED.load(Ordering::Relaxed) {
        f64::from_bits(OFFSET_BITS.load(Ordering::Relaxed))
    } else {
        saved_offset().unwrap_or(DEFAULT_OFFSET)
    }
}

fn offset_file() -> Option<std::path::PathBuf> {
    Some(
        super::data_dir()?
            .join("market_data")
            .join("xauusd_cfd_offset.txt"),
    )
}

fn saved_offset() -> Option<f64> {
    static SAVED: OnceLock<Option<f64>> = OnceLock::new();
    *SAVED.get_or_init(|| {
        let text = std::fs::read_to_string(offset_file()?).ok()?;
        let value = text.trim().parse::<f64>().ok()?;
        ((value - DEFAULT_OFFSET).abs() < 15.0).then_some(value)
    })
}

/// The offsets applied over time (one every few minutes, kept on disk): a past bar is shifted
/// by the offset of its own time, so the CFD's history shows the same prices every time the
/// app opens instead of moving with today's offset.
fn offset_log_file() -> Option<std::path::PathBuf> {
    Some(
        super::data_dir()?
            .join("market_data")
            .join("xauusd_cfd_offsets.csv"),
    )
}

/// A new entry once the last is this old, or sooner when the offset moved this much.
const OFFSET_LOG_EVERY_MS: u64 = 5 * 60_000;
/// Two cents: a reload puts each trade on the level it had live. At 25 cents a big order beside a
/// footprint row's edge changed rows, and with it the row's volume, at the next start.
const OFFSET_LOG_MOVE: f64 = 0.02;

fn offset_log() -> &'static std::sync::RwLock<Vec<(u64, f64)>> {
    static LOG: OnceLock<std::sync::RwLock<Vec<(u64, f64)>>> = OnceLock::new();
    LOG.get_or_init(|| {
        let mut log: Vec<(u64, f64)> = offset_log_file()
            .and_then(|file| std::fs::read_to_string(file).ok())
            .map(|text| parse_offset_log(&text))
            .unwrap_or_default();
        if log.is_empty()
            && let Some(saved) = saved_offset()
        {
            // the level the CFD had when the app last ran: older history keeps it from now on
            log.push((crate::clock::now_ms(), saved));
            append_offset_log(log[0]);
        }
        std::sync::RwLock::new(log)
    })
}

fn parse_offset_log(text: &str) -> Vec<(u64, f64)> {
    let mut log: Vec<(u64, f64)> = text
        .lines()
        .filter_map(|line| {
            let (time, value) = line.split_once(',')?;
            let time = time.trim().parse::<u64>().ok()?;
            let value = value.trim().parse::<f64>().ok()?;
            ((value - DEFAULT_OFFSET).abs() < 15.0).then_some((time, value))
        })
        .collect();
    log.sort_by_key(|entry| entry.0);
    log.dedup_by_key(|entry| entry.0);
    log
}

fn append_offset_log((time, value): (u64, f64)) {
    use std::io::Write;
    let Some(file) = offset_log_file() else {
        return;
    };
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(mut out) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)
    {
        let _ = writeln!(out, "{time},{value:.3}");
    }
}

/// Notes the offset applied from `time` on (kept when it is due or moved enough).
fn record_offset(time: u64, value: f64) {
    let Ok(mut log) = offset_log().write() else {
        return;
    };
    let due = log.last().is_none_or(|&(last, previous)| {
        time > last
            && (time - last >= OFFSET_LOG_EVERY_MS || (value - previous).abs() >= OFFSET_LOG_MOVE)
    });
    if due {
        log.push((time, value));
        append_offset_log((time, value));
    }
}

/// The level at `time` from the noted ones: on a straight line between the two around it, so the
/// hours the app was closed lead from the level it had to the one it found again (held at the old
/// one, the chart broke by the difference at every start). Before the first entry the first one;
/// after the last, on the way to the level of `now` (time, value).
pub(super) fn level_in(log: &[(u64, f64)], time: u64, now: (u64, f64)) -> f64 {
    let at = log.partition_point(|entry| entry.0 <= time);
    if at == 0 {
        return log.first().map_or(now.1, |entry| entry.1);
    }
    let from = log[at - 1];
    let to = log.get(at).copied().unwrap_or(now);
    if time >= to.0 || to.0 <= from.0 {
        return to.1;
    }
    from.1 + (to.1 - from.1) * ((time - from.0) as f64 / (to.0 - from.0) as f64)
}

/// The level of the first look after a start: the middle one of a few quick samples (a single
/// one is up to half a dollar off, and the whole chart would take that over).
pub(super) fn middle(mut samples: Vec<f64>) -> Option<f64> {
    samples.sort_by(f64::total_cmp);
    samples.get(samples.len() / 2).copied()
}

pub(super) const FIRST_SAMPLES: usize = 5;
pub(super) const FIRST_SAMPLE_EVERY: std::time::Duration = std::time::Duration::from_millis(350);

/// Bars asked for in the first moments wait this long for the live level at most.
const LEVEL_WAIT: std::time::Duration = std::time::Duration::from_secs(6);
/// Bars were shown before a live level was known: it is then eased in, not jumped to.
static SHOWN_UNSETTLED: [AtomicBool; 2] = [AtomicBool::new(false), AtomicBool::new(false)];

/// Whether the first live level of a market (0 gold, 1 US100) may be taken at once: not when
/// charts already show bars on the old one.
pub(super) fn may_jump(us: bool) -> bool {
    !SHOWN_UNSETTLED[usize::from(us)].swap(false, Ordering::Relaxed)
}

/// Waits for the live level before bars since the last run are put on it.
async fn settle_level(ticker: &Ticker) {
    static SINCE: [OnceLock<std::time::Instant>; 2] = [OnceLock::new(), OnceLock::new()];
    let us = US::is_convert(ticker);
    let settled = || {
        if us {
            US::is_calibrated()
        } else {
            CALIBRATED.load(Ordering::Relaxed)
        }
    };
    if us {
        US::start();
    }
    let since = SINCE[usize::from(us)].get_or_init(std::time::Instant::now);
    while !settled() && !cfd_closed(crate::clock::now_ms()) {
        if since.elapsed() >= LEVEL_WAIT {
            SHOWN_UNSETTLED[usize::from(us)].store(true, Ordering::Relaxed);
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

/// The offset a CFD price of `time` carries: the one recorded for that time, today's for the
/// newest minutes.
pub fn offset_at(time_ms: u64) -> f64 {
    let now = offset();
    offset_log().read().map_or(now, |log| {
        level_in(&log, time_ms, (crate::clock::now_ms(), now))
    })
}

fn save_offset(value: f64) {
    if let Some(file) = offset_file() {
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(file, format!("{value:.3}"));
    }
}

fn set_offset(value: f64) {
    OFFSET_BITS.store(value.to_bits(), Ordering::Relaxed);
    CALIBRATED.store(true, Ordering::Relaxed);
    record_offset(crate::clock::now_ms(), value);
}

/// While the CFD is closed: the offset of the last minutes before the close, from Dukascopy's
/// spot bid against Binance minute by minute (the median of the last ten minutes, the very last
/// one left out). A bank's closing snapshot is no good for this: Swissquote's final quote of
/// 20 Nov 2026 sat $4-6 under every broker's close (ISF 3537.90, IUX 3539.70, Swissquote
/// 3533.96 against Binance 3547.05), while the minutes before it agree within cents.
/// Returns (offset, the close's time).
/// While the CFD is closed and the offset not yet set from its close, set it now (the bars
/// asked for next are shifted by it).
async fn calibrate_if_closed() {
    let now_ms = crate::clock::now_ms();
    if CALIBRATED.load(Ordering::Relaxed) || !weekend_closed(now_ms) {
        return;
    }
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) VAYNEX")
        .build()
        .unwrap_or_default();
    if let Some((gap, _)) = closed_offset(&client, now_ms).await
        && !CALIBRATED.load(Ordering::Relaxed)
    {
        log::info!("XAUUSD CFD: closed, offset {gap:+.2} from the minutes before the close");
        set_offset(gap);
        save_offset(gap);
    }
}

async fn closed_offset(client: &reqwest::Client, now_ms: u64) -> Option<(f64, u64)> {
    let mut open_minute = now_ms - now_ms % MINUTE_MS;
    let mut steps = 0;
    while weekend_closed(open_minute) && steps < 4 * 24 * 60 {
        open_minute -= MINUTE_MS;
        steps += 1;
    }
    let close = open_minute + MINUTE_MS;
    let (from, to) = (close - 11 * MINUTE_MS, close - MINUTE_MS);
    let spot = super::dukascopy::klines_in(Timeframe::M1, from, to, crate::TradingDay::Utc)
        .await
        .ok()?;
    let url = format!(
        "https://fapi.binance.com/fapi/v1/klines?symbol={SOURCE}&interval=1m&startTime={from}&endTime={}&limit=20",
        close - 1
    );
    let rows: Vec<Vec<serde_json::Value>> = client.get(url).send().await.ok()?.json().await.ok()?;
    let last_binance = rows
        .iter()
        .find(|r| r.first().and_then(serde_json::Value::as_u64) == Some(close - MINUTE_MS))
        .and_then(|r| r.get(4)?.as_str()?.parse::<f64>().ok());
    let mut gaps: Vec<f64> = rows
        .iter()
        .filter_map(|r| {
            let time = r.first()?.as_u64()?;
            if time >= to {
                return None;
            }
            let binance = r.get(4)?.as_str()?.parse::<f64>().ok()?;
            let k = spot.iter().find(|k| k.time.as_u64() == time)?;
            Some(k.close.to_f64() - binance)
        })
        .filter(|gap| (gap - DEFAULT_OFFSET).abs() < 25.0)
        .collect();
    if gaps.len() < 3 {
        return None;
    }
    gaps.sort_by(f64::total_cmp);
    let gap = gaps[gaps.len() / 2];
    // the CFD's close: the last open minute's Binance close on that level (the chart's last bar)
    if let (Some(last), Ok(mut stored)) = (last_binance, CLOSE_PRICE.lock()) {
        *stored = Some((close, last + gap));
    }
    Some((gap, close))
}

/// Whether the offset comes from the live reference (else the built-in mean).
/// Whether a display symbol is the VAYNEX Convert CFD ("XAUUSD CFD" / its ticker).
pub fn is_convert_symbol(symbol: &str) -> bool {
    symbol == SYMBOL || symbol.eq_ignore_ascii_case("XAUUSD CFD") || US::is_convert_symbol(symbol)
}

/// From this time on every bar of the CFD is Binance's (shifted by the offset); earlier ones
/// may be Dukascopy's spot bid, which is not shifted.
pub fn binance_bars_from() -> u64 {
    LISTED_BY_MS
}

pub fn is_live() -> bool {
    CALIBRATED.load(Ordering::Relaxed)
}

/// (reference bid, Binance mid, reference quote timestamp) from the two replies.
fn sample(
    reference: &serde_json::Value,
    book: &serde_json::Value,
    now_ms: u64,
) -> Option<(f64, f64, u64)> {
    let (quote, reference_ms) = reference.as_array()?.iter().find_map(|platform| {
        let ts = platform.get("ts")?.as_u64()?;
        // a stale quote (market closed) is no reference
        if now_ms.saturating_sub(ts) > 5 * 60_000 {
            return None;
        }
        platform
            .get("spreadProfilePrices")?
            .as_array()?
            .iter()
            .find(|p| p.get("spreadProfile").and_then(|v| v.as_str()) == Some("prime"))
            .and_then(|p| Some((p.get("bid")?.as_f64()?, ts)))
    })?;
    let mid = book_mid(book)?;
    (quote > 0.0 && mid > 0.0).then_some((quote, mid, reference_ms))
}

fn book_mid(book: &serde_json::Value) -> Option<f64> {
    let num = |key: &str| book.get(key)?.as_str()?.parse::<f64>().ok();
    let bid = num("bidPrice")?;
    let ask = num("askPrice")?;
    let mid = (bid + ask) * 0.5;
    (bid > 0.0 && ask >= bid && mid.is_finite()).then_some(mid)
}

fn option_index_pair(
    book: &serde_json::Value,
    index: &serde_json::Value,
    mid: f64,
    now_ms: u64,
) -> Option<OptionIndexPair> {
    let book_ms = book.get("time")?.as_u64()?;
    let index_ms = index.get("time")?.as_u64()?;
    if book_ms.abs_diff(index_ms) > INDEX_PAIR_MAX_SKEW_MS
        || now_ms.abs_diff(book_ms) > INDEX_PAIR_MAX_SKEW_MS
        || now_ms.abs_diff(index_ms) > INDEX_PAIR_MAX_SKEW_MS
    {
        return None;
    }
    let index_price: f64 = index.get("indexPrice")?.as_str()?.parse().ok()?;
    (mid.is_finite() && mid > 0.0 && index_price.is_finite() && index_price > 0.0).then_some(
        OptionIndexPair {
            perp_mid: mid,
            index_price,
            premium: mid - index_price,
            time_ms: book_ms.min(index_ms),
        },
    )
}

/// Keeps the offset on the live CFD level: every 20 seconds, Swissquote's gold bid against
/// Binance's mid, smoothed. Brokers' XAUUSD bids sit within a few tenths of each other, the
/// gap to Binance is what drifts (the perpetual's premium).
pub fn start() {
    start_reference();
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        let _ = std::thread::Builder::new()
            .name("vaynex-convert".into())
            .spawn(|| {
                let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build()
                else {
                    return;
                };
                let client = reqwest::Client::builder()
                    .timeout(std::time::Duration::from_secs(10))
                    .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) VAYNEX")
                    .build()
                    .unwrap_or_default();
                let mut closed_for: Option<u64> = None;
                let mut next_close_attempt = std::time::Instant::now();
                let mut last_saved: Option<std::time::Instant> = None;
                // the first good live sample after the start or a close is taken as it is (kept
                // until one arrives: a stale Monday quote must not hand the reopen to easing)
                // but the app opened again shortly after goes on from the level it had: one sample is
                // up to half a dollar off, and the forming bars would jump by that at each start
                let last_level = offset_log().read().ok().and_then(|log| Some(log.last()?.0));
                let mut take_direct = !is_recent_level(last_level, crate::clock::now_ms());
                loop {
                    let now_ms = crate::clock::now_ms();
                    // closed (weekend): the offset of the close, once per close
                    if weekend_closed(now_ms) {
                        LIVE_REFERENCE_MS.store(0, Ordering::Release);
                        let got = if closed_for.is_none()
                            && std::time::Instant::now() >= next_close_attempt
                        {
                            next_close_attempt = std::time::Instant::now() + CALIBRATE_EVERY * 10;
                            runtime.block_on(closed_offset(&client, now_ms))
                        } else {
                            None
                        };
                        if let Some((gap, ts)) = got
                            && closed_for != Some(ts)
                        {
                            log::info!("XAUUSD CFD: closed, offset {gap:+.2} from the close at {ts}");
                            set_offset(gap);
                            save_offset(gap);
                            closed_for = Some(ts);
                        }
                        take_direct = true;
                        std::thread::sleep(CALIBRATE_EVERY);
                        continue;
                    }
                    closed_for = None;
                    next_close_attempt = std::time::Instant::now();
                    if cfd_daily_break(now_ms) {
                        LIVE_REFERENCE_MS.store(0, Ordering::Release);
                        take_direct = true;
                        std::thread::sleep(CALIBRATE_EVERY);
                        continue;
                    }
                    let got = runtime.block_on(async {
                        let quote = async |url| {
                            client.get(url).send().await.ok()?.json::<serde_json::Value>().await.ok()
                        };
                        let (reference, book, index) = futures::join!(
                            quote(REFERENCE_URL), quote(BINANCE_BOOK_URL), quote(BINANCE_INDEX_URL)
                        );
                        let calibration = reference
                            .as_ref()
                            .zip(book.as_ref())
                            .and_then(|(reference, book)| {
                                let (bid, mid, reference_ms) = sample(reference, book, now_ms)?;
                                let verified_time = bookmap_calibration_time(book, reference_ms, now_ms)?;
                                Some((bid, mid, verified_time, book.get("time")?.as_u64()?))
                            });
                        let pair = book.as_ref().zip(index.as_ref()).and_then(|(book, index)| {
                            option_index_pair(book, index, book_mid(book)?, UnixMs::now().as_u64())
                        });
                        (calibration, pair)
                    });
                    let (calibration, pair) = got;
                    if let Some((bid, mid, reference_time, perpetual_time)) = calibration {
                        let gap = bid - mid;
                        // a gap far from every broker's is a bad print, not a recalibration
                        if (gap - DEFAULT_OFFSET).abs() < 15.0 {
                            let gap = if take_direct {
                                runtime.block_on(first_gap(&client, gap))
                            } else {
                                gap
                            };
                            take_direct &= may_jump(false) || (gap - offset()).abs() > 2.0;
                            // just reopened (Monday): the premium after a weekend is its own,
                            // take it at once instead of easing over from Friday's
                            let known = CALIBRATED.load(Ordering::Relaxed) || saved_offset().is_some();
                            let next = next_offset(known.then(offset), gap, take_direct);
                            if !CALIBRATED.load(Ordering::Relaxed) {
                                log::info!("XAUUSD CFD: live offset {next:+.2} (Swissquote bid {bid}, Binance mid {mid})");
                            }
                            set_offset(next);
                            LIVE_REFERENCE_MS.store(reference_time, Ordering::Release);
                            if let Ok(mut pair) = REFERENCE_PAIR.lock() {
                                *pair = Some(ReferencePair {
                                    cfd_bid: bid,
                                    perpetual_mid: mid,
                                    cfd_time_ms: reference_time,
                                    perpetual_time_ms: perpetual_time,
                                    applied_gap: next,
                                });
                            }
                            take_direct = false;
                            if last_saved
                                .is_none_or(|at| at.elapsed() >= std::time::Duration::from_secs(60))
                            {
                                save_offset(next);
                                last_saved = Some(std::time::Instant::now());
                            }
                        }
                    }
                    if let Some(pair) = pair
                        && let Ok(mut last) = OPTION_INDEX_PAIR.lock()
                        && last.is_none_or(|last| pair.time_ms >= last.time_ms)
                    {
                        let pair = pair.after(*last);
                        *last = Some(pair);
                        log::debug!(
                            "XAU option projection: time={} perp_mid={} index={} cfd_offset={}",
                            pair.time_ms, pair.perp_mid, pair.index_price, offset()
                        );
                    }
                    std::thread::sleep(CALIBRATE_EVERY);
                }
            });
    });
}

/// The middle of a few quick samples, `gap` being the first.
async fn first_gap(client: &reqwest::Client, gap: f64) -> f64 {
    let mut gaps = vec![gap];
    for _ in 1..FIRST_SAMPLES {
        tokio::time::sleep(FIRST_SAMPLE_EVERY).await;
        let quote = async |url| {
            client
                .get(url)
                .timeout(std::time::Duration::from_secs(1))
                .send()
                .await
                .ok()?
                .json::<serde_json::Value>()
                .await
                .ok()
        };
        let (reference, book) = futures::join!(quote(REFERENCE_URL), quote(BINANCE_BOOK_URL));
        if let Some((bid, mid, _)) = reference
            .as_ref()
            .zip(book.as_ref())
            .and_then(|(reference, book)| sample(reference, book, crate::clock::now_ms()))
        {
            gaps.push(bid - mid);
        }
    }
    middle(gaps).unwrap_or(gap)
}

/// Whether the offset last noted at `last` still holds at `now` (it moves about 0.1 USD in this
/// time).
pub(super) fn is_recent_level(last: Option<u64>, now: u64) -> bool {
    last.is_some_and(|last| now.saturating_sub(last) <= 15 * 60_000)
}

/// The CFD offset after a live sample `gap`: taken as it is on the first sample after the
/// start or a close (or with nothing known before), else eased in from `previous`.
fn next_offset(previous: Option<f64>, gap: f64, take_direct: bool) -> f64 {
    match previous {
        Some(previous) if !take_direct => previous + (gap - previous) * SMOOTHING,
        _ => gap,
    }
}

/// An intraday candle is closed only if none of its hours can trade. Calendar
/// bars have their own weekday convention; weekly and monthly bars span sessions.
pub fn cfd_bar_closed(start: u64, timeframe: Timeframe) -> bool {
    match timeframe {
        Timeframe::W1 | Timeframe::MN1 => false,
        timeframe if timeframe <= Timeframe::H1 => cfd_closed(start),
        timeframe if cfd_uses_session_hours(timeframe) => {
            cfd_open_hours(start, timeframe).next().is_none()
        }
        _ => weekend_closed(start),
    }
}

pub fn cfd_uses_session_hours(timeframe: Timeframe) -> bool {
    matches!(timeframe, Timeframe::H2 | Timeframe::H4 | Timeframe::H12)
}

fn cfd_open_hours(start: u64, timeframe: Timeframe) -> impl Iterator<Item = u64> {
    let hour = Timeframe::H1.to_milliseconds();
    (start..start.saturating_add(timeframe.to_milliseconds()))
        .step_by(hour as usize)
        .filter(|&time| !cfd_closed(time))
}

/// First tradable hour in a bucket containing both open and closed hours.
pub fn cfd_partial_bar_first_open(start: u64, timeframe: Timeframe) -> Option<u64> {
    if !cfd_uses_session_hours(timeframe) {
        return None;
    }
    let mut open = cfd_open_hours(start, timeframe);
    let first = open.next()?;
    let hours = timeframe.to_milliseconds() / Timeframe::H1.to_milliseconds();
    (1 + open.count() < hours as usize).then_some(first)
}

/// Rebuild using exactly the tradable hourly candles through the current hour.
pub fn cfd_bar_from_hours(
    start: u64,
    timeframe: Timeframe,
    hours: &[Kline],
    now: u64,
) -> Option<Kline> {
    if !cfd_uses_session_hours(timeframe) {
        return None;
    }
    let mut index = hours.partition_point(|k| k.time.as_u64() < start);
    let mut output = None;
    for time in cfd_open_hours(start, timeframe).take_while(|&time| time <= now) {
        index += hours
            .get(index..)?
            .partition_point(|k| k.time.as_u64() < time);
        let bar = *hours.get(index).filter(|k| k.time.as_u64() == time)?;
        output = Some(output.map_or(bar, |current: Kline| current.merged_with(&bar)));
        index += 1;
    }
    output.map(|bar| Kline {
        time: UnixMs::new(start),
        ..bar
    })
}

pub fn cfd_partial_bar_from_hours(
    start: u64,
    timeframe: Timeframe,
    hours: &[Kline],
    now: u64,
) -> Option<Kline> {
    cfd_partial_bar_first_open(start, timeframe)?;
    cfd_bar_from_hours(start, timeframe, hours, now)
}

/// The 17:00-18:00 New York roll hour, also used by the broker-day ADR calculation.
pub fn cfd_daily_break(utc_ms: u64) -> bool {
    ny_day_and_hour(utc_ms).1 == 17
}

pub fn cfd_closed(utc_ms: u64) -> bool {
    let (day, hour) = ny_day_and_hour(utc_ms);
    hour == 17 || is_weekend_close(day, hour)
}

/// The longer weekend close uses a separate offset and closing-price snapshot.
fn weekend_closed(utc_ms: u64) -> bool {
    let (day, hour) = ny_day_and_hour(utc_ms);
    is_weekend_close(day, hour)
}

fn ny_day_and_hour(utc_ms: u64) -> (u64, u64) {
    const HOUR: u64 = 3_600_000;
    const DAY: u64 = 24 * HOUR;
    let lead = crate::TradingDay::NewYorkClose.lead_ms(utc_ms);
    let ny = utc_ms.saturating_sub(7 * HOUR - lead);
    // 1970-01-01 was a Thursday: day 0 -> Thursday, 1 -> Friday, 2 -> Saturday, 3 -> Sunday.
    ((ny / DAY) % 7, (ny % DAY) / HOUR)
}

fn is_weekend_close(day: u64, hour: u64) -> bool {
    match day {
        1 => hour >= 17,
        2 => true,
        3 => hour < 18,
        _ => false,
    }
}

pub fn ticker() -> Ticker {
    Ticker::new_with_display(SYMBOL, Exchange::BinanceLinear, Some(DISPLAY))
}

pub fn source_ticker() -> Ticker {
    Ticker::new(SOURCE, Exchange::BinanceLinear)
}

/// Any VAYNEX Convert CFD (XAUUSD CFD or US100 CFD).
pub fn is_convert(ticker: &Ticker) -> bool {
    *ticker == self::ticker() || US::is_convert(ticker)
}

/// The gold CFD only (gold-specific parts: offset, Swissquote reference, options, OI).
pub fn is_gold(ticker: &Ticker) -> bool {
    *ticker == self::ticker()
}

/// Binance XAUUSDT, the gold CFD's source.
pub fn is_gold_source(ticker: &Ticker) -> bool {
    *ticker == source_ticker()
}

/// Whether a CFD's level comes from a live reference sample now (gold: Swissquote,
/// US100: Hyperliquid's index oracle).
pub fn reference_live_for(ticker: &Ticker, time: UnixMs) -> bool {
    if US::is_convert(ticker) {
        US::live_at(time.as_u64())
    } else {
        bookmap_reference_live_at(time)
    }
}

/// A Binance perpetual whose trades feed a converted chart.
pub fn is_source(ticker: &Ticker) -> bool {
    *ticker == source_ticker() || US::is_source(ticker)
}

fn to_source(info: TickerInfo) -> TickerInfo {
    TickerInfo {
        ticker: if US::is_convert(&info.ticker) {
            // the ratio calibration runs only once a US100 chart asks for its source
            US::start();
            US::source_ticker()
        } else {
            source_ticker()
        },
        ..info
    }
}

fn to_convert(info: TickerInfo) -> TickerInfo {
    TickerInfo {
        ticker: if US::is_source(&info.ticker) {
            US::ticker()
        } else {
            ticker()
        },
        ..info
    }
}

/// The first time bars of this CFD are the Binance source's (earlier ones: Dukascopy's).
pub fn bars_from(ticker: &Ticker) -> u64 {
    if US::is_convert(ticker) {
        US::LISTED_MS
    } else {
        LISTED_BY_MS
    }
}

type Held = std::collections::HashMap<(bool, Timeframe), std::collections::BTreeMap<u64, HeldBar>>;
static HELD: std::sync::Mutex<Option<Held>> = std::sync::Mutex::new(None);

/// A source kline on the CFD's level of its own time. A bar seen while it formed keeps each
/// price on the level of when it traded (`HeldBar`), also when it is read again later.
fn level_kline(info: &TickerInfo, k: Kline, timeframe: Timeframe) -> Kline {
    /// Bars remembered per time frame.
    const KEEP: usize = 300;

    let us = US::is_convert(&info.ticker);
    let settled = if us {
        US::is_calibrated()
    } else {
        CALIBRATED.load(Ordering::Relaxed)
    };
    let start = k.time.as_u64();
    let end = bar_level_time(start, timeframe);
    let ended = end < crate::clock::now_ms();
    let times = price_level_times(start, timeframe);
    let leveled = if us {
        US::scale_kline(k, times, info)
    } else {
        let [open, middle, close] = times.map(|time| offset_units_at(info, time));
        around_body(Kline {
            open: shift(k.open, open),
            high: shift(k.high, middle),
            low: shift(k.low, middle),
            close: shift(k.close, close),
            ..k
        })
    };
    let out = match HELD.lock() {
        Ok(mut held) => {
            let bars = held
                .get_or_insert_with(Held::default)
                .entry((us, timeframe))
                .or_default();
            match bars.get_mut(&start) {
                Some(bar) => {
                    // seen before the first live level: the whole bar takes the right one
                    if settled && !bar.settled && !ended {
                        *bar = HeldBar::new(k, leveled, true);
                    }
                    bar.update(k, leveled, ended)
                }
                None => {
                    if !ended {
                        bars.insert(start, HeldBar::new(k, leveled, settled));
                        while bars.len() > KEEP {
                            bars.pop_first();
                        }
                    }
                    leveled
                }
            }
        }
        Err(_) => leveled,
    };
    if us { out } else { cap_wicks(out, timeframe) }
}

/// When a bar's open, its high and low, and its close take their level (the forming bar's close:
/// now). The level moves on without a step, so a close and the open after it stay together.
pub fn price_level_times(start_ms: u64, timeframe: Timeframe) -> [u64; 3] {
    let end = bar_level_time(start_ms, timeframe)
        .min(crate::clock::now_ms())
        .max(start_ms);
    [start_ms, start_ms + (end - start_ms) / 2, end]
}

/// The high and low reach around the open and close, which were put on other levels.
pub fn around_body(mut k: Kline) -> Kline {
    k.high = k.high.max(k.open).max(k.close);
    k.low = k.low.min(k.open).min(k.close);
    k
}

/// The source market's own bar behind a CFD bar that was seen forming, if it is still known and
/// `shown` is that bar.
pub fn source_bar(info: &TickerInfo, timeframe: Timeframe, shown: &Kline) -> Option<Kline> {
    let held = HELD.lock().ok()?;
    let bar = held
        .as_ref()?
        .get(&(US::is_convert(&info.ticker), timeframe))?
        .get(&shown.time.as_u64())?;
    (bar.shown.open == shown.open && bar.shown.close == shown.close).then_some(bar.source)
}

#[cfg(test)]
fn on_every_price(mut k: Kline, map: impl Fn(crate::Price) -> crate::Price) -> Kline {
    k.open = map(k.open);
    k.high = map(k.high);
    k.low = map(k.low);
    k.close = map(k.close);
    k
}

/// A bar that was seen forming. The CFD's level is measured again every 20 s: moving the whole
/// bar with it would move an open, high and low that have already traded (and what is computed
/// from them), and take them off the footprint, whose trades keep the level of their time.
struct HeldBar {
    source: Kline,
    /// The same bar as shown.
    shown: Kline,
    /// How far the level was from the source at the last update.
    level: i64,
    /// Whether a live level was known when it was put on one.
    settled: bool,
}

impl HeldBar {
    fn new(source: Kline, leveled: Kline, settled: bool) -> Self {
        Self {
            settled,
            source,
            shown: leveled,
            level: leveled.close.units - source.close.units,
        }
    }

    /// The bar as shown after an update; `leveled` is the whole bar on the latest level.
    fn update(&mut self, source: Kline, leveled: Kline, ended: bool) -> Kline {
        let level = leveled.close.units - source.close.units;
        // the level was replaced, not eased (the first sample after the start or a weekend):
        // what was shown before was wrong
        let replaced = (level - self.level).abs() > source.close.units.abs() / 5_000;
        if !ended && replaced {
            *self = Self::new(source, leveled, self.settled);
            return leveled;
        }
        // an older copy of the bar: shown on what is known, not kept
        let older = source.high < self.source.high || source.low > self.source.low;
        if older {
            return leveled;
        }
        let mut shown = Kline {
            open: self.shown.open,
            high: self.shown.high,
            low: self.shown.low,
            close: if ended && source.close == self.source.close {
                self.shown.close
            } else {
                leveled.close
            },
            ..source
        };
        if source.high > self.source.high {
            shown.high = shown.high.max(shift(source.high, level));
        }
        if source.low < self.source.low {
            shown.low = shown.low.min(shift(source.low, level));
        }
        shown.high = shown.high.max(shown.close);
        shown.low = shown.low.min(shown.close);
        if level != self.level && std::env::var_os("VAYNEX_PROFILE_CHARTS").is_some() {
            let text = |k: &Kline| {
                [k.open, k.high, k.low, k.close].map(|p| (p.to_f64() * 100.0).round() / 100.0)
            };
            log::info!(
                "CFD bar {} on a new level: {:?} -> {:?} (moved whole: {:?})",
                source.time.as_u64(),
                text(&self.shown),
                text(&shown),
                text(&leveled)
            );
        }
        *self = Self {
            source,
            shown,
            level,
            settled: self.settled,
        };
        shown
    }
}

fn offset_units_for(info: &TickerInfo, offset: f64) -> i64 {
    // whole ticks, so shifted prices stay on the tick grid
    let tick = f64::from(info.min_ticksize.as_f32()).max(1e-9);
    let ticks = (offset / tick).round();
    crate::Price::from_f64(ticks * tick).units
}

fn offset_units(info: &TickerInfo) -> i64 {
    offset_units_for(info, offset())
}

/// The tick-rounded shift of a CFD price at `time_ms` (see `offset_at`).
pub fn offset_units_at(info: &TickerInfo, time_ms: u64) -> i64 {
    offset_units_for(info, offset_at(time_ms))
}

/// When a bar's level is taken: its last millisecond (the forming bar: now). A bar's close then
/// meets the trades that made it, on every time frame.
pub fn bar_level_time(start_ms: u64, timeframe: Timeframe) -> u64 {
    start_ms.saturating_add(timeframe.to_milliseconds().max(1) - 1)
}

impl OptionIndexPair {
    /// Eases the premium from the sample before, if that one is recent.
    fn after(mut self, last: Option<Self>) -> Self {
        if let Some(last) = last
            && self.time_ms.saturating_sub(last.time_ms) <= 5 * INDEX_PAIR_MAX_AGE_MS
        {
            self.premium = last.premium + (self.premium - last.premium) * SMOOTHING;
        }
        self
    }

    fn chart_offset(self, now_ms: u64, cfd_offset: f64) -> Option<f64> {
        (now_ms.saturating_sub(self.time_ms) <= INDEX_PAIR_MAX_AGE_MS
            && !cfd_closed(now_ms)
            && !cfd_closed(self.time_ms))
        .then_some(cfd_offset + self.premium)
    }
}

/// Project a Binance option strike onto the native Perp or the converted CFD chart.
/// Returns the tick-rounded price shift and the index quote used to compute it.
pub fn option_strike_projection(info: &TickerInfo) -> Option<(f64, f64)> {
    let cfd_offset = if is_gold(&info.ticker) && is_live() {
        price_offset(info)
    } else if is_source(&info.ticker) {
        0.0
    } else {
        return None;
    };
    let pair = (*OPTION_INDEX_PAIR.lock().ok()?)?;
    let price_shift = pair.chart_offset(UnixMs::now().as_u64(), cfd_offset)?;
    Some((
        crate::Price::from_units(offset_units_for(info, price_shift)).to_f64(),
        pair.index_price,
    ))
}

/// The same tick-rounded offset used to draw prices on the converted chart.
pub fn price_offset(info: &TickerInfo) -> f64 {
    crate::Price::from_units(offset_units(info)).to_f64()
}

fn shift(price: crate::Price, by: i64) -> crate::Price {
    crate::Price {
        units: price.units + by,
    }
}

// ---- the spot reference: Binance-only spikes off the CFD ------------------------------------

/// How often Swissquote's gold bid is sampled for the minute ranges.
const REFERENCE_EVERY: std::time::Duration = std::time::Duration::from_secs(2);
/// How long the minute ranges are kept (on disk, so a restart keeps the wicks capped).
const REFERENCE_KEEP_MS: u64 = 14 * 86_400_000;
const MINUTE_MS: u64 = 60_000;

/// Each minute's lowest and highest Swissquote gold bid, sampled every 2 s: what the spot really
/// traded. A Binance perpetual's liquidation wick (XAUUSDT at 3555.69 at 14:41 UTC on
/// 20 Nov 2026, ten times the usual volume) never happens on the spot, so it must not reach the
/// CFD's candles.
fn reference() -> &'static std::sync::Mutex<std::collections::BTreeMap<u64, (f32, f32)>> {
    static RANGES: OnceLock<std::sync::Mutex<std::collections::BTreeMap<u64, (f32, f32)>>> =
        OnceLock::new();
    RANGES.get_or_init(|| std::sync::Mutex::new(load_reference()))
}

/// Middle of the sampled Swissquote bid range in the completed minute immediately before
/// a quote. An exact minute key keeps gaps and market closures from inheriting a stale bid.
pub fn reference_before(quote_ms: u64) -> Option<f64> {
    let minute = (quote_ms - quote_ms % MINUTE_MS).checked_sub(MINUTE_MS)?;
    let ranges = reference().lock().ok()?;
    let &(low, high) = ranges.get(&minute)?;
    Some((f64::from(low) + f64::from(high)) / 2.0)
}

fn reference_file() -> Option<std::path::PathBuf> {
    Some(
        super::data_dir()?
            .join("market_data")
            .join("xauusd_cfd_reference.bin"),
    )
}

fn load_reference() -> std::collections::BTreeMap<u64, (f32, f32)> {
    let mut out = std::collections::BTreeMap::new();
    let Some(bytes) = reference_file().and_then(|f| std::fs::read(f).ok()) else {
        return out;
    };
    for chunk in bytes.chunks_exact(16) {
        let minute = u64::from_le_bytes(chunk[0..8].try_into().unwrap_or_default());
        let lo = f32::from_le_bytes(chunk[8..12].try_into().unwrap_or_default());
        let hi = f32::from_le_bytes(chunk[12..16].try_into().unwrap_or_default());
        if lo > 0.0 && hi >= lo {
            out.insert(minute, (lo, hi));
        }
    }
    out
}

fn save_reference() {
    let Some(file) = reference_file() else {
        return;
    };
    let bytes: Vec<u8> = match reference().lock() {
        Ok(ranges) => ranges
            .iter()
            .flat_map(|(m, (lo, hi))| {
                let mut b = m.to_le_bytes().to_vec();
                b.extend_from_slice(&lo.to_le_bytes());
                b.extend_from_slice(&hi.to_le_bytes());
                b
            })
            .collect(),
        Err(_) => return,
    };
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = file.with_extension("tmp");
    if std::fs::write(&tmp, bytes).is_ok() {
        let _ = std::fs::rename(tmp, file);
    }
}

fn record_bid(now_ms: u64, bid: f64) {
    let minute = now_ms - now_ms % MINUTE_MS;
    if let Ok(mut ranges) = reference().lock() {
        let bid = bid as f32;
        let entry = ranges.entry(minute).or_insert((bid, bid));
        entry.0 = entry.0.min(bid);
        entry.1 = entry.1.max(bid);
        let keep_from = minute.saturating_sub(REFERENCE_KEEP_MS);
        while ranges
            .first_key_value()
            .is_some_and(|(m, _)| *m < keep_from)
        {
            ranges.pop_first();
        }
    }
}

/// (close time, the CFD's closing price), set by the closed-market calibration.
static CLOSE_PRICE: std::sync::Mutex<Option<(u64, f64)>> = std::sync::Mutex::new(None);

/// The CFD's price while it is closed (the weekend): its close, the same as the chart's last
/// bar. None while it trades (the live price comes from the feed then).
pub fn closed_price() -> Option<f64> {
    let now = crate::clock::now_ms();
    if !weekend_closed(now) {
        return None;
    }
    CLOSE_PRICE
        .lock()
        .ok()
        .and_then(|c| *c)
        .filter(|(at, _)| *at <= now && now - at < 4 * 86_400_000)
        .map(|(_, p)| p)
}

/// Swissquote's bid in a quote reply, when it is fresh.
fn reference_bid(reply: &serde_json::Value, now_ms: u64) -> Option<f64> {
    reply.as_array()?.iter().find_map(|platform| {
        let ts = platform.get("ts")?.as_u64()?;
        if now_ms.saturating_sub(ts) > 60_000 {
            return None;
        }
        platform
            .get("spreadProfilePrices")?
            .as_array()?
            .iter()
            .find(|p| p.get("spreadProfile").and_then(|v| v.as_str()) == Some("prime"))
            .and_then(|p| p.get("bid")?.as_f64())
    })
}

/// The spot's range over `[from, to)`, only when every minute of it (up to now) was sampled: a
/// minute without samples could hold a real move, so nothing is capped then.
fn spot_range(from: u64, to: u64) -> Option<(f64, f64)> {
    let now = crate::clock::now_ms();
    let to = to.min(now - now % MINUTE_MS + MINUTE_MS);
    if to <= from {
        return None;
    }
    let ranges = reference().lock().ok()?;
    let mut lo = f64::MAX;
    let mut hi = f64::MIN;
    let mut minute = from - from % MINUTE_MS;
    while minute < to {
        let (l, h) = ranges.get(&minute)?;
        lo = lo.min(f64::from(*l));
        hi = hi.max(f64::from(*h));
        minute += MINUTE_MS;
    }
    Some((lo, hi))
}

/// Cuts a candle's wick back to where the spot traded (with room for the samples between the
/// 2 s polls): the part beyond is a Binance-only spike. The body stays as it is.
fn cap_wicks(mut k: Kline, timeframe: Timeframe) -> Kline {
    let start = k.time.as_u64();
    let end = timeframe.next_bucket_start(start).max(start + MINUTE_MS);
    let Some((lo, hi)) = spot_range(start, end) else {
        return k;
    };
    let room = 2.0 + 0.25 * (hi - lo);
    let (open, close) = (k.open.to_f64(), k.close.to_f64());
    let floor = (lo - room).min(open).min(close);
    let cap = (hi + room).max(open).max(close);
    if k.low.to_f64() < floor {
        k.low = crate::Price::from_f64(floor);
    }
    if k.high.to_f64() > cap {
        k.high = crate::Price::from_f64(cap);
    }
    k
}

/// Samples the spot every 2 s for the minute ranges, and saves them once a minute.
pub fn start_reference() {
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        let _ = std::thread::Builder::new()
            .name("vaynex-cfd-reference".into())
            .spawn(|| {
                let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    return;
                };
                let client = reqwest::Client::builder()
                    .timeout(std::time::Duration::from_secs(5))
                    .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) VAYNEX")
                    .build()
                    .unwrap_or_default();
                let mut last_save = std::time::Instant::now();
                loop {
                    let reply: Option<serde_json::Value> = runtime.block_on(async {
                        client
                            .get(REFERENCE_URL)
                            .send()
                            .await
                            .ok()?
                            .json()
                            .await
                            .ok()
                    });
                    let now_ms = crate::clock::now_ms();
                    if let Some(bid) = reply.as_ref().and_then(|r| reference_bid(r, now_ms)) {
                        record_bid(now_ms, bid);
                    }
                    if last_save.elapsed() >= std::time::Duration::from_secs(60) {
                        save_reference();
                        last_save = std::time::Instant::now();
                    }
                    std::thread::sleep(REFERENCE_EVERY);
                }
            });
    });
}

/// A chart's ticker info -> the market its trades come from (itself unless converted).
pub fn source_of(info: TickerInfo) -> TickerInfo {
    if is_convert(&info.ticker) {
        to_source(info)
    } else {
        info
    }
}

/// Source trades -> the converted symbol's (each shifted by the offset of its time, none while
/// closed).
pub fn shift_trades(info: &TickerInfo, trades: impl Iterator<Item = Trade>) -> Vec<Trade> {
    if US::is_convert(&info.ticker) {
        return US::scale_trades(info, trades);
    }
    let log = offset_log().read().ok();
    let now = offset();
    let now_ms = crate::clock::now_ms();
    let mut last: Option<(u64, i64)> = None;
    trades
        .filter(|t| !cfd_closed(t.time.as_u64()))
        .map(|t| {
            // trades come by the million: the shift is looked up once a minute
            let minute = t.time.as_u64() / 60_000;
            let by = match last {
                Some((at, by)) if at == minute => by,
                _ => {
                    let value = log
                        .as_ref()
                        .map_or(now, |log| level_in(log, t.time.as_u64(), (now_ms, now)));
                    let by = offset_units_for(info, value);
                    last = Some((minute, by));
                    by
                }
            };
            shift_trade(t, by)
        })
        .collect()
}

fn shift_trade(mut t: Trade, by: i64) -> Trade {
    t.price = shift(t.price, by);
    t
}

/// A book with every price moved `by` units (noted in `Depth::shift`).
pub fn shift_depth(depth: &crate::depth::Depth, by: i64) -> crate::depth::Depth {
    crate::depth::Depth {
        bids: depth
            .bids
            .iter()
            .map(|(p, q)| (shift(*p, by), *q))
            .collect(),
        asks: depth
            .asks
            .iter()
            .map(|(p, q)| (shift(*p, by), *q))
            .collect(),
        complete: depth
            .complete
            .iter()
            .map(|&(low, high)| (shift(low, by), shift(high, by)))
            .collect(),
        shift: depth.shift.saturating_add(by),
        ratio: depth.ratio,
    }
}

fn with_info(kind: StreamKind, info: TickerInfo) -> StreamKind {
    match kind {
        StreamKind::Kline { timeframe, .. } => StreamKind::Kline {
            ticker_info: info,
            timeframe,
        },
        StreamKind::Depth {
            depth_aggr,
            push_freq,
            ..
        } => StreamKind::Depth {
            ticker_info: info,
            depth_aggr,
            push_freq,
        },
        StreamKind::Trades { .. } => StreamKind::Trades { ticker_info: info },
    }
}

/// Binance events for the source -> events for the converted symbol (and for the source too
/// when it was asked for itself).
fn map_events(
    inner: BoxStream<'static, Event>,
    want_source: bool,
    session_timeframes: Vec<Timeframe>,
) -> BoxStream<'static, Event> {
    let mut session_hours = Vec::<Kline>::new();
    let mut live_buckets = HashMap::<Timeframe, (u64, bool)>::new();
    let remap_scope = move |scope: &Arc<[StreamKind]>| -> Arc<[StreamKind]> {
        let mut out = Vec::new();
        for kind in scope.iter() {
            let info = kind.ticker_info();
            if is_source(&info.ticker) {
                out.push(with_info(*kind, to_convert(info)));
                if want_source {
                    out.push(*kind);
                }
            } else {
                out.push(*kind);
            }
        }
        out.into()
    };
    inner
        .flat_map(move |event| {
            let mut out = Vec::new();
            match event {
                Event::Connected(scope) => out.push(Event::Connected(remap_scope(&scope))),
                Event::Disconnected(scope, why) => {
                    out.push(Event::Disconnected(remap_scope(&scope), why));
                }
                Event::KlineReceived(kind, k) if is_source(&kind.ticker_info().ticker) => {
                    let info = kind.ticker_info();
                    if let StreamKind::Kline { timeframe, .. } = kind {
                        let start = k.time.as_u64();
                        let cfd = to_convert(info);
                        if !cfd_bar_closed(start, timeframe)
                            && cfd_partial_bar_first_open(start, timeframe).is_none()
                        {
                            out.push(Event::KlineReceived(
                                with_info(kind, cfd),
                                level_kline(&cfd, k, timeframe),
                            ));
                        }
                        if timeframe == Timeframe::H1
                            && !cfd_closed(start)
                            && !session_timeframes.is_empty()
                        {
                            let hour = level_kline(&cfd, k, Timeframe::H1);
                            session_hours.retain(|bar| {
                                start.saturating_sub(bar.time.as_u64())
                                    <= Timeframe::H12.to_milliseconds()
                            });
                            match session_hours.binary_search_by_key(&k.time, |bar| bar.time) {
                                Ok(index) => session_hours[index] = hour,
                                Err(index) => session_hours.insert(index, hour),
                            }
                            for &tf in &session_timeframes {
                                let bucket = tf.bucket_start(start);
                                let state = live_buckets.entry(tf).or_insert_with(|| {
                                    (bucket, cfd_partial_bar_first_open(bucket, tf).is_some())
                                });
                                if state.0 != bucket {
                                    *state =
                                        (bucket, cfd_partial_bar_first_open(bucket, tf).is_some());
                                }
                                if state.1
                                    && let Some(bar) =
                                        cfd_bar_from_hours(bucket, tf, &session_hours, start)
                                {
                                    out.push(Event::KlineReceived(
                                        StreamKind::Kline {
                                            ticker_info: to_convert(info),
                                            timeframe: tf,
                                        },
                                        bar,
                                    ));
                                }
                            }
                        }
                    }
                    if want_source {
                        out.push(Event::KlineReceived(kind, k));
                    }
                }
                Event::TradesReceived(kind, time, trades)
                    if is_source(&kind.ticker_info().ticker) =>
                {
                    let info = kind.ticker_info();
                    let cfd = to_convert(info);
                    let shifted = if US::is_convert(&cfd.ticker) {
                        US::scale_trades_now(&cfd, trades.iter().copied()).into()
                    } else {
                        let by = offset_units(&info);
                        trades
                            .iter()
                            .filter(|t| !cfd_closed(t.time.as_u64()))
                            .map(|t| shift_trade(*t, by))
                            .collect()
                    };
                    out.push(Event::TradesReceived(
                        with_info(kind, to_convert(info)),
                        time,
                        shifted,
                    ));
                    if want_source {
                        out.push(Event::TradesReceived(kind, time, trades));
                    }
                }
                Event::DepthReceived(kind, time, depth)
                    if is_source(&kind.ticker_info().ticker) =>
                {
                    let info = kind.ticker_info();
                    let us = US::is_source(&info.ticker);
                    if (us && US::live_at(time.as_u64()))
                        || (!us && bookmap_reference_live_at(time))
                    {
                        let shifted = Arc::new(if us {
                            US::scale_depth(&depth, &to_convert(info))
                        } else {
                            shift_depth(&depth, offset_units(&info))
                        });
                        out.push(Event::DepthReceived(
                            with_info(kind, to_convert(info)),
                            time,
                            shifted,
                        ));
                    }
                    if want_source {
                        out.push(Event::DepthReceived(kind, time, depth));
                    }
                }
                other => out.push(other),
            }
            stream::iter(out)
        })
        .boxed()
}

/// Binance lists XAUUSDT only since December 2025. Before its first bar in `[from, to)` the
/// chart continues with Dukascopy's spot gold bid, which already sits on the CFD price level
/// (the live offset is calibrated against a spot bid too); from that bar on, every price is
/// Binance's. A failed download leaves the gap to be asked for again later.
fn earlier_history_end(source: &[Kline], end: UnixMs) -> UnixMs {
    source.first().map_or(end, |bar| bar.time.min(end))
}

pub async fn gold_archive_klines(
    timeframe: Timeframe,
    from: u64,
    until: u64,
) -> Result<Vec<Kline>, AdapterError> {
    // only before the listing: a later hole in Binance's bars is not refilled
    let until = until.min(LISTED_BY_MS);
    if until <= from {
        return Ok(Vec::new());
    }
    let mut bars =
        super::dukascopy::klines_in(timeframe, from, until, crate::TradingDay::Utc).await?;
    bars.retain(|k| !cfd_bar_closed(k.time.as_u64(), timeframe));
    Ok(bars)
}

/// A Binance market listed only recently (see `dukascopy::earlier_market`): before its first
/// bar in `[from, to)` the chart continues with the same market's bars from Dukascopy (on UTC
/// days, as Binance draws them). Their volume is the feed's own, not Binance's.
async fn listed_late_history(
    ticker: &Ticker,
    timeframe: Timeframe,
    from: u64,
    until: u64,
) -> Vec<Kline> {
    let Some((inst, listed, yahoo)) = super::dukascopy::earlier_market(ticker) else {
        return coin_earlier_history(ticker, timeframe, from, until).await;
    };
    let until = until.min(listed);
    if until <= from {
        return Vec::new();
    }
    // never hold Binance's own bars back for long: on a busy feed the download goes on by
    // itself (its files are kept) and the chart's next request for the gap finds them. Day,
    // week and month bars come from Yahoo (the whole history in one request), shorter ones
    // from Dukascopy's files.
    let mut fetch = match yahoo {
        Some(symbol) if matches!(timeframe, Timeframe::D1 | Timeframe::W1 | Timeframe::MN1) => {
            tokio::spawn(super::yahoo::klines(
                symbol, timeframe, from, until, inst.tick,
            ))
        }
        _ => tokio::spawn(super::dukascopy::klines_of(
            inst,
            timeframe,
            from,
            until,
            crate::TradingDay::Utc,
        )),
    };
    match tokio::time::timeout(std::time::Duration::from_secs(10), &mut fetch).await {
        Ok(Ok(Ok(bars))) => bars,
        Ok(Err(err)) => {
            log::warn!(
                "{ticker}: earlier history from Dukascopy {} stopped: {err}",
                inst.code
            );
            Vec::new()
        }
        Ok(Ok(Err(err))) => {
            log::warn!(
                "{ticker}: earlier history from Dukascopy {} failed: {err}",
                inst.code
            );
            Vec::new()
        }
        Err(_) => {
            log::warn!(
                "{ticker}: earlier history from Dukascopy {} is slow, shown without it",
                inst.code
            );
            Vec::new()
        }
    }
}

/// A Binance coin perpetual (listed 2019-2020): before its first bar the same coin's spot bars,
/// and before those Yahoo's days (D / W / M). Never holds the perpetual's own bars back long.
async fn coin_earlier_history(
    ticker: &Ticker,
    timeframe: Timeframe,
    from: u64,
    until: u64,
) -> Vec<Kline> {
    let Some((spot, yahoo)) = super::spot_backfill::coin_of(ticker) else {
        return forex_earlier_history(ticker, timeframe, from, until).await;
    };
    if until <= from {
        return Vec::new();
    }
    // spot prices as they are (the chart rounds them to the market's step)
    let tick: f32 = 0.000_000_01;
    let calendar = matches!(timeframe, Timeframe::D1 | Timeframe::W1 | Timeframe::MN1);
    let task = tokio::spawn(async move {
        let spot_bars = super::spot_backfill::spot_klines(&spot, timeframe, from, until, tick)
            .await
            .unwrap_or_default();
        let spot_from = spot_bars.first().map_or(until, |k| k.time.as_u64());
        let mut out = Vec::new();
        if calendar && spot_from > from {
            let name = super::yahoo::intern(&yahoo);
            if let Ok(days) = super::yahoo::klines(name, timeframe, from, spot_from, tick).await {
                out = days;
            }
        }
        out.extend(spot_bars);
        out
    });
    match tokio::time::timeout(std::time::Duration::from_secs(10), task).await {
        Ok(Ok(bars)) => bars,
        _ => {
            log::warn!("{ticker}: earlier history (spot / Yahoo) is slow, shown without it");
            Vec::new()
        }
    }
}

/// A currency perpetual listed only recently (MEXC's from 2025): before its first bar, the pair's
/// days from Yahoo (D / W / M; most pairs from 2003, the majors packed into the program).
async fn forex_earlier_history(
    ticker: &Ticker,
    timeframe: Timeframe,
    from: u64,
    until: u64,
) -> Vec<Kline> {
    let Some(pair) = super::spot_backfill::forex_of(ticker) else {
        return Vec::new();
    };
    if !matches!(timeframe, Timeframe::D1 | Timeframe::W1 | Timeframe::MN1) {
        return Vec::new();
    }
    if until <= from {
        return Vec::new();
    }
    let name = super::yahoo::intern(&pair);
    let task = tokio::spawn(super::yahoo::klines(name, timeframe, from, until, 0.000_01));
    match tokio::time::timeout(std::time::Duration::from_secs(10), task).await {
        Ok(Ok(Ok(bars))) => bars,
        _ => {
            log::warn!(
                "{ticker}: earlier history from Yahoo {pair} is slow or missing, shown without it"
            );
            Vec::new()
        }
    }
}

impl AdapterHandles {
    pub fn kline_stream(
        &self,
        config: &StreamConfig<Vec<(TickerInfo, Timeframe)>>,
    ) -> BoxStream<'static, Event> {
        if !config.id.iter().any(|(i, _)| is_convert(&i.ticker)) {
            return self.kline_stream_inner(config);
        }
        let want_source = config.id.iter().any(|(i, _)| is_source(&i.ticker));
        let mut ids: Vec<(TickerInfo, Timeframe)> = Vec::new();
        for (info, tf) in &config.id {
            let info = if is_convert(&info.ticker) {
                to_source(*info)
            } else {
                *info
            };
            if !ids.contains(&(info, *tf)) {
                ids.push((info, *tf));
            }
        }
        let mut session_timeframes: Vec<_> = config
            .id
            .iter()
            .filter(|(info, tf)| is_convert(&info.ticker) && cfd_uses_session_hours(*tf))
            .map(|(_, tf)| *tf)
            .collect();
        session_timeframes.sort_unstable();
        session_timeframes.dedup();
        if !session_timeframes.is_empty()
            && let Some((info, _)) = config.id.iter().find(|(info, _)| is_convert(&info.ticker))
        {
            let hour = (to_source(*info), Timeframe::H1);
            if !ids.contains(&hour) {
                ids.push(hour);
            }
        }
        let inner = self.kline_stream_inner(&StreamConfig {
            id: ids,
            ..config.clone()
        });
        map_events(inner, want_source, session_timeframes)
    }

    pub fn trade_stream(
        &self,
        config: &StreamConfig<Vec<TickerInfo>>,
    ) -> BoxStream<'static, Event> {
        if !config.id.iter().any(|i| is_convert(&i.ticker)) {
            return self.trade_stream_inner(config);
        }
        let want_source = config.id.iter().any(|i| is_source(&i.ticker));
        let mut ids: Vec<TickerInfo> = Vec::new();
        for info in &config.id {
            let info = if is_convert(&info.ticker) {
                to_source(*info)
            } else {
                *info
            };
            if !ids.contains(&info) {
                ids.push(info);
            }
        }
        let inner = self.trade_stream_inner(&StreamConfig {
            id: ids,
            ..config.clone()
        });
        map_events(inner, want_source, Vec::new())
    }

    pub fn depth_stream(&self, config: &StreamConfig<TickerInfo>) -> BoxStream<'static, Event> {
        if !is_convert(&config.id.ticker) {
            return self.depth_stream_inner(config);
        }
        let inner = self.depth_stream_inner(&StreamConfig {
            id: to_source(config.id),
            ..config.clone()
        });
        map_events(inner, false, Vec::new())
    }

    pub async fn fetch_ticker_metadata(
        &self,
        venue: Venue,
        markets: &[MarketKind],
    ) -> Result<HashMap<Ticker, Option<TickerInfo>>, AdapterError> {
        let mut out = self.fetch_ticker_metadata_inner(venue, markets).await?;
        if let Some(Some(info)) = out.get(&source_ticker()).copied() {
            out.insert(ticker(), Some(to_convert(info)));
        }
        if let Some(Some(info)) = out.get(&US::source_ticker()).copied() {
            out.insert(US::ticker(), Some(to_convert(info)));
        }
        Ok(out)
    }

    pub async fn fetch_ticker_stats(
        &self,
        venue: Venue,
        markets: &[MarketKind],
        contract_sizes: Option<HashMap<Ticker, crate::unit::ContractSize>>,
    ) -> Result<HashMap<Ticker, TickerStats>, AdapterError> {
        let mut out = self
            .fetch_ticker_stats_inner(venue, markets, contract_sizes)
            .await?;
        if let Some(stats) = out.get(&source_ticker()).copied() {
            let by = crate::Price::from_f64(offset()).units;
            out.insert(
                ticker(),
                TickerStats {
                    mark_price: shift(stats.mark_price, by),
                    ..stats
                },
            );
        }
        if let Some(stats) = out.get(&US::source_ticker()).copied() {
            let r = US::ratio();
            out.insert(
                US::ticker(),
                TickerStats {
                    mark_price: crate::Price::from_f64(stats.mark_price.to_f64() * r),
                    ..stats
                },
            );
        }
        Ok(out)
    }

    pub async fn fetch_klines(
        &self,
        ticker_info: TickerInfo,
        timeframe: Timeframe,
        range: Option<(UnixMs, UnixMs)>,
    ) -> Result<Vec<Kline>, AdapterError> {
        let converted = is_convert(&ticker_info.ticker);
        if is_gold(&ticker_info.ticker) {
            calibrate_if_closed().await;
        }
        if converted {
            settle_level(&ticker_info.ticker).await;
        }
        let primary_ticker = if converted {
            to_source(ticker_info)
        } else {
            ticker_info
        };
        let mut source = self
            .fetch_klines_inner(primary_ticker, timeframe, range)
            .await?;
        if converted && timeframe <= Timeframe::D1 {
            // as in `fetch_primary_klines_page`: XAUUSDT's first weeks (from 11 Dec 2025, with
            // listing-day wicks of 150-300 USD) stay out of the CFD chart, Dukascopy's bars
            // cover everything before the handoff
            let listed = bars_from(&ticker_info.ticker);
            source.retain(|k| k.time.as_u64() >= listed);
        }
        let mut earlier = match range {
            Some((from, to)) => {
                let until = earlier_history_end(&source, to.saturating_add(1));
                self.fetch_earlier_klines(ticker_info, timeframe, from, until)
                    .await
            }
            None => Vec::new(),
        };
        if converted {
            source.retain(|k| !cfd_bar_closed(k.time.as_u64(), timeframe));
            for k in &mut source {
                *k = level_kline(&ticker_info, *k, timeframe);
            }
        }
        if earlier.is_empty() {
            return Ok(source);
        }
        earlier.extend(source);
        Ok(earlier)
    }

    pub async fn fetch_klines_page(
        &self,
        ticker_info: TickerInfo,
        timeframe: Timeframe,
        from: UnixMs,
        to: UnixMs,
    ) -> Result<KlinePage, AdapterError> {
        let (mut page, earlier_until) = self
            .fetch_primary_klines_page(ticker_info, timeframe, from, to)
            .await?;
        let earlier = self
            .fetch_earlier_klines(ticker_info, timeframe, from, earlier_until)
            .await;
        page.data.splice(0..0, earlier);
        Ok(page)
    }

    /// Fetch the primary bars without waiting for older history from a secondary feed.
    /// The second value bounds that history exclusively, before any market-hours filtering.
    pub async fn fetch_primary_klines_page(
        &self,
        ticker_info: TickerInfo,
        timeframe: Timeframe,
        from: UnixMs,
        to: UnixMs,
    ) -> Result<(KlinePage, UnixMs), AdapterError> {
        let converted = is_convert(&ticker_info.ticker);
        if is_gold(&ticker_info.ticker) {
            calibrate_if_closed().await;
        }
        if converted {
            settle_level(&ticker_info.ticker).await;
        }
        let primary_ticker = if converted {
            to_source(ticker_info)
        } else {
            ticker_info
        };
        let mut page = self
            .fetch_klines_page_inner(primary_ticker, timeframe, from, to)
            .await?;
        if converted && timeframe <= Timeframe::D1 {
            // XAUUSDT already traded in December, before the CFD chart's spot-archive handoff.
            // Keep that exchange data out of archive ranges even when a page crosses the date.
            let listed = bars_from(&ticker_info.ticker);
            page.data.retain(|k| k.time.as_u64() >= listed);
        }
        let earlier_until = earlier_history_end(&page.data, page.next_from);
        if converted {
            page.data.retain(|k| {
                let start = k.time.as_u64();
                !cfd_bar_closed(start, timeframe)
                    && cfd_partial_bar_first_open(start, timeframe).is_none()
            });
            for k in &mut page.data {
                *k = level_kline(&ticker_info, *k, timeframe);
            }
        }
        Ok((page, earlier_until))
    }

    /// Fill the part of a chart interval that precedes the primary market's history.
    pub async fn fetch_earlier_klines(
        &self,
        ticker_info: TickerInfo,
        timeframe: Timeframe,
        from: UnixMs,
        until: UnixMs,
    ) -> Vec<Kline> {
        if until <= from {
            return Vec::new();
        }
        let from = from.as_u64();
        let until = until.as_u64();
        if is_gold(&ticker_info.ticker) {
            gold_archive_klines(timeframe, from, until)
                .await
                .unwrap_or_else(|err| {
                    log::warn!("XAUUSD CFD: earlier history from Dukascopy failed: {err}");
                    Vec::new()
                })
        } else {
            listed_late_history(&ticker_info.ticker, timeframe, from, until).await
        }
    }

    pub async fn fetch_open_interest(
        &self,
        ticker_info: TickerInfo,
        timeframe: Timeframe,
        range: Option<(UnixMs, UnixMs)>,
    ) -> Result<Vec<OpenInterest>, AdapterError> {
        let info = if is_convert(&ticker_info.ticker) {
            to_source(ticker_info)
        } else {
            ticker_info
        };
        self.fetch_open_interest_inner(info, timeframe, range).await
    }

    pub async fn fetch_trades(
        &self,
        ticker_info: TickerInfo,
        from_time: UnixMs,
        data_path: Option<PathBuf>,
    ) -> Result<Vec<Trade>, AdapterError> {
        if !is_convert(&ticker_info.ticker) {
            return self
                .fetch_trades_inner(ticker_info, from_time, data_path)
                .await;
        }
        let trades = self
            .fetch_trades_inner(to_source(ticker_info), from_time, data_path)
            .await?;
        Ok(shift_trades(&ticker_info, trades.into_iter()))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_past_bar_keeps_the_offset_of_its_own_time() {
        use super::*;
        let log = parse_offset_log(
            "3000,-6.0
1000,-5.0
bad
2000,-5.5
2000,-9
5,-99
",
        );
        assert_eq!(log, vec![(1000, -5.0), (2000, -5.5), (3000, -6.0)]);
        // before the first entry: the first; between: the one at or before; after: today's
        let at = |time| level_in(&log, time, (5000, -7.0));
        assert_eq!(at(10), -5.0);
        assert_eq!(at(1000), -5.0);
        assert_eq!(at(2500), -5.75);
        assert_eq!(at(3000), -6.0);
        assert_eq!(at(4000), -6.5);
        assert_eq!(at(9000), -7.0);
        assert_eq!(level_in(&[], 9000, (5000, -7.0)), -7.0);
        // a bar takes the level of its last millisecond
        assert_eq!(bar_level_time(60_000, Timeframe::M1), 119_999);
    }

    #[test]
    fn the_hours_the_app_was_closed_join_both_levels() {
        use super::*;
        const MIN: u64 = 60_000;
        // closed at minute 5 on -6.61, opened again at minute 70 on -6.10
        let log = [(0, -6.80), (5 * MIN, -6.61), (70 * MIN, -6.10)];
        let level = |minute: u64| {
            level_in(
                &log,
                bar_level_time(minute * MIN, Timeframe::M1),
                (75 * MIN, -6.12),
            )
        };
        for minute in 1..75 {
            let step = (level(minute) - level(minute - 1)).abs();
            assert!(step < 0.05, "minute {minute}: {step}");
        }
        assert_eq!(middle(vec![-6.0, -6.45, -6.2, -6.25, -6.1]), Some(-6.2));
        assert_eq!(middle(Vec::new()), None);
    }

    #[test]
    fn a_forming_bar_moves_only_its_close_with_the_level() {
        use super::*;
        let source = |high, low, close| Kline {
            time: UnixMs::new(60_000),
            open: crate::Price::from_f64(3600.0),
            high: crate::Price::from_f64(high),
            low: crate::Price::from_f64(low),
            close: crate::Price::from_f64(close),
            volume: crate::Volume::TotalOnly(crate::unit::Qty::from_f64(1.0)),
        };
        // the whole bar on a level, as the held one is updated with
        let on = |k: Kline, offset: f64| {
            let by = crate::Price::from_f64(offset).units;
            on_every_price(k, |price| shift(price, by))
        };
        let prices = |k: Kline| {
            [k.open, k.high, k.low, k.close].map(|p| (p.to_f64() * 100.0).round() / 100.0)
        };
        let first = source(3601.0, 3599.0, 3600.5);
        let mut bar = HeldBar::new(first, on(first, -6.0), true);
        let mut update = |k: Kline, offset: f64, ended| prices(bar.update(k, on(k, offset), ended));
        // a new level: only the close follows
        assert_eq!(update(first, -6.1, false), [3594.0, 3595.0, 3593.0, 3594.4]);
        // a new high takes the level of its time, the low stays
        let k = source(3602.0, 3599.0, 3602.0);
        assert_eq!(update(k, -6.2, false), [3594.0, 3595.8, 3593.0, 3595.8]);
        // the close at the same source high on a higher level is a new high of the CFD
        assert_eq!(update(k, -6.1, false), [3594.0, 3595.9, 3593.0, 3595.9]);
        // read again after it closed, on yet another level: the same bar
        assert_eq!(update(k, -6.4, true), [3594.0, 3595.9, 3593.0, 3595.9]);
        // the first sample after a weekend replaces the level: the whole bar takes it
        assert_eq!(update(k, -9.0, false), [3591.0, 3593.0, 3590.0, 3593.0]);
    }

    #[test]
    fn the_option_premium_is_eased_between_samples() {
        let pair = |premium: f64, time_ms| OptionIndexPair {
            perp_mid: 3600.0 + premium,
            index_price: 3600.0,
            premium,
            time_ms,
        };
        let first = pair(2.0, 1_000_000);
        let next = pair(2.3, 1_020_000).after(Some(first));
        assert!((next.premium - 2.02).abs() < 1e-9);
        // nothing recent before it: taken as it is
        assert_eq!(pair(2.3, 9_000_000).after(Some(first)).premium, 2.3);
        assert_eq!(pair(2.3, 1_000_000).after(None).premium, 2.3);
    }

    #[test]
    fn bookmap_requires_open_session_and_fresh_paired_quotes() {
        use super::*;
        use chrono::{TimeZone, Utc};

        let utc = |day, hour, minute| {
            Utc.with_ymd_and_hms(2026, 12, day, hour, minute, 0)
                .unwrap()
                .timestamp_millis() as u64
        };
        let reopen = utc(6, 23, 0);
        assert!(!bookmap_reference_is_fresh(reopen, 0));
        assert!(!bookmap_reference_is_fresh(reopen, reopen - 1));
        assert!(!bookmap_reference_is_fresh(reopen - 1, reopen));
        assert!(bookmap_reference_is_fresh(reopen + 20_000, reopen));
        assert!(!bookmap_reference_is_fresh(reopen + 60_001, reopen));
        let daily_break = utc(7, 22, 15);
        assert!(!bookmap_reference_is_fresh(daily_break, daily_break));

        let current = reopen + 15_000;
        let book = serde_json::json!({"time": current});
        assert_eq!(
            bookmap_calibration_time(&book, reopen, current),
            Some(reopen)
        );
        let stale = serde_json::json!({"time": reopen - 60_000});
        assert_eq!(bookmap_calibration_time(&stale, reopen, current), None);
        assert_eq!(
            bookmap_calibration_time(&serde_json::json!({}), reopen, current),
            None
        );
    }

    #[test]
    fn the_monday_reopen_takes_the_new_offset_at_once() {
        // Friday's offset 2.0; Monday's market opens at 5.0
        assert_eq!(next_offset(Some(2.0), 5.0, true), 5.0);
        // then live samples ease in (a print of 5.6 moves it 1/15 of the way)
        let eased = next_offset(Some(5.0), 5.6, false);
        assert!((eased - 5.04).abs() < 1e-9);
        // opened again within 15 minutes: eased from the level before, later taken at once
        assert!(is_recent_level(Some(1_000_000), 1_000_000 + 10 * 60_000));
        assert!(!is_recent_level(Some(1_000_000), 1_000_000 + 16 * 60_000));
        assert!(!is_recent_level(None, 1_000_000));
        // nothing known yet: taken as it is
        assert_eq!(next_offset(None, 3.3, false), 3.3);
    }

    use super::*;

    #[test]
    fn option_projection_aligns_the_strike_to_the_futures_index() {
        let now = 1_796_279_709_000;
        let raw_mid = 3692.025;
        let index = 3691.30348131;
        let book = serde_json::json!({"time": now - 250});
        let quote = serde_json::json!({"time": now - 350, "indexPrice": index.to_string()});
        let pair = option_index_pair(&book, &quote, raw_mid, now).unwrap();
        let chart_offset = -6.65;
        let shift = pair.chart_offset(now, chart_offset).unwrap();
        let perp_shift = pair.chart_offset(now, 0.0).unwrap();
        assert!((index + perp_shift - raw_mid).abs() < 1e-8);
        assert!((3725.0 + shift - 3719.07151869).abs() < 1e-8);
        assert!((index + shift - (raw_mid + chart_offset)).abs() < 1e-8);
        assert!(
            pair.chart_offset(now + INDEX_PAIR_MAX_AGE_MS, chart_offset)
                .is_none()
        );

        let stale = serde_json::json!({"time": now - 4_000, "indexPrice": index.to_string()});
        assert!(option_index_pair(&book, &stale, raw_mid, now).is_none());
        let invalid = serde_json::json!({"time": now, "indexPrice": "NaN"});
        assert!(option_index_pair(&book, &invalid, raw_mid, now).is_none());
    }

    #[test]
    fn binance_only_wick_is_capped_to_the_spot() {
        // the spike of 20 Nov 2026 14:41 UTC: XAUUSDT dipped to 3555.69, the spot did not
        let minute = 1_795_000_000_000u64 - 1_795_000_000_000u64 % MINUTE_MS;
        record_bid(minute + 1_000, 3567.0);
        record_bid(minute + 30_000, 3569.5);
        let p = crate::Price::from_f64;
        let k = Kline {
            time: UnixMs::new(minute),
            open: p(3569.5),
            high: p(3570.8),
            low: p(3548.6),
            close: p(3567.7),
            volume: crate::Volume::TotalOnly(crate::unit::Qty::ZERO),
        };
        let capped = cap_wicks(k, Timeframe::M1);
        // 3567.0 - (2.0 + 0.25 * 2.5) = 3564.375: the 19-dollar spike is gone, the body stays
        assert!(
            (capped.low.to_f64() - 3564.375).abs() < 0.01,
            "{}",
            capped.low.to_f64()
        );
        assert!((capped.high.to_f64() - 3570.8).abs() < 0.01);
        assert_eq!(capped.open, k.open);
        assert_eq!(capped.close, k.close);
        // a minute never sampled is left alone
        let later = Kline {
            time: UnixMs::new(minute + 10 * MINUTE_MS),
            ..k
        };
        assert_eq!(cap_wicks(later, Timeframe::M1).low, k.low);
    }

    #[test]
    fn weekend_close_in_new_york_time() {
        let at = |y, m, d, h| {
            chrono::NaiveDate::from_ymd_opt(y, m, d)
                .unwrap()
                .and_hms_opt(h, 0, 0)
                .unwrap()
                .and_utc()
                .timestamp_millis() as u64
        };
        // winter (EST, UTC-5): Friday 2026-11-13 closes 22:00 UTC, Sunday 11-15 opens 23:00 UTC
        assert!(!cfd_closed(at(2026, 11, 13, 21)));
        assert!(cfd_closed(at(2026, 11, 13, 22)));
        assert!(cfd_closed(at(2026, 11, 14, 12)));
        assert!(cfd_closed(at(2026, 11, 15, 22)));
        assert!(!cfd_closed(at(2026, 11, 15, 23)));
        // summer (EDT, UTC-4): Friday 2026-07-10 closes 21:00 UTC, Sunday opens 22:00 UTC
        assert!(cfd_closed(at(2026, 7, 10, 21)));
        assert!(!cfd_closed(at(2026, 7, 12, 22)));
        assert!(!cfd_closed(at(2026, 7, 13, 3)));
    }

    #[test]
    fn weekday_roll_hour_is_closed_in_both_dst_seasons() {
        for (month, day, hour) in [(3, 5, 22), (3, 9, 21), (10, 29, 21), (11, 2, 22)] {
            let start = chrono::NaiveDate::from_ymd_opt(2026, month, day)
                .unwrap()
                .and_hms_opt(hour, 0, 0)
                .unwrap()
                .and_utc()
                .timestamp_millis() as u64;
            let end = start + 60 * MINUTE_MS;
            assert!(!weekend_closed(start));
            assert!(!cfd_closed(start - 1));
            assert!(cfd_closed(start));
            assert!(cfd_closed(end - 1));
            assert!(!cfd_closed(end));
            for timeframe in [
                Timeframe::M1,
                Timeframe::M3,
                Timeframe::M5,
                Timeframe::M15,
                Timeframe::M30,
                Timeframe::H1,
            ] {
                assert!(cfd_bar_closed(start, timeframe));
                assert!(!cfd_bar_closed(end, timeframe));
            }
            assert!(!cfd_bar_closed(start, Timeframe::H2));
            assert!(!cfd_bar_closed(start, Timeframe::W1));
        }
    }

    #[test]
    fn reopen_bar_preserves_real_hours_and_excludes_the_closed_weekend() {
        let at = |m, d, h| {
            chrono::NaiveDate::from_ymd_opt(2026, m, d)
                .unwrap()
                .and_hms_opt(h, 0, 0)
                .unwrap()
                .and_utc()
                .timestamp_millis() as u64
        };
        let candle = |t, open| {
            Kline::new(
                t,
                open,
                open + 3.0,
                open - 2.0,
                open + 1.0,
                crate::Volume::TotalOnly(crate::unit::Qty::from_f64(2.0)),
                TickerInfo::new(ticker(), 0.01, 0.001, None).min_ticksize,
            )
        };
        for (month, day, hour) in [(7, 12, 22), (11, 22, 23)] {
            let start = at(month, day, 20);
            let first = at(month, day, hour);
            let end = start + Timeframe::H4.to_milliseconds();
            assert_eq!(
                cfd_partial_bar_first_open(start, Timeframe::H4),
                Some(first)
            );
            assert!(!cfd_bar_closed(start, Timeframe::H4));
            assert!(cfd_bar_closed(
                start - Timeframe::H4.to_milliseconds(),
                Timeframe::H4
            ));
            let mut hours = vec![candle(start, 1_000.0), candle(first, 100.0)];
            assert!(cfd_partial_bar_from_hours(start, Timeframe::H4, &hours, first - 1).is_none());
            assert_eq!(
                cfd_partial_bar_from_hours(start, Timeframe::H4, &hours, first)
                    .unwrap()
                    .open
                    .to_f64(),
                100.0
            );
            if hour == 22 {
                assert!(cfd_partial_bar_from_hours(start, Timeframe::H4, &hours, end).is_none());
                hours.push(candle(first + Timeframe::H1.to_milliseconds(), 102.0));
            }
            let bar = cfd_partial_bar_from_hours(start, Timeframe::H4, &hours, end).unwrap();
            assert_eq!(
                (
                    bar.time.as_u64(),
                    bar.open.to_f64(),
                    bar.high.to_f64(),
                    bar.low.to_f64()
                ),
                (start, 100.0, if hour == 22 { 105.0 } else { 103.0 }, 98.0)
            );
            assert_eq!(
                bar.volume.total().to_f64(),
                if hour == 22 { 4.0 } else { 2.0 }
            );
        }
    }

    #[test]
    fn intraday_buckets_follow_all_tradable_hours_in_both_seasons() {
        let at = |m, d, h| {
            chrono::NaiveDate::from_ymd_opt(2026, m, d)
                .unwrap()
                .and_hms_opt(h, 0, 0)
                .unwrap()
                .and_utc()
                .timestamp_millis() as u64
        };
        let hour = Timeframe::H1.to_milliseconds();
        for (month, day, break_hour) in [(7, 13, 21), (11, 23, 22)] {
            let pause = at(month, day, break_hour);
            for timeframe in [
                Timeframe::M1,
                Timeframe::M3,
                Timeframe::M5,
                Timeframe::M15,
                Timeframe::M30,
                Timeframe::H1,
            ] {
                assert!(cfd_bar_closed(pause, timeframe));
                assert!(!cfd_bar_closed(pause + hour, timeframe));
            }
            for timeframe in [Timeframe::H2, Timeframe::H4, Timeframe::H12] {
                let bucket = timeframe.bucket_start(pause);
                assert!(!cfd_bar_closed(bucket, timeframe));
                assert!(cfd_partial_bar_first_open(bucket, timeframe).is_some());
                let saturday = timeframe.bucket_start(at(month, day - 2, 10));
                assert!(cfd_bar_closed(saturday, timeframe));
                let sample = |time| {
                    Kline::new(
                        time,
                        100.0,
                        102.0,
                        98.0,
                        101.0,
                        crate::Volume::TotalOnly(crate::unit::Qty::from_f64(2.0)),
                        TickerInfo::new(ticker(), 0.01, 0.001, None).min_ticksize,
                    )
                };
                let good: Vec<_> = cfd_open_hours(bucket, timeframe).map(sample).collect();
                let built = cfd_bar_from_hours(
                    bucket,
                    timeframe,
                    &good,
                    bucket + timeframe.to_milliseconds(),
                )
                .unwrap();
                assert_eq!(built.volume.total().to_f64(), (good.len() * 2) as f64);
                assert!(
                    cfd_bar_from_hours(
                        bucket,
                        timeframe,
                        &good[1..],
                        bucket + timeframe.to_milliseconds()
                    )
                    .is_none()
                );
            }
            for timeframe in [Timeframe::D1, Timeframe::W1, Timeframe::MN1] {
                assert!(!cfd_bar_closed(timeframe.bucket_start(pause), timeframe));
            }
        }
    }

    #[test]
    fn reference_sample() {
        let reference: serde_json::Value = serde_json::from_str(
            r#"[{"topo":{"platform":"SwissquoteLtd"},"spreadProfilePrices":[
            {"spreadProfile":"premium","bid":3870.104,"ask":3870.766},
            {"spreadProfile":"prime","bid":3870.118,"ask":3870.752}],"ts":1794932194868}]"#,
        )
        .unwrap();
        let book: serde_json::Value = serde_json::from_str(
            r#"{"symbol":"XAUUSDT","bidPrice":"3876.73","askPrice":"3876.75"}"#,
        )
        .unwrap();
        let (bid, mid, reference_ms) = sample(&reference, &book, 1_794_932_200_000).unwrap();
        assert_eq!(reference_ms, 1_794_932_194_868);
        assert_eq!(bid, 3870.118);
        assert!((mid - 3876.74).abs() < 1e-9);
        // a quote from an hour ago (market closed) is no reference
        assert!(sample(&reference, &book, 1_794_932_194_868 + 3_600_000).is_none());
    }
}
