//! Past trades of the other gold venues (`gold_venues`), fetched from the venues themselves, so
//! bars from while VAYNEX was closed count them too.
//!
//! Bybit publishes one file per UTC day (about 01:15 UTC the day after), OKX one per day of
//! 16:00-16:00 UTC, with its newer trades on REST; Gate (180 days) and Bitget (90 days) answer
//! for any span. Hyperliquid's and PAXG's trades are recorded live only; XYZ100's come from the
//! trade recorder (`trade_recorder`: the watchlist's markets) where it ran.
//!
//! Each trade is put on Binance XAUUSDT's level by the median gap of the minutes around it
//! (Binance's minute close minus the venue's last trade of that minute).
//!
//! Kept next to the recordings: `<venue>/hist/<day>.bin` (rows as recorded) and `<day>.cov`,
//! the spans held ("from to bytes" per line). Where a span is held it replaces the recording.
//! One quiet thread per venue works from the newest missing hour back and stops at the oldest
//! bar a chart asked for.

use crate::gold_venues::{self, DAY_MS, Market, RECORD, VENUES};
use exchange::adapter::extra_venues::ExtraVenue;
use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

const HOUR_MS: u64 = 3_600_000;
const MINUTE_MS: u64 = 60_000;
/// Between two requests to one venue.
const PAUSE: Duration = Duration::from_millis(200);
const FILE_LIMIT: u64 = 128 * 1024 * 1024;
/// OKX's day files run from 16:00 UTC the day before.
const OKX_FILE_SHIFT: u64 = 8 * HOUR_MS;

/// One trade as a venue gives it: (time, price, oz, sell).
type Raw = (u64, f64, f64, bool);
type Span = (u64, u64);

pub fn has_history(index: usize) -> bool {
    matches!(
        VENUES[index].venue,
        ExtraVenue::GatePerp | ExtraVenue::BitgetPerp | ExtraVenue::OkxPerp | ExtraVenue::BybitPerp
    ) || VENUES[index].market == Market::Us100
}

// ---- what is wanted -------------------------------------------------------------------------

/// The oldest time each market's charts show (0 = none asked).
static WANTED_FROM: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];
/// Since when each venue has been recorded without a break (0 = not now).
static LIVE_SINCE: [AtomicU64; VENUES.len()] = [const { AtomicU64::new(0) }; VENUES.len()];

/// Since when the venue has been recorded without a break (0 = not now).
pub fn live_since(index: usize) -> u64 {
    LIVE_SINCE[index].load(Ordering::Relaxed)
}

pub fn set_live_since(index: usize, time: u64) {
    LIVE_SINCE[index].store(time, Ordering::Relaxed);
}

/// Has the trades since `from` fetched (called while charts load; cheap).
pub fn want(market: Market, from: u64) {
    let oldest =
        exchange::clock::now_ms().saturating_sub(data::chart::venue_span::HISTORY_DAYS * DAY_MS);
    let from = from.max(oldest);
    let wanted = &WANTED_FROM[market as usize];
    let old = wanted.load(Ordering::Relaxed);
    if old == 0 || from < old {
        wanted.store(from, Ordering::Relaxed);
    }
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        for index in (0..VENUES.len()).filter(|&i| has_history(i)) {
            let _ = std::thread::Builder::new()
                .name(format!("gold-{}", VENUES[index].key))
                .spawn(move || work(index));
        }
    });
}

static PROGRESS: Mutex<[Option<String>; VENUES.len()]> = Mutex::new([const { None }; VENUES.len()]);

/// "loading history 18 Dec" while a venue's past trades load.
pub fn progress(index: usize) -> Option<String> {
    PROGRESS.lock().ok()?[index].clone()
}

fn set_progress(index: usize, text: Option<String>) {
    if let Ok(mut p) = PROGRESS.lock() {
        p[index] = text;
    }
}

// ---- store ----------------------------------------------------------------------------------

fn hist_dir(root: &Path, index: usize) -> PathBuf {
    gold_venues::venue_dir(root, index).join("hist")
}

fn cov_path(root: &Path, index: usize, day: u64) -> PathBuf {
    hist_dir(root, index).join(gold_venues::day_name(day).replace(".bin", ".cov"))
}

