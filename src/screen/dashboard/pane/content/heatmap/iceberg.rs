//! Icebergs told from the outside: more is traded at a price than its order ever showed, while the
//! order stays. Exchanges here send level totals, not single orders, so this is an estimate: many
//! small traders refilling a price look the same.
//!
//! Of all that trades at a level, what the book shows leaving it is what was visible. The rest was
//! filled from orders not shown (or placed and hit between two book updates).

use exchange::depth::Depth;
use exchange::unit::{Price, Qty};
use exchange::{Trade, UnixMs};
use rustc_hash::FxHashMap;
use std::collections::{BTreeMap, VecDeque};

/// Trades and books come over two streams: a book is worked through once it is this old.
const SETTLE_MS: u64 = 500;
/// Levels per side watched.
const LEVELS: usize = 25;
/// Without a trade for this long the visit to a level is over.
const QUIET_MS: u64 = 30_000;
/// Book updates in which hidden size was filled, at least.
const MIN_REFILLS: u32 = 3;
/// Hidden against what the level showed on average.
const HIDDEN_PER_SHOWN: f64 = 1.5;
/// ... and against all that traded there.
const HIDDEN_SHARE: f64 = 0.5;
/// A signal's level traded more than this share of the levels before it.
const BIG_SHARE: f64 = 0.9;
const MIN_VISITS: usize = 30;
const KEPT_VISITS: usize = 400;
const KEPT_MARKS: usize = 400;

#[derive(Debug, Clone, Copy)]
pub struct Mark {
    /// On the map's rows.
    pub price: Price,
    pub is_bid: bool,
    pub from: UnixMs,
    pub until: UnixMs,
    /// Estimated size filled that was not shown, as the chart counts volume.
    pub hidden: f64,
}

struct Snapshot {
    time: UnixMs,
    bids: BTreeMap<i64, Qty>,
    asks: BTreeMap<i64, Qty>,
}

struct Hit {
    time: UnixMs,
    level: i64,
    /// Sold into the bid.
    is_bid: bool,
    qty: f64,
    row: Price,
}

struct Visit {
    from: UnixMs,
    last: UnixMs,
    traded: f64,
    /// Sum of what the shown size fell.
    fell: f64,
    shown: f64,
    seen: u32,
    refills: u32,
    hidden: f64,
    row: Price,
    marked: bool,
}

#[derive(Default)]
pub struct Icebergs {
    /// Converted prices move with the CFD's level: (shift, ratio) of the last book.
    level: (i64, f64),
    books: VecDeque<Snapshot>,
    hits: VecDeque<Hit>,
    visits: FxHashMap<(i64, bool), Visit>,
    /// Traded size of the last visits that ended.
    ended: VecDeque<f64>,
    marks: VecDeque<Mark>,
}

impl Icebergs {
    pub fn marks(&self) -> &VecDeque<Mark> {
        &self.marks
    }

    /// The source market's price, which a level keeps while the CFD's offset moves.
    fn source(&self, price: Price) -> i64 {
        let (shift, ratio) = self.level;
        if ratio > 0.0 {
            // QQQ in cents
            (price.to_f64() / ratio * 100.0).round() as i64
        } else {
            price.units.saturating_sub(shift)
        }
    }

    /// The market's own trades as they came, and the same on the map's rows.
    pub fn on_trades(&mut self, trades: &[Trade], on_rows: &[Trade]) {
        if self.books.is_empty() {
            return;
        }
        for (trade, row) in trades.iter().zip(on_rows) {
            self.hits.push_back(Hit {
                time: trade.time,
                level: self.source(trade.price),
                is_bid: trade.is_sell,
                qty: trade.qty.to_f64(),
                row: row.price,
            });
        }
    }

