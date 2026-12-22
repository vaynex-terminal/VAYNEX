use super::viewport::{AxisSessions, BarUnitWindow, TickIndex, XAxis};
use crate::aggr::{
    ticks::{TickAccumulation, TickAggr},
    time::TimeSeries,
};
use crate::chart::kline::IndicatorUpdateScope;
use crate::chart::kline::bar::KlineDataPoint;
use crate::chart::kline::footprint::{ClusterKind, KlineTrades, VenueBars};
use crate::chart::kline::indicators::OpenInterestSeries;
use crate::chart::kline::poc::{NPoc, NakedPocIndex, PocFillAt, PocLineTracker, PointOfControl};
pub use crate::chart::kline::studies::big_trades::BigTradeEntry;
use crate::chart::kline::studies::big_trades::BigTradesCache;
use crate::chart::kline::studies::volume_profile::{
    AnchoredProfileDistribution, ProfileAccumulator, ProfileDistribution, ProfileLevel,
};
use crate::chart::kline::{LineStrokeStyle, MAX_LINE_WIDTH, MIN_LINE_WIDTH};
use crate::chart::{Basis, PlotData};
use crate::config::theme::{ThemeAccent, ThemeColor, ThemeColorRole, ThemeColorShade};
use exchange::{
    Kline, TickerInfo, Timeframe, Trade, TradingDay, UnixMs,
    unit::{Price, PriceStep, qty::Qty},
};
use indicator_engine::{ChartFrame, IndicatorFrame, InstrumentContext, TimeOrTick, TradeAggregate};
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::sync::Arc;