/// Spans held of a day (both ends included), and the bytes of rows they stand for.
fn coverage(root: &Path, index: usize, day: u64) -> (Vec<Span>, u64) {
    let text = std::fs::read_to_string(cov_path(root, index, day)).unwrap_or_default();
    let mut bytes = 0;
    let mut spans = Vec::new();
    for line in text.lines() {
        let n: Vec<u64> = line.split(' ').filter_map(|x| x.parse().ok()).collect();
        if let [from, to, end] = n[..] {
            spans.push((from, to));
            bytes = end;
        }
    }
    (merge_spans(spans), bytes)
}

fn merge_spans(mut spans: Vec<Span>) -> Vec<Span> {
    spans.sort_unstable();
    let mut out: Vec<Span> = Vec::new();
    for (from, to) in spans {
        match out.last_mut() {
            Some(last) if from <= last.1.saturating_add(1) => last.1 = last.1.max(to),
            _ => out.push((from, to)),
        }
    }
    out
}

/// `span` less `held` (merged spans).
fn uncovered(span: Span, held: &[Span]) -> Vec<Span> {
    let (mut from, to) = span;
    let mut out = Vec::new();
    for &(a, b) in held {
        if b < from {
            continue;
        }
        if a > to {
            break;
        }
        if a > from {
            out.push((from, a - 1));
        }
        from = b + 1;
    }
    if from <= to {
        out.push((from, to));
    }
    out
}

/// Keeps the trades of `span` (ascending, one day): rows first, then the span, so a crash in
/// between leaves rows no span stands for, which the next write cuts off.
fn store(
    root: &Path,
    index: usize,
    span: Span,
    rows: &[(Raw, Option<f64>)],
) -> std::io::Result<()> {
    let day = span.0 / DAY_MS;
    let dir = hist_dir(root, index);
    std::fs::create_dir_all(&dir)?;
    let (held, bytes) = coverage(root, index, day);
    let new = uncovered(span, &held);
    if new.is_empty() {
        return Ok(());
    }
    let mut buffer = Vec::with_capacity(rows.len() * RECORD);
    for ((time, price, oz, sell), level) in rows {
        if new.iter().any(|(a, b)| (a..=b).contains(&time)) {
            buffer.extend_from_slice(&gold_venues::row(*time, *price, *level, *oz, *sell));
        }
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(gold_venues::day_name(day)))?;
    file.set_len(bytes)?;
    file.seek(SeekFrom::Start(bytes))?;
    file.write_all(&buffer)?;
    file.sync_data()?;
    let end = bytes + buffer.len() as u64;
    let mut cov = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(cov_path(root, index, day))?;
    let lines: String = new
        .iter()
        .map(|(a, b)| format!("{a} {b} {end}\n"))
        .collect();
    cov.write_all(lines.as_bytes())
}

/// The day's rows held, and the spans they cover.
pub fn read_day(root: &Path, index: usize, day: u64) -> (Vec<u8>, Vec<Span>) {
    let (spans, bytes) = coverage(root, index, day);
    if spans.is_empty() {
        return (Vec::new(), spans);
    }
    let mut rows = Vec::new();
    let read = std::fs::File::open(hist_dir(root, index).join(gold_venues::day_name(day)))
        .and_then(|file| file.take(bytes).read_to_end(&mut rows));
    if read.is_err() || rows.len() as u64 != bytes {
        return (Vec::new(), Vec::new());
    }
    (rows, spans)
}

/// The spans of the day the venue itself gave.
pub fn held(root: &Path, index: usize, day: u64) -> Vec<Span> {
    coverage(root, index, day).0
}

/// The past days each venue turned on is held for in full: changes when more come in.
pub fn held_days(root: &Path) -> Vec<(usize, u64)> {
    let today = exchange::clock::now_ms() / DAY_MS;
    let mut held = Vec::new();
    for index in gold_venues::wanted(Market::Gold) {
        for day in today.saturating_sub(gold_venues::KEEP_DAYS)..today {
            let whole = (day * DAY_MS, (day + 1) * DAY_MS - 1);
            if uncovered(whole, &coverage(root, index, day).0).is_empty() {
                held.push((index, day));
            }
        }
    }
    held
}

