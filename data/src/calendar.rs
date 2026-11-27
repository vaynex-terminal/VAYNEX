//! Economic calendar (Forex Factory's public weekly feed): the events, a disk cache so the panel
//! and the chart markers have data before the first fetch, and the viewer's choices (which
//! impacts and currencies to show, markers on the chart).
//!
//! The feed has the time, currency, impact, forecast and previous value of each event but not the
//! actual figure. The actuals come from Forex Factory's web calendar page, which embeds the same
//! events as JSON with the released figure, the revised previous and Forex Factory's own
//! better / worse verdict (see `parse_web` and `src/calendar_feed.rs` for why that source).

pub mod info;

use serde::{Deserialize, Serialize};
use std::sync::{OnceLock, RwLock};

pub const FEED_THIS_WEEK: &str = "https://nfs.faireconomy.media/ff_calendar_thisweek.json";
pub const FEED_NEXT_WEEK: &str = "https://nfs.faireconomy.media/ff_calendar_nextweek.json";
pub const WEB_CALENDAR: &str = "https://www.forexfactory.com/calendar";
/// The web calendar's current week: the page the actual figures are read from.
pub const WEB_THIS_WEEK: &str = "https://www.forexfactory.com/calendar?week=this";
const CACHE_FILE: &str = "economic-calendar.json";
/// Events older than this are dropped from the cache (the chart markers look back this far).
const KEEP_MS: i64 = 8 * 7 * 86_400_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Impact {
    High,
    Medium,
    Low,
    Holiday,
}

impl Impact {
    pub const FILTERABLE: [Self; 3] = [Self::High, Self::Medium, Self::Low];

    fn parse(text: &str) -> Self {
        match text {
            "High" => Self::High,
            "Medium" => Self::Medium,
            "Holiday" => Self::Holiday,
            _ => Self::Low,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::High => "High",
            Self::Medium => "Medium",
            Self::Low => "Low",
            Self::Holiday => "Holiday",
        }
    }

    fn index(self) -> usize {
        match self {
            Self::High => 0,
            Self::Medium => 1,
            Self::Low | Self::Holiday => 2,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub title: String,
    pub country: String,
    /// Unix milliseconds (UTC).
    pub time_ms: i64,
    pub impact: Impact,
    #[serde(default)]
    pub forecast: String,
    #[serde(default)]
    pub previous: String,
    /// "All Day" / "Tentative" events: the feed gives midnight New York time.
    #[serde(default)]
    pub all_day: bool,
    /// The released figure, empty until Forex Factory publishes it.
    #[serde(default)]
    pub actual: String,
    /// The previous figure as revised with this release; empty when unchanged.
    #[serde(default)]
    pub revised: String,
    /// The actual against the forecast, for the currency: 1 better, -1 worse, 0 as expected or
    /// unknown.
    #[serde(default)]
    pub surprise: i8,
}

impl Event {
    /// A release with figures (not a speech, holiday or all-day item).
    pub fn has_figures(&self) -> bool {
        !self.all_day
            && self.impact != Impact::Holiday
            && !(self.forecast.is_empty() && self.previous.is_empty())
    }

    /// Released, with figures, and Forex Factory has not published the actual yet.
    pub fn awaits_actual(&self, now_ms: i64) -> bool {
        self.time_ms <= now_ms && self.actual.is_empty() && self.has_figures()
    }

    fn same_release(&self, other: &Event) -> bool {
        self.time_ms == other.time_ms && self.country == other.country && self.title == other.title
    }
}

/// What the viewer chose to see; saved with the cache.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Filters {
    /// High, medium, low.
    pub impacts: [bool; 3],
    /// Currencies shown in the panel; empty = all.
    pub currencies: Vec<String>,
    /// Vertical markers on the charts for the events of `chart_currencies`.
    pub chart_markers: bool,
    pub chart_medium: bool,
    pub chart_currencies: Vec<String>,
}

impl Default for Filters {
    fn default() -> Self {
        Self {
            impacts: [true, true, false],
            currencies: Vec::new(),
            chart_markers: true,
            chart_medium: false,
            chart_currencies: vec!["USD".to_owned()],
        }
    }
}

impl Filters {
    pub fn shows(&self, event: &Event) -> bool {
        (event.impact == Impact::Holiday || self.impacts[event.impact.index()])
            && (self.currencies.is_empty() || self.currencies.iter().any(|c| *c == event.country))
    }

