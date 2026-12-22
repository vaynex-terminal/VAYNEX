//! Order books of the same market on other exchanges, for the VAYNEX DOM: Binance sends its
//! nearest 1000 levels per side (about +-16 USD on gold), OKX sends 5000 (+-500 USD) and Bybit
//! 1000 over its websocket (+-75 USD). The DOM lays them over the chart's own book.
//!
//! - OKX: the full book (`books-full`, 5000 levels per side) asked for every few seconds;
//!   through `okx_origin` (www.okx.com, or my.okx.com where www does not resolve), then the
//!   other host.
//! - Bybit: the linear perpetual's `orderbook.1000` websocket (snapshot + deltas).
//! - Binance spot: the SPOT book against USDT (one REST snapshot of 5000 levels per side, then
//!   the `depth@100ms` diffs, as Binance documents); levels within `SPOT_RANGE` of the price.
//! - Coinbase: the SPOT book against the dollar (`level2` of the public Advanced Trade
//!   websocket: every level, snapshot + updates); levels within `SPOT_RANGE` of the price.
//!
//! Sizes are in the base asset (oz for gold), or in USDT when sizes are shown in the quote
//! currency, as for the chart's own book.

use std::sync::Arc;
use std::time::Duration;

use futures::{Stream, StreamExt};
use serde::Deserialize;

use super::{Event, Exchange, StreamTicksize};
use crate::depth::{DeOrder, Depth, DepthPayload, DepthUpdate, LocalDepthCache};
use crate::unit::qty::{QtyNormalization, RawQtyUnit, SizeUnit, volume_size_unit};
use crate::{PushFrequency, Ticker, TickerInfo, Timeframe, UnixMs};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Venue {
    Okx,
    Bybit,
    Coinbase,
    BinanceSpot,
    /// Order by order (L3).
    Bitstamp,
    /// Order by order (L3), the 250 nearest per side.
    Bitfinex,
    /// Hyperliquid's xyz:XYZ100 (Nasdaq 100) book, for the US100 CFD.
    Hyperliquid,
}

impl Venue {
    pub const ALL: [Venue; 7] = [
        Venue::Okx,
        Venue::Bybit,
        Venue::Coinbase,
        Venue::BinanceSpot,
        Venue::Bitstamp,
        Venue::Bitfinex,
        Venue::Hyperliquid,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Venue::Okx => "OKX",
            Venue::Bybit => "Bybit",
            Venue::Coinbase => "Coinbase spot",
            Venue::BinanceSpot => "Binance spot",
            Venue::Bitstamp => "Bitstamp",
            Venue::Bitfinex => "Bitfinex",
            Venue::Hyperliquid => "Hyperliquid",
        }
    }
}

#[derive(Debug, Clone)]
pub struct VenueBook {
    /// The base asset ("XAU").
    pub base: String,
    pub venue: Venue,
    pub depth: Arc<Depth>,
    /// When the book was last updated (local clock, ms).
    pub at: u64,
    /// Order-by-order books (Bitstamp, Bitfinex): orders per price and the biggest one.
    pub orders: Option<Arc<OrderCounts>>,
    /// ... and the big orders that left since the book before.
    pub exits: Vec<OrderExit>,
}

/// The orders resting at one price of an order-by-order book.
#[derive(Debug, Clone, Copy, Default)]
pub struct L3Level {
    pub orders: u32,
    /// The biggest single order, sized as the book.
    pub biggest: f64,
}

#[derive(Debug, Clone, Default)]
pub struct OrderCounts {
    pub bids: std::collections::BTreeMap<crate::Price, L3Level>,
    pub asks: std::collections::BTreeMap<crate::Price, L3Level>,
}