fn prune(root: &Path, index: usize) {
    let today = exchange::clock::now_ms() / DAY_MS;
    let oldest = gold_venues::day_name(today.saturating_sub(gold_venues::KEEP_DAYS));
    for item in std::fs::read_dir(hist_dir(root, index))
        .into_iter()
        .flatten()
        .flatten()
    {
        let name = item.file_name().to_string_lossy().into_owned();
        if name.len() == oldest.len() && name[..8] < oldest[..8] {
            let _ = std::fs::remove_file(item.path());
        }
    }
}

// ---- worker ---------------------------------------------------------------------------------

/// The newest span still missing, at most the day it is in.
fn missing(root: &Path, index: usize, absent: &HashMap<u64, Instant>) -> Option<Span> {
    let from = WANTED_FROM[VENUES[index].market as usize].load(Ordering::Relaxed);
    if from == 0 {
        return None;
    }
    let bybit = VENUES[index].venue == ExtraVenue::BybitPerp;
    let now = exchange::clock::now_ms();
    let live = LIVE_SINCE[index].load(Ordering::Relaxed);
    let settled = now.saturating_sub(MINUTE_MS + 30_000);
    // from `live` on the recording has every trade: the end stands still there
    let fixed_end = bybit || (live != 0 && live <= settled);
    let mut to = if fixed_end && live != 0 {
        settled.min(live)
    } else {
        settled
    };
    if bybit {
        // whole days, once their file is out
        to = to.min((now.saturating_sub(75 * MINUTE_MS) / DAY_MS * DAY_MS).saturating_sub(1));
    }
    if from >= to {
        return None;
    }
    for day in (from / DAY_MS..=to / DAY_MS).rev() {
        if absent
            .get(&day)
            .is_some_and(|at| at.elapsed() < Duration::from_secs(1_800))
        {
            continue;
        }
        let start = day * DAY_MS;
        let a = if bybit {
            start
        } else {
            start.max(from / HOUR_MS * HOUR_MS)
        };
        let span = (a, to.min(start + DAY_MS - 1));
        let (held, _) = coverage(root, index, day);
        if let Some(&(a, b)) = uncovered(span, &held).last()
            // while the end keeps moving, wait until there is something to ask for
            && b - a >= if fixed_end { 1_000 } else { 300_000 }
        {
            return Some((a, b));
        }
    }
    None
}

fn work(index: usize) {
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return;
    };
    let Ok(client) = reqwest::Client::builder()
        .user_agent("VAYNEX/gold-history")
        .timeout(Duration::from_secs(60))
        .https_only(true)
        .build()
    else {
        return;
    };
    let root = gold_venues::root();
    prune(&root, index);
    let mut absent = HashMap::new();
    let mut failures = 0u32;
    loop {
        let span = gold_venues::is_on(index)
            .then(|| missing(&root, index, &absent))
            .flatten();
        let Some(span) = span else {
            set_progress(index, None);
            std::thread::sleep(Duration::from_secs(5));
            continue;
        };
        set_progress(
            index,
            chrono::DateTime::from_timestamp_millis(span.1 as i64)
                .map(|t| format!("loading history, {}", t.format("%-d %b %H:%M"))),
        );
        let result = runtime.block_on(fetch(&client, &root, index, span));
        match result {
            Ok(Some(_)) => failures = 0,
            Ok(None) => {
                absent.insert(span.1 / DAY_MS, Instant::now());
            }
            Err(e) => {
                failures += 1;
                log::warn!("gold venues: {} history: {e}", VENUES[index].name);
                set_progress(index, Some("history: retrying".to_owned()));
                std::thread::sleep(Duration::from_secs(u64::from(failures.min(20)) * 15));
            }
        }
        std::thread::sleep(PAUSE);
    }
}

