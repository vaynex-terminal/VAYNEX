//! Order-by-order (L3) books for the VAYNEX DOM, from the two exchanges that send them publicly:
//!
//! - Bitstamp `live_orders_{pair}`: every order created, changed or deleted, with its id, the
//!   size left and `amount_traded`; the full book with order ids comes from REST
//!   (`order_book?group=2`) and the events newer than it are applied (refetched every
//!   `RESYNC_EVERY`). A deleted order's `amount` is the part cancelled (0 when it was filled):
//!   whether a big order was pulled or traded is known EXACTLY.
//! - Bitfinex raw book (`book`, `prec = R0`, 250 orders per side nearest the price): each order
//!   with its id, price 0 = removed. Bitfinex does not say why an order left: its trades on the
//!   same connection at that price within `MATCH_MS` count as filled, the rest as cancelled.
//!
//! The DOM gets the book (sizes per price, as the other venues), how many orders and the biggest
//! single one at each price, and the big orders that left since the last book.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use fastwebsockets::{Frame, Payload};
use futures::SinkExt;
use rustc_hash::FxHashMap;
use serde_json::Value;

use super::venue_books::{
    L3Level, OrderCounts, OrderExit, SPOT_EMIT_MS, SPOT_RANGE, Venue, VenueBook, quote_sizes,
    spot_depth,
};
use crate::Price;

/// An order is "big" from this many times the average order near the price.
const BIG_MULT: f64 = 10.0;
/// ... and the average is taken over the orders within this fraction of the price.
const BIG_BAND: f64 = 0.01;
/// Exits further than this fraction from the price are not reported.
const EXIT_BAND: f64 = 0.02;
/// A big order placed this soon after another left, this near it, replaced it.
const REPLACE_MS: u64 = 2_000;
const REPLACE_BAND: f64 = 0.002;
/// Bitfinex: a trade at the order's price this close in time took it.
const MATCH_MS: u64 = 1_500;
/// Bitstamp: the REST book is fetched again this often, so a missed event cannot linger.
const RESYNC_EVERY: Duration = Duration::from_secs(600);

#[derive(Debug, Clone, Copy)]
struct Order {
    price: f64,
    is_bid: bool,
    /// size resting now
    amount: f64,
    /// the largest size it showed
    shown: f64,
    /// filled so far
    traded: f64,
    since: u64,
    /// how far from the price it was placed
    start_distance: f64,
}

#[derive(Default)]
struct L3Book {
    orders: FxHashMap<u64, Order>,
    /// size of a big order (coin), from the last emitted book
    big: f64,
    /// the midpoint of the last emitted book
    last_mid: f64,
    exits: Vec<OrderExit>,
}

impl L3Book {
    fn put(&mut self, id: u64, price: f64, is_bid: bool, amount: f64, traded: f64, now: u64) {
        let start_distance = if self.last_mid > 0.0 {
            (price - self.last_mid).abs()
        } else {
            f64::INFINITY
        };
        let order = self.orders.entry(id).or_insert(Order {
            price,
            is_bid,
            amount,
            shown: amount,
            traded: 0.0,
            since: now,
            start_distance,
        });
        order.price = price;
        order.is_bid = is_bid;
        order.amount = amount;
        order.shown = order.shown.max(amount);
        order.traded = order.traded.max(traded);
    }

    /// The order left: `filled` and `cancelled` of what it showed (coin).
    fn exit(&mut self, id: u64, filled: f64, cancelled: f64, exact: bool, now: u64, mid: f64) {
        let Some(order) = self.orders.remove(&id) else {
            return;
        };
        self.report(&order, filled, cancelled, exact, now, mid);
    }

    fn report(
        &mut self,
        order: &Order,
        filled: f64,
        cancelled: f64,
        exact: bool,
        now: u64,
        mid: f64,
    ) {
        if self.big <= 0.0
            || order.shown < self.big
            || mid <= 0.0
            || (order.price - mid).abs() > mid * EXIT_BAND
        {
            return;
        }
        let quote = if quote_sizes() { order.price } else { 1.0 };
        self.exits.push(OrderExit {
            price: order.price,
            is_bid: order.is_bid,
            shown: order.shown * quote,
            filled: filled * quote,
            cancelled: cancelled * quote,
            rested_ms: now.saturating_sub(order.since),
            at: now,
            exact,
            start_distance: order.start_distance,
            distance: (order.price - mid).abs(),
            replaced: false,
        });
    }

