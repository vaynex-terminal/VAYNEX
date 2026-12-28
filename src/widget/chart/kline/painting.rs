pub(super) mod marks;
pub(super) mod pine;
pub(super) mod plot;
use super::layout::PanelLayoutTree;
use super::{KlineSeries, MIN_FULL_CACHE_REFRESH_INTERVAL};
use crate::window::PixelRatio;
use data::chart::kline::SeriesColor;
use data::config::theme::ACCENT_COUNT;
use enum_map::{Enum, EnumMap};
use iced::theme::palette::Extended;
use iced::widget::canvas;
use iced::{Point, Rectangle, Size};
use std::time::{Duration, Instant};

/// Separately cached canvas content, not a one-to-one mapping to GPU render passes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Enum)]
pub(super) enum CanvasLayer {
    /// Indicator fills, tables, bars, annotations, and studies painted before series lines.
    PlotUnderlay,
    /// Study content below series lines, such as TPO profiles and letters.
    StudyUnderlay,
    /// Base/comparison and indicator lines, panel titles, and the last-price line.
    SeriesPlots,
    LivePriceLine,
    /// Committed drawing objects; previews, handles, and measurement bubbles use Overlay.
    SavedDrawings,
    /// Candles or footprints, followed by studies painted above the series.
    PriceBars,
    /// The drawings that are read (text, callouts, price labels), over the candles.
    Notes,
    YAxisLabels,
    XAxisLabels,
    /// Live market overlays which do not depend on the pointer position.
    MarketOverlay,
    /// Crosshair, drawing/study interactions, series-end labels, and unavailable notices.
    Overlay,
    /// The drawings' lines and texts once more where an indicator's label lies over them: the
    /// user's drawings are always in front of the indicators.
    DrawingsInFront,
    /// The plot-clipped rectangle used to select saved drawings.
    SelectionMarquee,
    /// Active replay entry prices above chart text and indicator legends.
    ReplayEntries,
}

impl CanvasLayer {
    pub(super) fn is_interaction(self) -> bool {
        matches!(
            self,
            Self::Overlay
                | Self::DrawingsInFront
                | Self::SelectionMarquee
                | Self::ReplayEntries
        )
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum RenderRequest {
    #[default]
    None,
    Interaction,
    All,
}

#[derive(Debug, PartialEq)]
pub(super) struct PresentationEnvironment {
    pub(super) bounds: Rectangle,
    pub(super) layout: PanelLayoutTree,
    pixel_ratio: PixelRatio,
    theme_generation: u64,
}

#[derive(Default)]
pub(super) struct RenderScheduler {
    pending: RenderRequest,
    admitted_revision: Option<u64>,
    last_data_admission: Option<Instant>,
    /// What a full frame takes to prepare, smoothed.
    full_cost: Duration,
    environment: Option<PresentationEnvironment>,
    /// When the chart is painted once more if nothing new comes (it shows kept findings).
    settle_at: Option<Instant>,
}

/// When a chart last was heavy to prepare (see `heavy_lately`).
static HEAVY: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);
const HEAVY_COST: Duration = Duration::from_millis(8);

/// A chart on screen takes a good part of a frame to prepare: the window is painted less often
/// while nobody touches it.
pub fn heavy_lately() -> bool {
    HEAVY
        .lock()
        .is_ok_and(|at| at.is_some_and(|at| at.elapsed() < Duration::from_secs(3)))
}

/// The longest wait between two frames of new data, however heavy the chart is.
const SLOWEST_DATA_INTERVAL: Duration = Duration::from_millis(200);

impl RenderScheduler {
    /// A full frame was prepared in `cost`.
    pub(super) fn note_full_cost(&mut self, cost: Duration) {
        self.full_cost = (self.full_cost * 3 + cost) / 4;
        if self.full_cost >= HEAVY_COST
            && let Ok(mut at) = HEAVY.lock()
        {
            *at = Some(Instant::now());
        }
    }

    pub(super) fn settle_after(&mut self, at: Option<Instant>) {
        self.settle_at = at;
    }

    pub(super) fn settles_at(&self) -> Option<Instant> {
        self.settle_at
    }

    /// New data is drawn at most this often. A heavy chart (many indicators) takes longer
    /// breaks, so preparing it never fills the window's thread: the live price line, the mouse
    /// and the drawings do not wait for it.
    fn data_interval(&self) -> Duration {
        (self.full_cost * 5 / 2).clamp(MIN_FULL_CACHE_REFRESH_INTERVAL, SLOWEST_DATA_INTERVAL)
    }

    pub(super) fn request(&mut self, request: RenderRequest) {
        self.pending = self.pending.max(request);
    }

    pub(super) fn presentation(&self) -> Option<&PresentationEnvironment> {
        self.environment.as_ref()
    }

