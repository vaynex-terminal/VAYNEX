use crate::widget::chart::kline::TEXT_SIZE;
use crate::widget::chart::kline::composition::{BarMode, HistogramMode};
use crate::widget::chart::kline::composition::{MarkKind, PanelValueId};
use crate::widget::chart::kline::painting::{PaintInputs, PixelGeometry};
use crate::widget::chart::kline::presentation::IndicatorView;
use crate::widget::chart::kline::presentation::{IndicatorBarValues, ResolvedIndicatorLayer};
use crate::widget::chart::kline::presentation::{
    IndicatorLinePointStatus, IndicatorLineTraversal, OverlayChannelSpec,
};
use crate::widget::chart::kline::scene::{IndicatorPanelScene, Scene};
use crate::{
    style,
    widget::chart::kline::{labels, painting},
};
use data::chart::kline::series::KlineSeries;
use data::chart::kline::{
    IndicatorFillGeometry, IndicatorFillSpec, IndicatorInputSource, IndicatorOutputRef,
    LineStrokeStyle, OutputValue, TableColumnColor, TableColumnFormat,
};
use data::chart::kline::{PointFigureDisplay, PriceChartType};
use data::config::theme::ACCENT_COUNT;
use data::config::theme::ThemeColorRole;
use data::util::abbr_large_numbers;
use exchange::unit::price::Price;
use iced::theme::palette::Extended;
use iced::widget::canvas;
use iced::{Point, Rectangle, Size};
use rustc_hash::FxHashSet;
use std::collections::BTreeMap;

pub(in crate::widget::chart::kline) const LIVE_LEVEL_LEAD_BARS: f32 = 8.0;
pub(in crate::widget::chart::kline) const ZONE_LABEL_GAP: f32 = 6.0;

pub(in crate::widget::chart::kline) fn live_zone_endpoint(latest_x: f32, bar_spacing: f32) -> f32 {
    latest_x + (LIVE_LEVEL_LEAD_BARS * bar_spacing.max(1.0)).clamp(30.0, 140.0)
}

const TABLE_TEXT_MIN_COLUMN_WIDTH_PX: f32 = 48.0;
const TABLE_TEXT_MIN_ROW_HEIGHT_PX: f32 = 9.0;
const TABLE_TEXT_MIN_SIZE_PX: f32 = 8.0;
const TABLE_CELL_INSET_PX: f32 = 1.0;

const INDICATOR_MARKER_TEXT_SIZE_PX: f32 = 8.0;

/// Chart x units are one bucket apart for adjacent bars, including calendar timeframes.
pub(in crate::widget::chart::kline) fn chart_units_have_gap(previous: i64, current: i64) -> bool {
    previous.abs_diff(current) > 1
}

const DASHED_LINE_SEGMENTS: [f32; 2] = [8.0, 5.0];
const DOTTED_LINE_SEGMENTS: [f32; 2] = [1.0, 4.0];

#[derive(Debug, Clone, Copy)]
struct BandPoint {
    upper: Point,
    lower: Point,
}

#[derive(Debug)]
struct BandSegment {
    points: Vec<BandPoint>,
    style_by: Option<bool>,
}

#[derive(Debug)]
struct IndicatorLineRun {
    points: Vec<Point>,
    color: iced::Color,
}

pub struct MarkRenderer<'a> {
    pub indicators: IndicatorView<'a>,
    pub scene: &'a Scene,
    pub palette: &'a Extended,
    pub generated_accents: &'a [iced::Color; ACCENT_COUNT],
    pub pixels: PixelGeometry,
}

