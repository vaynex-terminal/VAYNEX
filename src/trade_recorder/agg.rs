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
use std::io::{BufReader, Read, Write};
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
                .and_then(|mut f| f.write_all(&bytes));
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
            if !decode_day_range(
                BufReader::new(file),
                metadata.len(),
                from,
                to,
                &mut out,
                limit,
            ) {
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
                files.push((file, metadata.len()));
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
    let (mut header, mut payload, mut frame) = ([0u8; 4], Vec::new(), Vec::new());
    for (file, len) in files {
        let mut reader = BufReader::new(file);
        let mut remaining = len;
        while remaining >= 4 && reader.read_exact(&mut header).is_ok() {
            remaining -= 4;
            let size = u32::from_le_bytes(header);
            if u64::from(size) > remaining {
                break;
            }
            remaining -= u64::from(size);
            payload.resize(size as usize, 0);
            if reader.read_exact(&mut payload).is_err() {
                break;
            }
            frame.clear();
            if decode_frame_into(&payload, Some(from..to), &mut frame).is_some() {
                out.extend_from_slice(&frame);
                if out.len() > keep + slack {
                    trim(&mut out);
                }
            }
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
    decode_frames(&bytes, &mut trades);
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

fn decode_frames(bytes: &[u8], out: &mut Vec<AggTrade>) {
    let mut at = 0;
    while at + 4 <= bytes.len() {
        let len =
            u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]) as usize;
        at += 4;
        let Some(payload) = bytes.get(at..at + len) else {
            break; // cut off by a crash
        };
        at += len;
        if decode_frame(payload, out).is_none() {
            log::warn!("binance recorder: unreadable frame skipped");
        }
    }
}

pub(crate) fn decode_day_range(
    mut reader: impl Read,
    mut remaining: u64,
    from: u64,
    to: u64,
    out: &mut Vec<AggTrade>,
    limit: usize,
) -> bool {
    let mut header = [0; 4];
    let mut payload = Vec::new();
    let mut frame = Vec::new();
    while remaining >= 4 && reader.read_exact(&mut header).is_ok() {
        remaining -= 4;
        let len = u32::from_le_bytes(header);
        if u64::from(len) > remaining {
            break;
        }
        remaining -= u64::from(len);
        payload.resize(len as usize, 0);
        if reader.read_exact(&mut payload).is_err() {
            break;
        }
        frame.clear();
        if decode_frame_into(&payload, Some(from..to), &mut frame).is_some() {
            if out.len().saturating_add(frame.len()) > limit {
                return false;
            }
            out.extend_from_slice(&frame);
        } else {
            log::warn!("binance recorder: unreadable frame skipped");
        }
    }
    true
}

fn decode_frame(p: &[u8], out: &mut Vec<AggTrade>) -> Option<()> {
    let mut trades = Vec::new();
    decode_frame_into(p, None, &mut trades)?;
    out.extend(trades);
    Some(())
}

fn decode_frame_into(
    p: &[u8],
    interval: Option<std::ops::Range<u64>>,
    trades: &mut Vec<AggTrade>,
) -> Option<()> {
    if *p.first()? != VERSION {
        return None;
    }
    let (pd, qd) = (*p.get(1)?, *p.get(2)?);
    let mut at = 3;
    let count = read_varint(p, &mut at)?;
    let (ps, qs) = (10f64.powi(i32::from(pd)), 10f64.powi(i32::from(qd)));
    let (mut id, mut time, mut price) = (0u64, 0i64, 0i64);
    for i in 0..count {
        if i == 0 {
            id = read_varint(p, &mut at)?;
            time = read_varint(p, &mut at)? as i64;
        } else {
            id += read_varint(p, &mut at)?;
            time += unzigzag(read_varint(p, &mut at)?);
        }
        let (price_f, qty_f, is_sell) = if pd == RAW {
            let pr = f64::from_le_bytes(p.get(at..at + 8)?.try_into().ok()?);
            let q = f64::from_le_bytes(p.get(at + 8..at + 16)?.try_into().ok()?);
            let s = *p.get(at + 16)? != 0;
            at += 17;
            (pr, q, s)
        } else {
            price += unzigzag(read_varint(p, &mut at)?);
            let q_side = read_varint(p, &mut at)?;
            (
                price as f64 / ps,
                (q_side >> 1) as f64 / qs,
                q_side & 1 == 1,
            )
        };
        let time = time as u64;
        if interval
            .as_ref()
            .is_none_or(|interval| interval.contains(&time))
        {
            trades.push(AggTrade {
                id,
                time,
                price: price_f,
                qty: qty_f,
                is_sell,
            });
        }
    }
    Some(())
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
            if name.ends_with(&suffix) {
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
