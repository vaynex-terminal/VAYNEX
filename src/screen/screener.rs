//! Screener: scans the watchlist (or the busiest markets) on one time frame and lists the
//! markets that match a plain-language preset, with the reason each one matched.

use crate::style::{self, Icon, icon_text};
use exchange::adapter::AdapterHandles;
use exchange::{Kline, Ticker, TickerInfo, Timeframe, UnixMs};
use iced::widget::{
    button, center, column, container, mouse_area, opaque, row, scrollable, space, text,
};
use iced::{Alignment, Element, Length, Task, Theme};

/// Bars fetched per market: enough for EMA 50, RSI 14 and the 20-bar high / low.
const BARS: u64 = 120;
/// Markets scanned at most (each is one exchange request).
pub const MAX_MARKETS: usize = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Universe {
    Watchlist,
    Busiest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preset {
    All,
    StrongUp,
    StrongDown,
    Oversold,
    Overbought,
    VolumeSpike,
    BreakHigh,
    BreakLow,
}

impl Preset {
    const ALL: [Preset; 8] = [
        Preset::All,
        Preset::StrongUp,
        Preset::StrongDown,
        Preset::Oversold,
        Preset::Overbought,
        Preset::VolumeSpike,
        Preset::BreakHigh,
        Preset::BreakLow,
    ];

    fn label(self) -> &'static str {
        match self {
            Preset::All => "All",
            Preset::StrongUp => "Uptrend",
            Preset::StrongDown => "Downtrend",
            Preset::Oversold => "Oversold",
            Preset::Overbought => "Overbought",
            Preset::VolumeSpike => "Volume spike",
            Preset::BreakHigh => "New 20-bar high",
            Preset::BreakLow => "New 20-bar low",
        }
    }

    fn explain(self) -> &'static str {
        match self {
            Preset::All => "Every scanned market.",
            Preset::StrongUp => "Price above EMA 20, EMA 20 above EMA 50.",
            Preset::StrongDown => "Price below EMA 20, EMA 20 below EMA 50.",
            Preset::Oversold => "RSI 14 at 30 or lower (fell hard; not a buy signal by itself).",
            Preset::Overbought => {
                "RSI 14 at 70 or higher (rose hard; not a sell signal by itself)."
            }
            Preset::VolumeSpike => "Last closed bar's volume at least 2x its 20-bar average.",
            Preset::BreakHigh => "Last closed bar closed above the previous 20 bars' high.",
            Preset::BreakLow => "Last closed bar closed below the previous 20 bars' low.",
        }
    }

    fn matches(self, m: &Metrics) -> bool {
        match self {
            Preset::All => true,
            Preset::StrongUp => m.trend > 0,
            Preset::StrongDown => m.trend < 0,
            Preset::Oversold => m.rsi <= 30.0,
            Preset::Overbought => m.rsi >= 70.0,
            Preset::VolumeSpike => m.volume_ratio >= 2.0,
            Preset::BreakHigh => m.break_high,
            Preset::BreakLow => m.break_low,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortBy {
    Symbol,
    Change,
    Rsi,
    Volume,
    Atr,
}

#[derive(Debug, Clone)]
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
}

#[derive(Debug, Clone)]
pub struct Row {
    pub ticker: Ticker,
    pub symbol: String,
    pub metrics: Metrics,
}

#[derive(Debug, Clone)]
pub enum Message {
    Universe(Universe),
    Timeframe(Timeframe),
    Preset(Preset),
    Sort(SortBy),
    Scan,
    Scanned(Vec<Row>, usize),
    Select(Ticker),
    Close,
}

pub struct State {
    pub universe: Universe,
    pub timeframe: Timeframe,
    pub preset: Preset,
    pub sort: SortBy,
    pub rows: Vec<Row>,
    pub scanning: bool,
    /// Markets asked / answered in the last scan.
    pub asked: usize,
    pub failed: usize,
}

impl State {
    pub fn new() -> Self {
        Self {
            universe: Universe::Watchlist,
            timeframe: Timeframe::H1,
            preset: Preset::All,
            sort: SortBy::Change,
            rows: Vec::new(),
            scanning: false,
            asked: 0,
            failed: 0,
        }
    }

    /// Start a scan of these markets (the caller picks them from the watchlist).
    pub fn scan(
        &mut self,
        handles: AdapterHandles,
        markets: Vec<(TickerInfo, String)>,
    ) -> Task<Message> {
        self.scanning = true;
        self.asked = markets.len();
        let timeframe = self.timeframe;
        Task::perform(scan(handles, markets, timeframe), |(rows, failed)| {
            Message::Scanned(rows, failed)
        })
    }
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
                Some(Row {
                    ticker: info.ticker,
                    symbol,
                    metrics: analyze(&closed)?,
                })
            }
        })
        .buffer_unordered(4)
        .collect()
        .await;
    let failed = results.iter().filter(|r| r.is_none()).count();
    (results.into_iter().flatten().collect(), failed)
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

    let mut presets = row![
        text("Show")
            .size(12)
            .style(style::text_color::muted)
            .width(70)
    ]
    .spacing(6)
    .align_y(Alignment::Center);
    for preset in Preset::ALL {
        let count = state
            .rows
            .iter()
            .filter(|r| preset.matches(&r.metrics))
            .count();
        let label = if state.rows.is_empty() {
            preset.label().to_string()
        } else {
            format!("{} {count}", preset.label())
        };
        let active = state.preset == preset;
        presets = presets.push(
            button(text(label).size(12))
                .padding([5, 10])
                .style(move |theme, status| style::button::top_bar(theme, status, active))
                .on_press(Message::Preset(preset)),
        );
    }

    let explain = text(state.preset.explain())
        .size(12)
        .style(style::text_color::muted);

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
        .filter(|r| state.preset.matches(&r.metrics))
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
            container(text("No market matches this preset now.").style(style::text_color::muted))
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
    fn too_few_bars_give_nothing() {
        assert!(analyze(&bars(&[1.0; 20])).is_none());
    }
}