const NAKED_POC_LINE_END: UnixMs = UnixMs::new(u64::MAX);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KlineIndexChange {
    None,
    Prefix(usize),
    Explicit(Vec<Option<usize>>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KlineUpdate {
    pub scope: IndicatorUpdateScope,
    pub index_change: KlineIndexChange,
}

struct KlineIndexSnapshot {
    count: usize,
    pure_prefix: bool,
    pure_tail: bool,
    previous_times: Option<Vec<UnixMs>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum SeriesColor {
    Theme(ThemeColor),
    Custom(iced_core::Color),
}

impl SeriesColor {
    pub const fn theme(accent: Option<ThemeAccent>, shade: ThemeColorShade) -> Self {
        Self::Theme(ThemeColor::with_accent(
            ThemeColorRole::Neutral,
            accent,
            shade,
        ))
    }

    pub const fn with_accent(accent: ThemeAccent) -> Self {
        Self::theme(Some(accent), ThemeColorShade::Base)
    }

    pub fn theme_color(self) -> Option<ThemeColor> {
        match self {
            Self::Theme(color) => Some(color),
            Self::Custom(_) => None,
        }
    }

    pub fn accent_value(self) -> Option<ThemeAccent> {
        self.theme_color().and_then(|color| color.accent)
    }

    pub fn is_default(self) -> bool {
        self == Self::default()
    }
}

impl Default for SeriesColor {
    fn default() -> Self {
        Self::with_accent(ThemeAccent::Four)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct FootprintPocLine {
    pub start: UnixMs,
    pub poc: PointOfControl,
}

struct RecurringProfileCache {
    interval: Timeframe,
    trading_day: TradingDay,
    exact_profiles: BTreeMap<UnixMs, FxHashMap<Price, (Qty, Qty)>>,
    projections: BTreeMap<PriceStep, RecurringProfileProjection>,
}

impl RecurringProfileCache {
    fn new(interval: Timeframe, trading_day: TradingDay) -> Self {
        Self {
            interval,
            trading_day,
            exact_profiles: BTreeMap::new(),
            projections: BTreeMap::new(),
        }
    }

    fn insert_trades(&mut self, trades: &[Trade]) {
        for trade in trades {
            let row = self
                .exact_profiles
                .entry(trade.time.floor_to_in(self.interval, self.trading_day))
                .or_default()
                .entry(trade.price)
                .or_default();
            if trade.is_sell {
                row.1 += trade.qty;
            } else {
                row.0 += trade.qty;
            }
        }
        for projection in self.projections.values_mut() {
            projection.insert_trades(trades);
        }
    }

    fn configure_steps(&mut self, steps: &BTreeSet<PriceStep>) {
        self.projections.retain(|step, _| steps.contains(step));
        for &step in steps {
            if self.projections.contains_key(&step) {
                continue;
            }
            let mut projection =
                RecurringProfileProjection::new(self.interval, self.trading_day, step);
            for (&start, rows) in &self.exact_profiles {
                let mut profile = ProfileAccumulator::new(step);
                for (&price, &(buy, sell)) in rows {
                    profile.add_volume(price.round_to_step(step), buy, sell);
                }
                projection.profiles.insert(start, profile);
            }
            projection.rebuild_poc_statuses();
            self.projections.insert(step, projection);
        }
    }
}

struct RecurringProfileProjection {
    interval: Timeframe,
    trading_day: TradingDay,
    tick_size: PriceStep,
    profiles: BTreeMap<UnixMs, ProfileAccumulator>,
    poc_lines: PocLineTracker,
}

impl RecurringProfileProjection {
    fn new(interval: Timeframe, trading_day: TradingDay, tick_size: PriceStep) -> Self {
        Self {
            interval,
            trading_day,
            tick_size,
            profiles: BTreeMap::new(),
            poc_lines: PocLineTracker::default(),
        }
    }

    fn add_trade(&mut self, trade: &Trade) -> UnixMs {
        let start = trade.time.floor_to_in(self.interval, self.trading_day);
        let price = trade.price.round_to_step(self.tick_size);
        let (buy_qty, sell_qty) = if trade.is_sell {
            (Qty::ZERO, trade.qty)
        } else {
            (trade.qty, Qty::ZERO)
        };
        self.profiles
            .entry(start)
            .or_insert_with(|| ProfileAccumulator::new(self.tick_size))
            .add_volume(price, buy_qty, sell_qty);
        start
    }

    fn insert_trades(&mut self, trades: &[Trade]) {
        let mut affected_starts = BTreeSet::new();
        for trade in trades {
            affected_starts.insert(self.add_trade(trade));
        }

        if affected_starts.len() == 1
            && self.profiles.keys().next_back().copied() == affected_starts.first().copied()
        {
            let start = affected_starts
                .first()
                .copied()
                .expect("affected profile is present");
            self.poc_lines.process_profile(&mut self.profiles, start);
        } else if !affected_starts.is_empty() {
            self.rebuild_poc_statuses();
        }
    }

    fn rebuild_poc_statuses(&mut self) {
        self.poc_lines.rebuild(&mut self.profiles);
    }

    fn visible_profiles(
        &self,
        earliest: UnixMs,
        latest: UnixMs,
    ) -> Vec<AnchoredProfileDistribution> {
        if earliest > latest {
            return Vec::new();
        }

        let visible_starts =
            self.poc_lines
                .visible_starts(self.interval, earliest, latest, &self.profiles);

        visible_starts
            .into_iter()
            .filter_map(|start| {
                self.profiles
                    .get(&start)
                    .map(|profile| AnchoredProfileDistribution {
                        start,
                        end: start.next_bucket(self.interval),
                        distribution: profile.distribution(),
                    })
            })
            .collect()
    }
}

#[derive(Default)]
struct VisibleTradeProfileRow {
    buy_qty: Qty,
    sell_qty: Qty,
    footprint_rows: usize,
}

struct VisibleTradeProfileCache {
    earliest: UnixMs,
    latest: UnixMs,
    price_step: PriceStep,
    rows: BTreeMap<Price, VisibleTradeProfileRow>,
    snapshot: Option<Arc<ProfileDistribution>>,
}

impl VisibleTradeProfileCache {
    fn new(earliest: UnixMs, latest: UnixMs, price_step: PriceStep) -> Self {
        Self {
            earliest,
            latest,
            price_step,
            rows: BTreeMap::new(),
            snapshot: None,
        }
    }

    fn adjust_volume(&mut self, price: Price, buy: Qty, sell: Qty, footprint_rows: isize) {
        if buy.is_zero() && sell.is_zero() && footprint_rows == 0 {
            return;
        }
        let row = self.rows.entry(price).or_default();
        row.buy_qty += buy;
        row.sell_qty += sell;
        // Count footprint entries so zero-volume rows retain full-rebuild semantics.
        row.footprint_rows = row
            .footprint_rows
            .checked_add_signed(footprint_rows)
            .expect("visible profile footprint count underflowed");
        if row.footprint_rows == 0 {
            assert!(row.buy_qty.is_zero() && row.sell_qty.is_zero());
            self.rows.remove(&price);
        }
        self.snapshot = None;
    }

    fn apply_footprint(&mut self, footprint: &KlineTrades, direction: isize) {
        for (&price, group) in &footprint.trades {
            let (buy, sell) = if direction > 0 {
                (group.buy_qty, group.sell_qty)
            } else {
                (Qty::ZERO - group.buy_qty, Qty::ZERO - group.sell_qty)
            };
            self.adjust_volume(price.floor_to_step(self.price_step), buy, sell, direction);
        }
    }

    fn apply_range(
        &mut self,
        series: &TimeSeries<KlineDataPoint>,
        earliest: UnixMs,
        latest: UnixMs,
        direction: isize,
    ) {
        if earliest <= latest {
            for (_, point) in series.datapoints.range(earliest..=latest) {
                self.apply_footprint(&point.footprint, direction);
            }
        }
    }

    fn move_range(
        &mut self,
        series: &TimeSeries<KlineDataPoint>,
        earliest: UnixMs,
        latest: UnixMs,
    ) {
        if earliest > self.earliest {
            self.apply_range(
                series,
                self.earliest,
                self.latest.min(earliest.saturating_sub(1)),
                -1,
            );
        }
        if latest < self.latest {
            self.apply_range(
                series,
                self.earliest.max(latest.saturating_add(1)),
                self.latest,
                -1,
            );
        }
        if earliest < self.earliest {
            self.apply_range(
                series,
                earliest,
                latest.min(self.earliest.saturating_sub(1)),
                1,
            );
        }
        if latest > self.latest {
            self.apply_range(
                series,
                earliest.max(self.latest.saturating_add(1)),
                latest,
                1,
            );
        }
        self.earliest = earliest;
        self.latest = latest;
    }

    fn insert_trades(&mut self, series: &TimeSeries<KlineDataPoint>, trades: &[Trade]) {
        let mut new_rows = BTreeSet::new();
        for run in
            trades.chunk_by(|left, right| series.bar_time(left.time) == series.bar_time(right.time))
        {
            let time = series.bar_time(run[0].time);
            if time < self.earliest || time > self.latest {
                continue;
            }
            let Some(point) = series.datapoints.get(&time) else {
                continue;
            };
            for trade in run {
                let price = trade.price.round_to_step(series.tick_size);
                let new_row =
                    !point.footprint.trades.contains_key(&price) && new_rows.insert((time, price));
                let (buy, sell) = if trade.is_sell {
                    (Qty::ZERO, trade.qty)
                } else {
                    (trade.qty, Qty::ZERO)
                };
                self.adjust_volume(
                    price.floor_to_step(self.price_step),
                    buy,
                    sell,
                    isize::from(new_row),
                );
            }
        }
    }

    fn insert_buckets(&mut self, series: &TimeSeries<KlineDataPoint>, times: &[UnixMs]) {
        for time in times {
            if *time >= self.earliest && *time <= self.latest {
                self.apply_footprint(&series.datapoints[time].footprint, 1);
            }
        }
    }

    fn distribution(&mut self) -> Option<Arc<ProfileDistribution>> {
        if self.rows.is_empty() {
            return None;
        }
        if self.snapshot.is_none() {
            let mut distribution = ProfileDistribution {
                levels: Vec::with_capacity(self.rows.len()),
                price_step: self.price_step,
                ..ProfileDistribution::default()
            };
            for (&price, row) in &self.rows {
                let volume = row.buy_qty + row.sell_qty;
                distribution.max_qty = distribution.max_qty.max(volume);
                if distribution.poc.is_none_or(|poc| {
                    volume > poc.volume || (volume == poc.volume && price > poc.price)
                }) {
                    distribution.poc = Some(PointOfControl {
                        price,
                        volume,
                        status: NPoc::None,
                    });
                }
                distribution.levels.push(ProfileLevel {
                    price,
                    positive_qty: row.buy_qty,
                    negative_qty: row.sell_qty,
                });
            }
            self.snapshot = Some(Arc::new(distribution));
        }
        self.snapshot.clone()
    }
}

/// See `KlineSeries::frame_shared`.
pub struct FrameShared {
    context: std::sync::Arc<indicator_engine::ChartContext>,
    instrument: InstrumentContext,
    inputs: std::sync::Arc<[indicator_engine::SeriesInputValue]>,
}

#[derive(Clone, Copy)]
pub struct KlineSeriesPoint<'a> {
    pub index: usize,
    pub kline: &'a Kline,
    pub footprint: &'a KlineTrades,
}

pub enum KlineSeriesPoints<'a> {
    Time(std::iter::Enumerate<std::collections::btree_map::Values<'a, UnixMs, KlineDataPoint>>),
    Tick(std::iter::Enumerate<std::slice::Iter<'a, TickAccumulation>>),
}

impl<'a> Iterator for KlineSeriesPoints<'a> {
    type Item = KlineSeriesPoint<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Time(iter) => iter.next().map(|(index, point)| KlineSeriesPoint {
                index,
                kline: &point.kline,
                footprint: &point.footprint,
            }),
            Self::Tick(iter) => iter.next().map(|(index, point)| KlineSeriesPoint {
                index,
                kline: &point.kline,
                footprint: &point.footprint,
            }),
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        match self {
            Self::Time(iter) => iter.size_hint(),
            Self::Tick(iter) => iter.size_hint(),
        }
    }
}

impl<'a> DoubleEndedIterator for KlineSeriesPoints<'a> {
    fn next_back(&mut self) -> Option<Self::Item> {
        match self {
            Self::Time(iter) => iter.next_back().map(|(index, point)| KlineSeriesPoint {
                index,
                kline: &point.kline,
                footprint: &point.footprint,
            }),
            Self::Tick(iter) => iter.next_back().map(|(index, point)| KlineSeriesPoint {
                index,
                kline: &point.kline,
                footprint: &point.footprint,
            }),
        }
    }
}

impl<'a> ExactSizeIterator for KlineSeriesPoints<'a> {
    fn len(&self) -> usize {
        match self {
            Self::Time(iter) => iter.len(),
            Self::Tick(iter) => iter.len(),
        }
    }
}

pub struct KlineSeries {
    pub ticker_info: TickerInfo,
    data: PlotData<KlineDataPoint>,
    time_index: Vec<UnixMs>,
    naked_pocs: NakedPocIndex<usize>,
    color: SeriesColor,
    line_width: u8,
    stroke_style: LineStrokeStyle,
    raw_trades: crate::chart::kline::trade_store::TradeStore,
    raw_trade_runs: Vec<Range<usize>>,
    trade_sequence_id: uuid::Uuid,
    open_interest: Option<OpenInterestSeries>,
    trade_time_range: Option<(UnixMs, UnixMs)>,
    recurring_profile_caches: BTreeMap<Timeframe, RecurringProfileCache>,
    visible_profile_cache: Option<VisibleTradeProfileCache>,
    big_trades_cache: Option<BigTradesCache>,
    /// VAYNEX: candles of recently left time frames, so switching back is instant.
    basis_cache: Vec<(Timeframe, PlotData<KlineDataPoint>)>,
    /// VAYNEX: what this series took of other venues' trades (merged gold footprint).
    pub venue_span: crate::chart::venue_span::VenueSpan,
}

/// How many other time frames a series keeps for an instant switch (left-behind ones and
/// the top-bar time frames prefetched in the background).
const BASIS_CACHE_LEN: usize = 10;

/// Candles prefetched for a time frame that has not been opened yet (one exchange page).
pub const PREFETCH_BARS: i64 = 500;

impl KlineSeries {
    pub fn bar_unit_window(
        &self,
        x_axis: XAxis,
        min_x_unit: i64,
        max_x_unit: i64,
    ) -> BarUnitWindow {
        let (start_index, end_index) = match x_axis {
            XAxis::Time { .. } => {
                let Some((earliest, latest)) = x_axis
                    .bucket_start(min_x_unit)
                    .zip(x_axis.bucket_end(max_x_unit))
                else {
                    return BarUnitWindow::from_units(Vec::new(), 0);
                };
                let range = self.time_index_range(earliest, latest);
                (range.start, range.end)
            }
            XAxis::Tick { .. } => {
                let point_count = self.point_count();
                let point_count_i64 = i64::try_from(point_count).unwrap_or(i64::MAX);
                let start = min_x_unit
                    .saturating_add(point_count_i64.saturating_sub(1))
                    .max(0);
                let end = max_x_unit
                    .saturating_add(point_count_i64)
                    .min(point_count_i64);
                (
                    usize::try_from(start)
                        .unwrap_or(point_count)
                        .min(point_count),
                    usize::try_from(end).unwrap_or(point_count).min(point_count),
                )
            }
        };

        let values = (start_index..end_index)
            .filter_map(|index| match x_axis {
                XAxis::Time { .. } => self
                    .time_at_index(index)
                    .map(|time| x_axis.unit_from_time(time)),
                XAxis::Tick { .. } => {
                    let point_count = self.point_count();
                    let from_latest = point_count.saturating_sub(1).saturating_sub(index) as u64;
                    Some(x_axis.unit_from_tick(TickIndex::from_u64(from_latest)))
                }
            })
            .collect();

        BarUnitWindow::from_units(values, start_index)
    }

    pub fn bar_at_or_before_unit(&self, x_axis: XAxis, target_unit: i64) -> Option<&Kline> {
        match x_axis {
            XAxis::Time { .. } => {
                let bucket_end = x_axis.bucket_end(target_unit)?;
                self.bar_at_or_before_time(bucket_end)
            }
            XAxis::Tick { .. } => {
                let point_count = self.point_count();
                let from_latest = x_axis
                    .tick_from_unit(target_unit)
                    .map(|index| index.as_u64())
                    .and_then(|index| usize::try_from(index).ok())
                    .unwrap_or_default();
                let index = point_count.checked_sub(from_latest.checked_add(1)?)?;
                self.point_at(index).map(|point| point.kline)
            }
        }
    }

    pub fn bar_unit_at_index(&self, axis: XAxis, point_index: usize) -> Option<i64> {
        if point_index >= self.point_count() {
            return None;
        }
        match axis {
            XAxis::Time { .. } => self
                .time_at_index(point_index)
                .map(|time| axis.unit_from_time(time)),
            XAxis::Tick { .. } => Some(
                axis.unit_from_tick(TickIndex::from_u64(
                    self.point_count()
                        .saturating_sub(1)
                        .saturating_sub(point_index) as u64,
                )),
            ),
        }
    }

    pub fn bar_index_at_or_before_unit(&self, axis: XAxis, target_unit: i64) -> Option<usize> {
        match axis {
            XAxis::Time { .. } => self.bar_index_at_or_before_time(axis.bucket_end(target_unit)?),
            XAxis::Tick { .. } => {
                let from_latest = axis
                    .tick_from_unit(target_unit)
                    .and_then(|index| usize::try_from(index.as_u64()).ok())
                    .unwrap_or_default();
                self.point_count().checked_sub(from_latest.checked_add(1)?)
            }
        }
    }

    pub fn new_with_basis(
        ticker_info: TickerInfo,
        color: SeriesColor,
        basis: Basis,
        tick_size: PriceStep,
    ) -> Self {
        Self {
            ticker_info,
            data: empty_plot_data_with_trades(
                Price::min_tick_units(ticker_info.min_ticksize),
                basis,
                tick_size,
                &[],
                ticker_info.exchange().trading_day(),
            ),
            time_index: Vec::new(),
            naked_pocs: NakedPocIndex::default(),
            color,
            line_width: MIN_LINE_WIDTH,
            stroke_style: LineStrokeStyle::Solid,
            raw_trades: Default::default(),
            raw_trade_runs: Vec::new(),
            trade_sequence_id: uuid::Uuid::new_v4(),
            open_interest: None,
            trade_time_range: None,
            recurring_profile_caches: BTreeMap::new(),
            visible_profile_cache: None,
            big_trades_cache: None,
            basis_cache: Vec::new(),
            venue_span: Default::default(),
        }
    }

    pub fn color(&self) -> SeriesColor {
        self.color
    }

    pub fn basis(&self) -> Basis {
        self.data.basis()
    }

    pub fn tick_size(&self) -> PriceStep {
        self.data.tick_size()
    }

    pub fn point_count(&self) -> usize {
        self.data.len()
    }

    pub fn time_index_range(&self, earliest: UnixMs, latest: UnixMs) -> Range<usize> {
        if earliest > latest {
            return 0..0;
        }

        self.time_index.partition_point(|time| *time < earliest)
            ..self.time_index.partition_point(|time| *time <= latest)
    }

    pub fn klines_in_range(&self, start: UnixMs, end: UnixMs) -> Vec<Kline> {
        if start >= end {
            return Vec::new();
        }
        let latest = end.saturating_sub(1);
        let indices = self.time_index_range(start, latest);
        let mut bars = Vec::with_capacity(indices.len());
        self.for_each_point_in_range(indices, Some((start, latest)), |point| {
            bars.push(*point.kline);
        });
        bars
    }

    pub fn points(&self) -> KlineSeriesPoints<'_> {
        match &self.data {
            PlotData::TimeBased(series) => {
                KlineSeriesPoints::Time(series.datapoints.values().enumerate())
            }
            PlotData::TickBased(series) => {
                KlineSeriesPoints::Tick(series.datapoints.iter().enumerate())
            }
        }
    }

    fn bar_at_or_before_time(&self, time: UnixMs) -> Option<&Kline> {
        let PlotData::TimeBased(series) = &self.data else {
            return None;
        };
        series
            .datapoints
            .range(..=time)
            .next_back()
            .map(|(_, point)| &point.kline)
    }

    fn bar_index_at_or_before_time(&self, time: UnixMs) -> Option<usize> {
        matches!(&self.data, PlotData::TimeBased(_))
            .then(|| {
                self.time_index
                    .partition_point(|candidate| *candidate <= time)
            })
            .and_then(|index| index.checked_sub(1))
    }

    pub fn point_at(&self, index: usize) -> Option<KlineSeriesPoint<'_>> {
        match &self.data {
            PlotData::TimeBased(series) => self
                .time_index
                .get(index)
                .and_then(|time| series.datapoints.get(time))
                .map(|point| KlineSeriesPoint {
                    index,
                    kline: &point.kline,
                    footprint: &point.footprint,
                }),
            PlotData::TickBased(series) => {
                series.datapoints.get(index).map(|point| KlineSeriesPoint {
                    index,
                    kline: &point.kline,
                    footprint: &point.footprint,
                })
            }
        }
    }

    pub fn for_each_point_in_range<F>(
        &self,
        point_range: Range<usize>,
        time_range: Option<(UnixMs, UnixMs)>,
        mut f: F,
    ) where
        F: FnMut(KlineSeriesPoint<'_>),
    {
        let end = point_range.end.min(self.point_count());
        if point_range.start >= end {
            return;
        }

        match &self.data {
            PlotData::TimeBased(series) => {
                let Some((start_time, end_time)) = time_range else {
                    return;
                };
                for (index, (_, point)) in
                    (point_range.start..end).zip(series.datapoints.range(start_time..=end_time))
                {
                    f(KlineSeriesPoint {
                        index,
                        kline: &point.kline,
                        footprint: &point.footprint,
                    });
                }
            }
            PlotData::TickBased(series) => {
                for (offset, point) in series.datapoints[point_range.start..end].iter().enumerate()
                {
                    f(KlineSeriesPoint {
                        index: point_range.start + offset,
                        kline: &point.kline,
                        footprint: &point.footprint,
                    });
                }
            }
        }
    }

    pub fn first_point(&self) -> Option<KlineSeriesPoint<'_>> {
        self.points().next()
    }

    pub fn latest_point(&self) -> Option<KlineSeriesPoint<'_>> {
        self.points().next_back()
    }

    pub fn committed_points(&self) -> impl Iterator<Item = KlineSeriesPoint<'_>> {
        self.points().take(self.point_count().saturating_sub(1))
    }

    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    pub fn max_cluster_qty_in_point_range(
        &self,
        cluster_kind: ClusterKind,
        point_range: Range<usize>,
        lowest: Price,
        highest: Price,
    ) -> Qty {
        if lowest > highest {
            return Qty::ZERO;
        }

        let point_count = self.point_count();
        let start = point_range.start.min(point_count);
        let end = point_range.end.min(point_count);
        if start >= end {
            return Qty::ZERO;
        }

        match &self.data {
            PlotData::TimeBased(series) => {
                let Some(first_time) = self.time_index.get(start).copied() else {
                    return Qty::ZERO;
                };
                let Some(last_time) = self.time_index.get(end - 1).copied() else {
                    return Qty::ZERO;
                };
                series.max_qty_ts_range(cluster_kind, first_time, last_time, highest, lowest)
            }
            PlotData::TickBased(series) => {
                let reverse_start = point_count - end;
                let reverse_end = point_count - start;
                series.max_qty_idx_range(
                    cluster_kind,
                    reverse_start,
                    reverse_end - 1,
                    highest,
                    lowest,
                )
            }
        }
    }

    pub fn trade_sequence_id(&self) -> uuid::Uuid {
        self.trade_sequence_id
    }

    pub fn set_aggregation_basis(&mut self, basis: Basis, preserve_raw_trades: bool) {
        let preserve_raw_trades = preserve_raw_trades && self.basis().is_time() == basis.is_time();
        // only a tick -> tick switch rebuilds from the trades (time frames keep their own
        // footprints and refill from the store below)
        let raw_trades = if preserve_raw_trades && !basis.is_time() {
            self.raw_trades.to_vec(0..self.raw_trades.len())
        } else {
            Vec::new()
        };
        let fresh = empty_plot_data_with_trades(
            Price::min_tick_units(self.ticker_info.min_ticksize),
            basis,
            self.tick_size(),
            &raw_trades,
            self.ticker_info.exchange().trading_day(),
        );
        let previous = std::mem::replace(&mut self.data, fresh);
        if preserve_raw_trades {
            self.restore_or_stash_basis(previous, basis);
        } else {
            self.basis_cache.clear();
        }
        if !preserve_raw_trades {
            self.raw_trades.clear();
            self.raw_trade_runs.clear();
            self.trade_sequence_id = uuid::Uuid::new_v4();
            self.reset_big_trades_cache();
        }
        self.time_index.clear();
        // a candle set restored from the switch-back cache needs its time index rebuilt
        if let PlotData::TimeBased(series) = &self.data {
            self.time_index.extend(series.datapoints.keys().copied());
        }
        // ... and its footprints refilled from the trades held now (restored candles carry
        // none, so trades that arrived while another time frame was shown are not lost)
        if preserve_raw_trades && !self.time_index.is_empty() && !self.raw_trades.is_empty() {
            let times = self.time_index.clone();
            self.backfill_new_buckets(&times);
        }
        self.clear_profile_caches();
        self.trade_time_range = calculate_trade_time_range(&self.raw_trades);
        self.open_interest = None;
        self.reset_venue_trades();
        self.rebuild_footprint_pocs();
    }

    /// Keep the candles of the time frame being left, and reuse the cached candles of the
    /// target time frame when they are still live: their newest candle must be the one
    /// forming right now, so no closed candle is missing between the cache and the stream.
    /// Older caches are dropped and the chart loads normally.
    fn restore_or_stash_basis(&mut self, previous: PlotData<KlineDataPoint>, basis: Basis) {
        if let PlotData::TimeBased(series) = &previous
            && !series.datapoints.is_empty()
        {
            let interval = series.interval;
            self.basis_cache.retain(|(tf, _)| *tf != interval);
            self.basis_cache.push((interval, previous));
            if self.basis_cache.len() > BASIS_CACHE_LEN {
                self.basis_cache.remove(0);
            }
        }

        let Basis::Time(target) = basis else {
            return;
        };
        let Some(pos) = self.basis_cache.iter().position(|(tf, _)| *tf == target) else {
            return;
        };
        let (_, cached) = self.basis_cache.remove(pos);
        if basis_cache_is_live(&cached, target, UnixMs::now(), self.tick_size())
            && let PlotData::TimeBased(series) = &cached
        {
            // candles only: footprints are rebuilt from the raw trades by the caller
            let klines = series
                .datapoints
                .values()
                .map(|point| point.kline)
                .collect::<Vec<_>>();
            self.data = PlotData::TimeBased(TimeSeries::<KlineDataPoint>::new(
                target,
                self.tick_size(),
                &klines,
            ));
        }
    }

    /// Where a background prefetch for `timeframe` should start, or `None` when its cached
    /// candles are live (newest candle is the forming one) or it is the shown time frame.
    pub fn basis_cache_prefetch_from(&self, timeframe: Timeframe, now: UnixMs) -> Option<UnixMs> {
        if !self.basis().is_time() || self.basis() == Basis::Time(timeframe) {
            return None;
        }
        let cached = self
            .basis_cache
            .iter()
            .find(|(tf, _)| *tf == timeframe)
            .map(|(_, data)| data);
        match cached {
            Some(data) if basis_cache_is_live(data, timeframe, now, self.tick_size()) => None,
            // refresh from the newest cached candle: it may have closed since
            Some(PlotData::TimeBased(series)) if series.tick_size == self.tick_size() => {
                series.datapoints.keys().next_back().copied().or_else(|| {
                    Some(
                        now.floor_to(timeframe)
                            .offset_by_timeframe(timeframe, -PREFETCH_BARS),
                    )
                })
            }
            _ => Some(
                now.floor_to(timeframe)
                    .offset_by_timeframe(timeframe, -PREFETCH_BARS),
            ),
        }
    }

    /// Stores prefetched candles of a time frame that is not shown, so switching to it is
    /// instant. `klines` must reach the forming candle; older pages merge into the cache.
    pub fn insert_basis_cache_klines(&mut self, timeframe: Timeframe, klines: &[Kline]) {
        if klines.is_empty() || self.basis() == Basis::Time(timeframe) {
            return;
        }
        let tick_size = self.tick_size();
        let pos = self.basis_cache.iter().position(|(tf, data)| {
            *tf == timeframe
                && matches!(data, PlotData::TimeBased(series) if series.tick_size == tick_size)
        });
        match pos {
            Some(pos) => {
                if let PlotData::TimeBased(series) = &mut self.basis_cache[pos].1 {
                    series.insert_klines(klines);
                }
            }
            None => {
                self.basis_cache.retain(|(tf, _)| *tf != timeframe);
                self.basis_cache.push((
                    timeframe,
                    PlotData::TimeBased(TimeSeries::<KlineDataPoint>::new(
                        timeframe, tick_size, klines,
                    )),
                ));
                if self.basis_cache.len() > BASIS_CACHE_LEN {
                    self.basis_cache.remove(0);
                }
            }
        }
    }

    /// Live trades move the forming candle of every cached time frame too, so a prefetched
    /// chart shows the current price the moment it is opened.
    fn update_cached_forming_candles(&mut self, trades: &[Trade]) {
        for (_, data) in &mut self.basis_cache {
            let PlotData::TimeBased(series) = data else {
                continue;
            };
            let interval = series.interval;
            let Some((&latest, point)) = series.datapoints.iter_mut().next_back() else {
                continue;
            };
            for trade in trades {
                if trade.time.floor_to(interval) != latest {
                    continue;
                }
                let kline = &mut point.kline;
                kline.close = trade.price;
                kline.high = kline.high.max(trade.price);
                kline.low = kline.low.min(trade.price);
            }
        }
    }

    pub fn has_directional_volume(&self, trade_data_enabled: bool) -> bool {
        self.points().any(|point| {
            point.kline.volume.is_directional()
                || (trade_data_enabled && point.footprint.trade_summary().is_some())
        })
    }

    fn indicator_chart_frame(
        &self,
        index: usize,
        time: UnixMs,
        trade_data_enabled: bool,
    ) -> ChartFrame {
        let point = match self.basis() {
            Basis::Time(_) => match &self.data {
                PlotData::TimeBased(series) => series
                    .datapoints
                    .get(&time)
                    .map(|point| (&point.kline, &point.footprint)),
                PlotData::TickBased(_) => None,
            },
            Basis::Tick(_) | Basis::Event(_) => self
                .point_at(index)
                .map(|point| (point.kline, point.footprint)),
        };
        let footprint = point.as_ref().map(|(_, footprint)| *footprint);
        let trade = trade_data_enabled
            .then(|| self.trade_totals(footprint))
            .flatten();
        let trade_buy_qty = trade.map_or(0.0, |trade| trade.buy_qty);
        let trade_sell_qty = trade.map_or(0.0, |trade| trade.sell_qty);
        let (buy_qty, sell_qty, directional_volume_available) = point
            .as_ref()
            .and_then(|(kline, _)| kline.volume.buy_sell())
            .map(|(buy, sell)| (buy.to_f64(), sell.to_f64(), true))
            .unwrap_or((trade_buy_qty, trade_sell_qty, trade.is_some()));
        ChartFrame {
            open: point.as_ref().map(|(kline, _)| kline.open.to_f64()),
            high: point.as_ref().map(|(kline, _)| kline.high.to_f64()),
            low: point.as_ref().map(|(kline, _)| kline.low.to_f64()),
            close: point.as_ref().map(|(kline, _)| kline.close.to_f64()),
            volume: point
                .as_ref()
                .map(|(kline, _)| kline.volume.total().to_f64()),
            directional_volume_available,
            buy_qty,
            sell_qty,
            trade,
        }
    }

    fn indicator_frame_basis(&self) -> TimeOrTick {
        match self.basis() {
            Basis::Time(_) => TimeOrTick::Time,
            Basis::Tick(_) | Basis::Event(_) => TimeOrTick::Tick,
        }
    }

    fn trade_totals(&self, footprint: Option<&KlineTrades>) -> Option<TradeAggregate> {
        let summary = footprint?.trade_summary()?;
        Some(TradeAggregate {
            wick: footprint?.wick_flow(),
            buy_qty: summary.buy_qty.to_f64(),
            sell_qty: summary.sell_qty.to_f64(),
            buy_count: summary.buy_count,
            sell_count: summary.sell_count,
        })
    }

    /// What every frame of the chart says the same: worked out once for all its bars.
    pub fn frame_shared(&self) -> FrameShared {
        FrameShared {
            context: self.chart_context(),
            instrument: InstrumentContext {
                min_tick: Some(self.ticker_info.min_ticksize.as_f64()),
                key: crate::htf_key(&self.ticker_info),
                asset: crate::asset_code(&self.ticker_info),
            },
            inputs: Vec::new().into(),
        }
    }

    pub fn indicator_frame(
        &self,
        shared: &FrameShared,
        index: usize,
        time: UnixMs,
        open_interest: Option<f64>,
        trade_data_enabled: bool,
    ) -> IndicatorFrame {
        let chart = self.indicator_chart_frame(index, time, trade_data_enabled);
        let context = std::sync::Arc::clone(&shared.context);
        let gold_levels = if context.interval_ms == 60000
            && chart.trade.is_some_and(|t| t.wick[10].is_some())
            && context.ticker.contains("XAUUSD_CFD")
        {
            match &self.data {
                PlotData::TimeBased(series) => series
                    .datapoints
                    .get(&time)
                    .map(|p| p.footprint.gold_levels()),
                _ => None,
            }
        } else {
            None
        };
        let minute = context.interval_ms == 60_000;
        let gold_flow = (trade_data_enabled
            && (minute || context.interval_ms == 300_000)
            && context.ticker.contains("XAUUSD_CFD"))
        .then(|| match &self.data {
            PlotData::TimeBased(series) => series.datapoints.get(&time).and_then(|p| {
                let k = &p.kline;
                p.footprint
                    .gold_flow([k.open, k.high, k.low, k.close], minute)
            }),
            _ => None,
        })
        .flatten();
        IndicatorFrame {
            gold_flow,
            gold_levels,
            gold_setup: [0.; 6],
            venue: self.venue_volume_at(time),
            index,
            time: time.as_u64() as i64,
            basis: self.indicator_frame_basis(),
            instrument: shared.instrument.clone(),
            chart,
            open_interest,
            series_inputs: std::sync::Arc::clone(&shared.inputs),
            context: Some(context),
        }
    }

    /// What other gold venues traded in the bar at `time`, for the volume and CVD indicators
    /// (`venue_span::in_volume`).
    fn venue_volume_at(&self, time: UnixMs) -> [f64; 2] {
        let PlotData::TimeBased(series) = &self.data else {
            return [0.0; 2];
        };
        if series.interval.to_milliseconds() > crate::chart::venue_span::MAX_VOLUME_FRAME_MS
            || !crate::chart::venue_span::in_volume()
        {
            return [0.0; 2];
        }
        series
            .datapoints
            .get(&time)
            .map_or([0.0; 2], |point| point.footprint.venue_volume())
    }

    /// Chart facts for Pine scripts (time frame, ticker, newest bar).
    fn chart_context(&self) -> std::sync::Arc<indicator_engine::ChartContext> {
        let last_index = self.point_count().saturating_sub(1);
        let last_time = self
            .time_at_index(last_index)
            .map_or(0, |t| t.as_u64() as i64);
        let interval_ms = match self.basis() {
            Basis::Time(timeframe) => timeframe.to_milliseconds(),
            _ => 0,
        };
        std::sync::Arc::new(indicator_engine::ChartContext {
            ticker: self.ticker_info.ticker.to_string(),
            exchange: format!("{:?}", self.ticker_info.exchange()).to_uppercase(),
            interval_ms,
            last_index,
            last_time,
            visible: None,
            settled_since: self.venue_span.settled_since,
        })
    }

    pub fn set_color(&mut self, color: iced_core::Color) -> bool {
        self.set_series_color(SeriesColor::Custom(color))
    }

    pub fn set_series_color(&mut self, color: SeriesColor) -> bool {
        if self.color == color {
            return false;
        }

        self.color = color;
        true
    }

    pub fn line_width(&self) -> u8 {
        self.line_width
    }

    pub fn stroke_style(&self) -> LineStrokeStyle {
        self.stroke_style
    }

    pub fn set_line_width(&mut self, width: u8) -> bool {
        let width = width.clamp(MIN_LINE_WIDTH, MAX_LINE_WIDTH);
        if self.line_width == width {
            return false;
        }
        self.line_width = width;
        true
    }

    pub fn set_stroke_style(&mut self, stroke_style: LineStrokeStyle) -> bool {
        if self.stroke_style == stroke_style {
            return false;
        }
        self.stroke_style = stroke_style;
        true
    }

    pub fn time_at_index(&self, index: usize) -> Option<UnixMs> {
        match self.basis() {
            Basis::Time(_) => self.time_index.get(index).copied(),
            Basis::Tick(_) | Basis::Event(_) => self.point_at(index).map(|point| point.kline.time),
        }
    }

    fn index_snapshot(&self, klines: &[Kline]) -> KlineIndexSnapshot {
        let count = self.point_count();
        let first = self.first_point().map(|point| point.kline.time);
        let last = self.latest_point().map(|point| point.kline.time);
        let pure_prefix = first.is_some_and(|first| {
            klines.iter().any(|kline| kline.time < first)
                && klines
                    .iter()
                    .all(|kline| kline.time < first || self.contains_time(kline.time))
        });
        let pure_tail = last.is_some_and(|last| {
            klines.iter().any(|kline| kline.time > last)
                && klines
                    .iter()
                    .all(|kline| kline.time > last || self.contains_time(kline.time))
        });
        let all_existing =
            !pure_prefix && !pure_tail && klines.iter().all(|kline| self.contains_time(kline.time));
        let previous_times = (count > 0 && !pure_prefix && !pure_tail && !all_existing)
            .then(|| self.points().map(|point| point.kline.time).collect());

        KlineIndexSnapshot {
            count,
            pure_prefix,
            pure_tail,
            previous_times,
        }
    }

    fn index_change_since(&self, snapshot: KlineIndexSnapshot) -> KlineIndexChange {
        let count = self.point_count();
        if count <= snapshot.count || snapshot.count == 0 {
            return KlineIndexChange::None;
        }

        let inserted = count - snapshot.count;
        if snapshot.pure_prefix {
            return KlineIndexChange::Prefix(inserted);
        }
        if snapshot.pure_tail {
            return KlineIndexChange::None;
        }

        let Some(previous_times) = snapshot.previous_times else {
            return KlineIndexChange::None;
        };
        let mut previous_index = 0;
        let current_indices = self
            .points()
            .map(|point| point.kline.time)
            .map(|time| {
                while previous_index < previous_times.len() && previous_times[previous_index] < time
                {
                    previous_index += 1;
                }
                if previous_index < previous_times.len() && previous_times[previous_index] == time {
                    Some(previous_index)
                } else {
                    None
                }
            })
            .collect();

        KlineIndexChange::Explicit(current_indices)
    }

    fn contains_time(&self, time: UnixMs) -> bool {
        match &self.data {
            PlotData::TimeBased(series) => series.datapoints.contains_key(&time),
            PlotData::TickBased(_) => false,
        }
    }

    pub fn insert_klines(&mut self, klines: &[Kline], basis: Basis) -> Option<KlineUpdate> {
        if klines.is_empty() {
            return None;
        }
        if self.basis() != basis {
            self.set_aggregation_basis(basis, false);
        }
        let index_snapshot = self.index_snapshot(klines);

        let report = match &mut self.data {
            PlotData::TimeBased(series) => series.insert_klines_report(klines),
            PlotData::TickBased(_) => {
                return Some(KlineUpdate {
                    scope: IndicatorUpdateScope::Full,
                    index_change: KlineIndexChange::None,
                });
            }
        }?;

        self.insert_time_index_entries(&report.inserted_timestamps);

        self.backfill_new_buckets(&report.inserted_timestamps);

        let scope = match report.ordered_change {
            crate::aggr::time::OrderedChange::Tail { from } => {
                let start = self.time_index(from).unwrap_or(0);
                self.update_footprint_pocs(start..self.point_count());
                IndicatorUpdateScope::From(start.saturating_sub(1))
            }
            crate::aggr::time::OrderedChange::Rebuild => {
                self.rebuild_footprint_pocs();
                IndicatorUpdateScope::Full
            }
        };

        Some(KlineUpdate {
            scope,
            index_change: self.index_change_since(index_snapshot),
        })
    }

    /// Missing candle intervals within an aligned, half-open time range.
    pub fn missing_kline_ranges(&self, start: UnixMs, end: UnixMs) -> Vec<(UnixMs, UnixMs)> {
        let Basis::Time(timeframe) = self.basis() else {
            return Vec::new();
        };
        if start >= end {
            return Vec::new();
        }

        let indices = self.time_index_range(start, end.saturating_sub(1));
        let mut ranges = Vec::new();
        let mut cursor = start;
        for &time in &self.time_index[indices] {
            if cursor < time {
                ranges.push((cursor, time));
            }
            cursor = time.offset_by_timeframe(timeframe, 1).min(end);
        }
        if cursor < end {
            ranges.push((cursor, end));
        }
        ranges
    }

    pub(crate) fn newest_kline_gaps(
        &self,
        earliest: UnixMs,
        latest: UnixMs,
        eligible: impl Fn(UnixMs, UnixMs) -> bool,
        limit: usize,
    ) -> Vec<(UnixMs, UnixMs)> {
        let sessions = AxisSessions::for_ticker(&self.ticker_info.ticker);
        match &self.data {
            PlotData::TimeBased(series) => series.newest_kline_gaps(
                earliest,
                latest,
                |time| !sessions.scheduled_closed(series.interval, time),
                eligible,
                limit,
            ),
            PlotData::TickBased(_) => Vec::new(),
        }
    }

    pub fn update_latest_kline(&mut self, kline: &Kline, basis: Basis) -> Option<KlineUpdate> {
        if self.basis() != basis {
            self.set_aggregation_basis(basis, false);
        }
        let index_snapshot = self.index_snapshot(std::slice::from_ref(kline));
        let previous_kline = self.latest_point().map(|point| *point.kline);
        let previous_latest = previous_kline.map(|kline| kline.time);
        let previous_len = self.point_count();
        let mut inserted_new_bucket = false;

        let scope = match (&mut self.data, previous_latest) {
            (PlotData::TimeBased(series), None) => {
                let report = series.insert_klines_report(std::slice::from_ref(kline));
                inserted_new_bucket = report
                    .as_ref()
                    .is_some_and(|report| report.inserted_timestamps.contains(&kline.time));
                Some(IndicatorUpdateScope::From(0))
            }
            (PlotData::TimeBased(series), Some(latest)) if kline.time >= latest => {
                let report = series.insert_klines_report(std::slice::from_ref(kline));
                inserted_new_bucket = report
                    .as_ref()
                    .is_some_and(|report| report.inserted_timestamps.contains(&kline.time));
                Some(IndicatorUpdateScope::From(if kline.time > latest {
                    previous_len
                } else {
                    previous_len.saturating_sub(1)
                }))
            }
            (PlotData::TimeBased(series), Some(_)) => {
                let report = series.insert_klines_report(std::slice::from_ref(kline));
                inserted_new_bucket = report
                    .as_ref()
                    .is_some_and(|report| report.inserted_timestamps.contains(&kline.time));
                Some(IndicatorUpdateScope::Full)
            }
            (PlotData::TickBased(_), _) => None,
        }?;

        if inserted_new_bucket {
            self.insert_time_index_entries(std::slice::from_ref(&kline.time));
        }

        if inserted_new_bucket {
            self.backfill_new_buckets(std::slice::from_ref(&kline.time));
        }

        match previous_kline {
            Some(previous) if kline.time < previous.time => self.rebuild_footprint_pocs(),
            Some(previous) if kline.time == previous.time => {
                let step = self.tick_size();
                let previous_low = previous.low.round_to_step(step);
                let previous_high = previous.high.round_to_step(step);
                let low = kline.low.round_to_step(step);
                let high = kline.high.round_to_step(step);
                if low > previous_low || high < previous_high {
                    self.rebuild_footprint_pocs();
                } else if (low, high) != (previous_low, previous_high) {
                    self.update_footprint_pocs(previous_len.saturating_sub(1)..self.point_count());
                }
            }
            _ => self.update_footprint_pocs(previous_len..self.point_count()),
        }

        Some(KlineUpdate {
            scope,
            index_change: self.index_change_since(index_snapshot),
        })
    }

    pub fn indicator_source_index_for_visual(&self, visual_index: usize) -> Option<usize> {
        (visual_index < self.point_count()).then_some(visual_index)
    }

    pub(crate) fn insert_event_history(&mut self, trades: &[Trade]) {
        let PlotData::TickBased(previous) = &self.data else {
            return;
        };
        let mut ordered = self.raw_trades.to_vec(0..self.raw_trades.len());
        ordered.extend_from_slice(trades);
        // Keep exchange order for distinct trades stamped with the same millisecond.
        ordered.sort_by_key(|t| t.time);
        let aggr = TickAggr::new(
            previous.basis,
            previous.tick_size,
            Price::min_tick_units(self.ticker_info.min_ticksize),
            &ordered,
        );
        self.raw_trades.clear();
        self.raw_trades.extend_from_slice(&ordered);
        self.data = PlotData::TickBased(aggr);
        self.trade_sequence_id = uuid::Uuid::new_v4();
        merge_trade_time_range(&mut self.trade_time_range, trades);
        self.recurring_profile_caches.clear();
        self.update_footprint_pocs(0..self.point_count());
    }

    pub fn insert_tick_trades(&mut self, trades: &[Trade]) -> IndicatorUpdateScope {
        if !matches!(self.data, PlotData::TickBased(_)) {
            return IndicatorUpdateScope::From(self.point_count());
        }
        if trades.is_empty() {
            return IndicatorUpdateScope::From(self.point_count());
        }
        merge_trade_time_range(&mut self.trade_time_range, trades);
        self.append_raw_trades(trades);
        self.fold_big_trades_cache();
        self.recurring_profile_caches.clear();
        let PlotData::TickBased(tick_aggr) = &mut self.data else {
            unreachable!("tick basis checked above");
        };
        let first_updated = tick_aggr
            .insert_trades(trades)
            .unwrap_or(self.point_count());
        self.update_footprint_pocs(first_updated..self.point_count());
        IndicatorUpdateScope::From(first_updated)
    }

    pub fn insert_time_trades(&mut self, trades: &[Trade]) -> IndicatorUpdateScope {
        self.insert_time_trade_batch(trades, true)
    }

    /// VAYNEX: drops the other venues' trades (they are read again from the store).
    pub fn reset_venue_trades(&mut self) {
        self.venue_span.reset();
        self.clear_venue_trades();
    }

    /// Drops the trades alone: a fresh load is about to replace them.
    pub fn clear_venue_trades(&mut self) {
        self.clear_venue_trades_in(0, u64::MAX);
    }

    /// The same for the bars that start in `from..=to`.
    pub fn clear_venue_trades_in(&mut self, from: u64, to: u64) {
        let mut had = false;
        if let PlotData::TimeBased(series) = &mut self.data {
            for (_, point) in series
                .datapoints
                .range_mut(UnixMs::new(from)..=UnixMs::new(to))
            {
                if point.footprint.clear_venue_trades() {
                    point.footprint.poc = None;
                    point.footprint.calculate_poc();
                    had = true;
                }
            }
        }
        if had {
            self.rebuild_footprint_pocs();
        }
    }

    /// VAYNEX: trades of other venues (the merged gold footprint), for the footprint's shown
    /// rows, its POC and the volume / CVD indicators (`venue_volume_at`) only. Each goes to a candle that exists, its price held inside that
    /// candle's low..high. Candles, raw trades, profiles and the other indicators keep the chart's
    /// own market (the Gold Plans need Binance's unbroken trade IDs). How many were added, and the
    /// index of the first closed bar among them.
    pub fn insert_venue_trades(&mut self, trades: &[Trade]) -> (usize, Option<usize>) {
        let PlotData::TimeBased(series) = &mut self.data else {
            return (0, None);
        };
        let (interval, day, step) = (series.interval, series.trading_day, series.tick_size);
        let mut added = 0;
        let mut touched: BTreeMap<UnixMs, Option<PointOfControl>> = BTreeMap::new();
        for trade in trades {
            let bucket = trade.time.floor_to_in(interval, day);
            let Some(point) = series.datapoints.get_mut(&bucket) else {
                continue;
            };
            let (low, high) = (point.kline.low, point.kline.high);
            if low > high || trade.qty <= Qty::ZERO {
                continue;
            }
            touched.entry(bucket).or_insert(point.footprint.poc);
            let price = trade.price.max(low).min(high);
            point
                .footprint
                .add_venue_trade(&Trade { price, ..*trade }, step);
            added += 1;
        }
        (added, self.venue_trades_added(touched))
    }

    /// The same for a load grouped by bars already (`VenueBars::gather`).
    pub fn insert_venue_bars(&mut self, load: VenueBars) -> (usize, Option<usize>) {
        let PlotData::TimeBased(series) = &mut self.data else {
            return (0, None);
        };
        let step = series.tick_size;
        let mut added = 0;
        let mut touched: BTreeMap<UnixMs, Option<PointOfControl>> = BTreeMap::new();
        for (time, count, bar) in load.into_bars(series.interval) {
            let Some(point) = series.datapoints.get_mut(&time) else {
                continue;
            };
            let (low, high) = (point.kline.low, point.kline.high);
            if low > high {
                continue;
            }
            touched.entry(time).or_insert(point.footprint.poc);
            point.footprint.add_venue_bar(bar, low, high, step);
            added += count;
        }
        (added, self.venue_trades_added(touched))
    }

    /// The POCs of the bars that took other venues' trades (with the POC each had before).
    /// Returns the index of the first closed one.
    fn venue_trades_added(
        &mut self,
        touched: BTreeMap<UnixMs, Option<PointOfControl>>,
    ) -> Option<usize> {
        let PlotData::TimeBased(series) = &mut self.data else {
            return None;
        };
        let first = touched.keys().next().copied();
        let mut changed = BTreeMap::new();
        for (time, previous) in touched {
            let Some(point) = series.datapoints.get_mut(&time) else {
                continue;
            };
            point.footprint.calculate_poc();
            let price = previous.map(|poc| poc.price);
            if price == point.footprint.poc_price() {
                if let Some(previous) = previous {
                    point.footprint.set_poc_status(previous.status);
                }
            } else {
                changed.insert(time, price);
            }
        }
        self.update_changed_footprint_pocs(&changed);
        first.and_then(|time| {
            let index = self.time_index.partition_point(|t| *t < time);
            (index + 1 < self.time_index.len()).then_some(index)
        })
    }

    pub(super) fn insert_historical_time_trades(&mut self, trades: &[Trade]) {
        self.insert_time_trade_batch(trades, false);
    }

    pub(super) fn set_calendar_footprint(
        &mut self,
        start: UnixMs,
        mut footprint: KlineTrades,
    ) -> bool {
        let PlotData::TimeBased(series) = &mut self.data else {
            return false;
        };
        if !series.interval.is_calendar() {
            return false;
        }
        let Some(point) = series.datapoints.get_mut(&start) else {
            return false;
        };
        let previous = point.poc_price();
        footprint.keep_venue_trades(&mut point.footprint);
        footprint.regroup(series.tick_size);
        point.footprint = footprint;
        self.visible_profile_cache = None;
        self.update_changed_footprint_pocs(&BTreeMap::from([(start, previous)]));
        true
    }

    fn insert_time_trade_batch(
        &mut self,
        trades: &[Trade],
        update_forming_price: bool,
    ) -> IndicatorUpdateScope {
        if !matches!(self.data, PlotData::TimeBased(_)) {
            return IndicatorUpdateScope::From(self.point_count());
        }
        if trades.is_empty() {
            return IndicatorUpdateScope::From(self.point_count());
        }
        merge_trade_time_range(&mut self.trade_time_range, trades);
        self.append_raw_trades(trades);
        self.fold_big_trades_cache();
        let PlotData::TimeBased(series) = &mut self.data else {
            unreachable!("time basis checked above");
        };
        if let Some(cache) = &mut self.visible_profile_cache {
            cache.insert_trades(series, trades);
        }
        let report = series.insert_trades_existing_buckets_report(trades);
        // Tick-by-tick candle: every trade in the forming bucket moves its close / high / low
        // at once (as MT5 and TradingView draw it); the exchange kline stream, which pushes
        // on a 250 ms - 2 s timer, still overwrites the bar with its authoritative values.
        let (interval, trading_day) = (series.interval, series.trading_day);
        if update_forming_price
            && let Some((&latest, point)) = series.datapoints.iter_mut().next_back()
        {
            for trade in trades {
                if trade.time.floor_to_in(interval, trading_day) != latest {
                    continue;
                }
                let kline = &mut point.kline;
                kline.close = trade.price;
                if trade.price > kline.high {
                    kline.high = trade.price;
                }
                if trade.price < kline.low {
                    kline.low = trade.price;
                }
            }
        }
        if let Some(report) = &report {
            self.update_changed_footprint_pocs(&report.previous_poc_prices);
        }
        self.update_cached_forming_candles(trades);
        self.update_recurring_profile_caches(trades);
        IndicatorUpdateScope::From(
            report
                .map(|report| self.first_bar_at_or_after(report.earliest_updated))
                .unwrap_or_else(|| self.point_count()),
        )
    }

    pub fn set_tick_size(&mut self, tick_size: PriceStep) {
        if self.tick_size() == tick_size {
            return;
        }
        match &mut self.data {
            PlotData::TimeBased(series) => series.change_tick_size(tick_size),
            PlotData::TickBased(series) => series.change_tick_size(tick_size),
        }
        self.rebuild_footprint_pocs();
        self.visible_profile_cache = None;
    }

    pub fn configure_recurring_profile_intervals(&mut self, intervals: &[(Timeframe, PriceStep)]) {
        let mut desired = BTreeMap::<Timeframe, BTreeSet<PriceStep>>::new();
        for &(interval, step) in intervals {
            desired.entry(interval).or_default().insert(step);
        }
        self.recurring_profile_caches
            .retain(|interval, _| desired.contains_key(interval));
        for (interval, steps) in desired {
            if !self.recurring_profile_caches.contains_key(&interval) {
                let cache = self.build_recurring_profile_cache(interval);
                self.recurring_profile_caches.insert(interval, cache);
            }
            self.recurring_profile_caches
                .get_mut(&interval)
                .expect("recurring source initialized")
                .configure_steps(&steps);
        }
    }

    pub fn footprint_poc_lines(&self, earliest: UnixMs, latest: UnixMs) -> Vec<FootprintPocLine> {
        if earliest > latest {
            return Vec::new();
        }
        let tick_basis = matches!(self.basis(), Basis::Tick(_) | Basis::Event(_));
        self.points()
            .filter_map(|point| {
                let start = if tick_basis {
                    UnixMs::new(point.index as u64)
                } else {
                    point.kline.time
                };
                let poc = point.footprint.poc?;
                let end = match poc.status {
                    NPoc::None | NPoc::Naked => NAKED_POC_LINE_END,
                    NPoc::Filled {
                        at: PocFillAt::Time(time),
                    } => time,
                    NPoc::Filled {
                        at: PocFillAt::TickBar(index),
                    } => UnixMs::new(index as u64),
                };
                (start <= latest && end >= earliest).then_some(FootprintPocLine { start, poc })
            })
            .collect()
    }

    fn footprint_mut(&mut self, index: usize) -> &mut KlineTrades {
        match &mut self.data {
            PlotData::TimeBased(series) => {
                &mut series
                    .datapoints
                    .get_mut(&self.time_index[index])
                    .expect("time index refers to an existing candle")
                    .footprint
            }
            PlotData::TickBased(series) => &mut series.datapoints[index].footprint,
        }
    }

    fn register_footprint_poc(&mut self, index: usize) {
        let Some(poc) = self.footprint_mut(index).poc.as_mut() else {
            return;
        };
        if poc.status != NPoc::None {
            return;
        }
        poc.status = NPoc::Naked;
        let price = poc.price;
        self.naked_pocs.insert(price, index);
    }

    fn update_changed_footprint_pocs(&mut self, previous_prices: &BTreeMap<UnixMs, Option<Price>>) {
        let Some((&first, _)) = previous_prices.first_key_value() else {
            return;
        };
        let start = self.time_index(first).expect("changed POC candle exists");
        let mut end = start;
        // Keep unrelated POCs out of the historical scan, including those born later.
        let mut unaffected = std::mem::take(&mut self.naked_pocs);
        for (&time, &previous_price) in previous_prices {
            let index = self.time_index(time).expect("changed POC candle exists");
            end = index + 1;
            if let Some(price) = previous_price {
                unaffected.remove(price, &index);
            }
        }
        self.update_footprint_pocs(start..end);
        unaffected.extend(std::mem::take(&mut self.naked_pocs));
        self.naked_pocs = unaffected;
    }

    fn update_footprint_pocs(&mut self, activation_range: Range<usize>) {
        let count = self.point_count();
        if activation_range.start >= count {
            return;
        }
        let step = self.tick_size();
        if let Some(previous) = activation_range.start.checked_sub(1) {
            self.register_footprint_poc(previous);
        }
        for index in activation_range.start..count {
            let bar = *self.point_at(index).expect("POC candle exists").kline;
            let at = match self.basis() {
                Basis::Time(_) => PocFillAt::Time(bar.time),
                Basis::Tick(_) | Basis::Event(_) => PocFillAt::TickBar(index),
            };
            for touched in self
                .naked_pocs
                .take_touched(bar.low.round_to_step(step), bar.high.round_to_step(step))
            {
                self.footprint_mut(touched)
                    .set_poc_status(NPoc::Filled { at });
            }
            // Only a subsequent candle can touch this candle's POC.
            if index < activation_range.end && index + 1 < count {
                self.register_footprint_poc(index);
            }
            if index + 1 >= activation_range.end && self.naked_pocs.is_empty() {
                break;
            }
        }
    }

    fn rebuild_footprint_pocs(&mut self) {
        self.naked_pocs.clear();
        match &mut self.data {
            PlotData::TimeBased(series) => {
                for point in series.datapoints.values_mut() {
                    point.set_poc_status(NPoc::None);
                }
            }
            PlotData::TickBased(series) => {
                for point in &mut series.datapoints {
                    point.set_poc_status(NPoc::None);
                }
            }
        }
        self.update_footprint_pocs(0..self.point_count());
    }

    fn clear_profile_caches(&mut self) {
        self.recurring_profile_caches.clear();
        self.visible_profile_cache = None;
    }

    fn insert_time_index_entries(&mut self, timestamps: &[UnixMs]) {
        let Some(&first_timestamp) = timestamps.first() else {
            return;
        };
        if self
            .time_index
            .last()
            .is_none_or(|last| first_timestamp > *last)
        {
            self.time_index.extend_from_slice(timestamps);
            return;
        }

        let existing = std::mem::take(&mut self.time_index);
        self.time_index = merge_sorted_time_index(&existing, timestamps);
    }

    fn update_recurring_profile_caches(&mut self, trades: &[Trade]) {
        if trades.is_empty() {
            return;
        }

        for cache in self.recurring_profile_caches.values_mut() {
            cache.insert_trades(trades);
        }
    }

    fn build_recurring_profile_cache(&self, interval: Timeframe) -> RecurringProfileCache {
        let mut cache =
            RecurringProfileCache::new(interval, self.ticker_info.exchange().trading_day());
        for chunk in self.raw_trades.chunks(0) {
            cache.insert_trades(&chunk);
        }
        cache
    }

    pub fn latest_trade_price(&self) -> Option<Price> {
        let index = self.raw_trades.len().checked_sub(1)?;
        self.raw_trades.get(index).map(|trade| trade.price)
    }

    /// Open times of the first and the last candle (time basis).
    pub fn candle_span(&self) -> Option<(UnixMs, UnixMs)> {
        let PlotData::TimeBased(series) = &self.data else {
            return None;
        };
        let first = *series.datapoints.first_key_value()?.0;
        Some((first, *series.datapoints.last_key_value()?.0))
    }

    pub fn trade_time_range(&self) -> Option<(UnixMs, UnixMs)> {
        self.trade_time_range
    }

    fn append_raw_trades(&mut self, trades: &[Trade]) {
        let start = self.raw_trades.len();
        self.raw_trades.extend_from_slice(trades);
        if matches!(self.data, PlotData::TickBased(_)) {
            return;
        }
        for index in start..self.raw_trades.len() {
            if let Some(run) = self.raw_trade_runs.last_mut()
                && self.raw_trades.time(index) >= self.raw_trades.time(index - 1)
            {
                run.end = index + 1;
            } else {
                self.raw_trade_runs.push(index..index + 1);
            }
        }
    }

    fn backfill_new_buckets(&mut self, newborn: &[UnixMs]) {
        let Some((&earliest, &latest)) = newborn.iter().min().zip(newborn.iter().max()) else {
            return;
        };
        let PlotData::TimeBased(series) = &mut self.data else {
            return;
        };
        let (interval, day) = (series.interval, series.trading_day);
        let store = &self.raw_trades;
        let trades = self.raw_trade_runs.iter().flat_map(|run| {
            let start = store.partition_point_time(run.clone(), |time| {
                time.floor_to_in(interval, day) < earliest
            });
            let end = store.partition_point_time(run.clone(), |time| {
                time.floor_to_in(interval, day) <= latest
            });
            store.range_iter(start..end)
        });
        series.backfill_new_buckets(trades, newborn);
        if let Some(cache) = &mut self.visible_profile_cache {
            cache.insert_buckets(series, newborn);
        }
    }

    /// The latest recorded executions for a time-based bar, from all sorted chunks.
    pub fn recent_trades_for_bar(&self, bar: UnixMs, limit: usize) -> Vec<Trade> {
        let PlotData::TimeBased(series) = &self.data else {
            return Vec::new();
        };
        let store = &self.raw_trades;
        let mut recent = Vec::new();
        for run in &self.raw_trade_runs {
            let start = store.partition_point_time(run.clone(), |time| series.bar_time(time) < bar);
            let end =
                store.partition_point_time(start..run.end, |time| series.bar_time(time) <= bar);
            recent.extend(store.range_iter(end.saturating_sub(limit).max(start)..end));
            recent.sort_by_key(|trade| trade.time);
            if recent.len() > limit {
                recent.drain(..recent.len() - limit);
            }
        }
        recent
    }

    /// Rebuilds the big-trade cache for `threshold`, or drops it when no study needs it.
    /// Linear in `raw_trades`, which is the cost the caller opts into off the live path.
    pub fn configure_big_trades_threshold(&mut self, threshold: Option<u64>) {
        let Some(threshold) = threshold else {
            self.big_trades_cache = None;
            return;
        };
        if self
            .big_trades_cache
            .as_ref()
            .is_some_and(|cache| cache.threshold() == threshold)
        {
            return;
        }
        self.big_trades_cache = Some(BigTradesCache::new(
            threshold,
            &self.raw_trades,
            &self.ticker_info,
            self.basis(),
        ));
    }

    /// Requires a time-based series; tick-series entries follow trade arrival order.
    pub fn big_trades_in_time_range(&self, start: UnixMs, end: UnixMs) -> &[BigTradeEntry] {
        if start > end {
            return &[];
        }
        self.big_trades_cache
            .as_ref()
            .map_or(&[], |cache| cache.in_time_range(start, end))
    }

    pub fn big_trades_in_index_range(&self, lo: usize, hi: usize) -> &[BigTradeEntry] {
        if lo >= hi {
            return &[];
        }
        self.big_trades_cache
            .as_ref()
            .map_or(&[], |cache| cache.in_index_range(lo, hi))
    }

    fn fold_big_trades_cache(&mut self) {
        let basis = self.basis();
        let Self {
            raw_trades,
            ticker_info,
            big_trades_cache,
            ..
        } = self;
        if let Some(cache) = big_trades_cache {
            cache.fold(raw_trades, ticker_info, basis);
        }
    }

    fn reset_big_trades_cache(&mut self) {
        if let Some(cache) = self.big_trades_cache.as_mut() {
            cache.clear();
        }
    }

    /// Retained trades in arrival order; appending history preserves existing indices.
    pub fn raw_trades(&self) -> &crate::chart::kline::trade_store::TradeStore {
        &self.raw_trades
    }

    pub fn suggest_trade_fetch_range(
        &self,
        visible_earliest: UnixMs,
        visible_latest: UnixMs,
        checked: impl Fn(UnixMs, UnixMs) -> bool,
    ) -> Option<(UnixMs, UnixMs)> {
        match &self.data {
            PlotData::TimeBased(series) => {
                series.suggest_trade_fetch_range(visible_earliest, visible_latest, checked)
            }
            PlotData::TickBased(_) => None,
        }
    }

    pub fn prepare_trade_price_distribution(
        &mut self,
        earliest: UnixMs,
        latest: UnixMs,
        tick_size: PriceStep,
    ) {
        if earliest > latest {
            self.visible_profile_cache = None;
            return;
        }
        if let PlotData::TimeBased(series) = &self.data {
            let cached = &mut self.visible_profile_cache;
            if cached
                .as_ref()
                .is_none_or(|cache| cache.price_step != tick_size)
            {
                let mut cache = VisibleTradeProfileCache::new(earliest, latest, tick_size);
                cache.apply_range(series, earliest, latest, 1);
                *cached = Some(cache);
            }
            let cache = cached.as_mut().expect("visible profile cache initialized");
            cache.move_range(series, earliest, latest);
            cache.distribution();
        }
    }

    pub fn trade_price_distribution(
        &self,
        earliest: UnixMs,
        latest: UnixMs,
        tick_size: PriceStep,
    ) -> Option<Arc<ProfileDistribution>> {
        if earliest > latest {
            return None;
        }
        if let Some(cache) = &self.visible_profile_cache
            && (cache.earliest, cache.latest, cache.price_step) == (earliest, latest, tick_size)
            && (cache.snapshot.is_some() || cache.rows.is_empty())
        {
            return cache.snapshot.clone();
        }

        self.calculate_trade_price_distribution(earliest, latest, tick_size)
            .map(Arc::new)
    }

    fn calculate_trade_price_distribution(
        &self,
        earliest: UnixMs,
        latest: UnixMs,
        tick_size: PriceStep,
    ) -> Option<ProfileDistribution> {
        let mut profile = ProfileAccumulator::new(tick_size);

        let tick_basis = matches!(self.basis(), Basis::Tick(_) | Basis::Event(_));
        for point in self.points() {
            let in_range = if tick_basis {
                let index = point.index as u64;
                index >= earliest.as_u64() && index <= latest.as_u64()
            } else {
                point.kline.time >= earliest && point.kline.time <= latest
            };
            if in_range {
                for (&price, group) in &point.footprint.trades {
                    profile.add_volume(
                        price.floor_to_step(tick_size),
                        group.buy_qty,
                        group.sell_qty,
                    );
                }
            }
        }

        profile.finish()
    }

    pub fn recurring_trade_price_distributions(
        &self,
        interval: Timeframe,
        tick_size: PriceStep,
        earliest: UnixMs,
        latest: UnixMs,
    ) -> Vec<AnchoredProfileDistribution> {
        self.recurring_profile_caches
            .get(&interval)
            .and_then(|cache| cache.projections.get(&tick_size))
            .map(|projection| projection.visible_profiles(earliest, latest))
            .unwrap_or_default()
    }

    pub fn insert_open_interest(&mut self, series: &OpenInterestSeries) {
        self.open_interest
            .get_or_insert_with(OpenInterestSeries::default)
            .merge(series);
    }

    pub fn open_interest_range(&self) -> Option<(UnixMs, UnixMs)> {
        self.open_interest.as_ref()?.covered_range()
    }

    pub fn open_interest(&self) -> Option<&OpenInterestSeries> {
        self.open_interest.as_ref()
    }

    fn first_bar_at_or_after(&self, time: UnixMs) -> usize {
        self.time_index
            .partition_point(|candidate| *candidate < time)
    }

    fn time_index(&self, time: UnixMs) -> Option<usize> {
        self.time_index.binary_search(&time).ok()
    }
}

