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

    pub(crate) fn missing_kline_range(
        &self,
        earliest: UnixMs,
        latest: UnixMs,
        expected: impl Fn(UnixMs) -> bool,
    ) -> Option<(UnixMs, UnixMs)> {
        if self.datapoints.is_empty() {
            return None;
        }

        let interval = self.interval.to_milliseconds();
        if interval == 0 {
            return None;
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
            return None;
        }

        let mut first_missing = None;
        let mut last_missing = None;
        let mut time = check_earliest;
        const MAX_INTEGRITY_SCAN: u64 = 1_000_000;

        for _ in 0..MAX_INTEGRITY_SCAN {
            if time >= check_latest {
                break;
            }
            if !self.datapoints.contains_key(&time) && expected(time) {
                first_missing.get_or_insert(time);
                last_missing = Some(time);
            }
            time = if calendar {
                time.next_bucket(self.interval)
            } else {
                time.saturating_add(interval)
            };
        }

        first_missing.zip(last_missing)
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
    ) -> Option<(UnixMs, UnixMs)> {
        if self.datapoints.is_empty() {
            return None;
        }

        let now = UnixMs::now();
        let (oldest, newest) = self.timerange();
        let newest_open = self
            .interval
            .bucket_open_in(newest.as_u64(), self.trading_day);
        let newest_close = self.interval.bucket_close_in(newest_open, self.trading_day);
        let newest_is_forming = now.as_u64() < newest_close;
        self.find_trade_gap(newest_is_forming.then_some(newest))
            .and_then(|(last_t_before_gap, mut first_t_after_gap)| {
                if last_t_before_gap.is_none() && first_t_after_gap.is_none() {
                    // Closed candles can load before the first streaming trade arrives.
                    // Keep the still-forming candle out until a live trade anchors it.
                    let end = if newest_is_forming {
                        newest_open
                    } else {
                        newest_close
                    };
                    first_t_after_gap = Some(UnixMs::new(end));
                }

                let oldest_open = self
                    .interval
                    .bucket_open_in(oldest.as_u64(), self.trading_day);
                let gap_start =
                    last_t_before_gap.map_or(UnixMs::new(oldest_open), |t| t.saturating_add(1));

                // Trades of a bar start where it opens (before its key on New-York-day venues).
                let bar = self.bar_time(gap_start.max(visible_earliest));
                let fetch_from =
                    UnixMs::new(self.interval.bucket_open_in(bar.as_u64(), self.trading_day))
                        .max(gap_start);

                let fetch_to = match first_t_after_gap {
                    Some(t) => t.saturating_sub(1),
                    None => {
                        if newest_is_forming {
                            UnixMs::new(newest_open.saturating_sub(1)).min(visible_latest)
                        } else {
                            UnixMs::new(newest_close.saturating_sub(1))
                        }
                    }
                };

                if fetch_from < fetch_to {
                    if gap_start < visible_earliest {
                        let interval_ms = self.interval.to_milliseconds();
                        if fetch_to.as_u64().saturating_sub(fetch_from.as_u64()) < interval_ms {
                            return None;
                        }
                    }
                    Some((fetch_from, fetch_to))
                } else {
                    None
                }
            })
    }

    fn find_trade_gap(&self, forming: Option<UnixMs>) -> Option<(Option<UnixMs>, Option<UnixMs>)> {
        let empty_kline_time = self
            .datapoints
            .iter()
            .rev()
            .find(|(time, dp)| Some(**time) != forming && dp.footprint.trades.is_empty())
            .map(|(&time, _)| time);

        if let Some(target_time) = empty_kline_time {
            let last_t_before_gap = self
                .datapoints
                .range(..target_time)
                .rev()
                .find_map(|(_, dp)| dp.last_trade_time());

            let first_t_after_gap = self
                .datapoints
                .range(target_time.saturating_add(1)..)
                .find_map(|(_, dp)| dp.first_trade_time());

            Some((last_t_before_gap, first_t_after_gap))
        } else {
            None
        }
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
            Basis::Tick(_) => unimplemented!(),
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
            series.suggest_trade_fetch_range(oldest, forming),
            Some((oldest, forming.saturating_sub(1))),
        );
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
