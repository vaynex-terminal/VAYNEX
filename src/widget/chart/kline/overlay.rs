use super::chrome::{PreparedChrome, SERIES_END_LABEL_GAP, series_display_name};
use super::drawing::{AxisBadgeFilter, DrawingView};
use super::layout::place_non_overlapping_labels;
use super::painting::{self, PaintInputs, PixelGeometry};
use super::presentation::IndicatorView;
use super::scene::{ChartCoordinates, Scene, XAxis};
use super::{CHAR_W, TEXT_SIZE, Y_AXIS_LABEL_LEFT_INSET};
use crate::style;
use data::chart::Basis;
use data::config::theme::ACCENT_COUNT;
use iced::theme::palette::Extended;
use iced::widget::canvas;
use iced::{Point, Rectangle};

/// Crosshair, last-price/countdown, and active drawing badges on the axes.
/// Retains countdown widths and collision decisions between scene preparations.
pub(super) struct AxisBadgeInputs {
    pub(super) interval: Option<exchange::Timeframe>,
    /// Trading day of the chart's base venue: D1 / W1 / MN1 bars of broker quotes close at
    /// 17:00 New York, not at UTC midnight.
    pub(super) trading_day: exchange::TradingDay,
    pub(super) variants: Vec<CountdownVariant>,
}

pub(super) struct CountdownVariant {
    pub(super) timer_length: usize,
    pub(super) other: PreparedChrome,
    pub(super) live_price: PreparedChrome,
    pub(super) cursor_price: PreparedChrome,
    pub(super) timer: Option<canvas::Text>,
}

pub(super) struct ResolvedAxisBadges {
    pub(super) other: PreparedChrome,
    pub(super) live_price: PreparedChrome,
    pub(super) cursor_price: PreparedChrome,
}

impl AxisBadgeInputs {
    pub(super) fn timer(&self, utc_ms: u64) -> Option<String> {
        self.countdown_variant(utc_ms).1
    }

    pub(super) fn resolve(&self, utc_ms: u64) -> ResolvedAxisBadges {
        let (variant, timer) = self.countdown_variant(utc_ms);
        variant.resolve(timer)
    }

    fn countdown_variant(&self, utc_ms: u64) -> (&CountdownVariant, Option<String>) {
        let timer = self.interval.and_then(|timeframe| {
            let remaining = timeframe
                .bucket_close_in(utc_ms, self.trading_day)
                .saturating_sub(utc_ms)
                / 1000;
            if remaining == 0 {
                return None;
            }
            let hours = remaining / 3600;
            let minutes = (remaining % 3600) / 60;
            let seconds = remaining % 60;
            Some(if hours > 0 {
                format!("{hours:02}:{minutes:02}:{seconds:02}")
            } else {
                format!("{minutes:02}:{seconds:02}")
            })
        });
        let length = timer.as_ref().map_or(0, String::len);
        let variant = self
            .variants
            .iter()
            .find(|variant| variant.timer_length == length)
            .expect("countdown variants cover the admitted timeframe");
        (variant, timer)
    }
}

impl CountdownVariant {
    fn resolve(&self, timer: Option<String>) -> ResolvedAxisBadges {
        let mut live_price = self.live_price.clone();
        if let (Some(text), Some(content)) = (&self.timer, timer) {
            let mut text = text.clone();
            text.content = content;
            live_price.fill_text(text);
        }
        ResolvedAxisBadges {
            other: self.other.clone(),
            live_price,
            cursor_price: self.cursor_price.clone(),
        }
    }
}

pub(super) struct OverlayView<'a> {
    pub(super) price_readability: data::chart::kline::TextReadability,
    pub(super) point_figure_close_source: bool,
    pub(super) coordinates: ChartCoordinates<'a>,
    pub(super) indicators: IndicatorView<'a>,
    pub(super) drawing: DrawingView<'a>,
}

