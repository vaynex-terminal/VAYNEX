//! The candles of each chart (market + time frame) on disk, so a chart opens painted from the
//! cache at once and then only tops up the bars since it was saved (TradingView does the same).
//!
//! `kline_cache/<market>_<timeframe>.bin`: `VXK1`, the XAUUSD CFD offset when saved (f64), the
//! bar count (u32), then per bar time (u64), open / high / low / close (f64), and the volume
//! (u8 0 = total, 1 = buy / sell, then one or two f64). The newest bar of a chart is left out
//! (it was still forming). A cached XAUUSD CFD bar from Binance moves with the offset since.

use data::chart::kline::fetch_plan::CACHED_KLINE_BARS;
use exchange::adapter::convert;
use exchange::unit::price::Price;
use exchange::unit::qty::Qty;
use exchange::{Kline, TickerInfo, Timeframe, Volume};
use std::collections::{BTreeMap, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Instant;

const MAGIC: &[u8; 4] = b"VXK1";
/// Converted symbols since 0.12.96: Binance-era prices stored without the CFD offset, which is
/// added back per bar from the offset recorded for its time.
const MAGIC_RAW: &[u8; 4] = b"VXK2";

fn path(info: &TickerInfo, timeframe: Timeframe) -> PathBuf {
    let (symbol, _) = info.ticker.to_full_symbol_and_type();
    // the enum name: "1m" and "1M" are one file name on Windows
    let safe: String = format!("{:?}_{symbol}_{timeframe:?}", info.ticker.exchange)
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    data::market_cache_path("kline_cache").join(format!("{safe}.bin"))
}

/// Present once the cached bars of a converted symbol were read again from the exchange.
/// Versions before 0.12.111 kept some of them up to half a dollar off, or without a wick.
fn repaired_mark(info: &TickerInfo, timeframe: Timeframe) -> PathBuf {
    path(info, timeframe).with_extension("checked1")
}

/// Where a top-up that would start at `from` has to start: once per symbol and time frame at
/// the first cached bar that came from the exchange, so that it reads all of them again.
pub fn repair_from(
    info: &TickerInfo,
    timeframe: Timeframe,
    from: exchange::UnixMs,
) -> exchange::UnixMs {
    if !convert::is_convert(&info.ticker) {
        return from;
    }
    let known = repairs()
        .lock()
        .ok()
        .and_then(|known| known.get(&path(info, timeframe)).copied());
    known
        .unwrap_or_else(|| look_up_repair(info, timeframe))
        .map_or(from, |first| first.min(from))
}

/// Per cache file: the bar a repair has to start at, `None` once there is nothing to repair.
/// Kept here because the window asks with every batch of bars it takes, and a look at a busy
/// disk can take a second.
fn repairs() -> &'static Mutex<HashMap<PathBuf, Option<exchange::UnixMs>>> {
    static REPAIRS: OnceLock<Mutex<HashMap<PathBuf, Option<exchange::UnixMs>>>> = OnceLock::new();
    REPAIRS.get_or_init(Default::default)
}

/// Whether `repair_from` answers without reading the disk.
fn repair_is_known(info: &TickerInfo, timeframe: Timeframe) -> bool {
    !convert::is_convert(&info.ticker)
        || repairs()
            .lock()
            .is_ok_and(|known| known.contains_key(&path(info, timeframe)))
}

/// Reads the disk (without holding the lock the window takes) and notes what it found.
fn look_up_repair(info: &TickerInfo, timeframe: Timeframe) -> Option<exchange::UnixMs> {
    let first = if repaired_mark(info, timeframe).exists() {
        None
    } else {
        first_exchange_bar(info, timeframe)
    };
    if let Ok(mut known) = repairs().lock() {
        return *known.entry(path(info, timeframe)).or_insert(first);
    }
    first
}

fn first_exchange_bar(info: &TickerInfo, timeframe: Timeframe) -> Option<exchange::UnixMs> {
    let listed = convert::bars_from(&info.ticker);
    load_saved(info, timeframe)
        .iter()
        .map(|bar| bar.time)
        .find(|time| time.as_u64() >= listed)
}

/// A fetch from `from` up to now came through: notes the repair if it covered the cached bars.
pub fn note_repair(info: &TickerInfo, timeframe: Timeframe, from: exchange::UnixMs) {
    if !convert::is_convert(&info.ticker) {
        return;
    }
    let mark = repaired_mark(info, timeframe);
    if mark.exists() || first_exchange_bar(info, timeframe).is_none_or(|first| first < from) {
        return;
    }
    if std::fs::write(&mark, b"1").is_ok() {
        if let Ok(mut known) = repairs().lock() {
            known.insert(path(info, timeframe), None);
        }
        log::info!(
            "kline cache {} {timeframe}: every cached exchange bar read again",
            info.ticker
        );
    }
}

/// The CFD offset a cached bar carries (0 for every other symbol and for the bars before the
/// Binance listing).
/// - for its open, high, low and close.
fn bar_offsets(info: &TickerInfo, timeframe: Timeframe, time: u64) -> [f64; 4] {
    if convert::is_gold(&info.ticker) && time >= convert::binance_bars_from() {
        let [open, middle, close] =
            convert::price_level_times(time, timeframe).map(convert::offset_at);
        [open, middle, middle, close]
    } else {
        [0.0; 4]
    }
}

