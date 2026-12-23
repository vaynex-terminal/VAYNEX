//! Automatic Wyckoff schematic: the newest trading range that starts with a climax, and its
//! events in schematic order. Accumulation: SC (selling climax) - AR (automatic rally) - ST
//! (secondary test) - Spring - Test - SOS (sign of strength, a close over the creek) - LPS (last
//! point of support). Distribution is the mirror: BC - AR - ST - UTAD - SOW - LPSY. Phases A-E
//! follow the events. This maps structure and volume (effort vs result); it does not signal.

/// One bar's prices and volume.
#[derive(Debug, Clone, Copy)]
pub struct Bar {
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub name: &'static str,
    pub bar: usize,
    pub price: f64,
    /// Drawn above the bar (a high of the original series)
    pub high: bool,
    /// The event bar's volume / the 20-bar average before the range
    pub volume_ratio: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Schematic {
    pub accumulation: bool,
    pub events: Vec<Event>,
    /// The trading range: top (AR high / BC high) and bottom (SC low / AR low).
    pub top: f64,
    pub bottom: f64,
    pub start: usize,
    pub end: usize,
    /// Phase letters with the bar each starts at.
    pub phases: Vec<(char, usize)>,
    /// Price left the range against the schematic (no spring / UTAD recovery).
    pub failed: bool,
    /// Only the climax and the first swings are there: not a range yet.
    pub waiting: bool,
}

/// What a range has to show before it is called one.
#[derive(Debug, Clone, Copy)]
pub struct Rules {
    /// The climax: its volume against the average before, at the end of a move of so many ATR.
    pub climax: f64,
    pub fall: f64,
    /// Height of the range in ATR.
    pub height: (f64, f64),
    /// Bars and tests of its lower half before it counts.
    pub min_bars: usize,
    pub tests: usize,
    /// The sign of strength: volume against the average, bar range in ATR.
    pub sos_volume: f64,
    pub sos_range: f64,
}

/// Measured on a year of gold (5m, 15m, 1h): a range is shown 24-29 % of the time instead of the
/// 72-79 % of LOOSE. Neither says better than chance where price goes.
pub const STRICT: Rules = Rules {
    climax: 2.5,
    fall: 6.0,
    height: (3.0, 10.0),
    min_bars: 20,
    tests: 2,
    sos_volume: 1.2,
    sos_range: 1.0,
};
pub const NORMAL: Rules = Rules {
    climax: 2.0,
    fall: 5.0,
    height: (2.5, 12.0),
    min_bars: 12,
    tests: 1,
    sos_volume: 1.0,
    sos_range: 0.8,
};
pub const LOOSE: Rules = Rules {
    climax: 1.8,
    fall: 4.0,
    height: (2.0, f64::MAX),
    min_bars: 0,
    tests: 1,
    sos_volume: 0.0,
    sos_range: 0.0,
};
/// A range older than this is over.
const MAX_BARS: usize = 300;
/// Swings are known this many bars after them.
const SWING: usize = 3;

fn atr(bars: &[Bar], i: usize) -> f64 {
    let from = i.saturating_sub(13);
    bars[from..=i].iter().map(|b| b.high - b.low).sum::<f64>() / (i - from + 1) as f64
}

fn avg_volume(bars: &[Bar], i: usize) -> f64 {
    let from = i.saturating_sub(20);
    let slice = &bars[from..i.max(from + 1)];
    let v = slice.iter().map(|b| b.volume).sum::<f64>() / slice.len() as f64;
    if v > 0.0 { v } else { 1.0 }
}

/// Swing pivots `p` bars each side, alternating, each leg at least `k` x ATR: (bar, price, +1/-1).
fn pivots(bars: &[Bar], p: usize, k: f64) -> Vec<(usize, f64, i8)> {
    let n = bars.len();
    let mut out: Vec<(usize, f64, i8)> = Vec::new();
    if n < 2 * p + 1 {
        return out;
    }
    for i in p..n - p {
        let (h, l) = (bars[i].high, bars[i].low);
        let around = || (i - p..=i + p).filter(move |j| *j != i);
        let is_high = around().all(|j| {
            if j < i {
                bars[j].high <= h
            } else {
                bars[j].high < h
            }
        });
        let is_low = around().all(|j| {
            if j < i {
                bars[j].low >= l
            } else {
                bars[j].low > l
            }
        });
        for (typ, price) in [(1i8, h), (-1i8, l)] {
            if (typ > 0 && !is_high) || (typ < 0 && !is_low) {
                continue;
            }
            match out.last_mut() {
                Some(last) if last.2 == typ => {
                    if (typ > 0 && price > last.1) || (typ < 0 && price < last.1) {
                        *last = (i, price, typ);
                    }
                }
                Some(last) if (price - last.1).abs() < k * atr(bars, i) => {}
                _ => out.push((i, price, typ)),
            }
        }
    }
    out
}

/// The accumulation schematic on `bars` (for distribution the caller passes the mirrored series).
fn accumulation(bars: &[Bar], rules: &Rules) -> Option<Schematic> {
    let n = bars.len();
    if n < 80 {
        return None;
    }
    let piv = pivots(bars, SWING, 0.8);
    let lows: Vec<&(usize, f64, i8)> = piv.iter().filter(|p| p.2 < 0).collect();
    // climaxes oldest first; one inside a range already found is part of it (a spring or a
    // test can look like a new climax), so the newest range that started clear of the last wins
    let mut found: Option<Schematic> = None;
    let mut waiting: Option<Schematic> = None;
    for sc in lows.iter() {
        let (sc_bar, sc_low) = (sc.0, sc.1);
        if found.as_ref().is_some_and(|range| sc_bar <= range.end) {
            continue;
        }
        if sc_bar < 45 || sc_bar + 8 >= n {
            continue;
        }
        let a = atr(bars, sc_bar);
        // the end of a decline: the lowest low of the 40 bars before, after a fall
        let before = &bars[sc_bar - 40..sc_bar];
        if before.iter().any(|b| b.low < sc_low) {
            continue;
        }
        let fall = before.iter().map(|b| b.high).fold(f64::MIN, f64::max) - sc_low;
        if fall < rules.fall * a {
            continue;
        }
        // climactic effort: the heaviest bar around the low against the average before
        let base = avg_volume(bars, sc_bar.saturating_sub(3));
        let climax_volume = bars[sc_bar.saturating_sub(2)..=(sc_bar + 1).min(n - 1)]
            .iter()
            .map(|b| b.volume)
            .fold(0.0, f64::max);
        let sc_ratio = climax_volume / base;
        if sc_ratio < rules.climax {
            continue;
        }
        // AR: the next swing high, a real bounce
        let Some(ar) = piv.iter().find(|p| p.0 > sc_bar && p.2 > 0) else {
            continue;
        };
        if !(rules.height.0 * a..=rules.height.1 * a).contains(&(ar.1 - sc_low)) {
            continue;
        }
        let (top, bottom) = (ar.1, sc_low);
        let height = top - bottom;
        // ST: the next swing low back in the lower half of the range, not far under the SC
        let is_test = |p: &&(usize, f64, i8)| {
            p.0 > ar.0 && p.2 < 0 && p.1 >= bottom - 0.5 * a && p.1 <= bottom + 0.5 * height
        };
        let Some(st) = piv.iter().find(is_test) else {
            continue;
        };
        // the bar from which it is known to be a range; none yet = still waiting for tests
        let known = piv
            .iter()
            .filter(is_test)
            .nth(rules.tests.saturating_sub(1))
            .map(|p| (p.0 + SWING).max(sc_bar + rules.min_bars))
            .filter(|known| *known < n);
        let mut events = vec![
            Event {
                name: "SC",
                bar: sc_bar,
                price: sc_low,
                high: false,
                volume_ratio: sc_ratio,
            },
            Event {
                name: "AR",
                bar: ar.0,
                price: ar.1,
                high: true,
                volume_ratio: bars[ar.0].volume / base,
            },
            Event {
                name: "ST",
                bar: st.0,
                price: st.1,
                high: false,
                volume_ratio: bars[st.0].volume / base,
            },
        ];
        // PS: an earlier heavy swing low that slowed the decline
        if let Some(ps) = piv.iter().rev().find(|p| {
            p.2 < 0
                && p.0 < sc_bar
                && p.0 + 40 >= sc_bar
                && bars[p.0].volume >= 1.4 * avg_volume(bars, p.0)
        }) {
            events.insert(
                0,
                Event {
                    name: "PS",
                    bar: ps.0,
                    price: ps.1,
                    high: false,
                    volume_ratio: bars[ps.0].volume / avg_volume(bars, ps.0),
                },
            );
        }
        let mut phases = vec![('A', events[0].bar), ('B', st.0)];
        let mut failed = false;
        let mut end = (sc_bar + MAX_BARS).min(n - 1);
        let mut spring: Option<(usize, f64)> = None;
        let mut sos: Option<usize> = None;
        let mut i = st.0 + 1;
        while i <= end {
            let b = bars[i];
            let a = atr(bars, i);
            if sos.is_none() && b.low < bottom {
                // under the support: a spring when price closes back inside within 3 bars
                let window_end = (i + 3).min(n - 1);
                let dip = (i..=window_end)
                    .min_by(|x, y| bars[*x].low.total_cmp(&bars[*y].low))
                    .unwrap_or(i);
                let back = (i..=window_end).any(|j| bars[j].close > bottom);
                if back && bottom - bars[dip].low <= 2.5 * a && spring.is_none() {
                    spring = Some((dip, bars[dip].low));
                    events.push(Event {
                        name: "Spring",
                        bar: dip,
                        price: bars[dip].low,
                        high: false,
                        volume_ratio: bars[dip].volume / base,
                    });
                    phases.push(('C', dip));
                    i = window_end + 1;
                    continue;
                }
                if !back && b.close < bottom - a {
                    // broke down: the range turned into a markdown
                    failed = true;
                    end = i;
                    break;
                }
            }
            // out of the top: with effort at once, without it only once it is clearly out
            let effort =
                b.volume >= rules.sos_volume * base && b.high - b.low >= rules.sos_range * a;
            if sos.is_none() && b.close > top && (effort || b.close > top + a) {
                sos = Some(i);
                events.push(Event {
                    name: "SOS",
                    bar: i,
                    price: b.high,
                    high: true,
                    volume_ratio: b.volume / base,
                });
                phases.push(('D', i));
                break;
            }
            i += 1;
        }
        // price left before the range had shown itself: it was a pause, not a range
        let left = sos.or(failed.then_some(end));
        if left.is_some_and(|left| known.is_none_or(|known| left < known)) {
            continue;
        }
        // Test: the first higher swing low after the spring, on lighter volume
        if let Some((spring_bar, spring_low)) = spring
            && let Some(test) = piv.iter().find(|p| {
                p.2 < 0
                    && p.0 > spring_bar + 1
                    && p.1 > spring_low
                    && p.1 < bottom + 0.6 * height
                    && sos.is_none_or(|s| p.0 < s)
            })
        {
            events.push(Event {
                name: "Test",
                bar: test.0,
                price: test.1,
                high: false,
                volume_ratio: bars[test.0].volume / base,
            });
        }
        if let Some(sos_bar) = sos {
            // LPS: the next swing low that holds above the middle of the range
            if let Some(lps) = piv
                .iter()
                .find(|p| p.2 < 0 && p.0 > sos_bar && p.1 > bottom + 0.5 * height)
            {
                events.push(Event {
                    name: "LPS",
                    bar: lps.0,
                    price: lps.1,
                    high: false,
                    volume_ratio: bars[lps.0].volume / base,
                });
                if bars[n - 1].close > top {
                    phases.push(('E', lps.0));
                }
                end = lps.0 + 5;
            } else {
                end = (sos_bar + 10).min(n - 1);
            }
        }
        events.sort_by_key(|e| e.bar);
        let range = Schematic {
            accumulation: true,
            events,
            top,
            bottom,
            start: sc_bar,
            end: end.min(n - 1),
            phases,
            failed,
            waiting: known.is_none(),
        };
        if !range.waiting {
            found = Some(range);
        } else if range.end + 1 >= n {
            waiting = Some(range);
        }
    }
    found.filter(|range| in_play(range, n)).or(waiting)
}

/// Not over for long: an old range is history, not something to trade around.
fn in_play(range: &Schematic, bars: usize) -> bool {
    bars.saturating_sub(1 + range.end) <= SHOWN_AFTER_END
}

/// Wyckoff's volume rules (effort vs result) for each event: Some(true) the volume behaves as
/// the schematic expects, Some(false) it does not, None no rule (AR). The climax is heavy, the
/// secondary test lighter than the climax, a spring / UTAD on low volume (no supply / demand
/// left; a heavy one is a shakeout that needs a test), the test lighter than the spring, the
/// sign of strength / weakness on rising volume, the last point of support / supply lighter
/// than it.
pub fn volume_confirms(schematic: &Schematic) -> Vec<Option<bool>> {
    let ratio_of = |names: &[&str]| {
        schematic
            .events
            .iter()
            .find(|e| names.contains(&e.name))
            .map(|e| e.volume_ratio)
    };
    let climax = ratio_of(&["SC", "BC"]);
    let spring = ratio_of(&["Spring", "UTAD"]);
    let sign = ratio_of(&["SOS", "SOW"]);
    schematic
        .events
        .iter()
        .map(|e| match e.name {
            "PS" | "PSY" => Some(e.volume_ratio >= 1.4),
            "SC" | "BC" => Some(e.volume_ratio >= 1.8),
            "ST" => climax.map(|c| e.volume_ratio < c),
            "Spring" | "UTAD" => Some(e.volume_ratio <= 1.2),
            "Test" => spring.map(|s| e.volume_ratio < s),
            "SOS" | "SOW" => Some(e.volume_ratio >= 1.2),
            "LPS" | "LPSY" => sign.map(|s| e.volume_ratio < s),
            _ => None,
        })
        .collect()
}

/// The newest accumulation or distribution range of `bars`.
pub fn detect(bars: &[Bar], rules: &Rules) -> Option<Schematic> {
    let acc = accumulation(bars, rules);
    let mirrored: Vec<Bar> = bars
        .iter()
        .map(|b| Bar {
            high: -b.low,
            low: -b.high,
            close: -b.close,
            volume: b.volume,
        })
        .collect();
    let dist = accumulation(&mirrored, rules).map(|s| Schematic {
        accumulation: false,
        events: s
            .events
            .into_iter()
            .map(|e| Event {
                name: match e.name {
                    "PS" => "PSY",
                    "SC" => "BC",
                    "Spring" => "UTAD",
                    "SOS" => "SOW",
                    "LPS" => "LPSY",
                    other => other,
                },
                price: -e.price,
                high: !e.high,
                ..e
            })
            .collect(),
        top: -s.bottom,
        bottom: -s.top,
        ..s
    });
    match (acc, dist) {
        (Some(a), Some(d)) => Some(if (!d.waiting, d.start) > (!a.waiting, a.start) {
            d
        } else {
            a
        }),
        (a, d) => a.or(d),
    }
}

/// Bars after a range's end that it is still shown for.
const SHOWN_AFTER_END: usize = 50;

#[cfg(test)]
mod tests {
    use super::*;

