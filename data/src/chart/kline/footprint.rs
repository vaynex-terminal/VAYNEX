use super::levels::Levels;
use super::poc::{NPoc, PointOfControl};
use exchange::{
    Trade, UnixMs,
    unit::price::{Price, PriceStep},
    unit::qty::Qty,
};

use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default)]
pub struct GroupedTrades {
    pub buy_qty: Qty,
    pub sell_qty: Qty,
    pub first_time: UnixMs,
    pub last_time: UnixMs,
    pub buy_count: usize,
    pub sell_count: usize,
}

impl GroupedTrades {
    pub(super) fn new(trade: &Trade) -> Self {
        Self {
            buy_qty: if trade.is_sell {
                Qty::default()
            } else {
                trade.qty
            },
            sell_qty: if trade.is_sell {
                trade.qty
            } else {
                Qty::default()
            },
            first_time: trade.time,
            last_time: trade.time,
            buy_count: if trade.is_sell { 0 } else { 1 },
            sell_count: if trade.is_sell { 1 } else { 0 },
        }
    }

    fn add_trade(&mut self, trade: &Trade) {
        if trade.is_sell {
            self.sell_qty += trade.qty;
            self.sell_count += 1;
        } else {
            self.buy_qty += trade.qty;
            self.buy_count += 1;
        }
        self.first_time = self.first_time.min(trade.time);
        self.last_time = self.last_time.max(trade.time);
    }

    pub fn merge(&mut self, other: &Self) {
        self.buy_qty += other.buy_qty;
        self.sell_qty += other.sell_qty;
        self.buy_count += other.buy_count;
        self.sell_count += other.sell_count;
        self.first_time = self.first_time.min(other.first_time);
        self.last_time = self.last_time.max(other.last_time);
    }

    pub fn total_qty(&self) -> Qty {
        self.buy_qty + self.sell_qty
    }

    pub fn delta_qty(&self) -> Qty {
        self.buy_qty - self.sell_qty
    }

    pub fn max_cluster_qty(&self, cluster_kind: ClusterKind) -> Qty {
        match cluster_kind {
            ClusterKind::BidAsk
            | ClusterKind::BidAskDelta
            | ClusterKind::Imbalance
            | ClusterKind::Heatmap
            | ClusterKind::Table => self.buy_qty.max(self.sell_qty),
            ClusterKind::DeltaProfile => self.buy_qty.abs_diff(self.sell_qty),
            ClusterKind::VolumeProfile | ClusterKind::Compact => self.total_qty(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct KlineTrades {
    pub trades: FxHashMap<Price, GroupedTrades>,
    exact_trades: Levels,
    /// Trades of other venues at their exact prices (merged gold footprint). Kept apart: the
    /// indicators, trade IDs and big trades of the bar stay its own market's.
    venue_trades: Levels,
    venue_buy: Qty,
    venue_sell: Qty,
    /// Minutes (of five) the other venues traded in, as `minute_mask`.
    venue_minutes: u8,
    /// `trades` and `venue_trades` in rows, for display (`rows`); empty without venue trades.
    merged: FxHashMap<Price, GroupedTrades>,
    // Native first/last price ordered by exchange time then aggregate ID.
    edges: Option<[(u64, u64, Price); 2]>,
    minute_mask: u8,
    id_count: u64,
    id_sum: u64,
    pub poc: Option<PointOfControl>,
    /// The big trades of the bar (Flow Marks): their value summed per side and size tier.
    pub big: BigFlow,
    derived: Derived,
}

/// What the indicators read from the exact trades, kept until a trade changes them: every
/// check of a running calculation asks for it for each bar of the chart.
#[derive(Debug, Clone, Default)]
struct Derived {
    summary: std::sync::OnceLock<Option<TradeSummary>>,
    wick: std::sync::OnceLock<Box<[Option<f64>; 12]>>,
    levels: std::sync::OnceLock<std::sync::Arc<[(f64, f64)]>>,
    /// With the candle it was worked out for, and whether that is a minute.
    flow: std::sync::OnceLock<Box<FlowOf>>,
}

type FlowOf = ([Price; 4], bool, Option<std::sync::Arc<GoldFlow>>);

/// See `KlineTrades::gold_flow`.
pub use indicator_engine::GoldFlow;

/// Size tiers (quote value, $) the big trades of a bar are summed by.
pub const BIG_FLOW_TIERS: [f64; 8] = [
    10_000.0,
    25_000.0,
    50_000.0,
    100_000.0,
    250_000.0,
    500_000.0,
    1_000_000.0,
    5_000_000.0,
];

/// Per tier: the value of the trades at least that big, bought and sold aggressively.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct BigFlow {
    pub buy: [f64; 8],
    pub sell: [f64; 8],
}

impl BigFlow {
    fn add(&mut self, trade: &Trade, quote_size: bool) {
        let qty = trade.qty.to_f64();
        let value = if quote_size {
            qty
        } else {
            qty * trade.price.to_f64()
        };
        let side = if trade.is_sell {
            &mut self.sell
        } else {
            &mut self.buy
        };
        for (tier, sum) in BIG_FLOW_TIERS.iter().zip(side.iter_mut()) {
            if value < *tier {
                break;
            }
            *sum += value;
        }
    }

    /// Net (bought - sold) value of the trades at least `min` big (the nearest tier at or
    /// under it).
    pub fn net(&self, min: f64) -> f64 {
        let tier = BIG_FLOW_TIERS.iter().rposition(|t| *t <= min).unwrap_or(0);
        self.buy[tier] - self.sell[tier]
    }

    pub fn sides(&self, min: f64) -> (f64, f64) {
        let tier = BIG_FLOW_TIERS.iter().rposition(|t| *t <= min).unwrap_or(0);
        (self.buy[tier], self.sell[tier])
    }
}

/// Aggregated directional trade quantities and counts for one footprint.
///
/// Keeping this summary alongside the grouped trades makes the footprint the
/// single source of truth for indicator inputs as well as rendering.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TradeSummary {
    pub buy_count: u64,
    pub sell_count: u64,
    pub buy_qty: Qty,
    pub sell_qty: Qty,
}

/// Other venues' trades of one bar, put together before the chart takes them.
#[derive(Clone)]
struct VenueBar {
    time: UnixMs,
    low: Price,
    high: Price,
    count: usize,
    buy: Qty,
    sell: Qty,
    minutes: u8,
    /// At their exact prices, and in the chart's rows.
    trades: Levels,
    rows: FxHashMap<Price, GroupedTrades>,
}

/// A load of other venues' trades by the chart's bars. A day has up to a million of them:
/// grouping them is the work, done off the window's thread (`gather`).
#[derive(Clone, Default)]
pub struct VenueBars {
    interval: Option<exchange::Timeframe>,
    step: PriceStep,
    bars: Vec<VenueBar>,
}

impl std::fmt::Debug for VenueBars {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "VenueBars({} bars)", self.bars.len())
    }
}

