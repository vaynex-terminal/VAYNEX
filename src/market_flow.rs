//! Market Delta: value bought minus sold by market orders of one coin on several exchanges at
//! once, spot and futures apart (`core.vaynex-market-delta`, painted by the chart).
//!
//! Each chosen market is listened to on its own trade stream while the indicator is on a chart
//! (the trades go to a store here, not to the chart). Sizes are kept in $ whatever Settings >
//! Data > Show sizes as says, so exchanges with contracts or coin sizes add up.
//!
//! History before the stream started: Binance spot, USD-M and COIN-M candles carry the
//! taker-buy value, so their bars are exact from the first bar fetched. Other exchanges give
//! trades of the last minutes only: their bars count from the moment VAYNEX listened, and a bar
//! that was not listened to from its first second is marked incomplete (the chart shows how many
//! of the chosen exchanges each bar has).

use exchange::adapter::extra_venues::{self, ExtraEvent, ExtraVenue};
use exchange::adapter::{AdapterHandles, Event, Exchange, MarketKind, StreamConfig};
use exchange::{PushFrequency, TickerInfo, Trade};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

pub const ID: &str = "core.vaynex-market-delta";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Group {
    Spot,
    Futures,
}

pub struct VenueDef {
    /// The indicator input (bool) that turns this market on.
    pub input: &'static str,
    pub name: &'static str,
    pub exchange: Exchange,
    /// An exchange with its own small trade feed (`exchange_venues`; `exchange` unused).
    pub extra: Option<ExtraVenue>,
    pub group: Group,
    /// On by default.
    pub on: bool,
}