/// Fetches the newest piece of `span` and keeps it. None = the venue has no file for it yet.
async fn fetch(
    client: &reqwest::Client,
    root: &Path,
    index: usize,
    span: Span,
) -> Result<Option<usize>, String> {
    let venue = VENUES[index].venue;
    let hour = (span.0.max(span.1 / HOUR_MS * HOUR_MS), span.1);
    let (got, mut raw) = match venue {
        ExtraVenue::BybitPerp => {
            let Some(raw) = bybit_day(client, span.0 / DAY_MS).await? else {
                return Ok(None);
            };
            (span, raw)
        }
        ExtraVenue::OkxPerp => {
            // the file whose 24 hours hold the end of the span, when it saves many requests
            let file_day = (span.1 + OKX_FILE_SHIFT) / DAY_MS;
            let window = (
                file_day * DAY_MS - OKX_FILE_SHIFT,
                (file_day + 1) * DAY_MS - OKX_FILE_SHIFT - 1,
            );
            let part = (span.0.max(window.0), span.1.min(window.1));
            let contract = contract(venue).await?;
            let file = if part.1 - part.0 > 2 * HOUR_MS
                && exchange::clock::now_ms() > window.1 + 8 * HOUR_MS
            {
                okx_file(client, file_day, contract).await?
            } else {
                None
            };
            match file {
                Some(raw) => (part, raw),
                None => {
                    // only 100 trades a page (20 requests in 2 s allowed): four quarters at once
                    let quarter = (hour.1 - hour.0) / 4 + 1;
                    let parts = (0..4).filter_map(|i| {
                        let from = hour.0 + i * quarter;
                        let to = (from + quarter - 1).min(hour.1);
                        (from <= to).then(|| okx_rest(client, (from, to), contract))
                    });
                    let mut raw = Vec::new();
                    for (part, trades) in iced::futures::future::try_join_all(parts)
                        .await?
                        .into_iter()
                        .enumerate()
                    {
                        // a page can reach into the quarter before
                        let from = hour.0 + part as u64 * quarter;
                        raw.extend(trades.into_iter().filter(|t| t.0 >= from));
                    }
                    (hour, raw)
                }
            }
        }
        ExtraVenue::GatePerp => {
            let contract = contract(venue).await?;
            (hour, gate(client, hour, contract).await?)
        }
        ExtraVenue::BitgetPerp => (hour, bitget(client, hour).await?),
        ExtraVenue::HyperliquidPerp if VENUES[index].market == Market::Us100 => {
            (span, recorded(root, index, span))
        }
        _ => return Ok(None),
    };
    raw.retain(|t| (got.0..=got.1).contains(&t.0) && t.1 > 0.0 && t.2 > 0.0);
    raw.sort_by_key(|t| t.0);
    let market = VENUES[index].market;
    let minutes = binance_minutes(
        client,
        market,
        got.0.saturating_sub(2 * HOUR_MS),
        got.1 + MINUTE_MS,
    )
    .await?;
    let rows = on_binance_level(&raw, &minutes);
    store(root, index, got, &rows).map_err(|e| e.to_string())?;
    gold_venues::arrived(market, got);
    if std::env::var_os("VAYNEX_DEBUG_GOLD_VENUES").is_some() {
        let oz: f64 = raw.iter().map(|t| t.2).sum();
        log::info!(
            "gold venues: {} history {}..{}: {} trades, {oz:.0} oz",
            VENUES[index].name,
            got.0,
            got.1,
            raw.len()
        );
    }
    Ok(Some(rows.len()))
}