impl VenueBars {
    /// `trades` ascending in time.
    pub fn gather(
        trades: &[Trade],
        interval: exchange::Timeframe,
        day: exchange::TradingDay,
        step: PriceStep,
    ) -> Self {
        let mut bars: Vec<VenueBar> = Vec::new();
        let mut end = 0;
        for trade in trades.iter().filter(|trade| trade.qty > Qty::ZERO) {
            let time = trade.time.as_u64();
            let known = bars
                .last()
                .is_some_and(|bar| time >= bar.time.as_u64() && time < end);
            if !known {
                let start = trade.time.floor_to_in(interval, day);
                end = start.offset_by_timeframe(interval, 1).as_u64();
                bars.push(VenueBar {
                    time: start,
                    low: trade.price,
                    high: trade.price,
                    count: 0,
                    buy: Qty::ZERO,
                    sell: Qty::ZERO,
                    minutes: 0,
                    trades: Levels::default(),
                    rows: FxHashMap::default(),
                });
            }
            let bar = bars.last_mut().expect("a bar was just added");
            bar.low = bar.low.min(trade.price);
            bar.high = bar.high.max(trade.price);
            bar.count += 1;
            bar.minutes |= venue_minute(trade);
            if trade.is_sell {
                bar.sell += trade.qty;
            } else {
                bar.buy += trade.qty;
            }
            bar.trades.add_trade(trade.price, trade);
        }
        for bar in &mut bars {
            for (price, group) in bar.trades.iter() {
                merge_into(&mut bar.rows, price.round_to_step(step), &group);
            }
        }
        Self {
            interval: Some(interval),
            step,
            bars,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.bars.is_empty()
    }

    /// Takes the first bars, about `prices` traded prices of them: a day at once would hold up
    /// the window.
    pub fn take_part(&mut self, prices: usize) -> Self {
        let mut taken = 0;
        let count = self
            .bars
            .iter()
            .take_while(|bar| {
                let more = taken < prices;
                taken += bar.trades.len();
                more
            })
            .count();
        let rest = self.bars.split_off(count);
        Self {
            interval: self.interval,
            step: self.step,
            bars: std::mem::replace(&mut self.bars, rest),
        }
    }

    /// The bars, if they were put together for this time frame: each to `take` with its start.
    pub(super) fn into_bars(
        self,
        interval: exchange::Timeframe,
    ) -> impl Iterator<Item = (UnixMs, usize, VenueBarLoad)> {
        let step = self.step;
        let fits = self.interval == Some(interval);
        self.bars
            .into_iter()
            .filter(move |_| fits)
            .map(move |bar| (bar.time, bar.count, VenueBarLoad { bar, step }))
    }
}

pub(super) struct VenueBarLoad {
    bar: VenueBar,
    step: PriceStep,
}

fn venue_minute(trade: &Trade) -> u8 {
    1 << ((trade.time.as_u64() / 60000) % 5)
}

fn merge_into(rows: &mut FxHashMap<Price, GroupedTrades>, price: Price, group: &GroupedTrades) {
    rows.entry(price)
        .and_modify(|current| current.merge(group))
        .or_insert_with(|| group.clone());
}

impl KlineTrades {
    /// As `add_venue_trade` for each trade of the bar, their prices held inside `low..=high`.
    pub(super) fn add_venue_bar(
        &mut self,
        load: VenueBarLoad,
        low: Price,
        high: Price,
        step: PriceStep,
    ) {
        let VenueBarLoad { bar, step: rows_of } = load;
        self.derived = Derived::default();
        if self.merged.is_empty() {
            self.merged = self.trades.clone();
        }
        self.venue_minutes |= bar.minutes;
        self.venue_buy += bar.buy;
        self.venue_sell += bar.sell;
        let inside = bar.low >= low && bar.high <= high;
        if inside && rows_of == step {
            for (&price, group) in &bar.rows {
                merge_into(&mut self.merged, price, group);
            }
        } else {
            for (price, group) in bar.trades.iter() {
                let row = price.max(low).min(high).round_to_step(step);
                merge_into(&mut self.merged, row, &group);
            }
        }
        if inside && self.venue_trades.is_empty() {
            self.venue_trades = bar.trades;
        } else {
            for (price, group) in bar.trades.iter() {
                self.venue_trades
                    .merge(price.max(low).min(high), &group);
            }
        }
    }