pub const VENUES: [VenueDef; 27] = [
    VenueDef {
        input: "spot_binance",
        name: "Binance",
        exchange: Exchange::BinanceSpot,
        extra: None,
        group: Group::Spot,
        on: true,
    },
    VenueDef {
        input: "spot_bybit",
        name: "Bybit",
        exchange: Exchange::BybitSpot,
        extra: None,
        group: Group::Spot,
        on: true,
    },
    VenueDef {
        input: "spot_okx",
        name: "OKX",
        exchange: Exchange::OkexSpot,
        extra: None,
        group: Group::Spot,
        on: true,
    },
    VenueDef {
        input: "spot_mexc",
        name: "MEXC",
        exchange: Exchange::MexcSpot,
        extra: None,
        group: Group::Spot,
        on: false,
    },
    VenueDef {
        input: "perp_binance",
        name: "Binance",
        exchange: Exchange::BinanceLinear,
        extra: None,
        group: Group::Futures,
        on: true,
    },
    VenueDef {
        input: "perp_bybit",
        name: "Bybit",
        exchange: Exchange::BybitLinear,
        extra: None,
        group: Group::Futures,
        on: true,
    },
    VenueDef {
        input: "perp_okx",
        name: "OKX",
        exchange: Exchange::OkexLinear,
        extra: None,
        group: Group::Futures,
        on: true,
    },
    VenueDef {
        input: "perp_hyperliquid",
        name: "Hyperliquid",
        exchange: Exchange::HyperliquidLinear,
        extra: None,
        group: Group::Futures,
        on: true,
    },
    VenueDef {
        input: "perp_mexc",
        name: "MEXC",
        exchange: Exchange::MexcLinear,
        extra: None,
        group: Group::Futures,
        on: false,
    },
    VenueDef {
        input: "inv_binance",
        name: "Binance COIN-M",
        exchange: Exchange::BinanceInverse,
        extra: None,
        group: Group::Futures,
        on: false,
    },
    VenueDef {
        input: "inv_bybit",
        name: "Bybit inverse",
        exchange: Exchange::BybitInverse,
        extra: None,
        group: Group::Futures,
        on: false,
    },
    VenueDef {
        input: "inv_okx",
        name: "OKX coin-margined",
        exchange: Exchange::OkexInverse,
        extra: None,
        group: Group::Futures,
        on: false,
    },
    VenueDef {
        input: "spot_coinbase",
        name: "Coinbase",
        exchange: Exchange::BinanceSpot,
        extra: Some(ExtraVenue::Coinbase),
        group: Group::Spot,
        on: true,
    },
    VenueDef {
        input: "spot_kraken",
        name: "Kraken",
        exchange: Exchange::BinanceSpot,
        extra: Some(ExtraVenue::Kraken),
        group: Group::Spot,
        on: true,
    },
    VenueDef {
        input: "spot_bitfinex",
        name: "Bitfinex",
        exchange: Exchange::BinanceSpot,
        extra: Some(ExtraVenue::Bitfinex),
        group: Group::Spot,
        on: true,
    },
    VenueDef {
        input: "spot_bitstamp",
        name: "Bitstamp",
        exchange: Exchange::BinanceSpot,
        extra: Some(ExtraVenue::Bitstamp),
        group: Group::Spot,
        on: true,
    },
    VenueDef {
        input: "spot_gemini",
        name: "Gemini",
        exchange: Exchange::BinanceSpot,
        extra: Some(ExtraVenue::Gemini),
        group: Group::Spot,
        on: true,
    },
    VenueDef {
        input: "spot_bitget",
        name: "Bitget",
        exchange: Exchange::BinanceSpot,
        extra: Some(ExtraVenue::BitgetSpot),
        group: Group::Spot,
        on: true,
    },
    VenueDef {
        input: "spot_gate",
        name: "Gate",
        exchange: Exchange::BinanceSpot,
        extra: Some(ExtraVenue::GateSpot),
        group: Group::Spot,
        on: true,
    },
    VenueDef {
        input: "spot_cryptocom",
        name: "Crypto.com",
        exchange: Exchange::BinanceSpot,
        extra: Some(ExtraVenue::CryptoCom),
        group: Group::Spot,
        on: true,
    },
    VenueDef {
        input: "perp_bitget",
        name: "Bitget",
        exchange: Exchange::BinanceSpot,
        extra: Some(ExtraVenue::BitgetPerp),
        group: Group::Futures,
        on: true,
    },
    VenueDef {
        input: "perp_gate",
        name: "Gate",
        exchange: Exchange::BinanceSpot,
        extra: Some(ExtraVenue::GatePerp),
        group: Group::Futures,
        on: true,
    },
    VenueDef {
        input: "perp_bitfinex",
        name: "Bitfinex",
        exchange: Exchange::BinanceSpot,
        extra: Some(ExtraVenue::BitfinexPerp),
        group: Group::Futures,
        on: true,
    },
    VenueDef {
        input: "perp_deribit",
        name: "Deribit",
        exchange: Exchange::BinanceSpot,
        extra: Some(ExtraVenue::Deribit),
        group: Group::Futures,
        on: true,
    },
    VenueDef {
        input: "perp_dydx",
        name: "dYdX",
        exchange: Exchange::BinanceSpot,
        extra: Some(ExtraVenue::Dydx),
        group: Group::Futures,
        on: true,
    },
    VenueDef {
        input: "perp_lighter",
        name: "Lighter",
        exchange: Exchange::BinanceSpot,
        extra: Some(ExtraVenue::Lighter),
        group: Group::Futures,
        on: true,
    },
    VenueDef {
        input: "perp_aster",
        name: "Aster",
        exchange: Exchange::BinanceSpot,
        extra: Some(ExtraVenue::Aster),
        group: Group::Futures,
        on: false,
    },
];

/// The asset a chart symbol stands for: "BTC", "ETH"... or "GOLD" (XAU / PAXG / XAUT markets).
pub fn asset_of(symbol: &str) -> Option<String> {
    let spot = crate::spot_flow::spot_symbol(symbol)?;
    if spot == "PAXGUSDT" {
        return Some("GOLD".into());
    }
    spot.strip_suffix("USDT").map(str::to_owned)
}

/// The symbols that may list `asset` on `exchange`, most likely first.
fn candidates(exchange: Exchange, asset: &str) -> Vec<String> {
    let spot = matches!(exchange.market_type(), MarketKind::Spot);
    let bases: Vec<&str> = match (asset, spot) {
        ("GOLD", true) => vec!["PAXG", "XAUT"],
        ("GOLD", false) => vec!["XAU", "XAUT", "PAXG"],
        (base, _) => vec![base],
    };
    bases
        .into_iter()
        .map(|b| match exchange {
            Exchange::BinanceSpot
            | Exchange::BybitSpot
            | Exchange::MexcSpot
            | Exchange::BinanceLinear
            | Exchange::BybitLinear => format!("{b}USDT"),
            Exchange::MexcLinear => format!("{b}_USDT"),
            Exchange::MexcInverse => format!("{b}_USD"),
            Exchange::OkexSpot => format!("{b}-USDT"),
            Exchange::OkexLinear => format!("{b}-USDT-SWAP"),
            Exchange::OkexInverse => format!("{b}-USD-SWAP"),
            Exchange::HyperliquidLinear | Exchange::HyperliquidSpot => b.to_owned(),
            Exchange::BinanceInverse => format!("{b}USD_PERP"),
            Exchange::BybitInverse => format!("{b}USD"),
            Exchange::Mt5Cfd | Exchange::DukascopySpot => String::new(),
        })
        .filter(|s| !s.is_empty())
        .collect()
}