impl OverlayView<'_> {
    fn fill_unavailable_indicator_messages(
        &self,
        frame: &mut PaintInputs,
        scene: &Scene,
        palette: &Extended,
    ) {
        for indicator in &scene.indicator_panels {
            if !self.indicators.indicator_is_unavailable(indicator.value_id) {
                continue;
            }

            let Some(panel) = scene.layout.panel(indicator.panel_index) else {
                continue;
            };
            let Some(content) = indicator
                .value_id
                .and_then(|id| self.indicators.presentation.unavailable_message(id))
                .map(str::to_owned)
            else {
                continue;
            };
            let position = Point::new(
                panel.plot.x + panel.plot.width * 0.5,
                panel.plot.y + panel.plot.height * 0.5,
            );

            frame.with_clip(panel.plot, |frame| {
                frame.fill_text(canvas::Text {
                    content,
                    position,
                    color: palette.background.base.text.scale_alpha(0.72),
                    size: TEXT_SIZE.into(),
                    align_x: iced::Alignment::Center.into(),
                    align_y: iced::Alignment::Center.into(),
                    font: style::MONO,
                    ..Default::default()
                });
            });
        }
    }

    pub(super) fn paint(
        &self,
        frame: &mut PaintInputs,
        scene: &Scene,
        palette: &Extended,
        generated_accents: &[iced::Color; ACCENT_COUNT],
        pixels: PixelGeometry,
        drawing_magnet: bool,
    ) {
        // the hovered chart publishes its time; the others draw a line at that time
        match scene.interaction.cursor {
            Some(cursor) => {
                super::sync::publish(scene.time_for_x_unit(cursor.x_unit).map(|t| t.as_u64()));
            }
            None => {
                if let Some(time) = super::sync::crosshair()
                    && let Some(unit) = scene.x_unit_for_time(exchange::UnixMs::new(time))
                {
                    let plot = scene.layout.regions.plot;
                    let x = plot.x + scene.map_x_plot(unit);
                    if x >= plot.x && x <= plot.x + plot.width {
                        let (width, width_phys) = pixels.quantized_stroke_width(1.0);
                        let gx = pixels.snap_x_for_stroke(x, width_phys);
                        frame.stroke(
                            &canvas::Path::line(
                                Point::new(gx, plot.y),
                                Point::new(gx, plot.y + plot.height),
                            ),
                            style::dashed_line_from_palette(palette)
                                .with_color(palette.background.base.text.scale_alpha(0.45))
                                .with_width(width),
                        );
                    }
                }
            }
        }
        if scene.interaction.readouts_visible()
            && let Some(cursor) = scene.interaction.cursor
        {
            let magnetic_anchor = drawing_magnet
                .then(|| self.drawing.primary_magnetic_drawing_anchor_at_cursor())
                .flatten();

            let line_color = palette.background.base.text.scale_alpha(0.35);
            let (crosshair_width, crosshair_width_phys) = pixels.quantized_stroke_width(1.0);

            let gx = pixels.snap_x_for_stroke(
                scene.layout.regions.plot.x + cursor.x_plot,
                crosshair_width_phys,
            );
            let panel_plot = scene
                .layout
                .panel(cursor.panel_index)
                .map(|panel| panel.plot)
                .unwrap_or(*scene.primary_plot());
            let panel_bounds = (
                scene.layout.regions.plot.y + panel_plot.y,
                scene.layout.regions.plot.y + panel_plot.y + panel_plot.height,
            );
            let crosshair_y = magnetic_anchor
                .and_then(|anchor| {
                    self.drawing
                        .y_overlay_for_value(anchor.panel_id, anchor.y_unit)
                })
                .unwrap_or(scene.layout.regions.plot.y + cursor.y_plot);
            let gy = pixels
                .snap_y_for_stroke(crosshair_y, crosshair_width_phys)
                .clamp(panel_bounds.0, panel_bounds.1);

            let stroke = style::dashed_line_from_palette(palette)
                .with_color(line_color)
                .with_width(crosshair_width);

            frame.stroke(
                &canvas::Path::line(
                    Point::new(gx, scene.layout.regions.plot.y),
                    Point::new(
                        gx,
                        scene.layout.regions.plot.y + scene.layout.regions.plot.height,
                    ),
                ),
                stroke,
            );

            if cursor.y_primary_unit.is_some() || cursor.y_indicator_unit.is_some() {
                frame.stroke(
                    &canvas::Path::line(
                        Point::new(scene.layout.regions.plot.x, gy),
                        Point::new(
                            scene.layout.regions.plot.x + scene.layout.regions.plot.width,
                            gy,
                        ),
                    ),
                    stroke,
                );
            }
        }

        self.fill_primary_series_end_labels(frame, scene, palette, generated_accents);
        self.fill_unavailable_indicator_messages(frame, scene, palette);
        self.fill_pine_tables(frame, scene, palette, generated_accents, pixels);
        self.fill_pine_tooltip(frame, scene, palette, generated_accents, pixels);
    }

    /// A Pine label's `tooltip` while the mouse is over the label.
    /// Pine tables of the price panel's indicators, above the candles and chart labels.
    fn fill_pine_tables(
        &self,
        frame: &mut PaintInputs,
        scene: &Scene,
        palette: &Extended,
        generated_accents: &[iced::Color; ACCENT_COUNT],
        pixels: PixelGeometry,
    ) {
        let Some(panel) = self
            .coordinates
            .composition
            .primary_panel_id()
            .and_then(|id| self.coordinates.composition.panel(id))
        else {
            return;
        };
        let marks = painting::marks::MarkRenderer {
            indicators: self.indicators,
            scene,
            palette,
            generated_accents,
            pixels,
        };
        let region = scene.layout.regions.plot;
        let primary = *scene.primary_plot();
        let plot = iced::Rectangle {
            x: region.x + primary.x,
            y: region.y + primary.y,
            ..primary
        };
        let mut seen = Vec::new();
        for layer in &panel.layers {
            let Some(output) = layer.source.indicator_output() else {
                continue;
            };
            if !layer.visible || seen.contains(&output.instance_id) {
                continue;
            }
            seen.push(output.instance_id);
            marks.draw_pine_tables(frame, output.instance_id, plot);
        }
    }

    fn fill_pine_tooltip(
        &self,
        frame: &mut PaintInputs,
        scene: &Scene,
        palette: &Extended,
        generated_accents: &[iced::Color; ACCENT_COUNT],
        pixels: PixelGeometry,
    ) {
        painting::pine::set_hover_group(None);
        let Some(cursor) = scene.interaction.cursor else {
            return;
        };
        if cursor.panel_index != scene.primary.panel_index {
            return;
        }
        let Some(panel) = self
            .coordinates
            .composition
            .primary_panel_id()
            .and_then(|id| self.coordinates.composition.panel(id))
        else {
            return;
        };
        let marks = painting::marks::MarkRenderer {
            indicators: self.indicators,
            scene,
            palette,
            generated_accents,
            pixels,
        };
        let anchor = scene
            .primary
            .series_percent_anchors
            .first()
            .copied()
            .flatten();
        // labels are painted in the plot region's coordinates, as the cursor is kept
        let at = Point::new(cursor.x_plot, cursor.y_plot);
        // a label with a group (Pine `label.set_group`) opens its boxes / lines on click
        let mut hover = None;
        let mut seen = Vec::new();
        for layer in &panel.layers {
            let Some(output) = layer.source.indicator_output() else {
                continue;
            };
            if !layer.visible || seen.contains(&output.instance_id) {
                continue;
            }
            seen.push(output.instance_id);
            if let Some(group) = marks.pine_label_group_at(
                output.instance_id,
                |value| scene.map_primary_plot_with_anchor(value, anchor),
                at,
            ) {
                hover = Some((output.instance_id, group));
                break;
            }
        }
        painting::pine::set_hover_group(hover);
        let mut seen = Vec::new();
        for layer in &panel.layers {
            let Some(output) = layer.source.indicator_output() else {
                continue;
            };
            if !layer.visible || seen.contains(&output.instance_id) {
                continue;
            }
            seen.push(output.instance_id);
            if let Some(text) = marks.pine_label_tooltip_at(
                output.instance_id,
                |value| scene.map_primary_plot_with_anchor(value, anchor),
                at,
            ) {
                let region = scene.layout.regions.plot;
                // its own layer: iced draws a layer's text after its shapes, so table text
                // painted earlier in this layer would print through the tooltip
                frame.with_clip(region, |frame| {
                    painting::pine::draw_pine_tooltip(
                        frame,
                        &text,
                        Point::new(region.x + cursor.x_plot, region.y + cursor.y_plot),
                        region,
                    );
                });
                return;
            }
        }
    }

    pub(super) fn axis_badge_inputs(
        &self,
        scene: &Scene,
        bounds: Rectangle,
        palette: &Extended,
        drawing_magnet: bool,
        pixels: PixelGeometry,
    ) -> AxisBadgeInputs {
        let interval = match self.coordinates.basis {
            Basis::Time(timeframe) => Some(timeframe),
            _ => None,
        };
        let mut timers = vec![None];
        if let Some(timeframe) = interval {
            timers.push(Some("00:00".to_owned()));
            // Longest bucket: a 31-day month for the calendar-month timeframe.
            let longest_ms = if timeframe == exchange::Timeframe::MN1 {
                31 * 86_400_000
            } else {
                timeframe.to_milliseconds().max(1)
            };
            let max_hours = (longest_ms / 1000) / 3600;
            if max_hours > 0 {
                for digits in 2..=max_hours.to_string().len().max(2) {
                    timers.push(Some(format!("{}:00:00", "0".repeat(digits))));
                }
            }
        }
        let variants = timers
            .into_iter()
            .map(|timer| {
                self.prepare_countdown_variant(
                    scene,
                    bounds,
                    palette,
                    drawing_magnet,
                    pixels,
                    timer.as_deref(),
                )
            })
            .collect();
        let trading_day = self
            .coordinates
            .series
            .first()
            .map(|series| series.ticker_info.exchange().trading_day())
            .unwrap_or_default();
        AxisBadgeInputs {
            interval,
            trading_day,
            variants,
        }
    }

    fn prepare_countdown_variant(
        &self,
        scene: &Scene,
        bounds: Rectangle,
        palette: &Extended,
        drawing_magnet: bool,
        pixels: PixelGeometry,
        timer_text: Option<&str>,
    ) -> CountdownVariant {
        let mut live_price = PreparedChrome::new(bounds);
        let mut cursor_price = PreparedChrome::new(bounds);
        let mut other = PreparedChrome::new(bounds);
        let frame = &mut other;
        let mut badge_filter = AxisBadgeFilter::default();

        if scene.interaction.readouts_visible()
            && let Some(cursor) = scene.interaction.cursor
        {
            let magnetic_anchor = drawing_magnet
                .then(|| self.drawing.primary_magnetic_drawing_anchor_at_cursor())
                .flatten();
            let gy = magnetic_anchor
                .and_then(|anchor| {
                    self.drawing
                        .y_overlay_for_value(anchor.panel_id, anchor.y_unit)
                })
                .unwrap_or(scene.layout.regions.plot.y + cursor.y_plot);

            if let Some(y_text) = magnetic_anchor
                .map(|anchor| anchor.y_unit)
                .or(cursor.y_primary_unit)
                .map(|primary_unit| {
                    let value_scale = self.coordinates.panel_value_scale(cursor.panel_index);
                    let primary_value = value_scale.unit_to_value_f32(primary_unit);
                    scene.format_primary_cursor_label(primary_value)
                })
                .or_else(|| {
                    cursor.y_indicator_unit.map(|indicator_unit| {
                        let value_scale = self.coordinates.panel_value_scale(cursor.panel_index);
                        let indicator_value = value_scale.unit_to_value(indicator_unit);
                        self.coordinates.format_panel_axis_value(
                            cursor.panel_index,
                            indicator_value,
                            0.01,
                        )
                    })
                })
            {
                let y_badge_bounds = self
                    .drawing
                    .panel_plot_bounds_in_overlay(cursor.panel_index)
                    .unwrap_or_else(|| self.drawing.plot_bounds_in_overlay());
                self.drawing.draw_y_axis_badge(
                    &mut cursor_price,
                    palette,
                    gy,
                    &y_text,
                    y_badge_bounds,
                    &mut badge_filter,
                );
            }

            let x_text = self.format_x_crosshair_label(scene.x.axis, cursor.x_unit);
            self.drawing.draw_x_axis_badge(
                frame,
                palette,
                pixels.snap_x_to_cell(scene.layout.regions.plot.x + cursor.x_plot),
                &x_text,
                &mut badge_filter,
            );
        }

        // Keep both price badges at their coordinates. The cursor paints above live price.
        let timer = self.fill_last_price_axis_badge(
            &mut live_price,
            scene,
            palette,
            &mut badge_filter,
            timer_text,
        );

        self.drawing
            .fill_active_drawing_axis_labels(frame, palette, &mut badge_filter, pixels);
        self.drawing
            .fill_alert_line_badges(frame, &mut badge_filter);
        self.drawing
            .fill_horizontal_line_badges(frame, palette, &mut badge_filter);
        CountdownVariant {
            timer_length: timer_text.map_or(0, str::len),
            other,
            live_price,
            cursor_price,
            timer,
        }
    }

    pub(super) fn fill_last_price_axis_badge(
        &self,
        frame: &mut PreparedChrome,
        scene: &Scene,
        palette: &Extended,
        filter: &mut AxisBadgeFilter,
        timer_text: Option<&str>,
    ) -> Option<canvas::Text> {
        let base_series = self.coordinates.series.first()?;
        let last_point = base_series.latest_point()?;
        let last_bar = last_point.kline;
        let panel_bounds = self
            .drawing
            .panel_plot_bounds_in_overlay(scene.primary.panel_index)?;

        let last_price = if matches!(self.coordinates.basis, Basis::Event(_)) {
            base_series.latest_trade_price().unwrap_or(last_bar.close)
        } else {
            last_bar.close
        }
        .to_f32_lossy();
        let y = scene.layout.regions.plot.y
            + scene.map_primary_plot_with_anchor_f32(
                last_price,
                scene
                    .primary
                    .series_percent_anchors
                    .first()
                    .copied()
                    .flatten(),
            );
        let color = if last_bar.close >= last_bar.open {
            palette.success.base.color
        } else {
            palette.danger.base.color
        };
        let price = scene.format_primary_cursor_label(last_price);
        let text = if self.point_figure_close_source {
            format!("Close {price}")
        } else {
            price
        };
        let value_text_color = if timer_text.is_some() {
            if palette.is_dark {
                iced::Color::BLACK
            } else {
                iced::Color::WHITE
            }
        } else {
            palette.primary.strong.text
        };
        let timer_text_color = if palette.is_dark {
            iced::Color::BLACK.scale_alpha(0.8)
        } else {
            iced::Color::WHITE.scale_alpha(0.8)
        };

        self.drawing.draw_y_axis_badge_with_timer(
            frame,
            y,
            &text,
            timer_text,
            panel_bounds,
            color,
            value_text_color,
            timer_text_color,
            filter,
        )
    }

    fn fill_primary_series_end_labels(
        &self,
        frame: &mut PaintInputs,
        scene: &Scene,
        palette: &Extended,
        generated_accents: &[iced::Color; ACCENT_COUNT],
    ) {
        let scale = self.price_readability.scale();
        let size = TEXT_SIZE * scale;
        for (index, label_y) in self.series_end_label_positions(scene) {
            let Some(series) = self.coordinates.series.get(index) else {
                continue;
            };
            let Some(bar) = series.bar_at_or_before_unit(scene.x.axis, scene.x.max_unit) else {
                continue;
            };
            let color = iced::Color {
                a: 1.0,
                ..painting::series_line_color(series, palette, generated_accents)
            };
            let fallback = if data::config::theme::is_dark(color) {
                iced::Color::WHITE
            } else {
                iced::Color::BLACK
            };
            let text_color = super::readable_foreground(self.price_readability, fallback, color);
            let anchor = scene
                .primary
                .series_percent_anchors
                .get(index)
                .copied()
                .flatten();
            let value = anchor
                .filter(|anchor| anchor.abs() > f32::EPSILON)
                .map(|anchor| {
                    format!(
                        "{:+.2}%",
                        ((bar.close.to_f32_lossy() / anchor) - 1.0) * 100.0
                    )
                })
                .unwrap_or_else(|| scene.format_primary_cursor_label(bar.close.to_f32_lossy()));
            let label_height = size + 4.0;
            let value_rect = scene.layout.y_axis_badge_bounds(
                label_y - label_height * 0.5,
                label_height,
                value.chars().count() as f32 * CHAR_W * scale,
            );
            let label = series_display_name(series);
            let label_width = label.chars().count() as f32 * CHAR_W * scale + 8.0;
            let rect = Rectangle {
                x: value_rect.x - label_width,
                y: value_rect.y,
                width: label_width,
                height: label_height,
            };

            frame.fill_rectangle(rect.position(), rect.size(), color);
            frame.fill_text(canvas::Text {
                content: label,
                position: Point::new(rect.x + 4.0, label_y),
                color: text_color,
                size: size.into(),
                align_x: iced::Alignment::Start.into(),
                align_y: iced::Alignment::Center.into(),
                font: style::MONO,
                ..Default::default()
            });

            frame.fill_rectangle(value_rect.position(), value_rect.size(), color);
            frame.fill_text(canvas::Text {
                content: value,
                position: Point::new(value_rect.x + Y_AXIS_LABEL_LEFT_INSET, label_y),
                color: text_color,
                size: size.into(),
                align_x: iced::Alignment::Start.into(),
                align_y: iced::Alignment::Center.into(),
                font: style::MONO,
                ..Default::default()
            });
        }
    }

    pub(super) fn series_end_label_positions(&self, scene: &Scene) -> Vec<(usize, f32)> {
        if self.coordinates.series.len() < 2 {
            return Vec::new();
        }

        let primary_plot = scene.primary_plot();
        let plot_origin = scene.layout.regions.plot;
        let min_y = plot_origin.y + primary_plot.y;
        let max_y = min_y + primary_plot.height;
        let desired = self
            .coordinates
            .series
            .iter()
            .enumerate()
            .skip(1)
            .filter_map(|(index, series)| {
                if !self
                    .coordinates
                    .series_participates_in_primary_plot(series.ticker_info)
                {
                    return None;
                }
                let bar = series.bar_at_or_before_unit(scene.x.axis, scene.x.max_unit)?;
                let anchor = scene
                    .primary
                    .series_percent_anchors
                    .get(index)
                    .copied()
                    .flatten();
                let y = (plot_origin.y
                    + scene.map_primary_plot_with_anchor_f32(bar.close.to_f32_lossy(), anchor))
                .clamp(min_y, max_y);

                Some((index, y))
            })
            .collect::<Vec<_>>();
        let desired_centers: Vec<f32> = desired.iter().map(|(_, y)| *y).collect();
        let placements = place_non_overlapping_labels(
            &desired_centers,
            min_y,
            max_y,
            TEXT_SIZE * self.price_readability.scale() + 4.0,
            SERIES_END_LABEL_GAP,
        );

        desired
            .into_iter()
            .zip(placements)
            .filter_map(|((index, _), placement)| placement.map(|y| (index, y)))
            .collect()
    }

    fn format_x_crosshair_label(&self, x_axis: XAxis, unit: i64) -> String {
        match x_axis {
            XAxis::Time { .. } => x_axis.time_from_unit(unit).map_or_else(
                || unit.to_string(),
                |ts| {
                    self.coordinates
                        .timezone
                        .format_with_kind(
                            ts.as_u64() as i64,
                            data::config::timezone::TimeLabelKind::Crosshair { show_millis: false },
                        )
                        .unwrap_or_else(|| ts.as_u64().to_string())
                },
            ),
            XAxis::Tick { .. } => self
                .coordinates
                .tick_time_for_unit(x_axis, unit)
                .and_then(|time| {
                    self.coordinates.timezone.format_with_kind(
                        time.as_u64() as i64,
                        data::config::timezone::TimeLabelKind::Crosshair {
                            show_millis: !matches!(
                                self.coordinates.basis,
                                Basis::Event(data::aggr::EventBars::PointAndFigure { .. })
                            ),
                        },
                    )
                })
                .unwrap_or_else(|| self.coordinates.format_x_label(x_axis, unit, 1)),
        }
    }

    pub(super) fn paint_last_price_line(
        &self,
        frame: &mut PaintInputs,
        scene: &Scene,
        palette: &Extended,
    ) {
        let Some(base_series) = self.coordinates.series.first() else {
            return;
        };
        let Some(last_point) = base_series.latest_point() else {
            return;
        };
        let last_bar = last_point.kline;

        let last_price = if matches!(self.coordinates.basis, Basis::Event(_)) {
            base_series.latest_trade_price().unwrap_or(last_bar.close)
        } else {
            last_bar.close
        }
        .to_f32_lossy();
        let y = scene.map_primary_plot_with_anchor_f32(
            last_price,
            scene
                .primary
                .series_percent_anchors
                .first()
                .copied()
                .flatten(),
        );
        let color = if last_bar.close >= last_bar.open {
            palette.success.base.color
        } else {
            palette.danger.base.color
        };
        let stroke = canvas::Stroke {
            width: 1.0,
            line_dash: canvas::LineDash {
                segments: &[2.0, 2.0],
                offset: 4,
            },
            ..Default::default()
        }
        .with_color(color.scale_alpha(0.5));
        let primary_plot = scene.primary_plot();

        frame.with_clip(*primary_plot, |frame| {
            frame.stroke(
                &canvas::Path::line(
                    Point::new(primary_plot.x, y),
                    Point::new(primary_plot.x + primary_plot.width, y),
                ),
                stroke,
            );
        });
    }
}
