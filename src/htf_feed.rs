//! Keeps the indicator engine's higher-time-frame store (`data::htf`) filled for every symbol on
//! a chart: M1 / M5 / M15 / M30 / H1 / H4 / D1 / W1, 600 bars each (1500 daily) (what the MT5 indicator scans), fetched
//! from the symbol's own exchange and refreshed every five minutes.

use exchange::adapter::AdapterHandles;
use exchange::{TickerInfo, Timeframe, UnixMs};
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const BARS: u64 = 600;
/// Daily bars reach about four years back: monthly levels (built from them) and untouched older
/// highs / lows need the history; one request of 1500 bars.
const DAILY_BARS: u64 = 1500;
const REFRESH: Duration = Duration::from_secs(300);
/// At most this many bars of one time frame for a script's request (two weeks of M1).
const MAX_DEMANDED_BARS: u64 = 20_000;
/// Bars per request when fetching a long range.
const WINDOW_BARS: u64 = 900;
const TIMEFRAMES: [Timeframe; 8] = [
    Timeframe::M1,
    Timeframe::M5,
    Timeframe::M15,
    Timeframe::M30,
    Timeframe::H1,
    Timeframe::H4,
    Timeframe::D1,
    Timeframe::W1,
];

/// Which days the gold CFD's daily (and weekly) bars are: the indicators read them for ADR, the
/// previous day / week, swing highs and lows, so they must be the same days as the trader's broker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BrokerDay {
    /// Monday to Friday, midnight to midnight UTC (Binance's days without the weekend).
    Weekdays,
    /// MT5 servers on GMT+0 all year (Exness): UTC days, and the hour the market reopens on
    /// Sunday night is a small day of its own, as those terminals count it.
    Gmt0,
    /// IUX's gold D1 sessions are labelled Monday through Friday at London midnight.
    /// The converted feed can reopen in London before the native IUX Monday session.
    London,
    /// MT5 servers on GMT+2 / +3 (IC Markets, Pepperstone and most brokers) and TradingView:
    /// days roll over at 17:00 New York; Sunday's reopening belongs to Monday. The default: on
    /// four broker feeds 2023-2025 these days' ADR described the next day best (33.5% average
    /// miss, against 34.1% for UTC weekdays and 36.1% for GMT+0 days with Sunday's hour).
    #[default]
    NewYorkClose,
}

impl BrokerDay {
    fn label(self) -> &'static str {
        match self {
            BrokerDay::Weekdays => "UTC Mon-Fri",
            BrokerDay::Gmt0 => "GMT+0",
            BrokerDay::London => "London, GMT+0/+1",
            BrokerDay::NewYorkClose => "17:00 NY, GMT+2/+3",
        }
    }
}

/// A broker and the server time its MT5 terminals count days on. The first two sets were
/// measured on the brokers' own M1 history (IC Markets, Pepperstone: GMT+2 / +3; IUX: London
/// time; Exness: GMT+0); the others are the server times those brokers publish.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BrokerPreset {
    pub name: &'static str,
    pub day: BrokerDay,
}

impl std::fmt::Display for BrokerPreset {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}  ·  {}", self.name, self.day.label())
    }
}

pub const BROKER_PRESETS: [BrokerPreset; 15] = [
    BrokerPreset {
        name: "Most brokers",
        day: BrokerDay::NewYorkClose,
    },
    BrokerPreset {
        name: "IC Markets",
        day: BrokerDay::NewYorkClose,
    },
    BrokerPreset {
        name: "Pepperstone",
        day: BrokerDay::NewYorkClose,
    },
    BrokerPreset {
        name: "FTMO",
        day: BrokerDay::NewYorkClose,
    },
    BrokerPreset {
        name: "XM",
        day: BrokerDay::NewYorkClose,
    },
    BrokerPreset {
        name: "Tickmill",
        day: BrokerDay::NewYorkClose,
    },
    BrokerPreset {
        name: "Vantage",
        day: BrokerDay::NewYorkClose,
    },
    BrokerPreset {
        name: "FP Markets",
        day: BrokerDay::NewYorkClose,
    },
    BrokerPreset {
        name: "TradingView",
        day: BrokerDay::NewYorkClose,
    },
    BrokerPreset {
        name: "IUX",
        day: BrokerDay::London,
    },
    BrokerPreset {
        name: "Exness",
        day: BrokerDay::Gmt0,
    },
    BrokerPreset {
        name: "Other broker",
        day: BrokerDay::NewYorkClose,
    },
    BrokerPreset {
        name: "Other broker",
        day: BrokerDay::London,
    },
    BrokerPreset {
        name: "Other broker",
        day: BrokerDay::Gmt0,
    },
    BrokerPreset {
        name: "No broker",
        day: BrokerDay::Weekdays,
    },
];

const BROKER_DAY_FILE: &str = "broker-day.txt";
static BROKER_PRESET: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Read the choice saved in the data folder ("IC Markets|nyclose"; older files hold the code).
pub fn init_broker_day() {
    let saved = std::fs::read_to_string(data::data_path(Some(BROKER_DAY_FILE))).unwrap_or_default();
    let saved = saved.trim();
    let index = BROKER_PRESETS
        .iter()
        .position(|p| preset_key(*p) == saved)
        .or(match saved {
            // the first version's codes: its GMT+0 was chosen for IUX
            "gmt0" => BROKER_PRESETS.iter().position(|p| p.name == "IUX"),
            "weekdays" => BROKER_PRESETS
                .iter()
                .position(|p| p.day == BrokerDay::Weekdays),
            _ => None,
        })
        .unwrap_or(0);
    BROKER_PRESET.store(index as u8, std::sync::atomic::Ordering::Relaxed);
}

