//! Paints Pine drawings: line / label / box / polyline / linefill / table.

use super::marks::{MarkRenderer, indicator_line_stroke};
use super::{PaintInputs, resolve_indicator_color};
use crate::style;
use crate::widget::chart::kline::composition::PanelValueId;
use data::chart::kline::LineStrokeStyle;
use data::chart::kline::series::KlineSeries;
use iced::widget::canvas;
use iced::{Point, Rectangle, Size};
use indicator_engine::{DrawAlign, DrawDash, DrawLabel, DrawTable, DrawX, LabelAnchor, LabelStyle};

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

    pub fn draw_pine_drawings(
        &self,
        frame: &mut PaintInputs,
        value_id: PanelValueId,
        plot: Rectangle,
        map_y: impl Fn(f64) -> Option<f32>,
    ) {
        let Some((set, shift)) = self.indicators.indicator_drawings(value_id) else {
            return;
        };
        let Some(series) = self.indicators.series.first() else {
            return;
        };
        let _alpha = super::AlphaScope::percent(self.indicators.indicator_opacity(value_id));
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
        let xmap = XMap {
            renderer: self,
            series,
            count,
            shift,
            interval,
        };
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

        for b in &set.boxes {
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

        for label in &set.labels {
            let Some(x) = xmap.x(label.x) else { continue };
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
            let Some(y) = y else { continue };
            self.draw_pine_label(frame, label, Point::new(x, y));
        }

        for table in &set.tables {
            draw_table(frame, table, plot);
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

fn draw_table(frame: &mut PaintInputs, table: &DrawTable, plot: Rectangle) {
    if table.cells.is_empty() {
        return;
    }
    let pad_x = 5.0;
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
            text_height(&cell.text, size) + 4.0
        };
        if cell.columns == 1 {
            widths[cell.column] = widths[cell.column].max(w);
        }
        if cell.rows == 1 {
            heights[cell.row] = heights[cell.row].max(h);
        }
    }
    let total_w: f32 = widths.iter().sum();
    let total_h: f32 = heights.iter().sum();
    if total_w <= 0.0 || total_h <= 0.0 {
        return;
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
    if let Some(bg) = table.bg {
        frame.fill_rectangle(
            Point::new(x0, y0),
            Size::new(total_w, total_h),
            resolve_indicator_color(bg),
        );
    }
    let col_x = |c: usize| x0 + widths[..c].iter().sum::<f32>();
    let row_y = |r: usize| y0 + heights[..r].iter().sum::<f32>();
    for cell in &table.cells {
        let x = col_x(cell.column);
        let y = row_y(cell.row);
        let w = col_x((cell.column + cell.columns).min(table.columns)) - x;
        let h = row_y((cell.row + cell.rows).min(table.rows)) - y;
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
            &canvas::Path::rectangle(Point::new(x0, y0), Size::new(total_w, total_h)),
            indicator_line_stroke(
                table.frame_width,
                LineStrokeStyle::Solid,
                resolve_indicator_color(frame_color),
            ),
        );
    }
}
