use std::collections::BTreeMap;

use rustc_hash::FxHashSet;

use crate::chart::Basis;
use crate::chart::heatmap::HeatmapDataPoint;
use crate::chart::kline::bar::KlineDataPoint;
use crate::chart::kline::footprint::{ClusterKind, KlineTrades};

use exchange::unit::{Price, PriceStep, Qty};
use exchange::{Kline, Timeframe, Trade, TradingDay, UnixMs};

pub trait DataPoint {
    fn add_trade(&mut self, trade: &Trade, step: PriceStep);

    fn clear_trades(&mut self);
}

#[derive(Clone)]
pub struct TimeSeries<D: DataPoint> {
    pub datapoints: BTreeMap<UnixMs, D>,
    pub interval: Timeframe,
    pub tick_size: PriceStep,
    /// Where the venue's trading day rolls over: decides which D1 / W1 / MN1 bar a trade
    /// belongs to (17:00 New York for broker quotes, UTC midnight otherwise).
    pub trading_day: TradingDay,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OrderedChange {
    Tail { from: UnixMs },
    Rebuild,
}

#[derive(Debug, Clone)]
pub(crate) struct KlineInsertReport {
    pub inserted_timestamps: Vec<UnixMs>,
    pub ordered_change: OrderedChange,
}

pub(crate) struct TradeInsertReport {
    pub earliest_updated: UnixMs,
    pub previous_poc_prices: BTreeMap<UnixMs, Option<Price>>,
}

impl<D: DataPoint> TimeSeries<D> {
    pub fn timerange(&self) -> (UnixMs, UnixMs) {
        let earliest = self
            .datapoints
            .keys()
            .next()
            .copied()
            .unwrap_or(UnixMs::ZERO);
        let latest = self
            .datapoints
            .keys()
            .last()
            .copied()
            .unwrap_or(UnixMs::ZERO);

        (earliest, latest)
    }

    /// Ensures a datapoint bucket exists at `rounded_t` and ingests all trades into it.
    pub fn ingest_trades_bucket(&mut self, rounded_t: UnixMs, trades: &[Trade], step: PriceStep)
    where
        D: Default,
    {
        let bucket = self.datapoints.entry(rounded_t).or_default();

        for trade in trades {
            bucket.add_trade(trade, step);
        }
    }

    /// Group incoming executions using their exchange timestamps rather than the batch clock.
    pub fn ingest_timed_trades(&mut self, trades: &[Trade])
    where
        D: Default,
    {
        let interval = self.interval;
        for bucket in trades
            .chunk_by(|left, right| left.time.floor_to(interval) == right.time.floor_to(interval))
        {
            self.ingest_trades_bucket(
                bucket[0].time.floor_to(self.interval),
                bucket,
                self.tick_size,
            );
        }
    }

    pub fn clear_trades(&mut self) {
        for data_point in self.datapoints.values_mut() {
            data_point.clear_trades();
        }
    }

    fn align_down_to_phase(time: UnixMs, phase: UnixMs, interval: u64) -> UnixMs {
        if time >= phase {
            let t = time.as_u64();
            let p = phase.as_u64();
            UnixMs::new(t.saturating_sub((t - p) % interval))
        } else {
            phase
        }
    }
}

impl TimeSeries<KlineDataPoint> {
    pub fn new(interval: Timeframe, tick_size: PriceStep, klines: &[Kline]) -> Self {
        let mut timeseries = Self {
            datapoints: BTreeMap::new(),
            interval,
            tick_size,
            trading_day: TradingDay::Utc,
        };

        timeseries.insert_klines(klines);
        timeseries
    }

    pub fn with_trading_day(mut self, trading_day: TradingDay) -> Self {
        self.trading_day = trading_day;
        self
    }

    /// Key of the bar a trade at `time` belongs to.
    #[inline]
    pub fn bar_time(&self, time: UnixMs) -> UnixMs {
        time.floor_to_in(self.interval, self.trading_day)
    }

    pub fn insert_klines(&mut self, klines: &[Kline]) {
        let _ = self.insert_klines_report(klines);
    }

