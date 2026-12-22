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
        self.held.take()
    }

    /// The recorded spans still needed for a chart showing `from..=to`, noted as asked for.
    pub fn wants(&mut self, from: u64, to: u64, now: u64) -> Vec<(u64, u64)> {
        let mut to = to.min(now.saturating_sub(RECORDING_DELAY_MS));
        if let Some(live) = self.live_from {
            to = to.min(live.saturating_sub(1));
        }
        if from >= to {
            return Vec::new();
        }
        let Some((a, b)) = self.history else {
            self.history = Some((from, to));
            return vec![(from, to)];
        };
        let mut wants = Vec::new();
        if from < a {
            wants.push((from, a - 1));
        }
        // the newest piece waits until a live trade ends it, or 30 s have gathered
        if to > b && (self.live_from.is_some() || to - b >= 30_000) {
            wants.push((b + 1, to));
            self.history = Some((a.min(from), to));
        } else {
            self.history = Some((a.min(from), b));
        }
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
}
