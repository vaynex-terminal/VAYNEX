//! Implied volatility from settlement prices: CME's bulletins print what each option settled at,
//! not its IV. One smile per expiry from the out-of-the-money options (their price is all time
//! value), read at every strike of that expiry, calls and puts alike.

use super::norm_cdf;

const MIN_IV: f64 = 0.02;
const MAX_IV: f64 = 4.0;

/// Black-76 price of an option on a future, undiscounted (weeks to expiry: under 0.5 % of it).
pub(super) fn price(future: f64, strike: f64, iv: f64, t: f64, is_put: bool) -> f64 {
    let sd = iv * t.sqrt();
    let d1 = (future / strike).ln() / sd + sd / 2.0;
    let call = future * norm_cdf(d1) - strike * norm_cdf(d1 - sd);
    if is_put { call - future + strike } else { call }
}

fn implied_vol(future: f64, strike: f64, t: f64, settle: f64, is_put: bool) -> Option<f64> {
    if t <= 0.0 || future <= 0.0 || strike <= 0.0 {
        return None;
    }
    let (mut lo, mut hi) = (MIN_IV, MAX_IV);
    if settle <= price(future, strike, lo, t, is_put)
        || settle >= price(future, strike, hi, t, is_put)
    {
        return None;
    }
    for _ in 0..50 {
        let mid = (lo + hi) / 2.0;
        if price(future, strike, mid, t, is_put) < settle {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    Some((lo + hi) / 2.0)
}

/// The IV of one settlement on either side of the money: an in-the-money option holds the time
/// value of its out-of-the-money twin (put-call parity), which has to be `min_price` or more.
pub(super) fn row_iv(
    future: f64,
    strike: f64,
    years: f64,
    settle: f64,
    is_put: bool,
    min_price: f64,
) -> Option<f64> {
    let intrinsic = if is_put {
        strike - future
    } else {
        future - strike
    };
    let time_value = settle - intrinsic.max(0.0);
    if time_value < min_price {
        return None;
    }
    implied_vol(future, strike, years, time_value, strike < future)
}

/// The IV that gives a printed delta, for a settlement too small to tell or missing. Not next to
/// the money, where every IV has about the same delta. A delta of 0 or 1 is read as 0.002 / 0.998.
pub(super) fn iv_of_delta(
    future: f64,
    strike: f64,
    years: f64,
    delta: f64,
    is_put: bool,
) -> Option<f64> {
    let moneyness = (future / strike).ln();
    if years <= 0.0 || moneyness.abs() < 0.002 {
        return None;
    }
    let delta = delta.clamp(0.002, 0.998);
    let call = if is_put { 1.0 - delta } else { delta };
    let (mut lo, mut hi) = (-4.0, 4.0);
    for _ in 0..50 {
        let mid = (lo + hi) / 2.0;
        if norm_cdf(mid) < call { lo = mid } else { hi = mid }
    }
    // d1 = moneyness / sd + sd / 2, solved for sd
    let d1 = (lo + hi) / 2.0;
    let root = (d1 * d1 - 2.0 * moneyness).max(0.0).sqrt();
    let sd = if moneyness < 0.0 { d1 + root } else { d1 - root };
    let iv = sd / years.sqrt();
    (MIN_IV..=MAX_IV).contains(&iv).then_some(iv)
}

/// The size of an option's delta, as the bulletins print it (no sign on puts).
pub(super) fn delta_size(future: f64, strike: f64, iv: f64, years: f64, is_put: bool) -> f64 {
    let sd = iv * years.sqrt();
    let call = norm_cdf((future / strike).ln() / sd + sd / 2.0);
    if is_put { 1.0 - call } else { call }
}

/// (strike, IV) of one expiry, by strike.
#[derive(Debug, Default)]
pub(super) struct Smile(Vec<(f64, f64)>);

impl Smile {
    /// From (strike, IV) points; the IVs of a strike listed more than once are averaged.
    pub(super) fn from_points(mut points: Vec<(f64, f64)>) -> Self {
        points.sort_by(|a, b| a.0.total_cmp(&b.0));
        Self(
            points
                .chunk_by(|a, b| a.0 == b.0)
                .map(|same| {
                    let sum: f64 = same.iter().map(|p| p.1).sum();
                    (same[0].0, sum / same.len() as f64)
                })
                .collect(),
        )
    }

    /// `quotes`: (strike, settlement, is put). Prices under `min_price` (a few ticks) say too
    /// little about the IV and are left out.
    pub(super) fn new(
        quotes: impl Iterator<Item = (f64, f64, bool)>,
        future: f64,
        years: f64,
        min_price: f64,
    ) -> Self {
        let points = quotes
            .filter(|&(strike, settle, is_put)| {
                settle >= min_price && is_put == (strike < future)
            })
            .filter_map(|(strike, settle, is_put)| {
                implied_vol(future, strike, years, settle, is_put).map(|iv| (strike, iv))
            })
            .collect();
        Self::from_points(points)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// How far apart the two quotes around a strike are; None beyond the last ones.
    pub(super) fn gap(&self, strike: f64) -> Option<f64> {
        let next = self.0.partition_point(|p| p.0 < strike);
        Some(self.0.get(next)?.0 - self.0[next.checked_sub(1)?].0)
    }

    /// The IV at a strike: between its neighbours, flat beyond the last ones; 0 with no quotes.
    pub(super) fn at(&self, strike: f64) -> f64 {
        let next = self.0.partition_point(|p| p.0 < strike);
        match (next.checked_sub(1).map(|i| self.0[i]), self.0.get(next)) {
            (Some(a), Some(b)) => a.1 + (b.1 - a.1) * (strike - a.0) / (b.0 - a.0),
            (Some(a), None) => a.1,
            (None, Some(b)) => b.1,
            (None, None) => 0.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settlement_gives_the_iv_back() {
        let t = 20.0 / 365.0;
        for (strike, iv, is_put) in [(3800.0, 0.22, false), (3500.0, 0.27, true)] {
            let settle = price(3700.0, strike, iv, t, is_put);
            let found = implied_vol(3700.0, strike, t, settle, is_put).unwrap();
            assert!((found - iv).abs() < 1e-6, "{found} for {iv}");
        }
        // under the intrinsic value, or expired
        assert_eq!(implied_vol(3700.0, 3600.0, t, 50.0, false), None);
        assert_eq!(implied_vol(3700.0, 3800.0, 0.0, 5.0, false), None);
    }

    #[test]
    fn both_sides_of_the_money_give_the_same_iv() {
        let t = 5.0 / 365.0;
        for strike in [3650.0, 3750.0] {
            for is_put in [false, true] {
                let settle = price(3700.0, strike, 0.18, t, is_put);
                let iv = row_iv(3700.0, strike, t, settle, is_put, 0.5).unwrap();
                assert!((iv - 0.18).abs() < 1e-6);
            }
        }
        let call = delta_size(3700.0, 3650.0, 0.18, t, false);
        let put = delta_size(3700.0, 3650.0, 0.18, t, true);
        for (delta, is_put) in [(call, false), (put, true)] {
            let iv = iv_of_delta(3700.0, 3650.0, t, delta, is_put).unwrap();
            assert!((iv - 0.18).abs() < 1e-4, "{iv}");
        }
        assert_eq!(iv_of_delta(3700.0, 3700.0, t, 0.5, false), None);
        assert!(call > 0.5 && (call + put - 1.0).abs() < 1e-9);
    }

    #[test]
    fn a_smile_reads_between_its_strikes_and_skips_the_money_side() {
        let t = 20.0 / 365.0;
        let quote = |k: f64, iv: f64, put: bool| (k, price(3700.0, k, iv, t, put), put);
        let quotes = [
            quote(3600.0, 0.24, true),
            quote(3800.0, 0.20, false),
            quote(3900.0, 0.22, false),
            // in the money: ignored
            quote(3600.0, 0.90, false),
        ];
        let smile = Smile::new(quotes.into_iter(), 3700.0, t, 0.5);
        assert!((smile.at(3700.0) - 0.22).abs() < 1e-6);
        assert!((smile.at(3850.0) - 0.21).abs() < 1e-6);
        assert!((smile.at(3000.0) - 0.24).abs() < 1e-6);
        assert!((smile.at(4500.0) - 0.22).abs() < 1e-6);
        assert_eq!(Smile::default().at(3700.0), 0.0);
    }
}
