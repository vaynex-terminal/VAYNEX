use crate::widget::chart::heatmap::scene::depth_grid::HeatmapPalette;
use crate::widget::chart::heatmap::scene::pipeline::circle::CircleInstance;
use crate::widget::chart::heatmap::scene::pipeline::rectangle::RectInstance;
use crate::widget::chart::heatmap::scene::pipeline::{DrawItem, DrawLayer, DrawOp};
use crate::widget::chart::heatmap::view::{ViewWindow, ease_to};

use data::aggr::time::TimeSeries;
use data::chart::heatmap::{Config, HeatmapDataPoint, ProfileKind, TradeBubbles};
use exchange::SizeUnit;
use exchange::UnixMs;
use exchange::adapter::MarketKind;
use exchange::unit::{Price, PriceStep, Qty};
use iced::time::Instant;
use rustc_hash::FxHashSet;

#[derive(Debug, Clone)]
pub struct OverlayBuild {
    pub circles: Vec<CircleInstance>,
    pub rects: Vec<RectInstance>,

    // Ranges into `rects` for typed layering.
    pub rect_depth_profile: std::ops::Range<u32>,
    pub rect_volume: std::ops::Range<u32>,
    pub rect_volume_profile: std::ops::Range<u32>,
}

impl OverlayBuild {
    fn count(r: &std::ops::Range<u32>) -> u32 {
        r.end.saturating_sub(r.start)
    }

    pub fn draw_list(&self) -> Vec<DrawItem> {
        let mut out = Vec::new();

        // Background
        out.push(DrawItem::new(DrawLayer::HEATMAP, DrawOp::Heatmap));

        // Behind circles
        if Self::count(&self.rect_depth_profile) > 0 {
            out.push(DrawItem::new(
                DrawLayer::DEPTH_PROFILE,
                DrawOp::Rects {
                    start: self.rect_depth_profile.start,
                    count: Self::count(&self.rect_depth_profile),
                },
            ));
        }

        // Circles
        if !self.circles.is_empty() {
            out.push(DrawItem::new(
                DrawLayer::CIRCLES,
                DrawOp::Circles {
                    start: 0,
                    count: self.circles.len() as u32,
                },
            ));
        }

        // Foreground overlays
        if Self::count(&self.rect_volume) > 0 {
            out.push(DrawItem::new(
                DrawLayer::VOLUME,
                DrawOp::Rects {
                    start: self.rect_volume.start,
                    count: Self::count(&self.rect_volume),
                },
            ));
        }

        if Self::count(&self.rect_volume_profile) > 0 {
            out.push(DrawItem::new(
                DrawLayer::VOLUME_PROFILE,
                DrawOp::Rects {
                    start: self.rect_volume_profile.start,
                    count: Self::count(&self.rect_volume_profile),
                },
            ));
        }

        out
    }
}

#[derive(Default)]
pub struct InstanceBuilder {
    // Reusable buffers
    volume_acc: Vec<(Qty, Qty)>,
    volume_touched: Vec<usize>,
    depth_profile_bid_acc: Vec<Qty>,
    depth_profile_ask_acc: Vec<Qty>,
    volume_profile_bid_acc: Vec<Qty>,
    volume_profile_ask_acc: Vec<Qty>,

    // Scale denominators (for external getters)
    pub depth_profile_scale_max_qty: Option<Qty>,
    /// The current order book as drawn in the right-hand column: (world y, qty, is bid).
    pub depth_profile_rows: Vec<(f32, Qty, bool)>,
    pub volume_strip_scale_max_qty: Option<Qty>,
    pub volume_profile_scale_max_qty: Option<Qty>,
    pub volume_profile_poc_y: Option<f32>,
    /// The trade bubbles just built, for their value labels in the overlay.
    pub bubble_marks: Vec<BubbleMark>,
    steady: SteadyBubbles,
}

