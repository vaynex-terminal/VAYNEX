//! "XAUUSD (spot)": spot gold with years of history and no login, the same on every PC.
//!
//! History comes from Dukascopy's free datafeed: LZMA-compressed files of bid candles, one per
//! complete period (a day of minutes, a month of hours, a year of days) plus a file of ticks
//! for every complete hour, which fills today. Each file is downloaded once (throttled, the
//! feed answers rapid requests with 429) and kept decoded in the data folder. Bars from M1 to
//! H12 are folded from minutes / hours on the UTC grid, D1 from hours on the 17:00 New York
//! day (as brokers draw it), W1 / MN1 from days. The still-forming bars come from Swissquote's
//! public quote feed, polled once a second while a chart is open.

use super::{AdapterError, Event, Exchange, KlinePage, StreamKind};
use crate::unit::Qty;
use crate::{Kline, Ticker, TickerInfo, TickerStats, Timeframe, TradingDay, UnixMs, Volume};

use chrono::{Datelike, NaiveDate, Weekday};
use futures::future::{BoxFuture, FutureExt, Shared};
use futures::{StreamExt, stream, stream::BoxStream};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant};

pub const SYMBOL: &str = "XAUUSD";
pub const DISPLAY: &str = "XAUUSD (spot)";
/// Where the prices come from, as the symbol search and the chart title name it.
pub const VENUE_LABEL: &str = "Dukascopy · Swissquote";

const FEED_ROOT: &str = "https://datafeed.dukascopy.com/datafeed";
const QUOTES_URL: &str =
    "https://forex-data-feed.swissquote.com/public-quotes/bboquotes/instrument/XAU/USD";
const MIN_TICK: f32 = 0.01;

/// One instrument of the feed: its name there, its price unit and the first year it has.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Instrument {
    pub code: &'static str,
    pub point: f64,
    pub first_year: i32,
    /// the price step bars are rounded to
    pub tick: f32,
}

/// Spot gold: thousandths, from 2003-01-02.
pub const GOLD: Instrument = Instrument {
    code: "XAUUSD",
    point: 0.001,
    first_year: 2003,
    tick: MIN_TICK,
};

/// Markets listed only recently (or serving only their last bars), with the same market's
/// history on the feed, and the day their own bars begin (UTC). Their charts continue with the
/// feed's bars before it.
struct Earlier {
    exchange: Exchange,
    symbol: &'static str,
    inst: Instrument,
    listed: (i32, u32, u32),
    /// the venue serves only its last few thousand bars (Hyperliquid): the feed also fills
    /// what lies past them, not only before the listing
    short_history: bool,
    /// the same market on Yahoo Finance: its whole daily history in one request (D / W / M)
    yahoo: Option<&'static str>,
}

const fn stock(code: &'static str) -> Instrument {
    Instrument {
        code,
        point: 0.001,
        first_year: 2017,
        tick: 0.01,
    }
}

const fn index(code: &'static str) -> Instrument {
    Instrument {
        code,
        point: 0.001,
        first_year: 2012,
        tick: 0.01,
    }
}

const fn listed(
    exchange: Exchange,
    symbol: &'static str,
    inst: Instrument,
    listed: (i32, u32, u32),
    yahoo: Option<&'static str>,
) -> Earlier {
    Earlier {
        exchange,
        symbol,
        inst,
        listed,
        short_history: matches!(exchange, Exchange::HyperliquidLinear),
        yahoo,
    }
}

const EARLIER: &[Earlier] = &[
    // gold and silver (the gold tokens follow spot gold within a fraction of a percent)
    listed(
        Exchange::BinanceLinear,
        "XAUUSDT",
        GOLD,
        (2025, 12, 11),
        None,
    ),
    listed(
        Exchange::BinanceLinear,
        "PAXGUSDT",
        GOLD,
        (2025, 3, 27),
        None,
    ),
    listed(
        Exchange::BinanceLinear,
        "XAUTUSDT",
        GOLD,
        (2026, 3, 26),
        None,
    ),
    listed(
        Exchange::BinanceLinear,
        "XAGUSDT",
        Instrument {
            code: "XAGUSD",
            point: 0.001,
            first_year: 2003,
            tick: 0.001,
        },
        (2026, 1, 7),
        Some("SI=F"),
    ),
    // stocks
    listed(
        Exchange::BinanceLinear,
        "TSLAUSDT",
        stock("TSLAUSUSD"),
        (2026, 1, 28),
        Some("TSLA"),
    ),
    listed(
        Exchange::BinanceLinear,
        "AMZNUSDT",
        stock("AMZNUSUSD"),
        (2026, 2, 9),
        Some("AMZN"),
    ),
    listed(
        Exchange::BinanceLinear,
        "NVDAUSDT",
        stock("NVDAUSUSD"),
        (2026, 3, 26),
        Some("NVDA"),
    ),
    listed(
        Exchange::BinanceLinear,
        "METAUSDT",
        stock("FBUSUSD"),
        (2026, 3, 26),
        Some("META"),
    ),
    listed(
        Exchange::BinanceLinear,
        "GOOGLUSDT",
        stock("GOOGLUSUSD"),
        (2026, 3, 26),
        Some("GOOGL"),
    ),
    listed(
        Exchange::BinanceLinear,
        "AAPLUSDT",
        stock("AAPLUSUSD"),
        (2026, 4, 6),
        Some("AAPL"),
    ),
    listed(
        Exchange::BinanceLinear,
        "MSFTUSDT",
        stock("MSFTUSUSD"),
        (2026, 4, 20),
        Some("MSFT"),
    ),
    // indices
    // US100 CFD (Binance QQQUSDT scaled): Dukascopy's Nasdaq 100 cash bars before the listing
    listed(
        Exchange::BinanceLinear,
        "US100_CFD",
        index("USATECHIDXUSD"),
        (2026, 4, 6),
        Some("^NDX"),
    ),
    listed(
        Exchange::HyperliquidLinear,
        "xyz:XYZ100",
        index("USATECHIDXUSD"),
        (2025, 10, 13),
        Some("^NDX"),
    ),
    listed(
        Exchange::HyperliquidLinear,
        "xyz:SP500",
        index("USA500IDXUSD"),
        (2026, 3, 18),
        Some("^GSPC"),
    ),
    listed(
        Exchange::HyperliquidLinear,
        "xyz:JP225",
        index("JPNIDXJPY"),
        (2026, 4, 9),
        Some("^N225"),
    ),
    listed(
        Exchange::MexcLinear,
        "US30_USDT",
        index("USA30IDXUSD"),
        (2026, 1, 29),
        Some("^DJI"),
    ),
    // energy
    listed(
        Exchange::BinanceLinear,
        "CLUSDT",
        Instrument {
            code: "LIGHTCMDUSD",
            point: 0.001,
            first_year: 2010,
            tick: 0.01,
        },
        (2026, 4, 1),
        Some("CL=F"),
    ),
    listed(
        Exchange::BybitLinear,
        "BZUSDT",
        Instrument {
            code: "BRENTCMDUSD",
            point: 0.001,
            first_year: 2010,
            tick: 0.01,
        },
        (2026, 5, 13),
        Some("BZ=F"),
    ),
    listed(
        Exchange::BinanceLinear,
        "NATGASUSDT",
        Instrument {
            code: "GASCMDUSD",
            point: 0.0001,
            first_year: 2012,
            tick: 0.001,
        },
        (2026, 4, 1),
        Some("NG=F"),
    ),
    // forex
    listed(
        Exchange::BybitLinear,
        "EURUSDUSDT",
        Instrument {
            code: "EURUSD",
            point: 0.00001,
            first_year: 2003,
            tick: 0.00001,
        },
        (2026, 9, 8),
        Some("EURUSD=X"),
    ),
    listed(
        Exchange::BybitLinear,
        "GBPUSDUSDT",
        Instrument {
            code: "GBPUSD",
            point: 0.00001,
            first_year: 2003,
            tick: 0.00001,
        },
        (2026, 9, 8),
        Some("GBPUSD=X"),
    ),
    listed(
        Exchange::BybitLinear,
        "USDJPYUSDT",
        Instrument {
            code: "USDJPY",
            point: 0.001,
            first_year: 2003,
            tick: 0.001,
        },
        (2026, 9, 8),
        Some("JPY=X"),
    ),
];

