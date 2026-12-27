//! VAYNEX top bar: logo, symbol, timeframes, chart type, indicators, layout and settings.
//! It drives whichever pane the user is working in (see `Dashboard::target_pane`), so a
//! TradingView user finds every everyday control in the same place as there.

use crate::style::{self, Icon, icon_text};
use data::chart::{Basis, kline::PriceChartType};
use exchange::{TickerInfo, Timeframe};
use iced::widget::canvas::{self, Frame, Geometry, Path, gradient};
use iced::widget::{button, canvas as canvas_widget, container, row, space, text, tooltip};
use iced::{Alignment, Color, Element, Length, Point, Rectangle, Renderer, Theme, mouse};

pub const HEIGHT: f32 = 44.0;

/// The narrow top bar's horizontal scroller.
pub fn scroll_id() -> iced::widget::Id {
    iced::widget::Id::new("vaynex-top-bar")
}

/// Timeframes shown as one-click buttons; every other basis stays in the pane's own picker.
pub const QUICK_TIMEFRAMES: [Timeframe; 9] = [
    Timeframe::M1,
    Timeframe::M5,
    Timeframe::M15,
    Timeframe::M30,
    Timeframe::H1,
    Timeframe::H4,
    Timeframe::D1,
    Timeframe::W1,
    Timeframe::MN1,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChartKind {
    Candles,
    Footprint,
    /// Order-book heatmap with trade bubbles (Bookmap-style).
    Heatmap,
}

/// A time frame in the narrow top bar's drop-down.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TfChoice(Timeframe);

impl std::fmt::Display for TfChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(short_tf(self.0))
    }
}

const TF_CHOICES: [TfChoice; 9] = [
    TfChoice(Timeframe::M1),
    TfChoice(Timeframe::M5),
    TfChoice(Timeframe::M15),
    TfChoice(Timeframe::M30),
    TfChoice(Timeframe::H1),
    TfChoice(Timeframe::H4),
    TfChoice(Timeframe::D1),
    TfChoice(Timeframe::W1),
    TfChoice(Timeframe::MN1),
];

impl std::fmt::Display for ChartKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

impl ChartKind {
    const ALL: [ChartKind; 3] = [ChartKind::Candles, ChartKind::Footprint, ChartKind::Heatmap];

    fn label(self) -> &'static str {
        match self {
            ChartKind::Candles => "Candles",
            ChartKind::Footprint => "Footprint",
            ChartKind::Heatmap => "Bookmap",
        }
    }
}

#[derive(Debug, Clone)]
pub enum Message {
    Timeframe(Timeframe),
    Chart(ChartKind),
    PriceChartType(PriceChartType),
    Indicators,
    /// Chart templates: save / apply the indicators and settings (the pane settings page).
    Templates,
    OiZones,
    /// Open / close the OI Zones settings panel.
    OiSettings,
    /// Show / hide the Data Window on every chart.
    DataWindow,
    Alert,
    /// Bar Replay / backtest on the chart (from the bar in the middle of the screen).
    Replay,
    /// A newer VAYNEX is out: the update window.
    Update,
    /// The focused chart's Pine Editor / settings (the right sidebar's buttons).
    PineEditor,
    ChartSettings,
    /// Footprint mode of the chart: Clean / Pro / Institutional / Custom.
    FootprintMode(data::chart::kline::FootprintMode),
    SymbolSearch,
    /// Scan many markets for a plain-language setup.
    Screener,
    Layouts,
    Settings,
    /// Switch between VAYNEX (dark) and VAYNEX Light.
    ToggleTheme,
    /// Mouse wheel over a narrow top bar: scroll it sideways by this many pixels.
    ScrollBar(f32),
}

