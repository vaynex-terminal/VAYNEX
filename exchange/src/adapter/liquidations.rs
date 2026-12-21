//! Forced liquidations from Binance USD-M futures, public and without a login: the
//! `!forceOrder@arr` stream (every symbol on one connection). Bybit and OKX USDT perpetuals
//! too (`stream_other`).
//!
//! Binance pushes at most the latest liquidation per symbol each second, so busy seconds are
//! undercounted: the totals are a floor, not the exact liquidated volume. There is no free
//! history (the REST endpoint needs an API key), so the record starts when the stream does.

use super::ws::WsTransport;

const DOMAIN: &str = "fstream.binance.com";
const URL: &str = "wss://fstream.binance.com/ws/!forceOrder@arr";

/// One forced order.
#[derive(Debug, Clone, PartialEq)]
pub struct Liquidation {
    /// Exchange symbol, e.g. "BTCUSDT".
    pub symbol: String,
    /// Fill time (Unix ms).
    pub time: u64,
    /// True when a long position was liquidated (the exchange sold it).
    pub long: bool,
    /// Average fill price.
    pub price: f64,
    /// Filled quantity in the base asset.
    pub qty: f64,
}

/// Parses one `forceOrder` event.
pub fn parse(text: &[u8]) -> Option<Liquidation> {
    let value: serde_json::Value = serde_json::from_slice(text).ok()?;
    let order = value.get("o")?;
    let number = |key: &str| order.get(key)?.as_str()?.parse::<f64>().ok();
    let price = number("ap").filter(|p| *p > 0.0).or_else(|| number("p"))?;
    let qty = number("z").filter(|q| *q > 0.0).or_else(|| number("q"))?;
    Some(Liquidation {
        symbol: order.get("s")?.as_str()?.to_owned(),
        time: order.get("T")?.as_u64()?,
        long: order.get("S")?.as_str()? == "SELL",
        price,
        qty,
    })
}

/// Streams liquidations to `on_event` until the connection drops (then returns the reason;
/// the caller reconnects).
pub async fn stream(mut on_event: impl FnMut(Liquidation)) -> String {
    let mut transport = match WsTransport::establish(DOMAIN, URL, None).await {
        Ok(transport) => transport,
        Err(error) => return error.to_string(),
    };
    loop {
        match transport.next_text().await {
            Ok(Some(text)) => {
                if let Some(event) = parse(&text) {
                    on_event(event);
                }
            }
            Ok(None) => return "closed by the server".to_owned(),
            Err(error) => return error.to_string(),
        }
    }
}

/// Other exchanges with a public liquidation feed (USDT perpetuals). Like Binance they send
/// at most one liquidation per market and second, so their totals are floors too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OtherVenue {
    /// `allLiquidation.{symbol}` on the v5 linear websocket, one topic per market.
    Bybit,
    /// `liquidation-orders` for every SWAP on one subscription; sizes in contracts.
    Okx,
}

impl OtherVenue {
    pub const ALL: [OtherVenue; 2] = [OtherVenue::Bybit, OtherVenue::Okx];

    /// Prefix of its symbols in the record ("bybit:BTCUSDT").
    pub fn key(self) -> &'static str {
        match self {
            OtherVenue::Bybit => "bybit",
            OtherVenue::Okx => "okx",
        }
    }
}

/// A Binance-style symbol ("BTCUSDT") for an OKX USDT swap ("BTC-USDT-SWAP").
fn okx_symbol(inst_id: &str) -> Option<String> {
    let base = inst_id.strip_suffix("-USDT-SWAP")?;
    Some(format!("{base}USDT"))
}

fn contains(text: &[u8], needle: &[u8]) -> bool {
    text.windows(needle.len()).any(|w| w == needle)
}