    /// The market's own book as it came. Whether a mark is new.
    pub fn on_book(&mut self, depth: &Depth, time: UnixMs) -> bool {
        self.level = (depth.shift, depth.ratio);
        if self
            .books
            .back()
            .is_some_and(|last| time.saturating_diff(last.time) > 5_000)
        {
            // a gap in the stream: nothing is known of the levels meanwhile
            self.books.clear();
            self.hits.clear();
            self.visits.clear();
        }
        let side = |levels: &mut dyn Iterator<Item = (&Price, &Qty)>| {
            let mut rows = BTreeMap::<i64, Qty>::new();
            for (price, qty) in levels.take(LEVELS) {
                *rows.entry(self.source(*price)).or_default() += *qty;
            }
            rows
        };
        let snapshot = Snapshot {
            time,
            bids: side(&mut depth.bids.iter().rev()),
            asks: side(&mut depth.asks.iter()),
        };
        self.books.push_back(snapshot);
        let mut changed = false;
        while self.books.len() > 1 && time.saturating_diff(self.books[1].time) >= SETTLE_MS {
            if let Some(before) = self.books.pop_front() {
                changed |= self.settle(&before);
            }
        }
        changed
    }

    /// What happened between `before` and the oldest book kept.
    fn settle(&mut self, before: &Snapshot) -> bool {
        let Some(after) = self.books.front() else {
            return false;
        };
        let now = after.time;
        let mut traded = FxHashMap::<(i64, bool), (f64, Price)>::default();
        // hits are nearly in time order
        self.hits.retain(|hit| {
            if hit.time > now {
                return true;
            }
            if hit.time > before.time {
                let level = traded
                    .entry((hit.level, hit.is_bid))
                    .or_insert((0.0, hit.row));
                level.0 += hit.qty;
            }
            false
        });
        for (&(level, is_bid), &(_, row)) in &traded {
            let shown = if is_bid { &before.bids } else { &before.asks }
                .get(&level)
                .map_or(0.0, |q| q.to_f64());
            if shown > 0.0 {
                self.visits.entry((level, is_bid)).or_insert(Visit {
                    from: now,
                    last: now,
                    traded: 0.0,
                    fell: 0.0,
                    shown: 0.0,
                    seen: 0,
                    refills: 0,
                    hidden: 0.0,
                    row,
                    marked: false,
                });
            }
        }

        let mut floor = None;
        let mut changed = false;
        let mut ended = Vec::new();
        for (&(level, is_bid), visit) in &mut self.visits {
            let side = |book: &Snapshot| -> Option<f64> {
                let rows = if is_bid { &book.bids } else { &book.asks };
                if let Some(qty) = rows.get(&level) {
                    return Some(qty.to_f64());
                }
                // deeper than the levels kept: not known
                let known = if is_bid {
                    rows.keys().next().is_none_or(|worst| level >= *worst)
                } else {
                    rows.keys().next_back().is_none_or(|worst| level <= *worst)
                };
                known.then_some(0.0)
            };
            let (first, second) = (side(before), side(after));
            if let (Some(first), Some(second)) = (first, second) {
                visit.fell += (first - second).max(0.0);
            }
            if let Some(shown) = first {
                visit.shown += shown;
                visit.seen += 1;
            }
            if let Some((qty, _)) = traded.get(&(level, is_bid)) {
                visit.traded += qty;
                visit.last = now;
            }
            // trades of this window may show in the next book: only the running total counts
            let hidden = visit.traded - visit.fell;
            if hidden > visit.hidden {
                visit.refills += 1;
                visit.hidden = hidden;
            }
            let gone = second == Some(0.0);
            let average = visit.shown / f64::from(visit.seen.max(1));
            if !gone
                && hidden > 0.0
                && hidden >= visit.hidden
                && visit.refills >= MIN_REFILLS
                && hidden >= average * HIDDEN_PER_SHOWN
                && hidden >= visit.traded * HIDDEN_SHARE
            {
                let floor = *floor.get_or_insert_with(|| big(&self.ended));
                if visit.traded >= floor {
                    let from = visit.from;
                    let same = self
                        .marks
                        .iter_mut()
                        .rev()
                        .find(|m| visit.marked && m.from == from && m.price == visit.row);
                    if let Some(mark) = same {
                        mark.until = now;
                        mark.hidden = hidden;
                    } else {
                        self.marks.push_back(Mark {
                            price: visit.row,
                            is_bid,
                            from,
                            until: now,
                            hidden,
                        });
                        visit.marked = true;
                        changed = true;
                    }
                }
            }
            if gone || now.saturating_diff(visit.last) > QUIET_MS {
                ended.push((level, is_bid));
            }
        }
        for key in ended {
            if let Some(visit) = self.visits.remove(&key) {
                self.ended.push_back(visit.traded);
            }
        }
        while self.ended.len() > KEPT_VISITS {
            self.ended.pop_front();
        }
        while self.marks.len() > KEPT_MARKS {
            self.marks.pop_front();
        }
        changed
    }
}

