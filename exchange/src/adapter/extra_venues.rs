//! Trades of exchanges VAYNEX has no full connector for, for the Market Delta indicator only:
//! time, price, size in the coin, and the side of the market (taker) order. Public feeds, no
//! login. Each venue's own rule for the taker side:
//!
//! - Coinbase `matches`: `side` is the resting order's side ("sell" maker = market buy).
//! - Kraken v2 `trade`, Bitstamp `live_trades` (type 0 = buy), Gemini v2 `trade`, Bitget
//!   `trade`, Gate `spot.trades`, Crypto.com `trade`, Deribit `trades` (`direction`), dYdX
//!   `v4_trades`: the taker's side.
//! - Bitfinex `te`: amount > 0 is a market buy. Gate futures: size > 0 is a market buy.
//! - Aster `aggTrade` (Binance format): `m` = buyer was the maker, so a market sell.
//! - Lighter `trade`: `is_maker_ask` = the resting order was the ask, so a market buy.
//!
//! Snapshots of past trades sent on subscribe are skipped (they were before we listened).

use super::ws::WsTransport;
use fastwebsockets::{Frame, Payload};
use futures::Stream;
use serde_json::{Value, json};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExtraVenue {
    Coinbase,
    Kraken,
    Bitfinex,
    Bitstamp,
    Gemini,
    BitgetSpot,
    GateSpot,
    CryptoCom,
    BitfinexPerp,
    BitgetPerp,
    GatePerp,
    Deribit,
    Dydx,
    Lighter,
    Aster,
    /// USDT perpetuals with a full VAYNEX connector, listened to here for the merged gold
    /// footprint (`gold_venues`): OKX swap, Bybit linear, Hyperliquid, Binance USD-M.
    OkxPerp,
    BybitPerp,
    HyperliquidPerp,
    BinancePerp,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ExtraTrade {
    pub time: u64,
    pub price: f64,
    /// Size in the coin (oz for gold tokens).
    pub coin: f64,
    /// The market order sold.
    pub is_sell: bool,
}

#[derive(Debug, Clone)]
pub enum ExtraEvent {
    Connected,
    Disconnected(String),
    /// The exchange has no market for the asset.
    NotListed,
    Trades(Vec<ExtraTrade>),
}

/// What a venue needs looked up before it subscribes.
#[derive(Debug, Clone, Default)]
struct Prep {
    /// Coins per contract (Gate futures, OKX swaps).
    contract: f64,
    /// Market number (Lighter).
    market_id: Option<u64>,
}

fn num(v: &Value) -> Option<f64> {
    v.as_str()
        .and_then(|s| s.parse().ok())
        .or_else(|| v.as_f64())
}

fn iso_ms(v: &Value) -> Option<u64> {
    let t = chrono::DateTime::parse_from_rfc3339(v.as_str()?).ok()?;
    u64::try_from(t.timestamp_millis()).ok()
}

impl ExtraVenue {
    /// The market of `asset` ("BTC", "ETH"..., "GOLD") on this venue, if it has one.
    pub fn symbol(self, asset: &str) -> Option<String> {
        let gold = asset == "GOLD";
        let b = asset;
        Some(match self {
            ExtraVenue::Coinbase => format!("{}-USD", if gold { "PAXG" } else { b }),
            ExtraVenue::Kraken => format!("{}/USD", if gold { "PAXG" } else { b }),
            ExtraVenue::Bitfinex => {
                let b = if gold { "XAUT" } else { b };
                if b.len() > 3 {
                    format!("t{b}:USD")
                } else {
                    format!("t{b}USD")
                }
            }
            ExtraVenue::BitfinexPerp => format!("t{}F0:USTF0", if gold { "XAUT" } else { b }),
            ExtraVenue::Bitstamp => format!("{}usd", if gold { "paxg" } else { b }).to_lowercase(),
            ExtraVenue::Gemini => format!("{}USD", if gold { "PAXG" } else { b }),
            ExtraVenue::BitgetSpot => format!("{}USDT", if gold { "PAXG" } else { b }),
            ExtraVenue::BitgetPerp => format!("{}USDT", if gold { "XAU" } else { b }),
            ExtraVenue::GateSpot => format!("{}_USDT", if gold { "PAXG" } else { b }),
            ExtraVenue::GatePerp => format!("{}_USDT", if gold { "XAU" } else { b }),
            ExtraVenue::CryptoCom => format!("{}_USD", if gold { "PAXG" } else { b }),
            // inverse perpetuals for BTC and ETH only
            ExtraVenue::Deribit => match b {
                "BTC" | "ETH" => format!("{b}-PERPETUAL"),
                _ => return None,
            },
            ExtraVenue::Dydx => format!("{}-USD", if gold { "PAXG" } else { b }),
            ExtraVenue::Lighter => (if gold { "XAU" } else { b }).to_owned(),
            ExtraVenue::Aster => format!("{}USDT", if gold { "XAU" } else { b }),
            ExtraVenue::OkxPerp => format!("{}-USDT-SWAP", if gold { "XAU" } else { b }),
            ExtraVenue::BybitPerp => format!("{}USDT", if gold { "XAU" } else { b }),
            // HIP-3 gold of trade.xyz (the XYZ100 deployer)
            ExtraVenue::HyperliquidPerp => match b {
                "GOLD" => "xyz:GOLD",
                "US100" => "xyz:XYZ100",
                _ => b,
            }
            .to_owned(),
            // the gold token's perpetual (XAUUSDT itself is the chart's own)
            ExtraVenue::BinancePerp => format!("{}USDT", if gold { "PAXG" } else { b }),
        })
    }

    fn endpoint(self, symbol: &str) -> (&'static str, String) {
        let fixed = |host: &'static str, path: &str| (host, format!("wss://{host}{path}"));
        match self {
            ExtraVenue::Coinbase => fixed("ws-feed.exchange.coinbase.com", ""),
            ExtraVenue::Kraken => fixed("ws.kraken.com", "/v2"),
            ExtraVenue::Bitfinex | ExtraVenue::BitfinexPerp => {
                fixed("api-pub.bitfinex.com", "/ws/2")
            }
            ExtraVenue::Bitstamp => fixed("ws.bitstamp.net", ""),
            ExtraVenue::Gemini => fixed("api.gemini.com", "/v2/marketdata"),
            ExtraVenue::BitgetSpot | ExtraVenue::BitgetPerp => {
                fixed("ws.bitget.com", "/v2/ws/public")
            }
            ExtraVenue::GateSpot => fixed("api.gateio.ws", "/ws/v4/"),
            ExtraVenue::GatePerp => fixed("fx-ws.gateio.ws", "/v4/ws/usdt"),
            ExtraVenue::CryptoCom => fixed("stream.crypto.com", "/exchange/v1/market"),
            ExtraVenue::Deribit => fixed("www.deribit.com", "/ws/api/v2"),
            ExtraVenue::Dydx => fixed("indexer.dydx.trade", "/v4/ws"),
            ExtraVenue::Lighter => fixed("mainnet.zklighter.elliot.ai", "/stream"),
            ExtraVenue::Aster => (
                "fstream.asterdex.com",
                format!(
                    "wss://fstream.asterdex.com/ws/{}@aggTrade",
                    symbol.to_lowercase()
                ),
            ),
            ExtraVenue::OkxPerp => fixed("ws.okx.com", "/ws/v5/public"),
            ExtraVenue::BybitPerp => fixed("stream.bybit.com", "/v5/public/linear"),
            ExtraVenue::HyperliquidPerp => fixed("api.hyperliquid.xyz", "/ws"),
            ExtraVenue::BinancePerp => (
                "fstream.binance.com",
                // USD-M market data moved under /market (as the Binance connector)
                format!(
                    "wss://fstream.binance.com/market/stream?streams={}@aggTrade",
                    symbol.to_lowercase()
                ),
            ),
        }
    }

    fn subscribe(self, symbol: &str, prep: &Prep) -> Option<Value> {
        let now = chrono::Utc::now().timestamp();
        Some(match self {
            ExtraVenue::Coinbase => json!({
                "type": "subscribe", "product_ids": [symbol], "channels": ["matches"],
            }),
            ExtraVenue::Kraken => json!({
                "method": "subscribe",
                "params": { "channel": "trade", "symbol": [symbol], "snapshot": false },
            }),
            ExtraVenue::Bitfinex | ExtraVenue::BitfinexPerp => {
                json!({"event": "subscribe", "channel": "trades", "symbol": symbol})
            }
            ExtraVenue::Bitstamp => json!({
                "event": "bts:subscribe", "data": {"channel": format!("live_trades_{symbol}")},
            }),
            ExtraVenue::Gemini => json!({
                "type": "subscribe", "subscriptions": [{"name": "l2", "symbols": [symbol]}],
            }),
            ExtraVenue::BitgetSpot | ExtraVenue::BitgetPerp => json!({
                "op": "subscribe",
                "args": [{
                    "instType": if self == ExtraVenue::BitgetSpot { "SPOT" } else { "USDT-FUTURES" },
                    "channel": "trade",
                    "instId": symbol,
                }],
            }),
            ExtraVenue::GateSpot => json!({
                "time": now, "channel": "spot.trades", "event": "subscribe", "payload": [symbol],
            }),
            ExtraVenue::GatePerp => json!({
                "time": now, "channel": "futures.trades", "event": "subscribe", "payload": [symbol],
            }),
            ExtraVenue::CryptoCom => json!({
                "id": 1, "method": "subscribe", "params": {"channels": [format!("trade.{symbol}")]},
            }),
            ExtraVenue::Deribit => json!({
                "jsonrpc": "2.0", "id": 1, "method": "public/subscribe",
                "params": {"channels": [format!("trades.{symbol}.100ms")]},
            }),
            ExtraVenue::Dydx => json!({"type": "subscribe", "channel": "v4_trades", "id": symbol}),
            ExtraVenue::Lighter => json!({
                "type": "subscribe", "channel": format!("trade/{}", prep.market_id?),
            }),
            ExtraVenue::Aster | ExtraVenue::BinancePerp => return None,
            ExtraVenue::OkxPerp => json!({
                "op": "subscribe", "args": [{"channel": "trades", "instId": symbol}],
            }),
            ExtraVenue::BybitPerp => {
                json!({"op": "subscribe", "args": [format!("publicTrade.{symbol}")]})
            }
            ExtraVenue::HyperliquidPerp => json!({
                "method": "subscribe", "subscription": {"type": "trades", "coin": symbol},
            }),
        })
    }

    /// What keeps a quiet connection open.
    fn ping(self) -> Option<String> {
        Some(match self {
            ExtraVenue::BitgetSpot | ExtraVenue::BitgetPerp => "ping".to_owned(),
            ExtraVenue::GateSpot => {
                json!({"time": chrono::Utc::now().timestamp(), "channel": "spot.ping"}).to_string()
            }
            ExtraVenue::GatePerp => {
                json!({"time": chrono::Utc::now().timestamp(), "channel": "futures.ping"})
                    .to_string()
            }
            ExtraVenue::Deribit => {
                json!({"jsonrpc": "2.0", "id": 9, "method": "public/test"}).to_string()
            }
            ExtraVenue::Bitstamp => json!({"event": "bts:heartbeat"}).to_string(),
            ExtraVenue::Bitfinex | ExtraVenue::BitfinexPerp => {
                json!({"event": "ping", "cid": 1}).to_string()
            }
            ExtraVenue::Dydx | ExtraVenue::Lighter => json!({"type": "ping"}).to_string(),
            ExtraVenue::OkxPerp => "ping".to_owned(),
            ExtraVenue::BybitPerp => json!({"op": "ping"}).to_string(),
            ExtraVenue::HyperliquidPerp => json!({"method": "ping"}).to_string(),
            _ => return None,
        })
    }

    /// A message the venue wants answered (Crypto.com heartbeats).
    fn reply(self, json: &Value) -> Option<String> {
        (self == ExtraVenue::CryptoCom && json["method"].as_str() == Some("public/heartbeat"))
            .then(|| json!({"id": json["id"], "method": "public/respond-heartbeat"}).to_string())
    }

    /// Coins in one contract of the venue's perpetual, for venues that size trades in contracts.
    pub async fn contract_size(self, coin: &str) -> Option<f64> {
        Some(self.prepare(&self.symbol(coin)?).await.ok()?.contract)
    }

    /// Looks up what the venue needs (contract size, market number); Err(None) = not listed.
    async fn prepare(self, symbol: &str) -> Result<Prep, Option<String>> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|e| Some(e.to_string()))?;
        let get = async |url: String| -> Result<Value, Option<String>> {
            client
                .get(url)
                .send()
                .await
                .map_err(|e| Some(e.to_string()))?
                .json::<Value>()
                .await
                .map_err(|e| Some(e.to_string()))
        };
        match self {
            ExtraVenue::GatePerp => {
                let v = get(format!(
                    "https://api.gateio.ws/api/v4/futures/usdt/contracts/{symbol}"
                ))
                .await?;
                let contract = num(&v["quanto_multiplier"])
                    .filter(|c| *c > 0.0)
                    .ok_or(None)?;
                Ok(Prep {
                    contract,
                    ..Prep::default()
                })
            }
            ExtraVenue::Lighter => {
                let v =
                    get("https://mainnet.zklighter.elliot.ai/api/v1/orderBooks".to_owned()).await?;
                let id = v["order_books"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|o| o["symbol"].as_str() == Some(symbol))
                    .and_then(|o| o["market_id"].as_u64())
                    .ok_or(None)?;
                Ok(Prep {
                    market_id: Some(id),
                    ..Prep::default()
                })
            }
            ExtraVenue::OkxPerp => {
                let v = get(format!(
                    "{}/api/v5/public/instruments?instType=SWAP&instId={symbol}",
                    super::hub::okex::okx_origin()
                ))
                .await?;
                let contract = num(&v["data"][0]["ctVal"])
                    .filter(|c| *c > 0.0)
                    .ok_or(None)?;
                Ok(Prep {
                    contract,
                    ..Prep::default()
                })
            }
            _ => Ok(Prep::default()),
        }
    }
}

