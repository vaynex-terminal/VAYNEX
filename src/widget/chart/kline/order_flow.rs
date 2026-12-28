//! VAYNEX Order Flow: what the orders are doing, read from the footprint (every trade, by
//! price), the order book and the candles, on the chart and as a multi-timeframe summary.
//! Behaviour only, never an entry signal:
//! - Absorbing: heavy aggression at the candle's extreme that did not move the price (the
//!   candle closed back away from it): passive orders soaked it up. The absorbed cells are shaded.
//! - Breakout / Breakdown: the candle broke a swing (an extreme at least 3 candles old) with a
//!   burst of aggressive volume beyond it and closed beyond it in its own half of the range.
//! - Fake break ("... stopped · fake break"): the same burst beyond the swing, but the candle
//!   closed back inside, in the other half of its range (stops taken, then rejected).
//! - BIG BUY / BIG SELL: one price level of a candle with several times the usual volume; a
//!   line runs right from it while the level is fresh (not traded through again).
//! - UNFINISHED high / low: a swing extreme where both buyers and sellers still traded at the
//!   very top / bottom (the auction did not finish there); the line runs until price returns.
//! - POC / DENSE: where the most volume on screen traded (the price acceptance areas).
//! - The summary panel: for the chart timeframe and the higher ones built from its candles,
//!   who is aggressive in the forming candle, where it closes in its range and the latest
//!   behaviour; the nearest book walls (Binance markets); and one line on what is happening.
//!
//! Without trade data (history the exchange cannot give by trade) the reads fall back to each
//! candle's taker buy / sell volume, so every timeframe gets them.

use super::{KlineWidget, Scene, labels, painting};
use crate::style;
use data::chart::Basis;
use iced::widget::canvas;
use iced::{Point, Size};
use std::hash::{Hash, Hasher};
use std::rc::Rc;

pub(super) const ID: &str = "core.vaynex-order-flow";

#[derive(Clone)]
struct Bar {
    time: u64,
    x: f32,
    open: f64,
    high: f64,
    low: f64,
    close: f64,
    buy: f64,
    sell: f64,
    /// (price, buy, sell), price ascending; empty without trade data
    cells: Rc<[(f64, f64, f64)]>,
}

impl Bar {
    fn volume(&self) -> f64 {
        self.buy + self.sell
    }
    fn delta(&self) -> f64 {
        self.buy - self.sell
    }
    /// Where the close sits in the range: 0 = at the low, 1 = at the high.
    fn close_pos(&self) -> f64 {
        let range = self.high - self.low;
        if range > 0.0 {
            (self.close - self.low) / range
        } else {
            0.5
        }
    }
    /// Merges candles into one (a higher timeframe's candle).
    fn merge(bars: &[Bar]) -> Option<Bar> {
        let first = bars.first()?;
        let last = bars.last()?;
        // summed by price (a map: this runs on every redraw over many candles)
        let mut at: std::collections::HashMap<u64, usize> = std::collections::HashMap::new();
        let mut cells: Vec<(f64, f64, f64)> = Vec::new();
        for bar in bars {
            for &(price, buy, sell) in bar.cells.iter() {
                match at.get(&price.to_bits()) {
                    Some(&i) => {
                        cells[i].1 += buy;
                        cells[i].2 += sell;
                    }
                    None => {
                        at.insert(price.to_bits(), cells.len());
                        cells.push((price, buy, sell));
                    }
                }
            }
        }
        cells.sort_by(|a, b| a.0.total_cmp(&b.0));
        Some(Bar {
            time: first.time,
            x: first.x,
            open: first.open,
            high: bars.iter().map(|b| b.high).fold(f64::MIN, f64::max),
            low: bars.iter().map(|b| b.low).fold(f64::MAX, f64::min),
            close: last.close,
            buy: bars.iter().map(|b| b.buy).sum(),
            sell: bars.iter().map(|b| b.sell).sum(),
            cells: cells.into(),
        })
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Event {
    /// Absorption at the high (true: buyers absorbed) or the low (false: sellers absorbed).
    Abs { at_high: bool, volume: f64 },
    /// A stop run up (true) or down, through `level`.
    Run { up: bool, level: f64 },
    /// A sweep of the high (true) or the low, at `level`.
    Sweep { high: bool, level: f64 },
    /// The buying (true) or selling ran out: strong one-sided candles, then a new extreme where
    /// the other side took over.
    Exhaust { at_high: bool },
    /// Still making lower lows (higher highs) but with less selling (buying) each candle: the
    /// selling (true) or buying starts to stop.
    Slowing { selling: bool },
}

impl Event {
    /// What happened, in plain words (the panel).
    fn text(self) -> &'static str {
        match self {
            Event::Abs { at_high: true, .. } => "Sellers absorbing the buying at the high",
            Event::Abs { at_high: false, .. } => "Buyers absorbing the selling at the low",
            Event::Exhaust { at_high: true } => "Buying stopped at the high",
            Event::Exhaust { at_high: false } => "Selling stopped at the low",
            Event::Slowing { selling: true } => "Selling slowing (less selling each low)",
            Event::Slowing { selling: false } => "Buying slowing (less buying each high)",
            Event::Sweep { high: true, .. } => "Buying stopped (fake break of the high)",
            Event::Sweep { high: false, .. } => "Selling stopped (fake break of the low)",
            Event::Run { up: true, .. } => "Breakout: broke the high and held",
            Event::Run { up: false, .. } => "Breakdown: broke the low and held",
        }
    }

    /// The short label on the chart.
    fn tag(self) -> &'static str {
        match self {
            Event::Abs { at_high: true, .. } => "Sellers absorbing",
            Event::Abs { at_high: false, .. } => "Buyers absorbing",
            Event::Exhaust { at_high: true } => "Buying stopped",
            Event::Exhaust { at_high: false } => "Selling stopped",
            Event::Slowing { selling: true } => "Selling slowing",
            Event::Slowing { selling: false } => "Buying slowing",
            Event::Sweep { high: true, .. } => "Buying stopped · fake break",
            Event::Sweep { high: false, .. } => "Selling stopped · fake break",
            Event::Run { up: true, .. } => "Breakout",
            Event::Run { up: false, .. } => "Breakdown",
        }
    }

    /// The way it pushes the price: +1 up, -1 down.
    fn dir(self) -> i8 {
        match self {
            Event::Abs { at_high, .. } | Event::Exhaust { at_high } => {
                if at_high {
                    -1
                } else {
                    1
                }
            }
            Event::Slowing { selling } => {
                if selling {
                    1
                } else {
                    -1
                }
            }
            Event::Run { up, .. } => {
                if up {
                    1
                } else {
                    -1
                }
            }
            Event::Sweep { high, .. } => {
                if high {
                    -1
                } else {
                    1
                }
            }
        }
    }
}

/// A candle's rows as (price, buy, sell), price ascending, with its bought and sold volume. The
/// overlay is painted on every mouse move: a candle is sorted again only when its trades change.
#[allow(clippy::type_complexity)]
fn cells_of(
    chart: u64,
    point: &data::chart::kline::bar::KlineDataPoint,
    stamp: u64,
) -> (Rc<[(f64, f64, f64)]>, f64, f64) {
    type Known = (u64, Rc<[(f64, f64, f64)]>, f64, f64);
    thread_local! {
        static KNOWN: std::cell::RefCell<rustc_hash::FxHashMap<(u64, u64), Known>> =
            std::cell::RefCell::new(Default::default());
    }
    // the rows the footprint shows (gold: every venue's trades merged)
    let rows = point.footprint.rows();
    if rows.is_empty() {
        let (buy, sell) = match point.kline.volume {
            exchange::Volume::BuySell(b, s) => (b.to_f64(), s.to_f64()),
            v => (v.total().to_f64() / 2.0, v.total().to_f64() / 2.0),
        };
        return (Rc::new([]), buy, sell);
    }
    let key = (chart, point.kline.time.as_u64());
    KNOWN.with(|known| {
        let mut known = known.borrow_mut();
        if let Some((at, cells, buy, sell)) = known.get(&key)
            && *at == stamp
        {
            return (Rc::clone(cells), *buy, *sell);
        }
        let mut cells: Vec<(f64, f64, f64)> = rows
            .iter()
            .map(|(price, c)| (price.to_f64(), c.buy_qty.to_f64(), c.sell_qty.to_f64()))
            .collect();
        cells.sort_by(|a, b| a.0.total_cmp(&b.0));
        let (buy, sell) = edge(&cells);
        let cells: Rc<[_]> = cells.into();
        if known.len() > 60_000 {
            known.clear();
        }
        known.insert(key, (stamp, Rc::clone(&cells), buy, sell));
        (cells, buy, sell)
    })
}

/// The closed candles of a timeframe built from the chart's: (candle, its first and last chart
/// candle).
type Merged = Vec<(Bar, usize, usize)>;

/// The chart's timeframe and the higher ones built from its closed candles, worked out again
/// only when one of those changes.
fn higher_frames(chart: u64, tf_ms: u64, bars: &[Bar]) -> Rc<Vec<(u64, Merged)>> {
    type Known = std::collections::HashMap<u64, (u64, Rc<Vec<(u64, Merged)>>)>;
    thread_local! {
        static KNOWN: std::cell::RefCell<Known> = std::cell::RefCell::new(Default::default());
    }
    let closed = &bars[..bars.len().saturating_sub(1)];
    let mut hash = rustc_hash::FxHasher::default();
    for bar in closed {
        (bar.time, bar.buy.to_bits(), bar.sell.to_bits()).hash(&mut hash);
        (bar.high.to_bits(), bar.low.to_bits(), bar.close.to_bits()).hash(&mut hash);
        bar.cells.len().hash(&mut hash);
    }
    let stamp = hash.finish();
    if let Some(frames) = KNOWN.with(|known| {
        known
            .borrow()
            .get(&chart)
            .filter(|(at, _)| *at == stamp)
            .map(|(_, frames)| Rc::clone(frames))
    }) {
        return frames;
    }
    let higher = [
        60_000u64, 300_000, 900_000, 3_600_000, 14_400_000, 86_400_000,
    ];
    let frames: Vec<(u64, Merged)> = std::iter::once(tf_ms)
        .chain(
            higher
                .into_iter()
                .filter(|&ms| ms > tf_ms && ms % tf_ms == 0),
        )
        .map(|frame_ms| {
            let mut merged: Merged = Vec::new();
            let mut from = 0;
            while from < closed.len() {
                let bucket = bars[from].time - bars[from].time % frame_ms;
                let same = |i: usize| bars[i].time - bars[i].time % frame_ms == bucket;
                let mut to = from;
                while to + 1 < bars.len() && same(to + 1) {
                    to += 1;
                }
                // the bucket holding the forming candle is not closed yet
                if to < closed.len() {
                    if to == from {
                        merged.push((bars[from].clone(), from, to));
                    } else if let Some(m) = Bar::merge(&bars[from..=to]) {
                        merged.push((m, from, to));
                    }
                }
                from = to + 1;
            }
            (frame_ms, merged)
        })
        .collect();
    let frames = Rc::new(frames);
    KNOWN.with(|known| {
        let mut known = known.borrow_mut();
        if known.len() > 32 {
            known.clear();
        }
        known.insert(chart, (stamp, Rc::clone(&frames)));
    });
    frames
}

/// The chart's candles as the marks read them, kept from frame to frame: only a candle whose
/// trades changed is read again. Put back when dropped.
struct HeldBars {
    chart: u64,
    kept: Kept,
}

/// The candles and what each one's rows were read at.
#[derive(Default)]
struct Kept {
    bars: Vec<Bar>,
    stamps: Vec<u64>,
    /// Their places on the time axis.
    units: Vec<f32>,
    /// When every candle was looked at.
    read_at: Option<std::time::Instant>,
}

/// The newest candles are looked at every frame, the older ones every `held::KEPT_FOR`: their
/// trades change only while history loads.
const NEWEST: usize = 64;

thread_local! {
    static KEPT: std::cell::RefCell<rustc_hash::FxHashMap<u64, Kept>> =
        std::cell::RefCell::new(Default::default());
}

