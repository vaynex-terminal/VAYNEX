use exchange::unit::{price::Price, qty::Qty};
use exchange::{Kline, Trade, UnixMs};

use super::{ExecutionSource, OrderKind, Replay};

fn limit_reached(trade: &Trade, limit: f64, long: bool, trade_through: bool) -> bool {
    let price = trade.price.to_f64();
    match (long, trade_through) {
        (true, true) => trade.is_sell && price < limit,
        (false, true) => !trade.is_sell && price > limit,
        (true, false) => price <= limit,
        (false, false) => price >= limit,
    }
}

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
    pub(in super::super) fn clear_execution_status(&mut self) {
        self.execution_tick_count = 0;
        self.execution_ohlc_reason = None;
    }

    /// A trade archive only drives execution when it reconciles to the independent candle.
    /// Partial history retains the existing, conservative OHLC simulation.
    pub(in super::super) fn on_market_bar(
        &mut self,
        end: u64,
        tick: f64,
        trades: &[Trade],
    ) -> bool {
        let Some(bar) = self.current().copied() else {
            return false;
        };
        self.market_bar(bar, end, tick, trades)
    }

    /// The orders run through `bar` (open time to `end`): through its recorded trades when they
    /// reconcile to it, else through its OHLC. False when verified ticks are required and
    /// missing (the replay pauses).
    pub(in super::super) fn market_bar(
        &mut self,
        bar: Kline,
        end: u64,
        tick: f64,
        trades: &[Trade],
    ) -> bool {
        self.clear_execution_status();
        let start = trades.partition_point(|trade| trade.time < bar.time);
        let stop = start + trades[start..].partition_point(|trade| trade.time.as_u64() < end);
        let trades = &trades[start..stop];
        let verified_range = (!self.archive_managed && !self.verified_ticks_only)
            || self
                .contiguous_trade_spans
                .iter()
                .any(|&(first, last)| first <= bar.time.as_u64() && end <= last);
        let fallback = if self.archive_over_budget && trades.is_empty() {
            Some("tick window exceeds the replay budget")
        } else if trades.is_empty() {
            Some("no recorded trades in this bar")
        } else if !verified_range {
            Some("recorded trades cover only part of this bar")
        } else if !matches_candle(trades, &bar, tick) {
            Some("recorded trades do not match the candle prices and volume")
        } else {
            None
        };
        if let Some(reason) = fallback {
            self.execution_ohlc_reason = Some(reason);
            if self.verified_ticks_only {
                self.pause_unverified(reason);
                return false;
            }
            self.on_ohlc(bar);
            return true;
        }
        self.execution_tick_count = trades.len();
        for position in &mut self.positions {
            position.bars += 1;
        }
        if self.positions.is_empty() && self.pending.is_empty() {
            return true;
        }
        let mut exits = Vec::new();
        let mut partials = Vec::new();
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
                let trailed = position.exits.trail_r > 0.0
                    && if position.long {
                        position.stop > position.first_stop
                    } else {
                        position.stop < position.first_stop
                    };
                if stop_hit {
                    let reason = if position.stop == position.entry {
                        "break-even"
                    } else if trailed {
                        "trailing stop"
                    } else {
                        "stop loss"
                    };
                    exits.push((position.id, position.stop, reason));
                    continue;
                }
                if let Some(level) = position.partial_price().filter(|&level| {
                    if position.long {
                        price >= level
                    } else {
                        price <= level
                    }
                }) {
                    partials.push((position.id, position.exits.partial_frac, level));
                    position.partial_done = true;
                }
                if target_hit {
                    exits.push((position.id, position.target, "take profit"));
                    continue;
                }
                if self.auto_be
                    && (position.entry - position.first_stop).abs() > 0.0
                    && movement >= (position.entry - position.first_stop).abs()
                {
                    position.stop = position.entry;
                }
                // each print in order: the trailing stop follows it
                position.reach(price);
            }
            for (id, fraction, level) in partials.drain(..) {
                self.close_part(id, fraction, level, "partial take profit", at, true);
            }
            for (id, price, reason) in exits.drain(..) {
                self.close_position_at(id, price, reason, at, true);
            }
            let mut index = 0;
            while index < self.pending.len() {
                let order = self.pending[index].clone();
                let reached = match (order.kind, order.long) {
                    (OrderKind::Limit, long) => {
                        limit_reached(trade, order.price, long, self.trade_through_limits)
                    }
                    (OrderKind::Stop, false) => price <= order.price,
                    (OrderKind::Stop, true) => price >= order.price,
                    (OrderKind::Market, _) => true,
                };
                if reached {
                    self.pending.remove(index);
                    let execution_price = if order.kind == OrderKind::Market {
                        price
                            + if order.long {
                                self.spread / 2.0
                            } else {
                                -self.spread / 2.0
                            }
                    } else {
                        order.price
                    };
                    self.fill_as(
                        order.id,
                        order.long,
                        execution_price,
                        order.stop_dist,
                        order.target_dist,
                        at,
                        ExecutionSource::Recorded,
                        order.exits,
                    );
                } else {
                    index += 1;
                }
            }
            if self.positions.is_empty() && self.pending.is_empty() {
                break;
            }
        }
        true
    }

    pub(super) fn market_status(&self) -> String {
        if self.archive_pending {
            "Execution · Loading recorded trades…".into()
        } else if let Some(reason) = self.execution_ohlc_reason {
            if self.verified_ticks_only {
                format!("Execution · Unverified ({reason})")
            } else {
                format!("Execution · OHLC simulation ({reason})")
            }
        } else if self.execution_tick_count > 0 {
            format!(
                "Execution · {} recorded trade ticks in the last bar",
                self.execution_tick_count
            )
        } else {
            "Execution · Advance one bar to check its recorded trades".into()
        }
    }

    pub(in super::super) fn update_book(&mut self, end: u64) {
        self.depth_summary.clear();
        let Some(bar) = self.current() else {
            return;
        };
        if end <= bar.time.as_u64() {
            return;
        }
        let recent = self
            .depth_history
            .recent
            .iter()
            .filter_map(|history| {
                history
                    .best_quotes(bar.time, UnixMs::new(end - 1))
                    .next_back()
                    .map(|quote| (history, quote))
            })
            .max_by_key(|(history, (at, ..))| (*at, std::cmp::Reverse(history.aggr_time_ms())));
        let archived = self
            .depth_history
            .latest_sample(bar.time, UnixMs::new(end - 1));
        let use_archive =
            archived.is_some_and(|sample| recent.is_none_or(|(_, (at, ..))| sample.time > at));
        let (at, bid, ask, bids, asks, sampled) =
            if let Some(sample) = archived.filter(|_| use_archive) {
                (
                    sample.time,
                    sample.bids[0].0,
                    sample.asks[0].0,
                    sample.bids.to_vec(),
                    sample.asks.to_vec(),
                    true,
                )
            } else if let Some((history, (at, bid, ask))) = recent {
                let book = history.depth_at(at);
                (
                    at,
                    bid,
                    ask,
                    book.bids.into_iter().rev().take(3).collect(),
                    book.asks.into_iter().take(3).collect(),
                    false,
                )
            } else {
                return;
            };
        let stamp = chrono::DateTime::from_timestamp_millis(at.as_u64() as i64)
            .map_or_else(String::new, |time| time.format("%H:%M:%S%.3f").to_string());
        let levels = |side: Vec<(Price, Qty)>| {
            side.into_iter()
                .filter(|(_, qty)| qty.to_f64() > 0.0)
                .map(|(price, qty)| format!("{:.2}×{:.2}", price.to_f64(), qty.to_f64()))
                .collect::<Vec<_>>()
                .join("  ")
        };
        let bids = levels(bids);
        let asks = levels(asks);
        let label = if sampled {
            "Sampled book"
        } else {
            "Recorded book"
        };
        self.depth_summary = format!(
            "{label} {stamp} UTC · Bid {:.2} / Ask {:.2} · Bids {bids} · Asks {asks} · Queue position unavailable",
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
    use crate::screen::dashboard::pane::content::kline::replay::{Exits, OrderKind, Pending};
    use exchange::Volume;

    #[test]
    fn conservative_limit_requires_an_aggressor_to_trade_past_price() {
        let mut trade = ticks(&[100.0])[0];
        trade.is_sell = true;
        assert!(limit_reached(&trade, 100.0, true, false));
        assert!(!limit_reached(&trade, 100.0, true, true));
        assert!(limit_reached(&trade, 101.0, true, true));
        assert!(!limit_reached(&trade, 99.0, false, true));
        trade.is_sell = false;
        assert!(limit_reached(&trade, 99.0, false, true));
        assert!(!limit_reached(&trade, 101.0, true, true));
    }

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
                aggregate_id: 0,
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
    fn complete_four_hour_archive_can_determine_the_first_exit() {
        let duration = 4 * 3_600_000;
        let mut replay = Replay::new(
            vec![
                bar(0, 100., 100., 100., 1.),
                bar(duration, 103., 97., 100., 4.),
            ],
            0,
            1.,
        );
        replay.archive_managed = true;
        replay.contiguous_trade_spans = vec![(duration - 1, duration * 2)];
        replay.fill(true, 100., 2., 2., 0);
        replay.pos = 1;
        let mut archive = ticks(&[100., 103., 97., 100.]);
        for (index, trade) in archive.iter_mut().enumerate() {
            trade.time = UnixMs::new(duration + index as u64 * 3_600_000 + 1);
        }
        replay.on_market_bar(duration * 2, 0.01, &archive);
        assert_eq!(replay.closed[0].reason, "take profit");
        assert!(replay.closed[0].recorded_exit);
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
            exits: Exits::default(),
        });
        replay.pos = 1;
        replay.on_market_bar(120_000, 0.01, &ticks(&[100., 103., 97., 100.]));
        assert_eq!(replay.closed[0].opened_at, 60_003);
        assert_eq!(replay.closed[0].closed_at, 60_004);
        assert!(replay.closed[0].recorded_exit);
    }

    #[test]
    fn verified_mode_leaves_orders_untouched_until_the_whole_bar_is_verified() {
        let mut replay = Replay::new(
            vec![
                bar(0, 100., 100., 100., 1.),
                bar(60_000, 103., 97., 100., 4.),
            ],
            0,
            1.,
        );
        replay.archive_managed = true;
        replay.update(&super::super::Message::VerifiedTicksOnly(true));
        replay.stop_text = "2".to_owned();
        replay.tp_text = "2".to_owned();
        replay.place();
        assert_eq!(replay.pending.len(), 1);
        assert!(replay.positions.is_empty());
        replay.pos = 1;
        let prints = ticks(&[100., 103., 97., 100.]);
        assert!(!replay.on_market_bar(120_000, 0.01, &prints));
        assert_eq!(replay.pending.len(), 1);
        assert!(replay.closed.is_empty());
        replay.contiguous_trade_spans = vec![(59_999, 120_000)];
        assert!(replay.on_market_bar(120_000, 0.01, &prints));
        assert!(replay.pending.is_empty());
        assert_eq!(replay.execution_tick_count, 4);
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
        assert_eq!(
            replay.closed[0].reason,
            "stop loss (OHLC: TP/SL order unknown)"
        );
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
        assert_eq!(
            replay.closed[0].reason,
            "stop loss (OHLC: TP/SL order unknown)"
        );
        assert!(replay.market_status().contains("only part of this bar"));
    }

    #[test]
    fn equal_timestamp_short_trades_follow_the_archive_order() {
        for (prices, reason) in [
            ([100., 103., 97., 105., 100.], "take profit"),
            ([100., 103., 105., 97., 100.], "stop loss"),
        ] {
            let mut replay = Replay::new(
                vec![
                    bar(0, 100., 100., 100., 1.),
                    bar(60_000, 105., 97., 100., 5.),
                ],
                0,
                1.,
            );
            replay.archive_managed = true;
            replay.contiguous_trade_spans = vec![(59_999, 120_000)];
            replay.pending.push(Pending {
                id: 1,
                long: false,
                kind: OrderKind::Limit,
                price: 103.,
                stop_dist: 2.,
                target_dist: 2.,
                exits: Exits::default(),
            });
            replay.pos = 1;
            let mut archive = ticks(&prices);
            for trade in &mut archive[1..4] {
                trade.time = UnixMs::new(60_003);
            }
            replay.on_market_bar(120_000, 0.01, &archive);
            assert_eq!(replay.closed[0].reason, reason);
            assert_eq!(replay.closed[0].opened_at, 60_003);
            assert_eq!(replay.closed[0].closed_at, 60_003);
            assert!(replay.closed[0].recorded_exit);
            replay.clear_execution_status();
            assert!(replay.market_status().contains("Advance one bar"));
        }
    }

    #[test]
    fn recorded_book_never_uses_the_next_bar_or_carries_through_a_gap() {
        use data::chart::{Basis, heatmap::HistoricalDepth};
        use exchange::{Timeframe, depth::Depth, unit::price::PriceStep};

        let mut depth = HistoricalDepth::new(
            0.001_f32.into(),
            PriceStep {
                units: 1_000_000_000,
            },
            Basis::Time(Timeframe::MS1000),
        );
        let mut book = Depth::default();
        book.bids.insert(Price::from_f64(99.), Qty::from_f64(1.));
        book.asks.insert(Price::from_f64(101.), Qty::from_f64(1.));
        depth.insert_latest_depth(&book, UnixMs::new(61_000));
        book.asks.clear();
        book.asks.insert(Price::from_f64(202.), Qty::from_f64(1.));
        depth.insert_latest_depth(&book, UnixMs::new(180_000));
        let bars = (0..4)
            .map(|index| bar(index * 60_000, 100., 100., 100., 1.))
            .collect();
        let mut replay = Replay::new(bars, 1, 1.);
        let mut alternate = HistoricalDepth::new(
            0.001_f32.into(),
            PriceStep {
                units: 1_000_000_000,
            },
            Basis::Time(Timeframe::MS500),
        );
        book.asks.clear();
        book.asks.insert(Price::from_f64(103.), Qty::from_f64(1.));
        alternate.insert_latest_depth(&book, UnixMs::new(3_000));
        replay.depth_history = crate::screen::dashboard::recorder::ReplayDepth {
            recent: vec![depth, alternate],
            archive: vec![crate::screen::dashboard::recorder::ReplayBookSample {
                time: UnixMs::new(119_999),
                bids: [(Price::from_f64(97.), Qty::from_f64(1.)); 3],
                asks: [(Price::from_f64(104.), Qty::from_f64(1.)); 3],
            }],
        }
        .into();
        replay.pos = 0;
        replay.update_book(60_000);
        assert!(replay.book_status().contains("Ask 103.00"));
        replay.pos = 1;
        replay.update_book(120_000);
        assert!(replay.book_status().contains("Sampled book"));
        assert!(replay.book_status().contains("Ask 104.00"));
        replay.pos = 2;
        replay.update_book(180_000);
        assert!(replay.book_status().contains("No snapshot"));
        replay.pos = 3;
        replay.update_book(240_000);
        assert!(replay.book_status().contains("Ask 202.00"));
    }
}