/// What the top bar shows about the pane it acts on.
#[derive(Debug, Clone, Copy, Default)]
pub struct Target {
    pub ticker: Option<TickerInfo>,
    pub basis: Option<Basis>,
    pub chart: Option<ChartKind>,
    pub price_chart_type: Option<PriceChartType>,
    pub indicators_open: bool,
    /// `Some(on)` when the target is a chart that can show OI zones.
    pub oi_zones: Option<bool>,
    /// The footprint's mode while the target chart shows its footprint.
    pub footprint_mode: Option<data::chart::kline::FootprintMode>,
    /// A newer VAYNEX is out (the Update button).
    pub update: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct MenuState {
    pub layouts_open: bool,
    pub templates_open: bool,
    pub settings_open: bool,
    pub light: bool,
}

/// The bar fits its window: below 1500 px the long labels shorten (icons, "OI"), below 1200 px
/// the time frames and chart types become drop-downs, so nothing is cut off on a laptop or a
/// half-screen window.
pub fn view<'a>(target: Target, menus: MenuState) -> Element<'a, Message> {
    container(iced::widget::responsive(move |size| {
        view_at(target, menus, size.width)
    }))
    .height(HEIGHT)
    .width(Length::Fill)
    .into()
}

#[allow(clippy::too_many_lines)]
fn view_at<'a>(target: Target, menus: MenuState, width: f32) -> Element<'a, Message> {
    let compact = width < 1500.0;
    let tight = width < 1200.0;
    let mut logo = row![canvas_widget(LogoMark).width(24).height(24)]
        .spacing(9)
        .align_y(Alignment::Center);
    // a narrow window keeps the mark only, so the right-hand buttons still fit
    if width >= 1000.0 {
        logo = logo.push(text("VAYNEX").font(style::UI_BOLD).size(14));
    }

    let symbol = {
        let (name, venue) = match target.ticker {
            Some(info) => {
                let described = crate::screen::symbols::describe(&info.ticker);
                let contract = match described.contract {
                    "Spot" => "Spot",
                    // Broker quote feed: say so next to the symbol, the flow is a tick-rule estimate.
                    // the converted CFD carries Binance's real trades
                    "CFD" if described.venue == "VAYNEX Convert" => "CFD · Binance flow",
                    // the broker's own bars, no order flow drawn from them
                    "CFD" => "CFD · est. flow",
                    _ => "Perp",
                };
                (
                    described.symbol,
                    format!("{} · {contract}", described.venue),
                )
            }
            None => ("Select symbol".to_string(), String::new()),
        };
        let mut content = row![
            icon_text(Icon::Search, 12).style(style::text_color::muted),
            text(name).font(style::UI_SEMIBOLD).size(13),
        ]
        .spacing(8)
        .align_y(Alignment::Center);
        if !venue.is_empty() && !compact {
            content = content.push(
                container(text(venue).size(10.5).style(style::text_color::muted))
                    .padding([1, 6])
                    .style(style::venue_badge),
            );
        }
        button(content)
            .padding([5, 10])
            .style(|theme, status| style::button::transparent(theme, status, false))
            .on_press(Message::SymbolSearch)
    };

    let selected_tf = match target.basis {
        Some(Basis::Time(tf)) => Some(tf),
        _ => None,
    };
    let has_chart = target.chart.is_some();
    let timeframes: Element<'a, Message> = if tight {
        iced::widget::pick_list(&TF_CHOICES[..], selected_tf.map(TfChoice), |c: TfChoice| {
            Message::Timeframe(c.0)
        })
        .placeholder("TF")
        .text_size(12.5)
        .padding([4, 8])
        .into()
    } else {
        QUICK_TIMEFRAMES
            .iter()
            .fold(row![].spacing(2), |r, tf| {
                let active = selected_tf == Some(*tf);
                r.push(
                    button(text(short_tf(*tf)).size(12.5).font(if active {
                        style::UI_SEMIBOLD
                    } else {
                        style::UI
                    }))
                    .padding([5, 6])
                    .style(move |theme, status| style::button::top_bar(theme, status, active))
                    .on_press_maybe(has_chart.then_some(Message::Timeframe(*tf))),
                )
            })
            .into()
    };

