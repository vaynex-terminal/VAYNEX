//! Multi-point drawings (TradingView's channel, pitchfork, trend-based fib extension, pattern,
//! Elliott wave and text tools, plus a Wyckoff schematic labeller): painting, hit testing and
//! handles. The ratio read-outs are measurements of what was drawn, not signals.

use super::{DrawingView, PaintInputs, iced_color, point_segment_distance};
use crate::style;
use data::chart::kline::drawing::{DrawingAnchor, DrawingStyle, PointsKind};
use data::config::theme::ACCENT_COUNT;

use iced::theme::palette::Extended;
use iced::widget::canvas;
use iced::{Point, Rectangle, Size};

/// Far enough to leave any chart: extended lines are clipped to the plot.
const FAR: f32 = 100_000.0;

pub(super) fn extend_segment(a: Point, b: Point, left: bool, right: bool) -> (Point, Point) {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let len = (dx * dx + dy * dy).sqrt();
    if len < 1e-3 {
        return (a, b);
    }
    let (ux, uy) = (dx / len, dy / len);
    // "left" / "right" follow the screen: extend the end that lies on that side
    let (mut a, mut b) = (a, b);
    let a_is_left = a.x <= b.x;
    let extend_a = if a_is_left { left } else { right };
    let extend_b = if a_is_left { right } else { left };
    if extend_a {
        a = Point::new(a.x - ux * FAR, a.y - uy * FAR);
    }
    if extend_b {
        b = Point::new(b.x + ux * FAR, b.y + uy * FAR);
    }
    (a, b)
}

/// The ray from `a` through `b` and beyond.
fn ray(a: Point, b: Point) -> (Point, Point) {
    extend_segment(a, b, a.x > b.x, a.x <= b.x)
}

fn mid(a: Point, b: Point) -> Point {
    Point::new((a.x + b.x) / 2.0, (a.y + b.y) / 2.0)
}

fn ratio(num: i64, den: i64) -> Option<f64> {
    (den != 0).then(|| (num as f64 / den as f64).abs())
}

/// Whether point i is a swing high among its neighbours (screen y grows downwards).
fn is_high(pts: &[Point], i: usize) -> bool {
    let y = pts[i].y;
    let prev = i.checked_sub(1).map(|j| pts[j].y);
    let next = pts.get(i + 1).map(|p| p.y);
    match (prev, next) {
        (Some(p), Some(n)) => y <= (p + n) / 2.0,
        (Some(p), None) => y <= p,
        (None, Some(n)) => y <= n,
        (None, None) => true,
    }
}

