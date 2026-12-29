mod points;

use super::chrome::PreparedChrome;
use super::composition::PanelScaleMode;
use super::composition::{MarkKind, PanelId};
use super::interaction::{LayerContext, LayerEffects, LayerGesture};
use super::layout::contains_inclusive;
use super::painting::PaintInputs;
use super::painting::PixelGeometry;
use super::painting::RenderRequest;
use super::{
    CHAR_W, KlinePanelKind, SelectionDisposition, TEXT_SIZE, Y_AXIS_LABEL_LEFT_INSET, YUnit,
};
use crate::style;

use data::config::theme::{ACCENT_COUNT, ThemeColor, ThemeColorRole};
use exchange::UnixMs;

use iced::theme::palette::Extended;
use iced::widget::canvas;
use iced::{Point, Rectangle, Size};

pub(super) fn replay_entry_rule(
    frame: &mut PaintInputs,
    left: f32,
    right: f32,
    y: f32,
    color: iced::Color,
) {
    frame.stroke(
        &canvas::Path::line(Point::new(left, y), Point::new(right, y)),
        canvas::Stroke {
            line_dash: canvas::LineDash {
                segments: &[5.0, 3.0],
                offset: 0,
            },
            ..Default::default()
        }
        .with_color(color.scale_alpha(0.95))
        .with_width(1.5),
    );
}

pub(super) fn paint_replay_caption(
    frame: &mut PaintInputs,
    rect: Rectangle,
    content: String,
    color: iced::Color,
    palette: &Extended,
) {
    frame.fill_rectangle(
        rect.position(),
        rect.size(),
        palette.background.base.color.scale_alpha(0.90),
    );
    frame.fill_text(canvas::Text {
        content,
        position: Point::new(rect.x + rect.width * 0.5, rect.y + rect.height * 0.5),
        color,
        size: 10.5.into(),
        align_x: iced::Alignment::Center.into(),
        align_y: iced::Alignment::Center.into(),
        font: style::MONO,
        ..Default::default()
    });
}

const LEVELS_MIN_WIDTH_PX: f32 = 120.0;
const DRAWING_HIT_TOLERANCE_PX: f32 = 7.0;
const DRAWING_HANDLE_RADIUS_PX: f32 = 4.0;
const DRAWING_HANDLE_HIT_RADIUS_PX: f32 = 8.0;

#[derive(Default)]
pub(super) struct AxisBadgeFilter {
    occupied: Vec<Rectangle>,
}

impl AxisBadgeFilter {
    fn reserve(&mut self, bounds: Rectangle) -> bool {
        if self
            .occupied
            .iter()
            .any(|occupied| occupied.intersects(&bounds))
        {
            return false;
        }

        self.occupy(bounds);
        true
    }

    fn occupy(&mut self, bounds: Rectangle) {
        self.occupied.push(bounds);
    }
}

pub use data::chart::kline::drawing::{
    AxisLabelAnchor, DrawingAnchor, DrawingColor, DrawingDraft, DrawingDragOperation,
    DrawingDragTarget, DrawingEntity, DrawingHandleKind, DrawingId, DrawingMeasure, DrawingObject,
    DrawingSnapshot, DrawingStyle, DrawingTool, DrawingX, KlineWidgetDrawingEvent, LevelsKind,
    MAX_DRAWING_STROKE_WIDTH, MIN_DRAWING_STROKE_WIDTH, MeasureState, PointsKind,
};

thread_local! {
    /// The accents the drawings were last painted with, for the axis badges (painted where the
    /// theme's accents are not at hand).
    static LAST_ACCENTS: std::cell::Cell<Option<[iced::Color; ACCENT_COUNT]>> = const { std::cell::Cell::new(None) };
}

fn iced_color(
    color: DrawingColor,
    palette: &Extended,
    generated_accents: &[iced::Color; ACCENT_COUNT],
) -> iced::Color {
    LAST_ACCENTS.with(|a| a.set(Some(*generated_accents)));
    crate::widget::resolve_theme_color(
        ThemeColor::with_accent(ThemeColorRole::Primary, Some(color.accent), color.shade),
        palette,
        generated_accents,
    )
    .scale_alpha(color.alpha)
}

/// Alert lines: amber while on, grey when switched off.
fn alert_line_color(on: bool) -> iced::Color {
    if on {
        iced::Color::from_rgb8(255, 152, 0)
    } else {
        iced::Color::from_rgb8(128, 132, 145)
    }
}

fn intersect_bounds(a: Rectangle, b: Rectangle) -> Option<Rectangle> {
    let left = a.x.max(b.x);
    let right = (a.x + a.width).min(b.x + b.width);
    let top = a.y.max(b.y);
    let bottom = (a.y + a.height).min(b.y + b.height);

    if right <= left || bottom <= top {
        return None;
    }

    Some(Rectangle {
        x: left,
        y: top,
        width: right - left,
        height: bottom - top,
    })
}

fn nearest_y_unit(target: YUnit, candidates: impl IntoIterator<Item = YUnit>) -> Option<YUnit> {
    candidates
        .into_iter()
        .min_by_key(|candidate| candidate.0.abs_diff(target.0))
}

pub(super) struct DrawingView<'a> {
    snapshot: DrawingSnapshot<'a>,
    context: LayerContext<'a>,
    readability: data::chart::kline::ChartReadability,
}

impl<'a> DrawingView<'a> {
    pub(super) fn new(
        snapshot: DrawingSnapshot<'a>,
        context: LayerContext<'a>,
        readability: data::chart::kline::ChartReadability,
    ) -> Self {
        Self {
            snapshot,
            context,
            readability,
        }
    }
}