    /// Sizes per price (coin), the order counts and the midpoint.
    fn levels(&self) -> (BTreeMap<Price, f64>, BTreeMap<Price, f64>, OrderCounts) {
        let quote = quote_sizes();
        let mut bids = BTreeMap::new();
        let mut asks = BTreeMap::new();
        let mut counts = OrderCounts::default();
        for order in self.orders.values() {
            if order.amount <= 0.0 {
                continue;
            }
            let key = Price::from_f64(order.price);
            let (sizes, levels) = if order.is_bid {
                (&mut bids, &mut counts.bids)
            } else {
                (&mut asks, &mut counts.asks)
            };
            *sizes.entry(key).or_insert(0.0) += order.amount;
            let level: &mut L3Level = levels.entry(key).or_default();
            level.orders += 1;
            let size = if quote {
                order.amount * order.price
            } else {
                order.amount
            };
            level.biggest = level.biggest.max(size);
        }
        (bids, asks, counts)
    }

    /// The book for the DOM, or None while one side is empty.
    fn emit(&mut self, base: &str, venue: Venue, now: u64) -> Option<VenueBook> {
        let (bids, asks, mut counts) = self.levels();
        let bid = bids.last_key_value()?.0.to_f64();
        let ask = asks.first_key_value()?.0.to_f64();
        let mid = (bid + ask) / 2.0;
        // a big order: BIG_MULT x the average order near the price
        // (a thin book, as gold tokens: over the whole SPOT_RANGE)
        let average = |band: f64| {
            let (sum, n) = self
                .orders
                .values()
                .filter(|o| (o.price - mid).abs() <= mid * band && o.amount > 0.0)
                .fold((0.0, 0usize), |(s, n), o| (s + o.amount, n + 1));
            (n >= 10).then(|| sum / n as f64)
        };
        if let Some(average) = average(BIG_BAND).or_else(|| average(SPOT_RANGE)) {
            self.big = BIG_MULT * average;
        }
        self.last_mid = mid;
        // a cancelled order with one about as big placed near it since: moved, not pulled
        let quote = quote_sizes();
        for exit in &mut self.exits {
            if exit.cancelled <= exit.filled {
                continue;
            }
            exit.replaced = self.orders.values().any(|o| {
                o.is_bid == exit.is_bid
                    && o.since + REPLACE_MS >= exit.at
                    && (o.price - exit.price).abs() <= mid * REPLACE_BAND
                    && o.shown * if quote { o.price } else { 1.0 } >= exit.shown * 0.8
            });
        }
        let low = Price::from_f64(mid * (1.0 - SPOT_RANGE));
        let high = Price::from_f64(mid * (1.0 + SPOT_RANGE));
        counts.bids = counts.bids.split_off(&low);
        counts.asks.retain(|p, _| *p <= high);
        Some(VenueBook {
            base: base.to_owned(),
            venue,
            depth: Arc::new(spot_depth(&bids, &asks, mid)),
            at: now,
            orders: Some(Arc::new(counts)),
            exits: std::mem::take(&mut self.exits),
        })
    }

    fn mid(&self) -> f64 {
        let best = |bid: bool| {
            self.orders
                .values()
                .filter(|o| o.is_bid == bid && o.amount > 0.0)
                .map(|o| o.price)
                .reduce(if bid { f64::max } else { f64::min })
        };
        match (best(true), best(false)) {
            (Some(b), Some(a)) => (a + b) / 2.0,
            _ => 0.0,
        }
    }
}

fn num(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str()?.parse().ok())
}

async fn send(ws: &mut super::ws::WsTransport, msg: &Value) -> Result<(), String> {
    let text = msg.to_string();
    ws.write_frame(Frame::text(Payload::Borrowed(text.as_bytes())))
        .await
        .map_err(|e| e.to_string())
}

/// One Bitstamp order event: (microtime, kind, id, price, is_bid, amount, traded).
struct BsEvent {
    micros: u64,
    kind: String,
    id: u64,
    price: f64,
    is_bid: bool,
    amount: f64,
    traded: f64,
}