    pub fn new() -> Self {
        Self {
            trades: FxHashMap::default(),
            exact_trades: Levels::default(),
            venue_trades: Levels::default(),
            venue_buy: Qty::ZERO,
            venue_sell: Qty::ZERO,
            venue_minutes: 0,
            merged: FxHashMap::default(),
            edges: None,
            minute_mask: 0,
            id_count: 0,
            id_sum: 0,
            poc: None,
            big: BigFlow::default(),
            derived: Derived::default(),
        }
    }

    /// The rows the footprint shows: the market's own trades plus other venues' when merged.
    pub fn rows_stamp(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hash = rustc_hash::FxHasher::default();
        (self.id_count, self.id_sum, self.trades.len()).hash(&mut hash);
        (self.merged.len(), self.venue_buy, self.venue_sell).hash(&mut hash);
        hash.finish()
    }

    pub fn rows(&self) -> &FxHashMap<Price, GroupedTrades> {
        // without trades of its own the bar shows none: the others alone are not its footprint
        if self.merged.is_empty() || self.trades.is_empty() {
            &self.trades
        } else {
            &self.merged
        }
    }

    /// Adds another venue's trade to the shown rows only.
    pub fn add_venue_trade(&mut self, trade: &Trade, step: PriceStep) {
        self.derived = Derived::default();
        if self.merged.is_empty() {
            self.merged = self.trades.clone();
        }
        self.venue_minutes |= venue_minute(trade);
        if trade.is_sell {
            self.venue_sell += trade.qty;
        } else {
            self.venue_buy += trade.qty;
        }
        self.venue_trades.add_trade(trade.price, trade);
        self.merged
            .entry(trade.price.round_to_step(step))
            .and_modify(|group| group.add_trade(trade))
            .or_insert_with(|| GroupedTrades::new(trade));
    }

    /// What the other venues bought and sold.
    pub fn venue_volume(&self) -> [f64; 2] {
        [self.venue_buy.to_f64(), self.venue_sell.to_f64()]
    }

    /// Drops the other venues' trades; whether there were any.
    pub fn clear_venue_trades(&mut self) -> bool {
        self.derived = Derived::default();
        self.merged.clear();
        self.venue_buy = Qty::ZERO;
        self.venue_sell = Qty::ZERO;
        self.venue_minutes = 0;
        let had = !self.venue_trades.is_empty();
        self.venue_trades.clear();
        had
    }

