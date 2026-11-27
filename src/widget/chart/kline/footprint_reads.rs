//! Order-flow reads of one footprint bar, as footprint traders use them (ATAS, Sierra Chart,
//! NinjaTrader order-flow tools): diagonal imbalances and stacks of them, absorption at the
//! bar's extremes and delta divergence. They describe what traded; they are not entry signals.

/// One footprint cell row: aggressive buys (at the ask) and aggressive sells (at the bid).
/// `level` is the row's price in row steps, so adjacent rows differ by exactly 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Row {
    pub level: i64,
    pub buy: f64,
    pub sell: f64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RowImbalance {
    /// Buys here outweigh the sells one row below (buyers lifting the offer).
    pub buy: bool,
    /// Sells here outweigh the buys one row above (sellers hitting the bid).
    pub sell: bool,
}

/// `min_len` or more adjacent rows imbalanced on the same side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stack {
    pub buy: bool,
    /// Row indices, lowest and highest (inclusive).
    pub first: usize,
    pub last: usize,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct BarRead {
    pub imbalances: Vec<RowImbalance>,
    pub stacks: Vec<Stack>,
    /// Heavy selling into the low that failed to push price lower (buyers absorbed it).
    pub absorption_low: bool,
    /// Heavy buying into the high that failed to push price higher (sellers absorbed it).
    pub absorption_high: bool,
    /// The bar's high printed almost no volume after buyers had driven it up: buying ran out.
    pub exhaustion_high: bool,
    /// The bar's low printed almost no volume after sellers had driven it down.
    pub exhaustion_low: bool,
}

pub const STACK_MIN_ROWS: usize = 3;
/// Rows at an extreme that count as "the low" / "the high" of the bar.
const ABSORPTION_ZONE_ROWS: usize = 2;
/// The zone's aggressive volume against the bar's average cell.
const ABSORPTION_HEAVY: f64 = 2.0;
/// The zone's aggressive volume against the opposite side in the same zone.
const ABSORPTION_ONE_SIDED: f64 = 1.5;
const ABSORPTION_MIN_ROWS: usize = 5;
/// On a tall bar (many rows) the absorbing row may sit a few rows off the extreme: the share of
/// the bar's rows at each end searched for one heavy row ...
const ABSORPTION_EDGE_SHARE: f64 = 0.05;
/// ... whose aggressive side is at least this many times the bar's average row.
const ABSORPTION_HEAVY_ROW: f64 = 3.0;
/// The extreme row's volume against the bar's average row, at most, for an exhaustion print.
const EXHAUSTION_THIN: f64 = 0.2;
/// ... right after a real push: a row next to the extreme where the aggressor traded at least
/// this share of the bar's average row (the tails of a tall bar are thin anyway; this keeps
/// only the ones where one side was still hitting hard a few ticks before the end).
const EXHAUSTION_PUSH: f64 = 0.75;

fn exceeds(qty: f64, diagonal: f64, threshold_percent: usize, ignore_zeros: bool) -> bool {
    if ignore_zeros && (qty <= 0.0 || diagonal <= 0.0) {
        return false;
    }
    qty > diagonal * (100 + threshold_percent) as f64 / 100.0
}