/// A big single order that left the book. Sizes as the book (coin, or quote).
#[derive(Debug, Clone, Copy)]
pub struct OrderExit {
    pub price: f64,
    pub is_bid: bool,
    /// the largest size it showed
    pub shown: f64,
    pub filled: f64,
    pub cancelled: f64,
    /// how long it rested
    pub rested_ms: u64,
    pub at: u64,
    /// Bitstamp says why it left; Bitfinex's is told from its trades at that price.
    pub exact: bool,
    /// how far from the price it was placed, and was when it left
    pub start_distance: f64,
    pub distance: f64,
    /// cancelled, but one about as big was placed near it right after (a market maker moving
    /// its quote, not a pulled wall)
    pub replaced: bool,
}

/// How often the OKX full book is asked for (its limit: 10 requests / 2 s per IP).
const OKX_EVERY: Duration = Duration::from_secs(3);
fn okx_hosts() -> [&'static str; 2] {
    let origin = super::okx_origin();
    let other = if origin.contains("my.okx") {
        "https://www.okx.com"
    } else {
        "https://my.okx.com"
    };
    [origin, other]
}
/// Price step the venues' prices are kept to (finer than any of their ticks).
const PRICE_TICK: f32 = 0.0001;

pub(super) fn quote_sizes() -> bool {
    volume_size_unit() == SizeUnit::Quote
}

/// The other exchanges' books for `base` ("XAU", "BTC", ...) against USDT, as they come.
pub fn stream(base: String) -> futures::stream::BoxStream<'static, VenueBook> {
    let base = base.to_uppercase();
    if base == US100_BASE {
        return hyperliquid_stream().boxed();
    }
    let tag = base.clone();
    let mut logged = [false; 4];
    futures::stream::select(okx_stream(base.clone()).boxed(), bybit_stream(base).boxed())
        .map(move |mut book| {
            book.base.clone_from(&tag);
            let first = &mut logged[book.venue as usize];
            if !*first {
                *first = true;
                log::info!(
                    "DOM: {} {tag} book live, {} bids / {} asks",
                    book.venue.name(),
                    book.depth.bids.len(),
                    book.depth.asks.len()
                );
            }
            book
        })
        .boxed()
}

/// The US100 CFD's other book: Hyperliquid's xyz:XYZ100, on the same index level.
pub const US100_BASE: &str = "US100";
const HL_COIN: &str = "xyz:XYZ100";
const HL_EVERY: Duration = Duration::from_millis(1000);

fn hyperliquid_depth(reply: &serde_json::Value) -> Option<Depth> {
    let levels = reply.get("levels")?.as_array()?;
    let side = |i: usize| -> Vec<DeOrder> {
        levels
            .get(i)
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
            .filter_map(|l| {
                Some(DeOrder {
                    price: l.get("px")?.as_str()?.parse().ok()?,
                    qty: l.get("sz")?.as_str()?.parse().ok()?,
                })
            })
            .collect()
    };
    let info = TickerInfo::new(
        Ticker::new(HL_COIN, Exchange::HyperliquidLinear),
        PRICE_TICK,
        0.0001,
        None,
    );
    let norm = QtyNormalization::with_raw_qty_unit(quote_sizes(), info, RawQtyUnit::Base);
    let payload = DepthPayload {
        last_update_id: 0,
        time: UnixMs(reply.get("time").and_then(|t| t.as_u64()).unwrap_or(0)),
        bids: side(0),
        asks: side(1),
    };
    let mut cache = LocalDepthCache::default();
    cache.update_with_qty_norm(
        DepthUpdate::Snapshot(payload),
        info.min_ticksize,
        Some(norm),
    );
    Some(Arc::unwrap_or_clone(cache.depth))
}

