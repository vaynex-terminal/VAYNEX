//! Swing-structure tools from the user's MT5 set: harmonic XABCD patterns, an automatic Elliott
//! impulse count, and critical zones (prices many swings turned at). All work on the swing pivots
//! of the chart's candles; they describe structure, they are not entry signals.

use exchange::Kline;

/// Alternating swing pivots: (bar index, price, +1 high / -1 low), oldest first.
pub type Pivot = (usize, f64, i8);

fn range14(bars: &[Kline], i: usize) -> f64 {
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

// ── harmonic patterns ──

#[derive(Debug, Clone, PartialEq)]
pub struct Harmonic {
    pub name: &'static str,
    pub bullish: bool,
    /// X, A, B, C, D
    pub points: [Pivot; 5],
    pub ab_xa: f64,
    pub ad_xa: f64,
}

/// (name, AB/XA range, BC/AB range, CD/BC range, AD/XA range): Scott Carney's ratios with the
/// ~5 % tolerance harmonic scanners use. The Cypher is measured differently (see `fit`).
const HARMONICS: [(&str, (f64, f64), (f64, f64), (f64, f64), (f64, f64)); 7] = [
    (
        "Gartley",
        (0.58, 0.66),
        (0.35, 0.92),
        (1.10, 1.70),
        (0.75, 0.82),
    ),
    (
        "Bat",
        (0.35, 0.52),
        (0.35, 0.92),
        (1.55, 2.70),
        (0.85, 0.92),
    ),
    (
        "Alt Bat",
        (0.30, 0.40),
        (0.35, 0.92),
        (1.95, 3.70),
        (1.09, 1.17),
    ),
    (
        "Butterfly",
        (0.75, 0.82),
        (0.35, 0.92),
        (1.55, 2.30),
        (1.22, 1.45),
    ),
    (
        "Crab",
        (0.35, 0.66),
        (0.35, 0.92),
        (2.10, 3.70),
        (1.55, 1.70),
    ),
    (
        "Deep Crab",
        (0.85, 0.92),
        (0.35, 0.92),
        (1.95, 3.70),
        (1.55, 1.70),
    ),
    (
        "Shark",
        (0.0, 99.0),
        (1.10, 1.65),
        (1.55, 2.30),
        (0.85, 1.15),
    ),
];

/// Cypher: B 0.382-0.618 of XA, C beyond A at 1.13-1.414 of XA (from X), D 0.786 of XC.
const CYPHER_AB: (f64, f64) = (0.35, 0.66);
const CYPHER_XC: (f64, f64) = (1.10, 1.45);
const CYPHER_D_XC: (f64, f64) = (0.75, 0.82);

fn within(v: f64, (lo, hi): (f64, f64)) -> bool {
    v >= lo && v <= hi
}

/// The first pattern X, A, B, C, D (prices) fit: (name, AB/XA, AD/XA).
fn fit(p: [f64; 5]) -> Option<(&'static str, f64, f64)> {
    let [x, a, b, c, d] = p;
    let xa = (a - x).abs();
    let ab = (b - a).abs();
    let bc = (c - b).abs();
    let cd = (d - c).abs();
    let ad = (d - a).abs();
    if xa <= 0.0 || ab <= 0.0 || bc <= 0.0 {
        return None;
    }
    let (r_ab, r_bc, r_cd, r_ad) = (ab / xa, bc / ab, cd / bc, ad / xa);
    // the legs must alternate: X-A, A-B, B-C, C-D each reverse the previous one
    let alternates = (a - x) * (b - a) < 0.0 && (b - a) * (c - b) < 0.0 && (c - b) * (d - c) < 0.0;
    if !alternates {
        return None;
    }
    for (name, ab_r, bc_r, cd_r, ad_r) in HARMONICS {
        if within(r_ab, ab_r) && within(r_bc, bc_r) && within(r_cd, cd_r) && within(r_ad, ad_r) {
            return Some((name, r_ab, r_ad));
        }
    }
    let xc = (c - x).abs();
    let c_beyond_a = (c - a) * (a - x) > 0.0;
    if c_beyond_a
        && within(r_ab, CYPHER_AB)
        && within(xc / xa, CYPHER_XC)
        && xc > 0.0
        && within(cd / xc, CYPHER_D_XC)
    {
        return Some(("Cypher", r_ab, r_ad));
    }
    None
}

/// The harmonic a drawn X, A, B, C, D (prices) fits, if any (used by the XABCD drawing tool).
pub fn classify(prices: &[f64]) -> Option<&'static str> {
    let p: [f64; 5] = prices.try_into().ok()?;
    fit(p).map(|(name, _, _)| name)
}

