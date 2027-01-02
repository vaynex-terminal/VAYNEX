//! The Options Insight panel, bottom-left on a gold chart: what the CME bulletin behind the OI
//! says beyond the walls (`oi_zones::insight`). Its heading folds it to one line.

use super::options_em::{CALLS, CALM, FAST, PUTS, oi_text};
use super::{KlineWidget, Scene, labels, painting};
use crate::oi_zones::Walls;
use crate::oi_zones::insight::{Insight, Move};
use crate::style;
use iced::widget::canvas;
use iced::{Color, Point, Rectangle, Size};
use std::sync::Arc;

pub(super) const WIDTH: f32 = 268.0;
pub(super) const PAD: f32 = 9.0;
pub(super) const ROW: f32 = 14.0;
pub(super) const HEAD: f32 = 20.0;
/// Strikes listed.
const STRIKES: usize = 5;
/// Strikes marked on the chart, and the longest bar there.
const MARKS: usize = 6;
const MARK: f32 = 70.0;
/// The open panel's height without its strikes.
const BODY: f32 = 176.0;

/// What the three volatilities by time to expiry say.
fn shape(week: f64, quarter: f64) -> &'static str {
    if week > quarter * 1.05 {
        "nervous now, calmer later"
    } else if quarter > week * 1.05 {
        "calm now, more later"
    } else {
        "about the same ahead"
    }
}

/// Whether options cost more than gold moved.
fn cost(iv: f64, moved: f64) -> (&'static str, Color) {
    if iv > moved * 1.1 {
        ("options dear", FAST)
    } else if iv < moved * 0.9 {
        ("options cheap", CALM)
    } else {
        ("in line", CALM)
    }
}

/// Skew under half a point leans nowhere.
fn lean(skew: f64) -> (&'static str, Option<Color>) {
    if skew >= 0.005 {
        ("calls dearer", Some(CALLS))
    } else if skew <= -0.005 {
        ("puts dearer", Some(PUTS))
    } else {
        ("no side dearer", None)
    }
}

fn points(share: f64) -> String {
    format!("{:+.1}", share * 100.0)
}

/// The figures behind the zones: none in replay, with another source or an old file.
fn bulletin(walls: &Walls) -> Option<Arc<Insight>> {
    (walls.zones_on
        && walls.asset == crate::oi_zones::Asset::Gold
        && walls.is_cme()
        && walls.sources.iter().any(|s| s.used))
    .then(crate::oi_zones::insight::gold)
    .flatten()
}

/// The biggest changes within 2 % of the price, largest first.
fn near_price(strikes: &[Move], price: f64) -> Vec<Move> {
    let near = strikes.iter().filter(|m| (m.price - price).abs() <= price * 0.02);
    near.take(MARKS).copied().collect()
}