fn merge_sorted_time_index(existing: &[UnixMs], timestamps: &[UnixMs]) -> Vec<UnixMs> {
    let mut merged = Vec::with_capacity(existing.len().saturating_add(timestamps.len()));
    let mut existing_index = 0;
    let mut timestamp_index = 0;

    while existing_index < existing.len() || timestamp_index < timestamps.len() {
        let next = match (
            existing.get(existing_index),
            timestamps.get(timestamp_index),
        ) {
            (Some(existing), Some(timestamp)) if existing <= timestamp => {
                existing_index += 1;
                *existing
            }
            (Some(_), Some(timestamp)) => {
                timestamp_index += 1;
                *timestamp
            }
            (Some(existing), None) => {
                existing_index += 1;
                *existing
            }
            (None, Some(timestamp)) => {
                timestamp_index += 1;
                *timestamp
            }
            (None, None) => break,
        };
        if merged.last().copied() != Some(next) {
            merged.push(next);
        }
    }

    merged
}

fn empty_plot_data_with_trades(
    min_price_units: i64,
    basis: Basis,
    tick_size: PriceStep,
    raw_trades: &[Trade],
    trading_day: TradingDay,
) -> PlotData<KlineDataPoint> {
    match basis {
        Basis::Time(interval) => PlotData::TimeBased(
            TimeSeries::<KlineDataPoint>::new(interval, tick_size, &[])
                .with_trading_day(trading_day),
        ),
        Basis::Tick(_) | Basis::Event(_) => {
            PlotData::TickBased(TickAggr::new(basis, tick_size, min_price_units, raw_trades))
        }
    }
}