/// A trade's value in $.
fn usd(exchange: Exchange, trade: &Trade) -> f64 {
    let qty = trade.qty.to_f64();
    if matches!(exchange.market_type(), MarketKind::InversePerps)
        || exchange::unit::qty::volume_size_unit() == exchange::SizeUnit::Quote
    {
        qty
    } else {
        qty * trade.price.to_f64()
    }
}

// ---- store --------------------------------------------------------------------------------

const SEC: u64 = 1_000;
const MIN: u64 = 60_000;
/// Per-second buckets are kept this long, older ones per minute.
const KEEP_SECONDS: u64 = 30 * MIN;
/// Per-minute buckets are kept this long.
const KEEP_MINUTES: u64 = 8 * 86_400_000;
/// Binance candles are fetched again after this long (they cover any gap in the stream).
const HISTORY_REFRESH: Duration = Duration::from_secs(180);

/// Bought and sold, in $ and in the coin (oz for gold).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Amt {
    pub buy: f64,
    pub sell: f64,
    pub buy_coin: f64,
    pub sell_coin: f64,
}

impl std::ops::AddAssign for Amt {
    fn add_assign(&mut self, o: Self) {
        self.buy += o.buy;
        self.sell += o.sell;
        self.buy_coin += o.buy_coin;
        self.sell_coin += o.sell_coin;
    }
}

impl Amt {
    /// One trade: `usd` and `coin` of the market order, `sell` its side.
    fn trade(sell: bool, usd: f64, coin: f64) -> Self {
        if sell {
            Amt {
                sell: usd,
                sell_coin: coin,
                ..Amt::default()
            }
        } else {
            Amt {
                buy: usd,
                buy_coin: coin,
                ..Amt::default()
            }
        }
    }
}

#[derive(Default)]
struct Hist {
    /// Bar open time -> what was bought and sold.
    bars: BTreeMap<u64, Amt>,
    /// When the candles were asked for: trades after this come from the stream.
    upto: u64,
    fetched: Option<Instant>,
    busy: bool,
}

#[derive(Default)]
struct Flow {
    symbol: Option<String>,
    secs: BTreeMap<u64, Amt>,
    mins: BTreeMap<u64, Amt>,
    /// Everything before this (a minute start) is in `mins`, the rest in `secs`.
    compacted_until: u64,
    /// Times the stream was listened to: (from, until; None = still).
    spans: Vec<(u64, Option<u64>)>,
    hist: HashMap<String, Hist>,
    status: String,
}

impl Flow {
    fn add(&mut self, time: u64, amt: Amt) {
        if time < self.compacted_until {
            *self.mins.entry(time / MIN * MIN).or_default() += amt;
        } else {
            *self.secs.entry(time / SEC * SEC).or_default() += amt;
        }
    }

    fn compact(&mut self, now: u64) {
        let cutoff = now.saturating_sub(KEEP_SECONDS) / MIN * MIN;
        if cutoff <= self.compacted_until {
            return;
        }
        let keep = self.secs.split_off(&cutoff);
        for (t, a) in std::mem::replace(&mut self.secs, keep) {
            *self.mins.entry(t / MIN * MIN).or_default() += a;
        }
        self.compacted_until = cutoff;
        let oldest = now.saturating_sub(KEEP_MINUTES);
        self.mins = self.mins.split_off(&oldest);
        self.spans
            .retain(|(_, until)| until.is_none_or(|u| u >= oldest));
    }

    /// Live buying and selling in [from, to).
    fn live(&self, from: u64, to: u64) -> Amt {
        let mut sum = Amt::default();
        if from >= to {
            return sum;
        }
        let (min_from, min_to) = (from.div_ceil(MIN) * MIN, to.min(self.compacted_until));
        if min_from < min_to {
            for a in self.mins.range(min_from..min_to).map(|(_, a)| a) {
                sum += *a;
            }
        }
        let sec_from = from.max(self.compacted_until);
        if sec_from < to {
            for a in self.secs.range(sec_from..to).map(|(_, a)| a) {
                sum += *a;
            }
        }
        sum
    }

