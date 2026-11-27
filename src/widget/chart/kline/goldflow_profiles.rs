//! GoldFlow Market Profile (MP, time at price) and Swing Profile (SP, volume of each swing leg),
//! as GoldFlowLines.pine section 10 / MT5 DrawProfiles + DrawSwingProfile: fine bins of 0.015% of
//! price (at most 300), POC = fullest bin, value area = densest bins first to 70%, drawn as 40
//! rows shaded in five density bands, POC (3 px, "naked" until traded through) and VAH / VAL.

use super::Scene;
use super::painting::{self, PaintInputs};
use crate::style;
use exchange::Kline;
use iced::widget::canvas;
use iced::{Point, Size};

#[derive(Clone, Copy)]
pub struct Style {
    pub value_area: (u8, u8, u8),
    pub outside: (u8, u8, u8),
    pub poc: (u8, u8, u8),
    pub line: (u8, u8, u8),
}

pub const MP: Style = Style {
    value_area: (140, 100, 38),
    outside: (78, 58, 28),
    poc: (240, 180, 70),
    line: (220, 170, 90),
};

/// The style inputs of a profile indicator.
#[derive(Clone, Copy)]
pub struct Look {
    /// POC / VAH / VAL and their prices.
    pub labels: bool,
    /// The value area lines (VAH / VAL).
    pub value_area_lines: bool,
    /// POC / VAH / VAL line width against the default.
    pub line_scale: f32,
    /// Histogram opacity against the default.
    pub opacity: f32,
}

impl Default for Look {
    fn default() -> Self {
        Self {
            labels: true,
            value_area_lines: true,
            line_scale: 1.0,
            opacity: 1.0,
        }
    }
}

/// `color` as the 8-bit triple a `Style` holds.
pub fn rgb8(color: iced::Color) -> (u8, u8, u8) {
    let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    (q(color.r), q(color.g), q(color.b))
}

/// One computed profile, ready to draw.
pub struct Profile {
    pub lo: f64,
    pub step: f64,
    pub bins: Vec<f64>,
    pub poc: usize,
    pub vah: usize,
    pub val: usize,
}

impl Profile {
    pub fn poc_price(&self) -> f64 {
        self.lo + (self.poc as f64 + 0.5) * self.step
    }
    pub fn vah_price(&self) -> f64 {
        self.lo + (self.vah as f64 + 1.0) * self.step
    }
    pub fn val_price(&self) -> f64 {
        self.lo + self.val as f64 * self.step
    }
    pub fn hi(&self) -> f64 {
        self.lo + self.bins.len() as f64 * self.step
    }
}

/// Pine profileOf over bars: by time (1 per bar) or by volume, spread evenly over the bins each
/// bar traded through.
pub fn profile_of(bars: &[Kline], by_time: bool) -> Option<Profile> {
    if bars.len() < 10 {
        return None;
    }
    let hi = bars
        .iter()
        .map(|k| k.high.to_f64())
        .fold(f64::MIN, f64::max);
    let lo = bars.iter().map(|k| k.low.to_f64()).fold(f64::MAX, f64::min);
    let step = (hi * 0.00015).max((hi - lo) / 300.0).max(0.01);
    let nb = ((hi - lo) / step) as usize + 1;
    let mut bins = vec![0.0; nb];
    for k in bars {
        let b0 = ((k.low.to_f64() - lo) / step) as usize;
        let b1 = (((k.high.to_f64() - lo) / step) as usize).min(nb - 1);
        let span = (b1.saturating_sub(b0) + 1) as f64;
        let weight = if by_time {
            1.0
        } else {
            k.volume.total().to_f64().max(1e-9)
        };
        for bin in bins.iter_mut().take(b1 + 1).skip(b0.min(nb - 1)) {
            *bin += weight / span;
        }
    }
    let poc = (0..nb).fold(0, |best, q| if bins[q] > bins[best] { q } else { best });
    let mut order: Vec<usize> = (0..nb).collect();
    order.sort_by(|a, b| bins[*b].total_cmp(&bins[*a]));
    let total: f64 = bins.iter().sum();
    let (mut cum, mut vah, mut val) = (0.0, poc, poc);
    for q in order {
        cum += bins[q];
        vah = vah.max(q);
        val = val.min(q);
        if cum >= 0.70 * total {
            break;
        }
    }
    Some(Profile {
        lo,
        step,
        bins,
        poc,
        vah,
        val,
    })
}