    fn bar(price: f64, volume: f64) -> Bar {
        Bar {
            high: price + 0.5,
            low: price - 0.5,
            close: price,
            volume,
        }
    }

    #[test]
    fn accumulation_events_in_order() {
        let mut bars = Vec::new();
        // a decline 160 -> 100 on normal volume
        for i in 0..60 {
            bars.push(bar(160.0 - i as f64, 100.0));
        }
        // selling climax at 98 on heavy volume
        bars.push(Bar {
            high: 101.0,
            low: 98.0,
            close: 100.0,
            volume: 400.0,
        });
        // automatic rally to 112
        for i in 1..=12 {
            bars.push(bar(100.0 + i as f64, 120.0));
        }
        // secondary test back to 101
        for i in 1..=11 {
            bars.push(bar(112.0 - i as f64, 80.0));
        }
        // range middle
        for i in 1..=6 {
            bars.push(bar(101.0 + i as f64, 70.0));
        }
        for i in 1..=8 {
            bars.push(bar(107.0 - i as f64, 70.0));
        }
        // spring under 98 and back
        bars.push(Bar {
            high: 99.5,
            low: 96.5,
            close: 97.5,
            volume: 150.0,
        });
        bars.push(Bar {
            high: 100.5,
            low: 98.5,
            close: 100.0,
            volume: 90.0,
        });
        for i in 1..=6 {
            bars.push(bar(100.0 + i as f64, 60.0));
        }
        // test, higher low
        for i in 1..=3 {
            bars.push(bar(106.0 - 1.5 * i as f64, 50.0));
        }
        // markup over the creek (112)
        for i in 1..=14 {
            bars.push(bar(101.5 + i as f64, 160.0));
        }
        // pull back (LPS) and continue
        for i in 1..=4 {
            bars.push(bar(115.5 - i as f64, 70.0));
        }
        for i in 1..=12 {
            bars.push(bar(111.5 + i as f64, 90.0));
        }
        let s = detect(&bars, &LOOSE).expect("schematic");
        assert!(s.accumulation, "{s:?}");
        let names: Vec<&str> = s.events.iter().map(|e| e.name).collect();
        assert!(names.starts_with(&["SC", "AR", "ST"]), "{:?}", s.events);
        assert!(names.contains(&"Spring"), "{names:?}");
        assert!(names.contains(&"SOS"), "{names:?}");
        assert!(
            (s.bottom - 98.0).abs() < 1e-9 && (s.top - 112.5).abs() < 1e-9,
            "{s:?}"
        );
        // the mirrored series is the same schematic as distribution
        let mirrored: Vec<Bar> = bars
            .iter()
            .map(|b| Bar {
                high: 300.0 - b.low,
                low: 300.0 - b.high,
                close: 300.0 - b.close,
                volume: b.volume,
            })
            .collect();
        let d = detect(&mirrored, &LOOSE).expect("distribution");
        assert!(!d.accumulation);
        let names: Vec<&str> = d.events.iter().map(|e| e.name).collect();
        assert!(names.starts_with(&["BC", "AR", "ST"]), "{names:?}");
        assert!(
            names.contains(&"UTAD") && names.contains(&"SOW"),
            "{names:?}"
        );
    }

