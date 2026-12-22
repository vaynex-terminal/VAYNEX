use super::{Message, sync_all_button};
use crate::{
    style, tooltip,
    widget::{
        classic_slider_row,
        inspector::{InspectorContent, InspectorSection},
    },
};
use data::layout::pane::VisualConfig;
use data::panel::timesales::{
    self, BigTradeHighlight, BigTradeThreshold, StackedBar, StackedBarRatio, TickerDisplay,
    TimeFormat,
};
use data::util::format_with_commas;
use iced::{
    Alignment, Element, Length,
    widget::{
        button, checkbox, column, pick_list, radio, row, space, text, text_input,
        tooltip::Position as TooltipPosition,
    },
};
use std::time::Duration;

pub fn timesales_cfg_view<'a>(
    cfg: timesales::Config,
    size_filter_input: &'a str,
) -> InspectorContent<'a, Message> {
    let change_ticker_display = move |ticker_display| Message::VisualConfigChanged {
        config: VisualConfig::TimeAndSales(timesales::Config {
            ticker_display,
            ..cfg
        }),
        sync_all: false,
    };
    let ticker_display = row![
        radio(
            "Icon",
            TickerDisplay::Icon,
            Some(cfg.ticker_display),
            change_ticker_display
        )
        .spacing(4),
        radio(
            "Icon + ticker",
            TickerDisplay::IconAndTicker,
            Some(cfg.ticker_display),
            change_ticker_display
        )
        .spacing(4),
    ]
    .spacing(12);

    let time_format = pick_list(TimeFormat::ALL, Some(cfg.time_format), move |time_format| {
        Message::VisualConfigChanged {
            config: VisualConfig::TimeAndSales(timesales::Config { time_format, ..cfg }),
            sync_all: false,
        }
    });

    let min_trade = parse_size_filter(size_filter_input);
    let change_filter = move |trade_size_filter| Message::VisualConfigChanged {
        config: VisualConfig::TimeAndSales(timesales::Config {
            trade_size_filter,
            ..cfg
        }),
        sync_all: false,
    };
    let apply = min_trade
        .filter(|amount| *amount != cfg.trade_size_filter)
        .map(change_filter);
    let field = text_input("e.g. 250,000", size_filter_input)
        .on_input(Message::TapeSizeFilterEdited)
        .on_submit_maybe(apply.clone())
        .style(move |theme, status| style::validated_text_input(theme, status, min_trade.is_some()))
        .padding([5, 8])
        .width(Length::Fill);
    let status = if min_trade.is_none() {
        "Enter a non-negative amount.".to_owned()
    } else if cfg.trade_size_filter > 0.0 {
        format!(
            "Showing trades of at least ${}",
            format_with_commas(f64::from(cfg.trade_size_filter))
        )
    } else {
        "Showing trades of all sizes".to_owned()
    };
    let filter_slider = classic_slider_row(
        Some(text("Minimum trade")),
        0.0..=100.0,
        trade_value_to_slider(cfg.trade_size_filter),
        move |position| change_filter(slider_to_trade_value(position)),
        |_| format!("${}", format_with_commas(f64::from(cfg.trade_size_filter))),
        Some(1.0),
    );
    let size_filter = column![
        filter_slider,
        row![
            text("$0").size(10).style(style::text_color::muted),
            space::horizontal(),
            text("$1M").size(10).style(style::text_color::muted),
        ],
        crate::widget::text::body("Exact trade value ($)"),
        row![field, button("Apply").on_press_maybe(apply)]
            .align_y(Alignment::Center)
            .spacing(6),
        text(status).size(11).style(style::text_color::muted),
        button("Show all trades")
            .on_press_maybe((cfg.trade_size_filter > 0.0).then(|| change_filter(0.0))),
    ]
    .spacing(7);

    let retention_minutes = (cfg.trade_retention.as_secs_f32() / 60.0).max(1.0);
    let retention_slider = classic_slider_row(
        Some(text("Keep trades for")),
        1.0..=60.0,
        retention_minutes,
        move |new_minutes| {
            let mins = new_minutes.round().max(1.0) as u64;
            Message::VisualConfigChanged {
                config: VisualConfig::TimeAndSales(timesales::Config {
                    trade_retention: Duration::from_secs(mins * 60),
                    ..cfg
                }),
                sync_all: false,
            }
        },
        |value| format!("≈ {} min", value.round() as u64),
        Some(1.0),
    );

    let history_title = row![
        crate::widget::text::section("History"),
        tooltip(
            button("i").style(style::button::info),
            Some("Affects the stacked bar, colors and how much you can scroll down"),
            TooltipPosition::Left,
        )
    ]
    .spacing(4)
    .align_y(Alignment::Center);

    let stacked_bar: Element<_> = {
        let is_shown = cfg.stacked_bar.is_some();

        let enable_checkbox = checkbox(is_shown).label("Show stacked bar").on_toggle({
            move |value| {
                let current_ratio = cfg.stacked_bar.map(|h| h.ratio()).unwrap_or_default();
                Message::VisualConfigChanged {
                    config: VisualConfig::TimeAndSales(timesales::Config {
                        stacked_bar: if value {
                            Some(StackedBar::Compact(current_ratio))
                        } else {
                            None
                        },
                        ..cfg
                    }),
                    sync_all: false,
                }
            }
        });

        let controls: Option<Element<_>> = cfg.stacked_bar.map(|hist| {
            let ratio = hist.ratio();
            let is_compact = matches!(hist, StackedBar::Compact(_));

            let compact = radio("Compact", true, Some(is_compact), {
                move |_v| Message::VisualConfigChanged {
                    config: VisualConfig::TimeAndSales(timesales::Config {
                        stacked_bar: Some(StackedBar::Compact(ratio)),
                        ..cfg
                    }),
                    sync_all: false,
                }
            })
            .spacing(4);

            let full = radio("Full", false, Some(is_compact), {
                move |_v| Message::VisualConfigChanged {
                    config: VisualConfig::TimeAndSales(timesales::Config {
                        stacked_bar: Some(StackedBar::Full(ratio)),
                        ..cfg
                    }),
                    sync_all: false,
                }
            })
            .spacing(4);

            let metric_picklist = pick_list(StackedBarRatio::ALL, Some(ratio), move |new_ratio| {
                let new_hist = Some(match cfg.stacked_bar {
                    Some(StackedBar::Full(_)) => StackedBar::Full(new_ratio),
                    _ => StackedBar::Compact(new_ratio),
                });
                Message::VisualConfigChanged {
                    config: VisualConfig::TimeAndSales(timesales::Config {
                        stacked_bar: new_hist,
                        ..cfg
                    }),
                    sync_all: false,
                }
            });

            column![
                crate::widget::text::body("Mode"),
                row![compact, full].spacing(12),
                crate::widget::text::body("Metric"),
                metric_picklist,
            ]
            .spacing(8)
            .into()
        });

        let mut inner = column![enable_checkbox].width(Length::Fill).spacing(8);

        if let Some(ctrls) = controls {
            inner = inner.push(ctrls);
        }

        inner.into()
    };

    let highlight = cfg.big_trade_highlight;
    let change_highlight = move |big_trade_highlight| Message::VisualConfigChanged {
        config: VisualConfig::TimeAndSales(timesales::Config {
            big_trade_highlight,
            ..cfg
        }),
        sync_all: false,
    };
    let mut big_trades = column![
        checkbox(highlight.enabled)
            .label("Shade trades by size")
            .on_toggle(move |enabled| change_highlight(BigTradeHighlight {
                enabled,
                ..highlight
            })),
    ]
    .spacing(8)
    .width(Length::Fill);
    if highlight.enabled {
        let threshold = pick_list(
            BigTradeThreshold::ALL,
            Some(highlight.threshold),
            move |threshold| {
                change_highlight(BigTradeHighlight {
                    threshold,
                    ..highlight
                })
            },
        )
        .width(Length::Fill);
        let intensity = classic_slider_row(
            Some(text("Intensity")),
            10.0..=100.0,
            f32::from(highlight.intensity.clamp(10, 100)),
            move |value| {
                change_highlight(BigTradeHighlight {
                    intensity: value.round() as u8,
                    ..highlight
                })
            },
            |value| format!("{value:.0}%"),
            Some(5.0),
        );
        let detail = if highlight.threshold == BigTradeThreshold::Auto {
            "Auto scales color to recent trade sizes."
        } else {
            "This value sets the midpoint of the color scale."
        };
        big_trades = big_trades
            .push(crate::widget::text::body("Size reference"))
            .push(threshold)
            .push(intensity)
            .push(text(detail).size(11).style(style::text_color::muted));
    }

    let venues = tooltip(
        checkbox(cfg.venues)
            .label("Other exchanges' trades (gold, US100)")
            .on_toggle(move |venues| Message::VisualConfigChanged {
                config: VisualConfig::TimeAndSales(timesales::Config { venues, ..cfg }),
                sync_all: false,
            }),
        Some(
            "XAUUSD CFD and US100 CFD: every trade with its exchange. Which exchanges: Settings > Data.",
        ),
        TooltipPosition::Top,
    );

    let mut content = InspectorContent::new(vec![
        InspectorSection::titled("Exchanges", venues).with_modal_container(),
        InspectorSection::titled("Size filter", size_filter).with_modal_container(),
        InspectorSection::titled("Big trades", big_trades).with_modal_container(),
        InspectorSection::titled("Stacked bar", stacked_bar).with_modal_container(),
        InspectorSection::titled("Ticker display", ticker_display).with_modal_container(),
        InspectorSection::titled("Time format", time_format).with_modal_container(),
        InspectorSection::new(history_title, retention_slider).with_modal_container(),
    ]);
    content.set_footer(row![
        space::horizontal(),
        sync_all_button(VisualConfig::TimeAndSales(cfg))
    ]);
    content
}

