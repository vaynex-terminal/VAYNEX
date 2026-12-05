//! Binance aggregate trades as the exchange sends them: with their id, raw price and raw
//! size. The app keeps them on disk while a chart is open (the ids show exactly which trades
//! are missing, so only the gaps are fetched again), and turns them into chart trades with
//! [`to_trades`].

use crate::adapter::MarketKind;
use crate::adapter::convert;
use crate::unit::price::Price;
use crate::unit::qty::{QtyNormalization, RawQtyUnit, SizeUnit, volume_size_unit};
use crate::{Ticker, TickerInfo, Trade};
use std::sync::OnceLock;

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
    let norm = QtyNormalization::with_raw_qty_unit(
        volume_size_unit() == SizeUnit::Quote,
        source,
        raw_unit(source.market_type()),
    );
    let trades = raw.iter().map(|t| Trade {
        aggregate_id: t.id,
        time: t.time.into(),
        is_sell: t.is_sell,
        price: Price::from_f64(t.price).round_to_min_tick(source.min_ticksize),
        qty: norm.normalize_qty(t.qty, t.price),
    });
    if convert::is_convert(&info.ticker) {
        convert::shift_trades(&info, trades)
    } else {
        trades.collect()
    }
}

/// Binance's daily trade file for the UTC day starting at `day` (ms): every aggregate trade of
/// that day with its id, in one download that the API weight limit does not count. `Ok(None)`:
/// not published (yet) - yesterday's file usually appears some hours after midnight UTC.
pub async fn fetch_day_archive(
    info: TickerInfo,
    day: u64,
) -> Result<Option<Vec<AggTrade>>, crate::adapter::AdapterError> {
    use crate::adapter::AdapterError;
    use std::io::Read;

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
            let mut text = String::new();
            archive
                .by_index(i)
                .and_then(|mut f| f.read_to_string(&mut text).map_err(Into::into))
                .map_err(|e| AdapterError::ParseError(format!("archive: {e}")))?;
            // agg_trade_id, price, quantity, first_trade_id, last_trade_id, transact_time,
            // is_buyer_maker (newer files start with that header line)
            trades.extend(text.lines().filter_map(|line| {
                let mut cols = line.split(',');
                let id = cols.next()?.trim().parse::<u64>().ok()?;
                let price = cols.next()?.trim().parse::<f64>().ok()?;
                let qty = cols.next()?.trim().parse::<f64>().ok()?;
                let time = cols.nth(2)?.trim().parse::<u64>().ok()?;
                let is_sell = cols.next()?.trim().eq_ignore_ascii_case("true");
                Some(AggTrade {
                    id,
                    time,
                    price,
                    qty,
                    is_sell,
                })
            }));
        }
        trades.sort_by_key(|t| t.id);
        Ok(Some(trades))
    })
    .await
    .map_err(|e| crate::adapter::AdapterError::ParseError(format!("archive: {e}")))?
}
