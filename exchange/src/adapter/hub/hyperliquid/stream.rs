use crate::{
    Event, Kline, Price, PushFrequency, TickMultiplier, Ticker, TickerInfo, Timeframe, Trade,
    UnixMs, Volume,
    adapter::{
        MarketKind, StreamKind, StreamTicksize,
        hub::{HeartbeatPolicy, TradeBuffer, WsAdapter, WsSession, WsTransport},
    },
    depth::{DeOrder, DepthPayload, DepthUpdate, LocalDepthCache},
    serde_util::de_string_to_number,
    unit::qty::{QtyNormalization, SizeUnit, volume_size_unit},
};

use super::{HyperliquidHandle, WS_DOMAIN, raw_qty_unit_from_market_type};
use crate::adapter::hub::AdapterError;
use fastwebsockets::Frame;
use futures::Stream;
use rustc_hash::FxHashMap;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};

const SIG_FIG_LIMIT: i32 = 5;
const ALLOWED_MANTISSA: [i32; 3] = [1, 2, 5];
const HYPERLIQUID_PING_PAYLOAD: &[u8] = br#"{"method":"ping"}"#;
const HYPERLIQUID_HEARTBEAT: HeartbeatPolicy = HeartbeatPolicy::ping_after_idle_text(
    HYPERLIQUID_PING_PAYLOAD,
    Duration::from_secs(30),
    Duration::from_secs(30),
);

#[derive(Clone, Copy, Debug)]
struct DepthFeedConfig {
    pub n_sig_figs: Option<i32>,
    pub mantissa: Option<i32>,
}

impl DepthFeedConfig {
    fn new(n_sig_figs: Option<i32>, mantissa: Option<i32>) -> Self {
        Self {
            n_sig_figs,
            mantissa,
        }
    }

    fn full_precision() -> Self {
        Self {
            n_sig_figs: None,
            mantissa: None,
        }
    }
}

fn snap_multiplier_to_125(multiplier: u16) -> (i32, i32) {
    const SQRT2: f32 = std::f32::consts::SQRT_2;
    const SQRT10: f32 = 3.162_277_7;
    const SQRT50: f32 = 7.071_068;

    let m = (multiplier as f32).max(1.0);
    let mut kf = m.log10().floor();
    let rem = m / 10_f32.powf(kf);

    let (mantissa, bump) = if rem < SQRT2 {
        (1, false)
    } else if rem < SQRT10 {
        (2, false)
    } else if rem < SQRT50 {
        (5, false)
    } else {
        (1, true)
    };

    if bump {
        kf += 1.0;
    }

    (kf as i32, mantissa)
}

fn config_from_multiplier(price: f64, multiplier: u16) -> DepthFeedConfig {
    if price <= 0.0 {
        return DepthFeedConfig::full_precision();
    }
    if multiplier <= 1 {
        return DepthFeedConfig::full_precision();
    }

    let int_digits = if price >= 1.0 {
        (price.abs().log10().floor() as i32 + 1).max(1)
    } else {
        0
    };

    let (k, m125) = snap_multiplier_to_125(multiplier);
    let n = if int_digits > SIG_FIG_LIMIT {
        (int_digits - k).clamp(2, SIG_FIG_LIMIT)
    } else {
        (SIG_FIG_LIMIT - k).clamp(2, SIG_FIG_LIMIT)
    };

    let mantissa = if n == SIG_FIG_LIMIT && (m125 == 2 || m125 == 5) {
        Some(m125)
    } else {
        None
    };

    DepthFeedConfig::new(Some(n), mantissa)
}

#[derive(Debug, Deserialize)]
struct HyperliquidDepth {
    levels: [Vec<HyperliquidLevel>; 2],
    time: u64,
}

#[derive(Debug, Deserialize)]
struct HyperliquidLevel {
    #[serde(deserialize_with = "de_string_to_number")]
    px: f64,
    #[serde(deserialize_with = "de_string_to_number")]
    sz: f64,
}