    pub fn marks_on_chart(&self, event: &Event) -> bool {
        self.chart_markers
            && (event.impact == Impact::High || self.chart_medium && event.impact == Impact::Medium)
            && self.chart_currencies.iter().any(|c| *c == event.country)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Store {
    #[serde(default)]
    events: Vec<Event>,
    /// Unix ms of the last successful fetch.
    #[serde(default)]
    fetched_ms: i64,
    #[serde(default)]
    filters: Filters,
    #[serde(skip)]
    version: u64,
}

fn store() -> &'static RwLock<Store> {
    static STORE: OnceLock<RwLock<Store>> = OnceLock::new();
    STORE.get_or_init(|| {
        let mut store: Store = std::fs::read_to_string(crate::data_path(Some(CACHE_FILE)))
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        store.version = 1;
        RwLock::new(store)
    })
}

fn save(store: &Store) {
    if let Ok(text) = serde_json::to_string(store)
        && let Err(err) = std::fs::write(crate::data_path(Some(CACHE_FILE)), text)
    {
        log::warn!("economic calendar: could not write the cache: {err}");
    }
}

/// All events, oldest first.
pub fn events() -> Vec<Event> {
    store().read().map(|s| s.events.clone()).unwrap_or_default()
}

/// The events the chart marks (by the viewer's filters), oldest first.
pub fn chart_events() -> Vec<Event> {
    store()
        .read()
        .map(|s| {
            s.events
                .iter()
                .filter(|e| s.filters.marks_on_chart(e))
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

/// Bumped on every change: views compare it to know when to redraw.
pub fn version() -> u64 {
    store().read().map(|s| s.version).unwrap_or(0)
}

pub fn fetched_ms() -> i64 {
    store().read().map(|s| s.fetched_ms).unwrap_or(0)
}

pub fn filters() -> Filters {
    store()
        .read()
        .map(|s| s.filters.clone())
        .unwrap_or_default()
}

pub fn set_filters(filters: Filters) {
    if let Ok(mut s) = store().write() {
        s.filters = filters;
        s.version += 1;
        save(&s);
    }
}

/// Store the events of one fetched week: they replace the stored ones of the same days, older
/// weeks stay (for the chart markers) until KEEP_MS. Actual figures already stored are kept.
pub fn merge_week(mut week: Vec<Event>, now_ms: i64) {
    let Ok(mut s) = store().write() else {
        return;
    };
    for event in week.iter_mut().filter(|e| e.actual.is_empty()) {
        if let Some(old) = s
            .events
            .iter()
            .find(|old| old.same_release(event) && !old.actual.is_empty())
        {
            event.actual = old.actual.clone();
            event.revised = old.revised.clone();
            event.surprise = old.surprise;
        }
    }
    if let (Some(first), Some(last)) = (
        week.iter().map(|e| e.time_ms).min(),
        week.iter().map(|e| e.time_ms).max(),
    ) {
        let day = 86_400_000;
        let (from, to) = (
            first - first.rem_euclid(day),
            last - last.rem_euclid(day) + day,
        );
        s.events.retain(|e| e.time_ms < from || e.time_ms >= to);
    }
    s.events.extend(week);
    s.events.retain(|e| e.time_ms >= now_ms - KEEP_MS);
    s.events
        .sort_by(|a, b| a.time_ms.cmp(&b.time_ms).then(a.country.cmp(&b.country)));
    s.events.dedup();
    s.fetched_ms = now_ms;
    s.version += 1;
    save(&s);
}

/// Put the actual figures of `released` (parsed from the web calendar) on the stored events of the
/// same release. Returns how many stored events changed.
pub fn merge_actuals(released: &[Event]) -> usize {
    let Ok(mut s) = store().write() else {
        return 0;
    };
    let mut changed = 0;
    for event in s.events.iter_mut() {
        let Some(web) = released.iter().find(|w| w.same_release(event)) else {
            continue;
        };
        if web.actual.is_empty() {
            continue;
        }
        let surprise = if web.surprise != 0 {
            web.surprise
        } else {
            surprise_of(event, &web.actual)
        };
        if event.actual != web.actual || event.revised != web.revised || event.surprise != surprise
        {
            event.actual = web.actual.clone();
            event.revised = web.revised.clone();
            event.surprise = surprise;
            if event.forecast.is_empty() {
                event.forecast = web.forecast.clone();
            }
            changed += 1;
        }
    }
    if changed > 0 {
        s.version += 1;
        save(&s);
    }
    changed
}

/// Our own verdict when Forex Factory gives none: the actual against the forecast, by the
/// release's direction (`info::higher_is_better`); 0 when either is missing or the direction is
/// unknown.
fn surprise_of(event: &Event, actual: &str) -> i8 {
    let (Some(a), Some(f)) = (parse_figure(actual), parse_figure(&event.forecast)) else {
        return 0;
    };
    if (a - f).abs() < 1e-9 {
        return 0;
    }
    match info::higher_is_better(&event.title) {
        Some(higher) => {
            if (a > f) == higher {
                1
            } else {
                -1
            }
        }
        None => 0,
    }
}

/// "0.4%", "-39.3K", "1.30M", "-0.77T", "<0.10%" -> the number (with the K / M / B / T scale).
pub fn parse_figure(text: &str) -> Option<f64> {
    let t = text
        .trim()
        .trim_start_matches(['<', '>'])
        .trim_end_matches('%');
    let (num, scale) = match t.chars().last()? {
        'K' => (&t[..t.len() - 1], 1e3),
        'M' => (&t[..t.len() - 1], 1e6),
        'B' => (&t[..t.len() - 1], 1e9),
        'T' => (&t[..t.len() - 1], 1e12),
        _ => (t, 1.0),
    };
    num.trim_end_matches('%')
        .parse::<f64>()
        .ok()
        .map(|n| n * scale)
}

#[derive(Deserialize)]
struct WebDay {
    #[serde(default)]
    events: Vec<WebEvent>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WebEvent {
    name: String,
    currency: String,
    /// Unix seconds.
    dateline: i64,
    #[serde(default)]
    impact_name: String,
    #[serde(default)]
    forecast: String,
    #[serde(default)]
    previous: String,
    #[serde(default)]
    actual: String,
    #[serde(default)]
    revision: String,
    /// 1 better, 2 worse, 0 neither.
    #[serde(default)]
    actual_better_worse: i64,
    #[serde(default)]
    time_label: String,
}

/// Parse Forex Factory's web calendar page: the page script holds the week as
/// `calendarComponentStates[1] = { days: [ {..., "events": [...]}, ... ], ...}`.
pub fn parse_web(html: &str) -> Result<Vec<Event>, String> {
    let state = html
        .find("calendarComponentStates[1]")
        .ok_or("no calendar data in the page")?;
    let days = html[state..]
        .find("days:")
        .ok_or("no calendar days in the page")?
        + state
        + "days:".len();
    let mut stream =
        serde_json::Deserializer::from_str(html[days..].trim_start()).into_iter::<Vec<WebDay>>();
    let days = stream
        .next()
        .ok_or("empty calendar data")?
        .map_err(|e| format!("calendar data: {e}"))?;
    Ok(days
        .into_iter()
        .flat_map(|d| d.events)
        .map(|e| {
            let label = e.time_label.to_ascii_lowercase();
            Event {
                title: e.name,
                country: e.currency,
                time_ms: e.dateline * 1000,
                impact: match e.impact_name.as_str() {
                    "high" => Impact::High,
                    "medium" => Impact::Medium,
                    "holiday" => Impact::Holiday,
                    _ => Impact::Low,
                },
                forecast: e.forecast,
                previous: e.previous,
                all_day: label.contains("day") || label.contains("tentative"),
                actual: e.actual,
                revised: e.revision,
                surprise: match e.actual_better_worse {
                    1 => 1,
                    2 => -1,
                    _ => 0,
                },
            }
        })
        .collect())
}

#[derive(Deserialize)]
struct FeedEvent {
    title: String,
    country: String,
    date: String,
    impact: String,
    #[serde(default)]
    forecast: String,
    #[serde(default)]
    previous: String,
}

/// Parse the Forex Factory JSON feed.
pub fn parse_feed(json: &str) -> Result<Vec<Event>, String> {
    let raw: Vec<FeedEvent> = serde_json::from_str(json).map_err(|e| e.to_string())?;
    Ok(raw
        .into_iter()
        .filter_map(|e| {
            let time_ms = parse_time(&e.date)?;
            // the feed marks all-day / tentative items with midnight New York time
            let all_day = e.date.get(11..19) == Some("00:00:00");
            Some(Event {
                title: e.title,
                country: e.country,
                time_ms,
                impact: Impact::parse(&e.impact),
                forecast: e.forecast,
                previous: e.previous,
                all_day,
                actual: String::new(),
                revised: String::new(),
                surprise: 0,
            })
        })
        .collect())
}

/// "2026-11-15T16:30:00-05:00" -> Unix ms.
fn parse_time(text: &str) -> Option<i64> {
    let b = text.as_bytes();
    if b.len() < 25 {
        return None;
    }
    let num = |from: usize, to: usize| text.get(from..to)?.parse::<i64>().ok();
    let date =
        chrono::NaiveDate::from_ymd_opt(num(0, 4)? as i32, num(5, 7)? as u32, num(8, 10)? as u32)?;
    let time = date.and_hms_opt(
        num(11, 13)? as u32,
        num(14, 16)? as u32,
        num(17, 19)? as u32,
    )?;
    let sign = match b[19] {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let offset_min = sign * (num(20, 22)? * 60 + num(23, 25)?);
    Some(time.and_utc().timestamp_millis() - offset_min * 60_000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_feed() {
        let json = r#"[{"title":"Non-Farm Employment Change","country":"USD","date":"2026-11-06T08:30:00-05:00","impact":"High","forecast":"110K","previous":"254K"},
        {"title":"Bank Holiday","country":"JPY","date":"2026-11-03T00:00:00-05:00","impact":"Holiday","forecast":"","previous":""}]"#;
        let events = parse_feed(json).unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].impact, Impact::High);
        // 08:30 New York (EST) = 13:30 UTC
        assert_eq!(events[0].time_ms, 1_793_971_800_000);
        assert!(!events[0].all_day);
        assert!(events[1].all_day);
        assert_eq!(events[1].impact, Impact::Holiday);
    }

    #[test]
    fn filters() {
        let f = Filters::default();
        let e = |impact, country: &str| Event {
            title: String::new(),
            country: country.to_owned(),
            time_ms: 0,
            impact,
            forecast: String::new(),
            previous: String::new(),
            all_day: false,
            actual: String::new(),
            revised: String::new(),
            surprise: 0,
        };
        assert!(f.shows(&e(Impact::High, "EUR")));
        assert!(!f.shows(&e(Impact::Low, "USD")));
        assert!(f.marks_on_chart(&e(Impact::High, "USD")));
        assert!(!f.marks_on_chart(&e(Impact::Medium, "USD")));
        assert!(!f.marks_on_chart(&e(Impact::High, "EUR")));
    }

    #[test]
    fn parses_the_web_calendar() {
        let html = r#"<script>window.calendarComponentStates[1] = {
days: [{"date":"Mon <span>Nov 16<\/span>","dateline":1794762000,"events":[{"id":1,"name":"Core Retail Sales m\/m","currency":"USD","dateline":1794922200,"impactName":"high","timeLabel":"8:30pm","actual":"0.6%","previous":"0.9%","revision":"1.1%","forecast":"0.4%","actualBetterWorse":1},
{"id":2,"name":"Claimant Count Change","currency":"GBP","dateline":1794898800,"impactName":"low","timeLabel":"2:00pm","actual":"33.2K","previous":"30.3K","revision":"","forecast":"25.4K","actualBetterWorse":2},
{"id":3,"name":"Bank Holiday","currency":"JPY","dateline":1794762000,"impactName":"holiday","timeLabel":"All Day","actual":"","previous":"","revision":"","forecast":"","actualBetterWorse":0}]}],
otherState: {}};</script>"#;
        let events = parse_web(html).unwrap();
        assert_eq!(events.len(), 3);
        assert_eq!(events[0].title, "Core Retail Sales m/m");
        assert_eq!(events[0].time_ms, 1_794_922_200_000);
        assert_eq!(
            (
                events[0].actual.as_str(),
                events[0].revised.as_str(),
                events[0].surprise
            ),
            ("0.6%", "1.1%", 1)
        );
        assert_eq!(events[1].surprise, -1);
        assert!(events[2].all_day && events[2].impact == Impact::Holiday);
        assert!(parse_web("<html>blocked</html>").is_err());
    }

    #[test]
    fn figures_and_direction() {
        assert_eq!(parse_figure("-39.3K"), Some(-39_300.0));
        assert_eq!(parse_figure("0.4%"), Some(0.4));
        assert_eq!(parse_figure("1.30M"), Some(1_300_000.0));
        assert_eq!(parse_figure(""), None);
        let mut claims = Event {
            title: "Unemployment Claims".to_owned(),
            country: "USD".to_owned(),
            time_ms: 0,
            impact: Impact::Medium,
            forecast: "200K".to_owned(),
            previous: "198K".to_owned(),
            all_day: false,
            actual: String::new(),
            revised: String::new(),
            surprise: 0,
        };
        // more jobless claims than expected is worse for the dollar
        assert_eq!(surprise_of(&claims, "215K"), -1);
        assert_eq!(surprise_of(&claims, "190K"), 1);
        assert_eq!(surprise_of(&claims, "200K"), 0);
        claims.title = "Fed Chair Speaks".to_owned();
        assert_eq!(surprise_of(&claims, "215K"), 0);
    }
}
