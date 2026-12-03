use exchange::unit::{price::Price, qty::Qty};
use exchange::{Kline, Trade, UnixMs};

use super::{OrderKind, Replay};

fn matches_candle(trades: &[Trade], bar: &Kline, tick: f64) -> bool {
    let Some((first, last)) = trades.first().zip(trades.last()) else {
        return false;
    };
    let mut low = first.price;
    let mut high = first.price;
    let mut volume = 0.0;
    let mut previous = first.time;
    for trade in trades {
        if trade.time < previous || trade.qty.to_f64() <= 0.0 {
            return false;
        }
        previous = trade.time;
        low = low.min(trade.price);
        high = high.max(trade.price);
        volume += trade.qty.to_f64();
    }
    let expected = bar.volume.total().to_f64();
    let near =
        |actual: Price, expected: Price| (actual.to_f64() - expected.to_f64()).abs() <= tick * 1.01;
    expected > 0.0
        && (volume - expected).abs() <= expected * 0.01
        && near(first.price, bar.open)
        && near(last.price, bar.close)
        && near(high, bar.high)
        && near(low, bar.low)
}

impl Replay {
    /// A trade archive only drives execution when it reconciles to the independent candle.
    /// Partial history retains the existing, conservative OHLC simulation.
    pub(in super::super) fn on_market_bar(&mut self, end: u64, tick: f64, trades: &[Trade]) {
        self.execution_tick_count = 0;
        let Some(bar) = self.current().copied() else {
            return;
        };
        let start = trades.partition_point(|trade| trade.time < bar.time);
        let stop = start + trades[start..].partition_point(|trade| trade.time.as_u64() < end);
        let trades = &trades[start..stop];
        let verified_range = !self.archive_managed
            || self
                .contiguous_trade_spans
                .iter()
                .any(|&(first, last)| first <= bar.time.as_u64() && end <= last);
        if !verified_range || !matches_candle(trades, &bar, tick) {
            self.on_bar();
            return;
        }
        self.execution_tick_count = trades.len();
        for position in &mut self.positions {
            position.bars += 1;
        }
        if self.positions.is_empty() && self.pending.is_empty() {
            return;
        }
        let mut exits = Vec::new();
        for trade in trades {
            let price = trade.price.to_f64();
            let at = trade.time.as_u64();
            // Existing positions see each print first. Orders filled on this print can exit
            // on the following print, including a second trade with the same timestamp.
            for position in &mut self.positions {
                let movement = (price - position.entry) * if position.long { 1.0 } else { -1.0 };
                position.best = position
                    .best
                    .max(movement.min((position.target - position.entry).abs()));
                position.worst = position
                    .worst
                    .max((-movement).min((position.entry - position.first_stop).abs()));
                let stop_hit = if position.long {
                    price <= position.stop
                } else {
                    price >= position.stop
                };
                let target_hit = if position.long {
                    price >= position.target
                } else {
                    price <= position.target
                };
                if stop_hit {
                    let reason = if position.stop == position.entry {
                        "break-even"
                    } else {
                        "stop loss"
                    };
                    exits.push((position.id, position.stop, reason));
                } else if target_hit {
                    exits.push((position.id, position.target, "take profit"));
                } else if self.auto_be
                    && (position.entry - position.first_stop).abs() > 0.0
                    && movement >= (position.entry - position.first_stop).abs()
                {
                    position.stop = position.entry;
                }
            }
            for (id, price, reason) in exits.drain(..) {
                self.close_position_at(id, price, reason, at, true);
            }
            let mut index = 0;
            while index < self.pending.len() {
                let order = self.pending[index];
                let reached = match (order.kind, order.long) {
                    (OrderKind::Limit, true) | (OrderKind::Stop, false) => price <= order.price,
                    (OrderKind::Limit, false) | (OrderKind::Stop, true) => price >= order.price,
                    (OrderKind::Market, _) => true,
                };
                if reached {
                    self.pending.remove(index);
                    self.fill_as(
                        order.id,
                        order.long,
                        order.price,
                        order.stop_dist,
                        order.target_dist,
                        at,
                    );
                } else {
                    index += 1;
                }
            }
            if self.positions.is_empty() && self.pending.is_empty() {
                break;
            }
        }
    }

    pub(super) fn market_status(&self) -> String {
        if self.archive_pending {
            "Execution · Loading recorded trades…".into()
        } else if self.execution_tick_count == 0 {
            "Execution · Candle simulation when a complete trade sequence is unavailable".into()
        } else {
            format!(
                "Execution · {} recorded trade ticks in the last bar",
                self.execution_tick_count
            )
        }
    }

