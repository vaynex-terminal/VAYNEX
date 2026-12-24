use super::indicators::{
    IndicatorHost, IndicatorInputCoverage, IndicatorInputSource, OpenInterestSeries,
};
use super::series::KlineSeries;
use super::{
    IndicatorInstanceId, IndicatorInstanceStore, IndicatorUpdateScope, KlineIndexChange,
    KlineStudy, KlineUpdate, LineStrokeStyle, MIN_LINE_WIDTH, SeriesColor, StudyDataSource,
    ThemeAccent,
};
use crate::chart::Basis;
use exchange::{Kline, TickMultiplier, TickerInfo, Timeframe, Trade, UnixMs, unit::PriceStep};
use indicator_engine::IndicatorFrame;
use rustc_hash::FxHashMap;
use std::sync::Arc;

pub struct LiveIndicatorUpdate {
    pub committed_bar: bool,
    pub rebuild_scope: Option<IndicatorUpdateScope>,
    pub closed_trade_correction: bool,
    pub coverage_frames: Vec<IndicatorFrame>,
    pub index_change: KlineIndexChange,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoricalInputUpdate {
    Rejected,
    NoData { has_consumer: bool },
    Ignored,
    Applied,
}

impl HistoricalInputUpdate {
    pub fn needs_rebuild(self) -> bool {
        matches!(self, Self::NoData { has_consumer: true } | Self::Applied)
    }
}

pub struct KlineData {
    series: Vec<KlineSeries>,
    indicator_host: IndicatorHost,
    base_ticker: TickerInfo,
    series_index: FxHashMap<TickerInfo, usize>,
    tick_multiplier: TickMultiplier,
    event_history_batch: Vec<Trade>,
}

/// How many of `bars` one thread takes when they are shared out.
fn part_len(bars: usize) -> usize {
    const AT_LEAST: usize = 500;
    let threads = crate::background::cores().min(8);
    bars.div_ceil(threads).max(AT_LEAST)
}

impl KlineData {
    pub fn new(base_ticker: TickerInfo, tick_multiplier: TickMultiplier) -> Self {
        Self {
            series: Vec::new(),
            indicator_host: IndicatorHost::default(),
            base_ticker,
            series_index: FxHashMap::default(),
            tick_multiplier,
            event_history_batch: Vec::new(),
        }
    }

    pub fn base_ticker(&self) -> TickerInfo {
        self.base_ticker
    }

    pub fn selected_tickers(&self) -> Vec<TickerInfo> {
        self.series
            .iter()
            .map(|series| series.ticker_info)
            .collect()
    }

    pub fn series(&self) -> &[KlineSeries] {
        &self.series
    }

    pub fn indicator_host(&self) -> &IndicatorHost {
        &self.indicator_host
    }

    pub fn merge_indicator_host(
        &mut self,
        rebuilt: IndicatorHost,
        replaced_ids: &[IndicatorInstanceId],
        active_ids: &[IndicatorInstanceId],
        indicators: &IndicatorInstanceStore,
    ) {
        self.indicator_host
            .merge_rebuilt(rebuilt, replaced_ids, active_ids, indicators);
    }

    pub fn remap_indicator_outputs(&mut self, change: KlineIndexChange) {
        match change {
            KlineIndexChange::None => {}
            KlineIndexChange::Prefix(prefix) => self.indicator_host.remap_outputs_prefix(prefix),
            KlineIndexChange::Explicit(previous_indices) => {
                self.indicator_host.remap_outputs(&previous_indices)
            }
        }
    }

    pub fn dependent_indicator_ids(
        &self,
        roots: &[IndicatorInstanceId],
    ) -> Vec<IndicatorInstanceId> {
        self.indicator_host.dependent_ids(roots)
    }

    pub fn calculation_indicator_ids(
        &self,
        roots: &[IndicatorInstanceId],
    ) -> Vec<IndicatorInstanceId> {
        self.indicator_host.calculation_ids(roots)
    }

    pub fn has_indicator_entries(&self, ids: &[IndicatorInstanceId]) -> bool {
        self.indicator_host.has_entries(ids)
    }

    pub fn tick_multiplier(&self) -> TickMultiplier {
        self.tick_multiplier
    }

    pub fn base_series(&self) -> Option<&KlineSeries> {
        let idx = self.series_index.get(&self.base_ticker).copied()?;
        self.series.get(idx)
    }

