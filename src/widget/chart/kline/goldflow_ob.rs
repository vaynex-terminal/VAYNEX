//! GoldFlow order blocks (MT5 CollectOB / DrawOrderBlocks, GoldFlowLines.pine section 6),
//! computed on M5 / M15 / H1 / H4 / D1 bars built from the chart's own candles (this time frame
//! and up), clustered across time frames, and drawn as lines with labels - no boxes.

use data::htf::{HtfBar, LevelOdds, OddsLevel, level_odds};
use exchange::{Kline, UnixMs};

/// Order blocks kept per time frame (Pine OB_PER_TF).
const OB_PER_TF: usize = 4;
/// MT5 inputs InpOBFresh / InpOBMaxDistPct (defaults true / 8%).
#[derive(Debug, Clone, Copy)]
pub struct ObSettings {
    pub fresh_only: bool,
    pub max_dist_pct: f64,
    /// BTC: farthest distance in price instead (6 daily ATR, measured on BTC).
    pub max_dist_abs: Option<f64>,
}

impl Default for ObSettings {
    fn default() -> Self {
        Self {
            fresh_only: true,
            max_dist_pct: 8.0,
            max_dist_abs: None,
        }
    }
}
/// Bars scanned back per time frame.
const SCAN_BARS: usize = 600;

const TIMEFRAMES: [(u64, &str, u8); 5] = [
    (300_000, "M5", 1),
    (900_000, "M15", 1),
    (3_600_000, "H1", 2),
    (14_400_000, "H4", 3),
    (86_400_000, "D1", 4),
];

#[derive(Debug, Clone, PartialEq)]
pub struct OrderBlock {
    /// Proximal edge: the line that is drawn.
    pub price: f64,
    /// Distal edge.
    pub far: f64,
    /// 1 = bullish (demand, below price), -1 = bearish (supply).
    pub side: i8,
    /// The candle of the block the line is drawn from.
    pub start: UnixMs,
    /// "M5·H1"
    pub timeframes: String,
    /// 4 = has D1, 3 = H4, 2 = H1, 1 = M5 / M15 only.
    pub rank: u8,
    /// Price never came back into it.
    pub fresh: bool,
    /// How often blocks of its longest time frame held on the bars known.
    pub odds: Option<LevelOdds>,
}

impl OrderBlock {
    pub fn label(&self) -> String {
        let odds = self
            .odds
            .filter(|odds| odds.touches >= 20 && odds.other_touches > 0)
            .map_or_else(String::new, |odds| {
                format!(
                    " \u{b7} held {:.0}% (random {:.0}%, {} touches)",
                    odds.held_pct(),
                    odds.chance_pct(),
                    odds.touches
                )
            });
        format!(
            "OB {}{}{} {:.2}{odds}",
            self.timeframes,
            if self.side > 0 { "↑" } else { "↓" },
            if self.fresh { " fresh" } else { " touched" },
            self.price
        )
    }

    /// Pine edge colours by side and rank.
    pub fn color(&self) -> iced::Color {
        let (r, g, b) = match (self.side > 0, self.rank) {
            (true, 3..) => (90, 230, 140),
            (true, 2) => (70, 180, 115),
            (true, _) => (55, 120, 85),
            (false, 3..) => (255, 120, 120),
            (false, 2) => (210, 100, 100),
            (false, _) => (150, 80, 80),
        };
        iced::Color::from_rgb8(r, g, b)
    }