    pub fn first_trade_t(&self) -> Option<UnixMs> {
        self.trades.values().map(|group| group.first_time).min()
    }

    pub fn last_trade_t(&self) -> Option<UnixMs> {
        self.trades.values().map(|group| group.last_time).max()
    }

    /// Totals of the market's own trades: what the indicators read.
    pub fn trade_summary(&self) -> Option<TradeSummary> {
        *self
            .derived
            .summary
            .get_or_init(|| Self::summary_of(&self.trades))
    }

    /// Whether what the indicators read of this bar is worked out (`Derived`).
    pub(super) fn is_worked_out(&self) -> bool {
        self.derived.summary.get().is_some()
            && (self.edges.is_none() || self.derived.wick.get().is_some())
    }

    /// Totals of the rows as shown, other venues' trades included.
    pub fn shown_summary(&self) -> Option<TradeSummary> {
        Self::summary_of(self.rows())
    }

    fn summary_of(rows: &FxHashMap<Price, GroupedTrades>) -> Option<TradeSummary> {
        if rows.is_empty() {
            return None;
        }

        let mut summary = TradeSummary::default();
        for group in rows.values() {
            summary.buy_count = summary.buy_count.saturating_add(group.buy_count as u64);
            summary.sell_count = summary.sell_count.saturating_add(group.sell_count as u64);
            summary.buy_qty += group.buy_qty;
            summary.sell_qty += group.sell_qty;
        }

        Some(summary)
    }

    /// Add trade to the bin at the step multiple computed with side-based rounding.
    /// Intended for order-book ladder/quotes; Floor for sells, ceil for buys.
    /// Introduces side bias at bin edges and should not be used for OHLC/footprint aggregation
    pub fn add_trade_to_side_bin(&mut self, trade: &Trade, step: PriceStep) {
        self.derived = Derived::default();
        let price = trade.price.round_to_side_step(trade.is_sell, step);

        self.trades
            .entry(price)
            .and_modify(|group| group.add_trade(trade))
            .or_insert_with(|| GroupedTrades::new(trade));
    }

    /// The lowest and highest price rows of the footprint as shown (its row size), each with
    /// whether both sides (aggressive sells and aggressive buys) traded in it. Both sides at an
    /// extreme is an unfinished auction: the market was still two-sided when it turned. Judged
    /// on the shown rows as ATAS / Sierra Chart do: on single ticks a fast market (BTC's $0.1)
    /// almost never has both sides at one exact price, so no auction would ever show.
    pub fn extremes(&self) -> Option<[(Price, bool); 2]> {
        let rows = self.rows();
        let two_sided = |price: Price| {
            let group = if rows.is_empty() {
                self.exact_trades.get(price)
            } else {
                rows.get(&price).cloned()
            };
            group.is_some_and(|group| {
                group.buy_qty > Qty::default() && group.sell_qty > Qty::default()
            })
        };
        let (low, high) = if rows.is_empty() {
            (
                self.exact_trades.prices().min()?,
                self.exact_trades.prices().max()?,
            )
        } else {
            (*rows.keys().min()?, *rows.keys().max()?)
        };
        Some([(low, two_sided(low)), (high, two_sided(high))])
    }

    /// Add trade to the bin at the nearest step multiple (side-agnostic).
    /// Ties (exactly half a step) round up to the higher multiple.
    /// Intended for footprint/OHLC trade aggregation
    pub fn add_trade_to_nearest_bin(&mut self, trade: &Trade, step: PriceStep) {
        self.add_exact_trade(trade);
        let price = trade.price.round_to_step(step);

        self.trades
            .entry(price)
            .and_modify(|group| group.add_trade(trade))
            .or_insert_with(|| GroupedTrades::new(trade));
        if !self.merged.is_empty() {
            self.merged
                .entry(price)
                .and_modify(|group| group.add_trade(trade))
                .or_insert_with(|| GroupedTrades::new(trade));
        }
    }

    pub fn add_exact_trade(&mut self, trade: &Trade) {
        self.add_exact_trade_in(
            trade,
            exchange::unit::qty::volume_size_unit() == exchange::SizeUnit::Quote,
        );
    }

    pub fn add_exact_trade_in(&mut self, trade: &Trade, quote_size: bool) {
        self.derived = Derived::default();
        let t = trade.time.as_u64();
        self.minute_mask |= 1 << ((t / 60000) % 5);
        self.id_sum = self.id_sum.wrapping_add(trade.aggregate_id);
        self.id_count += u64::from(trade.aggregate_id != 0);
        self.record_edge((t, trade.aggregate_id, trade.price));
        self.big.add(trade, quote_size);
        self.exact_trades.add_trade(trade.price, trade);
    }

