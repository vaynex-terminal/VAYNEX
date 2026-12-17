//! Pine drawing objects and the snapshot the host paints.

use super::objects::{Heap, Obj};
use crate::frame::{
    DrawAlign, DrawBox, DrawCell, DrawDash, DrawLabel, DrawLine, DrawPolyline, DrawTable, DrawX,
    DrawingSet, LabelAnchor, LabelStyle,
};
use crate::scene::Color;
use std::collections::VecDeque;

#[derive(Debug, Clone)]
pub struct LineObj {
    pub x1: i64,
    pub y1: f64,
    pub x2: i64,
    pub y2: f64,
    pub xtime: bool,
    pub extend: u8,
    pub color: Option<u32>,
    pub style: u8,
    pub width: f32,
    pub group: String,
    pub deleted: bool,
}

#[derive(Debug, Clone)]
pub struct LabelObj {
    pub x: i64,
    pub y: f64,
    pub xtime: bool,
    pub anchor: LabelAnchor,
    pub text: String,
    pub style: LabelStyle,
    pub color: Option<u32>,
    pub text_color: Option<u32>,
    pub size: f32,
    pub align: DrawAlign,
    pub mono: bool,
    pub tooltip: String,
    pub group: String,
    pub deleted: bool,
}

#[derive(Debug, Clone)]
pub struct BoxObj {
    pub left: i64,
    pub top: f64,
    pub right: i64,
    pub bottom: f64,
    pub xtime: bool,
    pub border: Option<u32>,
    pub border_width: f32,
    pub border_style: u8,
    pub extend: u8,
    pub bg: Option<u32>,
    pub text: String,
    pub text_size: f32,
    pub text_color: Option<u32>,
    pub halign: DrawAlign,
    pub valign: DrawAlign,
    pub mono: bool,
    pub group: String,
    pub deleted: bool,
}

#[derive(Debug, Clone)]
pub struct PolylineObj {
    pub points: Vec<(i64, f64)>,
    pub xtime: bool,
    pub closed: bool,
    pub color: Option<u32>,
    pub fill: Option<u32>,
    pub style: u8,
    pub width: f32,
    pub deleted: bool,
}

#[derive(Debug, Clone)]
pub struct LinefillObj {
    pub line1: u32,
    pub line2: u32,
    pub color: Option<u32>,
    pub deleted: bool,
}

#[derive(Debug, Clone, Default)]
pub struct CellObj {
    pub text: String,
    pub width: f32,
    pub height: f32,
    pub text_color: Option<u32>,
    pub halign: DrawAlign,
    pub valign: DrawAlign,
    pub size: f32,
    pub bg: Option<u32>,
    pub mono: bool,
    pub tooltip: String,
    /// VAYNEX `table.cell_set_link`: a click on the row moves the chart to this time and
    /// opens this group.
    pub link: Option<(i64, String)>,
}

#[derive(Debug, Clone)]
pub struct TableObj {
    pub position: u8,
    pub columns: usize,
    pub rows: usize,
    pub bg: Option<u32>,
    pub frame_color: Option<u32>,
    pub frame_width: f32,
    pub border_color: Option<u32>,
    pub border_width: f32,
    pub cells: Vec<Option<CellObj>>,
    pub merges: Vec<(usize, usize, usize, usize)>,
    pub scroll: Option<(usize, usize, usize)>,
    pub collapse: Vec<(usize, usize)>,
    pub deleted: bool,
}

/// Live drawings in creation order, and Pine's per-kind maximum counts.
#[derive(Debug, Clone)]
pub struct DrawState {
    pub lines: VecDeque<u32>,
    pub labels: VecDeque<u32>,
    pub boxes: VecDeque<u32>,
    pub polylines: VecDeque<u32>,
    pub linefills: VecDeque<u32>,
    pub tables: Vec<u32>,
    pub max_lines: usize,
    pub max_labels: usize,
    pub max_boxes: usize,
    pub max_polylines: usize,
    /// Something changed since the last snapshot.
    pub dirty: bool,
}

impl DrawState {
    pub fn new(
        max_lines: usize,
        max_labels: usize,
        max_boxes: usize,
        max_polylines: usize,
    ) -> Self {
        Self {
            lines: VecDeque::new(),
            labels: VecDeque::new(),
            boxes: VecDeque::new(),
            polylines: VecDeque::new(),
            linefills: VecDeque::new(),
            tables: Vec::new(),
            max_lines,
            max_labels,
            max_boxes,
            max_polylines,
            dirty: false,
        }
    }

