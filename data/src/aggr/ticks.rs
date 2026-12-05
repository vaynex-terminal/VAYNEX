use crate::aggr::{self, EventBars};
use crate::chart::Basis;
use crate::chart::kline::footprint::{ClusterKind, KlineTrades};
use crate::chart::kline::poc::NPoc;
use exchange::unit::Qty;
use exchange::unit::price::{Price, PriceStep};
use exchange::{Kline, Trade, Volume};

#[derive(Debug, Clone)]
pub struct TickAccumulation {
    pub tick_count: usize,
    pub kline: Kline,
    pub footprint: KlineTrades,
}

impl TickAccumulation {
    pub fn new(trade: &Trade, step: PriceStep) -> Self {
        let mut footprint = KlineTrades::new();
        footprint.add_trade_to_nearest_bin(trade, step);

        let kline = Kline {
            time: trade.time,
            open: trade.price,
            high: trade.price,
            low: trade.price,
            close: trade.price,
            volume: Volume::empty_buy_sell().add_trade_qty(trade.is_sell, trade.qty),
        };

        Self {
            tick_count: 1,
            kline,
            footprint,
        }
    }

    pub fn update_with_trade(&mut self, trade: &Trade, step: PriceStep) {
        self.tick_count += 1;
        self.kline.high = self.kline.high.max(trade.price);
        self.kline.low = self.kline.low.min(trade.price);
        self.kline.close = trade.price;

        self.kline.volume = self.kline.volume.add_trade_qty(trade.is_sell, trade.qty);

        self.add_trade(trade, step);
    }

    fn add_trade(&mut self, trade: &Trade, step: PriceStep) {
        self.footprint.add_trade_to_nearest_bin(trade, step);
    }

    pub fn max_cluster_qty(&self, cluster_kind: ClusterKind, highest: Price, lowest: Price) -> Qty {
        self.footprint
            .max_cluster_qty(cluster_kind, highest, lowest)
    }

    pub fn is_full(&self, interval: aggr::TickCount) -> bool {
        self.tick_count >= interval.0 as usize
    }

    pub fn poc_price(&self) -> Option<Price> {
        self.footprint.poc_price()
    }

    pub fn set_poc_status(&mut self, status: NPoc) {
        self.footprint.set_poc_status(status);
    }

    pub fn calculate_poc(&mut self) {
        self.footprint.calculate_poc();
    }
}

#[derive(Debug, Clone)]
pub struct TickAggr {
    pub datapoints: Vec<TickAccumulation>,
    pub basis: Basis,
    min_price_units: i64,
    pending_renko: Option<TickAccumulation>,
    pub tick_size: PriceStep,
}

impl TickAggr {
    pub fn new(
        basis: Basis,
        tick_size: PriceStep,
        min_price_units: i64,
        raw_trades: &[Trade],
    ) -> Self {
        let mut tick_aggr = Self {
            datapoints: Vec::new(),
            basis,
            min_price_units: min_price_units.max(1),
            pending_renko: None,
            tick_size,
        };

        if !raw_trades.is_empty() {
            tick_aggr.insert_trades(raw_trades);
        }

        tick_aggr
    }

    pub fn change_tick_size(&mut self, tick_size: PriceStep) {
        self.tick_size = tick_size;
        for point in &mut self.datapoints {
            point.footprint.regroup(tick_size);
        }
        if let Some(pending) = &mut self.pending_renko {
            pending.footprint.regroup(tick_size);
        }
    }

    pub fn insert_trades(&mut self, buffer: &[Trade]) -> Option<usize> {
        if buffer.is_empty() {
            return None;
        }
        let mut first_updated = self.datapoints.len();
        for trade in buffer {
            let index = match self.basis {
                Basis::Tick(count) => self.accumulate(trade, |last| last.is_full(count)),
                Basis::Event(EventBars::Volume { amount }) => self.accumulate(trade, |last| {
                    last.kline.volume.total() >= Qty::from_f64(amount.max(1) as f64)
                }),
                Basis::Event(EventBars::Range { ticks }) => {
                    let size = self.price_size(ticks);
                    self.accumulate(trade, |last| {
                        last.kline.high.units.saturating_sub(last.kline.low.units) >= size
                    })
                }
                Basis::Event(EventBars::Renko { ticks }) => {
                    self.renko(trade, self.price_size(ticks))
                }
                Basis::Event(EventBars::PointAndFigure { ticks, reversal }) => {
                    self.point_and_figure(trade, self.price_size(ticks), reversal.clamp(2, 20))
                }
                Basis::Time(_) => unreachable!("trade bars require a trade basis"),
            };
            first_updated = first_updated.min(index);
        }
        for point in &mut self.datapoints[first_updated..] {
            point.calculate_poc();
        }
        Some(first_updated)
    }

