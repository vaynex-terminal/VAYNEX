//! RSI + MACD divergences found on higher time frames (15m / 1H / 4H / D) and drawn on any
//! chart, each tagged with its time frame. Same rule as `core.vaynex-divergence-confluence`:
//! at a confirmed pivot (`left` / `right` bars each side), 5-60 bars after the previous pivot,
//! price makes a lower low (higher high) while the oscillator makes a higher low (lower high).

use data::htf::HtfBar;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rule {
    pub rsi_len: usize,
    pub fast: usize,
    pub slow: usize,
    pub left: usize,
    pub right: usize,
    pub range_lower: usize,
    pub range_upper: usize,
}

impl Default for Rule {
    fn default() -> Self {
        Self {
            rsi_len: 14,
            fast: 12,
            slow: 26,
            left: 5,
            right: 5,
            range_lower: 5,
            range_upper: 60,
        }
    }
}

/// One divergence between two pivots of the same time frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Divergence {
    /// Open time (ms) and price of the earlier pivot, then of the later one.
    pub from: (i64, f64),
    pub to: (i64, f64),
    pub bullish: bool,
    pub rsi: bool,
    pub macd: bool,
}

fn rsi(close: &[f64], len: usize) -> Vec<f64> {
    let mut out = vec![f64::NAN; close.len()];
    if close.len() <= len || len == 0 {
        return out;
    }
    let (mut gain, mut loss) = (0.0, 0.0);
    for i in 1..=len {
        let d = close[i] - close[i - 1];
        if d > 0.0 { gain += d } else { loss -= d }
    }
    gain /= len as f64;
    loss /= len as f64;
    let value = |g: f64, l: f64| {
        if l == 0.0 {
            100.0
        } else {
            100.0 - 100.0 / (1.0 + g / l)
        }
    };
    out[len] = value(gain, loss);
    for i in len + 1..close.len() {
        let d = close[i] - close[i - 1];
        gain = (gain * (len as f64 - 1.0) + d.max(0.0)) / len as f64;
        loss = (loss * (len as f64 - 1.0) + (-d).max(0.0)) / len as f64;
        out[i] = value(gain, loss);
    }
    out
}

fn ema(close: &[f64], len: usize) -> Vec<f64> {
    let k = 2.0 / (len as f64 + 1.0);
    let mut out = Vec::with_capacity(close.len());
    let mut prev = f64::NAN;
    for &c in close {
        prev = if prev.is_nan() {
            c
        } else {
            prev + k * (c - prev)
        };
        out.push(prev);
    }
    out
}

/// Every divergence among closed `bars` (oldest first).
pub fn divergences(bars: &[HtfBar], rule: Rule) -> Vec<Divergence> {
    let n = bars.len();
    let close: Vec<f64> = bars.iter().map(|b| b.close).collect();
    let rsi = rsi(&close, rule.rsi_len);
    let (fast, slow) = (ema(&close, rule.fast), ema(&close, rule.slow));
    // MACD is only trusted once the slow EMA has warmed up
    let macd: Vec<f64> = (0..n)
        .map(|i| {
            if i + 1 >= rule.slow {
                fast[i] - slow[i]
            } else {
                f64::NAN
            }
        })
        .collect();
    let is_pivot = |i: usize, low: bool| {
        if i < rule.left || i + rule.right >= n {
            return false;
        }
        let window = &bars[i - rule.left..=i + rule.right];
        if low {
            window.iter().all(|b| b.low >= bars[i].low)
        } else {
            window.iter().all(|b| b.high <= bars[i].high)
        }
    };
    let mut out = Vec::new();
    for low in [true, false] {
        let mut prev: Option<usize> = None;
        for i in 0..n {
            if !is_pivot(i, low) {
                continue;
            }
            if let Some(p) = prev {
                let gap = i - p;
                if gap >= rule.range_lower && gap <= rule.range_upper {
                    let (price, price_prev) = if low {
                        (bars[i].low, bars[p].low)
                    } else {
                        (bars[i].high, bars[p].high)
                    };
                    let price_beyond = if low {
                        price < price_prev
                    } else {
                        price > price_prev
                    };
                    let osc_against = |o: &[f64]| {
                        !o[i].is_nan()
                            && !o[p].is_nan()
                            && if low { o[i] > o[p] } else { o[i] < o[p] }
                    };
                    let (r, m) = (osc_against(&rsi), osc_against(&macd));
                    if price_beyond && (r || m) {
                        out.push(Divergence {
                            from: (bars[p].time, price_prev),
                            to: (bars[i].time, price),
                            bullish: low,
                            rsi: r,
                            macd: m,
                        });
                    }
                }
            }
            prev = Some(i);
        }
    }
    out.sort_by_key(|d| d.to.0);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar(i: i64, close: f64) -> HtfBar {
        HtfBar {
            time: i * 60_000,
            open: close,
            high: close + 0.5,
            low: close - 0.5,
            close,
            volume: 1.0,
        }
    }

    #[test]
    fn a_lower_low_on_fading_momentum_is_bullish() {
        // a sharp fall to a low, a bounce, then a slow drift to a slightly lower low
        let mut closes: Vec<f64> = (0..40).map(|i| 200.0 - f64::from(i) * 2.0).collect(); // 200 -> 122
        closes.extend((0..10).map(|i| 122.0 + f64::from(i) * 2.0)); // bounce to 140
        closes.extend((0..20).map(|i| 140.0 - f64::from(i) * 0.95)); // drift to ~121.95
        closes.extend((0..10).map(|i| 122.0 + f64::from(i) * 2.0)); // and up again
        let bars: Vec<HtfBar> = closes
            .iter()
            .enumerate()
            .map(|(i, c)| bar(i as i64, *c))
            .collect();
        let found = divergences(&bars, Rule::default());
        let bull: Vec<_> = found.iter().filter(|d| d.bullish).collect();
        assert_eq!(bull.len(), 1, "{found:?}");
        assert!(bull[0].rsi, "{:?}", bull[0]);
        assert!(bull[0].to.1 < bull[0].from.1);
    }
}