/// The feed's market for a market listed late, up to when it may fill (the listing day, or
/// "now" for a venue that serves only its last bars), and the market's Yahoo symbol.
pub fn earlier_market(ticker: &Ticker) -> Option<(Instrument, u64, Option<&'static str>)> {
    let symbol = ticker.as_str();
    let e = EARLIER
        .iter()
        .find(|e| e.exchange == ticker.exchange && e.symbol == symbol)?;
    let (y, m, d) = e.listed;
    let listed = NaiveDate::from_ymd_opt(y, m, d).map(date_ms)?;
    Some((
        e.inst,
        if e.short_history { u64::MAX } else { listed },
        e.yahoo,
    ))
}

/// Downloads in flight at once, and the pause between two requests.
const MAX_ACTIVE: usize = 2;
const REQUEST_GAP: Duration = Duration::from_millis(600);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(40);
const ATTEMPTS: u32 = 10;
/// A file that is not there yet (the hour / day just ended) is asked for again after this.
const MISSING_RETRY: Duration = Duration::from_secs(120);
/// Live quotes: once a second while a chart streams, else every 10 s (the watchlist price).
const POLL_STREAMING: Duration = Duration::from_secs(1);
const POLL_IDLE: Duration = Duration::from_secs(10);
/// A quote older than this is the market being closed, not a price to draw.
const STALE_QUOTE_MS: u64 = 5 * 60_000;
/// Volume of one live quote change, in Dukascopy's units (its gold minutes hold about 0.05-0.1).
const LIVE_TICK_VOLUME: f64 = 0.0015;

const MINUTE_MS: u64 = 60_000;
const HOUR_MS: u64 = 3_600_000;
const DAY_MS: u64 = 86_400_000;

pub fn ticker() -> Ticker {
    Ticker::new_with_display(SYMBOL, Exchange::DukascopySpot, Some(DISPLAY))
}

pub fn ticker_info() -> TickerInfo {
    TickerInfo::new(ticker(), MIN_TICK, 0.01, None)
}

pub fn is_spot(ticker: &Ticker) -> bool {
    ticker.exchange == Exchange::DukascopySpot
}

/// Whether the live quote feed answers (else the last bars are Dukascopy's only).
pub fn is_live() -> bool {
    live().lock().is_ok_and(|l| {
        l.quote
            .is_some_and(|q| now_ms().saturating_sub(q.time) < STALE_QUOTE_MS)
    })
}

