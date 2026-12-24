//! Binance USD-M trades, kept while their chart is open, so a footprint's history loads from
//! disk instead of hundreds of trade pages.
//!
//! The live trade stream hands over every aggregate trade with its id
//! ([`exchange::adapter::aggtrades`]). Ids run without holes, so a missing id is a missing
//! trade: the time VAYNEX was closed (or a dropped connection) shows as a jump in the ids, and
//! only those trades are fetched again (`fromId`), which are then kept too. A quiet market (no
//! trades for an hour) has no jump, so nothing is fetched for it.
//!
//! `footprint_record/<market>/<YYYY-MM-DD>.agg`, appended in frames every few seconds:
//! `[u32 payload len][u8 version][u8 price decimals][u8 size decimals][varint count]`, then per
//! trade (sorted by id) the id, time, price and size as varint deltas from the previous trade
//! (size and side in one varint): about 5-7 bytes a trade instead of 25. A frame cut off by a
//! crash is skipped. The same archive serves Footprint and Trade bars. Expired UTC days are pruned
//! and the whole recorder folder stays under
//! SIZE_CAP (oldest days deleted first).

use exchange::Ticker;
use exchange::adapter::Exchange;
use exchange::adapter::aggtrades::AggTrade;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Instant, SystemTime};

use super::{DAY_MS, day_name, market_dir, root};
/// The whole `footprint_record` folder (every venue).
pub const SIZE_CAP: u64 = 5 * 1024 * 1024 * 1024;
const KEEP_DAYS: u64 = 180;

pub(crate) fn oldest_kept_day(now: u64) -> u64 {
    (now - now % DAY_MS).saturating_sub((KEEP_DAYS - 1) * DAY_MS)
}
const FLUSH_EVERY: std::time::Duration = std::time::Duration::from_secs(5);
const EXT: &str = "agg";
const VERSION: u8 = 1;
const RAW: u8 = 255;

/// The markets kept this way.
pub fn covers(exchange: Exchange) -> bool {
    exchange == Exchange::BinanceLinear
}

/// On-disk aggregate-trade archive usage across all recorded markets.
pub(crate) fn disk_usage() -> u64 {
    std::fs::read_dir(root())
        .into_iter()
        .flatten()
        .flatten()
        .flat_map(|market| {
            std::fs::read_dir(market.path())
                .into_iter()
                .flatten()
                .flatten()
        })
        .filter(|day| day.path().extension().is_some_and(|ext| ext == EXT))
        .filter_map(|day| day.metadata().ok().filter(|metadata| metadata.is_file()))
        .map(|metadata| metadata.len())
        .sum()
}

/// UTC days with a nonempty local trade file. A file can contain a partial day.
pub(crate) fn cached_days(ticker: &Ticker) -> Vec<chrono::NaiveDate> {
    let Ok(entries) = std::fs::read_dir(market_dir(ticker)) else {
        return Vec::new();
    };
    let mut days: Vec<_> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            (path.extension()?.to_str()? == EXT && entry.metadata().ok()?.len() > 0)
                .then(|| {
                    chrono::NaiveDate::parse_from_str(path.file_stem()?.to_str()?, "%Y-%m-%d").ok()
                })
                .flatten()
        })
        .collect();
    days.sort_unstable();
    days
}

pub(crate) fn cached_day_revision(ticker: &Ticker, day: u64) -> Option<(u64, SystemTime)> {
    let path = market_dir(ticker).join(format!("{}.{EXT}", day_name(day)));
    let metadata = path.metadata().ok()?;
    Some((metadata.len(), metadata.modified().ok()?))
}

/// Trades not on disk yet, per market.
fn pending() -> &'static Mutex<HashMap<Ticker, Vec<AggTrade>>> {
    static PENDING: OnceLock<Mutex<HashMap<Ticker, Vec<AggTrade>>>> = OnceLock::new();
    PENDING.get_or_init(Default::default)
}

/// Held while pending trades move to disk, and while a reader reads disk + pending.
static MOVING: Mutex<()> = Mutex::new(());

/// Start listening to the live Binance streams.
pub fn install() {
    exchange::adapter::aggtrades::set_tap(on_live);
}

fn on_live(ticker: Ticker, trades: Vec<AggTrade>) {
    if covers(ticker.exchange) {
        keep(&ticker, trades);
    }
}

/// Keep these trades of `ticker` (the source market): live ones, or fetched for a gap.
pub fn keep(ticker: &Ticker, trades: Vec<AggTrade>) {
    if trades.is_empty() || !super::enabled() {
        return;
    }
    if let Ok(mut pending) = pending().lock() {
        pending.entry(*ticker).or_default().extend(trades);
    }
    writer();
}

