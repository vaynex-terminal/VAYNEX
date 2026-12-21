//! VAYNEX options and flow indicators painted by the chart itself:
//! - Expected Move: the options' 1 / 2 sd move as a cone into the future, the day and week
//!   levels, today's move range and the option walls (OpenMarket "Expected move" style);
//! - GEX Profile: dealer gamma exposure per strike as a histogram by the price axis;
//! - Flow Marks: per bar, the net value of the big trades (bought - sold);
//! - Spot & Perp CVD: cumulative buying minus selling on the spot market and the perpetual;
//! - Month & Year Profiles: a volume profile per month (POC / VAH / VAL named), the year's
//!   profile on the left edge and the visible range's on the right.
//!
//! All show where things are, never what to trade.

use super::painting::{self, PaintInputs};
use super::{KlineWidget, Scene, goldflow_profiles, money_label};
use crate::style;
use data::chart::Basis;
use iced::widget::canvas;
use iced::{Color, Point, Rectangle, Size};

pub const EXPECTED_MOVE: &str = "core.vaynex-expected-move";
pub const GEX_PROFILE: &str = "core.vaynex-gex-profile";
pub const FLOW_MARKS: &str = "core.vaynex-flow-marks";
pub const SPOT_PERP_CVD: &str = "core.vaynex-spot-perp-cvd";
pub const PERIOD_PROFILES: &str = "core.vaynex-period-profiles";
pub const LOW_VOLUME_NODES: &str = "core.vaynex-lvn";
pub const MTF_DIVERGENCE: &str = "core.vaynex-mtf-divergence";
pub const LIQUIDITY: &str = "core.vaynex-liquidity";