fn hyperliquid_stream() -> impl Stream<Item = VenueBook> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(8))
        .build()
        .unwrap_or_default();
    futures::stream::unfold((client, false), |(client, mut logged)| async move {
        loop {
            tokio::time::sleep(HL_EVERY).await;
            let reply = client
                .post("https://api.hyperliquid.xyz/info")
                .json(&serde_json::json!({"type": "l2Book", "coin": HL_COIN}))
                .send()
                .await;
            let Ok(reply) = reply else { continue };
            let Ok(json) = reply.json::<serde_json::Value>().await else {
                continue;
            };
            let Some(depth) = hyperliquid_depth(&json) else {
                continue;
            };
            if !logged {
                logged = true;
                log::info!(
                    "DOM: Hyperliquid {HL_COIN} book live, {} bids / {} asks",
                    depth.bids.len(),
                    depth.asks.len()
                );
            }
            let book = VenueBook {
                base: US100_BASE.to_owned(),
                venue: Venue::Hyperliquid,
                depth: Arc::new(depth),
                at: crate::clock::now_ms(),
                orders: None,
                exits: Vec::new(),
            };
            return Some((book, (client, logged)));
        }
    })
}

fn bybit_stream(base: String) -> impl Stream<Item = VenueBook> {
    let info = TickerInfo::new(
        Ticker::new(&format!("{base}USDT"), Exchange::BybitLinear),
        PRICE_TICK,
        0.0001,
        None,
    );
    super::hub::bybit::stream::connect_depth_stream(
        info,
        StreamTicksize::Client,
        // 300 ms pushes come with the 1000-level book
        PushFrequency::Custom(Timeframe::MS300),
        None,
    )
    .filter_map(|event| async move {
        match event {
            Event::DepthReceived(_, _, depth) => Some(VenueBook {
                base: String::new(),
                venue: Venue::Bybit,
                depth,
                at: crate::clock::now_ms(),
                orders: None,
                exits: Vec::new(),
            }),
            _ => None,
        }
    })
}

/// Spot book levels kept: within this share of the mid price (Coinbase's book reaches 0.01 and
/// millions of dollars).
pub(super) const SPOT_RANGE: f64 = 0.10;
/// Spot book updates come 10-25 times a second: the DOM gets the book at most this often.
pub(super) const SPOT_EMIT_MS: u64 = 300;

/// A spot exchange's book of `base` (gold: PAXG): Coinbase or Binance spot.
pub fn spot_stream(base: String, venue: Venue) -> impl Stream<Item = VenueBook> {
    let base = base.to_uppercase();
    let coin = if base == "XAU" { "PAXG" } else { base.as_str() };
    let product = match venue {
        Venue::BinanceSpot => format!("{coin}USDT"),
        Venue::Bitstamp => format!("{coin}usd").to_lowercase(),
        Venue::Bitfinex => {
            // Bitfinex's gold token is XAUT; symbols over 3 letters take a colon
            let coin = if base == "XAU" { "XAUT" } else { base.as_str() };
            if coin.len() > 3 {
                format!("t{coin}:USD")
            } else {
                format!("t{coin}USD")
            }
        }
        _ => format!("{coin}-USD"),
    };
    let (mut out, rx) = futures::channel::mpsc::channel::<VenueBook>(4);
    tokio::spawn(async move {
        use futures::SinkExt;
        let mut failures = 0u32;
        let mut logged = false;
        loop {
            let session = match venue {
                Venue::BinanceSpot => {
                    binance_spot_session(&product, &base, &mut out, &mut logged).await
                }
                Venue::Bitstamp => {
                    super::venue_l3::bitstamp_session(&product, &base, &mut out, &mut logged).await
                }
                Venue::Bitfinex => {
                    super::venue_l3::bitfinex_session(&product, &base, &mut out, &mut logged).await
                }
                _ => coinbase_session(&product, &base, &mut out, &mut logged).await,
            };
            match session {
                Ok(()) => return, // the DOM went away
                Err(e) => {
                    if failures == 0 {
                        log::warn!("{} {product} book: {e}", venue.name());
                    }
                    failures += 1;
                }
            }
            if out.is_closed() {
                return;
            }
            let wait = Duration::from_secs(5 * u64::from(failures.min(12)));
            tokio::time::sleep(wait).await;
            let _ = out.flush().await;
        }
    });
    rx
}

#[derive(Deserialize)]
struct CbMessage {
    channel: String,
    #[serde(default)]
    sequence_num: Option<u64>,
    #[serde(default)]
    events: Vec<CbEvent>,
}