/// The trades in one message. Err(Some) = the exchange refused (Err(None): not listed).
fn parse(
    venue: ExtraVenue,
    payload: &[u8],
    prep: &Prep,
) -> Result<Vec<ExtraTrade>, Option<String>> {
    let Ok(json) = serde_json::from_slice::<Value>(payload) else {
        return Ok(Vec::new());
    };
    let rows = |v: &Value, f: &dyn Fn(&Value) -> Option<ExtraTrade>| -> Vec<ExtraTrade> {
        v.as_array().into_iter().flatten().filter_map(f).collect()
    };
    let one = |t: Option<ExtraTrade>| Ok(t.into_iter().collect());
    match venue {
        ExtraVenue::Coinbase => match json["type"].as_str() {
            Some("match") => one((|| {
                Some(ExtraTrade {
                    time: iso_ms(&json["time"])?,
                    price: num(&json["price"])?,
                    coin: num(&json["size"])?,
                    is_sell: json["side"].as_str()? == "buy",
                })
            })()),
            Some("error") => Err(None),
            _ => Ok(Vec::new()),
        },
        ExtraVenue::Kraken => {
            if json["method"].as_str() == Some("subscribe") && json["success"] == false {
                return Err(None);
            }
            if json["channel"].as_str() != Some("trade") || json["type"].as_str() != Some("update")
            {
                return Ok(Vec::new());
            }
            Ok(rows(&json["data"], &|r| {
                Some(ExtraTrade {
                    time: iso_ms(&r["timestamp"])?,
                    price: num(&r["price"])?,
                    coin: num(&r["qty"])?,
                    is_sell: r["side"].as_str()? == "sell",
                })
            }))
        }
        ExtraVenue::Bitfinex | ExtraVenue::BitfinexPerp => {
            if json["event"].as_str() == Some("error") {
                return Err(None);
            }
            // [chan, "te", [id, mts, amount, price]]; the snapshot [chan, [[...]]] is skipped
            if json[1].as_str() != Some("te") {
                return Ok(Vec::new());
            }
            let t = &json[2];
            one((|| {
                let amount = num(&t[2])?;
                Some(ExtraTrade {
                    time: t[1].as_u64()?,
                    price: num(&t[3])?,
                    coin: amount.abs(),
                    is_sell: amount < 0.0,
                })
            })())
        }
        ExtraVenue::Bitstamp => {
            if json["event"].as_str() != Some("trade") {
                return Ok(Vec::new());
            }
            let d = &json["data"];
            one((|| {
                Some(ExtraTrade {
                    time: d["microtimestamp"].as_str()?.parse::<u64>().ok()? / 1000,
                    price: num(&d["price"])?,
                    coin: num(&d["amount"])?,
                    is_sell: d["type"].as_u64()? == 1,
                })
            })())
        }
        ExtraVenue::Gemini => {
            if json["result"].as_str() == Some("error") {
                return Err(None);
            }
            if json["type"].as_str() != Some("trade") {
                return Ok(Vec::new());
            }
            one((|| {
                Some(ExtraTrade {
                    time: json["timestamp"].as_u64()?,
                    price: num(&json["price"])?,
                    coin: num(&json["quantity"])?,
                    is_sell: json["side"].as_str()? == "sell",
                })
            })())
        }
        ExtraVenue::BitgetSpot | ExtraVenue::BitgetPerp => {
            if json["event"].as_str() == Some("error") {
                return Err(None);
            }
            // "snapshot" = recent trades from before the subscription
            if json["action"].as_str() != Some("update") {
                return Ok(Vec::new());
            }
            Ok(rows(&json["data"], &|r| {
                Some(ExtraTrade {
                    time: num(&r["ts"])? as u64,
                    price: num(&r["price"])?,
                    coin: num(&r["size"])?,
                    is_sell: r["side"].as_str()? == "sell",
                })
            }))
        }
        ExtraVenue::GateSpot => {
            if json["event"].as_str() == Some("subscribe") && !json["error"].is_null() {
                return Err(None);
            }
            if json["event"].as_str() != Some("update") {
                return Ok(Vec::new());
            }
            let r = &json["result"];
            one((|| {
                Some(ExtraTrade {
                    time: num(&r["create_time_ms"])? as u64,
                    price: num(&r["price"])?,
                    coin: num(&r["amount"])?,
                    is_sell: r["side"].as_str()? == "sell",
                })
            })())
        }
        ExtraVenue::GatePerp => {
            if json["event"].as_str() == Some("subscribe") && !json["error"].is_null() {
                return Err(None);
            }
            if json["event"].as_str() != Some("update") {
                return Ok(Vec::new());
            }
            Ok(rows(&json["result"], &|r| {
                let size = num(&r["size"])?;
                Some(ExtraTrade {
                    time: num(&r["create_time_ms"])? as u64,
                    price: num(&r["price"])?,
                    coin: size.abs() * prep.contract,
                    is_sell: size < 0.0,
                })
            }))
        }
        ExtraVenue::CryptoCom => {
            if json["method"].as_str() == Some("subscribe")
                && json["code"].as_i64().is_some_and(|c| c != 0)
            {
                return Err(None);
            }
            // the first reply carries recent trades too: only later pushes count
            if json["id"].as_i64() != Some(-1)
                || json["result"]["channel"].as_str() != Some("trade")
            {
                return Ok(Vec::new());
            }
            Ok(rows(&json["result"]["data"], &|r| {
                Some(ExtraTrade {
                    time: r["t"].as_u64()?,
                    price: num(&r["p"])?,
                    coin: num(&r["q"])?,
                    is_sell: r["s"].as_str()? == "SELL",
                })
            }))
        }
        ExtraVenue::Deribit => {
            if !json["error"].is_null() {
                return Err(None);
            }
            if json["method"].as_str() != Some("subscription") {
                return Ok(Vec::new());
            }
            // inverse: `amount` is in USD
            Ok(rows(&json["params"]["data"], &|r| {
                let price = num(&r["price"])?;
                Some(ExtraTrade {
                    time: r["timestamp"].as_u64()?,
                    price,
                    coin: num(&r["amount"])? / price,
                    is_sell: r["direction"].as_str()? == "sell",
                })
            }))
        }
        ExtraVenue::Dydx => {
            if json["type"].as_str() == Some("error") {
                return Err(None);
            }
            // "subscribed" carries recent trades: only "channel_data" counts
            if json["type"].as_str() != Some("channel_data") {
                return Ok(Vec::new());
            }
            Ok(rows(&json["contents"]["trades"], &|r| {
                Some(ExtraTrade {
                    time: iso_ms(&r["createdAt"])?,
                    price: num(&r["price"])?,
                    coin: num(&r["size"])?,
                    is_sell: r["side"].as_str()? == "SELL",
                })
            }))
        }
        ExtraVenue::Lighter => {
            if json["type"].as_str() != Some("update/trade") {
                return Ok(Vec::new());
            }
            let mut out = rows(&json["trades"], &|r| {
                Some(ExtraTrade {
                    time: r["timestamp"].as_u64()?,
                    price: num(&r["price"])?,
                    coin: num(&r["size"])?,
                    is_sell: !r["is_maker_ask"].as_bool()?,
                })
            });
            out.extend(rows(&json["liquidation_trades"], &|r| {
                Some(ExtraTrade {
                    time: r["timestamp"].as_u64()?,
                    price: num(&r["price"])?,
                    coin: num(&r["size"])?,
                    is_sell: !r["is_maker_ask"].as_bool()?,
                })
            }));
            Ok(out)
        }
        ExtraVenue::OkxPerp => {
            if json["event"].as_str() == Some("error") {
                return Err(None);
            }
            if json["arg"]["channel"].as_str() != Some("trades") {
                return Ok(Vec::new());
            }
            // `sz` in contracts, `side` the taker's
            Ok(rows(&json["data"], &|r| {
                Some(ExtraTrade {
                    time: num(&r["ts"])? as u64,
                    price: num(&r["px"])?,
                    coin: num(&r["sz"])? * prep.contract,
                    is_sell: r["side"].as_str()? == "sell",
                })
            }))
        }
        ExtraVenue::BybitPerp => {
            if json["op"].as_str() == Some("subscribe") && json["success"] == false {
                return Err(None);
            }
            if !json["topic"]
                .as_str()
                .is_some_and(|t| t.starts_with("publicTrade."))
            {
                return Ok(Vec::new());
            }
            // `S` the taker's side, `v` in the coin
            Ok(rows(&json["data"], &|r| {
                Some(ExtraTrade {
                    time: r["T"].as_u64()?,
                    price: num(&r["p"])?,
                    coin: num(&r["v"])?,
                    is_sell: r["S"].as_str()? == "Sell",
                })
            }))
        }
        ExtraVenue::HyperliquidPerp => {
            if json["channel"].as_str() == Some("error") {
                return Err(None);
            }
            if json["channel"].as_str() != Some("trades") {
                return Ok(Vec::new());
            }
            // `side` the taker's: "A" = sold into the bids
            Ok(rows(&json["data"], &|r| {
                Some(ExtraTrade {
                    time: r["time"].as_u64()?,
                    price: num(&r["px"])?,
                    coin: num(&r["sz"])?,
                    is_sell: r["side"].as_str()? == "A",
                })
            }))
        }
        ExtraVenue::Aster | ExtraVenue::BinancePerp => {
            // a combined stream wraps each event in {"stream", "data"}
            let json = if json["data"].is_object() {
                &json["data"]
            } else {
                &json
            };
            if json["e"].as_str() != Some("aggTrade") {
                return Ok(Vec::new());
            }
            one((|| {
                Some(ExtraTrade {
                    time: json["T"].as_u64()?,
                    price: num(&json["p"])?,
                    coin: num(&json["q"])?,
                    is_sell: json["m"].as_bool()?,
                })
            })())
        }
    }
}

