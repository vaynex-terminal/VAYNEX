//! One-click layout templates (TradingView "select layout" grid plus order-flow workspaces).
//! Every pane opens on the symbol the user is looking at and shares link group 1, so a
//! symbol change in one pane follows in all of them.

use super::pane;
use data::layout::pane::{LinkGroup, Settings};
use data::stream::{PersistDepth, PersistStreamKind};
use exchange::{Ticker, Timeframe};
use iced::widget::pane_grid::{Axis, Configuration};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Template {
    One,
    TwoVertical,
    TwoHorizontal,
    ThreeLeftBig,
    Four,
    Six,
    OrderFlow,
    Scalper,
    Bookmap,
    /// Candles and a footprint of the same market side by side (pop either out to a 2nd screen).
    CandlesFootprint,
}

/// One cell of a template thumbnail: x, y, w, h in 0..1, and what it shows.
pub type Cell = (f32, f32, f32, f32, View);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Chart(Timeframe),
    Footprint(Timeframe),
    Heatmap,
    Dom,
    Trades,
}

impl Template {
    pub const ALL: [Template; 10] = [
        Template::One,
        Template::CandlesFootprint,
        Template::TwoVertical,
        Template::TwoHorizontal,
        Template::ThreeLeftBig,
        Template::Four,
        Template::Six,
        Template::OrderFlow,
        Template::Scalper,
        Template::Bookmap,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Template::One => "1 chart",
            Template::TwoVertical => "2 side by side",
            Template::TwoHorizontal => "2 stacked",
            Template::ThreeLeftBig => "1 + 2",
            Template::Four => "4 grid",
            Template::Six => "6 grid",
            Template::OrderFlow => "Order flow",
            Template::Scalper => "Scalper",
            Template::Bookmap => "Bookmap",
            Template::CandlesFootprint => "Candles + Footprint",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Template::OrderFlow => "Chart, heatmap, DOM, time & sales",
            Template::Scalper => "Heatmap + footprint",
            Template::Bookmap => "Heatmap + bubbles, DOM, time & sales",
            Template::CandlesFootprint => "Same symbol and time frame",
            Template::Four => "1m · 5m · 15m · 1h",
            Template::Six => "1m to 4h",
            Template::ThreeLeftBig => "Main + 15m + 1h",
            _ => "Same symbol",
        }
    }

    /// Cells used for the thumbnail and to build the pane tree.
    pub fn cells(self, tf: Timeframe) -> Vec<Cell> {
        use Timeframe::*;
        use View::*;
        match self {
            Template::One => vec![(0.0, 0.0, 1.0, 1.0, Chart(tf))],
            Template::CandlesFootprint => vec![
                (0.0, 0.0, 0.5, 1.0, Chart(tf)),
                (0.5, 0.0, 0.5, 1.0, Footprint(tf)),
            ],
            Template::TwoVertical => vec![
                (0.0, 0.0, 0.5, 1.0, Chart(tf)),
                (0.5, 0.0, 0.5, 1.0, Chart(H1)),
            ],
            Template::TwoHorizontal => vec![
                (0.0, 0.0, 1.0, 0.5, Chart(tf)),
                (0.0, 0.5, 1.0, 0.5, Chart(H1)),
            ],
            Template::ThreeLeftBig => vec![
                (0.0, 0.0, 0.6, 1.0, Chart(tf)),
                (0.6, 0.0, 0.4, 0.5, Chart(M15)),
                (0.6, 0.5, 0.4, 0.5, Chart(H1)),
            ],
            Template::Four => vec![
                (0.0, 0.0, 0.5, 0.5, Chart(M1)),
                (0.5, 0.0, 0.5, 0.5, Chart(M5)),
                (0.0, 0.5, 0.5, 0.5, Chart(M15)),
                (0.5, 0.5, 0.5, 0.5, Chart(H1)),
            ],
            Template::Six => vec![
                (0.0, 0.0, 1.0 / 3.0, 0.5, Chart(M1)),
                (1.0 / 3.0, 0.0, 1.0 / 3.0, 0.5, Chart(M5)),
                (2.0 / 3.0, 0.0, 1.0 / 3.0, 0.5, Chart(M15)),
                (0.0, 0.5, 1.0 / 3.0, 0.5, Chart(M30)),
                (1.0 / 3.0, 0.5, 1.0 / 3.0, 0.5, Chart(H1)),
                (2.0 / 3.0, 0.5, 1.0 / 3.0, 0.5, Chart(H4)),
            ],
            Template::OrderFlow => vec![
                (0.0, 0.0, 0.55, 1.0, Chart(tf)),
                (0.55, 0.0, 0.3, 0.6, Heatmap),
                (0.55, 0.6, 0.3, 0.4, Footprint(M1)),
                (0.85, 0.0, 0.15, 0.6, Dom),
                (0.85, 0.6, 0.15, 0.4, Trades),
            ],
            Template::Scalper => vec![
                (0.0, 0.0, 0.6, 1.0, Heatmap),
                (0.6, 0.0, 0.4, 1.0, Footprint(M1)),
            ],
            Template::Bookmap => vec![
                (0.0, 0.0, 0.66, 1.0, Heatmap),
                (0.66, 0.0, 0.34, 0.58, Dom),
                (0.66, 0.58, 0.34, 0.42, Trades),
            ],
        }
    }

    pub fn configuration(self, ticker: Ticker, tf: Timeframe) -> Configuration<pane::State> {
        use Timeframe::*;
        let p = |view: View| Configuration::Pane(pane_state(view, ticker));
        let split = |axis: Axis, ratio: f32, a, b| Configuration::Split {
            axis,
            ratio,
            a: Box::new(a),
            b: Box::new(b),
        };
        // Axis::Vertical splits left | right, Axis::Horizontal splits top / bottom.
        match self {
            Template::One => p(View::Chart(tf)),
            Template::CandlesFootprint => split(
                Axis::Vertical,
                0.5,
                p(View::Chart(tf)),
                p(View::Footprint(tf)),
            ),
            Template::TwoVertical => {
                split(Axis::Vertical, 0.5, p(View::Chart(tf)), p(View::Chart(H1)))
            }
            Template::TwoHorizontal => split(
                Axis::Horizontal,
                0.5,
                p(View::Chart(tf)),
                p(View::Chart(H1)),
            ),
            Template::ThreeLeftBig => split(
                Axis::Vertical,
                0.6,
                p(View::Chart(tf)),
                split(
                    Axis::Horizontal,
                    0.5,
                    p(View::Chart(M15)),
                    p(View::Chart(H1)),
                ),
            ),
            Template::Four => split(
                Axis::Horizontal,
                0.5,
                split(Axis::Vertical, 0.5, p(View::Chart(M1)), p(View::Chart(M5))),
                split(Axis::Vertical, 0.5, p(View::Chart(M15)), p(View::Chart(H1))),
            ),
            Template::Six => split(
                Axis::Horizontal,
                0.5,
                split(
                    Axis::Vertical,
                    1.0 / 3.0,
                    p(View::Chart(M1)),
                    split(Axis::Vertical, 0.5, p(View::Chart(M5)), p(View::Chart(M15))),
                ),
                split(
                    Axis::Vertical,
                    1.0 / 3.0,
                    p(View::Chart(M30)),
                    split(Axis::Vertical, 0.5, p(View::Chart(H1)), p(View::Chart(H4))),
                ),
            ),
            Template::OrderFlow => split(
                Axis::Vertical,
                0.55,
                p(View::Chart(tf)),
                split(
                    Axis::Vertical,
                    0.66,
                    split(
                        Axis::Horizontal,
                        0.6,
                        p(View::Heatmap),
                        p(View::Footprint(M1)),
                    ),
                    split(Axis::Horizontal, 0.6, p(View::Dom), p(View::Trades)),
                ),
            ),
            Template::Scalper => split(
                Axis::Vertical,
                0.6,
                p(View::Heatmap),
                p(View::Footprint(M1)),
            ),
            // DOM over the tape: side by side, each pane's 240 px minimum squeezed the heatmap
            // to a strip on anything narrower than a full HD window
            Template::Bookmap => split(
                Axis::Vertical,
                0.66,
                p(View::Heatmap),
                split(Axis::Horizontal, 0.58, p(View::Dom), p(View::Trades)),
            ),
        }
    }
}

