//! Other exchanges' order books laid over a CFD Bookmap's own (`exchange::adapter::venue_books`):
//! the levels only they show are walls too. Prices are lined up by the gap between the mids.

use exchange::adapter::venue_books::{Venue, VenueBook};
use exchange::depth::Depth;
use exchange::unit::{Price, PriceStep, Qty};
use std::collections::BTreeMap;

/// Time constant of the gap to a venue's mid: the raw one moves 5-10 cents (gold) all the time.
const GAP_TAU_MS: f64 = 120_000.0;
/// The gap is averaged this long before the first line is laid.
const GAP_SETTLE_MS: u64 = 5_000;
/// A gap this far (share of the price) off the smoothed one is a new level: taken at once.
const GAP_JUMP: f64 = 0.0008;
/// The gap in use follows the smoothed one only this far off (share of the price: $0.25 at
/// 3600): each time, all lines of the venue step to other rows, a seam in the map.
const GAP_SLACK: f64 = 0.00007;
/// Levels kept, as a share of the price.
const RANGE: f64 = 0.015;
/// A book this old no longer counts (OKX is asked every 3 s).
const MAX_AGE_MS: u64 = 12_000;

struct Laid {
    book: VenueBook,
    smoothed: f64,
    /// When the averaging began, and the books in it.
    since: u64,
    seen: u32,
    /// Units added to the venue's prices, once settled.
    gap: Option<i64>,
    bids: BTreeMap<Price, Qty>,
    asks: BTreeMap<Price, Qty>,
}

#[derive(Default)]
pub struct VenueBooks {
    laid: BTreeMap<Venue, Laid>,
    own_mid: Option<Price>,
    /// The own book of the last map that others were laid over.
    own: Option<Depth>,
    /// The own book's CFD level (offset in units, ratio) of the last `follow_level`.
    level: Option<(i64, f64)>,
}

impl VenueBooks {
    pub fn clear(&mut self) {
        self.laid.clear();
        self.own = None;
    }

    /// For a book whose prices step with the CFD's level: the others' lines step along at once.
    pub fn follow_level(&mut self, own: &Depth) {
        let now = (own.shift, own.ratio);
        let Some((shift, ratio)) = self.level.replace(now) else {
            return;
        };
        let scale = if ratio > 0.0 && own.ratio > 0.0 {
            own.ratio / ratio - 1.0
        } else {
            0.0
        };
        let mid = own.mid_price().map_or(0.0, |mid| mid.units as f64);
        let by = own.shift.saturating_sub(shift) + (mid * scale).round() as i64;
        if by == 0 {
            return;
        }
        for laid in self.laid.values_mut() {
            laid.smoothed += by as f64;
            laid.gap = laid.gap.map(|gap| gap + by);
            for side in [&mut laid.bids, &mut laid.asks] {
                *side = std::mem::take(side)
                    .into_iter()
                    .map(|(price, qty)| (Price::from_units(price.units + by), qty))
                    .collect();
            }
        }
    }

    /// What each exchange rests at the row `row`: (name, bids, asks), the own market's first.
    pub fn at_row(
        &self,
        own_name: &'static str,
        row: Price,
        rows: i64,
        step: PriceStep,
        now: u64,
    ) -> Vec<(&'static str, f64, f64)> {
        let Some(own) = self.own.as_ref() else {
            return Vec::new();
        };
        let unit = step.units.max(1);
        let low = row.units;
        let high = low.saturating_add(unit.saturating_mul(rows.max(1)));
        let best_bid = own
            .bids
            .last_key_value()
            .map(|(p, _)| p.round_to_side_step(true, step));
        let best_ask = own
            .asks
            .first_key_value()
            .map(|(p, _)| p.round_to_side_step(false, step));
        let side = |levels: &BTreeMap<Price, Qty>, is_bid: bool| -> f64 {
            let from = Price::from_units(low.saturating_sub(unit));
            let to = Price::from_units(high.saturating_add(unit));
            levels
                .range(from..=to)
                .filter_map(|(price, qty)| {
                    let price = price.round_to_side_step(is_bid, step);
                    // as `lay_over`: a row past the best joins it, farther is stale
                    let price = if is_bid {
                        let best = best_bid?;
                        (price.units <= best.units + unit).then(|| price.min(best))?
                    } else {
                        let best = best_ask?;
                        (price.units >= best.units - unit).then(|| price.max(best))?
                    };
                    (low..high).contains(&price.units).then(|| qty.to_f64())
                })
                .sum()
        };
        let mut all = vec![(own_name, side(&own.bids, true), side(&own.asks, false))];
        for (venue, laid) in &self.laid {
            if laid.gap.is_some() && now.saturating_sub(laid.book.at) <= MAX_AGE_MS {
                all.push((
                    venue.name(),
                    side(&laid.bids, true),
                    side(&laid.asks, false),
                ));
            }
        }
        all
    }