#[derive(Debug, Deserialize)]
struct HyperliquidTrade {
    coin: String,
    side: String,
    #[serde(deserialize_with = "de_string_to_number")]
    px: f64,
    #[serde(deserialize_with = "de_string_to_number")]
    sz: f64,
    time: u64,
}

#[derive(Debug, Deserialize)]
struct HyperliquidKline {
    #[serde(rename = "t")]
    time: u64,
    #[serde(rename = "s")]
    symbol: String,
    #[serde(rename = "i")]
    interval: String,
    #[serde(rename = "o", deserialize_with = "de_string_to_number")]
    open: f64,
    #[serde(rename = "h", deserialize_with = "de_string_to_number")]
    high: f64,
    #[serde(rename = "l", deserialize_with = "de_string_to_number")]
    low: f64,
    #[serde(rename = "c", deserialize_with = "de_string_to_number")]
    close: f64,
    #[serde(rename = "v", deserialize_with = "de_string_to_number")]
    volume: f64,
}

enum StreamData {
    Trade(Vec<HyperliquidTrade>),
    Depth(HyperliquidDepth),
    Kline(HyperliquidKline),
}

async fn connect_websocket(
    domain: &str,
    path: &str,
    proxy_cfg: Option<&crate::proxy::Proxy>,
) -> Result<WsTransport, AdapterError> {
    let url = format!("wss://{}{}", domain, path);
    WsTransport::establish(domain, &url, proxy_cfg).await
}

fn parse_websocket_message(payload: &[u8]) -> Result<StreamData, AdapterError> {
    let json: Value =
        serde_json::from_slice(payload).map_err(|e| AdapterError::ParseError(e.to_string()))?;

    let channel = json
        .get("channel")
        .and_then(|c| c.as_str())
        .ok_or_else(|| AdapterError::ParseError("Missing channel".to_string()))?;

    match channel {
        "trades" => {
            let trades: Vec<HyperliquidTrade> = serde_json::from_value(json["data"].clone())
                .map_err(|e| AdapterError::ParseError(e.to_string()))?;
            Ok(StreamData::Trade(trades))
        }
        "l2Book" => {
            let depth: HyperliquidDepth = serde_json::from_value(json["data"].clone())
                .map_err(|e| AdapterError::ParseError(e.to_string()))?;
            Ok(StreamData::Depth(depth))
        }
        "candle" => {
            let kline: HyperliquidKline = serde_json::from_value(json["data"].clone())
                .map_err(|e| AdapterError::ParseError(e.to_string()))?;
            Ok(StreamData::Kline(kline))
        }
        _ => Err(AdapterError::ParseError(format!(
            "Unknown channel: {}",
            channel
        ))),
    }
}

struct TradeAdapter {
    symbol_to_ticker: FxHashMap<String, Ticker>,
    buffer: TradeBuffer,
    subscription_coins: Vec<String>,
    proxy_cfg: Option<crate::proxy::Proxy>,
}

impl WsAdapter for TradeAdapter {
    fn heartbeat_policy(&self) -> HeartbeatPolicy {
        HYPERLIQUID_HEARTBEAT
    }

    async fn connect(&mut self) -> Result<WsTransport, String> {
        let mut websocket = connect_websocket(WS_DOMAIN, "/ws", self.proxy_cfg.as_ref())
            .await
            .map_err(|e| format!("Failed to connect to websocket: {e}"))?;

        for symbol_str in &self.subscription_coins {
            let trades_subscribe_msg = json!({
                "method": "subscribe",
                "subscription": {
                    "type": "trades",
                    "coin": symbol_str
                }
            });

            websocket
                .write_frame(Frame::text(fastwebsockets::Payload::Borrowed(
                    trades_subscribe_msg.to_string().as_bytes(),
                )))
                .await
                .map_err(|e| format!("Failed subscribing: {e}"))?;
        }

        Ok(websocket)
    }

    async fn on_connected(&mut self) -> Vec<Event> {
        self.buffer.flush()
    }

