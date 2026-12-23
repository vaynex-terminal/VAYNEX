//! Names on the chart (candle patterns, order-flow reads, big trades): every indicator asks for
//! a label here and one pass places them all, so a name never covers a candle, the legend, a
//! panel or another name. A name sits beyond the candles around it, over a high or under a low,
//! joined to its candle by a thin line when it had to move; where there is no room near the
//! candle the mark stays and the name shows on mouse-over.

use super::painting::PaintInputs;
use crate::style;
use iced::widget::canvas;
use iced::{Color, Point, Rectangle, Size};

/// How far a name may sit from its candle's extreme (px): the order-flow reads and big trades,
/// and the many (candle patterns), which stay right at their candle or show on mouse-over.
pub(super) const FAR: f32 = 46.0;
pub(super) const NEAR: f32 = 21.0;
const GAP: f32 = 3.0;

/// A name asked for a candle.
#[derive(Debug, Clone)]
pub struct Request {
    /// The candle's centre, and the point the name belongs to (its mark's far end).
    pub x: f32,
    pub y: f32,
    pub below: bool,
    pub text: String,
    pub color: Color,
    pub size: f32,
    pub reach: f32,
    /// Placed first when lower; the newest candle first among equals.
    pub rank: u8,
}

/// What the mouse-over shows for an area of the chart.
#[derive(Debug, Clone)]
pub struct Tip {
    pub area: Rectangle,
    pub lines: Vec<(String, Color)>,
}

thread_local! {
    /// Names asked for by the plot layers of the current paint (taken into the widget state).
    pub(super) static REQUESTS: std::cell::RefCell<(Vec<Request>, Vec<Tip>)> =
        const { std::cell::RefCell::new((Vec::new(), Vec::new())) };
}

pub(super) fn ask(request: Request) {
    REQUESTS.with(|r| r.borrow_mut().0.push(request));
}

pub(super) fn tip(tip: Tip) {
    REQUESTS.with(|r| r.borrow_mut().1.push(tip));
}

pub(super) fn take() -> (Vec<Request>, Vec<Tip>) {
    REQUESTS.with(|r| std::mem::take(&mut *r.borrow_mut()))
}

pub(super) fn text_width(text: &str, size: f32) -> f32 {
    text.chars().count() as f32 * size * 0.6
}

/// What a name must not cover: the candles, by pixel column, and the boxes already there.
pub(super) struct Room {
    area: Rectangle,
    /// Per pixel column: the top and the bottom of the candles in it.
    columns: Vec<(f32, f32)>,
    taken: Vec<Rectangle>,
}

impl Room {
    /// `candles`: centre x, y of the high, y of the low.
    pub(super) fn new(
        area: Rectangle,
        candles: impl Iterator<Item = (f32, f32, f32)>,
        half: f32,
    ) -> Self {
        let mut columns = vec![(f32::MAX, f32::MIN); area.width.max(0.0).ceil() as usize];
        for (x, high, low) in candles {
            let from = (x - half - area.x).floor().max(0.0) as usize;
            let to = ((x + half - area.x).ceil().max(0.0) as usize).min(columns.len());
            for column in columns.get_mut(from..to).into_iter().flatten() {
                column.0 = column.0.min(high);
                column.1 = column.1.max(low);
            }
        }
        Self {
            area,
            columns,
            taken: Vec::new(),
        }
    }

    pub(super) fn take(&mut self, rect: Rectangle) {
        self.taken.push(rect);
    }

    /// The highest top and the lowest bottom of the candles between two x.
    fn candles_between(&self, left: f32, right: f32) -> (f32, f32) {
        let from = (left - self.area.x).floor().max(0.0) as usize;
        let to = ((right - self.area.x).ceil().max(0.0) as usize).min(self.columns.len());
        self.columns
            .get(from..to)
            .into_iter()
            .flatten()
            .fold((f32::MAX, f32::MIN), |acc, c| {
                (acc.0.min(c.0), acc.1.max(c.1))
            })
    }