fn preset_key(p: BrokerPreset) -> String {
    format!("{}|{:?}", p.name, p.day)
}

pub fn broker_preset() -> BrokerPreset {
    BROKER_PRESETS
        [BROKER_PRESET.load(std::sync::atomic::Ordering::Relaxed) as usize % BROKER_PRESETS.len()]
}

pub fn broker_day() -> BrokerDay {
    broker_preset().day
}

/// Save the choice and fetch every symbol's bars again (its indicators are rebuilt).
pub fn set_broker_preset(preset: BrokerPreset) {
    let index = BROKER_PRESETS
        .iter()
        .position(|p| *p == preset)
        .unwrap_or(0);
    BROKER_PRESET.store(index as u8, std::sync::atomic::Ordering::Relaxed);
    let _ = std::fs::write(data::data_path(Some(BROKER_DAY_FILE)), preset_key(preset));
    if let Ok(mut last) = last_fetch().lock() {
        last.clear();
    }
}

/// The gold CFD's own daily / weekly bars as fetched (Binance's days, weekend dropped), before
/// they are rebuilt on the broker's days.
type RawCalendar = Mutex<HashMap<(u64, u64), Vec<data::htf::HtfBar>>>;

fn raw_calendar() -> &'static RawCalendar {
    static RAW: OnceLock<RawCalendar> = OnceLock::new();
    RAW.get_or_init(Default::default)
}

fn last_fetch() -> &'static Mutex<HashMap<u64, Instant>> {
    static LAST: OnceLock<Mutex<HashMap<u64, Instant>>> = OnceLock::new();
    LAST.get_or_init(Default::default)
}

/// How far back a long range was read in full, and when.
type LongReads = Mutex<HashMap<(u64, u64), (i64, Instant)>>;

fn long_reads() -> &'static LongReads {
    static READS: OnceLock<LongReads> = OnceLock::new();
    READS.get_or_init(Default::default)
}

fn active_fetches() -> &'static Mutex<HashSet<u64>> {
    static ACTIVE: OnceLock<Mutex<HashSet<u64>>> = OnceLock::new();
    ACTIVE.get_or_init(Default::default)
}

pub struct FetchClaim(u64);

impl Drop for FetchClaim {
    fn drop(&mut self) {
        if let Ok(mut active) = active_fetches().lock() {
            active.remove(&self.0);
        }
    }
}

/// Claims one network refresh per symbol. Script requests remain pending during a refresh.
pub fn claim_due(info: &TickerInfo, now: Instant) -> Option<FetchClaim> {
    let key = data::htf_key(info);
    let mut active = active_fetches().lock().ok()?;
    if active.contains(&key) {
        return None;
    }
    let mut last = last_fetch().lock().ok()?;
    let asked = data::htf::take_pending(key);
    if last
        .get(&key)
        .is_some_and(|at| !asked && now.duration_since(*at) < REFRESH)
    {
        return None;
    }
    last.insert(key, now);
    active.insert(key);
    Some(FetchClaim(key))
}