impl HeldBars {
    fn read<'p>(
        chart: u64,
        points: impl DoubleEndedIterator<Item = &'p data::chart::kline::bar::KlineDataPoint>
        + ExactSizeIterator
        + Clone,
        unit_of: impl Fn(exchange::UnixMs) -> Option<f32>,
        x_of: impl Fn(f32) -> f32,
    ) -> Self {
        let mut kept = KEPT
            .with(|known| known.borrow_mut().remove(&chart))
            .unwrap_or_default();
        let known = kept.bars.len();
        let same_candles = known > NEWEST
            && known == points.len()
            && points.clone().next().map(|p| p.kline.time.as_u64())
                == kept.bars.first().map(|b| b.time)
            && points.clone().next_back().is_some_and(|p| {
                Some(p.kline.time.as_u64()) == kept.bars.last().map(|b| b.time)
                    && unit_of(p.kline.time) == kept.units.last().copied()
            });
        if same_candles
            && kept
                .read_at
                .is_some_and(|at| at.elapsed() < super::held::KEPT_FOR)
        {
            for (bar, unit) in kept.bars.iter_mut().zip(&kept.units) {
                bar.x = x_of(*unit);
            }
            for (i, p) in (0..known).rev().zip(points.rev()).take(NEWEST) {
                kept.look_at(chart, i, p, rows_read_at(p));
            }
            super::held::note_used();
            return Self { chart, kept };
        }
        kept.read_at = Some(std::time::Instant::now());
        kept.units.clear();
        // the oldest candles are taken away or added in front: line the kept ones up again
        let mut points = points.peekable();
        if let Some(first) = points.peek().map(|p| p.kline.time.as_u64()) {
            let gone = kept.bars.partition_point(|b| b.time < first);
            kept.bars.drain(..gone);
            kept.stamps.drain(..gone);
        }
        let mut len = 0;
        for p in points {
            let Some(unit) = unit_of(p.kline.time) else {
                continue;
            };
            let time = p.kline.time.as_u64();
            let stamp = rows_read_at(p);
            if kept.bars.get(len).is_none_or(|b| b.time != time) {
                let bar = Bar {
                    time,
                    x: 0.0,
                    open: 0.0,
                    high: 0.0,
                    low: 0.0,
                    close: 0.0,
                    buy: 0.0,
                    sell: 0.0,
                    cells: Rc::new([]),
                };
                // (another stamp than the candle's: its rows are read below)
                if len < kept.bars.len() {
                    kept.bars[len] = bar;
                    kept.stamps[len] = !stamp;
                } else {
                    kept.bars.push(bar);
                    kept.stamps.push(!stamp);
                }
            }
            kept.look_at(chart, len, p, stamp);
            kept.bars[len].x = x_of(unit);
            kept.units.push(unit);
            len += 1;
        }
        kept.bars.truncate(len);
        kept.stamps.truncate(len);
        Self { chart, kept }
    }
}

impl Kept {
    /// Reads candle `i` again: its prices always, its rows when their stamp is another one.
    fn look_at(
        &mut self,
        chart: u64,
        i: usize,
        p: &data::chart::kline::bar::KlineDataPoint,
        stamp: u64,
    ) {
        let bar = &mut self.bars[i];
        if self.stamps[i] != stamp || p.footprint.rows().is_empty() {
            (bar.cells, bar.buy, bar.sell) = cells_of(chart, p, stamp);
            self.stamps[i] = stamp;
        }
        bar.open = p.kline.open.to_f64();
        bar.high = p.kline.high.to_f64();
        bar.low = p.kline.low.to_f64();
        bar.close = p.kline.close.to_f64();
    }
}

impl std::ops::Deref for HeldBars {
    type Target = [Bar];

    fn deref(&self) -> &[Bar] {
        &self.kept.bars
    }
}

impl Drop for HeldBars {
    fn drop(&mut self) {
        let kept = std::mem::take(&mut self.kept);
        KEPT.with(|known| {
            let mut known = known.borrow_mut();
            if known.len() >= 16 {
                known.clear();
            }
            known.insert(self.chart, kept);
        });
    }
}

/// What a candle's rows are read at: another value when its trades or its rows' prices change
/// (a re-levelled CFD bar keeps its trades but not their prices).
fn rows_read_at(point: &data::chart::kline::bar::KlineDataPoint) -> u64 {
    point.footprint.rows_stamp()
        ^ point
            .footprint
            .rows()
            .keys()
            .next()
            .map_or(0, |price| price.to_f64().to_bits().rotate_left(17))
}

#[derive(Clone, Copy)]
struct Thresholds {
    abs_mult: f64,
    /// The least volume a candle's behaviour is named at, x the average candle.
    min_volume: f64,
    avg_cell: f64,
    avg_volume: f64,
}

/// The average volume of a price level and of a candle over the `NORMAL` candles before each
/// one. What counts as heavy is judged against them and not against the candles on screen: a
/// candle keeps its reads when the chart is scrolled or zoomed (measured on a year of XAUUSDT:
/// two windows of different length agreed on only 60 % of the reads).
const NORMAL: usize = 100;

fn averages(bars: &[Bar]) -> Vec<(f64, f64)> {
    let mut out = Vec::with_capacity(bars.len());
    let (mut volume, mut in_cells, mut cells) = (0.0_f64, 0.0_f64, 0usize);
    for i in 0..bars.len() {
        let count = i.min(NORMAL);
        out.push((
            if cells > 0 {
                in_cells / cells as f64
            } else {
                0.0
            },
            if count > 0 {
                volume / count as f64
            } else {
                0.0
            },
        ));
        let mut add = |bar: &Bar, sign: f64| {
            volume += sign * bar.volume();
            if !bar.cells.is_empty() {
                in_cells += sign * bar.volume();
                if sign > 0.0 {
                    cells += bar.cells.len();
                } else {
                    cells -= bar.cells.len();
                }
            }
        };
        add(&bars[i], 1.0);
        if i >= NORMAL {
            add(&bars[i - NORMAL], -1.0);
        }
    }
    out
}

fn edge(cells: &[(f64, f64, f64)]) -> (f64, f64) {
    cells
        .iter()
        .fold((0.0, 0.0), |acc, c| (acc.0 + c.1, acc.1 + c.2))
}

/// The behaviour of one candle against the candles before it.
fn read(bar: &Bar, prior: &[Bar], t: &Thresholds) -> Vec<Event> {
    let mut out = Vec::new();
    // a quiet candle's reads are noise (a new high with three trades in it is no breakout)
    if bar.volume() < t.min_volume * t.avg_volume {
        return out;
    }
    let pos = bar.close_pos();
    let n = bar.cells.len();
    if n >= 3 && t.avg_cell > 0.0 {
        let k = 2.min(n);
        // one side hit the extreme hard, was in control there, and price still closed away
        let (top_buy, top_sell) = edge(&bar.cells[n - k..]);
        let (bottom_buy, bottom_sell) = edge(&bar.cells[..k]);
        let heavy = t.abs_mult * t.avg_cell * k as f64;
        if top_buy >= heavy && top_buy >= 1.2 * top_sell && pos < 0.5 {
            out.push(Event::Abs {
                at_high: true,
                volume: top_buy,
            });
        }
        if bottom_sell >= heavy && bottom_sell >= 1.2 * bottom_buy && pos > 0.5 {
            out.push(Event::Abs {
                at_high: false,
                volume: bottom_sell,
            });
        }
    } else if t.avg_volume > 0.0 && bar.volume() >= 2.0 * t.avg_volume {
        // candle-level fallback: heavy volume, one side aggressive, closed against it
        let share = bar.delta() / bar.volume();
        if share > 0.15 && pos < 0.4 {
            out.push(Event::Abs {
                at_high: true,
                volume: bar.buy,
            });
        } else if share < -0.15 && pos > 0.6 {
            out.push(Event::Abs {
                at_high: false,
                volume: bar.sell,
            });
        }
    }
    if prior.len() >= 5 && bar.volume() > 0.0 && !out.iter().any(|e| matches!(e, Event::Abs { .. }))
    {
        let recent = &prior[prior.len() - 3..];
        let (rb, rs) = recent
            .iter()
            .fold((0.0, 0.0), |a, b| (a.0 + b.buy, a.1 + b.sell));
        let run_share = if rb + rs > 0.0 {
            (rb - rs) / (rb + rs)
        } else {
            0.0
        };
        let share = bar.delta() / bar.volume();
        let last5 = &prior[prior.len() - 5..];
        let new_high = bar.high >= last5.iter().map(|b| b.high).fold(f64::MIN, f64::max);
        let new_low = bar.low <= last5.iter().map(|b| b.low).fold(f64::MAX, f64::min);
        if new_high && run_share > 0.2 && share < -0.05 && pos < 0.4 {
            out.push(Event::Exhaust { at_high: true });
        } else if new_low && run_share < -0.2 && share > 0.05 && pos > 0.6 {
            out.push(Event::Exhaust { at_high: false });
        }
    }
    // the push goes on, but each candle with less aggression: the side starts to stop
    if prior.len() >= 2
        && !out
            .iter()
            .any(|e| matches!(e, Event::Abs { .. } | Event::Exhaust { .. }))
    {
        let (a, b) = (&prior[prior.len() - 2], &prior[prior.len() - 1]);
        let (da, db, dc) = (a.delta(), b.delta(), bar.delta());
        if a.low > b.low
            && b.low > bar.low
            && da < 0.0
            && db < 0.0
            && dc < 0.0
            && dc.abs() < db.abs()
            && db.abs() < da.abs()
            && dc.abs() < 0.5 * da.abs()
        {
            out.push(Event::Slowing { selling: true });
        } else if a.high < b.high
            && b.high < bar.high
            && da > 0.0
            && db > 0.0
            && dc > 0.0
            && dc < db
            && db < da
            && dc < 0.5 * da
        {
            out.push(Event::Slowing { selling: false });
        }
    }
    if prior.len() >= 5 {
        let swing_high = prior.iter().map(|b| b.high).fold(f64::MIN, f64::max);
        let swing_low = prior.iter().map(|b| b.low).fold(f64::MAX, f64::min);
        // a swing is an extreme at least 3 candles old: a high the last candles just made is a
        // trend going on, not a swing (each candle of a run up was labelled a breakout)
        let old = prior.len().saturating_sub(2);
        let high_is_swing = prior[old..].iter().all(|b| b.high < swing_high);
        let low_is_swing = prior[old..].iter().all(|b| b.low > swing_low);
        let burst = |above: bool, level: f64| -> (f64, f64) {
            if n >= 3 {
                edge(
                    &bar.cells
                        .iter()
                        .copied()
                        .filter(|c| if above { c.0 > level } else { c.0 < level })
                        .collect::<Vec<_>>(),
                )
            } else {
                (bar.buy, bar.sell)
            }
        };
        let enough = |b: f64, s: f64| {
            if n >= 3 {
                b + s >= 2.0 * t.avg_cell
            } else {
                b + s >= 1.5 * t.avg_volume
            }
        };
        if bar.high > swing_high && high_is_swing {
            let (b, s) = burst(true, swing_high);
            // held: closed above it in the upper half; back below it in the lower half: a fake
            // break (rejected); anything between is neither
            if enough(b, s) && b > 1.2 * s {
                if bar.close > swing_high && pos >= 0.5 {
                    out.push(Event::Run {
                        up: true,
                        level: swing_high,
                    });
                } else if bar.close < swing_high && pos < 0.5 {
                    out.push(Event::Sweep {
                        high: true,
                        level: swing_high,
                    });
                }
            }
        }
        if bar.low < swing_low && low_is_swing {
            let (b, s) = burst(false, swing_low);
            if enough(b, s) && s > 1.2 * b {
                if bar.close < swing_low && pos <= 0.5 {
                    out.push(Event::Run {
                        up: false,
                        level: swing_low,
                    });
                } else if bar.close > swing_low && pos > 0.5 {
                    out.push(Event::Sweep {
                        high: false,
                        level: swing_low,
                    });
                }
            }
        }
    }
    // "buying slowing" on a candle that broke out and held (or selling slowing on a breakdown)
    // says two opposite things: the break wins
    if out.iter().any(|e| matches!(e, Event::Run { up: true, .. })) {
        out.retain(|e| !matches!(e, Event::Slowing { selling: false }));
    }
    if out
        .iter()
        .any(|e| matches!(e, Event::Run { up: false, .. }))
    {
        out.retain(|e| !matches!(e, Event::Slowing { selling: true }));
    }
    out
}