fn now_ms() -> u64 {
    crate::clock::now_ms()
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Bar {
    time: u64,
    open: f64,
    high: f64,
    low: f64,
    close: f64,
    volume: f64,
}

impl Bar {
    fn merge(&mut self, next: &Bar) {
        self.high = self.high.max(next.high);
        self.low = self.low.min(next.low);
        self.close = next.close;
        self.volume += next.volume;
    }

    fn to_kline_at(self, tick: f32) -> Kline {
        Kline::new(
            self.time,
            self.open,
            self.high,
            self.low,
            self.close,
            Volume::TotalOnly(Qty::from_f64(self.volume)),
            crate::unit::MinTicksize::from(tick),
        )
    }
}

/// Candle records: big-endian u32 seconds from the file's start, open, close, low, high (in
/// thousandths), f32 volume. Slots without trading (weekends) are flat with no volume: dropped.
fn decode_candles(raw: &[u8], start_ms: u64, point: f64) -> Vec<Bar> {
    let u32_at = |r: &[u8], i: usize| u32::from_be_bytes([r[i], r[i + 1], r[i + 2], r[i + 3]]);
    raw.chunks_exact(24)
        .filter_map(|r| {
            let volume = f64::from(f32::from_be_bytes([r[20], r[21], r[22], r[23]]));
            if !(volume > 0.0) {
                return None;
            }
            let price = |i| f64::from(u32_at(r, i)) * point;
            Some(Bar {
                time: start_ms + u64::from(u32_at(r, 0)) * 1000,
                open: price(4),
                close: price(8),
                low: price(12),
                high: price(16),
                volume,
            })
        })
        .collect()
}

/// Tick records (20 bytes): u32 ms from the hour's start, ask, bid (thousandths), f32 ask
/// volume, bid volume. Folded into minute bars of the bid.
fn decode_ticks(raw: &[u8], start_ms: u64, point: f64) -> Vec<Bar> {
    let mut out: Vec<Bar> = Vec::new();
    for r in raw.chunks_exact(20) {
        let ms = u64::from(u32::from_be_bytes([r[0], r[1], r[2], r[3]]));
        let bid = f64::from(u32::from_be_bytes([r[8], r[9], r[10], r[11]])) * point;
        let volume = f64::from(f32::from_be_bytes([r[16], r[17], r[18], r[19]])).max(0.0);
        if !(bid > 0.0) {
            continue;
        }
        let time = start_ms + ms;
        let minute = time - time % MINUTE_MS;
        let tick = Bar {
            time: minute,
            open: bid,
            high: bid,
            low: bid,
            close: bid,
            volume,
        };
        match out.last_mut() {
            Some(last) if last.time == minute => last.merge(&tick),
            _ => out.push(tick),
        }
    }
    out
}

fn date_ms(date: NaiveDate) -> u64 {
    date.and_hms_opt(0, 0, 0).map_or(0, |d| {
        u64::try_from(d.and_utc().timestamp_millis()).unwrap_or(0)
    })
}

fn date_of(ms: u64) -> NaiveDate {
    chrono::DateTime::from_timestamp_millis(i64::try_from(ms).unwrap_or(i64::MAX))
        .map_or(NaiveDate::MIN, |d| d.date_naive())
}

fn month_start(year: i32, month0: u32) -> u64 {
    NaiveDate::from_ymd_opt(year, month0 + 1, 1).map_or(0, date_ms)
}

fn next_month(year: i32, month0: u32) -> (i32, u32) {
    if month0 == 11 {
        (year + 1, 0)
    } else {
        (year, month0 + 1)
    }
}

/// One file of the feed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum File {
    /// The minute candles of a UTC day.
    Minutes(NaiveDate),
    /// The hour candles of a month (year, 0-based month).
    Hours(i32, u32),
    /// The day candles of a year.
    Days(i32),
    /// The ticks of one hour of a day.
    Ticks(NaiveDate, u32),
}

impl File {
    fn start(self) -> u64 {
        match self {
            File::Minutes(d) => date_ms(d),
            File::Hours(y, m) => month_start(y, m),
            File::Days(y) => month_start(y, 0),
            File::Ticks(d, h) => date_ms(d) + u64::from(h) * HOUR_MS,
        }
    }

    fn end(self) -> u64 {
        match self {
            File::Minutes(d) => date_ms(d) + DAY_MS,
            File::Hours(y, m) => {
                let (y, m) = next_month(y, m);
                month_start(y, m)
            }
            File::Days(y) => month_start(y + 1, 0),
            File::Ticks(d, h) => date_ms(d) + u64::from(h + 1) * HOUR_MS,
        }
    }

    /// The feed's path; its months count from 00.
    fn url(self, inst: Instrument) -> String {
        let feed = format!("{FEED_ROOT}/{}", inst.code);
        match self {
            File::Minutes(d) => format!(
                "{feed}/{}/{:02}/{:02}/BID_candles_min_1.bi5",
                d.year(),
                d.month0(),
                d.day()
            ),
            File::Hours(y, m) => format!("{feed}/{y}/{m:02}/BID_candles_hour_1.bi5"),
            File::Days(y) => format!("{feed}/{y}/BID_candles_day_1.bi5"),
            File::Ticks(d, h) => format!(
                "{feed}/{}/{:02}/{:02}/{h:02}h_ticks.bi5",
                d.year(),
                d.month0(),
                d.day()
            ),
        }
    }

    /// Decoded copy in the data folder (calendar months from 01 there).
    fn cache_path(self, inst: Instrument) -> Option<PathBuf> {
        let name = match self {
            File::Minutes(d) => format!("m1/{}.bin", d.format("%Y-%m-%d")),
            File::Hours(y, m) => format!("h1/{y}-{:02}.bin", m + 1),
            File::Days(y) => format!("d1/{y}.bin"),
            File::Ticks(d, h) => format!("ticks/{}-{h:02}.bin", d.format("%Y-%m-%d")),
        };
        Some(
            super::data_dir()?
                .join("market_data/dukascopy")
                .join(inst.code)
                .join(name),
        )
    }

    fn decode(self, inst: Instrument, raw: &[u8]) -> Vec<Bar> {
        match self {
            File::Ticks(..) => decode_ticks(raw, self.start(), inst.point),
            _ => decode_candles(raw, self.start(), inst.point),
        }
    }
}

type Loaded = Result<Option<Arc<Vec<Bar>>>, String>;

#[derive(Default)]
struct Store {
    memory: HashMap<(&'static str, File), Arc<Vec<Bar>>>,
    /// Files the feed did not have, and when it was asked.
    missing: HashMap<(&'static str, File), Instant>,
    in_flight: HashMap<(&'static str, File), Shared<BoxFuture<'static, Loaded>>>,
}

fn store() -> &'static Mutex<Store> {
    static STORE: LazyLock<Mutex<Store>> = LazyLock::new(Default::default);
    &STORE
}

fn http() -> &'static reqwest::Client {
    static CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
        reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .connect_timeout(Duration::from_secs(15))
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) VAYNEX")
            .build()
            .unwrap_or_default()
    });
    &CLIENT
}

/// Request slots shared by every download, served in the order asked (the chart on screen
/// usually asks first): at most `MAX_ACTIVE` at once, `REQUEST_GAP` apart, and a pause that
/// grows while the feed keeps answering "busy" (it throttles by address: 503 / 429).
struct Throttle {
    next: Instant,
    active: usize,
    next_ticket: u64,
    serving: u64,
    /// Tickets given up before their turn (the fetch was cancelled).
    abandoned: std::collections::BTreeSet<u64>,
    busy_streak: u32,
}

static THROTTLE: LazyLock<Mutex<Throttle>> = LazyLock::new(|| {
    Mutex::new(Throttle {
        next: Instant::now(),
        active: 0,
        next_ticket: 0,
        serving: 0,
        abandoned: Default::default(),
        busy_streak: 0,
    })
});

struct Slot;

impl Drop for Slot {
    fn drop(&mut self) {
        if let Ok(mut t) = THROTTLE.lock() {
            t.active = t.active.saturating_sub(1);
        }
    }
}