/// Fetch every time frame and store it; failures leave the previous bars in place.
pub async fn fetch(handles: AdapterHandles, info: TickerInfo, _claim: FetchClaim) {
    crate::connector::fetcher::off_the_window().await;
    let key = data::htf_key(&info);
    let now = UnixMs::now().as_u64();
    let cfd = exchange::adapter::convert::is_convert(&info.ticker);
    // The chart's disk calendar is exchange-aligned. Seed the raw calendar first,
    // then run the same broker-day conversion used for freshly fetched bars.
    let mut seeded_calendar = false;
    for timeframe in TIMEFRAMES {
        let tf_ms = timeframe.to_milliseconds();
        if data::htf::bars(key, tf_ms).is_some() {
            continue;
        }
        let Some(candles) = crate::kline_cache::load(&info, timeframe) else {
            continue;
        };
        let mut bars = candles
            .into_iter()
            .map(|k| data::htf::HtfBar {
                time: k.time.as_u64() as i64,
                open: k.open.to_f64(),
                high: k.high.to_f64(),
                low: k.low.to_f64(),
                close: k.close.to_f64(),
                volume: k.volume.total().to_f64(),
            })
            .collect::<Vec<_>>();
        if cfd && timeframe == Timeframe::H4 {
            repair_cfd_h4(key, now, &mut bars);
        }
        if cfd && matches!(timeframe, Timeframe::D1 | Timeframe::W1) {
            if let Ok(mut raw) = raw_calendar().lock() {
                raw.entry((key, tf_ms)).or_insert(bars);
                seeded_calendar |= timeframe == Timeframe::D1;
            }
        } else {
            data::htf::set_bars(key, tf_ms, bars);
        }
    }
    if seeded_calendar {
        store_broker_calendar(key, now);
    }
    for timeframe in TIMEFRAMES {
        let tf_ms = timeframe.to_milliseconds();
        let bars = if timeframe == Timeframe::D1 {
            DAILY_BARS
        } else if cfd && timeframe == Timeframe::H1 {
            // the broker's days are rebuilt from hours: about 44 trading days of them
            H1_FOR_DAYS
        } else {
            BARS
        };
        let mut from = now.saturating_sub(bars * tf_ms);
        // Pine scripts may need more (request.security_lower_tf over the whole chart)
        // (read once an hour; the bars stay, and the refreshes between bring the newest)
        let asked = data::htf::coverage_from(key, tf_ms);
        let covered = asked.is_some_and(|asked| {
            long_reads().lock().is_ok_and(|reads| {
                reads.get(&(key, tf_ms)).is_some_and(|(from, at)| {
                    *from <= asked && at.elapsed() < Duration::from_secs(3600)
                })
            })
        });
        if let Some(asked) = asked.filter(|_| !covered) {
            let asked = (asked.max(0) as u64).max(now.saturating_sub(MAX_DEMANDED_BARS * tf_ms));
            from = from.min(asked);
        }
        let fetched = if (now - from) / tf_ms > BARS + 300 {
            // long ranges in windows the exchanges accept
            let mut all = Vec::new();
            let mut start = from;
            let mut failed = None;
            while start < now {
                let end = (start + WINDOW_BARS * tf_ms).min(now + tf_ms);
                match handles
                    .fetch_klines(
                        info,
                        timeframe,
                        Some((UnixMs::new(start), UnixMs::new(end))),
                    )
                    .await
                {
                    Ok(klines) => all.extend(klines),
                    Err(error) => {
                        failed = Some(error);
                        break;
                    }
                }
                start = end;
            }
            if failed.is_none()
                && !all.is_empty()
                && let Some(asked) = asked
                && let Ok(mut reads) = long_reads().lock()
            {
                reads.insert((key, tf_ms), (asked, Instant::now()));
            }
            match failed {
                Some(error) if all.is_empty() => Err(error),
                _ => Ok(all),
            }
        } else {
            handles
                .fetch_klines(
                    info,
                    timeframe,
                    Some((UnixMs::new(from), UnixMs::new(now + tf_ms))),
                )
                .await
        };
        match fetched {
            Ok(klines) if !klines.is_empty() => {
                let mut bars: Vec<data::htf::HtfBar> = klines
                    .iter()
                    .map(|k| data::htf::HtfBar {
                        time: k.time.as_u64() as i64,
                        open: k.open.to_f64(),
                        high: k.high.to_f64(),
                        low: k.low.to_f64(),
                        close: k.close.to_f64(),
                        volume: k.volume.total().to_f64(),
                    })
                    .collect();
                bars.sort_by_key(|bar| bar.time);
                bars.dedup_by_key(|bar| bar.time);
                log::debug!("htf {timeframe}: {} bars for {:?}", bars.len(), info.ticker);
                if cfd && matches!(timeframe, Timeframe::D1 | Timeframe::W1) {
                    // kept as fetched; the stored days / weeks are rebuilt below
                    if let Ok(mut raw) = raw_calendar().lock() {
                        let previous = raw.get(&(key, tf_ms)).cloned();
                        let (merged, _) = merge_htf(previous.as_deref(), bars, tf_ms, now);
                        raw.insert((key, tf_ms), merged);
                    }
                    continue;
                }
                let previous = data::htf::bars(key, tf_ms);
                let (mut merged, mut closed_changed) =
                    merge_htf(previous.as_deref().map(Vec::as_slice), bars, tf_ms, now);
                if cfd && timeframe == Timeframe::H4 {
                    closed_changed |= repair_cfd_h4(key, now, &mut merged);
                }
                if closed_changed {
                    data::htf::set_bars(key, tf_ms, merged);
                } else {
                    data::htf::set_bars_quiet(key, tf_ms, merged);
                }
            }
            Ok(_) => log::debug!("htf {timeframe}: no bars for {:?}", info.ticker),
            Err(error) => log::warn!(
                "htf {timeframe} fetch failed for {:?}: {error}",
                info.ticker
            ),
        }
    }
    if cfd {
        store_broker_calendar(key, now);
    }
}

/// Hours fetched for the gold CFD so its broker days can be rebuilt (Binance's largest page).
const H1_FOR_DAYS: u64 = 1500;
const HOUR_MS: u64 = 3_600_000;
const DAY_MS: u64 = 86_400_000;
const WEEK_MS: u64 = 604_800_000;

/// Rebuild H4 buckets that cross a closure from the H1 feed when all open hours
/// are available. Keep the exchange-aligned bucket time for chart/indicator joins.
fn repair_cfd_h4(key: u64, now: u64, bars: &mut Vec<data::htf::HtfBar>) -> bool {
    data::htf::bars(key, HOUR_MS).is_some_and(|hours| repair_cfd_h4_from_hours(&hours, now, bars))
}

fn repair_cfd_h4_from_hours(
    hours: &[data::htf::HtfBar],
    now: u64,
    bars: &mut Vec<data::htf::HtfBar>,
) -> bool {
    use exchange::adapter::convert::cfd_closed;
    const BUCKET: u64 = 4 * HOUR_MS;
    let mut repaired = Vec::new();
    for slice in hours.chunk_by(|a, b| a.time / BUCKET as i64 == b.time / BUCKET as i64) {
        let start = slice[0].time as u64 / BUCKET * BUCKET;
        let times = (0..4).map(|index| start + index * HOUR_MS);
        if !times.clone().any(cfd_closed) {
            continue;
        }
        let expected = times.filter(|&t| t <= now && !cfd_closed(t));
        let actual = slice.iter().filter(|h| !cfd_closed(h.time as u64));
        if !expected.eq(actual.clone().map(|h| h.time as u64)) {
            continue;
        }
        let Some(mut bar) = actual.copied().reduce(|mut acc, h| {
            acc.high = acc.high.max(h.high);
            acc.low = acc.low.min(h.low);
            acc.close = h.close;
            acc.volume += h.volume;
            acc
        }) else {
            continue;
        };
        bar.time = start as i64;
        repaired.push(bar);
    }
    let mut closed_changed = false;
    for bar in repaired {
        let closed = bar.time as u64 + BUCKET <= now;
        match bars.binary_search_by_key(&bar.time, |b| b.time) {
            Ok(index) => {
                closed_changed |= closed && bars[index] != bar;
                bars[index] = bar;
            }
            Err(index) => {
                closed_changed |= closed;
                bars.insert(index, bar);
            }
        }
    }
    closed_changed
}