    pub(super) fn data_deadline(&self, revision: u64, now: Instant) -> Option<Instant> {
        (self.admitted_revision != Some(revision)).then(|| {
            self.last_data_admission
                .map_or(now, |last| last + self.data_interval())
        })
    }

    pub(super) fn admit(
        &mut self,
        revision: u64,
        now: Instant,
        bounds: Rectangle,
        layout: &PanelLayoutTree,
        pixel_ratio: PixelRatio,
        theme_generation: u64,
    ) -> RenderRequest {
        let data_due = self
            .data_deadline(revision, now)
            .is_some_and(|deadline| now >= deadline)
            || self.settle_at.is_some_and(|at| now >= at);
        let environment_changed = self.environment.as_ref().is_none_or(|environment| {
            environment.bounds != bounds
                || environment.layout != *layout
                || environment.pixel_ratio != pixel_ratio
                || environment.theme_generation != theme_generation
        });
        let request = std::mem::take(&mut self.pending).max(if data_due || environment_changed {
            RenderRequest::All
        } else {
            RenderRequest::None
        });
        if request == RenderRequest::All {
            if self.admitted_revision != Some(revision) {
                self.last_data_admission = Some(now);
            }
            self.admitted_revision = Some(revision);
            if environment_changed {
                self.environment = Some(PresentationEnvironment {
                    bounds,
                    layout: layout.clone(),
                    pixel_ratio,
                    theme_generation,
                });
            }
        }
        request
    }
}

#[derive(Debug, Clone)]
struct OwnedPath(canvas::Path);

impl PartialEq for OwnedPath {
    fn eq(&self, other: &Self) -> bool {
        self.0.raw().iter().eq(other.0.raw().iter())
    }
}

#[derive(Debug, Clone)]
struct OwnedFill(canvas::Fill);

impl PartialEq for OwnedFill {
    fn eq(&self, other: &Self) -> bool {
        self.0.style == other.0.style
            && std::mem::discriminant(&self.0.rule) == std::mem::discriminant(&other.0.rule)
    }
}

#[derive(Debug, Clone)]
struct OwnedStroke {
    style: canvas::Style,
    width: f32,
    line_cap: canvas::LineCap,
    line_join: canvas::LineJoin,
    segments: Vec<f32>,
    offset: usize,
}

impl PartialEq for OwnedStroke {
    fn eq(&self, other: &Self) -> bool {
        self.style == other.style
            && self.width == other.width
            && std::mem::discriminant(&self.line_cap) == std::mem::discriminant(&other.line_cap)
            && std::mem::discriminant(&self.line_join) == std::mem::discriminant(&other.line_join)
            && self.segments == other.segments
            && self.offset == other.offset
    }
}

impl OwnedStroke {
    fn borrowed(&self) -> canvas::Stroke<'_> {
        canvas::Stroke {
            style: self.style,
            width: self.width,
            line_cap: self.line_cap,
            line_join: self.line_join,
            line_dash: canvas::LineDash {
                segments: &self.segments,
                offset: self.offset,
            },
        }
    }
}

#[derive(Debug, Clone)]
struct PreparedText(canvas::Text);

impl PartialEq for PreparedText {
    fn eq(&self, other: &Self) -> bool {
        let canvas::Text {
            content,
            position,
            max_width,
            color,
            size,
            line_height,
            font,
            align_x,
            align_y,
            shaping,
        } = &self.0;
        let b = &other.0;
        *content == b.content
            && *position == b.position
            && *max_width == b.max_width
            && *color == b.color
            && *size == b.size
            && *line_height == b.line_height
            && *font == b.font
            && *align_x == b.align_x
            && *align_y == b.align_y
            && *shaping == b.shaping
    }
}

#[derive(Debug, Clone, PartialEq)]
enum PaintOperation {
    Text(PreparedText),
    Rectangle {
        position: Point,
        size: Size,
        fill: OwnedFill,
    },
    Fill {
        path: OwnedPath,
        fill: OwnedFill,
    },
    Stroke {
        path: OwnedPath,
        stroke: OwnedStroke,
    },
    Clip {
        bounds: Rectangle,
        inputs: PaintInputs,
    },
}

static LIGHT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

thread_local! {
    /// The indicator layers are being painted (drawn at the indicator opacity).
    static DIM: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The own opacity (0..=1) of the indicator or drawing being painted.
    static ALPHA: std::cell::Cell<f32> = const { std::cell::Cell::new(1.0) };
}

/// Paints what follows at `alpha` (an indicator's or drawing's own opacity, 0..=1) until it is
/// dropped; the previous opacity comes back then.
#[must_use]
pub(super) struct AlphaScope(f32);