impl DrawingView<'_> {
    pub(super) fn points_overlay(&self, points: &[DrawingAnchor]) -> Option<Vec<Point>> {
        points
            .iter()
            .map(|anchor| self.anchor_to_overlay_point(*anchor))
            .collect()
    }

    fn overlay_of(&self, kind: PointsKind, points: &[DrawingAnchor]) -> Option<Vec<Point>> {
        if kind.is_freehand() {
            points
                .iter()
                .map(|anchor| self.freehand_overlay_point(*anchor))
                .collect()
        } else {
            self.points_overlay(points)
        }
    }

    fn points_bounds(&self, points: &[DrawingAnchor]) -> Option<(usize, Rectangle)> {
        let panel_id = points.first()?.panel_id;
        let panel_index = self.context.coordinates.panel_index_for_id(panel_id)?;
        Some((panel_index, self.panel_plot_bounds_in_overlay(panel_index)?))
    }

    /// Segments a click may hit, in overlay coordinates.
    pub(super) fn points_hit_segments(
        &self,
        kind: PointsKind,
        points: &[DrawingAnchor],
        style: DrawingStyle,
    ) -> Vec<(Point, Point)> {
        let Some(pts) = self.overlay_of(kind, points) else {
            return Vec::new();
        };
        let mut segments: Vec<(Point, Point)> = pts.windows(2).map(|w| (w[0], w[1])).collect();
        match kind {
            PointsKind::ParallelChannel if pts.len() >= 3 => {
                let (a, b) = extend_segment(pts[0], pts[1], style.extend_left, style.extend_right);
                let dy = channel_offset(pts[0], pts[1], pts[2]);
                segments = vec![
                    (a, b),
                    (Point::new(a.x, a.y + dy), Point::new(b.x, b.y + dy)),
                ];
            }
            PointsKind::Ellipse if pts.len() >= 2 => {
                let ring = ellipse_points(pts[0], pts[1]);
                segments = ring.windows(2).map(|w| (w[0], w[1])).collect();
            }
            PointsKind::TriangleShape if pts.len() >= 3 => {
                segments.push((pts[2], pts[0]));
            }
            PointsKind::Arc if pts.len() >= 3 => {
                let curve = arc_points(pts[0], pts[1], pts[2]);
                segments = curve.windows(2).map(|w| (w[0], w[1])).collect();
            }
            PointsKind::Pitchfork if pts.len() >= 3 => {
                let m = mid(pts[1], pts[2]);
                segments = vec![ray(pts[0], m), (pts[1], pts[2])];
            }
            PointsKind::FibExtension if pts.len() >= 3 => {
                if let Some(rect) = self.fib_extension_rect(points, &pts, style) {
                    segments.push((
                        Point::new(rect.x, rect.y),
                        Point::new(rect.x + rect.width, rect.y),
                    ));
                    segments.push((
                        Point::new(rect.x, rect.y + rect.height),
                        Point::new(rect.x + rect.width, rect.y + rect.height),
                    ));
                }
            }
            PointsKind::Crossline => {
                if let Some((_, bounds)) = self.points_bounds(points) {
                    let p = pts[0];
                    segments = vec![
                        (
                            Point::new(bounds.x, p.y),
                            Point::new(bounds.x + bounds.width, p.y),
                        ),
                        (
                            Point::new(p.x, bounds.y),
                            Point::new(p.x, bounds.y + bounds.height),
                        ),
                    ];
                }
            }
            PointsKind::Text => {
                let rect = text_rect(&pts[0], style, text_len(""));
                segments = vec![
                    (
                        Point::new(rect.x, rect.y),
                        Point::new(rect.x + rect.width, rect.y),
                    ),
                    (
                        Point::new(rect.x, rect.y + rect.height / 2.0),
                        Point::new(rect.x + rect.width, rect.y + rect.height / 2.0),
                    ),
                    (
                        Point::new(rect.x, rect.y + rect.height),
                        Point::new(rect.x + rect.width, rect.y + rect.height),
                    ),
                ];
            }
            _ => {}
        }
        segments
    }

    /// Screen box of a fixed range profile: the range's bars from their low to their high.
    fn profile_rect(&self, points: &[DrawingAnchor]) -> Option<Rectangle> {
        let pts = self.points_overlay(points)?;
        let (bars, _) = self.range_bars(points)?;
        let hi = bars
            .iter()
            .map(|k| k.high.to_f64())
            .fold(f64::MIN, f64::max);
        let lo = bars.iter().map(|k| k.low.to_f64()).fold(f64::MAX, f64::min);
        let (panel_index, _) = self.points_bounds(points)?;
        let scale = self.context.coordinates.panel_value_scale(panel_index);
        let y_hi = self.y_overlay_for_value(points[0].panel_id, scale.value_to_unit(hi))?;
        let y_lo = self.y_overlay_for_value(points[0].panel_id, scale.value_to_unit(lo))?;
        let left = pts[0].x.min(pts[pts.len() - 1].x);
        let right = pts[0].x.max(pts[pts.len() - 1].x);
        Some(Rectangle::new(
            Point::new(left, y_hi),
            Size::new((right - left).max(2.0), (y_lo - y_hi).max(2.0)),
        ))
    }

    /// The chart's bars between the drawing's first and last point (time charts), and the bar
    /// duration.
    fn range_bars(&self, points: &[DrawingAnchor]) -> Option<(Vec<exchange::Kline>, u64)> {
        use data::chart::kline::drawing::DrawingX;
        let (DrawingX::Time(a), DrawingX::Time(b)) = (points.first()?.x, points.last()?.x) else {
            return None;
        };
        let (from, to) = if a <= b { (a, b) } else { (b, a) };
        let series = self.context.coordinates.series.first()?;
        let all: Vec<exchange::Kline> = match series.points() {
            data::chart::kline::series::KlineSeriesPoints::Time(points) => {
                points.map(|(_, point)| point.kline).collect()
            }
            _ => return None,
        };
        let step = all
            .windows(2)
            .map(|w| w[1].time.as_u64().saturating_sub(w[0].time.as_u64()))
            .filter(|d| *d > 0)
            .min()
            .unwrap_or(60_000);
        let bars: Vec<exchange::Kline> = all
            .into_iter()
            .filter(|k| k.time >= from && k.time <= to)
            .collect();
        (!bars.is_empty()).then_some((bars, step))
    }

    pub(super) fn points_hit(
        &self,
        kind: PointsKind,
        points: &[DrawingAnchor],
        text: &str,
        style: DrawingStyle,
        point: Point,
        tolerance: f32,
    ) -> bool {
        if kind == PointsKind::Text {
            let Some(anchor) = points
                .first()
                .and_then(|a| self.anchor_to_overlay_point(*a))
            else {
                return false;
            };
            let rect = text_rect(&anchor, style, text_len(text));
            return super::contains_inclusive(rect.expand(tolerance), point);
        }
        if matches!(
            kind,
            PointsKind::Callout
                | PointsKind::PriceLabel
                | PointsKind::ArrowUp
                | PointsKind::ArrowDown
        ) {
            let Some(at) = points
                .last()
                .and_then(|a| self.anchor_to_overlay_point(*a))
            else {
                return false;
            };
            let rect = match kind {
                PointsKind::Callout => note_box(at, text, style),
                PointsKind::PriceLabel => {
                    Rectangle::new(Point::new(at.x, at.y - 24.0), Size::new(74.0, 26.0))
                }
                PointsKind::ArrowUp => {
                    Rectangle::new(Point::new(at.x - 8.0, at.y), Size::new(16.0, 24.0))
                }
                _ => Rectangle::new(Point::new(at.x - 8.0, at.y - 24.0), Size::new(16.0, 24.0)),
            };
            if super::contains_inclusive(rect.expand(tolerance), point) {
                return true;
            }
            if kind != PointsKind::Callout {
                return false;
            }
        }
        // the edges of a profile's range, not its inside (the chart under it stays draggable)
        let near_edges = |rect: Rectangle| {
            let (l, r, t, b) = (rect.x, rect.x + rect.width, rect.y, rect.y + rect.height);
            [
                (Point::new(l, t), Point::new(r, t)),
                (Point::new(r, t), Point::new(r, b)),
                (Point::new(r, b), Point::new(l, b)),
                (Point::new(l, b), Point::new(l, t)),
            ]
            .into_iter()
            .any(|(a, b)| point_segment_distance(point, a, b) <= tolerance)
        };
        if matches!(kind, PointsKind::VolumeProfile | PointsKind::Tpo) {
            return self.profile_rect(points).is_some_and(near_edges);
        }
        // a fib extension on its level lines (and, below, the lines between its points)
        if kind == PointsKind::FibExtension
            && let Some(pts) = self.points_overlay(points)
            && pts.len() >= 3
            && let Some(rect) = self.fib_extension_rect(points, &pts, style)
            && self.fib_extension_levels_hit(points, style, rect, point, tolerance)
        {
            return true;
        }
        self.points_hit_segments(kind, points, style)
            .into_iter()
            .any(|(a, b)| point_segment_distance(point, a, b) <= tolerance)
    }

    fn fib_extension_levels_hit(
        &self,
        points: &[DrawingAnchor],
        style: DrawingStyle,
        rect: Rectangle,
        point: Point,
        tolerance: f32,
    ) -> bool {
        let Some((panel_index, _)) = self.points_bounds(points) else {
            return false;
        };
        let scale = self.context.coordinates.panel_value_scale(panel_index);
        let (a, b, c) = (
            scale.unit_to_value(points[0].y_unit),
            scale.unit_to_value(points[1].y_unit),
            scale.unit_to_value(points[2].y_unit),
        );
        style.fib.active().any(|level| {
            self.y_overlay_for_value(points[2].panel_id, scale.value_to_unit(c + (b - a) * level))
                .is_some_and(|y| {
                    point_segment_distance(
                        point,
                        Point::new(rect.x, y),
                        Point::new(rect.x + rect.width, y),
                    ) <= tolerance
                })
        })
    }

    /// Screen box of a trend-based fib extension's levels.
    fn fib_extension_rect(
        &self,
        points: &[DrawingAnchor],
        pts: &[Point],
        style: DrawingStyle,
    ) -> Option<Rectangle> {
        let (panel_index, bounds) = self.points_bounds(points)?;
        let scale = self.context.coordinates.panel_value_scale(panel_index);
        let (a, b, c) = (
            scale.unit_to_value(points[0].y_unit),
            scale.unit_to_value(points[1].y_unit),
            scale.unit_to_value(points[2].y_unit),
        );
        let ys: Vec<f32> = style
            .fib
            .active()
            .filter_map(|level| {
                let unit = scale.value_to_unit(c + (b - a) * level);
                self.y_overlay_for_value(points[2].panel_id, unit)
            })
            .collect();
        let top = ys.iter().copied().fold(f32::MAX, f32::min);
        let bottom = ys.iter().copied().fold(f32::MIN, f32::max);
        if !top.is_finite() || !bottom.is_finite() {
            return None;
        }
        let (left, right) = fib_extension_x(pts, style, bounds);
        Some(Rectangle::new(
            Point::new(left, top),
            Size::new(right - left, (bottom - top).max(1.0)),
        ))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_points(
        &self,
        frame: &mut PaintInputs,
        kind: PointsKind,
        points: &[DrawingAnchor],
        text: &str,
        style: DrawingStyle,
        stroke: canvas::Stroke<'static>,
        palette: &Extended,
        generated_accents: &[iced::Color; ACCENT_COUNT],
    ) {
        let Some(pts) = self.overlay_of(kind, points) else {
            return;
        };
        let Some((panel_index, bounds)) = self.points_bounds(points) else {
            return;
        };
        if pts.is_empty() {
            return;
        }
        let color = iced_color(style.stroke_color, palette, generated_accents);
        let fill = style
            .fill_color
            .map(|fill| iced_color(fill, palette, generated_accents));
        let width = stroke.width;
        let dashed = |alpha: f32| {
            canvas::Stroke {
                line_dash: canvas::LineDash {
                    segments: &[4.0, 4.0],
                    offset: 0,
                },
                ..Default::default()
            }
            .with_color(color.scale_alpha(alpha))
            .with_width(1.0)
        };
        let scale = self.context.coordinates.panel_value_scale(panel_index);
        let fmt = |v: f64| {
            self.context
                .coordinates
                .format_panel_axis_value(panel_index, v, 0.01)
        };
        let units: Vec<i64> = points.iter().map(|p| p.y_unit.0).collect();
        let text_color = palette.background.base.text;
        let size = style.text_size.clamp(8.0, 40.0);
        let right_edge = bounds.x + bounds.width;
        let bottom_edge = bounds.y + bounds.height;
        let bar_px = self.context.scene.logical_bar_spacing().max(0.5);

        let put = |frame: &mut PaintInputs,
                   content: String,
                   at: Point,
                   above: bool,
                   color: iced::Color,
                   size: f32| {
            frame.fill_text(canvas::Text {
                content,
                position: Point::new(at.x, if above { at.y - 6.0 } else { at.y + 6.0 }),
                color,
                size: size.into(),
                align_x: iced::Alignment::Center.into(),
                align_y: if above {
                    iced::Alignment::End
                } else {
                    iced::Alignment::Start
                }
                .into(),
                font: style::MONO,
                ..Default::default()
            });
        };
        let note = |frame: &mut PaintInputs, content: String, at: Point, color: iced::Color| {
            frame.fill_text(canvas::Text {
                content,
                position: at,
                color,
                size: 10.5.into(),
                align_x: iced::Alignment::Center.into(),
                align_y: iced::Alignment::Center.into(),
                font: style::MONO,
                ..Default::default()
            });
        };
        let polyline = |frame: &mut PaintInputs, pts: &[Point], stroke: canvas::Stroke<'_>| {
            if pts.len() < 2 {
                return;
            }
            let path = canvas::Path::new(|b| {
                b.move_to(pts[0]);
                for p in &pts[1..] {
                    b.line_to(*p);
                }
            });
            frame.stroke(&path, stroke);
        };
        let polygon = |frame: &mut PaintInputs, pts: &[Point], color: iced::Color| {
            if pts.len() < 3 {
                return;
            }
            let path = canvas::Path::new(|b| {
                b.move_to(pts[0]);
                for p in &pts[1..] {
                    b.line_to(*p);
                }
                b.close();
            });
            frame.fill(&path, color);
        };
        // labels of the many-line tools (fans, time zones, grids) skip a spot already taken
        let taken = std::cell::RefCell::new(Vec::<Rectangle>::new());
        let note_free =
            |frame: &mut PaintInputs, content: String, at: Point, color: iced::Color| {
                let w = content.chars().count() as f32 * 6.4 + 4.0;
                let rect =
                    Rectangle::new(Point::new(at.x - w / 2.0, at.y - 6.5), Size::new(w, 13.0));
                let mut taken = taken.borrow_mut();
                if taken.iter().any(|other| other.intersects(&rect)) {
                    return;
                }
                taken.push(rect);
                note(frame, content, at, color);
            };
        let labels = kind.labels();
        let draw_labels = |frame: &mut PaintInputs, color: iced::Color| {
            for (i, label) in labels.iter().enumerate().take(pts.len()) {
                if !label.is_empty() {
                    put(
                        frame,
                        (*label).to_owned(),
                        pts[i],
                        is_high(&pts, i),
                        color,
                        size,
                    );
                }
            }
        };

        if matches!(kind, PointsKind::VolumeProfile | PointsKind::Tpo) {
            frame.with_clip(bounds, |frame| {
                self.draw_range_profile(
                    frame,
                    kind,
                    points,
                    &pts,
                    style,
                    color,
                    palette,
                    panel_index,
                );
            });
            return;
        }
        frame.with_clip(bounds, |frame| match kind {
            PointsKind::Text => {
                frame.fill_text(canvas::Text {
                    content: if text.is_empty() {
                        "Text".to_owned()
                    } else {
                        text.to_owned()
                    },
                    position: pts[0],
                    color,
                    size: size.into(),
                    align_x: iced::Alignment::Start.into(),
                    align_y: iced::Alignment::Center.into(),
                    ..Default::default()
                });
            }
            PointsKind::Path => polyline(frame, &pts, stroke),
            PointsKind::Brush | PointsKind::Highlighter => {
                let round = canvas::Stroke {
                    line_cap: canvas::LineCap::Round,
                    line_join: canvas::LineJoin::Round,
                    ..stroke
                };
                // through the middles of the mouse's points: no corners where it turned
                let path = canvas::Path::new(|b| {
                    b.move_to(pts[0]);
                    for pair in pts.windows(2).skip(1) {
                        b.quadratic_curve_to(pair[0], mid(pair[0], pair[1]));
                    }
                    if let Some(last) = pts.last() {
                        b.line_to(*last);
                    }
                });
                frame.stroke(&path, round);
            }
            PointsKind::Ellipse => {
                if pts.len() < 2 {
                    return;
                }
                let ring = ellipse_points(pts[0], pts[1]);
                if let Some(fill) = fill {
                    polygon(frame, &ring, fill);
                }
                polyline(frame, &ring, stroke);
            }
            PointsKind::TriangleShape => {
                if pts.len() < 3 {
                    polyline(frame, &pts, stroke);
                    return;
                }
                if let Some(fill) = fill {
                    polygon(frame, &pts, fill);
                }
                polyline(frame, &[pts[0], pts[1], pts[2], pts[0]], stroke);
            }
            PointsKind::Arc => {
                if pts.len() < 3 {
                    polyline(frame, &pts, stroke);
                    return;
                }
                polyline(frame, &arc_points(pts[0], pts[1], pts[2]), stroke);
            }
            PointsKind::Callout => {
                let at = pts[pts.len() - 1];
                let rect = note_box(at, text, style);
                if pts.len() >= 2 {
                    let from = Point::new(
                        pts[0].x.clamp(rect.x, rect.x + rect.width),
                        pts[0].y.clamp(rect.y, rect.y + rect.height),
                    );
                    frame.stroke(&canvas::Path::line(pts[0], from), stroke);
                    frame.fill(&canvas::Path::circle(pts[0], 2.5), color);
                }
                let shape =
                    canvas::Path::rounded_rectangle(rect.position(), rect.size(), 4.0.into());
                frame.fill(&shape, palette.background.base.color.scale_alpha(0.92));
                frame.stroke(&shape, stroke);
                frame.fill_text(canvas::Text {
                    content: if text.is_empty() {
                        "Text".to_owned()
                    } else {
                        text.to_owned()
                    },
                    position: rect.center(),
                    color: text_color,
                    size: size.into(),
                    align_x: iced::Alignment::Center.into(),
                    align_y: iced::Alignment::Center.into(),
                    ..Default::default()
                });
            }
            PointsKind::PriceLabel => {
                let p = pts[0];
                let content = fmt(scale.unit_to_value(points[0].y_unit));
                let w = content.chars().count() as f32 * 11.0 * 0.62 + 12.0;
                let top = p.y - 24.0;
                polygon(
                    frame,
                    &[
                        p,
                        Point::new(p.x + 6.0, top + 17.0),
                        Point::new(p.x + 6.0, top),
                        Point::new(p.x + 6.0 + w, top),
                        Point::new(p.x + 6.0 + w, top + 17.0),
                        Point::new(p.x + 14.0, top + 17.0),
                    ],
                    color,
                );
                frame.fill_text(canvas::Text {
                    content,
                    position: Point::new(p.x + 6.0 + w / 2.0, top + 8.5),
                    color: if color.relative_luminance() > 0.4 {
                        iced::Color::BLACK
                    } else {
                        iced::Color::WHITE
                    },
                    size: 11.0.into(),
                    align_x: iced::Alignment::Center.into(),
                    align_y: iced::Alignment::Center.into(),
                    font: style::MONO,
                    ..Default::default()
                });
            }
            PointsKind::ArrowUp | PointsKind::ArrowDown => {
                // the tip on the price, the shaft away from it
                let p = pts[0];
                let up = kind == PointsKind::ArrowUp;
                let y = |dy: f32| if up { p.y + dy } else { p.y - dy };
                polygon(
                    frame,
                    &[
                        p,
                        Point::new(p.x + 7.0, y(10.0)),
                        Point::new(p.x + 2.5, y(10.0)),
                        Point::new(p.x + 2.5, y(22.0)),
                        Point::new(p.x - 2.5, y(22.0)),
                        Point::new(p.x - 2.5, y(10.0)),
                        Point::new(p.x - 7.0, y(10.0)),
                    ],
                    color,
                );
                if !text.is_empty() {
                    put(frame, text.to_owned(), Point::new(p.x, y(20.0)), !up, color, size);
                }
            }

            PointsKind::Crossline => {
                let p = pts[0];
                frame.stroke(
                    &canvas::Path::line(Point::new(bounds.x, p.y), Point::new(right_edge, p.y)),
                    stroke,
                );
                frame.stroke(
                    &canvas::Path::line(Point::new(p.x, bounds.y), Point::new(p.x, bottom_edge)),
                    stroke,
                );
            }
            PointsKind::InfoLine | PointsKind::TrendAngle => {
                if pts.len() < 2 {
                    return;
                }
                let (a, b) = (pts[0], pts[1]);
                frame.stroke(&canvas::Path::line(a, b), stroke);
                let theta = (b.y - a.y).atan2(b.x - a.x);
                let degrees = -theta.to_degrees();
                if kind == PointsKind::TrendAngle {
                    let dir = if b.x >= a.x { 1.0 } else { -1.0 };
                    frame.stroke(
                        &canvas::Path::line(a, Point::new(a.x + dir * 60.0, a.y)),
                        dashed(0.7),
                    );
                    let start = if dir > 0.0 { 0.0 } else { std::f32::consts::PI };
                    frame.stroke(
                        &canvas::Path::new(|path| {
                            path.arc(canvas::path::Arc {
                                center: a,
                                radius: 34.0,
                                start_angle: iced::Radians(start),
                                end_angle: iced::Radians(theta),
                            });
                        }),
                        canvas::Stroke::default()
                            .with_color(color.scale_alpha(0.8))
                            .with_width(1.0),
                    );
                    note_free(
                        frame,
                        format!("{degrees:.1}°"),
                        Point::new(
                            a.x + dir * 70.0,
                            a.y + if theta < 0.0 { -10.0 } else { 10.0 },
                        ),
                        color,
                    );
                } else {
                    let (pa, pb) = (
                        scale.unit_to_value(points[0].y_unit),
                        scale.unit_to_value(points[1].y_unit),
                    );
                    let change = pb - pa;
                    let pct = if pa.abs() > 1e-12 {
                        100.0 * change / pa
                    } else {
                        0.0
                    };
                    let bars = ((b.x - a.x) / bar_px).round() as i64;
                    let span = match (points[0].x, points[1].x) {
                        (
                            data::chart::kline::drawing::DrawingX::Time(t0),
                            data::chart::kline::drawing::DrawingX::Time(t1),
                        ) => {
                            let ms = t1.as_u64().abs_diff(t0.as_u64());
                            let (d, h, m) = (
                                ms / 86_400_000,
                                ms % 86_400_000 / 3_600_000,
                                ms % 3_600_000 / 60_000,
                            );
                            if d > 0 {
                                format!("{d}d {h}h")
                            } else if h > 0 {
                                format!("{h}h {m}m")
                            } else {
                                format!("{m}m")
                            }
                        }
                        _ => String::new(),
                    };
                    let lines = [
                        format!(
                            "{}{} ({pct:+.2}%)",
                            if change >= 0.0 { "+" } else { "-" },
                            fmt(change.abs())
                        ),
                        format!("{bars} bars, {span}"),
                        format!("{degrees:.1}°"),
                    ];
                    let at = Point::new(b.x + 8.0, b.y);
                    let w = lines.iter().map(|l| l.chars().count()).max().unwrap_or(0) as f32 * 6.4
                        + 10.0;
                    frame.fill_rectangle(
                        Point::new(at.x - 4.0, at.y - 22.0),
                        Size::new(w, 44.0),
                        palette.background.base.color.scale_alpha(0.88),
                    );
                    for (i, line) in lines.into_iter().enumerate() {
                        frame.fill_text(canvas::Text {
                            content: line,
                            position: Point::new(at.x, at.y - 14.0 + i as f32 * 14.0),
                            color: if i == 0 {
                                if change >= 0.0 {
                                    palette.success.base.color
                                } else {
                                    palette.danger.base.color
                                }
                            } else {
                                text_color
                            },
                            size: 10.5.into(),
                            align_y: iced::Alignment::Center.into(),
                            font: style::MONO,
                            ..Default::default()
                        });
                    }
                }
            }
            PointsKind::RegressionTrend => {
                // least squares line of the closes between the two clicks, +- 2 standard deviations
                let Some((bars, _)) = self.range_bars(points) else {
                    polyline(frame, &pts, stroke);
                    return;
                };
                if bars.len() < 3 {
                    return;
                }
                let n = bars.len() as f64;
                let (mut sx, mut sy, mut sxy, mut sxx) = (0.0, 0.0, 0.0, 0.0);
                for (i, k) in bars.iter().enumerate() {
                    let (x, y) = (i as f64, k.close.to_f64());
                    sx += x;
                    sy += y;
                    sxy += x * y;
                    sxx += x * x;
                }
                let den = n * sxx - sx * sx;
                let slope = if den != 0.0 {
                    (n * sxy - sx * sy) / den
                } else {
                    0.0
                };
                let intercept = (sy - slope * sx) / n;
                let sd = (bars
                    .iter()
                    .enumerate()
                    .map(|(i, k)| (k.close.to_f64() - (intercept + slope * i as f64)).powi(2))
                    .sum::<f64>()
                    / n)
                    .sqrt();
                let x_of = |bar: &exchange::Kline| {
                    self.x_overlay_for_anchor(data::chart::kline::drawing::DrawingX::Time(bar.time))
                };
                let (Some(x0), Some(x1)) = (x_of(&bars[0]), x_of(&bars[bars.len() - 1])) else {
                    return;
                };
                let last = n - 1.0;
                let line_at = |offset: f64| -> Option<(Point, Point)> {
                    let y0 = self.y_overlay_for_value(
                        points[0].panel_id,
                        scale.value_to_unit(intercept + offset),
                    )?;
                    let y1 = self.y_overlay_for_value(
                        points[0].panel_id,
                        scale.value_to_unit(intercept + slope * last + offset),
                    )?;
                    let (a, b) = (Point::new(x0, y0), Point::new(x1, y1));
                    Some(extend_segment(a, b, style.extend_left, style.extend_right))
                };
                let (Some(mid), Some(up), Some(down)) =
                    (line_at(0.0), line_at(2.0 * sd), line_at(-2.0 * sd))
                else {
                    return;
                };
                if let Some(fill) = fill {
                    polygon(frame, &[up.0, up.1, down.1, down.0], fill);
                }
                frame.stroke(&canvas::Path::line(up.0, up.1), stroke);
                frame.stroke(&canvas::Path::line(down.0, down.1), stroke);
                frame.stroke(&canvas::Path::line(mid.0, mid.1), dashed(0.9));
            }
            PointsKind::FlatTopBottom => {
                if pts.len() < 3 {
                    polyline(frame, &pts, stroke);
                    return;
                }
                let (a, b, c) = (pts[0], pts[1], pts[2]);
                let (fa, fb) = (Point::new(a.x, c.y), Point::new(b.x, c.y));
                if let Some(fill) = fill {
                    polygon(frame, &[a, b, fb, fa], fill);
                }
                frame.stroke(&canvas::Path::line(a, b), stroke);
                frame.stroke(&canvas::Path::line(fa, fb), stroke);
            }
            PointsKind::DisjointChannel => {
                if pts.len() < 4 {
                    polyline(frame, &pts, stroke);
                    return;
                }
                if let Some(fill) = fill {
                    polygon(frame, &[pts[0], pts[1], pts[3], pts[2]], fill);
                }
                frame.stroke(&canvas::Path::line(pts[0], pts[1]), stroke);
                frame.stroke(&canvas::Path::line(pts[2], pts[3]), stroke);
            }
            PointsKind::SchiffPitchfork
            | PointsKind::ModifiedSchiffPitchfork
            | PointsKind::InsidePitchfork => {
                if pts.len() < 3 {
                    polyline(frame, &pts, stroke);
                    return;
                }
                let (p0, p1, p2) = (pts[0], pts[1], pts[2]);
                // Schiff: the handle moved half way to the first swing in price; modified: in time too
                let origin = match kind {
                    PointsKind::SchiffPitchfork => Point::new(p0.x, (p0.y + p1.y) / 2.0),
                    // inside: the handle halfway from the first pivot to the middle of the others
                    PointsKind::InsidePitchfork => mid(p0, mid(p1, p2)),
                    _ => mid(p0, p1),
                };
                let m = mid(p1, p2);
                let (dx, dy) = (m.x - origin.x, m.y - origin.y);
                let median = ray(origin, m);
                let upper = ray(p1, Point::new(p1.x + dx, p1.y + dy));
                let lower = ray(p2, Point::new(p2.x + dx, p2.y + dy));
                if let Some(fill) = fill {
                    polygon(frame, &[upper.0, upper.1, lower.1, lower.0], fill);
                }
                frame.stroke(&canvas::Path::line(median.0, median.1), stroke);
                frame.stroke(&canvas::Path::line(upper.0, upper.1), stroke);
                frame.stroke(&canvas::Path::line(lower.0, lower.1), stroke);
                frame.stroke(&canvas::Path::line(p1, p2), dashed(0.8));
                frame.stroke(&canvas::Path::line(p0, origin), dashed(0.6));
            }
            PointsKind::FibChannel => {
                if pts.len() < 3 {
                    polyline(frame, &pts, stroke);
                    return;
                }
                let dy = channel_offset(pts[0], pts[1], pts[2]);
                for level in style.fib.active() {
                    let off = dy * level as f32;
                    let (a, b) = extend_segment(
                        Point::new(pts[0].x, pts[0].y + off),
                        Point::new(pts[1].x, pts[1].y + off),
                        style.extend_left,
                        style.extend_right,
                    );
                    let key = (level - 0.618).abs() < 1e-6 || (level - 1.0).abs() < 1e-6;
                    let c = if key {
                        palette.warning.base.color
                    } else {
                        color
                    };
                    frame.stroke(
                        &canvas::Path::line(a, b),
                        canvas::Stroke::default()
                            .with_color(c.scale_alpha(0.9))
                            .with_width(1.0),
                    );
                    let end = if pts[1].x >= pts[0].x { b } else { a };
                    note_free(
                        frame,
                        data::chart::kline::drawing::trim_number(level),
                        Point::new(end.x.min(right_edge - 20.0) + 14.0, end.y),
                        c,
                    );
                }
            }
            PointsKind::FibTimeZone | PointsKind::CyclicLines => {
                if pts.len() < 2 {
                    return;
                }
                let x0 = pts[0].x;
                let dx = pts[1].x - pts[0].x;
                if dx.abs() < 2.0 {
                    return;
                }
                let steps: Vec<f32> = if kind == PointsKind::FibTimeZone {
                    vec![
                        0.0, 1.0, 2.0, 3.0, 5.0, 8.0, 13.0, 21.0, 34.0, 55.0, 89.0, 144.0, 233.0,
                    ]
                } else {
                    (0..400).map(|k| k as f32).collect()
                };
                for k in steps {
                    let x = x0 + dx * k;
                    if (dx > 0.0 && x > right_edge) || (dx < 0.0 && x < bounds.x) {
                        break;
                    }
                    frame.stroke(
                        &canvas::Path::line(Point::new(x, bounds.y), Point::new(x, bottom_edge)),
                        stroke,
                    );
                    if kind == PointsKind::FibTimeZone {
                        note_free(
                            frame,
                            format!("{k}"),
                            Point::new(x + 8.0, bounds.y + 10.0),
                            color,
                        );
                    }
                }
            }
            PointsKind::TrendFibTime => {
                polyline(frame, &pts, dashed(0.7));
                if pts.len() < 3 {
                    return;
                }
                let dx = pts[1].x - pts[0].x;
                for level in [
                    0.0f32, 0.382, 0.5, 0.618, 1.0, 1.382, 1.618, 2.0, 2.382, 2.618, 3.0, 3.618,
                    4.236,
                ] {
                    let x = pts[2].x + dx * level;
                    if x < bounds.x || x > right_edge {
                        continue;
                    }
                    let key = (level - 1.0).abs() < 1e-6 || (level - 1.618).abs() < 1e-6;
                    let c = if key {
                        palette.warning.base.color
                    } else {
                        color
                    };
                    frame.stroke(
                        &canvas::Path::line(Point::new(x, bounds.y), Point::new(x, bottom_edge)),
                        canvas::Stroke::default()
                            .with_color(c.scale_alpha(0.8))
                            .with_width(1.0),
                    );
                    note_free(
                        frame,
                        data::chart::kline::drawing::trim_number(level as f64),
                        Point::new(x + 12.0, bottom_edge - 10.0),
                        c,
                    );
                }
            }
            PointsKind::FibSpeedFan | PointsKind::GannFan => {
                if pts.len() < 2 {
                    return;
                }
                let (o, e) = (pts[0], pts[1]);
                let (dx, dy) = (e.x - o.x, e.y - o.y);
                let mut lines: Vec<(Point, String)> = Vec::new();
                if kind == PointsKind::FibSpeedFan {
                    for r in [0.25f32, 0.382, 0.5, 0.618, 0.75, 1.0] {
                        lines.push((
                            Point::new(e.x, o.y + dy * r),
                            data::chart::kline::drawing::trim_number(r as f64),
                        ));
                        if r < 1.0 {
                            lines.push((
                                Point::new(o.x + dx * r, e.y),
                                data::chart::kline::drawing::trim_number(r as f64),
                            ));
                        }
                    }
                    frame.stroke(
                        &canvas::Path::rectangle(
                            Point::new(o.x.min(e.x), o.y.min(e.y)),
                            Size::new(dx.abs(), dy.abs()),
                        ),
                        dashed(0.4),
                    );
                } else {
                    for k in [8.0f32, 4.0, 3.0, 2.0] {
                        lines.push((Point::new(o.x + dx, o.y + dy / k), format!("1x{k}")));
                    }
                    lines.push((e, "1x1".to_owned()));
                    for k in [2.0f32, 3.0, 4.0, 8.0] {
                        lines.push((Point::new(o.x + dx / k, o.y + dy), format!("{k}x1")));
                    }
                }
                for (target, name) in lines {
                    let (a, b) = ray(o, target);
                    let one = name == "1" || name == "1x1";
                    frame.stroke(
                        &canvas::Path::line(a, b),
                        if one {
                            stroke
                        } else {
                            canvas::Stroke::default()
                                .with_color(color.scale_alpha(0.75))
                                .with_width(1.0)
                        },
                    );
                    note_free(frame, name, Point::new(target.x + 10.0, target.y), color);
                }
            }
            PointsKind::FibCircles | PointsKind::FibSpeedArcs => {
                if pts.len() < 2 {
                    return;
                }
                let (o, e) = (pts[0], pts[1]);
                let r = ((e.x - o.x).powi(2) + (e.y - o.y).powi(2)).sqrt();
                if r < 2.0 {
                    return;
                }
                frame.stroke(&canvas::Path::line(o, e), dashed(0.6));
                let levels: &[f32] = if kind == PointsKind::FibCircles {
                    &[0.236, 0.382, 0.5, 0.618, 0.786, 1.0, 1.618, 2.618]
                } else {
                    &[0.236, 0.382, 0.5, 0.618, 0.786, 1.0]
                };
                // arcs open towards the second point: above it or below it
                let (start, end) = if e.y <= o.y {
                    (std::f32::consts::PI, 2.0 * std::f32::consts::PI)
                } else {
                    (0.0, std::f32::consts::PI)
                };
                for level in levels {
                    let key = (*level - 0.618).abs() < 1e-6 || (*level - 1.0).abs() < 1e-6;
                    let c = if key {
                        palette.warning.base.color
                    } else {
                        color
                    };
                    let path = canvas::Path::new(|path| {
                        if kind == PointsKind::FibCircles {
                            path.circle(o, r * level);
                        } else {
                            path.arc(canvas::path::Arc {
                                center: o,
                                radius: r * level,
                                start_angle: iced::Radians(start),
                                end_angle: iced::Radians(end),
                            });
                        }
                    });
                    frame.stroke(
                        &path,
                        canvas::Stroke::default()
                            .with_color(c.scale_alpha(0.85))
                            .with_width(1.0),
                    );
                    let label_y = if e.y <= o.y {
                        o.y - r * level
                    } else {
                        o.y + r * level
                    };
                    note_free(
                        frame,
                        data::chart::kline::drawing::trim_number(*level as f64),
                        Point::new(o.x, label_y),
                        c,
                    );
                }
            }
            PointsKind::Pitchfan => {
                if pts.len() < 3 {
                    polyline(frame, &pts, stroke);
                    return;
                }
                let (o, p1, p2) = (pts[0], pts[1], pts[2]);
                frame.stroke(&canvas::Path::line(p1, p2), dashed(0.7));
                for r in [0.0f32, 0.25, 0.382, 0.5, 0.618, 0.75, 1.0] {
                    let t = Point::new(p1.x + (p2.x - p1.x) * r, p1.y + (p2.y - p1.y) * r);
                    let (a, b) = ray(o, t);
                    let key = (r - 0.5).abs() < 1e-6;
                    frame.stroke(
                        &canvas::Path::line(a, b),
                        if key {
                            stroke
                        } else {
                            canvas::Stroke::default()
                                .with_color(color.scale_alpha(0.7))
                                .with_width(1.0)
                        },
                    );
                    note_free(
                        frame,
                        data::chart::kline::drawing::trim_number(r as f64),
                        Point::new(t.x + 12.0, t.y),
                        color,
                    );
                }
            }
            PointsKind::GannBox | PointsKind::GannSquare => {
                if pts.len() < 2 {
                    return;
                }
                let (o, e) = (pts[0], pts[1]);
                let (left, right) = (o.x.min(e.x), o.x.max(e.x));
                let (top, bottom) = (o.y.min(e.y), o.y.max(e.y));
                let levels: &[f32] = if kind == PointsKind::GannBox {
                    &[0.0, 0.25, 0.382, 0.5, 0.618, 0.75, 1.0]
                } else {
                    &[0.0, 0.25, 0.5, 0.75, 1.0]
                };
                if let Some(fill) = fill {
                    frame.fill_rectangle(
                        Point::new(left, top),
                        Size::new(right - left, bottom - top),
                        fill.scale_alpha(0.5),
                    );
                }
                for level in levels {
                    let x = left + (right - left) * level;
                    let y = top + (bottom - top) * level;
                    let edge = *level == 0.0 || *level == 1.0;
                    let st = if edge {
                        stroke
                    } else {
                        canvas::Stroke::default()
                            .with_color(color.scale_alpha(0.55))
                            .with_width(1.0)
                    };
                    frame.stroke(
                        &canvas::Path::line(Point::new(x, top), Point::new(x, bottom)),
                        st,
                    );
                    frame.stroke(
                        &canvas::Path::line(Point::new(left, y), Point::new(right, y)),
                        st,
                    );
                    if kind == PointsKind::GannBox && !edge {
                        note_free(
                            frame,
                            data::chart::kline::drawing::trim_number(*level as f64),
                            Point::new(x, top - 8.0),
                            color,
                        );
                    }
                }
                if kind == PointsKind::GannSquare {
                    frame.stroke(
                        &canvas::Path::line(Point::new(left, top), Point::new(right, bottom)),
                        dashed(0.8),
                    );
                    frame.stroke(
                        &canvas::Path::line(Point::new(left, bottom), Point::new(right, top)),
                        dashed(0.8),
                    );
                }
            }
            PointsKind::TrianglePattern | PointsKind::ThreeDrives => {
                if let Some(fill) = fill
                    && kind == PointsKind::TrianglePattern
                    && pts.len() >= 3
                {
                    polygon(frame, &pts, fill);
                }
                polyline(frame, &pts, stroke);
                if kind == PointsKind::TrianglePattern && pts.len() >= 4 {
                    for (a, b) in [(0usize, 2usize), (1, 3)] {
                        let (s0, e0) = ray(pts[a], pts[b]);
                        frame.stroke(&canvas::Path::line(s0, e0), dashed(0.6));
                    }
                }
                if kind == PointsKind::ThreeDrives {
                    for (a, b) in [(1usize, 3usize), (3, 5)] {
                        if b < pts.len() {
                            frame.stroke(&canvas::Path::line(pts[a], pts[b]), dashed(0.6));
                            if let Some(r) =
                                ratio(units[b] - units[b - 1], units[b - 1] - units[b - 2])
                            {
                                note_free(frame, format!("{r:.3}"), mid(pts[a], pts[b]), color);
                            }
                        }
                    }
                }
                draw_labels(frame, color);
            }
            PointsKind::TimeCycles => {
                if pts.len() < 2 {
                    return;
                }
                let dx = pts[1].x - pts[0].x;
                if dx.abs() < 4.0 {
                    return;
                }
                let base = pts[0].y;
                for k in 0..200 {
                    let x0 = pts[0].x + dx * k as f32;
                    if (dx > 0.0 && x0 > right_edge) || (dx < 0.0 && x0 < bounds.x) {
                        break;
                    }
                    let center = Point::new(x0 + dx / 2.0, base);
                    frame.stroke(
                        &canvas::Path::new(|path| {
                            path.arc(canvas::path::Arc {
                                center,
                                radius: dx.abs() / 2.0,
                                start_angle: iced::Radians(std::f32::consts::PI),
                                end_angle: iced::Radians(2.0 * std::f32::consts::PI),
                            });
                        }),
                        stroke,
                    );
                }
                frame.stroke(
                    &canvas::Path::line(Point::new(pts[0].x, base), Point::new(right_edge, base)),
                    dashed(0.4),
                );
            }
            PointsKind::FibSpiral => {
                // golden spiral (growth phi per quarter turn) from the center through the second point
                if pts.len() < 2 {
                    return;
                }
                let (o, e) = (pts[0], pts[1]);
                let r0 = ((e.x - o.x).powi(2) + (e.y - o.y).powi(2)).sqrt();
                if r0 < 2.0 {
                    return;
                }
                let a0 = (e.y - o.y).atan2(e.x - o.x);
                let growth = (1.618_034_f32).ln() / std::f32::consts::FRAC_PI_2;
                let reach = bounds.width.max(bounds.height) * 1.5;
                frame.stroke(&canvas::Path::line(o, e), dashed(0.6));
                let path = canvas::Path::new(|path| {
                    // inwards from the radius point to near the center, then outwards off the plot
                    let mut first = true;
                    let mut t = -6.0 * std::f32::consts::PI;
                    while t <= 8.0 * std::f32::consts::PI {
                        let r = r0 * (growth * t).exp();
                        if r > reach {
                            break;
                        }
                        let a = a0 + t;
                        let point = Point::new(o.x + r * a.cos(), o.y + r * a.sin());
                        if first {
                            path.move_to(point);
                            first = false;
                        } else {
                            path.line_to(point);
                        }
                        t += 0.05;
                    }
                });
                frame.stroke(&path, stroke);
            }
            PointsKind::FibWedge => {
                // apex, two edges; fib arcs between the edges
                if pts.len() < 3 {
                    polyline(frame, &pts, stroke);
                    return;
                }
                let (o, a, b) = (pts[0], pts[1], pts[2]);
                let r = ((a.x - o.x).powi(2) + (a.y - o.y).powi(2)).sqrt();
                if r < 2.0 {
                    return;
                }
                let (ang_a, ang_b) = ((a.y - o.y).atan2(a.x - o.x), (b.y - o.y).atan2(b.x - o.x));
                let (start, end) = if ang_a <= ang_b {
                    (ang_a, ang_b)
                } else {
                    (ang_b, ang_a)
                };
                let (start, end) = if end - start > std::f32::consts::PI {
                    (end, start + 2.0 * std::f32::consts::PI)
                } else {
                    (start, end)
                };
                frame.stroke(&canvas::Path::line(o, a), stroke);
                frame.stroke(&canvas::Path::line(o, b), stroke);
                for level in [0.236f32, 0.382, 0.5, 0.618, 0.786, 1.0] {
                    let key = (level - 0.618).abs() < 1e-6 || (level - 1.0).abs() < 1e-6;
                    let c = if key {
                        palette.warning.base.color
                    } else {
                        color
                    };
                    frame.stroke(
                        &canvas::Path::new(|path| {
                            path.arc(canvas::path::Arc {
                                center: o,
                                radius: r * level,
                                start_angle: iced::Radians(start),
                                end_angle: iced::Radians(end),
                            });
                        }),
                        canvas::Stroke::default()
                            .with_color(c.scale_alpha(0.85))
                            .with_width(1.0),
                    );
                    let mid_angle = (start + end) / 2.0;
                    note_free(
                        frame,
                        data::chart::kline::drawing::trim_number(f64::from(level)),
                        Point::new(
                            o.x + r * level * mid_angle.cos(),
                            o.y + r * level * mid_angle.sin(),
                        ),
                        c,
                    );
                }
            }
            PointsKind::GannSquareFixed => {
                // a true square on screen: the side from the horizontal distance of the clicks
                if pts.len() < 2 {
                    return;
                }
                let (o, e) = (pts[0], pts[1]);
                let side = (e.x - o.x).abs().max(4.0);
                let left = o.x.min(e.x);
                let top = if e.y <= o.y { o.y - side } else { o.y };
                if let Some(fill) = fill {
                    frame.fill_rectangle(
                        Point::new(left, top),
                        Size::new(side, side),
                        fill.scale_alpha(0.5),
                    );
                }
                for level in [0.0f32, 0.25, 0.5, 0.75, 1.0] {
                    let edge = level == 0.0 || level == 1.0;
                    let st = if edge {
                        stroke
                    } else {
                        canvas::Stroke::default()
                            .with_color(color.scale_alpha(0.55))
                            .with_width(1.0)
                    };
                    frame.stroke(
                        &canvas::Path::line(
                            Point::new(left + side * level, top),
                            Point::new(left + side * level, top + side),
                        ),
                        st,
                    );
                    frame.stroke(
                        &canvas::Path::line(
                            Point::new(left, top + side * level),
                            Point::new(left + side, top + side * level),
                        ),
                        st,
                    );
                }
                frame.stroke(
                    &canvas::Path::line(Point::new(left, top + side), Point::new(left + side, top)),
                    dashed(0.8),
                );
                frame.stroke(
                    &canvas::Path::line(Point::new(left, top), Point::new(left + side, top + side)),
                    dashed(0.8),
                );
            }
            PointsKind::SineLine => {
                if pts.len() < 2 {
                    return;
                }
                let (a, b) = (pts[0], pts[1]);
                let half = b.x - a.x;
                if half.abs() < 2.0 {
                    return;
                }
                let middle = (a.y + b.y) / 2.0;
                let amp = (a.y - b.y) / 2.0;
                let path = canvas::Path::new(|path| {
                    let mut x = bounds.x;
                    let mut first = true;
                    while x <= right_edge {
                        let y = middle + amp * (std::f32::consts::PI * (x - a.x) / half).cos();
                        if first {
                            path.move_to(Point::new(x, y));
                            first = false;
                        } else {
                            path.line_to(Point::new(x, y));
                        }
                        x += 2.0;
                    }
                });
                frame.stroke(&path, stroke);
            }
            // drawn by draw_range_profile above
            PointsKind::VolumeProfile | PointsKind::Tpo => {}
            PointsKind::Arrow => {
                if pts.len() < 2 {
                    return;
                }
                let (a, b) = (pts[0], pts[1]);
                frame.stroke(&canvas::Path::line(a, b), stroke);
                let angle = (b.y - a.y).atan2(b.x - a.x);
                let head = 10.0 + width * 2.0;
                let wing = |da: f32| {
                    Point::new(
                        b.x - head * (angle + da).cos(),
                        b.y - head * (angle + da).sin(),
                    )
                };
                polygon(frame, &[b, wing(0.42), wing(-0.42)], color);
            }
            PointsKind::ParallelChannel => {
                if pts.len() < 3 {
                    polyline(frame, &pts, stroke);
                    return;
                }
                let dy = channel_offset(pts[0], pts[1], pts[2]);
                let (a, b) = extend_segment(pts[0], pts[1], style.extend_left, style.extend_right);
                let (a2, b2) = (Point::new(a.x, a.y + dy), Point::new(b.x, b.y + dy));
                if let Some(fill) = fill {
                    polygon(frame, &[a, b, b2, a2], fill);
                }
                frame.stroke(&canvas::Path::line(a, b), stroke);
                frame.stroke(&canvas::Path::line(a2, b2), stroke);
                frame.stroke(
                    &canvas::Path::line(
                        Point::new(a.x, a.y + dy / 2.0),
                        Point::new(b.x, b.y + dy / 2.0),
                    ),
                    dashed(0.7),
                );
            }
            PointsKind::Pitchfork => {
                if pts.len() < 3 {
                    polyline(frame, &pts, stroke);
                    return;
                }
                let (p0, p1, p2) = (pts[0], pts[1], pts[2]);
                let m = mid(p1, p2);
                let (dx, dy) = (m.x - p0.x, m.y - p0.y);
                let median = ray(p0, m);
                let upper = ray(p1, Point::new(p1.x + dx, p1.y + dy));
                let lower = ray(p2, Point::new(p2.x + dx, p2.y + dy));
                if let Some(fill) = fill {
                    polygon(frame, &[upper.0, upper.1, lower.1, lower.0], fill);
                }
                frame.stroke(&canvas::Path::line(median.0, median.1), stroke);
                frame.stroke(&canvas::Path::line(upper.0, upper.1), stroke);
                frame.stroke(&canvas::Path::line(lower.0, lower.1), stroke);
                frame.stroke(&canvas::Path::line(p1, p2), dashed(0.8));
            }
            PointsKind::FibExtension => {
                polyline(frame, &pts, dashed(0.7));
                if pts.len() < 3 {
                    return;
                }
                let (a, b, c) = (
                    scale.unit_to_value(points[0].y_unit),
                    scale.unit_to_value(points[1].y_unit),
                    scale.unit_to_value(points[2].y_unit),
                );
                let (left, right) = fib_extension_x(&pts, style, bounds);
                let fib = style.fib;
                let mut prev: Option<f32> = None;
                let mut levels: Vec<f64> = fib.active().collect();
                levels.sort_by(f64::total_cmp);
                for level in levels {
                    let price = c + (b - a) * level;
                    let Some(y) =
                        self.y_overlay_for_value(points[2].panel_id, scale.value_to_unit(price))
                    else {
                        continue;
                    };
                    let key = (level - 1.618).abs() < 1e-6 || (level - 1.0).abs() < 1e-6;
                    let level_color = if key {
                        palette.warning.base.color
                    } else {
                        color
                    };
                    if fib.background
                        && let Some(p) = prev
                    {
                        frame.fill_rectangle(
                            Point::new(left, p.min(y)),
                            Size::new(right - left, (p - y).abs()),
                            level_color.scale_alpha(0.06),
                        );
                    }
                    prev = Some(y);
                    frame.stroke(
                        &canvas::Path::line(Point::new(left, y), Point::new(right, y)),
                        canvas::Stroke {
                            line_dash: stroke.line_dash,
                            ..Default::default()
                        }
                        .with_color(level_color.scale_alpha(0.9))
                        .with_width(if key { 1.4 } else { 1.0 }),
                    );
                    let content = fib.label(level, fib.show_prices.then(|| fmt(price)));
                    fib_label(
                        frame,
                        content,
                        left,
                        right,
                        y,
                        fib.labels_right,
                        style.extend_right,
                        bounds,
                        level_color,
                    );
                }
            }
            PointsKind::Xabcd | PointsKind::Cypher | PointsKind::Abcd => {
                let abcd = kind == PointsKind::Abcd;
                if let Some(fill) = fill {
                    if abcd {
                        // no triangles on ABCD, TradingView draws the zigzag only
                    } else {
                        if pts.len() >= 3 {
                            polygon(frame, &pts[0..3], fill);
                        }
                        if pts.len() >= 5 {
                            polygon(frame, &pts[2..5], fill);
                        }
                    }
                }
                polyline(frame, &pts, stroke);
                // dashed connectors with the Fibonacci ratio of each leg pair
                let pairs: &[(usize, usize, usize, usize, usize, usize)] = if abcd {
                    // (from, to, numerator leg a, b, denominator leg a, b)
                    &[(0, 2, 1, 2, 0, 1), (1, 3, 2, 3, 1, 2)]
                } else {
                    &[
                        (0, 2, 1, 2, 0, 1),
                        (1, 3, 2, 3, 1, 2),
                        (2, 4, 3, 4, 2, 3),
                        (0, 4, 1, 4, 0, 1),
                    ]
                };
                for &(from, to, n0, n1, d0, d1) in pairs {
                    if to >= pts.len() {
                        continue;
                    }
                    frame.stroke(&canvas::Path::line(pts[from], pts[to]), dashed(0.75));
                    if let Some(r) = ratio(units[n1] - units[n0], units[d1] - units[d0]) {
                        note(frame, format!("{r:.3}"), mid(pts[from], pts[to]), color);
                    }
                }
                draw_labels(frame, color);
                // the harmonic the drawn ratios fit, from the same table as the indicator
                if !abcd && units.len() == 5 {
                    let name = crate::widget::chart::kline::harmonic::classify(
                        units
                            .iter()
                            .map(|u| *u as f64)
                            .collect::<Vec<_>>()
                            .as_slice(),
                    );
                    let d = pts[4];
                    let high = is_high(&pts, 4);
                    let text = match name {
                        Some(name) => format!("{name} ratios"),
                        None => "no classic harmonic fits".to_owned(),
                    };
                    put(
                        frame,
                        text,
                        Point::new(
                            d.x,
                            if high {
                                d.y - size - 6.0
                            } else {
                                d.y + size + 6.0
                            },
                        ),
                        high,
                        color,
                        10.5,
                    );
                }
                if abcd
                    && units.len() == 4
                    && let Some(r) = ratio(units[3] - units[2], units[1] - units[0])
                {
                    let d = pts[3];
                    let high = is_high(&pts, 3);
                    put(
                        frame,
                        format!("CD = {r:.2} AB"),
                        Point::new(
                            d.x,
                            if high {
                                d.y - size - 6.0
                            } else {
                                d.y + size + 6.0
                            },
                        ),
                        high,
                        color,
                        10.5,
                    );
                }
            }
            PointsKind::HeadAndShoulders => {
                // shaded between the shoulders, the head and the neckline troughs
                if let Some(fill) = fill
                    && pts.len() >= 6
                {
                    polygon(frame, &pts[1..6], fill);
                }
                polyline(frame, &pts, stroke);
                if pts.len() >= 5 {
                    // neckline through the two troughs, across the whole pattern
                    let (a, b) = (pts[2], pts[4]);
                    let x0 = pts[0].x;
                    let x1 = pts.last().map_or(b.x, |p| p.x).max(b.x);
                    let slope = if (b.x - a.x).abs() > 1e-3 {
                        (b.y - a.y) / (b.x - a.x)
                    } else {
                        0.0
                    };
                    let y = |x: f32| a.y + slope * (x - a.x);
                    frame.stroke(
                        &canvas::Path::line(Point::new(x0, y(x0)), Point::new(x1, y(x1))),
                        dashed(0.9),
                    );
                    note(
                        frame,
                        "Neckline".to_owned(),
                        Point::new(x1 + 30.0, y(x1)),
                        color,
                    );
                }
                draw_labels(frame, color);
            }
            PointsKind::ElliottImpulse
            | PointsKind::ElliottCorrection
            | PointsKind::ElliottTriangle
            | PointsKind::ElliottDoubleCombo
            | PointsKind::ElliottTripleCombo => {
                polyline(frame, &pts, stroke);
                if kind == PointsKind::ElliottTriangle && pts.len() >= 5 {
                    // the triangle's boundaries: A-C and B-D
                    for (a, b) in [(1usize, 3usize), (2, 4)] {
                        let (s, e) = ray(pts[a], pts[b]);
                        frame.stroke(&canvas::Path::line(s, e), dashed(0.6));
                    }
                }
                draw_labels(frame, color);
                if let Some((line1, line2, ok)) = elliott_check(kind, &units) {
                    // under the whole count (or over it when it reaches the plot's bottom)
                    let lowest = pts.iter().map(|p| p.y).fold(f32::MIN, f32::max);
                    let highest = pts.iter().map(|p| p.y).fold(f32::MAX, f32::min);
                    let x = (pts[0].x + pts[pts.len() - 1].x) / 2.0;
                    let below = lowest + size + 40.0 < bounds.y + bounds.height;
                    let y = if below {
                        lowest + size + 14.0
                    } else {
                        highest - size - 30.0
                    };
                    note(frame, line1, Point::new(x, y), color);
                    note(
                        frame,
                        line2,
                        Point::new(x, y + 13.0),
                        if ok {
                            palette.success.base.color
                        } else {
                            palette.danger.base.color
                        },
                    );
                }
            }
            PointsKind::WyckoffAccumulation | PointsKind::WyckoffDistribution => {
                let accumulation = kind == PointsKind::WyckoffAccumulation;
                polyline(frame, &pts, dashed(0.55));
                if pts.len() >= 3 {
                    // the trading range: accumulation SC low - AR high, distribution BC high - AR low
                    let x0 = pts[1].x;
                    let x1 = if style.extend_right {
                        bounds.x + bounds.width
                    } else {
                        pts.last().map_or(x0, |p| p.x).max(pts[2].x) + 40.0
                    };
                    let (y_climax, y_ar) = (pts[1].y, pts[2].y);
                    let top = y_climax.min(y_ar);
                    let bottom = y_climax.max(y_ar);
                    frame.fill_rectangle(
                        Point::new(x0, top),
                        Size::new(x1 - x0, bottom - top),
                        color.scale_alpha(0.05),
                    );
                    for y in [top, bottom] {
                        frame.stroke(
                            &canvas::Path::line(Point::new(x0, y), Point::new(x1, y)),
                            stroke,
                        );
                    }
                    let (top_name, bottom_name) = if accumulation {
                        ("AR high · creek", "SC low · support")
                    } else {
                        ("BC high · resistance", "AR low · ice")
                    };
                    for (y, name, value) in [
                        (top, top_name, units[1].max(units[2])),
                        (bottom, bottom_name, units[1].min(units[2])),
                    ] {
                        frame.fill_text(canvas::Text {
                            content: format!(
                                "{name} {}",
                                fmt(scale.unit_to_value(data::chart::kline::YUnit(value)))
                            ),
                            position: Point::new(x1 - 4.0, y - 3.0),
                            color: color.scale_alpha(0.85),
                            size: 10.0.into(),
                            align_x: iced::Alignment::End.into(),
                            align_y: iced::Alignment::End.into(),
                            font: style::MONO,
                            ..Default::default()
                        });
                    }
                    // phases A-E: where each starts in the schematic
                    let starts: [usize; 5] = if accumulation {
                        [0, 3, 4, 5, 8]
                    } else {
                        [0, 3, 5, 6, 8]
                    };
                    let band_y = bottom + 16.0;
                    for (phase, &start) in starts.iter().enumerate() {
                        if start >= pts.len() {
                            break;
                        }
                        let from = pts[start].x;
                        let to = starts
                            .get(phase + 1)
                            .and_then(|next| pts.get(*next))
                            .map_or(x1, |p| p.x);
                        if phase > 0 {
                            frame.stroke(
                                &canvas::Path::line(
                                    Point::new(from, top),
                                    Point::new(from, band_y + 8.0),
                                ),
                                canvas::Stroke {
                                    line_dash: canvas::LineDash {
                                        segments: &[1.5, 3.0],
                                        offset: 0,
                                    },
                                    ..Default::default()
                                }
                                .with_color(color.scale_alpha(0.55))
                                .with_width(1.0),
                            );
                        }
                        note(
                            frame,
                            format!("Phase {}", ["A", "B", "C", "D", "E"][phase]),
                            Point::new((from + to) / 2.0, band_y),
                            color.scale_alpha(0.9),
                        );
                    }
                }
                draw_labels(frame, text_color);
            }
        });
    }
}

