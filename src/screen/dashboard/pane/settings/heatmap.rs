use super::{HeatmapIndicatorMessage, Message, sync_all_button};
use crate::widget::{
    classic_slider_row,
    inspector::{InspectorContent, InspectorSection},
};
use crate::{style, tooltip};
use data::chart::heatmap;
use data::chart::heatmap::indicators::{
    DepthDistance, HeatmapIndicator, HeatmapIndicatorConfig, SpreadUnit,
};
use data::chart::heatmap::{CLEANUP_THRESHOLD, ProfileKind};
use data::layout::pane::VisualConfig;
use data::util::{format_duration_ms, format_with_commas};
use exchange::adapter::Venue;
use iced::{
    Length,
    widget::{
        button, checkbox, column, container, radio, row, space, text, text_input,
        tooltip::Position as TooltipPosition,
    },
};

pub fn heatmap_shader_cfg_view<'a>(
    cfg: heatmap::Config,
    basis: data::chart::Basis,
    venue: Venue,
    indicators: &'a HeatmapIndicatorConfig,
    distance_input: &'a str,
) -> InspectorContent<'a, Message> {
    let trade_size_slider = {
        let filter = cfg.trade_size_filter;
        classic_slider_row(
            Some(text("Trade")),
            0.0..=50000.0,
            filter,
            move |value| Message::VisualConfigChanged {
                config: VisualConfig::Heatmap(heatmap::Config {
                    trade_size_filter: value,
                    ..cfg
                }),
                sync_all: false,
            },
            |value| format!(">${}", format_with_commas(*value as f64)),
            Some(500.0),
        )
    };

    let order_size_slider = {
        let filter = cfg.order_size_filter;
        classic_slider_row(
            Some(text("Order")),
            0.0..=500_000.0,
            filter,
            move |value| Message::VisualConfigChanged {
                config: VisualConfig::Heatmap(heatmap::Config {
                    order_size_filter: value,
                    ..cfg
                }),
                sync_all: false,
            },
            |value| format!(">${}", format_with_commas(*value as f64)),
            Some(5000.0),
        )
    };

    let circle_scaling_slider = cfg.trade_size_scale.map(|radius_scale| {
        classic_slider_row(
            Some(crate::widget::text::body("Bubble size scale")),
            10..=200,
            radius_scale,
            move |value| Message::VisualConfigChanged {
                config: VisualConfig::Heatmap(heatmap::Config {
                    trade_size_scale: Some(value),
                    ..cfg
                }),
                sync_all: false,
            },
            |value| format!("{}%", value),
            Some(10),
        )
    });

    let auto_row = {
        let auto = checkbox(cfg.trade_filter_auto)
            .label("Auto: bubbles for the largest trades only")
            .on_toggle(move |value| Message::VisualConfigChanged {
                config: VisualConfig::Heatmap(heatmap::Config {
                    trade_filter_auto: value,
                    ..cfg
                }),
                sync_all: false,
            });
        let mut col = column![tooltip(
            auto,
            Some("The trade filter follows the market on screen: no sizes to type for gold, BTC or an index. The Trade size below still applies as a minimum"),
            TooltipPosition::Top,
        )]
        .spacing(6);
        if cfg.trade_filter_auto {
            col = col.push(classic_slider_row(
                Some(text("Show largest")),
                5.0..=100.0,
                cfg.auto_trade_show_pct,
                move |value| Message::VisualConfigChanged {
                    config: VisualConfig::Heatmap(heatmap::Config {
                        auto_trade_show_pct: value,
                        ..cfg
                    }),
                    sync_all: false,
                },
                |value| {
                    if *value >= 100.0 {
                        "all trades".to_string()
                    } else {
                        format!("{value:.0}%")
                    }
                },
                Some(5.0),
            ));
        }
        col
    };
    let size_filters = column![auto_row, trade_size_slider, order_size_slider].spacing(8);

    let liquidity_colors = {
        let scale_radios =
            heatmap::ColorScale::ALL
                .iter()
                .fold(column![].spacing(6), |r, scale| {
                    r.push(radio(
                        scale.to_string(),
                        *scale,
                        Some(cfg.color_scale),
                        move |value| Message::VisualConfigChanged {
                            config: VisualConfig::Heatmap(heatmap::Config {
                                color_scale: value,
                                ..cfg
                            }),
                            sync_all: false,
                        },
                    ))
                });

        let cutoff_slider = classic_slider_row(
            Some(text("Full colour at")),
            heatmap::MIN_UPPER_CUTOFF_PCT..=heatmap::MAX_UPPER_CUTOFF_PCT,
            cfg.upper_cutoff_pct,
            move |value| Message::VisualConfigChanged {
                config: VisualConfig::Heatmap(heatmap::Config {
                    upper_cutoff_pct: value,
                    ..cfg
                }),
                sync_all: false,
            },
            |value| {
                if *value >= heatmap::MAX_UPPER_CUTOFF_PCT {
                    "visible max".to_string()
                } else {
                    format!("top {:.0}%", 100.0 - *value)
                }
            },
            Some(1.0),
        );

        let lower_slider = classic_slider_row(
            Some(text("Hide thin below")),
            0.0..=80.0,
            cfg.lower_cutoff_pct,
            move |value| Message::VisualConfigChanged {
                config: VisualConfig::Heatmap(heatmap::Config {
                    lower_cutoff_pct: value,
                    ..cfg
                }),
                sync_all: false,
            },
            |value| {
                if *value <= 0.0 {
                    "show all".to_string()
                } else {
                    format!("{value:.0}% of full")
                }
            },
            Some(5.0),
        );
        let contrast_slider = classic_slider_row(
            Some(text("Contrast")),
            0.6..=2.5,
            cfg.contrast,
            move |value| Message::VisualConfigChanged {
                config: VisualConfig::Heatmap(heatmap::Config {
                    contrast: value,
                    ..cfg
                }),
                sync_all: false,
            },
            |value| format!("{value:.1}"),
            Some(0.1),
        );
        let preset_button = |preset: heatmap::ContrastPreset| {
            let selected = heatmap::ContrastPreset::of(&cfg) == Some(preset);
            button(
                text(preset.to_string())
                    .size(11.5)
                    .align_x(iced::Alignment::Center)
                    .width(Length::Fill),
            )
            .width(Length::Fill)
            .padding([5, 4])
            .style(move |theme, status| style::button::transparent(theme, status, selected))
            .on_press(Message::VisualConfigChanged {
                config: VisualConfig::Heatmap(preset.apply(cfg)),
                sync_all: false,
            })
        };
        let presets = column![
            row![
                preset_button(heatmap::ContrastPreset::ThinBook),
                preset_button(heatmap::ContrastPreset::Balanced)
            ]
            .spacing(4),
            row![
                preset_button(heatmap::ContrastPreset::WallsOnly),
                preset_button(heatmap::ContrastPreset::FullDetail)
            ]
            .spacing(4),
        ]
        .spacing(4);
        let presets = tooltip(
            column![text("Contrast presets").size(11.5), presets].spacing(4),
            Some(
                "One click sets the three sliders below: Thin book shows almost every level, Balanced is the adaptive default, Walls only lights just the big resting orders, Full detail paints the whole ladder",
            ),
            TooltipPosition::Top,
        );
        let reset = button(text("Reset to adaptive defaults").size(11.5))
            .padding([3, 8])
            .style(|theme, status| style::button::transparent(theme, status, false))
            .on_press(Message::VisualConfigChanged {
                config: VisualConfig::Heatmap(heatmap::Config {
                    upper_cutoff_pct: heatmap::DEFAULT_UPPER_CUTOFF_PCT,
                    lower_cutoff_pct: heatmap::DEFAULT_LOWER_CUTOFF_PCT,
                    contrast: heatmap::DEFAULT_CONTRAST,
                    trade_filter_auto: true,
                    auto_trade_show_pct: heatmap::DEFAULT_AUTO_TRADE_SHOW_PCT,
                    ..cfg
                }),
                sync_all: false,
            });

        column![
            container(scale_radios).padding([4, 8]),
            text("Adaptive: the colours follow the book on screen, so they fit any market by themselves.")
                .size(11)
                .style(style::text_color::muted),
            presets,
            tooltip(
                cutoff_slider,
                Some("Upper cutoff: resting sizes above this percentile of the visible book paint at full colour, so one wall cannot wash out the rest of the map"),
                TooltipPosition::Top,
            ),
            tooltip(
                lower_slider,
                Some("Lower cutoff: sizes under this share of the full-colour level stay dark (Bookmap's lower cutoff). Lower it to see thin books, raise it to keep only real walls"),
                TooltipPosition::Top,
            ),
            tooltip(
                contrast_slider,
                Some("Higher contrast keeps ordinary levels dark blue and only the big walls bright; lower shows more mid-sized liquidity"),
                TooltipPosition::Top,
            ),
            reset,
        ]
        .spacing(8)
    };

    let trade_viz_column = {
        let dyn_checkbox = checkbox(cfg.trade_size_scale.is_some())
            .label("Dynamic circle radius")
            .on_toggle(move |value| Message::VisualConfigChanged {
                config: VisualConfig::Heatmap(heatmap::Config {
                    trade_size_scale: if value { Some(100) } else { None },
                    ..cfg
                }),
                sync_all: false,
            });

        let checkbox_row = row![dyn_checkbox]
            .height(36)
            .align_y(iced::Alignment::Center)
            .padding([0, 8]);
        let bubble_radios =
            heatmap::TradeBubbles::ALL
                .iter()
                .fold(column![].spacing(6), |r, style| {
                    r.push(radio(
                        style.to_string(),
                        *style,
                        Some(cfg.trade_bubbles),
                        move |value| Message::VisualConfigChanged {
                            config: VisualConfig::Heatmap(heatmap::Config {
                                trade_bubbles: value,
                                ..cfg
                            }),
                            sync_all: false,
                        },
                    ))
                });
        let bubble_row = tooltip(
            container(bubble_radios).padding([4, 8]),
            Some(
                "Bubbles: one per time column, area by traded volume, green = buys, red = sells (Bookmap style)",
            ),
            TooltipPosition::Top,
        );
        let mut col = column![bubble_row, checkbox_row,];
        if let Some(slider) = circle_scaling_slider {
            col = col.push(container(slider).padding(8));
        }
        let values_checkbox = tooltip(
            checkbox(cfg.bubble_values)
                .label("Values on bubbles")
                .on_toggle(move |value| Message::VisualConfigChanged {
                    config: VisualConfig::Heatmap(heatmap::Config {
                        bubble_values: value,
                        ..cfg
                    }),
                    sync_all: false,
                }),
            Some(
                "What traded in each bubble, written beside it (OpenMarket style): $5.8M = volume x price. The biggest bubbles keep their label when two would overlap",
            ),
            TooltipPosition::Top,
        );
        col = col.push(
            row![values_checkbox]
                .height(32)
                .align_y(iced::Alignment::Center)
                .padding([0, 8]),
        );
        if cfg.bubble_values {
            let unit = column![
                radio(
                    "Quote value",
                    true,
                    Some(cfg.bubble_value_quote),
                    move |value| Message::VisualConfigChanged {
                        config: VisualConfig::Heatmap(heatmap::Config {
                            bubble_value_quote: value,
                            ..cfg
                        }),
                        sync_all: false,
                    }
                ),
                radio(
                    "Base size",
                    false,
                    Some(cfg.bubble_value_quote),
                    move |value| Message::VisualConfigChanged {
                        config: VisualConfig::Heatmap(heatmap::Config {
                            bubble_value_quote: value,
                            ..cfg
                        }),
                        sync_all: false,
                    }
                ),
            ]
            .spacing(6);
            let min_slider = classic_slider_row(
                Some(text("Label from")),
                3.0..=25.0,
                cfg.bubble_value_min_px,
                move |value| Message::VisualConfigChanged {
                    config: VisualConfig::Heatmap(heatmap::Config {
                        bubble_value_min_px: value,
                        ..cfg
                    }),
                    sync_all: false,
                },
                |value| format!("{value:.0} px radius"),
                Some(1.0),
            );
            col = col.push(container(column![unit, min_slider].spacing(8)).padding(8));
        }
        container(col)
            .width(Length::Fill)
            .style(style::inspector_control)
    };

    let right_edge = column![
        checkbox(cfg.fit_recent_book).label("Fit recent book on open").on_toggle(move |value| Message::VisualConfigChanged {
            config: VisualConfig::Heatmap(heatmap::Config { fit_recent_book: value, ..cfg }),
            sync_all: false,
        }),
        tooltip(
            checkbox(cfg.price_path).label("Price path").on_toggle(move |value| Message::VisualConfigChanged {
                config: VisualConfig::Heatmap(heatmap::Config { price_path: value, ..cfg }),
                sync_all: false,
            }),
            Some("Shows how price moved over time. When the spread is too narrow, Bid and Ask share a midpoint line."),
            TooltipPosition::Top,
        ),
        tooltip(
            checkbox(cfg.quote_guides).label("Bid / Ask and spread").on_toggle(move |value| Message::VisualConfigChanged {
                config: VisualConfig::Heatmap(heatmap::Config { quote_guides: value, ..cfg }),
                sync_all: false,
            }),
            Some("Exact best Bid and Ask, with short guides beside the current order book."),
            TooltipPosition::Top,
        ),
        checkbox(cfg.book_meters).label("Book and trade balance").on_toggle(move |value| Message::VisualConfigChanged {
            config: VisualConfig::Heatmap(heatmap::Config { book_meters: value, ..cfg }),
            sync_all: false,
        }),
        tooltip(
            checkbox(cfg.venue_books).label("Other exchanges' order books (gold, US100)").on_toggle(move |value| Message::VisualConfigChanged {
                config: VisualConfig::Heatmap(heatmap::Config { venue_books: value, ..cfg }),
                sync_all: false,
            }),
            Some("XAUUSD CFD: OKX and Bybit gold added to Binance's book. US100 CFD: Hyperliquid XYZ100. Recorded with it while VAYNEX is open; older recordings are Binance's alone."),
            TooltipPosition::Top,
        ),
        tooltip(
            checkbox(cfg.icebergs).label("Iceberg marks (estimated)").on_toggle(move |value| Message::VisualConfigChanged {
                config: VisualConfig::Heatmap(heatmap::Config { icebergs: value, ..cfg }),
                sync_all: false,
            }),
            Some("Marks a price where much more traded than its orders ever showed. An estimate from Binance's level totals: many traders refilling one price look the same."),
            TooltipPosition::Top,
        ),
    ]
    .spacing(8);

    let mut indicator_controls = column![].spacing(8);
    let input_width = Length::Fixed(80.0);

    for kind in HeatmapIndicator::ALL {
        let unsupported_reason = kind.unsupported_reason(venue);
        let enabled = indicators.is_enabled(kind) && unsupported_reason.is_none();
        let toggle = checkbox(enabled).label(kind.label()).on_toggle_maybe(
            unsupported_reason.is_none().then_some(move |enabled| {
                Message::HeatmapIndicator(HeatmapIndicatorMessage::Enabled(kind, enabled))
            }),
        );
        let mut checkbox_row = row![toggle]
            .spacing(4)
            .height(36)
            .align_y(iced::Alignment::Center)
            .padding([0, 8]);

        if kind == HeatmapIndicator::Depth && enabled {
            checkbox_row = checkbox_row
                .push(iced::widget::space::horizontal())
                .push(tooltip(
                    button("i").style(style::button::info),
                    Some("`!` in legend means book falls short of range.\nMissing levels may go unflagged."),
                    TooltipPosition::Left,
                ));
        }

        let mut controls = column![checkbox_row];
        if let Some(reason) = unsupported_reason {
            controls = controls.push(
                container(text(reason).size(style::text_size::SMALL))
                    .padding(iced::padding::bottom(8).horizontal(8)),
            );
        }
        if enabled {
            let settings: Option<iced::Element<'_, Message>> = match kind {
                HeatmapIndicator::Volume | HeatmapIndicator::Cvd => None,
                HeatmapIndicator::VolumeProfile => indicators
                    .volume_profile
                    .map(|kind| volume_profile_controls(kind, basis)),

                HeatmapIndicator::Spread => Some(
                    column![
                        radio(
                            "Bps",
                            SpreadUnit::Bps,
                            Some(indicators.spread_unit),
                            |unit| {
                                Message::HeatmapIndicator(HeatmapIndicatorMessage::SpreadUnit(unit))
                            }
                        ),
                        radio(
                            "Ticks",
                            SpreadUnit::Ticks,
                            Some(indicators.spread_unit),
                            |unit| {
                                Message::HeatmapIndicator(HeatmapIndicatorMessage::SpreadUnit(unit))
                            }
                        ),
                    ]
                    .spacing(4)
                    .into(),
                ),

                HeatmapIndicator::Depth => Some(
                    container(
                        row![
                            text("Distance (%)"),
                            space::horizontal(),
                            text_input("0.01-10", distance_input)
                                .width(input_width)
                                .style(move |theme, status| {
                                    style::validated_text_input(
                                        theme,
                                        status,
                                        DepthDistance::from_percent(distance_input).is_some(),
                                    )
                                })
                                .on_input(|value| {
                                    Message::HeatmapIndicator(
                                        HeatmapIndicatorMessage::DistanceEdited(value),
                                    )
                                })
                                .on_submit_maybe(DepthDistance::from_percent(distance_input).map(
                                    |_| {
                                        Message::HeatmapIndicator(
                                            HeatmapIndicatorMessage::DistanceSubmitted,
                                        )
                                    }
                                )),
                        ]
                        .align_y(iced::Alignment::Center)
                        .spacing(8),
                    )
                    .width(Length::Fill)
                    .padding(8)
                    .style(style::inspector_slider_container)
                    .into(),
                ),
            };

            if let Some(settings) = settings {
                controls = controls.push(container(settings).padding(8));
            }
        }

        indicator_controls = indicator_controls.push(
            container(controls)
                .width(Length::Fill)
                .style(style::inspector_control),
        );
    }

    let mut content = InspectorContent::new(vec![
        InspectorSection::titled("Liquidity", liquidity_colors).with_modal_container(),
        InspectorSection::titled("Price and book", right_edge).with_modal_container(),
        InspectorSection::titled("Trade bubbles", trade_viz_column).with_modal_container(),
        InspectorSection::titled("Size filters", size_filters).with_modal_container(),
        InspectorSection::titled("Indicators", indicator_controls).with_modal_container(),
    ]);
    content.set_footer(row![
        space::horizontal(),
        sync_all_button(VisualConfig::Heatmap(cfg))
    ]);
    content
}