/// What keeps the bubbles from flickering: the size filter and the size scale come from the trades
/// on screen, which change with every update, so both follow them slowly.
#[derive(Default)]
struct SteadyBubbles {
    /// What the state below belongs to: columns per bubble, share to show, size filter.
    key: Option<(i64, u32, u32)>,
    threshold: f64,
    scale: f64,
    /// First columns of the bubbles shown last.
    shown: FxHashSet<i64>,
    last: Option<Instant>,
}

impl SteadyBubbles {
    /// The filter moves only when it is this far off.
    const THRESHOLD_SLACK: f64 = 0.25;
    /// A bubble once shown stays until it is this far under the filter.
    const KEEP: f64 = 0.65;
    /// Seconds the scale takes to follow a larger / a smaller largest trade.
    const GROW_S: f32 = 1.2;
    const SHRINK_S: f32 = 2.0;

    /// Start over if the bubbles are made differently now. Returns the seconds since the last build.
    fn begin(&mut self, key: (i64, u32, u32), now: Instant) -> Option<f32> {
        let last = self.last.replace(now);
        if self.key.replace(key) != Some(key) {
            self.shown.clear();
            return None;
        }
        last.map(|last| now.saturating_duration_since(last).as_secs_f32())
    }

    fn scale(&mut self, largest: f64, dt: Option<f32>) -> f64 {
        self.scale = match dt {
            Some(dt) if self.scale > 0.0 => {
                let tau = if largest > self.scale {
                    Self::GROW_S
                } else {
                    Self::SHRINK_S
                };
                let left = f64::from(ease_to(1.0, 0.0, dt, tau));
                largest + (self.scale - largest) * left
            }
            _ => largest,
        };
        self.scale
    }

    fn threshold(&mut self, wanted: f64, dt: Option<f32>) -> f64 {
        if dt.is_none() || (wanted - self.threshold).abs() > self.threshold * Self::THRESHOLD_SLACK
        {
            self.threshold = wanted;
        }
        self.threshold
    }
}

/// A trade bubble as the overlay labels it.
#[derive(Debug, Clone, Copy)]
pub struct BubbleMark {
    /// Time column relative to the scroll reference bucket (as `CircleInstance`).
    pub x_rel: f32,
    pub y_world: f32,
    pub radius_px: f32,
    /// Traded size in the base asset (whatever unit the chart stores volume in).
    pub qty: f64,
    pub price: f64,
    /// More buying than selling.
    pub buy: bool,
}

impl BubbleMark {
    fn of(circle: &CircleInstance, qty: f64, price: f64) -> Self {
        Self {
            x_rel: circle.x_bin_rel as f32 + circle.x_frac,
            y_world: circle.y_world,
            radius_px: circle.radius_px,
            qty,
            price,
            buy: circle.buy_frac >= 0.5,
        }
    }
}

impl InstanceBuilder {
    pub fn build_instances(
        &mut self,
        w: &ViewWindow,
        trades: &TimeSeries<HeatmapDataPoint>,
        latest_depth: impl IntoIterator<Item = (Price, Qty, bool)>,
        base_price: Price,
        step: PriceStep,
        y_anchor: Option<Price>,
        latest_time: u64,
        scroll_ref_bucket: i64,
        palette: &HeatmapPalette,
        config: &Config,
        market_type: &MarketKind,
        profile_kind: Option<&ProfileKind>,
        show_volume_strip: bool,
    ) -> OverlayBuild {
        // Reset denoms each rebuild to avoid stale overlay labels
        self.depth_profile_scale_max_qty = None;
        self.depth_profile_rows.clear();
        self.volume_strip_scale_max_qty = None;
        self.volume_profile_scale_max_qty = None;
        self.volume_profile_poc_y = None;

        let (circles, marks) = self.build_circles(
            w,
            trades,
            base_price,
            step,
            y_anchor,
            scroll_ref_bucket,
            palette,
            config,
            market_type,
        );
        self.bubble_marks = marks;

        let mut rects: Vec<RectInstance> = Vec::new();

        let prof_start = rects.len() as u32;
        self.build_depth_profile_rects(
            w,
            latest_depth,
            base_price,
            step,
            y_anchor,
            palette,
            &mut rects,
        );
        let prof_end = rects.len() as u32;

        let vol_start = rects.len() as u32;
        if show_volume_strip {
            self.build_volume_strip_rects(w, trades, scroll_ref_bucket, palette, &mut rects);
        }
        let vol_end = rects.len() as u32;

        let tp_start = rects.len() as u32;
        if let Some(kind) = profile_kind {
            self.build_volume_profile_rects(
                w,
                trades,
                base_price,
                step,
                y_anchor,
                latest_time,
                kind,
                palette,
                &mut rects,
            );
        }
        let tp_end = rects.len() as u32;

        OverlayBuild {
            circles,
            rects,
            rect_depth_profile: prof_start..prof_end,
            rect_volume: vol_start..vol_end,
            rect_volume_profile: tp_start..tp_end,
        }
    }