    /// A free box of `size` near `(x, y)`, beyond the candles it spans.
    pub(super) fn beside(
        &self,
        x: f32,
        y: f32,
        below: bool,
        size: Size,
        reach: f32,
    ) -> Option<Rectangle> {
        let mut best: Option<(f32, Rectangle)> = None;
        for part in [0.0_f32, -0.22, 0.22, -0.42, 0.42] {
            let left = x - size.width * 0.5 + part * size.width;
            let (top, bottom) = self.candles_between(left - 1.0, left + size.width + 1.0);
            let mut rect = Rectangle::new(
                Point::new(
                    left,
                    if below {
                        (bottom + GAP).max(y + GAP)
                    } else {
                        (top - GAP).min(y - GAP) - size.height
                    },
                ),
                size,
            );
            // past the names already there, away from the candles
            for _ in 0..6 {
                let Some(other) = self.taken.iter().find(|t| t.intersects(&rect)) else {
                    break;
                };
                rect.y = if below {
                    other.y + other.height + 1.0
                } else {
                    other.y - size.height - 1.0
                };
            }
            let away = if below {
                rect.y - y
            } else {
                y - rect.y - size.height
            };
            let inside = rect.x >= self.area.x
                && rect.y >= self.area.y
                && rect.x + rect.width <= self.area.x + self.area.width
                && rect.y + rect.height <= self.area.y + self.area.height;
            if !inside || away > reach || self.taken.iter().any(|t| t.intersects(&rect)) {
                continue;
            }
            let cost = away + part.abs() * size.width * 0.35;
            if best.is_none_or(|(c, _)| cost < c) {
                best = Some((cost, rect));
            }
        }
        best.map(|(_, rect)| rect)
    }
}

/// Places and paints the names; the ones without room are left to their mark's mouse-over.
/// The boxes of the painted ones.
pub(super) fn paint(
    frame: &mut PaintInputs,
    plot: Rectangle,
    room: &mut Room,
    mut requests: Vec<Request>,
) -> Vec<Rectangle> {
    let mut boxes = Vec::new();
    requests.sort_by(|a, b| a.rank.cmp(&b.rank).then(b.x.total_cmp(&a.x)));
    frame.with_clip(plot, |frame| {
        for request in requests {
            let size = Size::new(
                text_width(&request.text, request.size) + 6.0,
                request.size + 4.0,
            );
            let Some(rect) = room.beside(request.x, request.y, request.below, size, request.reach)
            else {
                continue;
            };
            room.take(rect);
            boxes.push(rect);
            let edge = if request.below {
                rect.y
            } else {
                rect.y + rect.height
            };
            if (edge - request.y).abs() > 7.0 {
                let end = request.x.clamp(rect.x + 3.0, rect.x + rect.width - 3.0);
                frame.stroke(
                    &canvas::Path::line(Point::new(request.x, request.y), Point::new(end, edge)),
                    canvas::Stroke::default()
                        .with_color(request.color.scale_alpha(0.45))
                        .with_width(1.0),
                );
            }
            frame.fill_text(canvas::Text {
                content: request.text,
                position: rect.center(),
                color: request.color,
                size: request.size.into(),
                align_x: iced::Alignment::Center.into(),
                align_y: iced::Alignment::Center.into(),
                font: style::MONO,
                ..Default::default()
            });
        }
    });
    boxes
}

/// Test hook: VAYNEX_DEBUG_CURSOR="700,300" shows the mouse-over of that spot of the plot.
pub(super) fn debug_cursor() -> Option<Point> {
    static AT: std::sync::OnceLock<Option<(f32, f32)>> = std::sync::OnceLock::new();
    let at = AT.get_or_init(|| {
        let text = std::env::var("VAYNEX_DEBUG_CURSOR").ok()?;
        let (x, y) = text.split_once(',')?;
        Some((x.trim().parse().ok()?, y.trim().parse().ok()?))
    });
    at.map(|(x, y)| Point::new(x, y))
}