fn bs_event(json: &Value) -> Option<BsEvent> {
    let kind = json["event"].as_str()?;
    if !kind.starts_with("order_") {
        return None;
    }
    let d = &json["data"];
    Some(BsEvent {
        micros: d["microtimestamp"].as_str()?.parse().ok()?,
        kind: kind.to_owned(),
        id: d["id_str"]
            .as_str()
            .and_then(|s| s.parse().ok())
            .or_else(|| d["id"].as_u64())?,
        price: num(&d["price"])?,
        is_bid: d["order_type"].as_u64()? == 0,
        amount: num(&d["amount"])?,
        traded: num(&d["amount_traded"]).unwrap_or(0.0),
    })
}

fn bs_apply(book: &mut L3Book, e: &BsEvent, now: u64, mid: f64) {
    match e.kind.as_str() {
        "order_deleted" => {
            // `amount` is what was left when it went: 0 = filled, else cancelled
            let filled = e.traded;
            let cancelled = e.amount;
            book.exit(e.id, filled, cancelled, true, now, mid);
        }
        _ => book.put(e.id, e.price, e.is_bid, e.amount, e.traded, now),
    }
}

/// The REST book with order ids: (microtime, orders).
async fn bs_snapshot(pair: String) -> Result<(u64, Vec<(u64, f64, bool, f64)>), String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| e.to_string())?;
    let v: Value = client
        .get(format!(
            "https://www.bitstamp.net/api/v2/order_book/{pair}/?group=2"
        ))
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    let micros = v["microtimestamp"]
        .as_str()
        .and_then(|s| s.parse().ok())
        .ok_or("no order book (not listed?)")?;
    let mut orders = Vec::new();
    for (key, is_bid) in [("bids", true), ("asks", false)] {
        for row in v[key].as_array().into_iter().flatten() {
            let (Some(price), Some(amount), Some(id)) = (
                num(&row[0]),
                num(&row[1]),
                row[2].as_str().and_then(|s| s.parse().ok()),
            ) else {
                continue;
            };
            orders.push((id, price, is_bid, amount));
        }
    }
    Ok((micros, orders))
}

/// Bitstamp: one connection; Ok when the receiver is gone, Err to start again.
pub(super) async fn bitstamp_session(
    pair: &str,
    base: &str,
    out: &mut futures::channel::mpsc::Sender<VenueBook>,
    logged: &mut bool,
) -> Result<(), String> {
    const HOST: &str = "ws.bitstamp.net";
    let mut ws = super::ws::WsTransport::establish(HOST, &format!("wss://{HOST}"), None)
        .await
        .map_err(|e| e.to_string())?;
    send(
        &mut ws,
        &serde_json::json!({"event": "bts:subscribe", "data": {"channel": format!("live_orders_{pair}")}}),
    )
    .await?;
    let mut book = L3Book::default();
    // events kept while a REST book is on its way, applied on top of it
    let mut pending: Option<(tokio::task::JoinHandle<_>, Vec<BsEvent>)> = None;
    let mut synced = false;
    let mut last_sync = tokio::time::Instant::now();
    let mut last_emit = 0u64;
    let mut last_ping = tokio::time::Instant::now();
    loop {
        if pending.is_none() && (!synced || last_sync.elapsed() >= RESYNC_EVERY) {
            pending = Some((tokio::spawn(bs_snapshot(pair.to_owned())), Vec::new()));
        }
        if pending.as_ref().is_some_and(|(task, _)| task.is_finished()) {
            let (task, buffered) = pending.take().expect("checked");
            let (micros, orders) = task.await.map_err(|e| e.to_string())??;
            let now = crate::clock::now_ms();
            let old = std::mem::take(&mut book.orders);
            for (id, price, is_bid, amount) in orders {
                // an order already followed keeps its history (largest size, age)
                let since = old.get(&id).map_or(now, |o| o.since);
                book.put(id, price, is_bid, amount, 0.0, since);
                if let (Some(o), Some(prev)) = (book.orders.get_mut(&id), old.get(&id)) {
                    o.shown = o.shown.max(prev.shown);
                    o.traded = prev.traded;
                }
            }
            let mid = book.mid();
            // on a resync these events were applied live already: their exits were reported
            let big = book.big;
            if synced {
                book.big = f64::INFINITY;
            }
            for e in buffered.iter().filter(|e| e.micros > micros) {
                bs_apply(&mut book, e, now, mid);
            }
            book.big = big;
            // exits seen before a resync are real (they came from the live stream)
            synced = true;
            last_sync = tokio::time::Instant::now();
        }
        let payload = match tokio::time::timeout(Duration::from_secs(5), ws.next_text()).await {
            Err(_) => {
                if last_ping.elapsed() >= Duration::from_secs(60) {
                    return Err("no data for 60 s".to_owned());
                }
                continue;
            }
            Ok(r) => r.map_err(|e| e.to_string())?.ok_or("closed by Bitstamp")?,
        };
        last_ping = tokio::time::Instant::now();
        let Ok(json) = serde_json::from_slice::<Value>(&payload) else {
            continue;
        };
        if json["event"].as_str() == Some("bts:request_reconnect") {
            return Err("Bitstamp asked to reconnect".to_owned());
        }
        let Some(event) = bs_event(&json) else {
            continue;
        };
        let now = crate::clock::now_ms();
        if let Some((_, buffered)) = pending.as_mut() {
            buffered.push(event);
            if synced {
                // keep the live book going too while the resync is on its way
                let last = buffered.last().expect("pushed");
                let mid = book.mid();
                bs_apply(&mut book, last, now, mid);
            }
            continue;
        }
        let mid = book.mid();
        bs_apply(&mut book, &event, now, mid);
        if !synced || now.saturating_sub(last_emit) < SPOT_EMIT_MS {
            continue;
        }
        last_emit = now;
        let Some(venue_book) = book.emit(base, Venue::Bitstamp, now) else {
            continue;
        };
        if !*logged {
            *logged = true;
            log::info!(
                "DOM: Bitstamp {pair} order-by-order book live, {} orders, {} bids / {} asks within {}%",
                book.orders.len(),
                venue_book.depth.bids.len(),
                venue_book.depth.asks.len(),
                SPOT_RANGE * 100.0
            );
        }
        log_exits(&venue_book);
        if out.send(venue_book).await.is_err() {
            return Ok(());
        }
    }
}