impl DrawingView<'_> {
    fn x_unit_for_anchor(&self, x: DrawingX) -> Option<f64> {
        let scene = self.context.scene;
        match (self.context.coordinates.basis, x) {
            (data::chart::Basis::Time(_), DrawingX::Time(time)) => {
                scene.x_unit_for_time(time).map(|unit| unit as f64)
            }
            (data::chart::Basis::Tick(interval), DrawingX::Tick(_)) => {
                let count = self.context.coordinates.series.first()?.point_count();
                let super::scene::XAxis::Tick { anchor } = scene.x.axis else {
                    return None;
                };
                if count == 0 {
                    return None;
                }
                Some(
                    x.tick_bar_position(interval.0 as u64)? - (count - 1) as f64
                        + anchor.as_u64() as f64,
                )
            }
            _ => None,
        }
    }

    fn anchor_x_for_cursor_unit(&self, x_unit: i64) -> Option<DrawingX> {
        let scene = self.context.scene;
        match self.context.coordinates.basis {
            data::chart::Basis::Time(_) => scene.time_for_x_unit(x_unit).map(DrawingX::Time),
            // Event bars can be resegmented when trade history arrives.
            data::chart::Basis::Event(_) => None,
            data::chart::Basis::Tick(interval) => {
                let count = self.context.coordinates.series.first()?.point_count();
                let super::scene::XAxis::Tick { anchor } = scene.x.axis else {
                    return None;
                };
                if count == 0 {
                    return None;
                }
                let index = x_unit as f64 + (count - 1) as f64 - anchor.as_u64() as f64;
                let x = DrawingX::Tick(index * interval.0 as f64);
                x.is_valid().then_some(x)
            }
        }
    }

    fn drawing_timestamp(&self, x: DrawingX) -> Option<UnixMs> {
        match (self.context.coordinates.basis, x) {
            (data::chart::Basis::Time(_), DrawingX::Time(time)) => Some(time),
            (data::chart::Basis::Tick(interval), DrawingX::Tick(_)) => {
                let index = x.tick_bar_position(interval.0 as u64)?;
                let series = self.context.coordinates.series.first()?;
                if index < 0.0 || index >= series.point_count() as f64 {
                    return None;
                }
                series
                    .point_at(index.floor() as usize)
                    .map(|point| point.kline.time)
            }
            _ => None,
        }
    }

    fn drawing_anchor_from_scene_cursor(&self) -> Option<DrawingAnchor> {
        let cursor = self.context.scene.interaction.cursor?;
        let panel_id = self.context.coordinates.panel_id(cursor.panel_index)?;
        let x = self.anchor_x_for_cursor_unit(cursor.x_unit)?;
        let y_unit = cursor.y_primary_unit.or(cursor.y_indicator_unit)?;

        Some(DrawingAnchor {
            panel_id,
            x,
            y_unit,
        })
    }

    pub(super) fn drawing_anchor_from_scene_point(
        &self,
        panel_id: PanelId,
        cursor_local: Point,
    ) -> Option<DrawingAnchor> {
        self.drawing_anchor_from_position(panel_id, cursor_local, true)
    }

    fn drawing_anchor_from_position(
        &self,
        panel_id: PanelId,
        cursor_local: Point,
        clamp_y: bool,
    ) -> Option<DrawingAnchor> {
        let scene = self.context.scene;
        let panel_index = self.context.coordinates.panel_index_for_id(panel_id)?;
        let panel = scene.layout.panel(panel_index)?;

        let x_plot = cursor_local.x - scene.layout.regions.plot.x;
        let x_unit = scene.unit_from_plot_x(x_plot);
        let x = self.anchor_x_for_cursor_unit(x_unit)?;

        let panel_h = panel.plot.height.max(1.0);
        let y_in_panel = cursor_local.y - scene.layout.regions.plot.y - panel.plot.y;
        let screen_ratio = y_in_panel / panel_h;
        let ratio = if clamp_y {
            (1.0 - screen_ratio).clamp(0.0, 1.0)
        } else {
            1.0 - screen_ratio
        };
        let value_scale = self.context.coordinates.panel_value_scale(panel_index);

        let y_unit = match panel.kind {
            KlinePanelKind::PrimaryChart => {
                let primary_ratio = if clamp_y {
                    scene.primary_value_ratio_at_plot_y(y_in_panel)
                } else if scene.primary.inverted {
                    screen_ratio
                } else {
                    ratio
                };
                let uses_display_space = matches!(
                    scene.primary.mode,
                    PanelScaleMode::PercentFromBase | PanelScaleMode::Logarithmic
                ) || scene.primary.display_domain_override.is_some();

                if uses_display_space {
                    let (min_display, max_display) = scene.primary_domain_display_values();
                    let display_value = min_display + (max_display - min_display) * primary_ratio;
                    let value = scene.primary_display_to_value(display_value);
                    value_scale.value_to_unit_f32(value)
                } else {
                    let (min_value, max_value) = scene
                        .primary
                        .value_scale
                        .values_f32(scene.primary.domain.active());
                    let value = min_value + (max_value - min_value) * primary_ratio;
                    value_scale.value_to_unit_f32(value)
                }
            }
            KlinePanelKind::Indicator => {
                let indicator = scene
                    .indicator_panels
                    .iter()
                    .find(|indicator| indicator.panel_index == panel_index)?;
                let min_value = indicator.min_value();
                let max_value = indicator.max_value();
                let value = min_value + (max_value - min_value) * f64::from(ratio);
                value_scale.value_to_unit(value)
            }
        };

        Some(DrawingAnchor {
            panel_id,
            x,
            y_unit,
        })
    }

    pub(super) fn drawing_draft_anchor_from_scene_point(
        &self,
        panel_id: PanelId,
        cursor_local: Point,
        magnetic: bool,
    ) -> Option<DrawingAnchor> {
        let scene = self.context.scene;
        let anchor = self.drawing_anchor_from_scene_point(panel_id, cursor_local)?;

        if !magnetic {
            return Some(anchor);
        }

        let x_plot = cursor_local.x - scene.layout.regions.plot.x;
        let x_unit = scene.unit_from_plot_x(x_plot);
        Some(
            self.primary_magnetic_drawing_anchor(x_unit, anchor)
                .unwrap_or(anchor),
        )
    }

    pub(super) fn primary_magnetic_drawing_anchor_at_cursor(&self) -> Option<DrawingAnchor> {
        let scene = self.context.scene;
        let cursor = scene.interaction.cursor?;
        let anchor = self.drawing_anchor_from_scene_cursor()?;
        self.primary_magnetic_drawing_anchor(cursor.x_unit, anchor)
    }

    fn primary_magnetic_drawing_anchor(
        &self,
        x_unit: i64,
        mut anchor: DrawingAnchor,
    ) -> Option<DrawingAnchor> {
        let scene = self.context.scene;
        if self.context.coordinates.panel_index_for_id(anchor.panel_id)
            != Some(scene.primary.panel_index)
        {
            return None;
        }

        let series = self.context.coordinates.series.first()?;
        let units = scene.bar_units.first()?;
        let unit_index = units.values().binary_search(&x_unit).ok()?;
        let source_index = units.global_index(unit_index)?;
        let bar = series.point_at(source_index)?.kline;
        let value_scale = self
            .context
            .coordinates
            .panel_value_scale(scene.primary.panel_index);
        let line_values = [bar.close.to_f32_lossy()];
        let ohlc_values = [
            bar.open.to_f32_lossy(),
            bar.high.to_f32_lossy(),
            bar.low.to_f32_lossy(),
            bar.close.to_f32_lossy(),
        ];
        let values = if matches!(scene.primary.mark, MarkKind::Line) {
            &line_values[..]
        } else {
            &ohlc_values[..]
        };

        anchor.y_unit = nearest_y_unit(
            anchor.y_unit,
            values
                .iter()
                .map(|value| value_scale.value_to_unit_f32(*value)),
        )?;
        Some(anchor)
    }

    pub(super) fn panel_plot_bounds_in_overlay(&self, panel_index: usize) -> Option<Rectangle> {
        let scene = self.context.scene;
        let panel = scene.layout.panel(panel_index)?;
        Some(Rectangle {
            x: scene.layout.regions.plot.x + panel.plot.x,
            y: scene.layout.regions.plot.y + panel.plot.y,
            width: panel.plot.width,
            height: panel.plot.height,
        })
    }

    pub(super) fn plot_bounds_in_overlay(&self) -> Rectangle {
        self.context.scene.layout.regions.plot
    }

    fn drawing_object_clip_bounds(&self, panel_id: PanelId) -> Option<Rectangle> {
        let panel_index = self.context.coordinates.panel_index_for_id(panel_id)?;
        self.panel_plot_bounds_in_overlay(panel_index)
    }

    fn x_overlay_for_anchor(&self, x: DrawingX) -> Option<f32> {
        let scene = self.context.scene;
        let x_unit = self.x_unit_for_anchor(x)?;
        Some(scene.layout.regions.plot.x + scene.map_x_plot_f32(x_unit as f32))
    }

    pub(super) fn y_overlay_for_value(&self, panel_id: PanelId, y_unit: YUnit) -> Option<f32> {
        let scene = self.context.scene;
        let panel_index = self.context.coordinates.panel_index_for_id(panel_id)?;
        let panel = scene.layout.panel(panel_index)?;
        let value_scale = self.context.coordinates.panel_value_scale(panel_index);
        let y_plot = match panel.kind {
            KlinePanelKind::PrimaryChart => {
                let value = value_scale.unit_to_value_f32(y_unit);
                scene.map_primary_plot_with_anchor_f32(value, scene.primary.anchor)
            }
            KlinePanelKind::Indicator => {
                let value = value_scale.unit_to_value(y_unit);
                scene.map_indicator_plot(panel_index, value)?
            }
        };

        Some(scene.layout.regions.plot.y + y_plot)
    }

    /// Visible, and on this chart's time frame.
    pub(super) fn shows(&self, drawing: &data::chart::kline::drawing::DrawingEntity) -> bool {
        let timeframe = match self.context.coordinates.basis {
            data::chart::Basis::Time(timeframe) => Some(timeframe.to_milliseconds()),
            _ => None,
        };
        drawing.visible && drawing.style.shown_on.includes(timeframe)
    }

    /// A point of a brush stroke: where the mouse was, not the bar under it.
    pub(super) fn freehand_anchor(
        &self,
        panel_id: PanelId,
        cursor_local: Point,
    ) -> Option<DrawingAnchor> {
        let scene = self.context.scene;
        let mut anchor = self.drawing_anchor_from_scene_point(panel_id, cursor_local)?;
        if matches!(anchor.x, DrawingX::Time(_)) {
            let x = cursor_local.x - scene.layout.regions.plot.x;
            anchor.x = DrawingX::Time(scene.time_from_plot_x_f32(x)?);
        }
        Some(anchor)
    }

    pub(super) fn freehand_overlay_point(&self, anchor: DrawingAnchor) -> Option<Point> {
        let scene = self.context.scene;
        let x = match anchor.x {
            DrawingX::Time(time) => {
                scene.layout.regions.plot.x
                    + scene.map_x_plot_f32(scene.x.axis.unit_from_time_f32(time)?)
            }
            DrawingX::Tick(_) => self.x_overlay_for_anchor(anchor.x)?,
        };
        Some(Point::new(
            x,
            self.y_overlay_for_value(anchor.panel_id, anchor.y_unit)?,
        ))
    }

    fn anchor_to_overlay_point(&self, anchor: DrawingAnchor) -> Option<Point> {
        let x = self.x_overlay_for_anchor(anchor.x)?;
        let y = self.y_overlay_for_value(anchor.panel_id, anchor.y_unit)?;

        Some(Point::new(x, y))
    }

    /// Two anchors `bars` bars and `pixels` pixels apart around the middle of the panel: a
    /// drag between them moves a drawing by that much.
    pub(super) fn nudge_anchors(
        &self,
        panel_id: PanelId,
        bars: i64,
        pixels: f32,
    ) -> Option<(DrawingAnchor, DrawingAnchor)> {
        let scene = self.context.scene;
        let panel_index = self.context.coordinates.panel_index_for_id(panel_id)?;
        let bounds = self.panel_plot_bounds_in_overlay(panel_index)?;
        let center = bounds.center();
        let from = self.drawing_anchor_from_scene_point(panel_id, center)?;
        let mut to = from;
        if pixels != 0.0 {
            to.y_unit = self
                .drawing_anchor_from_scene_point(panel_id, Point::new(center.x, center.y + pixels))?
                .y_unit;
        }
        if bars != 0 {
            let x_unit = scene.unit_from_plot_x(center.x - scene.layout.regions.plot.x);
            to.x = self.anchor_x_for_cursor_unit(x_unit + bars)?;
        }
        (to != from).then_some((from, to))
    }

    /// Shift held: the anchor for `point` kept level / upright / at 45° with `origin`, square
    /// with it, or on one axis from it (`lock`). A level or upright result keeps the origin's
    /// exact price or time.
    pub(super) fn shift_constrained_anchor(
        &self,
        origin: DrawingAnchor,
        point: Point,
        lock: ShiftLock,
    ) -> Option<DrawingAnchor> {
        let origin_point = self.anchor_to_overlay_point(origin)?;
        let (point, (same_price, same_time)) = match lock {
            ShiftLock::Along(end) => {
                let end_point = self.anchor_to_overlay_point(end)?;
                let point = project_on_line(origin_point, end_point, point)?;
                let mut anchor =
                    self.drawing_anchor_from_position(origin.panel_id, point, false)?;
                if end.x == origin.x {
                    anchor.x = origin.x;
                } else if end.y_unit == origin.y_unit {
                    anchor.y_unit = origin.y_unit;
                } else {
                    // Convert the snapped bar back to screen space before solving for price.
                    // Snapping only the time after projection otherwise changes the slope.
                    let x = self.x_overlay_for_anchor(anchor.x)?;
                    let y = line_y_at_x(origin_point, end_point, x)?;
                    anchor.y_unit = self
                        .drawing_anchor_from_position(origin.panel_id, Point::new(x, y), false)?
                        .y_unit;
                }
                return Some(anchor);
            }
            _ => shift_constrain(origin_point, point, lock),
        };
        let mut anchor = self.drawing_anchor_from_scene_point(origin.panel_id, point)?;
        if same_price {
            anchor.y_unit = origin.y_unit;
        }
        if same_time {
            anchor.x = origin.x;
        }
        Some(anchor)
    }

    /// The point a handle is held against while Shift is down: the line's other end (the handle
    /// then slides along the line, same slope), the box's opposite corner, the previous point of
    /// a multi-point drawing.
    fn shift_pivot(
        &self,
        id: DrawingId,
        kind: DrawingHandleKind,
    ) -> Option<(DrawingAnchor, ShiftLock)> {
        let entity = self.snapshot.entities.iter().find(|e| e.id == id)?;
        match (&entity.object, kind) {
            (
                DrawingObject::Trendline { start, end }
                | DrawingObject::Levels {
                    start,
                    end,
                    kind: LevelsKind::Fib,
                    ..
                },
                DrawingHandleKind::TrendlineStart | DrawingHandleKind::TrendlineEnd,
            ) => {
                let (pivot, grabbed) = if kind == DrawingHandleKind::TrendlineStart {
                    (*end, *start)
                } else {
                    (*start, *end)
                };
                Some(shift_line_pivot(pivot, grabbed))
            }
            (
                DrawingObject::Box {
                    start,
                    end,
                    extend_right: false,
                },
                DrawingHandleKind::BoxTopLeft
                | DrawingHandleKind::BoxTopRight
                | DrawingHandleKind::BoxBottomRight
                | DrawingHandleKind::BoxBottomLeft,
            ) => {
                let (s, e) = (
                    self.anchor_to_overlay_point(*start)?,
                    self.anchor_to_overlay_point(*end)?,
                );
                let (left, right) = if s.x <= e.x {
                    (start.x, end.x)
                } else {
                    (end.x, start.x)
                };
                let (top, bottom) = if s.y <= e.y {
                    (start.y_unit, end.y_unit)
                } else {
                    (end.y_unit, start.y_unit)
                };
                let (x, y_unit) = match kind {
                    DrawingHandleKind::BoxTopLeft => (right, bottom),
                    DrawingHandleKind::BoxTopRight => (left, bottom),
                    DrawingHandleKind::BoxBottomRight => (left, top),
                    _ => (right, top),
                };
                Some((
                    DrawingAnchor {
                        panel_id: start.panel_id,
                        x,
                        y_unit,
                    },
                    ShiftLock::Square,
                ))
            }
            (
                DrawingObject::Points {
                    kind: PointsKind::ParallelChannel | PointsKind::FibChannel,
                    points,
                    ..
                },
                DrawingHandleKind::Point(i),
            ) => channel_shift_pivot(points, i),
            (DrawingObject::Points { points, .. }, DrawingHandleKind::Point(i)) => {
                let i = usize::from(i);
                let pivot = if i > 0 {
                    points.get(i - 1)
                } else {
                    points.get(1)
                }?;
                Some((*pivot, ShiftLock::Angle))
            }
            _ => None,
        }
    }

    fn drawing_trendline_geometry(
        &self,
        start: DrawingAnchor,
        end: DrawingAnchor,
        style: DrawingStyle,
    ) -> Option<(Point, Point, Point, Point, Rectangle)> {
        if start.panel_id != end.panel_id {
            return None;
        }

        let clip_bounds = self.drawing_object_clip_bounds(start.panel_id)?;
        let start_point = self.anchor_to_overlay_point(start)?;
        let end_point = self.anchor_to_overlay_point(end)?;
        // ray / extended line: continue past the points to the plot's edges
        let (far_start, far_end) = points::extend_segment(
            start_point,
            end_point,
            style.extend_left,
            style.extend_right,
        );
        let (visible_start, visible_end) = clip_segment_to_bounds(far_start, far_end, clip_bounds)?;

        Some((
            start_point,
            end_point,
            visible_start,
            visible_end,
            clip_bounds,
        ))
    }

    fn drawing_box_geometry(
        &self,
        start: DrawingAnchor,
        end: DrawingAnchor,
        extend_right: bool,
    ) -> Option<(Point, Size, Rectangle, Rectangle)> {
        if start.panel_id != end.panel_id {
            return None;
        }

        let clip_bounds = self.drawing_object_clip_bounds(start.panel_id)?;
        let start_point = self.anchor_to_overlay_point(start)?;
        let end_point = self.anchor_to_overlay_point(end)?;

        let left = start_point.x.min(end_point.x);
        let right = if extend_right {
            clip_bounds.x + clip_bounds.width
        } else {
            start_point.x.max(end_point.x)
        };
        let top = start_point.y.min(end_point.y);
        let bottom = start_point.y.max(end_point.y);

        let origin = Point::new(left, top);
        let size = Size::new((right - left).max(1.0), (bottom - top).max(1.0));
        let object_bounds = Rectangle {
            x: origin.x,
            y: origin.y,
            width: size.width,
            height: size.height,
        };
        let visible_bounds = intersect_bounds(object_bounds, clip_bounds)?;

        Some((origin, size, clip_bounds, visible_bounds))
    }

    fn drawing_horizontal_line_geometry(
        &self,
        panel_id: PanelId,
        y_unit: YUnit,
        x: DrawingX,
        ray: bool,
    ) -> Option<(Rectangle, f32, f32)> {
        let scene = self.context.scene;
        let panel_index = self.context.coordinates.panel_index_for_id(panel_id)?;
        let panel = scene.layout.panel(panel_index)?;
        let clip_bounds = self.panel_plot_bounds_in_overlay(panel_index)?;
        let value_scale = self.context.coordinates.panel_value_scale(panel_index);

        let y_plot = match panel.kind {
            KlinePanelKind::PrimaryChart => {
                let value = value_scale.unit_to_value_f32(y_unit);
                scene.map_primary_plot_with_anchor_f32(value, scene.primary.anchor)
            }
            KlinePanelKind::Indicator => {
                let value = value_scale.unit_to_value(y_unit);
                scene.map_indicator_plot(panel_index, value)?
            }
        };

        let panel_top = panel.plot.y;
        let panel_bottom = panel.plot.y + panel.plot.height;
        if y_plot < panel_top || y_plot > panel_bottom {
            return None;
        }

        let start_x = if ray {
            let x_unit = self.x_unit_for_anchor(x)?;
            let x = scene.layout.regions.plot.x + scene.map_x_plot_f32(x_unit as f32);
            x.max(clip_bounds.x)
        } else {
            clip_bounds.x
        };

        Some((clip_bounds, scene.layout.regions.plot.y + y_plot, start_x))
    }

    fn drawing_vertical_line_geometry(&self, x: DrawingX) -> Option<(Rectangle, f32)> {
        let scene = self.context.scene;
        let x_unit = self.x_unit_for_anchor(x)?;
        let clip_bounds = self.plot_bounds_in_overlay();
        let x = scene.layout.regions.plot.x + scene.map_x_plot_f32(x_unit as f32);

        if x < clip_bounds.x || x > (clip_bounds.x + clip_bounds.width) {
            return None;
        }

        Some((clip_bounds, x))
    }

    /// A fib retracement is picked on its level lines or the line between its two points, not
    /// anywhere inside its span (that left no room to drag the chart under a big fib).
    fn fib_hit(
        &self,
        start: DrawingAnchor,
        end: DrawingAnchor,
        style: DrawingStyle,
        point: Point,
        tolerance: f32,
    ) -> bool {
        let (Some(a), Some(b)) = (
            self.anchor_to_overlay_point(start),
            self.anchor_to_overlay_point(end),
        ) else {
            return false;
        };
        if point_segment_distance(point, a, b) <= tolerance {
            return true;
        }
        let Some(bounds) = self
            .context
            .coordinates
            .panel_index_for_id(start.panel_id)
            .and_then(|i| self.panel_plot_bounds_in_overlay(i))
        else {
            return false;
        };
        let (a, b) = if style.fib.reverse { (b, a) } else { (a, b) };
        let left = if style.extend_left {
            bounds.x
        } else {
            a.x.min(b.x)
        };
        let right = if style.extend_right {
            bounds.x + bounds.width
        } else {
            a.x.max(b.x).max(a.x.min(b.x) + LEVELS_MIN_WIDTH_PX)
        };
        style.fib.active().any(|level| {
            let y = b.y + (a.y - b.y) * level as f32;
            point_segment_distance(point, Point::new(left, y), Point::new(right, y)) <= tolerance
        })
    }

    /// Screen rectangle a levels drawing covers (fib: the two points' span; positions: entry to
    /// target and stop). Used for hit testing.
    fn levels_rect(
        &self,
        start: DrawingAnchor,
        end: DrawingAnchor,
        kind: LevelsKind,
        target: Option<data::chart::value::YUnit>,
    ) -> Option<Rectangle> {
        let a = self.anchor_to_overlay_point(start)?;
        let b = self.anchor_to_overlay_point(end)?;
        let left = a.x.min(b.x);
        let right = a.x.max(b.x).max(left + LEVELS_MIN_WIDTH_PX);
        let (top, bottom) = match kind {
            LevelsKind::Fib => (a.y.min(b.y), a.y.max(b.y)),
            LevelsKind::Long | LevelsKind::Short => {
                let t = self.anchor_to_overlay_point(DrawingAnchor {
                    y_unit: kind.position_target(start.y_unit, end.y_unit, target),
                    ..start
                })?;
                (a.y.min(b.y).min(t.y), a.y.max(b.y).max(t.y))
            }
        };
        Some(Rectangle::new(
            Point::new(left, top),
            Size::new(right - left, bottom - top),
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_levels(
        &self,
        frame: &mut PaintInputs,
        start: DrawingAnchor,
        end: DrawingAnchor,
        kind: LevelsKind,
        target: Option<data::chart::value::YUnit>,
        style: DrawingStyle,
        palette: &Extended,
        generated_accents: &[iced::Color; ACCENT_COUNT],
    ) {
        let Some(a) = self.anchor_to_overlay_point(start) else {
            return;
        };
        let Some(b) = self.anchor_to_overlay_point(end) else {
            return;
        };
        let Some(panel_index) = self.context.coordinates.panel_index_for_id(start.panel_id) else {
            return;
        };
        let Some(bounds) = self.panel_plot_bounds_in_overlay(panel_index) else {
            return;
        };
        let value_scale = self.context.coordinates.panel_value_scale(panel_index);
        let price_a = value_scale.unit_to_value(start.y_unit);
        let price_b = value_scale.unit_to_value(end.y_unit);
        let fmt = |v: f64| {
            self.context
                .coordinates
                .format_panel_axis_value(panel_index, v.abs(), 0.01)
        };
        let left = a.x.min(b.x);
        let right = a.x.max(b.x).max(left + LEVELS_MIN_WIDTH_PX);
        let line_color = iced_color(style.stroke_color, palette, generated_accents);
        let text = |frame: &mut PaintInputs,
                    content: String,
                    x: f32,
                    y: f32,
                    color: iced::Color,
                    align: iced::Alignment| {
            frame.fill_text(canvas::Text {
                content,
                position: Point::new(x, y),
                color,
                size: TEXT_SIZE.into(),
                align_x: align.into(),
                align_y: iced::Alignment::End.into(),
                font: style::MONO,
                ..Default::default()
            });
        };

        frame.with_clip(bounds, |frame| match kind {
            LevelsKind::Fib => {
                let fib = style.fib;
                // level 1 at the first point, 0 at the second (TradingView convention);
                // "reverse" swaps them
                let (a, b, price_a, price_b) = if fib.reverse {
                    (b, a, price_b, price_a)
                } else {
                    (a, b, price_a, price_b)
                };
                let y_at = |level: f32| b.y + (a.y - b.y) * level;
                let price_at = |level: f64| price_b + (price_a - price_b) * level;
                let left = if style.extend_left { bounds.x } else { left };
                let right = if style.extend_right {
                    bounds.x + bounds.width
                } else {
                    right
                };
                if fib.background {
                    let gold_top = y_at(0.786).min(y_at(0.618));
                    let gold_bottom = y_at(0.786).max(y_at(0.618));
                    let band = Rectangle::new(
                        Point::new(left, gold_top),
                        Size::new(right - left, gold_bottom - gold_top),
                    );
                    if let Some(visible) = intersect_bounds(band, bounds) {
                        frame.fill_rectangle(
                            visible.position(),
                            visible.size(),
                            palette.warning.base.color.scale_alpha(0.14),
                        );
                    }
                }
                let dash = style.line_style.dash();
                for level in fib.active() {
                    let y = y_at(level as f32);
                    if y < bounds.y - TEXT_SIZE || y > bounds.y + bounds.height + TEXT_SIZE {
                        continue;
                    }
                    let key = (level - 0.618).abs() < 1e-6 || (level - 0.786).abs() < 1e-6;
                    let color = if key {
                        palette.warning.base.color
                    } else {
                        line_color
                    };
                    if let Some((first, last)) =
                        visible_fib_segment(Point::new(left, y), Point::new(right, y), bounds, dash)
                    {
                        frame.stroke(
                            &canvas::Path::line(first, last),
                            canvas::Stroke {
                                line_dash: canvas::LineDash {
                                    segments: dash,
                                    offset: 0,
                                },
                                ..Default::default()
                            }
                            .with_color(color.scale_alpha(0.9))
                            .with_width(if key { 1.4 } else { 1.0 }),
                        );
                    }
                    let content = fib.label(level, fib.show_prices.then(|| fmt(price_at(level))));
                    points::fib_label(
                        frame,
                        content,
                        left,
                        right,
                        y,
                        fib.labels_right,
                        style.extend_right,
                        bounds,
                        color,
                    );
                }
                let dash = &[4.0, 4.0];
                if let Some((first, last)) = visible_fib_segment(a, b, bounds, dash) {
                    frame.stroke(
                        &canvas::Path::line(first, last),
                        canvas::Stroke {
                            line_dash: canvas::LineDash {
                                segments: dash,
                                offset: 0,
                            },
                            ..Default::default()
                        }
                        .with_color(line_color.scale_alpha(0.6))
                        .with_width(1.0),
                    );
                }
            }
            LevelsKind::Long | LevelsKind::Short => {
                let long = kind == LevelsKind::Long;
                let target_unit = kind.position_target(start.y_unit, end.y_unit, target);
                let Some(t) = self.anchor_to_overlay_point(DrawingAnchor {
                    y_unit: target_unit,
                    ..start
                }) else {
                    return;
                };
                let entry_y = a.y;
                let stop_y = b.y;
                let target_y = t.y;
                let stop_price = price_b;
                let target_price = value_scale.unit_to_value(target_unit);
                let risk = (price_a - stop_price).abs();
                let reward = (target_price - price_a).abs();
                let rr = if risk > 1e-12 { reward / risk } else { 0.0 };
                let profit = palette.success.base.color;
                let loss = palette.danger.base.color;
                let band = |frame: &mut PaintInputs, y1: f32, y2: f32, color: iced::Color| {
                    let top = y1.min(y2);
                    frame.fill_rectangle(
                        Point::new(left, top),
                        Size::new(right - left, (y1 - y2).abs()),
                        color.scale_alpha(0.18),
                    );
                };
                band(frame, entry_y, target_y, profit);
                band(frame, entry_y, stop_y, loss);
                let replaying = super::sync::replay_account().is_some();
                let lines = [(entry_y, line_color), (target_y, profit), (stop_y, loss)];
                for &(y, color) in &lines[usize::from(replaying)..] {
                    frame.stroke(
                        &canvas::Path::line(Point::new(left, y), Point::new(right, y)),
                        canvas::Stroke::default().with_color(color).with_width(1.0),
                    );
                }
                let pct = |p: f64| {
                    if price_a.abs() > 1e-12 {
                        (p - price_a) / price_a * 100.0
                    } else {
                        0.0
                    }
                };
                let mid = (left + right) / 2.0;
                if replaying {
                    // the Place order button beside the box
                    let bottom = entry_y.max(stop_y).max(target_y);
                    let button = Rectangle::new(
                        Point::new(right + 6.0, bottom - 20.0),
                        Size::new(92.0, 20.0),
                    );
                    frame.fill(
                        &canvas::Path::rounded_rectangle(
                            button.position(),
                            button.size(),
                            4.0.into(),
                        ),
                        iced::Color::from_rgb8(22, 163, 74),
                    );
                    frame.fill_text(canvas::Text {
                        content: "\u{2197} Place order".to_owned(),
                        position: Point::new(
                            button.x + button.width / 2.0,
                            button.y + button.height / 2.0,
                        ),
                        color: iced::Color::WHITE,
                        size: 11.0.into(),
                        align_x: iced::Alignment::Center.into(),
                        align_y: iced::Alignment::Center.into(),
                        ..Default::default()
                    });
                    super::sync::push_place_chip(button, long, price_a, stop_price, target_price);
                    return;
                }
                text(
                    frame,
                    format!(
                        "Target {}  ({:+.2}%, {})",
                        fmt(target_price),
                        pct(target_price),
                        fmt(reward)
                    ),
                    mid,
                    target_y - 3.0,
                    profit,
                    iced::Alignment::Center,
                );
                text(
                    frame,
                    format!(
                        "Stop {}  ({:+.2}%, {})",
                        fmt(stop_price),
                        pct(stop_price),
                        fmt(risk)
                    ),
                    mid,
                    stop_y + TEXT_SIZE + 3.0,
                    loss,
                    iced::Alignment::Center,
                );
                text(
                    frame,
                    format!(
                        "{}  {}  R:R {rr:.2}",
                        if long { "LONG" } else { "SHORT" },
                        fmt(price_a)
                    ),
                    mid,
                    entry_y - 3.0,
                    palette.background.base.text,
                    iced::Alignment::Center,
                );
            }
        });
    }

    fn draw_drawing_object(
        &self,
        frame: &mut PaintInputs,
        object: &DrawingObject,
        style: DrawingStyle,
        palette: &Extended,
        generated_accents: &[iced::Color; ACCENT_COUNT],
        selected: bool,
        pixels: PixelGeometry,
    ) {
        let raw_stroke_width = style.normalized_stroke_width() + if selected { 0.6 } else { 0.0 };
        let (stroke_width, stroke_width_phys) = pixels.quantized_stroke_width(raw_stroke_width);
        let stroke = canvas::Stroke {
            line_dash: canvas::LineDash {
                segments: style.line_style.dash(),
                offset: 0,
            },
            ..Default::default()
        }
        .with_color(iced_color(style.stroke_color, palette, generated_accents))
        .with_width(stroke_width);
        match object {
            DrawingObject::Points { kind, points, text } => {
                self.draw_points(
                    frame,
                    *kind,
                    points,
                    text,
                    style,
                    stroke,
                    palette,
                    generated_accents,
                );
            }
            DrawingObject::Levels {
                start,
                end,
                kind,
                target,
            } => {
                self.draw_levels(
                    frame,
                    *start,
                    *end,
                    *kind,
                    *target,
                    style,
                    palette,
                    generated_accents,
                );
            }
            DrawingObject::Trendline { start, end } => {
                let Some((_, _, start, end, bounds)) =
                    self.drawing_trendline_geometry(*start, *end, style)
                else {
                    return;
                };
                let start = pixels.snap_point_for_stroke(start, stroke_width_phys);
                let end = pixels.snap_point_for_stroke(end, stroke_width_phys);
                frame.with_clip(bounds, |frame| {
                    frame.stroke(&canvas::Path::line(start, end), stroke)
                });
            }
            DrawingObject::Box {
                start,
                end,
                extend_right,
            } => {
                let Some((origin, size, bounds, _)) =
                    self.drawing_box_geometry(*start, *end, *extend_right)
                else {
                    return;
                };
                let left = origin.x;
                let right = origin.x + size.width;
                let top = origin.y;
                let bottom = origin.y + size.height;
                let fill_span = pixels.snapped_x_span(left, right);
                let fill_top = pixels.snapped_y_span(top, bottom);
                let left_stroke = pixels.snap_stroke_center_x(left, stroke_width_phys);
                let right_stroke = pixels.snap_stroke_center_x(right, stroke_width_phys);
                let top_stroke = pixels.snap_stroke_center_y(top, stroke_width_phys);
                let bottom_stroke = pixels.snap_stroke_center_y(bottom, stroke_width_phys);
                frame.with_clip(bounds, |frame| {
                    if let Some(fill) = style.fill_color {
                        frame.fill_rectangle(
                            Point::new(fill_span.start, fill_top.start),
                            Size::new(fill_span.size, fill_top.size),
                            iced_color(fill, palette, generated_accents),
                        );
                    }
                    for (start, end) in [
                        (
                            Point::new(left_stroke, top_stroke),
                            Point::new(right_stroke, top_stroke),
                        ),
                        (
                            Point::new(right_stroke, top_stroke),
                            Point::new(right_stroke, bottom_stroke),
                        ),
                        (
                            Point::new(right_stroke, bottom_stroke),
                            Point::new(left_stroke, bottom_stroke),
                        ),
                        (
                            Point::new(left_stroke, bottom_stroke),
                            Point::new(left_stroke, top_stroke),
                        ),
                    ] {
                        frame.stroke(&canvas::Path::line(start, end), stroke);
                    }
                });
            }
            DrawingObject::HorizontalLine {
                panel_id,
                y_unit,
                x,
                ray,
            } => {
                let Some((bounds, y, start_x)) =
                    self.drawing_horizontal_line_geometry(*panel_id, *y_unit, *x, *ray)
                else {
                    return;
                };
                let y = pixels.snap_stroke_center_y(y, stroke_width_phys);
                let start_x = pixels.snap_stroke_center_x(start_x, stroke_width_phys);
                frame.with_clip(bounds, |frame| {
                    frame.stroke(
                        &canvas::Path::line(
                            Point::new(start_x, y),
                            Point::new(bounds.x + bounds.width, y),
                        ),
                        stroke,
                    )
                });
            }
            DrawingObject::VerticalLine { x } => {
                let Some((bounds, x)) = self.drawing_vertical_line_geometry(*x) else {
                    return;
                };
                let x = pixels.snap_stroke_center_x(x, stroke_width_phys);
                frame.with_clip(bounds, |frame| {
                    frame.stroke(
                        &canvas::Path::line(
                            Point::new(x, bounds.y),
                            Point::new(x, bounds.y + bounds.height),
                        ),
                        stroke,
                    )
                });
            }
        }
    }

    fn drawing_handle_points(&self, object: &DrawingObject) -> Vec<(DrawingHandleKind, Point)> {
        match object {
            // a brush stroke moves as a whole: a dot at each end
            DrawingObject::Points { kind, points, .. } if kind.is_freehand() => {
                [0, points.len().saturating_sub(1)]
                    .into_iter()
                    .filter_map(|i| {
                        self.freehand_overlay_point(*points.get(i)?)
                            .map(|point| (DrawingHandleKind::Point(u8::MAX), point))
                    })
                    .collect()
            }
            DrawingObject::Points { points, .. } => points
                .iter()
                .enumerate()
                .filter_map(|(i, anchor)| {
                    self.anchor_to_overlay_point(*anchor)
                        .map(|point| (DrawingHandleKind::Point(i as u8), point))
                })
                .collect(),
            DrawingObject::Trendline { start, end } | DrawingObject::Levels { start, end, .. } => {
                let mut points = Vec::with_capacity(3);

                if let Some(start_point) = self.anchor_to_overlay_point(*start) {
                    points.push((DrawingHandleKind::TrendlineStart, start_point));
                }

                if let Some(end_point) = self.anchor_to_overlay_point(*end) {
                    points.push((DrawingHandleKind::TrendlineEnd, end_point));
                }

                // positions: six corner dots (target, entry and stop, left and right), each moving
                // its line's price and its side's edge
                if let DrawingObject::Levels {
                    kind: kind @ (LevelsKind::Long | LevelsKind::Short),
                    target,
                    ..
                } = object
                    && let (Some(s), Some(e)) = (
                        self.anchor_to_overlay_point(*start),
                        self.anchor_to_overlay_point(*end),
                    )
                    && let Some(t) = self.anchor_to_overlay_point(DrawingAnchor {
                        y_unit: kind.position_target(start.y_unit, end.y_unit, *target),
                        ..*start
                    })
                {
                    // the box is drawn at least LEVELS_MIN_WIDTH_PX wide: the dots sit on the
                    // edges that are seen
                    let left = s.x.min(e.x);
                    let right = s.x.max(e.x).max(left + LEVELS_MIN_WIDTH_PX);
                    points.clear();
                    for (line, y) in [(0u8, t.y), (1, s.y), (2, e.y)] {
                        points.push((
                            DrawingHandleKind::PositionCorner(line, false),
                            Point::new(left, y),
                        ));
                        points.push((
                            DrawingHandleKind::PositionCorner(line, true),
                            Point::new(right, y),
                        ));
                    }
                }

                points
            }
            DrawingObject::Box {
                start,
                end,
                extend_right,
            } => {
                if start.panel_id != end.panel_id {
                    return Vec::new();
                }

                let Some(start_point) = self.anchor_to_overlay_point(*start) else {
                    return Vec::new();
                };
                let Some(end_point) = self.anchor_to_overlay_point(*end) else {
                    return Vec::new();
                };

                let left = start_point.x.min(end_point.x);
                let right = start_point.x.max(end_point.x);
                let top = start_point.y.min(end_point.y);
                let bottom = start_point.y.max(end_point.y);

                if *extend_right {
                    return vec![
                        (DrawingHandleKind::BoxTopLeft, Point::new(left, top)),
                        (DrawingHandleKind::BoxBottomLeft, Point::new(left, bottom)),
                    ];
                }

                vec![
                    (DrawingHandleKind::BoxTopLeft, Point::new(left, top)),
                    (DrawingHandleKind::BoxTopRight, Point::new(right, top)),
                    (DrawingHandleKind::BoxBottomRight, Point::new(right, bottom)),
                    (DrawingHandleKind::BoxBottomLeft, Point::new(left, bottom)),
                ]
            }
            DrawingObject::HorizontalLine {
                panel_id,
                y_unit,
                x,
                ray: true,
            } => self
                .anchor_to_overlay_point(DrawingAnchor {
                    panel_id: *panel_id,
                    x: *x,
                    y_unit: *y_unit,
                })
                .into_iter()
                .map(|point| (DrawingHandleKind::HorizontalLineStart, point))
                .collect(),
            DrawingObject::HorizontalLine { .. } | DrawingObject::VerticalLine { .. } => Vec::new(),
        }
    }

    fn drawing_handle_clip_bounds(&self, object: &DrawingObject) -> Option<Rectangle> {
        let panel_id = object.handle_panel_id()?;

        let panel_index = self.context.coordinates.panel_index_for_id(panel_id)?;
        self.panel_plot_bounds_in_overlay(panel_index)
    }

    fn draw_selected_drawing_handles(
        &self,
        frame: &mut PaintInputs,
        palette: &Extended,
        pixels: PixelGeometry,
        object: &DrawingObject,
    ) {
        let handles = self.drawing_handle_points(object);
        if handles.is_empty() {
            return;
        }

        let Some(clip_bounds) = self.drawing_handle_clip_bounds(object) else {
            return;
        };

        let fill_color = palette.background.strongest.color;
        let stroke_color = palette.primary.base.color.scale_alpha(0.92);
        let (handle_stroke_width, _) = pixels.quantized_stroke_width(1.2);

        frame.with_clip(clip_bounds, |frame| {
            for (_, point) in handles {
                let point = Point::new(pixels.snap_x_to_cell(point.x), point.y);
                let circle = canvas::Path::circle(point, DRAWING_HANDLE_RADIUS_PX);

                frame.fill(&circle, fill_color);
                frame.stroke(
                    &circle,
                    canvas::Stroke::default()
                        .with_color(stroke_color)
                        .with_width(handle_stroke_width),
                );
            }
        });
    }

    fn hit_test_selected_drawing_handle(
        &self,
        point: Point,
    ) -> Option<(DrawingId, DrawingHandleKind)> {
        let hit_radius_sq = DRAWING_HANDLE_HIT_RADIUS_PX * DRAWING_HANDLE_HIT_RADIUS_PX;
        let mut best: Option<(f32, DrawingId, DrawingHandleKind)> = None;

        for drawing in self.snapshot.selected_visible_drawings() {
            if drawing.locked {
                continue;
            }

            for (kind, handle_point) in self.drawing_handle_points(&drawing.object) {
                let dx = point.x - handle_point.x;
                let dy = point.y - handle_point.y;
                let dist_sq = dx * dx + dy * dy;

                if dist_sq > hit_radius_sq {
                    continue;
                }

                if best
                    .map(|(best_dist_sq, _, _)| dist_sq < best_dist_sq)
                    .unwrap_or(true)
                {
                    best = Some((dist_sq, drawing.id, kind));
                }
            }
        }
        if let Some((_, id, kind)) = best {
            return Some((id, kind));
        }

        // a position box: its target, entry and stop lines grab anywhere along them, its left
        // and right edges anywhere along them
        const LINE_PX: f32 = 5.0;
        for drawing in self.snapshot.selected_visible_drawings() {
            if drawing.locked {
                continue;
            }
            let DrawingObject::Levels {
                kind: kind @ (LevelsKind::Long | LevelsKind::Short),
                start,
                end,
                target,
            } = &drawing.object
            else {
                continue;
            };
            let (Some(s), Some(e)) = (
                self.anchor_to_overlay_point(*start),
                self.anchor_to_overlay_point(*end),
            ) else {
                continue;
            };
            let Some(t) = self.anchor_to_overlay_point(DrawingAnchor {
                y_unit: kind.position_target(start.y_unit, end.y_unit, *target),
                ..*start
            }) else {
                continue;
            };
            let left = s.x.min(e.x);
            let right = s.x.max(e.x).max(left + LEVELS_MIN_WIDTH_PX);
            let (top, bottom) = (t.y.min(e.y), t.y.max(e.y));
            if point.x >= left - LINE_PX && point.x <= right + LINE_PX {
                let lines = [
                    (DrawingHandleKind::PositionTarget, t.y),
                    (DrawingHandleKind::PositionEntry, s.y),
                    (DrawingHandleKind::PositionStop, e.y),
                ];
                if let Some((kind, _)) = lines
                    .into_iter()
                    .filter(|(_, y)| (point.y - y).abs() <= LINE_PX)
                    .min_by(|a, b| (point.y - a.1).abs().total_cmp(&(point.y - b.1).abs()))
                {
                    return Some((drawing.id, kind));
                }
            }
            if point.y >= top - LINE_PX && point.y <= bottom + LINE_PX {
                let edge = [
                    (DrawingHandleKind::PositionLeft, left),
                    (DrawingHandleKind::PositionRight, right),
                ];
                if let Some((kind, _)) = edge
                    .into_iter()
                    .find(|(_, x)| (point.x - x).abs() <= LINE_PX)
                {
                    return Some((drawing.id, kind));
                }
            }
        }
        None
    }

    pub(super) fn fill_drawing_objects(
        &self,
        frame: &mut PaintInputs,
        palette: &Extended,
        generated_accents: &[iced::Color; ACCENT_COUNT],
        pixels: PixelGeometry,
        notes: bool,
    ) {
        if !notes {
            super::sync::clear_place_chips();
        }
        for drawing in self
            .snapshot
            .entities
            .iter()
            .filter(|drawing| self.shows(drawing))
        {
            let is_note = matches!(
                drawing.object,
                DrawingObject::Points {
                    kind: PointsKind::Text | PointsKind::Callout | PointsKind::PriceLabel,
                    ..
                }
            );
            if is_note != notes {
                continue;
            }
            if drawing.alert_line {
                self.draw_alert_line(
                    frame,
                    drawing,
                    self.snapshot.selected_drawings.contains(&drawing.id),
                    pixels,
                );
                continue;
            }
            let _alpha = super::painting::AlphaScope::percent(drawing.style.opacity);
            self.draw_drawing_object(
                frame,
                &drawing.object,
                drawing.style,
                palette,
                generated_accents,
                self.snapshot.selected_drawings.contains(&drawing.id),
                pixels,
            );
        }
    }

    pub(super) fn fill_replay_draft_entries(&self, frame: &mut PaintInputs, palette: &Extended) {
        let Some(account) = super::sync::replay_account() else {
            return;
        };
        let preview = self
            .snapshot
            .drawing_draft
            .map(|draft| draft.preview_object());
        for object in self
            .snapshot
            .entities
            .iter()
            .filter(|drawing| self.shows(drawing))
            .map(|drawing| &drawing.object)
            .chain(preview.as_ref())
        {
            let DrawingObject::Levels {
                start,
                end,
                kind,
                target,
                ..
            } = *object
            else {
                continue;
            };
            if !matches!(kind, LevelsKind::Long | LevelsKind::Short) {
                continue;
            }
            let Some(a) = self.anchor_to_overlay_point(start) else {
                continue;
            };
            let Some(b) = self.anchor_to_overlay_point(end) else {
                continue;
            };
            let target_unit = kind.position_target(start.y_unit, end.y_unit, target);
            let Some(t) = self.anchor_to_overlay_point(DrawingAnchor {
                y_unit: target_unit,
                ..start
            }) else {
                continue;
            };
            let Some(panel) = self.context.coordinates.panel_index_for_id(start.panel_id) else {
                continue;
            };
            let Some(bounds) = self.panel_plot_bounds_in_overlay(panel) else {
                continue;
            };
            let left = a.x.min(b.x);
            let right = a.x.max(b.x).max(left + LEVELS_MIN_WIDTH_PX);
            if right <= bounds.x || left >= bounds.x + bounds.width {
                continue;
            }
            let mid = ((left + right) * 0.5).clamp(bounds.x, bounds.x + bounds.width);
            let scale = self.context.coordinates.panel_value_scale(panel);
            let entry = scale.unit_to_value(start.y_unit);
            let stop = scale.unit_to_value(end.y_unit);
            let target = scale.unit_to_value(target_unit);
            let risk = (entry - stop).abs();
            let reward = (target - entry).abs();
            let rr = if risk > 1e-12 { reward / risk } else { 0.0 };
            let units = account.lots.map_or_else(
                || {
                    if risk > 1e-12 {
                        account.balance * account.risk_pct / 100.0 / risk
                    } else {
                        0.0
                    }
                },
                |lots| lots * account.contract,
            );
            let side = if kind == LevelsKind::Long {
                "LONG"
            } else {
                "SHORT"
            };
            let price = |value| self.context.scene.format_primary_price(value as f32);
            let ink = palette.background.base.text;
            frame.with_clip(bounds, |frame| {
                replay_entry_rule(
                    frame,
                    left.max(bounds.x),
                    right.min(bounds.x + bounds.width),
                    a.y,
                    ink,
                );
                let captions = [
                    (
                        a.y - 10.0,
                        format!("{side} {} · R:R {rr:.2}", price(entry)),
                        ink,
                    ),
                    (
                        t.y + if t.y < a.y { -10.0 } else { 10.0 },
                        format!("TP {} · +${:.2}", price(target), units * reward),
                        palette.success.base.color,
                    ),
                    (
                        b.y + if b.y > a.y { 10.0 } else { -10.0 },
                        format!("SL {} · -${:.2}", price(stop), units * risk),
                        palette.danger.base.color,
                    ),
                ];
                let mut occupied = Vec::new();
                for (y, content, color) in captions {
                    let width = content.chars().count() as f32 * 6.4 + 8.0;
                    if width > bounds.width {
                        continue;
                    }
                    let x = (mid - width * 0.5).clamp(bounds.x, bounds.x + bounds.width - width);
                    let box_at = |center| {
                        Rectangle::new(Point::new(x, center - 7.0), Size::new(width, 14.0))
                    };
                    let candidates = [y, y - 16.0, y + 16.0, y - 32.0, y + 32.0];
                    if let Some(rect) = candidates.into_iter().map(box_at).find(|rect| {
                        rect.y >= bounds.y
                            && rect.y + rect.height <= bounds.y + bounds.height
                            && (a.y < rect.y || a.y > rect.y + rect.height)
                            && occupied
                                .iter()
                                .all(|other: &Rectangle| !other.intersects(rect))
                    }) {
                        paint_replay_caption(frame, rect, content, color, palette);
                        occupied.push(rect);
                    }
                }
            });
        }
    }

    pub(super) fn fill_drawing_interaction(
        &self,
        frame: &mut PaintInputs,
        palette: &Extended,
        generated_accents: &[iced::Color; ACCENT_COUNT],
        pixels: PixelGeometry,
    ) {
        let drawing_state = &self.snapshot;

        for selected_drawing in drawing_state.selected_visible_drawings() {
            self.draw_selected_drawing_handles(frame, palette, pixels, &selected_drawing.object);
        }

        if let Some(draft) = drawing_state.drawing_draft {
            let mut style = draft.style();
            style.stroke_color = style.stroke_color.scale_alpha(0.9);
            if let Some(fill) = style.fill_color {
                style.fill_color = Some(fill.scale_alpha(0.5));
            }

            let preview = draft.preview_object();
            let _alpha = super::painting::AlphaScope::percent(style.opacity);
            self.draw_drawing_object(
                frame,
                &preview,
                style,
                palette,
                generated_accents,
                false,
                pixels,
            );
            self.draw_selected_drawing_handles(frame, palette, pixels, &preview);
        }

        if let Some(measure) = drawing_state.measure {
            self.fill_measure(frame, palette, measure, pixels);
        }
    }

    fn fill_measure(
        &self,
        frame: &mut PaintInputs,
        palette: &Extended,
        measure: DrawingMeasure,
        pixels: PixelGeometry,
    ) {
        let state = measure.state();
        let Some(start_point) = self.anchor_to_overlay_point(state.start) else {
            return;
        };
        let Some(end_point) = self.anchor_to_overlay_point(state.end) else {
            return;
        };
        let Some(panel_index) = self.context.coordinates.panel_index_for_id(state.panel_id) else {
            return;
        };
        let Some(clip_bounds) = self.panel_plot_bounds_in_overlay(panel_index) else {
            return;
        };
        let value_scale = self.context.coordinates.panel_value_scale(panel_index);

        let start_value = value_scale.unit_to_value(state.start.y_unit);
        let end_value = value_scale.unit_to_value(state.end.y_unit);
        let delta = end_value - start_value;
        let pct = if start_value.abs() > 1e-12 {
            (delta / start_value.abs()) * 100.0
        } else {
            0.0
        };

        let color = if delta > 1e-9 {
            palette.success.base.color
        } else if delta < -1e-9 {
            palette.danger.base.color
        } else {
            palette.background.base.text
        };

        let span_ms = self
            .drawing_timestamp(state.start.x)
            .zip(self.drawing_timestamp(state.end.x))
            .map(|(start, end)| start.as_u64().abs_diff(end.as_u64()));
        let bars = self
            .x_unit_for_anchor(state.start.x)
            .zip(self.x_unit_for_anchor(state.end.x))
            .map_or(0.0, |(start, end)| (start - end).abs());

        let sign = if delta > 1e-9 {
            "+"
        } else if delta < -1e-9 {
            "-"
        } else {
            ""
        };
        let delta_label =
            self.context
                .coordinates
                .format_panel_axis_value(panel_index, delta.abs(), 0.01);
        // gold: the same distance in points, as entered for SL / TP at a broker
        let points = self
            .context
            .scene
            .layout
            .panel(panel_index)
            .filter(|panel| panel.kind == KlinePanelKind::PrimaryChart)
            .and_then(|_| self.context.coordinates.series.first())
            .and_then(|series| data::util::gold_point(&series.ticker_info))
            .map_or_else(String::new, |point| {
                format!(" · {:.0} pts", (delta.abs() / point).round())
            });
        let text1 = format!("{sign}{delta_label}{points} ({sign}{:.2}%)", pct.abs());
        let text2 = match span_ms {
            Some(span_ms) => format!("{} ({bars}b)", data::util::format_duration_ms(span_ms)),
            None => format!("{bars}b"),
        };

        let volume = if matches!(measure, DrawingMeasure::Committed(_))
            && self
                .context
                .scene
                .layout
                .panel(panel_index)
                .is_some_and(|panel| panel.kind == KlinePanelKind::PrimaryChart)
            && let Some(series) = self.context.coordinates.series.first()
            && series.basis().is_time()
            && let Some((a, b)) = self
                .drawing_timestamp(state.start.x)
                .zip(self.drawing_timestamp(state.end.x))
        {
            let (first, last) = (a.min(b), a.max(b));
            let lot = data::util::size_lot(&series.ticker_info.ticker);
            // (total, delta, has buy/sell) in the user's size mode, each bar at its own price
            let mut sum = None::<(f64, f64, bool)>;
            series.for_each_point_in_range(
                series.time_index_range(first, last),
                Some((first, last)),
                |p| {
                    let div = data::util::size_divisor(p.kline.close.to_f64(), lot);
                    let (total, delta, split) = match p.kline.volume {
                        exchange::Volume::BuySell(buy, sell) => {
                            ((buy + sell).to_f64(), (buy - sell).to_f64(), true)
                        }
                        exchange::Volume::TotalOnly(total) => (total.to_f64(), 0.0, false),
                    };
                    let (t, d, s) = sum.unwrap_or((0.0, 0.0, true));
                    sum = Some((t + total / div, d + delta / div, s && split));
                },
            );
            sum.map(|(total, delta, split)| {
                let short = data::util::fmt_size_value;
                if split {
                    format!("Vol {} · Δ {}", short(total), short(delta))
                } else {
                    format!("Vol {}", short(total))
                }
            })
        } else {
            None
        };

        let (_, stroke_width_phys) = pixels.quantized_stroke_width(1.25);
        let start = pixels.snap_point_for_stroke(start_point, stroke_width_phys);
        let end = pixels.snap_point_for_stroke(end_point, stroke_width_phys);
        let stroke = canvas::Stroke::default().with_color(color).with_width(1.25);

        frame.with_clip(clip_bounds, |frame| {
            let left = start.x.min(end.x);
            let right = start.x.max(end.x);
            let top = start.y.min(end.y);
            let bottom = start.y.max(end.y);

            frame.fill_rectangle(
                Point::new(left, top),
                Size::new((right - left).max(1.0), (bottom - top).max(1.0)),
                color.scale_alpha(0.08),
            );

            frame.stroke(&canvas::Path::line(start, end), stroke);

            for point in [start, end] {
                let dot = canvas::Path::circle(point, 2.5);
                frame.fill(&dot, color);
            }

            self.fill_measure_bubble(
                frame,
                palette,
                clip_bounds,
                color,
                &text1,
                &text2,
                volume.as_deref(),
                start,
                end,
            );
        });
    }

    fn fill_measure_bubble(
        &self,
        frame: &mut PaintInputs,
        palette: &Extended,
        bounds: Rectangle,
        color: iced::Color,
        text1: &str,
        text2: &str,
        volume: Option<&str>,
        start: Point,
        end: Point,
    ) {
        let mid_x = (start.x + end.x) / 2.0;
        let mid_y = (start.y + end.y) / 2.0;

        let text_width = |text: &str| text.chars().count() as f32 * TEXT_SIZE * 0.6 + 16.0;
        let lines = [Some(text1), Some(text2), volume];
        let bubble_width = lines
            .iter()
            .flatten()
            .map(|line| text_width(line))
            .fold(0.0, f32::max);
        let bubble_height = TEXT_SIZE * lines.iter().flatten().count() as f32 + 8.0;

        let bubble_x = (mid_x - bubble_width / 2.0).clamp(
            bounds.x + 4.0,
            (bounds.x + bounds.width - bubble_width - 4.0).max(bounds.x + 4.0),
        );
        let mut bubble_y = mid_y - bubble_height - 8.0;
        if bubble_y < bounds.y + 4.0 {
            bubble_y = mid_y + 8.0;
        }

        frame.fill_rectangle(
            Point::new(bubble_x, bubble_y),
            Size::new(bubble_width, bubble_height),
            palette.background.strong.color,
        );
        frame.stroke_rectangle(
            Point::new(bubble_x, bubble_y),
            Size::new(bubble_width, bubble_height),
            canvas::Stroke::default().with_color(color).with_width(1.0),
        );

        for (index, line) in lines.into_iter().flatten().enumerate() {
            frame.fill_text(canvas::Text {
                content: line.to_string(),
                position: Point::new(
                    bubble_x + bubble_width / 2.0,
                    bubble_y + TEXT_SIZE / 2.0 + TEXT_SIZE * index as f32 + 1.0,
                ),
                color: palette.background.strong.text,
                size: TEXT_SIZE.into(),
                align_x: iced::Alignment::Center.into(),
                align_y: iced::Alignment::Center.into(),
                font: style::MONO,
                ..Default::default()
            });
        }
    }

    fn drawing_hit_test_object(
        &self,
        object: &DrawingObject,
        style: DrawingStyle,
        point: Point,
    ) -> bool {
        let tolerance = DRAWING_HIT_TOLERANCE_PX;

        match object {
            DrawingObject::Points { kind, points, text } => {
                self.points_hit(*kind, points, text, style, point, tolerance)
            }
            DrawingObject::Levels {
                start,
                end,
                kind,
                target,
            } => {
                if *kind == LevelsKind::Fib {
                    return self.fib_hit(*start, *end, style, point, tolerance);
                }
                // a long / short position is a filled box: its whole area picks it (TradingView)
                let Some(rect) = self.levels_rect(*start, *end, *kind, *target) else {
                    return false;
                };
                contains_inclusive(rect.expand(tolerance), point)
            }
            DrawingObject::Trendline { start, end } => {
                let Some((_, _, visible_start, visible_end, _)) =
                    self.drawing_trendline_geometry(*start, *end, style)
                else {
                    return false;
                };

                point_segment_distance(point, visible_start, visible_end) <= tolerance
            }
            DrawingObject::Box {
                start,
                end,
                extend_right,
            } => {
                let Some((origin, size, bounds, visible_bounds)) =
                    self.drawing_box_geometry(*start, *end, *extend_right)
                else {
                    return false;
                };

                let left = origin.x;
                let right = origin.x + size.width;
                let top = origin.y;
                let bottom = origin.y + size.height;

                let within_expanded = contains_inclusive(visible_bounds.expand(tolerance), point);

                if !within_expanded {
                    return false;
                }

                let top_left = Point::new(left, top);
                let top_right = Point::new(right, top);
                let bottom_right = Point::new(right, bottom);
                let bottom_left = Point::new(left, bottom);

                let near_edge = [
                    (top_left, top_right),
                    (top_right, bottom_right),
                    (bottom_right, bottom_left),
                    (bottom_left, top_left),
                ]
                .into_iter()
                .filter_map(|(edge_start, edge_end)| {
                    clip_segment_to_bounds(edge_start, edge_end, bounds)
                })
                .any(|(edge_start, edge_end)| {
                    point_segment_distance(point, edge_start, edge_end) <= tolerance
                });

                let inside_visible_fill =
                    style.fill_color.is_some() && contains_inclusive(visible_bounds, point);

                near_edge || inside_visible_fill
            }
            DrawingObject::HorizontalLine {
                panel_id,
                y_unit,
                x,
                ray,
            } => {
                let Some((bounds, y, start_x)) =
                    self.drawing_horizontal_line_geometry(*panel_id, *y_unit, *x, *ray)
                else {
                    return false;
                };

                point.x >= (start_x - tolerance)
                    && point.x <= (bounds.x + bounds.width + tolerance)
                    && (point.y - y).abs() <= tolerance
            }
            DrawingObject::VerticalLine { x } => {
                let Some((plot, x)) = self.drawing_vertical_line_geometry(*x) else {
                    return false;
                };

                (point.x - x).abs() <= tolerance
                    && point.y >= (plot.y - tolerance)
                    && point.y <= (plot.y + plot.height + tolerance)
            }
        }
    }

    fn hit_test_drawings(&self, point: Point) -> Option<DrawingId> {
        self.snapshot
            .entities
            .iter()
            .rev()
            .filter(|drawing| self.shows(drawing))
            .find(|drawing| self.drawing_hit_test_object(&drawing.object, drawing.style, point))
            .map(|drawing| drawing.id)
    }

    pub(super) fn clipped_marquee_rect(
        &self,
        panel_index: usize,
        start: Point,
        current: Point,
    ) -> Option<Rectangle> {
        let rect = Rectangle {
            x: start.x.min(current.x),
            y: start.y.min(current.y),
            width: (current.x - start.x).abs(),
            height: (current.y - start.y).abs(),
        };
        let panel_bounds = self.panel_plot_bounds_in_overlay(panel_index)?;
        intersect_bounds(rect, panel_bounds)
    }

    pub(super) fn marquee_selected_drawings(
        &self,
        panel_index: usize,
        start: Point,
        current: Point,
    ) -> Vec<DrawingId> {
        let Some(rect) = self.clipped_marquee_rect(panel_index, start, current) else {
            return Vec::new();
        };

        self.snapshot
            .entities
            .iter()
            .filter(|drawing| self.shows(drawing))
            .filter(|drawing| {
                self.drawing_handle_points(&drawing.object)
                    .iter()
                    .any(|(_, corner)| contains_inclusive(rect, *corner))
            })
            .map(|drawing| drawing.id)
            .collect()
    }

    fn format_y_label(&self, panel_id: PanelId, y_unit: YUnit) -> Option<String> {
        let scene = self.context.scene;
        let panel_index = self.context.coordinates.panel_index_for_id(panel_id)?;
        let panel = scene.layout.panel(panel_index)?;
        let value_scale = self.context.coordinates.panel_value_scale(panel_index);

        match panel.kind {
            KlinePanelKind::PrimaryChart => {
                Some(scene.format_primary_cursor_label(value_scale.unit_to_value_f32(y_unit)))
            }
            KlinePanelKind::Indicator => Some(self.context.coordinates.format_panel_axis_value(
                panel_index,
                value_scale.unit_to_value(y_unit),
                0.01,
            )),
        }
    }

    pub(super) fn draw_x_axis_badge(
        &self,
        frame: &mut PreparedChrome,
        palette: &Extended,
        x: f32,
        text: &str,
        filter: &mut AxisBadgeFilter,
    ) {
        let scene = self.context.scene;
        let text_size = TEXT_SIZE * self.readability.time.scale();
        let x_label_w = (text.chars().count() as f32 * text_size * 0.67 + 12.0)
            .clamp(100.0, 330.0)
            .min(scene.layout.regions.plot.width);
        let x_label_h = text_size + 6.0;
        let x_label_x = (x - x_label_w / 2.0).clamp(
            scene.layout.regions.plot.x,
            scene.layout.regions.plot.x + scene.layout.regions.plot.width - x_label_w,
        );
        let x_label_y = scene.layout.regions.x_axis.y + 2.0;
        let label_bounds = Rectangle {
            x: x_label_x,
            y: x_label_y,
            width: x_label_w,
            height: x_label_h,
        };

        if !filter.reserve(label_bounds) {
            return;
        }

        frame.fill_rectangle(
            Point::new(x_label_x, x_label_y),
            Size::new(x_label_w, x_label_h),
            palette.background.strong.color,
        );

        frame.fill_text(canvas::Text {
            content: text.to_string(),
            position: Point::new(x_label_x + x_label_w / 2.0, x_label_y + x_label_h / 2.0),
            color: super::readable_foreground(
                self.readability.time,
                palette.background.strong.text,
                palette.background.strong.color,
            ),
            size: text_size.into(),
            align_x: iced::Alignment::Center.into(),
            align_y: iced::Alignment::Center.into(),
            font: style::MONO,
            ..Default::default()
        });
    }

    pub(super) fn draw_y_axis_badge(
        &self,
        frame: &mut PreparedChrome,
        palette: &Extended,
        y: f32,
        text: &str,
        clamp_bounds: Rectangle,
        filter: &mut AxisBadgeFilter,
    ) {
        self.draw_y_axis_badge_with_colors(
            frame,
            y,
            text,
            clamp_bounds,
            palette.background.strong.color,
            palette.background.strong.text,
            filter,
        );
    }

    fn draw_y_axis_badge_with_colors(
        &self,
        frame: &mut PreparedChrome,
        y: f32,
        text: &str,
        clamp_bounds: Rectangle,
        background_color: iced::Color,
        text_color: iced::Color,
        filter: &mut AxisBadgeFilter,
    ) {
        let scene = self.context.scene;
        let scale = self.readability.price.scale();
        let text_size = TEXT_SIZE * scale;
        let y_label_h = text_size + 6.0;
        let y_min = clamp_bounds.y;
        let y_max = (clamp_bounds.y + clamp_bounds.height - y_label_h).max(y_min);
        let y_label_y = (y - (y_label_h / 2.0)).clamp(y_min, y_max);
        let label_bounds = scene.layout.y_axis_badge_bounds(
            y_label_y,
            y_label_h,
            text.chars().count() as f32 * CHAR_W * scale,
        );

        if !filter.reserve(label_bounds) {
            return;
        }

        frame.fill_rectangle(
            label_bounds.position(),
            label_bounds.size(),
            background_color,
        );

        frame.fill_text(canvas::Text {
            content: text.to_string(),
            position: Point::new(
                label_bounds.x + Y_AXIS_LABEL_LEFT_INSET,
                y_label_y + y_label_h / 2.0,
            ),
            color: super::readable_foreground(self.readability.price, text_color, background_color),
            size: text_size.into(),
            align_x: iced::Alignment::Start.into(),
            align_y: iced::Alignment::Center.into(),
            font: style::MONO,
            ..Default::default()
        });
    }

    pub(super) fn draw_y_axis_badge_with_timer(
        &self,
        frame: &mut PreparedChrome,
        y: f32,
        value_text: &str,
        timer_text: Option<&str>,
        clamp_bounds: Rectangle,
        background_color: iced::Color,
        value_text_color: iced::Color,
        timer_text_color: iced::Color,
        filter: &mut AxisBadgeFilter,
    ) -> Option<canvas::Text> {
        let scene = self.context.scene;
        let scale = self.readability.price.scale();
        let text_size = TEXT_SIZE * scale;
        let y_label_h = if timer_text.is_some() {
            text_size * 2.0 + 4.0
        } else {
            text_size + 6.0
        };
        let y_min = clamp_bounds.y;
        let y_max = (clamp_bounds.y + clamp_bounds.height - y_label_h).max(y_min);
        let y_label_y = (y - (y_label_h / 2.0)).clamp(y_min, y_max);
        let value_width = value_text.chars().count() as f32 * CHAR_W * scale;
        let timer_width = timer_text.map_or(0.0, |text| {
            text.chars().count() as f32 * CHAR_W * scale * (text_size - 1.0) / text_size
        });
        let label_bounds =
            scene
                .layout
                .y_axis_badge_bounds(y_label_y, y_label_h, value_width.max(timer_width));

        // The current price and timer remain visible outside the overlap.
        filter.occupy(label_bounds);

        frame.fill_rectangle(
            label_bounds.position(),
            label_bounds.size(),
            background_color,
        );

        let value_y = if timer_text.is_some() {
            y_label_y + 2.0
        } else {
            y_label_y + y_label_h / 2.0
        };
        let text_x = label_bounds.x + Y_AXIS_LABEL_LEFT_INSET;
        frame.fill_text(canvas::Text {
            content: value_text.to_string(),
            position: Point::new(text_x, value_y),
            color: super::readable_foreground(
                self.readability.price,
                value_text_color,
                background_color,
            ),
            size: text_size.into(),
            align_x: iced::Alignment::Start.into(),
            align_y: if timer_text.is_some() {
                iced::Alignment::Start.into()
            } else {
                iced::Alignment::Center.into()
            },
            font: style::MONO,
            ..Default::default()
        });

        timer_text.map(|timer_text| canvas::Text {
            content: timer_text.to_string(),
            position: Point::new(text_x, y_label_y + text_size + 3.0),
            color: super::readable_foreground(
                self.readability.price,
                timer_text_color,
                background_color,
            ),
            size: (text_size - 1.0).into(),
            align_x: iced::Alignment::Start.into(),
            align_y: iced::Alignment::Start.into(),
            font: style::MONO,
            ..Default::default()
        })
    }

    /// A price alert line: dashed in the alert colour (grey when switched off), with a
    /// "🔔 Alert 3546.95" tag at its left end.
    fn draw_alert_line(
        &self,
        frame: &mut PaintInputs,
        drawing: &DrawingEntity,
        selected: bool,
        pixels: PixelGeometry,
    ) {
        let DrawingObject::HorizontalLine {
            panel_id,
            y_unit,
            x,
            ray,
        } = drawing.object
        else {
            return;
        };
        let Some((bounds, y, start_x)) =
            self.drawing_horizontal_line_geometry(panel_id, y_unit, x, ray)
        else {
            return;
        };
        let color = alert_line_color(drawing.alert);
        let (width, width_phys) = pixels.quantized_stroke_width(if selected { 2.0 } else { 1.4 });
        let y = pixels.snap_stroke_center_y(y, width_phys);
        let stroke = canvas::Stroke {
            line_dash: canvas::LineDash {
                segments: &[6.0, 4.0],
                offset: 0,
            },
            ..Default::default()
        }
        .with_color(color)
        .with_width(width);
        let price = self.format_y_label(panel_id, y_unit).unwrap_or_default();
        let content = if drawing.alert {
            format!("🔔 Alert {price}")
        } else {
            format!("🔕 Alert {price} (off)")
        };
        let tag_h = 18.0;
        let tag_w = content.chars().count() as f32 * 6.6 + 14.0;
        let tag_x = start_x.max(bounds.x) + 8.0;
        frame.with_clip(bounds, |frame| {
            frame.stroke(
                &canvas::Path::line(
                    Point::new(start_x, y),
                    Point::new(bounds.x + bounds.width, y),
                ),
                stroke,
            );
            // a dark box (the light theme turns it light) with an alert-coloured border
            let tag = canvas::Path::rounded_rectangle(
                Point::new(tag_x, y - tag_h / 2.0),
                Size::new(tag_w, tag_h),
                3.0.into(),
            );
            frame.fill(&tag, iced::Color::from_rgba8(20, 22, 30, 0.92));
            frame.stroke(
                &tag,
                canvas::Stroke::default().with_color(color).with_width(1.0),
            );
            frame.fill_text(canvas::Text {
                content,
                position: Point::new(tag_x + 7.0, y),
                color,
                size: 11.5.into(),
                align_x: iced::Alignment::Start.into(),
                align_y: iced::Alignment::Center.into(),
                ..Default::default()
            });
        });
    }

    /// Every horizontal line's price on the price axis, in the line's colour (TradingView's
    /// "price label"), not only the selected one's.
    pub(super) fn fill_horizontal_line_badges(
        &self,
        frame: &mut PreparedChrome,
        palette: &Extended,
        filter: &mut AxisBadgeFilter,
    ) {
        let accents = LAST_ACCENTS.with(std::cell::Cell::get);
        for drawing in self
            .snapshot
            .entities
            .iter()
            .filter(|d| !d.alert_line && self.shows(d))
        {
            let DrawingObject::HorizontalLine {
                panel_id, y_unit, ..
            } = drawing.object
            else {
                continue;
            };
            if self.snapshot.selected_drawings.contains(&drawing.id) {
                continue; // the selected one has its active label already
            }
            let (Some(y), Some(text), Some(panel_index)) = (
                self.y_overlay_for_value(panel_id, y_unit),
                self.format_y_label(panel_id, y_unit),
                self.context.coordinates.panel_index_for_id(panel_id),
            ) else {
                continue;
            };
            let Some(bounds) = self.panel_plot_bounds_in_overlay(panel_index) else {
                continue;
            };
            let color = match accents {
                Some(a) => iced_color(drawing.style.stroke_color, palette, &a),
                None => palette.primary.base.color,
            };
            let color = iced::Color { a: 1.0, ..color };
            let text_color = if color.r * 0.299 + color.g * 0.587 + color.b * 0.114 > 0.6 {
                iced::Color::from_rgb8(14, 16, 22)
            } else {
                iced::Color::WHITE
            };
            self.draw_y_axis_badge_with_colors(frame, y, &text, bounds, color, text_color, filter);
        }
    }

    /// The alert lines' prices on the price axis, in the alert colour.
    pub(super) fn fill_alert_line_badges(
        &self,
        frame: &mut PreparedChrome,
        filter: &mut AxisBadgeFilter,
    ) {
        for drawing in self
            .snapshot
            .entities
            .iter()
            .filter(|d| d.alert_line && self.shows(d))
        {
            let DrawingObject::HorizontalLine {
                panel_id, y_unit, ..
            } = drawing.object
            else {
                continue;
            };
            let (Some(y), Some(text), Some(panel_index)) = (
                self.y_overlay_for_value(panel_id, y_unit),
                self.format_y_label(panel_id, y_unit),
                self.context.coordinates.panel_index_for_id(panel_id),
            ) else {
                continue;
            };
            let Some(bounds) = self.panel_plot_bounds_in_overlay(panel_index) else {
                continue;
            };
            self.draw_y_axis_badge_with_colors(
                frame,
                y,
                &text,
                bounds,
                alert_line_color(drawing.alert),
                iced::Color::from_rgb8(14, 16, 22),
                filter,
            );
        }
    }

    pub(super) fn fill_active_drawing_axis_labels(
        &self,
        frame: &mut PreparedChrome,
        palette: &Extended,
        filter: &mut AxisBadgeFilter,
        pixels: PixelGeometry,
    ) {
        let scene = self.context.scene;
        let Some(object) = self.snapshot.active_axis_labeled_object() else {
            return;
        };

        for anchor in object.axis_label_anchors() {
            match anchor {
                AxisLabelAnchor::X { x } => {
                    let Some(screen_x) = self.x_overlay_for_anchor(x) else {
                        continue;
                    };
                    let Some(x_unit) = self.x_unit_for_anchor(x) else {
                        continue;
                    };
                    let x_text = match (self.context.coordinates.basis, x) {
                        (data::chart::Basis::Tick(interval), DrawingX::Tick(_)) => {
                            format!("{}b", x.tick_bar_position(interval.0 as u64).unwrap())
                        }
                        _ => {
                            self.context
                                .coordinates
                                .format_x_label(scene.x.axis, x_unit as i64, 1)
                        }
                    };
                    self.draw_x_axis_badge(
                        frame,
                        palette,
                        pixels.snap_x_to_cell(screen_x),
                        &x_text,
                        filter,
                    );
                }
                AxisLabelAnchor::Y { panel_id, y_unit } => {
                    let Some(y) = self.y_overlay_for_value(panel_id, y_unit) else {
                        continue;
                    };
                    let Some(y_text) = self.format_y_label(panel_id, y_unit) else {
                        continue;
                    };
                    let Some(panel_index) = self.context.coordinates.panel_index_for_id(panel_id)
                    else {
                        continue;
                    };
                    let Some(panel_bounds) = self.panel_plot_bounds_in_overlay(panel_index) else {
                        continue;
                    };

                    self.draw_y_axis_badge(frame, palette, y, &y_text, panel_bounds, filter);
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DrawingHit {
    Handle {
        id: DrawingId,
        kind: DrawingHandleKind,
    },
    Body {
        id: DrawingId,
        selected: bool,
    },
}

impl DrawingHit {
    pub(super) fn priority(self) -> i16 {
        match self {
            Self::Handle { .. } => 2,
            Self::Body { .. } => 1,
        }
    }

    pub(super) fn cursor_appearance(self) -> iced::advanced::mouse::Interaction {
        match self {
            Self::Handle { .. } | Self::Body { selected: true, .. } => {
                iced::advanced::mouse::Interaction::Grab
            }
            Self::Body { .. } => iced::advanced::mouse::Interaction::Pointer,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct DrawingDrag {
    id: DrawingId,
    target: DrawingDragTarget,
    panel_id: PanelId,
    /// Shift while moving a handle: the point it is held against, and whether it keeps a square.
    shift_pivot: Option<(DrawingAnchor, ShiftLock)>,
    /// Where the drawing was grabbed (Shift while moving it: horizontal or vertical only).
    grab: DrawingAnchor,
}

/// How Shift holds the cursor against a fixed point.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum ShiftLock {
    /// Lines: 0°, 45° or 90° on screen.
    Angle,
    /// A line's end handle: stays on the line through the fixed point and this anchor (the
    /// handle's place before the drag), so the line gets longer or shorter at the same slope.
    Along(DrawingAnchor),
    /// The channel width handle moves in price at its original time.
    Vertical,
    /// Boxes: a square.
    Square,
    /// Moving a drawing: along the time or the price axis only.
    Axis,
}

fn shift_line_pivot(pivot: DrawingAnchor, grabbed: DrawingAnchor) -> (DrawingAnchor, ShiftLock) {
    let lock = if grabbed == pivot {
        ShiftLock::Angle
    } else {
        ShiftLock::Along(grabbed)
    };
    (pivot, lock)
}

fn channel_shift_pivot(points: &[DrawingAnchor], handle: u8) -> Option<(DrawingAnchor, ShiftLock)> {
    let [start, end, width, ..] = points else {
        return None;
    };
    match handle {
        0 => Some(shift_line_pivot(*end, *start)),
        1 => Some(shift_line_pivot(*start, *end)),
        2 => Some((*width, ShiftLock::Vertical)),
        _ => None,
    }
}

fn constrained_handle_drag_x(
    anchor: DrawingX,
    grab: DrawingX,
    pivot: DrawingAnchor,
    lock: ShiftLock,
) -> DrawingX {
    let grabbed = match lock {
        ShiftLock::Along(end) => end.x,
        ShiftLock::Vertical => pivot.x,
        _ => return anchor,
    };
    // Tick handle edits apply the cursor delta to the original handle's trade index.
    // Invert that transform so a grab beside the handle does not undo the constraint.
    match (anchor, grab, grabbed) {
        (DrawingX::Tick(target), DrawingX::Tick(cursor), DrawingX::Tick(handle)) => {
            DrawingX::Tick(cursor + (target - handle))
        }
        _ => anchor,
    }
}

/// `point` held against `origin` (screen space); the second value says which of the anchor's
/// coordinates must equal the origin's exactly: (same price, same time).
fn shift_constrain(origin: Point, point: Point, lock: ShiftLock) -> (Point, (bool, bool)) {
    let (dx, dy) = (point.x - origin.x, point.y - origin.y);
    match lock {
        ShiftLock::Along(_) => (point, (false, false)),
        ShiftLock::Vertical => (Point::new(origin.x, point.y), (false, true)),
        ShiftLock::Square => {
            let side = dx.abs().max(dy.abs());
            (
                Point::new(origin.x + side.copysign(dx), origin.y + side.copysign(dy)),
                (false, false),
            )
        }
        ShiftLock::Axis => {
            if dx.abs() >= dy.abs() {
                (Point::new(point.x, origin.y), (true, false))
            } else {
                (Point::new(origin.x, point.y), (false, true))
            }
        }
        ShiftLock::Angle => {
            let angle = dy.abs().atan2(dx.abs()).to_degrees();
            if angle < 22.5 {
                (Point::new(point.x, origin.y), (true, false))
            } else if angle > 67.5 {
                (Point::new(origin.x, point.y), (false, true))
            } else {
                let d = (dx.abs() + dy.abs()) / 2.0;
                (
                    Point::new(origin.x + d.copysign(dx), origin.y + d.copysign(dy)),
                    (false, false),
                )
            }
        }
    }
}

/// `point` moved onto the (endless) line through `a` and `b`; `None` when `a` and `b` coincide.
fn project_on_line(a: Point, b: Point, point: Point) -> Option<Point> {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let len2 = dx * dx + dy * dy;
    if len2 < 1e-6 {
        return None;
    }
    let t = ((point.x - a.x) * dx + (point.y - a.y) * dy) / len2;
    Some(Point::new(a.x + t * dx, a.y + t * dy))
}

fn line_y_at_x(a: Point, b: Point, x: f32) -> Option<f32> {
    let dx = b.x - a.x;
    (dx.abs() >= 1e-6).then(|| a.y + (x - a.x) * (b.y - a.y) / dx)
}

#[test]
fn project_on_line_keeps_the_slope() {
    let a = Point::new(0.0, 0.0);
    let b = Point::new(100.0, 50.0);
    // further out along the line, past b
    assert_eq!(
        project_on_line(a, b, Point::new(200.0, 120.0)),
        Some(Point::new(208.0, 104.0))
    );
    assert_eq!(project_on_line(a, a, b), None);
    assert_eq!(line_y_at_x(a, b, 210.0), Some(105.0));
    assert_eq!(
        line_y_at_x(a, Point::new(100.0, -50.0), 210.0),
        Some(-105.0)
    );
}

#[test]
fn channel_shift_drag_keeps_base_slope_and_locks_width_to_price_axis() {
    let point = |x, y| DrawingAnchor {
        panel_id: PanelId::Main,
        x: DrawingX::Tick(x),
        y_unit: YUnit(y),
    };
    let (start, end, width) = (point(10.0, 30), point(20.0, 10), point(15.0, 25));
    let channel = [start, end, width];
    assert_eq!(
        channel_shift_pivot(&channel, 0),
        Some((end, ShiftLock::Along(start)))
    );
    assert_eq!(
        channel_shift_pivot(&channel, 1),
        Some((start, ShiftLock::Along(end)))
    );
    assert_eq!(
        channel_shift_pivot(&channel, 2),
        Some((width, ShiftLock::Vertical))
    );
    assert_eq!(channel_shift_pivot(&channel, 3), None);
    assert_eq!(channel_shift_pivot(&channel[..2], 0), None);
    assert_eq!(
        shift_constrain(
            Point::new(30.0, 10.0),
            Point::new(90.0, 12.0),
            ShiftLock::Vertical
        ),
        (Point::new(30.0, 12.0), (false, true)),
    );

    let object = DrawingObject::Points {
        kind: PointsKind::ParallelChannel,
        points: channel.to_vec(),
        text: String::new(),
    };
    let grab = point(19.0, 10);
    let mut target = point(30.0, -10);
    target.x = constrained_handle_drag_x(target.x, grab.x, start, ShiftLock::Along(end));
    let edited = object
        .handle_dragged(DrawingHandleKind::Point(1), grab, target)
        .unwrap();
    let DrawingObject::Points { points, .. } = edited else {
        panic!("expected channel points");
    };
    assert_eq!(points, [start, point(30.0, -10), width]);

    let grab = point(16.0, 25);
    let mut target = point(15.0, 35);
    target.x = constrained_handle_drag_x(target.x, grab.x, width, ShiftLock::Vertical);
    let edited = object
        .handle_dragged(DrawingHandleKind::Point(2), grab, target)
        .unwrap();
    let DrawingObject::Points { points, .. } = edited else {
        panic!("expected channel points");
    };
    assert_eq!(points, [start, end, point(15.0, 35)]);
}

#[test]
fn shift_constrain_snaps_angles_squares_and_axes() {
    let o = Point::new(100.0, 100.0);
    // nearly flat -> horizontal, same price
    assert_eq!(
        shift_constrain(o, Point::new(200.0, 110.0), ShiftLock::Angle),
        (Point::new(200.0, 100.0), (true, false))
    );
    // steep -> vertical, same time
    assert_eq!(
        shift_constrain(o, Point::new(105.0, 20.0), ShiftLock::Angle),
        (Point::new(100.0, 20.0), (false, true))
    );
    // in between -> 45° (screen y grows downwards)
    assert_eq!(
        shift_constrain(o, Point::new(150.0, 40.0), ShiftLock::Angle).0,
        Point::new(155.0, 45.0)
    );
    assert_eq!(
        shift_constrain(o, Point::new(60.0, 130.0), ShiftLock::Square).0,
        Point::new(60.0, 140.0)
    );
    assert_eq!(
        shift_constrain(o, Point::new(130.0, 90.0), ShiftLock::Axis),
        (Point::new(130.0, 100.0), (true, false))
    );
}

#[derive(Debug, Clone, Copy)]
pub(super) enum DrawingPointerInput {
    Moved,
    DragReleased,
    Cancelled,
    SelectionCleared,
}

#[derive(Default)]
pub(super) struct WidgetDrawingState {
    drag: Option<DrawingDrag>,
}

impl DrawingView<'_> {
    pub(super) fn pointer(
        &self,
        input: DrawingPointerInput,
        state: &mut WidgetDrawingState,
    ) -> LayerEffects<KlineWidgetDrawingEvent> {
        match input {
            DrawingPointerInput::Moved => state
                .drag
                .map_or_else(LayerEffects::default, |drag| self.update_drag(drag)),
            DrawingPointerInput::DragReleased => state
                .drag
                .take()
                .map_or_else(LayerEffects::default, DrawingDrag::release),
            DrawingPointerInput::Cancelled => {
                state.drag = None;
                LayerEffects::default()
            }
            DrawingPointerInput::SelectionCleared => self.deselect(),
        }
    }

    pub(super) fn hit(&self, point: Point) -> Option<DrawingHit> {
        if !matches!(
            self.context.scene.layout.hit_test(point),
            super::layout::LayoutHitZone::PanelPlot(_)
        ) {
            return None;
        }
        self.hit_test_selected_drawing_handle(point)
            .map(|(id, kind)| DrawingHit::Handle { id, kind })
            .or_else(|| {
                self.hit_test_drawings(point).map(|id| DrawingHit::Body {
                    id,
                    selected: self.snapshot.selected_drawings.contains(&id),
                })
            })
    }

    pub(super) fn begin(
        &self,
        hit: DrawingHit,
        state: &mut WidgetDrawingState,
    ) -> LayerEffects<KlineWidgetDrawingEvent> {
        let command = self
            .context
            .modifiers
            .intersects(iced::keyboard::Modifiers::COMMAND);
        let anchor = self.drawing_anchor_from_scene_cursor();
        if let DrawingHit::Handle { id, kind } = hit
            && !command
            && let Some(anchor) = anchor
        {
            let target = DrawingDragTarget::Handle(kind);
            let mut effects = LayerEffects::captured(RenderRequest::All);
            effects.publish(KlineWidgetDrawingEvent::DragStarted {
                id,
                target,
                operation: DrawingDragOperation::Move,
                anchor,
            });
            state.drag = Some(DrawingDrag {
                id,
                target,
                panel_id: anchor.panel_id,
                shift_pivot: self.shift_pivot(id, kind),
                grab: anchor,
            });
            effects.gesture = Some(LayerGesture::Drag {
                selection: SelectionDisposition::Preserve,
                active_outside_bounds: true,
                cursor: iced::advanced::mouse::Interaction::Grabbing,
            });
            return effects;
        }
        let id = match hit {
            DrawingHit::Body { id, .. } => Some(id),
            DrawingHit::Handle { .. } => self
                .context
                .position
                .and_then(|point| self.hit_test_drawings(point)),
        };
        let Some(id) = id else {
            return LayerEffects::default();
        };
        let mut effects = LayerEffects::captured(RenderRequest::All);
        // Ctrl / Cmd keeps the selection: a click adds or removes this drawing, a drag copies
        if !command && !self.snapshot.selected_drawings.contains(&id) {
            effects.publish(KlineWidgetDrawingEvent::Selected(Some(id)));
        }
        if let Some(anchor) = anchor {
            let target = DrawingDragTarget::Translate;
            let operation = if command {
                DrawingDragOperation::Copy
            } else {
                DrawingDragOperation::Move
            };
            effects.publish(KlineWidgetDrawingEvent::DragStarted {
                id,
                target,
                operation,
                anchor,
            });
            state.drag = Some(DrawingDrag {
                id,
                target,
                panel_id: anchor.panel_id,
                shift_pivot: None,
                grab: anchor,
            });
            effects.gesture = Some(LayerGesture::Drag {
                selection: SelectionDisposition::Preserve,
                active_outside_bounds: true,
                cursor: iced::advanced::mouse::Interaction::Grabbing,
            });
        } else {
            effects.gesture = Some(LayerGesture::Click {
                selection: SelectionDisposition::Preserve,
                captures_outside_release: false,
            });
        }
        effects
    }

    fn update_drag(&self, drag: DrawingDrag) -> LayerEffects<KlineWidgetDrawingEvent> {
        let Some(point) = self.context.position else {
            return LayerEffects::default();
        };
        let shift = self.context.modifiers.shift();
        let constrained = match drag.target {
            _ if !shift => None,
            DrawingDragTarget::Translate => {
                self.shift_constrained_anchor(drag.grab, point, ShiftLock::Axis)
            }
            DrawingDragTarget::Handle(_) => drag.shift_pivot.and_then(|(pivot, lock)| {
                let mut anchor = self.shift_constrained_anchor(pivot, point, lock)?;
                anchor.x = constrained_handle_drag_x(anchor.x, drag.grab.x, pivot, lock);
                Some(anchor)
            }),
        };
        let Some(anchor) =
            constrained.or_else(|| self.drawing_anchor_from_scene_point(drag.panel_id, point))
        else {
            return LayerEffects::default();
        };
        let mut effects = LayerEffects::captured(RenderRequest::All);
        effects.publish(KlineWidgetDrawingEvent::DragMoved {
            id: drag.id,
            target: drag.target,
            anchor,
        });
        effects
    }
}

impl DrawingView<'_> {
    fn deselect(&self) -> LayerEffects<KlineWidgetDrawingEvent> {
        if self.snapshot.selected_drawings.is_empty() {
            return LayerEffects::default();
        }
        LayerEffects {
            events: vec![KlineWidgetDrawingEvent::Selected(None)],
            render_request: RenderRequest::All,
            ..LayerEffects::default()
        }
    }
}

impl DrawingDrag {
    fn release(self) -> LayerEffects<KlineWidgetDrawingEvent> {
        let mut effects = LayerEffects::captured(RenderRequest::All);
        effects.publish(KlineWidgetDrawingEvent::DragFinished { id: self.id });
        effects
    }
}

fn visible_fib_segment(
    start: Point,
    end: Point,
    bounds: Rectangle,
    dash: &[f32],
) -> Option<(Point, Point)> {
    let padded = Rectangle::new(
        Point::new(bounds.x - 2.0, bounds.y - 2.0),
        Size::new(bounds.width + 4.0, bounds.height + 4.0),
    );
    let (mut first, last) = clip_segment_to_bounds(start, end, padded)?;
    // Iced expands dashes before applying its canvas clip. Limit the submitted path
    // to the viewport and preserve its phase relative to the original anchor.
    let period: f32 = dash.iter().sum();
    let dx = first.x - start.x;
    let dy = first.y - start.y;
    let skipped = dx.hypot(dy);
    if period > 0.0 && skipped > 0.0 {
        let phase = skipped % period / skipped;
        first.x -= dx * phase;
        first.y -= dy * phase;
    }
    Some((first, last))
}

#[cfg(test)]
#[test]
fn long_fib_only_tessellates_visible_dashes() {
    let bounds = Rectangle::new(Point::ORIGIN, Size::new(1000.0, 400.0));
    let start = Point::new(-450_001.0, 200.0);
    let end = Point::new(80_000.0, 200.0);
    let (first, last) = visible_fib_segment(start, end, bounds, &[4.0, 4.0]).unwrap();
    assert!((-10.0..=-2.0).contains(&first.x));
    assert!((last.x - 1002.0).abs() < 0.1);
    assert!(((first.x - start.x) % 8.0).abs() < 0.1);
    assert!(visible_fib_segment(start, Point::new(-100.0, 200.0), bounds, &[4.0, 4.0]).is_none());
}

fn clip_segment_to_bounds(start: Point, end: Point, bounds: Rectangle) -> Option<(Point, Point)> {
    let left = bounds.x;
    let right = bounds.x + bounds.width;
    let top = bounds.y;
    let bottom = bounds.y + bounds.height;

    let dx = end.x - start.x;
    let dy = end.y - start.y;

    let mut t0 = 0.0_f32;
    let mut t1 = 1.0_f32;

    let mut clip = |p: f32, q: f32| -> bool {
        if p.abs() <= f32::EPSILON {
            return q >= 0.0;
        }

        let r = q / p;

        if p < 0.0 {
            if r > t1 {
                return false;
            }
            if r > t0 {
                t0 = r;
            }
        } else {
            if r < t0 {
                return false;
            }
            if r < t1 {
                t1 = r;
            }
        }

        true
    };

    if !clip(-dx, start.x - left)
        || !clip(dx, right - start.x)
        || !clip(-dy, start.y - top)
        || !clip(dy, bottom - start.y)
    {
        return None;
    }

    if t0 > t1 {
        return None;
    }

    Some((
        Point::new(start.x + t0 * dx, start.y + t0 * dy),
        Point::new(start.x + t1 * dx, start.y + t1 * dy),
    ))
}

fn point_segment_distance(point: Point, a: Point, b: Point) -> f32 {
    let vx = b.x - a.x;
    let vy = b.y - a.y;
    let wx = point.x - a.x;
    let wy = point.y - a.y;

    let len_sq = vx * vx + vy * vy;
    if len_sq <= f32::EPSILON {
        return ((point.x - a.x).powi(2) + (point.y - a.y).powi(2)).sqrt();
    }

    let t = ((wx * vx + wy * vy) / len_sq).clamp(0.0, 1.0);
    let proj_x = a.x + t * vx;
    let proj_y = a.y + t * vy;

    ((point.x - proj_x).powi(2) + (point.y - proj_y).powi(2)).sqrt()
}

pub(super) fn fill_marquee_rectangle(
    frame: &mut PaintInputs,
    bounds: Rectangle,
    palette: &Extended,
) {
    frame.fill_rectangle(
        Point::new(bounds.x, bounds.y),
        Size::new(bounds.width, bounds.height),
        palette.primary.base.color.scale_alpha(0.08),
    );
    frame.stroke_rectangle(
        Point::new(bounds.x, bounds.y),
        Size::new(bounds.width, bounds.height),
        canvas::Stroke::default()
            .with_color(palette.primary.base.color.scale_alpha(0.6))
            .with_width(1.0),
    );
}