/// US100 CFD bars are kept on the QQQUSDT level and scaled by the ratio of their own time when
/// read (1 for every other bar).
fn us100_ratios(info: &TickerInfo, timeframe: Timeframe, time: u64) -> [f64; 4] {
    use exchange::adapter::convert_us100 as us;
    if us::is_convert(&info.ticker) && time >= us::LISTED_MS {
        let [open, middle, close] = convert::price_level_times(time, timeframe).map(us::ratio_at);
        [open, middle, middle, close]
    } else {
        [1.0; 4]
    }
}

fn encode(info: &TickerInfo, timeframe: Timeframe, klines: &[Kline]) -> Vec<u8> {
    let mut out = Vec::with_capacity(16 + klines.len() * 50);
    let converted = convert::is_convert(&info.ticker);
    out.extend_from_slice(MAGIC_RAW);
    out.extend_from_slice(&0.0f64.to_le_bytes());
    out.extend_from_slice(&(klines.len() as u32).to_le_bytes());
    for k in klines {
        out.extend_from_slice(&k.time.as_u64().to_le_bytes());
        // a bar seen live kept each price on the level of its moment: its source is known exactly
        let source = converted
            .then(|| convert::source_bar(info, timeframe, k))
            .flatten();
        let (levels, ratios) = if source.is_some() {
            ([0.0; 4], [1.0; 4])
        } else {
            (
                bar_offsets(info, timeframe, k.time.as_u64()),
                us100_ratios(info, timeframe, k.time.as_u64()),
            )
        };
        let bar = source.as_ref().unwrap_or(k);
        for (at, p) in [bar.open, bar.high, bar.low, bar.close]
            .into_iter()
            .enumerate()
        {
            out.extend_from_slice(&((p.to_f64() - levels[at]) / ratios[at]).to_le_bytes());
        }
        match k.volume {
            Volume::TotalOnly(q) => {
                out.push(0);
                out.extend_from_slice(&q.to_f64().to_le_bytes());
            }
            Volume::BuySell(b, s) => {
                out.push(1);
                out.extend_from_slice(&b.to_f64().to_le_bytes());
                out.extend_from_slice(&s.to_f64().to_le_bytes());
            }
        }
    }
    out
}

fn decode(info: &TickerInfo, timeframe: Timeframe, bytes: &[u8]) -> Option<Vec<Kline>> {
    let f64_at = |at: &mut usize| -> Option<f64> {
        let v = f64::from_le_bytes(bytes.get(*at..*at + 8)?.try_into().ok()?);
        *at += 8;
        v.is_finite().then_some(v)
    };
    let raw = match bytes.get(0..4)? {
        m if m == MAGIC => false,
        m if m == MAGIC_RAW => true,
        _ => return None,
    };
    let mut at = 4;
    let saved_offset = f64_at(&mut at)?;
    let count = u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?) as usize;
    at += 4;
    // a converted symbol's Binance bars move with the offset; its Dukascopy bars (before the
    // listing) do not
    let shift_from = convert::bars_from(&info.ticker);
    let converted = convert::is_convert(&info.ticker);
    let tick = info.min_ticksize;
    let mut out = Vec::with_capacity(count.min(CACHED_KLINE_BARS));
    let mut previous = None;
    for _ in 0..count {
        let time = u64::from_le_bytes(bytes.get(at..at + 8)?.try_into().ok()?);
        at += 8;
        if previous.is_some_and(|previous| time <= previous) {
            return None;
        }
        previous = Some(time);
        // stored on the offset of the save (old files) or without it: back on the bar's own
        let by = if converted && time >= shift_from {
            bar_offsets(info, timeframe, time).map(|by| by - if raw { 0.0 } else { saved_offset })
        } else {
            [0.0; 4]
        };
        let ratios = us100_ratios(info, timeframe, time);
        let mut price = |i: usize| {
            f64_at(&mut at).map(|p| Price::from_f64(p * ratios[i] + by[i]).round_to_min_tick(tick))
        };
        let (open, mut high, mut low, close) = (price(0)?, price(1)?, price(2)?, price(3)?);
        if converted {
            high = high.max(open).max(close);
            low = low.min(open).min(close);
        }
        let tag = *bytes.get(at)?;
        at += 1;
        // The venue uses zero for a candle without traded volume.
        let qty = |at: &mut usize| f64_at(at).filter(|v| *v >= 0.0).map(Qty::from_f64);
        let volume = match tag {
            0 => Volume::TotalOnly(qty(&mut at)?),
            1 => Volume::BuySell(qty(&mut at)?, qty(&mut at)?),
            _ => return None,
        };
        if low > open.min(close)
            || high < open.max(close)
            || converted && convert::cfd_bar_closed(time, timeframe)
        {
            continue;
        }
        out.push(Kline {
            time: time.into(),
            open,
            high,
            low,
            close,
            volume,
        });
    }
    (at == bytes.len()).then_some(out)
}

