//! Paints Pine drawings: line / label / box / polyline / linefill / table.

use super::marks::{MarkRenderer, indicator_line_stroke};
use super::{PaintInputs, resolve_indicator_color};
use crate::style;
use crate::widget::chart::kline::composition::PanelValueId;
use data::chart::kline::LineStrokeStyle;
use data::chart::kline::series::KlineSeries;
use iced::widget::canvas;
use iced::{Point, Rectangle, Size};
use indicator_engine::{
    DrawAlign, DrawCell, DrawDash, DrawLabel, DrawTable, DrawX, LabelAnchor, LabelStyle,
};

/// Pine `label/box/line.set_group` (VAYNEX): boxes and lines with a group show only while a
/// label of the same group is opened by a click. One open group per indicator.
static OPEN_GROUPS: std::sync::Mutex<Vec<(PanelValueId, String)>> =
    std::sync::Mutex::new(Vec::new());
/// The grouped label under the mouse, set while the tooltip overlay is painted.
static HOVER_GROUP: std::sync::Mutex<Option<(Owner, String)>> = std::sync::Mutex::new(None);

/// The chart a clickable place belongs to, and the indicator on it (two charts can hold the same
/// indicator id).
type Owner = (u64, PanelValueId);

thread_local! {
    /// The chart being painted or clicked.
    static CHART: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// One chart on screen. Its tables' places are its own: a click never reaches those another tab
/// or pane painted at the same spot, and they go when the chart leaves the screen.
pub struct ChartPlaces(u64);

impl Default for ChartPlaces {
    fn default() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Self(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
    }
}

impl ChartPlaces {
    /// What is painted or clicked from here on is this chart's.
    pub fn enter(&self) {
        CHART.set(self.0);
    }

    /// Before every table is painted again: those of removed or hidden indicators go.
    pub fn clear(&self) {
        if let Ok(mut v) = TABLE_HITS.lock() {
            v.retain(|(_, owner, ..)| owner.0 != self.0);
        }
        if let Ok(mut v) = TABLE_TOGGLES.lock() {
            v.retain(|(_, owner, ..)| owner.0 != self.0);
        }
        if let Ok(mut v) = TABLE_LINKS.lock() {
            v.retain(|(_, owner, ..)| owner.0 != self.0);
        }
    }
}

impl Drop for ChartPlaces {
    fn drop(&mut self) {
        self.clear();
    }
}

fn here(owner: Owner) -> bool {
    owner.0 == CHART.get()
}

pub fn open_group(value_id: PanelValueId) -> Option<String> {
    OPEN_GROUPS
        .lock()
        .ok()?
        .iter()
        .find(|(id, _)| *id == value_id)
        .map(|(_, g)| g.clone())
}

/// Scroll offsets of Pine tables with `table.set_scroll`, by indicator and table position.
static TABLE_SCROLL: std::sync::Mutex<Vec<(PanelValueId, u8, usize)>> =
    std::sync::Mutex::new(Vec::new());
/// Where the scrollable tables were painted last (frame coordinates) and how far they scroll.
static TABLE_HITS: std::sync::Mutex<Vec<(Rectangle, Owner, u8, usize)>> =
    std::sync::Mutex::new(Vec::new());

/// Rows of Pine tables with `table.cell_set_link` (frame coordinates): how far the chart must
/// pan (pixels, positive = the content moves right) to centre the linked time, and the group to open.
static TABLE_LINKS: std::sync::Mutex<Vec<(Rectangle, Owner, f32, String)>> =
    std::sync::Mutex::new(Vec::new());

/// A left click on a linked table row: opens its group and returns how far to pan the chart
/// (pixels) so the linked time sits in the middle.
pub fn click_table_link(at: Point) -> Option<f32> {
    let (_, (_, id), pan, group) = TABLE_LINKS
        .lock()
        .ok()?
        .iter()
        .rev()
        .find(|(r, owner, ..)| here(*owner) && r.contains(at))
        .cloned()?;
    if !group.is_empty()
        && let Ok(mut open) = OPEN_GROUPS.lock()
    {
        open.retain(|(v, _)| *v != id);
        open.push((id, group));
    }
    Some(pan)
}

/// True when the mouse is over a linked table row (for a hand cursor).
pub fn table_link_at(at: Point) -> bool {
    TABLE_LINKS.lock().is_ok_and(|v| {
        v.iter()
            .any(|(r, owner, ..)| here(*owner) && r.contains(at))
    })
}

/// Collapsed Pine tables (`table.set_collapse`), by indicator and table position.
static TABLE_COLLAPSED: std::sync::Mutex<Vec<(PanelValueId, u8)>> =
    std::sync::Mutex::new(Vec::new());
/// The title rows of collapsible tables (frame coordinates): a click toggles the table. True: it
/// is folded to clear the chart for an open group, which the click closes.
static TABLE_TOGGLES: std::sync::Mutex<Vec<(Rectangle, Owner, u8, bool)>> =
    std::sync::Mutex::new(Vec::new());

fn table_collapsed(value_id: PanelValueId, position: u8) -> bool {
    TABLE_COLLAPSED
        .lock()
        .is_ok_and(|v| v.contains(&(value_id, position)))
}

/// A left click on a collapsible table's title row: hides or shows the rows below its kept ones.
pub fn click_table_toggle(at: Point) -> bool {
    let Some((_, (_, id), pos, folded)) = TABLE_TOGGLES.lock().ok().and_then(|v| {
        v.iter()
            .rev()
            .find(|(r, owner, ..)| here(*owner) && r.contains(at))
            .copied()
    }) else {
        return false;
    };
    if folded {
        if let Ok(mut open) = OPEN_GROUPS.lock() {
            open.retain(|(v, _)| *v != id);
        }
        return true;
    }
    if let Ok(mut v) = TABLE_COLLAPSED.lock() {
        if let Some(i) = v.iter().position(|e| *e == (id, pos)) {
            v.remove(i);
        } else {
            v.push((id, pos));
        }
    }
    true
}

pub fn table_toggle_at(at: Point) -> bool {
    TABLE_TOGGLES.lock().is_ok_and(|v| {
        v.iter()
            .any(|(r, owner, ..)| here(*owner) && r.contains(at))
    })
}

fn table_offset(value_id: PanelValueId, position: u8) -> usize {
    TABLE_SCROLL
        .lock()
        .ok()
        .and_then(|v| {
            v.iter()
                .find(|(id, p, _)| *id == value_id && *p == position)
                .map(|e| e.2)
        })
        .unwrap_or(0)
}

/// The mouse wheel over a scrollable Pine table: scrolls it by `rows` (positive = down).
/// Returns true when the wheel was used.
pub fn scroll_table_at(at: Point, rows: i32) -> bool {
    let Some((_, (_, id), pos, max)) = TABLE_HITS.lock().ok().and_then(|h| {
        h.iter()
            .rev()
            .find(|(r, owner, ..)| here(*owner) && r.contains(at))
            .copied()
    }) else {
        return false;
    };
    let Ok(mut v) = TABLE_SCROLL.lock() else {
        return false;
    };
    let cur = v
        .iter()
        .find(|(i, p, _)| *i == id && *p == pos)
        .map_or(0, |e| e.2);
    let next = (cur as i64 + rows as i64).clamp(0, max as i64) as usize;
    v.retain(|(i, p, _)| !(*i == id && *p == pos));
    v.push((id, pos, next));
    true
}

fn group_visible(group: &str, open: Option<&str>) -> bool {
    group.is_empty() || open == Some(group)
}

pub fn set_hover_group(hit: Option<(PanelValueId, String)>) {
    if let Ok(mut h) = HOVER_GROUP.lock() {
        // a chart without the mouse leaves the hovered one of another chart alone
        if hit.is_some() || h.as_ref().is_some_and(|(owner, _)| here(*owner)) {
            *h = hit.map(|(id, group)| ((CHART.get(), id), group));
        }
    }
}

/// A left click: opens the hovered label's group (or closes it when it is already open).
/// Returns true when the click was used.
pub fn click_group() -> bool {
    let Some(((_, id), group)) = HOVER_GROUP
        .lock()
        .ok()
        .and_then(|h| h.clone())
        .filter(|(owner, _)| here(*owner))
    else {
        return false;
    };
    let Ok(mut open) = OPEN_GROUPS.lock() else {
        return false;
    };
    match open.iter().position(|(v, _)| *v == id) {
        Some(i) if open[i].1 == group => {
            open.remove(i);
        }
        Some(i) => open[i].1 = group,
        None => open.push((id, group)),
    }
    true
}

fn stroke_style(dash: DrawDash) -> LineStrokeStyle {
    match dash {
        DrawDash::Solid => LineStrokeStyle::Solid,
        DrawDash::Dotted => LineStrokeStyle::Dotted,
        DrawDash::Dashed => LineStrokeStyle::Dashed,
    }
}

/// Approximate text width: the chart fonts are close to monospace widths.
fn text_width(text: &str, size: f32, mono: bool) -> f32 {
    let factor = if mono { 0.6 } else { 0.56 };
    text.lines().map(|l| l.chars().count()).max().unwrap_or(0) as f32 * size * factor
}

fn text_height(text: &str, size: f32) -> f32 {
    text.lines().count().max(1) as f32 * size * 1.25
}

/// Bar index / time to chart x.
struct XMap<'s, 'a> {
    renderer: &'s MarkRenderer<'a>,
    series: &'s KlineSeries,
    count: usize,
    shift: i64,
    interval: f64,
}

impl XMap<'_, '_> {
    fn unit(&self, index: usize) -> Option<f64> {
        self.renderer.bar_unit(index).map(|u| u as f64)
    }

    fn time(&self, index: usize) -> Option<f64> {
        self.series.time_at_index(index).map(|t| t.as_u64() as f64)
    }

    /// Fractional bar index of a time.
    fn index_of_time(&self, t: f64) -> Option<f64> {
        if self.count == 0 {
            return None;
        }
        let last = self.count - 1;
        let first_time = self.time(0)?;
        let last_time = self.time(last)?;
        if t >= last_time {
            return Some(last as f64 + (t - last_time) / self.interval);
        }
        if t < first_time {
            return Some((t - first_time) / self.interval);
        }
        let (mut lo, mut hi) = (0usize, last);
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            if self.time(mid)? <= t {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        let t0 = self.time(lo)?;
        let t1 = self.time(lo + 1).unwrap_or(t0 + self.interval);
        Some(lo as f64 + if t1 > t0 { (t - t0) / (t1 - t0) } else { 0.0 })
    }

    fn x(&self, x: DrawX) -> Option<f32> {
        let index = if x.time {
            self.index_of_time(x.value as f64)?
        } else {
            (x.value + self.shift) as f64
        };
        if self.count == 0 {
            return None;
        }
        let last = self.count - 1;
        let base = (index.floor().max(0.0) as usize).min(last);
        let base_unit = self.unit(base)?;
        let step = match (
            self.unit(base + 1),
            base.checked_sub(1).and_then(|b| self.unit(b)),
        ) {
            (Some(next), _) => next - base_unit,
            (None, Some(previous)) => base_unit - previous,
            _ => 1.0,
        };
        let unit = base_unit + (index - base as f64) * step;
        Some(self.renderer.scene.map_x_plot_f32(unit as f32))
    }
}

impl<'a> MarkRenderer<'a> {
    pub(super) fn bar_unit(&self, index: usize) -> Option<i64> {
        data::chart::kline::series::KlineWindows {
            series: self.indicators.series,
            windows: &self.scene.bar_units,
            axis: self.scene.x.axis,
        }
        .unit_at_index(0, index)
    }

    fn pine_xmap<'s>(&'s self, series: &'s KlineSeries, shift: i64) -> XMap<'s, 'a> {
        let count = series.point_count();
        let interval = match series.basis() {
            data::chart::Basis::Time(tf) => tf.to_milliseconds() as f64,
            _ => {
                let a = count.checked_sub(1).and_then(|i| series.time_at_index(i));
                let b = count.checked_sub(2).and_then(|i| series.time_at_index(i));
                match (a, b) {
                    (Some(a), Some(b)) if a > b => (a.as_u64() - b.as_u64()) as f64,
                    _ => 60_000.0,
                }
            }
        };
        XMap {
            renderer: self,
            series,
            count,
            shift,
            interval,
        }
    }

    /// The tooltip of the Pine label under `cursor` and the label's place (primary plot
    /// coordinates); the label drawn last (on top) wins.
    pub fn pine_label_tooltip_at(
        &self,
        value_id: PanelValueId,
        map_y: impl Fn(f64) -> Option<f32>,
        cursor: Point,
    ) -> Option<(String, Rectangle)> {
        let (set, shift) = self.indicators.indicator_drawings(value_id)?;
        let series = self.indicators.series.first()?;
        let xmap = self.pine_xmap(series, shift);
        let points = label_points(&xmap, series, shift, &set.labels, &map_y);
        set.labels.iter().zip(points).rev().find_map(|(label, at)| {
            if label.tooltip.is_empty() {
                return None;
            }
            let (_, at) = at?;
            let rect = label_rect(label, at);
            rect.contains(cursor).then(|| (label.tooltip.clone(), rect))
        })
    }

    /// The group of the grouped label under `cursor` (the label drawn last wins).
    pub fn pine_label_group_at(
        &self,
        value_id: PanelValueId,
        map_y: impl Fn(f64) -> Option<f32>,
        cursor: Point,
    ) -> Option<String> {
        let (set, shift) = self.indicators.indicator_drawings(value_id)?;
        let series = self.indicators.series.first()?;
        let xmap = self.pine_xmap(series, shift);
        let points = label_points(&xmap, series, shift, &set.labels, &map_y);
        set.labels.iter().zip(points).rev().find_map(|(label, at)| {
            if label.group.is_empty() {
                return None;
            }
            let (_, at) = at?;
            label_rect(label, at)
                .contains(cursor)
                .then(|| label.group.clone())
        })
    }

    pub fn draw_pine_drawings(
        &self,
        frame: &mut PaintInputs,
        value_id: PanelValueId,
        plot: Rectangle,
        map_y: impl Fn(f64) -> Option<f32>,
        with_labels: bool,
    ) {
        let Some((set, shift)) = self.indicators.indicator_drawings(value_id) else {
            return;
        };
        let Some(series) = self.indicators.series.first() else {
            return;
        };
        let _alpha = super::AlphaScope::percent(self.indicators.indicator_opacity(value_id));
        let xmap = self.pine_xmap(series, shift);
        let (left_edge, right_edge) = (plot.x, plot.x + plot.width);

        for poly in &set.polylines {
            let points: Vec<Point> = poly
                .points
                .iter()
                .filter_map(|(x, y)| Some(Point::new(xmap.x(*x)?, map_y(*y)?)))
                .collect();
            if points.len() < 2 {
                continue;
            }
            let path = canvas::Path::new(|p| {
                p.move_to(points[0]);
                for point in &points[1..] {
                    p.line_to(*point);
                }
                if poly.closed || poly.fill.is_some() {
                    p.close();
                }
            });
            if let Some(fill) = poly.fill {
                frame.fill(&path, resolve_indicator_color(fill));
            }
            if let Some(color) = poly.color
                && poly.width > 0.0
            {
                frame.stroke(
                    &path,
                    indicator_line_stroke(
                        poly.width,
                        stroke_style(poly.dash),
                        resolve_indicator_color(color),
                    ),
                );
            }
        }

        let open = open_group(value_id);
        for b in &set.boxes {
            if !group_visible(&b.group, open.as_deref()) {
                continue;
            }
            let (Some(mut x0), Some(mut x1), Some(y0), Some(y1)) = (
                xmap.x(b.left),
                xmap.x(b.right),
                map_y(b.top),
                map_y(b.bottom),
            ) else {
                continue;
            };
            if x1 < x0 {
                std::mem::swap(&mut x0, &mut x1);
            }
            if b.extend_left {
                x0 = left_edge;
            }
            if b.extend_right {
                x1 = right_edge;
            }
            let (top, bottom) = (y0.min(y1), y0.max(y1));
            let rect = Rectangle {
                x: x0,
                y: top,
                width: (x1 - x0).max(0.5),
                height: (bottom - top).max(0.5),
            };
            if let Some(bg) = b.bg {
                frame.fill_rectangle(
                    Point::new(rect.x, rect.y),
                    Size::new(rect.width, rect.height),
                    resolve_indicator_color(bg),
                );
            }
            if let Some(border) = b.border {
                frame.stroke(
                    &canvas::Path::rectangle(
                        Point::new(rect.x, rect.y),
                        Size::new(rect.width, rect.height),
                    ),
                    indicator_line_stroke(
                        b.border_width.max(1.0),
                        stroke_style(b.border_dash),
                        resolve_indicator_color(border),
                    ),
                );
            }
            if !b.text.is_empty() {
                let size = if b.text_size > 0.0 {
                    b.text_size
                } else {
                    (rect.height * 0.7).clamp(6.0, 14.0)
                };
                let x = match b.halign {
                    DrawAlign::Left => rect.x + 3.0,
                    DrawAlign::Right => rect.x + rect.width - 3.0,
                    _ => rect.x + rect.width / 2.0,
                };
                let y = match b.valign {
                    DrawAlign::Top => rect.y + 2.0,
                    DrawAlign::Bottom => rect.y + rect.height - 2.0,
                    _ => rect.y + rect.height / 2.0,
                };
                frame.fill_text(canvas::Text {
                    content: b.text.clone(),
                    position: Point::new(x, y),
                    color: b
                        .text_color
                        .map_or(iced::Color::BLACK, resolve_indicator_color),
                    size: size.into(),
                    font: if b.mono { style::MONO } else { style::UI },
                    align_x: match b.halign {
                        DrawAlign::Left => iced::Alignment::Start,
                        DrawAlign::Right => iced::Alignment::End,
                        _ => iced::Alignment::Center,
                    }
                    .into(),
                    align_y: match b.valign {
                        DrawAlign::Top => iced::Alignment::Start,
                        DrawAlign::Bottom => iced::Alignment::End,
                        _ => iced::Alignment::Center,
                    }
                    .into(),
                    ..Default::default()
                });
            }
        }

        for line in &set.lines {
            if !group_visible(&line.group, open.as_deref()) {
                continue;
            }
            let (Some(x1), Some(y1), Some(x2), Some(y2)) = (
                xmap.x(line.x1),
                map_y(line.y1),
                xmap.x(line.x2),
                map_y(line.y2),
            ) else {
                continue;
            };
            let (mut a, mut b) = (Point::new(x1, y1), Point::new(x2, y2));
            let dx = b.x - a.x;
            let slope = if dx.abs() > f32::EPSILON {
                (b.y - a.y) / dx
            } else {
                0.0
            };
            if line.extend_right && dx.abs() > f32::EPSILON {
                let (from, target) = if dx > 0.0 {
                    (a, right_edge)
                } else {
                    (a, left_edge)
                };
                b = Point::new(target, from.y + slope * (target - from.x));
            }
            if line.extend_left && dx.abs() > f32::EPSILON {
                let target = if dx > 0.0 { left_edge } else { right_edge };
                a = Point::new(target, y1 + slope * (target - x1));
            }
            let color = resolve_indicator_color(line.color);
            frame.stroke(
                &canvas::Path::line(a, b),
                indicator_line_stroke(line.width.max(0.5), stroke_style(line.dash), color),
            );
            for (at, from, enabled) in [(b, a, line.arrow_end), (a, b, line.arrow_start)] {
                if !enabled {
                    continue;
                }
                let angle = (at.y - from.y).atan2(at.x - from.x);
                let size = 6.0 + line.width;
                let head = canvas::Path::new(|p| {
                    p.move_to(at);
                    p.line_to(Point::new(
                        at.x - size * (angle - 0.45).cos(),
                        at.y - size * (angle - 0.45).sin(),
                    ));
                    p.line_to(Point::new(
                        at.x - size * (angle + 0.45).cos(),
                        at.y - size * (angle + 0.45).sin(),
                    ));
                    p.close();
                });
                frame.fill(&head, color);
            }
        }

        if with_labels {
            self.draw_pine_labels(frame, value_id, map_y);
        }
    }

    /// The labels of a Pine script. The price panel paints them after the candles (above them,
    /// as TradingView does); indicator panels with their other drawings.
    pub fn draw_pine_labels(
        &self,
        frame: &mut PaintInputs,
        value_id: PanelValueId,
        map_y: impl Fn(f64) -> Option<f32>,
    ) {
        let Some((set, shift)) = self.indicators.indicator_drawings(value_id) else {
            return;
        };
        let Some(series) = self.indicators.series.first() else {
            return;
        };
        let _alpha = super::AlphaScope::percent(self.indicators.indicator_opacity(value_id));
        let xmap = self.pine_xmap(series, shift);
        let points = label_points(&xmap, series, shift, &set.labels, &map_y);
        for (label, at) in set.labels.iter().zip(points) {
            let Some((anchor, at)) = at else {
                continue;
            };
            // a label moved off another one: a thin line back to the bar it points at
            if (anchor.y - at.y).abs() > 1.0 {
                let color = label
                    .bg
                    .map_or(iced::Color::WHITE, resolve_indicator_color)
                    .scale_alpha(0.5);
                frame.stroke(
                    &canvas::Path::line(anchor, at),
                    indicator_line_stroke(1.0, LineStrokeStyle::Dotted, color),
                );
            }
            self.draw_pine_label(frame, label, at);
        }
    }

    /// The tables of a Pine script (`table.new`). The price panel paints them in the overlay
    /// layer, above candles and every chart label, as TradingView does.
    pub fn draw_pine_tables(
        &self,
        frame: &mut PaintInputs,
        value_id: PanelValueId,
        plot: Rectangle,
    ) {
        let Some((set, _)) = self.indicators.indicator_drawings(value_id) else {
            return;
        };
        let owner = (CHART.get(), value_id);
        if let Ok(mut hits) = TABLE_HITS.lock() {
            hits.retain(|(_, of, ..)| *of != owner);
        }
        if let Ok(mut t) = TABLE_TOGGLES.lock() {
            t.retain(|(_, of, ..)| *of != owner);
        }
        let mut links = Vec::new();
        // Gold Plans' record goes beside its log, which is placed first
        let mut log_at = None;
        let (records, tables): (Vec<_>, Vec<_>) = set
            .tables
            .iter()
            .partition(|table| crate::gold_history::is_record(table));
        for table in tables.into_iter().chain(records) {
            // an opened trade's boxes would lie under the record: only its title stays
            let folded = crate::gold_history::is_record(table) && open_group(value_id).is_some();
            let collapsed =
                folded || (!table.collapse.is_empty() && table_collapsed(value_id, table.position));
            // collapsed: the scrolling rows show from their top
            let offset = if collapsed {
                0
            } else {
                table_offset(value_id, table.position)
            };
            let mut toggle = None;
            let mut outline = None;
            let beside = log_at.filter(|_| crate::gold_history::is_record(table));
            let drawn = draw_table(
                frame,
                table,
                plot,
                offset,
                collapsed,
                &mut links,
                &mut toggle,
                &mut outline,
                beside,
            );
            if crate::gold_history::is_log(table) {
                log_at = outline;
            }
            if let Some(rect) = toggle
                && let Ok(mut t) = TABLE_TOGGLES.lock()
            {
                t.push((rect, owner, table.position, folded));
            }
            if let Some((rect, max)) = drawn
                && !collapsed
                && let Ok(mut hits) = TABLE_HITS.lock()
            {
                hits.push((rect, owner, table.position, max));
            }
        }
        let xmap = self
            .indicators
            .series
            .first()
            .map(|series| self.pine_xmap(series, 0));
        let centre = self.scene.x_axis_plot_width() / 2.0;
        if let Ok(mut all) = TABLE_LINKS.lock() {
            all.retain(|(_, of, ..)| *of != owner);
            for (rect, time, group) in links {
                let Some(x) = xmap.as_ref().and_then(|m| {
                    m.x(DrawX {
                        value: time,
                        time: true,
                    })
                }) else {
                    continue;
                };
                // Keep the linked marker clear of a corner log in narrow chart panes.
                // Row bounds are in frame coordinates, xmap is plot-relative.
                let left = rect.x - plot.x;
                let right = left + rect.width;
                let width = centre * 2.0;
                let target = if left <= 12.0 && right < width {
                    centre.max(right + 56.0_f32.min((width - right) * 0.5))
                } else if right >= width - 12.0 && left > 0.0 {
                    centre.min(left - 56.0_f32.min(left * 0.5))
                } else {
                    centre
                };
                all.push((rect, owner, target - x, group));
            }
        }
    }

    fn draw_pine_label(&self, frame: &mut PaintInputs, label: &DrawLabel, at: Point) {
        let size = if label.size > 0.0 { label.size } else { 12.0 };
        let text_color = label
            .text_color
            .map_or(iced::Color::WHITE, resolve_indicator_color);
        let bg = label.bg.map(resolve_indicator_color);
        let pad = 3.0;
        let w = text_width(&label.text, size, label.mono) + 2.0 * pad;
        let h = text_height(&label.text, size) + 2.0 * pad;
        let pointer = 5.0;
        // where the box sits relative to the anchor point
        let (bx, by, pointer_side) = match label.style {
            LabelStyle::LabelDown => (at.x - w / 2.0, at.y - pointer - h, Some('d')),
            LabelStyle::LabelUp => (at.x - w / 2.0, at.y + pointer, Some('u')),
            LabelStyle::LabelLeft => (at.x + pointer, at.y - h / 2.0, Some('l')),
            LabelStyle::LabelRight => (at.x - pointer - w, at.y - h / 2.0, Some('r')),
            LabelStyle::LabelCenter | LabelStyle::None | LabelStyle::TextOutline => {
                (at.x - w / 2.0, at.y - h / 2.0, None)
            }
            LabelStyle::LabelUpperLeft => (at.x, at.y, None),
            LabelStyle::LabelLowerLeft => (at.x, at.y - h, None),
            LabelStyle::LabelUpperRight => (at.x - w, at.y, None),
            LabelStyle::LabelLowerRight => (at.x - w, at.y - h, None),
            shape => {
                // a shape at the point, its text above or below
                let color = bg.unwrap_or(text_color);
                let r = size * 0.45;
                let path = match shape {
                    LabelStyle::Circle => canvas::Path::circle(at, r),
                    LabelStyle::Square => canvas::Path::rectangle(
                        Point::new(at.x - r, at.y - r),
                        Size::new(2.0 * r, 2.0 * r),
                    ),
                    LabelStyle::TriangleUp | LabelStyle::ArrowUp => canvas::Path::new(|p| {
                        p.move_to(Point::new(at.x, at.y - r));
                        p.line_to(Point::new(at.x + r, at.y + r));
                        p.line_to(Point::new(at.x - r, at.y + r));
                        p.close();
                    }),
                    LabelStyle::TriangleDown | LabelStyle::ArrowDown => canvas::Path::new(|p| {
                        p.move_to(Point::new(at.x, at.y + r));
                        p.line_to(Point::new(at.x + r, at.y - r));
                        p.line_to(Point::new(at.x - r, at.y - r));
                        p.close();
                    }),
                    _ => canvas::Path::new(|p| {
                        p.move_to(Point::new(at.x, at.y - r));
                        p.line_to(Point::new(at.x + r, at.y));
                        p.line_to(Point::new(at.x, at.y + r));
                        p.line_to(Point::new(at.x - r, at.y));
                        p.close();
                    }),
                };
                if matches!(shape, LabelStyle::XCross | LabelStyle::Cross) {
                    frame.stroke(
                        &path,
                        indicator_line_stroke(1.5, LineStrokeStyle::Solid, color),
                    );
                } else {
                    frame.fill(&path, color);
                }
                if !label.text.is_empty() {
                    let below = matches!(shape, LabelStyle::TriangleUp | LabelStyle::ArrowUp);
                    frame.fill_text(canvas::Text {
                        content: label.text.clone(),
                        position: Point::new(
                            at.x,
                            if below {
                                at.y + r + 2.0
                            } else {
                                at.y - r - 2.0
                            },
                        ),
                        color: text_color,
                        size: size.into(),
                        font: if label.mono { style::MONO } else { style::UI },
                        align_x: iced::Alignment::Center.into(),
                        align_y: if below {
                            iced::Alignment::Start
                        } else {
                            iced::Alignment::End
                        }
                        .into(),
                        ..Default::default()
                    });
                }
                return;
            }
        };
        if let Some(bg) = bg {
            frame.fill(
                &canvas::Path::rounded_rectangle(Point::new(bx, by), Size::new(w, h), 3.0.into()),
                bg,
            );
            if let Some(side) = pointer_side {
                let tri = canvas::Path::new(|p| match side {
                    'd' => {
                        p.move_to(at);
                        p.line_to(Point::new(at.x - pointer, by + h));
                        p.line_to(Point::new(at.x + pointer, by + h));
                    }
                    'u' => {
                        p.move_to(at);
                        p.line_to(Point::new(at.x - pointer, by));
                        p.line_to(Point::new(at.x + pointer, by));
                    }
                    'l' => {
                        p.move_to(at);
                        p.line_to(Point::new(bx, at.y - pointer));
                        p.line_to(Point::new(bx, at.y + pointer));
                    }
                    _ => {
                        p.move_to(at);
                        p.line_to(Point::new(bx + w, at.y - pointer));
                        p.line_to(Point::new(bx + w, at.y + pointer));
                    }
                });
                frame.fill(&tri, bg);
            }
        }
        let (tx, align) = match label.align {
            DrawAlign::Left => (bx + pad, iced::Alignment::Start),
            DrawAlign::Right => (bx + w - pad, iced::Alignment::End),
            _ => (bx + w / 2.0, iced::Alignment::Center),
        };
        frame.fill_text(canvas::Text {
            content: label.text.clone(),
            position: Point::new(tx, by + h / 2.0),
            color: text_color,
            size: size.into(),
            font: if label.mono { style::MONO } else { style::UI },
            align_x: align.into(),
            align_y: iced::Alignment::Center.into(),
            ..Default::default()
        });
    }
}

/// Where a label is anchored on the chart (primary plot coordinates).
fn label_point(
    xmap: &XMap<'_, '_>,
    series: &KlineSeries,
    shift: i64,
    label: &DrawLabel,
    map_y: &impl Fn(f64) -> Option<f32>,
) -> Option<Point> {
    let x = xmap.x(label.x)?;
    let y = match label.anchor {
        LabelAnchor::Price => map_y(label.y),
        LabelAnchor::AboveBar | LabelAnchor::BelowBar => {
            let index = if label.x.time {
                xmap.index_of_time(label.x.value as f64)
                    .map(|i| i.round() as i64)
            } else {
                Some(label.x.value + shift)
            };
            index
                .and_then(|i| usize::try_from(i).ok())
                .and_then(|i| series.point_at(i))
                .and_then(|p| {
                    let price = if label.anchor == LabelAnchor::AboveBar {
                        p.kline.high.to_f64()
                    } else {
                        p.kline.low.to_f64()
                    };
                    map_y(price).map(|y| {
                        if label.anchor == LabelAnchor::AboveBar {
                            y - 4.0
                        } else {
                            y + 4.0
                        }
                    })
                })
        }
    };
    let y = y?;
    Some(Point::new(x, y))
}

/// Every label's (anchor, drawn point). Boxes that point at a bar (`style_label_up` /
/// `style_label_down`) do not cover one another: a box that would overlap one drawn before it
/// moves away from its bar (down for an up-pointer, up for a down-pointer) until it is clear,
/// measured in pixels so it holds at every zoom.
fn label_points(
    xmap: &XMap<'_, '_>,
    series: &KlineSeries,
    shift: i64,
    labels: &[DrawLabel],
    map_y: &impl Fn(f64) -> Option<f32>,
) -> Vec<Option<(Point, Point)>> {
    const GAP: f32 = 2.0;
    let mut placed: Vec<Rectangle> = Vec::new();
    labels
        .iter()
        .map(|label| {
            let anchor = label_point(xmap, series, shift, label, map_y)?;
            let up = match label.style {
                LabelStyle::LabelUp => true,
                LabelStyle::LabelDown => false,
                _ => return Some((anchor, anchor)),
            };
            let mut at = anchor;
            for _ in 0..32 {
                let r = label_rect(label, at);
                let Some(hit) = placed.iter().find(|p| {
                    r.x < p.x + p.width
                        && p.x < r.x + r.width
                        && r.y < p.y + p.height + GAP
                        && p.y < r.y + r.height + GAP
                }) else {
                    break;
                };
                // the box's edge just past the one it hit
                at.y = if up {
                    at.y + (hit.y + hit.height + GAP - r.y)
                } else {
                    at.y - (r.y + r.height + GAP - hit.y)
                };
            }
            placed.push(label_rect(label, at));
            Some((anchor, at))
        })
        .collect()
}

/// The area a label covers: its box, or the shape around its point.
fn label_rect(label: &DrawLabel, at: Point) -> Rectangle {
    let size = if label.size > 0.0 { label.size } else { 12.0 };
    let pad = 3.0;
    let w = text_width(&label.text, size, label.mono) + 2.0 * pad;
    let h = text_height(&label.text, size) + 2.0 * pad;
    let pointer = 5.0;
    let (x, y) = match label.style {
        LabelStyle::LabelDown => (at.x - w / 2.0, at.y - pointer - h),
        LabelStyle::LabelUp => (at.x - w / 2.0, at.y + pointer),
        LabelStyle::LabelLeft => (at.x + pointer, at.y - h / 2.0),
        LabelStyle::LabelRight => (at.x - pointer - w, at.y - h / 2.0),
        LabelStyle::LabelCenter | LabelStyle::None | LabelStyle::TextOutline => {
            (at.x - w / 2.0, at.y - h / 2.0)
        }
        LabelStyle::LabelUpperLeft => (at.x, at.y),
        LabelStyle::LabelLowerLeft => (at.x, at.y - h),
        LabelStyle::LabelUpperRight => (at.x - w, at.y),
        LabelStyle::LabelLowerRight => (at.x - w, at.y - h),
        _ => {
            let r = size * 0.45 + 3.0;
            return Rectangle::new(Point::new(at.x - r, at.y - r), Size::new(2.0 * r, 2.0 * r));
        }
    };
    Rectangle::new(Point::new(x, y), Size::new(w, h))
}

/// Long tooltip lines wrapped at word boundaries (taller rather than wider).
fn wrap_tooltip(text: &str, max_chars: usize) -> String {
    let mut out = Vec::new();
    for line in text.lines() {
        if line.chars().count() <= max_chars {
            out.push(line.to_owned());
            continue;
        }
        let mut cur = String::new();
        for word in line.split(' ') {
            let n = cur.chars().count();
            if n > 0 && n + 1 + word.chars().count() > max_chars {
                out.push(std::mem::take(&mut cur));
                cur.push_str("  ");
            } else if n > 0 {
                cur.push(' ');
            }
            cur.push_str(word);
        }
        if !cur.trim().is_empty() {
            out.push(cur);
        }
    }
    out.join(
        "
",
    )
}

fn tooltip_at(label: Rectangle, size: Size, bounds: Rectangle) -> Point {
    // clear of the label's pointer
    let gap = 10.0;
    let x = (label.center_x() - size.width / 2.0)
        .min(bounds.x + bounds.width - size.width)
        .max(bounds.x);
    let below = label.y + label.height + gap;
    let y = if below + size.height <= bounds.y + bounds.height {
        below
    } else {
        (label.y - gap - size.height).max(bounds.y)
    };
    Point::new(x, y)
}

/// A label's tooltip, centred below the label (`label` in the frame's coordinates; above it at
/// the bottom of the chart), kept inside `bounds`.
pub fn draw_pine_tooltip(frame: &mut PaintInputs, text: &str, label: Rectangle, bounds: Rectangle) {
    let size = 12.0;
    let pad = 8.0;
    let max_chars = (((bounds.width * 0.4) / (size * 0.7)) as usize).clamp(34, 58);
    let wrapped = wrap_tooltip(text, max_chars);
    let text = wrapped.as_str();
    let w = text_width(text, size, false) + 2.0 * pad;
    let h = text.lines().count().max(1) as f32 * size * 1.4 + 2.0 * pad - size * 0.15;
    let Point { x, y } = tooltip_at(label, Size::new(w, h), bounds);
    let rect = canvas::Path::rounded_rectangle(Point::new(x, y), Size::new(w, h), 5.0.into());
    frame.fill(&rect, iced::Color::from_rgba8(24, 28, 38, 1.0));
    frame.stroke(
        &rect,
        indicator_line_stroke(
            1.0,
            LineStrokeStyle::Solid,
            iced::Color::from_rgba8(120, 130, 150, 0.6),
        ),
    );
    for (i, line) in text.lines().enumerate() {
        frame.fill_text(canvas::Text {
            content: line.to_owned(),
            position: Point::new(x + pad, y + pad + i as f32 * size * 1.4),
            color: if i == 0 {
                iced::Color::from_rgb8(235, 238, 245)
            } else {
                iced::Color::from_rgb8(190, 196, 208)
            },
            size: size.into(),
            font: style::UI,
            align_x: iced::Alignment::Start.into(),
            align_y: iced::Alignment::Start.into(),
            ..Default::default()
        });
    }
}

/// Where a table of `size` goes beside `other`: to its right, else to its left, level with its
/// bottom (`top`: its top); in a narrow chart above it (`top`: below). None without room.
fn place_beside(other: Rectangle, size: Size, plot: Rectangle, top: bool) -> Option<Point> {
    let gap = 8.0;
    let level = if top {
        other.y
    } else {
        other.y + other.height - size.height
    };
    let fits_down = |y: f32| y >= plot.y && y + size.height <= plot.y + plot.height;
    let right = other.x + other.width + gap;
    let left = other.x - gap - size.width;
    if fits_down(level) && right + size.width + gap <= plot.x + plot.width {
        return Some(Point::new(right, level));
    }
    if fits_down(level) && left >= plot.x + gap {
        return Some(Point::new(left, level));
    }
    let y = if top {
        other.y + other.height + gap
    } else {
        other.y - gap - size.height
    };
    let x = other
        .x
        .min(plot.x + plot.width - size.width - gap)
        .max(plot.x);
    fits_down(y).then_some(Point::new(x, y))
}

/// Paints a Pine table; for a scrollable one returns its outline and the largest scroll offset.
fn draw_table(
    frame: &mut PaintInputs,
    table: &DrawTable,
    plot: Rectangle,
    offset: usize,
    collapsed: bool,
    links: &mut Vec<(Rectangle, i64, String)>,
    toggle: &mut Option<Rectangle>,
    outline_at: &mut Option<Rectangle>,
    beside: Option<Rectangle>,
) -> Option<(Rectangle, usize)> {
    if table.cells.is_empty() {
        return None;
    }
    // Leave the chart legend alone. Fit a short pane by reducing the visible log window,
    // never the retained rows or the user's saved preference.
    let mut archive = crate::gold_history::decorate(table)
        .or_else(|| crate::gold_history::is_log(table).then(|| table.clone()));
    let mut plot = plot;
    if let Some(t) = archive.as_mut() {
        if t.position % 3 == 0 && plot.height > 180.0 {
            plot.y += 76.0;
            plot.height -= 76.0;
        }
        if !collapsed {
            let mut heights = vec![0f32; t.rows];
            for cell in &t.cells {
                let size = if cell.size > 0.0 { cell.size } else { 12.0 };
                heights[cell.row] = heights[cell.row].max(text_height(&cell.text, size) + 7.0);
            }
            let budget = (plot.height - 20.0).max(0.0);
            // the equity curve is the first to go in a short pane
            let is_curve = |cell: &DrawCell| cell.text == crate::gold_history::CURVE_CELL;
            if heights.iter().sum::<f32>() > budget
                && let Some(row) = t.cells.iter().find(|cell| is_curve(cell)).map(|c| c.row)
            {
                heights[row] = 0.0;
                t.cells.retain(|cell| !is_curve(cell));
            }
            let fits = t.scroll.is_none() && heights.iter().sum::<f32>() <= budget;
            let last = heights.iter().rposition(|h| *h > 0.0).unwrap_or(0);
            let (first, end, visible) = t.scroll.unwrap_or((1, last, last));
            let fixed: f32 = heights
                .iter()
                .enumerate()
                .filter(|(r, _)| *r < first || *r > end)
                .map(|(_, h)| *h)
                .sum();
            let line = heights.iter().copied().fold(1f32, f32::max);
            let room = ((budget - fixed) / line).floor() as usize;
            if fits {
                // all of it shows
            } else if last > 0 && room < 3 {
                // Short split panes: scroll the summaries and trades together.
                let fit = ((budget - heights[0]) / line).floor() as usize;
                t.scroll = Some((1, last, fit.max(1)));
            } else if room < visible {
                t.scroll = Some((first, end, room));
            }
        }
    }
    let table = archive.as_ref().unwrap_or(table);
    // scrollable body rows: only `visible` of them, from the scroll offset
    let body = table.scroll.map(|(first, last, visible)| {
        let last = last.min(table.rows.saturating_sub(1));
        // the last row of the body that has a cell
        let used = table
            .cells
            .iter()
            .filter(|c| c.row >= first && c.row <= last)
            .map(|c| c.row)
            .max()
            .unwrap_or(first);
        let count = used + 1 - first;
        let max = count.saturating_sub(visible);
        let start = first + offset.min(max);
        (first, used, start, start + visible.min(count), max)
    });
    let hidden = |r: usize| {
        (collapsed && table.collapse.iter().any(|(a, b)| r >= *a && r <= *b))
            || body.is_some_and(|(first, used, start, end, _)| {
                r >= first && r <= used && (r < start || r >= end)
            })
    };
    let pad_x = 6.0;
    let mut widths = vec![0f32; table.columns];
    let mut heights = vec![0f32; table.rows];
    for cell in &table.cells {
        let size = if cell.size > 0.0 { cell.size } else { 12.0 };
        let w = if cell.width > 0.0 {
            plot.width * cell.width / 100.0
        } else {
            text_width(&cell.text, size, cell.mono) + 2.0 * pad_x
        };
        let h = if cell.height > 0.0 {
            plot.height * cell.height / 100.0
        } else {
            text_height(&cell.text, size) + 7.0
        };
        if cell.columns == 1 {
            widths[cell.column] = widths[cell.column].max(w);
        }
        if cell.rows == 1 && !hidden(cell.row) {
            heights[cell.row] = heights[cell.row].max(h);
        }
    }
    // a merged cell's text needs room across the columns it spans: they widen evenly
    for cell in table
        .cells
        .iter()
        .filter(|cell| cell.columns > 1 && cell.width <= 0.0)
    {
        let size = if cell.size > 0.0 { cell.size } else { 12.0 };
        let need = text_width(&cell.text, size, cell.mono) + 2.0 * pad_x;
        let end = (cell.column + cell.columns).min(table.columns);
        let have: f32 = widths[cell.column..end].iter().sum();
        if need > have && end > cell.column {
            let extra = (need - have) / (end - cell.column) as f32;
            for w in &mut widths[cell.column..end] {
                *w += extra;
            }
        }
    }
    let total_w: f32 = widths.iter().sum();
    let total_h: f32 = heights.iter().sum();
    if total_w <= 0.0 || total_h <= 0.0 {
        return None;
    }
    let margin = 8.0;
    let x0 = match table.position % 3 {
        0 => plot.x + margin,
        1 => plot.x + (plot.width - total_w) / 2.0,
        _ => plot.x + plot.width - total_w - margin,
    };
    let y0 = match table.position / 3 {
        0 => plot.y + margin,
        1 => plot.y + (plot.height - total_h) / 2.0,
        _ => plot.y + plot.height - total_h - margin,
    };
    let (x0, y0) = match beside {
        Some(other) => {
            let size = Size::new(total_w, total_h);
            match place_beside(other, size, plot, table.position / 3 == 0) {
                Some(at) => (at.x, at.y),
                // no room for all of it: its title above the other table opens nothing
                None if !collapsed => {
                    return draw_table(
                        frame, table, plot, 0, true, links, toggle, outline_at, beside,
                    );
                }
                None => (other.x, (other.y - margin - total_h).max(plot.y)),
            }
        }
        None => (x0, y0),
    };
    *outline_at = Some(Rectangle::new(
        Point::new(x0, y0),
        Size::new(total_w, total_h),
    ));
    let outline = canvas::Path::rounded_rectangle(
        Point::new(x0, y0),
        Size::new(total_w, total_h),
        6.0.into(),
    );
    if let Some(bg) = table.bg {
        frame.fill(&outline, resolve_indicator_color(bg));
    }
    let col_x = |c: usize| x0 + widths[..c].iter().sum::<f32>();
    let row_y = |r: usize| y0 + heights[..r].iter().sum::<f32>();
    for cell in &table.cells {
        if hidden(cell.row) {
            continue;
        }
        let x = col_x(cell.column);
        let y = row_y(cell.row);
        let w = col_x((cell.column + cell.columns).min(table.columns)) - x;
        let h = row_y((cell.row + cell.rows).min(table.rows)) - y;
        // a linked cell makes its whole row clickable
        if let Some((time, group)) = &cell.link {
            links.push((
                Rectangle::new(Point::new(x0, y), Size::new(total_w, h)),
                *time,
                group.clone(),
            ));
        }
        if let Some(bg) = cell.bg {
            frame.fill_rectangle(
                Point::new(x, y),
                Size::new(w, h),
                resolve_indicator_color(bg),
            );
        }
        if let Some(border) = table.border_color
            && table.border_width > 0.0
        {
            frame.stroke(
                &canvas::Path::rectangle(Point::new(x, y), Size::new(w, h)),
                indicator_line_stroke(
                    table.border_width,
                    LineStrokeStyle::Solid,
                    resolve_indicator_color(border),
                ),
            );
        }
        if cell.text.is_empty() {
            continue;
        }
        if cell.text == crate::gold_history::CURVE_CELL {
            if let Some(curve) = crate::gold_history::curve() {
                let area = Rectangle::new(Point::new(x, y), Size::new(w, h));
                draw_equity(frame, &curve, area);
            }
            continue;
        }
        let size = if cell.size > 0.0 { cell.size } else { 12.0 };
        let (tx, align) = match cell.halign {
            DrawAlign::Left => (x + pad_x, iced::Alignment::Start),
            DrawAlign::Right => (x + w - pad_x, iced::Alignment::End),
            _ => (x + w / 2.0, iced::Alignment::Center),
        };
        frame.fill_text(canvas::Text {
            content: cell.text.clone(),
            position: Point::new(tx, y + h / 2.0),
            color: cell
                .text_color
                .map_or(iced::Color::BLACK, resolve_indicator_color),
            size: size.into(),
            font: if cell.mono { style::MONO } else { style::UI },
            align_x: align.into(),
            align_y: iced::Alignment::Center.into(),
            ..Default::default()
        });
    }
    if let Some(frame_color) = table.frame_color
        && table.frame_width > 0.0
    {
        frame.stroke(
            &outline,
            indicator_line_stroke(
                table.frame_width,
                LineStrokeStyle::Solid,
                resolve_indicator_color(frame_color),
            ),
        );
    }
    // a collapsible table: its top rows open / close it, marked by a small arrow on the right
    if !table.collapse.is_empty() {
        // only the title row toggles: the rows below it may be links
        let first_h = heights.first().copied().unwrap_or(0.0);
        *toggle = Some(Rectangle::new(
            Point::new(x0, y0),
            Size::new(total_w, first_h),
        ));
        frame.fill_text(canvas::Text {
            content: if collapsed {
                "▸".to_owned()
            } else {
                "▾".to_owned()
            },
            position: Point::new(x0 + total_w - 7.0, y0 + first_h / 2.0),
            color: iced::Color::from_rgba8(170, 178, 195, 0.9),
            size: 11.0.into(),
            font: style::UI,
            align_x: iced::Alignment::Center.into(),
            align_y: iced::Alignment::Center.into(),
            ..Default::default()
        });
    }
    if collapsed {
        return None;
    }
    // a thin scroll bar beside the scrolling rows
    let (first, used, start, end, max) = body?;
    if max > 0 {
        let top = row_y(first);
        let bottom = row_y(used + 1);
        let span = (bottom - top).max(1.0);
        let count = (used + 1 - first) as f32;
        let bar_h = (span * (end - start) as f32 / count).max(8.0);
        let bar_y = top + (span - bar_h) * (start - first) as f32 / max as f32;
        frame.fill_rectangle(
            Point::new(x0 + total_w - 4.0, bar_y),
            Size::new(3.0, bar_h),
            iced::Color::from_rgba8(150, 160, 180, 0.55),
        );
    }
    Some((
        Rectangle {
            x: x0,
            y: y0,
            width: total_w,
            height: total_h,
        },
        max,
    ))
}

/// Gold Plans' net R trade by trade, its deepest fall in red.
fn draw_equity(frame: &mut PaintInputs, curve: &crate::gold_history::Curve, area: Rectangle) {
    const TEXT_PX: f32 = 10.0;
    let nets = || curve.points.iter().map(|(_, net)| *net);
    let (low, high) = nets().fold((0.0_f64, 0.0_f64), |(l, h), v| (l.min(v), h.max(v)));
    let last = curve.points.last().map_or(1, |(at, _)| *at).max(1);
    let plot = Rectangle::new(
        Point::new(area.x + 8.0, area.y + TEXT_PX + 8.0),
        Size::new(area.width - 64.0, area.height - TEXT_PX - 14.0),
    );
    if plot.width < 40.0 || plot.height < 12.0 || high <= low {
        return;
    }
    let at = |(trade, net): (usize, f64)| {
        Point::new(
            plot.x + plot.width * (trade as f64 / last as f64) as f32,
            plot.y + plot.height * ((high - net) / (high - low)) as f32,
        )
    };
    let line = |points: &mut dyn Iterator<Item = (usize, f64)>| {
        canvas::Path::new(|path| {
            for (n, point) in points.enumerate() {
                if n == 0 {
                    path.move_to(at(point));
                } else {
                    path.line_to(at(point));
                }
            }
        })
    };
    let dim = iced::Color::from_rgb8(140, 149, 167);
    let red = iced::Color::from_rgb8(255, 129, 136);
    frame.stroke(
        &line(&mut [(0, 0.0), (last, 0.0)].into_iter()),
        indicator_line_stroke(1.0, LineStrokeStyle::Solid, dim.scale_alpha(0.35)),
    );
    frame.stroke(
        &line(&mut curve.points.iter().copied()),
        indicator_line_stroke(
            1.5,
            LineStrokeStyle::Solid,
            iced::Color::from_rgb8(76, 211, 187),
        ),
    );
    let (top, bottom) = curve.fall;
    frame.stroke(
        &line(
            &mut curve
                .points
                .iter()
                .copied()
                .filter(|(trade, _)| (top..=bottom).contains(trade)),
        ),
        indicator_line_stroke(1.5, LineStrokeStyle::Solid, red),
    );
    let mut text = |content: String, position: Point, color, align_y: iced::Alignment| {
        frame.fill_text(canvas::Text {
            content,
            position,
            color,
            size: TEXT_PX.into(),
            font: style::UI,
            align_y: align_y.into(),
            ..Default::default()
        });
    };
    text(
        "Net R of all plans, trade by trade  ·  deepest fall in red".to_owned(),
        Point::new(area.x + 8.0, area.y + 4.0),
        dim,
        iced::Alignment::Start,
    );
    if let Some(&end) = curve.points.last() {
        text(
            format!("{:+.1}R", end.1),
            Point::new(plot.x + plot.width + 6.0, at(end).y),
            iced::Color::from_rgb8(223, 228, 238),
            iced::Alignment::Center,
        );
    }
}

#[cfg(test)]
mod placement_tests {
    use super::*;

    const PLOT: Rectangle = Rectangle {
        x: 0.0,
        y: 0.0,
        width: 1500.0,
        height: 900.0,
    };

    fn rect(x: f32, y: f32, width: f32, height: f32) -> Rectangle {
        Rectangle::new(Point::new(x, y), Size::new(width, height))
    }

    #[test]
    fn the_record_stands_beside_the_log_and_above_it_in_a_narrow_chart() {
        let size = Size::new(600.0, 250.0);
        let left = rect(8.0, 552.0, 640.0, 340.0);
        assert_eq!(
            place_beside(left, size, PLOT, false),
            Some(Point::new(656.0, 642.0))
        );
        let right = rect(852.0, 552.0, 640.0, 340.0);
        assert_eq!(
            place_beside(right, size, PLOT, false),
            Some(Point::new(244.0, 642.0))
        );
        let narrow = Rectangle {
            width: 800.0,
            ..PLOT
        };
        assert_eq!(
            place_beside(left, size, narrow, false),
            Some(Point::new(8.0, 294.0))
        );
        let low = rect(8.0, 100.0, 640.0, 340.0);
        assert_eq!(place_beside(low, size, narrow, false), None);
    }

    #[test]
    fn a_tooltip_is_centred_below_its_label() {
        let size = Size::new(200.0, 80.0);
        let at = |label| tooltip_at(label, size, PLOT);
        assert_eq!(
            at(rect(700.0, 400.0, 100.0, 30.0)),
            Point::new(650.0, 440.0)
        );
        // at the edges it stays inside, at the bottom it goes above
        assert_eq!(at(rect(10.0, 400.0, 100.0, 30.0)).x, 0.0);
        assert_eq!(at(rect(700.0, 850.0, 100.0, 30.0)).y, 760.0);
    }
}

#[cfg(test)]
mod place_tests {
    use super::*;

    #[test]
    fn a_click_does_not_reach_the_table_of_another_chart() {
        // far from what other tests may paint
        let at = Point::new(-5000.0, -5000.0);
        let rect = Rectangle::new(Point::new(-5010.0, -5010.0), Size::new(20.0, 20.0));
        let id = PanelValueId::default_for(&"core.gold-plans-flow".parse().unwrap());
        let (plans, other) = (ChartPlaces::default(), ChartPlaces::default());
        plans.enter();
        let owner = (CHART.get(), id);
        TABLE_LINKS
            .lock()
            .unwrap()
            .push((rect, owner, -126.0, String::new()));
        TABLE_TOGGLES.lock().unwrap().push((rect, owner, 0, false));
        TABLE_HITS.lock().unwrap().push((rect, owner, 0, 5));
        assert!(table_link_at(at) && table_toggle_at(at));
        assert_eq!(click_table_link(at), Some(-126.0));

        // another tab, the same spot: the chart stays where it is
        other.enter();
        assert!(!table_link_at(at) && !table_toggle_at(at));
        assert_eq!(click_table_link(at), None);
        assert!(!click_table_toggle(at) && !scroll_table_at(at, 1));

        // the first chart paints again without the table, or leaves the screen
        plans.enter();
        assert_eq!(click_table_link(at), Some(-126.0));
        plans.clear();
        assert_eq!(click_table_link(at), None);
        TABLE_LINKS
            .lock()
            .unwrap()
            .push((rect, owner, -126.0, String::new()));
        drop(plans);
        assert!(TABLE_LINKS.lock().unwrap().iter().all(|l| l.1 != owner));
    }
}
