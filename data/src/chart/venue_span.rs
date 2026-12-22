//! What a chart holds of other venues' trades (merged gold flow): the span read from the
//! recordings and where the live ones start, so no trade is missed or counted twice.

use exchange::Trade;
use std::sync::atomic::{AtomicBool, Ordering};

/// Volume and CVD indicators add the other venues' trades (Settings > Data).
static IN_VOLUME: AtomicBool = AtomicBool::new(true);

pub fn in_volume() -> bool {
    IN_VOLUME.load(Ordering::Relaxed)
}

pub fn set_in_volume(on: bool) {
    IN_VOLUME.store(on, Ordering::Relaxed);
}

/// Longest candle whose indicators add them: the other venues are held for the last
/// `HISTORY_DAYS` only, and on longer candles that would show as a step in a few bars.
pub const MAX_VOLUME_FRAME_MS: u64 = 3_600_000;
/// Days of the other venues' trades a chart reads back.
pub const HISTORY_DAYS: u64 = 14;

#[derive(Debug, Clone)]
pub struct VenueSpan {
    /// Changes at each reset: a load asked for before it is not taken.
    epoch: uuid::Uuid,
    /// Which venue choice the trades are of (`gold_venues::generation`).
    pub generation: u64,
    /// The span asked for from the recordings so far.
    history: Option<(u64, u64)>,
    /// The first live trade taken.
    live_from: Option<u64>,
    /// From here on single trades were asked for, before it sums per minute.
    pub detail_from: u64,
    /// The chart still shows what it had until the new load comes in, and holds live trades
    /// back meanwhile.
    held: Option<Vec<Trade>>,
    /// Loads of `wants` asked for and not in yet.
    pending: usize,
    /// Spans whose stored trades changed since they were read, merged and ascending.
    stale: Vec<(u64, u64)>,
    /// Spans being read again.
    refreshing: Vec<Refresh>,
    /// How far this chart has followed the arrivals in the store (`gold_venues::arrivals`).
    pub seen: u64,
    /// The Gold Plans have not counted all of it yet, and when they last ran.
    pub plans_stale: bool,
    pub plans_at: Option<std::time::Instant>,
    /// Since when all of it is in and counted (Unix ms): bars from then on are closed on
    /// complete data.
    pub settled_since: Option<i64>,
}

/// Whole bars whose trades are read again and then replaced.
#[derive(Debug, Clone, PartialEq)]
pub struct Refresh {
    pub id: uuid::Uuid,
    pub from: u64,
    pub to: u64,
    /// Reaches the live trades: those are held back until it is in.
    tail: bool,
}

/// One load is at most this long, so taking it never holds the window up.
const PIECE_MS: u64 = 86_400_000;
/// Reads at a time.
const MAX_REFRESHES: usize = 3;

fn merged(mut spans: Vec<(u64, u64)>) -> Vec<(u64, u64)> {
    spans.sort_unstable();
    let mut out: Vec<(u64, u64)> = Vec::new();
    for (from, to) in spans {
        match out.last_mut() {
            Some(last) if from <= last.1.saturating_add(1) => last.1 = last.1.max(to),
            _ => out.push((from, to)),
        }
    }
    out
}

/// In pieces, the newest first.
fn pieces(from: u64, to: u64) -> Vec<(u64, u64)> {
    (from / PIECE_MS..=to / PIECE_MS)
        .rev()
        .map(|i| (from.max(i * PIECE_MS), to.min((i + 1) * PIECE_MS - 1)))
        .collect()
}

impl Default for VenueSpan {
    fn default() -> Self {
        Self {
            epoch: uuid::Uuid::new_v4(),
            generation: 0,
            history: None,
            live_from: None,
            detail_from: u64::MAX,
            held: None,
            pending: 0,
            stale: Vec::new(),
            refreshing: Vec::new(),
            seen: 0,
            plans_stale: true,
            plans_at: None,
            settled_since: None,
        }
    }
}

/// The recordings are written every 2 s.
const RECORDING_DELAY_MS: u64 = 3_000;

impl VenueSpan {
    pub fn epoch(&self) -> uuid::Uuid {
        self.epoch
    }

    /// Forgets what was taken (the chart dropped the trades).
    pub fn reset(&mut self) {
        *self = Self {
            generation: self.generation,
            seen: self.seen,
            plans_at: self.plans_at,
            ..Self::default()
        };
    }