/// XYZ100's trades of the span as this PC recorded them: by the trade recorder, and in minutes
/// it was not listening by the live recording of the charts.
fn recorded(root: &Path, index: usize, span: Span) -> Vec<Raw> {
    use exchange::{Ticker, UnixMs, adapter::Exchange};
    let quote = exchange::unit::qty::volume_size_unit() == exchange::SizeUnit::Quote;
    let ticker = Ticker::new("xyz:XYZ100", Exchange::HyperliquidLinear);
    let mut out: Vec<Raw> = crate::trade_recorder::days_newest_first(
        &ticker,
        UnixMs::new(span.0),
        UnixMs::new(span.1 + 1),
    )
    .into_iter()
    .flatten()
    .map(|t| {
        let (time, price) = (t.time.as_u64(), t.price.to_f64());
        let coin = t.qty.to_f64() / if quote { price } else { 1.0 };
        let (price, coin) = gold_venues::in_reference_units(index, price, coin, time);
        (time, price, coin, t.is_sell)
    })
    .collect();
    let held: std::collections::HashSet<u64> = out.iter().map(|t| t.0 / MINUTE_MS).collect();
    for day in span.0 / DAY_MS..=span.1 / DAY_MS {
        let path = gold_venues::venue_dir(root, index).join(gold_venues::day_name(day));
        for row in std::fs::read(path).unwrap_or_default().chunks_exact(RECORD) {
            let (time, price, _, coin, sell) = gold_venues::unrow(row);
            if !held.contains(&(time / MINUTE_MS)) {
                out.push((time, price, coin, sell));
            }
        }
    }
    out
}

async fn contract(venue: ExtraVenue) -> Result<f64, String> {
    static SIZES: Mutex<Vec<(ExtraVenue, f64)>> = Mutex::new(Vec::new());
    if let Ok(sizes) = SIZES.lock()
        && let Some((_, size)) = sizes.iter().find(|(v, _)| *v == venue)
    {
        return Ok(*size);
    }
    let size = venue
        .contract_size("GOLD")
        .await
        .ok_or("contract size unknown")?;
    if let Ok(mut sizes) = SIZES.lock() {
        sizes.push((venue, size));
    }
    Ok(size)
}

// ---- venues ---------------------------------------------------------------------------------

async fn get(client: &reqwest::Client, url: &str) -> Result<Option<Vec<u8>>, String> {
    let resp = client.get(url).send().await.map_err(|e| e.to_string())?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status()));
    }
    if resp.content_length().is_some_and(|n| n > FILE_LIMIT) {
        return Err("file too large".into());
    }
    let bytes = resp.bytes().await.map_err(|e| e.to_string())?;
    Ok(Some(bytes.to_vec()))
}

async fn json(client: &reqwest::Client, url: &str) -> Result<serde_json::Value, String> {
    let bytes = get(client, url).await?.ok_or("HTTP 404")?;
    serde_json::from_slice(&bytes).map_err(|e| e.to_string())
}

fn number(v: &serde_json::Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str()?.parse().ok())
}

fn unzipped(reader: impl Read) -> Result<String, String> {
    let mut text = String::new();
    reader
        .take(8 * FILE_LIMIT)
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    Ok(text)
}

/// CSV rows by the named columns: (time, side, price, size).
fn csv_rows(text: &str, names: [&str; 4]) -> Result<Vec<(f64, bool, f64, f64)>, String> {
    let mut lines = text.lines();
    let header: Vec<&str> = lines.next().unwrap_or_default().split(',').collect();
    let mut columns = [0; 4];
    for (column, name) in columns.iter_mut().zip(names) {
        *column = header
            .iter()
            .position(|h| h.trim() == name)
            .ok_or_else(|| format!("no column {name}"))?;
    }
    lines
        .filter(|line| !line.is_empty())
        .map(|line| {
            let fields: Vec<&str> = line.split(',').collect();
            let field = |i: usize| fields.get(columns[i]).copied().unwrap_or_default();
            let n = |i: usize| {
                field(i)
                    .parse::<f64>()
                    .map_err(|_| format!("bad row {line}"))
            };
            Ok((n(0)?, field(1).eq_ignore_ascii_case("sell"), n(2)?, n(3)?))
        })
        .collect()
}

async fn bybit_day(client: &reqwest::Client, day: u64) -> Result<Option<Vec<Raw>>, String> {
    let date = date(day);
    let Some(bytes) = get(
        client,
        &format!("https://public.bybit.com/trading/XAUUSDT/XAUUSDT{date}.csv.gz"),
    )
    .await?
    else {
        return Ok(None);
    };
    let text = unzipped(flate2::read::GzDecoder::new(bytes.as_slice()))?;
    let rows = csv_rows(&text, ["timestamp", "side", "price", "size"])?;
    Ok(Some(
        rows.into_iter()
            .map(|(t, sell, price, size)| ((t * 1000.0) as u64, price, size, sell))
            .collect(),
    ))
}