/// A ticket given up before its turn (the fetch was cancelled) is skipped.
struct Ticket(u64, bool);

impl Drop for Ticket {
    fn drop(&mut self) {
        if !self.1
            && let Ok(mut t) = THROTTLE.lock()
        {
            t.abandoned.insert(self.0);
        }
    }
}

async fn acquire() -> Slot {
    let mut ticket = {
        let mut t = THROTTLE.lock().unwrap_or_else(|p| p.into_inner());
        t.next_ticket += 1;
        Ticket(t.next_ticket - 1, false)
    };
    loop {
        let wait = {
            let mut t = THROTTLE.lock().unwrap_or_else(|p| p.into_inner());
            while t.abandoned.first() == Some(&t.serving) {
                t.abandoned.pop_first();
                t.serving += 1;
            }
            while t.abandoned.first().is_some_and(|a| *a < t.serving) {
                t.abandoned.pop_first();
            }
            let now = Instant::now();
            if t.serving == ticket.0 && t.active < MAX_ACTIVE && now >= t.next {
                t.active += 1;
                t.serving += 1;
                t.next = now + REQUEST_GAP;
                ticket.1 = true;
                None
            } else {
                Some(
                    t.next
                        .saturating_duration_since(now)
                        .max(Duration::from_millis(30)),
                )
            }
        };
        match wait {
            None => return Slot,
            Some(wait) => tokio::time::sleep(wait).await,
        }
    }
}

/// The feed said "busy": every request waits, longer each time in a row (up to a minute).
fn back_off() {
    if let Ok(mut t) = THROTTLE.lock() {
        t.busy_streak = (t.busy_streak + 1).min(6);
        let by = Duration::from_secs(2u64 << t.busy_streak).min(Duration::from_secs(60));
        t.next = t.next.max(Instant::now() + by);
    }
}

fn answered() {
    if let Ok(mut t) = THROTTLE.lock() {
        t.busy_streak = 0;
    }
}

/// The decompressed file, `None` when the feed has none (404).
async fn download(inst: Instrument, file: File) -> Result<Option<Vec<u8>>, String> {
    let url = file.url(inst);
    let mut last_error = String::new();
    for attempt in 0..ATTEMPTS {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
        let slot = acquire().await;
        let reply = http().get(&url).send().await;
        let reply = match reply {
            Ok(reply) => reply,
            Err(err) => {
                drop(slot);
                last_error = err.to_string();
                continue;
            }
        };
        let status = reply.status();
        if !(status == reqwest::StatusCode::TOO_MANY_REQUESTS || status.is_server_error()) {
            answered();
        }
        if status == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if status == reqwest::StatusCode::TOO_MANY_REQUESTS || status.is_server_error() {
            drop(slot);
            back_off();
            last_error = format!("HTTP {status}");
            continue;
        }
        if !status.is_success() {
            return Err(format!("HTTP {status} for {url}"));
        }
        let body = match reply.bytes().await {
            Ok(body) => body,
            Err(err) => {
                drop(slot);
                last_error = err.to_string();
                continue;
            }
        };
        drop(slot);
        if body.is_empty() {
            return Ok(Some(Vec::new()));
        }
        let mut raw = Vec::with_capacity(body.len() * 6);
        return match lzma_rs::lzma_decompress(&mut std::io::Cursor::new(&body[..]), &mut raw) {
            Ok(()) => Ok(Some(raw)),
            Err(err) => Err(format!("{url}: {err}")),
        };
    }
    Err(format!("Dukascopy did not answer ({last_error})"))
}

/// Gold's day files of the complete years, packed into the program: day, week and month
/// charts of gold need no download on a new PC (the feed refuses busy addresses for a while).
fn bundled_gold_days(year: i32) -> Option<Vec<u8>> {
    #[cfg(feature = "bundled-history")]
    static PACK: &[u8] = include_bytes!("../../assets/xauusd_d1.lzma");
    #[cfg(not(feature = "bundled-history"))]
    static PACK: &[u8] = &[];
    static UNPACKED: LazyLock<Vec<u8>> = LazyLock::new(|| {
        let mut raw = Vec::new();
        let _ = lzma_rs::lzma_decompress(&mut std::io::Cursor::new(PACK), &mut raw);
        raw
    });
    let raw = &*UNPACKED;
    let mut at = 0;
    while at + 6 <= raw.len() {
        let y = i32::from(u16::from_le_bytes([raw[at], raw[at + 1]]));
        let len = u32::from_le_bytes([raw[at + 2], raw[at + 3], raw[at + 4], raw[at + 5]]) as usize;
        let body = raw.get(at + 6..at + 6 + len)?;
        if y == year {
            return Some(body.to_vec());
        }
        at += 6 + len;
    }
    None
}

async fn fetch_file(inst: Instrument, file: File) -> Loaded {
    if let Some(path) = file.cache_path(inst)
        && let Ok(raw) = std::fs::read(&path)
    {
        return Ok(Some(Arc::new(file.decode(inst, &raw))));
    }
    if inst == GOLD
        && let File::Days(year) = file
        && let Some(raw) = bundled_gold_days(year)
    {
        return Ok(Some(Arc::new(file.decode(inst, &raw))));
    }
    let raw = download(inst, file).await?;
    let now = now_ms();
    let keep = match &raw {
        // a file exists only once its period is over, so it never changes
        Some(_) => true,
        // no file long after the period ended: no data there (a holiday, before the history)
        None => file.end() + 7 * DAY_MS < now,
    };
    if keep && let Some(path) = file.cache_path(inst) {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(&path, raw.as_deref().unwrap_or_default());
    }
    Ok(raw.map(|raw| Arc::new(file.decode(inst, &raw))))
}

