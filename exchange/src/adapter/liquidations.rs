//! Forced liquidations from Binance USD-M futures, public and without a login: the
//! `!forceOrder@arr` stream (every symbol on one connection).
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
}
