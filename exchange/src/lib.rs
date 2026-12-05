pub mod adapter;
pub mod asset_class;
pub mod clock;
pub mod depth;
mod error;
mod serde_util;
pub mod unit;

pub use adapter::{Event, proxy};
use adapter::{Exchange, MarketKind};

use unit::price::de_price_from_number;
use unit::price::{Price, PriceStep};
pub use unit::qty::SizeUnit;
use unit::qty::de_qty_from_number;
pub use unit::time::{UnixMs, UnixMsRangeError};
use unit::{ContractSize, MinQtySize, MinTicksize, Qty};

use serde::{Deserialize, Serialize};
use std::{fmt, hash::Hash};

/// Desired frequency for orderbook depth updates.
///
/// Maps user-selected update intervals to exchange-specific depth levels.
/// Used for some exchanges that determine push frequency based on subscribed depth level
/// (e.g., Bybit pushes every 300ms for 1000-level depth, 100ms for 200-level).
#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize, PartialOrd, Ord,
)]
pub enum PushFrequency {
    #[default]
    ServerDefault,
    Custom(Timeframe),
}

impl std::fmt::Display for PushFrequency {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PushFrequency::ServerDefault => write!(f, "Server Default"),
            PushFrequency::Custom(tf) => write!(f, "{}", tf),
        }
    }
}

impl std::fmt::Display for Timeframe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}",
            match self {
                Timeframe::MS100 => "100ms",
                Timeframe::MS200 => "200ms",
                Timeframe::MS300 => "300ms",
                Timeframe::MS500 => "500ms",
                Timeframe::MS1000 => "1s",
                Timeframe::M1 => "1m",
                Timeframe::M3 => "3m",
                Timeframe::M5 => "5m",
                Timeframe::M15 => "15m",
                Timeframe::M30 => "30m",
                Timeframe::H1 => "1h",
                Timeframe::H2 => "2h",
                Timeframe::H4 => "4h",
                Timeframe::H12 => "12h",
                Timeframe::D1 => "1d",
                Timeframe::W1 => "1w",
                Timeframe::MN1 => "1M",
            }
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize, PartialOrd, Ord)]
pub enum Timeframe {
    MS100,
    MS200,
    MS300,
    MS500,
    MS1000,
    M1,
    M3,
    M5,
    M15,
    M30,
    H1,
    H2,
    H4,
    H12,
    D1,
    /// Weekly bars, opening Monday 00:00 UTC (as on Binance / Bybit / TradingView).
    W1,
    /// Calendar-month bars, opening on the 1st 00:00 UTC.
    MN1,
}

const DAY_MS: u64 = 86_400_000;
const WEEK_MS: u64 = 7 * DAY_MS;
/// The Unix epoch is a Thursday; the first Monday 00:00 UTC is 1970-01-05.
const FIRST_MONDAY_MS: i64 = 4 * DAY_MS as i64;

impl Timeframe {
    pub const KLINE: [Timeframe; 12] = [
        Timeframe::M1,
        Timeframe::M3,
        Timeframe::M5,
        Timeframe::M15,
        Timeframe::M30,
        Timeframe::H1,
        Timeframe::H2,
        Timeframe::H4,
        Timeframe::H12,
        Timeframe::D1,
        Timeframe::W1,
        Timeframe::MN1,
    ];

    pub const HEATMAP: [Timeframe; 5] = [
        Timeframe::MS100,
        Timeframe::MS200,
        Timeframe::MS300,
        Timeframe::MS500,
        Timeframe::MS1000,
    ];

    /// # Panics
    ///
    /// Will panic if the `Timeframe` is not one of the defined variants
    pub fn to_minutes(self) -> u16 {
        match self {
            Timeframe::M1 => 1,
            Timeframe::M3 => 3,
            Timeframe::M5 => 5,
            Timeframe::M15 => 15,
            Timeframe::M30 => 30,
            Timeframe::H1 => 60,
            Timeframe::H2 => 120,
            Timeframe::H4 => 240,
            Timeframe::H12 => 720,
            Timeframe::D1 => 1440,
            Timeframe::W1 => 10_080,
            // Nominal 30-day month; bucket math goes through the calendar helpers below.
            Timeframe::MN1 => 43_200,
            _ => panic!("Invalid timeframe: {:?}", self),
        }
    }

    /// True for timeframes whose buckets follow the calendar instead of a fixed
    /// epoch-aligned grid (weeks start on Monday, months vary in length).
    #[inline]
    pub fn is_calendar(self) -> bool {
        matches!(self, Timeframe::W1 | Timeframe::MN1)
    }

    /// Index of the bucket containing `time_ms`: consecutive buckets have consecutive indices.
    pub fn bucket_index(self, time_ms: u64) -> i64 {
        let t = i64::try_from(time_ms).unwrap_or(i64::MAX);
        match self {
            Timeframe::W1 => (t - FIRST_MONDAY_MS).div_euclid(WEEK_MS as i64),
            Timeframe::MN1 => {
                let (year, month0) = year_month0(time_ms);
                (i64::from(year) - 1970) * 12 + i64::from(month0)
            }
            _ => t.div_euclid(i64::try_from(self.to_milliseconds().max(1)).unwrap_or(i64::MAX)),
        }
    }