/// The CFD's days and weeks on the broker's calendar, stored for the indicators.
fn store_broker_calendar(key: u64, now: u64) {
    let (raw_days, raw_weeks) = match raw_calendar().lock() {
        Ok(raw) => (
            raw.get(&(key, DAY_MS)).cloned().unwrap_or_default(),
            raw.get(&(key, WEEK_MS)).cloned().unwrap_or_default(),
        ),
        Err(_) => return,
    };
    let hours = data::htf::bars(key, HOUR_MS);
    if raw_days.is_empty() && hours.as_deref().is_none_or(Vec::is_empty) {
        return;
    }
    use data::htf::{GOLD_DAILY_GMT0, GOLD_DAILY_LONDON, GOLD_DAILY_NY, GOLD_DAILY_WEEKDAYS};

    let hours = hours.as_deref().map_or(&[][..], Vec::as_slice);
    let selected_day = broker_day();
    let (days, incomplete_day) = broker_days(&raw_days, hours, selected_day, now);
    for (day, calendar) in [
        (BrokerDay::NewYorkClose, GOLD_DAILY_NY),
        (BrokerDay::London, GOLD_DAILY_LONDON),
        (BrokerDay::Gmt0, GOLD_DAILY_GMT0),
        (BrokerDay::Weekdays, GOLD_DAILY_WEEKDAYS),
    ] {
        // Explicit broker calendars require hourly coverage. A raw D1 fallback would
        // show UTC levels under a broker label when the hourly data is still loading.
        let source = if day == BrokerDay::Weekdays {
            raw_days.as_slice()
        } else {
            &[]
        };
        let (series, _) = broker_days(source, hours, day, now);
        store_calendar_series(key, calendar, DAY_MS, now, series);
    }
    let weeks = if days.is_empty() && selected_day != BrokerDay::Weekdays {
        Vec::new()
    } else {
        broker_weeks_after_gap(&days, &raw_weeks, incomplete_day)
    };
    log::debug!(
        "gold CFD calendar ({}): {} days (last {:?}), {} weeks, from {} raw days and {} hours",
        broker_preset(),
        days.len(),
        days.last().map(|d| (d.time, d.open, d.high, d.low)),
        weeks.len(),
        raw_days.len(),
        hours.len(),
    );
    store_calendar_series(key, DAY_MS, DAY_MS, now, days);
    store_calendar_series(key, WEEK_MS, WEEK_MS, now, weeks);
}

fn store_calendar_series(
    key: u64,
    calendar: u64,
    duration: u64,
    now: u64,
    bars: Vec<data::htf::HtfBar>,
) {
    let previous = data::htf::bars(key, calendar);
    let closed = |b: &&data::htf::HtfBar| b.time.max(0) as u64 + duration <= now;
    let same_closed = previous.as_deref().is_some_and(|p| {
        p.last().map(|bar| bar.time) == bars.last().map(|bar| bar.time)
            && p.iter().filter(closed).eq(bars.iter().filter(closed))
    });
    if same_closed {
        data::htf::set_bars_quiet(key, calendar, bars);
    } else {
        data::htf::set_bars(key, calendar, bars);
    }
}

/// The trading date (UTC midnight) an hour belongs to, or None for an hour the broker is shut
/// (the daily break 17:00-18:00 New York).
fn trading_date(hour_open: u64, day: BrokerDay) -> Option<u64> {
    let ny_lead = exchange::TradingDay::NewYorkClose.lead_ms(hour_open);
    if exchange::adapter::convert::cfd_closed(hour_open) {
        return None;
    }
    Some(match day {
        BrokerDay::NewYorkClose => (hour_open + ny_lead) / DAY_MS * DAY_MS,
        BrokerDay::London => (hour_open + london_lead(hour_open)) / DAY_MS * DAY_MS,
        BrokerDay::Weekdays | BrokerDay::Gmt0 => hour_open / DAY_MS * DAY_MS,
    })
}

/// The trading day of a gold CFD time on the days chosen in Settings; None while it is shut.
pub(crate) fn gold_date(time: u64) -> Option<u64> {
    let day = broker_day();
    trading_date(time / HOUR_MS * HOUR_MS, day)
        .filter(|&date| weekday(date) < 5 || (weekday(date) == 6 && day == BrokerDay::Gmt0))
}