/// What a level must have traded to count as big here; nothing does before enough was seen.
fn big(ended: &VecDeque<f64>) -> f64 {
    if ended.len() < MIN_VISITS {
        return f64::INFINITY;
    }
    let mut sizes: Vec<f64> = ended.iter().copied().collect();
    let at = ((sizes.len() - 1) as f64 * BIG_SHARE) as usize;
    *sizes.select_nth_unstable_by(at, f64::total_cmp).1
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Market {
        ice: Icebergs,
        now: u64,
    }

    impl Market {
        /// Enough ordinary levels to know what is big: each shows 5 and is traded away.
        fn new() -> Self {
            let mut market = Self {
                ice: Icebergs {
                    ended: (0..60).map(|i| 1.0 + f64::from(i) / 10.0).collect(),
                    ..Icebergs::default()
                },
                now: 1_000_000,
            };
            market.book(5.0);
            market
        }

        fn book(&mut self, bid: f64) {
            self.now += 100;
            let mut depth = Depth::default();
            if bid > 0.0 {
                depth
                    .bids
                    .insert(Price::from_f64(100.0), Qty::from_f64(bid));
            }
            depth
                .bids
                .insert(Price::from_f64(99.9), Qty::from_f64(20.0));
            depth
                .asks
                .insert(Price::from_f64(100.1), Qty::from_f64(9.0));
            self.ice.on_book(&depth, UnixMs::new(self.now));
        }

        fn sell(&mut self, qty: f64) {
            let trade = Trade {
                aggregate_id: 0,
                time: UnixMs::new(self.now + 50),
                is_sell: true,
                price: Price::from_f64(100.0),
                qty: Qty::from_f64(qty),
            };
            self.ice.on_trades(&[trade], &[trade]);
        }

        fn marks(mut self) -> Vec<Mark> {
            for _ in 0..8 {
                self.book(5.0);
            }
            self.ice.marks.into_iter().collect()
        }
    }

    #[test]
    fn a_level_that_refills_from_nowhere_is_marked_once() {
        let mut market = Market::new();
        for _ in 0..12 {
            market.sell(4.0);
            market.book(5.0);
        }
        let marks = market.marks();
        assert_eq!(marks.len(), 1);
        assert!(marks[0].is_bid);
        assert_eq!(marks[0].price, Price::from_f64(100.0));
        assert_eq!(marks[0].hidden, 48.0);
    }

    #[test]
    fn orders_seen_arriving_are_not_hidden() {
        let mut market = Market::new();
        for _ in 0..12 {
            market.sell(4.0);
            market.book(1.0);
            // shown before it is hit
            market.book(5.0);
        }
        assert!(market.marks().is_empty());
    }

    #[test]
    fn a_trade_a_book_ahead_of_its_fill_is_not_hidden() {
        let mut market = Market::new();
        let mut shown = 60.0;
        market.book(shown);
        for _ in 0..12 {
            market.sell(4.0);
            market.book(shown);
            shown -= 4.0;
            market.book(shown);
        }
        assert!(market.marks().is_empty());
    }
}