#[derive(Deserialize)]
struct CbEvent {
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    updates: Vec<CbLevel>,
}

#[derive(Deserialize)]
struct CbLevel {
    side: String,
    price_level: String,
    new_quantity: String,
}

/// One connection; Ok when the receiver is gone, Err to reconnect.
async fn coinbase_session(
    product: &str,
    base: &str,
    out: &mut futures::channel::mpsc::Sender<VenueBook>,
    logged: &mut bool,
) -> Result<(), String> {
    use futures::SinkExt;
    use std::collections::BTreeMap;
    const HOST: &str = "advanced-trade-ws.coinbase.com";
    let mut ws = super::ws::WsTransport::establish(HOST, &format!("wss://{HOST}"), None)
        .await
        .map_err(|e| e.to_string())?;
    for channel in ["level2", "heartbeats"] {
        let sub = serde_json::json!({
            "type": "subscribe",
            "product_ids": [product],
            "channel": channel,
        })
        .to_string();
        ws.write_frame(fastwebsockets::Frame::text(
            fastwebsockets::Payload::Borrowed(sub.as_bytes()),
        ))
        .await
        .map_err(|e| e.to_string())?;
    }
    // price -> size in the coin, as Coinbase sends them
    let mut bids: BTreeMap<crate::Price, f64> = BTreeMap::new();
    let mut asks: BTreeMap<crate::Price, f64> = BTreeMap::new();
    let mut have_snapshot = false;
    let mut last_seq: Option<u64> = None;
    let mut last_emit = 0u64;
    loop {
        let payload = tokio::time::timeout(Duration::from_secs(30), ws.next_text())
            .await
            .map_err(|_| "no data for 30 s".to_owned())?
            .map_err(|e| e.to_string())?
            .ok_or("closed by Coinbase")?;
        let Ok(msg) = serde_json::from_slice::<CbMessage>(&payload) else {
            continue;
        };
        if let Some(seq) = msg.sequence_num {
            if last_seq.is_some_and(|last| seq != last + 1) {
                return Err(format!("message gap ({} -> {seq})", last_seq.unwrap_or(0)));
            }
            last_seq = Some(seq);
        }
        if msg.channel != "l2_data" {
            continue;
        }
        for event in msg.events {
            if event.kind == "snapshot" {
                bids.clear();
                asks.clear();
                have_snapshot = true;
            }
            for level in event.updates {
                let (Ok(price), Ok(qty)) = (
                    level.price_level.parse::<f64>(),
                    level.new_quantity.parse::<f64>(),
                ) else {
                    continue;
                };
                let side = if level.side == "bid" {
                    &mut bids
                } else {
                    &mut asks
                };
                let key = crate::Price::from_f64(price);
                if qty > 0.0 {
                    side.insert(key, qty);
                } else {
                    side.remove(&key);
                }
            }
        }
        let now = crate::clock::now_ms();
        if !have_snapshot || now.saturating_sub(last_emit) < SPOT_EMIT_MS {
            continue;
        }
        let (Some((bid, _)), Some((ask, _))) = (bids.last_key_value(), asks.first_key_value())
        else {
            continue;
        };
        last_emit = now;
        let mid = (bid.to_f64() + ask.to_f64()) / 2.0;
        let depth = spot_depth(&bids, &asks, mid);
        if !*logged {
            *logged = true;
            log::info!(
                "DOM: Coinbase {product} book live, {} bids / {} asks within {}%",
                depth.bids.len(),
                depth.asks.len(),
                SPOT_RANGE * 100.0
            );
        }
        let book = VenueBook {
            base: base.to_owned(),
            venue: Venue::Coinbase,
            depth: Arc::new(depth),
            at: now,
            orders: None,
            exits: Vec::new(),
        };
        if out.send(book).await.is_err() {
            return Ok(());
        }
    }
}

