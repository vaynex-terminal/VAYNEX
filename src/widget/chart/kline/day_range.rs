//! VAYNEX Day Range: how much of a typical day's range is used, and how far the price usually
//! still goes before the day closes, from the same hour of the last 20 days.

use super::insight::{HEAD, PAD, Panel, ROW, WIDTH};
use super::options_em::{CALM, FAST};
use super::{KlineWidget, Scene, labels, painting};
use data::chart::Basis;
use data::htf::HtfBar;
use iced::widget::canvas;
use iced::{Color, Point, Rectangle, Size};

pub(super) const DAY_RANGE: &str = "core.vaynex-day-range";
const HOUR: i64 = 3_600_000;
/// Days whose way to the close is measured: 20 held 50 % / 79 % on gold 2017-2026, longer
/// windows no better.
const DAYS: usize = 20;
const FEWEST_DAYS: usize = 10;
/// Days behind the typical range.
const TYPICAL: usize = 10;
/// Hours a whole day has at least (gold trades 23).
const WHOLE_DAY: usize = 18;
const HEIGHT: f32 = HEAD + 3.0 * ROW + 6.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Gauge {
    pub used: f64,
    pub typical: f64,
    /// Half of the days went no further than this one way until their close, and four in five.
    pub near: f64,
    pub far: f64,
    pub left_ms: i64,
    pub days: usize,
}

struct Day {
    date: u64,
    start: i64,
    hours: Vec<HtfBar>,
}

impl Day {
    fn range(&self) -> f64 {
        let high = self.hours.iter().map(|b| b.high).fold(f64::MIN, f64::max);
        let low = self.hours.iter().map(|b| b.low).fold(f64::MAX, f64::min);
        high - low
    }

    fn length(&self) -> i64 {
        self.hours.last().map_or(0, |b| b.time + HOUR - self.start)
    }

    /// The furthest up and down from the price at `at` (an hour's start) until the close.
    fn reach(&self, at: i64) -> Option<[f64; 2]> {
        let next = self.hours.partition_point(|b| b.time < at);
        let from = match self.hours.get(next) {
            Some(bar) if bar.time == at => bar.open,
            _ => self.hours.get(next.checked_sub(1)?)?.close,
        };
        Some(self.hours[next..].iter().fold([0.0_f64; 2], |[up, down], b| {
            [up.max(b.high - from), down.max(from - b.low)]
        }))
    }
}

/// The value a `share` of `sorted` stays within, between the two nearest ones.
fn quantile(sorted: &[f64], share: f64) -> f64 {
    let at = share * (sorted.len().saturating_sub(1)) as f64;
    let (low, high) = (at.floor() as usize, at.ceil() as usize);
    match (sorted.get(low), sorted.get(high)) {
        (Some(a), Some(b)) => a + (b - a) * (at - low as f64),
        _ => 0.0,
    }
}