/// `rows` ascending by level. `open` / `close` in the same row steps as the levels.
pub fn read_bar(
    rows: &[Row],
    open: f64,
    close: f64,
    threshold_percent: usize,
    ignore_zeros: bool,
) -> BarRead {
    let n = rows.len();
    let mut read = BarRead {
        imbalances: vec![RowImbalance::default(); n],
        ..BarRead::default()
    };
    if n == 0 {
        return read;
    }
    for i in 0..n {
        let below_sell = (i > 0 && rows[i - 1].level + 1 == rows[i].level)
            .then(|| rows[i - 1].sell)
            .unwrap_or(0.0);
        let above_buy = (i + 1 < n && rows[i + 1].level == rows[i].level + 1)
            .then(|| rows[i + 1].buy)
            .unwrap_or(0.0);
        read.imbalances[i] = RowImbalance {
            buy: exceeds(rows[i].buy, below_sell, threshold_percent, ignore_zeros),
            sell: exceeds(rows[i].sell, above_buy, threshold_percent, ignore_zeros),
        };
    }

    for buy in [true, false] {
        let flagged = |i: usize| {
            if buy {
                read.imbalances[i].buy
            } else {
                read.imbalances[i].sell
            }
        };
        let mut stacks = Vec::new();
        let mut start = None;
        for i in 0..=n {
            let continues =
                i < n && flagged(i) && start.is_none_or(|_| rows[i - 1].level + 1 == rows[i].level);
            if continues {
                start.get_or_insert(i);
                continue;
            }
            if let Some(first) = start.take()
                && i - first >= STACK_MIN_ROWS
            {
                stacks.push(Stack {
                    buy,
                    first,
                    last: i - 1,
                });
            }
            if i < n && flagged(i) {
                start = Some(i);
            }
        }
        read.stacks.extend(stacks);
    }

    if n >= ABSORPTION_MIN_ROWS {
        let total: f64 = rows.iter().map(|row| row.buy + row.sell).sum();
        let average_cell = total / (2 * n) as f64;
        let heavy = ABSORPTION_HEAVY * average_cell * ABSORPTION_ZONE_ROWS as f64;
        let (low, high) = (rows[0].level as f64, rows[n - 1].level as f64);
        let middle = (low + high) * 0.5;
        let zone = |rows: &[Row]| {
            rows.iter().fold((0.0, 0.0), |(buy, sell), row| {
                (buy + row.buy, sell + row.sell)
            })
        };
        let (low_buy, low_sell) = zone(&rows[..ABSORPTION_ZONE_ROWS]);
        let (high_buy, high_sell) = zone(&rows[n - ABSORPTION_ZONE_ROWS..]);
        // or one heavy, one-sided row near the extreme (a tall bar: the bottom 2 rows are only
        // a few ticks of its wick)
        let edge =
            ((n as f64 * ABSORPTION_EDGE_SHARE).ceil() as usize).clamp(ABSORPTION_ZONE_ROWS, n);
        let heavy_row = ABSORPTION_HEAVY_ROW * 2.0 * average_cell;
        let heavy_sell_low = rows[..edge]
            .iter()
            .any(|row| row.sell >= heavy_row && row.sell >= ABSORPTION_ONE_SIDED * row.buy);
        let heavy_buy_high = rows[n - edge..]
            .iter()
            .any(|row| row.buy >= heavy_row && row.buy >= ABSORPTION_ONE_SIDED * row.sell);
        read.absorption_low = average_cell > 0.0
            && ((low_sell >= heavy && low_sell >= ABSORPTION_ONE_SIDED * low_buy)
                || heavy_sell_low)
            && close >= middle
            && close >= open;
        read.absorption_high = average_cell > 0.0
            && ((high_buy >= heavy && high_buy >= ABSORPTION_ONE_SIDED * high_sell)
                || heavy_buy_high)
            && close <= middle
            && close <= open;

        // exhaustion: a thin last print at the extreme, under a stretch the aggressor led
        let average_row = total / n as f64;
        let thin = |row: &Row| row.buy + row.sell <= EXHAUSTION_THIN * average_row;
        let (below_high_buy, below_high_sell) = zone(&rows[n - 1 - ABSORPTION_ZONE_ROWS..n - 1]);
        let (above_low_buy, above_low_sell) = zone(&rows[1..=ABSORPTION_ZONE_ROWS]);
        let push_high = rows[n - 1 - edge..n - 1].iter().any(|row| {
            row.buy >= EXHAUSTION_PUSH * average_row && row.buy >= ABSORPTION_ONE_SIDED * row.sell
        });
        let push_low = rows[1..=edge].iter().any(|row| {
            row.sell >= EXHAUSTION_PUSH * average_row && row.sell >= ABSORPTION_ONE_SIDED * row.buy
        });
        read.exhaustion_high = average_row > 0.0
            && thin(&rows[n - 1])
            && below_high_buy > below_high_sell
            && push_high
            && close < high;
        read.exhaustion_low = average_row > 0.0
            && thin(&rows[0])
            && above_low_sell > above_low_buy
            && push_low
            && close > low;
    }
    read
}

