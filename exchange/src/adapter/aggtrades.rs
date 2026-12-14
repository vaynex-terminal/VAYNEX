//! Binance aggregate trades as the exchange sends them: with their id, raw price and raw
//! size. The app keeps them on disk while a chart is open (the ids show exactly which trades
//! are missing, so only the gaps are fetched again), and turns them into chart trades with
//! [`to_trades`].

use crate::adapter::MarketKind;
use crate::adapter::convert;
use crate::unit::price::Price;
use crate::unit::qty::{QtyNormalization, RawQtyUnit, SizeUnit, volume_size_unit};
use crate::{Ticker, TickerInfo, Trade};
use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

/// One Binance aggregate trade (`a`, `T`, `p`, `q`, `m`), sizes in the venue's raw unit
/// (base for spot and USD-M, contracts for COIN-M).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AggTrade {
    pub id: u64,
    pub time: u64,
    pub price: f64,
    pub qty: f64,
    pub is_sell: bool,
}

/// Where a page of aggregate trades starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AggFrom {
    /// The trade with this id and the next ones.
    Id(u64),
    /// The first trades at or after this time (ms).
    Time(u64),
}

/// Max trades in one page (Binance's limit).
pub const PAGE_LIMIT: usize = 1000;
/// Small enough to yield the venue worker to candles between waves.
pub const PAGE_WAVE: usize = 4;

type Tap = fn(Ticker, Vec<AggTrade>);

static TAP: OnceLock<Tap> = OnceLock::new();

type TradeKey = (Ticker, u64);
type ArrivalTimes = (VecDeque<TradeKey>, HashMap<TradeKey, Instant>);
static ARRIVALS: OnceLock<Option<Mutex<ArrivalTimes>>> = OnceLock::new();

pub(crate) fn note_live_arrival(ticker: Ticker, id: u64) {
    let Some(samples) = ARRIVALS.get_or_init(|| {
        std::env::var_os("VAYNEX_PROFILE_LIVE_PRICE")
            .is_some()
            .then(|| Mutex::new(ArrivalTimes::default()))
    }) else {
        return;
    };
    let now = Instant::now();
    if id != 0
        && let Ok(mut samples) = samples.lock()
    {
        let (order, times) = &mut *samples;
        let key = (ticker, id);
        if let std::collections::hash_map::Entry::Vacant(entry) = times.entry(key) {
            entry.insert(now);
            order.push_back(key);
            if order.len() > 8192
                && let Some(old) = order.pop_front()
            {
                times.remove(&old);
            }
        }
    }
}

pub fn live_arrival(ticker: Ticker, id: u64) -> Option<Instant> {
    ARRIVALS
        .get()?
        .as_ref()?
        .lock()
        .ok()?
        .1
        .get(&(ticker, id))
        .copied()
}

/// Called with every aggregate trade the live Binance trade streams receive (the source
/// market's own ticker, before any conversion).
pub fn set_tap(tap: Tap) {
    let _ = TAP.set(tap);
}

pub(crate) fn tap(ticker: Ticker, trades: Vec<AggTrade>) {
    if let Some(tap) = TAP.get()
        && !trades.is_empty()
    {
        tap(ticker, trades);
    }
}

pub(crate) fn tap_installed() -> bool {
    TAP.get().is_some()
}

/// The market whose trades a chart of `info` shows (the Binance source of a converted symbol).
pub fn source_info(info: TickerInfo) -> TickerInfo {
    convert::source_of(info)
}

fn raw_unit(market: MarketKind) -> RawQtyUnit {
    match market {
        MarketKind::Spot | MarketKind::LinearPerps => RawQtyUnit::Base,
        MarketKind::InversePerps => RawQtyUnit::Contracts,
    }
}

/// Raw aggregate trades of `source_info(info)` as the chart of `info` shows them: prices on
/// the tick grid, sizes in the unit chosen in Settings, and for a converted symbol shifted to
/// its level (and left out while it is closed), exactly as the live stream and the trade
/// history fetch deliver them.
pub fn to_trades(info: TickerInfo, raw: &[AggTrade]) -> Vec<Trade> {
    let source = source_info(info);
    let trades = to_source_trades(source, raw, volume_size_unit() == SizeUnit::Quote);
    if convert::is_convert(&info.ticker) {
        convert::shift_trades(&info, trades)
    } else {
        trades.collect()
    }
}

