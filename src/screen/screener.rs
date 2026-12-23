//! Screener: scans the watchlist (or the busiest markets) on one time frame and lists the
//! markets that match every condition picked, with the reason each one matched. It can scan by
//! itself after each bar closes and alert on markets that newly match; settings and the last
//! results are kept on disk.

use crate::style::{self, Icon, icon_text};
use exchange::adapter::AdapterHandles;
use exchange::{Kline, Ticker, TickerInfo, Timeframe, UnixMs};
use iced::widget::{
    button, center, checkbox, column, container, mouse_area, opaque, row, scrollable, space, text,
};
use serde::{Deserialize, Serialize};
use iced::{Alignment, Element, Length, Task, Theme};

/// Bars fetched per market: enough for EMA 50, RSI 14 and the 20-bar high / low.
const BARS: u64 = 120;
/// Markets scanned at most (each is one exchange request).
pub const MAX_MARKETS: usize = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Universe {
    Watchlist,
    Busiest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Preset {
    StrongUp,
    StrongDown,
    Oversold,
    Overbought,
    VolumeSpike,
    BreakHigh,
    BreakLow,
    NearLevel,
    CvdAgainst,
    HighFunding,
}

impl Preset {
    const ALL: [Preset; 10] = [
        Preset::StrongUp,
        Preset::StrongDown,
        Preset::Oversold,
        Preset::Overbought,
        Preset::VolumeSpike,
        Preset::BreakHigh,
        Preset::BreakLow,
        Preset::NearLevel,
        Preset::CvdAgainst,
        Preset::HighFunding,
    ];

    fn label(self) -> &'static str {
        match self {
            Preset::StrongUp => "Uptrend",
            Preset::StrongDown => "Downtrend",
            Preset::Oversold => "Oversold",
            Preset::Overbought => "Overbought",
            Preset::VolumeSpike => "Volume spike",
            Preset::BreakHigh => "20-bar high",
            Preset::BreakLow => "20-bar low",
            Preset::NearLevel => "Near a key level",
            Preset::CvdAgainst => "CVD against price",
            Preset::HighFunding => "High funding",
        }
    }

    fn explain(self) -> &'static str {
        match self {
            Preset::StrongUp => "Price above EMA 20, EMA 20 above EMA 50.",
            Preset::StrongDown => "Price below EMA 20, EMA 20 below EMA 50.",
            Preset::Oversold => "RSI 14 at 30 or lower (fell hard; not a buy signal by itself).",
            Preset::Overbought => {
                "RSI 14 at 70 or higher (rose hard; not a sell signal by itself)."
            }
            Preset::VolumeSpike => "Last closed bar's volume at least 2x its 20-bar average.",
            Preset::BreakHigh => "Last closed bar closed above the previous 20 bars' high.",
            Preset::BreakLow => "Last closed bar closed below the previous 20 bars' low.",
            Preset::NearLevel => {
                "Price within 0.1 average daily range of the previous day's or week's high or low (UTC days; gold and index CFDs: the days chosen in Settings). It may turn there or break."
            }
            Preset::CvdAgainst => {
                "Over 20 bars price moved one way (1 average bar range or more) while the market orders were mostly on the other side. Only markets that report buys and sells apart."
            }
            Preset::HighFunding => {
                "Funding at 0.03% per 8 h or more, either side: that side is crowded and pays for it. Binance perpetuals only."
            }
        }
    }

    /// Never true together with this one.
    fn opposite(self) -> Option<Preset> {
        Some(match self {
            Preset::StrongUp => Preset::StrongDown,
            Preset::StrongDown => Preset::StrongUp,
            Preset::Oversold => Preset::Overbought,
            Preset::Overbought => Preset::Oversold,
            Preset::BreakHigh => Preset::BreakLow,
            Preset::BreakLow => Preset::BreakHigh,
            Preset::VolumeSpike
            | Preset::NearLevel
            | Preset::CvdAgainst
            | Preset::HighFunding => return None,
        })
    }

    fn matches(self, m: &Metrics) -> bool {
        match self {
            Preset::StrongUp => m.trend > 0,
            Preset::StrongDown => m.trend < 0,
            Preset::Oversold => m.rsi <= 30.0,
            Preset::Overbought => m.rsi >= 70.0,
            Preset::VolumeSpike => m.volume_ratio >= 2.0,
            Preset::BreakHigh => m.break_high,
            Preset::BreakLow => m.break_low,
            Preset::NearLevel => m.near.is_some(),
            Preset::CvdAgainst => m.cvd_against != 0,
            Preset::HighFunding => m.funding.is_some_and(|f| f.abs() >= HIGH_FUNDING),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortBy {
    Symbol,
    Change,
    Rsi,
    Volume,
    Atr,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Metrics {
    pub price: f64,
    /// Change of the last closed bar, %.
    pub change: f64,
    pub rsi: f64,
    /// Last closed bar's volume / the 20 bars before it.
    pub volume_ratio: f64,
    /// Average true range (14) as % of price.
    pub atr_pct: f64,
    /// 1 up, -1 down, 0 mixed (EMA 20 / 50 and price).
    pub trend: i8,
    pub break_high: bool,
    pub break_low: bool,
    /// The previous day's / week's high or low price is close to.
    #[serde(default)]
    pub near: Option<String>,
    /// 1: price fell while market buys were more; -1: it rose while market sells were more.
    #[serde(default)]
    pub cvd_against: i8,
    /// Binance's funding rate, % per 8 hours.
    #[serde(default)]
    pub funding: Option<f64>,
}

/// % per 8 hours, either side.
const HIGH_FUNDING: f64 = 0.03;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Row {
    pub ticker: Ticker,
    pub symbol: String,
    pub metrics: Metrics,
}

#[derive(Debug, Clone)]
pub enum Message {
    Universe(Universe),
    Timeframe(Timeframe),
    /// Adds or drops a condition.
    Preset(Preset),
    /// Drops every condition.
    ShowAll,
    Sort(SortBy),
    /// Scan by itself after each bar closes.
    Auto(bool),
    /// Alert on markets that newly match in such a scan.
    Alerts(bool),
    Scan,
    /// Now and then while it scans by itself: is a scan due?
    Tick,
    Scanned(Vec<Row>, usize),
    Select(Ticker),
    Close,
}

const FILE: &str = "screener.json";
/// After a bar closes, before its scan: the exchanges need a moment to have it final.
const AFTER_CLOSE_MS: u64 = 10_000;
/// Between tries when nothing could be read (offline, markets not loaded yet).
const RETRY_MS: u64 = 60_000;

#[derive(Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub universe: Universe,
    pub timeframe: Timeframe,
    /// All of them must hold; none = every market.
    pub presets: Vec<Preset>,
    pub sort: SortBy,
    pub auto: bool,
    pub alerts: bool,
    pub rows: Vec<Row>,
    /// Markets asked / not answered in the last scan.
    pub asked: usize,
    pub failed: usize,
    /// When the last scan was started, and the universe and bar size it was made with.
    scanned: Option<(u64, Universe, Timeframe)>,
    #[serde(skip)]
    pub open: bool,
    #[serde(skip)]
    pub scanning: bool,
    /// The running scan was started by the clock, not by hand.
    #[serde(skip)]
    by_itself: bool,
    #[serde(skip)]
    running: Option<(u64, Universe, Timeframe)>,
    #[serde(skip)]
    last_try: u64,
}

impl Default for State {
    fn default() -> Self {
        Self {
            universe: Universe::Watchlist,
            timeframe: Timeframe::H1,
            presets: Vec::new(),
            sort: SortBy::Change,
            auto: false,
            alerts: false,
            rows: Vec::new(),
            asked: 0,
            failed: 0,
            scanned: None,
            open: false,
            scanning: false,
            by_itself: false,
            running: None,
            last_try: 0,
        }
    }
}

impl State {
    pub fn load() -> Self {
        std::fs::read_to_string(data::data_path(Some(FILE)))
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        if cfg!(test) {
            return;
        }
        if let Ok(text) = serde_json::to_string(self)
            && let Err(err) = std::fs::write(data::data_path(Some(FILE)), text)
        {
            log::warn!("screener: could not save: {err}");
        }
    }

    pub fn toggle(&mut self, preset: Preset) {
        if let Some(at) = self.presets.iter().position(|p| *p == preset) {
            self.presets.remove(at);
        } else {
            self.presets.retain(|p| Some(*p) != preset.opposite());
            self.presets.push(preset);
        }
    }

    fn matches(&self, m: &Metrics) -> bool {
        self.presets.iter().all(|preset| preset.matches(m))
    }

    /// Whether the results shown are of the markets and bar size picked now.
    fn current(&self) -> bool {
        self.scanned
            .is_some_and(|(_, universe, tf)| universe == self.universe && tf == self.timeframe)
    }

    /// A bar has closed since the last scan.
    pub fn due(&self, now: u64) -> bool {
        let tf_ms = self.timeframe.to_milliseconds().max(1);
        let ready = now.saturating_sub(AFTER_CLOSE_MS) / tf_ms;
        self.auto
            && !self.scanning
            && now >= self.last_try + RETRY_MS
            && !(self.current()
                && self
                    .scanned
                    .is_some_and(|(at, ..)| at.saturating_sub(AFTER_CLOSE_MS) / tf_ms >= ready))
    }

    /// Start a scan of these markets (the caller picks them from the watchlist).
    pub fn scan(
        &mut self,
        handles: AdapterHandles,
        markets: Vec<(TickerInfo, String)>,
        by_itself: bool,
    ) -> Task<Message> {
        let now = UnixMs::now().as_u64();
        self.last_try = now;
        if markets.is_empty() && by_itself {
            // the markets are still loading after a start
            return Task::none();
        }
        self.scanning = true;
        self.by_itself = by_itself;
        self.running = Some((now, self.universe, self.timeframe));
        self.asked = markets.len();
        let timeframe = self.timeframe;
        Task::perform(scan(handles, markets, timeframe), |(rows, failed)| {
            Message::Scanned(rows, failed)
        })
    }

    /// Takes a scan's answer; returns an alert's text when markets newly match.
    pub fn finish(&mut self, rows: Vec<Row>, failed: usize) -> Option<String> {
        self.scanning = false;
        let run = self.running.take();
        if rows.is_empty() && failed > 0 {
            // offline: the last results stay
            self.failed = failed;
            return None;
        }
        let comparable = self.current() && self.scanned.map(|s| (s.1, s.2)) == run.map(|r| (r.1, r.2));
        let before: Vec<Ticker> = self
            .rows
            .iter()
            .filter(|r| self.matches(&r.metrics))
            .map(|r| r.ticker)
            .collect();
        self.rows = rows;
        self.failed = failed;
        self.scanned = run;
        self.save();
        if !(self.by_itself && self.alerts && comparable && !self.presets.is_empty()) {
            return None;
        }
        let new: Vec<&str> = self
            .rows
            .iter()
            .filter(|r| self.matches(&r.metrics) && !before.contains(&r.ticker))
            .map(|r| r.symbol.as_str())
            .collect();
        if new.is_empty() {
            return None;
        }
        let more = new.len().saturating_sub(6);
        let conditions: Vec<&str> = self.presets.iter().map(|p| p.label()).collect();
        Some(format!(
            "Screener {}: {} now {}",
            tf_label(self.timeframe),
            new[..new.len() - more].join(", ")
                + &if more > 0 {
                    format!(" and {more} more")
                } else {
                    String::new()
                },
            conditions.join(" + ")
        ))
    }
}

fn tf_label(timeframe: Timeframe) -> &'static str {
    TFS.iter()
        .find(|(tf, _)| *tf == timeframe)
        .map_or("", |(_, label)| label)
}

async fn scan(
    handles: AdapterHandles,
    markets: Vec<(TickerInfo, String)>,
    timeframe: Timeframe,
) -> (Vec<Row>, usize) {
    use iced::futures::stream::{self, StreamExt};
    let tf_ms = timeframe.to_milliseconds();
    let now = UnixMs::now().as_u64();
    let from = now.saturating_sub(BARS * tf_ms);
    let funding = funding_rates().await;
    let funding = &funding;
    // four requests at a time keeps well inside the exchanges' request allowance
    let results: Vec<Option<Row>> = stream::iter(markets)
        .map(|(info, symbol)| {
            let handles = handles.clone();
            async move {
                let klines = handles
                    .fetch_klines(
                        info,
                        timeframe,
                        Some((UnixMs::new(from), UnixMs::new(now + tf_ms))),
                    )
                    .await
                    .ok()?;
                let closed: Vec<Kline> = klines
                    .into_iter()
                    .filter(|k| k.time.as_u64() + tf_ms <= now)
                    .collect();
                let mut metrics = analyze(&closed)?;
                // without its days a market is still listed, just without a level
                // (a CFD's days are the broker's: built from about 28 trading days of hours)
                let cfd = exchange::adapter::convert::is_convert(&info.ticker);
                let (bars, back) = if cfd {
                    (Timeframe::H1, 40)
                } else {
                    (Timeframe::D1, 30)
                };
                metrics.near = handles
                    .fetch_klines(
                        info,
                        bars,
                        Some((
                            UnixMs::new(now - back * DAY_MS),
                            UnixMs::new(now + bars.to_milliseconds()),
                        )),
                    )
                    .await
                    .ok()
                    .and_then(|bars| {
                        if cfd {
                            Days::broker(&bars, now)
                        } else {
                            Days::utc(&bars, now)
                        }
                    })
                    .and_then(|days| near_level(&days));
                metrics.funding = crate::market_series::binance_perp(&info.ticker)
                    .and_then(|symbol| funding.get(&symbol).copied());
                Some(Row {
                    ticker: info.ticker,
                    symbol,
                    metrics,
                })
            }
        })
        .buffer_unordered(4)
        .collect()
        .await;
    let failed = results.iter().filter(|r| r.is_none()).count();
    (results.into_iter().flatten().collect(), failed)
}

const DAY_MS: u64 = 86_400_000;

/// Every Binance perpetual's funding rate, % per 8 hours (they are paid every 1, 4 or 8). Empty
/// when it cannot be read.
async fn funding_rates() -> std::collections::HashMap<String, f64> {
    let read = async |path: &str| -> Option<serde_json::Value> {
        reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(10))
            .build()
            .ok()?
            .get(format!("https://fapi.binance.com/fapi/v1/{path}"))
            .send()
            .await
            .ok()?
            .json()
            .await
            .ok()
    };
    let (rates, intervals) = iced::futures::join!(read("premiumIndex"), read("fundingInfo"));
    match (rates, intervals) {
        (Some(rates), Some(intervals)) => parse_funding(&rates, &intervals),
        _ => Default::default(),
    }
}