impl DrawingView<'_> {
    /// Fixed range volume profile (buy / sell split, POC, 70 % value area) or TPO market
    /// profile (a letter per 30-minute period in every price row it traded, POC, value area,
    /// initial balance = first hour, single prints) over the bars between the two points.
    #[allow(clippy::too_many_arguments)]
    fn draw_range_profile(
        &self,
        frame: &mut PaintInputs,
        kind: PointsKind,
        points: &[DrawingAnchor],
        pts: &[Point],
        style: DrawingStyle,
        color: iced::Color,
        palette: &Extended,
        panel_index: usize,
    ) {
        let left = pts[0].x.min(pts[pts.len() - 1].x);
        let right = pts[0].x.max(pts[pts.len() - 1].x).max(left + 2.0);
        let Some((bars, bar_ms)) = self.range_bars(points) else {
            // only one point placed so far (or a tick chart): the range being chosen
            let top = pts.iter().map(|p| p.y).fold(f32::MAX, f32::min);
            frame.stroke(
                &canvas::Path::line(Point::new(left, top - 40.0), Point::new(left, top + 40.0)),
                canvas::Stroke::default().with_color(color).with_width(1.0),
            );
            return;
        };
        let scale = self.context.coordinates.panel_value_scale(panel_index);
        let panel_id = points[0].panel_id;
        let y_of = |price: f64| self.y_overlay_for_value(panel_id, scale.value_to_unit(price));
        let fmt = |v: f64| {
            self.context
                .coordinates
                .format_panel_axis_value(panel_index, v, 0.01)
        };
        let hi = bars
            .iter()
            .map(|k| k.high.to_f64())
            .fold(f64::MIN, f64::max);
        let lo = bars.iter().map(|k| k.low.to_f64()).fold(f64::MAX, f64::min);
        let (Some(y_hi), Some(y_lo)) = (y_of(hi), y_of(lo)) else {
            return;
        };
        if !(hi > lo) {
            return;
        }
        // rows: the drawing's layout, else about 6 px tall on screen (TPO 9 px for the
        // letters), between 12 and 120
        let opts = style.profile;
        let px = (y_lo - y_hi).abs().max(1.0);
        let tick = self
            .context
            .coordinates
            .series
            .first()
            .map_or(0.01_f64, |s| s.tick_size().to_f64_lossy())
            .max(1e-9);
        let rows = match (kind, opts.layout, opts.row_size) {
            (PointsKind::Tpo, ..) => ((px / 9.0) as usize).clamp(12, 120),
            (_, _, 0) => ((px / 6.0) as usize).clamp(12, 120),
            (_, data::chart::kline::drawing::RowLayout::NumberOfRows, n) => {
                (n as usize).clamp(2, 1000)
            }
            (_, data::chart::kline::drawing::RowLayout::TicksPerRow, n) => {
                (((hi - lo) / (tick * f64::from(n))).ceil() as usize).clamp(1, 2000)
            }
        };
        let row_h = (hi - lo) / rows as f64;
        let row_of = |price: f64| (((price - lo) / row_h) as usize).min(rows - 1);
        let text_size = style.text_size.clamp(8.0, 16.0);
        let green = palette.success.base.color;
        let red = palette.danger.base.color;
        let line_color = palette.background.base.text;

        // the range's frame
        frame.stroke(
            &canvas::Path::rectangle(Point::new(left, y_hi), Size::new(right - left, y_lo - y_hi)),
            canvas::Stroke {
                line_dash: canvas::LineDash {
                    segments: &[3.0, 3.0],
                    offset: 0,
                },
                ..Default::default()
            }
            .with_color(color.scale_alpha(0.45))
            .with_width(1.0),
        );

        let mut tpo_periods = 0usize;
        let (totals, value_area, poc) = match kind {
            PointsKind::VolumeProfile => {
                let mut buy = vec![0.0f64; rows];
                let mut sell = vec![0.0f64; rows];
                for k in &bars {
                    let (r0, r1) = (row_of(k.low.to_f64()), row_of(k.high.to_f64()));
                    let span = (r1 - r0 + 1) as f64;
                    let (b, s) = match k.volume {
                        exchange::Volume::BuySell(b, s) => (b.to_f64(), s.to_f64()),
                        exchange::Volume::TotalOnly(v) => {
                            let v = v.to_f64();
                            if k.close >= k.open {
                                (v, 0.0)
                            } else {
                                (0.0, v)
                            }
                        }
                    };
                    for r in r0..=r1 {
                        buy[r] += b / span;
                        sell[r] += s / span;
                    }
                }
                let totals: Vec<f64> = (0..rows).map(|r| buy[r] + sell[r]).collect();
                let (va, poc) =
                    value_area_pct(&totals, f64::from(opts.value_area.clamp(1, 100)) / 100.0);
                let width = (right - left) * f32::from(opts.width.clamp(5, 100)) / 100.0;
                // the rows grow from the left edge, or from the right edge leftwards
                let at = |x: f32, w: f32| {
                    if opts.right_side {
                        right - x - w
                    } else {
                        left + x
                    }
                };
                use data::chart::kline::drawing::ProfileVolume;
                let max = match opts.volume {
                    ProfileVolume::Delta => (0..rows)
                        .map(|r| (buy[r] - sell[r]).abs())
                        .fold(0.0, f64::max),
                    _ => totals.iter().copied().fold(0.0, f64::max),
                }
                .max(1e-12);
                for r in 0..rows {
                    let (Some(y0), Some(y1)) = (
                        y_of(lo + r as f64 * row_h),
                        y_of(lo + (r + 1) as f64 * row_h),
                    ) else {
                        continue;
                    };
                    let top = y1.min(y0) + 0.5;
                    let h = ((y0 - y1).abs() - 1.0).max(1.0);
                    let inside = r >= va.0 && r <= va.1;
                    let alpha = if inside { 0.75 } else { 0.35 };
                    match opts.volume {
                        ProfileVolume::UpDown => {
                            let wb = (buy[r] / max) as f32 * width;
                            let ws = (sell[r] / max) as f32 * width;
                            frame.fill_rectangle(
                                Point::new(at(0.0, wb), top),
                                Size::new(wb, h),
                                green.scale_alpha(alpha),
                            );
                            frame.fill_rectangle(
                                Point::new(at(wb, ws), top),
                                Size::new(ws, h),
                                red.scale_alpha(alpha),
                            );
                        }
                        ProfileVolume::Total => {
                            let w = (totals[r] / max) as f32 * width;
                            frame.fill_rectangle(
                                Point::new(at(0.0, w), top),
                                Size::new(w, h),
                                color.scale_alpha(alpha * 0.8),
                            );
                        }
                        ProfileVolume::Delta => {
                            let d = buy[r] - sell[r];
                            let w = (d.abs() / max) as f32 * width;
                            let c = if d >= 0.0 { green } else { red };
                            frame.fill_rectangle(
                                Point::new(at(0.0, w), top),
                                Size::new(w, h),
                                c.scale_alpha(alpha),
                            );
                        }
                    }
                }
                (totals, va, poc)
            }
            _ => {
                // TPO: periods of 30 minutes (or one bar on longer time frames), lettered A-Z a-z
                let period = (30 * 60_000u64).max(bar_ms);
                let start = bars[0].time.as_u64() / period;
                let mut letters: Vec<Vec<usize>> = vec![Vec::new(); rows];
                let mut counts = vec![0.0f64; rows];
                let mut period_ranges: Vec<(usize, usize)> = Vec::new();
                for k in &bars {
                    let index = (k.time.as_u64() / period - start) as usize;
                    let (r0, r1) = (row_of(k.low.to_f64()), row_of(k.high.to_f64()));
                    if period_ranges.len() <= index {
                        period_ranges.resize(index + 1, (usize::MAX, 0));
                    }
                    let range = &mut period_ranges[index];
                    *range = (range.0.min(r0), range.1.max(r1));
                }
                for (index, &(r0, r1)) in period_ranges.iter().enumerate() {
                    if r0 == usize::MAX {
                        continue;
                    }
                    for r in r0..=r1 {
                        letters[r].push(index);
                        counts[r] += 1.0;
                    }
                }
                let (va, poc) = value_area_of(&counts);
                let glyph = |i: usize| {
                    const ABC: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
                    (ABC[i % ABC.len()] as char).to_string()
                };
                let cell_w = (text_size * 0.62).max(4.0);
                // a TPO chart replaces the candles of its range: back the letters so they read
                frame.fill_rectangle(
                    Point::new(left, y_hi),
                    Size::new(right - left, y_lo - y_hi),
                    palette.background.base.color.scale_alpha(0.86),
                );
                let max_cells = (((right - left) / cell_w) as usize).max(1);
                // initial balance: the first two periods' range, a bar on the left edge
                let ib = period_ranges
                    .iter()
                    .take(2)
                    .filter(|r| r.0 != usize::MAX)
                    .fold((usize::MAX, 0), |a, r| (a.0.min(r.0), a.1.max(r.1)));
                if ib.0 != usize::MAX
                    && let (Some(y0), Some(y1)) = (
                        y_of(lo + ib.0 as f64 * row_h),
                        y_of(lo + (ib.1 + 1) as f64 * row_h),
                    )
                {
                    frame.fill_rectangle(
                        Point::new(left - 4.0, y1.min(y0)),
                        Size::new(3.0, (y0 - y1).abs()),
                        palette.primary.base.color.scale_alpha(0.9),
                    );
                }
                let periods = period_ranges.len().max(1);
                for r in 0..rows {
                    let Some(y_mid) = y_of(lo + (r as f64 + 0.5) * row_h) else {
                        continue;
                    };
                    let inside = r >= va.0 && r <= va.1;
                    let single = letters[r].len() == 1;
                    for (n, &period_index) in letters[r].iter().take(max_cells).enumerate() {
                        // colour runs from cool (early periods) to warm (late) like TradingView
                        let t = period_index as f32 / periods as f32;
                        let mut c =
                            iced::Color::from_rgb(0.35 + 0.6 * t, 0.65 - 0.25 * t, 0.95 - 0.7 * t);
                        if !inside {
                            c = c.scale_alpha(0.55);
                        }
                        if single {
                            c = palette.warning.base.color;
                        }
                        frame.fill_text(canvas::Text {
                            content: glyph(period_index),
                            position: Point::new(left + n as f32 * cell_w, y_mid),
                            color: c,
                            size: text_size.into(),
                            align_x: iced::Alignment::Start.into(),
                            align_y: iced::Alignment::Center.into(),
                            font: style::MONO,
                            ..Default::default()
                        });
                    }
                }
                tpo_periods = period_ranges.iter().filter(|r| r.0 != usize::MAX).count();
                (counts, va, poc)
            }
        };

        // POC and value area lines, labelled at the range's right end
        let label = |frame: &mut PaintInputs, y: f32, text: String, c: iced::Color| {
            frame.fill_text(canvas::Text {
                content: text,
                position: Point::new(right + 4.0, y),
                color: c,
                size: 10.5.into(),
                align_x: iced::Alignment::Start.into(),
                align_y: iced::Alignment::Center.into(),
                font: style::MONO,
                ..Default::default()
            });
        };
        let poc_price = lo + (poc as f64 + 0.5) * row_h;
        let vah = lo + (value_area.1 + 1) as f64 * row_h;
        let val = lo + value_area.0 as f64 * row_h;
        let total: f64 = totals.iter().sum();
        let is_vp = kind == PointsKind::VolumeProfile;
        let line_end = if is_vp && opts.extend_lines {
            let plot = self.plot_bounds_in_overlay();
            plot.x + plot.width
        } else {
            right
        };
        if (!is_vp || opts.show_poc)
            && let Some(y) = y_of(poc_price)
        {
            frame.stroke(
                &canvas::Path::line(Point::new(left, y), Point::new(line_end, y)),
                canvas::Stroke::default().with_color(red).with_width(2.0),
            );
            label(frame, y, format!("POC {}", fmt(poc_price)), red);
        }
        for (price, name) in [(vah, "VAH"), (val, "VAL")] {
            if is_vp && !opts.show_value_area {
                continue;
            }
            if let Some(y) = y_of(price) {
                frame.stroke(
                    &canvas::Path::line(Point::new(left, y), Point::new(line_end, y)),
                    canvas::Stroke {
                        line_dash: canvas::LineDash {
                            segments: &[4.0, 3.0],
                            offset: 0,
                        },
                        ..Default::default()
                    }
                    .with_color(line_color.scale_alpha(0.75))
                    .with_width(1.0),
                );
                label(
                    frame,
                    y,
                    format!("{name} {}", fmt(price)),
                    line_color.scale_alpha(0.85),
                );
            }
        }
        let summary = if kind == PointsKind::VolumeProfile {
            // each bar's volume in the user's size mode at that bar's price
            let lot = self
                .context
                .coordinates
                .series
                .first()
                .map_or(1.0, |s| data::util::size_lot(&s.ticker_info.ticker));
            let stored: f64 = bars.iter().map(|k| k.volume.total().to_f64()).sum();
            let shown: f64 = bars
                .iter()
                .map(|k| {
                    k.volume.total().to_f64() / data::util::size_divisor(k.close.to_f64(), lot)
                })
                .sum();
            // the profile's own total (rows) scaled the same way
            let total = if stored > 0.0 {
                total * shown / stored
            } else {
                total
            };
            format!(
                "Vol {} · {} bars",
                data::util::fmt_size_value(total),
                bars.len()
            )
        } else {
            format!("{} TPO · {} periods", total as u64, tpo_periods)
        };
        frame.fill_text(canvas::Text {
            content: summary,
            position: Point::new(left.max(self.plot_bounds_in_overlay().x + 4.0), y_lo + 4.0),
            color: color.scale_alpha(0.9),
            size: 10.0.into(),
            align_x: iced::Alignment::Start.into(),
            align_y: iced::Alignment::Start.into(),
            font: style::MONO,
            ..Default::default()
        });
    }
}