    pub fn base_series_mut(&mut self) -> Option<&mut KlineSeries> {
        let idx = self.series_index.get(&self.base_ticker).copied()?;
        self.series.get_mut(idx)
    }

    pub fn configure_recurring_profile_intervals(&mut self, intervals: &[(Timeframe, PriceStep)]) {
        if let Some(base_series) = self.base_series_mut() {
            base_series.configure_recurring_profile_intervals(intervals);
        }
    }

    pub fn prepare_trade_price_distribution(&mut self, earliest: UnixMs, latest: UnixMs) {
        let tick_size = self.tick_size();
        if let Some(series) = self.base_series_mut() {
            series.prepare_trade_price_distribution(earliest, latest, tick_size);
        }
    }

    pub fn set_calendar_footprint(
        &mut self,
        start: UnixMs,
        footprint: super::footprint::KlineTrades,
    ) -> bool {
        self.base_series_mut()
            .is_some_and(|series| series.set_calendar_footprint(start, footprint))
    }

    pub fn configure_big_trades_threshold(&mut self, threshold: Option<u64>) {
        if let Some(base_series) = self.base_series_mut() {
            base_series.configure_big_trades_threshold(threshold);
        }
    }

    pub fn set_tick_multiplier(&mut self, multiplier: TickMultiplier) -> bool {
        if self.tick_multiplier == multiplier {
            return false;
        }
        self.tick_multiplier = multiplier;
        true
    }

    pub fn tick_size(&self) -> PriceStep {
        self.tick_multiplier
            .multiply_with_min_tick_step(self.base_ticker)
    }

    pub fn set_series_color(&mut self, ticker_info: TickerInfo, color: SeriesColor) -> bool {
        let Some(idx) = self.series_index.get(&ticker_info).copied() else {
            return false;
        };

        self.series[idx].set_series_color(color)
    }

    pub fn set_series_line_width(&mut self, ticker_info: TickerInfo, width: u8) -> bool {
        let Some(idx) = self.series_index.get(&ticker_info).copied() else {
            return false;
        };

        self.series[idx].set_line_width(width)
    }

    pub fn set_series_stroke_style(
        &mut self,
        ticker_info: TickerInfo,
        stroke_style: LineStrokeStyle,
    ) -> bool {
        let Some(idx) = self.series_index.get(&ticker_info).copied() else {
            return false;
        };

        self.series[idx].set_stroke_style(stroke_style)
    }

    pub fn reset_series_style(&mut self, ticker_info: TickerInfo) -> bool {
        let Some(index) = self.series_index.get(&ticker_info).copied() else {
            return false;
        };

        let color = self.default_series_color(index);
        let series = &mut self.series[index];
        let color_changed = series.set_series_color(color);
        let width_changed = series.set_line_width(MIN_LINE_WIDTH);
        let stroke_changed = series.set_stroke_style(LineStrokeStyle::Solid);

        color_changed || width_changed || stroke_changed
    }

    fn default_series_color(&self, index: usize) -> SeriesColor {
        if self.series[index].ticker_info == self.base_ticker {
            return SeriesColor::default();
        }

        SeriesColor::with_accent(self.next_unused_accent(Some(index)))
    }

    pub fn add_ticker(&mut self, ticker_info: TickerInfo, basis: Basis) -> bool {
        if self.series_index.contains_key(&ticker_info) {
            return false;
        }

        let idx = self.series.len();
        let tick_size = self
            .tick_multiplier
            .multiply_with_min_tick_step(ticker_info);
        let color = if ticker_info == self.base_ticker {
            SeriesColor::default()
        } else {
            SeriesColor::with_accent(self.next_unused_accent(None))
        };
        let series = KlineSeries::new_with_basis(ticker_info, color, basis, tick_size);

        self.series.push(series);
        self.series_index.insert(ticker_info, idx);
        true
    }

    /// The first accent no series uses, ignoring `excluding` when a single series is
    /// being recolored.
    fn next_unused_accent(&self, excluding: Option<usize>) -> ThemeAccent {
        let is_used = |accent: ThemeAccent| {
            self.series.iter().enumerate().any(|(index, series)| {
                Some(index) != excluding && series.color().accent_value() == Some(accent)
            })
        };

        ThemeAccent::ALL
            .into_iter()
            .find(|accent| !is_used(*accent))
            .unwrap_or(ThemeAccent::One)
    }