    fn build_volume_profile_rects(
        &mut self,
        w: &ViewWindow,
        trades: &TimeSeries<HeatmapDataPoint>,
        base_price: Price,
        step: PriceStep,
        y_anchor: Option<Price>,
        latest_time: u64,
        profile_kind: &ProfileKind,
        palette: &HeatmapPalette,
        rects: &mut Vec<RectInstance>,
    ) {
        if w.volume_profile_max_width <= 0.0 {
            return;
        }

        let min_rel_y_bin = w.y_bin_for_price_texture_aligned(w.lowest, base_price, step, y_anchor);
        let max_rel_y_bin =
            w.y_bin_for_price_texture_aligned(w.highest, base_price, step, y_anchor);
        if max_rel_y_bin < min_rel_y_bin {
            return;
        }

        let len = (max_rel_y_bin - min_rel_y_bin + 1) as usize;

        self.volume_profile_bid_acc.resize(len, Qty::ZERO);
        self.volume_profile_ask_acc.resize(len, Qty::ZERO);
        self.volume_profile_bid_acc[..].fill(Qty::ZERO);
        self.volume_profile_ask_acc[..].fill(Qty::ZERO);

        let mut max_total = Qty::ZERO;

        let latest_profile_time = latest_time.min(w.latest_vis);

        let (earliest_profile_time, latest_profile_time) = match profile_kind {
            ProfileKind::VisibleRange => (w.earliest, w.latest_vis),
            ProfileKind::FixedWindow(datapoints) => {
                let aggr = w.aggr_time.max(1);
                let window_ms = (*datapoints as u64).saturating_mul(aggr);
                (
                    latest_profile_time.saturating_sub(window_ms),
                    latest_profile_time,
                )
            }
        };

        if latest_profile_time < earliest_profile_time {
            return;
        }

        for (_time, dp) in trades
            .datapoints
            .range(UnixMs::new(earliest_profile_time)..=UnixMs::new(latest_profile_time))
        {
            for t in dp.grouped_trades.iter() {
                let rel_y_bin =
                    w.y_bin_for_price_texture_aligned(t.price, base_price, step, y_anchor);
                let idx = rel_y_bin - min_rel_y_bin;
                if idx < 0 || idx >= len as i64 {
                    continue;
                }

                let i = idx as usize;
                if t.is_sell {
                    self.volume_profile_ask_acc[i] += t.qty;
                } else {
                    self.volume_profile_bid_acc[i] += t.qty;
                }

                let total = self.volume_profile_bid_acc[i] + self.volume_profile_ask_acc[i];
                max_total = max_total.max(total);
            }
        }

        if max_total.is_zero() {
            return;
        }

        let max_total_f32 = max_total.to_f32_lossy();
        self.volume_profile_scale_max_qty = Some(max_total);

        for i in 0..len {
            let rel_y_bin = min_rel_y_bin + i as i64;
            let y_world = w.y_center_for_bin(rel_y_bin);

            let buy_qty = self.volume_profile_bid_acc[i];
            let sell_qty = self.volume_profile_ask_acc[i];
            let total = buy_qty + sell_qty;

            if total.is_zero() {
                continue;
            }
            if total == max_total && self.volume_profile_poc_y.is_none() {
                self.volume_profile_poc_y = Some(y_world);
            }

            let buy_qty_f32 = buy_qty.to_f32_lossy();
            let sell_qty_f32 = sell_qty.to_f32_lossy();
            let total_f32 = total.to_f32_lossy();

            let total_w = (total_f32 / max_total_f32) * w.volume_profile_max_width;
            if total_w <= 0.0 {
                continue;
            }
            let buy_w = total_w * (buy_qty_f32 / total_f32);
            let sell_w = total_w * (sell_qty_f32 / total_f32);

            // Bookmap's SVP column: right of the order-book column, not over the history
            let mut x = if w.depth_profile_max_width > 0.0 {
                w.depth_profile_max_width * 1.04
            } else {
                w.left_edge_world
            };

            if !sell_qty.is_zero() && sell_w > 0.0 {
                rects.push(RectInstance::volume_profile_split_bar(
                    y_world,
                    sell_w,
                    x,
                    w,
                    palette.sell_rgb,
                ));
                x += sell_w;
            }

            if !buy_qty.is_zero() && buy_w > 0.0 {
                rects.push(RectInstance::volume_profile_split_bar(
                    y_world,
                    buy_w,
                    x,
                    w,
                    palette.buy_rgb,
                ));
            }
        }
    }