/// Trades of `asset` on `venue`, reconnecting after a drop.
pub fn trades(venue: ExtraVenue, asset: String) -> impl Stream<Item = ExtraEvent> {
    let (mut out, rx) = futures::channel::mpsc::channel::<ExtraEvent>(64);
    tokio::spawn(async move {
        use futures::SinkExt;
        let Some(symbol) = venue.symbol(&asset) else {
            let _ = out.send(ExtraEvent::NotListed).await;
            return;
        };
        let mut failures = 0u32;
        loop {
            let why = match session(venue, &symbol, &mut out).await {
                Ok(()) => return, // nobody listens any more
                Err(None) => {
                    let _ = out.send(ExtraEvent::NotListed).await;
                    // look again much later (a listing, or a network that came back)
                    tokio::time::sleep(Duration::from_secs(1800)).await;
                    continue;
                }
                Err(Some(why)) => why,
            };
            if out.send(ExtraEvent::Disconnected(why)).await.is_err() {
                return;
            }
            failures += 1;
            tokio::time::sleep(Duration::from_secs(5 * u64::from(failures.min(12)))).await;
        }
    });
    rx
}

const PING_EVERY: Duration = Duration::from_secs(20);
/// A market quiet for this long: the connection is taken as stale.
const QUIET_LIMIT: Duration = Duration::from_secs(600);