    /// The stream was on for the whole of [from, to).
    fn covered(&self, from: u64, to: u64) -> bool {
        self.spans
            .iter()
            .any(|(start, until)| *start <= from && until.is_none_or(|u| u >= to))
    }

    fn open_span(&mut self, now: u64) {
        if !self.spans.last().is_some_and(|(_, until)| until.is_none()) {
            self.spans.push((now, None));
        }
    }

    fn close_span(&mut self, now: u64) {
        if let Some((_, until)) = self.spans.last_mut()
            && until.is_none()
        {
            *until = Some(now);
        }
    }
}

type Key = (String, usize);

fn store() -> &'static Mutex<HashMap<Key, Flow>> {
    static STORE: OnceLock<Mutex<HashMap<Key, Flow>>> = OnceLock::new();
    STORE.get_or_init(Default::default)
}

fn with_flow<R>(asset: &str, venue: usize, f: impl FnOnce(&mut Flow) -> R) -> Option<R> {
    let mut map = store().lock().ok()?;
    Some(f(map.entry((asset.to_owned(), venue)).or_default()))
}

fn set_status(asset: &str, venue: usize, status: impl Into<String>) {
    let status = status.into();
    with_flow(asset, venue, |flow| flow.status = status);
}

/// What the stream of a market is doing ("live", "not listed"...), for the chart's legend.
pub fn status(asset: &str, venue: usize) -> String {
    with_flow(asset, venue, |flow| flow.status.clone()).unwrap_or_default()
}

/// One bar of one market.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BarFlow {
    pub buy: f64,
    pub sell: f64,
    /// The same in the coin (oz for gold).
    pub buy_coin: f64,
    pub sell_coin: f64,
    /// Every trade of the bar is in (Binance candles, or listened to from the bar's start).
    pub complete: bool,
}

/// The bars [open, close) of market `venue` of `asset` on a chart of `interval` (Binance name,
/// "1m" / "4h" / "1d"...; `None` when Binance has no such candles). Bars with nothing known are
/// `None`. Asks for Binance candles when they are old.
pub fn bars(
    asset: &str,
    venue: usize,
    interval: Option<&str>,
    bars: &[(u64, u64)],
) -> Vec<Option<BarFlow>> {
    let now = exchange::clock::now_ms();
    let Some(def) = VENUES.get(venue) else {
        return vec![None; bars.len()];
    };
    let binance = def.extra.is_none()
        && matches!(
            def.exchange,
            Exchange::BinanceSpot | Exchange::BinanceLinear | Exchange::BinanceInverse
        );
    let mut fetch = None;
    let out = with_flow(asset, venue, |flow| {
        let hist = match (binance, interval) {
            (true, Some(interval)) => {
                let symbol = flow.symbol.clone();
                let h = flow.hist.entry(interval.to_owned()).or_default();
                if let Some(symbol) = symbol
                    && !h.busy
                    && h.fetched.is_none_or(|at| at.elapsed() >= HISTORY_REFRESH)
                {
                    h.busy = true;
                    fetch = Some((symbol, interval.to_owned()));
                }
                flow.hist.get(interval)
            }
            _ => None,
        };
        let first_hist = hist.and_then(|h| h.bars.keys().next().copied());
        bars.iter()
            .map(|&(open, close)| {
                let mut sum = Amt::default();
                let mut live_from = open;
                let mut from_hist = false;
                if let (Some(h), Some(first)) = (hist, first_hist)
                    && open >= first
                    && open < h.upto
                {
                    for a in h.bars.range(open..close.max(open)).map(|(_, a)| a) {
                        sum += *a;
                    }
                    live_from = open.max(h.upto);
                    from_hist = true;
                }
                let live = flow.live(live_from, close);
                sum += live;
                let until = close.min(now);
                let complete = if from_hist && close <= live_from {
                    true
                } else {
                    flow.covered(live_from, until)
                };
                (from_hist || complete || live.buy + live.sell > 0.0).then_some(BarFlow {
                    buy: sum.buy,
                    sell: sum.sell,
                    buy_coin: sum.buy_coin,
                    sell_coin: sum.sell_coin,
                    complete,
                })
            })
            .collect::<Vec<_>>()
    })
    .unwrap_or_else(|| vec![None; bars.len()]);
    if let Some((symbol, interval)) = fetch {
        let asset = asset.to_owned();
        let exchange = def.exchange;
        let _ = std::thread::Builder::new()
            .name("vaynex-market-delta".into())
            .spawn(move || {
                let upto = exchange::clock::now_ms();
                let got = fetch_binance(exchange, &symbol, &interval);
                with_flow(&asset, venue, |flow| {
                    let h = flow.hist.entry(interval).or_default();
                    h.busy = false;
                    h.fetched = Some(Instant::now());
                    if let Some(bars) = got {
                        h.bars = bars;
                        h.upto = upto;
                    }
                });
            });
    }
    out
}