impl AlphaScope {
    pub(super) fn new(alpha: f32) -> Self {
        Self(ALPHA.with(|a| a.replace(alpha.clamp(0.0, 1.0))))
    }

    /// `percent` (0..=100) of full strength.
    pub(super) fn percent(percent: u8) -> Self {
        Self::new(f32::from(percent.min(100)) / 100.0)
    }
}

impl Drop for AlphaScope {
    fn drop(&mut self) {
        ALPHA.with(|a| a.set(self.0));
    }
}

/// Marks what is painted next as indicator drawing (true) or not (candles, axes, crosshair).
pub(super) fn set_dim(dim: bool) {
    DIM.with(|d| d.set(dim));
}

/// The chart is drawn on a light background (the light theme).
pub(super) fn set_light(light: bool) {
    LIGHT.store(light, std::sync::atomic::Ordering::Relaxed);
}

/// Colours chosen for the dark chart, made readable on the light one: bright colours deepened
/// (gold, light green / red labels and lines), white text darkened, dark info boxes made light.
/// The theme's own colours are left as they are.
fn adapt(color: iced::Color, text: bool) -> iced::Color {
    let own = ALPHA.with(std::cell::Cell::get);
    let color = if DIM.with(std::cell::Cell::get) {
        let opacity = f32::from(super::sync::indicator_opacity()) / 100.0;
        // text keeps more of the chart-wide opacity (a faded label is hard to read); the
        // indicator's own opacity applies in full, the user asked for that one to be faint
        color.scale_alpha(if text { opacity.max(0.85) } else { opacity } * own)
    } else if own < 1.0 {
        color.scale_alpha(own)
    } else {
        color
    };
    if !LIGHT.load(std::sync::atomic::Ordering::Relaxed) {
        return color;
    }
    let (r, g, b) = (color.r, color.g, color.b);
    let lum = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let sat = if max > 0.0 { (max - min) / max } else { 0.0 };
    if text && sat < 0.15 && lum > 0.7 {
        return iced::Color {
            r: 0.13,
            g: 0.14,
            b: 0.17,
            a: color.a,
        };
    }
    if sat >= 0.25 && lum > 0.42 {
        let k = (0.42 / lum).max(0.5);
        return iced::Color {
            r: r * k,
            g: g * k,
            b: b * k,
            a: color.a,
        };
    }
    // the dark boxes of VAYNEX (exactly these colours) on a light chart
    let [r8, g8, b8, _] = color.into_rgba8();
    if !text {
        match (r8, g8, b8) {
            // a level label's backing: barely there, the candles stay visible through it
            (13, 14, 18) => {
                return iced::Color {
                    r: 0.98,
                    g: 0.98,
                    b: 0.99,
                    a: color.a * 0.5,
                };
            }
            // panels and tag backings: a light grey you see the chart through
            (14, 16, 22) => {
                return iced::Color {
                    r: 0.93,
                    g: 0.94,
                    b: 0.95,
                    a: color.a.min(0.8) * 0.8,
                };
            }
            // hover boxes are read: solid
            (20, 22, 30) => {
                return iced::Color {
                    r: 0.985,
                    g: 0.985,
                    b: 0.99,
                    a: color.a,
                };
            }
            _ => {}
        }
    }
    color
}