    pub fn remove_ticker(&mut self, ticker_info: TickerInfo) -> bool {
        let Some(idx) = self.series_index.remove(&ticker_info) else {
            return false;
        };

        self.series.remove(idx);
        self.rebuild_series_index();
        true
    }

    fn rebuild_series_index(&mut self) {
        self.series_index.clear();
        for (idx, series) in self.series.iter().enumerate() {
            self.series_index.insert(series.ticker_info, idx);
        }
    }

    pub fn reset_for_basis(&mut self, basis: Basis, preserve_raw_trades: bool) {
        self.event_history_batch.clear();
        for series in &mut self.series {
            series.set_aggregation_basis(basis, preserve_raw_trades);
        }
    }

    pub fn configure_series_for_basis(&mut self, basis: Basis) {
        for series in &mut self.series {
            let tick_size = self
                .tick_multiplier
                .multiply_with_min_tick_step(series.ticker_info);
            if series.basis() != basis {
                series.set_aggregation_basis(basis, true);
            }
            series.set_tick_size(tick_size);
        }
    }

    pub fn configure_indicators(
        &mut self,
        indicators: &IndicatorInstanceStore,
        active_indicators: &[IndicatorInstanceId],
    ) -> Vec<IndicatorInstanceId> {
        self.indicator_host
            .set_active(active_indicators, indicators)
    }

    pub fn can_recalculate_incrementally(
        &self,
        ids: &[IndicatorInstanceId],
        scope: IndicatorUpdateScope,
    ) -> bool {
        let IndicatorUpdateScope::From(start) = scope else {
            return false;
        };
        self.indicator_host.can_append_from(ids, start)
            && self.base_series().is_none_or(|series| {
                series
                    .committed_points()
                    .filter(|point| point.index >= start)
                    .take(2)
                    .count()
                    <= 1
            })
    }

    pub fn append_indicator_frames(
        &mut self,
        indicator_ids: &[IndicatorInstanceId],
        start: usize,
        trade_data_enabled: bool,
    ) -> Arc<[IndicatorFrame]> {
        let frames = self.evaluate_closed_append_from(start, indicator_ids, trade_data_enabled);
        self.preview_indicator_open_for(indicator_ids, trade_data_enabled);
        frames.into()
    }

    pub fn committed_indicator_frames(&self, trade_data_enabled: bool) -> Vec<IndicatorFrame> {
        self.indicator_frames(self.committed_bars(), trade_data_enabled)
    }

    fn committed_bars(&self) -> Vec<(usize, exchange::UnixMs)> {
        self.base_series().map_or_else(Vec::new, |series| {
            series
                .committed_points()
                .map(|point| (point.index, point.kline.time))
                .collect()
        })
    }

    /// Adds frames to `frames` until there is one for each closed bar, for about `budget`;
    /// whether there is. Making them all at once (some MB) would hold up the window. What they
    /// say is brought up to date by `refresh_indicator_frames`.
    pub fn grow_indicator_frames(
        &self,
        frames: &mut Vec<IndicatorFrame>,
        trade_data_enabled: bool,
        budget: std::time::Duration,
    ) -> bool {
        const A_BATCH: usize = 128;
        let Some(series) = self.base_series() else {
            frames.clear();
            return true;
        };
        let bars = series.committed_points().count();
        frames.truncate(bars);
        if frames.len() == bars {
            return true;
        }
        let started = std::time::Instant::now();
        frames.reserve_exact(bars - frames.len());
        let shared = series.frame_shared();
        let mut points = series
            .committed_points()
            .skip(frames.len())
            .map(|point| (point.index, point.kline.time))
            .peekable();
        while points.peek().is_some() && started.elapsed() < budget {
            frames.extend(points.by_ref().take(A_BATCH).map(|(index, time)| {
                series.indicator_frame(&shared, index, time, None, trade_data_enabled)
            }));
        }
        frames.len() == bars
    }