/// Binance spot: snapshot + diffs; Ok when the receiver is gone, Err to start again.
async fn binance_spot_session(
    symbol: &str,
    base: &str,
    out: &mut futures::channel::mpsc::Sender<VenueBook>,
    logged: &mut bool,
) -> Result<(), String> {
    use futures::SinkExt;
    use std::collections::BTreeMap;
    const HOST: &str = "stream.binance.com";
    let url = format!("wss://{HOST}:9443/ws/{}@depth@100ms", symbol.to_lowercase());
    let mut ws = super::ws::WsTransport::establish(HOST, &url, None)
        .await
        .map_err(|e| e.to_string())?;
    #[derive(Deserialize)]
    struct Diff {
        #[serde(rename = "U")]
        first: u64,
        #[serde(rename = "u")]
        last: u64,
        #[serde(rename = "b")]
        bids: Vec<(String, String)>,
        #[serde(rename = "a")]
        asks: Vec<(String, String)>,
    }
    #[derive(Deserialize)]
    struct Snapshot {
        #[serde(rename = "lastUpdateId")]
        last_update_id: u64,
        bids: Vec<(String, String)>,
        asks: Vec<(String, String)>,
    }
    let next_diff = async |ws: &mut super::ws::WsTransport| -> Result<Diff, String> {
        loop {
            let payload = tokio::time::timeout(Duration::from_secs(30), ws.next_text())
                .await
                .map_err(|_| "no data for 30 s".to_owned())?
                .map_err(|e| e.to_string())?
                .ok_or("closed by Binance")?;
            if let Ok(diff) = serde_json::from_slice::<Diff>(&payload) {
                return Ok(diff);
            }
        }
    };
    // the stream first, then the snapshot: diffs from before it are dropped below
    let first = next_diff(&mut ws).await?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| e.to_string())?;
    let snapshot: Snapshot = client
        .get(format!(
            "https://api.binance.com/api/v3/depth?symbol={symbol}&limit=5000"
        ))
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    let mut bids: BTreeMap<crate::Price, f64> = BTreeMap::new();
    let mut asks: BTreeMap<crate::Price, f64> = BTreeMap::new();
    let apply = |side: &mut BTreeMap<crate::Price, f64>, levels: &[(String, String)]| {
        for (p, q) in levels {
            let (Ok(p), Ok(q)) = (p.parse::<f64>(), q.parse::<f64>()) else {
                continue;
            };
            let key = crate::Price::from_f64(p);
            if q > 0.0 {
                side.insert(key, q);
            } else {
                side.remove(&key);
            }
        }
    };
    apply(&mut bids, &snapshot.bids);
    apply(&mut asks, &snapshot.asks);
    let mut last_id = snapshot.last_update_id;
    let mut pending = Some(first);
    let mut synced = false;
    let mut last_emit = 0u64;
    loop {
        let diff = match pending.take() {
            Some(diff) => diff,
            None => next_diff(&mut ws).await?,
        };
        if diff.last <= last_id {
            continue; // already in the snapshot
        }
        if synced && diff.first != last_id + 1 {
            return Err(format!("update gap ({last_id} -> {})", diff.first));
        }
        if !synced && diff.first > last_id + 1 {
            return Err("snapshot older than the stream".to_owned());
        }
        synced = true;
        apply(&mut bids, &diff.bids);
        apply(&mut asks, &diff.asks);
        last_id = diff.last;
        let now = crate::clock::now_ms();
        if now.saturating_sub(last_emit) < SPOT_EMIT_MS {
            continue;
        }
        let (Some((bid, _)), Some((ask, _))) = (bids.last_key_value(), asks.first_key_value())
        else {
            continue;
        };
        last_emit = now;
        let depth = spot_depth(&bids, &asks, (bid.to_f64() + ask.to_f64()) / 2.0);
        if !*logged {
            *logged = true;
            log::info!(
                "DOM: Binance spot {symbol} book live, {} bids / {} asks within {}%",
                depth.bids.len(),
                depth.asks.len(),
                SPOT_RANGE * 100.0
            );
        }
        let book = VenueBook {
            base: base.to_owned(),
            venue: Venue::BinanceSpot,
            depth: Arc::new(depth),
            at: now,
            orders: None,
            exits: Vec::new(),
        };
        if out.send(book).await.is_err() {
            return Ok(());
        }
    }
}