fn writer() {
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        let _ = std::thread::Builder::new()
            .name("vaynex-binance-recorder".into())
            .spawn(|| {
                prune(&root());
                check_newest(&root());
                let mut last_prune = std::time::Instant::now();
                loop {
                    std::thread::sleep(FLUSH_EVERY);
                    flush();
                    if last_prune.elapsed() > std::time::Duration::from_secs(600) {
                        prune(&root());
                        last_prune = std::time::Instant::now();
                    }
                }
            });
    });
}

/// Write the pending trades to their day files.
pub fn flush() {
    let Ok(_moving) = MOVING.lock() else {
        return;
    };
    let drained: Vec<(Ticker, Vec<AggTrade>)> = match pending().lock() {
        Ok(mut pending) => pending.drain().collect(),
        Err(_) => return,
    };
    for (ticker, mut trades) in drained {
        trades.sort_by_key(|t| t.id);
        trades.dedup_by_key(|t| t.id);
        let mut by_day: std::collections::BTreeMap<u64, Vec<AggTrade>> = Default::default();
        for t in trades {
            by_day.entry(t.time - t.time % DAY_MS).or_default().push(t);
        }
        let dir = market_dir(&ticker);
        let _ = std::fs::create_dir_all(&dir);
        for (day, trades) in by_day {
            let mut bytes = Vec::new();
            encode_frame(&trades, &mut bytes);
            let path = dir.join(format!("{}.{EXT}", day_name(day)));
            let written = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .and_then(|mut f| {
                    f.write_all(&bytes)?;
                    // onto the disk now: left to Windows, a power cut took everything of the
                    // last half minute or more and left zeros in its place
                    f.sync_data()
                });
            if let Err(err) = written {
                log::warn!("binance recorder: {}: {err}", path.display());
            }
        }
    }
}

/// The kept trades of `ticker` with a time in `[from, to)`, sorted by id, no id twice
/// (pending ones included).
pub fn load(ticker: &Ticker, from: u64, to: u64) -> Vec<AggTrade> {
    load_bounded(ticker, from, to, usize::MAX).unwrap_or_default()
}

pub(crate) fn load_bounded(
    ticker: &Ticker,
    from: u64,
    to: u64,
    limit: usize,
) -> Option<Vec<AggTrade>> {
    if to <= from {
        return Some(Vec::new());
    }
    let dir = market_dir(ticker);
    let mut out = Vec::new();
    let (files, pending_trades) = {
        // Capture file lengths and pending trades atomically across a recorder flush.
        // Decoding must not hold the lock shared with the live recorder.
        let _moving = MOVING.lock().ok()?;
        let mut files = Vec::new();
        let mut day = from - from % DAY_MS;
        while day < to {
            let path = dir.join(format!("{}.{EXT}", day_name(day)));
            if let Ok(file) = std::fs::File::open(&path)
                && let Ok(metadata) = file.metadata()
            {
                files.push((path, file, metadata));
            }
            day += DAY_MS;
        }
        let pending = pending().lock().ok();
        let pending_trades: Vec<_> = pending
            .as_ref()
            .and_then(|pending| pending.get(ticker))
            .into_iter()
            .flatten()
            .filter(|trade| (from..to).contains(&trade.time))
            .take(limit.saturating_add(1))
            .copied()
            .collect();
        (files, pending_trades)
    };
    for (path, file, metadata) in files {
        if metadata.len() > 8 * 1024 * 1024 {
            // Busy days can be larger than the shared RAM cache. Decode one frame
            // at a time and keep only the requested time interval.
            let mut bytes = Vec::with_capacity(metadata.len() as usize);
            if file.take(metadata.len()).read_to_end(&mut bytes).is_err() {
                continue;
            }
            let mut fits = true;
            let damaged = walk(&bytes, Some(from..to), |frame| {
                fits = out.len().saturating_add(frame.len()) <= limit;
                if fits {
                    out.extend_from_slice(frame);
                }
                fits
            });
            if damaged {
                note_damage(&path);
            }
            if !fits {
                return None;
            }
        } else if let Some(trades) = decoded_day(&path, file, &metadata) {
            let low = trades.partition_point(|trade| trade.time < from);
            let high = trades.partition_point(|trade| trade.time < to);
            if out.len().saturating_add(high - low) > limit {
                return None;
            }
            out.extend_from_slice(&trades[low..high]);
        }
    }
    if out.len().saturating_add(pending_trades.len()) > limit {
        return None;
    }
    out.extend(pending_trades);
    out.sort_by_key(|t| t.id);
    out.dedup_by_key(|t| t.id);
    Some(out)
}