/// Test hook (VAYNEX_DEBUG_OF_DUMP=1): every read once, with the numbers behind it, in
/// of-dump.txt in the data folder, to check the reads against the footprint.
fn dump(key: String, line: impl FnOnce() -> String) {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    static SEEN: std::sync::Mutex<Option<std::collections::HashSet<String>>> =
        std::sync::Mutex::new(None);
    if !*ON.get_or_init(|| std::env::var_os("VAYNEX_DEBUG_OF_DUMP").is_some()) {
        return;
    }
    let mut seen = SEEN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !seen.get_or_insert_with(Default::default).insert(key) {
        return;
    }
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(data::data_path(Some("of-dump.txt")))
    {
        let _ = writeln!(f, "{}", line());
    }
}

fn cells_text(bar: &Bar) -> String {
    bar.cells
        .iter()
        .rev()
        .map(|c| format!("{:.2}:{:.0}x{:.0}", c.0, c.2, c.1))
        .collect::<Vec<_>>()
        .join(" ")
}

fn tf_label(ms: u64) -> String {
    match ms / 60_000 {
        m if m < 60 => format!("{m}m"),
        m if m < 1440 => format!("{}h", m / 60),
        m => format!("{}D", m / 1440),
    }
}

/// What the marks leave for the panel and the mouse-over.
#[derive(Default)]
pub(super) struct Marks {
    notes: Vec<(String, iced::Color, i8)>,
    hits: Vec<(iced::Rectangle, Term)>,
    /// The timeframes' candles and what counts as heavy: the panel reads the same ones.
    read: Option<(Rc<Vec<(u64, Merged)>>, Thresholds)>,
}

/// A big order's line: one pale gold for both sides (green and red drown among the candles); its
/// dot says who was behind it.
const BIG_LINE: iced::Color = iced::Color::from_rgb(0.94, 0.78, 0.35);

/// A price where one candle traded several times the usual volume.
#[derive(Clone, Copy)]
struct BigLine {
    candle: usize,
    x: f32,
    end_x: f32,
    y: f32,
    volume: f64,
    color: iced::Color,
    counter: bool,
    fresh: bool,
}

/// The big orders to paint, smallest first, and whether each gets its line: within 6 px in one
/// candle only the largest is left, and a line within 4 px of a larger one running beside it is
/// left out (its dot stays).
fn big_lines(mut all: Vec<BigLine>) -> Vec<(BigLine, bool)> {
    all.sort_by(|a, b| b.fresh.cmp(&a.fresh).then(b.volume.total_cmp(&a.volume)));
    let mut kept: Vec<(BigLine, bool)> = Vec::new();
    for big in all {
        if kept
            .iter()
            .any(|(k, _)| k.candle == big.candle && (k.y - big.y).abs() < 6.0)
        {
            continue;
        }
        let beside = kept.iter().any(|(k, line)| {
            *line && (k.y - big.y).abs() < 4.0 && k.x < big.end_x && big.x < k.end_x
        });
        kept.push((big, !beside));
    }
    kept.reverse();
    kept
}