/// The levels within SPOT_RANGE of `mid`, sized as the chart shows sizes.
pub(super) fn spot_depth(
    bids: &std::collections::BTreeMap<crate::Price, f64>,
    asks: &std::collections::BTreeMap<crate::Price, f64>,
    mid: f64,
) -> Depth {
    let quote = quote_sizes();
    let low = crate::Price::from_f64(mid * (1.0 - SPOT_RANGE));
    let high = crate::Price::from_f64(mid * (1.0 + SPOT_RANGE));
    let size = |p: &crate::Price, q: f64| {
        let q = if quote { q * p.to_f64() } else { q };
        crate::unit::qty::Qty::from_f64(q)
    };
    let mut depth = Depth::default();
    depth.bids = bids.range(low..).map(|(p, q)| (*p, size(p, *q))).collect();
    depth.asks = asks
        .range(..=high)
        .map(|(p, q)| (*p, size(p, *q)))
        .collect();
    depth
}

#[derive(Deserialize)]
struct OkxReply<T> {
    code: String,
    #[serde(default = "Vec::new")]
    data: Vec<T>,
}

#[derive(Deserialize)]
struct OkxInstrument {
    #[serde(rename = "ctVal")]
    ct_val: String,
}

#[derive(Deserialize)]
struct OkxBook {
    bids: Vec<Vec<String>>,
    asks: Vec<Vec<String>>,
    ts: String,
}

struct OkxState {
    client: reqwest::Client,
    inst_id: String,
    host: usize,
    contract: Option<f64>,
    failures: u32,
    first: bool,
}

async fn okx_get<T: for<'de> Deserialize<'de>>(
    state: &mut OkxState,
    path: &str,
) -> Result<Vec<T>, String> {
    let mut last = String::new();
    let hosts = okx_hosts();
    for _ in 0..hosts.len() {
        let url = format!("{}{path}", hosts[state.host]);
        match state.client.get(&url).send().await {
            Ok(reply) => {
                let reply: OkxReply<T> = reply.json().await.map_err(|e| e.to_string())?;
                if reply.code != "0" {
                    return Err(format!("OKX code {}", reply.code));
                }
                return Ok(reply.data);
            }
            // the host does not answer here: try the other one, and keep it
            Err(e) => {
                last = e.to_string();
                state.host = (state.host + 1) % hosts.len();
            }
        }
    }
    Err(last)
}

fn okx_stream(base: String) -> impl Stream<Item = VenueBook> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap_or_default();
    let state = OkxState {
        client,
        inst_id: format!("{base}-USDT-SWAP"),
        host: 0,
        contract: None,
        failures: 0,
        first: true,
    };
    futures::stream::unfold(state, |mut state| async move {
        loop {
            if !state.first {
                // slower after failures (an unknown market, no network): up to a minute
                let wait = OKX_EVERY * (1 + state.failures.min(19));
                tokio::time::sleep(wait).await;
            }
            state.first = false;
            match okx_fetch(&mut state).await {
                Ok(book) => {
                    state.failures = 0;
                    return Some((book, state));
                }
                Err(e) => {
                    if state.failures == 0 {
                        log::warn!("OKX {} book: {e}", state.inst_id);
                    }
                    state.failures += 1;
                }
            }
        }
    })
}