/// The forming bar of each chart as last seen (memory only): a chart opened again within the
/// same bar paints it at once instead of ending on the previous close.
fn forming() -> &'static Mutex<HashMap<PathBuf, Kline>> {
    static FORMING: OnceLock<Mutex<HashMap<PathBuf, Kline>>> = OnceLock::new();
    FORMING.get_or_init(Default::default)
}

type SharedCandles = HashMap<PathBuf, (Instant, Arc<[u8]>, exchange::UnixMs)>;

#[derive(Default)]
struct PrefetchMarket {
    running: Weak<()>,
    attempts: HashMap<Timeframe, (Instant, exchange::UnixMs)>,
}

#[derive(Default)]
struct SharedPrefetch {
    markets: HashMap<TickerInfo, PrefetchMarket>,
}

impl SharedPrefetch {
    fn claim(
        &mut self,
        info: TickerInfo,
        now: Instant,
        candidates: impl Iterator<Item = (Timeframe, exchange::UnixMs, bool)>,
    ) -> Option<(Timeframe, Arc<()>)> {
        let market = self.markets.entry(info).or_default();
        if market.running.strong_count() > 0 {
            return None;
        }
        let eligible = |tf: &Timeframe, opening: exchange::UnixMs, closed: bool| {
            market.attempts.get(tf).is_none_or(|&(previous, bucket)| {
                now.saturating_duration_since(previous) >= std::time::Duration::from_secs(12)
                    && (!closed || bucket != opening)
            })
        };
        let (timeframe, opening, _) = candidates
            .filter(|&(tf, opening, closed)| eligible(&tf, opening, closed))
            .min_by_key(|(tf, _, _)| market.attempts.get(tf).map(|&(at, _)| at))?;
        let lease = Arc::new(());
        market.running = Arc::downgrade(&lease);
        market.attempts.insert(timeframe, (now, opening));
        Some((timeframe, lease))
    }
}

pub fn claim_background_prefetch(
    info: TickerInfo,
    current: Timeframe,
    now: Instant,
) -> Option<(Timeframe, exchange::UnixMs, Arc<()>)> {
    static REQUESTS: OnceLock<Mutex<SharedPrefetch>> = OnceLock::new();
    /// Claims whose start is known by now: reading it from disk takes up to 0.7 s.
    static READY: Mutex<Vec<(TickerInfo, Timeframe, exchange::UnixMs, Arc<()>)>> =
        Mutex::new(Vec::new());
    if let Ok(mut ready) = READY.lock()
        && let Some(at) = ready.iter().position(|claim| claim.0 == info)
    {
        let (_, timeframe, from, lease) = ready.swap_remove(at);
        return (timeframe != current).then_some((timeframe, from, lease));
    }
    let mut requests = REQUESTS.get_or_init(Default::default).lock().ok()?;
    if requests.markets.len() >= 64 && !requests.markets.contains_key(&info) {
        requests.markets.retain(|_, market| {
            market.running.strong_count() > 0
                || market.attempts.values().any(|&(at, _)| {
                    now.saturating_duration_since(at) < std::time::Duration::from_secs(300)
                })
        });
        if requests.markets.len() >= 64 {
            return None;
        }
    }
    let forming = forming().lock().ok()?;
    let candidates = Timeframe::KLINE.into_iter().filter_map(|timeframe| {
        if timeframe == current || !info.exchange().supports_kline_timeframe(timeframe) {
            return None;
        }
        let opening = forming_open(&info, timeframe);
        if forming
            .get(&path(&info, timeframe))
            .is_some_and(|bar| bar.time == opening)
        {
            return None;
        }
        let closed = convert::is_convert(&info.ticker)
            && convert::cfd_bar_closed(opening.as_u64(), timeframe);
        Some((timeframe, opening, closed))
    });
    let (timeframe, lease) = requests.claim(info, now, candidates)?;
    drop(forming);
    drop(requests);
    let opening = forming_open(&info, timeframe);
    let file = path(&info, timeframe);
    let latest_in_memory = memory()
        .lock()
        .ok()
        .and_then(|cache| cache.get(&file).map(|(_, _, newest)| *newest));
    let start = move |latest: Option<exchange::UnixMs>| {
        latest.map_or_else(
            || opening.offset_by_timeframe(timeframe, -data::chart::kline::series::PREFETCH_BARS),
            |newest| {
                let from = newest.offset_by_timeframe(timeframe, -1);
                repair_from(&info, timeframe, from)
            },
        )
    };
    if latest_in_memory.is_some() && repair_is_known(&info, timeframe) {
        return Some((timeframe, start(latest_in_memory), lease));
    }
    // the window waits for nothing here: asked again once it is read
    let _ = std::thread::Builder::new()
        .name("vaynex-prefetch-start".into())
        .spawn(move || {
            let from = start(load_saved(&info, timeframe).last().map(|bar| bar.time));
            if let Ok(mut ready) = READY.lock() {
                ready.push((info, timeframe, from, lease));
            }
        });
    None
}

pub fn persist_prefetch(info: &TickerInfo, timeframe: Timeframe) {
    let file = path(info, timeframe);
    queue_latest(file);
}

fn memory() -> &'static Mutex<SharedCandles> {
    static MEMORY: OnceLock<Mutex<SharedCandles>> = OnceLock::new();
    MEMORY.get_or_init(Default::default)
}