pub fn to_source_trades(
    source: TickerInfo,
    raw: &[AggTrade],
    quote_size: bool,
) -> impl Iterator<Item = Trade> + '_ {
    let norm =
        QtyNormalization::with_raw_qty_unit(quote_size, source, raw_unit(source.market_type()));
    raw.iter().map(move |t| Trade {
        aggregate_id: t.id,
        time: t.time.into(),
        is_sell: t.is_sell,
        price: Price::from_f64(t.price).round_to_min_tick(source.min_ticksize),
        qty: norm.normalize_qty(t.qty, t.price),
    })
}

/// Binance's daily trade file for the UTC day starting at `day` (ms): every aggregate trade of
/// that day with its id, in one download that the API weight limit does not count. `Ok(None)`:
/// not published (yet) - yesterday's file usually appears some hours after midnight UTC.
pub async fn fetch_day_archive(
    info: TickerInfo,
    day: u64,
) -> Result<Option<Vec<AggTrade>>, crate::adapter::AdapterError> {
    use crate::adapter::AdapterError;
    use std::io::{BufRead, BufReader};

    static CLIENT: std::sync::LazyLock<reqwest::Client> = std::sync::LazyLock::new(|| {
        reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(300))
            .connect_timeout(std::time::Duration::from_secs(15))
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) VAYNEX")
            .build()
            .unwrap_or_default()
    });

    let source = source_info(info);
    let (symbol, market) = source.ticker.to_full_symbol_and_type();
    let path = match market {
        MarketKind::Spot => "spot/daily/aggTrades",
        MarketKind::LinearPerps => "futures/um/daily/aggTrades",
        MarketKind::InversePerps => "futures/cm/daily/aggTrades",
    };
    let date = chrono::DateTime::from_timestamp_millis(day as i64)
        .ok_or_else(|| AdapterError::ParseError("Invalid archive day".into()))?
        .format("%Y-%m-%d");
    let symbol = symbol.to_uppercase();
    let url =
        format!("https://data.binance.vision/data/{path}/{symbol}/{symbol}-aggTrades-{date}.zip");

    let resp = CLIENT.get(&url).send().await.map_err(AdapterError::from)?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !resp.status().is_success() {
        return Err(AdapterError::InvalidRequest(format!(
            "{url}: {}",
            resp.status()
        )));
    }
    let body = resp.bytes().await.map_err(AdapterError::from)?;

    tokio::task::spawn_blocking(move || {
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(body))
            .map_err(|e| AdapterError::ParseError(format!("archive: {e}")))?;
        let mut trades = Vec::new();
        for i in 0..archive.len() {
            let file = archive
                .by_index(i)
                .map_err(|e| AdapterError::ParseError(format!("archive: {e}")))?;
            if !file.is_file() {
                continue;
            }
            let mut reader = BufReader::with_capacity(64 * 1024, file);
            let mut line = String::with_capacity(128);
            // Keep one reusable line, rather than a second full uncompressed
            // copy of the day alongside the parsed trades.
            while reader
                .read_line(&mut line)
                .map_err(|e| AdapterError::ParseError(format!("archive: {e}")))?
                != 0
            {
                if let Some(trade) = parse_archive_trade(&line) {
                    trades.push(trade);
                }
                line.clear();
            }
        }
        trades.sort_by_key(|t| t.id);
        Ok(Some(trades))
    })
    .await
    .map_err(|e| crate::adapter::AdapterError::ParseError(format!("archive: {e}")))?
}

fn parse_archive_trade(line: &str) -> Option<AggTrade> {
    let mut cols = line.split(',');
    let id = cols.next()?.trim().parse().ok()?;
    let price = cols.next()?.trim().parse().ok()?;
    let qty = cols.next()?.trim().parse().ok()?;
    let stamp: u64 = cols.nth(2)?.trim().parse().ok()?;
    let time = if stamp >= 1_000_000_000_000_000 {
        stamp / 1_000
    } else {
        stamp
    };
    let side = cols.next()?.trim();
    let is_sell = if side.eq_ignore_ascii_case("true") {
        true
    } else if side.eq_ignore_ascii_case("false") {
        false
    } else {
        return None;
    };
    Some(AggTrade {
        id,
        time,
        price,
        qty,
        is_sell,
    })
}

#[test]
fn archive_rows_accept_timestamp_units_and_reject_unknown_sides() {
    let futures = parse_archive_trade("20,3780.4,0.25,15,16,1796601600001,true\r\n").unwrap();
    let spot = parse_archive_trade("21,3780.4,0.25,17,18,1796601600001999,False,True\n").unwrap();
    assert_eq!((futures.time, spot.time), (1796601600001, 1796601600001));
    assert_eq!((futures.is_sell, spot.is_sell), (true, false));
    assert!(parse_archive_trade("21,3780.4,0.25,17,18,1796601600001,unknown\n").is_none());
}