/// London's lead over UTC: an hour under British summer time (the last Sunday of March 01:00
/// UTC to the last Sunday of October 01:00 UTC).
fn london_lead(time_ms: u64) -> u64 {
    use chrono::{Datelike, TimeZone};
    let Some(t) = chrono::Utc.timestamp_millis_opt(time_ms as i64).single() else {
        return 0;
    };
    let last_sunday_1am = |month: u32| -> Option<i64> {
        let first_next = if month == 12 {
            chrono::NaiveDate::from_ymd_opt(t.year() + 1, 1, 1)?
        } else {
            chrono::NaiveDate::from_ymd_opt(t.year(), month + 1, 1)?
        };
        let last = first_next.pred_opt()?;
        let back = last.weekday().num_days_from_sunday();
        let sunday = last - chrono::Duration::days(i64::from(back));
        Some(sunday.and_hms_opt(1, 0, 0)?.and_utc().timestamp_millis())
    };
    match (last_sunday_1am(3), last_sunday_1am(10)) {
        (Some(start), Some(end)) if (start..end).contains(&(time_ms as i64)) => HOUR_MS,
        _ => 0,
    }
}

/// 1970-01-01 was a Thursday: 0 = Monday .. 6 = Sunday.
fn weekday(date: u64) -> u64 {
    (date / DAY_MS + 3) % 7
}

/// Daily bars on the broker's calendar: Binance's weekday days before the hours begin, then the
/// days built from the hours (the market's closed hours are already left out of them).
fn broker_days(
    raw_days: &[data::htf::HtfBar],
    hours: &[data::htf::HtfBar],
    day: BrokerDay,
    now: u64,
) -> (Vec<data::htf::HtfBar>, Option<u64>) {
    let initial_days = if day == BrokerDay::Weekdays {
        raw_days
    } else {
        &[]
    };
    if hours.len() < 48 {
        return (initial_days.to_vec(), None);
    }
    let session = |time| {
        trading_date(time, day).filter(|&date| {
            let wd = weekday(date);
            wd < 5 || (wd == 6 && day == BrokerDay::Gmt0)
        })
    };
    let mut built = std::collections::BTreeMap::<u64, (data::htf::HtfBar, usize)>::new();
    for hour in hours {
        let Some(date) = session(hour.time.max(0) as u64) else {
            continue;
        };
        let (_, count) = built
            .entry(date)
            .and_modify(|(bar, _)| {
                bar.high = bar.high.max(hour.high);
                bar.low = bar.low.min(hour.low);
                bar.close = hour.close;
                bar.volume += hour.volume;
            })
            .or_insert((*hour, 0));
        *count += 1;
    }
    let Some((&first_date, _)) = built.first_key_value() else {
        return (initial_days.to_vec(), None);
    };
    let mut expected = std::collections::BTreeMap::<u64, usize>::new();
    // A late response can miss the newest closed hours as well as an interior
    // day. Include a forming hour only if it was supplied by the exchange.
    let first_hour = hours[0].time.max(0) as u64;
    let last_fetched = hours[hours.len() - 1].time.max(0) as u64;
    let last_closed = (now / HOUR_MS * HOUR_MS).saturating_sub(HOUR_MS);
    let last_hour = last_fetched.max(last_closed);
    for time in (first_hour..=last_hour).step_by(HOUR_MS as usize) {
        if let Some(date) = session(time)
            && date > first_date
        {
            *expected.entry(date).or_default() += 1;
        }
    }
    // Indicators use indices such as the previous day or the last 14 sessions.
    // Only the continuous tail can be exposed after a genuine hole.
    let latest_gap = expected.into_iter().rev().find_map(|(date, count)| {
        (built.get(&date).map(|(_, seen)| *seen) != Some(count)).then_some(date)
    });
    built.remove(&first_date);
    if let Some(gap) = latest_gap {
        return (
            built
                .into_iter()
                .filter(|(date, _)| *date > gap)
                .map(|(_, (bar, _))| bar)
                .collect(),
            Some(gap),
        );
    }
    let Some((&first_date, &(first, _))) = built.first_key_value() else {
        return (initial_days.to_vec(), None);
    };
    let mut out: Vec<data::htf::HtfBar> = raw_days
        .iter()
        .copied()
        .filter(|b| b.time < (first_date as i64).min(first.time))
        .collect();
    out.extend(built.into_values().map(|(bar, _)| bar));
    (out, None)
}

/// The days and weeks chosen in Settings, built from hours alone; the last of each is running.
pub fn broker_calendar(
    hours: &[exchange::Kline],
    now: u64,
) -> (Vec<data::htf::HtfBar>, Vec<data::htf::HtfBar>) {
    let mut hours: Vec<data::htf::HtfBar> = hours
        .iter()
        .map(|k| data::htf::HtfBar {
            time: k.time.as_u64() as i64,
            open: k.open.to_f64(),
            high: k.high.to_f64(),
            low: k.low.to_f64(),
            close: k.close.to_f64(),
            volume: k.volume.total().to_f64(),
        })
        .collect();
    hours.sort_by_key(|bar| bar.time);
    hours.dedup_by_key(|bar| bar.time);
    let (days, gap) = broker_days(&[], &hours, broker_day(), now);
    let weeks = broker_weeks_after_gap(&days, &[], gap);
    (days, weeks)
}

fn broker_week(time: u64) -> u64 {
    // The Sunday evening open belongs to the following week.
    let date = (time + 6 * HOUR_MS) / DAY_MS * DAY_MS;
    let next = date + DAY_MS;
    next - weekday(next) * DAY_MS
}

fn broker_weeks_after_gap(
    days: &[data::htf::HtfBar],
    raw_weeks: &[data::htf::HtfBar],
    incomplete_day: Option<u64>,
) -> Vec<data::htf::HtfBar> {
    let Some(gap) = incomplete_day else {
        return broker_weeks(days, raw_weeks);
    };
    let first_complete_week = broker_week(gap) + WEEK_MS;
    let first =
        days.partition_point(|bar| broker_week(bar.time.max(0) as u64) < first_complete_week);
    broker_weeks(&days[first..], &[])
}