fn parse_funding(
    rates: &serde_json::Value,
    intervals: &serde_json::Value,
) -> std::collections::HashMap<String, f64> {
    let rows = |v: &serde_json::Value| v.as_array().cloned().unwrap_or_default();
    // the list holds the markets that differ from the usual 8 hours
    let hours: std::collections::HashMap<String, f64> = rows(intervals)
        .iter()
        .filter_map(|row| {
            Some((
                row.get("symbol")?.as_str()?.to_owned(),
                row.get("fundingIntervalHours")?.as_f64()?,
            ))
        })
        .collect();
    rows(rates)
        .iter()
        .filter_map(|row| {
            let symbol = row.get("symbol")?.as_str()?;
            let rate: f64 = row.get("lastFundingRate")?.as_str()?.parse().ok()?;
            let hours = hours.get(symbol).copied().filter(|h| *h > 0.0).unwrap_or(8.0);
            Some((symbol.to_owned(), rate * 100.0 * 8.0 / hours))
        })
        .collect()
}

/// The days a market's levels come from: closed ones as (high, low), oldest first, last week's
/// high and low, and the last price.
struct Days {
    closed: Vec<(f64, f64)>,
    last_week: Option<(f64, f64)>,
    price: f64,
}

fn high_low(bars: impl Iterator<Item = (f64, f64)>) -> Option<(f64, f64)> {
    bars.reduce(|a, b| (a.0.max(b.0), a.1.min(b.1)))
}