    pub(crate) fn insert_klines_report(&mut self, klines: &[Kline]) -> Option<KlineInsertReport> {
        if klines.is_empty() {
            return None;
        }

        let previous_latest = self.datapoints.keys().next_back().copied();
        let mut inserted_timestamps = Vec::new();
        let mut changed_existing = false;

        for kline in klines {
            let entry = self.datapoints.entry(kline.time);
            match entry {
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert(KlineDataPoint {
                        kline: *kline,
                        footprint: KlineTrades::new(),
                    });
                    inserted_timestamps.push(kline.time);
                }
                std::collections::btree_map::Entry::Occupied(mut entry) => {
                    let old = entry.get().kline;
                    let forming = previous_latest == Some(kline.time);
                    if old == *kline || (!forming && same_closed_bar(&old, kline)) {
                        continue;
                    }
                    entry.get_mut().kline = *kline;
                    changed_existing = true;
                }
            }
        }

        inserted_timestamps.sort_unstable();

        let ordered_change = if !changed_existing
            && inserted_timestamps
                .iter()
                .all(|timestamp| previous_latest.is_none_or(|latest| *timestamp > latest))
        {
            OrderedChange::Tail {
                from: inserted_timestamps
                    .iter()
                    .copied()
                    .min()
                    .unwrap_or_else(|| previous_latest.unwrap_or(UnixMs::ZERO)),
            }
        } else {
            OrderedChange::Rebuild
        };

        Some(KlineInsertReport {
            inserted_timestamps,
            ordered_change,
        })
    }

    pub(crate) fn newest_kline_gaps(
        &self,
        earliest: UnixMs,
        latest: UnixMs,
        expected: impl Fn(UnixMs) -> bool,
        eligible: impl Fn(UnixMs, UnixMs) -> bool,
        limit: usize,
    ) -> Vec<(UnixMs, UnixMs)> {
        if self.datapoints.is_empty() || limit == 0 {
            return Vec::new();
        }

        let interval = self.interval.to_milliseconds();
        if interval == 0 {
            return Vec::new();
        }

        let (series_earliest, series_latest) = self.timerange();
        let calendar = self.interval.is_calendar();
        let (check_earliest, check_latest) = if calendar {
            (
                earliest
                    .max(series_earliest)
                    .floor_to(self.interval)
                    .max(series_earliest),
                latest
                    .min(series_latest)
                    .floor_to(self.interval)
                    .min(series_latest),
            )
        } else {
            let phase = UnixMs::new(series_earliest.as_u64() % interval);
            (
                Self::align_down_to_phase(earliest.max(series_earliest), phase, interval)
                    .max(series_earliest),
                Self::align_down_to_phase(latest.min(series_latest), phase, interval)
                    .min(series_latest),
            )
        };

        if check_earliest >= check_latest {
            return Vec::new();
        }

        const PAGE_BARS: usize = 480;
        const MAX_INTEGRITY_SCAN: usize = 20_000;

        let mut gaps = Vec::with_capacity(limit);
        let push_eligible = |gaps: &mut Vec<_>, start, end| {
            if eligible(start, end) {
                gaps.push((start, end));
            }
        };
        let mut pending: Option<(UnixMs, UnixMs, usize)> = None;
        let mut time = check_latest;
        let mut present = self
            .datapoints
            .range(check_earliest..check_latest)
            .rev()
            .peekable();
        for _ in 0..MAX_INTEGRITY_SCAN {
            if time <= check_earliest {
                break;
            }
            time = time.offset_by_timeframe(self.interval, -1);
            while present.peek().is_some_and(|entry| *entry.0 > time) {
                present.next();
            }
            let has_bar = present.peek().is_some_and(|entry| *entry.0 == time);
            if has_bar || !expected(time) {
                if let Some((start, end, _)) = pending.take() {
                    push_eligible(&mut gaps, start, end);
                }
            } else {
                let (_, end, count) = pending.unwrap_or((time, time, 0));
                pending = Some((time, end, count + 1));
                if count + 1 == PAGE_BARS {
                    push_eligible(&mut gaps, time, end);
                    pending = None;
                }
            }
            if gaps.len() == limit {
                return gaps;
            }
        }
        if let Some((start, end, _)) = pending {
            push_eligible(&mut gaps, start, end);
        }
        gaps
    }