fn log_exits(book: &VenueBook) {
    for e in &book.exits {
        log::info!(
            "dom: L3 {} {} {} @{} shown {:.4}, filled {:.4}, cancelled {:.4}, rested {} s{}",
            book.venue.name(),
            if e.cancelled > e.filled {
                "cancelled"
            } else {
                "filled"
            },
            if e.is_bid { "bid" } else { "ask" },
            e.price,
            e.shown,
            e.filled,
            e.cancelled,
            e.rested_ms / 1000,
            if e.exact { "" } else { " (by trades)" }
        );
    }
}

/// A Bitfinex order that shrank or left, waiting to be matched with trades.
struct Leaving {
    id: u64,
    order: Order,
    /// size that left (coin)
    gone: f64,
    /// the whole order left
    removed: bool,
    at: u64,
}

/// Bitfinex: one connection; Ok when the receiver is gone, Err to start again.
pub(super) async fn bitfinex_session(
    symbol: &str,
    base: &str,
    out: &mut futures::channel::mpsc::Sender<VenueBook>,
    logged: &mut bool,
) -> Result<(), String> {
    const HOST: &str = "api-pub.bitfinex.com";
    let mut ws = super::ws::WsTransport::establish(HOST, &format!("wss://{HOST}/ws/2"), None)
        .await
        .map_err(|e| e.to_string())?;
    send(
        &mut ws,
        &serde_json::json!({"event": "subscribe", "channel": "book", "symbol": symbol, "prec": "R0", "len": "250"}),
    )
    .await?;
    send(
        &mut ws,
        &serde_json::json!({"event": "subscribe", "channel": "trades", "symbol": symbol}),
    )
    .await?;
    let mut book_chan: Option<i64> = None;
    let mut trade_chan: Option<i64> = None;
    let mut book = L3Book::default();
    let mut have_snapshot = false;
    // recent trades: (local ms, price, coin, market sold)
    let mut trades: VecDeque<(u64, f64, f64, bool)> = VecDeque::new();
    let mut leaving: VecDeque<Leaving> = VecDeque::new();
    let mut last_emit = 0u64;
    let mut last_data = tokio::time::Instant::now();
    loop {
        let payload = match tokio::time::timeout(Duration::from_secs(15), ws.next_text()).await {
            Err(_) => {
                if last_data.elapsed() >= Duration::from_secs(60) {
                    return Err("no data for 60 s".to_owned());
                }
                send(&mut ws, &serde_json::json!({"event": "ping", "cid": 1})).await?;
                continue;
            }
            Ok(r) => r.map_err(|e| e.to_string())?.ok_or("closed by Bitfinex")?,
        };
        last_data = tokio::time::Instant::now();
        let Ok(json) = serde_json::from_slice::<Value>(&payload) else {
            continue;
        };
        let now = crate::clock::now_ms();
        if let Some(event) = json["event"].as_str() {
            match event {
                "subscribed" => {
                    let chan = json["chanId"].as_i64();
                    match json["channel"].as_str() {
                        Some("book") => book_chan = chan,
                        Some("trades") => trade_chan = chan,
                        _ => {}
                    }
                }
                "error" => {
                    return Err(format!(
                        "Bitfinex: {}",
                        json["msg"].as_str().unwrap_or("error")
                    ));
                }
                // a platform restart: the book must be fetched again
                "info" if json["code"].as_i64() == Some(20051) => {
                    return Err("Bitfinex restarting".to_owned());
                }
                _ => {}
            }
            continue;
        }
        let chan = json[0].as_i64();
        if chan.is_some() && chan == trade_chan {
            // [chan, "te", [id, mts, amount, price]] (the "tu" repeat and the snapshot skipped)
            if json[1].as_str() == Some("te") {
                let t = &json[2];
                if let (Some(amount), Some(price)) = (num(&t[2]), num(&t[3])) {
                    trades.push_back((now, price, amount.abs(), amount < 0.0));
                }
            }
        } else if chan.is_some() && chan == book_chan {
            let data = &json[1];
            if data.as_str() == Some("hb") {
                continue;
            }
            let rows: Vec<&Value> = match data.as_array() {
                Some(a) if a.first().is_some_and(Value::is_array) => {
                    // the snapshot
                    book.orders.clear();
                    have_snapshot = true;
                    a.iter().collect()
                }
                Some(_) => vec![data],
                None => continue,
            };
            for row in rows {
                let (Some(id), Some(price), Some(amount)) =
                    (row[0].as_u64(), num(&row[1]), num(&row[2]))
                else {
                    continue;
                };
                let prev = book.orders.get(&id).copied();
                if price == 0.0 {
                    if let Some(order) = book.orders.remove(&id) {
                        leaving.push_back(Leaving {
                            id,
                            order,
                            gone: order.amount,
                            removed: true,
                            at: now,
                        });
                    }
                    continue;
                }
                let is_bid = amount > 0.0;
                book.put(id, price, is_bid, amount.abs(), 0.0, now);
                if let Some(prev) = prev
                    && prev.amount > amount.abs()
                    && (prev.price - price).abs() < 1e-9
                {
                    leaving.push_back(Leaving {
                        id,
                        order: prev,
                        gone: prev.amount - amount.abs(),
                        removed: false,
                        at: now,
                    });
                }
            }
        }
        // orders that left at least MATCH_MS ago: traded at their price = filled
        while trades.front().is_some_and(|t| t.0 + 3 * MATCH_MS < now) {
            trades.pop_front();
        }
        let mid = book.mid();
        while leaving.front().is_some_and(|l| l.at + MATCH_MS <= now) {
            let l = leaving.pop_front().expect("checked");
            let mut filled = 0.0;
            for t in trades.iter_mut() {
                // a bid is taken by a market sell at its price, an ask by a market buy
                if (t.1 - l.order.price).abs() < 1e-9
                    && t.3 == l.order.is_bid
                    && t.0.abs_diff(l.at) <= MATCH_MS
                    && t.2 > 0.0
                {
                    let take = t.2.min(l.gone - filled);
                    t.2 -= take;
                    filled += take;
                    if filled >= l.gone - 1e-12 {
                        break;
                    }
                }
            }
            if !l.removed
                && let Some(order) = book.orders.get_mut(&l.id)
            {
                order.traded += filled;
            }
            if l.removed {
                // an order leaving the 250 nearest is not a cancel: only report it inside them
                let inside = book.orders.values().any(|o| {
                    o.is_bid == l.order.is_bid && beyond(o.price, l.order.price, l.order.is_bid)
                });
                if inside {
                    let filled_total = l.order.traded + filled;
                    let cancelled = (l.gone - filled).max(0.0);
                    book.report(&l.order, filled_total, cancelled, false, now, mid);
                }
            }
        }
        if !have_snapshot || now.saturating_sub(last_emit) < SPOT_EMIT_MS {
            continue;
        }
        last_emit = now;
        let Some(venue_book) = book.emit(base, Venue::Bitfinex, now) else {
            continue;
        };
        if !*logged {
            *logged = true;
            log::info!(
                "DOM: Bitfinex {symbol} order-by-order book live, {} orders (the 250 nearest per side)",
                book.orders.len()
            );
        }
        log_exits(&venue_book);
        if out.send(venue_book).await.is_err() {
            return Ok(());
        }
    }
}