    /// Opening time of the bucket with the given index (clamped at the epoch).
    pub fn bucket_start_at(self, index: i64) -> u64 {
        let start = match self {
            Timeframe::W1 => index
                .saturating_mul(WEEK_MS as i64)
                .saturating_add(FIRST_MONDAY_MS),
            Timeframe::MN1 => {
                let year = 1970 + index.div_euclid(12);
                let month0 = index.rem_euclid(12) as u32;
                let Ok(year) = i32::try_from(year) else {
                    return if index < 0 { 0 } else { u64::MAX };
                };
                month_start_ms(year, month0).unwrap_or(if index < 0 { 0 } else { i64::MAX })
            }
            _ => index
                .saturating_mul(i64::try_from(self.to_milliseconds().max(1)).unwrap_or(i64::MAX)),
        };
        u64::try_from(start.max(0)).unwrap_or(u64::MAX)
    }

    /// Opening time of the bucket containing `time_ms`.
    #[inline]
    pub fn bucket_start(self, time_ms: u64) -> u64 {
        if self.is_calendar() {
            self.bucket_start_at(self.bucket_index(time_ms))
                .min(time_ms)
        } else {
            let ms = self.to_milliseconds().max(1);
            time_ms - time_ms % ms
        }
    }

    /// Opening time of the bucket after the one containing `time_ms`.
    #[inline]
    pub fn next_bucket_start(self, time_ms: u64) -> u64 {
        if self.is_calendar() {
            self.bucket_start_at(self.bucket_index(time_ms).saturating_add(1))
        } else {
            self.bucket_start(time_ms)
                .saturating_add(self.to_milliseconds().max(1))
        }
    }

    /// Length in milliseconds of the bucket containing `time_ms`.
    #[inline]
    pub fn bucket_len(self, time_ms: u64) -> u64 {
        if self.is_calendar() {
            self.next_bucket_start(time_ms)
                .saturating_sub(self.bucket_start(time_ms))
                .max(1)
        } else {
            self.to_milliseconds().max(1)
        }
    }

    /// Number of whole buckets from the one containing `from_ms` to the one containing `to_ms`.
    #[inline]
    pub fn buckets_between(self, from_ms: u64, to_ms: u64) -> i64 {
        self.bucket_index(to_ms)
            .saturating_sub(self.bucket_index(from_ms))
    }

    /// Whether the market's trading day decides where this timeframe's bars open.
    #[inline]
    pub fn follows_trading_day(self) -> bool {
        matches!(self, Timeframe::D1 | Timeframe::W1 | Timeframe::MN1)
    }

    /// Key of the bar holding `time_ms` on a market whose day rolls over at `day`: the UTC
    /// calendar boundary of its trading date (week / month), so bars of every venue share
    /// one grid. A trade at 22:00 UTC on a New-York-close market belongs to the next date.
    #[inline]
    pub fn bucket_start_in(self, time_ms: u64, day: TradingDay) -> u64 {
        if day == TradingDay::Utc || !self.follows_trading_day() {
            return self.bucket_start(time_ms);
        }
        self.bucket_start(time_ms.saturating_add(day.lead_ms(time_ms)))
    }

    /// When the bar keyed `key` starts trading (its key minus the trading day's lead).
    #[inline]
    pub fn bucket_open_in(self, key: u64, day: TradingDay) -> u64 {
        if day == TradingDay::Utc || !self.follows_trading_day() {
            return key;
        }
        // The lead in force on the evening before the key date.
        key.saturating_sub(day.lead_ms(key.saturating_sub(4 * 3_600_000)))
    }

    /// When the bar holding `time_ms` stops trading (exclusive).
    #[inline]
    pub fn bucket_close_in(self, time_ms: u64, day: TradingDay) -> u64 {
        let key = self.bucket_start_in(time_ms, day);
        self.bucket_open_in(self.next_bucket_start(key), day)
    }

    pub fn to_milliseconds(self) -> u64 {
        match self {
            Timeframe::MS100 => 100,
            Timeframe::MS200 => 200,
            Timeframe::MS300 => 300,
            Timeframe::MS500 => 500,
            Timeframe::MS1000 => 1_000,
            _ => {
                let minutes = self.to_minutes();
                u64::from(minutes) * 60_000
            }
        }
    }
}

/// Where a market's trading day rolls over, which decides where its D1 / W1 / MN1 bars open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TradingDay {
    /// 00:00 UTC: crypto exchanges, as they and TradingView draw them.
    #[default]
    Utc,
    /// 17:00 New York: FX / CFD brokers (MT5 servers on GMT+2/+3 and TradingView draw daily,
    /// weekly and monthly bars on this day; Sunday's open belongs to the new week).
    NewYorkClose,
}

