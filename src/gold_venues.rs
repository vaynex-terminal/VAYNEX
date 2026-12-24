//! Merged gold flow: the gold perpetuals of other exchanges add their trades to the XAUUSD
//! CFD's footprint, to the Gold Plans' flow, to its Volume, Relative Volume and CVD (a switch in Settings > Data) and to
//! its Bookmap's trade bubbles, volume strip, volume profile and CVD. Candles, the order book,
//! every other indicator (zones...) and the saved history stay Binance's.
//!
//! Each venue is listened to on its own public trade feed (`extra_venues`). Its price is put on
//! Binance XAUUSDT's level by the gap between the two (an average over about 30 s of
//! Binance's last trade minus the venue's trade), then on the CFD's level (`on_cfd_level`).
//! An added trade is held inside its candle's low..high (Bookmap: its column's quotes and own
//! trades), so a stray print never draws outside the market.
//!
//! Every live trade is recorded (`market cache/gold_venues/<venue>/<day>.bin`, 60 days); past
//! trades come from the venues themselves (`gold_venue_archive`), up to 14 days back.
//!
//! The US100 CFD does the same with Hyperliquid's XYZ100 perpetual (`Market::Us100`) on Binance
//! QQQUSDT's level: its price is divided by the CFD's ratio first, its size is in QQQ shares.
//! Measured on 2026-12-22 (median of 14 days, $ per day): QQQUSDT 437 M, XYZ100 446 M.
//!
//! Volumes measured on 2026-12-22 (median of 14 days, $ per day): Binance XAUUSDT 1,950 M,
//! Gate 335 M, Bitget 272 M, OKX 254 M, Bybit 181 M, Binance PAXG perp 49 M, Hyperliquid
//! xyz:GOLD 37 M; CME GC about 46,000 M. All of crypto together is some 7% of CME.

use exchange::adapter::Venue;
use exchange::adapter::extra_venues::{self, ExtraEvent, ExtraTrade, ExtraVenue};
use exchange::unit::{Price, Qty};
use exchange::{Trade, UnixMs};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, RwLock};
use std::time::{Duration, Instant};

/// The CFD whose charts take a venue's trades.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Market {
    Gold,
    Us100,
}

impl Market {
    /// The market of a chart that merges other venues' trades.
    pub fn of(ticker: &exchange::Ticker) -> Option<Self> {
        use exchange::adapter::{convert, convert_us100};
        if convert::is_gold(ticker) {
            Some(Self::Gold)
        } else {
            convert_us100::is_convert(ticker).then_some(Self::Us100)
        }
    }

    /// Its reference on Binance USD-M.
    pub fn binance(self) -> &'static str {
        match self {
            Self::Gold => "XAU",
            Self::Us100 => "QQQ",
        }
    }

    /// How `extra_venues` calls it.
    fn asset(self) -> &'static str {
        match self {
            Self::Gold => "GOLD",
            Self::Us100 => "US100",
        }
    }
}

pub struct VenueDef {
    pub market: Market,
    pub key: &'static str,
    pub name: &'static str,
    /// Its logo in the icon font, for the tape (None: not in it).
    pub logo: Option<Venue>,
    pub venue: ExtraVenue,
    pub default_on: bool,
}

pub const VENUES: [VenueDef; 7] = [
    VenueDef {
        market: Market::Gold,
        key: "gate",
        name: "Gate XAU perp",
        logo: None,
        venue: ExtraVenue::GatePerp,
        default_on: true,
    },
    VenueDef {
        market: Market::Gold,
        key: "bitget",
        name: "Bitget XAU perp",
        logo: None,
        venue: ExtraVenue::BitgetPerp,
        default_on: true,
    },
    VenueDef {
        market: Market::Gold,
        key: "okx",
        name: "OKX XAU perp",
        logo: Some(Venue::Okex),
        venue: ExtraVenue::OkxPerp,
        default_on: true,
    },
    VenueDef {
        market: Market::Gold,
        key: "bybit",
        name: "Bybit XAU perp",
        logo: Some(Venue::Bybit),
        venue: ExtraVenue::BybitPerp,
        default_on: true,
    },
    VenueDef {
        market: Market::Gold,
        key: "hyperliquid",
        name: "Hyperliquid GOLD",
        logo: Some(Venue::Hyperliquid),
        venue: ExtraVenue::HyperliquidPerp,
        default_on: false,
    },
    VenueDef {
        market: Market::Gold,
        key: "binance_paxg",
        name: "Binance PAXG perp",
        logo: Some(Venue::Binance),
        venue: ExtraVenue::BinancePerp,
        default_on: false,
    },
    VenueDef {
        market: Market::Us100,
        key: "xyz100",
        name: "Hyperliquid XYZ100",
        logo: Some(Venue::Hyperliquid),
        venue: ExtraVenue::HyperliquidPerp,
        default_on: true,
    },
];