    pub(in super::super) fn update_book(&mut self, end: u64) {
        self.depth_summary.clear();
        let Some(history) = &self.depth_history else {
            return;
        };
        let Some(bar) = self.current() else {
            return;
        };
        if end <= bar.time.as_u64() {
            return;
        }
        let Some((at, bid, ask)) = history
            .best_quotes(bar.time, UnixMs::new(end - 1))
            .next_back()
        else {
            return;
        };
        let stamp = chrono::DateTime::from_timestamp_millis(at.as_u64() as i64)
            .map_or_else(String::new, |time| time.format("%H:%M:%S%.3f").to_string());
        let book = history.depth_at(at);
        let levels = |side: Vec<(Price, Qty)>| {
            side.into_iter()
                .map(|(price, qty)| format!("{:.2}×{:.2}", price.to_f64(), qty.to_f64()))
                .collect::<Vec<_>>()
                .join("  ")
        };
        let bids = levels(book.bids.into_iter().rev().take(3).collect());
        let asks = levels(book.asks.into_iter().take(3).collect());
        self.depth_summary = format!(
            "Recorded book {stamp} UTC · Bid {:.2} / Ask {:.2} · Bids {bids} · Asks {asks}",
            bid.to_f64(),
            ask.to_f64()
        );
    }

    pub(super) fn book_status(&self) -> &str {
        if self.depth_summary.is_empty() {
            "Recorded order book · No snapshot in this bar"
        } else {
            &self.depth_summary
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen::dashboard::pane::content::kline::replay::{OrderKind, Pending};
    use exchange::Volume;

    fn bar(at: u64, high: f64, low: f64, close: f64, qty: f64) -> Kline {
        Kline::new(
            at,
            100.,
            high,
            low,
            close,
            Volume::TotalOnly(Qty::from_f64(qty)),
            0.01.into(),
        )
    }

    fn ticks(prices: &[f64]) -> Vec<Trade> {
        prices
            .iter()
            .enumerate()
            .map(|(index, &price)| Trade {
                time: UnixMs::new(60_000 + index as u64 + 1),
                is_sell: false,
                price: Price::from_f64(price),
                qty: Qty::from_f64(1.0),
            })
            .collect()
    }

    #[test]
    fn complete_ticks_choose_the_first_exit_instead_of_the_ohlc_tie_rule() {
        for (prices, reason) in [
            ([100., 103., 97., 100.], "take profit"),
            ([100., 97., 103., 100.], "stop loss"),
        ] {
            let mut replay = Replay::new(
                vec![
                    bar(0, 100., 100., 100., 1.),
                    bar(60_000, 103., 97., 100., 4.),
                ],
                0,
                1.,
            );
            replay.fill(true, 100., 2., 2., 0);
            replay.pos = 1;
            replay.on_market_bar(120_000, 0.01, &ticks(&prices));
            assert_eq!(replay.closed[0].reason, reason);
            assert_eq!(replay.closed[0].closed_at, 60_002);
        }
    }

    #[test]
    fn verified_ticks_can_fill_and_exit_a_pending_order_in_the_same_bar() {
        let mut replay = Replay::new(
            vec![
                bar(0, 100., 100., 100., 1.),
                bar(60_000, 103., 97., 100., 4.),
            ],
            0,
            1.,
        );
        replay.pending.push(Pending {
            id: 1,
            long: true,
            kind: OrderKind::Limit,
            price: 98.,
            stop_dist: 2.,
            target_dist: 2.,
        });
        replay.pos = 1;
        replay.on_market_bar(120_000, 0.01, &ticks(&[100., 103., 97., 100.]));
        assert_eq!(replay.closed[0].opened_at, 60_003);
        assert_eq!(replay.closed[0].closed_at, 60_004);
        assert!(replay.closed[0].recorded_exit);
    }

    #[test]
    fn partial_ticks_do_not_override_the_candle_simulator() {
        let mut replay = Replay::new(
            vec![
                bar(0, 100., 100., 100., 1.),
                bar(60_000, 103., 97., 100., 9.),
            ],
            0,
            1.,
        );
        replay.fill(true, 100., 2., 2., 0);
        replay.pos = 1;
        replay.on_market_bar(120_000, 0.01, &ticks(&[100., 103., 97., 100.]));
        assert_eq!(replay.closed[0].reason, "stop loss");
        assert_eq!(replay.closed[0].closed_at, 60_000);
        assert!(!replay.closed[0].recorded_exit);
        assert_eq!(replay.execution_tick_count, 0);
    }

    #[test]
    fn a_missing_trade_id_span_falls_back_even_when_the_ohlc_and_volume_match() {
        let mut replay = Replay::new(
            vec![
                bar(0, 100., 100., 100., 1.),
                bar(60_000, 103., 97., 100., 4.),
            ],
            0,
            1.,
        );
        replay.archive_managed = true;
        replay.contiguous_trade_spans = vec![(59_999, 60_002), (60_003, 120_001)];
        replay.fill(true, 100., 2., 2., 0);
        replay.pos = 1;
        replay.on_market_bar(120_000, 0.01, &ticks(&[100., 103., 97., 100.]));
        assert!(!replay.closed[0].recorded_exit);
        assert_eq!(replay.closed[0].reason, "stop loss");
    }
}