impl TradingDay {
    /// How far the trading date runs ahead of the UTC clock at `time_ms`.
    pub fn lead_ms(self, time_ms: u64) -> u64 {
        const HOUR_MS: u64 = 3_600_000;
        match self {
            TradingDay::Utc => 0,
            // 17:00 New York is 21:00 UTC under daylight time, 22:00 UTC otherwise.
            TradingDay::NewYorkClose => {
                if us_daylight_time(time_ms) {
                    3 * HOUR_MS
                } else {
                    2 * HOUR_MS
                }
            }
        }
    }
}

/// US daylight saving time: from the second Sunday of March 02:00 EST (07:00 UTC) to the
/// first Sunday of November 02:00 EDT (06:00 UTC).
fn us_daylight_time(time_ms: u64) -> bool {
    use chrono::Datelike;
    let (year, _) = year_month0(time_ms);
    let nth_sunday_ms = |month: u32, nth: u32, hour_utc: u32| -> Option<u64> {
        let first = chrono::NaiveDate::from_ymd_opt(year, month, 1)?;
        let to_sunday = (7 - first.weekday().num_days_from_sunday()) % 7;
        let day = 1 + to_sunday + 7 * (nth - 1);
        let dt = chrono::NaiveDate::from_ymd_opt(year, month, day)?.and_hms_opt(hour_utc, 0, 0)?;
        u64::try_from(dt.and_utc().timestamp_millis()).ok()
    };
    match (nth_sunday_ms(3, 2, 7), nth_sunday_ms(11, 1, 6)) {
        (Some(start), Some(end)) => time_ms >= start && time_ms < end,
        _ => false,
    }
}

fn year_month0(time_ms: u64) -> (i32, u32) {
    use chrono::Datelike;
    let millis = i64::try_from(time_ms).unwrap_or(i64::MAX);
    match chrono::DateTime::from_timestamp_millis(millis) {
        Some(dt) => (dt.year(), dt.month0()),
        None => (1970, 0),
    }
}

fn month_start_ms(year: i32, month0: u32) -> Option<i64> {
    chrono::NaiveDate::from_ymd_opt(year, month0 + 1, 1)
        .and_then(|date| date.and_hms_opt(0, 0, 0))
        .map(|dt| dt.and_utc().timestamp_millis())
}

/// Folds time-sorted bars of a finer timeframe (e.g. days) into `timeframe` bars keyed at their
/// bucket start, for venues whose own weekly / monthly bars do not follow the calendar.
pub fn aggregate_klines(klines: &[Kline], timeframe: Timeframe) -> Vec<Kline> {
    let mut out: Vec<Kline> = Vec::new();
    for kline in klines {
        let start = UnixMs::new(timeframe.bucket_start(kline.time.as_u64()));
        match out.last_mut() {
            Some(last) if last.time == start => *last = last.merged_with(kline),
            _ => out.push(Kline {
                time: start,
                ..*kline
            }),
        }
    }
    out
}

impl From<Timeframe> for f32 {
    fn from(timeframe: Timeframe) -> f32 {
        timeframe.to_milliseconds() as f32
    }
}

impl From<Timeframe> for u64 {
    fn from(timeframe: Timeframe) -> u64 {
        timeframe.to_milliseconds()
    }
}

impl TryFrom<u64> for Timeframe {
    type Error = InvalidTimeframe;