/// Runs of bins (first, last) where `below` holds, with a bin outside the run on both sides
/// that does not (a node inside the range, not its thin tails).
pub fn interior_runs(bins: &[f64], below: impl Fn(f64) -> bool) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < bins.len() {
        if !below(bins[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while i < bins.len() && below(bins[i]) {
            i += 1;
        }
        if start > 0 && i < bins.len() {
            out.push((start, i - 1));
        }
    }
    out
}

/// The indicators that read the options data (the chart fetches it while one is on).
pub const IDS: [&str; 2] = [EXPECTED_MOVE, GEX_PROFILE];

const DAY_MS: u64 = 86_400_000;

mod market_delta;

fn dashed(segments: &'static [f32]) -> canvas::Stroke<'static> {
    canvas::Stroke {
        line_dash: canvas::LineDash {
            segments,
            offset: 0,
        },
        ..Default::default()
    }
}

fn text(
    frame: &mut PaintInputs,
    x: f32,
    y: f32,
    content: String,
    color: Color,
    size: f32,
    right: bool,
) {
    frame.fill_text(canvas::Text {
        content,
        position: Point::new(x, y),
        color,
        size: size.into(),
        align_x: if right {
            iced::Alignment::End.into()
        } else {
            iced::Alignment::Start.into()
        },
        align_y: iced::Alignment::Center.into(),
        font: style::MONO,
        ..Default::default()
    });
}

/// Price with thousands separators for big prices ("63,090"), two decimals below 1000.
fn price_label(price: f64) -> String {
    if price.abs() >= 1000.0 {
        let whole = price.round() as i64;
        let digits = whole.abs().to_string();
        let mut out = String::new();
        for (i, c) in digits.chars().enumerate() {
            if i > 0 && (digits.len() - i) % 3 == 0 {
                out.push(',');
            }
            out.push(c);
        }
        if whole < 0 { format!("-{out}") } else { out }
    } else {
        format!("{price:.2}")
    }
}

fn signed_money(value: f64) -> String {
    let sign = if value < 0.0 { "-" } else { "+" };
    format!("{sign}{}", money_label(value.abs()))
}

/// A box of text lines at the bottom-left of the plot (`lift` px above the bottom).
fn info_box(
    frame: &mut PaintInputs,
    plot: iced::Rectangle,
    lift: f32,
    lines: &[(String, Color)],
    background: Color,
) {
    let line_h = 14.0;
    let width = lines
        .iter()
        .map(|(t, _)| t.chars().count())
        .max()
        .unwrap_or(0) as f32
        * 11.0
        * 0.6
        + 14.0;
    let height = lines.len() as f32 * line_h + 8.0;
    let top = plot.y + plot.height - lift - height;
    frame.fill_rectangle(
        Point::new(plot.x + 6.0, top),
        Size::new(width, height),
        background,
    );
    for (i, (content, color)) in lines.iter().enumerate() {
        text(
            frame,
            plot.x + 13.0,
            top + 4.0 + line_h * (i as f32 + 0.5),
            content.clone(),
            *color,
            11.0,
            false,
        );
    }
}

impl KlineWidget<'_> {
    fn has_indicator(&self, id: &str) -> bool {
        self.instances_shown()
            .any(|instance| instance.kind.as_str() == id)
    }

    /// The chart's bars, oldest first (time charts only).
    fn bars_with_footprint(
        &self,
    ) -> Vec<(exchange::Kline, &data::chart::kline::footprint::KlineTrades)> {
        match self.coordinates().series.first().map(|s| s.points()) {
            Some(data::chart::kline::series::KlineSeriesPoints::Time(points)) => points
                .map(|(_, point)| (point.kline, &point.footprint))
                .collect(),
            _ => Vec::new(),
        }
    }

    fn x_of_time(scene: &Scene, time: u64) -> Option<f32> {
        scene
            .x
            .axis
            .unit_from_time_f32(exchange::UnixMs::new(time))
            .map(|unit| scene.map_x_plot_f32(unit))
    }

    /// Bottom bands taken by Flow Marks and by Spot & Perp CVD plus Market Delta (px), so the
    /// boxes above them move up.
    fn bottom_bands(&self, plot: iced::Rectangle) -> (f32, f32) {
        let (flow, cvd) = self.bottom_bands_own(plot);
        (flow, cvd + self.market_delta_height(plot))
    }

    /// Bottom bands of Flow Marks and Spot & Perp CVD alone (px).
    fn bottom_bands_own(&self, plot: iced::Rectangle) -> (f32, f32) {
        let flow = if self.has_indicator(FLOW_MARKS) {
            plot.height
                * (self
                    .input_f64(FLOW_MARKS, "height_pct", 16.0)
                    .clamp(5.0, 40.0) as f32
                    / 100.0)
        } else {
            0.0
        };
        let cvd = if self.has_indicator(SPOT_PERP_CVD) {
            plot.height
                * (self
                    .input_f64(SPOT_PERP_CVD, "height_pct", 20.0)
                    .clamp(5.0, 45.0) as f32
                    / 100.0)
        } else {
            0.0
        };
        (flow, cvd)
    }

    // ---- Expected Move ------------------------------------------------------------------

    #[allow(clippy::too_many_lines)]
    pub(super) fn paint_expected_move(
        &self,
        frame: &mut PaintInputs,
        scene: &Scene,
        palette: &iced::theme::palette::Extended,
    ) {
        if !self.has_indicator(EXPECTED_MOVE) {
            return;
        }
        const ID: &str = EXPECTED_MOVE;
        let _alpha = self.indicator_alpha(ID);
        let plot = *scene.primary_plot();
        let (flow_h, cvd_h) = self.bottom_bands(plot);
        let box_lift = flow_h + cvd_h + 6.0;
        let background = palette.background.weak.color.scale_alpha(0.85);
        let Some(walls) = self.oi_walls.as_deref() else {
            frame.with_clip(plot, |frame| {
                info_box(
                    frame,
                    plot,
                    box_lift,
                    &[(
                        "Expected move: options data for BTC and gold only".into(),
                        palette.background.strong.text,
                    )],
                    background,
                );
            });
            return;
        };
        let Some(em) = walls.em_day.filter(|e| *e > 0.0) else {
            let note = walls
                .note
                .clone()
                .unwrap_or_else(|| "waiting for options data".into());
            frame.with_clip(plot, |frame| {
                info_box(
                    frame,
                    plot,
                    box_lift,
                    &[(
                        format!("Expected move: {note}"),
                        palette.background.strong.text,
                    )],
                    background,
                );
            });
            return;
        };
        let Basis::Time(timeframe) = self.basis else {
            return;
        };
        let bars = self.bars_with_footprint();
        let Some((last, _)) = bars.last().copied() else {
            return;
        };
        let color = self.input_color(ID, "color", Color::from_rgb8(120, 170, 255));
        let opacity = (self.input_f64(ID, "opacity", 100.0) / 100.0).clamp(0.1, 1.0) as f32;
        let show_cone = self.input_bool(ID, "show_cone", true);
        let show_2sd = self.input_bool(ID, "show_2sd", true);
        let show_levels = self.input_bool(ID, "show_levels", true);
        let show_range = self.input_bool(ID, "show_range", true);
        let show_walls = self.input_bool(ID, "show_walls", true);
        let show_panel = self.input_bool(ID, "show_panel", true);
        let cone_days = self.input_f64(ID, "cone_days", 7.0).clamp(1.0, 30.0);
        let show_fill = self.input_bool(ID, "show_fill", true);
        let show_3sd = self.input_bool(ID, "show_3sd", false);
        let show_labels = self.input_bool(ID, "show_labels", true);
        let line_width = self.input_f64(ID, "line_width", 1.4).clamp(0.5, 4.0) as f32;
        let from_open = self.input_str(ID, "anchor", "Last price") == "Day open";

        let anchor = scene
            .primary
            .series_percent_anchors
            .first()
            .copied()
            .flatten();
        let y_of = |price: f64| scene.map_primary_plot_with_anchor_f32(price as f32, anchor);
        let in_view = |y: f32| y >= plot.y && y <= plot.y + plot.height;
        // a GEX profile on the right keeps its strip: the labels end before it
        let gex_w = if self.has_indicator(GEX_PROFILE)
            && self.input_str(GEX_PROFILE, "side", "Right") != "Left"
        {
            plot.width
                * (self
                    .input_f64(GEX_PROFILE, "width_pct", 14.0)
                    .clamp(4.0, 40.0) as f32
                    / 100.0)
                + 70.0
        } else {
            0.0
        };
        // lines and the cone use the whole width; the labels end before a GEX profile
        let right = plot.x + plot.width;
        let label_right = right - gex_w;
        let now = exchange::clock::now_ms();
        let day_open = bars
            .iter()
            .find(|(k, _)| k.time.as_u64() >= now - now % DAY_MS)
            .map(|(k, _)| k.open.to_f64());
        // the cone grows from the price now (or the day's open, CME Vol2Vol style)
        let start_price = if from_open {
            day_open.unwrap_or(last.close.to_f64())
        } else {
            last.close.to_f64()
        };
        let mv = |days: f64| crate::oi_zones::expected_move(walls.asset, em, days);
        let spacing = scene.logical_bar_spacing().max(0.01);
        let px_per_day = spacing / timeframe.to_milliseconds().max(1) as f32 * DAY_MS as f32;
        // the cone starts at the current time (inside the live bar), not at the bar's open
        let cone_from = if from_open && day_open.is_some() {
            now - now % DAY_MS
        } else {
            now
        };
        let x_live = Self::x_of_time(scene, cone_from)
            .or_else(|| Self::x_of_time(scene, last.time.as_u64()).map(|x| x + spacing * 0.5))
            .unwrap_or(right);
        let to_midnight = (DAY_MS - cone_from % DAY_MS) as f64 / DAY_MS as f64;

        frame.with_clip(plot, |frame| {
            // a label above its line at the right edge, kept clear of the others
            let label = |frame: &mut PaintInputs, y: f32, content: String, c: Color| {
                let width = content.chars().count() as f32 * 10.5 * 0.6;
                let center = painting::marks::reserve_label_slot(
                    label_right - 8.0 - width,
                    label_right - 4.0,
                    y - 7.0,
                    13.0,
                );
                text(frame, label_right - 6.0, center, content, c, 10.5, true);
            };

            // today's expected range from the day's open
            if show_range && timeframe.to_milliseconds() < DAY_MS {
                let day_start = now - now % DAY_MS;
                let _ = day_open;
                if let Some((first, _)) = bars.iter().find(|(k, _)| k.time.as_u64() >= day_start) {
                    let open = first.open.to_f64();
                    let x0 = Self::x_of_time(scene, first.time.as_u64())
                        .unwrap_or(plot.x)
                        .max(plot.x);
                    for (price, name) in [(open + em, "Move high"), (open - em, "Move low")] {
                        let y = y_of(price);
                        if !in_view(y) {
                            continue;
                        }
                        frame.stroke(
                            &canvas::Path::line(Point::new(x0, y), Point::new(right, y)),
                            canvas::Stroke::default()
                                .with_color(color.scale_alpha(0.45 * opacity))
                                .with_width(1.0),
                        );
                        label(
                            frame,
                            y,
                            format!("{name} {}", price_label(price)),
                            color.scale_alpha(0.8 * opacity),
                        );
                    }
                }
            }

            // the option walls, when OI Zones (which draws them too) is off
            if show_walls && !walls.zones_on {
                let call = Color::from_rgb8(255, 120, 80);
                let put = Color::from_rgb8(90, 200, 120);
                let mut levels: Vec<(f64, String, Color, canvas::Stroke<'static>)> = Vec::new();
                if let Some((p, _)) = walls.call_wall {
                    levels.push((
                        p,
                        format!("Call wall {}", price_label(p)),
                        call,
                        canvas::Stroke::default().with_width(2.0),
                    ));
                }
                if let Some((p, _)) = walls.put_wall {
                    levels.push((
                        p,
                        format!("Put wall {}", price_label(p)),
                        put,
                        canvas::Stroke::default().with_width(2.0),
                    ));
                }
                if let Some(p) = walls.max_pain {
                    levels.push((
                        p,
                        format!("Max pain {}", price_label(p)),
                        Color::from_rgb8(200, 160, 255),
                        dashed(&[8.0, 3.0, 2.0, 3.0]).with_width(1.2),
                    ));
                }
                if let Some(p) = walls.gamma_flip {
                    levels.push((
                        p,
                        format!("Dealer-flow flip {}", price_label(p)),
                        Color::from_rgb8(240, 200, 60),
                        dashed(&[2.0, 3.0]).with_width(1.6),
                    ));
                }
                for (price, name, c, stroke) in levels {
                    let y = y_of(price);
                    if !in_view(y) {
                        continue;
                    }
                    let x0 = (x_live - 120.0 * spacing).max(plot.x);
                    frame.stroke(
                        &canvas::Path::line(Point::new(x0, y), Point::new(right, y)),
                        stroke.with_color(c.scale_alpha(0.75 * opacity)),
                    );
                    label(frame, y, name, c.scale_alpha(opacity));
                }
            }

            // the cone: from the live bar into the future, 1 sd after t days = em * sqrt(t)
            if show_cone && x_live < right && px_per_day.is_finite() && px_per_day > 0.0 {
                let max_days = (f64::from((right - x_live) / px_per_day)).min(cone_days);
                let steps = 80;
                let curve = |sign: f64, sds: f64| -> Vec<Point> {
                    (0..=steps)
                        .map(|i| {
                            let days = max_days * f64::from(i) / f64::from(steps);
                            Point::new(
                                x_live + days as f32 * px_per_day,
                                y_of(start_price + sign * sds * mv(days)),
                            )
                        })
                        .collect()
                };
                let (upper, lower) = (curve(1.0, 1.0), curve(-1.0, 1.0));
                // shaded inside the 1 sd curves
                let mut shade = canvas::path::Builder::new();
                shade.move_to(upper[0]);
                for p in upper.iter().skip(1) {
                    shade.line_to(*p);
                }
                for p in lower.iter().rev() {
                    shade.line_to(*p);
                }
                shade.close();
                if show_fill {
                    frame.fill(&shade.build(), color.scale_alpha(0.10 * opacity));
                }
                for pts in [&upper, &lower] {
                    let mut path = canvas::path::Builder::new();
                    path.move_to(pts[0]);
                    for p in pts.iter().skip(1) {
                        path.line_to(*p);
                    }
                    frame.stroke(
                        &path.build(),
                        canvas::Stroke::default()
                            .with_color(color.scale_alpha(0.85 * opacity))
                            .with_width(line_width),
                    );
                }
                let mut outer: Vec<f64> = Vec::new();
                if show_2sd {
                    outer.push(2.0);
                }
                if show_3sd {
                    outer.push(3.0);
                }
                for sds in outer {
                    for sign in [1.0, -1.0] {
                        let pts = curve(sign, sds);
                        let mut path = canvas::path::Builder::new();
                        path.move_to(pts[0]);
                        for p in pts.iter().skip(1) {
                            path.line_to(*p);
                        }
                        frame.stroke(
                            &path.build(),
                            dashed(&[3.0, 4.0])
                                .with_color(
                                    color.scale_alpha(if sds > 2.5 { 0.3 } else { 0.5 } * opacity),
                                )
                                .with_width(1.0),
                        );
                    }
                }
                // today's close and the next day's on the cone
                for (days, name) in [(to_midnight, "Today"), (to_midnight + 1.0, "Next day")] {
                    if days > max_days {
                        continue;
                    }
                    let x = x_live + days as f32 * px_per_day;
                    for sign in [1.0, -1.0] {
                        let price = start_price + sign * mv(days);
                        let y = y_of(price);
                        if !in_view(y) {
                            continue;
                        }
                        frame.fill(
                            &canvas::Path::circle(Point::new(x, y), 3.0),
                            color.scale_alpha(opacity),
                        );
                        if !show_labels {
                            continue;
                        }
                        let content = if sign > 0.0 {
                            format!("{name} 1σ {}", price_label(price))
                        } else {
                            price_label(price)
                        };
                        let w = content.chars().count() as f32 * 10.0 * 0.6;
                        let at = painting::marks::reserve_label_slot(
                            x + 5.0,
                            x + 5.0 + w,
                            y + if sign > 0.0 { -9.0 } else { 9.0 },
                            12.0,
                        );
                        text(
                            frame,
                            x + 5.0,
                            at,
                            content,
                            color.scale_alpha(0.9 * opacity),
                            10.0,
                            false,
                        );
                    }
                }
            }

            // the day and week levels around the price, to the axis
            if show_levels {
                let mut levels = vec![(1.0, 1.0, "Day"), (7.0, 1.0, "Week")];
                if show_2sd {
                    levels.push((1.0, 2.0, "Day"));
                }
                for (days, sds, name) in levels {
                    for sign in [1.0, -1.0] {
                        let price = start_price + sign * sds * mv(days);
                        let y = y_of(price);
                        if !in_view(y) {
                            continue;
                        }
                        let x0 = (x_live + (days as f32 * px_per_day).min(right - x_live))
                            .min(right)
                            .max(plot.x);
                        let x_from = if x0 >= right - 4.0 {
                            (x_live - 30.0 * spacing).max(plot.x)
                        } else {
                            x0
                        };
                        let alpha = if sds > 1.5 { 0.45 } else { 0.7 };
                        frame.stroke(
                            &canvas::Path::line(Point::new(x_from, y), Point::new(right, y)),
                            dashed(&[5.0, 4.0])
                                .with_color(color.scale_alpha(alpha * opacity))
                                .with_width(1.0),
                        );
                        let mark = if sign > 0.0 { "+" } else { "-" };
                        if !show_labels {
                            continue;
                        }
                        label(
                            frame,
                            y,
                            format!("{name} {mark}{sds:.0}σ {}", price_label(price)),
                            color.scale_alpha(opacity),
                        );
                    }
                }
            }

            if show_panel {
                let pct = |v: f64| v / start_price * 100.0;
                let iv = em / start_price
                    * match walls.asset {
                        crate::oi_zones::Asset::Gold | crate::oi_zones::Asset::Nasdaq => {
                            (365.0_f64 * 5.0 / 7.0).sqrt()
                        }
                        crate::oi_zones::Asset::Bitcoin => 365.0_f64.sqrt(),
                    }
                    * 100.0;
                let week = mv(7.0);
                let lines = vec![
                    (
                        format!(
                            "Expected move  1 day ±{:.2}% (±{})",
                            pct(em),
                            price_label(em)
                        ),
                        color,
                    ),
                    (
                        format!(
                            "               1 week ±{:.2}% (±{})  IV {iv:.0}%",
                            pct(week),
                            price_label(week)
                        ),
                        color.scale_alpha(0.85),
                    ),
                ];
                info_box(
                    frame,
                    plot,
                    box_lift
                        + if walls.zones_on && walls.view.status {
                            20.0
                        } else {
                            0.0
                        },
                    &lines,
                    background,
                );
            }
        });
    }

    // ---- GEX Profile --------------------------------------------------------------------

    pub(super) fn paint_gex_profile(
        &self,
        frame: &mut PaintInputs,
        scene: &Scene,
        palette: &iced::theme::palette::Extended,
    ) {
        if !self.has_indicator(GEX_PROFILE) {
            return;
        }
        const ID: &str = GEX_PROFILE;
        let _alpha = self.indicator_alpha(ID);
        let Some(walls) = self.oi_walls.as_deref() else {
            return;
        };
        let plot = *scene.primary_plot();
        let anchor = scene
            .primary
            .series_percent_anchors
            .first()
            .copied()
            .flatten();
        let y_of = |price: f64| scene.map_primary_plot_with_anchor_f32(price as f32, anchor);
        let in_view = |y: f32| y >= plot.y && y <= plot.y + plot.height;
        let width =
            plot.width * (self.input_f64(ID, "width_pct", 14.0).clamp(4.0, 40.0) as f32 / 100.0);
        let min_share = self.input_f64(ID, "min_pct", 1.0).clamp(0.0, 50.0) / 100.0;
        let show_values = self.input_bool(ID, "show_values", true);
        let on_left = self.input_str(ID, "side", "Right") == "Left";
        let pos = self.input_color(ID, "pos_color", Color::from_rgb8(38, 166, 154));
        let neg = self.input_color(ID, "neg_color", Color::from_rgb8(239, 120, 60));
        let opacity = (self.input_f64(ID, "opacity", 80.0) / 100.0).clamp(0.1, 1.0) as f32;

        let rows: Vec<(f64, f64, f32)> = walls
            .gex_strikes
            .iter()
            .map(|(p, g)| (*p, *g, y_of(*p)))
            .filter(|r| in_view(r.2))
            .collect();
        let biggest = rows.iter().map(|r| r.1.abs()).fold(0.0_f64, f64::max);
        frame.with_clip(plot, |frame| {
            let edge = if on_left { plot.x } else { plot.x + plot.width };
            if biggest <= 0.0 {
                let note = walls
                    .note
                    .clone()
                    .unwrap_or_else(|| "no gamma data in view".into());
                text(
                    frame,
                    edge + if on_left { 8.0 } else { -8.0 },
                    plot.y + 14.0,
                    format!("GEX: {note}"),
                    palette.background.strong.text,
                    10.5,
                    !on_left,
                );
                return;
            }
            // bar thickness from the strike spacing on screen
            let mut gaps: Vec<f32> = rows
                .windows(2)
                .map(|w| (w[0].2 - w[1].2).abs())
                .filter(|g| *g > 0.5)
                .collect();
            gaps.sort_by(f32::total_cmp);
            let thick = gaps
                .first()
                .copied()
                .unwrap_or(8.0)
                .mul_add(0.8, 0.0)
                .clamp(2.0, 14.0);
            let mut labelled: Vec<&(f64, f64, f32)> = rows
                .iter()
                .filter(|r| r.1.abs() >= biggest * min_share)
                .collect();
            for (_, g, y) in &labelled {
                let w = (g.abs() / biggest) as f32 * width;
                let x = if on_left { edge } else { edge - w };
                let c = if *g >= 0.0 { pos } else { neg };
                frame.fill_rectangle(
                    Point::new(x, y - thick / 2.0),
                    Size::new(w.max(1.0), thick),
                    c.scale_alpha(opacity),
                );
            }
            if show_values {
                labelled.sort_by(|a, b| b.1.abs().total_cmp(&a.1.abs()));
                for (price, g, y) in labelled.into_iter().take(8) {
                    let w = (g.abs() / biggest) as f32 * width;
                    let c = if *g >= 0.0 { pos } else { neg };
                    let content = format!("{} {}", price_label(*price), signed_money(*g));
                    let cw = content.chars().count() as f32 * 10.0 * 0.6;
                    if on_left {
                        let at = painting::marks::reserve_label_slot(
                            edge + w + 4.0,
                            edge + w + 4.0 + cw,
                            *y,
                            12.0,
                        );
                        text(frame, edge + w + 4.0, at, content, c, 10.0, false);
                    } else {
                        let at = painting::marks::reserve_label_slot(
                            edge - w - 4.0 - cw,
                            edge - w - 4.0,
                            *y,
                            12.0,
                        );
                        text(frame, edge - w - 4.0, at, content, c, 10.0, true);
                    }
                }
            }
            let title = match walls.net_gex {
                Some(net) => format!("GEX per strike · net {} per 1%", signed_money(net)),
                None => "GEX per strike".to_string(),
            };
            text(
                frame,
                edge + if on_left { 8.0 } else { -8.0 },
                plot.y + 38.0,
                title,
                palette.background.strong.text.scale_alpha(0.8),
                10.5,
                !on_left,
            );
        });
    }

    // ---- Flow Marks ---------------------------------------------------------------------

    pub(super) fn paint_flow_marks(
        &self,
        frame: &mut PaintInputs,
        scene: &Scene,
        palette: &iced::theme::palette::Extended,
    ) {
        if !self.has_indicator(FLOW_MARKS) {
            return;
        }
        const ID: &str = FLOW_MARKS;
        let _alpha = self.indicator_alpha(ID);
        let plot = *scene.primary_plot();
        let (band_h, _) = self.bottom_bands(plot);
        let buy_c = self.input_color(ID, "buy_color", Color::from_rgb8(41, 121, 255));
        let sell_c = self.input_color(ID, "sell_color", Color::from_rgb8(239, 120, 60));
        let show_values = self.input_bool(ID, "show_values", true);
        let spacing = scene.logical_bar_spacing().max(0.5);
        let bars: Vec<(f32, data::chart::kline::footprint::BigFlow, bool)> = self
            .bars_with_footprint()
            .into_iter()
            .filter_map(|(k, fp)| {
                let x = Self::x_of_time(scene, k.time.as_u64())?;
                (x >= plot.x - spacing && x <= plot.x + plot.width + spacing).then_some((
                    x,
                    fp.big,
                    !fp.trades.is_empty(),
                ))
            })
            .collect();
        let tiers = data::chart::kline::footprint::BIG_FLOW_TIERS;
        let min = match self.input_str(ID, "min_size", "Auto").as_str() {
            "10K" => 10_000.0,
            "25K" => 25_000.0,
            "50K" => 50_000.0,
            "100K" => 100_000.0,
            "250K" => 250_000.0,
            "500K" => 500_000.0,
            "1M" => 1_000_000.0,
            "5M" => 5_000_000.0,
            // the biggest size that still marks at least a third of the bars with trades
            _ => {
                let with_trades = bars.iter().filter(|b| b.2).count().max(1);
                tiers
                    .iter()
                    .rev()
                    .copied()
                    .find(|t| {
                        let marked = bars.iter().filter(|b| {
                            let (buy, sell) = b.1.sides(*t);
                            buy + sell > 0.0
                        });
                        marked.count() * 3 >= with_trades
                    })
                    .unwrap_or(tiers[0])
            }
        };
        let top = plot.y + plot.height - band_h;
        let zero = top + band_h / 2.0;
        let biggest = bars
            .iter()
            .map(|b| b.1.net(min).abs())
            .fold(0.0_f64, f64::max);
        frame.with_clip(plot, |frame| {
            frame.fill_rectangle(
                Point::new(plot.x, top),
                Size::new(plot.width, band_h),
                palette.background.base.color.scale_alpha(0.72),
            );
            frame.stroke(
                &canvas::Path::line(
                    Point::new(plot.x, top),
                    Point::new(plot.x + plot.width, top),
                ),
                canvas::Stroke::default()
                    .with_color(palette.background.strong.color.scale_alpha(0.5))
                    .with_width(1.0),
            );
            frame.stroke(
                &canvas::Path::line(
                    Point::new(plot.x, zero),
                    Point::new(plot.x + plot.width, zero),
                ),
                dashed(&[3.0, 3.0])
                    .with_color(palette.background.strong.color.scale_alpha(0.6))
                    .with_width(1.0),
            );
            let title = format!("Flow Marks · trades ≥ {}", money_label(min));
            text(
                frame,
                plot.x + 8.0,
                top + 8.0,
                title,
                palette.background.strong.text.scale_alpha(0.75),
                10.5,
                false,
            );
            if biggest <= 0.0 {
                if !bars.iter().any(|b| b.2) {
                    text(
                        frame,
                        plot.x + 8.0,
                        top + 22.0,
                        "waiting for trade data (it fills with the footprint)".into(),
                        palette.background.strong.text.scale_alpha(0.6),
                        10.0,
                        false,
                    );
                }
                return;
            }
            let half = band_h / 2.0 - 4.0;
            let w = (spacing * 0.6).max(1.0);
            let mut marks: Vec<(f32, f32, f64)> = Vec::new();
            for (x, big, _) in &bars {
                let net = big.net(min);
                if net == 0.0 {
                    continue;
                }
                let h = (net.abs() / biggest) as f32 * half;
                let (y, c) = if net > 0.0 {
                    (zero - h, buy_c)
                } else {
                    (zero, sell_c)
                };
                frame.fill_rectangle(
                    Point::new(x - w / 2.0, y),
                    Size::new(w, h.max(1.0)),
                    c.scale_alpha(0.9),
                );
                marks.push((*x, if net > 0.0 { zero - h } else { zero + h }, net));
            }
            if show_values {
                marks.sort_by(|a, b| b.2.abs().total_cmp(&a.2.abs()));
                for (x, y, net) in marks.into_iter().take(4) {
                    let c = if net > 0.0 { buy_c } else { sell_c };
                    text(
                        frame,
                        x,
                        y + if net > 0.0 { -7.0 } else { 7.0 },
                        signed_money(net),
                        c,
                        9.5,
                        false,
                    );
                }
            }
            if let Some((_, big, _)) = bars.last() {
                let net = big.net(min);
                let c = if net >= 0.0 { buy_c } else { sell_c };
                text(
                    frame,
                    plot.x + plot.width - 8.0,
                    top + 8.0,
                    format!("last bar {}", signed_money(net)),
                    c,
                    10.5,
                    true,
                );
            }
        });
    }

    // ---- Spot & Perp CVD ----------------------------------------------------------------

    #[allow(clippy::too_many_lines)]
    pub(super) fn paint_spot_perp_cvd(
        &self,
        frame: &mut PaintInputs,
        scene: &Scene,
        palette: &iced::theme::palette::Extended,
    ) {
        if !self.has_indicator(SPOT_PERP_CVD) {
            return;
        }
        const ID: &str = SPOT_PERP_CVD;
        let _alpha = self.indicator_alpha(ID);
        let Basis::Time(timeframe) = self.basis else {
            return;
        };
        let plot = *scene.primary_plot();
        let (flow_h, band_h) = self.bottom_bands_own(plot);
        let spot_c = self.input_color(ID, "spot_color", Color::from_rgb8(247, 147, 26));
        let perp_c = self.input_color(ID, "perp_color", Color::from_rgb8(70, 140, 255));
        let show_spot = self.input_bool(ID, "show_spot", true);
        let show_perp = self.input_bool(ID, "show_perp", true);
        let session = self.input_str(ID, "anchor", "Visible range") == "Day";
        let Some(series) = self.series.first() else {
            return;
        };
        let symbol = series.ticker_info.ticker.to_string();
        let spot_symbol = crate::spot_flow::spot_symbol(&symbol);
        let spot_bars = match (&spot_symbol, show_spot) {
            (Some(s), true) => crate::spot_flow::bars(s, &timeframe.to_string()),
            _ => std::sync::Arc::default(),
        };
        let quote_unit = exchange::unit::qty::volume_size_unit() == exchange::SizeUnit::Quote;
        let spacing = scene.logical_bar_spacing().max(0.5);
        // the bars on screen: (x, time, perp net $, spot net $)
        let mut rows: Vec<(f32, u64, Option<f64>, Option<f64>)> = Vec::new();
        for (k, _) in self.bars_with_footprint() {
            let Some(x) = Self::x_of_time(scene, k.time.as_u64()) else {
                continue;
            };
            if x < plot.x - spacing || x > plot.x + plot.width + spacing {
                continue;
            }
            let t = k.time.as_u64();
            let perp = k.volume.buy_sell().map(|(b, s)| {
                let net = b.to_f64() - s.to_f64();
                if quote_unit {
                    net
                } else {
                    net * k.close.to_f64()
                }
            });
            let spot = spot_bars
                .binary_search_by_key(&t, |b| b.0)
                .ok()
                .map(|i| spot_bars[i].1 - spot_bars[i].2);
            rows.push((x, t, perp, spot));
        }
        let top = plot.y + plot.height - flow_h - band_h;
        let bottom = top + band_h;
        frame.with_clip(plot, |frame| {
            frame.fill_rectangle(
                Point::new(plot.x, top),
                Size::new(plot.width, band_h),
                palette.background.base.color.scale_alpha(0.72),
            );
            frame.stroke(
                &canvas::Path::line(
                    Point::new(plot.x, top),
                    Point::new(plot.x + plot.width, top),
                ),
                canvas::Stroke::default()
                    .with_color(palette.background.strong.color.scale_alpha(0.5))
                    .with_width(1.0),
            );
            let mut legend_x = plot.x + 8.0;
            for (which, c, name) in [(1, perp_c, "Perp CVD"), (2, spot_c, "Spot CVD")] {
                if (which == 1 && !show_perp) || (which == 2 && !show_spot) {
                    continue;
                }
                let name = if which == 2 {
                    match &spot_symbol {
                        Some(s) => format!("{name} ({s} spot)"),
                        None => format!("{name}: no spot market"),
                    }
                } else {
                    name.to_string()
                };
                // cumulative from the first bar on screen (or each UTC day)
                let mut cum = 0.0;
                let mut day = None;
                let mut points: Vec<(f32, f64)> = Vec::new();
                for (x, t, perp, spot) in &rows {
                    let v = if which == 1 { *perp } else { *spot };
                    let Some(v) = v else { continue };
                    if session && day != Some(t / DAY_MS) {
                        day = Some(t / DAY_MS);
                        cum = 0.0;
                    }
                    cum += v;
                    points.push((*x, cum));
                }
                let label = match points.last() {
                    Some((_, v)) => format!("{name} {}", signed_money(*v)),
                    None if which == 2 && spot_symbol.is_some() => format!("{name} loading…"),
                    None => name.clone(),
                };
                text(frame, legend_x, top + 9.0, label.clone(), c, 10.5, false);
                legend_x += label.chars().count() as f32 * 10.5 * 0.6 + 16.0;
                if points.len() < 2 {
                    continue;
                }
                let lo = points.iter().map(|p| p.1).fold(f64::MAX, f64::min).min(0.0);
                let hi = points.iter().map(|p| p.1).fold(f64::MIN, f64::max).max(0.0);
                let span = (hi - lo).max(1e-9);
                let y_of = |v: f64| bottom - 4.0 - ((v - lo) / span) as f32 * (band_h - 22.0);
                let mut path = canvas::path::Builder::new();
                path.move_to(Point::new(points[0].0, y_of(points[0].1)));
                for (x, v) in points.iter().skip(1) {
                    path.line_to(Point::new(*x, y_of(*v)));
                }
                frame.stroke(
                    &path.build(),
                    canvas::Stroke::default().with_color(c).with_width(1.6),
                );
                let zero_y = y_of(0.0);
                frame.stroke(
                    &canvas::Path::line(
                        Point::new(plot.x, zero_y),
                        Point::new(plot.x + plot.width, zero_y),
                    ),
                    dashed(&[2.0, 4.0])
                        .with_color(c.scale_alpha(0.35))
                        .with_width(1.0),
                );
            }
        });
    }

    // ---- Month & Year Profiles ----------------------------------------------------------

    #[allow(clippy::too_many_lines)]
    /// Bar Replay's trades: entry arrow, take-profit (green) and stop-loss (red) zones from the
    /// entry to the exit (or to now), the exit with its reason, and a waiting order's line.
    /// The open Bar Replay position whose stop (true) or target line is under `p`
    /// (widget coordinates): (position id, stop).
    pub(super) fn replay_level_at(&self, scene: &Scene, p: Point) -> Option<(u32, bool)> {
        let marks = super::sync::replay_marks()?;
        let series = self.coordinates().series.first()?;
        if series.ticker_info.ticker.to_string() != marks.symbol {
            return None;
        }
        let plot = *scene.primary_plot();
        if !plot.contains(p) {
            return None;
        }
        let anchor = scene
            .primary
            .series_percent_anchors
            .first()
            .copied()
            .flatten();
        let spacing = scene.logical_bar_spacing().max(2.0);
        let mut best: Option<(f32, u32, bool)> = None;
        for t in marks.trades.iter().filter(|t| t.closed.is_none()) {
            let Some(x0) = Self::x_of_time(scene, t.opened) else {
                continue;
            };
            let mut x1 = Self::x_of_time(scene, marks.now).unwrap_or(x0) + spacing * 0.5;
            if t.id == super::sync::REPLAY_DRAFT_ID {
                x1 += spacing * DRAFT_BARS;
            }
            let (x0, x1) = (x0 - spacing * 0.5, x1.max(x0 + spacing));
            if p.x < x0 - 4.0 || p.x > x1 + 4.0 {
                continue;
            }
            for (price, stop) in [(t.stop, true), (t.target, false)] {
                let y = scene.map_primary_plot_with_anchor_f32(price as f32, anchor);
                let d = (y - p.y).abs();
                if d <= 5.0 && best.is_none_or(|(b, _, _)| d < b) {
                    best = Some((d, t.id, stop));
                }
            }
        }
        best.map(|(_, id, stop)| (id, stop))
    }

    /// The closed trade whose box (entry to exit, stop to target) holds `p`: its place in the
    /// history. The newest wins where boxes overlap.
    pub(super) fn replay_trade_box_at(&self, scene: &Scene, p: Point) -> Option<usize> {
        self.replay_trade_boxes(scene)
            .into_iter()
            .rev()
            .find(|(_, r)| {
                p.x >= r.x
                    && p.x <= r.x + r.width
                    && p.y >= r.y - 2.0
                    && p.y <= r.y + r.height + 2.0
            })
            .map(|(i, _)| i)
    }

    /// The ✕ at a closed trade's box corner under `p`: that trade's place in the history.
    pub(super) fn replay_trade_close_at(&self, scene: &Scene, p: Point) -> Option<usize> {
        self.replay_trade_boxes(scene)
            .into_iter()
            .rev()
            .find(|(_, r)| {
                let c = Self::replay_close_corner(*r, *scene.primary_plot());
                (p.x - c.x).abs() <= REPLAY_CLOSE_HIT && (p.y - c.y).abs() <= REPLAY_CLOSE_HIT
            })
            .map(|(i, _)| i)
    }

    /// Where a box's ✕ sits: inside its top right corner (kept in the plot when the box runs
    /// past its edge).
    fn replay_close_corner(r: iced::Rectangle, plot: iced::Rectangle) -> Point {
        Point::new(
            (r.x + r.width).min(plot.x + plot.width) - 7.0,
            r.y.max(plot.y) + 7.0,
        )
    }

    /// Every closed trade's box on the plot (its place in the history, the box).
    fn replay_trade_boxes(&self, scene: &Scene) -> Vec<(usize, iced::Rectangle)> {
        let Some(marks) = super::sync::replay_marks() else {
            return Vec::new();
        };
        let Some(series) = self.coordinates().series.first() else {
            return Vec::new();
        };
        if series.ticker_info.ticker.to_string() != marks.symbol {
            return Vec::new();
        }
        let plot = *scene.primary_plot();
        let anchor = scene
            .primary
            .series_percent_anchors
            .first()
            .copied()
            .flatten();
        let spacing = scene.logical_bar_spacing().max(2.0);
        marks
            .trades
            .iter()
            .filter_map(|t| {
                let i = t.history?;
                let (closed, _, _) = t.closed.as_ref()?;
                let x0 = Self::x_of_time(scene, t.opened)? - spacing * 0.5;
                let x1 = Self::x_of_time(scene, *closed).unwrap_or(x0) + spacing * 0.5;
                let x1 = x1.max(x0 + spacing);
                let ys = [t.entry, t.stop, t.target]
                    .map(|v| scene.map_primary_plot_with_anchor_f32(v as f32, anchor));
                if ys.iter().any(|y| !y.is_finite()) {
                    return None;
                }
                let y0 = ys.iter().copied().fold(f32::MAX, f32::min);
                let y1 = ys.iter().copied().fold(f32::MIN, f32::max);
                let r = iced::Rectangle::new(Point::new(x0, y0), Size::new(x1 - x0, y1 - y0));
                (r.x + r.width >= plot.x && r.x <= plot.x + plot.width).then_some((i, r))
            })
            .collect()
    }

    /// The waiting order whose line is at `p` (its number).
    pub(super) fn replay_order_at(&self, scene: &Scene, p: Point) -> Option<u32> {
        let marks = super::sync::replay_marks()?;
        let series = self.coordinates().series.first()?;
        if series.ticker_info.ticker.to_string() != marks.symbol {
            return None;
        }
        let plot = *scene.primary_plot();
        if !plot.contains(p) {
            return None;
        }
        let x0 = Self::x_of_time(scene, marks.now)
            .unwrap_or(plot.x)
            .max(plot.x);
        if p.x < x0 - 4.0 {
            return None;
        }
        let anchor = scene
            .primary
            .series_percent_anchors
            .first()
            .copied()
            .flatten();
        marks
            .pending
            .iter()
            .map(|(id, _, price, _)| {
                let y = scene.map_primary_plot_with_anchor_f32(*price as f32, anchor);
                ((y - p.y).abs(), *id)
            })
            .filter(|(d, _)| *d <= 5.0)
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, id)| id)
    }

    /// The price at widget y on the main price scale (bisection on the scale's mapping,
    /// so linear, log and percent scales all work).
    pub(super) fn replay_price_at(&self, scene: &Scene, y: f32) -> Option<f64> {
        let anchor = scene
            .primary
            .series_percent_anchors
            .first()
            .copied()
            .flatten();
        let map = |v: f64| scene.map_primary_plot_with_anchor_f32(v as f32, anchor);
        let marks = super::sync::replay_marks()?;
        let around = marks.trades.iter().find(|t| t.closed.is_none())?.entry;
        let (mut lo, mut hi) = (around * 0.2, around * 5.0);
        if !(lo.is_finite() && hi.is_finite() && lo < hi) {
            return None;
        }
        // y grows downwards as price falls
        for _ in 0..60 {
            let mid = (lo + hi) / 2.0;
            if map(mid) > y {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        Some((lo + hi) / 2.0)
    }

    pub(super) fn paint_replay_marks(&self, frame: &mut PaintInputs, scene: &Scene) {
        let Some(marks) = super::sync::replay_marks() else {
            return;
        };
        let Some(series) = self.coordinates().series.first() else {
            return;
        };
        if series.ticker_info.ticker.to_string() != marks.symbol {
            return;
        }
        let plot = *scene.primary_plot();
        let anchor = scene
            .primary
            .series_percent_anchors
            .first()
            .copied()
            .flatten();
        let y_of = |price: f64| scene.map_primary_plot_with_anchor_f32(price as f32, anchor);
        let spacing = scene.logical_bar_spacing().max(2.0);
        let green = Color::from_rgb8(38, 166, 154);
        let red = Color::from_rgb8(239, 83, 80);
        let long_c = Color::from_rgb8(41, 182, 246);
        let short_c = Color::from_rgb8(255, 167, 38);
        let label = |frame: &mut PaintInputs,
                     content: String,
                     x: f32,
                     y: f32,
                     color: Color,
                     above: bool| {
            frame.fill_text(canvas::Text {
                content,
                position: Point::new(x, if above { y - 3.0 } else { y + 3.0 }),
                color,
                size: 10.5.into(),
                align_x: iced::Alignment::Center.into(),
                align_y: if above {
                    iced::Alignment::End
                } else {
                    iced::Alignment::Start
                }
                .into(),
                font: crate::style::MONO,
                ..Default::default()
            });
        };
        frame.with_clip(plot, |frame| {
            for t in &marks.trades {
                let Some(x0) = Self::x_of_time(scene, t.opened) else {
                    continue;
                };
                let end_time = t.closed.as_ref().map_or(marks.now, |c| c.0);
                let draft = t.id == super::sync::REPLAY_DRAFT_ID;
                let x1 = Self::x_of_time(scene, end_time).unwrap_or(x0)
                    + spacing * 0.5
                    + if draft { spacing * DRAFT_BARS } else { 0.0 };
                let x0 = x0 - spacing * 0.5;
                let (y_e, y_s, y_t) = (y_of(t.entry), y_of(t.stop), y_of(t.target));
                if !(y_e.is_finite() && y_s.is_finite() && y_t.is_finite())
                    || x1 < plot.x
                    || x0 > plot.x + plot.width
                {
                    continue;
                }
                let w = (x1 - x0).max(spacing);
                let open = t.closed.is_none();
                let selected = t.history.is_some() && t.history == marks.selected;
                let alpha = if open { 0.22 } else { 0.13 };
                if selected {
                    let (top, bottom) = (y_e.min(y_s).min(y_t), y_e.max(y_s).max(y_t));
                    frame.stroke(
                        &canvas::Path::rectangle(
                            Point::new(x0 - 1.5, top - 1.5),
                            Size::new(w + 3.0, bottom - top + 3.0),
                        ),
                        canvas::Stroke::default()
                            .with_color(Color::from_rgb8(230, 230, 240))
                            .with_width(1.5),
                    );
                }
                frame.fill_rectangle(
                    Point::new(x0, y_e.min(y_t)),
                    Size::new(w, (y_t - y_e).abs()),
                    green.scale_alpha(alpha),
                );
                frame.fill_rectangle(
                    Point::new(x0, y_e.min(y_s)),
                    Size::new(w, (y_s - y_e).abs()),
                    red.scale_alpha(alpha),
                );
                for (y, c) in [(y_t, green), (y_s, red)] {
                    frame.stroke(
                        &canvas::Path::line(Point::new(x0, y), Point::new(x0 + w, y)),
                        canvas::Stroke::default()
                            .with_color(c.scale_alpha(0.8))
                            .with_width(1.0),
                    );
                }
                if draft {
                    frame.stroke(
                        &canvas::Path::line(Point::new(x0, y_e), Point::new(x0 + w, y_e)),
                        canvas::Stroke {
                            line_dash: canvas::LineDash {
                                segments: &[5.0, 3.0],
                                offset: 0,
                            },
                            ..Default::default()
                        }
                        .with_color(if t.long { long_c } else { short_c })
                        .with_width(1.2),
                    );
                    label(
                        frame,
                        format!(
                            "{} preview {:.2} \u{00B7} drag SL / TP",
                            if t.long { "BUY" } else { "SELL" },
                            t.entry
                        ),
                        x0 + w * 0.5,
                        y_e,
                        if t.long { long_c } else { short_c },
                        true,
                    );
                }
                if !open {
                    frame.stroke(
                        &canvas::Path::line(Point::new(x0, y_e), Point::new(x0 + w, y_e)),
                        canvas::Stroke::default()
                            .with_color(Color::from_rgb8(200, 200, 210).scale_alpha(0.8))
                            .with_width(1.0),
                    );
                }
                // the entry: an arrow with L / S under (over) the bar
                let side_c = if t.long { long_c } else { short_c };
                let xe = x0 + spacing * 0.5;
                let arrow_y = if t.long {
                    y_s.max(y_e) + 2.0
                } else {
                    y_s.min(y_e) - 2.0
                };
                label(
                    frame,
                    if t.long {
                        "\u{25B2} L".to_owned()
                    } else {
                        "S \u{25BC}".to_owned()
                    },
                    xe,
                    arrow_y,
                    side_c,
                    !t.long,
                );
                match &t.closed {
                    Some((_, exit, why)) => {
                        let y_x = y_of(*exit);
                        if y_x.is_finite() {
                            frame.stroke(
                                &canvas::Path::line(
                                    Point::new(xe, y_e),
                                    Point::new(x1 - spacing * 0.5, y_x),
                                ),
                                canvas::Stroke {
                                    line_dash: canvas::LineDash {
                                        segments: &[4.0, 3.0],
                                        offset: 0,
                                    },
                                    ..Default::default()
                                }
                                .with_color(side_c.scale_alpha(0.9))
                                .with_width(1.2),
                            );
                            let (tag, c) = match why.as_str() {
                                "take profit" => ("TP", green),
                                "stop loss" => ("SL", red),
                                "break-even" => ("BE", Color::from_rgb8(200, 200, 210)),
                                _ => ("X", Color::from_rgb8(200, 200, 210)),
                            };
                            let above = (tag == "TP") == t.long;
                            label(
                                frame,
                                format!("{tag} {:+.1}R", t.r),
                                x1 - spacing * 0.5,
                                y_x,
                                c,
                                above,
                            );
                        }
                    }
                    None => {}
                }
            }
            // a small ✕ in each closed trade's box: removes it (a test trade)
            for (_, r) in self.replay_trade_boxes(scene) {
                if r.width < 14.0 || r.height < 14.0 {
                    continue;
                }
                let c = Self::replay_close_corner(r, plot);
                let grey = Color::from_rgb8(200, 200, 210);
                frame.fill_rectangle(
                    Point::new(c.x - 5.0, c.y - 5.0),
                    Size::new(10.0, 10.0),
                    Color::BLACK.scale_alpha(0.35),
                );
                for (a, b) in [((-3.0, -3.0), (3.0, 3.0)), ((-3.0, 3.0), (3.0, -3.0))] {
                    frame.stroke(
                        &canvas::Path::line(
                            Point::new(c.x + a.0, c.y + a.1),
                            Point::new(c.x + b.0, c.y + b.1),
                        ),
                        canvas::Stroke::default()
                            .with_color(grey.scale_alpha(0.9))
                            .with_width(1.3),
                    );
                }
            }
            for (_, buy, price, text) in &marks.pending {
                let y = y_of(*price);
                if y.is_finite() {
                    let c = if *buy { long_c } else { short_c };
                    let x0 = Self::x_of_time(scene, marks.now)
                        .unwrap_or(plot.x)
                        .max(plot.x);
                    frame.stroke(
                        &canvas::Path::line(Point::new(x0, y), Point::new(plot.x + plot.width, y)),
                        canvas::Stroke {
                            line_dash: canvas::LineDash {
                                segments: &[6.0, 4.0],
                                offset: 0,
                            },
                            ..Default::default()
                        }
                        .with_color(c)
                        .with_width(1.2),
                    );
                    frame.fill_text(canvas::Text {
                        content: text.clone(),
                        position: Point::new(plot.x + plot.width - 4.0, y - 2.0),
                        color: c,
                        size: 10.5.into(),
                        align_x: iced::Alignment::End.into(),
                        align_y: iced::Alignment::End.into(),
                        font: crate::style::MONO,
                        ..Default::default()
                    });
                }
            }
        });
    }

    pub(super) fn paint_replay_entries(
        &self,
        frame: &mut PaintInputs,
        scene: &Scene,
        palette: &iced::theme::palette::Extended,
    ) {
        let Some(marks) = super::sync::replay_marks() else {
            return;
        };
        let Some(series) = self.coordinates().series.first() else {
            return;
        };
        if series.ticker_info.ticker.to_string() != marks.symbol {
            return;
        }
        self.drawing_view(scene)
            .fill_replay_draft_entries(frame, palette);
        let plot = *scene.primary_plot();
        let anchor = scene
            .primary
            .series_percent_anchors
            .first()
            .copied()
            .flatten();
        let half_bar = scene.logical_bar_spacing().max(2.0) * 0.5;
        let mut captions = Vec::new();
        frame.with_clip(plot, |frame| {
            for trade in marks
                .trades
                .iter()
                .rev()
                .filter(|trade| trade.closed.is_none())
            {
                let Some(opened_x) = Self::x_of_time(scene, trade.opened) else {
                    continue;
                };
                let y = scene.map_primary_plot_with_anchor_f32(trade.entry as f32, anchor);
                let start = (opened_x - half_bar).max(plot.x);
                let end = (Self::x_of_time(scene, marks.now).unwrap_or(opened_x) + half_bar)
                    .max(opened_x + 24.0)
                    .min(plot.x + plot.width);
                if start >= end || !(plot.y..=plot.y + plot.height).contains(&y) {
                    continue;
                }

                let ink = palette.background.base.text;
                super::drawing::replay_entry_rule(frame, start, end, y, ink);
                let side = if trade.long { "LONG" } else { "SHORT" };
                let price = scene.format_primary_price(trade.entry as f32);
                let content = format!("{side} {price}  {:+.2} ({:+.2}R)", trade.pnl, trade.r);
                let width = content.len() as f32 * 6.4 + 8.0;
                let x = (end + 5.0).min(plot.x + plot.width - width);
                if x < plot.x {
                    continue;
                }
                let base = if x >= end + 3.0 { y - 7.0 } else { y - 17.0 };
                let rect = [base, y + 3.0, y - 33.0, y + 19.0]
                    .into_iter()
                    .map(|top| Rectangle::new(Point::new(x, top), Size::new(width, 14.0)))
                    .find(|rect| {
                        rect.y >= plot.y
                            && rect.y + rect.height <= plot.y + plot.height
                            && captions
                                .iter()
                                .all(|other: &Rectangle| !other.intersects(rect))
                    });
                if let Some(rect) = rect {
                    super::drawing::paint_replay_caption(frame, rect, content, ink, palette);
                    captions.push(rect);
                }
            }
        });
    }

    /// Liquidity pools, breaker blocks and the premium / discount halves of the recent range.
    pub(super) fn paint_liquidity_and_breakers(&self, frame: &mut PaintInputs, scene: &Scene) {
        use super::smc_zones::{breakers, liquidity_pools, range};
        const ID: &str = LIQUIDITY;
        if !self.has_indicator(ID) {
            return;
        }
        let klines: Vec<exchange::Kline> = self
            .bars_with_footprint()
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        if klines.len() < 30 {
            return;
        }
        let lookback = self.input_f64(ID, "lookback", 1500.0).clamp(200.0, 5000.0) as usize;
        let klines = &klines[klines.len().saturating_sub(lookback)..];
        let bars: Vec<(f64, f64, f64, f64)> = klines
            .iter()
            .map(|k| {
                (
                    k.open.to_f64(),
                    k.high.to_f64(),
                    k.low.to_f64(),
                    k.close.to_f64(),
                )
            })
            .collect();
        let show_pools = self.input_bool(ID, "show_pools", true);
        let show_swept = self.input_bool(ID, "show_swept", false);
        let pivot_len = self.input_f64(ID, "pivot_len", 5.0).clamp(2.0, 30.0) as usize;
        let tol_atr = self.input_f64(ID, "tolerance", 0.1).clamp(0.01, 1.0);
        let show_breakers = self.input_bool(ID, "show_breakers", true);
        let structure_len = self.input_f64(ID, "structure_len", 10.0).clamp(2.0, 50.0) as usize;
        let max_breakers = self.input_f64(ID, "breakers", 4.0).clamp(1.0, 20.0) as usize;
        let show_pd = self.input_bool(ID, "show_pd", true);
        let pd_lookback = self.input_f64(ID, "pd_lookback", 100.0).clamp(10.0, 1000.0) as usize;
        let buy_c = self.input_color(ID, "bsl_color", Color::from_rgb8(239, 83, 80));
        let sell_c = self.input_color(ID, "ssl_color", Color::from_rgb8(38, 166, 154));
        let opacity = (self.input_f64(ID, "opacity", 70.0) / 100.0).clamp(0.1, 1.0) as f32;
        let n = bars.len();
        let tail = &bars[n.saturating_sub(100)..];
        let atr = tail.iter().map(|b| b.1 - b.2).sum::<f64>() / tail.len().max(1) as f64;

        let plot = *scene.primary_plot();
        let anchor = scene
            .primary
            .series_percent_anchors
            .first()
            .copied()
            .flatten();
        let y_of = |price: f64| scene.map_primary_plot_with_anchor_f32(price as f32, anchor);
        let x_of = |i: usize| Self::x_of_time(scene, klines[i].time.as_u64());
        let right = plot.x + plot.width;
        let text = |frame: &mut PaintInputs,
                    content: String,
                    x: f32,
                    y: f32,
                    color: Color,
                    above: bool| {
            frame.fill_text(canvas::Text {
                content,
                position: Point::new(x, if above { y - 2.0 } else { y + 2.0 }),
                color,
                size: 9.5.into(),
                align_x: iced::Alignment::End.into(),
                align_y: if above {
                    iced::Alignment::End
                } else {
                    iced::Alignment::Start
                }
                .into(),
                font: crate::style::MONO,
                ..Default::default()
            });
        };
        frame.with_clip(plot, |frame| {
            if show_pd && let Some((lo, hi, start)) = range(&bars, pd_lookback) {
                let x0 = x_of(start).unwrap_or(plot.x).max(plot.x);
                let mid = (lo + hi) / 2.0;
                let (y_hi, y_mid, y_lo) = (y_of(hi), y_of(mid), y_of(lo));
                if y_hi.is_finite() && y_lo.is_finite() && x0 < right {
                    let w = right - x0;
                    frame.fill_rectangle(
                        Point::new(x0, y_hi),
                        Size::new(w, y_mid - y_hi),
                        buy_c.scale_alpha(0.035 * opacity),
                    );
                    frame.fill_rectangle(
                        Point::new(x0, y_mid),
                        Size::new(w, y_lo - y_mid),
                        sell_c.scale_alpha(0.035 * opacity),
                    );
                    frame.stroke(
                        &canvas::Path::line(Point::new(x0, y_mid), Point::new(right, y_mid)),
                        canvas::Stroke {
                            line_dash: canvas::LineDash {
                                segments: &[2.0, 3.0],
                                offset: 0,
                            },
                            ..Default::default()
                        }
                        .with_color(Color::from_rgb8(150, 150, 160).scale_alpha(0.8 * opacity))
                        .with_width(1.0),
                    );
                    let grey = Color::from_rgb8(160, 160, 170).scale_alpha(opacity.max(0.6));
                    text(frame, "Premium".to_owned(), right - 4.0, y_hi, grey, false);
                    text(
                        frame,
                        format!("EQ {mid:.2}"),
                        right - 4.0,
                        y_mid,
                        grey,
                        true,
                    );
                    text(frame, "Discount".to_owned(), right - 4.0, y_lo, grey, true);
                }
            }
            if show_breakers {
                let found = breakers(&bars, structure_len);
                let live: Vec<_> = found.iter().filter(|b| b.ended_at.is_none()).collect();
                for b in live.iter().rev().take(max_breakers) {
                    let (Some(x0), y_top, y_bot) = (x_of(b.from), y_of(b.top), y_of(b.bottom))
                    else {
                        continue;
                    };
                    if !(y_top.is_finite() && y_bot.is_finite()) || x0 > right {
                        continue;
                    }
                    let c = if b.support { sell_c } else { buy_c };
                    let x0 = x0.max(plot.x);
                    let rect = canvas::Path::rectangle(
                        Point::new(x0, y_top),
                        Size::new(right - x0, (y_bot - y_top).max(1.0)),
                    );
                    frame.fill(&rect, c.scale_alpha(0.12 * opacity));
                    frame.stroke(
                        &rect,
                        canvas::Stroke::default()
                            .with_color(c.scale_alpha(0.6 * opacity))
                            .with_width(1.0),
                    );
                    let label = if b.support {
                        "Breaker (support)"
                    } else {
                        "Breaker (resistance)"
                    };
                    text(
                        frame,
                        label.to_owned(),
                        right - 4.0,
                        y_top,
                        c.scale_alpha(opacity.max(0.6)),
                        false,
                    );
                }
            }
            if show_pools {
                for pool in liquidity_pools(&bars, pivot_len, tol_atr * atr) {
                    if pool.swept_at.is_some() && !show_swept {
                        continue;
                    }
                    let (Some(x0), y) = (x_of(pool.first), y_of(pool.price)) else {
                        continue;
                    };
                    if !y.is_finite() {
                        continue;
                    }
                    let x1 = pool.swept_at.and_then(x_of).unwrap_or(right);
                    if x1 < plot.x || x0 > right {
                        continue;
                    }
                    let c = if pool.buy_side { buy_c } else { sell_c };
                    let alpha = if pool.swept_at.is_some() { 0.35 } else { 0.9 } * opacity;
                    frame.stroke(
                        &canvas::Path::line(Point::new(x0, y), Point::new(x1, y)),
                        canvas::Stroke {
                            line_dash: canvas::LineDash {
                                segments: &[6.0, 3.0],
                                offset: 0,
                            },
                            ..Default::default()
                        }
                        .with_color(c.scale_alpha(alpha))
                        .with_width(1.3),
                    );
                    let name = if pool.buy_side { "BSL" } else { "SSL" };
                    let label = match pool.swept_at {
                        Some(_) => format!("{name} swept"),
                        None => format!("{name} $$$ x{}", pool.touches),
                    };
                    text(
                        frame,
                        label,
                        x1.min(right) - 4.0,
                        y,
                        c.scale_alpha(alpha.max(0.5)),
                        pool.buy_side,
                    );
                }
            }
        });
    }

    /// RSI + MACD divergences of the higher time frames, each line tagged with its time frame.
    pub(super) fn paint_mtf_divergence(&self, frame: &mut PaintInputs, scene: &Scene) {
        use super::mtf_divergence::{Rule, divergences};
        const ID: &str = MTF_DIVERGENCE;
        if !self.has_indicator(ID) {
            return;
        }
        let Some(series) = self.coordinates().series.first() else {
            return;
        };
        let chart_ms = match self.basis {
            Basis::Time(tf) => tf.to_milliseconds(),
            Basis::Tick(_) | Basis::Event(_) => 0,
        };
        let key = data::htf_key(&series.ticker_info);
        let rule = Rule {
            rsi_len: self.input_f64(ID, "rsi_len", 14.0).clamp(2.0, 200.0) as usize,
            fast: self.input_f64(ID, "fast", 12.0).clamp(1.0, 500.0) as usize,
            slow: self.input_f64(ID, "slow", 26.0).clamp(2.0, 500.0) as usize,
            left: self.input_f64(ID, "pivot_left", 5.0).clamp(1.0, 50.0) as usize,
            right: self.input_f64(ID, "pivot_right", 5.0).clamp(1.0, 50.0) as usize,
            range_lower: self.input_f64(ID, "range_lower", 5.0).clamp(1.0, 200.0) as usize,
            range_upper: self.input_f64(ID, "range_upper", 60.0).clamp(1.0, 500.0) as usize,
        };
        let show_single = self.input_bool(ID, "show_single", false);
        let per_tf = self.input_f64(ID, "per_tf", 6.0).clamp(1.0, 50.0) as usize;
        let bull_c = self.input_color(ID, "bull_color", Color::from_rgb8(38, 166, 154));
        let bear_c = self.input_color(ID, "bear_color", Color::from_rgb8(239, 83, 80));
        let _alpha = self.indicator_alpha(ID);
        const MIN: u64 = 60_000;
        let frames: [(&str, &str, u64, f32); 4] = [
            ("tf_15m", "15m", 15 * MIN, 1.2),
            ("tf_1h", "1H", 60 * MIN, 1.6),
            ("tf_4h", "4H", 240 * MIN, 2.2),
            ("tf_d", "D", 1440 * MIN, 2.8),
        ];
        let klines: Vec<exchange::Kline> = self
            .bars_with_footprint()
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        // the chart bar inside a higher bar that made its low / high (the pivot's real place)
        let place = |open: i64, tf_ms: u64, low: bool| -> u64 {
            let start = open.max(0) as u64;
            let end = start + tf_ms;
            let a = klines.partition_point(|k| k.time.as_u64() < start);
            let b = klines.partition_point(|k| k.time.as_u64() < end);
            let inside = &klines[a..b];
            let best = if low {
                inside
                    .iter()
                    .min_by(|x, y| x.low.to_f64().total_cmp(&y.low.to_f64()))
            } else {
                inside
                    .iter()
                    .max_by(|x, y| x.high.to_f64().total_cmp(&y.high.to_f64()))
            };
            best.map_or(start, |k| k.time.as_u64())
        };
        let plot = *scene.primary_plot();
        let anchor = scene
            .primary
            .series_percent_anchors
            .first()
            .copied()
            .flatten();
        let y_of = |price: f64| scene.map_primary_plot_with_anchor_f32(price as f32, anchor);
        let now = exchange::clock::now_ms() as i64;
        frame.with_clip(plot, |frame| {
            for (input, label, tf_ms, width) in frames {
                if tf_ms <= chart_ms || !self.input_bool(ID, input, tf_ms >= 60 * MIN) {
                    continue;
                }
                let Some(bars) = data::htf::bars(key, tf_ms) else {
                    continue;
                };
                // closed bars only: a forming bar's pivot is not confirmed
                let closed = bars.partition_point(|b| b.time + tf_ms as i64 <= now);
                let found = divergences(&bars[..closed], rule);
                if std::env::var_os("VAYNEX_DEBUG_UA").is_some() {
                    log::info!(
                        "mtf divergence {label}: {} bars, {closed} closed, {} found: {:?}",
                        bars.len(),
                        found.len(),
                        found.iter().rev().take(3).collect::<Vec<_>>()
                    );
                }
                let shown: Vec<_> = found
                    .iter()
                    .filter(|d| show_single || (d.rsi && d.macd))
                    .collect();
                for d in shown.iter().rev().take(per_tf) {
                    let c = if d.bullish { bull_c } else { bear_c };
                    let from = place(d.from.0, tf_ms, d.bullish);
                    let to = place(d.to.0, tf_ms, d.bullish);
                    let (Some(x0), Some(x1)) =
                        (Self::x_of_time(scene, from), Self::x_of_time(scene, to))
                    else {
                        continue;
                    };
                    let (y0, y1) = (y_of(d.from.1), y_of(d.to.1));
                    if !(y0.is_finite() && y1.is_finite())
                        || x1 < plot.x
                        || x0 > plot.x + plot.width
                    {
                        continue;
                    }
                    let both = d.rsi && d.macd;
                    let stroke = canvas::Stroke::default()
                        .with_color(c.scale_alpha(if both { 0.95 } else { 0.6 }))
                        .with_width(width);
                    let stroke = if both {
                        stroke
                    } else {
                        canvas::Stroke {
                            line_dash: canvas::LineDash {
                                segments: &[5.0, 4.0],
                                offset: 0,
                            },
                            ..stroke
                        }
                    };
                    let axis = scene.x.axis;
                    let crosses_gap =
                        if matches!(axis, data::chart::kline::viewport::XAxis::Time { .. }) {
                            let a = klines.partition_point(|k| k.time.as_u64() < from);
                            let b = klines.partition_point(|k| k.time.as_u64() <= to);
                            let slots = axis
                                .unit_from_time(exchange::UnixMs::new(from))
                                .abs_diff(axis.unit_from_time(exchange::UnixMs::new(to)))
                                + 1;
                            slots > b.saturating_sub(a) as u64
                        } else {
                            false
                        };
                    if !crosses_gap {
                        frame.stroke(
                            &canvas::Path::line(Point::new(x0, y0), Point::new(x1, y1)),
                            stroke,
                        );
                    }
                    let what = match (d.rsi, d.macd) {
                        (true, true) => "RSI+MACD",
                        (true, false) => "RSI",
                        _ => "MACD",
                    };
                    frame.fill_text(canvas::Text {
                        content: format!("{label} {what}"),
                        position: Point::new(x1, if d.bullish { y1 + 4.0 } else { y1 - 4.0 }),
                        color: c,
                        size: 10.5.into(),
                        align_x: iced::Alignment::Center.into(),
                        align_y: if d.bullish {
                            iced::Alignment::Start
                        } else {
                            iced::Alignment::End
                        }
                        .into(),
                        font: crate::style::MONO,
                        ..Default::default()
                    });
                }
            }
        });
    }

    /// Low (and high) volume nodes of the recent range as bands to the right edge.
    pub(super) fn paint_low_volume_nodes(&self, frame: &mut PaintInputs, scene: &Scene) {
        const ID: &str = LOW_VOLUME_NODES;
        if !self.has_indicator(ID) {
            return;
        }
        let klines: Vec<exchange::Kline> = self
            .bars_with_footprint()
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        let lookback = self.input_f64(ID, "lookback", 1000.0).clamp(100.0, 5000.0) as usize;
        let tail = &klines[klines.len().saturating_sub(lookback)..];
        let Some(profile) = super::goldflow_profiles::profile_of(tail, false) else {
            return;
        };
        let threshold = self.input_f64(ID, "threshold", 25.0).clamp(5.0, 60.0) / 100.0;
        let shown = self.input_f64(ID, "zones", 6.0).clamp(1.0, 20.0) as usize;
        let show_hvn = self.input_bool(ID, "show_hvn", false);
        let lvn_c = self.input_color(ID, "lvn_color", Color::from_rgb8(90, 160, 235));
        let hvn_c = self.input_color(ID, "hvn_color", Color::from_rgb8(235, 170, 70));
        let opacity = (self.input_f64(ID, "opacity", 60.0) / 100.0).clamp(0.1, 1.0) as f32;
        // three-bin smoothing: a single quiet bin inside a busy area is no node
        let n = profile.bins.len();
        let smooth: Vec<f64> = (0..n)
            .map(|i| {
                let lo = i.saturating_sub(1);
                let hi = (i + 1).min(n - 1);
                profile.bins[lo..=hi].iter().sum::<f64>() / (hi - lo + 1) as f64
            })
            .collect();
        let poc = smooth.iter().copied().fold(0.0, f64::max);
        if poc <= 0.0 {
            return;
        }
        let price_of = |bin: usize| profile.lo + bin as f64 * profile.step;
        let last = tail.last().map_or(0.0, |k| k.close.to_f64());
        let mut nodes: Vec<(f64, f64, bool)> = interior_runs(&smooth, |v| v < threshold * poc)
            .into_iter()
            .map(|(a, b)| (price_of(a), price_of(b + 1), false))
            .collect();
        if show_hvn {
            nodes.extend(
                interior_runs(&smooth, |v| v >= 0.7 * poc)
                    .into_iter()
                    .map(|(a, b)| (price_of(a), price_of(b + 1), true)),
            );
        }
        let distance = |(lo, hi, _): &(f64, f64, bool)| {
            if last >= *lo && last <= *hi {
                0.0
            } else {
                (last - lo).abs().min((last - hi).abs())
            }
        };
        nodes.sort_by(|a, b| distance(a).total_cmp(&distance(b)));
        nodes.truncate(shown);

        let plot = *scene.primary_plot();
        let anchor = scene
            .primary
            .series_percent_anchors
            .first()
            .copied()
            .flatten();
        let y_of = |price: f64| scene.map_primary_plot_with_anchor_f32(price as f32, anchor);
        let x0 = tail
            .first()
            .and_then(|k| scene.x.axis.unit_from_time_f32(k.time))
            .map_or(plot.x, |u| scene.map_x_plot_f32(u))
            .max(plot.x);
        let right = plot.x + plot.width;
        let fmt = |v: f64| format!("{v:.2}");
        frame.with_clip(plot, |frame| {
            for (lo, hi, heavy) in nodes {
                let c = if heavy { hvn_c } else { lvn_c };
                let (y_lo, y_hi) = (y_of(lo), y_of(hi));
                if !y_lo.is_finite() || !y_hi.is_finite() {
                    continue;
                }
                let top = y_hi.min(y_lo);
                let h = (y_lo - y_hi).abs().max(1.0);
                frame.fill_rectangle(
                    Point::new(x0, top),
                    iced::Size::new(right - x0, h),
                    c.scale_alpha(0.16 * opacity),
                );
                for y in [y_lo, y_hi] {
                    frame.stroke(
                        &canvas::Path::line(Point::new(x0, y), Point::new(right, y)),
                        canvas::Stroke::default()
                            .with_color(c.scale_alpha(0.55 * opacity))
                            .with_width(1.0),
                    );
                }
                frame.fill_text(canvas::Text {
                    content: format!(
                        "{} {}-{}",
                        if heavy { "HVN" } else { "LVN" },
                        fmt(lo),
                        fmt(hi)
                    ),
                    position: Point::new(right - 4.0, top + 1.0),
                    color: c.scale_alpha(0.9 * opacity.max(0.6)),
                    size: 10.0.into(),
                    align_x: iced::Alignment::End.into(),
                    align_y: iced::Alignment::Start.into(),
                    font: crate::style::MONO,
                    ..Default::default()
                });
            }
        });
    }

    pub(super) fn paint_period_profiles(
        &self,
        frame: &mut PaintInputs,
        scene: &Scene,
        _palette: &iced::theme::palette::Extended,
    ) {
        if !self.has_indicator(PERIOD_PROFILES) {
            return;
        }
        const ID: &str = PERIOD_PROFILES;
        let _alpha = self.indicator_alpha(ID);
        use chrono::Datelike;
        let klines: Vec<exchange::Kline> = self
            .bars_with_footprint()
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        if klines.len() < 20 {
            return;
        }
        let period = self.input_str(ID, "period", "Month");
        let shown = self.input_f64(ID, "profiles", 6.0).clamp(1.0, 24.0) as usize;
        let width_frac = (self.input_f64(ID, "width", 40.0).clamp(10.0, 100.0) / 100.0) as f32;
        let show_year = self.input_bool(ID, "show_year", true);
        let show_visible = self.input_bool(ID, "show_visible", true);
        let show_prev = self.input_bool(ID, "prev_levels", true);
        let show_labels = self.input_bool(ID, "labels", true);
        let va_c = self.input_color(ID, "va_color", Color::from_rgb8(150, 150, 160));
        let out_c = self.input_color(ID, "outside_color", Color::from_rgb8(90, 90, 100));
        let poc_c = self.input_color(ID, "poc_color", Color::from_rgb8(235, 235, 240));
        let opacity = (self.input_f64(ID, "opacity", 55.0) / 100.0).clamp(0.1, 1.0) as f32;

        let plot = *scene.primary_plot();
        let anchor = scene
            .primary
            .series_percent_anchors
            .first()
            .copied()
            .flatten();
        let y_of = |price: f64| scene.map_primary_plot_with_anchor_f32(price as f32, anchor);
        let spacing = scene.logical_bar_spacing().max(0.5);
        let date = |k: &exchange::Kline| {
            chrono::DateTime::from_timestamp_millis(k.time.as_u64() as i64).map(|d| d.date_naive())
        };
        let key_of = |k: &exchange::Kline| -> (i64, String) {
            let Some(d) = date(k) else {
                return (0, String::new());
            };
            match period.as_str() {
                "Week" => {
                    let w = d.iso_week();
                    (
                        i64::from(w.year()) * 100 + i64::from(w.week()),
                        format!("Wk {} {}", w.week(), w.year()),
                    )
                }
                "Day" => (
                    i64::from(d.num_days_from_ce()),
                    d.format("%-d %b").to_string(),
                ),
                _ => (
                    i64::from(d.year()) * 12 + i64::from(d.month0()),
                    d.format("%b %Y").to_string(),
                ),
            }
        };
        let mut sessions: Vec<(usize, usize, String)> = Vec::new();
        let mut last_key = None;
        for (i, k) in klines.iter().enumerate() {
            let (key, name) = key_of(k);
            if last_key == Some(key) {
                if let Some(s) = sessions.last_mut() {
                    s.1 = i + 1;
                }
            } else {
                sessions.push((i, i + 1, name));
                last_key = Some(key);
            }
        }
        let x_of =
            |k: &exchange::Kline| Self::x_of_time(scene, k.time.as_u64()).unwrap_or(f32::NAN);
        // a profile's rows as a histogram from `x` (to the right, or to the left from `x`)
        let hist = |frame: &mut PaintInputs,
                    p: &goldflow_profiles::Profile,
                    x: f32,
                    w: f32,
                    from_right: bool| {
            let rows = 60usize;
            let row_h = (p.hi() - p.lo) / rows as f64;
            let mut rv = vec![0.0f64; rows];
            for (q, v) in p.bins.iter().enumerate() {
                let k = ((((q as f64) + 0.5) * p.step / row_h) as usize).min(rows - 1);
                rv[k] += v;
            }
            let max = rv.iter().copied().fold(0.0, f64::max).max(1e-12);
            let (va_lo, va_hi) = (p.val_price(), p.vah_price());
            for (k, v) in rv.iter().enumerate() {
                if *v <= 0.0 {
                    continue;
                }
                let price_mid = p.lo + (k as f64 + 0.5) * row_h;
                let c = if price_mid >= va_lo && price_mid <= va_hi {
                    va_c
                } else {
                    out_c
                };
                let y0 = y_of(p.lo + (k + 1) as f64 * row_h);
                let y1 = y_of(p.lo + k as f64 * row_h);
                let len = (*v / max) as f32 * w;
                let left = if from_right { x - len } else { x };
                frame.fill_rectangle(
                    Point::new(left, y0.min(y1)),
                    Size::new(len.max(0.5), (y1 - y0).abs().max(1.0) - 0.5),
                    c.scale_alpha(opacity),
                );
            }
        };
        let level = |frame: &mut PaintInputs,
                     price: f64,
                     x0: f32,
                     x1: f32,
                     c: Color,
                     width: f32,
                     dash: bool| {
            let y = y_of(price);
            let stroke = if dash {
                dashed(&[5.0, 4.0])
            } else {
                canvas::Stroke::default()
            };
            frame.stroke(
                &canvas::Path::line(Point::new(x0, y), Point::new(x1, y)),
                stroke.with_color(c).with_width(width),
            );
        };
        let right = plot.x + plot.width;
        frame.with_clip(plot, |frame| {
            let start = sessions.len().saturating_sub(shown);
            for (n, (a, b, name)) in sessions.iter().enumerate().skip(start) {
                let bars = &klines[*a..*b];
                let Some(p) = goldflow_profiles::profile_of(bars, false) else {
                    continue;
                };
                let x0 = x_of(&bars[0]);
                let x1 = x_of(&bars[bars.len() - 1]) + spacing;
                if !x0.is_finite() || x1 < plot.x || x0 > right {
                    continue;
                }
                hist(frame, &p, x0, (x1 - x0) * width_frac, false);
                for (price, tag, w) in [
                    (p.vah_price(), "VAH", 1.0),
                    (p.poc_price(), "POC", 2.0),
                    (p.val_price(), "VAL", 1.0),
                ] {
                    level(
                        frame,
                        price,
                        x0,
                        x1,
                        if tag == "POC" {
                            poc_c
                        } else {
                            va_c.scale_alpha(0.9)
                        },
                        w,
                        tag != "POC",
                    );
                    if show_labels {
                        let y = painting::marks::reserve_label_slot(
                            x1 - 150.0,
                            x1,
                            y_of(price) - 7.0,
                            12.0,
                        );
                        text(
                            frame,
                            x1 - 4.0,
                            y,
                            format!("{name} {tag} {}", price_label(price)),
                            poc_c.scale_alpha(0.85),
                            10.0,
                            true,
                        );
                    }
                }
                // the last finished period's levels run on to the right edge
                if show_prev && n + 2 == sessions.len() {
                    for (price, tag) in [
                        (p.vah_price(), "VAH"),
                        (p.poc_price(), "POC"),
                        (p.val_price(), "VAL"),
                    ] {
                        level(frame, price, x1, right, poc_c.scale_alpha(0.45), 1.0, true);
                        if show_labels {
                            let y = painting::marks::reserve_label_slot(
                                right - 220.0,
                                right,
                                y_of(price) - 7.0,
                                12.0,
                            );
                            text(
                                frame,
                                right - 6.0,
                                y,
                                format!("Previous {name} {tag} {}", price_label(price)),
                                poc_c.scale_alpha(0.7),
                                10.0,
                                true,
                            );
                        }
                    }
                }
            }
            let pinned =
                |frame: &mut PaintInputs, bars: &[exchange::Kline], left: bool, tag: &str| {
                    let Some(p) = goldflow_profiles::profile_of(bars, false) else {
                        return;
                    };
                    let w = plot.width * 0.10;
                    let x = if left { plot.x } else { right };
                    hist(frame, &p, x, w, !left);
                    for (price, name) in [
                        (p.vah_price(), "VAH"),
                        (p.poc_price(), "POC"),
                        (p.val_price(), "VAL"),
                    ] {
                        let y = y_of(price);
                        let (a, b) = if left {
                            (plot.x, plot.x + w)
                        } else {
                            (right - w, right)
                        };
                        level(
                            frame,
                            price,
                            a,
                            b,
                            poc_c.scale_alpha(0.8),
                            if name == "POC" { 2.0 } else { 1.0 },
                            name != "POC",
                        );
                        if show_labels {
                            let content = format!("{tag}{name} {}", price_label(price));
                            if left {
                                text(
                                    frame,
                                    plot.x + 4.0,
                                    y - 7.0,
                                    content,
                                    poc_c.scale_alpha(0.85),
                                    10.0,
                                    false,
                                );
                            } else {
                                text(
                                    frame,
                                    right - 4.0,
                                    y + 7.0,
                                    content,
                                    poc_c.scale_alpha(0.85),
                                    10.0,
                                    true,
                                );
                            }
                        }
                    }
                };
            if show_year && let Some(year) = klines.last().and_then(date).map(|d| d.year()) {
                let first = klines
                    .iter()
                    .position(|k| date(k).is_some_and(|d| d.year() == year))
                    .unwrap_or(0);
                pinned(frame, &klines[first..], true, "Y ");
            }
            if show_visible {
                let visible: Vec<exchange::Kline> = klines
                    .iter()
                    .filter(|k| {
                        let x = x_of(k);
                        x >= plot.x && x <= right
                    })
                    .copied()
                    .collect();
                pinned(frame, &visible, false, "");
            }
        });
    }
}

/// The One Click preview's width past the current bar, in bars.
const DRAFT_BARS: f32 = 14.0;

/// How near the ✕ of a closed Bar Replay trade a click counts (pixels each way).
const REPLAY_CLOSE_HIT: f32 = 6.0;