    pub(crate) fn insert_trades_existing_buckets_report(
        &mut self,
        buffer: &[Trade],
    ) -> Option<TradeInsertReport> {
        if buffer.is_empty() {
            return None;
        }
        let mut updated_times = FxHashSet::default();

        let (interval, day) = (self.interval, self.trading_day);
        for run in buffer.chunk_by(|left, right| {
            left.time.floor_to_in(interval, day) == right.time.floor_to_in(interval, day)
        }) {
            let rounded_time = run[0].time.floor_to_in(interval, day);
            if let Some(entry) = self.datapoints.get_mut(&rounded_time) {
                updated_times.insert(rounded_time);
                for trade in run {
                    entry.add_trade(trade, self.tick_size);
                }
            }
        }

        let earliest_updated = updated_times.iter().copied().min()?;
        let mut previous_poc_prices = BTreeMap::new();
        for time in updated_times {
            if let Some(data_point) = self.datapoints.get_mut(&time) {
                let previous = data_point.footprint.poc;
                data_point.calculate_poc();
                let previous_price = previous.map(|poc| poc.price);
                if previous_price == data_point.poc_price() {
                    if let Some(previous) = previous {
                        data_point.set_poc_status(previous.status);
                    }
                } else {
                    previous_poc_prices.insert(time, previous_price);
                }
            }
        }
        Some(TradeInsertReport {
            earliest_updated,
            previous_poc_prices,
        })
    }

    pub fn backfill_new_buckets(
        &mut self,
        trades: impl IntoIterator<Item = Trade>,
        newborn: &[UnixMs],
    ) {
        if newborn.is_empty() {
            return;
        }

        let newborn_times = newborn.iter().copied().collect::<FxHashSet<UnixMs>>();
        let mut updated_times = FxHashSet::default();

        for trade in trades {
            let rounded_time = self.bar_time(trade.time);
            if newborn_times.contains(&rounded_time)
                && let Some(entry) = self.datapoints.get_mut(&rounded_time)
            {
                updated_times.insert(rounded_time);
                entry.add_trade(&trade, self.tick_size);
            }
        }

        for time in updated_times {
            if let Some(data_point) = self.datapoints.get_mut(&time) {
                data_point.calculate_poc();
            }
        }
    }

    pub fn change_tick_size(&mut self, tick_size: PriceStep) {
        self.tick_size = tick_size;
        for point in self.datapoints.values_mut() {
            point.footprint.regroup(tick_size);
        }
    }

    pub fn suggest_trade_fetch_range(
        &self,
        visible_earliest: UnixMs,
        visible_latest: UnixMs,
        checked: impl Fn(UnixMs, UnixMs) -> bool,
    ) -> Option<(UnixMs, UnixMs)> {
        if visible_earliest >= visible_latest {
            return None;
        }
        let now = UnixMs::now();
        let first = self.bar_time(visible_earliest);
        let last = self.bar_time(visible_latest);
        let mut gap = None;
        for (_, point) in self.datapoints.range(first..=last).rev() {
            let open = self
                .interval
                .bucket_open_in(point.kline.time.as_u64(), self.trading_day);
            let start = UnixMs::new(open);
            let end = UnixMs::new(self.interval.bucket_close_in(open, self.trading_day));
            if !point.footprint.trades.is_empty() || end > now || checked(start, end) {
                if gap.is_some() {
                    break;
                }
                continue;
            }
            let (start, end) = gap.map_or((start, end), |(_, newest_end)| (start, newest_end));
            gap = Some((start, end));
        }
        gap
    }

    pub fn max_qty_ts_range(
        &self,
        cluster_kind: ClusterKind,
        earliest: UnixMs,
        latest: UnixMs,
        highest: Price,
        lowest: Price,
    ) -> Qty {
        let mut max_cluster_qty: Qty = Qty::default();

        self.datapoints
            .range(earliest..=latest)
            .for_each(|(_, dp)| {
                max_cluster_qty =
                    max_cluster_qty.max(dp.max_cluster_qty(cluster_kind, highest, lowest));
            });

        max_cluster_qty
    }
}

impl TimeSeries<HeatmapDataPoint> {
    pub fn new(basis: Basis, tick_size: PriceStep) -> Self {
        let timeframe = match basis {
            Basis::Time(interval) => interval,
            Basis::Tick(_) | Basis::Event(_) => unimplemented!(),
        };

        Self {
            datapoints: BTreeMap::new(),
            interval: timeframe,
            tick_size,
            trading_day: TradingDay::Utc,
        }
    }
}

#[cfg(test)]
mod trading_day_tests {
    use super::TimeSeries;
    use crate::chart::kline::bar::KlineDataPoint;
    use exchange::unit::{MinTicksize, PriceStep};
    use exchange::{Timeframe, TradingDay, UnixMs};