    async fn on_text(&mut self, payload: &[u8]) -> Result<Vec<Event>, String> {
        if let Ok(StreamData::Trade(trades)) = parse_websocket_message(payload) {
            for hl_trade in trades {
                if let Some(ticker) = self.symbol_to_ticker.get(&hl_trade.coin)
                    && let Some((ticker_info, qty_norm)) = self.buffer.ticker_info(ticker)
                {
                    let ticker_info = *ticker_info;
                    let qty_norm = *qty_norm;
                    let price =
                        Price::from_f64(hl_trade.px).round_to_min_tick(ticker_info.min_ticksize);
                    self.buffer.push(
                        *ticker,
                        Trade {
                            aggregate_id: 0,
                            time: hl_trade.time.into(),
                            is_sell: hl_trade.side == "A",
                            price,
                            qty: qty_norm.normalize_qty(hl_trade.sz, hl_trade.px),
                        },
                    );
                } else {
                    log::error!(
                        "Ticker info not found for Hyperliquid coin: {}",
                        hl_trade.coin
                    );
                }
            }
        }

        Ok(Vec::new())
    }

    async fn on_disconnected(&mut self, _reason: &str) -> Vec<Event> {
        self.buffer.flush()
    }

    async fn on_tick(&mut self) -> Vec<Event> {
        self.buffer.flush()
    }
}

pub fn connect_trade_stream(
    tickers: Vec<TickerInfo>,
    market_type: MarketKind,
    proxy_cfg: Option<crate::proxy::Proxy>,
) -> impl Stream<Item = Event> {
    let stream_scope: Arc<[StreamKind]> = Arc::from(
        tickers
            .iter()
            .map(|ticker_info| StreamKind::Trades {
                ticker_info: *ticker_info,
            })
            .collect::<Vec<_>>()
            .into_boxed_slice(),
    );

    let ticker_info_map = tickers
        .iter()
        .map(|ticker_info| {
            (
                ticker_info.ticker,
                (
                    *ticker_info,
                    QtyNormalization::with_raw_qty_unit(
                        volume_size_unit() == SizeUnit::Quote,
                        *ticker_info,
                        raw_qty_unit_from_market_type(market_type),
                    ),
                ),
            )
        })
        .collect();

    let symbol_to_ticker = tickers
        .iter()
        .map(|ticker_info| {
            let (symbol_str, _) = ticker_info.ticker.to_full_symbol_and_type();
            (symbol_str, ticker_info.ticker)
        })
        .collect();

    let subscription_coins = tickers
        .iter()
        .map(|ticker_info| ticker_info.ticker.to_full_symbol_and_type().0)
        .collect();

    let adapter = TradeAdapter {
        symbol_to_ticker,
        buffer: TradeBuffer::new(ticker_info_map),
        subscription_coins,
        proxy_cfg,
    };

    WsSession::new(stream_scope).run(adapter)
}

struct DepthAdapter {
    handle: HyperliquidHandle,
    stream: StreamKind,
    ticker_info: TickerInfo,
    symbol_str: String,
    qty_norm: QtyNormalization,
    user_multiplier: u16,
    local_depth_cache: LocalDepthCache,
    pending_snapshot_emit_ms: Option<u64>,
    proxy_cfg: Option<crate::proxy::Proxy>,
}

impl WsAdapter for DepthAdapter {
    fn heartbeat_policy(&self) -> HeartbeatPolicy {
        HYPERLIQUID_HEARTBEAT
    }