/// Binance candles with their taker-buy value: open time -> bought / sold.
fn fetch_binance(exchange: Exchange, symbol: &str, interval: &str) -> Option<BTreeMap<u64, Amt>> {
    let (host, path, limit) = match exchange {
        Exchange::BinanceSpot => ("api.binance.com", "api/v3/klines", 1000),
        Exchange::BinanceLinear => ("fapi.binance.com", "fapi/v1/klines", 1500),
        Exchange::BinanceInverse => ("dapi.binance.com", "dapi/v1/klines", 1500),
        _ => return None,
    };
    let url = format!("https://{host}/{path}?symbol={symbol}&interval={interval}&limit={limit}");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()?;
    let rows: Vec<Vec<serde_json::Value>> = runtime.block_on(async {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) VAYNEX")
            .build()
            .ok()?;
        client.get(url).send().await.ok()?.json().await.ok()
    })?;
    let num = |v: &serde_json::Value| {
        v.as_str()
            .and_then(|s| s.parse::<f64>().ok())
            .or_else(|| v.as_f64())
    };
    // COIN-M sizes are contracts of $100 (BTC) or $10 (the rest)
    let contract = if symbol.starts_with("BTC") {
        100.0
    } else {
        10.0
    };
    Some(
        rows.iter()
            .filter_map(|r| {
                let time = r.first()?.as_u64()?;
                // [$ total, $ taker buy, coin total, coin taker buy]
                let (total, buy, coin, coin_buy) = if exchange == Exchange::BinanceInverse {
                    (
                        num(r.get(5)?)? * contract,
                        num(r.get(9)?)? * contract,
                        num(r.get(7)?)?,
                        num(r.get(10)?)?,
                    )
                } else {
                    (
                        num(r.get(7)?)?,
                        num(r.get(10)?)?,
                        num(r.get(5)?)?,
                        num(r.get(9)?)?,
                    )
                };
                Some((
                    time,
                    Amt {
                        buy,
                        sell: (total - buy).max(0.0),
                        buy_coin: coin_buy,
                        sell_coin: (coin - coin_buy).max(0.0),
                    },
                ))
            })
            .collect(),
    )
}

// ---- streams ------------------------------------------------------------------------------

fn metadata() -> &'static Mutex<HashMap<Exchange, Vec<TickerInfo>>> {
    static META: OnceLock<Mutex<HashMap<Exchange, Vec<TickerInfo>>>> = OnceLock::new();
    META.get_or_init(Default::default)
}

fn find(infos: &[TickerInfo], exchange: Exchange, asset: &str) -> Option<TickerInfo> {
    candidates(exchange, asset).into_iter().find_map(|symbol| {
        infos.iter().copied().find(|info| {
            info.ticker.exchange == exchange
                && info.ticker.to_full_symbol_and_type().0.to_ascii_uppercase() == symbol
        })
    })
}

async fn ticker_info(
    handles: &AdapterHandles,
    exchange: Exchange,
    asset: &str,
) -> Option<TickerInfo> {
    let cached = metadata()
        .lock()
        .ok()
        .and_then(|m| m.get(&exchange).cloned());
    let infos = match cached {
        Some(infos) => infos,
        None => {
            let fetched = handles
                .fetch_ticker_metadata(exchange.venue(), &[exchange.market_type()])
                .await
                .ok()?;
            let infos: Vec<TickerInfo> = fetched
                .into_values()
                .flatten()
                .filter(|info| info.ticker.exchange == exchange)
                .collect();
            if let Ok(mut m) = metadata().lock() {
                m.insert(exchange, infos.clone());
            }
            infos
        }
    };
    find(&infos, exchange, asset)
}