    fn build_circles(
        &mut self,
        w: &ViewWindow,
        trades: &TimeSeries<HeatmapDataPoint>,
        base_price: Price,
        step: PriceStep,
        y_anchor: Option<Price>,
        ref_bucket: i64,
        palette: &HeatmapPalette,
        config: &Config,
        market_type: &MarketKind,
    ) -> (Vec<CircleInstance>, Vec<BubbleMark>) {
        match config.trade_bubbles {
            TradeBubbles::Off => return (vec![], vec![]),
            TradeBubbles::Bookmap => {
                return self.build_bubbles(
                    w,
                    trades,
                    base_price,
                    step,
                    ref_bucket,
                    palette,
                    config,
                    market_type,
                    Instant::now(),
                );
            }
            TradeBubbles::PerLevel => {}
        }

        let mut visible = vec![];
        let mut max_qty = Qty::ZERO;
        let size_in_quote_ccy = exchange::unit::qty::volume_size_unit() == SizeUnit::Quote;
        let mut trade_size_filter = config.trade_size_filter.max(0.0);
        let since = self.steady.begin(
            (
                0,
                config.auto_trade_show_pct.to_bits(),
                trade_size_filter.to_bits(),
            ),
            Instant::now(),
        );
        if config.trade_filter_auto {
            let mut sizes: Vec<f64> = trades
                .datapoints
                .range(UnixMs::new(w.earliest)..=UnixMs::new(w.latest_vis))
                .flat_map(|(_, dp)| dp.grouped_trades.iter())
                .filter(|t| t.price >= w.lowest && t.price <= w.highest)
                .map(|t| market_type.qty_in_quote_value(t.qty, t.price, size_in_quote_ccy) as f64)
                .collect();
            let wanted =
                data::chart::heatmap::auto_trade_threshold(&mut sizes, config.auto_trade_show_pct);
            trade_size_filter = trade_size_filter.max(self.steady.threshold(wanted, since) as f32);
        }
        let fallback_radius_px = (0.5 * w.row_h * w.cam_scale).max(CircleInstance::R_MIN_PX);

        for (bucket_time, dp) in trades
            .datapoints
            .range(UnixMs::new(w.earliest)..=UnixMs::new(w.latest_vis))
        {
            let bucket = (bucket_time.as_u64() / w.aggr_time) as i64;

            for trade in dp.grouped_trades.iter() {
                if trade.price < w.lowest || trade.price > w.highest {
                    continue;
                }

                max_qty = max_qty.max(trade.qty);

                let trade_size =
                    market_type.qty_in_quote_value(trade.qty, trade.price, size_in_quote_ccy);
                if trade_size as f32 <= trade_size_filter {
                    continue;
                }

                visible.push((bucket, trade));
            }
        }

        if max_qty.is_zero() || visible.is_empty() {
            return (vec![], vec![]);
        }
        let max_qty = Qty::from_f64(self.steady.scale(max_qty.to_f64(), since));

        let mut out = Vec::with_capacity(visible.len());
        let mut marks = Vec::with_capacity(visible.len());
        for (bucket, trade) in visible {
            let circle = CircleInstance::from_trade(
                trade,
                bucket,
                ref_bucket,
                base_price,
                step,
                y_anchor,
                w,
                palette,
                max_qty,
                config.trade_size_scale,
                fallback_radius_px,
            );
            let price = trade.price.to_f64();
            let base =
                crate::widget::chart::kline::base_size(*market_type, trade.qty.to_f64(), price);
            let mut mark = BubbleMark::of(&circle, base, price);
            mark.buy = !trade.is_sell;
            marks.push(mark);
            out.push(circle);
        }

        (out, marks)
    }