async fn okx_file(
    client: &reqwest::Client,
    day: u64,
    contract: f64,
) -> Result<Option<Vec<Raw>>, String> {
    let date = date(day);
    let Some(bytes) = get(
        client,
        &format!(
            "https://static.okx.com/cdn/okex/traderecords/trades/daily/{}/XAU-USDT-SWAP-trades-{date}.zip",
            date.replace('-', "")
        ),
    )
    .await?
    else {
        return Ok(None);
    };
    let mut archive =
        zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|e| e.to_string())?;
    let text = unzipped(archive.by_index(0).map_err(|e| e.to_string())?)?;
    let rows = csv_rows(&text, ["created_time", "side", "price", "size"])?;
    Ok(Some(
        rows.into_iter()
            .map(|(t, sell, price, size)| (t as u64, price, size * contract, sell))
            .collect(),
    ))
}

async fn okx_rest(client: &reqwest::Client, span: Span, contract: f64) -> Result<Vec<Raw>, String> {
    let mut out = Vec::new();
    // by time first, then by trade ID, so equal times are not lost at a page's end
    let mut page = format!("type=2&after={}", span.1 + 1);
    loop {
        let v = json(
            client,
            &format!(
                "{}/api/v5/market/history-trades?instId=XAU-USDT-SWAP&limit=100&{page}",
                exchange::adapter::okx_origin()
            ),
        )
        .await?;
        let rows = v["data"].as_array().ok_or_else(|| v["msg"].to_string())?;
        let mut oldest = u64::MAX;
        for t in rows {
            let (Some(time), Some(price), Some(size)) =
                (number(&t["ts"]), number(&t["px"]), number(&t["sz"]))
            else {
                return Err("unknown OKX trade".into());
            };
            oldest = oldest.min(time as u64);
            out.push((time as u64, price, size * contract, t["side"] == "sell"));
        }
        let Some(last) = rows.last().and_then(|t| t["tradeId"].as_str()) else {
            return Ok(out);
        };
        if oldest < span.0 {
            return Ok(out);
        }
        page = format!("type=1&after={last}");
        tokio::time::sleep(PAUSE).await;
    }
}

async fn gate(client: &reqwest::Client, span: Span, contract: f64) -> Result<Vec<Raw>, String> {
    let mut seen = BTreeMap::new();
    let mut offset = 0;
    loop {
        let v = json(
            client,
            &format!(
                "https://api.gateio.ws/api/v4/futures/usdt/trades?contract=XAU_USDT&limit=1000&offset={offset}&from={}&to={}",
                span.0 / 1000,
                span.1 / 1000 + 1
            ),
        )
        .await?;
        let rows = v.as_array().ok_or_else(|| v["message"].to_string())?;
        for t in rows {
            let (Some(id), Some(time), Some(price), Some(size)) = (
                t["id"].as_u64(),
                number(&t["create_time_ms"]),
                number(&t["price"]),
                number(&t["size"]),
            ) else {
                return Err("unknown Gate trade".into());
            };
            // seconds with decimals, whatever the name says
            seen.insert(
                id,
                (
                    (time * 1000.0).round() as u64,
                    price,
                    size.abs() * contract,
                    size < 0.0,
                ),
            );
        }
        if rows.len() < 1000 {
            return Ok(seen.into_values().collect());
        }
        offset += 1000;
        tokio::time::sleep(PAUSE).await;
    }
}

async fn bitget(client: &reqwest::Client, span: Span) -> Result<Vec<Raw>, String> {
    let mut out = Vec::new();
    let mut older = String::new();
    loop {
        let v = json(
            client,
            &format!(
                "https://api.bitget.com/api/v2/mix/market/fills-history?symbol=XAUUSDT&productType=usdt-futures&limit=1000&startTime={}&endTime={}{older}",
                span.0,
                span.1 + 1
            ),
        )
        .await?;
        if v["code"] != "00000" {
            return Err(v["msg"].to_string());
        }
        let rows = v["data"].as_array().map(Vec::as_slice).unwrap_or_default();
        for t in rows {
            let (Some(time), Some(price), Some(size)) =
                (number(&t["ts"]), number(&t["price"]), number(&t["size"]))
            else {
                return Err("unknown Bitget trade".into());
            };
            let sell = t["side"]
                .as_str()
                .is_some_and(|s| s.to_ascii_lowercase().starts_with("sell"));
            out.push((time as u64, price, size, sell));
        }
        let last = rows.last().and_then(|t| t["tradeId"].as_str());
        let (Some(last), true) = (last, rows.len() >= 1000) else {
            return Ok(out);
        };
        older = format!("&idLessThan={last}");
        tokio::time::sleep(PAUSE).await;
    }
}