    pub fn width(&self) -> f32 {
        match self.rank {
            3.. => 3.0,
            2 => 2.0,
            _ => 1.0,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Bar {
    pub(super) time: u64,
    pub(super) open: f64,
    pub(super) high: f64,
    pub(super) low: f64,
    pub(super) close: f64,
}

/// UTC-aligned bars of `tf_ms` from the chart's candles (the newest still forming).
fn aggregate(klines: &[Kline], tf_ms: u64) -> Vec<Bar> {
    let mut bars: Vec<Bar> = Vec::new();
    for k in klines {
        let bucket = k.time.as_u64() / tf_ms * tf_ms;
        let (open, high, low, close) = (
            k.open.to_f64(),
            k.high.to_f64(),
            k.low.to_f64(),
            k.close.to_f64(),
        );
        match bars.last_mut() {
            Some(bar) if bar.time == bucket => {
                bar.high = bar.high.max(high);
                bar.low = bar.low.min(low);
                bar.close = close;
            }
            _ => bars.push(Bar {
                time: bucket,
                open,
                high,
                low,
                close,
            }),
        }
    }
    bars
}

/// The mean high - low of the 14 bars ending with each one (MT5 ATRproxy); 0 before there are 14.
fn ranges(bars: &[Bar]) -> Vec<f64> {
    let mut rng = vec![0.0; bars.len()];
    let mut sum = 0.0;
    for i in 0..bars.len() {
        sum += bars[i].high - bars[i].low;
        if i >= 14 {
            sum -= bars[i - 14].high - bars[i - 14].low;
        }
        if i >= 13 {
            rng[i] = sum / 14.0;
        }
    }
    rng
}

/// The order block bar `at` is, by the (up to five) bars after it: side, near edge, far edge.
fn block_at(bars: &[Bar], rng: &[f64], at: usize) -> Option<(i8, f64, f64)> {
    let a = rng[at];
    if a <= 0.0 || at < 10 {
        return None;
    }
    let bar = &bars[at];
    let (mut disp_hi_c, mut disp_lo_c, mut max_bull, mut max_bear) =
        (f64::MIN, f64::MAX, 0.0f64, 0.0f64);
    for b in &bars[at + 1..bars.len().min(at + 6)] {
        disp_hi_c = disp_hi_c.max(b.close);
        disp_lo_c = disp_lo_c.min(b.close);
        max_bull = max_bull.max(b.close - b.open);
        max_bear = max_bear.max(b.open - b.close);
    }
    let low = |n: usize| bars[at - n..at].iter().map(|b| b.low).fold(f64::MAX, f64::min);
    let high = |n: usize| bars[at - n..at].iter().map(|b| b.high).fold(f64::MIN, f64::max);
    if bar.close < bar.open
        && bar.low <= low(6)
        && disp_hi_c - bar.high >= 1.2 * a
        && disp_hi_c > high(10)
        && max_bull >= 0.5 * a
    {
        Some((1, bar.high, bar.low))
    } else if bar.close > bar.open
        && bar.high >= high(6)
        && bar.low - disp_lo_c >= 1.2 * a
        && disp_lo_c < low(10)
        && max_bear >= 0.5 * a
    {
        Some((-1, bar.low, bar.high))
    } else {
        None
    }
}

/// Bars after a block within which its first touch is looked for.
const ODDS_LIFE: usize = 200;

/// How often the blocks of these (closed) bars held when price first came back to them, once the
/// move that made them was over.
fn block_odds(bars: &[Bar]) -> LevelOdds {
    let rng = ranges(bars);
    let levels: Vec<OddsLevel> = (0..bars.len().saturating_sub(7))
        .filter_map(|at| {
            let (side, near, _) = block_at(bars, &rng, at)?;
            let from = at + 6;
            ((bars[from].open - near) * f64::from(side) > 0.0).then_some(OddsLevel {
                level: near,
                from,
                to: from + ODDS_LIFE,
            })
        })
        .collect();
    let bars: Vec<HtfBar> = bars
        .iter()
        .map(|b| HtfBar {
            time: b.time as i64,
            open: b.open,
            high: b.high,
            low: b.low,
            close: b.close,
            volume: 0.0,
        })
        .collect();
    level_odds(&bars, &levels, 1.0)
}

/// `block_odds` without the forming bar, kept until a bar closes.
fn kept_odds(key: u64, tf_ms: u64, bars: &[Bar]) -> Option<LevelOdds> {
    type Kept = std::collections::HashMap<(u64, u64), ((u64, usize), LevelOdds)>;
    thread_local! {
        static KEPT: std::cell::RefCell<Kept> = Default::default();
    }
    let (newest, closed) = bars.split_last()?;
    let stamp = (newest.time, bars.len());
    KEPT.with(|kept| {
        let mut kept = kept.borrow_mut();
        if let Some((at, odds)) = kept.get(&(key, tf_ms))
            && *at == stamp
        {
            return Some(*odds);
        }
        let odds = block_odds(closed);
        kept.insert((key, tf_ms), (stamp, odds));
        Some(odds)
    })
}

/// Pine f_ob on one time frame's bars: up to four fresh order blocks, newest first.
fn collect(bars: &[Bar], last_close: f64, settings: ObSettings) -> Vec<(f64, f64, i8, u64, bool)> {
    let n = bars.len();
    if n < 30 {
        return Vec::new();
    }
    let rng = ranges(bars);
    let ago = |i: usize| &bars[n - 1 - i];
    let mut found = Vec::new();
    let scan = (n - 12).min(SCAN_BARS);
    for i in 3..scan {
        if found.len() >= OB_PER_TF {
            break;
        }
        let bar = ago(i);
        let Some((side, prox, dist)) = block_at(bars, &rng, n - 1 - i) else {
            continue;
        };
        let too_far = match settings.max_dist_abs {
            Some(max) => (prox - last_close).abs() > max,
            None => (prox - last_close).abs() / last_close * 100.0 > settings.max_dist_pct,
        };
        if too_far {
            continue;
        }
        // mitigated = a later close beyond the far edge (invalid); touched = price came back in
        let (mut mitigated, mut touched) = (false, false);
        for k in (0..i).rev() {
            let b = ago(k);
            if side > 0 {
                if b.close < dist {
                    mitigated = true;
                    break;
                }
                touched |= b.low <= prox;
            } else {
                if b.close > dist {
                    mitigated = true;
                    break;
                }
                touched |= b.high >= prox;
            }
        }
        if mitigated || (settings.fresh_only && touched) {
            continue;
        }
        found.push((prox, dist, side, bar.time, !touched));
    }
    found
}

/// Order blocks of every time frame from the chart's up, clustered as DrawOrderBlocks does:
/// same side within max(0.12% of price, 0.2 x ADR) merge, their time frames joined.
/// The exchange's bars of a time frame (`data::htf`, 600 of them as MT5 scans) with the newest
/// ones kept live from the chart's candles; a chart bar replaces a stored one only when the chart
/// covers its whole period.
pub(super) fn merged_bars(
    klines: &[Kline],
    tf_ms: u64,
    stored: Option<&[data::htf::HtfBar]>,
) -> Vec<Bar> {
    let live = aggregate(klines, tf_ms);
    let Some(stored) = stored.filter(|bars| !bars.is_empty()) else {
        return live;
    };
    let chart_start = klines.first().map_or(u64::MAX, |k| k.time.as_u64());
    let mut bars: Vec<Bar> = stored
        .iter()
        .map(|b| Bar {
            time: b.time as u64,
            open: b.open,
            high: b.high,
            low: b.low,
            close: b.close,
        })
        .collect();
    for bar in live.into_iter().filter(|bar| bar.time >= chart_start) {
        match bars.binary_search_by_key(&bar.time, |b| b.time) {
            Ok(i) => bars[i] = bar,
            Err(i) if i == bars.len() => bars.push(bar),
            Err(_) => {}
        }
    }
    bars
}

pub fn order_blocks(
    klines: &[Kline],
    chart_tf_ms: u64,
    settings: ObSettings,
    htf_key: u64,
    is_btc: bool,
) -> Vec<OrderBlock> {
    let Some(last_close) = klines.last().map(|k| k.close.to_f64()) else {
        return Vec::new();
    };
    // ADR0 = today's range + the last 13 completed days, / 14
    let stored = |tf_ms: u64| data::htf::bars(htf_key, tf_ms);
    let days = merged_bars(
        klines,
        86_400_000,
        stored(86_400_000).as_deref().map(Vec::as_slice),
    );
    let adr0 = if days.len() >= 14 {
        days[days.len() - 14..]
            .iter()
            .map(|d| d.high - d.low)
            .sum::<f64>()
            / 14.0
    } else {
        0.0
    };

    // BTC (BTCFlow): OBs within 6 daily ATR of price instead of 8%
    let settings = if is_btc {
        let daily_atr = if days.len() >= 15 {
            days[days.len() - 15..days.len() - 1]
                .iter()
                .map(|d| d.high - d.low)
                .sum::<f64>()
                / 14.0
        } else {
            0.0
        };
        ObSettings {
            max_dist_abs: (daily_atr > 0.0).then_some(6.0 * daily_atr),
            ..settings
        }
    } else {
        settings
    };
    let mut raw: Vec<(f64, f64, i8, u64, bool, &str)> = Vec::new();
    let mut odds: Vec<(&str, Option<LevelOdds>)> = Vec::new();
    for (tf_ms, name, _) in TIMEFRAMES {
        if tf_ms < chart_tf_ms {
            continue;
        }
        let bars = merged_bars(klines, tf_ms, stored(tf_ms).as_deref().map(Vec::as_slice));
        let found = collect(&bars, last_close, settings);
        if !found.is_empty() {
            odds.push((name, kept_odds(htf_key, tf_ms, &bars)));
        }
        for (prox, dist, side, time, fresh) in found {
            raw.push((prox, dist, side, time, fresh, name));
        }
    }

    let tol = (0.0012 * last_close).max(0.2 * adr0);
    let mut used = vec![false; raw.len()];
    let mut blocks = Vec::new();
    for i in 0..raw.len() {
        if used[i] {
            continue;
        }
        used[i] = true;
        let (prox, mut dist, side, start, mut fresh, name) = raw[i];
        let mut names = vec![name];
        for j in i + 1..raw.len() {
            if !used[j] && raw[j].2 == side && (raw[j].0 - prox).abs() <= tol {
                used[j] = true;
                if !names.contains(&raw[j].5) {
                    names.push(raw[j].5);
                }
                fresh &= raw[j].4;
                dist = if side > 0 {
                    dist.min(raw[j].1)
                } else {
                    dist.max(raw[j].1)
                };
            }
        }
        let rank = TIMEFRAMES
            .iter()
            .filter(|(_, n, _)| names.contains(n))
            .map(|(_, _, rank)| *rank)
            .max()
            .unwrap_or(1);
        blocks.push(OrderBlock {
            price: prox,
            far: dist,
            side,
            start: UnixMs::new(start),
            timeframes: names.join("·"),
            rank,
            fresh,
            // the time frames go from short to long
            odds: odds
                .iter()
                .rev()
                .find(|(name, _)| names.contains(name))
                .and_then(|(_, odds)| *odds),
        });
    }
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar(time: u64, open: f64, high: f64, low: f64, close: f64) -> Bar {
        Bar {
            time,
            open,
            high,
            low,
            close,
        }
    }

    #[test]
    fn bullish_order_block_is_the_last_down_candle_before_displacement() {
        // 40 quiet bars around 100, a down candle sweeping the lows, then a strong rally
        let mut bars: Vec<Bar> = (0..40).map(|i| bar(i, 100.0, 100.5, 99.5, 100.0)).collect();
        bars.push(bar(40, 100.0, 100.2, 99.0, 99.2)); // the order block (down candle, new low)
        bars.push(bar(41, 100.3, 101.5, 100.3, 101.4)); // displacement, gapping above the block
        bars.push(bar(42, 101.4, 102.5, 101.3, 102.4));
        bars.push(bar(43, 102.4, 103.0, 102.2, 102.9));
        bars.push(bar(44, 102.9, 103.2, 102.6, 103.1));
        let found = collect(&bars, 103.0, ObSettings::default());
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0], (100.2, 99.0, 1, 40, true));
    }

    #[test]
    fn a_block_that_turned_price_counts_as_held() {
        let mut bars: Vec<Bar> = (0..40).map(|i| bar(i, 100.0, 100.5, 99.5, 100.0)).collect();
        bars.push(bar(40, 100.0, 100.2, 99.0, 99.2));
        bars.push(bar(41, 100.3, 101.5, 100.3, 101.4));
        for i in 42..48 {
            bars.push(bar(i, 103.0, 103.3, 102.7, 103.0));
        }
        bars.push(bar(48, 103.0, 103.0, 100.1, 101.0)); // back to the block
        bars.push(bar(49, 101.0, 102.5, 100.9, 102.4)); // and away again
        let odds = block_odds(&bars);
        assert_eq!((odds.touches, odds.held), (1, 1), "{odds:?}");
    }

    #[test]
    fn touched_order_block_is_not_fresh() {
        let mut bars: Vec<Bar> = (0..40).map(|i| bar(i, 100.0, 100.5, 99.5, 100.0)).collect();
        bars.push(bar(40, 100.0, 100.2, 99.0, 99.2));
        bars.push(bar(41, 100.3, 101.5, 100.3, 101.4));
        bars.push(bar(42, 101.4, 102.5, 101.3, 102.4));
        bars.push(bar(43, 102.4, 103.0, 100.1, 102.9)); // dips back into the block
        bars.push(bar(44, 102.9, 103.2, 102.6, 103.1));
        assert!(collect(&bars, 103.0, ObSettings::default()).is_empty());
        let all = ObSettings {
            fresh_only: false,
            ..ObSettings::default()
        };
        assert_eq!(
            collect(&bars, 103.0, all),
            vec![(100.2, 99.0, 1, 40, false)]
        );
    }
}