impl KlineWidget<'_> {
    /// The marks (lines, dots, zones), for a layer under the candles; their names go to `labels`
    /// and the level column. What the panel and the mouse-over need of them is returned.
    pub(super) fn paint_order_flow_marks(
        &self,
        frame: &mut painting::PaintInputs,
        scene: &Scene,
    ) -> Marks {
        let mut marks = Marks::default();
        HITS.with(|h| h.borrow_mut().clear());
        let _ = self.paint_order_flow(frame, scene, &mut marks);
        marks.hits = HITS.with(|h| std::mem::take(&mut *h.borrow_mut()));
        marks
    }

    /// The summary panel, over everything: its button (for the click) and the panel.
    pub(super) fn paint_order_flow_summary(
        &self,
        frame: &mut painting::PaintInputs,
        scene: &Scene,
        marks: &Marks,
    ) -> Option<(iced::Rectangle, iced::Rectangle)> {
        HITS.with(|h| h.borrow_mut().clone_from(&marks.hits));
        let (frames, thresholds) = marks.read.as_ref()?;
        if !self.instances_shown().any(|i| i.kind.as_str() == ID)
            || !self.input_bool(ID, "show_panel", true)
        {
            return None;
        }
        let lookback = self.input_f64(ID, "swing_bars", 20.0).clamp(5.0, 100.0) as usize;
        // read, not looked through: full strength, whatever the indicator opacity
        super::painting::set_dim(false);
        let _full = super::painting::AlphaScope::new(1.0);
        let mut button = None;
        frame.with_clip(*scene.primary_plot(), |frame| {
            button = self.paint_order_flow_panel(
                frame,
                scene,
                frames,
                lookback,
                thresholds,
                marks.notes.clone(),
            );
        });
        button
    }

    fn paint_order_flow(
        &self,
        frame: &mut painting::PaintInputs,
        scene: &Scene,
        marks: &mut Marks,
    ) -> Option<(iced::Rectangle, iced::Rectangle)> {
        if !self.instances_shown().any(|i| i.kind.as_str() == ID) {
            return None;
        }
        let _alpha = self.indicator_alpha(ID);
        let lookback = self.input_f64(ID, "swing_bars", 20.0).clamp(5.0, 100.0) as usize;
        let abs_mult = self.input_f64(ID, "abs_mult", 3.0).clamp(1.5, 20.0);
        let big_mult = self.input_f64(ID, "big_mult", 6.0).clamp(2.0, 50.0);
        let show_abs = self.input_bool(ID, "show_abs", true);
        let show_stops = self.input_bool(ID, "show_stops", true);
        let show_big = self.input_bool(ID, "show_big", true);
        let show_unfinished = self.input_bool(ID, "show_unfinished", true);
        let show_dense = self.input_bool(ID, "show_dense", true);
        let show_book = self.input_bool(ID, "show_book", true);
        let show_divergence = self.input_bool(ID, "show_divergence", true);
        let Some(series) = self.coordinates().series.first() else {
            return None;
        };
        let Basis::Time(timeframe) = self.basis else {
            return None;
        };
        let tf_ms = timeframe.to_milliseconds();
        let data::chart::kline::series::KlineSeriesPoints::Time(points) = series.points() else {
            return None;
        };
        let plot = *scene.primary_plot();
        let anchor = scene
            .primary
            .series_percent_anchors
            .first()
            .copied()
            .flatten();
        let y_of = |price: f64| scene.map_primary_plot_with_anchor_f32(price as f32, anchor);
        let chart = {
            let mut hash = rustc_hash::FxHasher::default();
            (series.ticker_info.ticker, tf_ms).hash(&mut hash);
            hash.finish()
        };
        let unit_of = scene.x.axis.units_of_times();
        let bars = HeldBars::read(chart, points.map(|(_, p)| p), unit_of, |unit| {
            scene.map_x_plot_f32(unit)
        });
        let first_visible = bars.partition_point(|b| b.x < plot.x - 20.0);
        let start = first_visible.saturating_sub(lookback + 1);
        let last = bars.partition_point(|b| b.x <= plot.x + plot.width + 20.0);
        if last <= start + 2 {
            return None;
        }
        let normal = averages(&bars);
        let frames = higher_frames(chart, tf_ms, &bars);
        let min_volume = self.input_f64(ID, "min_volume", 1.5).clamp(0.0, 5.0);
        let at = |i: usize| Thresholds {
            abs_mult,
            min_volume,
            avg_cell: normal[i].0,
            avg_volume: normal[i].1,
        };
        let thresholds = at(last - 1);
        // the volume on screen (POC, high volume, delta clusters)
        let has_cells = bars[first_visible..last]
            .iter()
            .any(|b| !b.cells.is_empty());

        let buy = self.input_color(ID, "buy_color", iced::Color::from_rgb8(60, 200, 130));
        let sell = self.input_color(ID, "sell_color", iced::Color::from_rgb8(240, 90, 90));
        let ua_color = self.input_color(ID, "ua_color", iced::Color::from_rgb8(200, 160, 255));
        let dense_color = self.input_color(ID, "dense_color", iced::Color::from_rgb8(240, 200, 90));
        let show_labels = self.input_bool(ID, "show_labels", true);
        let label_size = self.input_f64(ID, "text_size", 9.5).clamp(7.0, 14.0) as f32;
        // a name at a candle (over its high or under its low), placed with every other name of
        // the chart (`labels`); `full` is what the mouse-over explains
        let name = |x: f32, y: f32, below: bool, text: String, color: iced::Color, rank: u8| {
            if show_labels {
                labels::ask(labels::Request {
                    x,
                    y,
                    below,
                    text,
                    color,
                    size: label_size,
                    reach: labels::FAR,
                    rank,
                });
            }
        };
        // a level still standing, named in the column right of the candles with the others
        let latest_x = bars.last().map_or(0.0, |b| b.x);
        let column = latest_x + painting::marks::LIVE_LEVEL_LEAD_BARS * scene.logical_bar_spacing();
        let level = |price: f64, text: String, color: iced::Color| {
            if show_labels {
                painting::marks::push_level_label(painting::marks::LevelLabelOut {
                    price,
                    y: y_of(price),
                    end_x: column,
                    text,
                    color,
                });
            }
        };
        let lot = data::util::size_lot(&series.ticker_info.ticker);
        let volume_text = |v: f64, price: f64| data::util::size_text(v, price, lot);
        // the first later candle that trades through `price` (where a level stops being fresh)
        let cleared_at = |from: usize, price: f64| {
            bars[from + 1..]
                .iter()
                .find(|b| b.low < price && b.high > price)
        };

        marks.read = Some((Rc::clone(&frames), thresholds));
        frame.with_clip(plot, |frame| {
            // the price acceptance areas: POC and the dense nodes of the volume on screen
            if show_dense && has_cells {
                let profile = by_price(&bars[first_visible..last], |b, s| b + s);
                if profile.len() >= 5 {
                    let step = profile.windows(2).map(|w| w[1].0 - w[0].0).fold(f64::MAX, f64::min).max(1e-9);
                    // dense nodes: local peaks of the smoothed profile at 60% of its top or more
                    let smooth: Vec<f64> = (0..profile.len())
                        .map(|i| {
                            let lo = i.saturating_sub(2);
                            let hi = (i + 3).min(profile.len());
                            profile[lo..hi].iter().map(|p| p.1).sum::<f64>() / (hi - lo) as f64
                        })
                        .collect();
                    let top = smooth.iter().copied().fold(0.0_f64, f64::max);
                    let mut nodes: Vec<(f64, f64)> = Vec::new();
                    for i in 0..smooth.len() {
                        let peak = (i == 0 || smooth[i] >= smooth[i - 1])
                            && (i + 1 == smooth.len() || smooth[i] > smooth[i + 1]);
                        if peak && smooth[i] >= 0.6 * top {
                            nodes.push((profile[i].0, smooth[i]));
                        }
                    }
                    nodes.sort_by(|a, b| b.1.total_cmp(&a.1));
                    let mut kept: Vec<(f64, f64)> = Vec::new();
                    for node in nodes {
                        if kept.len() < 3 && kept.iter().all(|k| (k.0 - node.0).abs() > 8.0 * step) {
                            kept.push(node);
                        }
                    }
                    let x1 = plot.x + plot.width;
                    for (i, (price, weight)) in kept.iter().enumerate() {
                        let y = y_of(*price);
                        let w = (60.0 + 140.0 * (weight / top)) as f32;
                        frame.fill(
                            &canvas::Path::rectangle(Point::new(x1 - w, y - 1.5), Size::new(w, 3.0)),
                            dense_color.scale_alpha(if i == 0 { 0.55 } else { 0.32 }),
                        );
                        let label = format!("{} {price:.2}", if i == 0 { "POC" } else { "High volume" });
                        register_area(&label, iced::Rectangle::new(Point::new(x1 - w, y - 5.0), Size::new(w, 10.0)));
                        level(*price, label, dense_color);
                    }
                }
            }

            // delta clusters: the prices where one side's aggression piled up most on screen
            if show_dense && has_cells {
                let dprof = by_price(&bars[first_visible..last], |b, s| b - s);
                if dprof.len() >= 5 {
                    let step = dprof.windows(2).map(|w| w[1].0 - w[0].0).fold(f64::MAX, f64::min).max(1e-9);
                    let avg_abs = dprof.iter().map(|p| p.1.abs()).sum::<f64>() / dprof.len() as f64;
                    let biggest = dprof.iter().map(|p| p.1.abs()).fold(0.0_f64, f64::max);
                    for positive in [true, false] {
                        let mut picks: Vec<(f64, f64)> = dprof
                            .iter()
                            .copied()
                            .filter(|p| (p.1 > 0.0) == positive && p.1.abs() >= 4.0 * avg_abs)
                            .collect();
                        picks.sort_by(|a, b| b.1.abs().total_cmp(&a.1.abs()));
                        let mut kept: Vec<(f64, f64)> = Vec::new();
                        for pick in picks {
                            if kept.len() < 2 && kept.iter().all(|k| (k.0 - pick.0).abs() > 8.0 * step) {
                                kept.push(pick);
                            }
                        }
                        for (price, delta) in kept {
                            let y = y_of(price);
                            let w = (40.0 + 120.0 * (delta.abs() / biggest)) as f32;
                            let x1 = plot.x + plot.width;
                            let color = if positive { buy } else { sell };
                            frame.fill(
                                &canvas::Path::rectangle(Point::new(x1 - w, y - 1.0), Size::new(w, 2.0)),
                                color.scale_alpha(0.6),
                            );
                            dump(format!("{tf_ms} {} cluster {price}", bars[last - 1].time), || {
                                format!("{} cluster @{price:.2} delta{delta:.0} avg_abs{avg_abs:.1} (x{:.1}) visible {}..{}", tf_label(tf_ms), delta.abs() / avg_abs, bars[first_visible].time, bars[last - 1].time)
                            });
                            let label = format!(
                                "{} Delta {}{} {}",
                                if positive { "▲" } else { "▼" },
                                if positive { "+" } else { "-" },
                                volume_text(delta.abs(), price),
                                if positive { "buyers" } else { "sellers" }
                            );
                            register_area(&label, iced::Rectangle::new(Point::new(x1 - w, y - 5.0), Size::new(w, 10.0)));
                            level(price, label, color);
                        }
                    }
                }
            }

            // (category, candle, label, price, direction): the latest of each goes in the panel
            let mut seen: Vec<(u8, usize, String, f64, i8)> = Vec::new();
            let mut bigs: Vec<BigLine> = Vec::new();
            for i in first_visible.max(start + 1)..last {
                let bar = &bars[i];
                let prior = &bars[i.saturating_sub(lookback)..i];

                // the forming candle is left out: a tag never appears and vanishes again
                if i + 1 >= bars.len() {
                    continue;
                }
                // each behaviour: a line at its price from its candle, running right until price
                // trades back through it (at most 40 candles), the label on the line
                let mark = |frame: &mut painting::PaintInputs, price: f64, label: &str, color: iced::Color, dir: i8, rank: u8| {
                    let y = y_of(price);
                    let limit = (i + 40).min(bars.len() - 1);
                    let end_x = bars[i + 1..=limit]
                        .iter()
                        .find(|b| b.low < price && b.high > price)
                        .map_or(bars[limit].x, |b| b.x);
                    frame.stroke(
                        &canvas::Path::line(Point::new(bar.x, y), Point::new(end_x.max(bar.x + 30.0), y)),
                        canvas::Stroke::default().with_color(color.scale_alpha(0.6)).with_width(1.0),
                    );
                    frame.fill(&canvas::Path::circle(Point::new(bar.x, y), 2.5), color);
                    let area = iced::Rectangle::new(Point::new(bar.x - 5.0, y - 5.0), Size::new((end_x - bar.x).max(30.0) + 10.0, 10.0));
                    register_area(label, area);
                    // at the end of the candle the behaviour happened at
                    let below = if dir == 0 { price < (bar.high + bar.low) * 0.5 } else { dir > 0 };
                    let end = y_of(if below { bar.low } else { bar.high });
                    name(bar.x, end, below, super::sync::candle_label(label), color, rank);
                };
                let thresholds = at(i);
                let avg_cell = thresholds.avg_cell;
                for event in read(bar, prior, &thresholds) {
                    let color = if event.dir() > 0 { buy } else { sell };
                    let label = format!("{} {}", arrow(event.dir()), event.tag());
                    let (price, cat) = match event {
                        Event::Abs { at_high, .. } => (if at_high { bar.high } else { bar.low }, 0u8),
                        Event::Exhaust { at_high } => (if at_high { bar.high } else { bar.low }, if at_high { 2 } else { 1 }),
                        Event::Slowing { selling } => (if selling { bar.low } else { bar.high }, if selling { 1 } else { 2 }),
                        Event::Sweep { high, level } => (level, if high { 2 } else { 1 }),
                        Event::Run { level, .. } => (level, 9),
                    };
                    let shown = match event {
                        Event::Run { .. } | Event::Sweep { .. } => show_stops,
                        _ => show_abs,
                    };
                    if !shown {
                        continue;
                    }
                    dump(format!("{tf_ms} {} {:?}", bar.time, event.tag()), || {
                        let p: Vec<String> = prior[prior.len().saturating_sub(3)..]
                            .iter()
                            .map(|b| format!("[L{:.2} H{:.2} C{:.2} d{:.0}]", b.low, b.high, b.close, b.delta()))
                            .collect();
                        format!(
                            "{} t={} {} @{price:.2} O{:.2} H{:.2} L{:.2} C{:.2} buy{:.0} sell{:.0} d{:.0} pos{:.2} avg_cell{:.1} avg_vol{:.0} prior3 {} swingH{:.2} swingL{:.2}
   cells(sell x buy, top first): {}",
                            tf_label(tf_ms), bar.time, event.tag(), bar.open, bar.high, bar.low, bar.close, bar.buy, bar.sell,
                            bar.delta(), bar.close_pos(), thresholds.avg_cell, thresholds.avg_volume, p.join(" "),
                            prior.iter().map(|b| b.high).fold(f64::MIN, f64::max), prior.iter().map(|b| b.low).fold(f64::MAX, f64::min),
                            cells_text(bar)
                        )
                    });
                    // absorption: the absorbed cells themselves are shaded (the zone, as ATAS's
                    // Absorption indicator does), from the candle until price trades through it
                    if let Event::Abs { at_high, .. } = event
                        && bar.cells.len() >= 3
                    {
                        let k = 2;
                        let n = bar.cells.len();
                        let zone = if at_high { &bar.cells[n - k..] } else { &bar.cells[..k] };
                        let step = bar.cells.windows(2).map(|w| w[1].0 - w[0].0).fold(f64::MAX, f64::min);
                        let (lo, hi) = (zone[0].0 - step * 0.5, zone[zone.len() - 1].0 + step * 0.5);
                        let (y_hi, y_lo) = (y_of(hi), y_of(lo));
                        let half = bars.get(i + 1).map_or(6.0, |n| ((n.x - bar.x) * 0.45).max(3.0));
                        let limit = (i + 40).min(bars.len() - 1);
                        let end_x = bars[i + 1..=limit]
                            .iter()
                            .find(|b| b.low < lo && b.high > hi)
                            .map_or(bars[limit].x, |b| b.x);
                        frame.fill(
                            &canvas::Path::rectangle(Point::new(bar.x - half, y_hi), Size::new(2.0 * half, (y_lo - y_hi).max(2.0))),
                            color.scale_alpha(0.30),
                        );
                        frame.fill(
                            &canvas::Path::rectangle(
                                Point::new(bar.x + half, y_hi),
                                Size::new((end_x - bar.x - half).max(0.0), (y_lo - y_hi).max(2.0)),
                            ),
                            color.scale_alpha(0.10),
                        );
                    }
                    // a break is named on the side it went to, the others at the extreme they held
                    let side = match event {
                        Event::Run { up, .. } => if up { -1 } else { 1 },
                        _ => event.dir(),
                    };
                    let rank = match event {
                        Event::Abs { .. } => 0,
                        Event::Sweep { .. } => 1,
                        Event::Run { .. } => 3,
                        _ => 4,
                    };
                    mark(frame, price, &label, color, side, rank);
                    if cat < 9 {
                        seen.push((cat, i, label, price, event.dir()));
                    }
                }

                // big orders: one price level with several times the usual volume; one that hit
                // against the move into its candle (a big buy while it was falling) is flagged
                if show_big && avg_cell > 0.0 {
                    let before = &bars[i.saturating_sub(3)..i];
                    let move_delta: f64 = before.iter().map(Bar::delta).sum();
                    let moved = match (before.first(), before.last()) {
                        (Some(f), Some(l)) => l.close - f.open,
                        _ => 0.0,
                    };
                    let falling = moved < 0.0 && move_delta < 0.0;
                    let rising = moved > 0.0 && move_delta > 0.0;
                    // several levels of one candle: each keeps its dot, the largest is named
                    let largest = bar.cells.iter().map(|c| c.1 + c.2).fold(0.0_f64, f64::max);
                    for &(price, b, s) in bar.cells.iter() {
                        let volume = b + s;
                        if volume < big_mult * avg_cell {
                            continue;
                        }
                        // a side only when it clearly did most of it (60 %): a near even cell is
                        // big volume, not a big buy or sell (2.99m sold vs 2.71m bought was
                        // labelled a big sell against the buying)
                        let side: i8 = if b >= 0.6 * volume {
                            1
                        } else if s >= 0.6 * volume {
                            -1
                        } else {
                            0
                        };
                        let is_buy = side > 0;
                        let counter = (side > 0 && falling) || (side < 0 && rising);
                        let color = match side {
                            1 => buy,
                            -1 => sell,
                            _ => dense_color,
                        };
                        let cleared = cleared_at(i, price);
                        let end_x = cleared.map_or(plot.x + plot.width, |c| c.x);
                        let fresh = cleared.is_none();
                        let y = y_of(price);
                        bigs.push(BigLine { candle: i, x: bar.x, end_x, y, volume, color, counter, fresh });
                        let label = if side == 0 {
                            format!("■ Big volume {} both sides", volume_text(volume, price))
                        } else {
                            format!(
                                "{} Big {}{} {}",
                                if is_buy { "▲" } else { "▼" },
                                if is_buy { "buy" } else { "sell" },
                                match (counter, is_buy) {
                                    (true, true) => " vs selling",
                                    (true, false) => " vs buying",
                                    _ => "",
                                },
                                volume_text(volume, price)
                            )
                        };
                        let dot = iced::Rectangle::new(Point::new(bar.x - 6.0, y - 6.0), Size::new(12.0, 12.0));
                        register_area(&label, dot);
                        if (fresh || counter) && volume >= largest {
                            // "vs selling" is in the mouse-over: the ring marks it on the chart
                            let short = label.replace(" vs selling", "").replace(" vs buying", "");
                            let below = if side == 0 { price < (bar.high + bar.low) * 0.5 } else { side > 0 };
                            let end = y_of(if below { bar.low } else { bar.high });
                            name(bar.x, end, below, super::sync::candle_label(&short), color, if counter { 0 } else { 2 });
                        }
                        dump(format!("{tf_ms} {} big {price}", bar.time), || {
                            let p: Vec<String> = before.iter().map(|b| format!("[O{:.2} C{:.2} d{:.0}]", b.open, b.close, b.delta())).collect();
                            format!(
                                "{} t={} {label} @{price:.2} cell sell{s:.0} x buy{b:.0} avg_cell{avg_cell:.1} (x{:.1}) bar O{:.2} C{:.2} before {}",
                                tf_label(tf_ms), bar.time, volume / avg_cell, bar.open, bar.close, p.join(" ")
                            )
                        });
                        seen.push((3, i, label, price, side));
                    }
                }
            }

            // big orders at neighbouring prices ran together into a thick band: where they touch
            // on the screen the largest stands for them (zoomed in they come apart)
            for (big, line) in big_lines(bigs) {
                let radius = if big.counter { 4.5 } else { 3.0 };
                if line {
                    frame.stroke(
                        &canvas::Path::line(Point::new(big.x, big.y), Point::new(big.end_x, big.y)),
                        canvas::Stroke::default()
                            .with_color(BIG_LINE.scale_alpha(if big.fresh { 0.42 } else { 0.2 }))
                            .with_width(if big.counter && big.fresh { 1.4 } else { 1.0 }),
                    );
                }
                frame.fill(&canvas::Path::circle(Point::new(big.x, big.y), radius), big.color.scale_alpha(0.85));
            }

            // unfinished auctions of this timeframe and every higher one built from its candles
            // (a 1 minute chart shows 1m, 5m, 15m, 1h...; a 5 minute chart 5m and up): one line
            // per price, named with its timeframes, thicker for the bigger ones, while price has
            // not traded back through it
            if show_unfinished {
                // (price, at the high, timeframe rank, start x, last chart candle of it)
                let mut found: Vec<(f64, bool, usize, f32, usize)> = Vec::new();
                for (rank, (_, merged)) in frames.iter().enumerate() {
                    let side = if rank == 0 { 3 } else { 2 };
                    let recent = &merged[merged.len().saturating_sub(50)..];
                    let cells: Vec<f64> = recent.iter().flat_map(|m| m.0.cells.iter().map(|c| c.1 + c.2)).collect();
                    if cells.is_empty() {
                        continue;
                    }
                    let frame_avg = cells.iter().sum::<f64>() / cells.len() as f64;
                    for j in side..merged.len().saturating_sub(side) {
                        let (m, first, last_i) = (&merged[j].0, merged[j].1, merged[j].2);
                        if m.cells.len() < 3 || last_i + 1 >= bars.len() {
                            continue;
                        }
                        let around = &merged[j - side..=j + side];
                        let min_side = 0.1 * frame_avg;
                        let (top_price, top_b, top_s) = m.cells[m.cells.len() - 1];
                        let (bottom_price, bottom_b, bottom_s) = m.cells[0];
                        let is_high = around.iter().all(|o| o.0.high <= m.high);
                        let is_low = around.iter().all(|o| o.0.low >= m.low);
                        for (swing, price, b, s, high) in
                            [(is_high, top_price, top_b, top_s, true), (is_low, bottom_price, bottom_b, bottom_s, false)]
                        {
                            if !swing || b < min_side || s < min_side {
                                continue;
                            }
                            // still unfinished: no later chart candle came back to it (touching the
                            // candle's own extreme is enough, as ATAS)
                            let level = if high { m.high } else { m.low };
                            if bars[last_i + 1..].iter().any(|c| if high { c.high >= level } else { c.low <= level }) {
                                continue;
                            }
                            let _ = price;
                            found.push((price, high, rank, bars[first].x, last_i));
                        }
                    }
                }
                // one line per price: every timeframe that left it unfinished
                found.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.2.cmp(&b.2)));
                let mut groups: Vec<(f64, bool, Vec<usize>, f32, usize)> = Vec::new();
                for (price, high, rank, x, last_i) in found {
                    match groups.iter_mut().find(|g| g.1 == high && (g.0 - price).abs() < 1e-9) {
                        Some(g) => {
                            if !g.2.contains(&rank) {
                                g.2.push(rank);
                            }
                            g.3 = g.3.min(x);
                            g.4 = g.4.max(last_i);
                        }
                        None => groups.push((price, high, vec![rank], x, last_i)),
                    }
                }
                for (price, high, ranks, x, last_i) in groups {
                    let y = y_of(price);
                    let top_rank = ranks.iter().copied().max().unwrap_or(0);
                    frame.stroke(
                        &canvas::Path::line(Point::new(x, y), Point::new(plot.x + plot.width, y)),
                        canvas::Stroke::default()
                            .with_color(ua_color.scale_alpha(0.6 + 0.1 * top_rank as f32))
                            .with_width(1.0 + 0.25 * top_rank.min(4) as f32),
                    );
                    let names: Vec<String> = ranks.iter().map(|r| tf_label(frames[*r].0)).collect();
                    let label = format!(
                        "◇ Unfinished {} {} {price:.2}",
                        if high { "high" } else { "low" },
                        names.join("·")
                    );
                    register_area(&label, iced::Rectangle::new(Point::new(x, y - 4.0), Size::new((plot.x + plot.width - x).max(0.0), 8.0)));
                    level(price, label.clone(), ua_color);
                    seen.push((4, last_i, label, price, 0));
                }
            }

            let mut notes = Vec::new();
            // the latest of each: where it happened and how long ago
            for (cat, name) in ["Absorption", "Sellers", "Buyers", "Big order", "Unfinished"].iter().enumerate() {
                if let Some((_, i, label, price, dir)) = seen.iter().rev().find(|e| e.0 as usize == cat) {
                    let ago = bars.len() - 1 - i;
                    let color = match *dir {
                        d if d > 0 => buy,
                        d if d < 0 => sell,
                        _ => ua_color,
                    };
                    notes.push((
                        if cat == 4 {
                            format!("{name}: {label} · {ago} bars ago")
                        } else {
                            format!("{name}: {label} @ {price:.2} · {ago} bars ago")
                        },
                        color,
                        if ago <= 5 { *dir } else { 0 },
                    ));
                }
            }
            if show_divergence {
                notes.extend(paint_divergence(frame, scene, &bars, first_visible, last, show_labels.then_some(label_size)));
            }
            if show_book {
                notes.extend(self.paint_book_behaviour(frame, scene, &bars, first_visible, tf_ms, show_labels.then_some(label_size)));
            }
            marks.notes = notes;
        });
        None
    }

    /// The summary, from closed candles only (it changes when a candle closes, not on every
    /// trade): one row per timeframe (the chart's and the higher ones built from its candles),
    /// the latest book and divergence reads, and the pressure now. Three sizes, switched by the
    /// button in its corner: full (with a short legend), compact (pressure only), hidden (tab).
    /// Returns the button's rectangle for the click.
    #[allow(clippy::too_many_arguments)]
    fn paint_order_flow_panel(
        &self,
        frame: &mut painting::PaintInputs,
        scene: &Scene,
        frames: &[(u64, Merged)],
        lookback: usize,
        thresholds: &Thresholds,
        notes: Vec<(String, iced::Color, i8)>,
    ) -> Option<(iced::Rectangle, iced::Rectangle)> {
        // the panel is solid whatever the indicator's opacity: see-through, the marks behind it
        // print through its text
        let _solid = painting::AlphaScope::new(1.0);
        painting::set_dim(false);
        let plot = *scene.primary_plot();
        let mode = panel_mode();
        let left = plot.x + 8.0;
        // under the legend: the ticker row, the footprint row and one row per indicator
        let legend_rows = 2 + self.indicator_instances.instances().len();
        let top = (plot.y
            + super::PANEL_TITLE_TOP_PAD
            + legend_rows as f32 * super::TICKER_LEGEND_ROW_H
            + 10.0)
            .max(plot.y + 64.0);
        let neutral = iced::Color::from_rgb8(200, 200, 210);
        let header =
            |frame: &mut painting::PaintInputs, width: f32, label: &str| -> iced::Rectangle {
                let button = iced::Rectangle::new(
                    Point::new(left + width - 26.0, top + 1.0),
                    Size::new(24.0, 16.0),
                );
                frame.fill(
                    &canvas::Path::rectangle(button.position(), button.size()),
                    iced::Color::from_rgba8(255, 255, 255, 0.08),
                );
                frame.fill_text(canvas::Text {
                    content: label.to_string(),
                    position: button.center(),
                    color: neutral,
                    size: 10.0.into(),
                    align_x: iced::Alignment::Center.into(),
                    align_y: iced::Alignment::Center.into(),
                    font: style::MONO,
                    ..Default::default()
                });
                button
            };

        let up = self.input_color(ID, "buy_color", iced::Color::from_rgb8(60, 200, 130));
        let down = self.input_color(ID, "sell_color", iced::Color::from_rgb8(240, 90, 90));
        let color_of = |dir: i8| match dir {
            d if d > 0 => up,
            d if d < 0 => down,
            _ => neutral,
        };
        let mut rows: Vec<(String, iced::Color)> = Vec::new();
        let mut score = 0.0_f64;
        let mut reason: Option<&'static str> = None;

        for (fi, (frame_ms, merged)) in frames.iter().take(5).enumerate() {
            let frame_ms = *frame_ms;
            // the newest of the closed candles are enough: their averages and the swings behind
            let merged: Vec<Bar> = merged[merged.len().saturating_sub(50 + lookback)..]
                .iter()
                .map(|m| m.0.clone())
                .collect();
            if merged.len() < 3 {
                continue;
            }
            let recent = &merged[merged.len().saturating_sub(50)..];
            let cells: Vec<f64> = recent
                .iter()
                .flat_map(|b| b.cells.iter().map(|c| c.1 + c.2))
                .collect();
            let t = Thresholds {
                abs_mult: thresholds.abs_mult,
                min_volume: thresholds.min_volume,
                avg_cell: if cells.is_empty() {
                    0.0
                } else {
                    cells.iter().sum::<f64>() / cells.len() as f64
                },
                avg_volume: recent.iter().map(Bar::volume).sum::<f64>() / recent.len() as f64,
            };
            let n = merged.len();
            // who pushed in the last two closed candles together (steadier than one)
            let (buy, sell) = merged[n - 2..]
                .iter()
                .fold((0.0, 0.0), |a, b| (a.0 + b.buy, a.1 + b.sell));
            let share = if buy + sell > 0.0 {
                (buy - sell) / (buy + sell)
            } else {
                0.0
            };
            let flow_dir: i8 = if share > 0.1 {
                1
            } else if share < -0.1 {
                -1
            } else {
                0
            };
            let flow = match flow_dir {
                1 => "Buyers in control",
                -1 => "Sellers in control",
                _ => "Balanced",
            };
            let mut latest_event = None;
            for i in (n.saturating_sub(3)..n).rev() {
                let prior = &merged[i.saturating_sub(lookback)..i];
                if let Some(e) = read(&merged[i], prior, &t).into_iter().next() {
                    latest_event = Some((e, n - 1 - i));
                    break;
                }
            }
            // weight: the chart timeframe counts most, events more than flow
            let weight = 1.0 / (1.0 + fi as f64 * 0.5);
            score += weight * f64::from(flow_dir) * 0.5;
            let behaviour = match latest_event {
                Some((e, ago)) => {
                    score += weight * f64::from(e.dir());
                    if fi == 0 && reason.is_none() {
                        reason = Some(e.text());
                    }
                    let when = if ago == 0 {
                        "last bar".to_string()
                    } else {
                        format!("{} bars ago", ago + 1)
                    };
                    format!(" · {} {} ({when})", arrow(e.dir()), e.text())
                }
                None => String::new(),
            };
            rows.push((
                format!(
                    "{:>3} {} {flow}{behaviour}",
                    tf_label(frame_ms),
                    arrow(flow_dir)
                ),
                color_of(flow_dir),
            ));
        }
        let mut latest_rows: Vec<(String, iced::Color)> = Vec::new();
        for (text, color, dir) in notes {
            score += 0.7 * f64::from(dir);
            latest_rows.push((text, color));
        }
        let (now_dir, now) = if score >= 1.0 {
            (1, "Buyers stronger")
        } else if score <= -1.0 {
            (-1, "Sellers stronger")
        } else {
            (0, "Balanced")
        };
        let now_line = match reason {
            Some(r) if now_dir != 0 => format!("NOW {} {now}: {r}", arrow(now_dir)),
            _ => format!("NOW {} {now}", arrow(now_dir)),
        };

        let mut lines: Vec<(String, iced::Color)> = vec![(now_line, color_of(now_dir))];
        if !latest_rows.is_empty() {
            lines.push(("LATEST".to_string(), neutral.scale_alpha(0.6)));
            lines.extend(latest_rows);
        }
        if !rows.is_empty() {
            lines.push(("TIMEFRAMES".to_string(), neutral.scale_alpha(0.6)));
            lines.extend(rows);
        }
        // a narrow box: long lines wrap onto the next line instead of widening it
        const MAX_CHARS: usize = 44;
        let mut wrapped: Vec<(String, iced::Color)> = Vec::new();
        for (content, color) in lines {
            let mut line = String::new();
            for word in content.split(' ') {
                if !line.is_empty() && line.chars().count() + 1 + word.chars().count() > MAX_CHARS {
                    wrapped.push((std::mem::take(&mut line), color));
                    line.push_str("    ");
                }
                if !line.is_empty() && !line.ends_with("    ") {
                    line.push(' ');
                }
                line.push_str(word);
            }
            wrapped.push((line, color));
        }
        let lines = wrapped;
        let row_h = 14.0;
        let width = lines
            .iter()
            .map(|r| r.0.chars().count())
            .max()
            .unwrap_or(0)
            .max(22) as f32
            * 6.9
            + 44.0;
        let width = width.min(plot.width - 16.0);
        let height = lines.len() as f32 * row_h + 24.0;
        // many lines over the candles: unreadable without a backing
        frame.fill(
            &canvas::Path::rounded_rectangle(
                Point::new(left, top),
                Size::new(width, height),
                4.0.into(),
            ),
            iced::Color::from_rgba8(14, 16, 22, 0.88),
        );
        frame.fill_text(canvas::Text {
            content: "ORDER FLOW".to_string(),
            position: Point::new(left + 8.0, top + 9.0),
            color: neutral.scale_alpha(0.6),
            size: 9.5.into(),
            align_y: iced::Alignment::Center.into(),
            font: style::MONO,
            ..Default::default()
        });
        for (i, (content, color)) in lines.into_iter().enumerate() {
            frame.fill_text(canvas::Text {
                content,
                position: Point::new(left + 8.0, top + 24.0 + row_h * (i as f32 + 0.5)),
                color,
                size: if i == 0 { 10.5.into() } else { 9.5.into() },
                align_y: iced::Alignment::Center.into(),
                font: style::MONO,
                ..Default::default()
            });
        }
        let mut panel = iced::Rectangle::new(Point::new(left, top), Size::new(width, height));
        let button = header(
            frame,
            width,
            if mode == PanelMode::Full { "×" } else { "?" },
        );
        if mode == PanelMode::Full {
            let glossary = paint_glossary(frame, Point::new(left, top + height + 6.0), plot);
            panel = panel.union(&glossary);
        }
        Some((button, panel))
    }
}