/// The newest `keep` kept trades in `[from, to)` (sorted by id), for ranges that hold more
/// trades than fit in memory at once: frames are decoded one at a time and the oldest
/// trades are dropped as the buffer grows. Pending (not yet flushed) trades are included.
pub(crate) fn load_newest(ticker: &Ticker, from: u64, to: u64, keep: usize) -> Vec<AggTrade> {
    if to <= from || keep == 0 {
        return Vec::new();
    }
    let dir = market_dir(ticker);
    let (files, pending_trades) = {
        let Ok(_moving) = MOVING.lock() else {
            return Vec::new();
        };
        let mut files = Vec::new();
        let mut day = from - from % DAY_MS;
        while day < to {
            let path = dir.join(format!("{}.{EXT}", day_name(day)));
            if let Ok(file) = std::fs::File::open(&path)
                && let Ok(metadata) = file.metadata()
            {
                files.push((path, file, metadata.len()));
            }
            day += DAY_MS;
        }
        let pending_trades: Vec<_> = pending()
            .lock()
            .ok()
            .and_then(|pending| pending.get(ticker).cloned())
            .unwrap_or_default()
            .into_iter()
            .filter(|trade| (from..to).contains(&trade.time))
            .collect();
        (files, pending_trades)
    };
    let slack = keep.min(1_000_000);
    let mut out: Vec<AggTrade> = Vec::new();
    let trim = |out: &mut Vec<AggTrade>| {
        out.sort_unstable_by_key(|t| t.id);
        out.dedup_by_key(|t| t.id);
        if out.len() > keep {
            out.drain(..out.len() - keep);
        }
    };
    for (path, file, len) in files {
        let mut bytes = Vec::with_capacity(len as usize);
        if file.take(len).read_to_end(&mut bytes).is_err() {
            continue;
        }
        let damaged = walk(&bytes, Some(from..to), |frame| {
            out.extend_from_slice(frame);
            if out.len() > keep + slack {
                trim(&mut out);
            }
            true
        });
        if damaged {
            note_damage(&path);
        }
    }
    out.extend(pending_trades);
    trim(&mut out);
    out
}

/// A small shared hot cache across panes and adjacent history windows. The on-disk
/// aggregate trade IDs remain the source of truth and the file stamp invalidates
/// the decoded data as soon as a recorder flush adds another frame.
fn decoded_day(
    path: &Path,
    file: std::fs::File,
    metadata: &std::fs::Metadata,
) -> Option<Arc<[AggTrade]>> {
    type CacheEntry = (u64, SystemTime, Instant, Arc<[AggTrade]>);
    static DAYS: OnceLock<Mutex<HashMap<PathBuf, CacheEntry>>> = OnceLock::new();
    const MAX_HOT_TRADES: usize = 600_000;

    let stamp = (metadata.len(), metadata.modified().ok()?);
    let cache = DAYS.get_or_init(Default::default);
    if let Ok(mut days) = cache.lock()
        && let Some((len, modified, used, items)) = days.get_mut(path)
        && (*len, *modified) == stamp
    {
        *used = Instant::now();
        return Some(Arc::clone(items));
    }

    let mut bytes = Vec::with_capacity(stamp.0 as usize);
    file.take(stamp.0).read_to_end(&mut bytes).ok()?;
    let mut trades = Vec::new();
    if decode_frames(&bytes, &mut trades) {
        note_damage(path);
    }
    trades.sort_unstable_by_key(|trade| (trade.time, trade.id));
    let trades: Arc<[AggTrade]> = trades.into();
    if trades.len() <= MAX_HOT_TRADES
        && let Ok(mut days) = cache.lock()
    {
        days.remove(path);
        while days
            .values()
            .map(|(_, _, _, items)| items.len())
            .sum::<usize>()
            + trades.len()
            > MAX_HOT_TRADES
            || days.len() >= 3
        {
            let Some(oldest) = days
                .iter()
                .min_by_key(|(_, (_, _, used, _))| *used)
                .map(|(path, _)| path.clone())
            else {
                break;
            };
            days.remove(&oldest);
        }
        days.insert(
            path.to_owned(),
            (stamp.0, stamp.1, Instant::now(), Arc::clone(&trades)),
        );
    }
    Some(trades)
}

