//! Harmonic patterns (XABCD and AB=CD) on the chart's swing points. A pattern is taken when its D
//! is confirmed, so it never moves or disappears afterwards (a zig-zag that shows the swing still
//! forming redraws most of its patterns); from then on it is followed to its targets or its stop.
//! The best-fitting pattern is named, not the first one within reach.
//!
//! Measured on a year of gold (Dec 2025 - Nov 2026, 5m / 15m / 1h): price turns at D about as
//! often as chance gives, so the levels are a plan to manage, not a forecast.

use super::patterns::{Pivot, range14};
use exchange::Kline;

struct Ratios {
    name: &'static str,
    /// AB / XA
    b: (f64, f64),
    /// BC / AB
    c: (f64, f64),
    /// CD / BC
    cd: (f64, f64),
    /// AD / XA
    d: (f64, f64),
}

const fn ratios(
    name: &'static str,
    b: (f64, f64),
    c: (f64, f64),
    cd: (f64, f64),
    d: (f64, f64),
) -> Ratios {
    Ratios { name, b, c, cd, d }
}

const BC: (f64, f64) = (0.382, 0.886);

/// Scott Carney's ratios.
const TABLE: [Ratios; 7] = [
    ratios("Gartley", (0.618, 0.618), BC, (1.13, 1.618), (0.786, 0.786)),
    ratios("Bat", (0.382, 0.5), BC, (1.618, 2.618), (0.886, 0.886)),
    ratios("Alt Bat", (0.382, 0.382), BC, (2.0, 3.618), (1.13, 1.13)),
    ratios("Butterfly", (0.786, 0.786), BC, (1.618, 2.24), (1.27, 1.414)),
    ratios("Crab", (0.382, 0.618), BC, (2.24, 3.618), (1.618, 1.618)),
    ratios("Deep Crab", (0.886, 0.886), BC, (2.0, 3.618), (1.618, 1.618)),
    ratios("Shark", (0.382, 0.618), (1.13, 1.618), (1.618, 2.24), (0.886, 1.13)),
];
/// The Cypher is measured from X to C: B 0.382-0.618 of XA, C 1.13-1.414 of XA, D 0.786 of XC.
const CYPHER: &str = "Cypher";
const CYPHER_B: (f64, f64) = (0.382, 0.618);
const CYPHER_C: (f64, f64) = (1.13, 1.414);
const CYPHER_D: f64 = 0.786;
/// Four points: C 0.382-0.886 of AB, CD as long as AB.
const ABCD: &str = "AB=CD";

/// The patterns looked for: (name, input id).
pub const NAMES: [(&str, &str); 6] = [
    ("Gartley", "gartley"),
    ("Bat", "bat"),
    ("Butterfly", "butterfly"),
    ("Crab", "crab"),
    ("Shark", "shark"),
    (CYPHER, "cypher"),
];

#[derive(Debug, Clone, Copy)]
pub struct Options {
    /// How far a ratio may be off, as a share of it (0.1 = 10 %).
    pub tolerance: f64,
    /// In the order of `NAMES`; Alt Bat goes with Bat, Deep Crab with Crab.
    pub on: [bool; 6],
    pub abcd: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            tolerance: 0.1,
            on: [true; 6],
            abcd: false,
        }
    }
}

impl Options {
    fn wants(&self, name: &str) -> bool {
        NAMES
            .iter()
            .zip(self.on)
            .any(|((known, _), on)| on && name.ends_with(known))
    }
}

/// How far `v` is outside a band, as a share of the band's edge.
fn off(v: f64, (lo, hi): (f64, f64)) -> f64 {
    if v < lo {
        (lo - v) / lo
    } else if v > hi {
        (v - hi) / hi
    } else {
        0.0
    }
}

fn reverses(p: &[f64]) -> bool {
    p.windows(3).all(|w| (w[1] - w[0]) * (w[2] - w[1]) < 0.0)
}