    /// Ids of every live drawing (garbage-collection roots).
    pub fn roots(&self) -> impl Iterator<Item = u32> + '_ {
        self.lines
            .iter()
            .chain(&self.labels)
            .chain(&self.boxes)
            .chain(&self.polylines)
            .chain(&self.linefills)
            .chain(&self.tables)
            .copied()
    }

    /// Register a new drawing; beyond the maximum the oldest of its kind is deleted, as in Pine.
    pub fn register(&mut self, heap: &mut Heap, id: u32) {
        self.dirty = true;
        let (list, max) = match heap.get(id) {
            Some(Obj::Line(_)) => (&mut self.lines, self.max_lines),
            Some(Obj::Label(_)) => (&mut self.labels, self.max_labels),
            Some(Obj::Box(_)) => (&mut self.boxes, self.max_boxes),
            Some(Obj::Polyline(_)) => (&mut self.polylines, self.max_polylines),
            Some(Obj::Linefill(_)) => (&mut self.linefills, self.max_lines),
            Some(Obj::Table(_)) => {
                self.tables.push(id);
                return;
            }
            _ => return,
        };
        list.push_back(id);
        while list.len() > max {
            if let Some(old) = list.pop_front() {
                mark_deleted(heap, old);
            }
        }
    }

    pub fn delete(&mut self, heap: &mut Heap, id: u32) {
        if !is_live(heap, id) {
            return;
        }
        mark_deleted(heap, id);
        self.dirty = true;
        for list in [
            &mut self.lines,
            &mut self.labels,
            &mut self.boxes,
            &mut self.polylines,
            &mut self.linefills,
        ] {
            if let Some(position) = list.iter().position(|x| *x == id) {
                list.remove(position);
                return;
            }
        }
        self.tables.retain(|x| *x != id);
    }

    pub fn snapshot(&self, heap: &Heap) -> DrawingSet {
        let mut set = DrawingSet::default();
        for id in &self.lines {
            if let Some(Obj::Line(line)) = heap.get(*id)
                && let Some(color) = line.color.filter(|c| c >> 24 != 0)
            {
                let (dash, arrow_start, arrow_end) = dash_of(line.style);
                set.lines.push(DrawLine {
                    x1: DrawX {
                        value: line.x1,
                        time: line.xtime,
                    },
                    y1: line.y1,
                    x2: DrawX {
                        value: line.x2,
                        time: line.xtime,
                    },
                    y2: line.y2,
                    extend_left: line.extend & 1 != 0,
                    extend_right: line.extend & 2 != 0,
                    color: Color(color),
                    dash,
                    arrow_start,
                    arrow_end,
                    width: line.width,
                    group: line.group.clone(),
                });
            }
        }
        for id in &self.linefills {
            if let Some(Obj::Linefill(fill)) = heap.get(*id)
                && let Some(color) = fill.color.filter(|c| c >> 24 != 0)
                && let (Some(Obj::Line(a)), Some(Obj::Line(b))) =
                    (heap.get(fill.line1), heap.get(fill.line2))
                && !a.deleted
                && !b.deleted
            {
                set.polylines.push(DrawPolyline {
                    points: vec![
                        (
                            DrawX {
                                value: a.x1,
                                time: a.xtime,
                            },
                            a.y1,
                        ),
                        (
                            DrawX {
                                value: a.x2,
                                time: a.xtime,
                            },
                            a.y2,
                        ),
                        (
                            DrawX {
                                value: b.x2,
                                time: b.xtime,
                            },
                            b.y2,
                        ),
                        (
                            DrawX {
                                value: b.x1,
                                time: b.xtime,
                            },
                            b.y1,
                        ),
                    ],
                    closed: true,
                    color: None,
                    fill: Some(Color(color)),
                    dash: DrawDash::Solid,
                    width: 0.0,
                });
            }
        }
        for id in &self.boxes {
            if let Some(Obj::Box(b)) = heap.get(*id) {
                set.boxes.push(DrawBox {
                    left: DrawX {
                        value: b.left,
                        time: b.xtime,
                    },
                    top: b.top,
                    right: DrawX {
                        value: b.right,
                        time: b.xtime,
                    },
                    bottom: b.bottom,
                    border: b
                        .border
                        .filter(|c| c >> 24 != 0 && b.border_width > 0.0)
                        .map(Color),
                    border_width: b.border_width,
                    border_dash: dash_of(b.border_style).0,
                    extend_left: b.extend & 1 != 0,
                    extend_right: b.extend & 2 != 0,
                    bg: b.bg.filter(|c| c >> 24 != 0).map(Color),
                    text: b.text.clone(),
                    text_color: b.text_color.map(Color),
                    text_size: b.text_size,
                    halign: b.halign,
                    valign: b.valign,
                    mono: b.mono,
                    group: b.group.clone(),
                });
            }
        }
        for id in &self.polylines {
            if let Some(Obj::Polyline(p)) = heap.get(*id) {
                set.polylines.push(DrawPolyline {
                    points: p
                        .points
                        .iter()
                        .map(|(x, y)| {
                            (
                                DrawX {
                                    value: *x,
                                    time: p.xtime,
                                },
                                *y,
                            )
                        })
                        .collect(),
                    closed: p.closed,
                    color: p.color.filter(|c| c >> 24 != 0).map(Color),
                    fill: p.fill.filter(|c| c >> 24 != 0).map(Color),
                    dash: dash_of(p.style).0,
                    width: p.width,
                });
            }
        }
        for id in &self.labels {
            if let Some(Obj::Label(l)) = heap.get(*id) {
                set.labels.push(DrawLabel {
                    x: DrawX {
                        value: l.x,
                        time: l.xtime,
                    },
                    y: l.y,
                    anchor: l.anchor,
                    text: l.text.clone(),
                    style: l.style,
                    bg: l.color.filter(|c| c >> 24 != 0).map(Color),
                    text_color: l.text_color.map(Color),
                    size: l.size,
                    align: l.align,
                    mono: l.mono,
                    tooltip: l.tooltip.clone(),
                    group: l.group.clone(),
                });
            }
        }
        for id in &self.tables {
            if let Some(Obj::Table(t)) = heap.get(*id) {
                let mut cells = Vec::new();
                for row in 0..t.rows {
                    for column in 0..t.columns {
                        let Some(Some(cell)) = t.cells.get(row * t.columns + column) else {
                            continue;
                        };
                        let (columns, rows) = t
                            .merges
                            .iter()
                            .find(|(c0, r0, _, _)| *c0 == column && *r0 == row)
                            .map_or((1, 1), |(c0, r0, c1, r1)| (c1 - c0 + 1, r1 - r0 + 1));
                        cells.push(DrawCell {
                            column,
                            row,
                            columns,
                            rows,
                            text: cell.text.clone(),
                            text_color: cell.text_color.map(Color),
                            bg: cell.bg.filter(|c| c >> 24 != 0).map(Color),
                            size: cell.size,
                            halign: cell.halign,
                            valign: cell.valign,
                            mono: cell.mono,
                            width: cell.width,
                            height: cell.height,
                            link: cell.link.clone(),
                        });
                    }
                }
                set.tables.push(DrawTable {
                    position: t.position,
                    columns: t.columns,
                    rows: t.rows,
                    bg: t.bg.filter(|c| c >> 24 != 0).map(Color),
                    frame_color: t.frame_color.filter(|c| c >> 24 != 0).map(Color),
                    frame_width: t.frame_width,
                    border_color: t.border_color.filter(|c| c >> 24 != 0).map(Color),
                    border_width: t.border_width,
                    cells,
                    scroll: t.scroll,
                    collapse: t.collapse.clone(),
                });
            }
        }
        set
    }
}