/// A venue's trade in the reference's units: XYZ100 is quoted in index points, QQQUSDT in QQQ.
pub fn in_reference_units(index: usize, price: f64, coin: f64, time: u64) -> (f64, f64) {
    match VENUES[index].market {
        Market::Gold => (price, coin),
        Market::Us100 => {
            let ratio = exchange::adapter::convert_us100::ratio_at(time);
            (price / ratio, coin * ratio)
        }
    }
}

/// Over this long the venue - Binance gap is averaged.
const GAP_TAU_MS: f64 = 30_000.0;
/// Samples before a venue's trades are used (its gap is known by then).
const GAP_WARMUP: u32 = 30;
/// A trade further than this from Binance (after the gap) is a stray print: not used.
pub const STRAY: f64 = 0.004;
/// Binance's last trade is a usable reference this long.
const REF_FRESH_MS: u64 = 3_000;
pub const KEEP_DAYS: u64 = 60;
pub const DAY_MS: u64 = 86_400_000;
/// time u64, raw price f64, Binance-level price f64 (NaN: gap not known yet), oz f32, sell u8
pub const RECORD: usize = 29;

// ---- settings ---------------------------------------------------------------------------

fn settings_file() -> PathBuf {
    data::data_path(Some("gold_venues.json"))
}

fn settings() -> &'static RwLock<[bool; VENUES.len()]> {
    static ON: std::sync::OnceLock<RwLock<[bool; VENUES.len()]>> = std::sync::OnceLock::new();
    ON.get_or_init(|| {
        let saved: serde_json::Value = std::fs::read_to_string(settings_file())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        data::chart::venue_span::set_in_volume(saved["volume_and_cvd"].as_bool().unwrap_or(true));
        RwLock::new(std::array::from_fn(|i| {
            saved[VENUES[i].key]
                .as_bool()
                .unwrap_or(VENUES[i].default_on)
        }))
    })
}

/// Counts the changes of the venues turned on: charts then drop the merged trades and read
/// the recordings again.
static GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn generation() -> u64 {
    GENERATION.load(std::sync::atomic::Ordering::Relaxed)
}

/// The charts read the trades again.
pub fn changed() {
    GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// The spans past trades came in for, in order.
static ARRIVALS: Mutex<Vec<(Market, u64, u64)>> = Mutex::new(Vec::new());

/// Past trades of this span were stored.
pub fn arrived(market: Market, span: (u64, u64)) {
    if let Ok(mut all) = ARRIVALS.lock() {
        all.push((market, span.0, span.1));
    }
}

/// The market's spans stored since `seen` arrivals of it, and how many there are now.
pub fn arrivals(market: Market, seen: u64) -> (Vec<(u64, u64)>, u64) {
    ARRIVALS.lock().map_or((Vec::new(), seen), |all| {
        let own = || all.iter().filter(|a| a.0 == market).map(|a| (a.1, a.2));
        (own().skip(seen as usize).collect(), own().count() as u64)
    })
}

pub fn is_on(index: usize) -> bool {
    settings().read().is_ok_and(|on| on[index])
}

pub fn set_on(index: usize, on: bool) {
    let Ok(mut all) = settings().write() else {
        return;
    };
    all[index] = on;
    save(&all);
    changed();
}

/// Whether Volume, Relative Volume and CVD count these venues too.
pub fn in_volume() -> bool {
    let _ = settings();
    data::chart::venue_span::in_volume()
}

pub fn set_in_volume(on: bool) {
    let Ok(all) = settings().read() else {
        return;
    };
    data::chart::venue_span::set_in_volume(on);
    save(&all);
    changed();
}

fn save(all: &[bool; VENUES.len()]) {
    let mut json: serde_json::Map<String, serde_json::Value> = VENUES
        .iter()
        .zip(all.iter())
        .map(|(def, on)| (def.key.to_owned(), (*on).into()))
        .collect();
    json.insert(
        "volume_and_cvd".to_owned(),
        data::chart::venue_span::in_volume().into(),
    );
    if let Err(e) = std::fs::write(settings_file(), serde_json::Value::Object(json).to_string()) {
        log::warn!("gold venues: settings not saved: {e}");
    }
}

/// The market's venues to listen to now.
pub fn wanted(market: Market) -> Vec<usize> {
    (0..VENUES.len())
        .filter(|&i| VENUES[i].market == market && is_on(i))
        .collect()
}

// ---- status -----------------------------------------------------------------------------

fn statuses() -> &'static Mutex<[String; VENUES.len()]> {
    static S: std::sync::OnceLock<Mutex<[String; VENUES.len()]>> = std::sync::OnceLock::new();
    S.get_or_init(|| Mutex::new(std::array::from_fn(|_| "off".to_owned())))
}