    fn try_from(value: u64) -> Result<Self, Self::Error> {
        match value {
            100 => Ok(Timeframe::MS100),
            200 => Ok(Timeframe::MS200),
            300 => Ok(Timeframe::MS300),
            500 => Ok(Timeframe::MS500),
            1_000 => Ok(Timeframe::MS1000),
            60_000 => Ok(Timeframe::M1),
            180_000 => Ok(Timeframe::M3),
            300_000 => Ok(Timeframe::M5),
            900_000 => Ok(Timeframe::M15),
            1_800_000 => Ok(Timeframe::M30),
            3_600_000 => Ok(Timeframe::H1),
            7_200_000 => Ok(Timeframe::H2),
            14_400_000 => Ok(Timeframe::H4),
            43_200_000 => Ok(Timeframe::H12),
            86_400_000 => Ok(Timeframe::D1),
            604_800_000 => Ok(Timeframe::W1),
            2_592_000_000 => Ok(Timeframe::MN1),
            _ => Err(InvalidTimeframe(value)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidTimeframe(pub u64);

impl fmt::Display for InvalidTimeframe {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Invalid milliseconds value for Timeframe: {}", self.0)
    }
}

impl std::error::Error for InvalidTimeframe {}

#[cfg(test)]
mod calendar_bucket_tests {
    use super::Timeframe;

    fn ms(y: i32, m: u32, d: u32, h: u32) -> u64 {
        chrono::NaiveDate::from_ymd_opt(y, m, d)
            .unwrap()
            .and_hms_opt(h, 0, 0)
            .unwrap()
            .and_utc()
            .timestamp_millis() as u64
    }

    #[test]
    fn weekly_buckets_open_monday_utc() {
        // 2026-11-16 is a Monday.
        let monday = ms(2026, 11, 16, 0);
        assert_eq!(Timeframe::W1.bucket_start(monday), monday);
        assert_eq!(Timeframe::W1.bucket_start(ms(2026, 11, 19, 13)), monday);
        assert_eq!(Timeframe::W1.bucket_start(ms(2026, 11, 22, 23)), monday);
        assert_eq!(Timeframe::W1.bucket_start(monday - 1), ms(2026, 11, 9, 0));
        assert_eq!(Timeframe::W1.next_bucket_start(monday), ms(2026, 11, 23, 0));
        // Naive epoch rounding would land on a Thursday.
        let naive = ms(2026, 11, 19, 13) / 604_800_000 * 604_800_000;
        assert_ne!(naive, monday);
        // Binance BTCUSDT 1w open times (Monday 00:00 UTC).
        assert_eq!(
            Timeframe::W1.bucket_start(1_502_668_800_000),
            1_502_668_800_000
        );
        assert_eq!(
            Timeframe::W1.bucket_start(1_502_668_800_000 + 3 * 86_400_000),
            1_502_668_800_000
        );
    }

    #[test]
    fn monthly_buckets_open_on_the_first() {
        assert_eq!(
            Timeframe::MN1.bucket_start(ms(2026, 2, 28, 23)),
            ms(2026, 2, 1, 0)
        );
        assert_eq!(
            Timeframe::MN1.next_bucket_start(ms(2026, 2, 10, 0)),
            ms(2026, 3, 1, 0)
        );
        assert_eq!(
            Timeframe::MN1.bucket_len(ms(2024, 2, 10, 0)),
            29 * 86_400_000
        );
        assert_eq!(
            Timeframe::MN1.bucket_len(ms(2026, 1, 10, 0)),
            31 * 86_400_000
        );
        assert_eq!(
            Timeframe::MN1.next_bucket_start(ms(2026, 12, 31, 0)),
            ms(2027, 1, 1, 0)
        );
        assert_eq!(
            Timeframe::MN1.bucket_start(ms(2027, 1, 1, 0) - 1),
            ms(2026, 12, 1, 0)
        );
        // Binance BTCUSDT 1M first bar: 2017-08-01.
        assert_eq!(
            Timeframe::MN1.bucket_start(1_501_545_600_000),
            1_501_545_600_000
        );
    }

    #[test]
    fn bucket_index_round_trips() {
        for tf in [
            Timeframe::M1,
            Timeframe::H4,
            Timeframe::D1,
            Timeframe::W1,
            Timeframe::MN1,
        ] {
            let t = ms(2025, 7, 17, 5);
            let start = tf.bucket_start(t);
            let index = tf.bucket_index(t);
            assert_eq!(tf.bucket_start_at(index), start, "{tf:?}");
            assert_eq!(tf.bucket_index(start), index, "{tf:?}");
            assert_eq!(
                tf.bucket_start_at(index + 1),
                tf.next_bucket_start(t),
                "{tf:?}"
            );
            assert_eq!(
                tf.bucket_index(tf.next_bucket_start(t) - 1),
                index,
                "{tf:?}"
            );
        }
        assert_eq!(
            Timeframe::MN1.buckets_between(ms(2025, 11, 30, 0), ms(2026, 2, 1, 0)),
            3
        );
        assert_eq!(
            Timeframe::W1.buckets_between(ms(2026, 11, 15, 0), ms(2026, 11, 16, 0)),
            1
        );
    }

    #[test]
    fn new_york_close_trading_day() {
        use super::TradingDay::{NewYorkClose, Utc};
        // Summer (EDT): the day rolls over at 21:00 UTC.
        assert_eq!(
            Timeframe::D1.bucket_start_in(ms(2026, 7, 14, 20), NewYorkClose),
            ms(2026, 7, 14, 0)
        );
        assert_eq!(
            Timeframe::D1.bucket_start_in(ms(2026, 7, 14, 21), NewYorkClose),
            ms(2026, 7, 15, 0)
        );
        assert_eq!(
            Timeframe::D1.bucket_open_in(ms(2026, 7, 15, 0), NewYorkClose),
            ms(2026, 7, 14, 21)
        );
        assert_eq!(
            Timeframe::D1.bucket_close_in(ms(2026, 7, 15, 3), NewYorkClose),
            ms(2026, 7, 15, 21)
        );
        // Winter (EST): at 22:00 UTC.
        assert_eq!(
            Timeframe::D1.bucket_start_in(ms(2026, 1, 14, 21), NewYorkClose),
            ms(2026, 1, 14, 0)
        );
        assert_eq!(
            Timeframe::D1.bucket_start_in(ms(2026, 1, 14, 22), NewYorkClose),
            ms(2026, 1, 15, 0)
        );
        // Sunday evening's open belongs to the new week (Monday key), Friday's close to the old one.
        // 2026-11-15 is a Sunday, after the switch back to EST.
        assert_eq!(
            Timeframe::W1.bucket_start_in(ms(2026, 11, 15, 22), NewYorkClose),
            ms(2026, 11, 16, 0)
        );
        assert_eq!(
            Timeframe::W1.bucket_start_in(ms(2026, 11, 13, 21), NewYorkClose),
            ms(2026, 11, 9, 0)
        );
        assert_eq!(
            Timeframe::W1.bucket_open_in(ms(2026, 11, 16, 0), NewYorkClose),
            ms(2026, 11, 15, 22)
        );
        // Month: the evening of the last day trades into the next month.
        assert_eq!(
            Timeframe::MN1.bucket_start_in(ms(2026, 9, 30, 21), NewYorkClose),
            ms(2026, 10, 1, 0)
        );
        assert_eq!(
            Timeframe::MN1.bucket_start_in(ms(2026, 9, 30, 20), NewYorkClose),
            ms(2026, 9, 1, 0)
        );
        // Intraday and UTC markets are untouched.
        assert_eq!(
            Timeframe::H4.bucket_start_in(ms(2026, 7, 14, 22), NewYorkClose),
            ms(2026, 7, 14, 20)
        );
        assert_eq!(
            Timeframe::D1.bucket_start_in(ms(2026, 7, 14, 22), Utc),
            ms(2026, 7, 14, 0)
        );
        assert_eq!(
            Timeframe::D1.bucket_close_in(ms(2026, 7, 14, 22), Utc),
            ms(2026, 7, 15, 0)
        );
    }

    #[test]
    fn us_daylight_time_switches() {
        // 2026: 8 March 07:00 UTC to 1 November 06:00 UTC.
        assert!(!super::us_daylight_time(ms(2026, 3, 8, 6)));
        assert!(super::us_daylight_time(ms(2026, 3, 8, 7)));
        assert!(super::us_daylight_time(ms(2026, 11, 1, 5)));
        assert!(!super::us_daylight_time(ms(2026, 11, 1, 6)));
    }

    #[test]
    fn aggregates_days_into_calendar_bars() {
        let day = |d: u32, o: f64, h: f64, l: f64, c: f64| {
            let mut k = super::Kline::new(
                ms(2026, 11, d, 0),
                o,
                h,
                l,
                c,
                super::Volume::TotalOnly(super::Qty::from_f64(1.0)),
                super::MinTicksize::new(-2),
            );
            k.volume = super::Volume::TotalOnly(super::Qty::from_f64(f64::from(d)));
            k
        };
        // Sat 14, Sun 15 (old week), Mon 16, Tue 17 (new week).
        let days = [
            day(14, 10.0, 12.0, 9.0, 11.0),
            day(15, 11.0, 13.0, 10.0, 12.0),
            day(16, 12.0, 15.0, 8.0, 14.0),
            day(17, 14.0, 14.5, 13.0, 13.5),
        ];
        let weeks = super::aggregate_klines(&days, Timeframe::W1);
        assert_eq!(weeks.len(), 2);
        assert_eq!(weeks[0].time.as_u64(), ms(2026, 11, 9, 0));
        assert_eq!(weeks[0].open, days[0].open);
        assert_eq!(weeks[0].close, days[1].close);
        assert_eq!(weeks[1].time.as_u64(), ms(2026, 11, 16, 0));
        assert_eq!(weeks[1].open, days[2].open);
        assert_eq!(weeks[1].high, days[2].high);
        assert_eq!(weeks[1].low, days[2].low);
        assert_eq!(weeks[1].close, days[3].close);
        assert_eq!(weeks[1].volume.total(), super::Qty::from_f64(33.0));
    }

    #[test]
    fn linear_timeframes_unchanged() {
        let t = 1_763_300_123_456;
        for tf in [
            Timeframe::M1,
            Timeframe::M15,
            Timeframe::H1,
            Timeframe::H12,
            Timeframe::D1,
        ] {
            let ms = tf.to_milliseconds();
            assert_eq!(tf.bucket_start(t), t - t % ms);
            assert_eq!(tf.next_bucket_start(t), t - t % ms + ms);
        }
    }
}

/// Serializable version of `(Exchange, Ticker)` tuples that is used for keys in maps
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SerTicker {
    pub exchange: Exchange,
    pub ticker: Ticker,
}

impl SerTicker {
    pub fn new(exchange: Exchange, ticker_str: &str) -> Self {
        let ticker = Ticker::new(ticker_str, exchange);
        Self { exchange, ticker }
    }

    pub fn from_parts(ticker: Ticker) -> Self {
        Self {
            exchange: ticker.exchange,
            ticker,
        }
    }

    fn exchange_to_string(exchange: Exchange) -> String {
        exchange.to_string().replace(' ', "")
    }

    fn string_to_exchange(s: &str) -> Result<Exchange, String> {
        if let Ok(exchange) = s.parse::<Exchange>() {
            return Ok(exchange);
        }

        let normalized = ["Linear", "Inverse", "Spot"]
            .into_iter()
            .find_map(|suffix| {
                s.strip_suffix(suffix)
                    .map(|prefix| format!("{} {}", prefix, suffix))
            })
            .unwrap_or_else(|| s.to_owned());

        normalized
            .parse::<Exchange>()
            .map_err(|_| format!("Unknown exchange: {}", s))
    }
}

impl Serialize for SerTicker {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        let (ticker_str, _) = self.ticker.to_full_symbol_and_type();
        let exchange_str = Self::exchange_to_string(self.exchange);
        let combined = format!("{}:{}", exchange_str, ticker_str);
        serializer.serialize_str(&combined)
    }
}

impl<'de> Deserialize<'de> for SerTicker {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let s = String::deserialize(deserializer)?;
        let parts: Vec<&str> = s.split(':').collect();

        if parts.len() != 2 {
            return Err(serde::de::Error::custom(format!(
                "Invalid ExchangeTicker format: expected 'Exchange:Ticker', got '{}'",
                s
            )));
        }

        let exchange_str = parts[0];
        let exchange = Self::string_to_exchange(exchange_str).map_err(serde::de::Error::custom)?;

        let ticker_str = parts[1];
        let ticker = Ticker::new(ticker_str, exchange);

        Ok(SerTicker { exchange, ticker })
    }
}

impl fmt::Display for SerTicker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (ticker_str, _) = self.ticker.to_full_symbol_and_type();
        let exchange_str = Self::exchange_to_string(self.exchange);
        write!(f, "{}:{}", exchange_str, ticker_str)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Ticker {
    bytes: [u8; Ticker::MAX_LEN as usize],
    pub exchange: Exchange,
    // Optional display symbol for UI, mainly used for Hyperliquid spot markets
    // to show "HYPEUSDC" instead of "@107"
    display_bytes: [u8; Ticker::MAX_LEN as usize],
    has_display_symbol: bool,
}

impl Ticker {
    const MAX_LEN: u8 = 28;