    let type_picker = || {
        target.price_chart_type.map(|selected| {
            iced::widget::pick_list(
                PriceChartType::candle_types(),
                Some(selected).filter(|kind| !kind.is_event()),
                Message::PriceChartType,
            )
            .placeholder("Candles")
            .width(if tight { 100 } else { 124 })
            .text_size(12)
            .padding([4, 6])
        })
    };
    let chart_kinds: Element<'a, Message> = if tight {
        let mut controls = row![
            iced::widget::pick_list(&ChartKind::ALL[..], target.chart, Message::Chart)
                .placeholder("Chart")
                .text_size(12.5)
                .padding([4, 8])
        ]
        .spacing(4);
        if let Some(picker) = type_picker() {
            controls = controls.push(picker);
        }
        controls.into()
    } else {
        ChartKind::ALL
            .iter()
            .fold(row![].spacing(2), |r, kind| {
                let active = target.chart == Some(*kind);
                if *kind == ChartKind::Candles
                    && let Some(picker) = type_picker()
                {
                    return r.push(picker);
                }
                r.push(
                    button(text(kind.label()).size(12.5))
                        .padding([5, 7])
                        .style(move |theme, status| style::button::top_bar(theme, status, active))
                        .on_press_maybe(target.ticker.is_some().then_some(Message::Chart(*kind))),
                )
            })
            .into()
    };

    let trade_types: Element<'a, Message> = if let Some(current) = target.price_chart_type {
        iced::widget::pick_list(
            PriceChartType::trade_types(),
            Some(current).filter(|kind| kind.is_event()),
            Message::PriceChartType,
        )
        .placeholder("Trade bars")
        .width(if width < 1000.0 {
            92
        } else if tight {
            106
        } else {
            126
        })
        .text_size(12)
        .padding([4, 6])
        .into()
    } else {
        space().width(0).into()
    };

    let indicators = {
        let active = target.indicators_open;
        let enabled = matches!(
            target.chart,
            Some(ChartKind::Candles | ChartKind::Footprint)
        );
        let mut label = row![text("ƒx").font(style::UI_BOLD).size(13)]
            .spacing(6)
            .align_y(Alignment::Center);
        if !compact {
            label = label.push(text("Indicators").size(12.5));
        }
        button(label)
            .padding([5, 10])
            .style(move |theme, status| style::button::top_bar(theme, status, active))
            .on_press_maybe(enabled.then_some(Message::Indicators))
    };

    let icon_button = |icon: Icon, msg: Message, active: bool, tip: &'static str| {
        tooltip(
            button(icon_text(icon, 14).width(20).align_x(Alignment::Center))
                .padding([6, 7])
                .style(move |theme, status| style::button::top_bar(theme, status, active))
                .on_press(msg),
            container(text(tip).size(11.5))
                .padding([4, 8])
                .style(style::tooltip),
            tooltip::Position::Bottom,
        )
    };

    // the Templates menu opens under this button (it records where it is drawn); no tooltip
    // while the menu is open, it would cover the menu's title
    let templates_button: Element<'a, Message> = {
        let button = crate::widget::decorate::decorate(
            button(if tight {
                row![icon_text(Icon::Layers, 13)]
            } else {
                row![text("Templates").size(12.5)]
            })
            .padding([5, 10])
            .style(move |theme, status| style::button::top_bar(theme, status, menus.templates_open))
            .on_press_maybe(target.chart.is_some().then_some(Message::Templates)),
        )
        .draw(
            |_state: &(),
             inner: &Element<'_, Message>,
             tree: &iced::advanced::widget::Tree,
             renderer: &mut Renderer,
             theme: &Theme,
             style: &iced::advanced::renderer::Style,
             layout: iced::advanced::Layout<'_>,
             cursor: mouse::Cursor,
             viewport: &Rectangle| {
                crate::screen::templates_menu::set_anchor(
                    layout.bounds(),
                    viewport.x + viewport.width,
                );
                inner
                    .as_widget()
                    .draw(tree, renderer, theme, style, layout, cursor, viewport);
            },
        );
        if menus.templates_open {
            button.into()
        } else {
            tooltip(
                button,
                container(text("Templates: save, apply and share chart templates (indicators, their settings, candle colours).").size(11.5))
                    .padding([4, 8])
                    .style(style::tooltip),
                tooltip::Position::Bottom,
            )
            .into()
        }
    };
    let bar = row![
        logo,
        divider(),
        symbol,
        divider(),
        timeframes,
        divider(),
        chart_kinds,
        trade_types,
        footprint_mode_picker(target.footprint_mode),
        divider(),
        indicators,
        templates_button,
        oi_button(target.oi_zones, compact),
        tooltip(
            button(icon_text(Icon::Cog, 12).width(16).align_x(Alignment::Center))
                .padding([6, 5])
                .style(|theme, status| style::button::top_bar(theme, status, false))
                .on_press(Message::OiSettings),
            container(text("OI · GEX · DEX settings: what to show and where").size(11.5))
                .padding([4, 8])
                .style(style::tooltip),
            tooltip::Position::Bottom,
        ),
        tooltip(
            button(text("Data").size(12.5))
                .padding([5, 10])
                .style(|theme, status| {
                    style::button::top_bar(theme, status, false)
                })
                .on_press(Message::DataWindow),
            container(text("Data status: candle history, recorded ticks and order book coverage").size(11.5))
                .padding([4, 8])
                .style(style::tooltip),
            tooltip::Position::Bottom,
        ),
        tooltip(
            button(text("Replay").size(12.5))
                .padding([5, 10])
                .style(|theme, status| style::button::top_bar(theme, status, false))
                .on_press_maybe(target.chart.is_some().then_some(Message::Replay)),
            container(text("Bar Replay / backtest: the chart cut at the bar in the middle of the screen, played forward bar by bar with a practice account (also: Random start, a typed date, or right click > Bar Replay from here). Click again to stop.").size(11.5).width(320))
                .padding([4, 8])
                .style(style::tooltip),
            tooltip::Position::Bottom,
        ),
        button(text("Alert").size(12.5))
            .padding([5, 10])
            .style(|theme, status| style::button::top_bar(theme, status, false))
            .on_press(Message::Alert),
        tooltip(
            button(if tight {
                row![icon_text(Icon::Search, 13)]
            } else {
                row![text("Screener").size(12.5)]
            })
                .padding([5, 10])
                .style(|theme, status| style::button::top_bar(theme, status, false))
                .on_press(Message::Screener),
            container(text("Screener: scan your watchlist or the busiest markets for trend, RSI, volume spikes, 20-bar breakouts").size(11.5).width(300))
                .padding([4, 8])
                .style(style::tooltip),
            tooltip::Position::Bottom,
        ),
        if target.update {
            Element::from(
                button(text("\u{2B06} Update").size(12.5))
                    .padding([5, 10])
                    .style(iced::widget::button::success)
                    .on_press(Message::Update),
            )
        } else {
            iced::widget::Space::new().into()
        },
        if tight {
            Element::from(space().width(12))
        } else {
            space::horizontal().into()
        },
        tooltip(
            button(text(match (menus.light, compact) {
                (true, false) => "Dark",
                (false, false) => "Light",
                (true, true) => "☾",
                (false, true) => "☀",
            })
            .size(12.5))
                .padding([5, 10])
                .style(|theme, status| style::button::top_bar(theme, status, false))
                .on_press(Message::ToggleTheme),
            container(
                text(if menus.light { "Switch to the dark theme" } else { "Switch to the light theme" })
                    .size(11.5),
            )
            .padding([4, 8])
            .style(style::tooltip),
            tooltip::Position::Bottom,
        ),
        tooltip(
            button(
                if compact {
                    row![icon_text(Icon::Layout, 13)]
                } else {
                    row![icon_text(Icon::Layout, 13), text("Layout").size(12.5)]
                }
                .spacing(5)
                .align_y(Alignment::Center),
            )
            .padding([5, 9])
            .style(move |theme, status| style::button::top_bar(theme, status, menus.layouts_open))
            .on_press(Message::Layouts),
            container(text("Split the window: 2, 4 or 6 charts, candles + footprint, Bookmap...").size(11.5))
                .padding([4, 8])
                .style(style::tooltip),
            tooltip::Position::Bottom,
        ),
        icon_button(Icon::Cog, Message::Settings, menus.settings_open, "Settings"),
    ]
    .spacing(4)
    .padding([0, 10])
    .height(HEIGHT)
    .align_y(Alignment::Center);

    // a narrow window scrolls the bar sideways (mouse wheel) instead of cutting buttons off
    let bar: Element<'a, Message> = if tight {
        let scroller = iced::widget::scrollable::Scrollable::with_direction(
            bar,
            iced::widget::scrollable::Direction::Horizontal(
                iced::widget::scrollable::Scrollbar::new()
                    .width(2)
                    .scroller_width(2)
                    .margin(0),
            ),
        )
        .id(scroll_id())
        .style(style::scroll_bar)
        .width(Length::Fill);
        // a plain (vertical) mouse wheel scrolls the bar sideways too
        iced::widget::mouse_area(scroller)
            .on_scroll(|delta| {
                let pixels = match delta {
                    mouse::ScrollDelta::Lines { x, y } => (if y == 0.0 { x } else { y }) * 60.0,
                    mouse::ScrollDelta::Pixels { x, y } => {
                        if y == 0.0 {
                            x
                        } else {
                            y
                        }
                    }
                };
                Message::ScrollBar(-pixels)
            })
            .into()
    } else {
        bar.into()
    };

    container(bar)
        .width(Length::Fill)
        .style(style::top_bar)
        .into()
}