    /// Writes the closed bars as they are now over `frames` (one for each of them).
    pub fn refresh_indicator_frames(
        &self,
        frames: &mut [IndicatorFrame],
        trade_data_enabled: bool,
    ) {
        let Some(series) = self.base_series() else {
            return;
        };
        let bars = self.committed_bars();
        debug_assert_eq!(bars.len(), frames.len());
        let shared = series.frame_shared();
        let open_interest = series.open_interest();
        let part_len = part_len(bars.len());
        std::thread::scope(|scope| {
            for (bars, frames) in bars.chunks(part_len).zip(frames.chunks_mut(part_len)) {
                let shared = &shared;
                scope.spawn(move || {
                    for (&(index, time), frame) in bars.iter().zip(frames) {
                        let oi = open_interest.and_then(|oi| oi.latest_at_or_before(time));
                        *frame =
                            series.indicator_frame(shared, index, time, oi, trade_data_enabled);
                    }
                });
            }
        });
    }

    /// How many closed bars there are, if the first of them still say what `then` says.
    pub fn committed_frames_follow(
        &self,
        then: &[IndicatorFrame],
        trade_data_enabled: bool,
    ) -> Option<usize> {
        let bars = self.committed_bars();
        let Some(series) = self.base_series() else {
            return then.is_empty().then_some(0);
        };
        if bars.len() < then.len() {
            return None;
        }
        let shared = series.frame_shared();
        let open_interest = series.open_interest();
        let part_len = part_len(then.len());
        let same = std::thread::scope(|scope| {
            let parts: Vec<_> = bars
                .chunks(part_len)
                .zip(then.chunks(part_len))
                .map(|(bars, then)| {
                    let shared = &shared;
                    scope.spawn(move || {
                        bars.iter().zip(then).all(|(&(index, time), then)| {
                            let oi = open_interest.and_then(|oi| oi.latest_at_or_before(time));
                            series.indicator_frame(shared, index, time, oi, trade_data_enabled)
                                == *then
                        })
                    })
                })
                .collect();
            parts
                .into_iter()
                .all(|part| part.join().expect("indicator frames"))
        });
        same.then_some(bars.len())
    }

    /// Works out what `committed_indicator_frames` needs of bars whose trades changed, for about
    /// `budget`; whether all is done. A load of trades changes thousands of bars, and all of them
    /// at once would hold up the window for several frames.
    pub fn work_out_frames(&self, trade_data_enabled: bool, budget: std::time::Duration) -> bool {
        const PER_THREAD: usize = 32;
        let Some(series) = self.base_series().filter(|_| trade_data_enabled) else {
            return true;
        };
        let started = std::time::Instant::now();
        let mut points = series
            .committed_points()
            .filter(|point| !point.footprint.is_worked_out())
            .map(|point| (point.index, point.kline.time))
            .peekable();
        if points.peek().is_none() {
            return true;
        }
        let shared = series.frame_shared();
        let threads = crate::background::cores().min(8);
        while started.elapsed() < budget {
            let batch: Vec<_> = points.by_ref().take(PER_THREAD * threads).collect();
            if batch.is_empty() {
                return true;
            }
            let work = |part: &[(usize, exchange::UnixMs)]| {
                for &(index, time) in part {
                    drop(series.indicator_frame(&shared, index, time, None, true));
                }
            };
            std::thread::scope(|scope| {
                let mut parts = batch.chunks(PER_THREAD);
                let own = parts.next();
                for part in parts {
                    scope.spawn(move || work(part));
                }
                own.into_iter().for_each(work);
            });
        }
        points.peek().is_none()
    }

    /// The frames of these bars. Many bars are shared out over threads: after a load of trades
    /// each works out its footprint's flow again.
    fn indicator_frames(
        &self,
        points: Vec<(usize, exchange::UnixMs)>,
        trade_data_enabled: bool,
    ) -> Vec<IndicatorFrame> {
        const PER_THREAD: usize = 500;
        let Some(series) = self.base_series() else {
            return Vec::new();
        };
        let shared = series.frame_shared();
        let open_interest = series.open_interest();
        let frames = |points: &[(usize, exchange::UnixMs)]| -> Vec<IndicatorFrame> {
            points
                .iter()
                .map(|&(index, time)| {
                    let oi = open_interest.and_then(|oi| oi.latest_at_or_before(time));
                    series.indicator_frame(&shared, index, time, oi, trade_data_enabled)
                })
                .collect()
        };
        let threads = crate::background::cores()
            .min(8)
            .min(points.len() / PER_THREAD);
        if threads < 2 {
            return frames(&points);
        }
        std::thread::scope(|scope| {
            let parts: Vec<_> = points
                .chunks(points.len().div_ceil(threads))
                .map(|part| scope.spawn(|| frames(part)))
                .collect();
            parts
                .into_iter()
                .flat_map(|part| part.join().expect("indicator frames"))
                .collect()
        })
    }