fn set_status(index: usize, status: impl Into<String>) {
    if let Ok(mut s) = statuses().lock() {
        s[index] = status.into();
    }
}

/// One line per venue for Settings.
pub fn status(index: usize) -> String {
    if !is_on(index) {
        return "off".to_owned();
    }
    let live = statuses()
        .lock()
        .map(|s| s[index].clone())
        .unwrap_or_default();
    match crate::gold_venue_archive::progress(index) {
        Some(history) => history,
        None => live,
    }
}

// ---- Binance reference ------------------------------------------------------------------

/// Binance's last trade of each market: (exchange time, price, when received).
static REFERENCE: [Mutex<Option<(u64, f64, Instant)>>; 2] = [Mutex::new(None), Mutex::new(None)];

fn start_reference(market: Market) {
    static STARTED: [std::sync::Once; 2] = [std::sync::Once::new(), std::sync::Once::new()];
    STARTED[market as usize].call_once(|| {
        tokio::spawn(async move {
            use iced::futures::StreamExt;
            let mut events = Box::pin(extra_venues::trades(
                ExtraVenue::BinancePerp,
                market.binance().to_owned(),
            ));
            while let Some(event) = events.next().await {
                if let ExtraEvent::Trades(trades) = event
                    && let Some(last) = trades.iter().max_by_key(|t| t.time)
                    && let Ok(mut r) = REFERENCE[market as usize].lock()
                {
                    *r = Some((last.time, last.price, Instant::now()));
                }
            }
        });
    });
}

/// Binance's price at about `time`, if its feed is live.
fn reference_at(market: Market, time: u64) -> Option<f64> {
    let (at, price, received) = (*REFERENCE[market as usize].lock().ok()?)?;
    (received.elapsed() < Duration::from_millis(REF_FRESH_MS) && at.abs_diff(time) <= REF_FRESH_MS)
        .then_some(price)
}

// ---- gap ----------------------------------------------------------------------------------

/// Binance minus venue, averaged over time.
#[derive(Default)]
struct Gap {
    value: f64,
    at: u64,
    samples: u32,
}

impl Gap {
    fn observe(&mut self, time: u64, diff: f64, price: f64) {
        if self.samples >= GAP_WARMUP && (diff - self.value).abs() > price * STRAY {
            return;
        }
        if self.samples == 0 {
            self.value = diff;
        } else {
            let dt = time.saturating_sub(self.at) as f64;
            let k = 1.0 - (-dt / GAP_TAU_MS).exp();
            // the first samples are a plain average; later no single trade moves it much, not
            // even after a pause
            let k = if self.samples < GAP_WARMUP {
                1.0 / f64::from(self.samples + 1)
            } else {
                k.clamp(0.0, 0.2)
            };
            self.value += (diff - self.value) * k;
        }
        self.at = time;
        self.samples = self.samples.saturating_add(1);
    }

    fn ready(&self) -> Option<f64> {
        (self.samples >= GAP_WARMUP).then_some(self.value)
    }
}

// ---- recording --------------------------------------------------------------------------

pub fn root() -> PathBuf {
    data::market_cache_path("gold_venues/")
}

pub fn venue_dir(root: &std::path::Path, index: usize) -> PathBuf {
    root.join(VENUES[index].key)
}

pub fn day_name(day: u64) -> String {
    chrono::DateTime::from_timestamp_millis((day * DAY_MS) as i64)
        .map(|t| t.format("%Y%m%d.bin").to_string())
        .unwrap_or_default()
}