impl MarkRenderer<'_> {
    /// Paints at the indicator's own opacity while the returned scope lives.
    fn indicator_alpha(&self, value_id: PanelValueId) -> painting::AlphaScope {
        painting::AlphaScope::percent(self.indicators.indicator_opacity(value_id))
    }

    pub fn draw_indicator_bars(
        &self,
        frame: &mut PaintInputs,
        panel_index: usize,
        output_layers: &[ResolvedIndicatorLayer],
        indicator_width_phys: i32,
    ) {
        let scene = self.scene;
        let pixels = self.pixels;
        let palette = self.palette;
        let generated_accents = self.generated_accents;
        let in_visible_range = |unit| unit >= scene.x.min_unit && unit <= scene.x.max_unit;
        scene.for_each_bar(
            self.indicators.series,
            |series_index, bar_index, series, x_unit, _bar| {
                if series_index != 0 || !in_visible_range(x_unit) {
                    return;
                }

                let x_plot = scene.map_x_plot(x_unit);
                let layer_count = output_layers.len();
                let layer_width_phys = (indicator_width_phys / layer_count as i32).max(1);
                let layer_width = pixels.logical_width_from_physical(layer_width_phys);
                for (layer_index, layer) in output_layers.iter().enumerate() {
                    let _alpha = self.indicator_alpha(layer.base_output.instance_id);
                    let Some(values) = self
                        .indicators
                        .indicator_layer_values_at(series, layer, bar_index)
                    else {
                        continue;
                    };
                    let slot_offset = (layer_index as f32 + 0.5) - (layer_count as f32 * 0.5);
                    let layer_center = x_plot + slot_offset * layer_width;
                    let layer_left = pixels.centered_left(layer_center, layer_width_phys);
                    let bar_output = &layer.presentation_output;
                    let Some(y_indicator_baseline) = self
                        .map_indicator_plot_for_output(panel_index, &layer.base_output, 0.0)
                        .or_else(|| scene.indicator_panel_bottom(panel_index))
                    else {
                        continue;
                    };

                    match values {
                        IndicatorBarValues::SignedOverlay {
                            background_value,
                            signed_value,
                        } => {
                            let Some(y_base) = self.map_indicator_plot_for_output(
                                panel_index,
                                &layer.base_output,
                                background_value,
                            ) else {
                                continue;
                            };
                            let base = pixels.snapped_y_span(y_base, y_indicator_baseline);
                            let base_top = base.start;
                            let base_height = base.size;
                            let base_size = Size::new(layer_width, base_height);
                            let base_origin = Point::new(layer_left, base_top);
                            let overlay_output = bar_output;
                            let color_slot = self.indicators.style_slot_for_output(
                                layer.base_output.instance_id,
                                overlay_output.channel_id.as_str(),
                                Some(signed_value >= 0.0),
                                self.indicators
                                    .indicator_style_slot_for_output(overlay_output),
                            );
                            let color = self.indicators.indicator_color(
                                Some(layer.base_output.instance_id),
                                color_slot,
                                palette,
                                generated_accents,
                            );
                            frame.fill_rectangle(base_origin, base_size, color.scale_alpha(0.3));

                            if signed_value.abs() > 0.0
                                && let Some(y_overlay) = self.map_indicator_plot_for_output(
                                    panel_index,
                                    overlay_output,
                                    signed_value.abs(),
                                )
                            {
                                let overlay =
                                    pixels.snapped_y_span(y_overlay, y_indicator_baseline);
                                frame.fill_rectangle(
                                    Point::new(layer_left, overlay.start),
                                    Size::new(layer_width, overlay.size),
                                    color,
                                );
                            }
                            if let Some((outline_color, outline_width, outline_style)) =
                                self.indicators.indicator_highlight_style_for_mark_at(
                                    series,
                                    bar_index,
                                    overlay_output,
                                    layer.mark,
                                    palette,
                                    generated_accents,
                                )
                            {
                                draw_indicator_bar_outline(
                                    frame,
                                    base_origin,
                                    base_size,
                                    outline_color,
                                    outline_width,
                                    outline_style,
                                );
                            }
                        }
                        IndicatorBarValues::Plain { value } => {
                            let Some(y_base) = self.map_indicator_plot_for_output(
                                panel_index,
                                &layer.base_output,
                                value,
                            ) else {
                                continue;
                            };
                            let base = pixels.snapped_y_span(y_base, y_indicator_baseline);
                            let base_top = base.start;
                            let base_height = base.size;
                            let base_size = Size::new(layer_width, base_height);
                            let base_origin = Point::new(layer_left, base_top);
                            let color = self.indicators.indicator_color_for_output_at(
                                series,
                                bar_index,
                                &layer.base_output,
                                Some(MarkKind::Bar(BarMode::Histogram(HistogramMode::Plain))),
                                "bars",
                                ThemeColorRole::Neutral,
                                palette,
                                generated_accents,
                            );
                            frame.fill_rectangle(base_origin, base_size, color.scale_alpha(0.5));
                            if let Some((outline_color, outline_width, outline_style)) =
                                self.indicators.indicator_highlight_style_for_mark_at(
                                    series,
                                    bar_index,
                                    bar_output,
                                    layer.mark,
                                    palette,
                                    generated_accents,
                                )
                            {
                                draw_indicator_bar_outline(
                                    frame,
                                    base_origin,
                                    base_size,
                                    outline_color,
                                    outline_width,
                                    outline_style,
                                );
                            }
                        }
                    }
                }
            },
        );
    }

    pub fn draw_candles(
        &self,
        frame: &mut PaintInputs,
        map_y: impl Fn(f32) -> f32,
        color_for: impl Fn(bool) -> iced::Color,
        kind: PriceChartType,
        point_figure_display: PointFigureDisplay,
    ) {
        let scene = self.scene;
        let pixels = self.pixels;
        let (standard_width, wick_width_phys) =
            candlestick_widths(scene.logical_bar_spacing(), pixels);
        let wick_width = pixels.logical_width_from_physical(wick_width_phys);
        let visible = |x| x >= scene.x.min_unit && x <= scene.x.max_unit;
        let mut max_volume = 0.0f32;
        if kind == PriceChartType::VolumeCandles {
            scene.for_each_bar(self.indicators.series, |series, _, _, x, point| {
                if series == 0 && visible(x) {
                    max_volume = max_volume.max(point.kline.volume.total().to_f32_lossy());
                }
            });
        }
        let mut heikin = None;
        scene.for_each_bar(
            self.indicators.series,
            |index, point_index, series, x, point| {
                if index != 0
                    || (!visible(x)
                        && (kind != PriceChartType::HeikinAshi
                            || x < scene.x.min_unit.saturating_sub(32)
                            || x > scene.x.max_unit))
                {
                    return;
                }
                let bar = point.kline;
                let (mut open, mut high, mut low, mut close) = (
                    bar.open.to_f32_lossy(),
                    bar.high.to_f32_lossy(),
                    bar.low.to_f32_lossy(),
                    bar.close.to_f32_lossy(),
                );
                if kind == PriceChartType::HeikinAshi {
                    if heikin.is_none() {
                        for earlier in point_index.saturating_sub(32)..point_index {
                            let Some(bar) = series.point_at(earlier).map(|point| point.kline)
                            else {
                                continue;
                            };
                            let raw_o = bar.open.to_f32_lossy();
                            let raw_c = bar.close.to_f32_lossy();
                            let c =
                                (raw_o + raw_c + bar.high.to_f32_lossy() + bar.low.to_f32_lossy())
                                    * 0.25;
                            let o = heikin.map_or((raw_o + raw_c) * 0.5, |(o, c)| (o + c) * 0.5);
                            heikin = Some((o, c));
                        }
                    }
                    let next_close = (open + high + low + close) * 0.25;
                    let next_open = heikin.map_or((open + close) * 0.5, |(o, c)| (o + c) * 0.5);
                    heikin = Some((next_open, next_close));
                    open = next_open;
                    close = next_close;
                    high = high.max(open).max(close);
                    low = low.min(open).min(close);
                    if !visible(x) {
                        return;
                    }
                }

                let x_plot = scene.map_x_plot(x);
                let color = color_for(close >= open);
                let body = pixels.snapped_y_span(map_y(open), map_y(close));
                let wick = pixels.snapped_y_span(map_y(high), map_y(low));
                let wick_left = pixels.centered_left(x_plot, wick_width_phys);
                let width = if kind == PriceChartType::VolumeCandles && max_volume > 0.0 {
                    let ratio = (bar.volume.total().to_f32_lossy() / max_volume).clamp(0.0, 1.0);
                    ((0.2 + 0.8 * ratio.sqrt()) * standard_width as f32)
                        .round()
                        .max(1.0) as i32
                } else {
                    standard_width
                };
                let left = pixels.centered_left(x_plot, width);
                let width = pixels.logical_width_from_physical(width);
                if kind == PriceChartType::PointAndFigure {
                    let data::chart::Basis::Event(data::aggr::EventBars::PointAndFigure {
                        ticks,
                        ..
                    }) = series.basis()
                    else {
                        return;
                    };
                    let step_units = Price::min_tick_units(series.ticker_info.min_ticksize)
                        .saturating_mul(i64::from(ticks.max(1)));
                    let low_units = bar.low.units;
                    let levels = bar.high.units.saturating_sub(low_units) / step_units;
                    let step = Price::from_units(step_units).to_f32_lossy();
                    let step_y = (map_y(low + step) - map_y(low)).abs();
                    let display = point_figure_display;
                    if levels == 0 && bar.open == bar.close {
                        let dot = width.clamp(2.0, 5.0);
                        frame.fill_rectangle(
                            Point::new(x_plot - dot / 2.0, map_y(low) - dot / 2.0),
                            Size::new(dot, dot),
                            self.palette.background.base.text.scale_alpha(0.65),
                        );
                        return;
                    }
                    if display == PointFigureDisplay::Columns {
                        let column_width = (width * 0.54).clamp(1.0, 14.0);
                        let half_box = (step_y * 0.5).clamp(0.0, 8.0);
                        frame.fill_rectangle(
                            Point::new(x_plot - column_width / 2.0, wick.start - half_box),
                            Size::new(column_width, wick.size + 2.0 * half_box),
                            color,
                        );
                        return;
                    }
                    let readable_cell = if display == PointFigureDisplay::Symbols {
                        4.0
                    } else {
                        7.0
                    };
                    let usable_cell = width.min(step_y);
                    let radius = if usable_cell >= readable_cell {
                        (usable_cell * 0.41).min(11.0)
                    } else {
                        (width * 0.38).clamp(0.35, 3.0)
                    };
                    let min_gap = if usable_cell >= readable_cell {
                        (2.0 * radius + 0.5).min(step_y)
                    } else {
                        (2.0 * radius + 1.5).max(readable_cell)
                    };
                    for level in point_figure_symbol_levels(levels, step_y, min_gap, close >= open)
                    {
                        let price = Price::from_units(
                            low_units.saturating_add(level.saturating_mul(step_units)),
                        );
                        let y = map_y(price.to_f32_lossy());
                        let shape = if close >= open {
                            canvas::Path::new(|p| {
                                p.move_to(Point::new(x_plot - radius, y - radius));
                                p.line_to(Point::new(x_plot + radius, y + radius));
                                p.move_to(Point::new(x_plot - radius, y + radius));
                                p.line_to(Point::new(x_plot + radius, y - radius));
                            })
                        } else {
                            canvas::Path::circle(Point::new(x_plot, y), radius)
                        };
                        frame.stroke(
                            &shape,
                            canvas::Stroke::default()
                                .with_width((radius * 0.28).clamp(0.55, 2.0))
                                .with_color(color),
                        );
                    }
                    return;
                }
                if matches!(kind, PriceChartType::Bars | PriceChartType::HighLow) {
                    frame.fill_rectangle(
                        Point::new(wick_left, wick.start),
                        Size::new(wick_width, wick.size),
                        color,
                    );
                    if kind == PriceChartType::Bars {
                        let half = (width * 0.5).max(wick_width);
                        frame.fill_rectangle(
                            Point::new(x_plot - half, map_y(open)),
                            Size::new(half, wick_width),
                            color,
                        );
                        frame.fill_rectangle(
                            Point::new(x_plot, map_y(close)),
                            Size::new(half, wick_width),
                            color,
                        );
                    }
                    return;
                }

                if kind == PriceChartType::HollowCandles && close > open && width > 2.0 * wick_width
                {
                    let upper = pixels.snapped_y_span(map_y(high), map_y(close));
                    let lower = pixels.snapped_y_span(map_y(open), map_y(low));
                    for span in [upper, lower] {
                        frame.fill_rectangle(
                            Point::new(wick_left, span.start),
                            Size::new(wick_width, span.size),
                            color,
                        );
                    }
                    frame.stroke(
                        &canvas::Path::rectangle(
                            Point::new(left, body.start),
                            Size::new(width, body.size),
                        ),
                        canvas::Stroke::default()
                            .with_width(wick_width)
                            .with_color(color),
                    );
                } else {
                    frame.fill_rectangle(
                        Point::new(left, body.start),
                        Size::new(width, body.size),
                        color,
                    );
                    frame.fill_rectangle(
                        Point::new(wick_left, wick.start),
                        Size::new(wick_width, wick.size),
                        color.scale_alpha(0.85),
                    );
                }
            },
        );
    }

    pub fn draw_series_line(
        &self,
        frame: &mut PaintInputs,
        series_index: usize,
        kind: PriceChartType,
    ) {
        let scene = self.scene;
        let pixels = self.pixels;
        let palette = self.palette;
        let generated_accents = self.generated_accents;
        let in_visible_range = |unit| unit >= scene.x.min_unit && unit <= scene.x.max_unit;
        let is_base_series = series_index == 0;
        let (line_width, line_width_phys) = pixels
            .quantized_stroke_width(f32::from(self.indicators.series[series_index].line_width()));
        let mut point_count = 0usize;
        let mut first_point = None;
        let mut has_distinct_point = false;
        let mut previous_point: Option<Point> = None;
        let mut previous_unit = None;
        let mut decorated = Vec::new();

        let path = canvas::Path::new(|builder| {
            scene.for_each_bar(
                self.indicators.series,
                |iter_series_index, _, _series, x_unit, bar| {
                    if iter_series_index != series_index || !in_visible_range(x_unit) {
                        return;
                    }

                    let is_base_series = iter_series_index == 0;
                    if is_base_series && !scene.primary.mark.is_line_like() {
                        return;
                    }

                    let series_anchor = scene
                        .primary
                        .series_percent_anchors
                        .get(iter_series_index)
                        .copied()
                        .flatten();
                    let point = Point::new(
                        pixels.snap_x_for_stroke(scene.map_x_plot(x_unit), line_width_phys),
                        pixels.snap_y_for_stroke(
                            scene.map_primary_plot_with_anchor_f32(
                                bar.kline.close.to_f32_lossy(),
                                series_anchor,
                            ),
                            line_width_phys,
                        ),
                    );

                    if let Some(first_point) = first_point {
                        has_distinct_point |= first_point != point;
                    } else {
                        first_point = Some(point);
                    }
                    if previous_unit.is_some_and(|unit| chart_units_have_gap(unit, x_unit)) {
                        previous_point = None;
                    }
                    if let Some(previous) = previous_point {
                        if is_base_series && kind == PriceChartType::StepLine {
                            builder.line_to(Point::new(point.x, previous.y));
                        }
                        builder.line_to(point);
                    } else {
                        builder.move_to(point);
                    }
                    if is_base_series
                        && !matches!(kind, PriceChartType::Line | PriceChartType::StepLine)
                    {
                        let map = |price: Price| {
                            scene.map_primary_plot_with_anchor_f32(
                                price.to_f32_lossy(),
                                series_anchor,
                            )
                        };
                        decorated.push((
                            point,
                            map(bar.kline.high),
                            map(bar.kline.low),
                            bar.kline.close >= bar.kline.open,
                            x_unit,
                        ));
                    }
                    previous_point = Some(point);
                    previous_unit = Some(x_unit);
                    point_count += 1;
                },
            );
        });

        let line_color = painting::series_line_color(
            &self.indicators.series[series_index],
            palette,
            generated_accents,
        )
        .scale_alpha(if is_base_series { 0.85 } else { 0.96 });
        if is_base_series && !decorated.is_empty() {
            let bottom = scene.primary_plot().y + scene.primary_plot().height;
            let reference = self.indicators.series[series_index].first_point().map_or(
                decorated[0].0.y,
                |bar| {
                    scene.map_primary_plot_with_anchor_f32(
                        bar.kline.close.to_f32_lossy(),
                        scene
                            .primary
                            .series_percent_anchors
                            .first()
                            .copied()
                            .flatten(),
                    )
                },
            );
            match kind {
                PriceChartType::LineWithMarkers => {
                    for (point, ..) in &decorated {
                        frame.fill(&canvas::Path::circle(*point, 2.1), line_color);
                    }
                }
                PriceChartType::Columns => {
                    let width = (scene.logical_bar_spacing() * 0.66).max(1.0);
                    for (point, _, _, buy, _) in &decorated {
                        let color = if *buy {
                            palette.success.base.color
                        } else {
                            palette.danger.base.color
                        };
                        let span = pixels.snapped_y_span(point.y, bottom);
                        frame.fill_rectangle(
                            Point::new(point.x - width * 0.5, span.start),
                            Size::new(width, span.size),
                            color.scale_alpha(0.62),
                        );
                    }
                    return;
                }
                PriceChartType::Area | PriceChartType::HlcArea | PriceChartType::Baseline => {
                    for run in decorated.chunk_by(|a, b| !chart_units_have_gap(a.4, b.4)) {
                        if run.len() < 2 {
                            continue;
                        }
                        if kind == PriceChartType::Baseline {
                            let reference_line = canvas::Path::line(
                                Point::new(run[0].0.x, reference),
                                Point::new(run[run.len() - 1].0.x, reference),
                            );
                            frame.stroke(
                                &reference_line,
                                canvas::Stroke::default().with_color(line_color.scale_alpha(0.4)),
                            );
                            for bars in run.windows(2) {
                                let [a, b] = [bars[0].0, bars[1].0];
                                let fill_segment = |frame: &mut PaintInputs, a: Point, b: Point| {
                                    let color = if (a.y + b.y) * 0.5 < reference {
                                        palette.success.base.color
                                    } else {
                                        palette.danger.base.color
                                    };
                                    let fill = canvas::Path::new(|p| {
                                        p.move_to(Point::new(a.x, reference));
                                        p.line_to(a);
                                        p.line_to(b);
                                        p.line_to(Point::new(b.x, reference));
                                        p.close();
                                    });
                                    frame.fill(&fill, color.scale_alpha(0.24));
                                };
                                if (a.y - reference) * (b.y - reference) < 0.0 {
                                    let t = (reference - a.y) / (b.y - a.y);
                                    let crossing = Point::new(a.x + (b.x - a.x) * t, reference);
                                    fill_segment(frame, a, crossing);
                                    fill_segment(frame, crossing, b);
                                } else {
                                    fill_segment(frame, a, b);
                                }
                            }
                        } else {
                            let hlc = kind == PriceChartType::HlcArea;
                            let fill = canvas::Path::new(|p| {
                                let first = run[0];
                                p.move_to(Point::new(
                                    first.0.x,
                                    if hlc { first.1 } else { first.0.y },
                                ));
                                for (point, high, ..) in &run[1..] {
                                    p.line_to(Point::new(
                                        point.x,
                                        if hlc { *high } else { point.y },
                                    ));
                                }
                                for (point, _, low, _, _) in run.iter().rev() {
                                    p.line_to(Point::new(point.x, if hlc { *low } else { bottom }));
                                }
                                p.close();
                            });
                            frame.fill(&fill, line_color.scale_alpha(0.20));
                        }
                    }
                }
                _ => {}
            }
        }

        if point_count < 2 {
            return;
        }
        if !has_distinct_point {
            if let Some(point) = first_point {
                fill_minimum_mark(frame, point, line_color, pixels);
            }
            return;
        }

        frame.stroke(
            &path,
            indicator_line_stroke(
                line_width,
                self.indicators.series[series_index].stroke_style(),
                line_color,
            ),
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_line(
        &self,
        frame: &mut PaintInputs,
        value_id: PanelValueId,
        output: &IndicatorOutputRef,
        channel: &OverlayChannelSpec<'_>,
        mark: MarkKind,
        required_input: Option<IndicatorInputSource>,
        plot: Rectangle,
        map_y: impl Fn(f64) -> Option<f32>,
        baseline: f32,
        color_at: impl Fn(&KlineSeries, usize) -> iced::Color,
    ) {
        let _alpha = self.indicator_alpha(value_id);
        let pixels = self.pixels;
        let scene = self.scene;
        let (channel_line_width, channel_line_width_phys) = pixels.quantized_stroke_width(
            self.indicators
                .indicator_line_width_for_output(Some(value_id), Some(output), channel),
        );
        let bridge_sparse_values = mark == MarkKind::Segment;
        let source_channel = channel.source;
        let mut line_runs = Vec::<IndicatorLineRun>::new();
        let mut previous_point: Option<Point> = None;
        let mut previous_value: Option<f64> = None;
        let mut previous_side_of_close: Option<f64> = None;
        let mut previous_unit = None;
        let traversal = if bridge_sparse_values {
            IndicatorLineTraversal::SegmentWithNeighbors
        } else {
            IndicatorLineTraversal::VisibleWithNeighbors
        };
        self.indicators
            .for_each_scene_indicator_line_output_index_for_channel(
                scene,
                value_id,
                source_channel,
                traversal,
                |series, source_index, x_unit| {
                    if !self.indicators.indicator_input_available_at(
                        series,
                        source_index,
                        required_input,
                    ) {
                        previous_point = None;
                        previous_value = None;
                        return IndicatorLinePointStatus::Break;
                    }
                    let Some(value) = self
                        .indicators
                        .indicator_raw_output_value_for_series_at_channel(
                            series,
                            value_id,
                            source_channel,
                            source_index,
                        )
                        .and_then(OutputValue::as_number)
                    else {
                        if !bridge_sparse_values {
                            previous_point = None;
                            previous_value = None;
                        }
                        return if bridge_sparse_values {
                            IndicatorLinePointStatus::Skipped
                        } else {
                            IndicatorLinePointStatus::Break
                        };
                    };
                    if !value.is_finite() {
                        if !bridge_sparse_values {
                            previous_point = None;
                            previous_value = None;
                        }
                        return if bridge_sparse_values {
                            IndicatorLinePointStatus::Skipped
                        } else {
                            IndicatorLinePointStatus::Break
                        };
                    }
                    let Some(y) = map_y(value) else {
                        if !bridge_sparse_values {
                            previous_point = None;
                            previous_value = None;
                        }
                        return if bridge_sparse_values {
                            IndicatorLinePointStatus::Skipped
                        } else {
                            IndicatorLinePointStatus::Break
                        };
                    };
                    let point = Point::new(scene.map_x_plot(x_unit), y);
                    if !bridge_sparse_values
                        && previous_unit.is_some_and(|unit| chart_units_have_gap(unit, x_unit))
                    {
                        previous_point = None;
                        previous_value = None;
                        previous_side_of_close = None;
                    }
                    previous_unit = Some(x_unit);

                    let color = color_at(series, source_index);
                    let horizontal_level_break = mark == MarkKind::HorizontalLevel
                        && previous_point.is_some()
                        && (previous_value != Some(value)
                            || line_runs.last().is_some_and(|run| run.color != color));
                    if horizontal_level_break {
                        if let Some(previous) = previous_point
                            && let Some(run) = line_runs.last_mut()
                        {
                            run.points.push(Point::new(point.x, previous.y));
                        }
                        previous_point = None;
                    }
                    // a trailing stop that flips sides of price (Supertrend, Parabolic SAR)
                    // starts a new line instead of drawing a vertical connector across the bar
                    let side_of_close = series
                        .point_at(source_index)
                        .map(|bar| (value - f64::from(bar.kline.close.to_f32_lossy())).signum());
                    if previous_point.is_some()
                        && line_runs.last().is_some_and(|run| run.color != color)
                        && previous_side_of_close.is_some_and(|side| Some(side) != side_of_close)
                    {
                        previous_point = None;
                    }
                    previous_side_of_close = side_of_close;
                    append_indicator_line_point(
                        &mut line_runs,
                        previous_point,
                        point,
                        color,
                        mark == MarkKind::StepLine,
                    );
                    previous_point = Some(point);
                    previous_value = Some(value);
                    IndicatorLinePointStatus::Rendered
                },
            );

        if mark == MarkKind::HorizontalLevel
            && let Some(run) = line_runs.last_mut()
            && let Some(last) = run.points.last().copied()
        {
            let end = Point::new(scene.map_x_plot(scene.x.max_unit), last.y);
            if end.x > last.x {
                run.points.push(end);
            }
        }

        let stroke_style = self.indicators.indicator_stroke_style_for_output(
            Some(value_id),
            Some(output),
            channel,
        );
        let line_runs = trim_indicator_line_runs(line_runs, plot);
        if mark == MarkKind::Area {
            for run in &line_runs {
                let snapped_points =
                    snap_indicator_line_points(&run.points, pixels, channel_line_width_phys);
                fill_indicator_area(
                    frame,
                    &run.points,
                    &snapped_points,
                    baseline,
                    run.color,
                    pixels,
                );
            }
        }
        for run in line_runs {
            let snapped_points =
                snap_indicator_line_points(&run.points, pixels, channel_line_width_phys);
            if snapped_points.len() >= 2 && snapped_points.windows(2).any(|pair| pair[0] != pair[1])
            {
                let path = indicator_line_path(&snapped_points);
                frame.stroke(
                    &path,
                    indicator_line_stroke(channel_line_width, stroke_style, run.color),
                );
            } else if let Some(point) = snapped_points.first().copied() {
                fill_minimum_mark(frame, point, run.color, pixels);
            }
        }
    }

    fn bar_unit_at_series_index(&self, series_index: usize, point_index: usize) -> Option<i64> {
        let scene = self.scene;
        data::chart::kline::series::KlineWindows {
            series: self.indicators.series,
            windows: &scene.bar_units,
            axis: scene.x.axis,
        }
        .unit_at_index(series_index, point_index)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_points(
        &self,
        frame: &mut PaintInputs,
        value_id: PanelValueId,
        output: &IndicatorOutputRef,
        channel: OverlayChannelSpec<'_>,
        mark: MarkKind,
        required_input: Option<IndicatorInputSource>,
        map_y: impl Fn(f64) -> Option<f32>,
    ) {
        let _alpha = self.indicator_alpha(value_id);
        let generated_accents = self.generated_accents;
        let palette = self.palette;
        let pixels = self.pixels;
        let scene = self.scene;
        let source_channel = channel.source;
        let has_dynamic_style = channel.style_by.is_some()
            || self
                .indicators
                .indicator_output_spec_for_channel(value_id, source_channel)
                .is_some_and(|spec| spec.style_by.is_some());
        let fallback_color = self.indicators.overlay_channel_color_for_output(
            Some(value_id),
            Some(output),
            &channel,
            palette,
            generated_accents,
        );
        let stroke_width =
            self.indicators
                .indicator_line_width_for_output(Some(value_id), Some(output), &channel);
        self.indicators
            .for_each_scene_indicator_output_index_for_channel(
                scene,
                value_id,
                source_channel,
                |series, source_index, x_unit| {
                    if !self.indicators.indicator_input_available_at(
                        series,
                        source_index,
                        required_input,
                    ) {
                        return;
                    }
                    let Some(value) = self
                        .indicators
                        .indicator_raw_output_value_for_series_at_channel(
                            series,
                            value_id,
                            source_channel,
                            source_index,
                        )
                        .and_then(OutputValue::as_number)
                    else {
                        return;
                    };
                    let Some(y) = map_y(value) else {
                        return;
                    };
                    let color = if has_dynamic_style {
                        self.indicators.overlay_channel_color_for_channel_at(
                            series,
                            source_index,
                            value_id,
                            value_id,
                            source_channel,
                            &channel,
                            palette,
                            generated_accents,
                        )
                    } else {
                        fallback_color
                    };
                    let stroke_width_phys = pixels.quantized_stroke_width(stroke_width).1;
                    let point = Point::new(
                        pixels.snap_x_for_stroke(scene.map_x_plot(x_unit), stroke_width_phys),
                        pixels.snap_y_for_stroke(y, stroke_width_phys),
                    );
                    let radius = (stroke_width * 1.6).max(1.5);
                    if mark == MarkKind::Point {
                        frame.fill(&canvas::Path::circle(point, radius), color);
                    } else {
                        let path = canvas::Path::new(|builder| {
                            builder.move_to(Point::new(point.x - radius, point.y));
                            builder.line_to(Point::new(point.x + radius, point.y));
                            builder.move_to(Point::new(point.x, point.y - radius));
                            builder.line_to(Point::new(point.x, point.y + radius));
                        });
                        frame.stroke(
                            &path,
                            indicator_line_stroke(
                                stroke_width,
                                self.indicators.indicator_stroke_style_for_output(
                                    Some(value_id),
                                    Some(output),
                                    &channel,
                                ),
                                color,
                            ),
                        );
                    }
                },
            );
    }

    pub fn draw_indicator_structural_output(
        &self,
        frame: &mut PaintInputs,
        layer: &ResolvedIndicatorLayer,
        value_type: data::chart::kline::OutputValueType,
        map_y: impl Fn(f64) -> Option<f32>,
    ) {
        let output = &layer.presentation_output;
        match value_type {
            data::chart::kline::OutputValueType::Ohlc => {
                let (body_width, wick_width) =
                    candlestick_widths(self.scene.logical_bar_spacing(), self.pixels);
                self.draw_indicator_ohlc_output(
                    frame,
                    output.instance_id,
                    output,
                    layer.required_input,
                    map_y,
                    body_width,
                    wick_width,
                );
            }
            data::chart::kline::OutputValueType::Range => {
                self.draw_indicator_range_output(frame, output, layer.required_input, map_y);
            }
            data::chart::kline::OutputValueType::Number
            | data::chart::kline::OutputValueType::Boolean => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_indicator_ohlc_output(
        &self,
        frame: &mut PaintInputs,
        value_id: PanelValueId,
        output: &IndicatorOutputRef,
        required_input: Option<IndicatorInputSource>,
        map_y: impl Fn(f64) -> Option<f32>,
        body_width_phys: i32,
        wick_width_phys: i32,
    ) {
        let _alpha = self.indicator_alpha(value_id);
        let generated_accents = self.generated_accents;
        let palette = self.palette;
        let pixels = self.pixels;
        let scene = self.scene;
        let body_width = pixels.logical_width_from_physical(body_width_phys);
        let wick_width = pixels.logical_width_from_physical(wick_width_phys);
        let line_width = pixels.quantized_stroke_width(1.0);
        self.indicators.for_each_scene_indicator_output_index(
            scene,
            output,
            |series, source_index, x_unit| {
                if !self.indicators.indicator_input_available_at(
                    series,
                    source_index,
                    required_input,
                ) {
                    return;
                }
                let Some(ohlc) = self.indicators.indicator_ohlc_output_for_series_at(
                    series,
                    output,
                    source_index,
                ) else {
                    return;
                };
                let (Some(y_open), Some(y_high), Some(y_low), Some(y_close)) = (
                    ohlc.open.and_then(&map_y),
                    ohlc.high.and_then(&map_y),
                    ohlc.low.and_then(&map_y),
                    ohlc.close.and_then(&map_y),
                ) else {
                    return;
                };
                if [y_open, y_high, y_low, y_close]
                    .into_iter()
                    .any(|value| !value.is_finite())
                {
                    return;
                }
                let x = scene.map_x_plot(x_unit);
                if !x.is_finite() {
                    return;
                }
                let body_left = pixels.centered_left(x, body_width_phys);
                let wick_left = pixels.centered_left(x, wick_width_phys);
                let body = pixels.snapped_y_span(y_open, y_close);
                let wick = pixels.snapped_y_span(y_high, y_low);
                let wick_x = pixels.snap_x_for_stroke(x, line_width.1);
                let color = ohlc
                    .color
                    .map(painting::resolve_indicator_color)
                    .unwrap_or_else(|| {
                        self.indicators.indicator_color(
                            Some(value_id),
                            self.indicators.indicator_style_slot_for_output(output),
                            palette,
                            generated_accents,
                        )
                    });
                frame.stroke(
                    &canvas::Path::line(
                        Point::new(wick_x, wick.start),
                        Point::new(wick_x, wick.start + wick.size),
                    ),
                    indicator_line_stroke(line_width.0, LineStrokeStyle::Solid, color),
                );
                frame.fill_rectangle(
                    Point::new(body_left, body.start),
                    Size::new(body_width, body.size),
                    color,
                );
                if body_width <= wick_width {
                    frame.fill_rectangle(
                        Point::new(wick_left, body.start),
                        Size::new(wick_width, body.size),
                        color,
                    );
                }
            },
        );
    }

    fn draw_indicator_range_output(
        &self,
        frame: &mut PaintInputs,
        output: &IndicatorOutputRef,
        required_input: Option<IndicatorInputSource>,
        map_y: impl Fn(f64) -> Option<f32>,
    ) {
        let _alpha = self.indicator_alpha(output.instance_id);
        let generated_accents = self.generated_accents;
        let palette = self.palette;
        let pixels = self.pixels;
        let scene = self.scene;
        let Some(series) = self.indicators.series.first() else {
            return;
        };
        let mut segments: Vec<(Vec<Point>, Vec<Point>, iced::Color)> = Vec::new();
        let mut upper = Vec::new();
        let mut lower = Vec::new();
        let mut color = None;
        let flush = |segments: &mut Vec<(Vec<Point>, Vec<Point>, iced::Color)>,
                     upper: &mut Vec<Point>,
                     lower: &mut Vec<Point>,
                     color: &mut Option<iced::Color>| {
            if !upper.is_empty() && !lower.is_empty() {
                segments.push((
                    std::mem::take(upper),
                    std::mem::take(lower),
                    color.unwrap_or(iced::Color::TRANSPARENT),
                ));
            } else {
                upper.clear();
                lower.clear();
            }
            *color = None;
        };

        self.indicators.for_each_scene_indicator_output_index(
            scene,
            output,
            |_, source_index, x_unit| {
                if !self.indicators.indicator_input_available_at(
                    series,
                    source_index,
                    required_input,
                ) {
                    flush(&mut segments, &mut upper, &mut lower, &mut color);
                    return;
                }
                let Some(range) = self.indicators.indicator_range_output_for_series_at(
                    series,
                    output,
                    source_index,
                ) else {
                    flush(&mut segments, &mut upper, &mut lower, &mut color);
                    return;
                };
                let (Some(upper_value), Some(lower_value)) = (range.upper, range.lower) else {
                    flush(&mut segments, &mut upper, &mut lower, &mut color);
                    return;
                };
                let (Some(upper_y), Some(lower_y)) = (map_y(upper_value), map_y(lower_value))
                else {
                    flush(&mut segments, &mut upper, &mut lower, &mut color);
                    return;
                };
                if !upper_y.is_finite() || !lower_y.is_finite() {
                    flush(&mut segments, &mut upper, &mut lower, &mut color);
                    return;
                }
                let point_color = range
                    .color
                    .map(painting::resolve_indicator_color)
                    .unwrap_or_else(|| {
                        self.indicators.indicator_color_for_output_at(
                            series,
                            source_index,
                            output,
                            None,
                            self.indicators.indicator_style_slot_for_output(output),
                            ThemeColorRole::Neutral,
                            palette,
                            generated_accents,
                        )
                    });
                if color.is_some_and(|current| current != point_color) {
                    flush(&mut segments, &mut upper, &mut lower, &mut color);
                }
                color = Some(point_color);
                let x = scene.map_x_plot(x_unit);
                if !x.is_finite() {
                    flush(&mut segments, &mut upper, &mut lower, &mut color);
                    return;
                }
                let point = Point::new(x, upper_y);
                upper.push(point);
                lower.push(Point::new(point.x, lower_y));
            },
        );
        flush(&mut segments, &mut upper, &mut lower, &mut color);

        for (upper, lower, color) in segments {
            let (min_x, max_x, min_y, max_y) = upper.iter().chain(&lower).fold(
                (
                    f32::INFINITY,
                    f32::NEG_INFINITY,
                    f32::INFINITY,
                    f32::NEG_INFINITY,
                ),
                |(min_x, max_x, min_y, max_y), point| {
                    (
                        min_x.min(point.x),
                        max_x.max(point.x),
                        min_y.min(point.y),
                        max_y.max(point.y),
                    )
                },
            );
            if !min_x.is_finite() || !max_x.is_finite() || !min_y.is_finite() || !max_y.is_finite()
            {
                continue;
            }
            let min_size = pixels.logical_width_from_physical(1);
            if max_x - min_x < min_size || max_y - min_y < min_size {
                let Some(x) = pixels.positive_x_span(min_x, max_x) else {
                    continue;
                };
                let Some(y) = pixels.positive_y_span(min_y, max_y) else {
                    continue;
                };
                frame.fill_rectangle(
                    Point::new(x.start, y.start),
                    Size::new(x.size, y.size),
                    color.scale_alpha(0.25),
                );
                continue;
            }
            let path = canvas::Path::new(|builder| {
                builder.move_to(upper[0]);
                for point in upper.iter().skip(1) {
                    builder.line_to(*point);
                }
                for point in lower.iter().rev() {
                    builder.line_to(*point);
                }
                builder.close();
            });
            frame.fill(&path, color.scale_alpha(0.25));
        }
    }

    pub fn draw_indicator_regions(
        &self,
        frame: &mut PaintInputs,
        value_id: PanelValueId,
        plot_rect: Option<Rectangle>,
        map_y: impl Fn(f64) -> Option<f32>,
    ) {
        let _alpha = self.indicator_alpha(value_id);
        let generated_accents = self.generated_accents;
        let palette = self.palette;
        let pixels = self.pixels;
        let scene = self.scene;
        let Some(series) = self.indicators.series.first() else {
            return;
        };
        let Some(units) = scene.bar_units.first() else {
            return;
        };

        let point_count = series.point_count();
        let visible_range = units.index_range(scene.x.min_unit, scene.x.max_unit);
        let (visible_start, visible_end) = (visible_range.start, visible_range.end);
        let visible_start = units
            .global_index(visible_start)
            .unwrap_or(point_count)
            .min(point_count);
        let visible_end = units
            .global_index(visible_end)
            .unwrap_or(point_count)
            .min(point_count);

        let visible_range = {
            if visible_start < visible_end {
                visible_start..visible_end
            } else {
                0..point_count
            }
        };
        let plot = plot_rect.unwrap_or(*scene.primary_plot());

        for region in self.indicators.indicator_regions(value_id, visible_range) {
            let Some(left_unit) = self.bar_unit_at_series_index(0, region.left_index) else {
                continue;
            };
            let right_x = if region.extend_right {
                plot.x
            } else {
                match self.bar_unit_at_series_index(0, region.right_index) {
                    Some(right_unit) => scene.map_x_plot(right_unit),
                    // a run that reaches past the newest bar ends one bar after it
                    None => {
                        let Some(last_unit) = region
                            .right_index
                            .checked_sub(1)
                            .and_then(|index| self.bar_unit_at_series_index(0, index))
                        else {
                            continue;
                        };
                        scene.map_x_plot(last_unit) + scene.logical_bar_spacing()
                    }
                }
            };
            let right_x = if !region.extend_right
                && region.id.starts_with("o:")
                && region.right_index.checked_add(1) == Some(point_count)
            {
                live_zone_endpoint(plot.x + scene.map_x_plot(0), scene.logical_bar_spacing())
            } else {
                right_x
            };
            let Some(rect) = indicator_region_rect(
                plot,
                scene.map_x_plot(left_unit),
                right_x,
                map_y(region.upper).unwrap_or(f32::NAN),
                map_y(region.lower).unwrap_or(f32::NAN),
                region.extend_right,
                pixels,
            ) else {
                continue;
            };

            let fill_color = region
                .fill_color
                .map(painting::resolve_indicator_color)
                .or_else(|| {
                    region.fill_color_slot.as_deref().map(|slot| {
                        self.indicators
                            .indicator_color(Some(value_id), slot, palette, generated_accents)
                            .scale_alpha(0.2)
                    })
                });
            if let Some(fill_color) = fill_color {
                frame.fill_rectangle(
                    Point::new(rect.x, rect.y),
                    Size::new(rect.width, rect.height),
                    fill_color,
                );
            }

            let border_color = region
                .border_color
                .map(painting::resolve_indicator_color)
                .or_else(|| {
                    region.border_color_slot.as_deref().map(|slot| {
                        self.indicators.indicator_color(
                            Some(value_id),
                            slot,
                            palette,
                            generated_accents,
                        )
                    })
                });
            if let Some(border_color) = border_color {
                let line_width = pixels
                    .quantized_stroke_width(region.width.max(pixels.logical_width_from_physical(1)))
                    .0;
                frame.stroke(
                    &canvas::Path::rectangle(
                        Point::new(rect.x, rect.y),
                        Size::new(rect.width, rect.height),
                    ),
                    indicator_line_stroke(line_width, LineStrokeStyle::Solid, border_color),
                );
            }
        }
    }

    pub fn draw_indicator_markers_and_levels(
        &self,
        frame: &mut PaintInputs,
        value_id: PanelValueId,
        map_y: impl Fn(f64) -> Option<f32>,
        on_candles: bool,
    ) {
        let _alpha = self.indicator_alpha(value_id);
        let generated_accents = self.generated_accents;
        let palette = self.palette;
        let pixels = self.pixels;
        let scene = self.scene;
        self.draw_indicator_segments(frame, value_id, &map_y, on_candles);
        scene.for_each_bar(
            self.indicators.series,
            |series_index, bar_index, series, x_unit, point| {
                if series_index != 0 {
                    return;
                }
                // over and under the candle: its name (of several patterns, the one the
                // indicator lists last, its strongest)
                let mut names: [Option<labels::Request>; 2] = [None, None];
                for marker in self
                    .indicators
                    .indicator_markers_for_series_at(series, value_id, bar_index)
                {
                    let Some(value) = marker.value.filter(|value| value.is_finite()) else {
                        continue;
                    };
                    let Some(y) = map_y(value) else {
                        continue;
                    };
                    let color = marker
                        .color
                        .map(painting::resolve_indicator_color)
                        .unwrap_or_else(|| {
                            self.indicators.indicator_color(
                                Some(value_id),
                                self.indicators.indicator_default_style_slot(value_id),
                                palette,
                                generated_accents,
                            )
                        });
                    let x = scene.map_x_plot(x_unit);
                    // a marker under the candle's low points up with its name below (bullish
                    // patterns, MT5 style); above the high it points down with the name above
                    let low = point.kline.low.to_f64();
                    let high = point.kline.high.to_f64();
                    let below = value < low;
                    let above = value > high;
                    if below || above {
                        let dir = if below { 1.0 } else { -1.0 };
                        let tip = Point::new(x, y - dir * 2.0);
                        let triangle = canvas::Path::new(|path| {
                            path.move_to(tip);
                            path.line_to(Point::new(x - 4.0, y + dir * 5.0));
                            path.line_to(Point::new(x + 4.0, y + dir * 5.0));
                            path.close();
                        });
                        frame.fill(&triangle, color);
                    } else {
                        frame.fill(&canvas::Path::circle(Point::new(x, y), 3.0), color);
                    }
                    let Some(text) = marker.text.filter(|text| !text.is_empty()) else {
                        continue;
                    };
                    if on_candles {
                        labels::tip(labels::Tip {
                            area: Rectangle::new(
                                Point::new(x - 6.0, y - 7.0),
                                iced::Size::new(12.0, 14.0),
                            ),
                            lines: vec![(text.clone(), color)],
                        });
                        let end = if below {
                            y + 6.0
                        } else if above {
                            y - 6.0
                        } else {
                            map_y(high).unwrap_or(y)
                        };
                        names[usize::from(below)] = Some(labels::Request {
                            x,
                            y: end,
                            below,
                            text: super::super::sync::candle_label(&text),
                            color,
                            size: 9.5,
                            reach: labels::NEAR,
                            rank: 2,
                        });
                        continue;
                    }
                    frame.fill_text(canvas::Text {
                        content: text,
                        position: Point::new(x, if below { y + 13.0 } else { y - 9.0 }),
                        color,
                        size: 9.5.into(),
                        align_x: iced::Alignment::Center.into(),
                        align_y: iced::Alignment::Center.into(),
                        font: style::MONO,
                        ..Default::default()
                    });
                }
                names.into_iter().flatten().for_each(labels::ask);
            },
        );
        let line_width = pixels.quantized_stroke_width(1.0);
        let plot = scene.plot_rect();
        for level in self.indicators.indicator_levels(value_id) {
            let Some(value) = level.value.filter(|value| value.is_finite()) else {
                continue;
            };
            let Some(y) = map_y(value) else {
                continue;
            };
            let color = level
                .color
                .map(painting::resolve_indicator_color)
                .unwrap_or_else(|| {
                    self.indicators.indicator_color(
                        Some(value_id),
                        self.indicators.indicator_default_style_slot(value_id),
                        palette,
                        generated_accents,
                    )
                });
            let path =
                canvas::Path::line(Point::new(plot.x, y), Point::new(plot.x + plot.width, y));
            frame.stroke(
                &path,
                indicator_line_stroke(line_width.0, LineStrokeStyle::Dashed, color),
            );
        }
    }

    fn draw_indicator_segments(
        &self,
        frame: &mut PaintInputs,
        value_id: PanelValueId,
        map_y: &impl Fn(f64) -> Option<f32>,
        on_candles: bool,
    ) {
        let generated_accents = self.generated_accents;
        let palette = self.palette;
        let pixels = self.pixels;
        let scene = self.scene;
        let Some(series) = self.indicators.series.first() else {
            return;
        };
        let start = series
            .bar_index_at_or_before_unit(scene.x.axis, scene.x.min_unit)
            .unwrap_or(0);
        let end = series
            .bar_index_at_or_before_unit(scene.x.axis, scene.x.max_unit)
            .map_or(0, |index| index.saturating_add(1))
            .saturating_add(1)
            .min(series.point_count());
        let source_index_to_unit =
            |source_index: usize| self.bar_unit_at_series_index(0, source_index);
        let segments = self
            .indicators
            .indicator_segments(value_id, start..end, scene)
            .into_iter()
            // "status" is the legend note (indicator_status_text), not a mark
            .filter(|segment| segment.id != "status")
            .collect::<Vec<_>>();
        if std::env::var_os("VAYNEX_DEBUG_SEGMENTS").is_some() && !segments.is_empty() {
            log::info!(
                "segments {value_id:?} in {start}..{end}: {}",
                segments
                    .iter()
                    .take(12)
                    .map(|s| format!(
                        "{} {:?}..{:?} {:?} {:?}",
                        s.id, s.start_index, s.end_index, s.start_value, s.text
                    ))
                    .collect::<Vec<_>>()
                    .join(" | ")
            );
        }
        let mut level_labels: Vec<LevelLabel> = Vec::new();
        let show_zone_price = self.indicators.indicator_kind(value_id).is_some_and(|id| {
            matches!(
                id.as_str(),
                "core.vaynex-confluence-zones" | "core.vaynex-absorption-zones"
            )
        });
        for segment in segments {
            let Some(start_value) = segment.start_value.filter(|value| value.is_finite()) else {
                continue;
            };
            let Some(end_value) = segment.end_value.filter(|value| value.is_finite()) else {
                continue;
            };
            let Some(start_unit) = source_index_to_unit(segment.start_index) else {
                continue;
            };
            let Some(end_unit) = source_index_to_unit(segment.end_index) else {
                continue;
            };
            let Some(start_y) = map_y(start_value) else {
                continue;
            };
            let Some(end_y) = map_y(end_value) else {
                continue;
            };
            let segment_spec = self
                .indicators
                .indicator_segment_spec(value_id, &segment.id);
            let (line_width, stroke_style, fallback_color) = if let Some(spec) = segment_spec {
                (
                    pixels
                        .quantized_stroke_width(
                            self.indicators.indicator_line_width_for_style_slot(
                                value_id,
                                &spec.color_slot,
                                spec.line_width,
                            ),
                        )
                        .0,
                    self.indicators
                        .indicator_stroke_style_for_style_slot(value_id, &spec.color_slot),
                    self.indicators.indicator_color(
                        Some(value_id),
                        &spec.color_slot,
                        palette,
                        generated_accents,
                    ),
                )
            } else {
                (
                    pixels.quantized_stroke_width(1.4).0,
                    LineStrokeStyle::Solid,
                    self.indicators.indicator_color(
                        Some(value_id),
                        self.indicators.indicator_default_style_slot(value_id),
                        palette,
                        generated_accents,
                    ),
                )
            };
            let color = segment
                .color
                .map(painting::resolve_indicator_color)
                .unwrap_or(fallback_color);
            let start = Point::new(scene.map_x_plot(start_unit), start_y);
            let end = Point::new(scene.map_x_plot(end_unit), end_y);
            // A horizontal segment is a price level (PDH, REVERSE 0.25ADR, S/R ...): drawn as in
            // MT5 / Pine, no end dots, reaching 8 bars past the live bar when it ends there, its
            // label above the line at the right end, and its price tagged on the axis.
            let live = segment.end_index + 1 >= series.point_count();
            let has_formation_origin = segment.id.starts_with("o:");
            let is_level = segment.start_value == segment.end_value
                && (segment.start_index != segment.end_index || (live && has_formation_origin));
            if is_level {
                // a live level ends 8 bars past the live bar, as OI Zones' walls
                let end_x = if live && has_formation_origin {
                    live_zone_endpoint(
                        scene.primary_plot().x + scene.map_x_plot(0),
                        scene.logical_bar_spacing(),
                    )
                } else if live {
                    end.x + LIVE_LEVEL_LEAD_BARS * scene.logical_bar_spacing()
                } else {
                    end.x
                };
                // a live level starts at most 90 bars before the live bar, as OI Zones' walls; one
                // whose id starts "o:" runs from where it formed (an HVN's period, an absorption bar)
                let start = if live && !has_formation_origin {
                    Point::new(
                        start.x.max(end.x - 90.0 * scene.logical_bar_spacing()),
                        start.y,
                    )
                } else {
                    start
                };
                frame.stroke(
                    &canvas::Path::line(start, Point::new(end_x, end.y)),
                    indicator_line_stroke(line_width, stroke_style, color),
                );
                if let Some(text) = segment.text.clone().filter(|text| !text.is_empty())
                    && !live
                {
                    // a past structure line (BOS / CHoCH from its swing to the break): the label
                    // sits centred just above it, as LuxAlgo / TradingView draw them, where no
                    // candle is in the way
                    if on_candles {
                        labels::tip(labels::Tip {
                            area: Rectangle::new(
                                Point::new(start.x, end.y - 4.0),
                                Size::new((end_x - start.x).max(0.0), 8.0),
                            ),
                            lines: vec![(text.clone(), color)],
                        });
                        labels::ask(labels::Request {
                            x: (start.x + end_x) * 0.5,
                            y: end.y,
                            below: false,
                            text,
                            color,
                            size: 9.5,
                            reach: 8.0,
                            rank: 5,
                        });
                        continue;
                    }
                    frame.fill_text(canvas::Text {
                        content: text,
                        position: Point::new((start.x + end_x) * 0.5, end.y - 2.0),
                        color,
                        size: 9.5.into(),
                        align_x: iced::Alignment::Center.into(),
                        align_y: iced::Alignment::End.into(),
                        font: style::MONO,
                        ..Default::default()
                    });
                } else if let Some(mut text) = segment.text.filter(|text| !text.is_empty()) {
                    if show_zone_price {
                        text = format!(
                            "{} · {text}",
                            scene.format_primary_price(start_value as f32)
                        );
                    }
                    level_labels.push(LevelLabel {
                        price: start_value,
                        y: end.y,
                        end_x,
                        text,
                        color,
                    });
                    if live {
                        LEVEL_TAGS.with(|tags| {
                            tags.borrow_mut().push((start_value, color));
                        });
                    }
                }
                continue;
            }
            let crosses_gap = matches!(
                scene.x.axis,
                data::chart::kline::viewport::XAxis::Time { .. }
            ) && start_unit.abs_diff(end_unit)
                > segment.start_index.abs_diff(segment.end_index) as u64;
            if !crosses_gap {
                frame.stroke(
                    &canvas::Path::line(start, end),
                    indicator_line_stroke(line_width, stroke_style, color),
                );
            }
            frame.fill(&canvas::Path::circle(start, 3.0), color);
            frame.fill(&canvas::Path::circle(end, 3.0), color);
            if let Some(text) = segment.text {
                if on_candles
                    && let Some(bar) = series.bar_at_or_before_unit(scene.x.axis, end_unit)
                    && let (Some(high), Some(low)) =
                        (map_y(bar.high.to_f64()), map_y(bar.low.to_f64()))
                {
                    let below = end.y > (high + low) * 0.5;
                    labels::ask(labels::Request {
                        x: end.x,
                        y: if below {
                            end.y.max(low)
                        } else {
                            end.y.min(high)
                        },
                        below,
                        text,
                        color,
                        size: 9.5,
                        reach: labels::FAR,
                        rank: 2,
                    });
                    continue;
                }
                frame.fill_text(canvas::Text {
                    content: text,
                    position: Point::new(end.x, end.y - 8.0),
                    color,
                    size: INDICATOR_MARKER_TEXT_SIZE_PX.into(),
                    align_x: iced::Alignment::Center.into(),
                    align_y: iced::Alignment::Center.into(),
                    font: style::MONO,
                    ..Default::default()
                });
            }
        }
        paint_level_labels(frame, scene, level_labels);
    }

    fn band_segments(
        &self,
        value_id: PanelValueId,
        fill: &IndicatorFillSpec,
        mut map_y: impl FnMut(f64) -> Option<f32>,
    ) -> Vec<BandSegment> {
        let scene = self.scene;
        let mut segments = Vec::new();
        let mut segment = Vec::new();
        let mut segment_style = None;

        let Some(series) = self.indicators.series.first() else {
            return segments;
        };
        let Some(units) = scene.bar_units.first() else {
            return segments;
        };
        let upper_channel = &fill.upper;
        let lower_channel = &fill.lower;
        let effective_offset = |channel_id: &str, explicit: i32| {
            if explicit != 0 {
                i64::from(explicit)
            } else {
                self.indicators
                    .indicator_output_spec_for_channel(value_id, channel_id)
                    .map(|spec| i64::from(spec.offset_bars))
                    .unwrap_or_default()
            }
        };
        let upper_offset = effective_offset(upper_channel, fill.upper_offset_bars);
        let lower_offset = effective_offset(lower_channel, fill.lower_offset_bars);
        let mut points = BTreeMap::<i64, (Option<f64>, Option<f64>, Option<bool>)>::new();
        let style_channel = fill.style_by.as_deref();
        let end = series
            .point_count()
            .saturating_sub(units.start_index())
            .min(units.values().len());
        for (source_index, &unit) in units.values().iter().enumerate().take(end) {
            let Some(source_index) = units.global_index(source_index) else {
                continue;
            };
            let upper_unit = scene.x.axis.output_unit(unit, upper_offset);
            if upper_unit >= scene.x.min_unit
                && upper_unit <= scene.x.max_unit
                && let Some(value) = self
                    .indicators
                    .indicator_raw_output_value_for_series_at_channel(
                        series,
                        value_id,
                        upper_channel,
                        source_index,
                    )
                    .and_then(OutputValue::as_number)
            {
                let style = style_channel.and_then(|channel| {
                    self.indicators
                        .indicator_raw_output_value_for_series_at_channel(
                            series,
                            value_id,
                            channel,
                            source_index,
                        )
                        .and_then(OutputValue::as_boolean)
                });
                let point = points.entry(upper_unit).or_default();
                point.0 = Some(value);
                point.2 = style;
            }
            let lower_unit = scene.x.axis.output_unit(unit, lower_offset);
            if lower_unit >= scene.x.min_unit
                && lower_unit <= scene.x.max_unit
                && let Some(value) = self
                    .indicators
                    .indicator_raw_output_value_for_series_at_channel(
                        series,
                        value_id,
                        lower_channel,
                        source_index,
                    )
                    .and_then(OutputValue::as_number)
            {
                let style = style_channel.and_then(|channel| {
                    self.indicators
                        .indicator_raw_output_value_for_series_at_channel(
                            series,
                            value_id,
                            channel,
                            source_index,
                        )
                        .and_then(OutputValue::as_boolean)
                });
                let point = points.entry(lower_unit).or_default();
                point.1 = Some(value);
                if point.2.is_none() {
                    point.2 = style;
                }
            }
        }

        let flush = |segments: &mut Vec<BandSegment>, segment: &mut Vec<BandPoint>, style| {
            if !segment.is_empty() {
                segments.push(BandSegment {
                    points: std::mem::take(segment),
                    style_by: style,
                });
            }
        };
        let mut previous_unit = None;
        for (x_unit, (upper_value, lower_value, style)) in points {
            if previous_unit.is_some_and(|unit| chart_units_have_gap(unit, x_unit)) {
                flush(&mut segments, &mut segment, segment_style);
                segment_style = None;
            }
            previous_unit = Some(x_unit);
            let (Some(upper_value), Some(lower_value)) = (upper_value, lower_value) else {
                flush(&mut segments, &mut segment, segment_style);
                segment_style = None;
                continue;
            };
            let (Some(upper_y), Some(lower_y)) = (map_y(upper_value), map_y(lower_value)) else {
                flush(&mut segments, &mut segment, segment_style);
                segment_style = None;
                continue;
            };
            if !upper_y.is_finite() || !lower_y.is_finite() {
                flush(&mut segments, &mut segment, segment_style);
                segment_style = None;
                continue;
            }
            if !segment.is_empty() && segment_style != style {
                flush(&mut segments, &mut segment, segment_style);
            }
            segment_style = style;
            segment.push(BandPoint {
                upper: Point::new(scene.map_x_plot(x_unit), upper_y),
                lower: Point::new(scene.map_x_plot(x_unit), lower_y),
            });
        }
        flush(&mut segments, &mut segment, segment_style);
        segments
    }

    fn indicator_fill_color(
        &self,
        value_id: PanelValueId,
        fill: &IndicatorFillSpec,
        style_by: Option<bool>,
    ) -> iced::Color {
        let generated_accents = self.generated_accents;
        let palette = self.palette;
        let upper_channel = &fill.upper;
        let style_slot = style_by.map_or_else(
            || fill.color_slot.as_str(),
            |state| match (
                fill.true_color_slot.as_deref(),
                fill.false_color_slot.as_deref(),
            ) {
                (Some(true_slot), Some(false_slot)) => {
                    if state {
                        true_slot
                    } else {
                        false_slot
                    }
                }
                _ => self.indicators.style_slot_for_output(
                    value_id,
                    upper_channel,
                    Some(state),
                    &fill.color_slot,
                ),
            },
        );
        self.indicators
            .indicator_color(Some(value_id), style_slot, palette, generated_accents)
            .scale_alpha(fill.opacity.clamp(0.0, 1.0))
    }

    pub fn fill_indicator_panel_background(
        &self,
        frame: &mut PaintInputs,
        indicator_panel: &IndicatorPanelScene,
    ) {
        let scene = self.scene;
        if self
            .indicators
            .panel_indicator_value_ids(indicator_panel.panel_index)
            .iter()
            .all(|value_id| self.indicators.indicator_is_unavailable(Some(*value_id)))
        {
            return;
        }
        let Some(panel_plot) = scene
            .layout
            .panel(indicator_panel.panel_index)
            .map(|panel| panel.plot)
        else {
            return;
        };
        for value_id in self
            .indicators
            .panel_indicator_value_ids(indicator_panel.panel_index)
        {
            if !self
                .indicators
                .panel_indicator_visible(indicator_panel.panel_index, value_id)
                || self.indicators.indicator_is_unavailable(Some(value_id))
                || !self.indicators.indicator_fill_visible(value_id)
            {
                continue;
            }
            for fill in self
                .indicators
                .fill_specs_for_panel_value(Some(value_id))
                .iter()
            {
                frame.with_clip(panel_plot, |frame| {
                    self.fill_indicator_band(frame, value_id, fill, panel_plot, |value| {
                        scene.map_indicator_plot(indicator_panel.panel_index, value)
                    });
                });
            }
        }
    }

    pub fn fill_primary_overlay_backgrounds(&self, frame: &mut PaintInputs) {
        let scene = self.scene;
        let Some(primary_panel_id) = self.indicators.composition.primary_panel_id() else {
            return;
        };
        let Some(primary_panel) = self.indicators.composition.panel(primary_panel_id) else {
            return;
        };
        let primary_plot = *scene.primary_plot();
        let base_series_anchor = scene
            .primary
            .series_percent_anchors
            .first()
            .copied()
            .flatten();
        frame.with_clip(primary_plot, |frame| {
            let mut filled_indicators = FxHashSet::default();
            for layer in &primary_panel.layers {
                if !layer.visible {
                    continue;
                }
                let Some(value_id) = layer
                    .source
                    .indicator_output()
                    .map(|output| output.instance_id)
                else {
                    continue;
                };
                if self.indicators.indicator_is_unavailable(Some(value_id))
                    || !self.indicators.indicator_fill_visible(value_id)
                    || !filled_indicators.insert(value_id)
                {
                    continue;
                }
                for fill in self
                    .indicators
                    .fill_specs_for_panel_value(Some(value_id))
                    .iter()
                {
                    self.fill_indicator_band(frame, value_id, fill, primary_plot, |value| {
                        scene.map_primary_plot_with_anchor(value, base_series_anchor)
                    });
                }
            }
        });
    }

    fn fill_indicator_band(
        &self,
        frame: &mut PaintInputs,
        value_id: PanelValueId,
        fill: &IndicatorFillSpec,
        plot: Rectangle,
        mut map_y: impl FnMut(f64) -> Option<f32>,
    ) {
        let _alpha = self.indicator_alpha(value_id);
        match fill.geometry {
            IndicatorFillGeometry::PanelBand => {
                let Some(upper_y) = self
                    .indicators
                    .indicator_source_value_for_latest_bar_with_offset(
                        value_id,
                        &fill.upper,
                        fill.upper_offset_bars,
                    )
                    .and_then(&mut map_y)
                else {
                    return;
                };
                let Some(lower_y) = self
                    .indicators
                    .indicator_source_value_for_latest_bar_with_offset(
                        value_id,
                        &fill.lower,
                        fill.lower_offset_bars,
                    )
                    .and_then(&mut map_y)
                else {
                    return;
                };
                let color = self.indicator_fill_color(value_id, fill, None);
                fill_static_band(frame, plot, upper_y, lower_y, color, self.pixels);
            }
            IndicatorFillGeometry::SeriesBand => {
                let segments = self.band_segments(value_id, fill, map_y);
                fill_band_segments(frame, segments, self.pixels, |style| {
                    self.indicator_fill_color(value_id, fill, style)
                });
            }
        }
    }

    fn format_table_value(value: OutputValue, format: TableColumnFormat) -> String {
        match (value, format) {
            (OutputValue::Number(value), TableColumnFormat::Quantity) if value.is_finite() => {
                abbr_large_numbers(value)
            }
            (OutputValue::Number(value), TableColumnFormat::Integer) if value.is_finite() => {
                format!("{value:.0}")
            }
            (OutputValue::Number(value), TableColumnFormat::Percent) if value.is_finite() => {
                format!("{value:+.1}%")
            }
            (OutputValue::Boolean(true), TableColumnFormat::Boolean) => "✓".to_owned(),
            (OutputValue::Boolean(false), TableColumnFormat::Boolean) => String::new(),
            _ => String::new(),
        }
    }

    fn table_value_color(
        &self,
        color: &TableColumnColor,
        value: OutputValue,
        value_id: PanelValueId,
    ) -> Option<iced::Color> {
        let generated_accents = self.generated_accents;
        let palette = self.palette;
        let color_slot = table_color_slot(color, value)?;
        Some(self.indicators.indicator_color(
            Some(value_id),
            color_slot,
            palette,
            generated_accents,
        ))
    }

    fn table_value_alpha(value: f64, max_abs_value: f64) -> f32 {
        let relative = if max_abs_value > f64::EPSILON {
            (value.abs() / max_abs_value).clamp(0.0, 1.0)
        } else {
            0.0
        };
        (0.1 + relative * 0.7) as f32
    }

    pub fn fill_table_panel(&self, frame: &mut PaintInputs, indicator_panel: &IndicatorPanelScene) {
        let palette = self.palette;
        let scene = self.scene;
        let Some(value_id) = indicator_panel.value_id else {
            return;
        };
        if !self
            .indicators
            .panel_indicator_visible(indicator_panel.panel_index, value_id)
        {
            return;
        }
        let _alpha = self.indicator_alpha(value_id);
        let Some(indicator) = self.indicators.indicator_kind(value_id) else {
            return;
        };
        let columns = data::chart::kline::table_columns(indicator);
        if columns.is_empty() {
            return;
        }
        let Some(panel_plot) = scene
            .layout
            .panel(indicator_panel.panel_index)
            .map(|panel| panel.plot)
        else {
            return;
        };
        let row_height = (panel_plot.height / columns.len() as f32).max(1.0);
        let column_width = scene.logical_bar_spacing();
        let show_text = column_width >= TABLE_TEXT_MIN_COLUMN_WIDTH_PX
            && row_height >= TABLE_TEXT_MIN_ROW_HEIGHT_PX;
        let text_size = row_height
            .min(column_width / 8.0)
            .clamp(TABLE_TEXT_MIN_SIZE_PX, TEXT_SIZE);
        let cell_width = (column_width - TABLE_CELL_INSET_PX * 2.0).max(1.0);
        let separator_color = palette.background.strong.color.scale_alpha(0.35);
        frame.with_clip(panel_plot, |frame| {
            for (row, column) in columns.iter().enumerate() {
                let row_top = panel_plot.y + row as f32 * row_height;
                let row_center = row_top + row_height * 0.5;
                frame.stroke(
                    &canvas::Path::line(
                        Point::new(panel_plot.x, row_top),
                        Point::new(panel_plot.x + panel_plot.width, row_top),
                    ),
                    canvas::Stroke::default()
                        .with_width(1.0)
                        .with_color(separator_color),
                );
                let mut values = Vec::new();
                scene.for_each_bar(
                    self.indicators.series,
                    |series_index, bar_index, series, x_unit, _bar| {
                        if series_index != 0
                            || x_unit < scene.x.min_unit
                            || x_unit > scene.x.max_unit
                        {
                            return;
                        }
                        let Some(value) = self
                            .indicators
                            .indicator_output_value_for_series_at_channel(
                                series,
                                value_id,
                                &column.value,
                                bar_index,
                            )
                        else {
                            return;
                        };
                        let x = scene.map_x_plot(x_unit);
                        if x >= panel_plot.x && x <= panel_plot.x + panel_plot.width {
                            values.push((x, value));
                        }
                    },
                );
                if show_text {
                    for (x, value) in values {
                        let content = Self::format_table_value(value, column.format);
                        if content.is_empty() {
                            continue;
                        }
                        let Some(color) = self.table_value_color(&column.color, value, value_id)
                        else {
                            continue;
                        };
                        frame.fill_text(canvas::Text {
                            content,
                            position: Point::new(x, row_center),
                            color,
                            size: text_size.into(),
                            align_x: iced::Alignment::Center.into(),
                            align_y: iced::Alignment::Center.into(),
                            font: style::MONO,
                            ..Default::default()
                        });
                    }
                } else {
                    let max_abs_value = values
                        .iter()
                        .filter_map(|(_, value)| match value {
                            OutputValue::Number(value) if value.is_finite() => Some(value.abs()),
                            OutputValue::Boolean(_) => None,
                            OutputValue::Number(_) => None,
                        })
                        .fold(0.0, f64::max);
                    for (x, value) in values {
                        let (alpha, color_value) = match value {
                            OutputValue::Number(value) if value.is_finite() => (
                                Self::table_value_alpha(value, max_abs_value),
                                OutputValue::Number(value),
                            ),
                            OutputValue::Number(_) => continue,
                            OutputValue::Boolean(true) => (0.85, OutputValue::Boolean(true)),
                            OutputValue::Boolean(false) => continue,
                        };
                        let Some(color) =
                            self.table_value_color(&column.color, color_value, value_id)
                        else {
                            continue;
                        };
                        frame.fill_rectangle(
                            Point::new(x - cell_width * 0.5, row_top + TABLE_CELL_INSET_PX),
                            Size::new(
                                cell_width,
                                (row_height - TABLE_CELL_INSET_PX * 2.0).max(1.0),
                            ),
                            color.scale_alpha(alpha),
                        );
                    }
                }
            }
        });
    }

    fn map_indicator_plot_for_output(
        &self,
        panel_index: usize,
        output: &IndicatorOutputRef,
        value: f64,
    ) -> Option<f32> {
        let scene = self.scene;
        let independent_scale = self
            .indicators
            .indicator_output_spec(output)
            .is_some_and(|spec| spec.independent_scale);
        scene.map_indicator_plot_scaled(panel_index, value, independent_scale)
    }
}

pub(super) fn indicator_line_stroke(
    width: f32,
    style: LineStrokeStyle,
    color: iced::Color,
) -> canvas::Stroke<'static> {
    let mut stroke = canvas::Stroke::default()
        .with_width(width)
        .with_color(color);
    stroke.line_dash = match style {
        LineStrokeStyle::Solid => canvas::LineDash::default(),
        LineStrokeStyle::Dashed => canvas::LineDash {
            segments: &DASHED_LINE_SEGMENTS,
            offset: 0,
        },
        LineStrokeStyle::Dotted => canvas::LineDash {
            segments: &DOTTED_LINE_SEGMENTS,
            offset: 0,
        },
    };
    if matches!(style, LineStrokeStyle::Dotted) {
        stroke.line_cap = canvas::LineCap::Round;
    }
    stroke
}

fn append_indicator_line_point(
    runs: &mut Vec<IndicatorLineRun>,
    previous: Option<Point>,
    point: Point,
    color: iced::Color,
    step_line: bool,
) {
    let Some(previous) = previous else {
        runs.push(IndicatorLineRun {
            points: vec![point],
            color,
        });
        return;
    };

    let same_color = runs.last().is_some_and(|run| run.color == color);
    if !same_color {
        runs.push(IndicatorLineRun {
            points: vec![previous, point],
            color,
        });
        return;
    }

    let Some(run) = runs.last_mut() else {
        return;
    };
    if step_line {
        run.points.push(Point::new(point.x, previous.y));
    }
    run.points.push(point);
}

fn trim_indicator_line_runs(runs: Vec<IndicatorLineRun>, plot: Rectangle) -> Vec<IndicatorLineRun> {
    let left = plot.x;
    let right = plot.x + plot.width;

    runs.into_iter()
        .filter_map(|run| {
            if run.points.len() == 1 {
                return (run.points[0].x >= left && run.points[0].x <= right).then_some(run);
            }
            let mut points = Vec::new();
            for pair in run.points.windows(2) {
                let segment_left = pair[0].x.min(pair[1].x);
                let segment_right = pair[0].x.max(pair[1].x);
                if segment_right < left || segment_left > right {
                    continue;
                }
                if points.last().copied() != Some(pair[0]) {
                    points.push(pair[0]);
                }
                if points.last().copied() != Some(pair[1]) {
                    points.push(pair[1]);
                }
            }
            (!points.is_empty()).then_some(IndicatorLineRun {
                points,
                color: run.color,
            })
        })
        .collect()
}

fn indicator_line_path(points: &[Point]) -> canvas::Path {
    canvas::Path::new(|builder| {
        builder.move_to(points[0]);
        for point in points.iter().skip(1) {
            builder.line_to(*point);
        }
    })
}

fn snap_indicator_line_points(
    points: &[Point],
    pixels: PixelGeometry,
    stroke_width_phys: i32,
) -> Vec<Point> {
    points
        .iter()
        .map(|point| {
            Point::new(
                pixels.snap_x_for_stroke(point.x, stroke_width_phys),
                pixels.snap_y_for_stroke(point.y, stroke_width_phys),
            )
        })
        .collect()
}

fn fill_minimum_mark(
    frame: &mut PaintInputs,
    point: Point,
    color: iced::Color,
    pixels: PixelGeometry,
) {
    if !point.x.is_finite() || !point.y.is_finite() {
        return;
    }
    let size = pixels.logical_width_from_physical(1);
    let x = pixels.snapped_x_span(point.x - size * 0.5, point.x + size * 0.5);
    let y = pixels.snapped_y_span(point.y - size * 0.5, point.y + size * 0.5);
    frame.fill_rectangle(
        Point::new(x.start, y.start),
        Size::new(x.size, y.size),
        color,
    );
}

fn fill_indicator_area(
    frame: &mut PaintInputs,
    raw_points: &[Point],
    snapped_points: &[Point],
    baseline: f32,
    color: iced::Color,
    pixels: PixelGeometry,
) {
    if raw_points.len() < 2
        || raw_points.len() != snapped_points.len()
        || !baseline.is_finite()
        || raw_points
            .iter()
            .any(|point| !point.x.is_finite() || !point.y.is_finite())
        || snapped_points
            .iter()
            .any(|point| !point.x.is_finite() || !point.y.is_finite())
    {
        return;
    }

    let (min_x, max_x, min_y, max_y) = raw_points.iter().fold(
        (f32::INFINITY, f32::NEG_INFINITY, baseline, baseline),
        |(min_x, max_x, min_y, max_y), point| {
            (
                min_x.min(point.x),
                max_x.max(point.x),
                min_y.min(point.y),
                max_y.max(point.y),
            )
        },
    );
    let min_size = pixels.logical_width_from_physical(1);
    if max_x - min_x < min_size || max_y - min_y < min_size {
        let Some(x) = pixels.positive_x_span(min_x, max_x) else {
            return;
        };
        let Some(y) = pixels.positive_y_span(min_y, max_y) else {
            return;
        };
        frame.fill_rectangle(
            Point::new(x.start, y.start),
            Size::new(x.size, y.size),
            color.scale_alpha(0.2),
        );
        return;
    }

    let path = canvas::Path::new(|builder| {
        builder.move_to(snapped_points[0]);
        for point in snapped_points.iter().skip(1) {
            builder.line_to(*point);
        }
        builder.line_to(Point::new(
            snapped_points[snapped_points.len() - 1].x,
            baseline,
        ));
        builder.line_to(Point::new(snapped_points[0].x, baseline));
        builder.close();
    });
    frame.fill(&path, color.scale_alpha(0.2));
}

fn draw_indicator_bar_outline(
    frame: &mut PaintInputs,
    origin: Point,
    size: Size,
    color: iced::Color,
    line_width: f32,
    stroke_style: LineStrokeStyle,
) {
    frame.stroke(
        &canvas::Path::rectangle(origin, size),
        indicator_line_stroke(line_width, stroke_style, color),
    );
}

fn indicator_region_rect(
    plot: Rectangle,
    left_x: f32,
    right_x: f32,
    upper_y: f32,
    lower_y: f32,
    extend_right: bool,
    pixels: PixelGeometry,
) -> Option<Rectangle> {
    if [left_x, right_x, upper_y, lower_y]
        .into_iter()
        .any(|value| !value.is_finite())
    {
        return None;
    }
    let right_x = if extend_right {
        plot.x + plot.width
    } else {
        right_x
    };
    if plot.width <= 0.0 || plot.height <= 0.0 {
        return None;
    }
    let plot_right = plot.x + plot.width;
    let plot_bottom = plot.y + plot.height;
    let left_edge = left_x.min(right_x);
    let right_edge = left_x.max(right_x);
    let top_edge = upper_y.min(lower_y);
    let bottom_edge = upper_y.max(lower_y);
    if right_edge < plot.x
        || left_edge > plot_right
        || bottom_edge < plot.y
        || top_edge > plot_bottom
    {
        return None;
    }
    let x = pixels.positive_x_span_in_bounds(left_edge, right_edge, plot.x, plot_right)?;
    let y = pixels.positive_y_span_in_bounds(top_edge, bottom_edge, plot.y, plot_bottom)?;
    Some(Rectangle {
        x: x.start,
        y: y.start,
        width: x.size,
        height: y.size,
    })
}

fn fill_static_band(
    frame: &mut PaintInputs,
    plot: Rectangle,
    upper_y: f32,
    lower_y: f32,
    color: iced::Color,
    pixels: PixelGeometry,
) {
    let top_edge = upper_y.min(lower_y);
    let bottom_edge = upper_y.max(lower_y);
    if !top_edge.is_finite()
        || !bottom_edge.is_finite()
        || plot.width <= 0.0
        || plot.height <= 0.0
        || bottom_edge < plot.y
        || top_edge > plot.y + plot.height
    {
        return;
    }
    let Some(span) =
        pixels.positive_y_span_in_bounds(top_edge, bottom_edge, plot.y, plot.y + plot.height)
    else {
        return;
    };

    frame.fill_rectangle(
        Point::new(plot.x, span.start),
        Size::new(plot.width, span.size),
        color,
    );
}

fn fill_band_segments(
    frame: &mut PaintInputs,
    segments: Vec<BandSegment>,
    pixels: PixelGeometry,
    mut color_for: impl FnMut(Option<bool>) -> iced::Color,
) {
    let min_size = pixels.logical_width_from_physical(1);
    for segment in segments
        .into_iter()
        .filter(|segment| !segment.points.is_empty())
    {
        let color = color_for(segment.style_by);
        let points = segment.points;
        let (min_x, max_x, min_y, max_y) = points.iter().fold(
            (
                f32::INFINITY,
                f32::NEG_INFINITY,
                f32::INFINITY,
                f32::NEG_INFINITY,
            ),
            |(min_x, max_x, min_y, max_y), point| {
                (
                    min_x.min(point.upper.x).min(point.lower.x),
                    max_x.max(point.upper.x).max(point.lower.x),
                    min_y.min(point.upper.y).min(point.lower.y),
                    max_y.max(point.upper.y).max(point.lower.y),
                )
            },
        );
        if !min_x.is_finite() || !max_x.is_finite() || !min_y.is_finite() || !max_y.is_finite() {
            continue;
        }
        if max_x - min_x < min_size || max_y - min_y < min_size {
            let Some(x) = pixels.positive_x_span(min_x, max_x) else {
                continue;
            };
            let Some(y) = pixels.positive_y_span(min_y, max_y) else {
                continue;
            };
            frame.fill_rectangle(
                Point::new(x.start, y.start),
                Size::new(x.size, y.size),
                color,
            );
            continue;
        }
        if points.len() < 2 {
            continue;
        }
        let path = canvas::Path::new(|builder| {
            builder.move_to(points[0].upper);
            for point in points.iter().skip(1) {
                builder.line_to(point.upper);
            }
            for point in points.iter().rev() {
                builder.line_to(point.lower);
            }
            builder.close();
        });
        frame.fill(&path, color);
    }
}

fn table_color_slot(color: &TableColumnColor, value: OutputValue) -> Option<&str> {
    match color {
        TableColumnColor::Static { slot } => match value {
            OutputValue::Number(value) if value.is_finite() => Some(slot.as_str()),
            OutputValue::Boolean(true) => Some(slot.as_str()),
            OutputValue::Number(_) | OutputValue::Boolean(false) => None,
        },
        TableColumnColor::Signed {
            positive_slot,
            negative_slot,
        } => match value {
            OutputValue::Number(value) if value.is_finite() => Some(if value < 0.0 {
                negative_slot.as_str()
            } else {
                positive_slot.as_str()
            }),
            OutputValue::Number(_) | OutputValue::Boolean(_) => None,
        },
    }
}

// When a box is shorter than a recognizable glyph, sample existing box levels.
// Keep the exact extremes when two or more glyphs fit, and the tip otherwise.
fn point_figure_symbol_levels(
    levels: i64,
    step_y: f32,
    min_gap: f32,
    rising: bool,
) -> impl Iterator<Item = i64> {
    let intervals = ((levels as f64 * f64::from(step_y) / f64::from(min_gap)).floor() as i64)
        .clamp(0, levels.min(300));
    (0..=intervals).map(move |index| {
        if intervals == 0 {
            if rising { levels } else { 0 }
        } else {
            ((i128::from(index) * i128::from(levels)) / i128::from(intervals)) as i64
        }
    })
}

#[cfg(test)]
mod point_figure_symbol_tests {
    use super::{chart_units_have_gap, point_figure_symbol_levels};

    #[test]
    fn scheduled_breaks_separate_lines_at_each_intraday_resolution() {
        use exchange::{Timeframe, UnixMs};
        const REOPEN: u64 = 1_796_252_400_000; // after a one-hour break
        for timeframe in Timeframe::KLINE
            .into_iter()
            .filter(|tf| *tf <= Timeframe::H1)
        {
            let width = timeframe.to_milliseconds();
            let end = UnixMs::new(REOPEN).floor_to(timeframe).as_u64();
            let before = (end - 3_600_000 - width) / width;
            let after = end / width;
            assert!(
                chart_units_have_gap(before as i64, after as i64),
                "{timeframe}"
            );
            assert!(
                !chart_units_have_gap(after as i64, after as i64 + 1),
                "{timeframe}"
            );
        }
    }

    #[test]
    fn draws_every_box_when_letters_fit() {
        assert_eq!(
            point_figure_symbol_levels(4, 12.0, 10.0, true).collect::<Vec<_>>(),
            [0, 1, 2, 3, 4]
        );
    }

    #[test]
    fn dense_columns_keep_extremes_and_short_columns_keep_direction_tip() {
        assert_eq!(
            point_figure_symbol_levels(24, 1.5, 8.0, true).collect::<Vec<_>>(),
            [0, 6, 12, 18, 24]
        );
        assert_eq!(
            point_figure_symbol_levels(2, 1.0, 8.0, true).collect::<Vec<_>>(),
            [2]
        );
        assert_eq!(
            point_figure_symbol_levels(2, 1.0, 8.0, false).collect::<Vec<_>>(),
            [0]
        );
    }

    #[test]
    fn very_long_columns_have_bounded_work_and_keep_their_endpoints() {
        let levels = point_figure_symbol_levels(1_000_000_000, 1.0, 6.0, true).collect::<Vec<_>>();
        assert_eq!(levels.len(), 301);
        assert_eq!(levels.first().copied(), Some(0));
        assert_eq!(levels.last().copied(), Some(1_000_000_000));
    }
}

pub fn candlestick_widths(bar_spacing: f32, pixels: PixelGeometry) -> (i32, i32) {
    let pixel_ratio = pixels.ratio();
    let from = 2.5_f32;
    let to = 4.0_f32;
    let coeff_special = 3.0_f32;

    let mut body_width = if bar_spacing >= from && bar_spacing <= to {
        (coeff_special * pixel_ratio).floor() as i32
    } else {
        let reducing_coeff = 0.2_f32;
        let coeff = 1.0
            - (reducing_coeff * (bar_spacing.max(to) - to).atan()) / (std::f32::consts::PI * 0.5);
        let res = (bar_spacing * coeff * pixel_ratio).floor() as i32;
        let scaled_bar_spacing = (bar_spacing * pixel_ratio).floor() as i32;
        res.min(scaled_bar_spacing).max(pixel_ratio.floor() as i32)
    };

    let max_width = (bar_spacing * pixel_ratio).floor() as i32;
    body_width = body_width.clamp(1, max_width.max(1));
    if body_width >= 2 {
        let wick_width = pixel_ratio.floor() as i32;
        if (wick_width & 1) != (body_width & 1) {
            body_width -= 1;
        }
    }
    let wick_width = (pixel_ratio.floor() as i32).max(1).min(body_width);

    (body_width.max(1), wick_width)
}

thread_local! {
    /// Live price levels drawn by indicators in the current plot paint: (price, colour), for the
    /// price-axis tags. Taken by the widget right after the plot layer is painted.
    pub(in crate::widget::chart::kline) static LEVEL_TAGS: std::cell::RefCell<Vec<(f64, iced::Color)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// A price level's label, laid out after all levels are known.
struct LevelLabel {
    price: f64,
    y: f32,
    end_x: f32,
    text: String,
    color: iced::Color,
}

/// Pine / TradingView placement: the label follows the line's end ("label_style_left") when the
/// plot has room to the right, otherwise it sits above the line, right-aligned. Labels of levels
/// at the same price merge into one ("◆ PW-LOW · SWING-L 20d 3777.01"); labels that would
/// overlap are pushed apart vertically.
fn paint_level_labels(_frame: &mut PaintInputs, _scene: &Scene, labels: Vec<LevelLabel>) {
    LEVEL_LABELS.with(|list| {
        list.borrow_mut()
            .extend(labels.into_iter().map(|label| LevelLabelOut {
                price: label.price,
                y: label.y,
                end_x: label.end_x,
                text: label.text,
                color: label.color,
            }))
    });
}

/// A live level's label waiting for the shared layout (indicators, OI zones, order blocks).
#[derive(Debug, Clone)]
pub struct LevelLabelOut {
    pub price: f64,
    pub y: f32,
    pub end_x: f32,
    pub text: String,
    pub color: iced::Color,
}

thread_local! {
    /// Level labels of the current plot paint; laid out together by `layout_level_labels`.
    pub(in crate::widget::chart::kline) static LEVEL_LABELS: std::cell::RefCell<Vec<LevelLabelOut>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// The highest line among the level labels pushed so far that lies within `top..bottom`.
pub(in crate::widget::chart::kline) fn level_label_line_in(top: f32, bottom: f32) -> Option<f32> {
    LEVEL_LABELS.with(|list| {
        list.borrow()
            .iter()
            .map(|label| label.y)
            .filter(|y| *y >= top && *y <= bottom)
            .min_by(f32::total_cmp)
    })
}

pub(in crate::widget::chart::kline) fn push_level_label(label: LevelLabelOut) {
    LEVEL_LABELS.with(|list| list.borrow_mut().push(label));
}

/// A row of the level column: one or more levels a text row cannot keep apart.
struct LevelRow {
    /// The highest level's line, which decides what still joins the row.
    top: f32,
    center: f32,
    x: f32,
    width: f32,
    parts: Vec<(String, iced::Color)>,
    levels: Vec<(f64, String, iced::Color)>,
}

const LEVEL_SIZE: f32 = 10.5;
const LEVEL_ROW: f32 = LEVEL_SIZE + 4.0;
const LEVEL_JOIN: &str = " + ";
/// Levels named in one row; the rest are counted ("+2") and listed on mouse-over.
const LEVEL_PARTS: usize = 3;

/// A level's text as the chart writes it: how often such levels held is for the mouse-over
/// ("S/R sup 3592.25 \u{b7} held 44% (random 46%, 1245 touches)" -> "S/R sup 3592.25").
fn without_odds(text: &str) -> String {
    text.split(" \u{b7} ")
        .filter(|part| !(part.starts_with("held ") && part.contains("(random ")))
        .collect::<Vec<_>>()
        .join(" \u{b7} ")
}

/// A level's text without its price ("S/R res 3606.10" -> "S/R res").
fn level_name(text: &str, price: f64) -> String {
    let price = format!("{price:.2}");
    let name = text
        .replace(&price, "")
        .replace(['\u{25c6}', '\u{25c7}'], "")
        .split(" \u{b7} ")
        .map(|part| part.split_whitespace().collect::<Vec<_>>().join(" "))
        .map(|part| part.trim_end_matches(':').to_owned())
        // (the price once more, rounded another way)
        .filter(|part| !part.is_empty() && part.parse::<f64>().is_err())
        .collect::<Vec<_>>()
        .join(" \u{b7} ");
    if name.is_empty() {
        text.to_owned()
    } else {
        name
    }
}

/// The first part of a name, short enough to share a row ("ABS M1 · Away ..." -> "ABS M1").
fn short_level_name(name: &str) -> String {
    let name = name
        .split(" \u{b7} ")
        .next()
        .unwrap_or(name)
        .replace("Unfinished high", "Unfinished")
        .replace("Unfinished low", "Unfinished");
    if name.chars().count() <= 22 {
        return name;
    }
    let mut short: String = name.chars().take(21).collect();
    short.push('\u{2026}');
    short
}

/// The different short names of a row's levels.
fn row_names(levels: &[(f64, String, iced::Color)]) -> Vec<(String, iced::Color)> {
    let mut names: Vec<(String, iced::Color)> = Vec::new();
    for (price, text, color) in levels {
        let name = short_level_name(&level_name(text, *price));
        if !names.iter().any(|(n, _)| *n == name) {
            names.push((name, *color));
        }
    }
    names
}

/// What a row says in at most `room` characters: a level alone as it is, else without its
/// price; several as their short names after the price they share ("3598 \u{b7} ABS M1 + S/R sup"),
/// the ones without room counted ("+2").
fn level_parts(levels: &[(f64, String, iced::Color)], room: usize) -> Vec<(String, iced::Color)> {
    if let [(price, text, color)] = levels {
        let fits = |text: &String| text.chars().count() <= room;
        let text = without_odds(text);
        let name = level_name(&text, *price);
        return [text, name.clone(), short_level_name(&name)]
            .into_iter()
            .find(fits)
            .map(|text| (text, *color))
            .into_iter()
            .collect();
    }
    let names = row_names(levels);
    let count = |parts: &[(String, iced::Color)]| {
        parts.iter().map(|p| p.0.chars().count()).sum::<usize>()
            + parts.len().saturating_sub(1) * LEVEL_JOIN.len()
    };
    let grey = iced::Color::from_rgb8(170, 175, 185);
    let mut shown = names.len().min(LEVEL_PARTS);
    while shown > 0 {
        let mut parts = names[..shown].to_vec();
        if names.len() > shown {
            parts.push((format!("{} more", names.len() - shown), grey));
        }
        let mean = levels.iter().map(|l| l.0).sum::<f64>() / levels.len() as f64;
        let mut priced = parts.clone();
        priced[0].0 = format!("{mean:.0} \u{b7} {}", priced[0].0);
        if count(&priced) <= room {
            return priced;
        }
        if count(&parts) <= room {
            return parts;
        }
        shown -= 1;
    }
    shortest_row(&names)
        .into_iter()
        .filter(|(text, _)| text.chars().count() <= room)
        .collect()
}

/// The least a row of several levels says: the first name and how many more ("PW-LOW +2").
fn shortest_row(names: &[(String, iced::Color)]) -> Option<(String, iced::Color)> {
    let (name, color) = names.first()?;
    Some(if names.len() > 1 {
        (format!("{name} +{}", names.len() - 1), *color)
    } else {
        (name.clone(), *color)
    })
}

fn level_width(parts: &[(String, iced::Color)]) -> f32 {
    parts
        .iter()
        .map(|(text, _)| labels::text_width(text, LEVEL_SIZE))
        .sum::<f32>()
        + parts.len().saturating_sub(1) as f32 * labels::text_width(LEVEL_JOIN, LEVEL_SIZE)
}

/// Every level label of the chart in one pass: each beside its line's end (it moves with the
/// candles). Levels closer than a text row share one row ("3597.75-3599.02 · S/R sup + ABS M1"),
/// each in its own colour, with all of them listed on mouse-over; two rows never overlap. A row
/// that would run off the plot moves left up to the newest candle, then says less.
fn level_rows(
    plot: Rectangle,
    candles_end: f32,
    fixed: &[Rectangle],
    mut labels: Vec<LevelLabelOut>,
) -> Vec<LevelRow> {
    let right = plot.x + plot.width;
    labels.retain(|l| {
        l.y >= plot.y
            && l.y <= plot.y + plot.height
            && !l.text.is_empty()
            && l.end_x + ZONE_LABEL_GAP < right
    });
    labels.sort_by(|a, b| a.y.total_cmp(&b.y));
    let mut rows: Vec<LevelRow> = Vec::new();
    for label in labels {
        let x = label.end_x + ZONE_LABEL_GAP;
        let level = (label.price, label.text, label.color);
        let text = without_odds(&level.1);
        let width = labels::text_width(&text, LEVEL_SIZE);
        // a row close above whose text this one would run into (lines end at different places)
        let near = rows.iter_mut().rev().find(|row| {
            label.y - row.top < LEVEL_ROW * 0.95
                && x < row.x + row.width + 8.0
                && row.x < x + width + 8.0
        });
        if let Some(row) = near {
            row.levels.push(level);
            row.parts = level_parts(&row.levels, usize::MAX);
            row.width = level_width(&row.parts);
            row.x = row.x.max(x);
            row.center = (row.top + label.y) * 0.5;
        } else {
            rows.push(LevelRow {
                top: label.y,
                center: label.y,
                x,
                width,
                parts: vec![(text, level.2)],
                levels: vec![level],
            });
        }
    }
    for row in &mut rows {
        let room = |x: f32| {
            // (a hair more: a row moved to just fit must still fit)
            ((right - 2.0 - x) / labels::text_width("0", LEVEL_SIZE) + 0.01).max(0.0) as usize
        };
        // fewer words beside its line's end before moving left over the line
        if row.x + row.width > right - 2.0 {
            row.parts = level_parts(&row.levels, room(row.x));
            row.width = if row.parts.is_empty() {
                level_width(shortest_row(&row_names(&row.levels)).as_slice())
            } else {
                level_width(&row.parts)
            };
        }
        if row.x + row.width > right - 2.0 {
            row.x = (right - 2.0 - row.width).max(candles_end + 6.0).min(row.x);
        }
        row.parts = level_parts(&row.levels, room(row.x));
        row.width = level_width(&row.parts);
    }
    rows.retain(|row| !row.parts.is_empty());
    // labels the plot layers placed themselves stay where they are
    for row in &mut rows {
        let hit = fixed.iter().find(|f| {
            row.x < f.x + f.width
                && f.x < row.x + row.width
                && (row.center - f.center_y()).abs() < (LEVEL_ROW + f.height) * 0.5
        });
        if let Some(f) = hit {
            let away = (LEVEL_ROW + f.height) * 0.5;
            row.center = if row.center < f.center_y() {
                f.center_y() - away
            } else {
                f.center_y() + away
            };
        }
    }
    // joined rows sit between their lines: the next one steps down when it would touch
    for i in 1..rows.len() {
        let (above, rest) = rows.split_at_mut(i);
        let row = &mut rest[0];
        for other in above.iter() {
            if row.x < other.x + other.width + 4.0
                && other.x < row.x + row.width + 4.0
                && (row.center - other.center).abs() < LEVEL_ROW
            {
                row.center = other.center + LEVEL_ROW;
            }
        }
    }
    rows
}

/// Paints the level column (`level_rows`); the boxes it covers, for the names on the candles.
pub(in crate::widget::chart::kline) fn layout_level_labels(
    frame: &mut PaintInputs,
    plot: Rectangle,
    candles_end: f32,
    fixed: &[Rectangle],
    labels: Vec<LevelLabelOut>,
) -> Vec<Rectangle> {
    let rows = level_rows(plot, candles_end, fixed, labels);
    let boxes: Vec<Rectangle> = rows
        .iter()
        .map(|row| {
            Rectangle::new(
                Point::new(row.x - 2.0, row.center - LEVEL_ROW * 0.5),
                iced::Size::new(row.width + 4.0, LEVEL_ROW),
            )
        })
        .collect();
    frame.with_clip(plot, |frame| {
        for (row, area) in rows.into_iter().zip(&boxes) {
            if row.levels.len() > 1 || row.parts[0].0 != row.levels[0].1 {
                labels::tip(labels::Tip {
                    area: *area,
                    lines: row
                        .levels
                        .iter()
                        .map(|(price, text, color)| {
                            (format!("{price:.2}  {}", level_name(text, *price)), *color)
                        })
                        .collect(),
                });
            }
            let mut x = row.x;
            let mut write = |content: String, color: iced::Color| {
                let width = labels::text_width(&content, LEVEL_SIZE);
                frame.fill_text(canvas::Text {
                    content,
                    position: Point::new(x, row.center),
                    color,
                    size: LEVEL_SIZE.into(),
                    align_x: iced::Alignment::Start.into(),
                    align_y: iced::Alignment::Center.into(),
                    font: style::MONO,
                    ..Default::default()
                });
                x += width;
            };
            for (i, (text, color)) in row.parts.into_iter().enumerate() {
                if i > 0 {
                    write(
                        LEVEL_JOIN.to_owned(),
                        iced::Color::from_rgba8(150, 155, 165, 0.8),
                    );
                }
                write(text, color);
            }
        }
    });
    boxes
}

#[cfg(test)]
mod level_row_tests {
    use super::*;

    fn label(price: f64, y: f32, end_x: f32, text: &str) -> LevelLabelOut {
        LevelLabelOut {
            price,
            y,
            end_x,
            text: text.to_owned(),
            color: iced::Color::WHITE,
        }
    }
    fn plot() -> Rectangle {
        Rectangle::new(Point::ORIGIN, iced::Size::new(1000.0, 500.0))
    }
    fn text(row: &LevelRow) -> String {
        row.parts
            .iter()
            .map(|p| p.0.as_str())
            .collect::<Vec<_>>()
            .join(LEVEL_JOIN)
    }

    #[test]
    fn near_levels_share_a_row_and_far_ones_keep_their_own() {
        let rows = level_rows(
            plot(),
            500.0,
            &[],
            vec![
                label(3597.75, 208.0, 600.0, "S/R sup 3597.75"),
                label(3599.02, 200.0, 600.0, "3599.02 \u{b7} ABS M1 \u{b7} Away 3"),
                label(3588.80, 300.0, 600.0, "S/R sup 3588.80"),
            ],
        );
        assert_eq!(rows.len(), 2);
        assert_eq!(text(&rows[0]), "3598 \u{b7} ABS M1 + S/R sup");
        assert_eq!(text(&rows[1]), "S/R sup 3588.80");
    }

    #[test]
    fn a_long_label_says_less_before_it_moves_over_its_line() {
        let long = "\u{25c6} FLIP PW-LOW 3613.13  x4 \u{b7} held 44% (random 50%)";
        let rows = level_rows(plot(), 700.0, &[], vec![label(3613.13, 100.0, 850.0, long)]);
        assert_eq!(rows[0].x, 850.0 + ZONE_LABEL_GAP);
        assert_eq!(text(&rows[0]), "FLIP PW-LOW x4");
        // not even the short name fits there: it moves left, no further than it must
        let rows = level_rows(plot(), 700.0, &[], vec![label(3613.13, 100.0, 960.0, long)]);
        assert!(rows[0].x < 960.0 && rows[0].x > 850.0, "{}", rows[0].x);
        assert_eq!(text(&rows[0]), "FLIP PW-LOW x4");
    }

    #[test]
    fn a_joined_label_says_less_before_it_moves_over_its_line() {
        let labels = vec![
            label(3613.13, 100.0, 860.0, "FLIP PW-LOW 3613.13  x4"),
            label(3612.17, 104.0, 860.0, "S/R res 3612.17"),
        ];
        let rows = level_rows(plot(), 700.0, &[], labels);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].x, 860.0 + ZONE_LABEL_GAP);
        assert_eq!(text(&rows[0]), "FLIP PW-LOW x4 +1");
    }

    #[test]
    fn rows_never_overlap_and_stay_inside_the_plot() {
        let labels = (0..40)
            .map(|i| {
                let price = 3600.0 - f64::from(i);
                label(
                    price,
                    100.0 + 6.0 * i as f32,
                    900.0,
                    "UNTOUCHED W-LOW 4w ago",
                )
            })
            .collect();
        let rows = level_rows(plot(), 850.0, &[], labels);
        assert!(!rows.is_empty());
        for (i, a) in rows.iter().enumerate() {
            assert!(a.x + a.width <= 1000.0, "{} {}", a.x, a.width);
            for b in &rows[i + 1..] {
                assert!((a.center - b.center).abs() >= LEVEL_ROW - 0.01);
            }
        }
    }

    #[test]
    fn how_often_a_level_held_is_left_to_the_mouse_over() {
        let full = "S/R sup 3592.25 \u{b7} held 44% (random 46%, 1245 touches)";
        let rows = level_rows(plot(), 500.0, &[], vec![label(3592.25, 100.0, 545.0, full)]);
        assert_eq!(text(&rows[0]), "S/R sup 3592.25");
        assert_eq!(rows[0].levels[0].1, full);
        let other = "HVN Month \u{b7} Strong 3.2x \u{b7} 12% vol";
        assert_eq!(without_odds(other), other);
    }

    #[test]
    fn a_line_that_ends_off_the_plot_has_no_label() {
        assert!(level_rows(plot(), 500.0, &[], vec![label(1.0, 50.0, 1200.0, "x")]).is_empty());
    }
}

thread_local! {
    /// Label boxes placed so far in this plot paint (left, right, top, bottom), shared by every
    /// indicator and the OI zones so their labels never print over each other.
    static LABEL_SLOTS: std::cell::RefCell<Vec<(f32, f32, f32, f32)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// The boxes of those labels, for the names placed after them.
pub(in crate::widget::chart::kline) fn label_slots() -> Vec<Rectangle> {
    LABEL_SLOTS.with(|slots| {
        slots
            .borrow()
            .iter()
            .map(|(l, r, t, b)| Rectangle::new(Point::new(*l, *t), Size::new(r - l, b - t)))
            .collect()
    })
}

pub(in crate::widget::chart::kline) fn clear_label_slots() {
    LABEL_SLOTS.with(|slots| slots.borrow_mut().clear());
}

/// The vertical centre where a label spanning `left..right` fits without overlapping a label
/// already placed, moving down a line at a time from `center`.
pub(in crate::widget::chart::kline) fn reserve_label_slot(
    left: f32,
    right: f32,
    center: f32,
    line_h: f32,
) -> f32 {
    reserve_slot(left, right, center, line_h, line_h)
}

/// As `reserve_label_slot`, moving up instead (for text anchored at the plot's bottom).
pub(in crate::widget::chart::kline) fn reserve_label_slot_upward(
    left: f32,
    right: f32,
    center: f32,
    line_h: f32,
) -> f32 {
    reserve_slot(left, right, center, line_h, -line_h)
}

fn reserve_slot(left: f32, right: f32, center: f32, line_h: f32, step: f32) -> f32 {
    LABEL_SLOTS.with(|slots| {
        let mut slots = slots.borrow_mut();
        let mut center = center;
        let overlaps = |center: f32, slots: &[(f32, f32, f32, f32)]| {
            slots.iter().any(|(l, r, t, b)| {
                left < *r && right > *l && center + line_h * 0.5 > *t && center - line_h * 0.5 < *b
            })
        };
        let mut tries = 0;
        while overlaps(center, &slots) && tries < 8 {
            center += step;
            tries += 1;
        }
        slots.push((left, right, center - line_h * 0.5, center + line_h * 0.5));
        center
    })
}