/// Listens to market `venue` (an index of `VENUES`) of `asset` and keeps its trades here.
/// Yields now and then so the charts redraw.
pub fn stream(
    handles: AdapterHandles,
    asset: String,
    venue: usize,
) -> impl iced::futures::Stream<Item = ()> {
    iced::stream::channel(
        4,
        async move |mut output: iced::futures::channel::mpsc::Sender<()>| {
            use iced::futures::{SinkExt, StreamExt};
            let Some(def) = VENUES.get(venue) else {
                return;
            };
            let exchange = def.exchange;
            if let Some(spot) = def.extra {
                run_extra(&mut output, spot, &asset, venue).await;
                return;
            }
            loop {
                set_status(&asset, venue, "finding the market…");
                let Some(info) = ticker_info(&handles, exchange, &asset).await else {
                    set_status(&asset, venue, "not listed");
                    // the market list may load later (network): look again in a while
                    tokio::time::sleep(Duration::from_secs(300)).await;
                    if let Ok(mut m) = metadata().lock() {
                        m.remove(&exchange);
                    }
                    continue;
                };
                let symbol = info.ticker.to_full_symbol_and_type().0;
                with_flow(&asset, venue, |flow| flow.symbol = Some(symbol.clone()));
                set_status(&asset, venue, "connecting…");
                let config =
                    StreamConfig::new(vec![info], exchange, None, PushFrequency::ServerDefault);
                let mut events = handles.trade_stream(&config);
                let mut last_yield = Instant::now();
                let mut last_compact = Instant::now();
                while let Some(event) = events.next().await {
                    let now = exchange::clock::now_ms();
                    match event {
                        Event::TradesReceived(_, _, trades) => {
                            with_flow(&asset, venue, |flow| {
                                if flow.spans.last().is_none_or(|(_, until)| until.is_some()) {
                                    // listened from the first trade on
                                    let first = trades.iter().map(|t| t.time.as_u64()).min();
                                    flow.open_span(first.unwrap_or(now));
                                    flow.status = "live".into();
                                }
                                for trade in &trades {
                                    let value = usd(exchange, trade);
                                    let price = trade.price.to_f64();
                                    let coin = if price > 0.0 { value / price } else { 0.0 };
                                    flow.add(
                                        trade.time.as_u64(),
                                        Amt::trade(trade.is_sell, value, coin),
                                    );
                                }
                                if last_compact.elapsed() >= Duration::from_secs(60) {
                                    if std::env::var_os("VAYNEX_DEBUG_MARKET_FLOW").is_some() {
                                        let minute = now / MIN * MIN - MIN;
                                        let Amt {
                                            buy: b, sell: s, ..
                                        } = flow.live(minute, minute + MIN);
                                        log::info!(
                                            "market flow {asset} {} {:?} minute {minute}: bought {b:.0} sold {s:.0} covered {}",
                                            def.name,
                                            exchange,
                                            flow.covered(minute, minute + MIN)
                                        );
                                    }
                                    flow.compact(now);
                                    last_compact = Instant::now();
                                }
                            });
                            if last_yield.elapsed() >= Duration::from_millis(500) {
                                last_yield = Instant::now();
                                let _ = output.send(()).await;
                            }
                        }
                        Event::Disconnected(_, why) => {
                            with_flow(&asset, venue, |flow| {
                                flow.close_span(now);
                                flow.status = format!("reconnecting ({why})");
                            });
                        }
                        Event::Connected(_) => set_status(&asset, venue, "connected"),
                        _ => {}
                    }
                }
                with_flow(&asset, venue, |flow| {
                    flow.close_span(exchange::clock::now_ms())
                });
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        },
    )
}

/// Coinbase / Kraken: their own trade feed; size in coins times price is the dollar value.
async fn run_extra(
    output: &mut iced::futures::channel::mpsc::Sender<()>,
    extra: ExtraVenue,
    asset: &str,
    venue: usize,
) {
    use iced::futures::{SinkExt, StreamExt};
    let name = VENUES[venue].name;
    with_flow(asset, venue, |flow| flow.symbol = extra.symbol(asset));
    set_status(asset, venue, "connecting…");
    let mut events = Box::pin(extra_venues::trades(extra, asset.to_owned()));
    let mut last_yield = Instant::now();
    let mut last_compact = Instant::now();
    while let Some(event) = events.next().await {
        let now = exchange::clock::now_ms();
        match event {
            ExtraEvent::Trades(trades) => {
                with_flow(asset, venue, |flow| {
                    if flow.spans.last().is_none_or(|(_, until)| until.is_some()) {
                        let first = trades.iter().map(|t| t.time).min();
                        flow.open_span(first.unwrap_or(now));
                        flow.status = "live".into();
                    }
                    for t in &trades {
                        flow.add(t.time, Amt::trade(t.is_sell, t.coin * t.price, t.coin));
                    }
                    if last_compact.elapsed() >= Duration::from_secs(60) {
                        if std::env::var_os("VAYNEX_DEBUG_MARKET_FLOW").is_some() {
                            let minute = now / MIN * MIN - MIN;
                            let Amt {
                                buy: b, sell: s, ..
                            } = flow.live(minute, minute + MIN);
                            log::info!(
                                "market flow {asset} {name} {extra:?} minute {minute}: bought {b:.0} sold {s:.0} covered {}",
                                flow.covered(minute, minute + MIN)
                            );
                        }
                        flow.compact(now);
                        last_compact = Instant::now();
                    }
                });
                if last_yield.elapsed() >= Duration::from_millis(500) {
                    last_yield = Instant::now();
                    let _ = output.send(()).await;
                }
            }
            ExtraEvent::Connected => set_status(asset, venue, "connected"),
            ExtraEvent::NotListed => {
                with_flow(asset, venue, |flow| {
                    flow.close_span(now);
                    flow.status = "not listed".into();
                });
            }
            ExtraEvent::Disconnected(why) => {
                log::warn!("market delta: {name} {extra:?} {asset}: {why}");
                with_flow(asset, venue, |flow| {
                    flow.close_span(now);
                    flow.status = format!("reconnecting ({why})");
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symbols_per_exchange() {
        assert_eq!(asset_of("BTCUSDT").as_deref(), Some("BTC"));
        assert_eq!(asset_of("BTC-USDT-SWAP").as_deref(), Some("BTC"));
        assert_eq!(asset_of("XAUUSD_CFD").as_deref(), Some("GOLD"));
        assert_eq!(candidates(Exchange::OkexLinear, "BTC"), ["BTC-USDT-SWAP"]);
        assert_eq!(candidates(Exchange::BinanceInverse, "ETH"), ["ETHUSD_PERP"]);
        assert_eq!(candidates(Exchange::HyperliquidLinear, "BTC"), ["BTC"]);
        assert_eq!(
            candidates(Exchange::OkexSpot, "GOLD"),
            ["PAXG-USDT", "XAUT-USDT"]
        );
    }

    fn bs(a: Amt) -> (f64, f64) {
        (a.buy, a.sell)
    }

    #[test]
    fn history_then_live_without_double_counting() {
        let mut flow = Flow::default();
        flow.spans.push((1_000, None));
        flow.add(5 * MIN + 10 * SEC, Amt::trade(false, 7.0, 0.5));
        flow.add(5 * MIN + 50 * SEC, Amt::trade(true, 3.0, 0.25));
        // live only after `from`
        assert_eq!(bs(flow.live(5 * MIN + 30 * SEC, 6 * MIN)), (0.0, 3.0));
        assert_eq!(bs(flow.live(5 * MIN, 6 * MIN)), (7.0, 3.0));
        // compaction keeps the sums
        flow.compact(5 * MIN + 31 * MIN + 1);
        assert!(flow.secs.is_empty());
        assert_eq!(bs(flow.live(5 * MIN, 6 * MIN)), (7.0, 3.0));
        assert!(flow.covered(5 * MIN, 6 * MIN));
        assert_eq!(flow.live(5 * MIN, 6 * MIN).buy_coin, 0.5);
        assert_eq!(flow.live(5 * MIN, 6 * MIN).sell_coin, 0.25);
        assert!(!flow.covered(0, MIN));
        // ranges that end before the compacted / second parts start
        assert_eq!(bs(flow.live(5 * MIN + 10, 5 * MIN + 20)), (0.0, 0.0));
        assert_eq!(bs(flow.live(40 * MIN, 41 * MIN)), (0.0, 0.0));
        assert_eq!(bs(flow.live(6 * MIN, 5 * MIN)), (0.0, 0.0));
    }
}