    fn record_edge(&mut self, p: (u64, u64, Price)) {
        let e = self.edges.get_or_insert([p, p]);
        if (p.0, p.1) < (e[0].0, e[0].1) {
            e[0] = p;
        }
        if (p.0, p.1) >= (e[1].0, e[1].1) {
            e[1] = p;
        }
    }

    pub fn gold_levels(&self) -> std::sync::Arc<[(f64, f64)]> {
        self.derived
            .levels
            .get_or_init(|| self.work_out_levels())
            .clone()
    }

    fn work_out_levels(&self) -> std::sync::Arc<[(f64, f64)]> {
        self.exact_trades
            .iter()
            .map(|(price, group)| {
                (
                    price.to_f64(),
                    group.buy_qty.to_f64() + group.sell_qty.to_f64(),
                )
            })
            .collect()
    }

    pub fn wick_flow(&self) -> [Option<f64>; 12] {
        **self
            .derived
            .wick
            .get_or_init(|| Box::new(self.work_out_wicks()))
    }

    fn work_out_wicks(&self) -> [Option<f64>; 12] {
        let mut out = [None; 12];
        let Some([a, b]) = self.edges else { return out };
        let (mut lo, mut hi) = (a.2, b.2);
        let mut count = 0u64;
        let (mut buy, mut sell, mut peak, mut poc) = (0.0, 0.0, 0.0, a.2);
        for (p, g) in self.exact_trades.iter() {
            let (bid, ask) = (g.sell_qty.to_f64(), g.buy_qty.to_f64());
            buy += ask;
            sell += bid;
            if ask + bid > peak || (ask + bid == peak && p < poc) {
                peak = bid + ask;
                poc = p;
            }
            lo = lo.min(p);
            hi = hi.max(p);
            count += (g.buy_count + g.sell_count) as u64;
        }
        let body = [a.2.min(b.2), a.2.max(b.2)];
        let widths = [body[0].units - lo.units, hi.units - body[1].units];
        let mut sides = [[0.0; 3]; 2];
        for (p, g) in self.exact_trades.iter() {
            let i = if widths[0] > 0 && p.units - lo.units <= widths[0] / 2 {
                0
            } else if widths[1] > 0 && hi.units - p.units <= widths[1] / 2 {
                1
            } else {
                continue;
            };
            sides[i][0] += g.buy_qty.to_f64();
            sides[i][1] += g.sell_qty.to_f64();
            sides[i][2] += (g.buy_count + g.sell_count) as f64;
        }
        for (i, [buy, sell, n]) in sides.into_iter().enumerate() {
            if buy + sell > 0.0 {
                out[i] = Some((buy - sell) / (buy + sell));
            }
            out[2 + i] = Some(n);
            out[4 + i] = Some(Price::from_units(widths[i]).to_f64());
        }
        out[6] = Some(b.2.to_f64() - a.2.to_f64());
        let contiguous = self.id_count == count
            && a.1 != 0
            && self.id_sum == (((a.1 as u128 + b.1 as u128) * count as u128) / 2) as u64
            && b.1.checked_sub(a.1) == count.checked_sub(1);
        if contiguous && a.0 / 60000 == b.0 / 60000 && peak > 0. && b.1 < 1 << 53 {
            out[8] = Some((buy - sell) / (buy + sell));
            out[9] = Some(poc.to_f64());
            out[10] = Some(a.1 as f64);
            out[11] = Some(b.1 as f64);
        }
        let ready = contiguous && self.minute_mask == 31 && a.0 / 300000 == b.0 / 300000;
        out[7] = Some(if ready { 1.0 } else { 0.0 });
        out
    }

    /// The bar's flow with the other venues' trades counted, for the Gold Plans, and whether
    /// they stand in for a hole in the market's own trades: what is missing at one venue is
    /// read from the others. `candle` = open, high, low, close. None without other venues'
    /// trades (the bar's own flow is all there is), or on a longer bar without its own.
    pub fn gold_flow(&self, candle: [Price; 4], minute: bool) -> Option<std::sync::Arc<GoldFlow>> {
        let work_out = || self.work_out_flow(candle, minute).map(std::sync::Arc::new);
        let known = self
            .derived
            .flow
            .get_or_init(|| Box::new((candle, minute, work_out())));
        if (known.0, known.1) == (candle, minute) {
            known.2.clone()
        } else {
            work_out()
        }
    }