fn forming_open(info: &TickerInfo, timeframe: Timeframe) -> exchange::UnixMs {
    exchange::UnixMs::now().floor_to_in(timeframe, info.exchange().trading_day())
}

pub fn remember_live(info: &TickerInfo, timeframe: Timeframe, bar: Kline) {
    let open = forming_open(info, timeframe);
    let file = path(info, timeframe);
    let closed = {
        let Ok(mut map) = forming().lock() else {
            return;
        };
        if map.len() >= 64 && bar.time >= open && !map.contains_key(&file) {
            map.retain(|_, previous| previous.time >= open);
            if map.len() >= 64
                && let Some(key) = map.keys().next().cloned()
            {
                map.remove(&key);
            }
        }
        advance_live_bar(map.entry(file), bar, open)
    };
    if let Some(closed) = closed {
        // A shared live stream is also delivered to inactive tabs. Only the
        // first rollover promotes the old candle; REST repairs keep priority.
        save(info, timeframe, std::slice::from_ref(&closed));
    }
}

fn advance_live_bar(
    entry: std::collections::hash_map::Entry<'_, PathBuf, Kline>,
    bar: Kline,
    open: exchange::UnixMs,
) -> Option<Kline> {
    match entry {
        std::collections::hash_map::Entry::Vacant(entry) if bar.time >= open => {
            entry.insert(bar);
            None
        }
        std::collections::hash_map::Entry::Occupied(mut entry) if bar.time >= entry.get().time => {
            let previous = entry.insert(bar);
            (previous.time < open && previous.time < bar.time).then_some(previous)
        }
        _ => None,
    }
}

fn merge_cached(
    info: &TickerInfo,
    timeframe: Timeframe,
    klines: &[Kline],
    replace_existing: bool,
    venue_final: bool,
) -> Option<Arc<[u8]>> {
    let path = path(info, timeframe);
    let open = forming_open(info, timeframe);
    static MARKET_WRITES: [Mutex<()>; 64] = [const { Mutex::new(()) }; 64];
    let mut hasher = DefaultHasher::new();
    path.hash(&mut hasher);
    let _market = MARKET_WRITES[hasher.finish() as usize % MARKET_WRITES.len()]
        .lock()
        .ok()?;
    let old = memory()
        .lock()
        .ok()?
        .get(&path)
        .map(|(_, bytes, _)| Arc::clone(bytes));
    let old = old.or_else(|| std::fs::read(&path).ok().map(Arc::from));
    let mut merged: BTreeMap<_, _> = old
        .as_deref()
        .and_then(|bytes| decode(info, timeframe, bytes))
        .into_iter()
        .flatten()
        .map(|bar| (bar.time, bar))
        .collect();
    let mut changed = false;
    // A venue's explicit close remains authoritative even when its event
    // reaches us before the local estimate of the timeframe boundary.
    for &bar in klines.iter().filter(|bar| venue_final || bar.time < open) {
        match merged.entry(bar.time) {
            std::collections::btree_map::Entry::Occupied(mut entry) => {
                if replace_existing && *entry.get() != bar {
                    entry.insert(bar);
                    changed = true;
                }
            }
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(bar);
                changed = true;
            }
        }
    }
    if merged.is_empty() {
        return None;
    }
    let newest = *merged.last_key_value()?.0;
    let bytes = if !changed && let Some(old) = old {
        old
    } else {
        let start = merged.len().saturating_sub(CACHED_KLINE_BARS);
        let bars: Vec<_> = merged.into_values().skip(start).collect();
        Arc::<[u8]>::from(encode(info, timeframe, &bars))
    };
    let mut shared = memory().lock().ok()?;
    if shared.len() >= 64
        && !shared.contains_key(&path)
        && let Some(key) = shared
            .iter()
            .min_by_key(|(_, (at, _, _))| *at)
            .map(|(key, _)| key.clone())
    {
        shared.remove(&key);
    }
    shared.insert(path, (Instant::now(), Arc::clone(&bytes), newest));
    Some(bytes)
}

pub fn remember_page(info: &TickerInfo, timeframe: Timeframe, klines: &[Kline]) {
    if klines.is_empty() {
        return;
    }
    if merge_cached(info, timeframe, klines, true, false).is_some() {
        // Keep already fetched pages through a timeframe switch or an interrupted request.
        queue_latest(path(info, timeframe));
    }
    // Live stream values win over a REST snapshot of the still-forming candle.
    if let Some(bar) = klines.last().copied()
        && bar.time == forming_open(info, timeframe)
        && let Ok(mut map) = forming().lock()
        && map.len() < 64
    {
        map.entry(path(info, timeframe))
            .and_modify(|current| {
                if current.time < bar.time {
                    *current = bar;
                }
            })
            .or_insert(bar);
    }
}

pub fn remember_confirmed(info: &TickerInfo, timeframe: Timeframe, kline: Kline) {
    if merge_cached(info, timeframe, &[kline], true, true).is_some() {
        queue_latest(path(info, timeframe));
    }
}