/// Every five consecutive alternating pivots checked against the ratio tables; the first match
/// per window. Bullish = D is a low (X low too): the pattern completes at a potential low.
pub fn harmonics(pivots: &[Pivot]) -> Vec<Harmonic> {
    let mut found = Vec::new();
    for w in pivots.windows(5) {
        let [x, a, b, c, d] = [w[0], w[1], w[2], w[3], w[4]];
        if let Some((name, ab_xa, ad_xa)) = fit([x.1, a.1, b.1, c.1, d.1]) {
            found.push(Harmonic {
                name,
                bullish: d.2 < 0,
                points: [x, a, b, c, d],
                ab_xa,
                ad_xa,
            });
        }
    }
    found
}

/// A pattern whose X, A, B, C already fit: where D would complete it (the potential reversal
/// zone from the AD / XA band).
#[derive(Debug, Clone, PartialEq)]
pub struct Developing {
    pub name: &'static str,
    pub bullish: bool,
    pub points: [Pivot; 4],
    /// PRZ price band (low, high)
    pub prz: (f64, f64),
}

/// The newest X-A-B-C (the last four pivots) checked against every pattern's AB and BC bands;
/// for each that fits, D's zone = A -+ AD band x XA, in the direction away from C (the Cypher:
/// 0.786 of XC back from C).
pub fn developing(pivots: &[Pivot]) -> Vec<Developing> {
    let Some(w) = pivots.len().checked_sub(4).map(|i| &pivots[i..]) else {
        return Vec::new();
    };
    let [x, a, b, c] = [w[0], w[1], w[2], w[3]];
    let xa = (a.1 - x.1).abs();
    let ab = (b.1 - a.1).abs();
    let bc = (c.1 - b.1).abs();
    if xa <= 0.0 || ab <= 0.0 {
        return Vec::new();
    }
    let (r_ab, r_bc) = (ab / xa, bc / ab);
    // D comes after C, so D is the opposite type of C: a low when C is a high (bullish)
    let bullish = c.2 > 0;
    let dir = if bullish { -1.0 } else { 1.0 };
    let mut out: Vec<Developing> = HARMONICS
        .iter()
        .filter(|(_, ab_r, bc_r, _, _)| within(r_ab, *ab_r) && within(r_bc, *bc_r))
        .map(|(name, _, _, _, (ad_lo, ad_hi))| {
            let p1 = a.1 + dir * ad_lo * xa;
            let p2 = a.1 + dir * ad_hi * xa;
            Developing {
                name,
                bullish,
                points: [x, a, b, c],
                prz: (p1.min(p2), p1.max(p2)),
            }
        })
        .collect();
    let xc = (c.1 - x.1).abs();
    if (c.1 - a.1) * (a.1 - x.1) > 0.0 && within(r_ab, CYPHER_AB) && within(xc / xa, CYPHER_XC) {
        let p1 = c.1 + (x.1 - c.1) * CYPHER_D_XC.0;
        let p2 = c.1 + (x.1 - c.1) * CYPHER_D_XC.1;
        out.push(Developing {
            name: "Cypher",
            bullish,
            points: [x, a, b, c],
            prz: (p1.min(p2), p1.max(p2)),
        });
    }
    out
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
    fn bullish_gartley_is_found() {
        // X=100 (low), A=200, B=138.2 (0.618), C=176.4 (0.618 of AB), D=121.4 (0.786 XA)
        let p = [
            (0, 100.0, -1),
            (10, 200.0, 1),
            (20, 138.2, -1),
            (30, 176.4, 1),
            (40, 121.4, -1),
        ];
        let h = harmonics(&p);
        assert_eq!(h.len(), 1, "{h:?}");
        assert_eq!(h[0].name, "Gartley");
        assert!(h[0].bullish);
    }

    #[test]
    fn cypher_is_measured_from_xc() {
        // X=100, A=200, B=150 (0.5 XA), C=230 (1.3 XA from X), D=230-0.786*130=127.8
        let p = [
            (0, 100.0, -1),
            (10, 200.0, 1),
            (20, 150.0, -1),
            (30, 230.0, 1),
            (40, 127.8, -1),
        ];
        let h = harmonics(&p);
        assert_eq!(h.len(), 1, "{h:?}");
        assert_eq!(h[0].name, "Cypher");
        // the developing Cypher's D zone sits at 0.75-0.82 of XC back from C
        let d = developing(&p[..4]);
        let cypher = d.iter().find(|d| d.name == "Cypher").unwrap();
        assert!(cypher.prz.0 < 127.8 && cypher.prz.1 > 127.8, "{cypher:?}");
    }

    #[test]
    fn bat_and_classify() {
        // X=100, A=200, B=155 (0.45), C=185 (0.667 AB), D=111.4 (0.886 XA)
        assert_eq!(classify(&[100.0, 200.0, 155.0, 185.0, 111.4]), Some("Bat"));
        // not alternating -> nothing
        assert_eq!(classify(&[100.0, 200.0, 250.0, 185.0, 111.4]), None);
    }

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
