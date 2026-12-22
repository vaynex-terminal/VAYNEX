//! Closed Convert CFD M1 bars only. No quote or execution API.
use super::IndicatorFrame;
use std::collections::{BTreeMap, VecDeque};
#[derive(Clone, Copy, Default, Debug)]
struct Bar {
    t: i64,
    o: f64,
    h: f64,
    l: f64,
    c: f64,
    v: f64,
    d: f64,
    poc: f64,
    n: i64,
    levels: usize,
}
impl Bar {
    fn range(self) -> f64 {
        self.h - self.l
    }
    fn side(self) -> f64 {
        if self.c == self.o {
            0.
        } else {
            (self.c - self.o).signum()
        }
    }
    fn tip(self, s: f64) -> f64 {
        if s > 0. { self.l } else { self.h }
    }
    fn add(&mut self, b: Bar) {
        if self.n == 0 {
            *self = b;
            return;
        }
        self.h = self.h.max(b.h);
        self.l = self.l.min(b.l);
        self.c = b.c;
        self.v += b.v;
        self.d += b.d;
        self.n += 1;
    }
}
fn median(mut a: Vec<f64>) -> f64 {
    a.sort_by(f64::total_cmp);
    (a[a.len() / 2] + a[(a.len() - 1) / 2]) * 0.5
}
fn peaks(map: &BTreeMap<i64, f64>) -> Vec<f64> {
    let Some((&lo, _)) = map.first_key_value() else {
        return vec![];
    };
    let hi = *map.last_key_value().unwrap().0;
    if hi - lo < 4 {
        return vec![];
    }
    let mut scores = BTreeMap::new();
    for (&i, &v) in map {
        for j in i - 1..=i + 1 {
            *scores.entry(j).or_insert(0.) += v;
        }
    }
    let cut = 1.5 * median(map.keys().map(|i| scores[i]).collect());
    let mut candidates: Vec<_> = scores
        .iter()
        .filter_map(|(&i, &v)| {
            (i > lo
                && i < hi
                && v >= cut
                && v >= *scores.get(&(i - 1)).unwrap_or(&0.)
                && v > *scores.get(&(i + 1)).unwrap_or(&0.))
            .then_some(i)
        })
        .collect();
    candidates.sort_by(|a, b| scores[b].total_cmp(&scores[a]));
    let mut out = vec![];
    for i in candidates {
        if out.iter().all(|&j: &i64| (i - j).abs() >= 4) {
            out.push(i);
            if out.len() == 5 {
                break;
            }
        }
    }
    out.into_iter().map(|i| i as f64 * 0.5).collect()
}
#[derive(Default)]
struct Bucket {
    cur: Bar,
    hist: VecDeque<Bar>,
    // per-bar adds go to a hash map (the same additions in the same order); sorted only at rollover
    bins: rustc_hash::FxHashMap<i64, f64>,
    nodes: Vec<f64>,
    until: i64,
    blocked: bool,
    zone: Option<(f64, f64, f64, i64)>,
}
impl Bucket {
    fn roll(&mut self, k: i64, t: i64) {
        let b = self.cur;
        if b.n == 0 || b.t / k == t / k {
            return;
        }
        let end = (b.t / k + 1) * k;
        if b.n * 100 >= 95 * k {
            let sorted: BTreeMap<i64, f64> = self.bins.iter().map(|(&k, &v)| (k, v)).collect();
            let nodes = peaks(&sorted);
            if !nodes.is_empty() {
                self.nodes = nodes;
                self.until = end + if k == 1440 { 4 * k } else { k };
            }
        }
        self.bins.clear();
        self.cur = Bar::default();
        if k <= 60
            && b.n == k
            && self.hist.len() >= 6
            && self
                .hist
                .iter()
                .take(6)
                .enumerate()
                .all(|(i, a)| a.n == k && a.t == b.t - (i as i64 + 1) * k)
        {
            let avg = self.hist.iter().take(6).map(|a| a.range()).sum::<f64>() / 6.;
            let med = median(self.hist.iter().take(6).map(|a| a.v).collect());
            if (b.c - b.o).abs() > 0.8 * avg && b.v > 1.15 * med && b.d * b.side() > 0. {
                self.blocked = false;
                self.zone = Some(((b.h + b.l) * 0.5, b.side(), 0.15 * b.range(), end + 6 * k));
            }
        }
        self.hist.push_front(b);
        self.hist.truncate(20);
    }
    fn mid(&self, n: usize) -> Option<f64> {
        if self.hist.len() < n {
            return None;
        }
        let mut h = f64::NEG_INFINITY;
        let mut l = f64::INFINITY;
        for b in self.hist.iter().take(n) {
            h = h.max(b.h);
            l = l.min(b.l)
        }
        Some((h + l) / 2.)
    }
    fn atr(&self, i: usize) -> f64 {
        (i..i + 14)
            .map(|j| {
                let b = self.hist[j];
                let c = self.hist[j + 1].c;
                b.h.max(c) - b.l.min(c)
            })
            .sum::<f64>()
            / 14.
    }
}
#[derive(Default)]
pub struct State {
    m: VecDeque<Bar>,
    tf: [Bucket; 5],
    last_id: u64,
    link: Link,
    /// Bars fed so far.
    fed: u32,
    pending: Option<(i64, f64, f64, f64, [bool; 3])>,
}
/// Whether the flow runs on from the bar before, told to the plans as trade numbers without a
/// gap. The market's own IDs prove it; where they have a hole, the other venues' trades stand in.
#[derive(Default)]
struct Link {
    time: i64,
    /// The own market's last ID, when its minute was whole.
    own_last: Option<f64>,
    merged: bool,
    /// Bars in a row without trades of the own market.
    without_own: u32,
    seq: f64,
}
/// The other venues alone carry the plans this many minutes at most.
const MAX_WITHOUT_OWN: u32 = 60;
impl Link {
    fn number(&mut self, f: &mut IndicatorFrame) {
        let time = f.time / 60000;
        let next = self.time + 1 == time;
        let (merged, own) = f
            .gold_flow
            .as_ref()
            .map_or((false, true), |flow| (true, flow.own));
        let Some(trade) = f.chart.trade.as_mut() else {
            self.time = 0;
            return;
        };
        let (Some(first), Some(last)) = (trade.wick[10], trade.wick[11]) else {
            self.time = 0;
            return;
        };
        self.without_own = if own { 0 } else { self.without_own + 1 };
        if !own && (!next || self.without_own > MAX_WITHOUT_OWN) {
            f.chart.trade = None;
            f.gold_levels = None;
            self.time = 0;
            return;
        }
        let whole = first > 0.0;
        let linked = next && (merged || self.merged || self.own_last == Some(first - 1.0));
        self.seq += if linked { 1.0 } else { 2.0 };
        trade.wick[10] = Some(self.seq);
        trade.wick[11] = Some(self.seq);
        self.time = time;
        self.own_last = whole.then_some(last);
        self.merged = merged;
    }
}
/// Five trading days of minutes: the previous day's nodes hold for up to four days.
const WARM_UP_BARS: u32 = 5 * 1380;
const TF: [i64; 5] = [5, 15, 60, 240, 1440];
fn cents(x: f64) -> f64 {
    (x * 100. - 1e-7).ceil() / 100.
}
impl State {
    /// Puts the merged flow and the setups of this closed M1 bar into `f`.
    pub fn feed(&mut self, f: &mut IndicatorFrame) {
        super::with_gold_flow(f);
        self.link.number(f);
        self.fed += 1;
        f.gold_setup = self.step(f);
    }
    /// Whether the volume nodes and averages may still lack the days before the first bar.
    pub fn is_cold(&self) -> bool {
        self.fed < WARM_UP_BARS
    }
    fn step(&mut self, f: &IndicatorFrame) -> [f64; 6] {
        let c = &f.chart;
        let Some((tr, levels)) = c.trade.zip(f.gold_levels.as_deref()) else {
            self.restart();
            return [0.; 6];
        };
        let (Some(o), Some(h), Some(l), Some(close), Some(poc), Some(first), Some(last)) = (
            c.open,
            c.high,
            c.low,
            c.close,
            tr.wick[9],
            tr.wick[10],
            tr.wick[11],
        ) else {
            self.restart();
            return [0.; 6];
        };
        let b = Bar {
            t: f.time / 60000,
            o,
            h,
            l,
            c: close,
            v: tr.buy_qty + tr.sell_qty,
            d: tr.buy_qty - tr.sell_qty,
            poc,
            n: 1,
            levels: levels.len(),
        };
        if self.last_id > 0
            && first as u64 != self.last_id + 1
            && self.m.front().is_some_and(|p| p.t + 1 == b.t)
        {
            self.restart();
        }
        self.last_id = last as u64;
        self.advance(b, levels)
    }
    fn restart(&mut self) {
        *self = Self {
            link: std::mem::take(&mut self.link),
            fed: self.fed,
            ..Self::default()
        };
    }
    fn advance(&mut self, b: Bar, levels: &[(f64, f64)]) -> [f64; 6] {
        let mut out = [0.; 6];
        let t = b.t + 1;
        if self.m.front().is_some_and(|a| a.t + 1 != b.t) {
            self.m.clear();
            self.pending = None;
            for a in &mut self.tf {
                a.zone = None;
            }
        }
        for (j, a) in self.tf.iter_mut().enumerate() {
            a.roll(TF[j], b.t);
        }
        let s = b.side();
        if self.m.len() >= 90
            && s != 0.
            && b.levels >= 3
            && (b.c - (b.h + b.l) / 2.) * s > 0.05 * b.range()
            && (120..1170).contains(&(t % 1440))
        {
            let mean = |n: usize| self.m.iter().take(n).map(|a| a.range()).sum::<f64>() / n as f64;
            let v = mean(20);
            if v > 1.1 * mean(90) && mean(5) > 1.05 * mean(45) {
                let hour = &self.tf[2].hist;
                let bias = hour.len() >= 4
                    && hour[0].n == 60
                    && hour[0].t / 60 + 1 == b.t / 60
                    && hour[0].t / 60 - hour[3].t / 60 == 3
                    && (hour[0].c - hour[3].c) * s > 0.;
                let touch = self.tf[..3].iter().any(|a| {
                    a.zone.is_some_and(|(mid, sign, w, end)| {
                        !a.blocked
                            && sign == s
                            && b.t < end
                            && (b.tip(s) - mid) * s <= w
                            && (b.c - mid) * s > 0.
                    })
                });
                if bias
                    && touch
                    && self.m.iter().take(3).map(|a| a.d).sum::<f64>() * s < 0.
                    && b.d * s > 0.10 * b.v
                {
                    out[0] = s * (3.4 * v).max(3.);
                }
                let contact = |a: &Bucket| {
                    b.t < a.until
                        && a.nodes
                            .iter()
                            .any(|&x| b.l <= x + 0.5 && b.h >= x - 0.5 && (b.c - x) * s > 0.)
                };
                if self.m.len() >= 119
                    && b.d * s > 0.12 * b.v
                    && (b.poc - self.m[0].poc) * s > 0.
                    && (b.c - b.poc) * s > 0.
                    && contact(&self.tf[3])
                    && [1, 2, 4].iter().any(|&i| contact(&self.tf[i]))
                {
                    out[2] = s;
                }
            }
        }
        for (j, a) in self.tf.iter_mut().enumerate() {
            // Prior close invalidates the band including on the rollover bar.
            let failed = a
                .zone
                .is_some_and(|(mid, sign, w, end)| b.t < end && (b.c - mid) * sign < -w);
            a.cur.add(b);
            if j > 0 {
                for &(p, v) in levels {
                    if v > 0. {
                        *a.bins.entry((2. * p).round_ties_even() as i64).or_default() += v;
                    }
                }
            }
            a.roll(TF[j], t);
            a.blocked |= failed;
        }
        self.m.push_front(b);
        self.m.truncate(120);
        if self.m.len() < 120 {
            return out;
        }
        let speed = |n: usize| self.m.iter().take(n).map(|a| a.range()).sum::<f64>() / n as f64;
        let path = (0..30)
            .map(|j| (self.m[j].c - self.m[j + 1].c).abs())
            .sum::<f64>();
        let regime = speed(5) > 1.28 * speed(90)
            || speed(5) < 0.72 * speed(90)
            || (b.c - self.m[30].c).abs() > 0.25 * path;
        if out[2] != 0. {
            out[2] = 0.;
            let g = &self.tf[1].hist;
            if regime
                && g.len() >= 3
                && (0..3).all(|i| g[i].n == 15 && g[i].t / 15 + i as i64 + 1 == t / 15)
            {
                let risk = g
                    .iter()
                    .take(3)
                    .map(|a| (b.c - a.tip(s)) * s)
                    .fold(f64::NEG_INFINITY, f64::max)
                    + 0.05 * g.iter().take(3).map(|a| a.range()).sum::<f64>();
                if risk > 0. {
                    out[2] = s * cents(risk.max(1.5) * 0.5);
                }
            }
        }
        self.confirm(b, &mut out);
        if regime && t % 5 == 0 && (120..1170).contains(&(t % 1440)) {
            self.setup(t);
        }
        out
    }
    fn setup(&mut self, t: i64) {
        let a = &self.tf[0];
        let h = &a.hist;
        if h.len() < 17 {
            return;
        }
        let b = h[0];
        let d = b.side();
        let prev = h[1];
        if d == 0.
            || b.n != 5
            || b.v <= 0.
            || ![(2, 12), (3, 6)].into_iter().all(|(i, n)| {
                self.tf[i]
                    .mid(n)
                    .is_some_and(|m| (self.tf[i].hist[0].c - m) * d > 0.)
            })
        {
            return;
        }
        let lo = b.tip(d);
        let tail = (b.c - lo) * d;
        if tail <= 0.5 * b.range() {
            return;
        }
        let atr = a.atr(0);
        let prior = a.atr(1);
        let squeeze = h.iter().skip(1).take(3).map(|x| x.range()).sum::<f64>() / 3.;
        let seed = (prev.c - prev.o) * d < 0. && b.d * d > 0.;
        let tight = seed && tail > 0.7 * b.range() && squeeze < 0.65 * prior;
        let common = seed
            && (tail > 0.6 * b.range() && squeeze < 0.8 * prior
                || tail > 0.7 * b.range()
                    && (self.m[0].poc - self.m[5].poc) * d > 0.
                    && prev.range() < 0.7 * prior);
        let sweep = (lo - prev.tip(d)) * d < 0. && (b.c - prev.o) * d > 0.;
        let shake = sweep && prev.d * d < 0. && b.d * d > 0.1 * b.v && (b.o - lo) * d > 0.22 * atr;
        let thin = sweep
            && b.d * d > 0.
            && prev.v < median(h.iter().skip(2).take(15).map(|a| a.v).collect());
        let mask = [common || shake, tight, common || thin];
        if mask.contains(&true) {
            self.pending = Some((t, d, b.c, cents((1.25 * atr).max(4.)), mask));
        }
    }
    fn confirm(&mut self, b: Bar, out: &mut [f64; 6]) {
        let Some((t, d, c, base, mask)) = self.pending.take() else {
            return;
        };
        let movement = (b.c - c) * d;
        if b.t >= t + 3 || (b.tip(-d) - c) * d >= base || (c - b.tip(d)) * d >= 0.5 * base {
            return;
        }
        if b.side() != d || b.d * d <= 0.08 * b.v || movement < 0. || movement >= base * 0.25 {
            self.pending = Some((t, d, c, base, mask));
            return;
        }
        let sl = cents(base + movement);
        let reach = self
            .m
            .iter()
            .take(5)
            .map(|x| (b.c - x.tip(d)) * d)
            .fold(0., f64::max);
        let off = (0.8 * sl).min(reach) * 0.5;
        if off < 0.01 || sl - off < 1. {
            return;
        }
        for (j, i) in [1, 3, 4].into_iter().enumerate() {
            if mask[j] {
                out[i] = d * (sl - off);
            }
        }
        out[5] = off;
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    /// A hole in Binance's IDs breaks the run on Binance alone, not when other venues traded.
    #[test]
    fn other_venues_carry_the_flow_over_a_hole() {
        let mut link = Link::default();
        let mut number = |minute: i64, ids: Option<(f64, f64)>, merged: Option<bool>| {
            let mut trade = indicator_engine::TradeAggregate::default();
            if let Some((first, last)) = ids {
                trade.wick[10] = Some(first);
                trade.wick[11] = Some(last);
            }
            let mut f = crate::chart::kline::indicators::scripting::test_frame(minute * 60000);
            f.chart.trade = Some(trade);
            f.gold_flow = merged.map(|own| {
                std::sync::Arc::new(indicator_engine::GoldFlow {
                    trade,
                    own,
                    levels: std::sync::Arc::from([]),
                })
            });
            link.number(&mut f);
            f.chart.trade.and_then(|t| t.wick[10])
        };
        let a = number(1, Some((5., 9.)), None).unwrap();
        assert_eq!(number(2, Some((10., 12.)), None), Some(a + 1.));
        assert_eq!(number(3, Some((20., 22.)), None), Some(a + 3.));
        assert_eq!(number(4, Some((0., 0.)), Some(true)), Some(a + 4.));
        assert_eq!(number(5, Some((0., 0.)), Some(false)), Some(a + 5.));
        assert_eq!(number(6, Some((40., 41.)), Some(true)), Some(a + 6.));
        // a minute is missing altogether
        assert_eq!(number(8, Some((42., 43.)), Some(true)), Some(a + 8.));
        assert_eq!(number(9, None, None), None);
        // the other venues alone never start the flow
        assert_eq!(number(10, Some((0., 0.)), Some(false)), None);
    }
    #[test]
    fn separated_nodes() {
        let map = (0..20)
            .map(|i| (i, if [4, 6, 14].contains(&i) { 40. } else { 1. }))
            .collect();
        assert_eq!(peaks(&map), vec![2.5, 7.5]);
    }
    #[test]
    fn confirm_limit() {
        let mut st = State::default();
        let b = Bar {
            t: 105,
            o: 3000.,
            h: 3001.,
            l: 2999.,
            c: 3000.5,
            v: 100.,
            d: 15.,
            n: 1,
            ..Default::default()
        };
        st.m.push_front(b);
        st.pending = Some((105, 1., 3000., 4., [true, true, true]));
        let mut o = [0.; 6];
        st.confirm(b, &mut o);
        assert_eq!(o, [0., 3.75, 0., 3.75, 3.75, 0.75]);
        assert!(st.pending.is_none());
        for bad in [
            Bar { l: 2998., ..b },
            Bar { t: 108, ..b },
            Bar { h: 3004., ..b },
        ] {
            st.pending = Some((105, 1., 3000., 4., [true, true, true]));
            let mut o = [0.; 6];
            st.confirm(bad, &mut o);
            assert_eq!(o, [0.; 6]);
        }
    }
    #[test]
    fn gold_replay() {
        let Ok(path) = std::env::var("VAYNEX_GP_REPLAY") else {
            return;
        };
        let mut s = State::default();
        let mut out = String::new();
        let bytes = std::fs::read(std::path::Path::new(&path).with_file_name("profiles.bin"))
            .unwrap_or_default();
        let mut levels = bytes
            .chunks_exact(24)
            .map(|row| {
                let get = |i: usize| f64::from_le_bytes(row[i..i + 8].try_into().unwrap());
                (get(0) as i64, (get(8), get(16)))
            })
            .peekable();
        use std::fmt::Write;
        for line in std::fs::read_to_string(&path).unwrap().lines() {
            let a: Vec<f64> = line.split(',').map(|v| v.parse().unwrap()).collect();
            let b = Bar {
                t: a[0] as i64,
                o: a[1],
                h: a[2],
                l: a[3],
                c: a[4],
                v: a[5] + a[6],
                d: a[5] - a[6],
                poc: a[7],
                n: 1,
                levels: a[8] as usize,
            };
            let mut lv = vec![];
            while let Some(&(m, pair)) = levels.peek() {
                if m > b.t {
                    break;
                }
                if m == b.t {
                    lv.push(pair);
                }
                levels.next();
            }
            let y = s.advance(b, &lv);
            if y.iter().any(|v| *v != 0.) {
                writeln!(
                    out,
                    "{},{},{},{},{},{},{}",
                    b.t + 1,
                    y[0],
                    y[1],
                    y[2],
                    y[3],
                    y[4],
                    y[5]
                )
                .unwrap();
            }
        }
        std::fs::write(format!("{path}.events"), out).unwrap();
    }
}