    pub fn new(ticker: &str, exchange: Exchange) -> Self {
        Self::new_with_display(ticker, exchange, None)
    }

    pub fn new_with_display(
        ticker: &str,
        exchange: Exchange,
        display_symbol: Option<&str>,
    ) -> Self {
        assert!(ticker.len() <= Self::MAX_LEN as usize, "Ticker too long");
        assert!(!ticker.contains('|'), "Ticker cannot contain '|'");

        let mut bytes = [0u8; Self::MAX_LEN as usize];
        bytes[..ticker.len()].copy_from_slice(ticker.as_bytes());

        let mut display_bytes = [0u8; Self::MAX_LEN as usize];
        let has_display_symbol = if let Some(display) = display_symbol {
            assert!(
                display.len() <= Self::MAX_LEN as usize,
                "Display symbol too long"
            );
            assert!(display.is_ascii(), "Display symbol must be ASCII");
            // Display symbol cannot contain '|' as it's used as delimiter
            assert!(!display.contains('|'), "Display symbol cannot contain '|'");
            display_bytes[..display.len()].copy_from_slice(display.as_bytes());
            true
        } else {
            false
        };

        Ticker {
            bytes,
            exchange,
            display_bytes,
            has_display_symbol,
        }
    }

    #[inline]
    fn as_str(&self) -> &str {
        let end = self
            .bytes
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(Self::MAX_LEN as usize);
        std::str::from_utf8(&self.bytes[..end]).unwrap()
    }