/// The visible runs of a dashed `path`, or `None` to keep it as it is (solid, or already
/// inside `bounds`). Each run is its own path; one that starts at the edge begins with an
/// off-screen lead-in so its dashes fall where the full path's would.
fn visible_dash_runs(
    path: &canvas::Path,
    stroke: &OwnedStroke,
    bounds: Rectangle,
) -> Option<Vec<canvas::Path>> {
    use canvas::path::lyon_path::{Event, iterator::PathIterator};

    let sum: f32 = stroke.segments.iter().sum();
    if !(sum > 0.0) {
        return None;
    }
    // iced repeats an odd dash list twice
    let period = if stroke.segments.len() % 2 == 1 {
        2.0 * sum
    } else {
        sum
    };
    let pad = stroke.width.max(1.0) + 2.0;
    let area = Rectangle::new(
        Point::new(bounds.x - pad, bounds.y - pad),
        Size::new(bounds.width + 2.0 * pad, bounds.height + 2.0 * pad),
    );
    let inside = |p: Point| {
        p.x >= area.x && p.x <= area.x + area.width && p.y >= area.y && p.y <= area.y + area.height
    };
    let tolerance = 0.1;
    let point = |p: canvas::path::lyon_path::math::Point| Point::new(p.x, p.y);
    // a path entirely in view, or too short to matter, is left alone
    let mut far = false;
    let mut length = 0.0f32;
    for event in path.raw().iter().flattened(tolerance) {
        if let Event::Line { from, to }
        | Event::End {
            last: from,
            first: to,
            close: true,
        } = event
        {
            let (a, b) = (point(from), point(to));
            length += a.distance(b);
            far |= !inside(a) || !inside(b);
        }
    }
    if !far || length < 4.0 * (bounds.width + bounds.height) {
        return None;
    }

    let mut runs: Vec<Vec<Point>> = Vec::new();
    let mut open = false;
    let mut walked = 0.0f32;
    for event in path.raw().iter().flattened(tolerance) {
        let (a, b) = match event {
            Event::Line { from, to } => (point(from), point(to)),
            Event::End {
                last,
                first,
                close: true,
            } => (point(last), point(first)),
            Event::Begin { .. } | Event::End { .. } => {
                open = false;
                continue;
            }
            _ => continue,
        };
        let len = a.distance(b);
        match clip_to(a, b, area) {
            Some((p, q)) => {
                let continues = open && p == a;
                if !continues {
                    let skipped = a.distance(p);
                    let mut start = vec![p];
                    if skipped > 0.0 && len > 0.0 {
                        // step back to where this dash cycle began, outside the view
                        let phase = (walked + skipped) % period;
                        let t = phase / len;
                        start.insert(0, Point::new(p.x - (b.x - a.x) * t, p.y - (b.y - a.y) * t));
                    }
                    runs.push(start);
                }
                if let Some(run) = runs.last_mut() {
                    run.push(q);
                }
                open = q == b;
            }
            None => open = false,
        }
        walked += len;
    }
    Some(
        runs.into_iter()
            .filter(|run| run.len() >= 2)
            .map(|run| {
                canvas::Path::new(|builder| {
                    builder.move_to(run[0]);
                    for p in &run[1..] {
                        builder.line_to(*p);
                    }
                })
            })
            .collect(),
    )
}

/// The part of segment `a`-`b` inside `area` (Liang-Barsky).
fn clip_to(a: Point, b: Point, area: Rectangle) -> Option<(Point, Point)> {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let (mut t0, mut t1) = (0.0f32, 1.0f32);
    for (p, q) in [
        (-dx, a.x - area.x),
        (dx, area.x + area.width - a.x),
        (-dy, a.y - area.y),
        (dy, area.y + area.height - a.y),
    ] {
        if p == 0.0 {
            if q < 0.0 {
                return None;
            }
        } else {
            let r = q / p;
            if p < 0.0 {
                t0 = t0.max(r);
            } else {
                t1 = t1.min(r);
            }
            if t0 > t1 {
                return None;
            }
        }
    }
    let at = |t: f32| Point::new(a.x + dx * t, a.y + dy * t);
    Some((
        if t0 > 0.0 { at(t0) } else { a },
        if t1 < 1.0 { at(t1) } else { b },
    ))
}

fn adapt_fill(mut fill: canvas::Fill) -> canvas::Fill {
    if let canvas::Style::Solid(color) = fill.style {
        fill.style = canvas::Style::Solid(adapt(color, false));
    }
    fill
}

#[derive(Debug, Default, Clone, PartialEq)]
pub(super) struct PaintInputs {
    operations: Vec<PaintOperation>,
}

/// A line or a text of the user's drawings and the box it lies in.
#[derive(Clone)]
pub(super) struct DrawnMark {
    operation: PaintOperation,
    area: Rectangle,
}

/// The box of a path (its curves' control points included).
fn path_box(path: &canvas::Path, pad: f32) -> Option<Rectangle> {
    use canvas::path::lyon_path::Event;
    let mut low = Point::new(f32::MAX, f32::MAX);
    let mut high = Point::new(f32::MIN, f32::MIN);
    let mut add = |x: f32, y: f32| {
        low = Point::new(low.x.min(x), low.y.min(y));
        high = Point::new(high.x.max(x), high.y.max(y));
    };
    for event in path.raw() {
        match event {
            Event::Begin { at } => add(at.x, at.y),
            Event::Line { to, .. } => add(to.x, to.y),
            Event::Quadratic { ctrl, to, .. } => {
                add(ctrl.x, ctrl.y);
                add(to.x, to.y);
            }
            Event::Cubic {
                ctrl1, ctrl2, to, ..
            } => {
                add(ctrl1.x, ctrl1.y);
                add(ctrl2.x, ctrl2.y);
                add(to.x, to.y);
            }
            Event::End { .. } => {}
        }
    }
    (low.x <= high.x && low.y <= high.y).then(|| {
        Rectangle::new(
            Point::new(low.x - pad, low.y - pad),
            Size::new(high.x - low.x + 2.0 * pad, high.y - low.y + 2.0 * pad),
        )
    })
}