fn arrow(dir: i8) -> &'static str {
    match dir {
        d if d > 0 => "▲",
        d if d < 0 => "▼",
        _ => "■",
    }
}

/// The summary panel's size, the same on every chart, kept in the data folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelMode {
    Full,
    Compact,
}

static PANEL: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(u8::MAX);
const PANEL_FILE: &str = "order-flow-panel";

fn panel_mode() -> PanelMode {
    let mut v = PANEL.load(std::sync::atomic::Ordering::Relaxed);
    if v == u8::MAX {
        v = std::fs::read_to_string(data::data_path(Some(PANEL_FILE)))
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0);
        PANEL.store(v, std::sync::atomic::Ordering::Relaxed);
    }
    if v == 1 {
        PanelMode::Full
    } else {
        PanelMode::Compact
    }
}

/// The panel's "?" button: opens / closes the glossary.
pub fn cycle_panel() {
    let next = match panel_mode() {
        PanelMode::Full => 0u8,
        _ => 1,
    };
    PANEL.store(next, std::sync::atomic::Ordering::Relaxed);
    let _ = std::fs::write(data::data_path(Some(PANEL_FILE)), next.to_string());
    super::sync::bump();
}

/// Delta divergence at swing points: price makes a higher high (lower low) while the cumulative
/// delta (aggressive buys minus sells) makes a lower high (higher low): the push is not backed
/// by aggression. Swing points are confirmed 3 candles later, so the newest is never guessed.
fn paint_divergence(
    frame: &mut painting::PaintInputs,
    scene: &Scene,
    bars: &[Bar],
    first_visible: usize,
    last: usize,
    label_size: Option<f32>,
) -> Vec<(String, iced::Color, i8)> {
    const SIDE: usize = 3;
    let mut notes = Vec::new();
    if last < first_visible + 2 * SIDE + 2 || bars.len() < 2 * SIDE + 2 {
        return notes;
    }
    let anchor = scene
        .primary
        .series_percent_anchors
        .first()
        .copied()
        .flatten();
    let y_of = |price: f64| scene.map_primary_plot_with_anchor_f32(price as f32, anchor);
    let mut cvd = Vec::with_capacity(bars.len());
    let mut sum = 0.0;
    for bar in bars {
        sum += bar.delta();
        cvd.push(sum);
    }
    let bear = iced::Color::from_rgb8(255, 140, 90);
    let bull = iced::Color::from_rgb8(90, 210, 160);
    let mut last_high: Option<usize> = None;
    let mut last_low: Option<usize> = None;
    let mut latest: Option<(usize, bool)> = None;
    let end = last.min(bars.len() - SIDE);
    for i in first_visible.max(SIDE)..end {
        let around = &bars[i - SIDE..=i + SIDE];
        let is_high = around.iter().all(|b| b.high <= bars[i].high);
        let is_low = around.iter().all(|b| b.low >= bars[i].low);
        for (pivot, high) in [(is_high, true), (is_low, false)] {
            if !pivot {
                continue;
            }
            let prev = if high { last_high } else { last_low };
            if let Some(j) = prev
                && i - j <= 60
            {
                let (pj, pi) = if high {
                    (bars[j].high, bars[i].high)
                } else {
                    (bars[j].low, bars[i].low)
                };
                let price_further = if high { pi > pj } else { pi < pj };
                // the delta must clearly disagree: by 5 % of the volume traded between the points
                // (10 % hid nearly every real one on 1m / 5m gold and bitcoin)
                let between: f64 = bars[j..=i].iter().map(Bar::volume).sum();
                let gap = cvd[i] - cvd[j];
                let delta_against = if high {
                    gap < -0.05 * between
                } else {
                    gap > 0.05 * between
                };
                dump(
                    format!("div {} {} {}", bars[i].time, bars[j].time, high),
                    || {
                        format!(
                            "pivot {} t={} vs t={} price {:.2}->{:.2} cvd {:.0}->{:.0} gap{gap:.0} between_vol{between:.0} need {:.0} => {}",
                            if high { "high" } else { "low" },
                            bars[i].time,
                            bars[j].time,
                            pj,
                            pi,
                            cvd[j],
                            cvd[i],
                            0.05 * between,
                            if price_further && delta_against {
                                "DIVERGENCE"
                            } else {
                                "no"
                            }
                        )
                    },
                );
                if price_further && delta_against {
                    let color = if high { bear } else { bull };
                    let (yj, yi) = (y_of(pj), y_of(pi));
                    let axis = scene.x.axis;
                    let crosses_gap =
                        matches!(axis, data::chart::kline::viewport::XAxis::Time { .. })
                            && axis
                                .unit_from_time(exchange::UnixMs::new(bars[i].time))
                                .abs_diff(axis.unit_from_time(exchange::UnixMs::new(bars[j].time)))
                                > (i - j) as u64;
                    if !crosses_gap {
                        frame.stroke(
                            &canvas::Path::line(
                                Point::new(bars[j].x, yj),
                                Point::new(bars[i].x, yi),
                            ),
                            canvas::Stroke::default().with_color(color).with_width(1.4),
                        );
                    }
                    let text = if high {
                        "▼ Delta divergence"
                    } else {
                        "▲ Delta divergence"
                    };
                    register_area(
                        text,
                        iced::Rectangle::new(
                            Point::new(bars[i].x - 6.0, yi - 6.0),
                            Size::new(12.0, 12.0),
                        ),
                    );
                    if let Some(size) = label_size {
                        labels::ask(labels::Request {
                            x: bars[i].x,
                            y: yi,
                            below: !high,
                            text: super::sync::candle_label(text),
                            color,
                            size,
                            reach: labels::FAR,
                            rank: 2,
                        });
                    }
                    latest = Some((i, high));
                }
            }
            if high {
                last_high = Some(i);
            } else {
                last_low = Some(i);
            }
        }
    }
    if let Some((i, high)) = latest {
        let ago = bars.len() - 1 - i;
        notes.push((
            format!(
                "Δ    {} {} ({} bars ago)",
                if high { "▼" } else { "▲" },
                if high {
                    "Bearish delta divergence (higher high, weaker delta)"
                } else {
                    "Bullish delta divergence (lower low, weaker delta)"
                },
                ago + 1
            ),
            if high { bear } else { bull },
            if high { -1 } else { 1 },
        ));
    }
    notes
}