    pub fn latest_indicator_frame(&self, trade_data_enabled: bool) -> Option<IndicatorFrame> {
        let base_series = self.base_series()?;
        let point = base_series.latest_point()?;
        let shared = base_series.frame_shared();
        Some(self.indicator_frame(&shared, point.index, point.kline.time, trade_data_enabled))
    }

    pub fn indicator_input_coverage_for_frames(
        &self,
        committed_frames: &[IndicatorFrame],
        trade_data_enabled: bool,
    ) -> IndicatorInputCoverage {
        let mut coverage = IndicatorInputCoverage::from_frames(committed_frames);
        if let Some(latest) = self.latest_indicator_frame(trade_data_enabled) {
            coverage.update_frames(&[latest]);
        }
        coverage
    }

    pub fn preview_indicator_open_for(
        &mut self,
        ids: &[IndicatorInstanceId],
        trade_data_enabled: bool,
    ) -> bool {
        let Some(frame) = self.latest_indicator_frame(trade_data_enabled) else {
            return false;
        };
        self.indicator_host.preview_open_selected(ids, &frame);
        true
    }

    fn evaluate_closed_previous_frame(
        &mut self,
        time: Option<exchange::UnixMs>,
        indicator_ids: &[IndicatorInstanceId],
        trade_data_enabled: bool,
    ) -> Option<IndicatorFrame> {
        let time = time?;
        let base_series = self.base_series()?;

        let committed_len = base_series.point_count().saturating_sub(1);
        let point = base_series
            .points()
            .take(committed_len)
            .next_back()
            .filter(|point| point.kline.time == time)?;

        let shared = base_series.frame_shared();
        let frame =
            self.indicator_frame(&shared, point.index, point.kline.time, trade_data_enabled);

        self.indicator_host
            .evaluate_closed_selected(indicator_ids, &frame);
        Some(frame)
    }