/// `hours`: closed hourly bars, oldest first. `today`: the chart's own bars, for the hours since.
/// `date`: the trading day of a time, None while the market is shut. `now`: the chart's time.
pub(super) fn gauge(
    hours: &[HtfBar],
    today: &[HtfBar],
    date: impl Fn(i64) -> Option<u64>,
    now: i64,
) -> Option<Gauge> {
    let current = date(today.last()?.time)?;
    let mut days: Vec<Day> = Vec::new();
    for bar in hours.iter().filter(|b| b.time + HOUR <= now) {
        let Some(date) = date(bar.time) else { continue };
        match days.last_mut() {
            Some(day) if day.date == date => day.hours.push(*bar),
            _ => days.push(Day { date, start: bar.time, hours: vec![*bar] }),
        }
    }
    let mut live = Day { date: current, start: i64::MAX, hours: Vec::new() };
    if let Some(at) = days.iter().position(|d| d.date == current) {
        live = days.swap_remove(at);
    }
    for bar in today.iter().filter(|b| date(b.time) == Some(current)) {
        // a 15m chart starts the day at the same hour
        live.start = live.start.min(bar.time.div_euclid(HOUR) * HOUR);
        live.hours.push(*bar);
    }
    days.retain(|d| d.date < current && d.hours.len() >= WHOLE_DAY);
    days.sort_by_key(|d| d.date);
    if days.len() < FEWEST_DAYS {
        return None;
    }
    let sorted = |mut values: Vec<f64>| {
        values.sort_by(f64::total_cmp);
        values
    };
    let typical =
        quantile(&sorted(days.iter().rev().take(TYPICAL).map(Day::range).collect()), 0.5);
    let past = &days[days.len().saturating_sub(DAYS)..];
    let mut lengths: Vec<i64> = past.iter().map(Day::length).collect();
    lengths.sort_unstable();
    let gone = (now - live.start).max(0);
    let left_ms = (lengths[lengths.len() / 2] - gone).max(0);
    let (near, far) = if left_ms == 0 {
        (0.0, 0.0)
    } else {
        // known at each full hour; in between the way to go shrinks like the time's square root
        let at = |hour: i64| {
            let reach = past.iter().filter_map(|d| d.reach(d.start + hour * HOUR)).flatten();
            let reach = sorted(reach.collect());
            (quantile(&reach, 0.5), quantile(&reach, 0.8))
        };
        let (before, after) = (at(gone / HOUR), at(gone / HOUR + 1));
        let share = (gone % HOUR) as f64 / HOUR as f64;
        let between =
            |a: f64, b: f64| (a * a * (1.0 - share) + b * b * share).sqrt();
        (between(before.0, after.0), between(before.1, after.1))
    };
    (typical > 0.0).then(|| Gauge {
        used: live.range(),
        typical,
        near,
        far,
        left_ms,
        days: past.len(),
    })
}

/// "18.40" on gold, "1240" on BTC.
fn distance(value: f64) -> String {
    match value {
        v if v >= 1000.0 => format!("{v:.0}"),
        v if v >= 100.0 => format!("{v:.1}"),
        v if v >= 1.0 => format!("{v:.2}"),
        v => format!("{v:.4}"),
    }
}