/// The cached bars of a chart, oldest first.
pub fn load(info: &TickerInfo, timeframe: Timeframe) -> Option<Vec<Kline>> {
    // the window asks for it as soon as it has the bars
    if !repair_is_known(info, timeframe) {
        look_up_repair(info, timeframe);
    }
    let mut bars = load_saved(info, timeframe);
    if convert::is_convert(&info.ticker) && convert::cfd_uses_session_hours(timeframe) {
        let hours = load_saved(info, Timeframe::H1);
        if let (Some(first_hour), Some(last_hour)) = (hours.first(), hours.last()) {
            let width = timeframe.to_milliseconds();
            let start = timeframe.bucket_start(first_hour.time.as_u64());
            let end = timeframe.bucket_start(last_hour.time.as_u64());
            let now = exchange::clock::now_ms();
            let handoff = convert::bars_from(&info.ticker);
            let missing_or_partial = (start..=end).step_by(width as usize).filter(|&bucket| {
                bucket >= handoff
                    && (bars
                        .binary_search_by_key(&exchange::UnixMs::new(bucket), |k| k.time)
                        .is_err()
                        || convert::cfd_partial_bar_first_open(bucket, timeframe).is_some())
            });
            let mut recovered: Vec<_> = missing_or_partial
                .filter_map(|bucket| convert::cfd_bar_from_hours(bucket, timeframe, &hours, now))
                .collect();
            // New hourly reconstruction takes precedence over a cached full Binance bucket.
            recovered.append(&mut bars);
            recovered.sort_by_key(|bar| bar.time);
            recovered.dedup_by_key(|bar| bar.time);
            bars = recovered;
        }
    }
    if convert::is_convert(&info.ticker) {
        let now = exchange::clock::now_ms();
        if timeframe == Timeframe::D1 {
            let cached = load_saved(info, Timeframe::H1);
            fill_cfd_calendar(&mut bars, timeframe, &cached, now);
        } else if matches!(timeframe, Timeframe::W1 | Timeframe::MN1)
            && let Some(days) = load(info, Timeframe::D1)
        {
            fill_cfd_calendar(&mut bars, timeframe, &days, now);
        }
        let sources: &[Timeframe] = match timeframe {
            Timeframe::M3 | Timeframe::M5 => &[Timeframe::M1],
            Timeframe::M15 => &[Timeframe::M5, Timeframe::M1],
            Timeframe::M30 => &[Timeframe::M15, Timeframe::M5],
            Timeframe::H1 => &[Timeframe::M30, Timeframe::M15],
            _ => &[],
        };
        for &source in sources {
            // Read only the source's own cache. Never cascade through other timeframes.
            let fine = load_saved(info, source);
            fill_from_finer(&mut bars, timeframe, &fine, source);
        }
    }
    (!bars.is_empty()).then_some(bars)
}

/// Extend stale calendar caches only where every required lower candle exists.
fn fill_cfd_calendar(bars: &mut Vec<Kline>, timeframe: Timeframe, lower: &[Kline], now: u64) {
    let (Some(first), Some(last)) = (lower.first(), lower.last()) else {
        return;
    };
    const HOUR: u64 = 3_600_000;
    const DAY: u64 = 24 * HOUR;
    let mut start = timeframe.bucket_start(first.time.as_u64());
    let last_start = timeframe.bucket_start(last.time.as_u64());
    let mut recovered = Vec::new();
    while start <= last_start {
        let end = timeframe.next_bucket_start(start);
        let key = exchange::UnixMs::new(start);
        if bars.binary_search_by_key(&key, |bar| bar.time).is_err() {
            let step = if timeframe == Timeframe::D1 {
                HOUR
            } else {
                DAY
            };
            let required = (start..end.min(now.saturating_add(1)))
                .step_by(step as usize)
                .filter(|&time| {
                    let weekday = (time / DAY + 3) % 7;
                    weekday < 5 && (timeframe != Timeframe::D1 || !convert::cfd_closed(time))
                });
            let mut combined = None;
            let mut complete = true;
            for required in required {
                let Ok(index) =
                    lower.binary_search_by_key(&exchange::UnixMs::new(required), |bar| bar.time)
                else {
                    complete = false;
                    break;
                };
                let bar = lower[index];
                combined = Some(combined.map_or(bar, |previous: Kline| previous.merged_with(&bar)));
            }
            if complete && let Some(bar) = combined {
                recovered.push(Kline { time: key, ..bar });
            }
        }
        if end <= start {
            break;
        }
        start = end;
    }
    if !recovered.is_empty() {
        bars.extend(recovered);
        bars.sort_by_key(|bar| bar.time);
    }
}

fn fill_from_finer(bars: &mut Vec<Kline>, timeframe: Timeframe, fine: &[Kline], source: Timeframe) {
    let width = timeframe.to_milliseconds();
    let step = source.to_milliseconds();
    let count = (width / step) as usize;
    let mut recovered = Vec::new();
    for chunk in fine.chunk_by(|a, b| a.time.as_u64() / width == b.time.as_u64() / width) {
        let start = timeframe.bucket_start(chunk[0].time.as_u64());
        if chunk.len() != count
            || chunk
                .iter()
                .enumerate()
                .any(|(index, bar)| bar.time.as_u64() != start + index as u64 * step)
        {
            continue;
        }
        if bars
            .binary_search_by_key(&chunk[0].time, |bar| bar.time)
            .is_ok()
        {
            continue;
        }
        let merged = chunk[1..]
            .iter()
            .fold(chunk[0], |bar, next| bar.merged_with(next));
        recovered.push(merged);
    }
    if recovered.is_empty() {
        return;
    }
    bars.extend(recovered);
    bars.sort_by_key(|bar| bar.time);
}