fn basis_cache_is_live(
    cached: &PlotData<KlineDataPoint>,
    interval: Timeframe,
    now: UnixMs,
    tick_size: PriceStep,
) -> bool {
    let PlotData::TimeBased(series) = cached else {
        return false;
    };
    let current_bucket = now.floor_to_in(interval, series.trading_day);
    series.tick_size == tick_size
        && series
            .datapoints
            .keys()
            .next_back()
            .is_some_and(|latest| *latest >= current_bucket)
}

fn calculate_trade_time_range(
    trades: &crate::chart::kline::trade_store::TradeStore,
) -> Option<(UnixMs, UnixMs)> {
    trades
        .iter()
        .map(|trade| trade.time)
        .fold(None, |range, time| {
            Some(match range {
                Some((min, max)) => (min.min(time), max.max(time)),
                None => (time, time),
            })
        })
}

fn merge_trade_time_range(range: &mut Option<(UnixMs, UnixMs)>, trades: &[Trade]) {
    let Some((batch_min, batch_max)) =
        trades
            .iter()
            .map(|trade| trade.time)
            .fold(None::<(UnixMs, UnixMs)>, |range, time| {
                Some(match range {
                    Some((min, max)) => (min.min(time), max.max(time)),
                    None => (time, time),
                })
            })
    else {
        return;
    };
    *range = Some(match *range {
        Some((min, max)) => (min.min(batch_min), max.max(batch_max)),
        None => (batch_min, batch_max),
    });
}