    /// Exchanges whose book is in the map now.
    pub fn live(&self, now: u64) -> usize {
        self.laid
            .values()
            .filter(|laid| laid.gap.is_some())
            .filter(|laid| now.saturating_sub(laid.book.at) <= MAX_AGE_MS)
            .count()
    }

    /// A venue's new book. Returns the gap (units) when its lines take a new one.
    pub fn on_book(&mut self, book: &VenueBook, step: PriceStep) -> Option<i64> {
        let own = self.own_mid?;
        let theirs = book.depth.mid_price()?;
        let raw = own.saturating_sub(theirs).units as f64;
        let jump = own.units as f64 * GAP_JUMP;
        let last = self.laid.get(&book.venue);
        let before = last.and_then(|laid| laid.gap);
        let (smoothed, since, seen) = match last {
            Some(last) if (raw - last.smoothed).abs() < jump => {
                let dt = book.at.saturating_sub(last.book.at) as f64;
                // a plain average at first
                let part = (1.0 - (-dt / GAP_TAU_MS).exp()).max(1.0 / f64::from(last.seen + 1));
                (
                    last.smoothed + (raw - last.smoothed) * part,
                    last.since,
                    // up to as many as the time constant holds
                    (last.seen + 1).min(1_000),
                )
            }
            _ => (raw, book.at, 1),
        };
        let slack = own.units as f64 * GAP_SLACK;
        let gap = before
            .filter(|gap| (smoothed - *gap as f64).abs() <= slack)
            .or_else(|| {
                (before.is_some() || book.at.saturating_sub(since) >= GAP_SETTLE_MS)
                    .then_some(smoothed.round() as i64)
            });

        let reach = (own.units as f64 * RANGE) as i64;
        let rows = |side: &BTreeMap<Price, Qty>, is_bid: bool| {
            let mut rows = BTreeMap::<Price, Qty>::new();
            let Some(gap) = gap else {
                return rows;
            };
            let (low, high) = (theirs.units - reach, theirs.units + reach);
            for (price, qty) in side.range(Price::from_units(low)..=Price::from_units(high)) {
                let row = Price::from_units(price.units.saturating_add(gap))
                    .round_to_side_step(is_bid, step);
                *rows.entry(row).or_default() += *qty;
            }
            rows
        };
        let (bids, asks) = (rows(&book.depth.bids, true), rows(&book.depth.asks, false));
        self.laid.insert(
            book.venue,
            Laid {
                book: book.clone(),
                smoothed,
                since,
                seen,
                gap,
                bids,
                asks,
            },
        );
        gap.filter(|_| before != gap)
    }