struct Recorder {
    root: PathBuf,
    index: usize,
    day: u64,
    out: Option<std::io::BufWriter<std::fs::File>>,
    flushed: Instant,
}

impl Recorder {
    fn new(root: PathBuf, index: usize) -> Self {
        prune(&root, index);
        Recorder {
            root,
            index,
            day: 0,
            out: None,
            flushed: Instant::now(),
        }
    }

    fn write(&mut self, t: &ExtraTrade, level: Option<f64>) {
        let day = t.time / DAY_MS;
        if day != self.day || self.out.is_none() {
            if let Some(out) = self.out.as_mut() {
                let _ = out.flush();
            }
            let dir = venue_dir(&self.root, self.index);
            let _ = std::fs::create_dir_all(&dir);
            self.out = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(dir.join(day_name(day)))
                .ok()
                .map(std::io::BufWriter::new);
            self.day = day;
        }
        let Some(out) = self.out.as_mut() else {
            return;
        };
        let _ = out.write_all(&row(t.time, t.price, level, t.coin, t.is_sell));
        if self.flushed.elapsed() >= Duration::from_secs(2) {
            let _ = out.flush();
            self.flushed = Instant::now();
        }
    }

    fn flush(&mut self) {
        if let Some(out) = self.out.as_mut() {
            let _ = out.flush();
        }
    }
}

fn prune(root: &std::path::Path, index: usize) {
    let today = exchange::clock::now_ms() / DAY_MS;
    let oldest = day_name(today.saturating_sub(KEEP_DAYS));
    let Ok(dir) = std::fs::read_dir(venue_dir(root, index)) else {
        return;
    };
    for item in dir.flatten() {
        let name = item.file_name().to_string_lossy().into_owned();
        if name.ends_with(".bin") && name.len() == oldest.len() && name < oldest {
            let _ = std::fs::remove_file(item.path());
        }
    }
}

/// A recorded or live trade as the chart takes it: Binance XAUUSDT's level, size in the
/// chart's unit (oz, or $ when Settings shows sizes in the quote currency).
fn to_trade(time: u64, level: f64, coin: f64, is_sell: bool) -> Trade {
    let qty = if exchange::unit::qty::volume_size_unit() == exchange::SizeUnit::Quote {
        coin * level
    } else {
        coin
    };
    Trade {
        aggregate_id: 0,
        time: UnixMs::new(time),
        is_sell,
        price: Price::from_f64(level),
        qty: Qty::from_f64(qty),
    }
}

/// One stored trade.
pub fn row(time: u64, price: f64, level: Option<f64>, oz: f64, is_sell: bool) -> [u8; RECORD] {
    let mut row = [0u8; RECORD];
    row[0..8].copy_from_slice(&time.to_le_bytes());
    row[8..16].copy_from_slice(&price.to_le_bytes());
    row[16..24].copy_from_slice(&level.unwrap_or(f64::NAN).to_le_bytes());
    row[24..28].copy_from_slice(&(oz as f32).to_le_bytes());
    row[28] = u8::from(is_sell);
    row
}

/// A stored trade: time, price, level (NaN: not known), size, sold.
pub fn unrow(row: &[u8]) -> (u64, f64, f64, f64, bool) {
    let f8 = |a: usize| f64::from_le_bytes(row[a..a + 8].try_into().unwrap_or_default());
    let time = u64::from_le_bytes(row[0..8].try_into().unwrap_or_default());
    let coin = f32::from_le_bytes(row[24..28].try_into().unwrap_or_default());
    (time, f8(8), f8(16), f64::from(coin), row[28] != 0)
}

/// The stored trades of the venues turned on, in [from, to] (Binance's level). Before
/// `detail_from` one buy and one sell per minute stand for all of it (enough for a bar's
/// volume, a hundredth of the trades).
pub fn load(market: Market, from: u64, to: u64, detail_from: u64) -> Vec<Trade> {
    load_in(&root(), &wanted(market), from, to, detail_from)
}