impl Days {
    /// UTC days, as the exchanges count them.
    fn utc(days: &[Kline], now: u64) -> Option<Self> {
        let mut days: Vec<&Kline> = days.iter().collect();
        days.sort_by_key(|k| k.time);
        let today = now / DAY_MS;
        // 1970-01-01 was a Thursday: weeks from Monday
        let week = |day: u64| (day + 3) / 7;
        let day_of = |k: &Kline| k.time.as_u64() / DAY_MS;
        let range = |k: &Kline| (k.high.to_f64(), k.low.to_f64());
        let closed = || days.iter().filter(|k| day_of(k) < today);
        Some(Self {
            price: days.last()?.close.to_f64(),
            last_week: high_low(
                closed()
                    .filter(|k| week(day_of(k)) + 1 == week(today))
                    .map(|k| range(k)),
            ),
            closed: closed().map(|k| range(k)).collect(),
        })
    }

    /// The days chosen in Settings > Gold CFD days, as the Daily Zones on the chart count them.
    fn broker(hours: &[Kline], now: u64) -> Option<Self> {
        let (days, weeks) = crate::htf_feed::broker_calendar(hours, now);
        let range = |b: &data::htf::HtfBar| (b.high, b.low);
        let (today, closed) = days.split_last()?;
        Some(Self {
            price: today.close,
            closed: closed.iter().map(range).collect(),
            last_week: weeks.len().checked_sub(2).map(|i| range(&weeks[i])),
        })
    }
}