/// The box for the area under the mouse; whether there was one.
pub(super) fn paint_tip(frame: &mut PaintInputs, plot: Rectangle, at: Point, tips: &[Tip]) -> bool {
    const SIZE: f32 = 10.5;
    const ROW: f32 = 16.0;
    // everything said about this spot (two patterns of one candle), once each
    let mut lines: Vec<(String, Color)> = Vec::new();
    for tip in tips.iter().filter(|t| t.area.contains(at)) {
        for line in &tip.lines {
            if lines.len() < 12 && !lines.iter().any(|l| l.0 == line.0) {
                lines.push(line.clone());
            }
        }
    }
    if lines.is_empty() {
        return false;
    }
    let width = lines
        .iter()
        .map(|l| text_width(&l.0, SIZE))
        .fold(0.0_f32, f32::max)
        + 20.0;
    let height = ROW * lines.len() as f32 + 10.0;
    let x = (at.x + 14.0)
        .min(plot.x + plot.width - width - 4.0)
        .max(plot.x + 4.0);
    let y = (at.y - height - 10.0).max(plot.y + 4.0);
    let shape =
        canvas::Path::rounded_rectangle(Point::new(x, y), Size::new(width, height), 5.0.into());
    frame.fill(&shape, Color::from_rgba8(20, 22, 30, 0.97));
    frame.stroke(
        &shape,
        canvas::Stroke::default()
            .with_color(lines[0].1.scale_alpha(0.7))
            .with_width(1.0),
    );
    for (i, (content, color)) in lines.into_iter().enumerate() {
        frame.fill_text(canvas::Text {
            content,
            position: Point::new(x + 10.0, y + 5.0 + ROW * (i as f32 + 0.5)),
            color,
            size: SIZE.into(),
            align_y: iced::Alignment::Center.into(),
            font: style::MONO,
            ..Default::default()
        });
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn room() -> Room {
        // ten candles, the fifth reaching far below the others
        let candles = (0..10).map(|i| {
            let x = 50.0 + 10.0 * i as f32;
            (x, 100.0, if i == 4 { 160.0 } else { 120.0 })
        });
        Room::new(
            Rectangle::new(Point::ORIGIN, Size::new(200.0, 300.0)),
            candles,
            4.0,
        )
    }

    #[test]
    fn drawings_come_again_in_front_of_the_labels_they_cross() {
        let plot = Rectangle::new(Point::ORIGIN, Size::new(500.0, 300.0));
        let mut drawings = PaintInputs::default();
        drawings.with_clip(plot, |frame| {
            for y in [100.0, 200.0] {
                frame.stroke(
                    &canvas::Path::line(Point::new(0.0, y), Point::new(480.0, y)),
                    canvas::Stroke::default().with_width(1.0),
                );
                frame.fill_text(canvas::Text {
                    content: "0.786 (3600.07)".to_owned(),
                    position: Point::new(100.0, y),
                    size: 12.0.into(),
                    align_y: iced::Alignment::Center.into(),
                    ..Default::default()
                });
            }
            frame.fill_rectangle(Point::ORIGIN, Size::new(400.0, 250.0), Color::WHITE);
        });
        let marks = drawings.drawn_marks();
        assert_eq!(marks.len(), 4);
        let in_front = |x: f32, y: f32| {
            let mut front = PaintInputs::default();
            let label = Rectangle::new(Point::new(x, y), Size::new(150.0, 14.5));
            front.drawings_in_front(&marks, &[label]);
            front.drawn_marks().len()
        };
        // over the text and the line, over the line alone, over neither
        assert_eq!(in_front(140.0, 95.0), 2);
        assert_eq!(in_front(300.0, 95.0), 1);
        assert_eq!(in_front(140.0, 140.0), 0);
    }

    #[test]
    fn a_name_stays_off_the_candles_it_spans() {
        let room = room();
        let size = Size::new(60.0, 14.0);
        let above = room.beside(90.0, 100.0, false, size, FAR).unwrap();
        assert!(above.y + above.height <= 100.0);
        // under the long candle's neighbours: beyond the long one too
        let below = room.beside(90.0, 160.0, true, size, FAR).unwrap();
        assert!(below.y >= 160.0);
        // from a short candle beside it: moved aside rather than over the long one
        let aside = room.beside(140.0, 120.0, true, size, FAR).unwrap();
        let (_, bottom) = room.candles_between(aside.x, aside.x + aside.width);
        assert!(aside.y >= bottom);
    }

    #[test]
    fn names_do_not_overlap_and_give_up_when_there_is_no_room() {
        let mut room = room();
        let size = Size::new(60.0, 14.0);
        let mut placed: Vec<Rectangle> = Vec::new();
        while let Some(rect) = room.beside(100.0, 100.0, false, size, FAR) {
            assert!(placed.iter().all(|p| !p.intersects(&rect)));
            room.take(rect);
            placed.push(rect);
            assert!(placed.len() < 20);
        }
        assert!(placed.len() >= 3);
    }
}