/// `other` is further from the price than `price` on that side.
fn beyond(other: f64, price: f64, is_bid: bool) -> bool {
    if is_bid { other < price } else { other > price }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitstamp_delete_tells_cancel_from_fill() {
        let mut book = L3Book::default();
        for i in 0..20 {
            book.put(i, 100.0 - i as f64 * 0.01, true, 1.0, 0.0, 0);
            book.put(100 + i, 100.1 + i as f64 * 0.01, false, 1.0, 0.0, 0);
        }
        book.put(7, 99.9, true, 20.0, 0.0, 0);
        book.put(8, 99.8, true, 20.0, 0.0, 0);
        let _ = book.emit("BTC", Venue::Bitstamp, 1);
        assert!(book.big > 0.0 && book.big < 20.0);
        let parse = |s: &str| bs_event(&serde_json::from_str(s).unwrap()).unwrap();
        let mid = book.mid();
        // cancelled: 20 left when deleted
        let e = parse(
            r#"{"event":"order_deleted","data":{"id":7,"id_str":"7","order_type":0,"amount":20.0,"amount_traded":"0","price":99.9,"microtimestamp":"5"}}"#,
        );
        bs_apply(&mut book, &e, 10_000, mid);
        // filled: nothing left, 20 traded
        let e = parse(
            r#"{"event":"order_deleted","data":{"id":8,"id_str":"8","order_type":0,"amount":0,"amount_traded":"20.0","price":99.8,"microtimestamp":"6"}}"#,
        );
        bs_apply(&mut book, &e, 10_000, mid);
        let out = book.emit("BTC", Venue::Bitstamp, 10_001).unwrap();
        assert_eq!(out.exits.len(), 2);
        // sizes in the coin or in dollars, as the chart shows sizes
        let unit = |e: &OrderExit| if quote_sizes() { e.price } else { 1.0 };
        let (c, f) = (&out.exits[0], &out.exits[1]);
        assert!((c.cancelled / unit(c) - 20.0).abs() < 1e-9 && c.filled == 0.0 && c.exact);
        assert!((f.filled / unit(f) - 20.0).abs() < 1e-9 && f.cancelled == 0.0);
        let counts = out.orders.unwrap();
        let level = counts.bids.get(&Price::from_f64(100.0)).unwrap();
        assert_eq!(level.orders, 1);
    }

    #[tokio::test]
    #[ignore = "live: connects to Bitstamp and Bitfinex"]
    async fn live_l3_books() {
        use futures::StreamExt;
        for venue in [Venue::Bitstamp, Venue::Bitfinex] {
            let mut stream = Box::pin(super::super::venue_books::spot_stream("BTC".into(), venue));
            let start = std::time::Instant::now();
            let (mut books, mut exits, mut last) = (0, Vec::new(), None);
            while start.elapsed() < Duration::from_secs(90) {
                let Ok(Some(book)) =
                    tokio::time::timeout(Duration::from_secs(30), stream.next()).await
                else {
                    break;
                };
                books += 1;
                exits.extend(book.exits.iter().copied());
                last = Some(book);
            }
            let book = last.expect("no book");
            let counts = book.orders.as_ref().unwrap();
            let best = counts.bids.last_key_value().unwrap();
            println!(
                "{venue:?}: {books} books, {} bid / {} ask levels, best bid {} has {} orders (biggest {:.4}), {} big exits",
                book.depth.bids.len(),
                book.depth.asks.len(),
                best.0.to_f64(),
                best.1.orders,
                best.1.biggest,
                exits.len()
            );
            for e in exits.iter().take(8) {
                println!("   {e:?}");
            }
            assert!(books > 10);
        }
    }
}