/// A file's bars: from memory, the data folder or the feed, each downloaded once even when
/// several charts ask at the same time.
async fn load(inst: Instrument, file: File) -> Result<Option<Arc<Vec<Bar>>>, AdapterError> {
    let key = (inst.code, file);
    let shared = {
        let mut store = store().lock().unwrap_or_else(|p| p.into_inner());
        if let Some(bars) = store.memory.get(&key) {
            return Ok(Some(Arc::clone(bars)));
        }
        if store
            .missing
            .get(&key)
            .is_some_and(|at| at.elapsed() < MISSING_RETRY)
        {
            return Ok(None);
        }
        store
            .in_flight
            .entry(key)
            .or_insert_with(|| fetch_file(inst, file).boxed().shared())
            .clone()
    };
    let result = shared.await;
    let mut store = store().lock().unwrap_or_else(|p| p.into_inner());
    store.in_flight.remove(&key);
    match result {
        Ok(Some(bars)) => {
            if store.memory.len() > 2_000 {
                store.memory.clear();
            }
            store.memory.insert(key, Arc::clone(&bars));
            Ok(Some(bars))
        }
        Ok(None) => {
            store.missing.insert(key, Instant::now());
            Ok(None)
        }
        Err(err) => {
            log::warn!("Dukascopy {} {file:?}: {err}", inst.code);
            Err(AdapterError::FetchError(crate::error::FetchError::new(
                err,
                "Dukascopy history did not load. Check logs for details.",
            )))
        }
    }
}

/// Folds time-sorted bars by `key`.
fn fold(bars: impl IntoIterator<Item = Bar>, key: impl Fn(u64) -> u64) -> Vec<Bar> {
    let mut out: Vec<Bar> = Vec::new();
    for bar in bars {
        let k = key(bar.time);
        match out.last_mut() {
            Some(last) if last.time == k => last.merge(&bar),
            _ => out.push(Bar { time: k, ..bar }),
        }
    }
    out
}

fn utc_days(mut from: u64, to: u64) -> Vec<NaiveDate> {
    let mut days = Vec::new();
    from -= from % DAY_MS;
    while from < to {
        days.push(date_of(from));
        from += DAY_MS;
    }
    days
}

/// Minute bars of `[from, to)`.
async fn minutes(inst: Instrument, from: u64, to: u64) -> Result<Vec<Bar>, AdapterError> {
    let now = now_ms();
    let to = to.min(now + MINUTE_MS);
    let days = utc_days(from.max(month_start(inst.first_year, 0)), to);
    // the files download side by side (the throttle decides how many at once)
    let per_day = futures::future::try_join_all(days.into_iter().map(|day| async move {
        let file = File::Minutes(day);
        if file.end() <= now {
            match load(inst, file).await? {
                Some(bars) => Ok(bars.to_vec()),
                // a day that just ended: its minute file comes a little later, its hours are there
                None if file.end() + 3 * DAY_MS > now => day_from_ticks(inst, day, now).await,
                None => Ok(Vec::new()),
            }
        } else {
            day_from_ticks(inst, day, now).await
        }
    }))
    .await?;
    let mut out: Vec<Bar> = per_day.into_iter().flatten().collect();
    out.retain(|b| b.time >= from && b.time < to);
    Ok(out)
}

/// Minutes of a day from its hourly tick files, then the live quotes past them.
async fn day_from_ticks(
    inst: Instrument,
    day: NaiveDate,
    now: u64,
) -> Result<Vec<Bar>, AdapterError> {
    let start = date_ms(day);
    let done_hours = (now.saturating_sub(start) / HOUR_MS).min(24) as u32;
    let mut out: BTreeMap<u64, Bar> = BTreeMap::new();
    let hours = futures::future::try_join_all(
        (0..done_hours).map(|hour| load(inst, File::Ticks(day, hour))),
    )
    .await?;
    for bars in hours.into_iter().flatten() {
        out.extend(bars.iter().map(|b| (b.time, *b)));
    }
    // the live quotes are gold's only
    if inst == GOLD
        && let Ok(live) = live().lock()
    {
        for (time, bar) in live.minutes.range(start..start + DAY_MS) {
            out.entry(*time).or_insert(*bar);
        }
    }
    Ok(out.into_values().collect())
}

/// Hour bars of `[from, to)`.
async fn hours(inst: Instrument, from: u64, to: u64) -> Result<Vec<Bar>, AdapterError> {
    let now = now_ms();
    let to = to.min(now + HOUR_MS);
    let from = from.max(month_start(inst.first_year, 0));
    let mut months = Vec::new();
    let (mut year, mut month0) = {
        let d = date_of(from);
        (d.year(), d.month0())
    };
    while month_start(year, month0) < to {
        months.push(File::Hours(year, month0));
        (year, month0) = next_month(year, month0);
    }
    let per_month = futures::future::try_join_all(months.into_iter().map(|file| async move {
        let span = (from.max(file.start()), to.min(file.end()));
        let complete = file.end() <= now;
        // long over and still no file: the feed has nothing there (before its history, a
        // closed market), not a file to rebuild from smaller ones
        let settled = file.end() + 7 * DAY_MS < now;
        Ok::<_, AdapterError>(
            match if complete {
                load(inst, file).await?
            } else {
                None
            } {
                Some(bars) => bars.to_vec(),
                None if settled => Vec::new(),
                None => {
                    let mins = minutes(inst, span.0 - span.0 % HOUR_MS, span.1)
                        .boxed()
                        .await?;
                    fold(mins, |t| t - t % HOUR_MS)
                }
            },
        )
    }))
    .await?;
    let mut out: Vec<Bar> = per_month.into_iter().flatten().collect();
    out.retain(|b| b.time >= from && b.time < to);
    Ok(out)
}

/// UTC day bars of `[from, to)`.
async fn days(inst: Instrument, from: u64, to: u64) -> Result<Vec<Bar>, AdapterError> {
    let now = now_ms();
    let to = to.min(now + DAY_MS);
    let from = from.max(month_start(inst.first_year, 0));
    let mut years = Vec::new();
    let mut year = date_of(from).year();
    while month_start(year, 0) < to {
        years.push(File::Days(year));
        year += 1;
    }
    let per_year = futures::future::try_join_all(years.into_iter().map(|file| async move {
        let span = (from.max(file.start()), to.min(file.end()));
        let complete = file.end() <= now;
        // long over and still no file: the feed has nothing there (before its history, a
        // closed market), not a file to rebuild from smaller ones
        let settled = file.end() + 7 * DAY_MS < now;
        Ok::<_, AdapterError>(
            match if complete {
                load(inst, file).await?
            } else {
                None
            } {
                Some(bars) => bars.to_vec(),
                None if settled => Vec::new(),
                None => {
                    let hrs = hours(inst, span.0 - span.0 % DAY_MS, span.1)
                        .boxed()
                        .await?;
                    fold(hrs, |t| t - t % DAY_MS)
                }
            },
        )
    }))
    .await?;
    let mut out: Vec<Bar> = per_year.into_iter().flatten().collect();
    out.retain(|b| b.time >= from && b.time < to);
    Ok(out)
}