/// Absorption as ATAS reads it: unusually heavy aggression into the lower (upper) third of a
/// bar that did not push price on, because passive orders took it. Seen on the bar that is
/// still trading (as soon as it happens), then confirmed when price moves away from the level,
/// or failed when price trades through it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AbsRule {
    /// the aggressor at the level against the other side at the same price, at least
    pub ratio: f64,
    /// the aggressor at the level against the bar's average row, at least
    pub heavy: f64,
    /// adjacent heavy rows needed
    pub stack: usize,
    /// how far price must move away from the level to confirm it, as a share of the average
    /// bar's range
    pub bounce: f64,
    /// how far price may trade beyond the level and still hold, as a share of the bar's range
    pub hold: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbsState {
    /// heavy aggression held at the level; price has not moved away yet
    Forming,
    /// price moved away from the level by the bounce
    Confirmed,
    /// a later bar (index) traded through the level
    Failed(usize),
}

/// One bar for [`absorption_levels`]: its rows in the lower and upper third (ascending by
/// level, levels in row steps), its average row and its high / low / close in row steps.
#[derive(Debug, Clone, Default)]
pub struct AbsBar {
    pub low_zone: Vec<Row>,
    pub high_zone: Vec<Row>,
    pub average_row: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AbsLevel {
    pub bar: usize,
    /// sellers absorbed at a low (bullish) or buyers absorbed at a high (bearish)
    pub at_high: bool,
    pub level: i64,
    /// the aggressor's volume at the level and the other side's
    pub aggressor: f64,
    pub other: f64,
    /// the aggressor against the bar's average row
    pub times_average: f64,
    pub state: AbsState,
}

/// The heaviest run of `rule.stack`+ adjacent rows where buyers (`buyers`) or sellers are the
/// heavy aggressor; the row of the run with the most aggression.
fn heavy_run(rows: &[Row], average_row: f64, rule: &AbsRule, buyers: bool) -> Option<(Row, f64)> {
    let aggressor = |r: &Row| if buyers { r.buy } else { r.sell };
    let other = |r: &Row| if buyers { r.sell } else { r.buy };
    let heavy =
        |r: &Row| aggressor(r) >= rule.ratio * other(r) && aggressor(r) >= rule.heavy * average_row;
    let mut best: Option<(Row, f64)> = None;
    let mut i = 0;
    while i < rows.len() {
        if !heavy(&rows[i]) {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while j < rows.len() && heavy(&rows[j]) && rows[j].level == rows[j - 1].level + 1 {
            j += 1;
        }
        if j - i >= rule.stack.max(1) {
            let total: f64 = rows[i..j].iter().map(aggressor).sum();
            let key = rows[i..j]
                .iter()
                .copied()
                .max_by(|a, b| aggressor(a).total_cmp(&aggressor(b)));
            if let Some(key) = key
                && best.is_none_or(|(_, t)| total > t)
            {
                best = Some((key, total));
            }
        }
        i = j;
    }
    best
}

/// Every absorption level of `bars` (oldest first; the last may still be trading) with its
/// state now.
pub fn absorption_levels(bars: &[AbsBar], rule: &AbsRule) -> Vec<AbsLevel> {
    let ranges: Vec<f64> = bars
        .iter()
        .filter(|b| b.average_row > 0.0)
        .map(|b| b.high - b.low)
        .collect();
    let average_range = if ranges.is_empty() {
        0.0
    } else {
        ranges.iter().sum::<f64>() / ranges.len() as f64
    };
    let bounce = rule.bounce * average_range;
    let mut out = Vec::new();
    for (i, bar) in bars.iter().enumerate() {
        if bar.average_row <= 0.0 {
            continue;
        }
        let tolerance = (rule.hold * (bar.high - bar.low)).max(1.0);
        for at_high in [false, true] {
            let zone = if at_high {
                &bar.high_zone
            } else {
                &bar.low_zone
            };
            let Some((key, _)) = heavy_run(zone, bar.average_row, rule, at_high) else {
                continue;
            };
            let level = key.level as f64;
            // price must not have gone on beyond the level (the aggression would have won)
            let beyond = if at_high {
                bar.high - level
            } else {
                level - bar.low
            };
            if beyond > tolerance {
                continue;
            }
            let moved_away = |price: f64| {
                if at_high {
                    price <= level - bounce
                } else {
                    price >= level + bounce
                }
            };
            let mut state = if moved_away(bar.close) {
                AbsState::Confirmed
            } else {
                AbsState::Forming
            };
            for (j, later) in bars.iter().enumerate().skip(i + 1) {
                let through = if at_high {
                    later.high > level + tolerance
                } else {
                    later.low < level - tolerance
                };
                if through {
                    state = AbsState::Failed(j);
                    break;
                }
                if moved_away(if at_high { later.low } else { later.high }) {
                    state = AbsState::Confirmed;
                }
            }
            let (aggressor, other) = if at_high {
                (key.buy, key.sell)
            } else {
                (key.sell, key.buy)
            };
            out.push(AbsLevel {
                bar: i,
                at_high,
                level: key.level,
                aggressor,
                other,
                times_average: aggressor / bar.average_row,
                state,
            });
        }
    }
    out
}

/// A bar that closes against its own delta: up on net selling, or down on net buying, by at
/// least `min_delta_ratio` of its volume.
/// POC migration: (bar, up) where the POC moved the same way `run` bars in a row (each bar's
/// POC above the one before for up), once per run (at the bar that completes it).
pub fn poc_runs(pocs: &[Option<f64>], run: usize) -> Vec<(usize, bool)> {
    let mut out = Vec::new();
    let mut streak: (usize, bool) = (0, true);
    for i in 1..pocs.len() {
        let step = match (pocs[i - 1], pocs[i]) {
            (Some(a), Some(b)) if b > a => Some(true),
            (Some(a), Some(b)) if b < a => Some(false),
            _ => None,
        };
        streak = match step {
            Some(up) if streak.0 > 0 && streak.1 == up => (streak.0 + 1, up),
            Some(up) => (1, up),
            None => (0, true),
        };
        if streak.0 == run {
            out.push((i, streak.1));
        }
    }
    out
}

/// Delta flips: (bar, to_buying) where a bar's delta turned against the bar before it, each
/// side clearly one-sided (|delta| at least `min_ratio` of the bar's volume).
pub fn delta_flips(sides: &[(f64, f64)], min_ratio: f64) -> Vec<(usize, bool)> {
    let one_sided = |(buy, sell): (f64, f64)| {
        let volume = buy + sell;
        (volume > 0.0 && (buy - sell).abs() >= min_ratio * volume).then_some(buy > sell)
    };
    (1..sides.len())
        .filter_map(|i| match (one_sided(sides[i - 1]), one_sided(sides[i])) {
            (Some(before), Some(now)) if before != now => Some((i, now)),
            _ => None,
        })
        .collect()
}

/// A bar's value area: (lowest, highest) row index of the rows (sorted by price, each
/// (price, buy, sell)) holding `share` of its volume, grown from the POC row by the heavier
/// neighbour at each step (the usual market-profile rule).
pub fn value_area<P>(rows: &[(P, f64, f64)], share: f64) -> Option<(usize, usize)> {
    let total: f64 = rows.iter().map(|r| r.1 + r.2).sum();
    if rows.is_empty() || total <= 0.0 {
        return None;
    }
    let vol = |i: usize| rows[i].1 + rows[i].2;
    let poc = (0..rows.len()).max_by(|a, b| vol(*a).total_cmp(&vol(*b)))?;
    let (mut lo, mut hi) = (poc, poc);
    let mut inside = vol(poc);
    while inside < total * share && (lo > 0 || hi + 1 < rows.len()) {
        let below = if lo > 0 { vol(lo - 1) } else { -1.0 };
        let above = if hi + 1 < rows.len() {
            vol(hi + 1)
        } else {
            -1.0
        };
        if above >= below {
            hi += 1;
            inside += above;
        } else {
            lo -= 1;
            inside += below;
        }
    }
    Some((lo, hi))
}

pub fn delta_divergence(open: f64, close: f64, buy: f64, sell: f64, min_delta_ratio: f64) -> bool {
    let volume = buy + sell;
    if volume <= 0.0 {
        return false;
    }
    let ratio = (buy - sell) / volume;
    (close > open && ratio <= -min_delta_ratio) || (close < open && ratio >= min_delta_ratio)
}

/// A stop run: the bar trades beyond the highest high (lowest low) of the `lookback` bars before
/// it, where resting stops sit, on at least `volume_ratio` x their average volume, and closes
/// back inside. Returns (bar index, level run, true = buy stops above / false = sell stops below).
/// `bars`: oldest first, (high, low, close, volume).
pub fn stop_runs(
    bars: &[(f64, f64, f64, f64)],
    lookback: usize,
    volume_ratio: f64,
) -> Vec<(usize, f64, bool)> {
    let mut out = Vec::new();
    for i in lookback..bars.len() {
        let prior = &bars[i - lookback..i];
        let high = prior.iter().map(|b| b.0).fold(f64::MIN, f64::max);
        let low = prior.iter().map(|b| b.1).fold(f64::MAX, f64::min);
        let average = prior.iter().map(|b| b.3).sum::<f64>() / lookback as f64;
        let (h, l, c, v) = bars[i];
        if average <= 0.0 || v < volume_ratio * average {
            continue;
        }
        if h > high && c < high {
            out.push((i, high, true));
        }
        if l < low && c > low {
            out.push((i, low, false));
        }
    }
    out
}

/// Highs / lows from `extremes` (oldest first: bar high, bar low, unfinished high?, unfinished
/// low?) that no later bar traded through. Returns (bar index, is_high).
pub fn open_unfinished(extremes: &[(f64, f64, bool, bool)]) -> Vec<(usize, bool)> {
    let mut open = Vec::new();
    let (mut later_high, mut later_low) = (f64::NEG_INFINITY, f64::INFINITY);
    for (index, &(high, low, unfinished_high, unfinished_low)) in extremes.iter().enumerate().rev()
    {
        // open until a later bar comes back to the level (ATAS: "until the price comes back
        // to this level again"): touching it is enough
        if unfinished_high && later_high < high {
            open.push((index, true));
        }
        if unfinished_low && later_low > low {
            open.push((index, false));
        }
        later_high = later_high.max(high);
        later_low = later_low.min(low);
    }
    open.reverse();
    open
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(cells: &[(f64, f64)]) -> Vec<Row> {
        cells
            .iter()
            .enumerate()
            .map(|(i, &(sell, buy))| Row {
                level: i as i64,
                buy,
                sell,
            })
            .collect()
    }

    #[test]
    fn stacked_buy_imbalance() {
        // (sell, buy) bottom to top: buys at rows 1..=3 are 3x the sells one row below
        let r = rows(&[
            (10.0, 5.0),
            (10.0, 40.0),
            (10.0, 40.0),
            (10.0, 40.0),
            (50.0, 20.0),
        ]);
        let read = read_bar(&r, 0.0, 4.0, 200, true);
        assert_eq!(
            read.stacks,
            vec![Stack {
                buy: true,
                first: 1,
                last: 3
            }]
        );
        assert!(!read.imbalances[0].buy && !read.imbalances[4].buy);
    }

    #[test]
    fn stack_needs_adjacent_rows() {
        let mut r = rows(&[(10.0, 5.0), (10.0, 40.0), (10.0, 40.0), (10.0, 40.0)]);
        r[3].level = 5; // a gap: row 3 has nothing one step below
        let read = read_bar(&r, 0.0, 4.0, 200, true);
        assert!(read.stacks.is_empty());
    }

    #[test]
    fn two_imbalances_are_not_a_stack() {
        let r = rows(&[(10.0, 5.0), (10.0, 40.0), (10.0, 40.0), (50.0, 12.0)]);
        assert!(read_bar(&r, 0.0, 3.0, 200, true).stacks.is_empty());
    }

    #[test]
    fn absorption_at_the_low() {
        // heavy selling in the two lowest rows, bar closes at its high
        let r = rows(&[
            (90.0, 10.0),
            (80.0, 12.0),
            (8.0, 9.0),
            (7.0, 9.0),
            (6.0, 8.0),
            (5.0, 9.0),
        ]);
        let read = read_bar(&r, 1.0, 5.0, 200, true);
        assert!(read.absorption_low);
        assert!(!read.absorption_high);
        // the same volume, but the bar closes on its low: selling won, nothing was absorbed
        assert!(!read_bar(&r, 4.0, 0.0, 200, true).absorption_low);
    }

    #[test]
    fn absorption_a_few_rows_off_a_tall_bars_low() {
        // BTC 1h 2026-11-21 06:00 UTC: 1189 rows of $2.5; the wick's bottom rows are thin and
        // $27.9M of selling hit the third row up, then the bar closed near its high
        let mut levels = vec![
            (36_439.0, 0.0),
            (168_475.0, 788_575.0),
            (27_944_850.0, 584_766.0),
        ];
        levels.extend(std::iter::repeat_n((1_000_000.0, 1_200_000.0), 1186));
        let r = rows(&levels);
        let read = read_bar(&r, 261.0, 1160.0, 200, true);
        assert!(read.absorption_low);
        assert!(!read.absorption_high);
        // the same bar closing low: nothing was absorbed
        assert!(!read_bar(&r, 261.0, 100.0, 200, true).absorption_low);
    }

    fn abs_rule() -> AbsRule {
        AbsRule {
            ratio: 3.0,
            heavy: 3.0,
            stack: 1,
            bounce: 0.3,
            hold: 0.15,
        }
    }

    fn abs_bar(
        low_zone: &[(i64, f64, f64)],
        average_row: f64,
        high: f64,
        low: f64,
        close: f64,
    ) -> AbsBar {
        AbsBar {
            low_zone: low_zone
                .iter()
                .map(|&(level, sell, buy)| Row { level, buy, sell })
                .collect(),
            high_zone: Vec::new(),
            average_row,
            high,
            low,
            close,
        }
    }

    #[test]
    fn absorption_level_states() {
        // BTC 1h 2026-11-21 06:00 UTC in $2.5 rows: $27.9M sold into 55130 (1 row above the
        // low), 12.7x the average row, and the bar closed 1160 rows higher
        let bar = abs_bar(
            &[
                (0, 42_613.0, 0.0),
                (1, 28_083_554.0, 1_362_314.0),
                (2, 81_210.0, 27_676.0),
            ],
            2_201_034.0,
            1188.0,
            0.0,
            1160.0,
        );
        let calm = |low: f64, high: f64| abs_bar(&[], 1.0, high, low, high);
        let levels = absorption_levels(&[bar.clone(), calm(470.0, 700.0)], &abs_rule());
        assert_eq!(levels.len(), 1);
        assert_eq!(levels[0].level, 1);
        assert!(!levels[0].at_high);
        assert_eq!(levels[0].state, AbsState::Confirmed);
        assert!((levels[0].times_average - 12.76).abs() < 0.01);
        // still trading near the level: seen at once, not confirmed yet
        let mut live = bar.clone();
        live.high = 40.0;
        live.close = 20.0;
        assert_eq!(
            absorption_levels(&[calm(0.0, 300.0), live], &abs_rule())[0].state,
            AbsState::Forming
        );
        // a later bar trades through it: failed there
        let levels = absorption_levels(&[bar.clone(), calm(-400.0, 600.0)], &abs_rule());
        assert_eq!(levels[0].state, AbsState::Failed(1));
        // price ran on far below the heavy row: the selling won, no absorption
        let mut ran = bar;
        ran.low = -300.0;
        assert!(absorption_levels(&[ran], &abs_rule()).is_empty());
        // the same volume but balanced (buyers as heavy as sellers): not one-sided
        let even = abs_bar(
            &[(1, 28_000_000.0, 20_000_000.0)],
            2_201_034.0,
            1188.0,
            0.0,
            1160.0,
        );
        assert!(absorption_levels(&[even], &abs_rule()).is_empty());
    }

    #[test]
    fn exhaustion_at_the_high() {
        // (sell, buy): buyers led up to a high where a single lot printed
        let r = rows(&[
            (30.0, 20.0),
            (25.0, 30.0),
            (20.0, 40.0),
            (15.0, 45.0),
            (10.0, 35.0),
            (0.0, 1.0),
        ]);
        let read = read_bar(&r, 1.0, 3.0, 200, true);
        assert!(read.exhaustion_high);
        assert!(!read.exhaustion_low);
        // the same bar closing on its high is not exhausted
        assert!(!read_bar(&r, 1.0, 5.0, 200, true).exhaustion_high);
    }

    #[test]
    fn stop_run_above_the_range() {
        let mut bars = vec![(10.0, 9.0, 9.5, 100.0); 20];
        bars.push((10.6, 9.4, 9.8, 300.0)); // spikes over 10, closes back under, 3x volume
        bars.push((10.7, 9.9, 10.6, 300.0)); // breaks out and holds: not a run
        let runs = stop_runs(&bars, 20, 1.5);
        assert_eq!(runs, vec![(20, 10.0, true)]);
        // thin volume: no run
        bars[20].3 = 120.0;
        assert!(stop_runs(&bars[..21], 20, 1.5).is_empty());
    }

    #[test]
    fn value_area_grows_from_the_poc() {
        let rows = [
            (1, 1.0, 1.0),
            (2, 5.0, 5.0),
            (3, 20.0, 20.0),
            (4, 8.0, 8.0),
            (5, 1.0, 1.0),
        ];
        // total 70, 70 % = 49: POC 40, then 16 above -> 56
        assert_eq!(value_area(&rows, 0.7), Some((2, 3)));
        assert_eq!(value_area(&rows, 1.0), Some((0, 4)));
        assert_eq!(value_area::<i32>(&[], 0.7), None);
    }

    #[test]
    fn poc_runs_and_delta_flips() {
        let pocs = [
            Some(1.0),
            Some(2.0),
            Some(3.0),
            Some(4.0),
            Some(5.0),
            Some(4.0),
            Some(3.0),
            Some(2.0),
        ];
        assert_eq!(poc_runs(&pocs, 3), vec![(3, true), (7, false)]);
        let sides = [(60.0, 40.0), (30.0, 70.0), (52.0, 48.0), (80.0, 20.0)];
        assert_eq!(delta_flips(&sides, 0.15), vec![(1, false)]);
    }

    #[test]
    fn divergence() {
        assert!(delta_divergence(100.0, 101.0, 40.0, 60.0, 0.1));
        assert!(delta_divergence(101.0, 100.0, 60.0, 40.0, 0.1));
        assert!(!delta_divergence(100.0, 101.0, 60.0, 40.0, 0.1));
        assert!(!delta_divergence(100.0, 101.0, 49.0, 51.0, 0.1));
    }

    #[test]
    fn unfinished_until_traded_through() {
        // bar 0: unfinished high at 10, taken out by bar 2 (high 11)
        // bar 1: unfinished low at 5, never traded through
        let e = [
            (10.0, 7.0, true, false),
            (9.0, 5.0, false, true),
            (11.0, 6.0, false, false),
        ];
        assert_eq!(open_unfinished(&e), vec![(1, false)]);
        // a later bar coming back to exactly the level finishes it too (ATAS)
        let touched = [(10.0, 7.0, true, false), (10.0, 8.0, false, false)];
        assert!(open_unfinished(&touched).is_empty());
    }
}