    /// Everything is to be read again (`wants`), replacing what the chart shows once the first
    /// load comes in (`replaced`).
    pub fn restart(&mut self) {
        self.reset();
        self.held = Some(Vec::new());
    }

    /// After `restart`, at the first load: the live trades held back since, if the chart has
    /// to drop its old ones now.
    pub fn replaced(&mut self) -> Option<Vec<Trade>> {
        self.pending = self.pending.saturating_sub(1);
        self.held.take()
    }

    /// The stored trades of `from..=to` are no longer what was read.
    pub fn mark_stale(&mut self, from: u64, to: u64) {
        let Some((a, b)) = self.history else {
            return;
        };
        let end = self.live_from.map_or(b, |live| live.saturating_sub(1));
        let (from, to) = (from.max(a), to.min(end));
        if from <= to {
            self.stale.push((from, to));
            self.stale = merged(std::mem::take(&mut self.stale));
        }
    }

    /// Bars to read again now. `bar` = the start and the last ms of the bar at a time.
    pub fn refreshes(&mut self, now: u64, bar: impl Fn(u64) -> (u64, u64)) -> Vec<Refresh> {
        let mut out = Vec::new();
        if self.pending > 0 || self.held.is_some() {
            return out;
        }
        while self.refreshing.len() < MAX_REFRESHES {
            let (Some((first, last)), Some((a, b))) = (self.history, self.stale.pop()) else {
                break;
            };
            let from = bar(a.max(b.saturating_sub(PIECE_MS - 1))).0.max(first);
            if from > a {
                self.stale.push((a, from - 1));
            }
            let mut to = bar(b).1;
            let tail = to > last || self.live_from.is_some_and(|live| to >= live);
            if tail {
                to = now.saturating_sub(RECORDING_DELAY_MS).max(last);
            }
            if self.refreshing.iter().any(|r| r.from <= to && from <= r.to) {
                self.mark_stale(a, b);
                break;
            }
            if tail {
                self.history = Some((first, to));
                self.live_from = None;
                self.held = Some(Vec::new());
            }
            let refresh = Refresh {
                id: uuid::Uuid::new_v4(),
                from,
                to,
                tail,
            };
            self.refreshing.push(refresh.clone());
            out.push(refresh);
            if tail {
                break;
            }
        }
        out
    }

    /// The bars a load read again, and the live trades held back meanwhile.
    pub fn refreshed(&mut self, id: uuid::Uuid) -> Option<(Refresh, Vec<Trade>)> {
        let at = self.refreshing.iter().position(|r| r.id == id)?;
        let refresh = self.refreshing.remove(at);
        let held = if refresh.tail {
            self.held.take().unwrap_or_default()
        } else {
            Vec::new()
        };
        Some((refresh, held))
    }

    /// Nothing is on its way or waiting.
    pub fn quiet(&self) -> bool {
        self.pending == 0 && self.stale.is_empty() && self.refreshing.is_empty()
    }

    /// The recorded spans still needed for a chart showing `from..=to`, noted as asked for.
    pub fn wants(&mut self, from: u64, to: u64, now: u64) -> Vec<(u64, u64)> {
        if self.refreshing.iter().any(|r| r.tail) {
            return Vec::new();
        }
        let mut to = to.min(now.saturating_sub(RECORDING_DELAY_MS));
        if let Some(live) = self.live_from {
            to = to.min(live.saturating_sub(1));
        }
        if from >= to {
            return Vec::new();
        }
        let Some((a, b)) = self.history else {
            self.history = Some((from, to));
            let wants = pieces(from, to);
            self.pending += wants.len();
            return wants;
        };
        let mut wants = Vec::new();
        if from < a {
            wants.extend(pieces(from, a - 1));
        }
        // the newest piece waits until a live trade ends it, or 30 s have gathered
        if to > b && (self.live_from.is_some() || to - b >= 30_000) {
            wants.push((b + 1, to));
            self.history = Some((a.min(from), to));
        } else {
            self.history = Some((a.min(from), b));
        }
        self.pending += wants.len();
        wants
    }