async fn okx_fetch(state: &mut OkxState) -> Result<VenueBook, String> {
    let contract = match state.contract {
        Some(contract) => contract,
        None => {
            let path = format!(
                "/api/v5/public/instruments?instType=SWAP&instId={}",
                state.inst_id
            );
            let found: Vec<OkxInstrument> = okx_get(state, &path).await?;
            let contract = found
                .first()
                .and_then(|i| i.ct_val.parse::<f64>().ok())
                .filter(|c| *c > 0.0)
                .ok_or_else(|| format!("no {} on OKX", state.inst_id))?;
            state.contract = Some(contract);
            contract
        }
    };
    let path = format!("/api/v5/market/books-full?instId={}&sz=5000", state.inst_id);
    let books: Vec<OkxBook> = okx_get(state, &path).await?;
    let book = books.into_iter().next().ok_or("empty OKX book")?;
    Ok(VenueBook {
        base: String::new(),
        venue: Venue::Okx,
        depth: Arc::new(okx_depth(&book, contract, &state.inst_id)),
        at: crate::clock::now_ms(),
        orders: None,
        exits: Vec::new(),
    })
}

fn okx_depth(book: &OkxBook, contract: f64, inst_id: &str) -> Depth {
    let info = TickerInfo::new(
        Ticker::new(inst_id, Exchange::OkexLinear),
        PRICE_TICK,
        0.0001,
        Some(contract as f32),
    );
    let norm = QtyNormalization::with_raw_qty_unit(quote_sizes(), info, RawQtyUnit::Contracts);
    let orders = |levels: &[Vec<String>]| {
        levels
            .iter()
            .filter_map(|level| {
                Some(DeOrder {
                    price: level.first()?.parse().ok()?,
                    qty: level.get(1)?.parse().ok()?,
                })
            })
            .collect::<Vec<_>>()
    };
    let payload = DepthPayload {
        last_update_id: 0,
        time: UnixMs(book.ts.parse().unwrap_or(0)),
        bids: orders(&book.bids),
        asks: orders(&book.asks),
    };
    let mut cache = LocalDepthCache::default();
    cache.update_with_qty_norm(
        DepthUpdate::Snapshot(payload),
        info.min_ticksize,
        Some(norm),
    );
    Arc::unwrap_or_clone(cache.depth)
}

/// The base asset whose other-exchange books go with a chart's book: a Binance USDT perpetual
/// (the gold CFD: its Binance XAUUSDT source).
pub fn base_of(info: TickerInfo) -> Option<String> {
    // the US100 CFD: Hyperliquid's XYZ100 (same index level, lined up by the mid gap)
    if super::convert_us100::is_convert(&info.ticker) {
        return Some(US100_BASE.to_owned());
    }
    let info = if super::convert::is_convert(&info.ticker) {
        super::convert::source_of(info)
    } else {
        info
    };
    if info.ticker.exchange != Exchange::BinanceLinear {
        return None;
    }
    let (symbol, _) = info.ticker.to_full_symbol_and_type();
    symbol
        .to_uppercase()
        .strip_suffix("USDT")
        .filter(|base| !base.is_empty())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn okx_contracts_become_base_units() {
        let book = OkxBook {
            bids: vec![vec!["3780.5".into(), "2000".into(), "0".into(), "3".into()]],
            asks: vec![vec!["3781".into(), "500".into(), "0".into(), "1".into()]],
            ts: "1".into(),
        };
        let depth = okx_depth(&book, 0.001, "XAU-USDT-SWAP");
        let (p, q) = depth.bids.iter().next().unwrap();
        assert!((p.to_f64() - 3780.5).abs() < 1e-9);
        if !quote_sizes() {
            assert!((q.to_f64() - 2.0).abs() < 1e-9);
        }
        assert_eq!(depth.asks.len(), 1);
    }

    #[test]
    fn coinbase_book_is_trimmed_around_the_price() {
        use std::collections::BTreeMap;
        let p = crate::Price::from_f64;
        let bids: BTreeMap<_, _> = [(p(0.01), 5.0), (p(95.0), 1.0), (p(99.5), 2.0)].into();
        let asks: BTreeMap<_, _> = [(p(100.5), 3.0), (p(105.0), 1.0), (p(1e6), 9.0)].into();
        let depth = spot_depth(&bids, &asks, 100.0);
        assert_eq!(depth.bids.len(), 2);
        assert_eq!(depth.asks.len(), 2);
    }
}