/// The pattern X, A, B, C, D fit best and its largest deviation. CD / BC counts half: it follows
/// from the other three.
fn fit(p: [f64; 5], options: &Options) -> Option<(&'static str, f64)> {
    if !reverses(&p) {
        return None;
    }
    let [x, a, b, c, d] = p;
    let leg = |from: f64, to: f64| (to - from).abs();
    let (xa, ab, bc) = (leg(x, a), leg(a, b), leg(b, c));
    let mut best: Option<(&'static str, f64)> = None;
    let mut offer = |name, deviation: f64| {
        if options.wants(name)
            && deviation <= options.tolerance
            && best.is_none_or(|(_, known)| deviation < known)
        {
            best = Some((name, deviation));
        }
    };
    for r in &TABLE {
        offer(
            r.name,
            off(ab / xa, r.b)
                .max(off(bc / ab, r.c))
                .max(off(leg(c, d) / bc, r.cd) * 0.5)
                .max(off(leg(a, d) / xa, r.d)),
        );
    }
    let xc = leg(x, c);
    if (c - a) * (a - x) > 0.0 {
        offer(
            CYPHER,
            off(ab / xa, CYPHER_B)
                .max(off(xc / xa, CYPHER_C))
                .max(off(leg(c, d) / xc, (CYPHER_D, CYPHER_D))),
        );
    }
    best
}

fn fit_abcd(p: [f64; 4], options: &Options) -> Option<f64> {
    let [a, b, c, d] = p;
    let ab = (b - a).abs();
    let deviation =
        off((c - b).abs() / ab, BC).max(off((d - c).abs() / ab, (1.0, 1.0)));
    (options.abcd && reverses(&p) && deviation <= options.tolerance).then_some(deviation)
}

/// The harmonic a drawn X, A, B, C, D (prices) fits, if any (used by the XABCD drawing tool).
pub fn classify(prices: &[f64]) -> Option<&'static str> {
    fit(prices.try_into().ok()?, &Options::default()).map(|(name, _)| name)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// Closed or traded through the stop.
    Stopped,
    /// The third target.
    Target,
    /// Too many bars without either.
    Expired,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Pattern {
    pub name: &'static str,
    /// D is a low.
    pub bullish: bool,
    /// X (when it has one), A, B, C, D.
    pub points: Vec<Pivot>,
    pub deviation: f64,
    /// The bar at whose close D was confirmed, and that close.
    pub confirmed: usize,
    pub entry: f64,
    /// Half an average bar beyond D.
    pub stop: f64,
    /// 0.382, 0.618 and 1.0 of the way from D back to A.
    pub targets: [f64; 3],
    /// Targets price has reached since D.
    pub reached: u8,
    /// Where and how it was over.
    pub end: Option<(usize, End)>,
}

impl Pattern {
    pub fn d(&self) -> Pivot {
        self.points[self.points.len() - 1]
    }

    fn follow(&mut self, bars: &[Kline]) {
        let sign = if self.bullish { 1.0 } else { -1.0 };
        for (i, bar) in bars.iter().enumerate().skip(self.d().0 + 1) {
            let (worst, best) = if self.bullish {
                (bar.low.to_f64(), bar.high.to_f64())
            } else {
                (bar.high.to_f64(), bar.low.to_f64())
            };
            // both in one bar: the stop first
            if (worst - self.stop) * sign <= 0.0 {
                self.end = Some((i, End::Stopped));
                return;
            }
            while self.reached < 3 && (best - self.targets[self.reached as usize]) * sign >= 0.0 {
                self.reached += 1;
            }
            if self.reached == 3 {
                self.end = Some((i, End::Target));
                return;
            }
            if i > self.confirmed + LIFE_BARS {
                self.end = Some((i, End::Expired));
                return;
            }
        }
    }

    /// Entered at the confirming close: (the first target came before the stop, the chance of that
    /// for a price without direction). None while open, or when it was past the target already.
    fn outcome(&self, bars: &[Kline]) -> Option<(bool, f64)> {
        let sign = if self.bullish { 1.0 } else { -1.0 };
        let risk = (self.entry - self.stop) * sign;
        let reward = (self.targets[0] - self.entry) * sign;
        if risk <= 0.0 || reward <= 0.0 {
            return None;
        }
        for bar in bars.iter().skip(self.confirmed + 1) {
            let (worst, best) = if self.bullish {
                (bar.low.to_f64(), bar.high.to_f64())
            } else {
                (bar.high.to_f64(), bar.low.to_f64())
            };
            let fair = risk / (risk + reward);
            if (worst - self.stop) * sign <= 0.0 {
                return Some((false, fair));
            }
            if (best - self.targets[0]) * sign >= 0.0 {
                return Some((true, fair));
            }
        }
        None
    }
}

/// Bars a pattern is followed after its confirmation.
const LIFE_BARS: usize = 150;

/// The swing sizes looked at: (bars each side, smallest leg in average bars).
pub const SMALL: (usize, f64) = (3, 0.8);
pub const MEDIUM: (usize, f64) = (5, 1.0);
pub const LARGE: (usize, f64) = (8, 1.5);

/// Goes through the swings as they were confirmed, one bar after another: `seen` gets the swings
/// known then (the last just added or moved to a further extreme) and the confirming bar.
fn walk(bars: &[Kline], (p, k): (usize, f64), mut seen: impl FnMut(&[Pivot], usize)) -> Vec<Pivot> {
    let mut out: Vec<Pivot> = Vec::new();
    let highs: Vec<f64> = bars.iter().map(|b| b.high.to_f64()).collect();
    let lows: Vec<f64> = bars.iter().map(|b| b.low.to_f64()).collect();
    for i in p.max(14)..bars.len().saturating_sub(p) {
        let high = (1..=p).all(|d| highs[i - d] <= highs[i] && highs[i + d] < highs[i]);
        let low = (1..=p).all(|d| lows[i - d] >= lows[i] && lows[i + d] > lows[i]);
        for (is, price, side) in [(high, highs[i], 1i8), (low, lows[i], -1)] {
            if !is {
                continue;
            }
            match out.last_mut() {
                Some(last) if last.2 == side => {
                    if (price - last.1) * f64::from(side) <= 0.0 {
                        continue;
                    }
                    *last = (i, price, side);
                }
                Some(last) if (price - last.1).abs() < k * range14(bars, i) => continue,
                _ => out.push((i, price, side)),
            }
            seen(&out, i + p);
        }
    }
    out
}

/// Every pattern confirmed in the bars, oldest first.
pub fn patterns(bars: &[Kline], sizes: &[(usize, f64)], options: &Options) -> Vec<Pattern> {
    let mut found: Vec<Pattern> = Vec::new();
    for size in sizes {
        walk(bars, *size, |swings, now| {
            let price = |points: &[Pivot]| points.iter().map(|p| p.1).collect::<Vec<f64>>();
            let five = swings.len().checked_sub(5).map(|from| &swings[from..]);
            let four = swings.len().checked_sub(4).map(|from| &swings[from..]);
            let fits = five
                .and_then(|w| Some((w, fit(price(w).try_into().ok()?, options)?)))
                .or_else(|| {
                    let w = four?;
                    Some((w, (ABCD, fit_abcd(price(w).try_into().ok()?, options)?)))
                });
            let Some((points, (name, deviation))) = fits else {
                return;
            };
            let (d, a) = (points[points.len() - 1], points[points.len() - 4]);
            let bullish = d.2 < 0;
            let sign = if bullish { 1.0 } else { -1.0 };
            let back = |share: f64| d.1 + (a.1 - d.1) * share;
            found.push(Pattern {
                name,
                bullish,
                points: points.to_vec(),
                deviation,
                confirmed: now,
                entry: bars[now].close.to_f64(),
                stop: d.1 - sign * 0.5 * range14(bars, d.0),
                targets: [back(0.382), back(0.618), back(1.0)],
                reached: 0,
                end: None,
            });
        });
    }
    // one pattern for a turning point: the one known first, of those the best fit
    found.sort_by(|a, b| {
        (a.d().0, a.confirmed)
            .cmp(&(b.d().0, b.confirmed))
            .then(a.deviation.total_cmp(&b.deviation))
    });
    found.dedup_by_key(|pattern| pattern.d().0);
    for pattern in &mut found {
        pattern.follow(bars);
    }
    found
}

/// Of the finished patterns: (how many, first target before the stop, that by chance).
pub fn record(found: &[Pattern], bars: &[Kline]) -> (usize, usize, f64) {
    found
        .iter()
        .filter_map(|pattern| pattern.outcome(bars))
        .fold((0, 0, 0.0), |(n, won, fair), (win, chance)| {
            (n + 1, won + usize::from(win), fair + chance)
        })
}

/// X, A, B and C fit and D has not come yet.
#[derive(Debug, Clone, PartialEq)]
pub struct Forming {
    pub name: &'static str,
    pub bullish: bool,
    pub points: [Pivot; 4],
    /// Where D would complete it (low, high).
    pub zone: (f64, f64),
}

/// The best-fitting pattern on the newest four swings. None once price has gone back past C or
/// through the zone, or the wait is longer than X to C took.
pub fn forming(bars: &[Kline], size: (usize, f64), options: &Options) -> Option<Forming> {
    let swings = walk(bars, size, |_, _| {});
    let points: [Pivot; 4] = swings.get(swings.len().checked_sub(4)?..)?.try_into().ok()?;
    let [x, a, b, c] = points.map(|p| p.1);
    if !reverses(&[x, a, b, c]) {
        return None;
    }
    let bullish = points[3].2 > 0;
    let sign = if bullish { -1.0 } else { 1.0 };
    let (xa, ab, bc, xc) = ((a - x).abs(), (b - a).abs(), (c - b).abs(), (c - x).abs());
    // the ratio itself, give or take
    const SLACK: f64 = 0.03;
    let mut best: Option<(f64, &'static str, (f64, f64))> = None;
    let mut offer = |name, deviation: f64, near: f64, far: f64| {
        if options.wants(name)
            && deviation <= options.tolerance
            && best.is_none_or(|(known, ..)| deviation < known)
        {
            best = Some((deviation, name, (near.min(far), near.max(far))));
        }
    };
    for r in &TABLE {
        offer(
            r.name,
            off(ab / xa, r.b).max(off(bc / ab, r.c)),
            a + sign * (r.d.0 - SLACK) * xa,
            a + sign * (r.d.1 + SLACK) * xa,
        );
    }
    if (c - a) * (a - x) > 0.0 {
        offer(
            CYPHER,
            off(ab / xa, CYPHER_B).max(off(xc / xa, CYPHER_C)),
            c + sign * (CYPHER_D - SLACK) * xc,
            c + sign * (CYPHER_D + SLACK) * xc,
        );
    }
    let (_, name, zone) = best?;
    let after = &bars[points[3].0 + 1..];
    let gone = after.len() > points[3].0 - points[0].0
        || after.iter().any(|bar| {
            if bullish {
                bar.high.to_f64() > c || bar.close.to_f64() < zone.0
            } else {
                bar.low.to_f64() < c || bar.close.to_f64() > zone.1
            }
        });
    (!gone).then_some(Forming {
        name,
        bullish,
        points,
        zone,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use exchange::unit::{Price, qty::Qty};
    use exchange::{UnixMs, Volume};

    /// Bars along straight lines between the prices, `step` bars a leg.
    fn path(prices: &[f64], step: usize) -> Vec<Kline> {
        let mut closes = vec![prices[0]];
        for leg in prices.windows(2) {
            closes.extend(
                (1..=step).map(|i| leg[0] + (leg[1] - leg[0]) * i as f64 / step as f64),
            );
        }
        closes
            .iter()
            .enumerate()
            .map(|(i, c)| Kline {
                time: UnixMs::new(i as u64 * 60_000),
                open: Price::from_f64(*c),
                high: Price::from_f64(c + 0.01),
                low: Price::from_f64(c - 0.01),
                close: Price::from_f64(*c),
                volume: Volume::TotalOnly(Qty::from_f64(1.0)),
            })
            .collect()
    }

    /// X 100, A 200, B 0.618, C 0.618 of AB, D 0.786 of XA.
    const GARTLEY: [f64; 6] = [150.0, 100.0, 200.0, 138.2, 176.4, 121.4];

    fn found(prices: &[f64]) -> Vec<Pattern> {
        patterns(&path(prices, 20), &[MEDIUM], &Options::default())
    }

    #[test]
    fn a_pattern_is_followed_to_its_targets_or_its_stop() {
        let mut up = GARTLEY.to_vec();
        up.push(155.0);
        let list = found(&up);
        assert_eq!(list.len(), 1, "{list:?}");
        let gartley = &list[0];
        assert!(gartley.name == "Gartley" && gartley.bullish && gartley.deviation < 0.01);
        assert_eq!(gartley.confirmed, gartley.d().0 + 5);
        // 0.382 of 121.4 -> 200 is 151.4
        assert_eq!((gartley.reached, gartley.end), (1, None));
        up.push(90.0);
        assert!(matches!(found(&up)[0].end, Some((_, End::Stopped))));
        let mut all_the_way = GARTLEY.to_vec();
        all_the_way.push(210.0);
        assert!(matches!(found(&all_the_way)[0].end, Some((_, End::Target))));
    }

    #[test]
    fn a_confirmed_pattern_stays_whatever_comes_after() {
        let mut prices = GARTLEY.to_vec();
        prices.extend([140.0, 95.0, 160.0, 60.0, 130.0]);
        let bars = path(&prices, 20);
        let mut known: Vec<(usize, &str)> = Vec::new();
        for end in 40..bars.len() {
            let now: Vec<_> = patterns(&bars[..end], &[SMALL, MEDIUM], &Options::default())
                .iter()
                .map(|p| (p.d().0, p.name))
                .collect();
            assert!(known.iter().all(|k| now.contains(k)), "{known:?} -> {now:?}");
            known = now;
        }
        assert!(!known.is_empty());
    }

    #[test]
    fn the_best_fit_names_it_and_a_pattern_can_be_left_out() {
        // X=100, A=200, B=155 (0.45), C=185 (0.667 AB), D=111.4 (0.886 XA)
        let bat = [100.0, 200.0, 155.0, 185.0, 111.4];
        assert_eq!(classify(&bat), Some("Bat"));
        let without = Options {
            on: [true, false, true, true, true, true],
            ..Options::default()
        };
        assert_eq!(fit(bat, &without), None);
        // X=100, A=200, B=150, C=230 (1.3 XA from X), D=230-0.786*130
        assert_eq!(classify(&[100.0, 200.0, 150.0, 230.0, 127.8]), Some("Cypher"));
        // not alternating
        assert_eq!(classify(&[100.0, 200.0, 250.0, 185.0, 111.4]), None);
    }

    #[test]
    fn a_forming_pattern_goes_once_price_leaves_it() {
        let at = |d: f64| {
            let mut prices = GARTLEY[..5].to_vec();
            prices.push(d);
            forming(&path(&prices, 20), MEDIUM, &Options::default())
        };
        let waiting = at(150.0).expect("on its way to D");
        assert_eq!(waiting.name, "Gartley");
        assert!(waiting.zone.0 < 121.4 && waiting.zone.1 > 121.4);
        assert_eq!(at(112.0), None, "through the zone");
        assert_eq!(at(180.0), None, "back past C");
    }

    #[test]
    fn four_points_with_equal_legs() {
        let prices = [150.0, 100.0, 140.0, 115.0, 155.0, 130.0];
        let bars = path(&prices, 20);
        assert!(patterns(&bars, &[MEDIUM], &Options::default()).is_empty());
        let options = Options {
            abcd: true,
            ..Options::default()
        };
        let list = patterns(&bars, &[MEDIUM], &options);
        assert_eq!((list.len(), list[0].name, list[0].bullish), (1, "AB=CD", false));
    }
}