// Give small trade values more room on the slider without limiting the exact field.
const TRADE_SLIDER_STOPS: [(f32, f32); 5] = [
    (0.0, 0.0),
    (40.0, 20_000.0),
    (60.0, 100_000.0),
    (80.0, 500_000.0),
    (100.0, 1_000_000.0),
];

fn slider_to_trade_value(position: f32) -> f32 {
    for pair in TRADE_SLIDER_STOPS.windows(2) {
        let [(start, low), (end, high)] = [pair[0], pair[1]];
        if position <= end {
            return low + (high - low) * ((position - start) / (end - start)).max(0.0);
        }
    }
    1_000_000.0
}

fn trade_value_to_slider(amount: f32) -> f32 {
    for pair in TRADE_SLIDER_STOPS.windows(2) {
        let [(start, low), (end, high)] = [pair[0], pair[1]];
        if amount <= high {
            return start + (end - start) * ((amount - low) / (high - low)).max(0.0);
        }
    }
    // Keep the thumb visually at the end but let a click there select $1M.
    99.999
}

fn parse_size_filter(raw: &str) -> Option<f32> {
    let raw = raw.trim();
    let raw = raw.strip_prefix('$').unwrap_or(raw).trim();
    let (whole, fraction) = raw.split_once('.').unwrap_or((raw, ""));
    if !fraction.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let mut groups = whole.split(',');
    let first = groups.next()?;
    if !first.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    if whole.contains(',')
        && (first.is_empty()
            || first.len() > 3
            || groups
                .any(|group| group.len() != 3 || !group.bytes().all(|byte| byte.is_ascii_digit())))
    {
        return None;
    }
    raw.replace(',', "")
        .parse::<f32>()
        .ok()
        .filter(|amount| amount.is_finite())
}