/// The 70 % value area (rows grown from the POC towards the heavier neighbour, the market
/// profile rule) and the POC row.
fn value_area_of(rows: &[f64]) -> ((usize, usize), usize) {
    value_area_pct(rows, 0.7)
}

/// The value area holding `share` of the volume, and the POC row.
fn value_area_pct(rows: &[f64], share: f64) -> ((usize, usize), usize) {
    let n = rows.len();
    if n == 0 {
        return ((0, 0), 0);
    }
    let poc = (0..n).fold(0, |best, r| if rows[r] > rows[best] { r } else { best });
    let total: f64 = rows.iter().sum();
    let (mut lo, mut hi, mut sum) = (poc, poc, rows[poc]);
    while sum < share * total && (lo > 0 || hi + 1 < n) {
        let up = if hi + 1 < n { rows[hi + 1] } else { -1.0 };
        let down = if lo > 0 { rows[lo - 1] } else { -1.0 };
        if up >= down {
            hi += 1;
            sum += rows[hi];
        } else {
            lo -= 1;
            sum += rows[lo];
        }
    }
    ((lo, hi), poc)
}

/// Vertical offset of a parallel channel's second line through the third point.
fn channel_offset(a: Point, b: Point, c: Point) -> f32 {
    if (b.x - a.x).abs() < 1e-3 {
        return c.y - a.y;
    }
    let y_on_line = a.y + (b.y - a.y) * (c.x - a.x) / (b.x - a.x);
    c.y - y_on_line
}