/// The nearest of the previous day's and week's high and low, when price is within 0.1 average
/// daily range of it.
fn near_level(days: &Days) -> Option<String> {
    let recent = &days.closed[days.closed.len().checked_sub(14)?..];
    let range = recent.iter().map(|(high, low)| high - low).sum::<f64>() / 14.0;
    let last = days.closed.last()?;
    let mut levels = vec![
        ("previous day's high", last.0),
        ("previous day's low", last.1),
    ];
    if let Some((high, low)) = days.last_week {
        levels.extend([
            ("previous week's high", high),
            ("previous week's low", low),
        ]);
    }
    levels
        .into_iter()
        .map(|(name, level)| (name, (days.price - level).abs()))
        .filter(|(_, distance)| *distance <= 0.1 * range)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(name, _)| name.to_owned())
}

/// The screener's numbers from closed bars, oldest first.
pub fn analyze(bars: &[Kline]) -> Option<Metrics> {
    if bars.len() < 55 {
        return None;
    }
    let close: Vec<f64> = bars.iter().map(|k| k.close.to_f64()).collect();
    let high: Vec<f64> = bars.iter().map(|k| k.high.to_f64()).collect();
    let low: Vec<f64> = bars.iter().map(|k| k.low.to_f64()).collect();
    let volume: Vec<f64> = bars.iter().map(|k| k.volume.total().to_f64()).collect();
    let n = close.len();
    let last = close[n - 1];
    if !(last > 0.0) {
        return None;
    }
    let ema = |len: usize| {
        let k = 2.0 / (len as f64 + 1.0);
        close.iter().skip(1).fold(close[0], |e, c| e + k * (c - e))
    };
    let (e20, e50) = (ema(20), ema(50));
    let trend = if last > e20 && e20 > e50 {
        1
    } else if last < e20 && e20 < e50 {
        -1
    } else {
        0
    };
    // Wilder RSI 14
    let (mut up, mut down) = (0.0, 0.0);
    for (i, pair) in close.windows(2).enumerate() {
        let d = pair[1] - pair[0];
        if i < 14 {
            up += d.max(0.0) / 14.0;
            down += (-d).max(0.0) / 14.0;
        } else {
            up = (up * 13.0 + d.max(0.0)) / 14.0;
            down = (down * 13.0 + (-d).max(0.0)) / 14.0;
        }
    }
    let rsi = if up + down == 0.0 {
        50.0
    } else {
        100.0 * up / (up + down)
    };
    let avg_vol = volume[n - 21..n - 1].iter().sum::<f64>() / 20.0;
    let volume_ratio = if avg_vol > 0.0 {
        volume[n - 1] / avg_vol
    } else {
        0.0
    };
    let atr = (n - 14..n)
        .map(|i| {
            (high[i] - low[i])
                .max((high[i] - close[i - 1]).abs())
                .max((low[i] - close[i - 1]).abs())
        })
        .sum::<f64>()
        / 14.0;
    // market buys less sells over the last 20 bars, where the exchange tells them apart
    let split: Option<Vec<(f64, f64)>> = bars[n - 20..]
        .iter()
        .map(|k| k.volume.buy_sell().map(|(b, s)| (b.to_f64(), s.to_f64())))
        .collect();
    let cvd_against = split.map_or(0, |split| {
        let (buys, sells) = split
            .iter()
            .fold((0.0, 0.0), |(b, s), (x, y)| (b + x, s + y));
        let moved = last - close[n - 21];
        let delta = buys - sells;
        // (a couple of % either way is noise)
        if moved.abs() < atr || delta.abs() < 0.02 * (buys + sells) || moved * delta >= 0.0 {
            0
        } else if delta > 0.0 {
            1
        } else {
            -1
        }
    });
    let prev_high = high[n - 21..n - 1].iter().copied().fold(f64::MIN, f64::max);
    let prev_low = low[n - 21..n - 1].iter().copied().fold(f64::MAX, f64::min);
    Some(Metrics {
        price: last,
        change: (last / close[n - 2] - 1.0) * 100.0,
        rsi,
        volume_ratio,
        atr_pct: atr / last * 100.0,
        trend,
        break_high: last > prev_high,
        break_low: last < prev_low,
        near: None,
        cvd_against,
        funding: None,
    })
}