/// The week / month a UTC day bar belongs to: Sunday's evening session opens the next week.
fn day_bar_key(tf: Timeframe, day_start: u64) -> u64 {
    let mut at = day_start + 12 * HOUR_MS;
    if date_of(day_start).weekday() == Weekday::Sun {
        at += DAY_MS;
    }
    tf.bucket_start(at)
}

/// Bars of `timeframe` keyed in `[from, to)`, the forming one included.
async fn klines(timeframe: Timeframe, from: u64, to: u64) -> Result<Vec<Kline>, AdapterError> {
    klines_in(timeframe, from, to, TradingDay::NewYorkClose).await
}

/// Bars of `timeframe` keyed in `[from, to)`, D1 on the given trading day (UTC days for a
/// symbol drawn like a crypto market, e.g. the converted CFD's history before Binance's).
pub async fn klines_in(
    timeframe: Timeframe,
    from: u64,
    to: u64,
    day: TradingDay,
) -> Result<Vec<Kline>, AdapterError> {
    klines_of(GOLD, timeframe, from, to, day).await
}

/// Bars of any instrument of the feed (see [`klines_in`]).
pub async fn klines_of(
    inst: Instrument,
    timeframe: Timeframe,
    from: u64,
    to: u64,
    day: TradingDay,
) -> Result<Vec<Kline>, AdapterError> {
    if to <= month_start(inst.first_year, 0) || from >= to {
        return Ok(Vec::new());
    }
    let bars = match timeframe {
        // the feed's day candles are UTC days: one file a year instead of twelve
        Timeframe::D1 if day == TradingDay::Utc => days(inst, from, to).await?,
        Timeframe::D1 => {
            let hrs = hours(inst, from.saturating_sub(DAY_MS), to).await?;
            fold(hrs, |t| timeframe.bucket_start_in(t, day))
        }
        Timeframe::W1 | Timeframe::MN1 => {
            let ds = days(inst, from.saturating_sub(2 * DAY_MS), to).await?;
            fold(ds, |t| day_bar_key(timeframe, t))
        }
        tf if tf.to_milliseconds() >= HOUR_MS => {
            let hrs = hours(inst, from, to).await?;
            fold(hrs, |t| tf.bucket_start(t))
        }
        tf => {
            let mins = minutes(inst, from, to).await?;
            fold(mins, |t| tf.bucket_start(t))
        }
    };
    Ok(bars
        .into_iter()
        .filter(|b| b.time >= from && b.time < to)
        .map(|b| b.to_kline_at(inst.tick))
        .collect())
}

/// Page ends at most this far apart, so every page is a few files.
fn page_span(timeframe: Timeframe) -> u64 {
    match timeframe {
        Timeframe::W1 | Timeframe::MN1 => 3 * 366 * DAY_MS,
        Timeframe::D1 => 62 * DAY_MS,
        tf if tf.to_milliseconds() >= HOUR_MS => 62 * DAY_MS,
        _ => 2 * DAY_MS,
    }
}

pub async fn fetch_klines_page(
    timeframe: Timeframe,
    from: UnixMs,
    to: UnixMs,
) -> Result<KlinePage, AdapterError> {
    if from >= to {
        return Err(AdapterError::InvalidRequest(
            "Invalid kline page range".to_string(),
        ));
    }
    let raw_end = from
        .as_u64()
        .saturating_add(page_span(timeframe))
        .min(to.as_u64());
    // end on a bar boundary, so no bar is cut between two pages
    let aligned = timeframe.bucket_start(raw_end);
    let end = if raw_end < to.as_u64() && aligned > from.as_u64() {
        aligned
    } else {
        raw_end
    };
    // nothing before the history: answer at once
    let data = if end <= month_start(GOLD.first_year, 0) {
        Vec::new()
    } else {
        klines(timeframe, from.as_u64(), end).await?
    };
    Ok(KlinePage::new(data, from, UnixMs::new(end)))
}

pub async fn fetch_klines(
    timeframe: Timeframe,
    range: Option<(UnixMs, UnixMs)>,
) -> Result<Vec<Kline>, AdapterError> {
    let (from, to) = match range {
        Some((from, to)) => (from.as_u64(), to.as_u64().saturating_add(1)),
        None => {
            let now = now_ms();
            (
                now.saturating_sub(500 * timeframe.to_milliseconds()),
                timeframe.next_bucket_start(now),
            )
        }
    };
    klines(timeframe, from, to).await
}

pub fn ticker_metadata() -> HashMap<Ticker, Option<TickerInfo>> {
    start_quotes();
    HashMap::from([(ticker(), Some(ticker_info()))])
}

/// The previous trading day's close, keyed by the current day's open; looked up in the
/// background so the watchlist row shows at once.
static PREVIOUS_CLOSE: Mutex<Option<(u64, Option<f64>)>> = Mutex::new(None);

fn previous_close(open: u64) -> Option<f64> {
    let mut slot = PREVIOUS_CLOSE.lock().unwrap_or_else(|p| p.into_inner());
    match *slot {
        Some((key, close)) if key == open => close,
        _ => {
            *slot = Some((open, None));
            tokio::spawn(async move {
                // the last bar before the open, at most a long weekend back
                if let Ok(bars) = minutes(GOLD, open.saturating_sub(4 * DAY_MS), open).await
                    && let Some(close) = bars.last().map(|b| b.close)
                {
                    let mut slot = PREVIOUS_CLOSE.lock().unwrap_or_else(|p| p.into_inner());
                    if slot.is_some_and(|(key, _)| key == open) {
                        *slot = Some((open, Some(close)));
                    }
                } else if let Ok(mut slot) = PREVIOUS_CLOSE.lock() {
                    // asked again by the next refresh
                    *slot = None;
                }
            });
            None
        }
    }
}