fn fib_extension_x(pts: &[Point], style: DrawingStyle, bounds: Rectangle) -> (f32, f32) {
    let span = (pts[1].x - pts[0].x).abs().max(120.0);
    let left = if style.extend_left {
        bounds.x
    } else {
        pts[2].x
    };
    let right = if style.extend_right {
        bounds.x + bounds.width
    } else {
        pts[2].x + span
    };
    (left, right)
}

/// The outline of the ellipse in the box between two corners, closed.
fn ellipse_points(a: Point, b: Point) -> Vec<Point> {
    let c = mid(a, b);
    let (rx, ry) = ((b.x - a.x).abs() / 2.0, (b.y - a.y).abs() / 2.0);
    let steps = ((rx + ry) / 3.0).clamp(24.0, 160.0) as usize;
    (0..=steps)
        .map(|i| {
            let t = i as f32 / steps as f32 * std::f32::consts::TAU;
            Point::new(c.x + rx * t.cos(), c.y + ry * t.sin())
        })
        .collect()
}

/// A curve from `a` to `b` whose middle goes through `bend`.
fn arc_points(a: Point, b: Point, bend: Point) -> Vec<Point> {
    let control = Point::new(
        2.0 * bend.x - (a.x + b.x) / 2.0,
        2.0 * bend.y - (a.y + b.y) / 2.0,
    );
    (0..=48)
        .map(|i| {
            let t = i as f32 / 48.0;
            let (u, v, w) = ((1.0 - t) * (1.0 - t), 2.0 * t * (1.0 - t), t * t);
            Point::new(
                u * a.x + v * control.x + w * b.x,
                u * a.y + v * control.y + w * b.y,
            )
        })
        .collect()
}

