//! The candles of each chart (market + time frame) on disk, so a chart opens painted from the
//! cache at once and then only tops up the bars since it was saved (TradingView does the same).
//!
//! `kline_cache/<market>_<timeframe>.bin`: `VXK1`, the XAUUSD CFD offset when saved (f64), the
//! bar count (u32), then per bar time (u64), open / high / low / close (f64), and the volume
//! (u8 0 = total, 1 = buy / sell, then one or two f64). The newest bar of a chart is left out
//! (it was still forming). A cached XAUUSD CFD bar from Binance moves with the offset since.

use exchange::adapter::convert;
use exchange::unit::price::Price;
use exchange::unit::qty::Qty;
use exchange::{Kline, TickerInfo, Timeframe, Volume};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Instant;

/// Bars kept per chart (a 1m chart: a little over two days).
const MAX_BARS: usize = 3000;
const MAGIC: &[u8; 4] = b"VXK1";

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
    data::data_path(Some("kline_cache")).join(format!("{safe}.bin"))
}

fn offset_now(info: &TickerInfo) -> f64 {
    if convert::is_convert(&info.ticker) {
        convert::offset()
    } else {
        0.0
    }
}

fn encode(info: &TickerInfo, klines: &[Kline]) -> Vec<u8> {
    let mut out = Vec::with_capacity(16 + klines.len() * 50);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&offset_now(info).to_le_bytes());
    out.extend_from_slice(&(klines.len() as u32).to_le_bytes());
    for k in klines {
        out.extend_from_slice(&k.time.as_u64().to_le_bytes());
        for p in [k.open, k.high, k.low, k.close] {
            out.extend_from_slice(&p.to_f64().to_le_bytes());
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
    if bytes.get(0..4)? != MAGIC {
        return None;
    }
    let mut at = 4;
    let saved_offset = f64_at(&mut at)?;
    let count = u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?) as usize;
    at += 4;
    // a converted symbol's Binance bars move with the offset; its Dukascopy bars (before the
    // listing) do not
    let shift = offset_now(info) - saved_offset;
    let shift_from = convert::binance_bars_from();
    let converted = convert::is_convert(&info.ticker);
    let tick = info.min_ticksize;
    let mut out = Vec::with_capacity(count.min(MAX_BARS));
    for _ in 0..count {
        let time = u64::from_le_bytes(bytes.get(at..at + 8)?.try_into().ok()?);
        at += 8;
        let by = if shift != 0.0 && time >= shift_from {
            shift
        } else {
            0.0
        };
        let mut price = || f64_at(&mut at).map(|p| Price::from_f64(p + by).round_to_min_tick(tick));
        let (open, high, low, close) = (price()?, price()?, price()?, price()?);
        let tag = *bytes.get(at)?;
        at += 1;
        let volume = match tag {
            0 => Volume::TotalOnly(Qty::from_f64(f64_at(&mut at)?)),
            1 => Volume::BuySell(
                Qty::from_f64(f64_at(&mut at)?),
                Qty::from_f64(f64_at(&mut at)?),
            ),
            _ => return None,
        };
        if converted && convert::cfd_bar_closed(time, timeframe) {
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
    Some(out)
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
    let latest =
        latest_in_memory.or_else(|| load_saved(&info, timeframe).last().map(|bar| bar.time));
    let from = latest.map_or_else(
        || opening.offset_by_timeframe(timeframe, -data::chart::kline::series::PREFETCH_BARS),
        |newest| newest.offset_by_timeframe(timeframe, -1),
    );
    Some((timeframe, from, lease))
}

pub fn persist_prefetch(info: &TickerInfo, timeframe: Timeframe) {
    let file = path(info, timeframe);
    let bytes = memory()
        .lock()
        .ok()
        .and_then(|cache| cache.get(&file).map(|(_, bytes, _)| Arc::clone(bytes)));
    if let Some(bytes) = bytes
        && let Ok(tx) = writer().lock()
    {
        let _ = tx.send((file, bytes));
    }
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
    if bar.time >= open
        && let Ok(mut map) = forming().lock()
    {
        if map.len() >= 64 && !map.contains_key(&path(info, timeframe)) {
            map.retain(|_, previous| previous.time >= open);
            if map.len() >= 64
                && let Some(key) = map.keys().next().cloned()
            {
                map.remove(&key);
            }
        }
        map.insert(path(info, timeframe), bar);
    }
}

fn merge_cached(
    info: &TickerInfo,
    timeframe: Timeframe,
    klines: &[Kline],
    replace_existing: bool,
) -> Option<Arc<[u8]>> {
    let path = path(info, timeframe);
    let open = forming_open(info, timeframe);
    let mut shared = memory().lock().ok()?;
    let old = shared
        .get(&path)
        .map(|(_, bytes, _)| Arc::clone(bytes))
        .or_else(|| std::fs::read(&path).ok().map(Arc::from));
    let mut merged: BTreeMap<_, _> = old
        .as_deref()
        .and_then(|bytes| decode(info, timeframe, bytes))
        .into_iter()
        .flatten()
        .map(|bar| (bar.time, bar))
        .collect();
    for &bar in klines.iter().filter(|bar| bar.time < open) {
        if replace_existing {
            merged.insert(bar.time, bar);
        } else {
            merged.entry(bar.time).or_insert(bar);
        }
    }
    if merged.is_empty() {
        return None;
    }
    let newest = merged.len().saturating_sub(MAX_BARS);
    let bars: Vec<_> = merged.into_values().skip(newest).collect();
    let bytes: Arc<[u8]> = encode(info, &bars).into();
    if shared.len() >= 64
        && !shared.contains_key(&path)
        && let Some(key) = shared
            .iter()
            .min_by_key(|(_, (at, _, _))| *at)
            .map(|(key, _)| key.clone())
    {
        shared.remove(&key);
    }
    let newest = bars.last()?.time;
    shared.insert(path, (Instant::now(), Arc::clone(&bytes), newest));
    Some(bytes)
}

pub fn remember_page(info: &TickerInfo, timeframe: Timeframe, klines: &[Kline]) {
    if klines.is_empty() {
        return;
    }
    let _ = merge_cached(info, timeframe, klines, true);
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

/// The cached bars of a chart, oldest first.
pub fn load(info: &TickerInfo, timeframe: Timeframe) -> Option<Vec<Kline>> {
    let mut bars = load_saved(info, timeframe);
    if convert::is_convert(&info.ticker) && convert::cfd_uses_session_hours(timeframe) {
        let hours = load_saved(info, Timeframe::H1);
        if let (Some(first_hour), Some(last_hour)) = (hours.first(), hours.last()) {
            let width = timeframe.to_milliseconds();
            let start = timeframe.bucket_start(first_hour.time.as_u64());
            let end = timeframe.bucket_start(last_hour.time.as_u64());
            let now = exchange::clock::now_ms();
            let missing_or_partial = (start..=end).step_by(width as usize).filter(|&bucket| {
                bars.binary_search_by_key(&exchange::UnixMs::new(bucket), |k| k.time)
                    .is_err()
                    || convert::cfd_partial_bar_first_open(bucket, timeframe).is_some()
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

fn load_saved(info: &TickerInfo, timeframe: Timeframe) -> Vec<Kline> {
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

/// Exact on-disk candle coverage, excluding candles synthesized from finer caches.
pub fn saved_coverage(info: &TickerInfo, timeframe: Timeframe) -> Option<(u64, u64, usize)> {
    let bars = load_saved(info, timeframe);
    Some((
        bars.first()?.time.as_u64(),
        bars.last()?.time.as_u64(),
        bars.len(),
    ))
}

fn writer() -> &'static Mutex<Sender<(PathBuf, Arc<[u8]>)>> {
    static WRITER: OnceLock<Mutex<Sender<(PathBuf, Arc<[u8]>)>>> = OnceLock::new();
    WRITER.get_or_init(|| {
        let (tx, rx) = channel::<(PathBuf, Arc<[u8]>)>();
        let _ = std::thread::Builder::new()
            .name("vaynex-kline-cache".into())
            .spawn(move || {
                for (path, bytes) in rx {
                    if let Some(dir) = path.parent() {
                        let _ = std::fs::create_dir_all(dir);
                    }
                    let tmp = path.with_extension("tmp");
                    if std::fs::write(&tmp, &bytes)
                        .and_then(|()| std::fs::rename(&tmp, &path))
                        .is_err()
                    {
                        let _ = std::fs::remove_file(&tmp);
                    }
                }
            });
        Mutex::new(tx)
    })
}

/// Merge confirmed bars before saving so a short tab cannot erase a longer history.
pub fn save(info: &TickerInfo, timeframe: Timeframe, klines: &[Kline]) {
    if let Some(bytes) = merge_cached(info, timeframe, klines, false)
        && let Ok(tx) = writer().lock()
    {
        let _ = tx.send((path(info, timeframe), bytes));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use exchange::Ticker;
    use exchange::adapter::Exchange;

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
        let back = decode(&info, Timeframe::M1, &encode(&info, &klines)).unwrap();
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
            decode(&info, Timeframe::M1, &encode(&info, &bars)).unwrap(),
            vec![bars[0], bars[3]]
        );
        assert_eq!(
            decode(&raw, Timeframe::M1, &encode(&raw, &bars)).unwrap(),
            bars
        );
    }
}