/// Last bid, and the change against the previous trading day's close.
pub async fn ticker_stats() -> Result<HashMap<Ticker, TickerStats>, AdapterError> {
    start_quotes();
    let now = now_ms();
    let day = TradingDay::NewYorkClose;
    let open = Timeframe::D1.bucket_open_in(Timeframe::D1.bucket_start_in(now, day), day);
    let previous = previous_close(open);
    let mut last = live().lock().ok().and_then(|l| l.quote).map(|q| q.bid);
    if last.is_none() {
        // the first quote comes within a second of the start
        for _ in 0..20 {
            tokio::time::sleep(Duration::from_millis(150)).await;
            last = live().lock().ok().and_then(|l| l.quote).map(|q| q.bid);
            if last.is_some() {
                break;
            }
        }
    }
    let last = last.or(previous).unwrap_or(0.0);
    let change = previous
        .filter(|p| *p > 0.0 && last > 0.0)
        .map_or(0.0, |p| ((last / p - 1.0) * 100.0) as f32);
    Ok(HashMap::from([(
        ticker(),
        TickerStats {
            mark_price: crate::Price::from_f64(last),
            daily_price_chg: change,
            daily_volume: Qty::ZERO,
        },
    )]))
}

// ---- live quotes (Swissquote) ----

#[derive(Debug, Clone, Copy)]
struct Quote {
    time: u64,
    bid: f64,
}

#[derive(Default)]
struct Live {
    /// Minute bars built from the quotes, the last two days.
    minutes: BTreeMap<u64, Bar>,
    quote: Option<Quote>,
}

fn live() -> &'static Mutex<Live> {
    static LIVE: LazyLock<Mutex<Live>> = LazyLock::new(Default::default);
    &LIVE
}

/// Charts streaming now (the poller runs fast while there are any).
static STREAMING: AtomicUsize = AtomicUsize::new(0);

struct Streaming;

impl Streaming {
    fn new() -> Self {
        STREAMING.fetch_add(1, Ordering::Relaxed);
        Streaming
    }
}

impl Drop for Streaming {
    fn drop(&mut self) {
        STREAMING.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Swissquote's reply: the bid of a fresh "prime" (else any) spread profile, with its time.
fn parse_quote(reply: &serde_json::Value) -> Option<Quote> {
    reply
        .as_array()?
        .iter()
        .filter_map(|platform| {
            let time = platform.get("ts")?.as_u64()?;
            let prices = platform.get("spreadProfilePrices")?.as_array()?;
            let profile = prices
                .iter()
                .find(|p| p.get("spreadProfile").and_then(|v| v.as_str()) == Some("prime"))
                .or_else(|| prices.first())?;
            let bid = profile.get("bid")?.as_f64()?;
            (bid > 0.0).then_some(Quote { time, bid })
        })
        .max_by_key(|q| q.time)
}

fn on_quote(quote: Quote, now: u64) {
    let Ok(mut live) = live().lock() else {
        return;
    };
    let changed = live
        .quote
        .is_none_or(|q| q.bid != quote.bid || q.time != quote.time);
    live.quote = Some(quote);
    // a quote of a closed market is no bar
    if !changed || now.saturating_sub(quote.time) > STALE_QUOTE_MS {
        return;
    }
    let minute = quote.time - quote.time % MINUTE_MS;
    let tick = Bar {
        time: minute,
        open: quote.bid,
        high: quote.bid,
        low: quote.bid,
        close: quote.bid,
        volume: LIVE_TICK_VOLUME,
    };
    live.minutes
        .entry(minute)
        .and_modify(|bar| bar.merge(&tick))
        .or_insert(tick);
    let keep_from = now.saturating_sub(2 * DAY_MS);
    live.minutes = live.minutes.split_off(&keep_from);
}

/// Polls Swissquote's public gold quote on its own thread.
pub fn start_quotes() {
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        let _ = std::thread::Builder::new()
            .name("vaynex-gold-spot".into())
            .spawn(|| {
                let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    return;
                };
                let client = reqwest::Client::builder()
                    .timeout(Duration::from_secs(8))
                    .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) VAYNEX")
                    .build()
                    .unwrap_or_default();
                let mut logged = false;
                loop {
                    let started = Instant::now();
                    let reply = runtime.block_on(async {
                        client
                            .get(QUOTES_URL)
                            .send()
                            .await
                            .ok()?
                            .json::<serde_json::Value>()
                            .await
                            .ok()
                    });
                    if let Some(quote) = reply.as_ref().and_then(parse_quote) {
                        if !logged {
                            log::info!("XAUUSD (spot): live Swissquote bid {}", quote.bid);
                            logged = true;
                        }
                        on_quote(quote, now_ms());
                    }
                    let every = if STREAMING.load(Ordering::Relaxed) > 0 {
                        POLL_STREAMING
                    } else {
                        POLL_IDLE
                    };
                    std::thread::sleep(every.saturating_sub(started.elapsed()));
                }
            });
    });
}

fn kline_scope(streams: &[(TickerInfo, Timeframe)]) -> Arc<[StreamKind]> {
    streams
        .iter()
        .map(|(ticker_info, timeframe)| StreamKind::Kline {
            ticker_info: *ticker_info,
            timeframe: *timeframe,
        })
        .collect::<Vec<_>>()
        .into()
}

/// The forming bar of each stream, sent whenever it changes (checked every second).
pub fn connect_kline_stream(streams: Vec<(TickerInfo, Timeframe)>) -> BoxStream<'static, Event> {
    start_quotes();
    let scope = kline_scope(&streams);
    let connected = stream::once(async move { vec![Event::Connected(scope)] });
    let updates = stream::unfold(
        (
            streams,
            HashMap::<Timeframe, Kline>::new(),
            Streaming::new(),
            true,
        ),
        |(streams, mut sent, guard, first)| async move {
            if !first {
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            let now = now_ms();
            let mut events = Vec::new();
            for (info, tf) in &streams {
                let key = tf.bucket_start_in(now, TradingDay::NewYorkClose);
                let next = tf.next_bucket_start(key);
                let Ok(bars) = klines(*tf, key, next).await else {
                    continue;
                };
                let Some(bar) = bars.last().copied() else {
                    continue;
                };
                if sent.get(tf) != Some(&bar) {
                    sent.insert(*tf, bar);
                    events.push(Event::KlineReceived(
                        StreamKind::Kline {
                            ticker_info: *info,
                            timeframe: *tf,
                        },
                        bar,
                    ));
                }
            }
            Some((events, (streams, sent, guard, false)))
        },
    );
    connected.chain(updates).flat_map(stream::iter).boxed()
}