    /// Bookmap-style trade bubbles: every run of `columns` time columns (wide enough on
    /// screen for a bubble) becomes one bubble at its volume-weighted price, sized by the
    /// traded volume and split buy / sell. Runs are anchored to absolute bucket numbers and take
    /// all their trades, on screen or not, so a bubble keeps its place and size while the map
    /// scrolls.
    #[allow(clippy::too_many_arguments)]
    fn build_bubbles(
        &mut self,
        w: &ViewWindow,
        trades: &TimeSeries<HeatmapDataPoint>,
        base_price: Price,
        step: PriceStep,
        ref_bucket: i64,
        palette: &HeatmapPalette,
        config: &Config,
        market_type: &MarketKind,
        now: Instant,
    ) -> (Vec<CircleInstance>, Vec<BubbleMark>) {
        #[derive(Clone, Copy)]
        struct Run {
            start: i64,
            buy: f64,
            sell: f64,
            notional: f64,
        }
        impl Run {
            fn total(&self) -> f64 {
                self.buy + self.sell
            }
            fn price(&self) -> f64 {
                self.notional / self.total()
            }
        }

        let size_in_quote_ccy = exchange::unit::qty::volume_size_unit() == SizeUnit::Quote;
        let size_filter = config.trade_size_filter.max(0.0);
        let columns = w.bubble_columns();
        let first = ((w.earliest / w.aggr_time) as i64).div_euclid(columns) * columns;
        let earliest = UnixMs::new(first.max(0) as u64 * w.aggr_time);

        let mut runs: Vec<Run> = Vec::new();
        for (bucket_time, dp) in trades
            .datapoints
            .range(earliest..=UnixMs::new(w.latest_vis))
        {
            let bucket = (bucket_time.as_u64() / w.aggr_time) as i64;
            let start = bucket.div_euclid(columns) * columns;
            if runs.last().is_none_or(|run| run.start != start) {
                runs.push(Run {
                    start,
                    buy: 0.0,
                    sell: 0.0,
                    notional: 0.0,
                });
            }
            let Some(run) = runs.last_mut() else {
                continue;
            };
            for trade in dp.grouped_trades.iter() {
                let qty = trade.qty.to_f64();
                if trade.is_sell {
                    run.sell += qty;
                } else {
                    run.buy += qty;
                }
                run.notional += trade.price.to_f64() * qty;
            }
        }
        let (lowest, highest) = (w.lowest.to_f64(), w.highest.to_f64());
        runs.retain(|run| run.total() > 0.0 && (lowest..=highest).contains(&run.price()));

        let since = self.steady.begin(
            (
                columns,
                config.auto_trade_show_pct.to_bits(),
                size_filter.to_bits(),
            ),
            now,
        );
        let largest = runs.iter().map(Run::total).fold(0.0_f64, f64::max);
        if largest <= 0.0 {
            self.steady.shown.clear();
            return (vec![], vec![]);
        }
        let largest = self.steady.scale(largest, since);

        // the bubble's notional, as the filter reads it
        let size_of = |run: &Run| {
            let price = Price::from_f64(run.price()).round_to_step(step);
            market_type.qty_in_quote_value(Qty::from_f64(run.total()), price, size_in_quote_ccy)
                as f64
        };
        let threshold = config.trade_filter_auto.then(|| {
            let mut sizes: Vec<f64> = runs.iter().map(size_of).collect();
            let wanted =
                data::chart::heatmap::auto_trade_threshold(&mut sizes, config.auto_trade_show_pct);
            self.steady.threshold(wanted, since)
        });
        let before = &self.steady.shown;
        runs.retain(|run| {
            let size = size_of(run);
            let keep = if before.contains(&run.start) {
                SteadyBubbles::KEEP
            } else {
                1.0
            };
            size > f64::from(size_filter) && threshold.is_none_or(|t| size > t * keep)
        });
        self.steady.shown = runs.iter().map(|run| run.start).collect();

        runs.into_iter()
            .map(|run| {
                let price = run.price();
                let circle = CircleInstance::bubble(
                    run.start,
                    columns,
                    ref_bucket,
                    w.y_for_average(price, base_price, step),
                    run.buy,
                    run.sell,
                    palette,
                    largest,
                    config.trade_size_scale,
                );
                let base = crate::widget::chart::kline::base_size(*market_type, run.total(), price);
                (circle, BubbleMark::of(&circle, base, price))
            })
            .unzip()
    }