fn push_varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push((v as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn read_varint(bytes: &[u8], at: &mut usize) -> Option<u64> {
    let mut v = 0u64;
    for shift in (0..64).step_by(7) {
        let b = *bytes.get(*at)?;
        *at += 1;
        v |= u64::from(b & 0x7f) << shift;
        if b < 0x80 {
            return Some(v);
        }
    }
    None
}

fn zigzag(v: i64) -> u64 {
    ((v << 1) ^ (v >> 63)) as u64
}

fn unzigzag(v: u64) -> i64 {
    ((v >> 1) as i64) ^ -((v & 1) as i64)
}

/// The fewest decimals that hold every value exactly (None: more than 10).
fn decimals(values: impl Iterator<Item = f64> + Clone) -> Option<u8> {
    (0..=10u8).find(|&d| {
        let scale = 10f64.powi(i32::from(d));
        values.clone().all(|v| {
            let x = v * scale;
            x.is_finite() && x >= 0.0 && x < 4.0e15 && (x - x.round()).abs() < 1e-3
        })
    })
}

/// A whole day of trades (sorted by id) in the recorder's file format.
pub(crate) fn encode_day(trades: &[AggTrade]) -> Vec<u8> {
    let mut out = Vec::new();
    for chunk in trades.chunks(50_000) {
        encode_frame(chunk, &mut out);
    }
    out
}

fn encode_frame(trades: &[AggTrade], out: &mut Vec<u8>) {
    let mut payload = vec![VERSION];
    let (pd, qd) = match (
        decimals(trades.iter().map(|t| t.price)),
        decimals(trades.iter().map(|t| t.qty)),
    ) {
        (Some(p), Some(q)) => (p, q),
        _ => (RAW, RAW),
    };
    payload.push(pd);
    payload.push(qd);
    push_varint(&mut payload, trades.len() as u64);
    let (ps, qs) = (10f64.powi(i32::from(pd)), 10f64.powi(i32::from(qd)));
    let (mut id, mut time, mut price) = (0u64, 0i64, 0i64);
    for (i, t) in trades.iter().enumerate() {
        if i == 0 {
            push_varint(&mut payload, t.id);
            push_varint(&mut payload, t.time);
        } else {
            push_varint(&mut payload, t.id - id);
            push_varint(&mut payload, zigzag(t.time as i64 - time));
        }
        if pd == RAW {
            payload.extend_from_slice(&t.price.to_le_bytes());
            payload.extend_from_slice(&t.qty.to_le_bytes());
            payload.push(u8::from(t.is_sell));
        } else {
            let p = (t.price * ps).round() as i64;
            push_varint(&mut payload, zigzag(p - price));
            price = p;
            let q = (t.qty * qs).round() as u64;
            push_varint(&mut payload, (q << 1) | u64::from(t.is_sell));
        }
        id = t.id;
        time = t.time as i64;
    }
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(&payload);
}

/// The whole frame at `at` (its trades of `interval` in `trades`), and where the next one starts.
fn frame_at(
    bytes: &[u8],
    at: usize,
    interval: Option<&std::ops::Range<u64>>,
    trades: &mut Vec<AggTrade>,
) -> Option<usize> {
    let start = at + 4;
    let len = u32::from_le_bytes(bytes.get(at..start)?.try_into().ok()?) as usize;
    let end = start.checked_add(len)?;
    trades.clear();
    decode_frame_into(bytes.get(start..end)?, interval, trades)?;
    Some(end)
}

/// Hands the trades of every frame to `take` until it says stop. Where the bytes are no frame
/// (a PC that lost power while they were written leaves a stretch of zeros), goes on at the next
/// whole one; whether that happened.
fn walk(
    bytes: &[u8],
    interval: Option<std::ops::Range<u64>>,
    mut take: impl FnMut(&[AggTrade]) -> bool,
) -> bool {
    let mut at = 0;
    let mut damaged = false;
    let mut trades = Vec::new();
    while at + 4 < bytes.len() {
        let next = frame_at(bytes, at, interval.as_ref(), &mut trades).or_else(|| {
            // (nothing whole after it: the end was cut off, which is not worth a repair)
            let next = (at + 1..bytes.len())
                .find_map(|at| frame_at(bytes, at, interval.as_ref(), &mut trades))?;
            damaged = true;
            Some(next)
        });
        let Some(next) = next else {
            break;
        };
        if !take(&trades) {
            break;
        }
        at = next;
    }
    damaged
}

/// Adds every trade that can be read; whether some of the bytes could not be.
fn decode_frames(bytes: &[u8], out: &mut Vec<AggTrade>) -> bool {
    walk(bytes, None, |frame| {
        out.extend_from_slice(frame);
        true
    })
}

/// The trades of a day file in `[from, to)`; false when there are more than `limit`.
pub(crate) fn decode_day_range(
    reader: impl Read,
    len: u64,
    from: u64,
    to: u64,
    out: &mut Vec<AggTrade>,
    limit: usize,
) -> bool {
    let mut bytes = Vec::with_capacity(len as usize);
    if reader.take(len).read_to_end(&mut bytes).is_err() {
        return true;
    }
    let mut fits = true;
    walk(&bytes, Some(from..to), |frame| {
        fits = out.len().saturating_add(frame.len()) <= limit;
        if fits {
            // a day has millions: grown by a quarter, not to twice the size
            if out.capacity() - out.len() < frame.len() {
                out.reserve_exact(frame.len().max(out.len() / 4));
            }
            out.extend_from_slice(frame);
        }
        fits
    });
    fits
}

// ---- repair ---------------------------------------------------------------------------------

/// The days a power cut can have damaged (the newest files of every market), checked once when
/// the recorder starts. A finished day is completed from Binance's file of it; in today's the
/// unreadable stretch is taken out, and its trades, now a plain gap in the ids, are fetched
/// with the chart's other gaps.
fn check_newest(root: &Path) {
    let now = exchange::clock::now_ms();
    let today = now - now % DAY_MS;
    for market in std::fs::read_dir(root).into_iter().flatten().flatten() {
        for back in 0..3 {
            let name = format!("{}.{EXT}", day_name(today.saturating_sub(back * DAY_MS)));
            let path = market.path().join(name);
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            if !walk(&bytes, None, |_| true) {
                continue;
            }
            if back > 0 {
                note_damage(&path);
                continue;
            }
            match clean_day(&path) {
                Ok(kept) => log::info!(
                    "binance recorder: {} had an unreadable stretch (power lost while it was \
                     written?); {kept} trades kept, the missing ones are fetched with the chart",
                    path.display()
                ),
                Err(why) => log::warn!("binance recorder: {}: {why}", path.display()),
            }
        }
    }
}

/// Writes a day file anew with only what can be read of it. How many trades it holds.
fn clean_day(path: &Path) -> std::io::Result<usize> {
    let _moving = MOVING
        .lock()
        .map_err(|_| std::io::Error::other("the recorder stopped"))?;
    let mut trades = Vec::new();
    decode_frames(&std::fs::read(path)?, &mut trades);
    trades.sort_unstable_by_key(|t| t.id);
    trades.dedup_by_key(|t| t.id);
    let part = path.with_extension("agg.part");
    let mut file = std::fs::File::create(&part)?;
    file.write_all(&encode_day(&trades))?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(part, path)?;
    Ok(trades.len())
}

/// A damaged day was read: its missing trades are fetched once, in the background, from
/// Binance's file of that day (out some hours after the day ends).
fn note_damage(path: &Path) {
    static SEEN: OnceLock<Mutex<std::collections::HashSet<PathBuf>>> = OnceLock::new();
    let new = SEEN
        .get_or_init(Default::default)
        .lock()
        .is_ok_and(|mut seen| seen.insert(path.to_owned()));
    if !new {
        return;
    }
    log::warn!(
        "binance recorder: part of {} cannot be read (power lost while it was written?); \
         fetching that day again",
        path.display()
    );
    let path = path.to_owned();
    let _ = std::thread::Builder::new()
        .name("vaynex-trade-repair".into())
        .spawn(move || {
            // one download at a time
            static ONE: Mutex<()> = Mutex::new(());
            let repaired = {
                let _one = ONE.lock();
                repair(&path)
            };
            match repaired {
                Ok(added) => log::info!(
                    "binance recorder: {} repaired, {added} trades added",
                    path.display()
                ),
                Err(why) => {
                    log::warn!(
                        "binance recorder: {} not repaired yet: {why}",
                        path.display()
                    );
                    // (Binance's file of a day comes out some hours after it): asked again
                    // when the day is read an hour from now or later
                    std::thread::sleep(std::time::Duration::from_secs(3_600));
                    if let Ok(mut seen) = SEEN.get_or_init(Default::default).lock() {
                        seen.remove(&path);
                    }
                }
            }
        });
}

/// `BinanceLinear_BTCUSDT/2026-12-09.agg` -> the market and the day.
fn market_of(path: &Path) -> Option<(Ticker, u64)> {
    let market = path.parent()?.file_name()?.to_str()?;
    let symbol = market.strip_prefix(&format!("{:?}_", Exchange::BinanceLinear))?;
    let day = chrono::NaiveDate::parse_from_str(path.file_stem()?.to_str()?, "%Y-%m-%d").ok()?;
    let day = day.and_hms_opt(0, 0, 0)?.and_utc().timestamp_millis();
    Some((Ticker::new(symbol, Exchange::BinanceLinear), day as u64))
}

/// Writes a day file anew from what can be read of it and Binance's file of the day; the
/// damaged one stays beside it (`.agg.damaged`). How many trades came from Binance.
fn repair(path: &Path) -> Result<usize, String> {
    let (ticker, day) = market_of(path).ok_or("unknown market")?;
    if exchange::clock::now_ms() < day + DAY_MS {
        return Err("the day is not over".into());
    }
    // only the market's name is read of it
    let info = exchange::TickerInfo::new(ticker, 0.01, 0.001, None);
    let archive = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?
        .block_on(exchange::adapter::aggtrades::fetch_day_archive(info, day))
        .map_err(|e| e.to_string())?
        .ok_or("Binance has no file of the day")?;
    replace_day(path, &archive).map_err(|e| e.to_string())
}

fn replace_day(path: &Path, archive: &[AggTrade]) -> std::io::Result<usize> {
    let _moving = MOVING
        .lock()
        .map_err(|_| std::io::Error::other("the recorder stopped"))?;
    let mut trades = Vec::new();
    decode_frames(&std::fs::read(path)?, &mut trades);
    let had: std::collections::HashSet<u64> = trades.iter().map(|t| t.id).collect();
    let before = trades.len();
    trades.extend(archive.iter().filter(|t| !had.contains(&t.id)));
    let added = trades.len() - before;
    trades.sort_unstable_by_key(|t| t.id);
    trades.dedup_by_key(|t| t.id);
    let part = path.with_extension("agg.part");
    let mut file = std::fs::File::create(&part)?;
    file.write_all(&encode_day(&trades))?;
    file.sync_all()?;
    drop(file);
    let kept = path.with_extension("agg.damaged");
    if kept.exists() {
        std::fs::remove_file(path)?;
    } else {
        std::fs::rename(path, kept)?;
    }
    std::fs::rename(part, path)?;
    Ok(added)
}

fn decode_frame_into(
    p: &[u8],
    interval: Option<&std::ops::Range<u64>>,
    trades: &mut Vec<AggTrade>,
) -> Option<()> {
    if *p.first()? != VERSION {
        return None;
    }
    let (pd, qd) = (*p.get(1)?, *p.get(2)?);
    if (pd > 10 || qd > 10) && (pd, qd) != (RAW, RAW) {
        return None;
    }
    let mut at = 3;
    let count = read_varint(p, &mut at)?;
    let (ps, qs) = (10f64.powi(i32::from(pd)), 10f64.powi(i32::from(qd)));
    let (mut id, mut time, mut price) = (0u64, 0i64, 0i64);
    for i in 0..count {
        if i == 0 {
            id = read_varint(p, &mut at)?;
            time = read_varint(p, &mut at)? as i64;
        } else {
            // (ids only go up: zeros after half a frame would read as trades)
            let step = read_varint(p, &mut at)?;
            id = id.checked_add(step).filter(|_| step > 0)?;
            time = time.checked_add(unzigzag(read_varint(p, &mut at)?))?;
        }
        let (price_f, qty_f, is_sell) = if pd == RAW {
            let pr = f64::from_le_bytes(p.get(at..at + 8)?.try_into().ok()?);
            let q = f64::from_le_bytes(p.get(at + 8..at + 16)?.try_into().ok()?);
            let s = *p.get(at + 16)? != 0;
            at += 17;
            (pr, q, s)
        } else {
            price = price.checked_add(unzigzag(read_varint(p, &mut at)?))?;
            let q_side = read_varint(p, &mut at)?;
            (
                price as f64 / ps,
                (q_side >> 1) as f64 / qs,
                q_side & 1 == 1,
            )
        };
        let time = time as u64;
        if interval.is_none_or(|interval| interval.contains(&time)) {
            trades.push(AggTrade {
                id,
                time,
                price: price_f,
                qty: qty_f,
                is_sell,
            });
        }
    }
    // bytes left over: not a frame
    (count > 0 && at == p.len()).then_some(())
}

/// Expired days go first; then, while the folder is over SIZE_CAP, the oldest days of
/// any market (today's files are never deleted).
fn prune(root: &Path) {
    let now = exchange::clock::now_ms();
    prune_at(root, now, SIZE_CAP);
}

fn prune_at(root: &Path, now: u64, size_cap: u64) {
    let today = day_name(now - now % DAY_MS);
    let oldest_kept = day_name(oldest_kept_day(now));
    let suffix = format!(".{EXT}");
    let damaged = format!(".{EXT}.damaged");
    let mut files: Vec<(String, PathBuf, u64)> = Vec::new();
    for market in std::fs::read_dir(root).into_iter().flatten().flatten() {
        for day in std::fs::read_dir(market.path())
            .into_iter()
            .flatten()
            .flatten()
        {
            let name = day.file_name().to_string_lossy().into_owned();
            let Some(stem) = name.split('.').next().filter(|s| s.len() == 10) else {
                continue;
            };
            let size = day.metadata().map_or(0, |m| m.len());
            if name.ends_with(&suffix) || name.ends_with(&damaged) {
                if stem < oldest_kept.as_str() {
                    let _ = std::fs::remove_file(day.path());
                    continue;
                }
            }
            files.push((stem.to_owned(), day.path(), size));
        }
    }
    let mut total: u64 = files.iter().map(|f| f.2).sum();
    if total <= size_cap {
        return;
    }
    files.sort();
    for (stem, path, size) in files {
        if total <= size_cap || stem >= today {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            log::info!(
                "trade recorder: over {} MB, deleted {}",
                size_cap >> 20,
                path.display()
            );
            total -= size;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(id: u64, time: u64, price: f64, qty: f64, is_sell: bool) -> AggTrade {
        AggTrade {
            id,
            time,
            price,
            qty,
            is_sell,
        }
    }

    #[test]
    fn binance_cache_keeps_180_utc_days_including_today() {
        let today = 21_000 * DAY_MS;
        assert_eq!(oldest_kept_day(today), today - 179 * DAY_MS);
        assert_eq!(oldest_kept_day(today + DAY_MS - 1), today - 179 * DAY_MS);
        assert_eq!(oldest_kept_day(today + DAY_MS), today - 178 * DAY_MS);
    }

    #[test]
    fn size_pruning_removes_oldest_days_and_preserves_todays_file() {
        let root =
            std::env::temp_dir().join(format!("vaynex-trade-prune-{}", uuid::Uuid::new_v4()));
        let market = root.join("test-market");
        std::fs::create_dir_all(&market).unwrap();
        let today = 21_000 * DAY_MS;
        let path = |days_ago| market.join(format!("{}.agg", day_name(today - days_ago * DAY_MS)));
        for days_ago in [0, 1, 2, 180] {
            std::fs::write(path(days_ago), [0u8; 8]).unwrap();
        }
        prune_at(&root, today, 16);
        assert!(!path(180).exists());
        assert!(!path(2).exists());
        assert!(path(1).exists());
        assert!(path(0).exists());
        prune_at(&root, today, 4);
        assert!(!path(1).exists());
        assert!(path(0).exists());
        std::fs::remove_file(path(0)).unwrap();
        std::fs::remove_dir(&market).unwrap();
        std::fs::remove_dir(&root).unwrap();
    }

    #[test]
    fn large_day_reader_keeps_only_the_requested_range_and_skips_partial_tail() {
        let mut bytes = Vec::new();
        encode_frame(
            &[t(1, 30, 10.0, 1.0, false), t(2, 40, 11.0, 1.0, true)],
            &mut bytes,
        );
        encode_frame(
            &[t(3, 10, 12.0, 1.0, false), t(4, 20, 13.0, 1.0, true)],
            &mut bytes,
        );
        encode_frame(&[t(5, 30, 14.0, 1.0, false)], &mut bytes);
        bytes.pop();
        let mut result = Vec::new();
        assert!(decode_day_range(
            bytes.as_slice(),
            bytes.len() as u64,
            20,
            40,
            &mut result,
            10
        ));
        assert_eq!(
            result.iter().map(|trade| trade.id).collect::<Vec<_>>(),
            [1, 4]
        );
    }

    #[test]
    fn frame_round_trip() {
        let trades = vec![
            t(9_000_000_001, 1_790_000_000_123, 4123.45, 0.012, true),
            t(9_000_000_002, 1_790_000_000_123, 4123.44, 1.5, false),
            t(9_000_000_007, 1_790_000_000_400, 4124.0, 120.0, false),
            t(9_000_000_008, 1_790_000_000_399, 4122.99, 0.001, true),
        ];
        let mut bytes = Vec::new();
        encode_frame(&trades, &mut bytes);
        encode_frame(&trades[..1], &mut bytes);
        // a frame cut off by a crash is skipped
        bytes.extend_from_slice(&[200, 0, 0, 0, 1, 2]);
        let mut back = Vec::new();
        decode_frames(&bytes, &mut back);
        assert_eq!(back.len(), 5);
        assert_eq!(&back[..4], &trades[..]);
        assert!(bytes.len() < 4 * 25, "{} bytes", bytes.len());
    }

    #[test]
    fn a_stretch_of_zeros_costs_only_its_own_trades() {
        let trades: Vec<_> = (0..300u64)
            .map(|i| {
                t(
                    1_000 + i,
                    1_790_000_000_000 + i * 50,
                    4123.0,
                    0.5,
                    i % 2 == 0,
                )
            })
            .collect();
        for zeros in [4096usize, 4097, 4098, 4099] {
            let mut bytes = Vec::new();
            encode_frame(&trades[..100], &mut bytes);
            // half a frame was written, the rest reads as zeros
            let mut lost = Vec::new();
            encode_frame(&trades[100..200], &mut lost);
            bytes.extend_from_slice(&lost[..lost.len() / 2]);
            bytes.resize(bytes.len() + zeros, 0);
            encode_frame(&trades[200..], &mut bytes);
            let mut back = Vec::new();
            assert!(decode_frames(&bytes, &mut back));
            assert_eq!(back.len(), 200, "{zeros}");
            assert_eq!((back[99].id, back[100].id), (1_099, 1_200));

            let dir = std::env::temp_dir().join(format!("vaynex-repair-{}", uuid::Uuid::new_v4()));
            let path = dir.join("BinanceLinear_BTCUSDT").join("2026-12-09.agg");
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, &bytes).unwrap();
            assert_eq!(market_of(&path).unwrap().1, 1_796_774_400_000);
            assert_eq!(replace_day(&path, &trades[50..250]).unwrap(), 100);
            back.clear();
            assert!(!decode_frames(&std::fs::read(&path).unwrap(), &mut back));
            assert_eq!(back, trades);
            assert_eq!(
                std::fs::read(path.with_extension("agg.damaged")).unwrap(),
                bytes
            );
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn todays_file_is_cleaned_and_takes_new_trades() {
        let dir = std::env::temp_dir().join(format!("vaynex-clean-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("2026-12-23.agg");
        let trades = |from: u64| -> Vec<AggTrade> {
            (from..from + 50)
                .map(|i| t(i, 1_000 + i, 3600.5, 0.25, i % 2 == 0))
                .collect()
        };
        let mut bytes = encode_day(&trades(1));
        bytes.extend([0; 4096]);
        bytes.extend(encode_day(&trades(101)));
        std::fs::write(&path, &bytes).unwrap();
        assert_eq!(clean_day(&path).unwrap(), 100);
        let mut bytes = std::fs::read(&path).unwrap();
        bytes.extend(encode_day(&trades(151)));
        let mut read = Vec::new();
        assert!(!decode_frames(&bytes, &mut read));
        let ids: Vec<u64> = read.iter().map(|t| t.id).collect();
        assert_eq!(ids, (1..51).chain(101..201).collect::<Vec<_>>());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Repairs the damaged files of one day under VAYNEX_REPAIR (a footprint_record folder).
    #[test]
    #[ignore = "downloads Binance's day files"]
    fn repair_day() {
        let root = PathBuf::from(std::env::var_os("VAYNEX_REPAIR").unwrap());
        let day = std::env::var("VAYNEX_REPAIR_DAY").unwrap();
        for market in std::fs::read_dir(root).unwrap().flatten() {
            let path = market.path().join(format!("{day}.{EXT}"));
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            let mut trades = Vec::new();
            if !decode_frames(&bytes, &mut trades) {
                continue;
            }
            let added = repair(&path);
            let mut after = Vec::new();
            let bad = decode_frames(&std::fs::read(&path).unwrap(), &mut after);
            after.dedup_by_key(|t| t.id);
            let holes = after.windows(2).filter(|w| w[1].id != w[0].id + 1).count();
            println!(
                "{}: readable {} -> {} trades, {added:?} from Binance, damaged {bad}, holes {holes}",
                market.file_name().to_string_lossy(),
                trades.len(),
                after.len()
            );
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    }

    #[test]
    fn odd_values_stored_raw() {
        let trades = vec![t(1, 2, 1.0 / 3.0, 0.5, false), t(2, 3, 2.0, 1e-12, true)];
        let mut bytes = Vec::new();
        encode_frame(&trades, &mut bytes);
        let mut back = Vec::new();
        decode_frames(&bytes, &mut back);
        assert_eq!(back, trades);
    }

    #[test]
    fn varints() {
        for v in [0u64, 1, 127, 128, 300, u64::MAX] {
            let mut b = Vec::new();
            push_varint(&mut b, v);
            let mut at = 0;
            assert_eq!(read_varint(&b, &mut at), Some(v));
        }
        for v in [0i64, -1, 1, -300, i64::MAX / 2] {
            assert_eq!(unzigzag(zigzag(v)), v);
        }
    }
}