/// GoldFlow swing pivots (TLPivots): a high / low not exceeded `p` bars either side, alternating
/// high / low, a same-type pivot replacing a weaker one, and a new pivot kept only when it is at
/// least `k` x range14 away from the previous. Returns (bar index, price, +1 high / -1 low),
/// oldest first.
pub fn pivots(bars: &[Kline], p: usize, k: f64, look: usize) -> Vec<(usize, f64, i8)> {
    let n = bars.len();
    if n < p * 2 + 40 {
        return Vec::new();
    }
    let range14 = |i: usize| {
        let from = i.saturating_sub(13);
        bars[from..=i]
            .iter()
            .map(|b| b.high.to_f64() - b.low.to_f64())
            .sum::<f64>()
            / (i - from + 1) as f64
    };
    let look = look.min(n - 1 - p - 20);
    let mut out: Vec<(usize, f64, i8)> = Vec::new();
    for s in (p + 1..=look).rev() {
        let i = n - 1 - s;
        let (h, l) = (bars[i].high.to_f64(), bars[i].low.to_f64());
        let mut is_high = true;
        let mut is_low = true;
        for d in 1..=p {
            if bars[i - d].high.to_f64() > h || bars[i + d].high.to_f64() >= h {
                is_high = false;
            }
            if bars[i - d].low.to_f64() < l || bars[i + d].low.to_f64() <= l {
                is_low = false;
            }
        }
        for typ in [if is_high { 1 } else { 0 }, if is_low { -1 } else { 0 }] {
            if typ == 0 {
                continue;
            }
            let price = if typ > 0 { h } else { l };
            match out.last_mut() {
                Some(last) if last.2 == typ => {
                    if (typ > 0 && price > last.1) || (typ < 0 && price < last.1) {
                        *last = (i, price, typ);
                    }
                }
                Some(last) if (price - last.1).abs() < k * range14(i) => {}
                _ => out.push((i, price, typ)),
            }
        }
    }
    out
}