    fn build_depth_profile_rects(
        &mut self,
        w: &ViewWindow,
        latest_depth: impl IntoIterator<Item = (Price, Qty, bool)>,
        base_price: Price,
        step: PriceStep,
        y_anchor: Option<Price>,
        palette: &HeatmapPalette,
        rects: &mut Vec<RectInstance>,
    ) {
        if w.depth_profile_max_width <= 0.0 {
            return;
        }

        let min_rel_y_bin = w.y_bin_for_price_texture_aligned(w.lowest, base_price, step, y_anchor);
        let max_rel_y_bin =
            w.y_bin_for_price_texture_aligned(w.highest, base_price, step, y_anchor);
        if max_rel_y_bin < min_rel_y_bin {
            return;
        }

        let len = (max_rel_y_bin - min_rel_y_bin + 1) as usize;

        self.depth_profile_bid_acc.resize(len, Qty::ZERO);
        self.depth_profile_ask_acc.resize(len, Qty::ZERO);
        self.depth_profile_bid_acc[..].fill(Qty::ZERO);
        self.depth_profile_ask_acc[..].fill(Qty::ZERO);

        let mut max_qty = Qty::ZERO;

        for (price, qty, is_bid) in latest_depth {
            if price < w.lowest || price > w.highest {
                continue;
            }

            let rel_y_bin = w.y_bin_for_price_texture_aligned(price, base_price, step, y_anchor);
            let idx = rel_y_bin - min_rel_y_bin;
            if idx < 0 || idx >= len as i64 {
                continue;
            }

            let i = idx as usize;
            let v = if is_bid {
                &mut self.depth_profile_bid_acc[i]
            } else {
                &mut self.depth_profile_ask_acc[i]
            };

            *v += qty;
            max_qty = max_qty.max(*v);
        }

        if max_qty.is_zero() {
            return;
        }

        self.depth_profile_scale_max_qty = Some(max_qty);

        for i in 0..len {
            let rel_y_bin = min_rel_y_bin + i as i64;
            let y = w.y_center_for_bin(rel_y_bin);

            for (is_bid, qty) in [
                (true, self.depth_profile_bid_acc[i]),
                (false, self.depth_profile_ask_acc[i]),
            ] {
                if !qty.is_zero() {
                    rects.push(RectInstance::depth_profile_bar(
                        y, qty, max_qty, is_bid, w, palette,
                    ));
                    self.depth_profile_rows.push((y, qty, is_bid));
                }
            }
        }
    }