    fn work_out_flow(&self, candle: [Price; 4], minute: bool) -> Option<GoldFlow> {
        if self.venue_trades.is_empty() || (self.edges.is_none() && !minute) {
            return None;
        }
        let own = self.wick_flow();
        let whole = if minute {
            own[10].is_some()
        } else {
            own[7] == Some(1.0)
        };
        let [open, high, low, close] = candle;
        let (mut lo, mut hi) = (low, high);
        let mut body = [open.min(close), open.max(close)];
        let mut out = [None; 12];
        out[6] = Some(close.to_f64() - open.to_f64());
        if whole && let Some([a, b]) = self.edges {
            (lo, hi) = (a.2.min(b.2), a.2.max(b.2));
            body = [lo, hi];
            for price in self.exact_trades.prices() {
                lo = lo.min(price);
                hi = hi.max(price);
            }
            out[6] = own[6];
        }
        let mut prices: std::collections::BTreeMap<Price, [f64; 3]> = Default::default();
        let mut trade = indicator_engine::TradeAggregate::default();
        for (price, group) in self.exact_trades.iter().chain(self.venue_trades.iter()) {
            let (buy, sell) = (group.buy_qty.to_f64(), group.sell_qty.to_f64());
            let at = prices.entry(price.max(lo).min(hi)).or_default();
            at[0] += buy;
            at[1] += sell;
            at[2] += (group.buy_count + group.sell_count) as f64;
            trade.buy_qty += buy;
            trade.sell_qty += sell;
            trade.buy_count += group.buy_count as u64;
            trade.sell_count += group.sell_count as u64;
        }
        let widths = [body[0].units - lo.units, hi.units - body[1].units];
        let mut sides = [[0.0; 3]; 2];
        let (mut peak, mut poc) = (0.0, lo);
        for (&price, at) in &prices {
            if at[0] + at[1] > peak {
                peak = at[0] + at[1];
                poc = price;
            }
            let side = if widths[0] > 0 && price.units - lo.units <= widths[0] / 2 {
                0
            } else if widths[1] > 0 && hi.units - price.units <= widths[1] / 2 {
                1
            } else {
                continue;
            };
            for (sum, v) in sides[side].iter_mut().zip(at) {
                *sum += v;
            }
        }
        for (i, [buy, sell, n]) in sides.into_iter().enumerate() {
            if buy + sell > 0.0 {
                out[i] = Some((buy - sell) / (buy + sell));
            }
            out[2 + i] = Some(n);
            out[4 + i] = Some(Price::from_units(widths[i]).to_f64());
        }
        let covered = !minute && (whole || self.minute_mask | self.venue_minutes == 31);
        out[7] = Some(f64::from(u8::from(covered)));
        if minute && peak > 0.0 {
            out[8] = Some((trade.buy_qty - trade.sell_qty) / (trade.buy_qty + trade.sell_qty));
            out[9] = Some(poc.to_f64());
            // the market's own trade IDs; numbered by the plans where they have a hole
            out[10] = Some(own[10].unwrap_or(0.0));
            out[11] = Some(own[11].unwrap_or(0.0));
        }
        trade.wick = out;
        Some(GoldFlow {
            trade,
            own: self.edges.is_some(),
            levels: prices
                .into_iter()
                .map(|(price, at)| (price.to_f64(), at[0] + at[1]))
                .collect(),
        })
    }

    pub fn merge_exact_trades(&mut self, source: &Self) {
        self.derived = Derived::default();
        if let Some(edges) = source.edges {
            for p in edges {
                self.record_edge(p);
            }
        }
        self.minute_mask |= source.minute_mask;
        self.venue_minutes |= source.venue_minutes;
        self.venue_buy += source.venue_buy;
        self.venue_sell += source.venue_sell;
        for (price, group) in source.venue_trades.iter() {
            self.venue_trades.merge(price, &group);
        }
        self.id_sum = self.id_sum.wrapping_add(source.id_sum);
        self.id_count += source.id_count;
        for (price, group) in source.exact_trades.iter() {
            self.exact_trades.merge(price, &group);
        }
        for index in 0..BIG_FLOW_TIERS.len() {
            self.big.buy[index] += source.big.buy[index];
            self.big.sell[index] += source.big.sell[index];
        }
    }

    pub fn exact_price_count(&self) -> usize {
        self.exact_trades.len()
    }

    /// Apply a constant display-price offset before binning quote-volume history.
    pub fn shift_exact_quote_prices(&mut self, units: i64) {
        self.derived = Derived::default();
        if units != 0 {
            if let Some(edges) = &mut self.edges {
                for p in edges {
                    p.2 = Price::from_units(p.2.units + units);
                }
            }
            self.exact_trades.shift(units);
        }
    }