impl KlineWidget<'_> {
    /// What the big resting orders did, from the book recorded every 3 s (DOM Levels) against
    /// the trades at their price:
    /// - ICEBERG: more traded at a wall's price while it stood than the wall ever showed, and it
    ///   is still there: hidden size kept refilling it.
    /// - PULLED: a wall that left when the price came within reach, without being traded through
    ///   (less than a third of it traded): it was not meant to be filled.
    ///
    /// Binance perpetuals (and the gold CFD from XAUUSDT); the book is only known since the chart
    /// asked for it.
    fn paint_book_behaviour(
        &self,
        frame: &mut painting::PaintInputs,
        scene: &Scene,
        bars: &[Bar],
        first_visible: usize,
        tf_ms: u64,
        label_size: Option<f32>,
    ) -> Vec<(String, iced::Color, i8)> {
        let mut notes = Vec::new();
        let Some(series) = self.series.first() else {
            return notes;
        };
        let ticker = series.ticker_info.ticker;
        if ticker.exchange != exchange::adapter::Exchange::BinanceLinear
            || bars.len() <= first_visible
        {
            return notes;
        }
        // big-order levels are shifted, not scaled: none on the US100 CFD
        if exchange::adapter::convert_us100::is_convert(&ticker) {
            return notes;
        }
        let is_convert = exchange::adapter::convert::is_convert(&ticker);
        let symbol = if is_convert {
            "XAUUSDT".to_string()
        } else {
            ticker.to_string()
        };
        let shift = if is_convert {
            exchange::adapter::convert::offset()
        } else {
            0.0
        };
        let from = bars[first_visible].time;
        let now = bars.last().map_or(0, |b| b.time + tf_ms);
        // asking for the levels keeps the book polled for this market (without the DOM Levels
        // indicator nothing recorded it, so icebergs and spoofs never showed)
        let _ = crate::dom_levels::levels(&symbol);
        let runs = crate::dom_levels::runs(&symbol, from, now);
        // the book is in coins; the footprint in the quote currency when Settings asks for it
        let in_quote = exchange::unit::qty::volume_size_unit() == exchange::SizeUnit::Quote;
        if runs.is_empty() {
            return notes;
        }
        // the price step of the footprint cells
        let step = bars
            .iter()
            .rev()
            .take(50)
            .flat_map(|b| b.cells.windows(2).map(|w| w[1].0 - w[0].0))
            .filter(|d| *d > 0.0)
            .fold(f64::MAX, f64::min);
        if step == f64::MAX {
            return notes;
        }
        let anchor = scene
            .primary
            .series_percent_anchors
            .first()
            .copied()
            .flatten();
        let y_of = |price: f64| scene.map_primary_plot_with_anchor_f32(price as f32, anchor);
        let bar_at = |t: u64| bars.iter().rposition(|b| b.time <= t);
        let iceberg = iced::Color::from_rgb8(90, 200, 255);
        let pulled = iced::Color::from_rgb8(255, 200, 80);
        let lot = data::util::size_lot(&series.ticker_info.ticker);
        let abbr = |v: f64, price: f64| data::util::size_text(v, price, lot);
        let mut latest: Option<(u64, String, iced::Color, i8)> = None;
        let mut marks = 0;
        for run in runs.iter().rev() {
            if marks >= 12 {
                break;
            }
            let price = run.price + shift;
            let shown = if in_quote {
                run.qty * run.price
            } else {
                run.qty
            };
            let (Some(first), Some(last_bar)) = (bar_at(run.start), bar_at(run.end)) else {
                continue;
            };
            if first < first_visible || bars[first..=last_bar].iter().all(|b| b.cells.is_empty()) {
                continue;
            }
            // traded at the wall's price (one cell either side) while it stood
            let traded: f64 = bars[first..=last_bar]
                .iter()
                .flat_map(|b| b.cells.iter())
                .filter(|c| (c.0 - price).abs() <= step * 1.01)
                .map(|c| c.1 + c.2)
                .sum();
            // gone from the book: measured on the clock (`now` is the forming candle's end, up to
            // a whole candle ahead, which made every standing wall look pulled)
            let ended = run.end + 10_000 < exchange::clock::now_ms();
            let reached = bars[first..=last_bar]
                .iter()
                .any(|b| b.low <= price && b.high >= price);
            let near = bars[last_bar..(last_bar + 2).min(bars.len())]
                .iter()
                .any(|b| {
                    (if run.is_bid {
                        b.low - price
                    } else {
                        price - b.high
                    })
                    .abs()
                        <= 4.0 * step
                });
            // an iceberg bid holds the price up, an iceberg ask holds it down; a pulled bid takes
            // the support away, a pulled ask the resistance
            let event = if traded >= 1.5 * shown && run.end - run.start >= 15_000 && !ended {
                let (name, dir) = if run.is_bid {
                    ("Iceberg bid", 1)
                } else {
                    ("Iceberg ask", -1)
                };
                Some((
                    name,
                    iceberg,
                    format!(
                        "traded {} vs {} shown",
                        abbr(traded, price),
                        abbr(shown, price)
                    ),
                    dir,
                ))
            } else if ended
                && near
                && !reached
                && traded < shown / 3.0
                && run.end - run.start >= 9_000
            {
                let (name, dir) = if run.is_bid {
                    ("Bid pulled (spoof)", -1)
                } else {
                    ("Ask pulled (spoof)", 1)
                };
                Some((
                    name,
                    pulled,
                    format!("{} left before price got there", abbr(shown, price)),
                    dir,
                ))
            } else {
                None
            };
            dump(
                format!("book {} {} {}", run.price, run.start, run.end),
                || {
                    format!(
                        "book run {} @{price:.2} qty{:.1} shown{shown:.0} {}..{} ({}s) traded{traded:.1} ended{ended} near{near} reached{reached} => {}",
                        if run.is_bid { "bid" } else { "ask" },
                        run.qty,
                        run.start,
                        run.end,
                        (run.end - run.start) / 1000,
                        event.as_ref().map_or("none", |e| e.0)
                    )
                },
            );
            let Some((name, color, detail, dir)) = event else {
                continue;
            };
            let y = y_of(price);
            let (x0, x1) = (bars[first].x, bars[last_bar].x);
            frame.stroke(
                &canvas::Path::line(Point::new(x0, y), Point::new(x1.max(x0 + 6.0), y)),
                canvas::Stroke::default().with_color(color).with_width(1.4),
            );
            let content = format!("{} {name} {price:.2}", arrow(dir));
            register_area(
                &content,
                iced::Rectangle::new(
                    Point::new(x0 - 3.0, y - 5.0),
                    Size::new((x1 - x0).max(6.0) + 6.0, 10.0),
                ),
            );
            if let Some(size) = label_size {
                let bar = &bars[last_bar];
                labels::ask(labels::Request {
                    x: bar.x,
                    y: y_of(if run.is_bid {
                        bar.low.min(price)
                    } else {
                        bar.high.max(price)
                    }),
                    below: run.is_bid,
                    text: content,
                    color,
                    size,
                    reach: labels::FAR,
                    rank: 1,
                });
            }
            marks += 1;
            if latest.as_ref().is_none_or(|l| run.end > l.0) {
                latest = Some((
                    run.end,
                    format!("Book {} {name} at {price:.2} ({detail})", arrow(dir)),
                    color,
                    dir,
                ));
            }
        }
        if let Some((_, text, color, dir)) = latest {
            notes.push((text, color, dir));
        }
        notes
    }
}

