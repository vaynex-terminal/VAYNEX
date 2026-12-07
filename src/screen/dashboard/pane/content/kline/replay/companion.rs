use exchange::{Kline, Timeframe, TradingDay};
use iced::{Color, Point, Rectangle, Renderer, Size, Theme, mouse, widget::canvas};

use super::Message;

#[derive(Clone, Copy)]
pub(super) struct Candle {
    open: f64,
    high: f64,
    low: f64,
    close: f64,
}

pub(super) fn aggregate_closed(
    bars: &[Kline],
    source: Timeframe,
    target: Timeframe,
    day: TradingDay,
    until: u64,
) -> Vec<Candle> {
    let step = source.to_milliseconds();
    let span = target.to_milliseconds();
    if source.is_calendar() || target.is_calendar() || step == 0 || span < step || span % step != 0
    {
        return Vec::new();
    }
    let mut out = Vec::new();
    for group in bars.chunk_by(|a, b| {
        target.bucket_start_in(a.time.as_u64(), day) == target.bucket_start_in(b.time.as_u64(), day)
    }) {
        let Some((first, last)) = group.first().zip(group.last()) else {
            continue;
        };
        let open = target.bucket_start_in(first.time.as_u64(), day);
        let end = target.next_bucket_start(open);
        if end > until
            || group.len() as u64 != span / step
            || first.time.as_u64() != open
            || group
                .windows(2)
                .any(|pair| pair[1].time.saturating_diff(pair[0].time) != step)
        {
            continue;
        }
        out.push(Candle {
            open: first.open.to_f64(),
            close: last.close.to_f64(),
            high: group
                .iter()
                .map(|bar| bar.high.to_f64())
                .fold(f64::NEG_INFINITY, f64::max),
            low: group
                .iter()
                .map(|bar| bar.low.to_f64())
                .fold(f64::INFINITY, f64::min),
        });
    }
    out
}

pub(super) struct CandleStrip(pub Vec<Candle>);

impl canvas::Program<Message> for CandleStrip {
    type State = ();

    fn draw(
        &self,
        _: &(),
        renderer: &Renderer,
        _: &Theme,
        bounds: Rectangle,
        _: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        let bars = &self.0[self.0.len().saturating_sub(32)..];
        let low = bars.iter().map(|bar| bar.low).fold(f64::INFINITY, f64::min);
        let high = bars
            .iter()
            .map(|bar| bar.high)
            .fold(f64::NEG_INFINITY, f64::max);
        let width = bounds.width / bars.len().max(1) as f32;
        let y = |price| {
            let ratio: f64 = (high - price) / (high - low).max(f64::EPSILON);
            3.0 + ratio as f32 * (bounds.height - 6.0).max(1.0)
        };
        for (index, bar) in bars.iter().enumerate() {
            let color = if bar.close >= bar.open {
                Color::from_rgb8(38, 185, 155)
            } else {
                Color::from_rgb8(237, 75, 90)
            };
            let x = (index as f32 + 0.5) * width;
            let (a, b) = (y(bar.open), y(bar.close));
            frame.stroke(
                &canvas::Path::line(Point::new(x, y(bar.high)), Point::new(x, y(bar.low))),
                canvas::Stroke::default().with_width(1.0).with_color(color),
            );
            frame.fill_rectangle(
                Point::new(x - width * 0.28, a.min(b)),
                Size::new((width * 0.56).max(1.0), (a - b).abs().max(1.0)),
                color,
            );
        }
        vec![frame.into_geometry()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use exchange::{Volume, unit::qty::Qty};

    #[test]
    fn companion_excludes_unclosed_or_incomplete_buckets() {
        let mut bars: Vec<_> = (0..10)
            .map(|index| {
                Kline::new(
                    index * 60_000,
                    100.,
                    105.,
                    98.,
                    101.,
                    Volume::TotalOnly(Qty::from_f64(1.)),
                    0.01.into(),
                )
            })
            .collect();
        let aggregate = |bars: &[Kline], until| {
            aggregate_closed(bars, Timeframe::M1, Timeframe::M5, TradingDay::Utc, until)
        };
        assert_eq!(aggregate(&bars, 599_999).len(), 1);
        assert_eq!(aggregate(&bars, 600_000).len(), 2);
        bars.remove(2);
        assert_eq!(aggregate(&bars, 600_000).len(), 1);
    }
}