/// Why a market is interesting, in a few words.
fn reasons(m: &Metrics) -> String {
    let mut out = Vec::new();
    match m.trend {
        1 => out.push("uptrend"),
        -1 => out.push("downtrend"),
        _ => {}
    }
    if m.rsi <= 30.0 {
        out.push("oversold");
    } else if m.rsi >= 70.0 {
        out.push("overbought");
    }
    if m.volume_ratio >= 2.0 {
        out.push("volume spike");
    }
    if m.break_high {
        out.push("new 20-bar high");
    }
    if m.break_low {
        out.push("new 20-bar low");
    }
    match m.cvd_against {
        1 => out.push("fell while buyers were more"),
        -1 => out.push("rose while sellers were more"),
        _ => {}
    }
    let mut out: Vec<String> = out.into_iter().map(str::to_owned).collect();
    if let Some(level) = &m.near {
        out.push(format!("near {level}"));
    }
    if let Some(funding) = m.funding.filter(|f| f.abs() >= HIGH_FUNDING) {
        out.push(format!("funding {funding:+.3}%"));
    }
    out.join(", ")
}

const TFS: [(Timeframe, &str); 4] = [
    (Timeframe::M15, "15m"),
    (Timeframe::H1, "1h"),
    (Timeframe::H4, "4h"),
    (Timeframe::D1, "1D"),
];