pub struct KlineWindows<'a> {
    pub series: &'a [KlineSeries],
    pub windows: &'a [BarUnitWindow],
    pub axis: XAxis,
}

impl KlineWindows<'_> {
    pub fn for_each_point(
        &self,
        min_x_unit: i64,
        max_x_unit: i64,
        mut f: impl FnMut(usize, usize, &KlineSeries, i64, KlineSeriesPoint<'_>),
    ) {
        for (series_index, series) in self.series.iter().enumerate() {
            let Some(units) = self.windows.get(series_index) else {
                continue;
            };
            let range = units.index_range(min_x_unit, max_x_unit);
            let (start, end) = (range.start, range.end);
            let end = end.min(series.point_count().saturating_sub(units.start_index()));
            if start >= end {
                continue;
            }

            let time_range = match self.axis {
                XAxis::Time { .. } => self
                    .axis
                    .bucket_start(units.values()[start])
                    .zip(self.axis.bucket_end(units.values()[end - 1])),
                XAxis::Tick { .. } => None,
            };
            let global_range = units.global_range(start..end);
            series.for_each_point_in_range(global_range, time_range, |point| {
                let Some(local_index) = point.index.checked_sub(units.start_index()) else {
                    return;
                };
                if (start..end).contains(&local_index) {
                    f(
                        series_index,
                        point.index,
                        series,
                        units.values()[local_index],
                        point,
                    );
                }
            });
        }
    }

    pub fn unit_at_index(&self, series_index: usize, point_index: usize) -> Option<i64> {
        let series = self.series.get(series_index)?;
        if point_index >= series.point_count() {
            return None;
        }
        self.windows
            .get(series_index)
            .and_then(|units| units.unit_at_global_index(point_index))
            .or_else(|| series.bar_unit_at_index(self.axis, point_index))
    }

    pub fn for_each_output(
        &self,
        min: i64,
        max: i64,
        offset: i64,
        mut f: impl FnMut(&KlineSeries, usize, i64),
    ) {
        let Some(series) = self.series.first() else {
            return;
        };
        let Some(units) = self.windows.first() else {
            return;
        };
        let end = series
            .point_count()
            .saturating_sub(units.start_index())
            .min(units.values().len());
        for local_index in units.output_range(self.axis, min, max, offset, end) {
            let Some(index) = units.global_index(local_index) else {
                continue;
            };
            f(
                series,
                index,
                self.axis.output_unit(units.values()[local_index], offset),
            );
        }
    }
}