/// Bybit `allLiquidation` push: "Buy" means a long position was liquidated.
pub fn parse_bybit(text: &[u8]) -> Vec<Liquidation> {
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(text) else {
        return Vec::new();
    };
    if !value["topic"]
        .as_str()
        .is_some_and(|t| t.starts_with("allLiquidation."))
    {
        return Vec::new();
    }
    let number = |v: &serde_json::Value| v.as_str()?.parse::<f64>().ok();
    value["data"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(|r| {
                    Some(Liquidation {
                        symbol: r["s"].as_str()?.to_owned(),
                        time: r["T"].as_u64()?,
                        long: r["S"].as_str()? == "Buy",
                        price: number(&r["p"])?,
                        qty: number(&r["v"])?,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// OKX `liquidation-orders` push; `contract` gives a swap's contract size in the coin.
pub fn parse_okx(text: &[u8], contract: impl Fn(&str) -> Option<f64>) -> Vec<Liquidation> {
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(text) else {
        return Vec::new();
    };
    let number = |v: &serde_json::Value| v.as_str()?.parse::<f64>().ok();
    let mut out = Vec::new();
    for item in value["data"].as_array().into_iter().flatten() {
        let Some(inst_id) = item["instId"].as_str() else {
            continue;
        };
        let (Some(symbol), Some(ct_val)) = (okx_symbol(inst_id), contract(inst_id)) else {
            continue;
        };
        for d in item["details"].as_array().into_iter().flatten() {
            let (Some(price), Some(sz), Some(time)) = (
                number(&d["bkPx"]),
                number(&d["sz"]),
                d["ts"].as_str().and_then(|t| t.parse::<u64>().ok()),
            ) else {
                continue;
            };
            out.push(Liquidation {
                symbol: symbol.clone(),
                time,
                // the forced order sells a long, buys back a short
                long: d["side"].as_str() == Some("sell"),
                price,
                qty: sz * ct_val,
            });
        }
    }
    out
}

/// Bybit's USDT perpetuals that trade now.
async fn bybit_symbols(client: &reqwest::Client) -> Result<Vec<String>, String> {
    let url = "https://api.bybit.com/v5/market/instruments-info?category=linear&limit=1000";
    let value: serde_json::Value = client
        .get(url)
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    let symbols: Vec<String> = value["result"]["list"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|i| {
            i["quoteCoin"].as_str() == Some("USDT")
                && i["contractType"].as_str() == Some("LinearPerpetual")
                && i["status"].as_str() == Some("Trading")
        })
        .filter_map(|i| i["symbol"].as_str().map(str::to_owned))
        .collect();
    if symbols.is_empty() {
        return Err("no Bybit markets".to_owned());
    }
    Ok(symbols)
}

/// OKX's USDT swaps and their contract sizes.
async fn okx_contracts(
    client: &reqwest::Client,
) -> Result<std::collections::HashMap<String, f64>, String> {
    let url = format!(
        "{}/api/v5/public/instruments?instType=SWAP",
        super::okx_origin()
    );
    let value: serde_json::Value = client
        .get(url)
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    let map: std::collections::HashMap<String, f64> = value["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|i| {
            let id = i["instId"].as_str()?;
            okx_symbol(id)?;
            let ct = i["ctVal"].as_str()?.parse::<f64>().ok()?;
            Some((id.to_owned(), ct))
        })
        .collect();
    if map.is_empty() {
        return Err("no OKX swaps".to_owned());
    }
    Ok(map)
}

/// Streams `venue`'s liquidations to `on_event` until the connection drops (then returns the
/// reason; the caller reconnects). `on_up` is called when the subscription is confirmed.
pub async fn stream_other(
    venue: OtherVenue,
    mut on_up: impl FnMut(),
    mut on_event: impl FnMut(Liquidation),
) -> String {
    use fastwebsockets::{Frame, Payload};
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .unwrap_or_default();
    let (domain, url) = match venue {
        OtherVenue::Bybit => (
            "stream.bybit.com",
            "wss://stream.bybit.com/v5/public/linear",
        ),
        OtherVenue::Okx => ("ws.okx.com", "wss://ws.okx.com/ws/v5/public"),
    };
    let mut subscribes = Vec::new();
    let mut contracts = std::collections::HashMap::new();
    match venue {
        OtherVenue::Bybit => match bybit_symbols(&client).await {
            // a few topics per request, as Bybit asks
            Ok(symbols) => {
                for chunk in symbols.chunks(10) {
                    let args: Vec<String> = chunk
                        .iter()
                        .map(|s| format!("allLiquidation.{s}"))
                        .collect();
                    subscribes
                        .push(serde_json::json!({"op": "subscribe", "args": args}).to_string());
                }
            }
            Err(e) => return e,
        },
        OtherVenue::Okx => match okx_contracts(&client).await {
            Ok(map) => {
                contracts = map;
                subscribes.push(
                    serde_json::json!({"op": "subscribe", "args": [
                        {"channel": "liquidation-orders", "instType": "SWAP"}
                    ]})
                    .to_string(),
                );
            }
            Err(e) => return e,
        },
    }
    let mut transport = match WsTransport::establish(domain, url, None).await {
        Ok(transport) => transport,
        Err(error) => return error.to_string(),
    };
    for sub in &subscribes {
        if let Err(e) = transport
            .write_frame(Frame::text(Payload::Borrowed(sub.as_bytes())))
            .await
        {
            return e.to_string();
        }
    }
    let ping: &[u8] = match venue {
        OtherVenue::Bybit => br#"{"op":"ping"}"#,
        OtherVenue::Okx => b"ping",
    };
    let mut up = false;
    loop {
        match tokio::time::timeout(std::time::Duration::from_secs(20), transport.next_text()).await
        {
            // quiet: both ask for a ping to keep the connection
            Err(_) => {
                if let Err(e) = transport
                    .write_frame(Frame::text(Payload::Borrowed(ping)))
                    .await
                {
                    return e.to_string();
                }
            }
            Ok(Ok(Some(text))) => {
                if !up {
                    let ok = match venue {
                        OtherVenue::Bybit => contains(&text, br#""success":true"#),
                        OtherVenue::Okx => contains(&text, br#""event":"subscribe""#),
                    };
                    if ok {
                        up = true;
                        on_up();
                    }
                }
                let events = match venue {
                    OtherVenue::Bybit => parse_bybit(&text),
                    OtherVenue::Okx => parse_okx(&text, |id| contracts.get(id).copied()),
                };
                events.into_iter().for_each(&mut on_event);
            }
            Ok(Ok(None)) => return "closed by the server".to_owned(),
            Ok(Err(error)) => return error.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_force_order() {
        let text = br#"{"e":"forceOrder","E":1568014460893,"o":{"s":"BTCUSDT","S":"SELL","o":"LIMIT","f":"IOC","q":"0.014","p":"9910","ap":"9910","X":"FILLED","l":"0.014","z":"0.014","T":1568014460893}}"#;
        let event = parse(text).unwrap();
        assert_eq!(event.symbol, "BTCUSDT");
        assert!(event.long);
        assert_eq!(event.time, 1568014460893);
        assert!((event.price * event.qty - 138.74).abs() < 1e-6);
    }

    /// Network: both feeds subscribe and deliver within a minute.
    /// `cargo test --release -p flowsurface-exchange live_other_feeds -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_other_feeds() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        for venue in OtherVenue::ALL {
            let mut up = false;
            let mut events = Vec::new();
            runtime.block_on(async {
                let _ = tokio::time::timeout(
                    std::time::Duration::from_secs(60),
                    stream_other(venue, || up = true, |e| events.push(e)),
                )
                .await;
            });
            let value: f64 = events.iter().map(|e| e.price * e.qty).sum();
            println!(
                "{venue:?}: up {up}, {} liquidations, ${value:.0}",
                events.len()
            );
            for e in events.iter().take(3) {
                println!("  {e:?}");
            }
            assert!(up);
        }
    }

    #[test]
    fn parses_bybit_and_okx() {
        let bybit = br#"{"topic":"allLiquidation.BTCUSDT","type":"snapshot","ts":1,"data":[{"T":1739502302929,"s":"BTCUSDT","S":"Buy","v":"0.5","p":"45000"}]}"#;
        let e = &parse_bybit(bybit)[0];
        assert!(e.long);
        assert!((e.price * e.qty - 22_500.0).abs() < 1e-6);
        let okx = br#"{"arg":{"channel":"liquidation-orders","instType":"SWAP"},"data":[{"details":[{"bkLoss":"0","bkPx":"45000","ccy":"","posSide":"short","side":"buy","sz":"20","ts":"1797837640953"}],"instFamily":"BTC-USDT","instId":"BTC-USDT-SWAP","instType":"SWAP","uly":"BTC-USDT"}]}"#;
        let e = &parse_okx(okx, |_| Some(0.01))[0];
        assert_eq!(e.symbol, "BTCUSDT");
        assert!(!e.long);
        assert!((e.price * e.qty - 9_000.0).abs() < 1e-6);
        // coin-margined swaps are left out
        assert!(okx_symbol("BTC-USD-SWAP").is_none());
    }
}