/// Weekly bars from the days (a broker's week has no weekend prices; a GMT+0 broker's opens with
/// Sunday's hour), Binance's weeks before the first day.
fn broker_weeks(
    days: &[data::htf::HtfBar],
    raw_weeks: &[data::htf::HtfBar],
) -> Vec<data::htf::HtfBar> {
    let mut built: Vec<(u64, data::htf::HtfBar)> = Vec::new();
    for bar in days {
        let monday = broker_week(bar.time.max(0) as u64);
        match built.last_mut() {
            Some((week, w)) if *week == monday => {
                w.high = w.high.max(bar.high);
                w.low = w.low.min(bar.low);
                w.close = bar.close;
                w.volume += bar.volume;
            }
            _ => built.push((monday, *bar)),
        }
    }
    let first = built.first().map_or(i64::MAX, |(monday, _)| *monday as i64);
    let mut out: Vec<data::htf::HtfBar> = raw_weeks
        .iter()
        .copied()
        .filter(|w| w.time + (WEEK_MS as i64) <= first)
        .collect();
    out.extend(built.into_iter().map(|(_, w)| w));
    out
}

/// The fetched bars merged into the stored ones: closed bars already stored stay as they are (a
/// CFD's history does not move with today's offset), older stored bars before the fetch stay, the
/// forming bar is the fetched one. Also whether any closed bar is new.
fn merge_htf(
    previous: Option<&[data::htf::HtfBar]>,
    fetched: Vec<data::htf::HtfBar>,
    tf_ms: u64,
    now: u64,
) -> (Vec<data::htf::HtfBar>, bool) {
    let Some(previous) = previous.filter(|p| !p.is_empty()) else {
        return (fetched, true);
    };
    let closed = |bar: &data::htf::HtfBar| bar.time.max(0) as u64 + tf_ms <= now;
    // A partial response can omit bars in its middle or at its recent edge.
    // Retain confirmed values already held and insert newly recovered bars.
    let mut out: std::collections::BTreeMap<_, _> =
        previous.iter().map(|bar| (bar.time, *bar)).collect();
    let newest_stored = previous[previous.len() - 1].time;
    let mut changed = false;
    for bar in fetched {
        let stored = out.get(&bar.time);
        if bar.time < newest_stored && stored.is_some_and(closed) && closed(&bar) {
            continue;
        }
        changed |= closed(&bar);
        out.insert(bar.time, bar);
    }
    let out = out.into_values().collect();
    (out, changed)
}

#[cfg(test)]
mod broker_day_tests {
    use super::*;
    use data::htf::HtfBar;

    fn hour(time: u64, price: f64) -> HtfBar {
        HtfBar {
            time: time as i64,
            open: price,
            high: price + 1.0,
            low: price - 1.0,
            close: price,
            volume: 1.0,
        }
    }

    /// Thursday 2026-11-19 00:00 UTC to Tuesday 24 Nov, hourly, without the CFD's closed hours.
    fn hours() -> Vec<HtfBar> {
        let start = 1_795_046_400_000u64; // 2026-11-19 00:00 UTC (Thursday)
        (0..24 * 6)
            .map(|i| start + i * HOUR_MS)
            .filter(|&t| !exchange::adapter::convert::cfd_closed(t))
            .map(|t| hour(t, 100.0 + ((t / HOUR_MS) % 50) as f64))
            .collect()
    }

    #[test]
    fn cfd_h4_ignores_the_roll_hour_and_requires_the_other_hours() {
        let pause = 1_796_076_000_000u64;
        let start = pause - 2 * HOUR_MS;
        let raw = hour(start, 500.0);
        let open = hour(start, 100.0);
        let middle = hour(start + HOUR_MS, 101.0);
        let reopen = hour(pause + HOUR_MS, 103.0);
        let mut bars = vec![raw];
        repair_cfd_h4_from_hours(&[open, reopen], pause + 2 * HOUR_MS, &mut bars);
        assert_eq!(bars, vec![raw]);
        repair_cfd_h4_from_hours(
            &[open, middle, hour(pause, 500.0), reopen],
            pause + 2 * HOUR_MS,
            &mut bars,
        );
        assert_eq!(
            (bars[0].open, bars[0].high, bars[0].close, bars[0].volume),
            (100.0, 104.0, 103.0, 3.0)
        );
    }

    #[test]
    fn missing_open_hour_is_not_counted_as_a_complete_broker_day() {
        let complete = hours();
        let now = complete.last().unwrap().time as u64 + HOUR_MS;
        for day in [
            BrokerDay::NewYorkClose,
            BrokerDay::London,
            BrokerDay::Gmt0,
            BrokerDay::Weekdays,
        ] {
            let (days, no_gap) = broker_days(&[], &complete, day, now);
            assert_eq!(no_gap, None);
            assert!(days.len() >= 3);
            let before = days[1].time;
            let missing_hour = days[days.len() - 2].time + HOUR_MS as i64;
            let incomplete: Vec<_> = complete
                .iter()
                .copied()
                .filter(|bar| bar.time != missing_hour)
                .collect();
            assert_eq!(incomplete.len() + 1, complete.len());
            let (after, gap) = broker_days(&[], &incomplete, day, now);
            assert!(gap.is_some());
            assert!(broker_weeks_after_gap(&after, &[], gap).is_empty());
            assert_eq!(after, days[days.len() - 1..]);
            assert!(after.iter().all(|bar| bar.time > before));
            assert_eq!(broker_days(&[], &complete, day, now), (days, None));
        }
    }