pub fn is_live(heap: &Heap, id: u32) -> bool {
    match heap.get(id) {
        Some(Obj::Line(o)) => !o.deleted,
        Some(Obj::Label(o)) => !o.deleted,
        Some(Obj::Box(o)) => !o.deleted,
        Some(Obj::Polyline(o)) => !o.deleted,
        Some(Obj::Linefill(o)) => !o.deleted,
        Some(Obj::Table(o)) => !o.deleted,
        _ => false,
    }
}

fn mark_deleted(heap: &mut Heap, id: u32) {
    match heap.get_mut(id) {
        Some(Obj::Line(o)) => o.deleted = true,
        Some(Obj::Label(o)) => o.deleted = true,
        Some(Obj::Box(o)) => o.deleted = true,
        Some(Obj::Polyline(o)) => o.deleted = true,
        Some(Obj::Linefill(o)) => o.deleted = true,
        Some(Obj::Table(o)) => o.deleted = true,
        _ => {}
    }
}

/// line styles: 0 solid, 1 dotted, 2 dashed, 3 arrow_left, 4 arrow_right, 5 arrow_both.
fn dash_of(style: u8) -> (DrawDash, bool, bool) {
    match style {
        1 => (DrawDash::Dotted, false, false),
        2 => (DrawDash::Dashed, false, false),
        3 => (DrawDash::Solid, true, false),
        4 => (DrawDash::Solid, false, true),
        5 => (DrawDash::Solid, true, true),
        _ => (DrawDash::Solid, false, false),
    }
}