/// Every tag the indicator draws, with what it means in plain words: shown when the mouse is
/// over a tag, and as the key of the summary panel (only the ones on screen).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Term {
    AbsHigh,
    AbsLow,
    ExhaustHigh,
    ExhaustLow,
    SlowBuy,
    SlowSell,
    BigBuyCounter,
    BigSellCounter,
    DeltaBuy,
    DeltaSell,
    RunUp,
    RunDown,
    SweepHigh,
    SweepLow,
    BigBuy,
    BigSell,
    BigBoth,
    UaHigh,
    UaLow,
    Poc,
    Hvn,
    DivBear,
    DivBull,
    IcebergBid,
    IcebergAsk,
    PulledBid,
    PulledAsk,
}

impl Term {
    /// The term as a tag reads (arrow first when it has one).
    fn of(tag: &str) -> Option<Term> {
        let up = tag.starts_with('▲');
        Some(if tag.contains("Sellers absorbing") {
            Term::AbsHigh
        } else if tag.contains("Buyers absorbing") {
            Term::AbsLow
        } else if tag.contains("Buying stopped · fake break") {
            Term::SweepHigh
        } else if tag.contains("Selling stopped · fake break") {
            Term::SweepLow
        } else if tag.contains("Buying stopped") {
            Term::ExhaustHigh
        } else if tag.contains("Selling stopped") {
            Term::ExhaustLow
        } else if tag.contains("Buying slowing") {
            Term::SlowBuy
        } else if tag.contains("Selling slowing") {
            Term::SlowSell
        } else if tag.contains("Breakout") {
            Term::RunUp
        } else if tag.contains("Breakdown") {
            Term::RunDown
        } else if tag.contains("Big buy vs") {
            Term::BigBuyCounter
        } else if tag.contains("Big sell vs") {
            Term::BigSellCounter
        } else if tag.contains("Big buy") {
            Term::BigBuy
        } else if tag.contains("Big sell") {
            Term::BigSell
        } else if tag.contains("Big volume") {
            Term::BigBoth
        } else if tag.contains("Unfinished high") {
            Term::UaHigh
        } else if tag.contains("Unfinished low") {
            Term::UaLow
        } else if tag.starts_with("POC") {
            Term::Poc
        } else if tag.starts_with("High volume") {
            Term::Hvn
        } else if tag.contains("Delta divergence") {
            if up { Term::DivBull } else { Term::DivBear }
        } else if tag.contains("Delta +") {
            Term::DeltaBuy
        } else if tag.contains("Delta -") {
            Term::DeltaSell
        } else if tag.contains("Iceberg bid") {
            Term::IcebergBid
        } else if tag.contains("Iceberg ask") {
            Term::IcebergAsk
        } else if tag.contains("Bid pulled") {
            Term::PulledBid
        } else if tag.contains("Ask pulled") {
            Term::PulledAsk
        } else {
            return None;
        })
    }

    /// (name, what happened, what it usually means, direction)
    fn info(self) -> (&'static str, &'static str, &'static str, i8) {
        match self {
            Term::AbsHigh => (
                "Sellers absorbing (at the high)",
                "Buyers hit the high hard, but price did not go higher.",
                "Sell orders are soaking up the buying: price is pushed but will not break.",
                -1,
            ),
            Term::AbsLow => (
                "Buyers absorbing (at the low)",
                "Sellers hit the low hard, but price did not go lower.",
                "Buy orders are soaking up the selling: price is pushed but will not break.",
                1,
            ),
            Term::ExhaustHigh => (
                "Buying stopped",
                "After strong buying candles, the new high was made with sellers in control.",
                "The buying has stopped here.",
                -1,
            ),
            Term::ExhaustLow => (
                "Selling stopped",
                "After strong selling candles, the new low was made with buyers in control.",
                "The selling has stopped here.",
                1,
            ),
            Term::SlowBuy => (
                "Buying slowing",
                "Price still makes higher highs, but each push has less buying.",
                "The buying is starting to stop: watch for absorption at the high.",
                -1,
            ),
            Term::SlowSell => (
                "Selling slowing",
                "Price still makes lower lows, but each push has less selling.",
                "The selling is starting to stop: watch for absorption at the low.",
                1,
            ),
            Term::BigBuyCounter => (
                "Big buy against the selling",
                "A huge buy hit one price while the market was falling into it.",
                "A large buyer is stepping in against the sellers.",
                1,
            ),
            Term::BigSellCounter => (
                "Big sell against the buying",
                "A huge sell hit one price while the market was rising into it.",
                "A large seller is stepping in against the buyers.",
                -1,
            ),
            Term::DeltaBuy => (
                "Delta cluster (buyers)",
                "Aggressive buying piled up at this price more than anywhere on screen.",
                "Buyers fought hardest here: often support.",
                1,
            ),
            Term::DeltaSell => (
                "Delta cluster (sellers)",
                "Aggressive selling piled up at this price more than anywhere on screen.",
                "Sellers fought hardest here: often resistance.",
                -1,
            ),
            Term::RunUp => (
                "Breakout",
                "Price broke the last swing high with a burst of buying and closed above it.",
                "The orders waiting above were filled and the break held.",
                1,
            ),
            Term::RunDown => (
                "Breakdown",
                "Price broke the last swing low with a burst of selling and closed below it.",
                "The orders waiting below were filled and the break held.",
                -1,
            ),
            Term::SweepHigh => (
                "Buying stopped (fake break)",
                "Price poked above the last swing high, took the stops, then closed back below.",
                "A failed breakout: buyers were trapped above.",
                -1,
            ),
            Term::SweepLow => (
                "Selling stopped (fake break)",
                "Price poked below the last swing low, took the stops, then closed back above.",
                "A failed breakdown: sellers were trapped below.",
                1,
            ),
            Term::BigBuy => (
                "Big buy",
                "One price traded many times the usual volume, mostly aggressive buyers.",
                "A large player bought here. The line stays until price trades back through it.",
                1,
            ),
            Term::BigSell => (
                "Big sell",
                "One price traded many times the usual volume, mostly aggressive sellers.",
                "A large player sold here. The line stays until price trades back through it.",
                -1,
            ),
            Term::BigBoth => (
                "Big volume (both sides)",
                "One price traded many times the usual volume, buyers and sellers about even.",
                "A fight at this price: big players on both sides. Price often reacts here again.",
                0,
            ),
            Term::UaHigh => (
                "Unfinished auction (high)",
                "Buyers and sellers were both still trading at the very top of the swing.",
                "The auction did not finish there: price often comes back to this level.",
                0,
            ),
            Term::UaLow => (
                "Unfinished auction (low)",
                "Buyers and sellers were both still trading at the very bottom of the swing.",
                "The auction did not finish there: price often comes back to this level.",
                0,
            ),
            Term::Poc => (
                "POC (point of control)",
                "The price with the most volume traded on screen.",
                "Fair value: price is often pulled back to it.",
                0,
            ),
            Term::Hvn => (
                "High volume area (HVN)",
                "A price area where a lot of volume traded.",
                "An area of acceptance: price tends to slow down or range here.",
                0,
            ),
            Term::DivBear => (
                "Delta divergence (bearish)",
                "Price made a higher high, but the buying (cumulative delta) was weaker.",
                "The up move is running out of buyers.",
                -1,
            ),
            Term::DivBull => (
                "Delta divergence (bullish)",
                "Price made a lower low, but the selling (cumulative delta) was weaker.",
                "The down move is running out of sellers.",
                1,
            ),
            Term::IcebergBid => (
                "Iceberg (bid)",
                "More was sold into this bid than it ever showed, and it is still there.",
                "A hidden buyer keeps refilling: real support.",
                1,
            ),
            Term::IcebergAsk => (
                "Iceberg (ask)",
                "More was bought from this offer than it ever showed, and it is still there.",
                "A hidden seller keeps refilling: real resistance.",
                -1,
            ),
            Term::PulledBid => (
                "Bid pulled (spoof)",
                "A big bid in the order book was removed before price reached it.",
                "Fake support: it was not meant to be filled.",
                -1,
            ),
            Term::PulledAsk => (
                "Ask pulled (spoof)",
                "A big offer in the order book was removed before price reached it.",
                "Fake resistance: it was not meant to be filled.",
                1,
            ),
        }
    }
}