    #[test]
    fn bookmap_trade_batches_preserve_buckets_across_a_boundary() {
        use crate::chart::{Basis, heatmap::HeatmapDataPoint};
        use exchange::unit::{Price, Qty};
        let tick = PriceStep::from(MinTicksize::new(-1));
        let mut series = TimeSeries::<HeatmapDataPoint>::new(Basis::Time(Timeframe::MS1000), tick);
        let raw = [(1_999, 1.0), (2_000, 2.0), (2_015, 4.0), (1_998, 8.0)].map(|(time, qty)| {
            exchange::Trade {
                aggregate_id: 0,
                time: UnixMs::new(time),
                price: Price::from_f64(100.0),
                qty: Qty::from_f64(qty),
                is_sell: false,
            }
        });
        series.ingest_timed_trades(&raw);
        assert_eq!(series.datapoints.len(), 2);
        assert_eq!(
            series.datapoints[&UnixMs::new(1_000)].buy_sell.0,
            Qty::from_f64(9.0)
        );
        assert_eq!(
            series.datapoints[&UnixMs::new(2_000)].buy_sell.0,
            Qty::from_f64(6.0)
        );
    }

    #[test]
    fn footprint_backfills_closed_bars_before_the_first_live_trade() {
        let frame = Timeframe::H1;
        let tick = MinTicksize::new(-2);
        let forming = UnixMs::now().floor_to(frame);
        let oldest = forming.offset_by_timeframe(frame, -2);
        let candles = [oldest, forming.offset_by_timeframe(frame, -1), forming].map(|time| {
            exchange::Kline::new(
                time,
                100.0,
                100.0,
                100.0,
                100.0,
                exchange::Volume::TotalOnly(exchange::unit::Qty::from_f64(1.0)),
                tick,
            )
        });
        let series = TimeSeries::<KlineDataPoint>::new(frame, PriceStep::from(tick), &candles);
        assert_eq!(
            series.suggest_trade_fetch_range(oldest, forming, |_, _| false),
            Some((oldest, forming)),
        );
    }

    #[test]
    fn footprint_backfill_skips_checked_empty_bars_and_stays_in_view() {
        let frame = Timeframe::M5;
        let tick = MinTicksize::new(-2);
        let first = UnixMs::now()
            .floor_to(frame)
            .offset_by_timeframe(frame, -10);
        let at = |i| first.offset_by_timeframe(frame, i);
        let candles = (0..7)
            .map(at)
            .map(|time| {
                exchange::Kline::new(
                    time,
                    100.0,
                    100.0,
                    100.0,
                    100.0,
                    exchange::Volume::TotalOnly(exchange::unit::Qty::from_f64(1.0)),
                    tick,
                )
            })
            .collect::<Vec<_>>();
        let series = TimeSeries::<KlineDataPoint>::new(frame, PriceStep::from(tick), &candles);
        assert_eq!(
            series.suggest_trade_fetch_range(at(1), at(4), |start, end| {
                start >= at(3) && end <= at(5)
            }),
            Some((at(1), at(3))),
        );
        assert_eq!(
            series.suggest_trade_fetch_range(at(1), at(4), |_, _| true),
            None,
        );
    }

    #[test]
    fn candle_repairs_prioritize_recent_gaps_and_skip_closed_slots() {
        let frame = Timeframe::M5;
        let at = |i| UnixMs::new(i * frame.to_milliseconds());
        let tick = MinTicksize::new(-2);
        let bars = [0, 1, 5, 8, 11].map(|i| {
            exchange::Kline::new(
                at(i),
                100.0,
                100.0,
                100.0,
                100.0,
                exchange::Volume::TotalOnly(exchange::unit::Qty::from_f64(1.0)),
                tick,
            )
        });
        let series = TimeSeries::<KlineDataPoint>::new(frame, PriceStep::from(tick), &bars);
        assert_eq!(
            series.newest_kline_gaps(
                at(0),
                at(11),
                |time| time != at(3) && time != at(9),
                |_, _| true,
                4
            ),
            vec![
                (at(10), at(10)),
                (at(6), at(7)),
                (at(4), at(4)),
                (at(2), at(2))
            ],
        );
        // A recent interval on cooldown must not take the only repair slot.
        assert_eq!(
            series.newest_kline_gaps(
                at(0),
                at(11),
                |time| time != at(3) && time != at(9),
                |start, _| start != at(10) && start != at(6),
                1,
            ),
            vec![(at(4), at(4))]
        );
        let long = TimeSeries::<KlineDataPoint>::new(
            frame,
            PriceStep::from(tick),
            &[
                bars[0],
                exchange::Kline {
                    time: at(2_000),
                    ..bars[0]
                },
            ],
        );
        let gaps = long.newest_kline_gaps(at(0), at(2_000), |_| true, |_, _| true, 4);
        assert_eq!(gaps.len(), 4);
        assert_eq!(gaps[0], (at(1_520), at(1_999)));
    }