fn text_box(text: &canvas::Text) -> Rectangle {
    let size = text.size.0;
    let width = text
        .content
        .lines()
        .map(|line| super::labels::text_width(line, size))
        .fold(0.0, f32::max);
    let height = text.content.lines().count() as f32 * size * 1.3;
    let left = match text.align_x {
        iced::advanced::text::Alignment::Center => width * 0.5,
        iced::advanced::text::Alignment::Right => width,
        _ => 0.0,
    };
    let up = match text.align_y {
        iced::alignment::Vertical::Top => 0.0,
        iced::alignment::Vertical::Center => height * 0.5,
        iced::alignment::Vertical::Bottom => height,
    };
    Rectangle::new(
        Point::new(text.position.x - left, text.position.y - up),
        Size::new(width, height),
    )
}

impl PaintInputs {
    /// The lines and texts painted so far (no fills: a see-through one twice would be denser).
    pub(super) fn drawn_marks(&self) -> Vec<DrawnMark> {
        let mut marks = Vec::new();
        for operation in &self.operations {
            let area = match operation {
                PaintOperation::Text(text) => Some(text_box(&text.0)),
                PaintOperation::Stroke { path, stroke } => {
                    path_box(&path.0, stroke.width.max(1.0) * 0.5 + 0.5)
                }
                PaintOperation::Clip { bounds, inputs } => {
                    marks.extend(inputs.drawn_marks().into_iter().filter_map(|mark| {
                        Some(DrawnMark {
                            area: mark.area.intersection(bounds)?,
                            ..mark
                        })
                    }));
                    None
                }
                _ => None,
            };
            if let Some(area) = area {
                marks.push(DrawnMark {
                    operation: operation.clone(),
                    area,
                });
            }
        }
        marks
    }

    /// Paints the drawings' `marks` again inside each of the indicators' `labels` they cross.
    pub(super) fn drawings_in_front(&mut self, marks: &[DrawnMark], labels: &[Rectangle]) {
        for label in labels {
            let crossing: Vec<PaintOperation> = marks
                .iter()
                .filter(|mark| mark.area.intersects(label))
                .map(|mark| mark.operation.clone())
                .collect();
            if !crossing.is_empty() {
                self.with_clip(*label, |frame| frame.operations.extend(crossing));
            }
        }
    }

    pub(super) fn fill_text(&mut self, text: impl Into<canvas::Text>) {
        let mut text = text.into();
        text.color = adapt(text.color, true);
        self.operations
            .push(PaintOperation::Text(PreparedText(text)));
    }

    pub(super) fn fill_rectangle(
        &mut self,
        position: Point,
        size: Size,
        fill: impl Into<canvas::Fill>,
    ) {
        self.operations.push(PaintOperation::Rectangle {
            position,
            size,
            fill: OwnedFill(adapt_fill(fill.into())),
        });
    }

    pub(super) fn fill(&mut self, path: &canvas::Path, fill: impl Into<canvas::Fill>) {
        self.operations.push(PaintOperation::Fill {
            path: OwnedPath(path.clone()),
            fill: OwnedFill(adapt_fill(fill.into())),
        });
    }

    pub(super) fn stroke<'a>(
        &mut self,
        path: &canvas::Path,
        stroke: impl Into<canvas::Stroke<'a>>,
    ) {
        let stroke = stroke.into();
        let style = match stroke.style {
            canvas::Style::Solid(color) => canvas::Style::Solid(adapt(color, false)),
            other => other,
        };
        self.operations.push(PaintOperation::Stroke {
            path: OwnedPath(path.clone()),
            stroke: OwnedStroke {
                style,
                width: stroke.width,
                line_cap: stroke.line_cap,
                line_join: stroke.line_join,
                segments: stroke.line_dash.segments.to_vec(),
                offset: stroke.line_dash.offset,
            },
        });
    }

    pub(super) fn stroke_rectangle<'a>(
        &mut self,
        position: Point,
        size: Size,
        stroke: impl Into<canvas::Stroke<'a>>,
    ) {
        self.stroke(&canvas::Path::rectangle(position, size), stroke);
    }

    pub(super) fn with_clip(&mut self, bounds: Rectangle, paint: impl FnOnce(&mut Self)) {
        let mut inputs = Self::default();
        paint(&mut inputs);
        inputs.trim_dashed_strokes(bounds);
        self.operations
            .push(PaintOperation::Clip { bounds, inputs });
    }

    /// Iced expands a dashed stroke into dashes along its whole length before the clip
    /// applies, so a drawing that reaches far off screen (a Fib, channel or box spanning
    /// years, a ray extended to the edge) costs thousands of dashes every frame. Cut each
    /// dashed path down to the runs inside `bounds`, keeping the dash phase.
    fn trim_dashed_strokes(&mut self, bounds: Rectangle) {
        let mut trimmed = Vec::with_capacity(self.operations.len());
        for operation in self.operations.drain(..) {
            match operation {
                PaintOperation::Stroke { path, stroke } => {
                    match visible_dash_runs(&path.0, &stroke, bounds) {
                        Some(runs) => {
                            trimmed.extend(runs.into_iter().map(|run| PaintOperation::Stroke {
                                path: OwnedPath(run),
                                stroke: stroke.clone(),
                            }))
                        }
                        None => trimmed.push(PaintOperation::Stroke { path, stroke }),
                    }
                }
                other => trimmed.push(other),
            }
        }
        self.operations = trimmed;
    }

    pub(super) fn replay(&self, frame: &mut canvas::Frame) {
        for operation in &self.operations {
            match operation {
                PaintOperation::Text(text) => frame.fill_text(text.0.clone()),
                PaintOperation::Rectangle {
                    position,
                    size,
                    fill,
                } => frame.fill_rectangle(*position, *size, fill.0),
                PaintOperation::Fill { path, fill } => frame.fill(&path.0, fill.0),
                PaintOperation::Stroke { path, stroke } => frame.stroke(&path.0, stroke.borrowed()),
                PaintOperation::Clip { bounds, inputs } => {
                    frame.with_clip(*bounds, |frame| inputs.replay(frame))
                }
            }
        }
    }
}