    /// Rebins retained exact-price trades without replaying individual trades.
    pub fn regroup(&mut self, step: PriceStep) {
        self.derived.summary = Default::default();
        self.trades.clear();
        self.poc = None;
        for (price, group) in self.exact_trades.iter() {
            merge_into(&mut self.trades, price.round_to_step(step), &group);
        }
        self.merged.clear();
        if !self.venue_trades.is_empty() {
            self.merged = self.trades.clone();
            for (price, group) in self.venue_trades.iter() {
                merge_into(&mut self.merged, price.round_to_step(step), &group);
            }
        }
        self.calculate_poc();
    }

    /// Takes over the other venues' trades of the footprint this one replaces.
    pub fn keep_venue_trades(&mut self, replaced: &mut Self) {
        self.derived = Derived::default();
        replaced.derived = Derived::default();
        self.venue_trades = std::mem::take(&mut replaced.venue_trades);
        self.venue_buy = replaced.venue_buy;
        self.venue_sell = replaced.venue_sell;
        self.venue_minutes = replaced.venue_minutes;
    }

    /// Max of some extracted qty across price levels within [`lowest`, `highest`].
    fn max_qty_by<F>(&self, highest: Price, lowest: Price, f: F) -> Qty
    where
        F: Fn(&GroupedTrades) -> Qty,
    {
        let mut max_qty = Qty::default();
        for (price, group) in self.rows() {
            if *price >= lowest && *price <= highest {
                max_qty = max_qty.max(f(group));
            }
        }
        max_qty
    }

    /// Max cluster qty considering only price levels within [`lowest`, `highest`].
    /// Used by the aggregate visible-range computation where the viewport may
    /// show only a subset of each bar's full price range (y-pan/zoom).
    pub fn max_cluster_qty(&self, cluster_kind: ClusterKind, highest: Price, lowest: Price) -> Qty {
        self.max_qty_by(highest, lowest, |group| group.max_cluster_qty(cluster_kind))
    }

    /// Max cluster qty across all price levels in this bar (unfiltered).
    /// Used for per-bar individual scaling, the full bar should contribute.
    pub fn max_cluster_qty_all(&self, cluster_kind: ClusterKind) -> Qty {
        self.rows()
            .values()
            .map(|group| group.max_cluster_qty(cluster_kind))
            .max()
            .unwrap_or_default()
    }

    /// Selects the highest-volume row and resets its fill status.
    /// For equal positive volumes, chooses the highest price.
    pub fn calculate_poc(&mut self) {
        if self.rows().is_empty() {
            return;
        }

        let mut max_volume = Qty::ZERO;
        let mut poc_price = Price::from_f32(0.0);

        for (price, group) in self.rows() {
            let total_volume = group.total_qty();
            if total_volume > max_volume
                || (total_volume == max_volume && !total_volume.is_zero() && *price > poc_price)
            {
                max_volume = total_volume;
                poc_price = *price;
            }
        }

        self.poc = Some(PointOfControl {
            price: poc_price,
            volume: max_volume,
            status: NPoc::default(),
        });
    }

    pub fn set_poc_status(&mut self, status: NPoc) {
        if let Some(poc) = &mut self.poc {
            poc.status = status;
        }
    }

    pub fn poc_price(&self) -> Option<Price> {
        self.poc.map(|poc| poc.price)
    }