    #[test]
    fn broker_trades_after_new_york_close_join_the_next_daily_bar() {
        // 2026-07-14 (daylight time): 17:00 New York is 21:00 UTC.
        let jul14 = 1_783_987_200_000u64;
        let hour = 3_600_000u64;
        let series = TimeSeries::<KlineDataPoint>::new(
            Timeframe::D1,
            PriceStep::from(MinTicksize::new(-2)),
            &[],
        )
        .with_trading_day(TradingDay::NewYorkClose);
        assert_eq!(
            series.bar_time(UnixMs::new(jul14 + 20 * hour)),
            UnixMs::new(jul14)
        );
        assert_eq!(
            series.bar_time(UnixMs::new(jul14 + 22 * hour)),
            UnixMs::new(jul14 + 24 * hour)
        );

        let crypto = TimeSeries::<KlineDataPoint>::new(
            Timeframe::D1,
            PriceStep::from(MinTicksize::new(-2)),
            &[],
        );
        assert_eq!(
            crypto.bar_time(UnixMs::new(jul14 + 22 * hour)),
            UnixMs::new(jul14)
        );
    }
}

/// A closed bar fetched again that is the bar already shown: the same volume and shape, at most
/// shifted as a whole by a little (a CFD's offset drifted between the two fetches). Keeping the
/// shown one keeps history and every indicator on it still; a bar that really differs (built
/// from a broken stream: other volume, high or low) is replaced.
pub(crate) fn same_closed_bar(old: &exchange::Kline, new: &exchange::Kline) -> bool {
    let (oo, oh, ol, oc) = (
        old.open.to_f64(),
        old.high.to_f64(),
        old.low.to_f64(),
        old.close.to_f64(),
    );
    let (no, nh, nl, nc) = (
        new.open.to_f64(),
        new.high.to_f64(),
        new.low.to_f64(),
        new.close.to_f64(),
    );
    let shift = nc - oc;
    let price = oc.abs().max(1e-9);
    let tolerance = price * 1e-6;
    let shape_same = ((no - oo) - shift).abs() <= tolerance
        && ((nh - oh) - shift).abs() <= tolerance
        && ((nl - ol) - shift).abs() <= tolerance;
    let (ov, nv) = (old.volume.total().to_f64(), new.volume.total().to_f64());
    let volume_same = (ov - nv).abs() <= ov.abs().max(nv.abs()) * 0.005;
    shape_same && volume_same && shift.abs() <= price * 0.002
}

#[cfg(test)]
mod same_closed_bar_tests {
    use super::same_closed_bar;
    use exchange::unit::{Price, Qty};
    use exchange::{Kline, UnixMs, Volume};

    fn k(o: f64, h: f64, l: f64, c: f64, v: f64) -> Kline {
        Kline {
            time: UnixMs::new(0),
            open: Price::from_f64(o),
            high: Price::from_f64(h),
            low: Price::from_f64(l),
            close: Price::from_f64(c),
            volume: Volume::TotalOnly(Qty::from_f64(v)),
        }
    }

    #[test]
    fn an_offset_shift_is_the_same_bar_a_broken_bar_is_not() {
        let old = k(3600.0, 3605.0, 3598.0, 3602.0, 22.0);
        assert!(same_closed_bar(
            &old,
            &k(3600.4, 3605.4, 3598.4, 3602.4, 22.0)
        ));
        assert!(!same_closed_bar(
            &old,
            &k(3600.0, 3605.0, 3596.0, 3602.0, 22.0)
        ));
        assert!(!same_closed_bar(
            &old,
            &k(3600.0, 3605.0, 3598.0, 3602.0, 25.0)
        ));
    }
}