impl KlineWidget<'_> {
    /// What was opened (full) and closed (empty) near the price, as short bars at their strikes.
    pub(super) fn paint_insight_marks(
        &self,
        frame: &mut painting::PaintInputs,
        scene: &Scene,
        palette: &iced::theme::palette::Extended,
    ) {
        let Some(walls) = self.oi_walls.as_deref().filter(|w| w.view.insight_marks) else {
            return;
        };
        let (Some(insight), Some(price)) = (bulletin(walls), walls.reference) else {
            return;
        };
        let marks = near_price(&insight.moves(walls.expiry).strikes, price);
        let biggest = marks.first().map_or(1.0, |m| m.change.abs());
        let plot = *scene.primary_plot();
        let left = plot.x + super::options_em::lanes_room(walls, &walls.view).0;
        let anchor = scene.primary.series_percent_anchors.first().copied().flatten();
        let mode = data::util::size_display();
        let ink = palette.background.base.text;
        frame.with_clip(plot, |frame| {
            for m in &marks {
                let (name, color) = if m.is_put { ("put", PUTS) } else { ("call", CALLS) };
                // a call and a put at one strike stand one above the other
                let twin = marks.iter().any(|o| o.is_put != m.is_put && (o.price - m.price).abs() < 0.05);
                let shift = if !twin { 0.0 } else if m.is_put { 5.5 } else { -5.5 };
                let y = scene.map_primary_plot_with_anchor_f32(m.price as f32, anchor) + shift;
                if y < plot.y || y > plot.y + plot.height {
                    continue;
                }
                let long = (MARK * (m.change.abs() / biggest) as f32).max(3.0);
                let (at, size) = (Point::new(left, y - 2.5), Size::new(long, 5.0));
                let opened = m.change > 0.0;
                if opened {
                    frame.fill_rectangle(at, size, color.scale_alpha(0.8));
                } else {
                    let line = canvas::Stroke::default().with_color(color.scale_alpha(0.8));
                    frame.stroke_rectangle(at, size, line.with_width(1.0));
                }
                let amount = oi_text(walls, mode, m.change.abs());
                frame.fill_text(canvas::Text {
                    content: format!("{}{amount}", if opened { "+" } else { "-" }),
                    position: Point::new(left + long + 4.0, y),
                    color: color.scale_alpha(0.85),
                    size: 9.5.into(),
                    align_y: iced::Alignment::Center.into(),
                    font: style::MONO,
                    ..Default::default()
                });
                labels::tip(labels::Tip {
                    area: Rectangle::new(Point::new(left, y - 6.0), Size::new(long + 60.0, 12.0)),
                    lines: vec![
                        (format!("{:.2} {name} {amount} {}", m.price, if opened { "opened" } else { "closed" }), color),
                        (format!("on {}, CME", insight.day), ink),
                    ],
                });
            }
        });
    }

    /// Paints the panel; the heading that folds it comes back.
    pub(super) fn paint_options_insight(
        &self,
        frame: &mut painting::PaintInputs,
        scene: &Scene,
        palette: &iced::theme::palette::Extended,
    ) -> Option<Rectangle> {
        let walls = self.oi_walls.as_deref()?;
        let insight = bulletin(walls).filter(|_| walls.view.insight)?;
        let plot = *scene.primary_plot();
        let moves = insight.moves(walls.expiry);
        let listed = moves.strikes.len().min(STRIKES);
        let open = BODY + listed.max(1) as f32 * ROW;
        let lift = self.insight_lift(plot);
        let folded = walls.view.insight_folded || plot.height < open + lift + 60.0;
        let height = if folded { HEAD } else { open };
        if plot.width < WIDTH + 120.0 {
            return None;
        }
        let _solid = painting::AlphaScope::new(1.0);
        let at = Point::new(plot.x + 8.0, plot.y + plot.height - lift - height);
        let size = Size::new(WIDTH, height);
        let ink = palette.background.base.text;
        let quiet = ink.scale_alpha(0.62);
        frame.fill(
            &canvas::Path::rounded_rectangle(at, size, 4.0.into()),
            Color::from_rgba8(14, 16, 22, 0.96),
        );
        let heading = Rectangle::new(at, Size::new(WIDTH, HEAD));
        let mut panel = Panel { frame, left: at.x + PAD, right: at.x + WIDTH - PAD };
        let y = at.y + HEAD / 2.0;
        panel.text(0.0, y, "OPTIONS INSIGHT", quiet, 9.5);
        // "Tue 29 Dec 2026" without its year
        let day = insight.day.rsplit_once(' ').map_or(insight.day.as_str(), |d| d.0);
        panel.text_right(14.0, y, &format!("CME {day}"), quiet, 9.5);
        panel.arrow(y, folded, ink);
        labels::tip(labels::Tip {
            area: heading,
            lines: vec![(if folded { "open" } else { "fold" }.into(), ink)],
        });
        if folded {
            return Some(heading);
        }
        let mut y = at.y + HEAD + ROW / 2.0;
        y = panel.volatility(&insight, y, ink, quiet);
        y = panel.terms(&insight, y, ink, quiet);
        y = panel.skew(&insight, y, ink, quiet);

        // opened and closed
        let mode = data::util::size_display();
        let signed = |change: f64| {
            let sign = if change < 0.0 { "-" } else { "+" };
            format!("{sign}{}", oi_text(walls, mode, change.abs()))
        };
        panel.text(0.0, y, "OPENED / CLOSED", quiet, 9.5);
        panel.tip(
            y,
            ROW * (listed.max(1) + 2) as f32,
            &[
                "Contracts opened (+) or closed (-) on the day, by strike",
                "New positions, not who bought: each has a buyer and a seller.",
                "Strikes stand at this chart's prices, like the OI zones",
            ],
            quiet,
        );
        y += ROW;
        let biggest = moves.strikes.first().map_or(1.0, |m| m.change.abs());
        for m in &moves.strikes[..listed] {
            let (name, color) = if m.is_put { ("put", PUTS) } else { ("call", CALLS) };
            panel.text(0.0, y, &format!("{:.0} {name}", m.price), color, 10.0);
            let room = WIDTH - 2.0 * PAD - 72.0 - 76.0;
            let long = (room * (m.change.abs() / biggest) as f32).max(1.0);
            // closed contracts are an empty bar
            let bar = Rectangle::new(
                Point::new(panel.left + 72.0, y - 3.0),
                Size::new(long, 6.0),
            );
            if m.change > 0.0 {
                panel.frame.fill_rectangle(bar.position(), bar.size(), color.scale_alpha(0.75));
            } else {
                panel.frame.stroke_rectangle(
                    bar.position(),
                    bar.size(),
                    canvas::Stroke::default().with_color(color.scale_alpha(0.75)).with_width(1.0),
                );
            }
            panel.text_right(0.0, y, &signed(m.change), ink, 10.0);
            y += ROW;
        }
        if listed == 0 {
            panel.text(0.0, y, "no change for this expiry choice", quiet, 10.0);
            y += ROW;
        }
        panel.text(0.0, y, &format!("calls {}", signed(moves.calls)), CALLS, 10.0);
        panel.text_right(0.0, y, &format!("puts {}", signed(moves.puts)), PUTS, 10.0);
        Some(heading)
    }
}