#[cfg(test)]
mod venue_trade_tests {
    use super::*;
    use exchange::adapter::Exchange;
    use exchange::{Kline, Ticker, TickerInfo, Timeframe, Volume};

    fn trade(time: u64, price: f64, qty: f64, is_sell: bool) -> Trade {
        Trade {
            aggregate_id: 0,
            time: UnixMs::new(time),
            is_sell,
            price: Price::from_f64(price),
            qty: Qty::from_f64(qty),
        }
    }

    /// Bars grouped in the background give what the trades one by one do: onto bare candles,
    /// ones with other venues' trades already, prints outside the candle and other row sizes.
    #[test]
    fn grouped_venue_bars_equal_single_trades() {
        let info = TickerInfo::new(
            Ticker::new("XAUUSDT", Exchange::BinanceLinear),
            0.01,
            0.001,
            None,
        );
        let step = |v: f64| PriceStep {
            units: Price::from_f64(v).units,
        };
        let basis = Basis::Time(Timeframe::M5);
        let t0 = 1_797_900_000_000 / 300_000 * 300_000;
        let klines: Vec<Kline> = (0..6_u64)
            .map(|i| Kline {
                time: UnixMs::new(t0 + i * 300_000),
                open: Price::from_f64(4400.0),
                high: Price::from_f64(4402.0),
                low: Price::from_f64(4399.0),
                close: Price::from_f64(4401.0),
                volume: Volume::empty_buy_sell(),
            })
            .collect();
        let chart = || {
            let mut series =
                KlineSeries::new_with_basis(info, SeriesColor::default(), basis, step(0.1));
            series.insert_klines(&klines, basis);
            series.insert_time_trades(&[
                trade(t0 + 500, 4401.0, 3.0, false),
                trade(t0 + 600_500, 4400.3, 2.0, true),
            ]);
            series
        };
        let (mut plain, mut grouped) = (chart(), chart());
        // a fixed scatter; bar 4 stays without any, the last ones have no candle
        let load = |seed: u64, spread: f64| -> Vec<Trade> {
            (0..900_u64)
                .map(|i| {
                    let r = (i * 7_919 + seed * 104_729) % 1_009;
                    trade(
                        t0 + i * 2_100 + if i >= 570 { 300_000 } else { 0 },
                        4400.5 + (r as f64 / 1_009.0 - 0.5) * spread,
                        0.1 + (r % 13) as f64 / 10.0,
                        r % 3 == 0,
                    )
                })
                .collect()
        };
        for (trades, rows) in [
            (load(1, 2.0), 0.1),
            (load(2, 5.0), 0.1),
            (load(3, 2.0), 0.5),
        ] {
            let a = plain.insert_venue_trades(&trades);
            let day = info.exchange().trading_day();
            let bars = VenueBars::gather(&trades, Timeframe::M5, day, step(rows));
            assert_eq!(a, grouped.insert_venue_bars(bars));
            assert!(a.0 > 700 && a.1 == Some(0));
            for (p, g) in plain.points().zip(grouped.points()) {
                let (p, g, k) = (p.footprint, g.footprint, p.kline);
                let sorted = |f: &KlineTrades| {
                    let mut rows: Vec<_> = f
                        .rows()
                        .iter()
                        .map(|(price, r)| {
                            (
                                *price,
                                (r.buy_qty, r.sell_qty, r.buy_count, r.sell_count),
                                (r.first_time, r.last_time),
                            )
                        })
                        .collect();
                    rows.sort_unstable();
                    rows
                };
                assert_eq!(sorted(p), sorted(g));
                assert_eq!(p.venue_volume(), g.venue_volume());
                assert_eq!(p.poc_price(), g.poc_price());
                let flow = |f: &KlineTrades| {
                    f.gold_flow([k.open, k.high, k.low, k.close], true)
                        .map(|f| (f.trade.wick, f.trade.buy_count, f.levels.to_vec()))
                };
                let (a, b) = (flow(p), flow(g));
                assert_eq!(a.is_some(), b.is_some());
                if let (Some(a), Some(b)) = (a, b) {
                    assert_eq!(a.1, b.1);
                    assert_eq!(a.2.len(), b.2.len());
                    for (x, y) in a.0.iter().zip(&b.0) {
                        assert!((x.unwrap_or(-1.0) - y.unwrap_or(-1.0)).abs() < 1e-9);
                    }
                }
            }
        }
        // put together for another time frame: not taken
        let day = info.exchange().trading_day();
        let other = VenueBars::gather(&load(1, 2.0), Timeframe::M1, day, step(0.1));
        assert_eq!(grouped.insert_venue_bars(other), (0, None));
    }