    #[inline]
    fn display_as_str(&self) -> &str {
        if self.has_display_symbol {
            let end = self
                .display_bytes
                .iter()
                .position(|&b| b == 0)
                .unwrap_or(Self::MAX_LEN as usize);
            std::str::from_utf8(&self.display_bytes[..end]).unwrap()
        } else {
            self.as_str()
        }
    }

    /// Get the display symbol if it exists, otherwise None
    pub fn display_symbol(&self) -> Option<&str> {
        if self.has_display_symbol {
            Some(self.display_as_str())
        } else {
            None
        }
    }

    pub fn to_full_symbol_and_type(&self) -> (String, MarketKind) {
        (self.as_str().to_owned(), self.market_type())
    }

    pub fn display_symbol_and_type(&self) -> (String, MarketKind) {
        let market_kind = self.market_type();

        let result = if self.has_display_symbol {
            // Use the custom display symbol (e.g., "HYPEUSDC" for Hyperliquid spot)
            self.display_as_str().to_owned()
        } else {
            self.as_str().to_owned()
        };

        (result, market_kind)
    }

    pub fn market_type(&self) -> MarketKind {
        self.exchange.market_type()
    }

    pub fn symbol_and_exchange_string(&self) -> String {
        format!(
            "{}:{}",
            SerTicker::exchange_to_string(self.exchange),
            self.as_str()
        )
    }
}

impl fmt::Display for Ticker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl fmt::Debug for Ticker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (sym, kind) = self.display_symbol_and_type();
        let internal_sym = self.as_str();
        if self.has_display_symbol && internal_sym != sym {
            write!(
                f,
                "Ticker({}:{}[{}], {:?})",
                SerTicker::exchange_to_string(self.exchange),
                sym,
                internal_sym,
                kind
            )
        } else {
            write!(
                f,
                "Ticker({}:{}, {:?})",
                SerTicker::exchange_to_string(self.exchange),
                sym,
                kind
            )
        }
    }
}