/// Pine drawProfile: 40 rows over the profile's range, bars from the left (or right) edge up
/// to `frac` of the width, five density bands from the dim colour to a bright value-area
/// colour; POC 3 px to `poc_end`, VAH / VAL 2 px to `va_end`, labelled.
#[allow(clippy::too_many_arguments)]
pub fn draw(
    frame: &mut PaintInputs,
    scene: &Scene,
    profile: &Profile,
    x0: f32,
    x1: f32,
    frac: f32,
    from_right: bool,
    style: Style,
    label: &str,
    poc_end: f32,
    naked: bool,
    va_end: f32,
    look: Look,
) {
    let anchor = scene
        .primary
        .series_percent_anchors
        .first()
        .copied()
        .flatten();
    let y_of = |price: f64| scene.map_primary_plot_with_anchor_f32(price as f32, anchor);
    let rows = 40usize;
    let row_h = (profile.hi() - profile.lo) / rows as f64;
    let mut rv = vec![0.0f64; rows];
    for (q, v) in profile.bins.iter().enumerate() {
        let k = ((((q as f64) + 0.5) * profile.step / row_h) as usize).min(rows - 1);
        rv[k] += v;
    }
    let max = rv.iter().copied().fold(0.0, f64::max).max(1e-12);
    let rgb = |(r, g, b): (u8, u8, u8)| iced::Color::from_rgb8(r, g, b);
    let lift = |c: u8| (f32::from(c) * 1.7 + 25.0).min(255.0) / 255.0;
    let (vr, vg, vb) = style.value_area;
    let top = iced::Color::from_rgb(lift(vr), lift(vg), lift(vb));
    let dim = rgb(style.outside);
    let span = (x1 - x0).abs().max(1.0) * frac;
    let min_w = (scene.logical_bar_spacing() / 3.0).max(1.0);
    for (k, v) in rv.iter().enumerate() {
        if *v <= 0.0 {
            continue;
        }
        let density = (*v / max) as f32;
        let band = ((density * 5.0) as usize).min(4);
        let t = (band as f32 + 0.5) / 5.0;
        let color = iced::Color::from_rgb(
            dim.r + (top.r - dim.r) * t,
            dim.g + (top.g - dim.g) * t,
            dim.b + (top.b - dim.b) * t,
        )
        .scale_alpha((if band >= 3 { 0.9 } else { 0.75 } * look.opacity).min(1.0));
        let y_bottom = y_of(profile.lo + k as f64 * row_h);
        let y_top = y_of(profile.lo + (k + 1) as f64 * row_h);
        let w = (span * density).max(min_w);
        let x = if from_right { x1 - w } else { x0 };
        frame.fill_rectangle(
            Point::new(x, y_top.min(y_bottom)),
            Size::new(w, (y_bottom - y_top).abs().max(1.0)),
            color,
        );
    }
    let line = |frame: &mut PaintInputs, price: f64, to: f32, color: iced::Color, width: f32| {
        let y = y_of(price);
        frame.stroke(
            &canvas::Path::line(Point::new(x0, y), Point::new(to, y)),
            canvas::Stroke::default()
                .with_color(color)
                .with_width(width),
        );
    };
    let text =
        |frame: &mut PaintInputs, x: f32, price: f64, content: String, color: iced::Color| {
            let width = content.chars().count() as f32 * 12.0 * 0.6;
            let center =
                painting::marks::reserve_label_slot(x + 4.0, x + 4.0 + width, y_of(price), 14.0);
            frame.fill_text(canvas::Text {
                content,
                position: Point::new(x + 4.0, center),
                color,
                size: 12.0.into(),
                align_x: iced::Alignment::Start.into(),
                align_y: iced::Alignment::Center.into(),
                font: style::MONO,
                ..Default::default()
            });
        };
    let (poc_c, line_c) = (rgb(style.poc), rgb(style.line));
    line(
        frame,
        profile.poc_price(),
        poc_end,
        poc_c,
        3.0 * look.line_scale,
    );
    if look.value_area_lines {
        line(
            frame,
            profile.vah_price(),
            va_end,
            line_c,
            2.0 * look.line_scale,
        );
        line(
            frame,
            profile.val_price(),
            va_end,
            line_c,
            2.0 * look.line_scale,
        );
    }
    if !look.labels {
        return;
    }
    if look.value_area_lines {
        text(
            frame,
            va_end,
            profile.vah_price(),
            format!("VAH {:.2}", profile.vah_price()),
            line_c,
        );
        text(
            frame,
            va_end,
            profile.val_price(),
            format!("VAL {:.2}", profile.val_price()),
            line_c,
        );
    }
    text(
        frame,
        poc_end,
        profile.poc_price(),
        format!(
            "{label} POC {:.2}{}",
            profile.poc_price(),
            if naked { " naked" } else { "" }
        ),
        poc_c,
    );
}

pub fn kfmt(v: f64) -> String {
    if v >= 1e6 {
        format!("{:.2}M", v / 1e6)
    } else if v >= 1e3 {
        format!("{:.1}K", v / 1e3)
    } else {
        format!("{v:.0}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use exchange::UnixMs;

    fn k(i: u64, h: f64, l: f64) -> Kline {
        Kline::new(
            UnixMs::new(i * 60_000),
            (h + l) / 2.0,
            h,
            l,
            (h + l) / 2.0,
            exchange::Volume::TotalOnly(exchange::unit::Qty::from_f64(1.0)),
            exchange::unit::MinTicksize::new(-2),
        )
    }

    #[test]
    fn time_profile_poc_is_where_most_bars_traded() {
        let mut bars: Vec<Kline> = (0..30).map(|i| k(i, 101.0, 100.0)).collect();
        bars.extend((30..35).map(|i| k(i, 106.0, 105.0)));
        let p = profile_of(&bars, true).unwrap();
        assert!(
            p.poc_price() >= 100.0 && p.poc_price() <= 101.0,
            "{}",
            p.poc_price()
        );
        assert!(p.vah_price() <= 101.5);
    }

    #[test]
    fn pivots_alternate_high_low() {
        // a zig-zag with 40-bar legs
        let bars: Vec<Kline> = (0..400u64)
            .map(|i| {
                let phase = (i / 40) % 2;
                let t = (i % 40) as f64;
                let mid = if phase == 0 { 100.0 + t } else { 140.0 - t };
                k(i, mid + 0.5, mid - 0.5)
            })
            .collect();
        let piv = pivots(&bars, 15, 4.0, 500);
        assert!(piv.len() >= 4, "{piv:?}");
        assert!(piv.windows(2).all(|w| w[0].2 != w[1].2));
    }
}