    fn price_size(&self, ticks: u32) -> i64 {
        self.min_price_units.saturating_mul(i64::from(ticks.max(1)))
    }

    fn accumulate(
        &mut self,
        trade: &Trade,
        complete: impl FnOnce(&TickAccumulation) -> bool,
    ) -> usize {
        let len = self.datapoints.len();
        if let Some(last) = self.datapoints.last_mut() {
            if !complete(last) {
                last.update_with_trade(trade, self.tick_size);
                return len - 1;
            }
        }
        self.datapoints
            .push(TickAccumulation::new(trade, self.tick_size));
        len
    }

    fn renko(&mut self, trade: &Trade, size: i64) -> usize {
        let first = self.datapoints.len();
        let pending = self.pending_renko.get_or_insert_with(|| {
            let mut first = TickAccumulation::new(trade, self.tick_size);
            first.tick_count = 0;
            first.kline.volume = Volume::empty_buy_sell();
            first.footprint = KlineTrades::new();
            first
        });
        pending.update_with_trade(trade, self.tick_size);
        let price = trade.price.units;
        let (anchor, direction) = self.datapoints.last().map_or_else(
            || {
                (
                    pending
                        .kline
                        .open
                        .units
                        .div_euclid(size)
                        .saturating_mul(size),
                    0,
                )
            },
            |last| {
                (
                    last.kline.close.units,
                    (last.kline.close.units - last.kline.open.units).signum(),
                )
            },
        );
        let delta = price.saturating_sub(anchor);
        let next_dir = delta.signum();
        let reversing = direction != 0 && next_dir != direction;
        let span = delta.saturating_abs() / size;
        if span < if reversing { 2 } else { 1 } {
            return first;
        }
        let skipped = i64::from(reversing);
        // A single bad tick must not allocate an unbounded number of empty bricks.
        let start = skipped.max(span - 2048);
        let Some(pending) = self.pending_renko.take() else {
            return first;
        };
        let mut pending = Some(pending);
        for offset in start..span {
            let open = anchor.saturating_add(next_dir.saturating_mul(offset.saturating_mul(size)));
            let close = open.saturating_add(next_dir.saturating_mul(size));
            let mut brick = if offset + 1 == span {
                pending.take().expect("last brick receives the real trades")
            } else {
                TickAccumulation {
                    tick_count: 0,
                    kline: Kline {
                        time: trade.time,
                        open: trade.price,
                        high: trade.price,
                        low: trade.price,
                        close: trade.price,
                        volume: Volume::empty_buy_sell(),
                    },
                    footprint: KlineTrades::new(),
                }
            };
            brick.kline.time = trade.time;
            set_box_prices(&mut brick.kline, open, close);
            self.datapoints.push(brick);
        }
        first
    }

    fn point_and_figure(&mut self, trade: &Trade, size: i64, reversal: u8) -> usize {
        let len = self.datapoints.len();
        let price = trade.price.units;
        let up_level = price.div_euclid(size).saturating_mul(size);
        let down_level = if price == up_level {
            up_level
        } else {
            up_level.saturating_add(size)
        };
        let Some(last) = self.datapoints.last_mut() else {
            let mut point = TickAccumulation::new(trade, self.tick_size);
            set_box_prices(&mut point.kline, up_level, up_level);
            self.datapoints.push(point);
            return len;
        };
        let open = last.kline.open.units;
        let close = last.kline.close.units;
        let direction = close.cmp(&open);
        let low = if direction.is_gt() {
            close.saturating_sub(size.saturating_mul(i64::from(reversal)))
        } else {
            close
        };
        let high = if direction.is_lt() {
            close.saturating_add(size.saturating_mul(i64::from(reversal)))
        } else {
            close
        };
        if (direction.is_gt() && price <= low) || (direction.is_lt() && price >= high) {
            let mut point = TickAccumulation::new(trade, self.tick_size);
            let start = if direction.is_gt() {
                close.saturating_sub(size)
            } else {
                close.saturating_add(size)
            };
            let end = if direction.is_gt() {
                down_level
            } else {
                up_level
            };
            set_box_prices(&mut point.kline, start, end);
            self.datapoints.push(point);
            return len;
        }
        last.update_with_trade(trade, self.tick_size);
        let end = if direction.is_gt() {
            up_level.max(close)
        } else if direction.is_lt() {
            down_level.min(close)
        } else if price < close {
            down_level.min(close)
        } else {
            up_level.max(close)
        };
        set_box_prices(&mut last.kline, open, end);
        len - 1
    }