impl KlineWidget<'_> {
    fn day_range(&self) -> Option<Gauge> {
        let Basis::Time(timeframe) = self.basis else {
            return None;
        };
        let bar_ms = timeframe.to_milliseconds() as i64;
        if bar_ms >= 24 * HOUR {
            return None;
        }
        let series = self.coordinates().series.first()?;
        let info = &series.ticker_info;
        let convert = exchange::adapter::convert::is_convert(&info.ticker);
        let date = |time: i64| {
            let time = time.max(0) as u64;
            if convert {
                crate::htf_feed::gold_date(time)
            } else {
                Some(time / (24 * HOUR as u64))
            }
        };
        let data::chart::kline::series::KlineSeriesPoints::Time(points) = series.points() else {
            return None;
        };
        let last = series.latest_point()?.kline.time.as_u64() as i64;
        let mut today: Vec<HtfBar> = points
            .rev()
            .map(|(_, p)| p.kline)
            .take_while(|k| k.time.as_u64() as i64 > last - 25 * HOUR)
            .map(|k| HtfBar {
                time: k.time.as_u64() as i64,
                open: k.open.to_f64(),
                high: k.high.to_f64(),
                low: k.low.to_f64(),
                close: k.close.to_f64(),
                volume: 0.0,
            })
            .collect();
        today.reverse();
        // in replay and while the market is shut the chart's last bar says what time it is
        let now = (exchange::clock::now_ms() as i64).min(last + bar_ms);
        let key = data::htf_key(info);
        // 20 trading days and room for holidays; asked by the day, so it is asked once
        data::htf::request_coverage(key, HOUR as u64, (now / (24 * HOUR) - 40) * 24 * HOUR);
        let hours = data::htf::bars(key, HOUR as u64)?;
        gauge(&hours, &today, date, now)
    }

    /// The panel stands on `floor`, the top of what is already at the bottom left.
    pub(super) fn paint_day_range(
        &self,
        frame: &mut painting::PaintInputs,
        scene: &Scene,
        palette: &iced::theme::palette::Extended,
        floor: f32,
    ) {
        if !self.instances_shown().any(|i| i.kind.as_str() == DAY_RANGE) {
            return;
        }
        let gauge = self.day_range();
        let plot = *scene.primary_plot();
        let ink = palette.background.base.text;
        let quiet = ink.scale_alpha(0.62);
        if let Some(gauge) = gauge.filter(|g| g.left_ms > 0)
            && self.input_bool(DAY_RANGE, "show_reach", true)
        {
            self.paint_reach(frame, scene, gauge, ink);
        }
        if !self.input_bool(DAY_RANGE, "show_panel", true)
            || plot.width < WIDTH + 120.0
            || floor - HEIGHT < plot.y + 80.0
        {
            return;
        }
        let _solid = painting::AlphaScope::new(1.0);
        let at = Point::new(plot.x + 8.0, floor - HEIGHT);
        let size = Size::new(WIDTH, HEIGHT);
        frame.fill(
            &canvas::Path::rounded_rectangle(at, size, 4.0.into()),
            Color::from_rgba8(14, 16, 22, 0.96),
        );
        let mut panel = Panel { frame, left: at.x + PAD, right: at.x + WIDTH - PAD };
        let mut y = at.y + HEAD / 2.0;
        panel.text(0.0, y, "DAY RANGE", quiet, 9.5);
        let Some(gauge) = gauge else {
            y += ROW + 3.0;
            let intraday = matches!(self.basis, Basis::Time(tf) if tf.to_milliseconds() < 24 * HOUR as u64);
            let note = if intraday { "waiting for the last days" } else { "intraday charts only" };
            panel.text(0.0, y, note, quiet, 10.0);
            return;
        };
        let minutes = gauge.left_ms / 60_000;
        let left = if minutes == 0 {
            "day over".to_owned()
        } else {
            format!("{}h {:02}m left", minutes / 60, minutes % 60)
        };
        panel.text_right(0.0, y, &left, quiet, 9.5);
        y += HEAD / 2.0 + ROW / 2.0;
        let share = gauge.used / gauge.typical;
        let color = if share >= 1.0 { FAST } else { CALM };
        panel.tip(
            y,
            ROW * 2.0,
            &[
                "Today's high to low against a typical day (the last 10).",
                "100% is no limit: half of all days go further,",
                "and a full bar does not mean a turn",
            ],
            quiet,
        );
        let used = format!("{} of {}", distance(gauge.used), distance(gauge.typical));
        panel.text(0.0, y, &used, ink, 10.0);
        panel.text_right(0.0, y, &format!("{:.0}%", share * 100.0), color, 10.0);
        y += ROW - 2.0;
        let whole = panel.right - panel.left;
        panel.frame.fill_rectangle(
            Point::new(panel.left, y - 2.0),
            Size::new(whole, 4.0),
            quiet.scale_alpha(0.3),
        );
        panel.frame.fill_rectangle(
            Point::new(panel.left, y - 2.0),
            Size::new(whole * share.clamp(0.0, 1.0) as f32, 4.0),
            color.scale_alpha(0.85),
        );
        y += ROW + 2.0;
        let from = format!("How far one way from this hour to the close, last {} days:", gauge.days);
        panel.tip(
            y,
            ROW,
            &[
                &from,
                "half stayed within the first distance, 4 in 5 within the second.",
                "How far, never which way. News goes beyond, holidays stay short",
            ],
            quiet,
        );
        panel.text(0.0, y, "TO THE CLOSE", quiet, 9.5);
        let reach = if gauge.left_ms == 0 {
            "-".to_owned()
        } else {
            format!("usually {} · far {}", distance(gauge.near), distance(gauge.far))
        };
        panel.text_right(0.0, y, &reach, ink, 10.0);
    }

    /// The same two distances up and down from the price, beside the newest candle.
    fn paint_reach(&self, frame: &mut painting::PaintInputs, scene: &Scene, gauge: Gauge, ink: Color) {
        let Some(price) = self
            .coordinates()
            .series
            .first()
            .and_then(|s| s.latest_point())
            .map(|p| p.kline.close.to_f64())
        else {
            return;
        };
        let anchor = scene.primary.series_percent_anchors.first().copied().flatten();
        let y_of = |price: f64| scene.map_primary_plot_with_anchor_f32(price as f32, anchor);
        let plot = *scene.primary_plot();
        let x = plot.x + scene.map_x_plot(0) + (scene.logical_bar_spacing() * 1.5).clamp(8.0, 60.0);
        frame.with_clip(plot, |frame| {
            let mut line = |from: Point, to: Point, width: f32, alpha: f32| {
                frame.stroke(
                    &canvas::Path::line(from, to),
                    canvas::Stroke::default().with_color(ink.scale_alpha(alpha)).with_width(width),
                );
            };
            for (reach, width, cap) in [(gauge.far, 1.0, 3.0), (gauge.near, 2.0, 4.5)] {
                let (top, bottom) = (y_of(price + reach), y_of(price - reach));
                line(Point::new(x, top), Point::new(x, bottom), width, 0.55);
                for y in [top, bottom] {
                    line(Point::new(x - cap, y), Point::new(x + cap, y), width, 0.75);
                }
            }
        });
        let (top, bottom) = (y_of(price + gauge.far), y_of(price - gauge.far));
        labels::tip(labels::Tip {
            area: Rectangle::new(Point::new(x - 6.0, top), Size::new(12.0, (bottom - top).max(1.0))),
            lines: vec![
                (
                    format!(
                        "by the close usually {:.2} - {:.2}",
                        price - gauge.near,
                        price + gauge.near
                    ),
                    ink,
                ),
                (format!("far {:.2} - {:.2}", price - gauge.far, price + gauge.far), ink),
            ],
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar(time: i64, open: f64, high: f64, low: f64, close: f64) -> HtfBar {
        HtfBar { time, open, high, low, close, volume: 0.0 }
    }

    fn utc(time: i64) -> Option<u64> {
        Some((time / (24 * HOUR)) as u64)
    }

    /// 12 days that climb a dollar an hour from 100, day after day.
    fn climbing() -> Vec<HtfBar> {
        (0..12 * 24)
            .map(|h| {
                let open = 100.0 + (h % 24) as f64;
                bar(h * HOUR, open, open + 1.0, open, open + 1.0)
            })
            .collect()
    }

    #[test]
    fn the_way_to_the_close_shrinks_with_the_hours_left() {
        let day = 12 * 24 * HOUR;
        let hours = climbing();
        let at = |now: i64| gauge(&hours, &[bar(day, 100.0, 106.0, 100.0, 106.0)], utc, now).unwrap();
        // six hours in, each past day still climbed 18 and fell 0
        let g = at(day + 6 * HOUR);
        assert_eq!((g.used, g.typical, g.left_ms, g.days), (6.0, 24.0, 18 * HOUR, 12));
        assert!((g.near - 9.0).abs() < 1e-9 && (g.far - 18.0).abs() < 1e-9, "{g:?}");
        let later = at(day + 6 * HOUR + HOUR / 2);
        assert!(later.far < 18.0 && later.far > 17.0, "{later:?}");
        // nothing left once the day is over
        let g = at(day + 24 * HOUR);
        assert_eq!((g.left_ms, g.near, g.far), (0, 0.0, 0.0));
    }

    #[test]
    fn later_bars_and_short_days_do_not_count() {
        let mut hours = climbing();
        // a holiday of ten wild hours, then bars of the future (replay)
        let holiday = 12 * 24 * HOUR;
        hours.extend((0..10).map(|h| bar(holiday + h * HOUR, 100.0, 900.0, 1.0, 100.0)));
        let day = holiday + 24 * HOUR;
        hours.extend((3..24).map(|h| bar(day + h * HOUR, 100.0, 900.0, 1.0, 100.0)));
        let today = [bar(day, 100.0, 103.0, 99.0, 101.0)];
        let g = gauge(&hours, &today, utc, day + 3 * HOUR).unwrap();
        assert_eq!((g.used, g.typical, g.days), (4.0, 24.0, 12));
        // too few days say nothing
        assert!(gauge(&hours[..9 * 24], &today, utc, day + 3 * HOUR).is_none());
    }
}