    /// A fall into a climax, then a range between about 98 and 112 swung through `swings` times.
    fn range(swings: usize) -> Vec<Bar> {
        let mut bars: Vec<Bar> = (0..60).map(|i| bar(160.0 - i as f64, 100.0)).collect();
        bars.push(Bar {
            high: 101.0,
            low: 98.0,
            close: 100.0,
            volume: 400.0,
        });
        for _ in 0..swings {
            bars.extend((1..=11).map(|i| bar(100.0 + i as f64, 90.0)));
            bars.extend((1..=10).map(|i| bar(111.0 - i as f64, 80.0)));
        }
        bars.extend((1..=5).map(|i| bar(101.0 + i as f64, 80.0)));
        bars
    }

    #[test]
    fn strict_rules_wait_for_a_second_test() {
        let strict = Rules {
            height: (3.0, 20.0),
            ..STRICT
        };
        assert!(detect(&range(1), &strict).is_some_and(|s| s.waiting));
        assert!(detect(&range(1), &LOOSE).is_some_and(|s| !s.waiting));
        assert!(detect(&range(2), &strict).is_some_and(|s| !s.waiting));
    }

    #[test]
    fn an_old_range_is_not_shown_for_ever() {
        let mut bars = range(2);
        // out of the top with effort, then on and on
        bars.extend((1..=12).map(|i| bar(106.0 + i as f64, 300.0)));
        assert!(detect(&bars, &LOOSE).is_some_and(|s| s.events.iter().any(|e| e.name == "SOS")));
        bars.extend((1..=80).map(|i| bar(118.0 + 0.2 * f64::from(i), 100.0)));
        assert_eq!(detect(&bars, &LOOSE), None);
    }
}