    /// Leaves the live trades the recordings did not give already.
    pub fn take_live(&mut self, trades: &mut Vec<Trade>) {
        if let Some(held) = self.held.as_mut() {
            held.append(trades);
            return;
        }
        if let Some((_, read_until)) = self.history {
            trades.retain(|t| t.time.as_u64() > read_until);
        }
        if self.live_from.is_none() {
            self.live_from = trades.iter().map(|t| t.time.as_u64()).min();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use exchange::UnixMs;
    use exchange::unit::{Price, Qty};

    fn at(time: u64) -> Trade {
        Trade {
            aggregate_id: 0,
            time: UnixMs::new(time),
            is_sell: false,
            price: Price::from_f64(1.0),
            qty: Qty::from_f64(1.0),
        }
    }

    #[test]
    fn recordings_and_live_trades_meet_without_overlap() {
        let mut span = VenueSpan::default();
        assert_eq!(span.wants(1_000, 100_000, 100_000), [(1_000, 97_000)]);
        assert!(span.wants(1_000, 101_000, 101_000).is_empty());
        let mut live = vec![at(96_000), at(99_000), at(99_500)];
        span.take_live(&mut live);
        assert_eq!(live.len(), 2);
        // the hole between the first read and the first live trade, once
        assert_eq!(span.wants(1_000, 110_000, 110_000), [(97_001, 98_999)]);
        assert!(span.wants(1_000, 200_000, 200_000).is_empty());
        // older candles loaded later
        assert_eq!(span.wants(500, 200_000, 200_000), [(500, 999)]);
        // read again: live trades wait for the load
        span.restart();
        assert_eq!(span.wants(1_000, 210_000, 210_000), [(1_000, 207_000)]);
        let mut live = vec![at(206_000), at(209_000)];
        span.take_live(&mut live);
        assert!(live.is_empty());
        let mut held = span.replaced().expect("replacing");
        span.take_live(&mut held);
        assert_eq!(held.len(), 1);
        assert!(span.replaced().is_none());
        let epoch = span.epoch();
        span.reset();
        assert_ne!(span.epoch(), epoch);
        assert_eq!(span.wants(500, 9_000, 200_000), [(500, 9_000)]);
    }

    #[test]
    fn arrivals_reload_their_bars_only() {
        let bar = |t: u64| (t / 1_000 * 1_000, t / 1_000 * 1_000 + 999);
        let mut span = VenueSpan::default();
        span.mark_stale(0, 5_000); // nothing read yet: the first load has it
        assert!(span.quiet());
        assert_eq!(span.wants(1_000, 100_000, 103_000), [(1_000, 100_000)]);
        span.mark_stale(0, 2_500);
        assert!(span.refreshes(103_000, bar).is_empty()); // the first load is on its way
        span.replaced();
        let mut live = vec![at(100_400)];
        span.take_live(&mut live);
        span.mark_stale(50_100, 60_500);
        let got = span.refreshes(104_000, bar);
        let ranges: Vec<_> = got.iter().map(|r| (r.from, r.to)).collect();
        assert_eq!(ranges, [(50_000, 60_999), (1_000, 2_999)]);
        assert!(!span.quiet());
        for r in got {
            let (done, held) = span.refreshed(r.id).unwrap();
            assert!(done == r && held.is_empty());
        }
        assert!(span.quiet());
        // up to the live trades: those wait, and none is lost or doubled
        span.mark_stale(99_500, 200_000);
        let got = span.refreshes(110_000, bar);
        assert_eq!((got.len(), got[0].from, got[0].to), (1, 99_000, 107_000));
        assert!(span.wants(1_000, 111_000, 111_000).is_empty());
        let mut live = vec![at(106_900), at(107_100)];
        span.take_live(&mut live);
        assert!(live.is_empty());
        let (_, mut held) = span.refreshed(got[0].id).unwrap();
        span.take_live(&mut held);
        assert_eq!(held.len(), 1);
    }

    #[test]
    fn long_loads_come_in_days_newest_first() {
        const DAY: u64 = PIECE_MS;
        let mut span = VenueSpan::default();
        let wants = span.wants(DAY / 2, 2 * DAY + 5, 3 * DAY);
        assert_eq!(
            wants,
            [
                (2 * DAY, 2 * DAY + 5),
                (DAY, 2 * DAY - 1),
                (DAY / 2, DAY - 1)
            ]
        );
        for _ in 0..3 {
            assert!(!span.quiet());
            span.replaced();
        }
        assert!(span.quiet());
    }
}