pub fn load_in(
    root: &std::path::Path,
    venues: &[usize],
    from: u64,
    to: u64,
    detail_from: u64,
) -> Vec<Trade> {
    const MINUTE_MS: u64 = 60_000;
    let mut out = Vec::new();
    // (minute, sell) -> (oz, oz * level)
    let mut sums: std::collections::BTreeMap<(u64, bool), (f64, f64)> = Default::default();
    if from > to {
        return out;
    }
    for &index in venues {
        for day in from / DAY_MS..=to / DAY_MS {
            let (history, held) = crate::gold_venue_archive::read_day(root, index, day);
            let recorded = std::fs::File::open(venue_dir(root, index).join(day_name(day)))
                .and_then(|file| {
                    let len = file.metadata()?.len();
                    data::background::read_stored(file, len)
                })
                .unwrap_or_default();
            for (rows, live) in [(&history, false), (&recorded, true)] {
                if from.max(detail_from) <= day * DAY_MS && to >= (day + 1) * DAY_MS - 1 {
                    // a whole day in detail: exactly as many as can come
                    out.reserve_exact(rows.len() / RECORD);
                }
                for row in rows.chunks_exact(RECORD) {
                    let (time, _, level, coin, is_sell) = unrow(row);
                    if time < from || time > to || !level.is_finite() || coin <= 0.0 {
                        continue;
                    }
                    // what the venue itself gave replaces the recording
                    if live && held.iter().any(|(a, b)| (a..=b).contains(&&time)) {
                        continue;
                    }
                    if time < detail_from {
                        let sum = sums.entry((time / MINUTE_MS, is_sell)).or_default();
                        sum.0 += coin;
                        sum.1 += coin * level;
                    } else {
                        out.push(to_trade(time, level, coin, is_sell));
                    }
                }
            }
        }
    }
    out.extend(sums.into_iter().map(|((minute, is_sell), (oz, value))| {
        to_trade((minute * MINUTE_MS).max(from), value / oz, oz, is_sell)
    }));
    out.sort_by_key(|t| t.time);
    out
}

/// How a candle chart wants a load: by its bars (`VenueBars`).
#[derive(Debug, Clone, Copy)]
pub struct Shape {
    pub ticker: exchange::TickerInfo,
    pub timeframe: exchange::Timeframe,
    pub step: exchange::unit::PriceStep,
}

/// A load for a chart: on Binance's level, or grouped by the chart's bars on the CFD's.
#[derive(Clone)]
pub enum Load {
    Trades(Vec<Trade>),
    Bars(data::chart::kline::VenueBars),
}

impl Load {
    pub fn is_empty(&self) -> bool {
        match self {
            Self::Trades(trades) => trades.is_empty(),
            Self::Bars(bars) => bars.is_empty(),
        }
    }
}

impl std::fmt::Debug for Load {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Trades(trades) => write!(f, "{} trades", trades.len()),
            Self::Bars(bars) => bars.fmt(f),
        }
    }
}

/// `load`, made ready for the chart: grouping up to a million trades a day would hold up the
/// window. Runs in the background. With how many trades it was.
pub fn load_for(
    market: Market,
    from: u64,
    to: u64,
    detail_from: u64,
    shape: Option<Shape>,
) -> (usize, Load) {
    let trades = load(market, from, to, detail_from);
    let count = trades.len();
    let Some(shape) = shape else {
        return (count, Load::Trades(trades));
    };
    let trades = on_cfd_level(&shape.ticker, &trades);
    let day = shape.ticker.exchange().trading_day();
    let bars = data::chart::kline::VenueBars::gather(&trades, shape.timeframe, day, shape.step);
    (count, Load::Bars(bars))
}

/// Trades on Binance's level moved to the CFD's, on its tick grid.
pub fn on_cfd_level(info: &exchange::TickerInfo, trades: &[Trade]) -> Vec<Trade> {
    let mut trades = exchange::adapter::convert::shift_trades(info, trades.iter().copied());
    for trade in &mut trades {
        trade.price = trade.price.round_to_min_tick(info.min_ticksize);
    }
    trades
}

// ---- stream -------------------------------------------------------------------------------