/// Places cached, layer-local geometry within the chart widget during `Widget::draw`.
///
/// All variants first apply `ResolvedLayer::root_origin`, the widget's screen position.
/// Rectangle positions are offsets within the widget; sizes determine the canvas frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum LayerPlacement {
    /// Region-local geometry shifted to the rectangle's origin, without an additional
    /// renderer clip. Local `(0, 0)` becomes the axis region's top-left.
    Axis(Rectangle),
    /// Region-local geometry shifted to the plot origin and clipped to the plot rectangle.
    Plot(Rectangle),
    /// Widget-local geometry clipped to the widget rectangle at `(0, 0)`.
    /// Used for drawings, interaction overlays, and text.
    Widget(Size),
}

impl LayerPlacement {
    pub(super) fn size(self) -> Size {
        match self {
            Self::Widget(size) => size,
            Self::Axis(bounds) | Self::Plot(bounds) => bounds.size(),
        }
    }

    pub(super) fn origin(self) -> Point {
        match self {
            Self::Widget(_) => Point::ORIGIN,
            Self::Axis(bounds) | Self::Plot(bounds) => bounds.position(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct ResolvedLayer {
    pub(super) root_origin: Point,
    pub(super) placement: LayerPlacement,
    // DPI participates in geometry validity even when resolved paint operations are unchanged.
    pub(super) pixel_ratio: PixelRatio,
    pub(super) inputs: PaintInputs,
}

#[derive(Default)]
pub(super) struct KeyedCache {
    pub(super) geometry: canvas::Cache,
    layer: Option<ResolvedLayer>,
}

impl KeyedCache {
    pub(super) fn prepare(&mut self, layer: ResolvedLayer) {
        if self.layer.as_ref() != Some(&layer) {
            self.geometry.clear();
            self.layer = Some(layer);
        }
    }

    pub(super) fn resolved(&self) -> Option<&ResolvedLayer> {
        self.layer.as_ref()
    }
}

pub(super) type CanvasLayers = EnumMap<CanvasLayer, KeyedCache>;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct PixelSpan {
    pub(super) start: f32,
    pub(super) size: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PixelGeometry {
    ratio: f32,
    origin: Point,
}

impl PixelGeometry {
    pub(super) fn new(pixel_ratio: PixelRatio, origin: Point) -> Self {
        Self::from_ratio(pixel_ratio.value(), origin)
    }

    fn from_ratio(ratio: f32, origin: Point) -> Self {
        Self {
            ratio: if ratio.is_finite() && ratio > 0.0 {
                ratio
            } else {
                1.0
            },
            origin: Point::new(
                if origin.x.is_finite() { origin.x } else { 0.0 },
                if origin.y.is_finite() { origin.y } else { 0.0 },
            ),
        }
    }

    pub(super) fn ratio(self) -> f32 {
        self.ratio
    }

    pub(super) fn origin(self) -> Point {
        self.origin
    }

    pub(super) fn logical_width_from_physical(self, width_phys: i32) -> f32 {
        width_phys.max(1) as f32 / self.ratio
    }

    pub(super) fn quantized_stroke_width(self, width_logical: f32) -> (f32, i32) {
        let stroke_width_phys = (width_logical.max(0.0) * self.ratio).round() as i32;
        let stroke_width_phys = stroke_width_phys.max(1);
        (
            self.logical_width_from_physical(stroke_width_phys),
            stroke_width_phys,
        )
    }

    fn snap_axis_to_physical(self, value_local: f32, origin: f32) -> i32 {
        ((value_local + origin) * self.ratio).round() as i32
    }

    fn physical_to_local(self, physical: i32, origin: f32) -> f32 {
        physical as f32 / self.ratio - origin
    }

    fn snap_stroke_center(self, value_local: f32, origin: f32, stroke_width_phys: i32) -> f32 {
        let axis_phys = (value_local + origin) * self.ratio;
        let snapped_phys = if (stroke_width_phys & 1) == 0 {
            axis_phys.round()
        } else {
            (axis_phys - 0.5).round() + 0.5
        };

        (snapped_phys / self.ratio) - origin
    }

    fn snapped_span(self, start_local: f32, end_local: f32, origin: f32) -> PixelSpan {
        let start = start_local.min(end_local);
        let end = start_local.max(end_local);
        let start_phys = self.snap_axis_to_physical(start, origin);
        let end_phys = self.snap_axis_to_physical(end, origin).max(start_phys + 1);

        PixelSpan {
            start: self.physical_to_local(start_phys, origin),
            size: (end_phys - start_phys) as f32 / self.ratio,
        }
    }

    fn positive_span(self, start_local: f32, end_local: f32, origin: f32) -> Option<PixelSpan> {
        if !start_local.is_finite() || !end_local.is_finite() {
            return None;
        }

        let start = start_local.min(end_local);
        let end = start_local.max(end_local);
        (end > start).then(|| self.snapped_span(start, end, origin))
    }

    pub(super) fn snap_x_to_cell(self, x: f32) -> f32 {
        self.physical_to_local(self.snap_axis_to_physical(x, self.origin.x), self.origin.x)
    }

    fn centered_left(self, x: f32, width_phys: i32) -> f32 {
        let center_phys = self.snap_axis_to_physical(x, self.origin.x);
        self.physical_to_local(center_phys - width_phys / 2, self.origin.x)
    }

    pub(super) fn snapped_x_span(self, start: f32, end: f32) -> PixelSpan {
        self.snapped_span(start, end, self.origin.x)
    }

    pub(super) fn snapped_y_span(self, start: f32, end: f32) -> PixelSpan {
        self.snapped_span(start, end, self.origin.y)
    }

    pub(super) fn positive_x_span(self, start: f32, end: f32) -> Option<PixelSpan> {
        self.positive_span(start, end, self.origin.x)
    }

    fn positive_y_span(self, start: f32, end: f32) -> Option<PixelSpan> {
        self.positive_span(start, end, self.origin.y)
    }

    pub(super) fn positive_x_span_in_bounds(
        self,
        start: f32,
        end: f32,
        lower: f32,
        upper: f32,
    ) -> Option<PixelSpan> {
        if !start.is_finite()
            || !end.is_finite()
            || !lower.is_finite()
            || !upper.is_finite()
            || lower > upper
        {
            return None;
        }
        let raw_start = start.min(end);
        let raw_end = start.max(end);
        let clipped_start = raw_start.max(lower).min(upper);
        let clipped_end = raw_end.min(upper).max(lower);
        self.positive_x_span(clipped_start, clipped_end)
    }

    fn positive_y_span_in_bounds(
        self,
        start: f32,
        end: f32,
        lower: f32,
        upper: f32,
    ) -> Option<PixelSpan> {
        if !start.is_finite()
            || !end.is_finite()
            || !lower.is_finite()
            || !upper.is_finite()
            || lower > upper
        {
            return None;
        }
        let raw_start = start.min(end);
        let raw_end = start.max(end);
        let clipped_start = raw_start.max(lower).min(upper);
        let clipped_end = raw_end.min(upper).max(lower);
        self.positive_y_span(clipped_start, clipped_end)
    }

    pub(super) fn snap_x_for_stroke(self, x: f32, stroke_width_phys: i32) -> f32 {
        let x_cell = self.snap_x_to_cell(x);
        self.snap_stroke_center(x_cell, self.origin.x, stroke_width_phys)
    }

    pub(super) fn snap_stroke_center_x(self, x: f32, stroke_width_phys: i32) -> f32 {
        self.snap_stroke_center(x, self.origin.x, stroke_width_phys)
    }

    pub(super) fn snap_stroke_center_y(self, y: f32, stroke_width_phys: i32) -> f32 {
        self.snap_stroke_center(y, self.origin.y, stroke_width_phys)
    }

    pub(super) fn snap_y_for_stroke(self, y: f32, stroke_width_phys: i32) -> f32 {
        self.snap_stroke_center(y, self.origin.y, stroke_width_phys)
    }

    pub(super) fn snap_point_for_stroke(self, point: Point, stroke_width_phys: i32) -> Point {
        Point::new(
            self.snap_stroke_center(point.x, self.origin.x, stroke_width_phys),
            self.snap_stroke_center(point.y, self.origin.y, stroke_width_phys),
        )
    }
}

pub(super) fn resolve_indicator_color(color: indicator_engine::Color) -> iced::Color {
    indicator_color_from_argb(color.0)
}

fn indicator_color_from_argb(value: u32) -> iced::Color {
    iced::Color::from_rgba8(
        ((value >> 16) & 0xff) as u8,
        ((value >> 8) & 0xff) as u8,
        (value & 0xff) as u8,
        f32::from(((value >> 24) & 0xff) as u8) / 255.0,
    )
}

pub(super) fn series_line_color(
    series: &KlineSeries,
    palette: &Extended,
    generated_accents: &[iced::Color; ACCENT_COUNT],
) -> iced::Color {
    match series.color() {
        SeriesColor::Theme(color) => {
            crate::widget::resolve_theme_color(color, palette, generated_accents)
        }
        SeriesColor::Custom(color) => color,
    }
}

#[cfg(test)]
mod dash_trim_tests {
    use super::*;

    fn dashed(segments: Vec<f32>) -> OwnedStroke {
        OwnedStroke {
            style: canvas::Style::Solid(iced::Color::WHITE),
            width: 1.0,
            line_cap: canvas::LineCap::default(),
            line_join: canvas::LineJoin::default(),
            segments,
            offset: 0,
        }
    }

    #[test]
    fn long_dashed_line_keeps_only_the_visible_run_and_its_phase() {
        let view = Rectangle::new(Point::ORIGIN, Size::new(1000.0, 400.0));
        let path = canvas::Path::line(Point::new(-100_003.0, 200.0), Point::new(100_000.0, 200.0));
        let runs = visible_dash_runs(&path, &dashed(vec![4.0, 4.0]), view).unwrap();
        assert_eq!(runs.len(), 1);
        let mut pts = Vec::new();
        for event in runs[0].raw().iter() {
            if let canvas::path::lyon_path::Event::Line { to, .. } = event {
                pts.push(to.x);
            }
        }
        // the run starts on a dash boundary of the full line, just left of the view
        let start = runs[0].raw().first_endpoint().unwrap().0.x;
        assert!((-20.0..=-3.0).contains(&start), "{start}");
        assert!(
            ((start + 100_003.0) % 8.0).abs() < 0.05
                || ((start + 100_003.0) % 8.0 - 8.0).abs() < 0.05
        );
        assert!(pts.last().unwrap() - 1003.0 < 0.1);
    }

    #[test]
    fn solid_or_visible_paths_are_left_alone() {
        let view = Rectangle::new(Point::ORIGIN, Size::new(1000.0, 400.0));
        let long = canvas::Path::line(Point::new(-100_000.0, 10.0), Point::new(100_000.0, 10.0));
        assert!(visible_dash_runs(&long, &dashed(vec![]), view).is_none());
        let short = canvas::Path::line(Point::new(10.0, 10.0), Point::new(900.0, 300.0));
        assert!(visible_dash_runs(&short, &dashed(vec![4.0, 4.0]), view).is_none());
    }

    #[test]
    fn offscreen_dashed_box_drops_hidden_edges() {
        let view = Rectangle::new(Point::ORIGIN, Size::new(1000.0, 400.0));
        let rect =
            canvas::Path::rectangle(Point::new(-200_000.0, 100.0), Size::new(200_500.0, 100.0));
        let runs = visible_dash_runs(&rect, &dashed(vec![4.0, 4.0]), view).unwrap();
        let total: f32 = runs
            .iter()
            .flat_map(|r| {
                let mut v = Vec::new();
                for e in r.raw().iter() {
                    if let canvas::path::lyon_path::Event::Line { from, to } = e {
                        v.push(((to.x - from.x).powi(2) + (to.y - from.y).powi(2)).sqrt());
                    }
                }
                v
            })
            .sum();
        assert!(total < 1300.0, "{total}");
    }
}

#[cfg(test)]
mod pace_tests {
    use super::*;

    #[test]
    fn a_heavy_chart_takes_longer_breaks() {
        let mut scheduler = RenderScheduler::default();
        for _ in 0..40 {
            scheduler.note_full_cost(Duration::from_millis(4));
        }
        assert_eq!(scheduler.data_interval(), MIN_FULL_CACHE_REFRESH_INTERVAL);
        for _ in 0..40 {
            scheduler.note_full_cost(Duration::from_millis(24));
        }
        let pace = scheduler.data_interval();
        assert!(pace > Duration::from_millis(58) && pace <= Duration::from_millis(60));
        for _ in 0..40 {
            scheduler.note_full_cost(Duration::from_secs(2));
        }
        assert_eq!(scheduler.data_interval(), SLOWEST_DATA_INTERVAL);
    }
}