    pub fn clear(&mut self) {
        self.derived = Derived::default();
        self.trades.clear();
        self.edges = None;
        self.minute_mask = 0;
        self.id_sum = 0;
        self.id_count = 0;
        self.exact_trades.clear();
        self.clear_venue_trades();
        self.poc = None;
        self.big = BigFlow::default();
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
pub enum ClusterKind {
    #[default]
    BidAsk,
    /// Bid x Ask numbers and each row's delta between them.
    BidAskDelta,
    /// Bid x Ask numbers shown only where one side beats the diagonal other by the imbalance
    /// ratio; the other rows faint.
    Imbalance,
    /// Filled candles, each bar's POC and a volume / delta box; no per-row numbers.
    Compact,
    VolumeProfile,
    DeltaProfile,
    Table,
    /// Bid and ask cells coloured by their size (no numbers until zoomed in): where size traded.
    Heatmap,
}

impl ClusterKind {
    pub const ALL: [ClusterKind; 8] = [
        ClusterKind::BidAsk,
        ClusterKind::BidAskDelta,
        ClusterKind::Imbalance,
        ClusterKind::VolumeProfile,
        ClusterKind::DeltaProfile,
        ClusterKind::Table,
        ClusterKind::Heatmap,
        ClusterKind::Compact,
    ];
}

impl std::fmt::Display for ClusterKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ClusterKind::BidAsk => write!(f, "Bid x Ask"),
            ClusterKind::BidAskDelta => write!(f, "Bid x Ask + Delta"),
            ClusterKind::Imbalance => write!(f, "Imbalance"),
            ClusterKind::Compact => write!(f, "Compact candles"),
            ClusterKind::VolumeProfile => write!(f, "Volume"),
            ClusterKind::DeltaProfile => write!(f, "Delta"),
            ClusterKind::Table => write!(f, "Cluster table"),
            ClusterKind::Heatmap => write!(f, "Bid/Ask heatmap"),
        }
    }
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Deserialize, Serialize)]
pub enum ClusterScaling {
    #[default]
    /// Scale based on the maximum quantity in the visible range.
    VisibleRange,
    /// Blend global VisibleRange and per-cluster Individual using a weight in [0.0, 1.0].
    /// weight = fraction of global contribution (1.0 == all-global, 0.0 == all-individual).
    Hybrid { weight: f32 },
    /// Scale based only on the maximum quantity inside the datapoint (per-candle).
    Datapoint,
}

impl ClusterScaling {
    pub const ALL: [ClusterScaling; 3] = [
        ClusterScaling::VisibleRange,
        ClusterScaling::Hybrid { weight: 0.2 },
        ClusterScaling::Datapoint,
    ];

    /// Blend the global visible-range max qty with the per-candle individual max qty
    /// according to the scaling strategy.
    pub fn effective_qty(self, visible_max: f64, individual_max: Qty) -> f64 {
        match self {
            ClusterScaling::VisibleRange => Qty::scale_or_one(visible_max),
            ClusterScaling::Datapoint => individual_max.to_scale_or_one(),
            ClusterScaling::Hybrid { weight } => {
                let w = weight.clamp(0.0, 1.0) as f64;
                Qty::scale_or_one(visible_max * w + individual_max.to_f64() * (1.0 - w))
            }
        }
    }
}

impl std::fmt::Display for ClusterScaling {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ClusterScaling::VisibleRange => write!(f, "Visible Range"),
            ClusterScaling::Hybrid { weight } => write!(f, "Hybrid (weight: {:.2})", weight),
            ClusterScaling::Datapoint => write!(f, "Per-candle"),
        }
    }
}

impl std::cmp::Eq for ClusterScaling {}

#[test]
fn wick_flow_exact_levels_and_gaps() {
    let mut f = KlineTrades::new();
    let mut tail = KlineTrades::new();
    for (i, (p, sell, q)) in [
        (100., false, 1.),
        (98., true, 3.),
        (99., false, 1.),
        (105., false, 4.),
        (101., false, 1.),
    ]
    .into_iter()
    .enumerate()
    {
        let t = Trade {
            price: Price::from_f64(p),
            is_sell: sell,
            qty: Qty::from_f64(q),
            time: UnixMs::new(i as u64 * 60000),
            aggregate_id: i as u64 + 1,
        };
        if i == 2 {
            tail.add_exact_trade_in(&t, false);
        } else {
            f.add_exact_trade_in(&t, false);
        }
    }
    assert_eq!(f.wick_flow()[7], Some(0.));
    f.merge_exact_trades(&tail);
    let expected = [-0.5, 1., 2., 1., 2., 4., 1., 1.].map(Some);
    assert_eq!(f.wick_flow()[..8], expected);
    let before = f.gold_levels();
    f.shift_exact_quote_prices(100);
    assert_eq!(f.wick_flow()[..8], expected);
    assert_eq!(f.gold_levels().len(), before.len());
    assert_ne!(f.gold_levels(), before);
    f.clear();
    assert!(f.gold_levels().is_empty());
    assert_eq!(f.wick_flow(), [None; 12]);
}

#[test]
fn minute_rotation_flow() {
    let mut f = KlineTrades::new();
    for id in [1, 3, 2] {
        let t = Trade {
            price: Price::from_f64(if id == 2 { 100. } else { 101. }),
            is_sell: id == 2,
            qty: Qty::from_f64(1.),
            time: UnixMs::new(id * 100),
            aggregate_id: id,
        };
        f.add_exact_trade_in(&t, false);
        if id == 3 {
            assert!(f.wick_flow()[8].is_none());
        }
    }
    assert_eq!(
        f.wick_flow()[8..],
        [Some(1. / 3.), Some(101.), Some(1.), Some(3.)]
    );
}