fn date(day: u64) -> String {
    chrono::DateTime::from_timestamp_millis((day * DAY_MS) as i64)
        .map(|t| t.format("%Y-%m-%d").to_string())
        .unwrap_or_default()
}

// ---- level ----------------------------------------------------------------------------------

/// Binance's minute (low, high, close) by its open time.
type Minutes = BTreeMap<u64, (f64, f64, f64)>;

/// Closed minutes of `from..=to`, asked for once.
async fn binance_minutes(
    client: &reqwest::Client,
    market: Market,
    from: u64,
    to: u64,
) -> Result<Minutes, String> {
    type Held = tokio::sync::Mutex<(Minutes, Vec<Span>)>;
    static HELD: [Held; 2] = [
        Held::const_new((BTreeMap::new(), Vec::new())),
        Held::const_new((BTreeMap::new(), Vec::new())),
    ];
    let mut held = HELD[market as usize].lock().await;
    let closed = exchange::clock::now_ms() / MINUTE_MS * MINUTE_MS;
    let from = from / MINUTE_MS * MINUTE_MS;
    let to = to.min(closed.saturating_sub(1));
    while let Some(&(a, b)) = uncovered((from, to), &held.1).last() {
        // the newest 1500 minutes of the missing span, ending on a whole minute
        let end = (b / MINUTE_MS + 1) * MINUTE_MS - 1;
        let start = a.max((end + 1).saturating_sub(1500 * MINUTE_MS)) / MINUTE_MS * MINUTE_MS;
        let v = json(
            client,
            &format!(
                "https://fapi.binance.com/fapi/v1/klines?symbol={}USDT&interval=1m&startTime={start}&endTime={end}&limit=1500",
                market.binance()
            ),
        )
        .await?;
        let rows = v.as_array().ok_or("unknown Binance answer")?;
        for k in rows {
            if let (Some(time), Some(high), Some(low), Some(close)) =
                (k[0].as_u64(), number(&k[2]), number(&k[3]), number(&k[4]))
            {
                held.0.insert(time, (low, high, close));
            }
        }
        held.1.push((start, end));
        held.1 = merge_spans(std::mem::take(&mut held.1));
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
    Ok(held.0.range(from..=to).map(|(t, m)| (*t, *m)).collect())
}

/// The trades (ascending) with their price on Binance's level; None where it is not known or
/// lands far outside Binance's minute.
fn on_binance_level(raw: &[Raw], minutes: &Minutes) -> Vec<(Raw, Option<f64>)> {
    let gaps: Vec<(u64, f64)> = raw
        .chunk_by(|a, b| a.0 / MINUTE_MS == b.0 / MINUTE_MS)
        .filter_map(|minute| {
            let last = minute.last()?;
            let time = last.0 / MINUTE_MS * MINUTE_MS;
            Some((time, minutes.get(&time)?.2 - last.1))
        })
        .collect();
    let gap_at = |minute: u64| -> Option<f64> {
        for reach in [15 * MINUTE_MS, 2 * HOUR_MS, DAY_MS] {
            let a = gaps.partition_point(|g| g.0 + reach < minute);
            let b = gaps.partition_point(|g| g.0 <= minute + reach);
            if b - a >= 5 || (reach == DAY_MS && b > a) {
                let mut near: Vec<f64> = gaps[a..b].iter().map(|g| g.1).collect();
                near.sort_by(f64::total_cmp);
                return Some(near[near.len() / 2]);
            }
        }
        None
    };
    let mut out = Vec::with_capacity(raw.len());
    for minute in raw.chunk_by(|a, b| a.0 / MINUTE_MS == b.0 / MINUTE_MS) {
        let time = minute[0].0 / MINUTE_MS * MINUTE_MS;
        let gap = gap_at(time);
        let range = minutes.get(&time);
        for &trade in minute {
            let level = gap.map(|gap| trade.1 + gap).filter(|level| {
                let stray = level * gold_venues::STRAY;
                range.is_none_or(|(low, high, _)| (low - stray..=high + stray).contains(level))
            });
            out.push((trade, level));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans_merge_and_subtract() {
        let held = merge_spans(vec![(50, 60), (10, 20), (21, 30)]);
        assert_eq!(held, [(10, 30), (50, 60)]);
        assert_eq!(uncovered((0, 100), &held), [(0, 9), (31, 49), (61, 100)]);
        assert_eq!(uncovered((12, 25), &held), []);
        assert_eq!(uncovered((55, 70), &held), [(61, 70)]);
    }

    #[test]
    fn trades_land_on_binance_level() {
        let t0 = 1_797_900_000_000 / MINUTE_MS * MINUTE_MS;
        let minutes: Minutes = (0..40)
            .map(|i| {
                (
                    t0 + i * MINUTE_MS,
                    (3_599.0, 3_602.0, 3_600.0 + (i % 2) as f64),
                )
            })
            .collect();
        // the venue trades 1.5 higher; one print is off by a mile
        let mut raw: Vec<Raw> = (0..40)
            .map(|i| {
                (
                    t0 + i * MINUTE_MS + 59_000,
                    3_601.5 + (i % 2) as f64,
                    1.0,
                    false,
                )
            })
            .collect();
        raw.insert(1, (t0 + MINUTE_MS + 1_000, 3_700.0, 1.0, true));
        let rows = on_binance_level(&raw, &minutes);
        assert_eq!(rows[0].1, Some(3_600.0));
        assert_eq!(rows[1].1, None);
        assert_eq!(rows[2].1, Some(3_601.0));
    }

    #[test]
    fn store_keeps_each_span_once() {
        let root = std::env::temp_dir().join(format!("vaynex-gva-{}", std::process::id()));
        let day = 20_800 * DAY_MS;
        let row = |t: u64| ((day + t, 3_600.0, 1.0, false), Some(3_601.0));
        store(&root, 0, (day + 100, day + 199), &[row(150)]).unwrap();
        // overlaps: only the new part is added
        store(&root, 0, (day, day + 299), &[row(50), row(150), row(250)]).unwrap();
        let (rows, spans) = read_day(&root, 0, day / DAY_MS);
        assert_eq!(rows.len(), 3 * RECORD);
        assert_eq!(spans, [(day, day + 299)]);
        // the recording counts outside the held spans only
        let mut recorded = Vec::new();
        for t in [150, 250, 400] {
            recorded.extend(gold_venues::row(day + t, 3_600.0, Some(3_601.0), 2.0, true));
        }
        std::fs::write(
            gold_venues::venue_dir(&root, 0).join(gold_venues::day_name(day / DAY_MS)),
            &recorded,
        )
        .unwrap();
        let detail = gold_venues::load_in(&root, &[0], day, day + 1_000, 0);
        let sums = gold_venues::load_in(&root, &[0], day, day + 1_000, u64::MAX);
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(detail.len(), 4);
        assert_eq!(sums.len(), 2);
        let oz =
            |trades: &[exchange::Trade]| -> f64 { trades.iter().map(|t| t.qty.to_f64()).sum() };
        assert_eq!(oz(&detail), oz(&sums));
    }

    #[test]
    fn csv_columns_by_name() {
        let rows = csv_rows(
            "timestamp,symbol,side,size,price\n1797638401.6688,XAUUSDT,Sell,0.002,3661.33\n",
            ["timestamp", "side", "price", "size"],
        )
        .unwrap();
        assert_eq!(rows, [(1797638401.6688, true, 3661.33, 0.002)]);
        assert!(csv_rows("a,b\n", ["timestamp", "side", "price", "size"]).is_err());
    }
}