    #[test]
    fn broker_calendar_waits_for_its_own_sessions() {
        let raw = vec![hour(1_795_046_400_000, 99.0)];
        let now = 1_795_046_400_000;
        assert_eq!(
            broker_days(&raw, &[], BrokerDay::Weekdays, now),
            (raw.clone(), None)
        );
        for day in [BrokerDay::NewYorkClose, BrokerDay::London, BrokerDay::Gmt0] {
            assert!(broker_days(&raw, &[], day, now).0.is_empty());
        }
        let hours = hours();
        let now = hours.last().unwrap().time as u64 + HOUR_MS;
        assert!(
            !broker_days(&[], &hours, BrokerDay::NewYorkClose, now)
                .0
                .is_empty()
        );
    }

    #[test]
    fn late_response_cannot_pass_yesterdays_session_off_as_current() {
        let complete = hours();
        let published: Vec<_> = complete[..complete.len() - 2].to_vec();
        let now = complete.last().unwrap().time as u64 + HOUR_MS;
        let (days, gap) = broker_days(&[], &published, BrokerDay::NewYorkClose, now);
        assert!(gap.is_some());
        assert!(days.is_empty());
        assert!(
            broker_days(&[], &complete, BrokerDay::NewYorkClose, now)
                .1
                .is_none()
        );
    }

    #[test]
    fn london_time_runs_an_hour_ahead_in_british_summer_time() {
        // 2026-07-15 12:00 UTC: summer; 2026-11-19 12:00 UTC: winter
        assert_eq!(london_lead(1_784_116_800_000), HOUR_MS);
        assert_eq!(london_lead(1_795_089_600_000), 0);
        // the change days: 29 March 2026 01:00 UTC on, 25 October 2026 01:00 UTC off
        assert_eq!(london_lead(1_774_746_000_000 - 1), 0);
        assert_eq!(london_lead(1_774_746_000_000), HOUR_MS);
        assert_eq!(london_lead(1_792_890_000_000), 0);
        // a summer hour at 23:00 UTC belongs to the next London day
        let t = 1_784_156_400_000; // 2026-07-15 23:00 UTC
        assert_eq!(
            trading_date(t, BrokerDay::London),
            Some((t / DAY_MS + 1) * DAY_MS)
        );
        assert_eq!(trading_date(t, BrokerDay::Gmt0), Some(t / DAY_MS * DAY_MS));
    }

    #[test]
    fn gmt0_keeps_sundays_hour_as_a_day_and_new_york_folds_it_into_monday() {
        let raw = Vec::new();
        let hours = hours();
        let now = hours.last().unwrap().time as u64 + HOUR_MS;
        let (gmt0, _) = broker_days(&raw, &hours, BrokerDay::Gmt0, now);
        let wd: Vec<u64> = gmt0
            .iter()
            .map(|d| weekday(d.time as u64 / DAY_MS * DAY_MS))
            .collect();
        // Fri, Sun (the reopening hour), Mon, Tue (Thursday dropped: it may be partial)
        assert_eq!(wd, vec![4, 6, 0, 1]);
        let (ny, _) = broker_days(&raw, &hours, BrokerDay::NewYorkClose, now);
        // NY-close days open the evening before (winter, after the 22:00 UTC break): Fri, Mon,
        // Tue and the Wednesday that opens at 23:00 UTC on Tuesday
        let dates: Vec<u64> = ny
            .iter()
            .map(|d| weekday((d.time as u64 + 2 * HOUR_MS) / DAY_MS * DAY_MS))
            .collect();
        assert_eq!(dates, vec![4, 0, 1, 2]);
        // Monday opens with Sunday's 23:00 UTC hour
        assert_eq!((ny[1].time as u64 % DAY_MS) / HOUR_MS, 23);
        // a week of these days: Sunday's day belongs to the new week
        let weeks = broker_weeks(&gmt0, &[]);
        assert_eq!(weeks.len(), 2);
    }
}

#[cfg(test)]
mod tests {
    use super::merge_htf;
    use data::htf::HtfBar;

    fn bar(time: i64, close: f64) -> HtfBar {
        HtfBar {
            time,
            open: close,
            high: close,
            low: close,
            close,
            volume: 1.0,
        }
    }