    async fn connect(&mut self) -> Result<WsTransport, String> {
        self.pending_snapshot_emit_ms = None;
        let mut reference_price = self
            .local_depth_cache
            .depth
            .bids
            .last_key_value()
            .map(|(price, _)| price.to_f64());

        // L2 WebSocket updates are full snapshots. REST only supplies a reference
        // price for grouped subscriptions and can be queued behind the HTTP rate limiter.
        if self.user_multiplier > 1
            && reference_price.is_none()
            && let Ok(Ok(snapshot)) = tokio::time::timeout(
                Duration::from_millis(750),
                self.handle.fetch_depth_snapshot(self.ticker_info.ticker),
            )
            .await
            && let Some(best_bid) = snapshot.bids.first().filter(|_| !snapshot.asks.is_empty())
        {
            reference_price = Some(best_bid.price);
            self.pending_snapshot_emit_ms = Some(snapshot.time.as_u64());
            self.local_depth_cache.update_with_qty_norm(
                DepthUpdate::Snapshot(snapshot),
                self.ticker_info.min_ticksize,
                Some(self.qty_norm),
            );
        }

        let depth_cfg =
            config_from_multiplier(reference_price.unwrap_or(0.0), self.user_multiplier);

        let mut websocket = connect_websocket(WS_DOMAIN, "/ws", self.proxy_cfg.as_ref())
            .await
            .map_err(|e| format!("Failed to connect to websocket: {e}"))?;

        let mut depth_subscription = json!({
            "method": "subscribe",
            "subscription": {
                "type": "l2Book",
                "coin": self.symbol_str,
            }
        });

        if let Some(n) = depth_cfg.n_sig_figs {
            depth_subscription["subscription"]["nSigFigs"] = json!(n);
        }
        if let (Some(m), Some(5)) = (depth_cfg.mantissa, depth_cfg.n_sig_figs)
            && m != 1
            && ALLOWED_MANTISSA.contains(&m)
        {
            depth_subscription["subscription"]["mantissa"] = json!(m);
        }

        websocket
            .write_frame(Frame::text(fastwebsockets::Payload::Borrowed(
                depth_subscription.to_string().as_bytes(),
            )))
            .await
            .map_err(|e| format!("Failed subscribing: {e}"))?;

        Ok(websocket)
    }

    async fn on_connected(&mut self) -> Vec<Event> {
        if let Some(snapshot_time_ms) = self.pending_snapshot_emit_ms.take() {
            vec![Event::DepthReceived(
                self.stream,
                snapshot_time_ms.into(),
                self.local_depth_cache.depth.clone(),
            )]
        } else {
            Vec::new()
        }
    }

    async fn on_text(&mut self, payload: &[u8]) -> Result<Vec<Event>, String> {
        if let Ok(StreamData::Depth(depth)) = parse_websocket_message(payload) {
            let bids = depth.levels[0]
                .iter()
                .map(|level| DeOrder {
                    price: level.px,
                    qty: level.sz,
                })
                .collect();
            let asks = depth.levels[1]
                .iter()
                .map(|level| DeOrder {
                    price: level.px,
                    qty: level.sz,
                })
                .collect();

            let depth_payload = DepthPayload {
                last_update_id: depth.time,
                time: depth.time.into(),
                bids,
                asks,
            };
            self.local_depth_cache.update_with_qty_norm(
                DepthUpdate::Snapshot(depth_payload),
                self.ticker_info.min_ticksize,
                Some(self.qty_norm),
            );

            return Ok(vec![Event::DepthReceived(
                self.stream,
                depth.time.into(),
                self.local_depth_cache.depth.clone(),
            )]);
        }

        Ok(Vec::new())
    }

    async fn on_disconnected(&mut self, _reason: &str) -> Vec<Event> {
        Vec::new()
    }
}

pub fn connect_depth_stream(
    handle: HyperliquidHandle,
    ticker_info: TickerInfo,
    depth_aggr: StreamTicksize,
    push_freq: PushFrequency,
    proxy_cfg: Option<crate::proxy::Proxy>,
) -> impl Stream<Item = Event> {
    let tick_multiplier = match depth_aggr {
        StreamTicksize::ServerSide(multiplier) => Some(multiplier),
        StreamTicksize::Client => None,
    };
    let stream = StreamKind::Depth {
        ticker_info,
        depth_aggr,
        push_freq,
    };

    let stream_scope: Arc<[StreamKind]> = Arc::from(vec![stream].into_boxed_slice());

    let ticker = ticker_info.ticker;
    let qty_norm = QtyNormalization::with_raw_qty_unit(
        volume_size_unit() == SizeUnit::Quote,
        ticker_info,
        raw_qty_unit_from_market_type(ticker_info.market_type()),
    );
    let user_multiplier = tick_multiplier.unwrap_or(TickMultiplier(1)).0;

    let (symbol_str, _) = ticker.to_full_symbol_and_type();

    let adapter = DepthAdapter {
        handle,
        stream,
        ticker_info,
        symbol_str,
        qty_norm,
        user_multiplier,
        local_depth_cache: LocalDepthCache::default(),
        pending_snapshot_emit_ms: None,
        proxy_cfg,
    };

    WsSession::new(stream_scope).run(adapter)
}

