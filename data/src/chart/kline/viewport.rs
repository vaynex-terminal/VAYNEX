use super::series::KlineSeries;
use crate::chart::Basis;
pub use crate::chart::axis::{
    PanelYValueRange, PanelYViewportLimits, ZOOM_SENSITIVITY, autoscale_span_limits,
};
pub use crate::chart::value::{PanelValueScale, Y_UNIT_STEP_FALLBACK, YUnit, YUnitRange};
use exchange::{Ticker, Timeframe, UnixMs};

use std::{ops::Range, sync::LazyLock};

pub const DEFAULT_HORIZONTAL_SPACING_PX: f32 = 5.0;
pub const MIN_HORIZONTAL_SPACING_PX: f32 = 2.0;
pub const MAX_HORIZONTAL_SPACING_PX: f32 = 360.0;

const BAR_CENTER_OFFSET_UNITS: f32 = 0.5;
const RIGHT_EDGE_INSET_PX: f32 = 1.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ChartStepMs(i64);

impl ChartStepMs {
    pub fn from_u64(step: u64) -> Self {
        let clamped = i64::try_from(step).unwrap_or(i64::MAX);
        Self(clamped.max(1))
    }

    pub fn get(self) -> i64 {
        self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ChartCoord(i64);

impl ChartCoord {
    fn from_u64_clamped(value: u64) -> Self {
        Self(i64::try_from(value).unwrap_or(i64::MAX))
    }

    pub fn from_unix_ms(value: UnixMs) -> Self {
        Self::from_u64_clamped(value.as_u64())
    }

    pub fn get(self) -> i64 {
        self.0
    }

    pub fn saturating_add_i64(self, rhs: i64) -> Self {
        Self(self.0.saturating_add(rhs))
    }

    pub fn saturating_sub_i64(self, rhs: i64) -> Self {
        Self(self.0.saturating_sub(rhs))
    }

    pub fn to_unix_ms_non_negative(self) -> UnixMs {
        UnixMs::new(u64::try_from(self.0.max(0)).unwrap_or(u64::MAX))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HorizontalWorld {
    spacing: f32,
    offset: f32,
}

impl HorizontalWorld {
    pub fn visible_window(self, data_bounds: (i64, i64), plot_width: f32) -> (i64, i64, f32) {
        let (_, data_max_x) = data_bounds;

        let span = self.spacing();
        let visible_units = (plot_width.max(1.0) / span).max(1.0);
        let right = data_max_x as f32 + self.offset();
        let left = right - visible_units + 1.0;
        let left_unit = left.floor() as i64;
        let right_unit = right.ceil() as i64;

        if right_unit <= left_unit {
            return (left_unit, left_unit.saturating_add(1), right);
        }

        (left_unit, right_unit, right)
    }

    pub fn new(spacing: f32, offset: f32) -> Self {
        let spacing = Self::normalized_spacing(spacing);

        Self { spacing, offset }
    }

    fn normalized_spacing(spacing: f32) -> f32 {
        if spacing.is_finite() {
            spacing.clamp(MIN_HORIZONTAL_SPACING_PX, MAX_HORIZONTAL_SPACING_PX)
        } else {
            DEFAULT_HORIZONTAL_SPACING_PX
        }
    }

    pub fn spacing(self) -> f32 {
        self.spacing
    }

    pub fn offset(self) -> f32 {
        self.offset
    }

    pub fn with_offset(self, offset: f32) -> Self {
        Self { offset, ..self }
    }

    pub fn axis_at_right_unit(self, right_unit: f32) -> WorldAxis {
        WorldAxis::new(
            self.spacing,
            -(right_unit + BAR_CENTER_OFFSET_UNITS) * self.spacing - RIGHT_EDGE_INSET_PX,
        )
    }

    /// Zoom so the screen span between `a` and `b` (plot x) fills the plot: a box zoom.
    pub fn zoom_to_span(
        self,
        current_right_unit: f32,
        a: f32,
        b: f32,
        origin: f32,
        plot_width: f32,
    ) -> Self {
        let (left, right) = (a.min(b), a.max(b));
        let width = (right - left).max(4.0);
        let axis = self.axis_at_right_unit(current_right_unit);
        let world_left = axis.screen_to_world(left, origin);
        let spacing = (self.spacing * plot_width.max(1.0) / width)
            .clamp(MIN_HORIZONTAL_SPACING_PX, MAX_HORIZONTAL_SPACING_PX);
        // the box's left edge lands on the plot's left edge
        let translation = -origin - world_left * spacing;
        let next_right_unit =
            (-translation - RIGHT_EDGE_INSET_PX) / spacing - BAR_CENTER_OFFSET_UNITS;
        Self {
            spacing,
            offset: self.offset + next_right_unit - current_right_unit,
        }
    }

    pub fn zoom_around_screen(
        self,
        current_right_unit: f32,
        cursor_screen: f32,
        origin: f32,
        delta: f32,
    ) -> Self {
        let axis = self.axis_at_right_unit(current_right_unit);
        let spacing = (self.spacing * (delta / ZOOM_SENSITIVITY).exp())
            .clamp(MIN_HORIZONTAL_SPACING_PX, MAX_HORIZONTAL_SPACING_PX);
        let cursor_world = axis.screen_to_world(cursor_screen, origin);
        let translation = cursor_screen - origin - cursor_world * spacing;
        let next_right_unit =
            (-translation - RIGHT_EDGE_INSET_PX) / spacing - BAR_CENTER_OFFSET_UNITS;

        Self {
            spacing,
            offset: self.offset + next_right_unit - current_right_unit,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WorldAxis {
    spacing: f32,
    translation: f32,
}

impl WorldAxis {
    fn new(spacing: f32, translation: f32) -> Self {
        Self {
            spacing: spacing.max(f32::EPSILON),
            translation,
        }
    }

    pub fn spacing(self) -> f32 {
        self.spacing
    }

    pub fn world_to_screen(self, world: f32, origin: f32) -> f32 {
        origin + world * self.spacing + self.translation
    }

    pub fn screen_to_world(self, screen: f32, origin: f32) -> f32 {
        (screen - origin - self.translation) / self.spacing
    }

    pub fn screen_to_logical_index(self, screen: f32, origin: f32) -> f32 {
        self.screen_to_world(screen, origin) - BAR_CENTER_OFFSET_UNITS
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct TickIndex(u64);

impl TickIndex {
    pub const ZERO: Self = Self(0);

    #[inline]
    pub fn as_u64(self) -> u64 {
        self.0
    }

    pub fn from_u64(value: u64) -> Self {
        Self(value)
    }
}

/// Fractional bucket position of `time` for calendar timeframes (bucket index plus the
/// elapsed share of that bucket), so months of different lengths each span one unit.
fn calendar_units(timeframe: Timeframe, time: UnixMs) -> f64 {
    let t = time.as_u64();
    let start = timeframe.bucket_start(t);
    let len = timeframe.bucket_len(t) as f64;
    timeframe.bucket_index(t) as f64 + (t - start) as f64 / len
}

#[derive(Debug, Clone, Copy)]
pub enum XAxis {
    Time {
        timeframe: Timeframe,
        anchor: UnixMs,
        sessions: AxisSessions,
    },
    Tick {
        anchor: TickIndex,
    },
}

/// Trading hours belong to the chart's actual feed, rather than to its displayed asset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AxisSessions {
    Continuous,
    BrokerWeekends,
    ConvertedGold,
    MexcUs30,
}

impl AxisSessions {
    pub fn for_ticker(ticker: &Ticker) -> Self {
        if exchange::adapter::convert::is_convert(ticker) {
            Self::ConvertedGold
        } else if *ticker == Ticker::new("US30_USDT", exchange::adapter::Exchange::MexcLinear) {
            Self::MexcUs30
        } else if ticker.exchange.is_quote_feed() {
            Self::BrokerWeekends
        } else {
            Self::Continuous
        }
    }

    pub fn for_series(series: &[KlineSeries]) -> Self {
        let mut sessions = series
            .iter()
            .map(|series| Self::for_ticker(&series.ticker_info.ticker));
        let first = sessions.next().unwrap_or(Self::Continuous);
        // A comparison series can have live prices while the base symbol is closed.
        // Use wall time on a shared axis so its traded candles do not pile up.
        if sessions.all(|other| other == first) {
            first
        } else {
            Self::Continuous
        }
    }

    fn compress(self, timeframe: Timeframe, time: i64) -> i64 {
        match self {
            Self::Continuous => time,
            Self::MexcUs30 => mexc_us30_session_gaps(timeframe).compress(time),
            Self::ConvertedGold if timeframe < Timeframe::D1 => {
                gold_session_gaps(timeframe).compress(time)
            }
            _ => WeekendGap::new(timeframe).compress(time),
        }
    }

    fn expand(self, timeframe: Timeframe, time: i64) -> i64 {
        match self {
            Self::Continuous => time,
            Self::MexcUs30 => mexc_us30_session_gaps(timeframe).expand(time),
            Self::ConvertedGold if timeframe < Timeframe::D1 => {
                gold_session_gaps(timeframe).expand(time)
            }
            _ => WeekendGap::new(timeframe).expand(time),
        }
    }

    pub fn scheduled_closed(self, timeframe: Timeframe, time: UnixMs) -> bool {
        if timeframe.is_calendar() {
            return false;
        }
        let stamp = time.as_u64();
        match self {
            Self::Continuous => false,
            Self::ConvertedGold => exchange::adapter::convert::cfd_bar_closed(stamp, timeframe),
            Self::BrokerWeekends if timeframe == Timeframe::D1 => {
                matches!((stamp / 86_400_000 + 4) % 7, 0 | 6)
            }
            _ => {
                self.compress(timeframe, stamp as i64)
                    == self.compress(timeframe, stamp.saturating_add(1) as i64)
            }
        }
    }

    pub(crate) fn translate(
        self,
        timeframe: Timeframe,
        time: UnixMs,
        origin: UnixMs,
        current: UnixMs,
    ) -> UnixMs {
        let compress = |t: UnixMs| self.compress(timeframe, t.as_u64() as i64);
        let moved = compress(time).saturating_add(compress(current) - compress(origin));
        UnixMs::new(self.expand(timeframe, moved).max(0) as u64)
    }
}

#[derive(Clone, Copy)]
struct SessionGap {
    start: i64,
    end: i64,
    removed_before: i64,
}

struct SessionGaps(Vec<SessionGap>);

impl SessionGaps {
    fn from_windows(windows: impl IntoIterator<Item = (i64, i64)>, step: i64) -> Self {
        let mut removed_before = 0;
        Self(
            windows
                .into_iter()
                .filter_map(|(start, end)| {
                    // A bucket that has any tradable time stays visible.
                    let start = (start + step - 1).div_euclid(step) * step;
                    let end = end.div_euclid(step) * step;
                    if end <= start {
                        return None;
                    }
                    let gap = SessionGap {
                        start,
                        end,
                        removed_before,
                    };
                    removed_before += end - start;
                    Some(gap)
                })
                .collect(),
        )
    }

    fn compress(&self, time: i64) -> i64 {
        let index = self.0.partition_point(|gap| gap.start <= time);
        self.0[..index].last().map_or(time, |gap| {
            time - gap.removed_before - (time.min(gap.end) - gap.start)
        })
    }

    fn expand(&self, time: i64) -> i64 {
        let index = self
            .0
            .partition_point(|gap| gap.start - gap.removed_before <= time);
        self.0[..index].last().map_or(time, |gap| {
            time.saturating_add(gap.removed_before + gap.end - gap.start)
        })
    }
}

/// US30 traded in scheduled sessions from listing until MEXC switched it to 24/7
/// on 8 June 2026. UTC candle buckets that straddle a reopening remain visible.
fn mexc_us30_session_gaps(timeframe: Timeframe) -> &'static SessionGaps {
    const HALF_HOUR: i64 = 30 * 60_000;
    const HOUR: i64 = 2 * HALF_HOUR;
    const DAY: i64 = 24 * HOUR;
    fn midnight(month: u32, day: u32) -> i64 {
        chrono::NaiveDate::from_ymd_opt(2026, month, day)
            .unwrap()
            .and_hms_opt(0, 0, 0)
            .unwrap()
            .and_utc()
            .timestamp_millis()
    }
    static WINDOWS: LazyLock<Vec<(i64, i64)>> = LazyLock::new(|| {
        let listing = midnight(1, 29) + 10 * HOUR + 14 * 60_000;
        let continuous = midnight(6, 8);
        let holidays = [midnight(2, 16), midnight(4, 3), midnight(5, 25)];
        let mut windows = Vec::new();
        let mut start = None;
        let first = ((listing + HALF_HOUR - 1) / HALF_HOUR) * HALF_HOUR;
        for t in (first..continuous).step_by(HALF_HOUR as usize) {
            let summer = exchange::TradingDay::NewYorkClose.lead_ms(t as u64) == 3 * HOUR as u64;
            let ny = t - if summer { 4 * HOUR } else { 5 * HOUR };
            let weekday = (ny.div_euclid(DAY) + 3).rem_euclid(7); // Monday = 0.
            let local_time = ny.rem_euclid(DAY);
            let closed = holidays.contains(&(t - t.rem_euclid(DAY)))
                || match weekday {
                    4 => local_time >= 16 * HOUR + HALF_HOUR,
                    5 => true,
                    6 => local_time < 19 * HOUR,
                    _ => (17 * HOUR..19 * HOUR).contains(&local_time),
                };
            match (start, closed) {
                (None, true) => start = Some(t),
                (Some(from), false) => {
                    windows.push((from, t));
                    start = None;
                }
                _ => {}
            }
        }
        if let Some(from) = start {
            windows.push((from, continuous));
        }
        windows
    });
    static M30: LazyLock<SessionGaps> =
        LazyLock::new(|| SessionGaps::from_windows(WINDOWS.iter().copied(), HALF_HOUR));
    static H1: LazyLock<SessionGaps> =
        LazyLock::new(|| SessionGaps::from_windows(WINDOWS.iter().copied(), HOUR));
    static H2: LazyLock<SessionGaps> =
        LazyLock::new(|| SessionGaps::from_windows(WINDOWS.iter().copied(), 2 * HOUR));
    static H4: LazyLock<SessionGaps> =
        LazyLock::new(|| SessionGaps::from_windows(WINDOWS.iter().copied(), 4 * HOUR));
    static H12: LazyLock<SessionGaps> =
        LazyLock::new(|| SessionGaps::from_windows(WINDOWS.iter().copied(), 12 * HOUR));
    static D1: LazyLock<SessionGaps> =
        LazyLock::new(|| SessionGaps::from_windows(WINDOWS.iter().copied(), DAY));
    match timeframe {
        Timeframe::H1 => &H1,
        Timeframe::H2 => &H2,
        Timeframe::H4 => &H4,
        Timeframe::H12 => &H12,
        Timeframe::D1 => &D1,
        _ => &M30,
    }
}

fn gold_session_gaps(timeframe: Timeframe) -> &'static SessionGaps {
    const HOUR: i64 = 3_600_000;
    const DAY: i64 = 24 * HOUR;
    // Covers the Unix-epoch history domain through 2100. The converted feed's
    // schedule can only change at 17:00/18:00 New York (21:00–23:00 UTC).
    const END_2100: i64 = 4_133_980_800_000;
    static WINDOWS: LazyLock<Vec<(i64, i64)>> = LazyLock::new(|| {
        let mut windows = Vec::new();
        let mut closing = None;
        for midnight in (0..END_2100).step_by(DAY as usize) {
            for hour in 21..=23 {
                let time = midnight + hour * HOUR;
                let closed = exchange::adapter::convert::cfd_closed(time as u64);
                match (closing, closed) {
                    (None, true) => closing = Some(time),
                    (Some(start), false) => {
                        windows.push((start, time));
                        closing = None;
                    }
                    _ => {}
                }
            }
        }
        if let Some(start) = closing {
            windows.push((start, END_2100));
        }
        windows
    });
    static H1: LazyLock<SessionGaps> =
        LazyLock::new(|| SessionGaps::from_windows(WINDOWS.iter().copied(), HOUR));
    static H2: LazyLock<SessionGaps> =
        LazyLock::new(|| SessionGaps::from_windows(WINDOWS.iter().copied(), 2 * HOUR));
    static H4: LazyLock<SessionGaps> =
        LazyLock::new(|| SessionGaps::from_windows(WINDOWS.iter().copied(), 4 * HOUR));
    static H12: LazyLock<SessionGaps> =
        LazyLock::new(|| SessionGaps::from_windows(WINDOWS.iter().copied(), 12 * HOUR));
    match timeframe {
        Timeframe::H2 => &H2,
        Timeframe::H4 => &H4,
        Timeframe::H12 => &H12,
        _ => &H1,
    }
}

/// The weekly close of broker CFD markets (Friday 22:00 to Sunday 22:00 UTC, trimmed inward to
/// whole bars so no bar of the session falls inside it), removed from the time axis.
#[derive(Debug, Clone, Copy)]
struct WeekendGap {
    /// Window start / end from Monday 00:00 UTC, in ms.
    start: i64,
    len: i64,
}

impl WeekendGap {
    const WEEK: i64 = 7 * 86_400_000;
    /// Monday 1970-01-05 00:00 UTC.
    const MONDAY: i64 = 4 * 86_400_000;

    fn new(timeframe: Timeframe) -> Self {
        let step = timeframe.to_milliseconds().max(1) as i64;
        if step >= 86_400_000 {
            // daily bars are trading days, Monday to Friday
            return Self {
                start: 5 * 86_400_000,
                len: 2 * 86_400_000,
            };
        }
        let close: i64 = 4 * 86_400_000 + 22 * 3_600_000; // Friday 22:00
        let open: i64 = 6 * 86_400_000 + 22 * 3_600_000; // Sunday 22:00
        let start = (close + step - 1).div_euclid(step) * step;
        let end = open.div_euclid(step) * step;
        Self {
            start,
            len: (end - start).max(0),
        }
    }

    /// Time with every weekend window before it taken out.
    fn compress(self, t: i64) -> i64 {
        let rel = t - Self::MONDAY;
        let week = rel.div_euclid(Self::WEEK);
        let within = rel.rem_euclid(Self::WEEK);
        t - week * self.len - (within - self.start).clamp(0, self.len)
    }

    /// Inverse of `compress` (a time inside a window comes back as the window's end).
    fn expand(self, c: i64) -> i64 {
        let open = Self::WEEK - self.len;
        let rel = c - Self::MONDAY;
        let week = rel.div_euclid(open);
        let within = rel.rem_euclid(open);
        let extra = if within >= self.start { self.len } else { 0 };
        Self::MONDAY + week * Self::WEEK + within + extra
    }
}

impl XAxis {
    pub fn for_series(basis: Basis, series: &[KlineSeries]) -> Option<Self> {
        match basis {
            Basis::Time(timeframe) => {
                let anchor = series
                    .iter()
                    .filter_map(KlineSeries::latest_point)
                    .map(|point| point.kline.time)
                    .max()?;
                let sessions = AxisSessions::for_series(series);
                Some(Self::Time {
                    timeframe,
                    anchor,
                    sessions,
                })
            }
            Basis::Tick(_) | Basis::Event(_) => series
                .iter()
                .any(|series| series.point_count() > 0)
                .then_some(Self::Tick {
                    anchor: TickIndex::ZERO,
                }),
        }
    }

    pub fn data_bounds(self, series: &[KlineSeries]) -> Option<(i64, i64)> {
        match self {
            Self::Time { .. } => series
                .iter()
                .filter_map(|series| {
                    let first = series.first_point()?.kline.time;
                    let last = series.latest_point()?.kline.time;
                    Some((self.unit_from_time(first), self.unit_from_time(last)))
                })
                .reduce(|(min, max), (first, last)| (min.min(first), max.max(last))),
            Self::Tick { .. } => {
                let point_count = series.iter().map(KlineSeries::point_count).max()?;
                let last = self.unit_from_tick(TickIndex::ZERO);
                let first =
                    self.unit_from_tick(TickIndex::from_u64(point_count.saturating_sub(1) as u64));
                Some((first, last))
            }
        }
    }

    pub fn visible_window(
        self,
        data_bounds: (i64, i64),
        output_offset: i64,
        world: HorizontalWorld,
        plot_width: f32,
    ) -> (i64, i64, f32) {
        let (min_extension, max_extension) = self.output_domain_expansion(output_offset);
        world.visible_window(
            (
                data_bounds.0.saturating_add(min_extension),
                data_bounds.1.saturating_add(max_extension),
            ),
            plot_width,
        )
    }

    pub fn output_domain_expansion(self, offset: i64) -> (i64, i64) {
        match self {
            Self::Time { .. } => (0, offset),
            Self::Tick { .. } => (offset.saturating_neg(), 0),
        }
    }

    #[inline]
    pub fn unit_from_time(self, value: UnixMs) -> i64 {
        match self {
            Self::Time {
                timeframe, anchor, ..
            } if timeframe.is_calendar() => {
                timeframe.buckets_between(anchor.as_u64(), value.as_u64())
            }
            Self::Time {
                timeframe,
                anchor,
                sessions,
            } => {
                let aligned =
                    sessions.compress(timeframe, value.floor_to(timeframe).as_u64() as i64);
                let anchor = sessions.compress(timeframe, anchor.as_u64() as i64);
                let step = timeframe.to_milliseconds().max(1) as i64;
                aligned.saturating_sub(anchor).div_euclid(step)
            }
            Self::Tick { .. } => 0,
        }
    }

    /// `unit_from_time_f32` for many times: the anchor is worked out once.
    pub fn units_of_times(self) -> impl Fn(UnixMs) -> Option<f32> {
        let from = match self {
            Self::Time {
                timeframe,
                anchor,
                sessions,
            } if !timeframe.is_calendar() => Some((
                timeframe,
                sessions,
                sessions.compress(timeframe, anchor.as_u64() as i64),
            )),
            _ => None,
        };
        move |value| match from {
            Some((timeframe, sessions, anchor)) => {
                let delta_ms = sessions.compress(timeframe, value.as_u64() as i64) - anchor;
                Some((delta_ms as f64 / timeframe.to_milliseconds().max(1) as f64) as f32)
            }
            None => self.unit_from_time_f32(value),
        }
    }

    pub fn unit_from_time_f32(self, value: UnixMs) -> Option<f32> {
        match self {
            Self::Time {
                timeframe, anchor, ..
            } if timeframe.is_calendar() => {
                Some((calendar_units(timeframe, value) - calendar_units(timeframe, anchor)) as f32)
            }
            Self::Time {
                timeframe,
                anchor,
                sessions,
            } => {
                let delta_ms = sessions.compress(timeframe, value.as_u64() as i64)
                    - sessions.compress(timeframe, anchor.as_u64() as i64);
                Some((delta_ms as f64 / timeframe.to_milliseconds().max(1) as f64) as f32)
            }
            Self::Tick { .. } => None,
        }
    }

    pub fn skips_closed_sessions(self) -> bool {
        matches!(self, Self::Time { timeframe, sessions, .. }
            if !timeframe.is_calendar() && sessions != AxisSessions::Continuous)
    }

    pub fn in_skipped_gap(self, time: UnixMs) -> bool {
        match self {
            Self::Time {
                timeframe,
                sessions,
                ..
            } if self.skips_closed_sessions() => {
                let time = time.as_u64() as i64;
                sessions.compress(timeframe, time) == sessions.compress(timeframe, time + 1)
            }
            _ => false,
        }
    }

    #[inline]
    pub fn unit_from_tick(self, value: TickIndex) -> i64 {
        match self {
            Self::Tick { anchor } => {
                let anchor = ChartCoord::from_u64_clamped(anchor.as_u64()).get();
                let index = ChartCoord::from_u64_clamped(value.as_u64()).get();

                anchor.saturating_sub(index)
            }
            Self::Time { .. } => 0,
        }
    }

    #[inline]
    pub fn time_from_unit(self, unit: i64) -> Option<UnixMs> {
        match self {
            Self::Time {
                timeframe, anchor, ..
            } if timeframe.is_calendar() => Some(anchor.offset_by_timeframe(timeframe, unit)),
            Self::Time {
                timeframe,
                anchor,
                sessions,
            } => {
                let step = timeframe.to_milliseconds().max(1) as i64;
                let target = sessions
                    .compress(timeframe, anchor.as_u64() as i64)
                    .saturating_add(unit.saturating_mul(step));
                Some(UnixMs::new(sessions.expand(timeframe, target).max(0) as u64))
            }
            Self::Tick { .. } => None,
        }
    }

    pub fn time_from_unit_f32(self, unit: f32) -> Option<UnixMs> {
        if !unit.is_finite() {
            return None;
        }

        match self {
            Self::Time {
                timeframe, anchor, ..
            } if timeframe.is_calendar() => {
                let target = calendar_units(timeframe, anchor) + f64::from(unit);
                let index = target.floor();
                let start =
                    timeframe.bucket_start_at(index.clamp(i64::MIN as f64, i64::MAX as f64) as i64);
                let len = timeframe.bucket_len(start) as f64;
                Some(UnixMs::new(
                    start.saturating_add(((target - index) * len).round() as u64),
                ))
            }
            Self::Time {
                timeframe,
                anchor,
                sessions,
            } => {
                let offset = (f64::from(unit) * timeframe.to_milliseconds() as f64).round() as i64;
                let target = sessions
                    .compress(timeframe, anchor.as_u64() as i64)
                    .saturating_add(offset);
                Some(UnixMs::new(sessions.expand(timeframe, target).max(0) as u64))
            }
            Self::Tick { .. } => None,
        }
    }

    #[inline]
    pub fn tick_from_unit(self, unit: i64) -> Option<TickIndex> {
        match self {
            Self::Tick { anchor } => {
                let anchor = anchor.as_u64();
                if unit >= 0 {
                    anchor.checked_sub(unit as u64).map(TickIndex)
                } else {
                    anchor.checked_add(unit.unsigned_abs()).map(TickIndex)
                }
            }
            Self::Time { .. } => None,
        }
    }

    #[inline]
    pub fn step_ms(self, step_units: i64) -> u64 {
        match self {
            Self::Time { timeframe, .. } => {
                let step = step_units.max(1) as u64;
                timeframe.to_milliseconds().max(1).saturating_mul(step)
            }
            Self::Tick { .. } => 1,
        }
    }

    pub fn bucket_start(self, unit: i64) -> Option<UnixMs> {
        let Self::Time { timeframe, .. } = self else {
            return None;
        };
        Some(self.time_from_unit(unit)?.floor_to(timeframe))
    }

    pub fn bucket_end(self, unit: i64) -> Option<UnixMs> {
        let Self::Time { timeframe, .. } = self else {
            return None;
        };
        Some(
            self.bucket_start(unit)?
                .next_bucket(timeframe)
                .saturating_sub(1),
        )
    }

    pub fn output_unit(self, source_unit: i64, offset_bars: i64) -> i64 {
        match self {
            Self::Time { .. } => source_unit.saturating_add(offset_bars),
            Self::Tick { .. } => source_unit.saturating_sub(offset_bars),
        }
    }

    pub fn source_unit(self, output_unit: i64, offset_bars: i64) -> i64 {
        match self {
            Self::Time { .. } => output_unit.saturating_sub(offset_bars),
            Self::Tick { .. } => output_unit.saturating_add(offset_bars),
        }
    }

    pub fn source_window(self, min: i64, max: i64, offsets: &[i64]) -> (i64, i64) {
        let mut source_min = min;
        let mut source_max = max;
        for &offset in offsets {
            source_min = source_min.min(self.source_unit(min, offset));
            source_max = source_max.max(self.source_unit(max, offset));
        }
        (source_min.saturating_sub(1), source_max.saturating_add(1))
    }
}

#[derive(Debug, Clone)]
pub struct BarUnitWindow {
    values: Vec<i64>,
    start_index: usize,
}

impl BarUnitWindow {
    pub(crate) fn from_units(values: Vec<i64>, start_index: usize) -> Self {
        Self {
            values,
            start_index,
        }
    }

    pub fn values(&self) -> &[i64] {
        &self.values
    }

    pub fn start_index(&self) -> usize {
        self.start_index
    }

    pub fn global_index(&self, local_index: usize) -> Option<usize> {
        self.start_index.checked_add(local_index)
    }

    pub fn global_range(&self, local_range: Range<usize>) -> Range<usize> {
        self.start_index.saturating_add(local_range.start)
            ..self.start_index.saturating_add(local_range.end)
    }

    pub fn unit_at_global_index(&self, index: usize) -> Option<i64> {
        index
            .checked_sub(self.start_index)
            .and_then(|local_index| self.values.get(local_index).copied())
    }

    pub fn index_range(&self, min: i64, max: i64) -> Range<usize> {
        self.values.partition_point(|&unit| unit < min)
            ..self.values.partition_point(|&unit| unit <= max)
    }

    pub fn output_range(
        &self,
        axis: XAxis,
        min: i64,
        max: i64,
        offset: i64,
        end: usize,
    ) -> Range<usize> {
        let values = &self.values[..end];
        values.partition_point(|&unit| axis.output_unit(unit, offset) < min)
            ..values.partition_point(|&unit| axis.output_unit(unit, offset) <= max)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrimaryViewportState {
    Auto,
    Manual { range: Option<YUnitRange> },
}

impl PrimaryViewportState {
    pub fn is_auto(self) -> bool {
        matches!(self, Self::Auto)
    }

    pub fn range(self) -> Option<YUnitRange> {
        match self {
            Self::Auto => None,
            Self::Manual { range } => range,
        }
    }

    pub fn disable(&mut self) -> bool {
        if !self.is_auto() {
            return false;
        }

        *self = Self::Manual { range: None };
        true
    }

    pub fn set_range(&mut self, range: YUnitRange) -> bool {
        let next = Self::Manual { range: Some(range) };
        if *self == next {
            return false;
        }

        *self = next;
        true
    }

    pub fn reset(&mut self) -> bool {
        if matches!(self, Self::Auto) {
            return false;
        }

        *self = Self::Auto;
        true
    }

    pub fn toggle(&mut self) -> bool {
        if self.is_auto() {
            *self = Self::Manual { range: None };
        } else {
            *self = Self::Auto;
        }
        true
    }
}

#[cfg(test)]
mod calendar_axis_tests {
    use super::{AxisSessions, XAxis};
    use exchange::{Ticker, Timeframe, UnixMs, adapter::Exchange};

    fn ms(y: i32, m: u32, d: u32) -> UnixMs {
        UnixMs::new(
            chrono::NaiveDate::from_ymd_opt(y, m, d)
                .unwrap()
                .and_hms_opt(0, 0, 0)
                .unwrap()
                .and_utc()
                .timestamp_millis() as u64,
        )
    }

    #[test]
    fn month_bars_sit_one_unit_apart() {
        let axis = XAxis::Time {
            timeframe: Timeframe::MN1,
            anchor: ms(2026, 11, 1),
            sessions: AxisSessions::Continuous,
        };
        assert_eq!(axis.unit_from_time(ms(2026, 11, 1)), 0);
        assert_eq!(axis.unit_from_time(ms(2026, 2, 1)), -9);
        assert_eq!(axis.unit_from_time(ms(2026, 2, 27)), -9);
        assert_eq!(axis.unit_from_time(ms(2024, 11, 1)), -24);
        assert_eq!(axis.time_from_unit(-9), Some(ms(2026, 2, 1)));
        assert_eq!(axis.time_from_unit(2), Some(ms(2027, 1, 1)));
        assert_eq!(axis.bucket_end(-9), Some(ms(2026, 3, 1).saturating_sub(1)));
        let mid = axis.unit_from_time_f32(ms(2026, 2, 15)).unwrap();
        assert!((mid + 9.0 - 0.5).abs() < 1e-3, "{mid}");
        assert_eq!(axis.time_from_unit_f32(-8.5), Some(ms(2026, 2, 15)));
    }

    #[test]
    fn broker_weekend_is_left_out() {
        // Friday 2026-11-13 21:00 UTC is the last H1 bar, Sunday 2026-11-15 22:00 the next
        let h = |d: u32, hour: u64| UnixMs::new(ms(2026, 11, d).as_u64() + hour * 3_600_000);
        let axis = XAxis::Time {
            timeframe: Timeframe::H1,
            anchor: h(16, 0),
            sessions: AxisSessions::BrokerWeekends,
        };
        let friday = axis.unit_from_time(h(13, 21));
        let sunday = axis.unit_from_time(h(15, 22));
        assert_eq!(sunday - friday, 1);
        assert_eq!(axis.unit_from_time(h(16, 0)), 0);
        assert_eq!(axis.time_from_unit(sunday), Some(h(15, 22)));
        assert_eq!(axis.time_from_unit(friday), Some(h(13, 21)));
        assert_eq!(
            axis.unit_from_time(h(9, 0)) - axis.unit_from_time(h(10, 0)),
            -24
        );
        // H4: Friday 20:00 then Sunday 20:00 (the bar holding the 22:00 open)
        let axis = XAxis::Time {
            timeframe: Timeframe::H4,
            anchor: h(16, 0),
            sessions: AxisSessions::BrokerWeekends,
        };
        assert_eq!(
            axis.unit_from_time(h(15, 20)) - axis.unit_from_time(h(13, 20)),
            1
        );
        let f = axis.unit_from_time_f32(h(15, 20)).unwrap();
        assert_eq!(axis.units_of_times()(h(15, 20)), Some(f));
        assert!((f - axis.unit_from_time(h(15, 20)) as f32).abs() < 1e-3);
    }

    #[test]
    fn converted_gold_axis_uses_the_feed_calendar_at_every_timeframe() {
        const HOUR: u64 = 3_600_000;
        // The week covering each New York DST transition, and the screenshot week.
        for start in [
            ms(2026, 3, 5),
            ms(2026, 10, 29),
            ms(2026, 12, 3),
            ms(2026, 7, 10),
        ] {
            for timeframe in Timeframe::KLINE {
                let step = timeframe.to_milliseconds();
                let anchor = start.floor_to(timeframe);
                let axis = XAxis::Time {
                    timeframe,
                    anchor,
                    sessions: AxisSessions::ConvertedGold,
                };
                let mut previous = None;
                let mut time = anchor;
                let limit = start.as_u64() + 9 * 24 * HOUR;
                while time.as_u64() < limit {
                    let closed =
                        exchange::adapter::convert::cfd_bar_closed(time.as_u64(), timeframe);
                    assert_eq!(axis.in_skipped_gap(time), closed, "{timeframe:?} {time:?}");
                    if !closed {
                        let unit = axis.unit_from_time(time);
                        if let Some(previous) = previous {
                            assert_eq!(unit, previous + 1, "{timeframe:?} {time:?}");
                        }
                        assert_eq!(axis.time_from_unit(unit), Some(time));
                        assert_eq!(axis.time_from_unit_f32(unit as f32), Some(time));
                        assert_eq!(
                            axis.bucket_end(unit),
                            Some(time.next_bucket(timeframe).saturating_sub(1))
                        );
                        if !timeframe.is_calendar() {
                            let mid = time.saturating_add(step / 2);
                            assert_eq!(axis.time_from_unit_f32(unit as f32 + 0.5), Some(mid));
                        }
                        previous = Some(unit);
                    }
                    time = time.next_bucket(timeframe);
                }
            }
        }
    }

    #[test]
    fn only_the_converted_gold_feed_compacts_the_daily_pause() {
        let date = ms(2026, 12, 3);
        let before_close = date.saturating_add(21 * 3_600_000 + 59 * 60_000);
        let reopen = date.saturating_add(23 * 3_600_000);
        let gold = exchange::adapter::convert::ticker();
        let closed = AxisSessions::for_ticker(&gold);
        assert_eq!(closed, AxisSessions::ConvertedGold);
        let gold_axis = XAxis::Time {
            timeframe: Timeframe::M1,
            anchor: reopen,
            sessions: closed,
        };
        assert_eq!(gold_axis.unit_from_time(before_close), -1);
        // Omit one open candle on both sides: both missing minutes remain visible.
        assert_eq!(
            gold_axis.unit_from_time(before_close.saturating_sub(60_000)),
            -2
        );
        assert_eq!(gold_axis.unit_from_time(reopen.saturating_add(60_000)), 1);
        assert_eq!(
            closed.translate(Timeframe::M1, before_close, before_close, reopen),
            reopen
        );

        for (exchange, symbol) in [
            (Exchange::BinanceLinear, "XAUUSDT"),
            (Exchange::BinanceLinear, "XAGUSDT"),
            (Exchange::BinanceLinear, "PAXGUSDT"),
            (Exchange::BinanceLinear, "XAUTUSDT"),
            (Exchange::BinanceLinear, "BTCUSDT"),
            (Exchange::BinanceLinear, "NVDAUSDT"),
            (Exchange::BinanceLinear, "CLUSDT"),
            (Exchange::HyperliquidLinear, "xyz:XYZ100"),
            (Exchange::BybitLinear, "EURUSDUSDT"),
            (Exchange::BybitLinear, "BZUSDT"),
        ] {
            let sessions = AxisSessions::for_ticker(&Ticker::new(symbol, exchange));
            assert_eq!(sessions, AxisSessions::Continuous, "{symbol}");
            let axis = XAxis::Time {
                timeframe: Timeframe::M1,
                anchor: reopen,
                sessions,
            };
            assert_eq!(axis.unit_from_time(before_close), -61, "{symbol}");
            assert_eq!(axis.time_from_unit(-1), Some(reopen.saturating_sub(60_000)));
        }
    }

    #[test]
    fn mexc_us30_keeps_the_old_session_and_new_continuous_period() {
        let timestamp = |s: &str| {
            UnixMs::new(
                chrono::DateTime::parse_from_rfc3339(s)
                    .unwrap()
                    .timestamp_millis() as u64,
            )
        };
        let s = AxisSessions::for_ticker(&Ticker::new("US30_USDT", Exchange::MexcLinear));
        let before = timestamp("2026-06-05T20:29:00Z");
        let reopen = timestamp("2026-06-07T23:00:00Z");
        let axis = XAxis::Time {
            timeframe: Timeframe::M1,
            anchor: reopen,
            sessions: s,
        };
        assert_eq!(axis.unit_from_time(before), -1);
        assert_eq!(axis.time_from_unit(-1), Some(before));
        assert!(!s.scheduled_closed(Timeframe::H1, timestamp("2026-06-05T20:00:00Z")));
        assert!(s.scheduled_closed(Timeframe::H1, timestamp("2026-06-05T21:00:00Z")));
        assert!(s.scheduled_closed(Timeframe::D1, timestamp("2026-04-03T00:00:00Z")));
        assert!(s.scheduled_closed(Timeframe::M5, timestamp("2026-02-04T22:05:00Z")));
        assert!(!s.scheduled_closed(Timeframe::M5, timestamp("2026-06-09T22:05:00Z")));
        assert!(!s.scheduled_closed(Timeframe::M5, timestamp("2026-06-13T20:30:00Z")));
    }

    #[test]
    fn week_bars_open_monday() {
        let axis = XAxis::Time {
            timeframe: Timeframe::W1,
            anchor: ms(2026, 11, 16),
            sessions: AxisSessions::Continuous,
        };
        assert_eq!(axis.unit_from_time(ms(2026, 11, 15)), -1);
        assert_eq!(axis.unit_from_time(ms(2026, 11, 22)), 0);
        assert_eq!(axis.time_from_unit(-1), Some(ms(2026, 11, 9)));
        assert_eq!(axis.bucket_start(-1), Some(ms(2026, 11, 9)));
    }
}