impl Serialize for Ticker {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        let internal = self.as_str();
        let exchange = SerTicker::exchange_to_string(self.exchange);
        let s = if self.has_display_symbol {
            let display = self.display_as_str();
            format!("{exchange}:{internal}|{display}")
        } else {
            format!("{exchange}:{internal}")
        };
        serializer.serialize_str(&s)
    }
}

/// Backwards compatible deserializer for Ticker so it won't break old persistent states
#[derive(Deserialize)]
#[serde(untagged)]
enum TickerDe {
    Str(String),
    // Old packed format
    Old {
        data: [u64; 2],
        len: u8,
        exchange: String,
    },
}

impl<'de> Deserialize<'de> for Ticker {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        match TickerDe::deserialize(deserializer)? {
            TickerDe::Str(s) => {
                let (exchange_str, rest) = s
                    .split_once(':')
                    .ok_or_else(|| serde::de::Error::custom("expected \"Exchange:Symbol\""))?;
                let exchange = SerTicker::string_to_exchange(exchange_str)
                    .map_err(serde::de::Error::custom)?;

                let (symbol, display) = if let Some((sym, disp)) = rest.split_once('|') {
                    (sym, Some(disp))
                } else {
                    (rest, None)
                };
                // a damaged saved file is an error to report, not a crash
                let max = Ticker::MAX_LEN as usize;
                // the same rules as Ticker::new_with_display (symbols may be non-ASCII, e.g.
                // Binance's Chinese-named tokens; display names are ASCII)
                if symbol.len() > max
                    || symbol.contains('|')
                    || display.is_some_and(|d| d.len() > max || !d.is_ascii() || d.contains('|'))
                {
                    return Err(serde::de::Error::custom(format!("invalid ticker {s:?}")));
                }
                Ok(Ticker::new_with_display(symbol, exchange, display))
            }
            TickerDe::Old {
                data,
                len,
                exchange,
            } => {
                // Decode old 6-bit packed symbol
                if len as usize > 20 {
                    return Err(serde::de::Error::custom("old Ticker.len > 20"));
                }

                let mut symbol = String::with_capacity(len as usize);
                for i in 0..(len as usize) {
                    let shift = (i % 10) * 6;
                    let v = ((data[i / 10] >> shift) & 0x3F) as u8;
                    let ch = match v {
                        0..=9 => (b'0' + v) as char,
                        10..=35 => (b'A' + (v - 10)) as char,
                        36 => '_',
                        _ => {
                            return Err(serde::de::Error::custom(format!(
                                "invalid old char code {}",
                                v
                            )));
                        }
                    };
                    symbol.push(ch);
                }

                let exchange_enum =
                    SerTicker::string_to_exchange(&exchange).map_err(serde::de::Error::custom)?;

                Ok(Ticker::new(&symbol, exchange_enum))
            }
        }
    }
}

pub enum StreamPairKind {
    SingleSource(TickerInfo),
    MultiSource(Vec<TickerInfo>),
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize, Hash, Eq, PartialOrd, Ord)]
pub struct TickerInfo {
    pub ticker: Ticker,
    pub min_ticksize: MinTicksize,
    pub min_qty: MinQtySize,
    pub contract_size: Option<ContractSize>,
}

impl TickerInfo {
    pub fn new(
        ticker: Ticker,
        min_ticksize: f32,
        min_qty: f32,
        contract_size: Option<f32>,
    ) -> Self {
        Self {
            ticker,
            min_ticksize: MinTicksize::from(min_ticksize),
            min_qty: MinQtySize::from(min_qty),
            contract_size: contract_size.map(ContractSize::from),
        }
    }

    pub fn market_type(&self) -> MarketKind {
        self.ticker.market_type()
    }

    pub fn is_perps(&self) -> bool {
        let market_type = self.ticker.market_type();
        market_type == MarketKind::LinearPerps || market_type == MarketKind::InversePerps
    }

