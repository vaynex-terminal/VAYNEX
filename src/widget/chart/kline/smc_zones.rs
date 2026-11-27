//! Liquidity pools (equal swing highs / lows where stops rest), breaker blocks (order blocks that
//! failed and flipped) and the premium / discount halves of the recent range. Maps of where
//! orders sit, not signals.

/// One bar: open, high, low, close.
pub type Bar = (f64, f64, f64, f64);

/// Pivot highs and lows confirmed `len` bars each side (index of the pivot bar).
pub fn pivots(bars: &[Bar], len: usize) -> (Vec<usize>, Vec<usize>) {
    let (mut highs, mut lows) = (Vec::new(), Vec::new());
    if bars.len() < 2 * len + 1 {
        return (highs, lows);
    }
    for i in len..bars.len() - len {
        // strictly beyond the bars before it, at least level with the bars after (a flat
        // stretch is no pivot)
        let (before, after) = (&bars[i - len..i], &bars[i + 1..=i + len]);
        if before.iter().all(|b| b.1 < bars[i].1) && after.iter().all(|b| b.1 <= bars[i].1) {
            highs.push(i);
        }
        if before.iter().all(|b| b.2 > bars[i].2) && after.iter().all(|b| b.2 >= bars[i].2) {
            lows.push(i);
        }
    }
    (highs, lows)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pool {
    pub price: f64,
    /// First and last pivot bar of the pool.
    pub first: usize,
    pub last: usize,
    pub touches: usize,
    /// Above the highs (buy-side liquidity) or under the lows (sell-side).
    pub buy_side: bool,
    /// The bar that traded through it.
    pub swept_at: Option<usize>,
}

/// Pools of two or more pivots within `tolerance` (price) of each other.
pub fn liquidity_pools(bars: &[Bar], len: usize, tolerance: f64) -> Vec<Pool> {
    let (highs, lows) = pivots(bars, len);
    let mut out = Vec::new();
    for (buy_side, idx) in [(true, highs), (false, lows)] {
        let mut pools: Vec<Pool> = Vec::new();
        for i in idx {
            let price = if buy_side { bars[i].1 } else { bars[i].2 };
            // the pool must still be standing when this pivot formed
            let open = pools.iter_mut().rev().find(|p| {
                (p.price - price).abs() <= tolerance
                    && !bars[p.last + 1..i].iter().any(|b| {
                        if buy_side {
                            b.1 > p.price
                        } else {
                            b.2 < p.price
                        }
                    })
            });
            match open {
                Some(pool) => {
                    pool.price = if buy_side {
                        pool.price.max(price)
                    } else {
                        pool.price.min(price)
                    };
                    pool.last = i;
                    pool.touches += 1;
                }
                None => pools.push(Pool {
                    price,
                    first: i,
                    last: i,
                    touches: 1,
                    buy_side,
                    swept_at: None,
                }),
            }
        }
        for mut pool in pools.into_iter().filter(|p| p.touches >= 2) {
            pool.swept_at = (pool.last + 1..bars.len()).find(|&j| {
                if buy_side {
                    bars[j].1 > pool.price
                } else {
                    bars[j].2 < pool.price
                }
            });
            out.push(pool);
        }
    }
    out.sort_by_key(|p| p.last);
    out
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Breaker {
    pub top: f64,
    pub bottom: f64,
    /// The order block's own bar.
    pub from: usize,
    /// The close through it that made it a breaker.
    pub broken_at: usize,
    /// Support now (a failed bearish block) or resistance (a failed bullish one).
    pub support: bool,
    /// The close back through it that ended it.
    pub ended_at: Option<usize>,
}

/// Order blocks (the last opposite candle before a close beyond the latest swing pivot) that
/// price later closed through: the block flips into a breaker on the other side.
pub fn breakers(bars: &[Bar], len: usize) -> Vec<Breaker> {
    let (highs, lows) = pivots(bars, len);
    let mut blocks: Vec<(usize, bool)> = Vec::new(); // (bar, bullish block)
    let (mut hi_i, mut lo_i) = (0, 0);
    let (mut last_high, mut last_low): (Option<usize>, Option<usize>) = (None, None);
    let (mut high_used, mut low_used) = (true, true);
    for i in 0..bars.len() {
        // pivots become known `len` bars after them
        while hi_i < highs.len() && highs[hi_i] + len <= i {
            last_high = Some(highs[hi_i]);
            high_used = false;
            hi_i += 1;
        }
        while lo_i < lows.len() && lows[lo_i] + len <= i {
            last_low = Some(lows[lo_i]);
            low_used = false;
            lo_i += 1;
        }
        let close = bars[i].3;
        if let Some(h) = last_high
            && !high_used
            && close > bars[h].1
        {
            high_used = true;
            if let Some(ob) = (h..i).rev().find(|&j| bars[j].3 < bars[j].0) {
                blocks.push((ob, true));
            }
        }
        if let Some(l) = last_low
            && !low_used
            && close < bars[l].2
        {
            low_used = true;
            if let Some(ob) = (l..i).rev().find(|&j| bars[j].3 > bars[j].0) {
                blocks.push((ob, false));
            }
        }
    }
    let mut out = Vec::new();
    for (ob, bullish) in blocks {
        let (top, bottom) = (bars[ob].1, bars[ob].2);
        // a bullish block closed under is resistance now; a bearish one closed over, support
        let broken = (ob + 1..bars.len()).find(|&j| {
            if bullish {
                bars[j].3 < bottom
            } else {
                bars[j].3 > top
            }
        });
        if let Some(b) = broken {
            let ended = (b + 1..bars.len()).find(|&j| {
                if bullish {
                    bars[j].3 > top
                } else {
                    bars[j].3 < bottom
                }
            });
            out.push(Breaker {
                top,
                bottom,
                from: ob,
                broken_at: b,
                support: !bullish,
                ended_at: ended,
            });
        }
    }
    out.sort_by_key(|b| b.broken_at);
    out
}

/// The recent range (lowest low, highest high) of the last `lookback` bars.
pub fn range(bars: &[Bar], lookback: usize) -> Option<(f64, f64, usize)> {
    let start = bars.len().checked_sub(lookback.min(bars.len()))?;
    let tail = &bars[start..];
    let hi = tail.iter().map(|b| b.1).fold(f64::MIN, f64::max);
    let lo = tail.iter().map(|b| b.2).fold(f64::MAX, f64::min);
    (hi > lo).then_some((lo, hi, start))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(n: usize, price: f64) -> Vec<Bar> {
        vec![(price, price + 1.0, price - 1.0, price); n]
    }

    #[test]
    fn two_equal_highs_make_a_pool_until_swept() {
        let mut bars = flat(30, 100.0);
        bars[5].1 = 110.0;
        bars[15].1 = 110.05;
        let pools = liquidity_pools(&bars, 3, 0.2);
        assert_eq!(pools.len(), 1, "{pools:?}");
        assert!(pools[0].buy_side && pools[0].touches == 2 && pools[0].swept_at.is_none());
        bars[25].1 = 111.0;
        assert_eq!(liquidity_pools(&bars, 3, 0.2)[0].swept_at, Some(25));
    }

    #[test]
    fn a_failed_bullish_block_turns_into_resistance() {
        let mut bars = flat(40, 100.0);
        bars[5] = (100.0, 105.0, 99.0, 100.0); // swing high 105
        bars[10] = (101.0, 101.5, 97.0, 98.0); // bearish candle: the bullish block 97-101.5
        bars[12] = (99.0, 107.0, 99.0, 106.0); // closes over 105: BOS up
        bars[20] = (100.0, 100.0, 94.0, 95.0); // closes under 97: breaker
        let found = breakers(&bars, 3);
        let b = found.iter().find(|b| b.from == 10).expect("breaker");
        assert!(!b.support && b.broken_at == 20 && b.top == 101.5);
    }
}