/// Listens to venue `index` and yields its trades on Binance's level, a few times a second.
pub fn stream(index: usize) -> impl iced::futures::Stream<Item = Vec<Trade>> {
    iced::stream::channel(
        8,
        async move |mut output: iced::futures::channel::mpsc::Sender<Vec<Trade>>| {
            use iced::futures::{SinkExt, StreamExt};
            let Some(def) = VENUES.get(index) else {
                return;
            };
            start_reference(def.market);
            set_status(index, "connecting…");
            let mut recorder = Recorder::new(root(), index);
            let mut events = Box::pin(extra_venues::trades(
                def.venue,
                def.market.asset().to_owned(),
            ));
            let mut gap = Gap::default();
            let mut connected_at = 0u64;
            // since when every trade was recorded with its level (0 = not now)
            let mut live_since = 0u64;
            crate::gold_venue_archive::set_live_since(index, 0);
            let mut pending = Vec::new();
            let mut last_send = Instant::now();
            let mut volume = 0.0;
            let mut logged = Instant::now();
            while let Some(event) = events.next().await {
                match event {
                    ExtraEvent::Connected => {
                        connected_at = exchange::clock::now_ms();
                        set_status(index, "connected, waiting for trades");
                    }
                    ExtraEvent::NotListed => set_status(index, "not listed"),
                    ExtraEvent::Disconnected(why) => {
                        recorder.flush();
                        live_since = 0;
                        crate::gold_venue_archive::set_live_since(index, 0);
                        log::warn!("gold venues: {} disconnected: {why}", def.name);
                        set_status(index, format!("reconnecting ({why})"));
                    }
                    ExtraEvent::Trades(trades) => {
                        for t in &trades {
                            // trades from before the subscription (a snapshot) were not live
                            if t.time + 2_000 < connected_at || t.coin <= 0.0 || t.price <= 0.0 {
                                continue;
                            }
                            let (price, coin) = in_reference_units(index, t.price, t.coin, t.time);
                            let t = &ExtraTrade { price, coin, ..*t };
                            let binance = reference_at(def.market, t.time);
                            if let Some(binance) = binance {
                                gap.observe(t.time, binance - t.price, t.price);
                            }
                            let level = gap.ready().map(|g| t.price + g).filter(|level| {
                                binance.is_none_or(|b| (level - b).abs() <= b * STRAY)
                            });
                            recorder.write(t, level);
                            if live_since == 0 && level.is_some() {
                                live_since = t.time;
                                crate::gold_venue_archive::set_live_since(index, live_since);
                            }
                            if let Some(level) = level {
                                volume += t.coin;
                                pending.push(to_trade(t.time, level, t.coin, t.is_sell));
                            }
                        }
                        if gap.ready().is_some() {
                            set_status(index, format!("live, {:+.2} vs Binance", gap.value));
                        } else {
                            set_status(index, "live, measuring the gap to Binance");
                        }
                        if !pending.is_empty() && last_send.elapsed() >= Duration::from_millis(300)
                        {
                            last_send = Instant::now();
                            if output.send(std::mem::take(&mut pending)).await.is_err() {
                                recorder.flush();
                                return;
                            }
                        }
                        if logged.elapsed() >= Duration::from_secs(600) {
                            log::info!(
                                "gold venues: {} {volume:.1} in 10 min, gap {:+.2}",
                                def.name,
                                gap.value
                            );
                            volume = 0.0;
                            logged = Instant::now();
                        }
                    }
                }
            }
            recorder.flush();
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gap_settles_and_skips_strays() {
        let mut gap = Gap::default();
        for i in 0..40u64 {
            gap.observe(i * 100, 1.0 + if i % 2 == 0 { 0.1 } else { -0.1 }, 4000.0);
        }
        let g = gap.ready().expect("warm");
        assert!((g - 1.0).abs() < 0.15, "{g}");
        gap.observe(5_000, 100.0, 4000.0);
        assert!((gap.value - g).abs() < 1e-9);
    }

    #[test]
    fn record_rows_read_back() {
        let dir = std::env::temp_dir().join(format!("vaynex-gv-{}", std::process::id()));
        let mut rec = Recorder::new(dir.clone(), 0);
        let t = ExtraTrade {
            time: 1_797_900_000_000,
            price: 4400.5,
            coin: 2.0,
            is_sell: true,
        };
        rec.write(&t, Some(4401.0));
        rec.write(
            &ExtraTrade {
                time: t.time + 1,
                ..t
            },
            None,
        );
        rec.flush();
        drop(rec);
        let got = load_in(&dir, &[0], t.time - 10, t.time + 10, 0);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(got.len(), 1);
        assert!(got[0].is_sell);
        assert!((got[0].price.to_f64() - 4401.0).abs() < 1e-6);
    }
}