pub fn view(state: &State) -> Element<'_, Message> {
    let chip = |label: &'static str, active: bool, message: Message| {
        button(text(label).size(12.5))
            .padding([5, 12])
            .style(move |theme, status| style::button::top_bar(theme, status, active))
            .on_press(message)
    };

    let header = row![
        text("Screener").size(16).font(style::UI_SEMIBOLD),
        space::horizontal(),
        button(icon_text(Icon::Close, 12))
            .padding([6, 8])
            .style(|theme, status| style::button::transparent(theme, status, false))
            .on_press(Message::Close),
    ]
    .align_y(Alignment::Center);

    let mut scope = row![
        text("Markets")
            .size(12)
            .style(style::text_color::muted)
            .width(70),
        chip(
            "My watchlist",
            state.universe == Universe::Watchlist,
            Message::Universe(Universe::Watchlist)
        ),
        chip(
            "60 busiest",
            state.universe == Universe::Busiest,
            Message::Universe(Universe::Busiest)
        ),
        space::horizontal().width(18),
        text("Bars").size(12).style(style::text_color::muted),
    ]
    .spacing(6)
    .align_y(Alignment::Center);
    for (tf, label) in TFS {
        scope = scope.push(chip(label, state.timeframe == tf, Message::Timeframe(tf)));
    }
    scope = scope.push(space::horizontal());
    scope = scope.push(
        button(
            text(if state.scanning {
                "Scanning..."
            } else {
                "Scan"
            })
            .size(13),
        )
        .padding([6, 18])
        .style(iced::widget::button::primary)
        .on_press_maybe((!state.scanning).then_some(Message::Scan)),
    );

    let mut presets = row![].spacing(6).align_y(Alignment::Center);
    presets = presets.push(
        button(text(if state.rows.is_empty() {
            "All".to_string()
        } else {
            format!("All {}", state.rows.len())
        })
        .size(12))
        .padding([5, 10])
        .style({
            let active = state.presets.is_empty();
            move |theme, status| style::button::top_bar(theme, status, active)
        })
        .on_press(Message::ShowAll),
    );
    for preset in Preset::ALL {
        let active = state.presets.contains(&preset);
        // how many are left with this condition beside the ones already picked
        let count = state
            .rows
            .iter()
            .filter(|r| preset.matches(&r.metrics) && state.matches(&r.metrics))
            .count();
        let label = if state.rows.is_empty() {
            preset.label().to_string()
        } else {
            format!("{} {count}", preset.label())
        };
        presets = presets.push(
            button(text(label).size(12))
                .padding([5, 10])
                .style(move |theme, status| style::button::top_bar(theme, status, active))
                .on_press(Message::Preset(preset)),
        );
    }
    let presets = row![
        container(text("Show").size(12).style(style::text_color::muted))
            .padding([5, 0])
            .width(70),
        presets.wrap().vertical_spacing(4),
    ]
    .spacing(6);

    let explain = text(match state.presets.as_slice() {
        [] => "Every scanned market. Pick conditions; with several, a market must meet them all."
            .to_string(),
        picked => picked
            .iter()
            .map(|p| p.explain())
            .collect::<Vec<_>>()
            .join("  +  "),
    })
    .size(12)
    .style(style::text_color::muted);
    let own = row![
        text("By itself")
            .size(12)
            .style(style::text_color::muted)
            .width(70),
        checkbox(state.auto)
            .label("Scan after every closed bar")
            .text_size(12.5)
            .size(15)
            .on_toggle(Message::Auto),
        checkbox(state.alerts)
            .label("Alert when a market newly matches")
            .text_size(12.5)
            .size(15)
            .on_toggle_maybe(
                (state.auto && !state.presets.is_empty()).then_some(Message::Alerts)
            ),
        space::horizontal(),
        text(match state.scanned {
            _ if state.scanning => String::new(),
            Some((at, _, tf)) => {
                let minutes = UnixMs::now().as_u64().saturating_sub(at) / 60_000;
                let ago = match minutes {
                    0 => "just now".to_string(),
                    1..=119 => format!("{minutes} min ago"),
                    _ => format!("{} h ago", minutes / 60),
                };
                format!(
                    "{} bars, scanned {ago}{}",
                    tf_label(tf),
                    if state.current() { "" } else { " (other settings)" }
                )
            }
            None => String::new(),
        })
        .size(12)
        .style(style::text_color::muted),
    ]
    .spacing(12)
    .align_y(Alignment::Center);

    let head = |label: &'static str, by: SortBy, width: f32| {
        let active = state.sort == by;
        button(text(label).size(11.5).font(style::UI_SEMIBOLD))
            .padding([3, 4])
            .width(width)
            .style(move |theme, status| style::button::transparent(theme, status, active))
            .on_press(Message::Sort(by))
    };
    let table_head = row![
        head("Symbol", SortBy::Symbol, 150.0),
        text("Price").size(11.5).width(100),
        head("Bar %", SortBy::Change, 70.0),
        head("RSI", SortBy::Rsi, 50.0),
        head("Vol x", SortBy::Volume, 60.0),
        head("Range %", SortBy::Atr, 70.0),
        text("Why").size(11.5).width(Length::Fill),
    ]
    .spacing(6)
    .align_y(Alignment::Center);

    let mut rows: Vec<&Row> = state
        .rows
        .iter()
        .filter(|r| state.matches(&r.metrics))
        .collect();
    match state.sort {
        SortBy::Symbol => rows.sort_by(|a, b| a.symbol.cmp(&b.symbol)),
        SortBy::Change => rows.sort_by(|a, b| b.metrics.change.total_cmp(&a.metrics.change)),
        SortBy::Rsi => rows.sort_by(|a, b| b.metrics.rsi.total_cmp(&a.metrics.rsi)),
        SortBy::Volume => {
            rows.sort_by(|a, b| b.metrics.volume_ratio.total_cmp(&a.metrics.volume_ratio))
        }
        SortBy::Atr => rows.sort_by(|a, b| b.metrics.atr_pct.total_cmp(&a.metrics.atr_pct)),
    }

    let mut list = column![].spacing(1);
    if state.rows.is_empty() {
        list = list.push(
            container(
                text(if state.scanning {
                    "Fetching bars..."
                } else {
                    "Pick the markets and bar size, then press Scan. Click a row to open its chart."
                })
                .style(style::text_color::muted),
            )
            .padding(20),
        );
    } else if rows.is_empty() {
        list = list.push(
            container(text("No market meets all of these conditions now.").style(style::text_color::muted))
                .padding(20),
        );
    }
    for r in rows {
        let m = &r.metrics;
        let signed = |v: f64| {
            move |theme: &Theme| {
                let p = theme.extended_palette();
                iced::widget::text::Style {
                    color: Some(if v < 0.0 {
                        p.danger.base.color
                    } else {
                        p.success.base.color
                    }),
                }
            }
        };
        let rsi_color = |rsi: f64| {
            move |theme: &Theme| {
                let p = theme.extended_palette();
                iced::widget::text::Style {
                    color: if rsi >= 70.0 {
                        Some(p.danger.base.color)
                    } else if rsi <= 30.0 {
                        Some(p.success.base.color)
                    } else {
                        None
                    },
                }
            }
        };
        list = list.push(
            button(
                row![
                    text(r.symbol.clone())
                        .size(13)
                        .font(style::UI_SEMIBOLD)
                        .width(150),
                    text(format_price(m.price))
                        .size(12.5)
                        .font(style::MONO)
                        .width(100),
                    text(format!("{:+.2}", m.change))
                        .size(12.5)
                        .font(style::MONO)
                        .style(signed(m.change))
                        .width(70),
                    text(format!("{:.0}", m.rsi))
                        .size(12.5)
                        .font(style::MONO)
                        .style(rsi_color(m.rsi))
                        .width(50),
                    text(format!("{:.1}", m.volume_ratio))
                        .size(12.5)
                        .font(style::MONO)
                        .width(60),
                    text(format!("{:.2}", m.atr_pct))
                        .size(12.5)
                        .font(style::MONO)
                        .width(70),
                    text(reasons(m))
                        .size(12)
                        .style(style::text_color::muted)
                        .width(Length::Fill),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .width(Length::Fill)
            .padding([6, 4])
            .style(|theme, status| style::button::top_bar(theme, status, false))
            .on_press(Message::Select(r.ticker)),
        );
    }

    let footer = text(if state.rows.is_empty() && !state.scanning {
        String::from(
            "Bar % = last closed bar's change. Vol x = its volume against the 20 bars before. Range % = average bar range (ATR 14) against price.",
        )
    } else {
        format!(
            "{} of {} markets scanned{}. Bar % = last closed bar's change. Vol x = its volume against the 20 bars before. Range % = ATR 14 against price.",
            state.rows.len(),
            state.asked,
            if state.failed > 0 {
                format!(", {} without enough bars", state.failed)
            } else {
                String::new()
            }
        )
    })
    .size(11)
    .style(style::text_color::muted);

    let body = column![
        header,
        scope,
        own,
        presets,
        explain,
        table_head,
        scrollable::Scrollable::with_direction(
            list,
            scrollable::Direction::Vertical(
                scrollable::Scrollbar::new().width(6).scroller_width(4)
            ),
        )
        .style(style::scroll_bar)
        .height(Length::Fill),
        footer,
    ]
    .spacing(10);

    let dialog = container(body)
        .width(900)
        .height(660)
        .padding(16)
        .style(style::context_menu);

    mouse_area(
        center(opaque(dialog)).style(|_theme: &Theme| container::Style {
            background: Some(iced::Color::BLACK.scale_alpha(0.45).into()),
            ..Default::default()
        }),
    )
    .on_press(Message::Close)
    .into()
}

fn format_price(price: f64) -> String {
    if price >= 1000.0 {
        format!("{price:.2}")
    } else if price >= 1.0 {
        format!("{price:.4}")
    } else {
        format!("{price:.6}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use exchange::unit::{Price, qty::Qty};
    use exchange::{Kline, Volume};

    fn bars(closes: &[f64]) -> Vec<Kline> {
        closes
            .iter()
            .enumerate()
            .map(|(i, &c)| Kline {
                time: UnixMs::new(i as u64 * 60_000),
                open: Price::from_f64(c),
                high: Price::from_f64(c + 1.0),
                low: Price::from_f64(c - 1.0),
                close: Price::from_f64(c),
                volume: Volume::TotalOnly(Qty::from_f64(if i + 1 == closes.len() {
                    300.0
                } else {
                    100.0
                })),
            })
            .collect()
    }

    #[test]
    fn rising_market_is_an_uptrend_at_a_new_high_with_a_volume_spike() {
        let closes: Vec<f64> = (0..80).map(|i| 100.0 + 2.0 * i as f64).collect();
        let m = analyze(&bars(&closes)).expect("enough bars");
        assert_eq!(m.trend, 1);
        assert!(m.rsi > 90.0);
        assert!(m.break_high && !m.break_low);
        assert!((m.volume_ratio - 3.0).abs() < 1e-9);
        assert!(Preset::StrongUp.matches(&m) && !Preset::Oversold.matches(&m));
    }

    #[test]
    fn near_a_level_only_within_a_tenth_of_the_daily_range() {
        // Wednesday 1970-01-28 is day 27; its week began on day 25
        let day = |i: u64, high: f64, low: f64, close: f64| Kline {
            time: UnixMs::new(i * DAY_MS),
            open: Price::from_f64(close),
            high: Price::from_f64(high),
            low: Price::from_f64(low),
            close: Price::from_f64(close),
            volume: Volume::TotalOnly(Qty::from_f64(1.0)),
        };
        let mut days: Vec<Kline> = (5..27).map(|i| day(i, 105.0, 95.0, 100.0)).collect();
        days[15] = day(20, 109.0, 95.0, 100.0);
        let now = 27 * DAY_MS + 5;
        let at = |price: f64| {
            let mut days = days.clone();
            days.push(day(27, price, price, price));
            near_level(&Days::utc(&days, now)?)
        };
        assert_eq!(at(104.5).as_deref(), Some("previous day's high"));
        assert_eq!(at(94.2).as_deref(), Some("previous day's low"));
        assert_eq!(at(108.5).as_deref(), Some("previous week's high"));
        assert_eq!(at(100.0), None);
        assert!(near_level(&Days::utc(&days[..5], now).unwrap()).is_none());
    }

    #[test]
    fn a_cfds_days_end_when_the_brokers_do() {
        // the default days roll over at 17:00 New York: 22:00 UTC in winter
        let start = 1_797_206_400_000 / DAY_MS * DAY_MS - 30 * DAY_MS;
        let now = start + 30 * DAY_MS + 12 * 3_600_000;
        let spike = start + 26 * DAY_MS + 23 * 3_600_000;
        let hours: Vec<Kline> = (start..=now)
            .step_by(3_600_000)
            .filter(|t| !exchange::adapter::convert::cfd_closed(*t))
            .map(|t| {
                let high = if t == spike { 120.0 } else { 105.0 };
                Kline {
                    time: UnixMs::new(t),
                    open: Price::from_f64(100.0),
                    high: Price::from_f64(high),
                    low: Price::from_f64(95.0),
                    close: Price::from_f64(100.0),
                    volume: Volume::TotalOnly(Qty::from_f64(1.0)),
                }
            })
            .collect();
        let (days, _) = crate::htf_feed::broker_calendar(&hours, now);
        let day = days
            .iter()
            .find(|d| d.high == 120.0)
            .expect("the spike's day");
        assert_eq!(day.time as u64 % DAY_MS / 3_600_000, 23, "opens the evening before");
        let broker = Days::broker(&hours, now).unwrap();
        assert_eq!(broker.closed.last().unwrap().0, 120.0);
    }

    #[test]
    fn cvd_counts_only_when_it_goes_against_a_real_move() {
        let with = |buy: f64, sell: f64, step: f64| {
            let closes: Vec<f64> = (0..80).map(|i| 100.0 + step * i as f64).collect();
            let mut bars = bars(&closes);
            for bar in &mut bars {
                bar.volume = Volume::BuySell(Qty::from_f64(buy), Qty::from_f64(sell));
            }
            analyze(&bars).expect("enough bars").cvd_against
        };
        assert_eq!(with(40.0, 60.0, 1.0), -1);
        assert_eq!(with(60.0, 40.0, -1.0), 1);
        assert_eq!(with(60.0, 40.0, 1.0), 0);
        assert_eq!(with(40.0, 60.0, 0.01), 0, "price hardly moved");
        assert_eq!(with(49.8, 50.2, 1.0), 0, "both sides even");
        let plain: Vec<f64> = (0..80).map(f64::from).map(|i| 100.0 + i).collect();
        assert_eq!(analyze(&bars(&plain)).unwrap().cvd_against, 0, "no split known");
    }

    #[test]
    fn funding_is_told_per_8_hours() {
        let rates = serde_json::json!([
            {"symbol": "AUSDT", "lastFundingRate": "0.0001"},
            {"symbol": "BUSDT", "lastFundingRate": "-0.0002"},
        ]);
        let intervals = serde_json::json!([{"symbol": "BUSDT", "fundingIntervalHours": 4}]);
        let rates = parse_funding(&rates, &intervals);
        assert!((rates["AUSDT"] - 0.01).abs() < 1e-9);
        assert!((rates["BUSDT"] + 0.04).abs() < 1e-9);
        let mut m = analyze(&bars(&[1.0; 60])).unwrap();
        m.funding = Some(rates["BUSDT"]);
        assert!(Preset::HighFunding.matches(&m));
        assert!(reasons(&m).ends_with("funding -0.040%"));
    }

    #[test]
    fn too_few_bars_give_nothing() {
        assert!(analyze(&bars(&[1.0; 20])).is_none());
    }

    fn found(symbol: &str, trend: i8, rsi: f64) -> Row {
        let mut metrics = analyze(&bars(&[1.0; 60])).expect("enough bars");
        (metrics.trend, metrics.rsi) = (trend, rsi);
        Row {
            ticker: Ticker::new(symbol, exchange::adapter::Exchange::BinanceLinear),
            symbol: symbol.to_owned(),
            metrics,
        }
    }

    #[test]
    fn conditions_add_up_and_opposites_replace_each_other() {
        let mut state = State::default();
        assert!(state.matches(&found("A", 0, 50.0).metrics));
        state.toggle(Preset::StrongUp);
        state.toggle(Preset::Overbought);
        assert!(state.matches(&found("A", 1, 75.0).metrics));
        assert!(!state.matches(&found("A", 1, 60.0).metrics));
        state.toggle(Preset::StrongDown);
        assert_eq!(state.presets, [Preset::Overbought, Preset::StrongDown]);
        state.toggle(Preset::Overbought);
        assert_eq!(state.presets, [Preset::StrongDown]);
    }

    #[test]
    fn alerts_only_on_markets_that_newly_match() {
        let mut state = State {
            auto: true,
            alerts: true,
            presets: vec![Preset::StrongUp],
            ..State::default()
        };
        let mut run = |rows: Vec<Row>| {
            state.running = Some((0, state.universe, state.timeframe));
            state.by_itself = true;
            state.finish(rows, 0)
        };
        assert_eq!(run(vec![found("A", 1, 50.0)]), None, "nothing to compare with");
        let text = run(vec![found("A", 1, 50.0), found("B", 1, 50.0)]).expect("B is new");
        assert_eq!(text, "Screener 1h: B now Uptrend");
        assert_eq!(run(vec![found("A", 1, 50.0), found("B", 1, 50.0)]), None);
    }

    #[test]
    fn scans_once_for_each_closed_bar() {
        const HOUR: u64 = 3_600_000;
        let mut state = State {
            auto: true,
            ..State::default()
        };
        assert!(state.due(100 * HOUR));
        state.scanned = Some((100 * HOUR + 20_000, state.universe, state.timeframe));
        assert!(!state.due(100 * HOUR + 3_000_000));
        assert!(!state.due(101 * HOUR + 5_000), "the bar has only just closed");
        assert!(state.due(101 * HOUR + 11_000));
        state.timeframe = Timeframe::M15;
        assert!(state.due(100 * HOUR + 80_000), "other bars than the last scan's");
    }
}