pub fn partial_session_starts(
    from: exchange::UnixMs,
    to: exchange::UnixMs,
    timeframe: Timeframe,
) -> impl Iterator<Item = u64> {
    let step = timeframe.to_milliseconds().max(1);
    let start = from.as_u64().div_ceil(step).saturating_mul(step);
    (start..to.as_u64())
        .step_by(step as usize)
        .filter(move |&start| convert::cfd_partial_bar_first_open(start, timeframe).is_some())
}

/// Before 0.12.98 a full-range load could keep XAUUSDT's bars from its listing (11 Dec 2025)
/// to the Dukascopy handoff (1 Jan 2026) in a CFD cache: wicks of 150-300 USD on H1 / H4 / D1.
/// Dukascopy's bars there carry a few units of volume, Binance's hundreds of thousands. A cache
/// holding such a bar keeps only its bars from the handoff on; scrolling back loads the older
/// history again, from Dukascopy.
fn drop_listing_bars(info: &TickerInfo, timeframe: Timeframe, klines: &mut Vec<Kline>) {
    const LISTED_FROM_MS: u64 = 1_765_411_200_000; // 2025-12-11 00:00 UTC
    if !convert::is_gold(&info.ticker) || timeframe > Timeframe::D1 {
        return;
    }
    let handoff = convert::binance_bars_from();
    let listing = |k: &Kline| {
        let t = k.time.as_u64();
        (LISTED_FROM_MS..handoff).contains(&t) && k.volume.total().to_f64() > 1_000.0
    };
    if klines.iter().any(listing) {
        klines.retain(|k| k.time.as_u64() >= handoff);
        log::info!(
            "kline cache {} {timeframe}: dropped XAUUSDT listing bars before the Dukascopy handoff",
            info.ticker
        );
    }
}

pub(crate) fn load_saved(info: &TickerInfo, timeframe: Timeframe) -> Vec<Kline> {
    let path = path(info, timeframe);
    let bytes = memory()
        .lock()
        .ok()
        .and_then(|cache| cache.get(&path).map(|(_, bytes, _)| Arc::clone(bytes)))
        .or_else(|| std::fs::read(&path).ok().map(Arc::from));
    let mut klines = bytes
        .as_deref()
        .and_then(|bytes| decode(info, timeframe, bytes))
        .unwrap_or_default();
    drop_listing_bars(info, timeframe, &mut klines);
    let forming_open = forming_open(info, timeframe);
    if let Ok(map) = forming().lock()
        && let Some(bar) = map.get(&path)
        && bar.time == forming_open
        && klines.last().is_none_or(|last| last.time < bar.time)
    {
        klines.push(*bar);
    }
    klines
}

type WriteQueue = Arc<(Mutex<HashMap<PathBuf, Arc<[u8]>>>, std::sync::Condvar)>;

fn queue_latest(path: PathBuf) {
    static QUEUE: OnceLock<WriteQueue> = OnceLock::new();
    let queue = QUEUE.get_or_init(|| {
        let queue: WriteQueue = Default::default();
        let worker = queue.clone();
        std::thread::Builder::new()
            .name("vaynex-kline-cache".into())
            .spawn(move || {
                let mut written: HashMap<PathBuf, Weak<[u8]>> = HashMap::new();
                loop {
                    let (lock, wake) = &*worker;
                    let Ok(mut pending) =
                        wake.wait_while(lock.lock().unwrap(), |pending| pending.is_empty())
                    else {
                        break;
                    };
                    let Some(path) = pending.keys().next().cloned() else {
                        continue;
                    };
                    let bytes = pending.remove(&path).unwrap();
                    drop(pending);
                    let token = Arc::downgrade(&bytes);
                    if written.get(&path).is_some_and(|old| old.ptr_eq(&token)) {
                        continue;
                    }
                    let result = (|| -> std::io::Result<()> {
                        if let Some(dir) = path.parent() {
                            std::fs::create_dir_all(dir)?;
                        }
                        let tmp = path.with_extension("tmp");
                        let result = std::fs::write(&tmp, &bytes)
                            .and_then(|()| std::fs::rename(&tmp, &path));
                        if result.is_err() {
                            let _ = std::fs::remove_file(&tmp);
                        }
                        result
                    })();
                    if let Err(error) = result {
                        log::warn!("Candle cache write failed: {error}");
                    } else {
                        written.retain(|_, old| old.strong_count() > 0);
                        written.insert(path, token);
                    }
                }
            })
            .expect("start candle cache writer");
        queue
    });
    if let Ok(mut pending) = queue.0.lock()
        && let Some(bytes) = memory()
            .lock()
            .ok()
            .and_then(|cache| cache.get(&path).map(|(_, bytes, _)| Arc::clone(bytes)))
    {
        pending.insert(path, bytes);
        queue.1.notify_one();
    }
}