struct KlineAdapter {
    handle: HyperliquidHandle,
    market_type: MarketKind,
    size_in_quote_ccy: bool,
    /// (coin, Hyperliquid interval) -> every chart stream fed by that candle subscription.
    stream_lookup: FxHashMap<(String, String), Vec<(TickerInfo, Timeframe)>>,
    subscriptions: Vec<(String, String)>,
    calendar_bars: FxHashMap<(String, Timeframe), CalendarBar>,
    proxy_cfg: Option<crate::proxy::Proxy>,
}

/// Hyperliquid interval a chart timeframe is streamed from: its own "1w" / "1M" candles are
/// epoch-aligned, so calendar weeks / months are built from the UTC daily candle.
fn subscription_interval(timeframe: Timeframe) -> String {
    if timeframe.is_calendar() {
        Timeframe::D1.to_string()
    } else {
        timeframe.to_string()
    }
}

/// Live calendar week / month bar built from the daily candle stream: the days of the bucket
/// that already closed (loaded once over REST) plus the day in progress.
#[derive(Default)]
struct CalendarBar {
    bucket: Option<u64>,
    closed: Option<Kline>,
    day: Option<Kline>,
    retry_after: u64,
}

impl CalendarBar {
    async fn update(
        &mut self,
        handle: &HyperliquidHandle,
        ticker_info: TickerInfo,
        timeframe: Timeframe,
        day: Kline,
    ) -> Option<Kline> {
        let day_start = day.time.as_u64();
        let bucket = timeframe.bucket_start(day_start);

        if self.bucket != Some(bucket) {
            if self.bucket.is_some_and(|current| current > bucket) {
                return None;
            }
            let now = UnixMs::now().as_u64();
            if now < self.retry_after {
                return None;
            }
            let closed = if day_start > bucket {
                let range = (UnixMs::new(bucket), UnixMs::new(day_start - 1));
                match handle
                    .fetch_klines(ticker_info, Timeframe::D1, Some(range))
                    .await
                {
                    Ok(days) => days
                        .iter()
                        .filter(|k| (bucket..day_start).contains(&k.time.as_u64()))
                        .fold(None, |acc: Option<Kline>, k| {
                            Some(acc.map_or(*k, |acc| acc.merged_with(k)))
                        }),
                    Err(e) => {
                        log::warn!("Hyperliquid {timeframe} bar: loading earlier days failed: {e}");
                        self.retry_after = now + 30_000;
                        return None;
                    }
                }
            } else {
                None
            };
            self.bucket = Some(bucket);
            self.closed = closed;
            self.day = None;
        }

        match self.day {
            Some(previous) if previous.time > day.time => return None,
            Some(previous) if previous.time < day.time => {
                self.closed = Some(self.closed.map_or(previous, |c| c.merged_with(&previous)));
            }
            _ => {}
        }
        self.day = Some(day);

        let bar = self.closed.map_or(day, |closed| closed.merged_with(&day));
        Some(Kline {
            time: UnixMs::new(bucket),
            ..bar
        })
    }
}

impl WsAdapter for KlineAdapter {
    fn heartbeat_policy(&self) -> HeartbeatPolicy {
        HYPERLIQUID_HEARTBEAT
    }