    /// The own book with the others' levels added. The own best bid and ask stay the best: a venue
    /// level a row past them joins them, one farther past is stale (its book is a little older).
    pub fn lay_over(&mut self, own: &Depth, step: PriceStep, now: u64) -> Option<Depth> {
        self.own_mid = own.mid_price();
        let (&bid, _) = own.bids.last_key_value()?;
        let (&ask, _) = own.asks.first_key_value()?;
        let best_bid = bid.round_to_side_step(true, step);
        let best_ask = ask.round_to_side_step(false, step);
        let row = step.units.max(1);
        let mut merged: Option<Depth> = None;
        for laid in self
            .laid
            .values()
            .filter(|laid| laid.gap.is_some())
            .filter(|laid| now.saturating_sub(laid.book.at) <= MAX_AGE_MS)
        {
            let depth = merged.get_or_insert_with(|| own.clone());
            let past_bid = Price::from_units(best_bid.units.saturating_add(row));
            for (&price, &qty) in laid.bids.range(..=past_bid) {
                *depth.bids.entry(price.min(best_bid)).or_default() += qty;
            }
            let past_ask = Price::from_units(best_ask.units.saturating_sub(row));
            for (&price, &qty) in laid.asks.range(past_ask..) {
                *depth.asks.entry(price.max(best_ask)).or_default() += qty;
            }
        }
        self.own = merged.is_some().then(|| own.clone());
        merged
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn step() -> PriceStep {
        PriceStep {
            units: Price::from_f64(0.05).units,
        }
    }

    fn depth(bids: &[(f64, f64)], asks: &[(f64, f64)]) -> Depth {
        let side = |levels: &[(f64, f64)]| {
            levels
                .iter()
                .map(|&(price, qty)| (Price::from_f64(price), Qty::from_f64(qty)))
                .collect()
        };
        Depth {
            bids: side(bids),
            asks: side(asks),
            ..Depth::default()
        }
    }

    fn book(depth: Depth, at: u64) -> VenueBook {
        VenueBook {
            base: "XAU".into(),
            venue: Venue::Okx,
            depth: Arc::new(depth),
            at,
            orders: None,
            exits: Vec::new(),
        }
    }

    fn at(side: &BTreeMap<Price, Qty>, price: f64) -> f64 {
        side.get(&Price::from_f64(price))
            .map_or(0.0, |q| q.to_f64())
    }

    #[test]
    fn a_venues_walls_land_on_the_own_price_level() {
        let own = depth(&[(100.0, 1.0), (99.0, 2.0)], &[(100.1, 1.0)]);
        let mut books = VenueBooks::default();
        assert!(books.lay_over(&own, step(), 0).is_none());
        // the venue trades 0.50 higher and is a wall of 40 at what is 98.80 here
        let theirs = depth(&[(100.5, 3.0), (99.3, 40.0)], &[(100.6, 4.0)]);
        // one look at the gap is not enough
        assert!(books.on_book(&book(theirs.clone(), 0), step()).is_none());
        assert!(books.lay_over(&own, step(), 0).is_none());
        assert!(books.on_book(&book(theirs, 6_000), step()).is_some());
        let merged = books.lay_over(&own, step(), 6_500).expect("two books");
        assert_eq!(at(&merged.bids, 98.8), 40.0);
        assert_eq!(at(&merged.bids, 100.0), 4.0);
        assert_eq!(at(&merged.bids, 99.0), 2.0);
        assert_eq!(at(&merged.asks, 100.1), 5.0);
        let split = |row| books.at_row("Binance", Price::from_f64(row), 1, step(), 6_500);
        assert_eq!(split(100.0), [("Binance", 1.0, 0.0), ("OKX", 3.0, 0.0)]);
        assert_eq!(split(100.1), [("Binance", 0.0, 1.0), ("OKX", 0.0, 4.0)]);
        assert_eq!(split(98.8), [("Binance", 0.0, 0.0), ("OKX", 40.0, 0.0)]);
        // an old book no longer counts
        assert!(books.lay_over(&own, step(), 60_000).is_none());
    }

    #[test]
    fn the_own_best_prices_stay_when_the_market_runs_from_an_older_book() {
        let own = depth(&[(100.0, 1.0)], &[(100.1, 1.0)]);
        let mut books = VenueBooks::default();
        books.lay_over(&own, step(), 0);
        let theirs = depth(&[(100.0, 7.0), (99.0, 5.0)], &[(100.1, 1.0)]);
        books.on_book(&book(theirs.clone(), 0), step());
        books.on_book(&book(theirs, 6_000), step());
        // the price fell by 0.80 within the 3 s until the next book
        let own = depth(&[(99.2, 1.0)], &[(99.3, 1.0)]);
        let merged = books.lay_over(&own, step(), 6_900).expect("two books");
        assert_eq!(
            merged.bids.last_key_value().map(|(p, q)| (*p, q.to_f64())),
            Some((Price::from_f64(99.2), 1.0))
        );
        assert_eq!(at(&merged.bids, 99.0), 5.0);
    }

    #[test]
    fn the_lines_step_along_with_the_cfd_level() {
        let mut own = depth(&[(100.0, 1.0)], &[(100.1, 1.0)]);
        let mut books = VenueBooks::default();
        books.follow_level(&own);
        books.lay_over(&own, step(), 0);
        let theirs = depth(&[(100.0, 1.0), (99.0, 5.0)], &[(100.1, 1.0)]);
        books.on_book(&book(theirs.clone(), 0), step());
        books.on_book(&book(theirs, 6_000), step());
        own = depth(&[(100.5, 1.0)], &[(100.6, 1.0)]);
        own.shift += Price::from_f64(0.5).units;
        books.follow_level(&own);
        let merged = books.lay_over(&own, step(), 6_500).expect("two books");
        assert_eq!(at(&merged.bids, 99.5), 5.0);
        assert_eq!(at(&merged.bids, 99.0), 0.0);
    }

    #[test]
    fn small_moves_of_the_gap_leave_the_lines_on_their_rows() {
        let own = depth(&[(100.0, 1.0)], &[(100.1, 1.0)]);
        let mut books = VenueBooks::default();
        books.lay_over(&own, step(), 0);
        let mut moves = 0;
        for i in 0..200_u64 {
            let off = if i % 2 == 0 { 0.003 } else { -0.003 };
            let theirs = depth(&[(100.2 + off, 1.0)], &[(100.3 + off, 1.0)]);
            moves += u32::from(books.on_book(&book(theirs, i * 300), step()).is_some());
        }
        assert_eq!(moves, 1);
    }
}