pub(super) struct Panel<'a> {
    pub(super) frame: &'a mut painting::PaintInputs,
    pub(super) left: f32,
    pub(super) right: f32,
}

impl Panel<'_> {
    fn write(&mut self, x: f32, y: f32, content: &str, color: Color, size: f32, side: iced::Alignment) {
        self.frame.fill_text(canvas::Text {
            content: content.to_owned(),
            position: Point::new(x, y),
            color,
            size: size.into(),
            align_x: side.into(),
            align_y: iced::Alignment::Center.into(),
            font: style::MONO,
            ..Default::default()
        });
    }

    pub(super) fn text(&mut self, x: f32, y: f32, content: &str, color: Color, size: f32) {
        self.write(self.left + x, y, content, color, size, iced::Alignment::Start);
    }

    pub(super) fn text_right(&mut self, x: f32, y: f32, content: &str, color: Color, size: f32) {
        self.write(self.right - x, y, content, color, size, iced::Alignment::End);
    }

    fn arrow(&mut self, y: f32, folded: bool, color: Color) {
        let up = if folded { 1.0 } else { -1.0 };
        let x = self.right - 4.0;
        let path = canvas::Path::new(|p| {
            p.move_to(Point::new(x - 4.0, y + 2.0 * up));
            p.line_to(Point::new(x, y - 2.0 * up));
            p.line_to(Point::new(x + 4.0, y + 2.0 * up));
        });
        self.frame.stroke(
            &path,
            canvas::Stroke::default().with_color(color.scale_alpha(0.9)).with_width(1.5),
        );
    }

    /// What the rows from `y` on mean, on mouse-over.
    pub(super) fn tip(&self, y: f32, height: f32, lines: &[&str], color: Color) {
        labels::tip(labels::Tip {
            area: Rectangle::new(
                Point::new(self.left, y - ROW / 2.0),
                Size::new(self.right - self.left, height),
            ),
            lines: lines.iter().map(|l| ((*l).to_owned(), color)).collect(),
        });
    }

    /// How dear options are: against gold's own movement and against the past year.
    fn volatility(&mut self, insight: &Insight, mut y: f32, ink: Color, quiet: Color) -> f32 {
        self.tip(
            y,
            ROW * 3.0,
            &[
                "The move a year options are priced for, 30 days out,",
                "against what gold moved over the last 20 trading days.",
                "GVZ is Cboe's gold volatility index; the dot is its place",
                "among the past year's days. How far, never which way",
            ],
            quiet,
        );
        self.text(0.0, y, "VOLATILITY", quiet, 9.5);
        if let (Some(iv), Some(moved)) = (insight.now.iv_month, insight.realised) {
            let (word, color) = cost(iv, moved);
            self.text_right(0.0, y, word, color, 10.0);
        }
        y += ROW;
        let share = |v: Option<f64>| v.map_or("-".into(), |v| format!("{:.1}%", v * 100.0));
        self.text(0.0, y, &format!("priced {}", share(insight.now.iv_month)), ink, 10.0);
        self.text_right(0.0, y, &format!("moved {}", share(insight.realised)), ink, 10.0);
        y += ROW;
        match insight.gvz {
            Some((gvz, above)) => {
                self.text(0.0, y, &format!("GVZ {gvz:.1}"), ink, 10.0);
                let (from, to) = (self.left + 64.0, self.right - 104.0);
                self.frame.fill_rectangle(
                    Point::new(from, y - 1.0),
                    Size::new(to - from, 2.0),
                    quiet.scale_alpha(0.5),
                );
                let x = from + (to - from) * (above / 100.0) as f32;
                let color = if above >= 50.0 { FAST } else { CALM };
                self.frame.fill(&canvas::Path::circle(Point::new(x, y), 3.5), color);
                self.text_right(0.0, y, &format!("above {above:.0}% of 1y"), ink, 10.0);
            }
            None => self.text(0.0, y, "GVZ loading", quiet, 10.0),
        }
        y + ROW + 5.0
    }

    fn terms(&mut self, insight: &Insight, mut y: f32, ink: Color, quiet: Color) -> f32 {
        self.tip(
            y,
            ROW * 2.0,
            &[
                "Implied volatility by time to expiry.",
                "Near above far: the market is nervous about the next days",
            ],
            quiet,
        );
        self.text(0.0, y, "BY EXPIRY", quiet, 9.5);
        let now = &insight.now;
        if let (Some(week), Some(quarter)) = (now.iv_week, now.iv_quarter) {
            self.text_right(0.0, y, shape(week, quarter), ink, 10.0);
        }
        y += ROW;
        let third = (self.right - self.left) / 3.0;
        for (i, (name, iv)) in
            [("1w", now.iv_week), ("1m", now.iv_month), ("3m", now.iv_quarter)].into_iter().enumerate()
        {
            let x = third * i as f32;
            self.text(x, y, name, quiet, 10.0);
            let value = iv.map_or("-".into(), |v| format!("{:.1}%", v * 100.0));
            self.text(x + 18.0, y, &value, ink, 10.0);
        }
        y + ROW + 5.0
    }

    /// Which side costs more, as a bar out of the middle.
    fn skew(&mut self, insight: &Insight, mut y: f32, ink: Color, quiet: Color) -> f32 {
        self.tip(
            y,
            ROW * 2.0,
            &[
                "25-delta call IV minus put IV, 30 days out, in points.",
                "Calls dearer: more is paid for a rise; puts dearer: for a fall.",
                "Small print: the day before's value",
            ],
            quiet,
        );
        self.text(0.0, y, "SKEW", quiet, 9.5);
        let Some(skew) = insight.now.skew else {
            self.text_right(0.0, y, "-", quiet, 10.0);
            return y + ROW * 2.0 + 5.0;
        };
        let (word, color) = lean(skew);
        self.text_right(0.0, y, word, color.unwrap_or(ink), 10.0);
        y += ROW;
        self.text(0.0, y, &points(skew), ink, 10.0);
        if let Some(before) = insight.before.and_then(|b| b.skew) {
            self.text_right(0.0, y, &format!("was {}", points(before)), quiet, 10.0);
        }
        let (from, to) = (self.left + 48.0, self.right - 66.0);
        let middle = (from + to) / 2.0;
        // the bar is full at five points
        let reach = (to - from) / 2.0 * (skew / 0.05).clamp(-1.0, 1.0) as f32;
        self.frame.fill_rectangle(
            Point::new(from, y - 1.0),
            Size::new(to - from, 2.0),
            quiet.scale_alpha(0.35),
        );
        self.frame.fill_rectangle(
            Point::new(middle + reach.min(0.0), y - 3.0),
            Size::new(reach.abs().max(1.0), 6.0),
            color.unwrap_or(quiet).scale_alpha(0.8),
        );
        self.frame.fill_rectangle(Point::new(middle - 0.5, y - 5.0), Size::new(1.0, 10.0), ink);
        y + ROW + 5.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_are_the_biggest_changes_near_the_price() {
        let m = |price: f64, change: f64| Move { price, change, is_put: false };
        let strikes = [m(4135.0, 900.0), m(3600.0, -500.0), m(3650.0, 400.0), m(3550.0, 300.0)];
        let near = near_price(&strikes, 3577.0);
        assert_eq!(near.iter().map(|m| m.price).collect::<Vec<_>>(), [3600.0, 3550.0]);
    }

    #[test]
    fn words_follow_the_figures() {
        assert_eq!(shape(0.30, 0.25), "nervous now, calmer later");
        assert_eq!(shape(0.20, 0.25), "calm now, more later");
        assert_eq!(shape(0.25, 0.255), "about the same ahead");
        assert_eq!(cost(0.25, 0.20).0, "options dear");
        assert_eq!(cost(0.15, 0.20).0, "options cheap");
        assert_eq!(lean(0.018).0, "calls dearer");
        assert_eq!(lean(-0.018).0, "puts dearer");
        assert_eq!(lean(0.004).0, "no side dearer");
        assert_eq!(points(-0.0123), "-1.2");
    }
}
