//! Trades of spot exchanges VAYNEX has no full connector for (Coinbase, Kraken), for the
//! Market Delta indicator only: price, size in the base coin, and the side of the market order.
//!
//! - Coinbase Exchange `matches` channel (public): `side` is the resting order's side, so a
//!   "sell" maker means a market buy.
//! - Kraken websocket v2 `trade` channel (public): `side` is the market order's side. The
//!   snapshot of past trades sent on subscribe is skipped (it was before we listened).

use super::ws::WsTransport;
use fastwebsockets::Frame;
use futures::Stream;
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SpotVenue {
    Coinbase,
    Kraken,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpotTrade {
    pub time: u64,
    pub price: f64,
    /// Size in the base coin.
    pub qty: f64,
    /// The market order sold.
    pub is_sell: bool,
}

#[derive(Debug, Clone)]
pub enum SpotEvent {
    Connected,
    Disconnected(String),
    Trades(Vec<SpotTrade>),
}

impl SpotVenue {
    /// The market of `base` against the dollar ("BTC-USD" / "BTC/USD").
    pub fn symbol(self, base: &str) -> String {
        match self {
            SpotVenue::Coinbase => format!("{base}-USD"),
            SpotVenue::Kraken => format!("{base}/USD"),
        }
    }

    fn endpoint(self) -> (&'static str, &'static str) {
        match self {
            SpotVenue::Coinbase => (
                "ws-feed.exchange.coinbase.com",
                "wss://ws-feed.exchange.coinbase.com",
            ),
            SpotVenue::Kraken => ("ws.kraken.com", "wss://ws.kraken.com/v2"),
        }
    }

    fn subscribe(self, symbol: &str) -> String {
        match self {
            SpotVenue::Coinbase => serde_json::json!({
                "type": "subscribe",
                "product_ids": [symbol],
                "channels": ["matches"],
            }),
            SpotVenue::Kraken => serde_json::json!({
                "method": "subscribe",
                "params": { "channel": "trade", "symbol": [symbol], "snapshot": false },
            }),
        }
        .to_string()
    }
}

fn num(v: &Value) -> Option<f64> {
    v.as_str()
        .and_then(|s| s.parse().ok())
        .or_else(|| v.as_f64())
}

fn time_ms(v: &Value) -> Option<u64> {
    let t = chrono::DateTime::parse_from_rfc3339(v.as_str()?).ok()?;
    u64::try_from(t.timestamp_millis()).ok()
}

/// The trades in one message; Err with the exchange's error text.
fn parse(venue: SpotVenue, payload: &[u8]) -> Result<Vec<SpotTrade>, String> {
    let Ok(json) = serde_json::from_slice::<Value>(payload) else {
        return Ok(Vec::new());
    };
    match venue {
        SpotVenue::Coinbase => match json["type"].as_str() {
            Some("match") => Ok((|| {
                Some(vec![SpotTrade {
                    time: time_ms(&json["time"])?,
                    price: num(&json["price"])?,
                    qty: num(&json["size"])?,
                    is_sell: json["side"].as_str()? == "buy",
                }])
            })()
            .unwrap_or_default()),
            Some("error") => Err(json["message"].as_str().unwrap_or("error").to_owned()),
            _ => Ok(Vec::new()),
        },
        SpotVenue::Kraken => {
            if json["method"].as_str() == Some("subscribe") && json["success"] == false {
                return Err(json["error"]
                    .as_str()
                    .unwrap_or("subscribe failed")
                    .to_owned());
            }
            if json["channel"].as_str() != Some("trade") || json["type"].as_str() != Some("update")
            {
                return Ok(Vec::new());
            }
            Ok(json["data"]
                .as_array()
                .map(|rows| {
                    rows.iter()
                        .filter_map(|r| {
                            Some(SpotTrade {
                                time: time_ms(&r["timestamp"])?,
                                price: num(&r["price"])?,
                                qty: num(&r["qty"])?,
                                is_sell: r["side"].as_str()? == "sell",
                            })
                        })
                        .collect()
                })
                .unwrap_or_default())
        }
    }
}

/// Trades of `symbol` on `venue`, reconnecting after a drop.
pub fn trades(venue: SpotVenue, symbol: String) -> impl Stream<Item = SpotEvent> {
    let (mut out, rx) = futures::channel::mpsc::channel::<SpotEvent>(64);
    tokio::spawn(async move {
        use futures::SinkExt;
        let (domain, url) = venue.endpoint();
        loop {
            match WsTransport::establish(domain, url, None).await {
                Ok(mut ws) => {
                    let sub = venue.subscribe(&symbol);
                    if let Err(e) = ws
                        .write_frame(Frame::text(fastwebsockets::Payload::Borrowed(
                            sub.as_bytes(),
                        )))
                        .await
                    {
                        let _ = out.send(SpotEvent::Disconnected(e.to_string())).await;
                    } else {
                        let _ = out.send(SpotEvent::Connected).await;
                        let why = loop {
                            match tokio::time::timeout(
                                std::time::Duration::from_secs(60),
                                ws.next_text(),
                            )
                            .await
                            {
                                Ok(Ok(Some(payload))) => match parse(venue, &payload) {
                                    Ok(t) if t.is_empty() => {}
                                    Ok(t) => {
                                        if out.send(SpotEvent::Trades(t)).await.is_err() {
                                            return;
                                        }
                                    }
                                    Err(e) => break e,
                                },
                                Ok(Ok(None)) => break "closed by the exchange".to_owned(),
                                Ok(Err(e)) => break e.to_string(),
                                Err(_) => break "no data for 60 s".to_owned(),
                            }
                        };
                        if out.send(SpotEvent::Disconnected(why)).await.is_err() {
                            return;
                        }
                    }
                }
                Err(e) => {
                    if out
                        .send(SpotEvent::Disconnected(e.to_string()))
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
            }
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        }
    });
    rx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coinbase_maker_side_becomes_taker_side() {
        let msg = br#"{"type":"match","trade_id":1,"side":"sell","size":"0.5","price":"45000.10","product_id":"BTC-USD","time":"2026-12-21T06:00:00.123456Z"}"#;
        let t = parse(SpotVenue::Coinbase, msg).unwrap();
        assert_eq!(t.len(), 1);
        assert!(!t[0].is_sell, "a resting sell was hit: a market buy");
        assert_eq!(t[0].qty, 0.5);
        assert_eq!(t[0].time, 1_797_832_800_123);
    }

    #[test]
    fn kraken_updates_only() {
        let upd = br#"{"channel":"trade","type":"update","data":[{"symbol":"BTC/USD","side":"sell","price":45000.0,"qty":0.25,"ord_type":"market","trade_id":9,"timestamp":"2026-12-21T06:00:00.500000Z"}]}"#;
        let t = parse(SpotVenue::Kraken, upd).unwrap();
        assert_eq!(t.len(), 1);
        assert!(t[0].is_sell);
        let snap = br#"{"channel":"trade","type":"snapshot","data":[{"symbol":"BTC/USD","side":"buy","price":1,"qty":1,"timestamp":"2026-12-21T06:00:00Z"}]}"#;
        assert!(parse(SpotVenue::Kraken, snap).unwrap().is_empty());
    }
}