/// One connection. Ok = the receiver is gone; Err(None) = not listed; Err(Some) = reconnect.
async fn session(
    venue: ExtraVenue,
    symbol: &str,
    out: &mut futures::channel::mpsc::Sender<ExtraEvent>,
) -> Result<(), Option<String>> {
    use futures::SinkExt;
    let prep = venue.prepare(symbol).await?;
    let (domain, url) = venue.endpoint(symbol);
    let mut ws = WsTransport::establish(domain, &url, None)
        .await
        .map_err(|e| Some(e.to_string()))?;
    if venue == ExtraVenue::CryptoCom {
        // Crypto.com asks for a second between connecting and the first request
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    if let Some(sub) = venue.subscribe(symbol, &prep) {
        let sub = sub.to_string();
        ws.write_frame(Frame::text(Payload::Borrowed(sub.as_bytes())))
            .await
            .map_err(|e| Some(e.to_string()))?;
    }
    if out.send(ExtraEvent::Connected).await.is_err() {
        return Ok(());
    }
    // some venues (Bitget, Lighter) close a connection that sent no ping for a while, busy
    // or not: a ping after each 20 s, sent between messages (never mid-read)
    let mut last_ping = std::time::Instant::now();
    let mut last_data = std::time::Instant::now();
    let send_ping = async |ws: &mut WsTransport| -> Result<(), Option<String>> {
        if let Some(ping) = venue.ping() {
            ws.write_frame(Frame::text(Payload::Borrowed(ping.as_bytes())))
                .await
                .map_err(|e| Some(e.to_string()))?;
        }
        Ok(())
    };
    loop {
        match tokio::time::timeout(PING_EVERY, ws.next_text()).await {
            Err(_) => {
                if last_data.elapsed() >= QUIET_LIMIT {
                    return Err(Some("no data for 10 minutes".to_owned()));
                }
                send_ping(&mut ws).await?;
                last_ping = std::time::Instant::now();
            }
            Ok(Ok(Some(payload))) => {
                last_data = std::time::Instant::now();
                if let Ok(json) = serde_json::from_slice::<Value>(&payload)
                    && let Some(reply) = venue.reply(&json)
                {
                    ws.write_frame(Frame::text(Payload::Borrowed(reply.as_bytes())))
                        .await
                        .map_err(|e| Some(e.to_string()))?;
                }
                let trades = parse(venue, &payload, &prep)?;
                if !trades.is_empty() && out.send(ExtraEvent::Trades(trades)).await.is_err() {
                    return Ok(());
                }
                if last_ping.elapsed() >= PING_EVERY {
                    send_ping(&mut ws).await?;
                    last_ping = std::time::Instant::now();
                }
            }
            Ok(Ok(None)) => return Err(Some("closed by the exchange".to_owned())),
            Ok(Err(e)) => return Err(Some(e.to_string())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(venue: ExtraVenue, msg: &str) -> Vec<ExtraTrade> {
        parse(
            venue,
            msg.as_bytes(),
            &Prep {
                contract: 0.0001,
                market_id: Some(1),
            },
        )
        .unwrap()
    }

    #[test]
    fn gold_perps_of_full_connectors() {
        let t = p(
            ExtraVenue::OkxPerp,
            r#"{"arg":{"channel":"trades","instId":"XAU-USDT-SWAP"},"data":[{"instId":"XAU-USDT-SWAP","tradeId":"1","px":"4401.2","sz":"30","side":"sell","ts":"1797900000000"}]}"#,
        );
        assert!(t[0].is_sell && (t[0].coin - 0.003).abs() < 1e-12 && t[0].price == 4401.2);
        let t = p(
            ExtraVenue::BybitPerp,
            r#"{"topic":"publicTrade.XAUUSDT","type":"snapshot","ts":1,"data":[{"T":1797900000000,"s":"XAUUSDT","S":"Buy","v":"0.5","p":"4401.0"}]}"#,
        );
        assert!(!t[0].is_sell && t[0].coin == 0.5);
        let t = p(
            ExtraVenue::HyperliquidPerp,
            r#"{"channel":"trades","data":[{"coin":"xyz:GOLD","side":"A","px":"4400.9","sz":"1.25","time":1797900000000,"tid":5}]}"#,
        );
        assert!(t[0].is_sell && t[0].coin == 1.25);
        let t = p(
            ExtraVenue::BinancePerp,
            r#"{"e":"aggTrade","E":1,"s":"PAXGUSDT","a":1,"p":"4410.0","q":"2","T":1797900000000,"m":true}"#,
        );
        assert!(t[0].is_sell && t[0].coin == 2.0);
        assert_eq!(
            ExtraVenue::HyperliquidPerp.symbol("GOLD").unwrap(),
            "xyz:GOLD"
        );
        assert_eq!(ExtraVenue::BinancePerp.symbol("XAU").unwrap(), "XAUUSDT");
    }

    #[test]
    fn taker_sides_per_venue() {
        let t = p(
            ExtraVenue::Coinbase,
            r#"{"type":"match","side":"sell","size":"0.5","price":"45000","time":"2026-12-21T06:00:00.123Z"}"#,
        );
        assert!(!t[0].is_sell);
        let t = p(
            ExtraVenue::Bitfinex,
            r#"[1,"te",[9,1797841106744,-0.25,45638]]"#,
        );
        assert!(t[0].is_sell && t[0].coin == 0.25);
        assert!(p(ExtraVenue::Bitfinex, r#"[1,[[9,1,0.1,2]]]"#).is_empty());
        let t = p(
            ExtraVenue::Bitstamp,
            r#"{"event":"trade","data":{"amount":0.1,"price":45591.84,"type":0,"microtimestamp":"1797841110406000"}}"#,
        );
        assert!(!t[0].is_sell && t[0].time == 1_797_841_110_406);
        let t = p(
            ExtraVenue::GatePerp,
            r#"{"event":"update","channel":"futures.trades","result":[{"size":-657,"create_time_ms":1797841097178,"price":"45608.4"}]}"#,
        );
        assert!(t[0].is_sell && (t[0].coin - 0.0657).abs() < 1e-12);
        let t = p(
            ExtraVenue::Deribit,
            r#"{"method":"subscription","params":{"data":[{"timestamp":1,"price":50000.0,"direction":"buy","amount":1000}]}}"#,
        );
        assert!(!t[0].is_sell && (t[0].coin - 0.02).abs() < 1e-12);
        let t = p(
            ExtraVenue::Lighter,
            r#"{"type":"update/trade","trades":[{"size":"0.1","price":"45609.6","is_maker_ask":true,"timestamp":1797841186104}],"liquidation_trades":[]}"#,
        );
        assert!(!t[0].is_sell);
        let t = p(
            ExtraVenue::Aster,
            r#"{"e":"aggTrade","p":"45610.7","q":"0.065","T":1797841101900,"m":true}"#,
        );
        assert!(t[0].is_sell);
        let t = p(
            ExtraVenue::CryptoCom,
            r#"{"id":-1,"method":"subscribe","code":0,"result":{"channel":"trade","data":[{"t":1,"p":"45600.62","q":"0.0256","s":"SELL"}]}}"#,
        );
        assert!(t[0].is_sell);
        assert!(p(ExtraVenue::CryptoCom, r#"{"id":1,"method":"subscribe","code":0,"result":{"channel":"trade","data":[{"t":1,"p":"1","q":"1","s":"BUY"}]}}"#).is_empty());
    }

    #[test]
    fn gold_and_coin_symbols() {
        assert_eq!(ExtraVenue::Bitfinex.symbol("BTC").unwrap(), "tBTCUSD");
        assert_eq!(ExtraVenue::Bitfinex.symbol("GOLD").unwrap(), "tXAUT:USD");
        assert_eq!(ExtraVenue::Bitstamp.symbol("GOLD").unwrap(), "paxgusd");
        assert_eq!(ExtraVenue::GatePerp.symbol("GOLD").unwrap(), "XAU_USDT");
        assert!(ExtraVenue::Deribit.symbol("SOL").is_none());
    }
}