/// A callout's text box, centred on its point.
fn note_box(at: Point, text: &str, style: DrawingStyle) -> Rectangle {
    let size = style.text_size.clamp(8.0, 40.0);
    let (w, h) = (text_len(text) as f32 * size * 0.62 + 14.0, size * 1.2 + 10.0);
    Rectangle::new(
        Point::new(at.x - w / 2.0, at.y - h / 2.0),
        Size::new(w, h),
    )
}

fn text_len(text: &str) -> usize {
    if text.is_empty() {
        4
    } else {
        text.chars().count()
    }
}

fn text_rect(at: &Point, style: DrawingStyle, chars: usize) -> Rectangle {
    let size = style.text_size.clamp(8.0, 40.0);
    Rectangle::new(
        Point::new(at.x, at.y - size * 0.6),
        Size::new(chars as f32 * size * 0.6, size * 1.2),
    )
}

/// A fib level's label: left at the line's start (TradingView) or right after its end (MT5).
#[allow(clippy::too_many_arguments)]
pub(super) fn fib_label(
    frame: &mut PaintInputs,
    content: String,
    left: f32,
    right: f32,
    y: f32,
    labels_right: bool,
    extended_right: bool,
    bounds: Rectangle,
    color: iced::Color,
) {
    if content.is_empty() {
        return;
    }
    let (x, align_x, align_y, y) = if labels_right {
        if extended_right || right + 90.0 > bounds.x + bounds.width {
            (
                right.min(bounds.x + bounds.width) - 4.0,
                iced::Alignment::End,
                iced::Alignment::End,
                y - 2.0,
            )
        } else {
            (
                right + 5.0,
                iced::Alignment::Start,
                iced::Alignment::Center,
                y,
            )
        }
    } else {
        (
            left + 4.0,
            iced::Alignment::Start,
            iced::Alignment::End,
            y - 2.0,
        )
    };
    frame.fill_text(canvas::Text {
        content,
        position: Point::new(x, y),
        color,
        size: super::TEXT_SIZE.into(),
        align_x: align_x.into(),
        align_y: align_y.into(),
        font: style::MONO,
        ..Default::default()
    });
}