fn oi_button<'a>(state: Option<bool>, compact: bool) -> Element<'a, Message> {
    let on = state == Some(true);
    button(
        row![
            text("◆").size(11),
            text(if compact { "OI" } else { "OI · GEX · DEX" })
                .size(12.5)
                .wrapping(iced::widget::text::Wrapping::None)
        ]
        .spacing(6)
        .align_y(Alignment::Center),
    )
    .padding([5, 10])
    .style(move |theme, status| style::button::accent_toggle(theme, status, on))
    .on_press_maybe(state.map(|_| Message::OiZones))
    .into()
}

fn divider<'a>() -> Element<'a, Message> {
    container(space::vertical())
        .width(1)
        .height(22)
        .style(style::top_bar_divider)
        .into()
}

fn short_tf(tf: Timeframe) -> &'static str {
    match tf {
        Timeframe::M1 => "1m",
        Timeframe::M3 => "3m",
        Timeframe::M5 => "5m",
        Timeframe::M15 => "15m",
        Timeframe::M30 => "30m",
        Timeframe::H1 => "1h",
        Timeframe::H2 => "2h",
        Timeframe::H4 => "4h",
        Timeframe::H12 => "12h",
        Timeframe::D1 => "D",
        Timeframe::W1 => "W",
        Timeframe::MN1 => "M",
        _ => "·",
    }
}