pub fn line_style(name: &str) -> u8 {
    match name {
        "line.style_dotted" | "hline.style_dotted" | "plot.linestyle_dotted" => 1,
        "line.style_dashed" | "hline.style_dashed" | "plot.linestyle_dashed" => 2,
        "line.style_arrow_left" => 3,
        "line.style_arrow_right" => 4,
        "line.style_arrow_both" => 5,
        _ => 0,
    }
}

pub fn extend_of(name: &str) -> u8 {
    match name {
        "extend.left" => 1,
        "extend.right" => 2,
        "extend.both" => 3,
        _ => 0,
    }
}

/// Text height in px for `size.*` (0 = auto).
pub fn text_size(name: &str) -> f32 {
    match name {
        "size.auto" => 0.0,
        "size.tiny" => 8.0,
        "size.small" => 10.0,
        "size.large" => 16.0,
        "size.huge" => 22.0,
        _ => 12.0,
    }
}

pub fn align_of(name: &str) -> DrawAlign {
    match name {
        "text.align_left" => DrawAlign::Left,
        "text.align_right" => DrawAlign::Right,
        "text.align_top" => DrawAlign::Top,
        "text.align_bottom" => DrawAlign::Bottom,
        _ => DrawAlign::Center,
    }
}

pub fn position_of(name: &str) -> u8 {
    match name {
        "position.top_left" => 0,
        "position.top_center" => 1,
        "position.top_right" => 2,
        "position.middle_left" => 3,
        "position.middle_center" => 4,
        "position.middle_right" => 5,
        "position.bottom_left" => 6,
        "position.bottom_center" => 7,
        _ => 8,
    }
}

pub fn label_style(name: &str) -> LabelStyle {
    match name {
        "label.style_none" => LabelStyle::None,
        "label.style_xcross" => LabelStyle::XCross,
        "label.style_cross" => LabelStyle::Cross,
        "label.style_triangleup" => LabelStyle::TriangleUp,
        "label.style_triangledown" => LabelStyle::TriangleDown,
        "label.style_flag" => LabelStyle::Flag,
        "label.style_circle" => LabelStyle::Circle,
        "label.style_arrowup" => LabelStyle::ArrowUp,
        "label.style_arrowdown" => LabelStyle::ArrowDown,
        "label.style_label_up" => LabelStyle::LabelUp,
        "label.style_label_left" => LabelStyle::LabelLeft,
        "label.style_label_right" => LabelStyle::LabelRight,
        "label.style_label_lower_left" => LabelStyle::LabelLowerLeft,
        "label.style_label_lower_right" => LabelStyle::LabelLowerRight,
        "label.style_label_upper_left" => LabelStyle::LabelUpperLeft,
        "label.style_label_upper_right" => LabelStyle::LabelUpperRight,
        "label.style_label_center" => LabelStyle::LabelCenter,
        "label.style_square" => LabelStyle::Square,
        "label.style_diamond" => LabelStyle::Diamond,
        "label.style_text_outline" => LabelStyle::TextOutline,
        _ => LabelStyle::LabelDown,
    }
}

pub fn anchor_of(name: &str) -> LabelAnchor {
    match name {
        "yloc.abovebar" => LabelAnchor::AboveBar,
        "yloc.belowbar" => LabelAnchor::BelowBar,
        _ => LabelAnchor::Price,
    }
}