thread_local! {
    /// The tags painted in this pass: (box, term), for the mouse-over and the panel key.
    static HITS: std::cell::RefCell<Vec<(iced::Rectangle, Term)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The explanation of the tag under the mouse, in a box next to it.
pub(super) fn paint_tooltip(frame: &mut painting::PaintInputs, scene: &Scene) {
    let Some(cursor) = scene.interaction.cursor else {
        return;
    };
    let at = Point::new(cursor.x_plot, cursor.y_plot);
    let Some(term) = HITS.with(|h| {
        h.borrow()
            .iter()
            .find(|(r, _)| r.expand(3.0).contains(at))
            .map(|(_, t)| *t)
    }) else {
        return;
    };
    let (name, what, means, dir) = term.info();
    let color = match dir {
        d if d > 0 => iced::Color::from_rgb8(60, 200, 130),
        d if d < 0 => iced::Color::from_rgb8(240, 90, 90),
        _ => iced::Color::from_rgb8(240, 200, 90),
    };
    let lines = [
        (format!("{} {name}", arrow(dir)), color, 11.0),
        (
            what.to_string(),
            iced::Color::from_rgb8(225, 225, 232),
            10.0,
        ),
        (
            format!("Means: {means}"),
            iced::Color::from_rgb8(180, 180, 190),
            10.0,
        ),
    ];
    let width = lines.iter().map(|l| l.0.chars().count()).max().unwrap_or(0) as f32 * 6.2 + 20.0;
    let height = 16.0 * lines.len() as f32 + 10.0;
    let plot = *scene.primary_plot();
    // next to the mouse, kept inside the chart
    let x = (at.x + 14.0)
        .min(plot.x + plot.width - width - 4.0)
        .max(plot.x + 4.0);
    let y = (at.y - height - 10.0).max(plot.y + 4.0);
    frame.fill(
        &canvas::Path::rounded_rectangle(Point::new(x, y), Size::new(width, height), 5.0.into()),
        iced::Color::from_rgba8(20, 22, 30, 0.97),
    );
    frame.stroke(
        &canvas::Path::rounded_rectangle(Point::new(x, y), Size::new(width, height), 5.0.into()),
        canvas::Stroke::default()
            .with_color(color.scale_alpha(0.7))
            .with_width(1.0),
    );
    for (i, (content, c, size)) in lines.into_iter().enumerate() {
        frame.fill_text(canvas::Text {
            content,
            position: Point::new(x + 10.0, y + 13.0 + 16.0 * i as f32),
            color: c,
            size: size.into(),
            align_y: iced::Alignment::Center.into(),
            font: style::MONO,
            ..Default::default()
        });
    }
}

/// The volume of `bars` by price, price ascending.
fn by_price(bars: &[Bar], value: impl Fn(f64, f64) -> f64) -> Vec<(f64, f64)> {
    let mut at: std::collections::HashMap<u64, f64> = std::collections::HashMap::new();
    for &(price, buy, sell) in bars.iter().flat_map(|b| b.cells.iter()) {
        *at.entry(price.to_bits()).or_default() += value(buy, sell);
    }
    let mut out: Vec<(f64, f64)> = at
        .into_iter()
        .map(|(price, v)| (f64::from_bits(price), v))
        .collect();
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    out
}

/// Remembers an area (an event's line and dot) for the mouse-over.
fn register_area(content: &str, rect: iced::Rectangle) {
    if let Some(term) = Term::of(content) {
        HITS.with(|h| h.borrow_mut().push((rect, term)));
    }
}

/// What every tag means, opened with the panel's "?" button.
fn paint_glossary(
    frame: &mut painting::PaintInputs,
    at: Point,
    plot: iced::Rectangle,
) -> iced::Rectangle {
    let up = iced::Color::from_rgb8(60, 200, 130);
    let down = iced::Color::from_rgb8(240, 90, 90);
    let other = iced::Color::from_rgb8(200, 160, 255);
    let text_color = iced::Color::from_rgb8(215, 215, 222);
    let gold = iced::Color::from_rgb8(240, 200, 90);
    let rows: [(&str, iced::Color, &str); 16] = [
        (
            "▲ Buyers absorbing",
            up,
            "Sellers hit the low hard, price did not break: buyers soak it up",
        ),
        (
            "▼ Sellers absorbing",
            down,
            "Buyers hit the high hard, price did not break: sellers soak it up",
        ),
        (
            "▲ Selling slowing",
            up,
            "Lower lows, but less and less selling: sellers starting to stop",
        ),
        (
            "▼ Buying slowing",
            down,
            "Higher highs, but less and less buying: buyers starting to stop",
        ),
        (
            "▲ Selling stopped",
            up,
            "Strong selling, then buyers took over at the low (or a fake break)",
        ),
        (
            "▼ Buying stopped",
            down,
            "Strong buying, then sellers took over at the high (or a fake break)",
        ),
        (
            "▲ Big buy / ▼ Big sell",
            text_color,
            "A huge order at one price (the big bubble), line until crossed",
        ),
        (
            "   ... vs selling / buying",
            text_color,
            "That big order went AGAINST the move: a large player steps in",
        ),
        (
            "■ Big volume",
            gold,
            "A huge amount at one price, both sides about even: a fight there",
        ),
        (
            "▲▼ Delta cluster",
            text_color,
            "The price where one side's aggression piled up most on screen",
        ),
        (
            "◇ Unfinished",
            other,
            "The high / low was not finished: price often comes back to it",
        ),
        (
            "POC / High volume",
            gold,
            "Where most volume traded: price slows or ranges there",
        ),
        (
            "▲ Breakout / ▼ Breakdown",
            text_color,
            "Price broke a swing with a burst of orders and held",
        ),
        (
            "▲▼ Delta divergence",
            text_color,
            "New high / low, but less aggression behind it than the last one",
        ),
        (
            "Iceberg bid / ask",
            iced::Color::from_rgb8(90, 200, 255),
            "More traded at a book wall than it showed: hidden size refilling",
        ),
        (
            "Bid / Ask pulled",
            iced::Color::from_rgb8(255, 200, 80),
            "A big book order left as price came near: not meant to fill",
        ),
    ];
    let row_h = 14.0;
    let name_w: f32 = 31.0 * 6.0;
    let width = (name_w + 70.0 * 6.0 + 24.0).min(plot.width - 16.0);
    let height = rows.len() as f32 * row_h + 40.0;
    frame.fill(
        &canvas::Path::rounded_rectangle(at, Size::new(width, height), 4.0.into()),
        iced::Color::from_rgba8(14, 16, 22, 0.96),
    );
    let line =
        |frame: &mut painting::PaintInputs, x: f32, y: f32, content: String, color: iced::Color| {
            frame.fill_text(canvas::Text {
                content,
                position: Point::new(x, y),
                color,
                size: 9.5.into(),
                align_y: iced::Alignment::Center.into(),
                font: style::MONO,
                ..Default::default()
            });
        };
    line(
        frame,
        at.x + 8.0,
        at.y + 10.0,
        "WHAT THE TAGS MEAN".to_string(),
        text_color.scale_alpha(0.6),
    );
    for (i, (name, color, meaning)) in rows.iter().enumerate() {
        let y = at.y + 26.0 + row_h * i as f32;
        line(frame, at.x + 8.0, y, (*name).to_string(), *color);
        line(
            frame,
            at.x + 8.0 + name_w,
            y,
            (*meaning).to_string(),
            text_color,
        );
    }
    line(
        frame,
        at.x + 8.0,
        at.y + height - 9.0,
        "GREEN = the buyers' side · RED = the sellers' side · hover a label for details"
            .to_string(),
        text_color.scale_alpha(0.55),
    );
    iced::Rectangle::new(at, Size::new(width, height))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar(open: f64, high: f64, low: f64, close: f64, buy: f64, sell: f64) -> Bar {
        Bar {
            time: 0,
            x: 0.0,
            open,
            high,
            low,
            close,
            buy,
            sell,
            cells: Rc::new([]),
        }
    }

    /// Quiet candles between 100 and 110, the high (110) made `age` candles before the last.
    fn range(age: usize) -> Vec<Bar> {
        let mut bars: Vec<Bar> = (0..10)
            .map(|_| bar(104.0, 108.0, 100.0, 105.0, 50.0, 50.0))
            .collect();
        let at = bars.len() - age;
        bars[at].high = 110.0;
        bars
    }

    #[test]
    fn big_orders_that_touch_are_one_line() {
        let big = |candle: usize, y: f32, volume: f64| BigLine {
            candle,
            x: candle as f32 * 10.0,
            end_x: 500.0,
            y,
            volume,
            color: iced::Color::WHITE,
            counter: false,
            fresh: true,
        };
        let kept = big_lines(vec![
            big(1, 100.0, 5.0),
            big(1, 103.0, 9.0),
            big(1, 130.0, 4.0),
            big(4, 101.0, 6.0),
        ]);
        let got: Vec<_> = kept.iter().map(|(b, l)| (b.candle, b.y, *l)).collect();
        assert_eq!(got, [(1, 130.0, true), (4, 101.0, false), (1, 103.0, true)]);
    }

    fn t() -> Thresholds {
        Thresholds {
            abs_mult: 3.0,
            min_volume: 0.0,
            avg_cell: 0.0,
            avg_volume: 100.0,
        }
    }

    #[test]
    fn breakout_needs_an_old_swing_and_a_strong_close() {
        let strong = bar(108.0, 115.0, 107.0, 114.0, 160.0, 40.0);
        assert!(
            read(&strong, &range(5), &t())
                .iter()
                .any(|e| matches!(e, Event::Run { up: true, .. }))
        );
        // the high was the previous candle's: a trend going on, not a swing broken
        assert!(
            !read(&strong, &range(1), &t())
                .iter()
                .any(|e| matches!(e, Event::Run { .. }))
        );
        // closed just above the level but in the lower half of its range: neither
        let weak = bar(108.0, 120.0, 107.0, 110.5, 160.0, 40.0);
        assert!(
            read(&weak, &range(5), &t())
                .iter()
                .all(|e| !matches!(e, Event::Run { .. } | Event::Sweep { .. }))
        );
    }

    #[test]
    fn fake_break_closes_back_in_the_other_half() {
        let rejected = bar(108.0, 115.0, 105.0, 106.0, 160.0, 40.0);
        assert!(
            read(&rejected, &range(5), &t())
                .iter()
                .any(|e| matches!(e, Event::Sweep { high: true, .. }))
        );
        // back under the level but still in the upper part of the range: not a rejection
        let held = bar(105.0, 115.0, 100.0, 109.0, 160.0, 40.0);
        assert!(
            !read(&held, &range(5), &t())
                .iter()
                .any(|e| matches!(e, Event::Sweep { .. }))
        );
    }

    #[test]
    fn slowing_selling_needs_lower_lows_and_less_selling() {
        let mut prior: Vec<Bar> = (0..8)
            .map(|_| bar(104.0, 108.0, 100.0, 105.0, 50.0, 50.0))
            .collect();
        prior.push(bar(100.0, 101.0, 98.0, 98.5, 20.0, 120.0));
        prior.push(bar(98.5, 99.0, 97.0, 97.5, 30.0, 90.0));
        let last = bar(97.5, 98.0, 96.5, 97.8, 40.0, 60.0);
        let read_last = |l: &Bar| {
            read(
                l,
                &prior,
                &Thresholds {
                    abs_mult: 3.0,
                    min_volume: 0.0,
                    avg_cell: 0.0,
                    avg_volume: 1000.0,
                },
            )
        };
        assert!(
            read_last(&last)
                .iter()
                .any(|e| matches!(e, Event::Slowing { selling: true }))
        );
        // as much selling as before: not slowing
        let strong = bar(97.5, 98.0, 96.5, 96.6, 10.0, 110.0);
        assert!(
            !read_last(&strong)
                .iter()
                .any(|e| matches!(e, Event::Slowing { .. }))
        );
    }
}