/// The wave ratios of a drawn Elliott count and whether it keeps the hard rules.
fn elliott_check(kind: PointsKind, u: &[i64]) -> Option<(String, String, bool)> {
    let leg = |i: usize| (u[i] - u[i - 1]) as f64;
    match kind {
        PointsKind::ElliottImpulse if u.len() == 6 => {
            let up = u[1] > u[0];
            let s = if up { 1.0 } else { -1.0 };
            let (w1, w2, w3, w4, w5) =
                (leg(1) * s, -leg(2) * s, leg(3) * s, -leg(4) * s, leg(5) * s);
            let mut broken = Vec::new();
            if w1 <= 0.0 || w2 <= 0.0 || w3 <= 0.0 || w4 <= 0.0 || w5 <= 0.0 {
                broken.push("waves must alternate");
            }
            if (u[2] - u[0]) as f64 * s <= 0.0 {
                broken.push("W2 retraces beyond the start of W1");
            }
            if w3 < w1 && w3 < w5 {
                broken.push("W3 is the shortest");
            }
            if (u[4] - u[1]) as f64 * s <= 0.0 {
                broken.push("W4 enters W1's range");
            }
            let line1 = format!(
                "W2 {:.1}% · W3 {:.2}xW1 · W4 {:.1}% · W5 {:.2}xW1",
                100.0 * w2 / w1,
                w3 / w1,
                100.0 * w4 / w3,
                w5 / w1
            );
            let ok = broken.is_empty();
            let line2 = if ok {
                "impulse rules kept".to_owned()
            } else {
                format!("rule broken: {}", broken.join(", "))
            };
            Some((line1, line2, ok))
        }
        PointsKind::ElliottCorrection if u.len() == 4 => {
            let (a, b, c) = (leg(1), leg(2), leg(3));
            if a == 0.0 {
                return None;
            }
            let alternates = a * b < 0.0 && b * c < 0.0;
            let line1 = format!(
                "B {:.1}% of A · C {:.2}xA",
                100.0 * (b / a).abs(),
                (c / a).abs()
            );
            let shape = if (b / a).abs() > 1.0 {
                "expanded flat / irregular"
            } else if (b / a).abs() >= 0.9 {
                "flat (B near A's start)"
            } else {
                "zigzag (B under 90% of A)"
            };
            Some((
                line1,
                if alternates {
                    shape.to_owned()
                } else {
                    "A, B, C must alternate".to_owned()
                },
                alternates,
            ))
        }
        PointsKind::ElliottTriangle if u.len() == 6 => {
            let legs: Vec<f64> = (1..6).map(|i| leg(i).abs()).collect();
            let contracting = legs.windows(2).skip(1).all(|w| w[1] <= w[0]);
            let alternates = (2..6).all(|i| leg(i) * leg(i - 1) < 0.0);
            Some((
                format!(
                    "C {:.0}% of A · E {:.0}% of C",
                    100.0 * legs[2] / legs[0].max(1e-9),
                    100.0 * legs[4] / legs[2].max(1e-9)
                ),
                if !alternates {
                    "legs must alternate".to_owned()
                } else if contracting {
                    "contracting triangle".to_owned()
                } else {
                    "legs not contracting (expanding / barrier?)".to_owned()
                },
                alternates,
            ))
        }
        _ => None,
    }
}