fn volume_profile_controls<'a>(
    kind: ProfileKind,
    basis: data::chart::Basis,
) -> iced::Element<'a, Message> {
    let interval_ms = match basis {
        data::chart::Basis::Time(interval) => interval.to_milliseconds(),
        data::chart::Basis::Tick(_) | data::chart::Basis::Event(_) => {
            return text("Heatmap studies are not supported for tick-based charts").into();
        }
    };

    let fixed_window = match kind {
        ProfileKind::FixedWindow(_) => kind,
        ProfileKind::VisibleRange => ProfileKind::FixedWindow(CLEANUP_THRESHOLD / 5),
    };
    let fixed_window_label = match kind {
        ProfileKind::FixedWindow(count) => format!(
            "Fixed window ({})",
            format_duration_ms((count as u64).saturating_mul(interval_ms))
        ),
        ProfileKind::VisibleRange => "Fixed window".to_owned(),
    };

    let on_change = |kind| Message::HeatmapIndicator(HeatmapIndicatorMessage::VolumeProfile(kind));
    let mut controls = column![
        radio(
            "Visible range (CVP)",
            ProfileKind::VisibleRange,
            Some(kind),
            on_change
        ),
        radio(fixed_window_label, fixed_window, Some(kind), on_change),
    ]
    .spacing(4);

    if let ProfileKind::FixedWindow(count) = kind {
        controls = controls.push(classic_slider_row(
            Some(text("Window")),
            (CLEANUP_THRESHOLD / 20) as f32..=CLEANUP_THRESHOLD as f32,
            count as f32,
            move |count| on_change(ProfileKind::FixedWindow(count as usize)),
            |value| format!("{} datapoints", *value as usize),
            Some(40.0),
        ));
    }

    controls.into()
}