    pub fn max_qty_idx_range(
        &self,
        cluster_kind: ClusterKind,
        earliest: usize,
        latest: usize,
        highest: Price,
        lowest: Price,
    ) -> Qty {
        let mut max_cluster_qty: Qty = Qty::default();

        self.datapoints
            .iter()
            .rev()
            .enumerate()
            .filter(|(index, _)| *index <= latest && *index >= earliest)
            .for_each(|(_, dp)| {
                max_cluster_qty =
                    max_cluster_qty.max(dp.max_cluster_qty(cluster_kind, highest, lowest));
            });

        max_cluster_qty
    }
}

fn set_box_prices(bar: &mut Kline, open: i64, close: i64) {
    bar.open = Price::from_units(open);
    bar.close = Price::from_units(close);
    bar.high = bar.open.max(bar.close);
    bar.low = bar.open.min(bar.close);
}

#[cfg(test)]
mod event_tests {
    use super::*;
    use exchange::UnixMs;

    fn trades(values: &[(i64, f64)]) -> Vec<Trade> {
        values
            .iter()
            .enumerate()
            .map(|(index, &(price, qty))| Trade {
                aggregate_id: 0,
                time: UnixMs::new(index as u64 + 1),
                price: Price::from_units(price),
                qty: Qty::from_f64(qty),
                is_sell: false,
            })
            .collect()
    }

    fn run(period: EventBars, values: &[(i64, f64)]) -> TickAggr {
        TickAggr::new(
            Basis::Event(period),
            PriceStep { units: 1 },
            1,
            &trades(values),
        )
    }

    fn bodies(chart: &TickAggr) -> Vec<(i64, i64)> {
        chart
            .datapoints
            .iter()
            .map(|bar| (bar.kline.open.units, bar.kline.close.units))
            .collect()
    }

    #[test]
    fn volume_and_range_close_on_real_trade_thresholds() {
        let volume = run(
            EventBars::Volume { amount: 5 },
            &[(100, 2.0), (99, 4.0), (110, 1.0)],
        );
        assert_eq!(bodies(&volume), [(100, 99), (110, 110)]);
        assert_eq!(
            volume.datapoints[0].kline.volume.total(),
            Qty::from_f64(6.0)
        );
        let range = run(
            EventBars::Range { ticks: 5 },
            &[(100, 1.0), (98, 1.0), (108, 1.0), (115, 1.0)],
        );
        assert_eq!(bodies(&range), [(100, 108), (115, 115)]);
        assert_eq!(range.datapoints[0].kline.low, Price::from_units(98));
    }

    #[test]
    fn renko_reversal_needs_two_boxes_and_jump_keeps_real_volume() {
        let chart = run(
            EventBars::Renko { ticks: 5 },
            &[(100, 1.0), (115, 2.0), (110, 3.0), (105, 4.0)],
        );
        assert_eq!(
            bodies(&chart),
            [(100, 105), (105, 110), (110, 115), (110, 105)]
        );
        let volume: Vec<_> = chart
            .datapoints
            .iter()
            .map(|bar| bar.kline.volume.total().to_f64())
            .collect();
        assert_eq!(volume, [0.0, 0.0, 3.0, 7.0]);
        assert!(
            chart
                .datapoints
                .windows(2)
                .all(|w| w[0].kline.time <= w[1].kline.time)
        );
    }

    #[test]
    fn point_and_figure_does_not_round_a_price_into_an_unreached_box() {
        let period = EventBars::PointAndFigure {
            ticks: 5,
            reversal: 3,
        };
        let chart = run(period, &[(100, 1.0), (115, 1.0), (101, 1.0)]);
        assert_eq!(bodies(&chart), [(100, 115)]);
        let chart = run(period, &[(100, 1.0), (115, 1.0), (100, 1.0), (99, 1.0)]);
        assert_eq!(bodies(&chart), [(100, 115), (110, 100)]);
    }

    #[test]
    fn point_and_figure_uses_box_reversal_and_is_batch_independent() {
        let values = [
            (100, 1.0),
            (115, 1.0),
            (105, 1.0),
            (100, 1.0),
            (95, 1.0),
            (110, 1.0),
        ];
        let period = EventBars::PointAndFigure {
            ticks: 5,
            reversal: 3,
        };
        let full = run(period, &values);
        assert_eq!(bodies(&full), [(100, 115), (110, 95), (100, 110)]);
        let mut split = run(period, &values[..3]);
        split.insert_trades(&trades(&values)[3..]);
        assert_eq!(bodies(&split), bodies(&full));
    }
}
