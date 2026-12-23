//! Swing-structure tools from the user's MT5 set: an automatic Elliott impulse count and
//! critical zones (prices many swings turned at); `harmonic` has the harmonic patterns. All work on the swing pivots
//! of the chart's candles; they describe structure, they are not entry signals.

use exchange::Kline;

/// Alternating swing pivots: (bar index, price, +1 high / -1 low), oldest first.
pub type Pivot = (usize, f64, i8);

pub(super) fn range14(bars: &[Kline], i: usize) -> f64 {
    let from = i.saturating_sub(13);
    bars[from..=i]
        .iter()
        .map(|b| b.high.to_f64() - b.low.to_f64())
        .sum::<f64>()
        / (i - from + 1) as f64
}

/// Zig-zag of pivots `p` bars each side, alternating, each leg at least `k` x range14.
pub fn zigzag(bars: &[Kline], p: usize, k: f64) -> Vec<Pivot> {
    super::goldflow_profiles::pivots(bars, p, k, bars.len())
}

// ── Elliott ──

/// The zig-zag plus the swing still forming: the extreme since the last confirmed pivot, in
/// the other direction, when it has moved at least `k` x range14 (Elliott counts otherwise
/// lag by the pivot confirmation and a whole wave).
pub fn with_live_pivot(bars: &[Kline], pivots: &[Pivot], k: f64) -> Vec<Pivot> {
    let mut out = pivots.to_vec();
    let Some(&(last, price, typ)) = pivots.last() else {
        return out;
    };
    if last + 1 >= bars.len() {
        return out;
    }
    let after = &bars[last + 1..];
    let (index, extreme) = if typ > 0 {
        after
            .iter()
            .enumerate()
            .min_by(|a, b| a.1.low.to_f64().total_cmp(&b.1.low.to_f64()))
            .map(|(i, b)| (last + 1 + i, b.low.to_f64()))
            .unwrap_or((last, price))
    } else {
        after
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.high.to_f64().total_cmp(&b.1.high.to_f64()))
            .map(|(i, b)| (last + 1 + i, b.high.to_f64()))
            .unwrap_or((last, price))
    };
    if (extreme - price).abs() >= k * range14(bars, bars.len() - 1) {
        out.push((index, extreme, -typ));
    }
    out
}

#[derive(Debug, Clone, PartialEq)]
pub struct Elliott {
    /// 0 (start), 1, 2, 3, 4, 5
    pub impulse: [Pivot; 6],
    /// A, B, C after wave 5 when the pivots are there
    pub correction: Vec<Pivot>,
    pub bullish: bool,
}

/// The newest run of six pivots that keeps Elliott's three hard impulse rules: wave 2 does not
/// retrace past the start of wave 1, wave 3 is not the shortest of 1 / 3 / 5, wave 4 does not
/// enter wave 1's price range; and wave 3 goes beyond wave 1's end.
pub fn elliott(pivots: &[Pivot]) -> Option<Elliott> {
    if pivots.len() < 6 {
        return None;
    }
    for start in (0..=pivots.len() - 6).rev() {
        let w = &pivots[start..start + 6];
        let up = w[0].2 < 0; // starts at a low: bullish impulse
        let s = if up { 1.0 } else { -1.0 };
        let p: Vec<f64> = w.iter().map(|v| v.1 * s).collect();
        let (w1, w3, w5) = (p[1] - p[0], p[3] - p[2], p[5] - p[4]);
        let rules = w1 > 0.0
            && w3 > 0.0
            && w5 > 0.0
            && p[2] > p[0]
            && p[3] > p[1]
            && !(w3 < w1 && w3 < w5)
            && p[4] > p[1]
            && p[5] > p[3];
        if rules {
            let correction = pivots[start + 6..].iter().take(3).copied().collect();
            return Some(Elliott {
                impulse: [w[0], w[1], w[2], w[3], w[4], w[5]],
                correction,
                bullish: up,
            });
        }
    }
    None
}

// ── critical zones ──

#[derive(Debug, Clone, PartialEq)]
pub struct CriticalZone {
    pub price: f64,
    pub touches: usize,
    /// More highs than lows: price turned down here (resistance-like)
    pub resistance: bool,
    pub first_bar: usize,
}

/// Swing highs / lows (`p` bars each side) of the last `look` bars clustered within
/// `tolerance_atr` x range14 of each other; clusters with at least `min_touches` turns, the
/// strongest first.
pub fn critical_zones(
    bars: &[Kline],
    p: usize,
    look: usize,
    tolerance_atr: f64,
    min_touches: usize,
) -> Vec<CriticalZone> {
    let n = bars.len();
    if n < 2 * p + 20 {
        return Vec::new();
    }
    let atr = range14(bars, n - 1);
    let tolerance = tolerance_atr * atr;
    let mut swings: Vec<(f64, bool, usize)> = Vec::new();
    for i in n.saturating_sub(look).max(p)..n - p {
        let (h, l) = (bars[i].high.to_f64(), bars[i].low.to_f64());
        let around = || (i - p..=i + p).filter(move |j| *j != i);
        if around().all(|j| bars[j].high.to_f64() <= h) {
            swings.push((h, true, i));
        }
        if around().all(|j| bars[j].low.to_f64() >= l) {
            swings.push((l, false, i));
        }
    }
    swings.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut zones: Vec<CriticalZone> = Vec::new();
    let mut i = 0;
    while i < swings.len() {
        let mut j = i;
        while j + 1 < swings.len() && swings[j + 1].0 - swings[i].0 <= tolerance {
            j += 1;
        }
        let group = &swings[i..=j];
        if group.len() >= min_touches {
            let price = group.iter().map(|s| s.0).sum::<f64>() / group.len() as f64;
            let highs = group.iter().filter(|s| s.1).count();
            zones.push(CriticalZone {
                price,
                touches: group.len(),
                resistance: highs * 2 >= group.len(),
                first_bar: group.iter().map(|s| s.2).min().unwrap_or(0),
            });
            i = j + 1;
        } else {
            i += 1;
        }
    }
    zones.sort_by(|a, b| b.touches.cmp(&a.touches));
    zones
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elliott_impulse_rules() {
        // 0=100, 1=120, 2=110, 3=150, 4=130, 5=160, then A=140, B=150, C=125
        let p = [
            (0, 100.0, -1),
            (5, 120.0, 1),
            (10, 110.0, -1),
            (15, 150.0, 1),
            (20, 130.0, -1),
            (25, 160.0, 1),
            (30, 140.0, -1),
            (35, 150.0, 1),
            (40, 125.0, -1),
        ];
        let e = elliott(&p).unwrap();
        assert!(e.bullish);
        assert_eq!(e.impulse[0].1, 100.0);
        assert_eq!(e.correction.len(), 3);
        // wave 4 overlapping wave 1 (4 = 115 < 120) breaks the rule
        let mut bad = p;
        bad[4] = (20, 115.0, -1);
        assert!(elliott(&bad[..6]).is_none());
    }
}