    #[test]
    fn venue_trades_add_volume_inside_the_candle_only() {
        let info = TickerInfo::new(
            Ticker::new("XAUUSDT", Exchange::BinanceLinear),
            0.01,
            0.001,
            None,
        );
        let step = PriceStep {
            units: Price::from_f64(0.1).units,
        };
        let basis = Basis::Time(Timeframe::M1);
        let mut series = KlineSeries::new_with_basis(info, SeriesColor::default(), basis, step);
        let t0 = 1_797_900_000_000 / 60_000 * 60_000;
        let kline = |t: u64, o: f64, h: f64, l: f64, c: f64| Kline {
            time: UnixMs::new(t),
            open: Price::from_f64(o),
            high: Price::from_f64(h),
            low: Price::from_f64(l),
            close: Price::from_f64(c),
            volume: Volume::empty_buy_sell(),
        };
        series.insert_klines(
            &[
                kline(t0, 4400.0, 4402.0, 4399.0, 4401.0),
                kline(t0 + 60_000, 4401.0, 4401.5, 4400.5, 4401.2),
            ],
            basis,
        );
        // Binance's own trades carry consecutive IDs
        let own_trade = |id: u64, time: u64, qty: f64| Trade {
            aggregate_id: id,
            ..trade(time, 4401.2, qty, id == 9)
        };
        series.insert_time_trades(&[
            trade(t0 + 500, 4401.0, 0.1, false),
            own_trade(7, t0 + 60_500, 0.6),
            own_trade(8, t0 + 60_600, 0.4),
        ]);
        let before: Vec<Kline> = series.points().map(|p| *p.kline).collect();

        // the closed and the forming candle, stray prints held inside them; one without a candle
        let summary = |s: &KlineSeries| -> Vec<_> {
            s.points().map(|p| p.footprint.trade_summary()).collect()
        };
        // what the Gold Plans read: the flow needs an unbroken run of IDs
        let flow = |s: &KlineSeries| s.points().nth(1).unwrap().footprint.wick_flow();
        let own_flow = flow(&series);
        assert_eq!(own_flow[10..], [Some(7.0), Some(8.0)]);
        let (own, raw) = (summary(&series), series.raw_trades().len());
        let added = series.insert_venue_trades(&[
            trade(t0 + 1_000, 4390.0, 5.0, true),
            trade(t0 + 61_000, 4410.0, 2.0, false),
            trade(t0 + 999_000, 4400.0, 1.0, true),
        ]);
        assert_eq!(added, (2, Some(0)));
        assert_eq!(
            series.points().nth(1).unwrap().footprint.venue_volume(),
            [2.0, 0.0]
        );
        // indicators and raw trades never see them
        assert_eq!(summary(&series), own);
        assert_eq!(flow(&series), own_flow);
        // the Gold Plans' flow counts them
        let merged = |s: &KlineSeries, i: usize| {
            let p = s.points().nth(i).unwrap();
            let k = p.kline;
            p.footprint
                .gold_flow([k.open, k.high, k.low, k.close], true)
                .unwrap()
        };
        let whole = merged(&series, 1);
        assert!((whole.trade.buy_qty - 3.0).abs() < 1e-9 && whole.own);
        assert_eq!(whole.trade.wick[9], Some(4401.2));
        assert_eq!(whole.trade.wick[10..], [Some(7.0), Some(8.0)]);
        // the bar whose own IDs do not run through: the candle's range, no IDs
        let holed = merged(&series, 0);
        assert_eq!(holed.trade.wick[9], Some(4399.0));
        assert_eq!(holed.trade.wick[10..], [Some(0.0), Some(0.0)]);
        let shown = series
            .points()
            .nth(1)
            .unwrap()
            .footprint
            .shown_summary()
            .unwrap();
        assert!((shown.buy_qty.to_f64() - 3.0).abs() < 1e-9);
        assert_eq!(series.raw_trades().len(), raw);
        let prices = |i: usize| -> Vec<Price> {
            let mut rows: Vec<_> = series
                .points()
                .nth(i)
                .unwrap()
                .footprint
                .rows()
                .keys()
                .copied()
                .collect();
            rows.sort();
            rows
        };
        assert_eq!(
            prices(0),
            [Price::from_f64(4399.0), Price::from_f64(4401.0)]
        );
        assert_eq!(
            prices(1),
            [Price::from_f64(4401.2), Price::from_f64(4401.5)]
        );
        // an own trade after them shows too, and the POC is the merged rows'
        series.insert_time_trades(&[own_trade(9, t0 + 62_000, 0.5)]);
        assert_eq!(flow(&series)[10..], [Some(7.0), Some(9.0)]);
        assert_eq!(
            series.points().nth(1).unwrap().footprint.poc_price(),
            Some(Price::from_f64(4401.5))
        );

        let after: Vec<Kline> = series.points().map(|p| *p.kline).collect();
        for (a, b) in before.iter().zip(&after) {
            assert_eq!(
                (a.open, a.high, a.low, a.close),
                (b.open, b.high, b.low, b.close)
            );
        }
        // the price line stays the chart's own last trade
        assert_eq!(series.latest_trade_price(), Some(Price::from_f64(4401.2)));
        let total = |series: &KlineSeries, i: usize| -> f64 {
            let p = series.points().nth(i).unwrap();
            p.footprint
                .rows()
                .values()
                .map(|g| g.buy_qty.to_f64() + g.sell_qty.to_f64())
                .sum()
        };
        assert!((total(&series, 0) - 5.1).abs() < 1e-9);
        assert!((total(&series, 1) - 3.5).abs() < 1e-9);
        // other row sizes keep them, a reset drops them
        series.set_tick_size(PriceStep {
            units: Price::from_f64(1.0).units,
        });
        assert!((total(&series, 1) - 3.5).abs() < 1e-9);
        series.reset_venue_trades();
        assert!((total(&series, 0) - 0.1).abs() < 1e-9);
        assert!((total(&series, 1) - 1.5).abs() < 1e-9);
    }
}