/// Quotes have no trade prints or book: the stream only says it is there.
pub fn idle_stream(scope: Arc<[StreamKind]>) -> BoxStream<'static, Event> {
    stream::once(async move { Event::Connected(scope) })
        .chain(stream::pending())
        .boxed()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(secs: u32, o: u32, c: u32, l: u32, h: u32, v: f32) -> Vec<u8> {
        [secs, o, c, l, h]
            .iter()
            .flat_map(|x| x.to_be_bytes())
            .chain(v.to_be_bytes())
            .collect()
    }

    #[test]
    #[cfg(feature = "bundled-history")]
    fn gold_days_are_packed() {
        let raw = bundled_gold_days(2015).unwrap();
        let bars = decode_candles(&raw, month_start(2015, 0), GOLD.point);
        assert!(bars.len() > 250);
        // gold traded near 1180-1300 in 2015
        assert!(bars.iter().all(|b| b.close > 1000.0 && b.close < 1400.0));
        assert!(bundled_gold_days(2003).is_some() && bundled_gold_days(1990).is_none());
    }

    #[test]
    fn candles_decode_and_skip_closed_slots() {
        let mut raw = record(0, 2_625_098, 2_623_555, 2_621_475, 2_626_005, 0.77);
        raw.extend(record(
            86_400, 2_623_655, 2_623_655, 2_623_655, 2_623_655, 0.0,
        ));
        let bars = decode_candles(&raw, 1_000, 0.001);
        assert_eq!(bars.len(), 1);
        let b = bars[0];
        assert_eq!(b.time, 1_000);
        assert!((b.open - 2625.098).abs() < 1e-9);
        assert!((b.close - 2623.555).abs() < 1e-9);
        assert!((b.low - 2621.475).abs() < 1e-9);
        assert!((b.high - 2626.005).abs() < 1e-9);
    }

    #[test]
    fn ticks_fold_into_minutes() {
        let tick = |ms: u32, bid: u32| -> Vec<u8> {
            [ms, bid + 300, bid]
                .iter()
                .flat_map(|x| x.to_be_bytes())
                .chain(1.0f32.to_be_bytes())
                .chain(2.0f32.to_be_bytes())
                .collect()
        };
        let mut raw = tick(100, 4_000_000);
        raw.extend(tick(30_000, 4_001_000));
        raw.extend(tick(59_999, 3_999_000));
        raw.extend(tick(60_000, 4_002_000));
        let bars = decode_ticks(&raw, 3_600_000, 0.001);
        assert_eq!(bars.len(), 2);
        assert_eq!(bars[0].time, 3_600_000);
        assert!((bars[0].open - 4000.0).abs() < 1e-9);
        assert!((bars[0].high - 4001.0).abs() < 1e-9);
        assert!((bars[0].low - 3999.0).abs() < 1e-9);
        assert!((bars[0].close - 3999.0).abs() < 1e-9);
        assert_eq!(bars[1].time, 3_660_000);
    }

    #[test]
    fn urls_count_months_from_zero() {
        let d = NaiveDate::from_ymd_opt(2026, 11, 19).unwrap();
        assert_eq!(
            File::Minutes(d).url(GOLD),
            format!("{FEED_ROOT}/XAUUSD/2026/10/19/BID_candles_min_1.bi5")
        );
        assert_eq!(
            File::Hours(2026, 0).url(GOLD),
            format!("{FEED_ROOT}/XAUUSD/2026/00/BID_candles_hour_1.bi5")
        );
        assert_eq!(
            File::Ticks(d, 7).url(GOLD),
            format!("{FEED_ROOT}/XAUUSD/2026/10/19/07h_ticks.bi5")
        );
        assert_eq!(File::Hours(2025, 11).end(), month_start(2026, 0));
    }

    #[test]
    fn sunday_session_opens_the_next_week() {
        let ms = |y, m, d| date_ms(NaiveDate::from_ymd_opt(y, m, d).unwrap());
        // Sunday 2026-11-15 belongs to the week of Monday 2026-11-16
        assert_eq!(
            day_bar_key(Timeframe::W1, ms(2026, 11, 15)),
            ms(2026, 11, 16)
        );
        assert_eq!(
            day_bar_key(Timeframe::W1, ms(2026, 11, 13)),
            ms(2026, 11, 9)
        );
        // Sunday 2026-11-01 opens November's first week, and a month ending on a Sunday
        // (2026-05-31) hands that session to June
        assert_eq!(day_bar_key(Timeframe::MN1, ms(2026, 5, 31)), ms(2026, 6, 1));
        assert_eq!(day_bar_key(Timeframe::MN1, ms(2026, 4, 30)), ms(2026, 4, 1));
    }

    #[test]
    fn swissquote_quote() {
        let reply: serde_json::Value = serde_json::from_str(
            r#"[{"topo":{"platform":"SwissquoteLtd"},"spreadProfilePrices":[
            {"spreadProfile":"premium","bid":3870.104,"ask":3870.766},
            {"spreadProfile":"prime","bid":3870.118,"ask":3870.752}],"ts":1794932194868}]"#,
        )
        .unwrap();
        let q = parse_quote(&reply).unwrap();
        assert_eq!(q.bid, 3870.118);
        assert_eq!(q.time, 1_794_932_194_868);
    }

    /// Downloads from the live feed: `cargo test -p flowsurface-exchange -- --ignored dukascopy`.
    #[tokio::test]
    #[ignore = "network"]
    async fn dukascopy_live_history() {
        super::super::set_data_dir(std::env::temp_dir().join("vaynex-dukascopy-test"));
        for tf in [
            Timeframe::M1,
            Timeframe::H1,
            Timeframe::D1,
            Timeframe::W1,
            Timeframe::MN1,
        ] {
            let started = Instant::now();
            let bars = fetch_klines(tf, None).await.unwrap();
            println!(
                "{tf}: {} bars in {:?}, first {:?}, last {:?}",
                bars.len(),
                started.elapsed(),
                bars.first(),
                bars.last()
            );
            assert!(!bars.is_empty(), "{tf}");
        }
    }
}