/// The VAYNEX mark: a "V" of two red-gradient strokes with a candle wick above it.
struct LogoMark;

impl<Message> canvas::Program<Message> for LogoMark {
    type State = ();

    fn draw(
        &self,
        _state: &(),
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let s = bounds.width.min(bounds.height) / 64.0;
        let p = |x: f32, y: f32| Point::new(x * s, y * s);

        frame.fill(
            &Path::rounded_rectangle(
                p(0.0, 0.0),
                iced::Size::new(64.0 * s, 64.0 * s),
                (14.0 * s).into(),
            ),
            Color::from_rgb8(0x16, 0x18, 0x1d),
        );

        let red = gradient::Linear::new(p(10.0, 12.0), p(54.0, 54.0))
            .add_stop(0.0, Color::from_rgb8(0xff, 0x4a, 0x3d))
            .add_stop(1.0, Color::from_rgb8(0xa5, 0x0f, 0x2b));

        let left = Path::new(|b| {
            b.move_to(p(14.0, 16.0));
            b.line_to(p(29.0, 50.0));
            b.line_to(p(35.0, 50.0));
            b.line_to(p(20.0, 16.0));
            b.close();
        });
        frame.fill(&left, red);

        let right = Path::new(|b| {
            b.move_to(p(50.0, 16.0));
            b.line_to(p(35.0, 50.0));
            b.line_to(p(29.0, 50.0));
            b.line_to(p(44.0, 16.0));
            b.close();
        });
        frame.fill(&right, Color::from_rgba8(0xd8, 0x22, 0x33, 0.55));

        frame.fill(
            &Path::rounded_rectangle(
                p(30.5, 8.0),
                iced::Size::new(3.0 * s, 11.0 * s),
                (1.5 * s).into(),
            ),
            Color::from_rgb8(0xff, 0x5a, 0x4a),
        );

        vec![frame.into_geometry()]
    }
}

/// Clean / Pro / Institutional / Custom while the chart shows its footprint (nothing otherwise).
fn footprint_mode_picker<'a>(
    mode: Option<data::chart::kline::FootprintMode>,
) -> Element<'a, Message> {
    match mode {
        Some(mode) => tooltip(
            iced::widget::pick_list(&data::chart::kline::FootprintMode::ALL[..], Some(mode), Message::FootprintMode)
                .text_size(12.5)
                .padding([4, 8]),
            container(
                text("Footprint mode: Clean (Bid x Ask, POC, imbalances) / Pro (plus row delta, value area, absorption, exhaustion, unfinished auctions) / Institutional (everything) / Custom (your own switches)")
                    .size(11.5)
                    .width(340),
            )
            .padding([4, 8])
            .style(style::tooltip),
            tooltip::Position::Bottom,
        )
        .into(),
        None => iced::widget::Space::new().into(),
    }
}