    async fn connect(&mut self) -> Result<WsTransport, String> {
        let mut websocket = connect_websocket(WS_DOMAIN, "/ws", self.proxy_cfg.as_ref())
            .await
            .map_err(|e| format!("Failed to connect to websocket: {e}"))?;

        for (symbol_str, interval) in &self.subscriptions {
            let subscribe_msg = json!({
                "method": "subscribe",
                "subscription": {
                    "type": "candle",
                    "coin": symbol_str,
                    "interval": interval
                }
            });

            websocket
                .write_frame(Frame::text(fastwebsockets::Payload::Borrowed(
                    subscribe_msg.to_string().as_bytes(),
                )))
                .await
                .map_err(|e| format!("Failed subscribing: {e}"))?;
        }

        Ok(websocket)
    }

    async fn on_connected(&mut self) -> Vec<Event> {
        Vec::new()
    }

    async fn on_text(&mut self, payload: &[u8]) -> Result<Vec<Event>, String> {
        let Ok(StreamData::Kline(hl_kline)) = parse_websocket_message(payload) else {
            return Ok(Vec::new());
        };
        let Some(targets) = self
            .stream_lookup
            .get(&(hl_kline.symbol.clone(), hl_kline.interval.clone()))
            .cloned()
        else {
            return Ok(Vec::new());
        };

        let mut events = Vec::with_capacity(targets.len());
        for (ticker_info, timeframe) in targets {
            let qty_norm = QtyNormalization::with_raw_qty_unit(
                self.size_in_quote_ccy,
                ticker_info,
                raw_qty_unit_from_market_type(self.market_type),
            );
            let volume = qty_norm.normalize_qty(hl_kline.volume, hl_kline.close);

            let kline = Kline::new(
                hl_kline.time,
                hl_kline.open,
                hl_kline.high,
                hl_kline.low,
                hl_kline.close,
                Volume::TotalOnly(volume),
                ticker_info.min_ticksize,
            );

            let kline = if timeframe.is_calendar() {
                let bar = self
                    .calendar_bars
                    .entry((hl_kline.symbol.clone(), timeframe))
                    .or_default();
                match bar
                    .update(&self.handle, ticker_info, timeframe, kline)
                    .await
                {
                    Some(kline) => kline,
                    None => continue,
                }
            } else {
                kline
            };

            let stream_kind = StreamKind::Kline {
                ticker_info,
                timeframe,
            };
            events.push(Event::KlineReceived(stream_kind, kline));
        }

        Ok(events)
    }

    async fn on_disconnected(&mut self, _reason: &str) -> Vec<Event> {
        // Days may close while disconnected: rebuild calendar bars from REST on reconnect.
        self.calendar_bars.clear();
        Vec::new()
    }
}

pub fn connect_kline_stream(
    handle: HyperliquidHandle,
    streams: Vec<(TickerInfo, Timeframe)>,
    market_type: MarketKind,
    proxy_cfg: Option<crate::proxy::Proxy>,
) -> impl Stream<Item = Event> {
    let stream_scope: Arc<[StreamKind]> = Arc::from(
        streams
            .iter()
            .map(|(ticker_info, timeframe)| StreamKind::Kline {
                ticker_info: *ticker_info,
                timeframe: *timeframe,
            })
            .collect::<Vec<_>>()
            .into_boxed_slice(),
    );

    let mut stream_lookup: FxHashMap<(String, String), Vec<(TickerInfo, Timeframe)>> =
        FxHashMap::default();
    let mut subscriptions = Vec::new();
    for (ticker_info, timeframe) in &streams {
        let key = (
            ticker_info.ticker.to_full_symbol_and_type().0,
            subscription_interval(*timeframe),
        );
        if !stream_lookup.contains_key(&key) {
            subscriptions.push(key.clone());
        }
        stream_lookup
            .entry(key)
            .or_default()
            .push((*ticker_info, *timeframe));
    }

    let adapter = KlineAdapter {
        handle,
        market_type,
        size_in_quote_ccy: volume_size_unit() == SizeUnit::Quote,
        stream_lookup,
        subscriptions,
        calendar_bars: FxHashMap::default(),
        proxy_cfg,
    };

    WsSession::new(stream_scope).run(adapter)
}