/// One candle chart, or one footprint chart.
pub fn single_chart(
    ticker: Ticker,
    timeframe: Timeframe,
    footprint: bool,
) -> Configuration<pane::State> {
    let view = if footprint {
        View::Footprint(timeframe)
    } else {
        View::Chart(timeframe)
    };
    Configuration::Pane(pane_state(view, ticker))
}

fn depth(ticker: Ticker) -> PersistStreamKind {
    PersistStreamKind::Depth(PersistDepth {
        ticker,
        depth_aggr: exchange::adapter::StreamTicksize::Client,
        push_freq: exchange::PushFrequency::ServerDefault,
    })
}

fn pane_state(view: View, ticker: Ticker) -> pane::State {
    let link = Some(LinkGroup::A);
    match view {
        View::Chart(timeframe) | View::Footprint(timeframe) => {
            let layout = matches!(view, View::Footprint(_))
                .then(|| Box::new(data::chart::kline::Config::with_footprint_visible(true)));
            pane::State::from_config(
                pane::Content::Kline {
                    chart: None,
                    layout,
                },
                vec![PersistStreamKind::Kline { ticker, timeframe }],
                // the chart is built from the selected basis, not from the stream
                Settings {
                    selected_basis: Some(data::chart::Basis::Time(timeframe)),
                    ..Settings::default()
                },
                link,
            )
        }
        View::Heatmap => pane::State::from_config(
            pane::Content::ShaderHeatmap(pane::HeatmapContent::Parked(Default::default())),
            vec![depth(ticker), PersistStreamKind::Trades { ticker }],
            // 1 s columns: minutes of the book on screen, as Bookmap opens (100 ms showed ~20 s)
            Settings {
                selected_basis: Some(data::chart::Basis::Time(Timeframe::MS1000)),
                ..Settings::default()
            },
            link,
        ),
        View::Dom => pane::State::from_config(
            pane::Content::Ladder(None),
            vec![depth(ticker), PersistStreamKind::Trades { ticker }],
            Settings::default(),
            link,
        ),
        View::Trades => pane::State::from_config(
            pane::Content::TimeAndSales(None),
            vec![PersistStreamKind::Trades { ticker }],
            Settings::default(),
            link,
        ),
    }
}