    fn evaluate_closed_append_from(
        &mut self,
        start: usize,
        indicator_ids: &[IndicatorInstanceId],
        trade_data_enabled: bool,
    ) -> Vec<IndicatorFrame> {
        let points = self
            .base_series()
            .map(|series| {
                series
                    .committed_points()
                    .skip(start)
                    .map(|point| (point.index, point.kline.time))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let Some(shared) = self.base_series().map(KlineSeries::frame_shared) else {
            return Vec::new();
        };
        let mut frames = Vec::with_capacity(points.len());
        for (index, time) in points {
            let frame = self.indicator_frame(&shared, index, time, trade_data_enabled);
            self.indicator_host
                .evaluate_closed_selected(indicator_ids, &frame);
            frames.push(frame);
        }
        frames
    }

    fn indicator_frame(
        &self,
        shared: &super::series::FrameShared,
        index: usize,
        time: exchange::UnixMs,
        trade_data_enabled: bool,
    ) -> IndicatorFrame {
        let base_series = self
            .base_series()
            .expect("indicator frame requires a base series");
        // Open interest is an as-of input; plot offsets are presentation metadata.
        let open_interest = base_series
            .open_interest()
            .and_then(|series| series.latest_at_or_before(time));
        base_series.indicator_frame(shared, index, time, open_interest, trade_data_enabled)
    }

    fn closed_trade_correction_start(
        &self,
        trades: &[Trade],
        timeframe: Timeframe,
    ) -> Option<usize> {
        let base_series = self.base_series()?;
        let trading_day = base_series.ticker_info.exchange().trading_day();
        let earliest_trade_bar = trades
            .iter()
            .map(|trade| trade.time.floor_to_in(timeframe, trading_day))
            .min()?;
        let latest_closed_time = base_series
            .points()
            .rev()
            .nth(1)
            .map(|point| point.kline.time)?;
        if earliest_trade_bar > latest_closed_time {
            return None;
        }

        Some(
            base_series
                .committed_points()
                .find(|point| point.kline.time >= earliest_trade_bar)
                .map_or(0, |point| point.index),
        )
    }

    pub fn has_closed_trade_correction(&self, trades: &[Trade], basis: Basis) -> bool {
        match basis {
            Basis::Time(timeframe) => self
                .closed_trade_correction_start(trades, timeframe)
                .is_some(),
            Basis::Tick(_) | Basis::Event(_) => false,
        }
    }

    fn committed_indicator_frames_from(
        &self,
        start: usize,
        trade_data_enabled: bool,
    ) -> Vec<IndicatorFrame> {
        self.base_series()
            .map(|series| {
                let points = series
                    .committed_points()
                    .skip(start)
                    .map(|point| (point.index, point.kline.time))
                    .collect();
                self.indicator_frames(points, trade_data_enabled)
            })
            .unwrap_or_default()
    }

    /// Background-prefetched candles of a time frame that is not shown (instant switch).
    pub fn insert_basis_cache_klines(
        &mut self,
        ticker_info: TickerInfo,
        timeframe: exchange::Timeframe,
        klines: &[Kline],
    ) {
        if let Some(idx) = self.series_index.get(&ticker_info).copied() {
            self.series[idx].insert_basis_cache_klines(timeframe, klines);
        }
    }

    pub fn insert_historical_klines(
        &mut self,
        ticker_info: TickerInfo,
        klines: &[Kline],
        basis: Basis,
    ) -> Option<KlineUpdate> {
        let idx = self.series_index.get(&ticker_info).copied()?;

        if klines.is_empty() {
            return None;
        }
        let update = self.series[idx].insert_klines(klines, basis);
        debug_klines("history", &self.series[idx], klines.len());
        update
    }

    pub fn update_live_kline(
        &mut self,
        ticker_info: &TickerInfo,
        kline: &Kline,
        basis: Basis,
        indicator_ids: &[IndicatorInstanceId],
        trade_data_enabled: bool,
    ) -> Option<LiveIndicatorUpdate> {
        let idx = self.series_index.get(ticker_info).copied()?;
        let previous_time = self.series[idx]
            .latest_point()
            .map(|point| point.kline.time);
        let next_time = kline.time;
        let is_base = *ticker_info == self.base_ticker;
        let starts_new_bar = previous_time.is_some_and(|time| next_time > time);
        let update = self.series[idx].update_latest_kline(kline, basis)?;
        debug_klines("live", &self.series[idx], 1);
        let rebuild_scope = (is_base
            && update.scope.is_full()
            && previous_time.is_some_and(|time| next_time < time))
        .then_some(IndicatorUpdateScope::Full);
        let coverage_frames = if starts_new_bar && is_base {
            let committed_frame = self.evaluate_closed_previous_frame(
                previous_time,
                indicator_ids,
                trade_data_enabled,
            );
            self.preview_indicator_open_for(indicator_ids, trade_data_enabled);
            committed_frame.into_iter().collect()
        } else {
            Vec::new()
        };
        Some(LiveIndicatorUpdate {
            committed_bar: starts_new_bar && is_base,
            rebuild_scope,
            closed_trade_correction: false,
            coverage_frames,
            index_change: update.index_change,
        })
    }

    pub fn insert_live_trades(
        &mut self,
        ticker_info: &TickerInfo,
        trades: &[Trade],
        basis: Basis,
        indicator_ids: &[IndicatorInstanceId],
        trade_data_enabled: bool,
    ) -> Option<LiveIndicatorUpdate> {
        if trades.is_empty() {
            return None;
        }
        let index = self.series_index.get(ticker_info).copied()?;

        let is_base = *ticker_info == self.base_ticker;
        let correction_start = is_base
            .then(|| match basis {
                Basis::Time(timeframe) => self.closed_trade_correction_start(trades, timeframe),
                Basis::Tick(_) | Basis::Event(_) => None,
            })
            .flatten();
        let previous_committed_len = if is_base {
            self.base_series()
                .map(|series| series.point_count().saturating_sub(1))
                .unwrap_or_default()
        } else {
            0
        };
        let scope = match basis {
            Basis::Tick(_) | Basis::Event(_) => self.series[index].insert_tick_trades(trades),
            Basis::Time(_) => self.series[index].insert_time_trades(trades),
        };
        let committed_len = if matches!(basis, Basis::Tick(_) | Basis::Event(_)) && is_base {
            self.base_series()
                .map(|series| series.point_count().saturating_sub(1))
                .unwrap_or_default()
        } else {
            previous_committed_len
        };
        let deferred_append = committed_len.saturating_sub(previous_committed_len) > 1;
        let newly_committed_frames = if deferred_append {
            self.committed_indicator_frames_from(previous_committed_len, trade_data_enabled)
        } else if committed_len > previous_committed_len {
            let frames = self.evaluate_closed_append_from(
                previous_committed_len,
                indicator_ids,
                trade_data_enabled,
            );
            self.preview_indicator_open_for(indicator_ids, trade_data_enabled);
            frames
        } else {
            Vec::new()
        };
        let coverage_frames = correction_start
            .map(|start| self.committed_indicator_frames_from(start, trade_data_enabled))
            .unwrap_or(newly_committed_frames);
        Some(LiveIndicatorUpdate {
            committed_bar: committed_len > previous_committed_len,
            rebuild_scope: if is_base && scope.is_full() {
                Some(IndicatorUpdateScope::Full)
            } else if deferred_append {
                Some(IndicatorUpdateScope::From(previous_committed_len))
            } else {
                None
            },
            closed_trade_correction: correction_start.is_some(),
            coverage_frames,
            index_change: KlineIndexChange::None,
        })
    }

    pub fn insert_historical_trades(
        &mut self,
        ticker_info: TickerInfo,
        trades: &[Trade],
        is_batches_done: bool,
        basis: Basis,
    ) -> bool {
        if matches!(basis, Basis::Tick(_)) {
            return false;
        }

        let Some(series) = self
            .series_index
            .get(&ticker_info)
            .copied()
            .and_then(|index| self.series.get_mut(index))
        else {
            return false;
        };

        if matches!(basis, Basis::Event(_)) {
            let room = super::TradeBarHistory::MAX_TRADES_PER_VIEW
                .saturating_sub(series.raw_trades().len());
            if room == 0 {
                self.event_history_batch.clear();
                return false;
            }
            self.event_history_batch.extend_from_slice(trades);
            if self.event_history_batch.len() > room {
                // Providers can deliver chunks newest-first. Keep the latest trades
                // across the request while staying within the per-view history limit.
                self.event_history_batch.sort_by_key(|trade| trade.time);
                let excess = self.event_history_batch.len() - room;
                self.event_history_batch.drain(..excess);
            }
            if self.event_history_batch.is_empty()
                || (!is_batches_done && self.event_history_batch.len() < room.min(32_768))
            {
                return false;
            }
            series.insert_event_history(&self.event_history_batch);
            self.event_history_batch.clear();
            return true;
        }
        if !trades.is_empty() {
            series.insert_historical_time_trades(trades);
        }
        !trades.is_empty() || is_batches_done
    }

    pub fn append_point_figure_closes(&mut self, closes: &[Trade]) {
        if let Some(series) = self.base_series_mut()
            && matches!(
                series.basis(),
                Basis::Event(crate::aggr::EventBars::PointAndFigure { .. })
            )
        {
            series.insert_tick_trades(closes);
        }
    }

    pub fn insert_historical_open_interest(
        &mut self,
        ticker_info: TickerInfo,
        series: &OpenInterestSeries,
        indicators: &IndicatorInstanceStore,
    ) -> HistoricalInputUpdate {
        if ticker_info != self.base_ticker {
            return HistoricalInputUpdate::Rejected;
        }
        let Some(idx) = self.series_index.get(&ticker_info).copied() else {
            return HistoricalInputUpdate::Rejected;
        };

        let has_open_interest_consumer = self
            .indicator_host
            .has_input_consumer(IndicatorInputSource::OpenInterest, indicators);
        if series.is_empty() {
            return HistoricalInputUpdate::NoData {
                has_consumer: has_open_interest_consumer,
            };
        }
        if !has_open_interest_consumer {
            return HistoricalInputUpdate::Ignored;
        }
        self.series[idx].insert_open_interest(series);
        HistoricalInputUpdate::Applied
    }

    pub fn recurring_profile_cache_requirements(
        &self,
        studies: impl IntoIterator<Item = KlineStudy>,
        basis: Basis,
    ) -> Vec<(Timeframe, PriceStep)> {
        let tick_size = self.tick_size();
        let mut recurring_intervals = studies
            .into_iter()
            .filter(|study| study.source() == StudyDataSource::Trades)
            .filter_map(|study| {
                study
                    .recurring_profile_interval()
                    .filter(|_| study.is_interval_available(basis))
                    .map(|interval| (interval, tick_size))
            })
            .collect::<Vec<_>>();
        recurring_intervals.sort_unstable();
        recurring_intervals.dedup();
        recurring_intervals
    }
}

/// `VAYNEX_DEBUG_KLINES=1`: log the newest candles after every history / live kline insert.
fn debug_klines(what: &str, series: &super::series::KlineSeries, n: usize) {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ON.get_or_init(|| std::env::var_os("VAYNEX_DEBUG_KLINES").is_some()) {
        return;
    }
    let mut tail = Vec::new();
    if let super::series::KlineSeriesPoints::Time(points) = series.points() {
        for (_, point) in points.rev().take(4) {
            let k = point.kline;
            tail.push(format!(
                "{} O{} H{} L{} C{}",
                k.time.0 / 1000 % 86_400,
                k.open.to_f64(),
                k.high.to_f64(),
                k.low.to_f64(),
                k.close.to_f64()
            ));
        }
    }
    log::info!("klines {what} (+{n}): {}", tail.join(" | "));
}

#[cfg(test)]
mod frame_tests {
    use super::*;
    use exchange::adapter::Exchange;
    use exchange::unit::{Price, Qty};
    use exchange::{Ticker, Volume};
    use std::time::Duration;

    /// Frames made over several window frames, and a run's bars checked against them, are what
    /// the chart gives when asked for all at once, also after trades come in.
    #[test]
    fn frames_made_bit_by_bit_equal_those_made_at_once() {
        const BARS: u64 = 1_500;
        let info = TickerInfo::new(
            Ticker::new("XAUUSDT", Exchange::BinanceLinear),
            0.01,
            0.001,
            None,
        );
        let basis = Basis::Time(Timeframe::M5);
        let t0 = 1_797_000_000_000 / 300_000 * 300_000;
        let klines: Vec<Kline> = (0..BARS)
            .map(|i| Kline {
                time: UnixMs::new(t0 + i * 300_000),
                open: Price::from_f64(4400.0),
                high: Price::from_f64(4402.0),
                low: Price::from_f64(4399.0),
                close: Price::from_f64(4400.0 + (i % 7) as f64 / 10.0),
                volume: Volume::empty_buy_sell(),
            })
            .collect();
        let trades = |seed: u64| -> Vec<Trade> {
            (0..4_000_u64)
                .map(|i| Trade {
                    aggregate_id: 0,
                    time: UnixMs::new(t0 + (i * 7_919 + seed) % (BARS * 300) * 1_000),
                    is_sell: i % 3 == 0,
                    price: Price::from_f64(4400.0 + (i % 11) as f64 / 10.0),
                    qty: Qty::from_f64(0.1 + (i % 13) as f64 / 10.0),
                })
                .collect()
        };
        let mut series = KlineSeries::new_with_basis(
            info,
            SeriesColor::default(),
            basis,
            PriceStep {
                units: Price::from_f64(0.1).units,
            },
        );
        series.insert_klines(&klines, basis);
        let mut data = KlineData::new(info, TickMultiplier(1));
        data.series.push(series);
        data.series_index.insert(info, 0);

        let mut kept = Vec::new();
        let mut then: Vec<IndicatorFrame> = Vec::new();
        for seed in 0..3 {
            data.base_series_mut()
                .expect("series")
                .insert_time_trades(&trades(seed));
            while !data.work_out_frames(true, Duration::from_micros(200)) {}
            let mut rounds = 0;
            while !data.grow_indicator_frames(&mut kept, true, Duration::from_micros(50)) {
                rounds += 1;
            }
            assert!(seed > 0 || rounds > 0);
            data.refresh_indicator_frames(&mut kept, true);
            let whole = data.committed_indicator_frames(true);
            assert!(whole.len() as u64 >= BARS - 1);
            assert!(whole == kept);
            // worked out before, or afresh: the same totals
            for point in data.base_series().expect("series").committed_points() {
                let now = point.footprint.trade_summary().map(|s| format!("{s:?}"));
                let mut fresh = point.footprint.clone();
                fresh.regroup(PriceStep {
                    units: Price::from_f64(0.1).units,
                });
                assert_eq!(now, fresh.trade_summary().map(|s| format!("{s:?}")));
            }
            assert_eq!(
                data.committed_frames_follow(&whole, true),
                Some(whole.len())
            );
            assert_eq!(
                data.committed_frames_follow(&whole[..700], true),
                Some(whole.len())
            );
            if !then.is_empty() {
                assert_eq!(data.committed_frames_follow(&then, true), None);
            }
            then = whole;
        }
    }
}