/// Merge confirmed bars before saving so a short tab cannot erase a longer history.
pub fn save(info: &TickerInfo, timeframe: Timeframe, klines: &[Kline]) {
    if merge_cached(info, timeframe, klines, false, false).is_some() {
        queue_latest(path(info, timeframe));
    }
}

/// Offline probe started by the isolated release-test installer after replacement.
pub(crate) fn installer_smoke() -> Result<(), String> {
    use exchange::{Ticker, adapter::Exchange};
    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    let install = exe.parent().ok_or("No installation folder")?;
    let cache = install.join("cache");
    let profile = data::data_path(None);
    let confirmed = cache.join("installer-smoke-request");
    if profile != cache || !confirmed.is_file() {
        return Err("Installer smoke requires a prepared isolated cache".into());
    }
    let info = TickerInfo::new(
        Ticker::new("QA-CACHE", Exchange::BinanceLinear),
        0.01,
        0.001,
        None,
    );
    let timeframe = Timeframe::M1;
    let file = path(&info, timeframe);
    let before = std::fs::read(&file).map_err(|error| error.to_string())?;
    let bars = decode(&info, timeframe, &before).ok_or("Invalid old candle fixture")?;
    let [old] = bars.as_slice() else {
        return Err("Expected one pre-update candle".into());
    };
    let mut next = *old;
    next.time = next.time.saturating_add(60_000);
    save(&info, timeframe, &[next]);
    let deadline = Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let persisted = std::fs::read(&file)
            .ok()
            .and_then(|bytes| decode(&info, timeframe, &bytes));
        if persisted.as_deref() == Some(&[*old, next]) {
            break;
        }
        if Instant::now() >= deadline {
            return Err("The cache writer did not preserve and extend the old candle file".into());
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let channel = if cfg!(feature = "private") {
        "Private"
    } else {
        "Public"
    };
    std::fs::write(
        cache.join("installer-smoke-result"),
        format!(
            "{channel}\n{}\n{}\n",
            env!("CARGO_PKG_VERSION"),
            exe.display()
        ),
    )
    .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use exchange::Ticker;
    use exchange::adapter::Exchange;

    #[test]
    fn only_converted_symbols_read_their_cached_bars_again() {
        let info = TickerInfo::new(
            Ticker::new("QAREPAIRUSDT", Exchange::BinanceLinear),
            0.1,
            0.001,
            None,
        );
        let from = exchange::UnixMs::new(1_797_990_000_000);
        assert_eq!(repair_from(&info, Timeframe::M1, from), from);
        note_repair(&info, Timeframe::M1, from);
        assert!(!repaired_mark(&info, Timeframe::M1).exists());
    }

    #[test]
    fn broken_cache_candles_do_not_hide_a_gap_between_valid_rows() {
        let info = TickerInfo::new(
            Ticker::new("BTCUSDT", Exchange::BinanceLinear),
            0.1,
            0.001,
            None,
        );
        let candle = |time| {
            Kline::new(
                time,
                100.0,
                100.0,
                100.0,
                100.0,
                Volume::TotalOnly(Qty::from_f64(0.0)),
                info.min_ticksize,
            )
        };
        let bars = [candle(60_000), candle(120_000), candle(180_000)];
        let mut bytes = encode(&info, Timeframe::M1, &bars);
        // Second row, high field.
        bytes[81..89].copy_from_slice(&99.0_f64.to_le_bytes());
        assert_eq!(
            decode(&info, Timeframe::M1, &bytes).unwrap(),
            [bars[0], bars[2]]
        );
        bytes[65..73].copy_from_slice(&60_000_u64.to_le_bytes());
        assert!(decode(&info, Timeframe::M1, &bytes).is_none());
    }

    #[test]
    fn live_rollover_caches_the_last_close_once_even_if_it_arrives_after_the_boundary() {
        let info = TickerInfo::new(
            Ticker::new("BTCUSDT", Exchange::BinanceLinear),
            0.1,
            0.001,
            None,
        );
        let mut frames = HashMap::new();
        let key = PathBuf::from("BTCUSDT_M1");
        let start = exchange::UnixMs::new(1_796_000_040_000);
        let next = start.saturating_add(60_000);
        let candle = |time: exchange::UnixMs, volume| {
            Kline::new(
                time.as_u64(),
                100.0,
                100.0,
                100.0,
                100.0,
                Volume::TotalOnly(Qty::from_f64(volume)),
                info.min_ticksize,
            )
        };
        let forming = candle(start, 1.0);
        let last_update = candle(start, 3.0);
        let rolled = candle(next, 1.0);
        assert_eq!(
            advance_live_bar(frames.entry(key.clone()), forming, start),
            None
        );
        assert_eq!(
            advance_live_bar(frames.entry(key.clone()), last_update, next),
            None
        );
        assert_eq!(
            advance_live_bar(frames.entry(key.clone()), rolled, next),
            Some(last_update)
        );
        assert_eq!(
            advance_live_bar(frames.entry(key.clone()), rolled, next),
            None
        );
        assert_eq!(
            advance_live_bar(frames.entry(key.clone()), forming, next),
            None
        );
        assert_eq!(frames[&key], rolled);
    }

    #[test]
    fn only_one_background_request_per_market_and_cold_frames_go_first() {
        let mut queue = SharedPrefetch::default();
        let info = TickerInfo::new(convert::ticker(), 0.01, 0.001, None);
        let now = Instant::now();
        let opening = exchange::UnixMs::new(1_796_000_000_000);
        let candidates = [
            (Timeframe::M1, opening, false),
            (Timeframe::M3, opening, false),
        ];
        let (first, lease) = queue.claim(info, now, candidates.into_iter()).unwrap();
        assert_eq!(first, Timeframe::M1);
        assert!(queue.claim(info, now, candidates.into_iter()).is_none());
        drop(lease);
        let (second, _) = queue.claim(info, now, candidates.into_iter()).unwrap();
        assert_eq!(second, Timeframe::M3);
    }

    #[test]
    fn round_trip() {
        let info = TickerInfo::new(
            Ticker::new("BTCUSDT", Exchange::BinanceLinear),
            0.1,
            0.001,
            None,
        );
        let klines = vec![
            Kline::new(
                1_790_000_000_000u64,
                100.1,
                101.0,
                99.9,
                100.5,
                Volume::TotalOnly(Qty::from_f64(3.5)),
                info.min_ticksize,
            ),
            Kline::new(
                1_790_000_060_000u64,
                100.5,
                102.0,
                100.0,
                101.7,
                Volume::BuySell(Qty::from_f64(1.0), Qty::from_f64(2.25)),
                info.min_ticksize,
            ),
        ];
        let back = decode(&info, Timeframe::M1, &encode(&info, Timeframe::M1, &klines)).unwrap();
        assert_eq!(back, klines);
        assert!(decode(&info, Timeframe::M1, b"nope").is_none());
    }

    #[test]
    fn missing_higher_bars_require_every_constituent_and_keep_native_values() {
        let info = TickerInfo::new(convert::ticker(), 0.01, 0.001, None);
        let bar = |minute: u64, open| {
            Kline::new(
                60_000 * minute,
                open,
                open + 2.0,
                open - 1.0,
                open + 1.0,
                Volume::TotalOnly(Qty::from_f64(2.0)),
                info.min_ticksize,
            )
        };
        let fine: Vec<_> = (0..15)
            .filter(|i| *i != 6)
            .map(|i| bar(i, 100.0 + i as f64))
            .collect();
        let native = bar(10, 300.0);
        let mut coarse = vec![native];
        fill_from_finer(&mut coarse, Timeframe::M5, &fine, Timeframe::M1);
        assert_eq!(coarse.len(), 2);
        assert_eq!(coarse[0].open.to_f64(), 100.0);
        assert_eq!(coarse[0].close.to_f64(), 105.0);
        assert_eq!(coarse[0].volume.total().to_f64(), 10.0);
        assert_eq!(coarse[1], native);
    }

    #[test]
    fn calendar_cache_uses_only_complete_weekday_data() {
        let info = TickerInfo::new(convert::ticker(), 0.01, 0.001, None);
        let start = 1_795_392_000_000u64; // Monday 2026-11-23 00:00 UTC
        let day = Timeframe::D1.to_milliseconds();
        let make = |offset, price| {
            Kline::new(
                start + offset * day,
                price,
                price + 1.0,
                price - 1.0,
                price,
                Volume::TotalOnly(Qty::from_f64(2.0)),
                info.min_ticksize,
            )
        };
        let days: Vec<_> = (0u64..7)
            .map(|i| make(i, if i >= 5 { 500.0 } else { 100.0 }))
            .collect();
        let mut weekly = Vec::new();
        fill_cfd_calendar(&mut weekly, Timeframe::W1, &days[1..], start + 7 * day);
        assert!(weekly.is_empty());
        fill_cfd_calendar(&mut weekly, Timeframe::W1, &days, start + 7 * day);
        assert_eq!(weekly.len(), 1);
        assert_eq!(weekly[0].high.to_f64(), 101.0);
        assert_eq!(weekly[0].volume.total().to_f64(), 10.0);
    }

    #[test]
    fn legacy_cache_skips_roll_hour_for_cfd_only() {
        let minute = 60_000;
        let start = 1_796_076_000_000u64; // 2026-11-30 22:00 UTC
        assert!(convert::cfd_daily_break(start));
        let info = TickerInfo::new(convert::ticker(), 0.01, 0.001, None);
        let raw = TickerInfo::new(
            Ticker::new("XAUUSDT", Exchange::BinanceLinear),
            0.01,
            0.001,
            None,
        );
        let bars: Vec<_> = [
            start - minute,
            start,
            start + 59 * minute,
            start + 60 * minute,
        ]
        .into_iter()
        .map(|time| {
            Kline::new(
                time,
                100.0,
                101.0,
                99.0,
                100.0,
                Volume::TotalOnly(Qty::from_f64(1.0)),
                info.min_ticksize,
            )
        })
        .collect();
        assert_eq!(
            decode(&info, Timeframe::M1, &encode(&info, Timeframe::M1, &bars)).unwrap(),
            vec![bars[0], bars[3]]
        );
        assert_eq!(
            decode(&raw, Timeframe::M1, &encode(&raw, Timeframe::M1, &bars)).unwrap(),
            bars
        );
    }
}