#[cfg(test)]
mod tests {
    use super::{parse_size_filter, slider_to_trade_value, trade_value_to_slider};

    #[test]
    fn slider_reaches_one_million_and_keeps_smaller_steps_at_the_lower_end() {
        for (position, expected) in [
            (0.0, 0.0),
            (1.0, 500.0),
            (40.0, 20_000.0),
            (60.0, 100_000.0),
            (80.0, 500_000.0),
            (100.0, 1_000_000.0),
        ] {
            assert_eq!(slider_to_trade_value(position), expected);
            assert_eq!(trade_value_to_slider(expected), position);
        }
        assert!((slider_to_trade_value(trade_value_to_slider(37_500.0)) - 37_500.0).abs() < 0.02);
        assert!(trade_value_to_slider(1_250_000.0) > 99.0);
        assert_eq!(parse_size_filter("1,250,000"), Some(1_250_000.0));
    }

    #[test]
    fn size_filter_accepts_custom_trade_values_above_the_old_slider_limit() {
        assert_eq!(parse_size_filter("0"), Some(0.0));
        assert_eq!(parse_size_filter("50000"), Some(50_000.0));
        assert_eq!(parse_size_filter("$250,000"), Some(250_000.0));
        assert_eq!(parse_size_filter("1,000,000.50"), Some(1_000_000.50));
        for invalid in ["", "-5", "NaN", "inf", "1e6", "25,00", "1.2.3", "1,000.5,0"] {
            assert_eq!(parse_size_filter(invalid), None, "{invalid}");
        }
    }
}