    pub fn exchange(&self) -> Exchange {
        self.ticker.exchange
    }
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct Trade {
    /// Binance aggregate trade ID. Zero when this source does not supply one.
    #[serde(default)]
    pub aggregate_id: u64,
    pub time: UnixMs,
    pub is_sell: bool,
    pub price: Price,
    pub qty: Qty,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Kline {
    pub time: UnixMs,
    pub open: Price,
    pub high: Price,
    pub low: Price,
    pub close: Price,
    pub volume: Volume,
}

impl Kline {
    pub fn new(
        time: impl Into<UnixMs>,
        open: f64,
        high: f64,
        low: f64,
        close: f64,
        volume: Volume,
        min_ticksize: MinTicksize,
    ) -> Self {
        let time = time.into();

        Self {
            time,
            open: Price::from_f64(open).round_to_min_tick(min_ticksize),
            high: Price::from_f64(high).round_to_min_tick(min_ticksize),
            low: Price::from_f64(low).round_to_min_tick(min_ticksize),
            close: Price::from_f64(close).round_to_min_tick(min_ticksize),
            volume,
        }
    }

    /// This bar extended by the later bar `next`: high / low widen, close and volume carry on.
    pub fn merged_with(&self, next: &Kline) -> Kline {
        Kline {
            time: self.time,
            open: self.open,
            high: self.high.max(next.high),
            low: self.low.min(next.low),
            close: next.close,
            volume: self.volume.combined(next.volume),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Volume {
    TotalOnly(Qty),
    BuySell(Qty, Qty),
}

impl Volume {
    /// Sum of two volumes; keeps the buy / sell split only when both have it.
    pub fn combined(self, other: Volume) -> Volume {
        match (self, other) {
            (Volume::BuySell(b1, s1), Volume::BuySell(b2, s2)) => Volume::BuySell(b1 + b2, s1 + s2),
            (a, b) => Volume::TotalOnly(a.total() + b.total()),
        }
    }

    pub fn total(&self) -> Qty {
        match self {
            Volume::TotalOnly(qty) => *qty,
            Volume::BuySell(buy, sell) => *buy + *sell,
        }
    }

    pub fn buy_qty(&self) -> Option<Qty> {
        match self {
            Volume::BuySell(buy, _) => Some(*buy),
            Volume::TotalOnly(_) => None,
        }
    }

    pub fn sell_qty(&self) -> Option<Qty> {
        match self {
            Volume::BuySell(_, sell) => Some(*sell),
            Volume::TotalOnly(_) => None,
        }
    }

    pub fn buy_sell(&self) -> Option<(Qty, Qty)> {
        match self {
            Volume::BuySell(buy, sell) => Some((*buy, *sell)),
            Volume::TotalOnly(_) => None,
        }
    }

    pub fn buy_qty_or_zero(&self) -> Qty {
        self.buy_qty().unwrap_or(Qty::ZERO)
    }

    pub fn sell_qty_or_zero(&self) -> Qty {
        self.sell_qty().unwrap_or(Qty::ZERO)
    }

    pub const fn empty_total() -> Self {
        Volume::TotalOnly(Qty::ZERO)
    }

    pub const fn empty_buy_sell() -> Self {
        Volume::BuySell(Qty::ZERO, Qty::ZERO)
    }

    pub fn add_trade_qty(self, is_sell: bool, qty: Qty) -> Self {
        match self {
            Volume::BuySell(buy, sell) => {
                if is_sell {
                    Volume::BuySell(buy, sell + qty)
                } else {
                    Volume::BuySell(buy + qty, sell)
                }
            }
            Volume::TotalOnly(total) => Volume::TotalOnly(total + qty),
        }
    }

    /// Net buy minus sell volume. Returns zero when directional data is unavailable.
    pub fn delta(&self) -> Qty {
        self.buy_sell()
            .map(|(buy, sell)| buy - sell)
            .unwrap_or(Qty::ZERO)
    }

    /// Whether this volume breaks down into buy vs sell (directional).
    pub fn is_directional(&self) -> bool {
        self.buy_sell().is_some()
    }
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct TickerStats {
    #[serde(deserialize_with = "de_price_from_number")]
    pub mark_price: Price,
    /// 24h price change in percentage (e.g., 0.05 for +5%, -0.02 for -2%)
    pub daily_price_chg: f32,
    /// 24h volume in USD
    #[serde(deserialize_with = "de_qty_from_number")]
    pub daily_volume: Qty,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OpenInterest {
    pub time: UnixMs,
    pub value: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, Hash, PartialOrd, Ord)]
pub struct TickMultiplier(pub u16);

impl std::fmt::Display for TickMultiplier {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}x", self.0)
    }
}

impl TickMultiplier {
    pub const ALL: [TickMultiplier; 9] = [
        TickMultiplier(1),
        TickMultiplier(2),
        TickMultiplier(5),
        TickMultiplier(10),
        TickMultiplier(25),
        TickMultiplier(50),
        TickMultiplier(100),
        TickMultiplier(200),
        TickMultiplier(500),
    ];

    pub fn is_custom(&self) -> bool {
        !Self::ALL.contains(self)
    }

    /// Applies this multiplier to a base step using integer atomic units.
    pub fn multiply_step(&self, base_step: PriceStep) -> PriceStep {
        let units = base_step
            .units
            .checked_mul(i64::from(self.0.max(1)))
            .expect("tick multiplier overflowed PriceStep");
        PriceStep { units }
    }

    /// Returns the final tick step after applying the user selected multiplier.
    pub fn multiply_with_min_tick_step(&self, ticker_info: TickerInfo) -> PriceStep {
        let min_step: PriceStep = ticker_info.min_ticksize.into();
        self.multiply_step(min_step)
    }
}
