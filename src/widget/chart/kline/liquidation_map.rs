//! Estimated liquidation levels from the exchange's own open interest (the model behind
//! Coinglass / Coinwise style liquidation heatmaps; their data is paid, the method is public):
//! every bar's OI increase is positions opened around that bar's typical price, split long /
//! short by the candle, spread over 10x / 25x / 50x / 100x leverage; a position's liquidation
//! price is entry x (1 -+ 1 / leverage +- maintenance margin). A level lives until price trades
//! through it (liquidated) and shrinks when OI falls (positions closed).

use exchange::{Kline, UnixMs};
use std::collections::BTreeMap;

/// Leverage tiers and the share of new positions assumed at each.
pub const TIERS: [(f64, f64); 4] = [(10.0, 0.30), (25.0, 0.30), (50.0, 0.25), (100.0, 0.15)];
const MAINTENANCE_MARGIN: f64 = 0.004;

#[derive(Debug, Clone, PartialEq)]
pub struct LiqLevel {
    pub price: f64,
    /// Remaining size (OI units: coins / contracts).
    pub amount: f64,
    /// 1 = long liquidations (below the entry), -1 = short liquidations (above).
    pub side: i8,
    /// Index into TIERS.
    pub tier: usize,
    /// Bar index it was opened on.
    pub start: usize,
    /// Bar index it was liquidated on; None = still alive.
    pub end: Option<usize>,
}

/// OI at a bar: the latest value at or before the bar's time.
fn oi_at(oi: &BTreeMap<UnixMs, f64>, time: UnixMs) -> Option<f64> {
    oi.range(..=time).next_back().map(|(_, v)| *v)
}

pub fn levels(klines: &[Kline], oi: &BTreeMap<UnixMs, f64>) -> Vec<LiqLevel> {
    let mut levels: Vec<LiqLevel> = Vec::new();
    let mut previous: Option<f64> = None;
    for (i, k) in klines.iter().enumerate() {
        let (high, low) = (k.high.to_f64(), k.low.to_f64());
        // liquidate what this bar traded through
        for level in levels.iter_mut().filter(|l| l.end.is_none()) {
            if (level.side > 0 && low <= level.price) || (level.side < 0 && high >= level.price) {
                level.end = Some(i);
            }
        }
        let Some(current) = oi_at(oi, k.time) else {
            continue;
        };
        if let Some(prev) = previous.filter(|p| *p > 0.0) {
            let change = current - prev;
            if change > 0.0 {
                let price = (high + low + k.close.to_f64()) / 3.0;
                let long_share = if k.close.to_f64() >= k.open.to_f64() {
                    0.6
                } else {
                    0.4
                };
                for (tier, (leverage, weight)) in TIERS.iter().enumerate() {
                    for (side, share) in [(1i8, long_share), (-1i8, 1.0 - long_share)] {
                        let offset = 1.0 / leverage - MAINTENANCE_MARGIN;
                        levels.push(LiqLevel {
                            price: price * (1.0 - f64::from(side) * offset),
                            amount: change * weight * share,
                            side,
                            tier,
                            start: i,
                            end: None,
                        });
                    }
                }
            } else if change < 0.0 {
                // closed positions: every open level shrinks in proportion
                let factor = (current / prev).clamp(0.0, 1.0);
                for level in levels.iter_mut().filter(|l| l.end.is_none()) {
                    level.amount *= factor;
                }
            }
        }
        previous = Some(current);
    }
    levels
}

/// Coinglass-like heat colour: deep purple -> magenta -> orange -> yellow.
pub fn heat_color(t: f32) -> iced::Color {
    let stops = [
        (0.0, (45.0, 10.0, 80.0)),
        (0.35, (125.0, 30.0, 140.0)),
        (0.65, (220.0, 80.0, 90.0)),
        (0.85, (250.0, 170.0, 60.0)),
        (1.0, (255.0, 240.0, 120.0)),
    ];
    let t = t.clamp(0.0, 1.0);
    for w in stops.windows(2) {
        let (t0, c0) = w[0];
        let (t1, c1) = w[1];
        if t <= t1 {
            let f = ((t - t0) / (t1 - t0)).clamp(0.0, 1.0);
            return iced::Color::from_rgb(
                (c0.0 + (c1.0 - c0.0) * f) / 255.0,
                (c0.1 + (c1.1 - c0.1) * f) / 255.0,
                (c0.2 + (c1.2 - c0.2) * f) / 255.0,
            );
        }
    }
    iced::Color::from_rgb8(255, 240, 120)
}

/// Leverage tier colours of the side histogram (Coinwise: 10x green, 25x blue, 50x orange, 100x yellow).
pub fn tier_color(tier: usize) -> iced::Color {
    match tier {
        0 => iced::Color::from_rgb8(110, 190, 90),
        1 => iced::Color::from_rgb8(70, 150, 230),
        2 => iced::Color::from_rgb8(235, 120, 60),
        _ => iced::Color::from_rgb8(240, 200, 50),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn kline(i: u64, o: f64, h: f64, l: f64, c: f64) -> Kline {
        Kline::new(
            UnixMs::new(i * 60_000),
            o,
            h,
            l,
            c,
            exchange::Volume::TotalOnly(exchange::unit::Qty::from_f64(1.0)),
            exchange::unit::MinTicksize::new(-2),
        )
    }

    #[test]
    fn oi_rise_opens_levels_and_price_through_them_liquidates() {
        let klines = vec![
            kline(0, 100.0, 100.5, 99.5, 100.0),
            kline(1, 100.0, 100.5, 99.5, 100.5), // OI +1000 -> new levels
            kline(2, 100.5, 100.8, 89.0, 90.0),  // down through the 10x long liquidations (~90.4)
        ];
        let oi: BTreeMap<UnixMs, f64> = [(0u64, 10_000.0), (60_000, 11_000.0), (120_000, 11_000.0)]
            .into_iter()
            .map(|(t, v)| (UnixMs::new(t), v))
            .collect();
        let levels = levels(&klines, &oi);
        assert_eq!(levels.len(), 8);
        let long_10x = levels.iter().find(|l| l.side > 0 && l.tier == 0).unwrap();
        assert!(
            (long_10x.price - 100.1667 * (1.0 - 0.096)).abs() < 0.01,
            "{}",
            long_10x.price
        );
        assert_eq!(long_10x.end, Some(2));
        let short_10x = levels.iter().find(|l| l.side < 0 && l.tier == 0).unwrap();
        assert_eq!(short_10x.end, None);
        let total: f64 = levels.iter().map(|l| l.amount).sum();
        assert!((total - 1000.0).abs() < 1e-6);
    }
}