    fn build_volume_strip_rects(
        &mut self,
        w: &ViewWindow,
        trades: &TimeSeries<HeatmapDataPoint>,
        ref_bucket: i64,
        palette: &HeatmapPalette,
        rects: &mut Vec<RectInstance>,
    ) {
        if w.volume_area_max_height <= 0.0 {
            return;
        }
        let cols_per_x_bin =
            super::scene::pipeline::rectangle::bar_buckets(w.cam_scale * w.column_width_world);

        let start_bucket = (w.earliest / w.aggr_time) as i64;
        let latest_bucket = (w.latest_vis / w.aggr_time) as i64;

        let min_x_bin = start_bucket.div_euclid(cols_per_x_bin);
        let max_x_bin = latest_bucket.div_euclid(cols_per_x_bin);
        if max_x_bin < min_x_bin {
            return;
        }

        // Accumulate buy/sell volumes into bins
        let bins_len = (max_x_bin - min_x_bin + 1) as usize;
        self.volume_acc.resize(bins_len, (Qty::ZERO, Qty::ZERO));
        self.volume_acc
            .iter_mut()
            .for_each(|e| *e = (Qty::ZERO, Qty::ZERO));
        self.volume_touched.clear();

        for (time, dp) in trades
            .datapoints
            .range(UnixMs::new(w.earliest)..=UnixMs::new(w.latest_vis))
        {
            let bucket = (time.as_u64() / w.aggr_time) as i64;
            let x_bin = bucket.div_euclid(cols_per_x_bin);
            let idx = (x_bin - min_x_bin) as usize;

            if idx >= bins_len {
                continue;
            }

            let (buy, sell) = dp.buy_sell;
            if buy.is_zero() && sell.is_zero() {
                continue;
            }

            let e = &mut self.volume_acc[idx];
            let was_zero = e.0.is_zero() && e.1.is_zero();
            e.0 += buy;
            e.1 += sell;
            if was_zero {
                self.volume_touched.push(idx);
            }
        }

        if self.volume_touched.is_empty() {
            return;
        }

        self.volume_touched.sort_unstable();
        self.volume_touched.dedup();

        // Find max total volume
        let mut max_total = Qty::ZERO;
        for &idx in &self.volume_touched {
            let (buy, sell) = self.volume_acc[idx];
            max_total = max_total.max(buy + sell);
        }
        if max_total.is_zero() {
            return;
        }

        self.volume_strip_scale_max_qty = Some(max_total);

        // Build rectangle instances
        for &idx in &self.volume_touched {
            let (buy, sell) = self.volume_acc[idx];
            let total_qty = buy + sell;
            if total_qty.is_zero() {
                continue;
            }

            let x_bin = min_x_bin + idx as i64;
            let start_bucket = x_bin * cols_per_x_bin;
            let end_bucket_excl = (start_bucket + cols_per_x_bin).min(latest_bucket + 1);
            if end_bucket_excl <= start_bucket {
                continue;
            }

            let x0_bin = (start_bucket - ref_bucket).clamp(i32::MIN as i64, i32::MAX as i64) as i32;
            let x1_bin =
                (end_bucket_excl - ref_bucket).clamp(i32::MIN as i64, i32::MAX as i64) as i32;

            rects.push(RectInstance::volume_bar(
                buy, sell, max_total, x0_bin, x1_bin, w, palette,
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::widget::chart::heatmap::scene::{camera::Camera, cell::Cell};
    use crate::widget::chart::heatmap::view::{ViewConfig, ViewInputs};
    use data::chart::Basis;
    use exchange::Trade;
    use std::time::Duration;

    const AGGR: u64 = 100;

    fn window(latest: u64, base: f64) -> ViewWindow {
        let mut cell = Cell::default();
        cell.set_width_world(0.04);
        let config = ViewConfig {
            depth_profile_col_width_px: 100.0,
            volume_strip_height_pct: 0.1,
            volume_profile_width_pct: 0.1,
            max_steps_per_y_bin: 100,
        };
        let input = ViewInputs {
            aggr_time: AGGR,
            latest_time_data: latest,
            latest_time_render: latest,
            base_price: Price::from_f64(base),
            step: step(),
            cell,
        };
        ViewWindow::compute(
            config,
            &Camera::default(),
            iced::Size::new(900.0, 600.0),
            input,
        )
        .expect("a view")
    }

    fn step() -> PriceStep {
        PriceStep {
            units: Price::from_f64(0.05).units,
        }
    }

    fn trades(until: u64) -> Vec<Trade> {
        let mut seed = 88_172_645_463_325_252_u64;
        let mut random = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        (0..until / 40)
            .map(|i| Trade {
                time: UnixMs::new(1_000_000 + i * 40),
                aggregate_id: i,
                is_sell: random(2) == 0,
                price: Price::from_f64(100.0 + random(40) as f64 * 0.05),
                // now and then one far larger than the rest
                qty: Qty::from_f64(if random(120) == 0 {
                    600.0
                } else {
                    1.0 + random(60) as f64
                }),
            })
            .collect()
    }

    #[test]
    fn bubbles_neither_blink_nor_jump_while_the_market_runs() {
        let (blinks, jump) = watch(true);
        assert_eq!(blinks, 0);
        assert!(jump < 4.0, "a bubble's radius jumped {jump} px");
        // each build on its own, as before: the filter and the scale of the moment
        let (blinks, jump) = watch(false);
        assert!(blinks > 0 && jump > 4.0, "{blinks} blinks, {jump} px");
    }

    /// Bubbles shown or hidden more than once, and the largest change of a finished one's radius.
    fn watch(steady: bool) -> (usize, f32) {
        let palette = HeatmapPalette::from_theme(&iced::Theme::Dark);
        let config = Config::default();
        let all = trades(60_000);
        let start = Instant::now();
        let mut builder = InstanceBuilder::default();
        let mut series =
            TimeSeries::<HeatmapDataPoint>::new(Basis::Time(exchange::Timeframe::MS100), step());
        // first column -> (shown, times it changed between shown and hidden, radius, y)
        let mut seen: std::collections::BTreeMap<i32, (bool, u32, f32, f32)> = Default::default();
        let mut jump = 0.0_f32;
        let mut left = 0;
        for (n, chunk) in all.chunks(5).enumerate() {
            series.ingest_timed_trades(chunk);
            let latest = chunk[4].time.as_u64() / AGGR * AGGR;
            let w = window(latest, 101.0);
            if !steady {
                builder = InstanceBuilder::default();
            }
            let (circles, _) = builder.build_bubbles(
                &w,
                &series,
                Price::from_f64(101.0),
                step(),
                0,
                &palette,
                &config,
                &MarketKind::LinearPerps,
                start + Duration::from_millis(n as u64 * 200),
            );
            let forming = (latest / AGGR) as i32 - 2 * w.bubble_columns() as i32;
            let shown: std::collections::BTreeMap<i32, _> =
                circles.iter().map(|c| (c.x_bin_rel, c)).collect();
            left = (w.earliest / AGGR) as i32 + 2 * w.bubble_columns() as i32;
            for (x, state) in seen.range_mut(left..forming) {
                match shown.get(x) {
                    Some(circle) => {
                        state.1 += u32::from(!state.0);
                        if state.0 {
                            jump = jump.max((circle.radius_px - state.2).abs());
                            assert_eq!(circle.y_world, state.3);
                        }
                        *state = (true, state.1, circle.radius_px, circle.y_world);
                    }
                    None => {
                        state.1 += u32::from(state.0);
                        state.0 = false;
                    }
                }
            }
            for (x, c) in shown.range(..forming) {
                seen.entry(*x).or_insert((true, 0, c.radius_px, c.y_world));
            }
        }
        assert!(left > 0 && seen.len() > 50, "{} bubbles", seen.len());
        let blinks = seen.values().filter(|s| s.1 > 1).count();
        println!(
            "steady {steady}: {} bubbles, {blinks} blink, {jump:.1} px",
            seen.len()
        );
        (blinks, jump)
    }
}