    /// How often daily / weekly levels held on the bars kept on this PC (VAYNEX_DATA_PATH), each
    /// half of the time apart.
    #[test]
    #[ignore = "needs a data folder"]
    fn print_level_odds() {
        let volumes = |info: &exchange::TickerInfo, tf| -> Vec<HtfBar> {
            crate::kline_cache::load(info, tf)
                .unwrap_or_default()
                .iter()
                .map(|k| HtfBar {
                    time: k.time.as_u64() as i64,
                    open: k.open.to_f64(),
                    high: k.high.to_f64(),
                    low: k.low.to_f64(),
                    close: k.close.to_f64(),
                    volume: k.volume.total().to_f64(),
                })
                .collect()
        };
        use data::htf::{level_odds, period_levels};
        use exchange::{Ticker, TickerInfo, Timeframe, adapter::Exchange};
        for ticker in [
            exchange::adapter::convert::ticker(),
            Ticker::new("BTCUSDT", Exchange::BinanceLinear),
        ] {
            let info = TickerInfo::new(ticker, 0.01, 0.001, None);
            let read = |tf| -> Vec<HtfBar> {
                crate::kline_cache::load(&info, tf)
                    .unwrap_or_default()
                    .iter()
                    .map(|k| HtfBar {
                        time: k.time.as_u64() as i64,
                        open: k.open.to_f64(),
                        high: k.high.to_f64(),
                        low: k.low.to_f64(),
                        close: k.close.to_f64(),
                        volume: 1.0,
                    })
                    .collect()
            };
            let hours = read(Timeframe::H1);
            println!("{ticker}: {} hours", hours.len());
            for (name, tf, back) in [
                ("day", Timeframe::D1, 1),
                ("20 days", Timeframe::D1, 20),
                ("50 days", Timeframe::D1, 50),
                ("week", Timeframe::W1, 1),
            ] {
                let periods = read(tf);
                for up in [true, false] {
                    let levels = period_levels(&hours, &periods, back, up);
                    let (a, b) = levels.split_at(levels.len() / 2);
                    let text = [&levels[..], a, b].map(|part| {
                        let o = level_odds(&hours, part, 1.0);
                        format!("{:.0}% / {:.0}% of {}", o.held_pct(), o.chance_pct(), o.touches)
                    });
                    println!("  {name} {}: {}", if up { "high" } else { "low" }, text.join("  |  "));
                }
            }
            for tf in [Timeframe::M5, Timeframe::M15, Timeframe::H1] {
                let bars = read(tf);
                let odds = level_odds(&bars, &data::htf::swing_levels(&bars, 5), 1.0);
                println!(
                    "  swings {tf}: {:.0}% / {:.0}% of {}",
                    odds.held_pct(),
                    odds.chance_pct(),
                    odds.touches
                );
            }
            // the volume nodes and absorption zones, through the store as the scripts read them
            let key = data::htf_key(&info);
            for tf in [
                Timeframe::M1,
                Timeframe::M5,
                Timeframe::M15,
                Timeframe::M30,
                Timeframe::H1,
                Timeframe::H4,
                Timeframe::D1,
                Timeframe::W1,
            ] {
                data::htf::set_bars(key, tf.to_milliseconds(), volumes(&info, tf));
            }
            let time = hours.last().map_or(0, |bar| bar.time);
            let gold = info.ticker == exchange::adapter::convert::ticker();
            for (period, tf, gold_bin, part) in [
                ("D", "M15", 0.5, 0.0002),
                ("W", "H1", 1.0, 0.0004),
                ("M", "H1", 2.0, 0.0008),
                ("H1", "M1", 0.25, 0.0001),
                ("H4", "M5", 0.5, 0.0002),
                ("S", "M5", 0.5, 0.0002),
            ] {
                let started = std::time::Instant::now();
                let bin = if gold { gold_bin } else { part };
                if let Some(o) = data::htf::node_odds(key, period, tf, bin, !gold, 3, 0.0, time) {
                    println!(
                        "  nodes {period}: {:.0}% / {:.0}% of {} ({} ms)",
                        o.held_pct(),
                        o.chance_pct(),
                        o.touches,
                        started.elapsed().as_millis()
                    );
                }
            }
            for tf in ["M5", "M15"] {
                let started = std::time::Instant::now();
                let bin = if gold { 0.5 } else { hours.last().map_or(1.0, |b| b.close) * 0.0002 };
                let oldest = time - 120 * 86_400_000;
                if let Some(o) = data::htf::absorption_odds(key, tf, bin, oldest, time) {
                    println!(
                        "  absorption {tf}: {:.0}% / {:.0}% of {} ({} ms)",
                        o.held_pct(),
                        o.chance_pct(),
                        o.touches,
                        started.elapsed().as_millis()
                    );
                }
            }
        }
    }

    #[test]
    fn incomplete_refresh_keeps_local_closed_bars_and_repairs_real_holes() {
        let stored = [
            bar(0, 100.0),
            bar(10, 101.0),
            bar(30, 103.0),
            bar(40, 104.0),
        ];
        let (merged, changed) =
            merge_htf(Some(&stored), vec![bar(20, 102.0), bar(40, 104.5)], 10, 41);
        assert_eq!(
            merged.iter().map(|b| b.time).collect::<Vec<_>>(),
            [0, 10, 20, 30, 40]
        );
        assert_eq!(merged[3], stored[2]);
        assert!(changed);
    }

    #[test]
    fn closed_bars_stay_and_only_a_new_closed_bar_is_news() {
        let stored = vec![bar(0, 10.0), bar(10, 11.0), bar(20, 12.0)];
        // refetched 25 ms in: bar 20 still forming, bars 0 / 10 shifted by an offset drift
        let (merged, changed) = merge_htf(
            Some(&stored),
            vec![bar(0, 10.5), bar(10, 11.5), bar(20, 12.7)],
            10,
            25,
        );
        assert!(!changed);
        assert_eq!(merged[0].close, 10.0);
        assert_eq!(merged[1].close, 11.0);
        assert_eq!(merged[2].close, 12.7);
        // 35 ms in: bar 20 closed and bar 30 started
        let (merged, changed) = merge_htf(
            Some(&merged),
            vec![bar(10, 11.5), bar(20, 12.8), bar(30, 13.0)],
            10,
            35,
        );
        assert!(changed);
        assert_eq!(merged.len(), 4);
        assert_eq!(merged[1].close, 11.0);
    }
}
