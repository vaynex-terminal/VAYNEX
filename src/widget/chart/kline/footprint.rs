use super::composition::MarkKind;
use super::footprint_reads::{self, Row};
use super::painting::PaintInputs;
use super::painting::PixelGeometry;
use super::scene::Scene;
use super::{CHAR_W, TEXT_SIZE};
use crate::style;
use data::chart::kline::footprint::{ClusterKind, KlineTrades};
use data::chart::kline::poc::{NPoc, PocFillAt};
use data::chart::kline::series::KlineSeries;
use data::chart::kline::viewport::{TickIndex, XAxis};
use data::chart::kline::{
    CandlestickColorSlot, CandlestickConfig, FootprintCandleBody, FootprintConfig,
    FootprintPocColorSlot, FootprintStatsRow,
};
use data::config::theme::ACCENT_COUNT;
use data::config::theme::{composite_color, contrast_ratio};
use exchange::UnixMs;
use exchange::unit::{Price, PriceStep, Qty};
use iced::theme::palette::Extended;
use iced::widget::canvas;
use iced::{Point, Rectangle, Size};
use std::collections::BTreeMap;

pub(super) struct PixelRows {
    top: f32,
    height: f32,
    pub(super) bucket_height: f32,
    quantities: Vec<(Qty, Qty)>,
    touched: Vec<usize>,
}

impl PixelRows {
    pub(super) fn new(plot: Rectangle, pixels: PixelGeometry) -> Self {
        let pixel_ratio = pixels.ratio();
        let origin_y = pixels.origin().y;
        let top_physical = ((plot.y + origin_y) * pixel_ratio).floor() as i32;
        let bottom_physical = ((plot.y + plot.height + origin_y) * pixel_ratio).ceil() as i32;
        let bucket_count = bottom_physical.saturating_sub(top_physical) as usize;
        let bucket_height = 1.0 / pixel_ratio;
        Self {
            top: top_physical as f32 / pixel_ratio - origin_y,
            height: bucket_count as f32 / pixel_ratio,
            bucket_height,
            quantities: vec![(Qty::ZERO, Qty::ZERO); bucket_count],
            touched: Vec::new(),
        }
    }

    pub(super) fn add(&mut self, y: f32, buy: Qty, sell: Qty) {
        let offset = y - self.top;
        let half_bucket = self.bucket_height * 0.5;
        if !offset.is_finite()
            || offset < -half_bucket
            || offset > self.height + half_bucket
            || self.quantities.is_empty()
        {
            return;
        }
        let index = (offset / self.bucket_height)
            .floor()
            .clamp(0.0, self.quantities.len().saturating_sub(1) as f32)
            as usize;
        if let Some(row) = self.quantities.get_mut(index) {
            let was_empty = row.0.is_zero() && row.1.is_zero();
            row.0 += buy;
            row.1 += sell;
            if was_empty && (!row.0.is_zero() || !row.1.is_zero()) {
                self.touched.push(index);
            }
        }
    }

    pub(super) fn max_qty(&self, kind: ClusterKind) -> Qty {
        self.touched
            .iter()
            .map(|&index| {
                let (buy, sell) = self.quantities[index];
                match kind {
                    ClusterKind::BidAsk
                    | ClusterKind::BidAskDelta
                    | ClusterKind::Imbalance
                    | ClusterKind::Heatmap
                    | ClusterKind::Table => buy.max(sell),
                    ClusterKind::VolumeProfile | ClusterKind::Compact => buy + sell,
                    ClusterKind::DeltaProfile => buy.abs_diff(sell),
                }
            })
            .max()
            .unwrap_or_default()
    }

    pub(super) fn rows(&self) -> impl Iterator<Item = (f32, Qty, Qty)> + '_ {
        let mut touched = self.touched.clone();
        touched.sort_unstable();
        touched.into_iter().filter_map(|index| {
            let (buy, sell) = self.quantities[index];
            (!buy.is_zero() || !sell.is_zero()).then_some((
                self.top + (index as f32 + 0.5) * self.bucket_height,
                buy,
                sell,
            ))
        })
    }
}

pub(super) fn row_height(
    scene: &Scene,
    price: Price,
    tick_size: PriceStep,
    anchor: Option<f32>,
) -> f32 {
    let current_y = scene.map_primary_plot_with_anchor_f32(price.to_f32_lossy(), anchor);
    let Some(next_price) = price.checked_add_steps(1, tick_size) else {
        return 0.0;
    };
    let next_y = scene.map_primary_plot_with_anchor_f32(next_price.to_f32_lossy(), anchor);
    (current_y - next_y).abs()
}

/// Height a footprint cell needs to print its Bid x Ask numbers.
const FOOTPRINT_READABLE_ROW_PX: f32 = 12.0;

/// How many price rows of `tick_size` form one footprint cell, so that every cell is tall
/// enough to print its numbers (ATAS / TradingView "auto" row size). Rounded to 1-2-5 steps
/// so the grouping stays stable while zooming.
pub(super) fn footprint_row_group(scene: &Scene, tick_size: PriceStep, anchor: Option<f32>) -> i64 {
    let (low, high) = scene.primary_domain_value_range();
    let row_px = [low, high]
        .into_iter()
        .map(|price| row_height(scene, price, tick_size, anchor))
        .filter(|h| h.is_finite() && *h > 0.0)
        .fold(f32::INFINITY, f32::min);
    if !row_px.is_finite() || row_px >= FOOTPRINT_READABLE_ROW_PX {
        return 1;
    }
    let needed = (FOOTPRINT_READABLE_ROW_PX / row_px).ceil() as i64;
    let mut decade = 1_i64;
    loop {
        for factor in [1, 2, 5] {
            let group = decade * factor;
            if group >= needed {
                return group;
            }
        }
        if decade > 1_000_000 {
            return needed;
        }
        decade *= 10;
    }
}

/// Buy / sell per group of `group` price rows, keyed by the group's lowest price.
fn grouped_footprint_rows(
    footprint: &KlineTrades,
    tick_size: PriceStep,
    group: i64,
) -> Vec<(Price, Qty, Qty)> {
    let group_step = PriceStep {
        units: tick_size.units.saturating_mul(group),
    };
    // `trades` is a hash map: group through an ordered map
    let mut rows: BTreeMap<Price, (Qty, Qty)> = BTreeMap::new();
    for (price, trades) in footprint.rows() {
        let row = rows.entry(price.floor_to_step(group_step)).or_default();
        row.0 += trades.buy_qty;
        row.1 += trades.sell_qty;
    }
    rows.into_iter()
        .map(|(price, (buy, sell))| (price, buy, sell))
        .collect()
}

fn grouped_max_qty(kind: ClusterKind, rows: &[(Price, Qty, Qty)]) -> Qty {
    rows.iter()
        .map(|&(_, buy, sell)| match kind {
            ClusterKind::BidAsk
            | ClusterKind::BidAskDelta
            | ClusterKind::Imbalance
            | ClusterKind::Heatmap
            | ClusterKind::Table => buy.max(sell),
            ClusterKind::VolumeProfile | ClusterKind::Compact => buy + sell,
            ClusterKind::DeltaProfile => buy.abs_diff(sell),
        })
        .max()
        .unwrap_or_default()
}

pub(super) fn coalesce_price_rows(
    scene: &Scene,
    tick_size: PriceStep,
    anchor: Option<f32>,
    pixels: PixelGeometry,
) -> bool {
    let pixel_ratio = pixels.ratio();
    let (low, high) = scene.primary_domain_value_range();
    [low, high].into_iter().all(|price| {
        let row_height = row_height(scene, price, tick_size, anchor);
        row_height.is_finite() && row_height * pixel_ratio < 1.0
    })
}

const FOOTPRINT_TEXT_HORIZONTAL_INSET_PX: f32 = 2.0;
const FOOTPRINT_TEXT_VERTICAL_INSET_PX: f32 = 1.0;
const FOOTPRINT_TEXT_SIZE_STEP_PX: f32 = 1.0;
const FOOTPRINT_TEXT_TYPICAL_CHARS: usize = 4;
const FOOTPRINT_TEXT_MIN_SIZE_PX: f32 = 6.0;

#[derive(Clone, Copy, Debug)]
enum FootprintTextMode {
    Hidden,
    FixedSize(f32),
    Compact(f32),
}

impl FootprintTextMode {
    fn size(self) -> Option<f32> {
        match self {
            Self::Hidden => None,
            Self::FixedSize(size) | Self::Compact(size) => Some(size),
        }
    }

    fn quantity(self, value: f64) -> String {
        if matches!(self, Self::Compact(_)) {
            fmt_qty_compact(value)
        } else {
            fmt_qty(value)
        }
    }

    fn row_intersects_plot(
        self,
        y: f32,
        row_height: f32,
        min_row_height: f32,
        plot: Rectangle,
    ) -> bool {
        // Keep edge text whose glyphs extend beyond the row's background rectangle.
        let half_height =
            (row_height.max(min_row_height) * 0.5).max(self.size().unwrap_or_default());
        y + half_height >= plot.y && y - half_height <= plot.y + plot.height
    }

    fn bar_alpha(self) -> f32 {
        match self {
            Self::Hidden => 1.0,
            Self::FixedSize(_) | Self::Compact(_) => 0.25,
        }
    }
}

#[derive(Clone, Copy)]
struct FootprintBarExtent {
    top: f32,
    bottom: f32,
}

impl FootprintBarExtent {
    fn include_row(&mut self, center: f32, row_height: f32, text_mode: FootprintTextMode) {
        let half = (row_height * 0.5).max(text_mode.size().unwrap_or_default());
        self.top = self.top.min(center - half);
        self.bottom = self.bottom.max(center + half);
    }

    fn summary_box(
        self,
        x: f32,
        size: Size,
        plot: Rectangle,
        cells_bottom: f32,
        legend: &[Rectangle],
    ) -> Option<Rectangle> {
        const CLEARANCE: f32 = 4.0;
        let left = x - size.width * 0.5;
        if left < plot.x || left + size.width > plot.x + plot.width {
            return None;
        }
        [self.top - size.height - CLEARANCE, self.bottom + CLEARANCE]
            .into_iter()
            .map(|y| Rectangle {
                x: left,
                y,
                width: size.width,
                height: size.height,
            })
            .find(|rect| {
                rect.y >= plot.y
                    && rect.y + rect.height <= cells_bottom
                    && !legend.iter().any(|row| row.intersects(rect))
            })
            .inspect(|rect| BAR_BOXES.with(|boxes| boxes.borrow_mut().push(*rect)))
    }

    fn paint_compact_delta(
        self,
        frame: &mut PaintInputs,
        x: f32,
        width: f32,
        delta: f64,
        color: iced::Color,
        plot: Rectangle,
        cells_bottom: f32,
        legend: &[Rectangle],
    ) {
        let Some((text, size)) = compact_delta_label(delta, width) else {
            return;
        };
        let label = Size::new(text.len() as f32 * size * 0.6, size + 2.0);
        let Some(rect) = self.summary_box(x, label, plot, cells_bottom, legend) else {
            return;
        };
        frame.fill_text(canvas::Text {
            content: text,
            position: Point::new(x, rect.y + rect.height * 0.5),
            color,
            size: size.into(),
            align_x: iced::Alignment::Center.into(),
            align_y: iced::Alignment::Center.into(),
            font: style::MONO,
            ..Default::default()
        });
    }
}

struct FootprintImbalance<'a> {
    footprint: &'a KlineTrades,
    price: Price,
    tick_size: PriceStep,
    threshold_percent: usize,
    ignore_zeros: bool,
    color: iced::Color,
}

#[cfg(test)]
mod footprint_summary_tests {
    use super::*;

    #[test]
    fn hover_box_reads_volume_imbalance_and_poc() {
        let tick = exchange::unit::MinTicksize::new(-1);
        let row = |buy: f64, sell: f64, above_buy, below_sell, poc| FootprintInspectRow {
            others: 0.0,
            busiest: false,
            low: Price::from_f64(100.0),
            high: Price::from_f64(100.0),
            buy,
            sell,
            y: 0.0,
            height: 1.0,
            x: 0.0,
            above_buy,
            below_sell,
            poc,
        };
        // Ask 9 against a Bid of 2 one row down: 4.5x, past the default 300%
        let lines = inspect_row_lines(
            &row(9.0, 1.0, Some(5.0), Some(2.0), true),
            tick,
            20.0,
            200,
            true,
        );
        let text: Vec<&str> = lines.iter().map(|l| l.0.as_str()).collect();
        assert!(text[0].contains("POC"), "{text:?}");
        assert!(text[1].contains("Vol 10"), "{text:?}");
        assert!(
            text.iter()
                .any(|t| t.starts_with("Buy imbalance: Ask 4.5x")),
            "{text:?}"
        );
        assert!(
            !text.iter().any(|t| t.starts_with("Sell imbalance")),
            "{text:?}"
        );
        // balanced row: nothing more than the three lines
        let lines = inspect_row_lines(
            &row(3.0, 3.0, Some(3.0), Some(3.0), false),
            tick,
            20.0,
            200,
            true,
        );
        assert_eq!(lines.len(), 3);
    }

    #[test]
    fn narrow_cells_abbreviate_without_changing_the_stored_quantity() {
        let layout = FootprintColumnLayout::new(0.0, 40.0, false);
        let value = 50_260.0;
        let mode = resolve_footprint_text_mode(layout, ClusterKind::BidAsk, 14.0, value, 0.0);
        assert!(matches!(mode, FootprintTextMode::Compact(6.0)));
        assert_eq!(mode.quantity(value), "50k");
        assert_eq!(fmt_qty(value), "50.3k");
        assert_eq!(fmt_qty_compact(0.00012), fmt_qty(0.00012));
    }

    #[test]
    fn short_cells_remain_visible_when_another_row_has_a_long_number() {
        let layout = FootprintColumnLayout::new(0.0, 40.0, false);
        assert_eq!(
            resolve_footprint_text_mode(layout, ClusterKind::BidAsk, 14.0, 700.0, 0.0).size(),
            Some(6.0)
        );
        assert_eq!(
            resolve_footprint_text_mode(layout, ClusterKind::BidAsk, 14.0, 0.00012, 0.0).size(),
            None
        );
        assert_eq!(
            resolve_footprint_text_mode(layout, ClusterKind::VolumeProfile, 14.0, 0.00012, 0.0)
                .size(),
            Some(9.0)
        );
        assert_eq!(
            resolve_footprint_text_mode(layout, ClusterKind::BidAsk, 5.0, 700.0, 0.0).size(),
            None
        );
    }

    #[test]
    fn merged_footprint_rows_show_their_share_of_the_whole_bar() {
        use data::chart::kline::footprint::GroupedTrades;
        let first = Price::from_f64(100.0);
        let second = Price::from_f64(101.0);
        let mut footprint = KlineTrades::default();
        footprint.trades.insert(
            first,
            GroupedTrades {
                buy_qty: Qty::from_f64(20.0),
                ..Default::default()
            },
        );
        footprint.trades.insert(
            second,
            GroupedTrades {
                buy_qty: Qty::from_f64(40.0),
                sell_qty: Qty::from_f64(40.0),
                ..Default::default()
            },
        );
        let rows = grouped_footprint_rows(
            &footprint,
            PriceStep {
                units: Price::from_f64(1.0).units,
            },
            2,
        );
        assert_eq!(rows.len(), 1);
        PCT_MODE.set(true);
        set_footprint_percent_base(&footprint);
        let result = (fmt_qty(rows[0].1.to_f64()), fmt_qty(rows[0].2.to_f64()));
        PCT_MODE.set(false);
        PCT_BASE.set(None);
        assert_eq!(result, ("60%".into(), "40%".into()));
    }

    #[test]
    fn summary_clears_tall_merged_rows_and_text_taller_than_raw_rows() {
        let plot = Rectangle::new(Point::ORIGIN, Size::new(500.0, 400.0));
        let size = Size::new(36.0, 24.0);
        for (row_height, text_size) in [(3.0, 11.0), (27.0, 8.0)] {
            let mut extent = FootprintBarExtent {
                top: 102.0,
                bottom: 160.0,
            };
            extent.include_row(100.0, row_height, FootprintTextMode::FixedSize(text_size));
            let rect = extent.summary_box(80.0, size, plot, 340.0, &[]).unwrap();
            assert_eq!(
                rect.y + rect.height + 4.0,
                100.0 - (row_height * 0.5).max(text_size)
            );
        }
    }

    #[test]
    fn summary_uses_clear_space_below_or_skips_when_both_sides_are_blocked() {
        let plot = Rectangle::new(Point::ORIGIN, Size::new(500.0, 400.0));
        let legend = [Rectangle::new(Point::ORIGIN, Size::new(230.0, 58.0))];
        let extent = FootprintBarExtent {
            top: 68.0,
            bottom: 210.0,
        };
        let size = Size::new(36.0, 24.0);
        assert_eq!(
            extent
                .summary_box(80.0, size, plot, 340.0, &legend)
                .unwrap()
                .y,
            214.0
        );
        assert_eq!(
            extent
                .summary_box(300.0, size, plot, 340.0, &legend)
                .unwrap()
                .y,
            40.0
        );
        assert!(
            extent
                .summary_box(80.0, size, plot, 230.0, &legend)
                .is_none()
        );
        assert!(
            extent
                .summary_box(8.0, size, plot, 340.0, &legend)
                .is_none()
        );
    }

    #[test]
    fn compact_delta_keeps_short_and_long_values_at_the_same_zoom() {
        assert_eq!(compact_delta_label(912_000.0, 19.0).unwrap().0, "912k");
        assert_eq!(compact_delta_label(-3_570_000.0, 19.0).unwrap().0, "-3.6m");
        assert_eq!(compact_delta_label(-822_000.0, 17.0).unwrap().0, "-.8m");
        assert!(compact_delta_label(912_000.0, 16.0).is_none());
        assert!(compact_delta_label(-3_570_000.0, 16.0).is_none());
        for width in [17., 19., 22., 24., 32.] {
            for value in [
                0.,
                36.,
                -24.,
                2_490.,
                -898_000.,
                1_230_000.,
                -3_570_000.,
                -24_000_000.,
            ] {
                let (text, size) = compact_delta_label(value, width).unwrap();
                assert!(text.len() as f32 * size * 0.6 <= width - 0.9);
            }
        }
    }
}

impl<'a> FootprintImbalance<'a> {
    fn new(
        footprint: &'a KlineTrades,
        price: Price,
        tick_size: PriceStep,
        threshold_percent: usize,
        ignore_zeros: bool,
        color: iced::Color,
    ) -> Self {
        Self {
            footprint,
            price,
            tick_size,
            threshold_percent,
            ignore_zeros,
            color,
        }
    }

    fn sides(&self, sell_qty: f64, buy_qty: f64) -> ImbalanceSides {
        let higher_buy_qty = self
            .price
            .checked_add_steps(1, self.tick_size)
            .map(|price| {
                self.footprint
                    .rows()
                    .get(&price)
                    .map_or(0.0, |group| group.buy_qty.to_f64())
            });
        let lower_sell_qty = self
            .price
            .checked_add_steps(-1, self.tick_size)
            .map(|price| {
                self.footprint
                    .rows()
                    .get(&price)
                    .map_or(0.0, |group| group.sell_qty.to_f64())
            });

        ImbalanceSides {
            sell: higher_buy_qty.is_some_and(|diagonal_qty| {
                exceeds_diagonal_threshold(
                    sell_qty,
                    diagonal_qty,
                    self.threshold_percent,
                    self.ignore_zeros,
                )
            }),
            buy: lower_sell_qty.is_some_and(|diagonal_qty| {
                exceeds_diagonal_threshold(
                    buy_qty,
                    diagonal_qty,
                    self.threshold_percent,
                    self.ignore_zeros,
                )
            }),
        }
    }
}

#[derive(Clone, Copy)]
struct ImbalanceSides {
    sell: bool,
    buy: bool,
}

fn exceeds_diagonal_threshold(
    qty: f64,
    diagonal_qty: f64,
    threshold_percent: usize,
    ignore_zeros: bool,
) -> bool {
    if ignore_zeros && (qty <= 0.0 || diagonal_qty <= 0.0) {
        return false;
    }

    let required_qty = diagonal_qty * (100 + threshold_percent) as f64 / 100.0;
    qty > required_qty
}

#[derive(Clone, Copy, Debug)]
struct FootprintLane {
    left: f32,
    width: f32,
}

impl FootprintLane {
    fn right(self) -> f32 {
        self.left + self.width
    }
}

#[derive(Clone, Copy, Debug)]
struct FootprintColumnLayout {
    sell_cluster: FootprintLane,
    sell_marker: Option<FootprintLane>,
    candle: FootprintLane,
    buy_marker: Option<FootprintLane>,
    buy_cluster: FootprintLane,
    profile_cluster: FootprintLane,
    readability: data::chart::kline::TextReadability,
}

impl FootprintColumnLayout {
    fn new(x_center: f32, width: f32, reserve_marker_lanes: bool) -> Self {
        let width = width.max(1.0);
        let marker_width = if reserve_marker_lanes && width >= 12.0 {
            (width * 0.08).clamp(1.0, 3.0)
        } else {
            0.0
        };
        let marker_gap = if marker_width > 0.0 {
            (width * 0.02).clamp(0.5, 1.5)
        } else {
            0.0
        };
        let left = x_center - width * 0.5;
        let cluster_left = left + marker_width + marker_gap;
        let profile_cluster = FootprintLane {
            left: cluster_left,
            width: (width - 2.0 * (marker_width + marker_gap)).max(0.0),
        };
        let cluster_width = profile_cluster.width * 0.5;
        let sell_marker = (marker_width > 0.0).then_some(FootprintLane {
            left,
            width: marker_width,
        });
        let sell_cluster = FootprintLane {
            left: profile_cluster.left,
            width: cluster_width,
        };
        let candle = FootprintLane { left, width };
        let buy_cluster = FootprintLane {
            left: sell_cluster.right(),
            width: profile_cluster.right() - sell_cluster.right(),
        };
        let buy_marker = (marker_width > 0.0).then_some(FootprintLane {
            left: profile_cluster.right() + marker_gap,
            width: marker_width,
        });

        Self {
            sell_cluster,
            sell_marker,
            candle,
            buy_marker,
            buy_cluster,
            profile_cluster,
            readability: Default::default(),
        }
    }

    fn with_center_candle(mut self) -> Self {
        let center = self.candle_center();
        let width = (self.candle.width * 0.075).clamp(2.0, 7.0);
        let inset = (width * 0.5 + 1.0).min(self.minimum_cluster_width() * 0.25);
        self.candle = FootprintLane {
            left: center - width * 0.5,
            width,
        };
        self.sell_cluster.width -= inset;
        self.buy_cluster.left += inset;
        self.buy_cluster.width -= inset;
        self
    }

    fn with_candle_placement(mut self, body: FootprintCandleBody) -> Self {
        use FootprintCandleBody as Body;
        match body {
            Body::Center => self.with_center_candle(),
            Body::Left | Body::Right => {
                let old = self.candle;
                let width = (old.width * 0.09).clamp(1.0, 8.0).min(old.width * 0.25);
                let reserved = (width + 2.0).min(old.width * 0.4);
                let scale = (old.width - reserved) / old.width;
                let start = if body == Body::Left {
                    old.left + reserved
                } else {
                    old.left
                };
                let remap = |lane: FootprintLane| FootprintLane {
                    left: start + (lane.left - old.left) * scale,
                    width: lane.width * scale,
                };
                self.sell_cluster = remap(self.sell_cluster);
                self.buy_cluster = remap(self.buy_cluster);
                self.profile_cluster = remap(self.profile_cluster);
                self.sell_marker = self.sell_marker.map(remap);
                self.buy_marker = self.buy_marker.map(remap);
                self.candle = FootprintLane {
                    left: if body == Body::Left {
                        old.left
                    } else {
                        old.right() - width
                    },
                    width,
                };
                self
            }
            _ => self,
        }
    }

    fn candle_center(self) -> f32 {
        self.candle.left + self.candle.width * 0.5
    }

    fn candle_width(self) -> f32 {
        self.candle.width
    }

    fn minimum_cluster_width(self) -> f32 {
        self.sell_cluster.width.min(self.buy_cluster.width)
    }

    fn cell_foreground(self, cell: iced::Color, palette: &Extended) -> iced::Color {
        if self.readability.high_contrast {
            super::readable_foreground(
                self.readability,
                palette.background.base.text,
                composite_color(cell, palette.background.base.color),
            )
        } else {
            footprint_table_text_color(cell, palette)
        }
    }
}

fn resolve_footprint_text_mode(
    layout: FootprintColumnLayout,
    kind: ClusterKind,
    row_height: f32,
    sell: f64,
    buy: f64,
) -> FootprintTextMode {
    let lane_width = match kind {
        ClusterKind::VolumeProfile | ClusterKind::DeltaProfile | ClusterKind::Compact => {
            layout.profile_cluster.width
        }
        ClusterKind::BidAskDelta => layout.profile_cluster.width / 3.0,
        _ => layout.minimum_cluster_width(),
    };
    let available_width = lane_width - FOOTPRINT_TEXT_HORIZONTAL_INSET_PX * 2.0;
    let available_height = row_height - FOOTPRINT_TEXT_VERTICAL_INSET_PX;
    let per_char = CHAR_W / TEXT_SIZE;
    if available_width < per_char * FOOTPRINT_TEXT_MIN_SIZE_PX
        || available_height < FOOTPRINT_TEXT_MIN_SIZE_PX
    {
        return FootprintTextMode::Hidden;
    }
    let chars = footprint_text_content_length(kind, sell, buy, fmt_qty);
    if chars == 0 {
        return FootprintTextMode::Hidden;
    }
    // Keep ordinary labels uniform. Long values shrink independently, and
    // short values remain legible after the ordinary width no longer fits.
    let typical_size = (available_width / (FOOTPRINT_TEXT_TYPICAL_CHARS as f32 * per_char))
        .max(FOOTPRINT_TEXT_MIN_SIZE_PX);
    let size_for = |chars: usize| {
        let fitted = available_height
            .min(available_width / (chars.max(1) as f32 * per_char))
            .min(typical_size)
            .min(TEXT_SIZE * layout.readability.scale());
        (fitted / FOOTPRINT_TEXT_SIZE_STEP_PX).floor() * FOOTPRINT_TEXT_SIZE_STEP_PX
    };
    let text_size = size_for(chars);
    if text_size < 8.0 {
        let compact = size_for(footprint_text_content_length(
            kind,
            sell,
            buy,
            fmt_qty_compact,
        ));
        if compact >= FOOTPRINT_TEXT_MIN_SIZE_PX && compact > text_size {
            return FootprintTextMode::Compact(compact);
        }
    }

    if text_size >= FOOTPRINT_TEXT_MIN_SIZE_PX {
        FootprintTextMode::FixedSize(text_size)
    } else {
        FootprintTextMode::Hidden
    }
}

fn footprint_text_content_length(
    cluster_kind: ClusterKind,
    sell_qty: f64,
    buy_qty: f64,
    format: fn(f64) -> String,
) -> usize {
    let formatted_length = |quantity| format(quantity).chars().count();
    let side = |qty| if qty > 0.0 { formatted_length(qty) } else { 0 };
    let delta = buy_qty - sell_qty;
    match cluster_kind {
        ClusterKind::BidAsk | ClusterKind::Imbalance | ClusterKind::Heatmap => {
            side(sell_qty).max(side(buy_qty))
        }
        ClusterKind::BidAskDelta => side(sell_qty).max(side(buy_qty)).max(if delta != 0.0 {
            formatted_length(delta.abs()) + 1
        } else {
            1
        }),
        ClusterKind::VolumeProfile | ClusterKind::Compact => side(sell_qty + buy_qty),
        ClusterKind::DeltaProfile => formatted_length(delta),
        ClusterKind::Table => formatted_length(sell_qty).max(formatted_length(buy_qty)),
    }
}

fn draw_footprint_bid_ask_row(
    frame: &mut PaintInputs,
    layout: FootprintColumnLayout,
    y: f32,
    row_height: f32,
    min_row_height: f32,
    sell_qty: f64,
    buy_qty: f64,
    max_side_qty: f64,
    text_mode: FootprintTextMode,
    palette: &Extended,
) {
    let row_height = row_height.max(min_row_height);
    let row_top = y - row_height * 0.5;
    let cell_height = (row_height - min_row_height).max(min_row_height);
    let text_size = text_mode.size();
    let sell_text = (sell_qty > 0.0 && text_size.is_some()).then(|| text_mode.quantity(sell_qty));
    let buy_text = (buy_qty > 0.0 && text_size.is_some()).then(|| text_mode.quantity(buy_qty));
    let text_y = y + text_size.unwrap_or_default() * 0.08;
    let sell_ratio = footprint_volume_alpha(sell_qty, max_side_qty);
    let buy_ratio = footprint_volume_alpha(buy_qty, max_side_qty);
    let opacity = |ratio: f32| 0.07 + 0.73 * ratio * ratio;
    let sell_color = palette.danger.base.color.scale_alpha(opacity(sell_ratio));
    let buy_color = palette.success.base.color.scale_alpha(opacity(buy_ratio));

    if sell_qty > 0.0 && layout.sell_cluster.width > 0.0 {
        let width = (layout.sell_cluster.width * sell_ratio)
            .max(min_row_height)
            .min(layout.sell_cluster.width);
        frame.fill_rectangle(
            Point::new(layout.sell_cluster.right() - width, row_top),
            Size::new(width, cell_height),
            sell_color,
        );
    }
    if buy_qty > 0.0 && layout.buy_cluster.width > 0.0 {
        let width = (layout.buy_cluster.width * buy_ratio)
            .max(min_row_height)
            .min(layout.buy_cluster.width);
        frame.fill_rectangle(
            Point::new(layout.buy_cluster.left, row_top),
            Size::new(width, cell_height),
            buy_color,
        );
    }

    if let (Some(content), Some(text_size)) = (sell_text, text_size) {
        draw_footprint_text(
            frame,
            content,
            Point::new(
                layout.sell_cluster.right() - FOOTPRINT_TEXT_HORIZONTAL_INSET_PX,
                text_y,
            ),
            text_size,
            layout.cell_foreground(sell_color, palette),
            iced::Alignment::End,
        );
    }
    if let (Some(content), Some(text_size)) = (buy_text, text_size) {
        draw_footprint_text(
            frame,
            content,
            Point::new(
                layout.buy_cluster.left + FOOTPRINT_TEXT_HORIZONTAL_INSET_PX,
                text_y,
            ),
            text_size,
            layout.cell_foreground(buy_color, palette),
            iced::Alignment::Start,
        );
    }
}

fn draw_footprint_cluster_row(
    frame: &mut PaintInputs,
    cluster_kind: ClusterKind,
    layout: FootprintColumnLayout,
    y: f32,
    row_height: f32,
    min_row_height: f32,
    sell_qty: f64,
    buy_qty: f64,
    max_cluster_qty: f64,
    text_mode: FootprintTextMode,
    palette: &Extended,
    imbalance: Option<FootprintImbalance<'_>>,
) {
    match cluster_kind {
        ClusterKind::BidAskDelta => {
            draw_footprint_bid_ask_delta_row(
                frame,
                layout,
                y,
                row_height,
                min_row_height,
                sell_qty,
                buy_qty,
                max_cluster_qty,
                text_mode,
                palette,
            );
            return;
        }
        ClusterKind::Imbalance => {
            let sides = imbalance.as_ref().map(|i| i.sides(sell_qty, buy_qty));
            draw_footprint_imbalance_row(
                frame,
                layout,
                y,
                row_height,
                min_row_height,
                sell_qty,
                buy_qty,
                max_cluster_qty,
                text_mode,
                palette,
                sides,
            );
            return;
        }
        ClusterKind::Heatmap => {
            draw_footprint_heatmap_row(
                frame,
                layout,
                y,
                row_height,
                min_row_height,
                sell_qty,
                buy_qty,
                max_cluster_qty,
                text_mode,
                palette,
            );
            return;
        }
        ClusterKind::BidAsk => draw_footprint_bid_ask_row(
            frame,
            layout,
            y,
            row_height,
            min_row_height,
            sell_qty,
            buy_qty,
            max_cluster_qty,
            text_mode,
            palette,
        ),
        ClusterKind::VolumeProfile | ClusterKind::Compact => draw_footprint_volume_profile_row(
            frame,
            layout,
            y,
            row_height,
            min_row_height,
            sell_qty,
            buy_qty,
            max_cluster_qty,
            text_mode,
            palette,
        ),
        ClusterKind::DeltaProfile => draw_footprint_delta_profile_row(
            frame,
            layout,
            y,
            row_height,
            min_row_height,
            sell_qty,
            buy_qty,
            max_cluster_qty,
            text_mode,
            palette,
        ),
        ClusterKind::Table => draw_footprint_table_row(
            frame,
            layout,
            y,
            row_height,
            min_row_height,
            sell_qty,
            buy_qty,
            max_cluster_qty,
            text_mode,
            palette,
        ),
    }

    let Some(imbalance) = imbalance else {
        return;
    };
    let sides = imbalance.sides(sell_qty, buy_qty);
    if !sides.sell && !sides.buy {
        return;
    }

    let cell_height = (row_height.max(min_row_height) - min_row_height).max(min_row_height);
    let row_top = y - cell_height * 0.5;

    if sides.sell
        && let Some(marker) = layout.sell_marker
    {
        frame.fill_rectangle(
            Point::new(marker.left, row_top),
            Size::new(marker.width, cell_height),
            imbalance.color,
        );
    }
    if sides.buy
        && let Some(marker) = layout.buy_marker
    {
        frame.fill_rectangle(
            Point::new(marker.left, row_top),
            Size::new(marker.width, cell_height),
            imbalance.color,
        );
    }
}

fn draw_footprint_volume_profile_row(
    frame: &mut PaintInputs,
    layout: FootprintColumnLayout,
    y: f32,
    row_height: f32,
    min_row_height: f32,
    sell_qty: f64,
    buy_qty: f64,
    max_cluster_qty: f64,
    text_mode: FootprintTextMode,
    palette: &Extended,
) {
    let row_height = row_height.max(min_row_height);
    let cell_height = (row_height - min_row_height).max(min_row_height);
    let total_qty = sell_qty + buy_qty;
    if total_qty <= 0.0 || max_cluster_qty <= 0.0 {
        return;
    }

    let total_width = ((total_qty / max_cluster_qty).clamp(0.0, 1.0) as f32
        * layout.profile_cluster.width)
        .max(min_row_height)
        .min(layout.profile_cluster.width);
    let sell_width = total_width * (sell_qty / total_qty) as f32;
    let bar_alpha = text_mode.bar_alpha();

    if sell_width > 0.0 {
        frame.fill_rectangle(
            Point::new(layout.profile_cluster.left, y - cell_height * 0.5),
            Size::new(sell_width, cell_height),
            palette.danger.base.color.scale_alpha(bar_alpha),
        );
    }
    if total_width - sell_width > 0.0 {
        frame.fill_rectangle(
            Point::new(
                layout.profile_cluster.left + sell_width,
                y - cell_height * 0.5,
            ),
            Size::new(total_width - sell_width, cell_height),
            palette.success.base.color.scale_alpha(bar_alpha),
        );
    }

    draw_footprint_row_text(
        frame,
        total_qty,
        Point::new(
            layout.profile_cluster.left + FOOTPRINT_TEXT_HORIZONTAL_INSET_PX,
            y,
        ),
        text_mode,
        palette,
        layout.readability,
        iced::Alignment::Start,
    );
}

fn draw_footprint_delta_profile_row(
    frame: &mut PaintInputs,
    layout: FootprintColumnLayout,
    y: f32,
    row_height: f32,
    min_row_height: f32,
    sell_qty: f64,
    buy_qty: f64,
    max_cluster_qty: f64,
    text_mode: FootprintTextMode,
    palette: &Extended,
) {
    let row_height = row_height.max(min_row_height);
    let cell_height = (row_height - min_row_height).max(min_row_height);
    let delta = buy_qty - sell_qty;
    let bar_width = if max_cluster_qty > 0.0 && delta != 0.0 {
        ((delta.abs() / max_cluster_qty).clamp(0.0, 1.0) as f32 * layout.profile_cluster.width)
            .max(min_row_height)
            .min(layout.profile_cluster.width)
    } else {
        0.0
    };
    let bar_alpha = text_mode.bar_alpha();

    if bar_width > 0.0 {
        frame.fill_rectangle(
            Point::new(layout.profile_cluster.left, y - cell_height * 0.5),
            Size::new(bar_width, cell_height),
            if delta >= 0.0 {
                palette.success.base.color.scale_alpha(bar_alpha)
            } else {
                palette.danger.base.color.scale_alpha(bar_alpha)
            },
        );
    }

    draw_footprint_row_text(
        frame,
        delta,
        Point::new(
            layout.profile_cluster.left + FOOTPRINT_TEXT_HORIZONTAL_INSET_PX,
            y,
        ),
        text_mode,
        palette,
        layout.readability,
        iced::Alignment::Start,
    );
}

fn draw_footprint_table_row(
    frame: &mut PaintInputs,
    layout: FootprintColumnLayout,
    y: f32,
    row_height: f32,
    min_row_height: f32,
    sell_qty: f64,
    buy_qty: f64,
    max_cluster_qty: f64,
    text_mode: FootprintTextMode,
    palette: &Extended,
) {
    let row_height = row_height.max(min_row_height);
    let cell_height = (row_height - min_row_height).max(min_row_height);
    let sell_alpha = footprint_volume_alpha(sell_qty, max_cluster_qty);
    let buy_alpha = footprint_volume_alpha(buy_qty, max_cluster_qty);
    let row_top = y - cell_height * 0.5;
    let sell_color = palette.danger.base.color.scale_alpha(sell_alpha);
    let buy_color = palette.success.base.color.scale_alpha(buy_alpha);
    let text_size = text_mode.size();
    let text_y = y + text_size.unwrap_or_default() * 0.08;

    frame.fill_rectangle(
        Point::new(layout.sell_cluster.left, row_top),
        Size::new(layout.sell_cluster.width, cell_height),
        palette.background.base.color,
    );
    frame.fill_rectangle(
        Point::new(layout.buy_cluster.left, row_top),
        Size::new(layout.buy_cluster.width, cell_height),
        palette.background.base.color,
    );
    frame.fill_rectangle(
        Point::new(layout.sell_cluster.left, row_top),
        Size::new(layout.sell_cluster.width, cell_height),
        sell_color,
    );
    frame.fill_rectangle(
        Point::new(layout.buy_cluster.left, row_top),
        Size::new(layout.buy_cluster.width, cell_height),
        buy_color,
    );

    if let Some(text_size) = text_size {
        let sell_text_color = layout.cell_foreground(sell_color, palette);
        draw_footprint_text(
            frame,
            text_mode.quantity(sell_qty),
            Point::new(
                layout.sell_cluster.right() - FOOTPRINT_TEXT_HORIZONTAL_INSET_PX,
                text_y,
            ),
            text_size,
            sell_text_color,
            iced::Alignment::End,
        );
    }
    if let Some(text_size) = text_size {
        let buy_text_color = layout.cell_foreground(buy_color, palette);
        draw_footprint_text(
            frame,
            text_mode.quantity(buy_qty),
            Point::new(
                layout.buy_cluster.left + FOOTPRINT_TEXT_HORIZONTAL_INSET_PX,
                text_y,
            ),
            text_size,
            buy_text_color,
            iced::Alignment::Start,
        );
    }

    if cell_height <= min_row_height {
        return;
    }
    let grid_color = palette.background.weakest.text.scale_alpha(0.32);
    frame.fill_rectangle(
        Point::new(layout.sell_cluster.left, row_top),
        Size::new(layout.sell_cluster.width, min_row_height),
        grid_color,
    );
    frame.fill_rectangle(
        Point::new(
            layout.sell_cluster.left,
            row_top + cell_height - min_row_height,
        ),
        Size::new(layout.sell_cluster.width, min_row_height),
        grid_color,
    );
    frame.fill_rectangle(
        Point::new(layout.buy_cluster.left, row_top),
        Size::new(layout.buy_cluster.width, min_row_height),
        grid_color,
    );
    frame.fill_rectangle(
        Point::new(
            layout.buy_cluster.left,
            row_top + cell_height - min_row_height,
        ),
        Size::new(layout.buy_cluster.width, min_row_height),
        grid_color,
    );
    frame.fill_rectangle(
        Point::new(layout.sell_cluster.left, row_top),
        Size::new(min_row_height, cell_height),
        grid_color,
    );
    frame.fill_rectangle(
        Point::new(layout.sell_cluster.right() - min_row_height, row_top),
        Size::new(min_row_height, cell_height),
        grid_color,
    );
    frame.fill_rectangle(
        Point::new(layout.buy_cluster.left, row_top),
        Size::new(min_row_height, cell_height),
        grid_color,
    );
    frame.fill_rectangle(
        Point::new(layout.buy_cluster.right() - min_row_height, row_top),
        Size::new(min_row_height, cell_height),
        grid_color,
    );
}

fn draw_footprint_row_text(
    frame: &mut PaintInputs,
    quantity: f64,
    position: Point,
    text_mode: FootprintTextMode,
    palette: &Extended,
    readability: data::chart::kline::TextReadability,
    align_x: iced::Alignment,
) {
    let Some(text_size) = text_mode.size() else {
        return;
    };

    draw_footprint_text(
        frame,
        text_mode.quantity(quantity),
        position,
        text_size,
        super::readable_foreground(
            readability,
            palette.background.weakest.text,
            palette.background.base.color,
        ),
        align_x,
    );
}

fn draw_footprint_text(
    frame: &mut PaintInputs,
    content: String,
    position: Point,
    text_size: f32,
    color: iced::Color,
    align_x: iced::Alignment,
) {
    frame.fill_text(canvas::Text {
        content,
        position,
        color,
        size: text_size.into(),
        align_x: align_x.into(),
        align_y: iced::Alignment::Center.into(),
        font: style::MONO,
        ..Default::default()
    });
}

fn footprint_volume_alpha(qty: f64, max_qty: f64) -> f32 {
    if max_qty > 0.0 {
        shape((qty / max_qty).clamp(0.0, 1.0) as f32)
    } else {
        0.0
    }
}

thread_local! {
    /// The bar's volume while its rows are drawn, when numbers show as a share of it.
    static PCT_BASE: std::cell::Cell<Option<f64>> = const { std::cell::Cell::new(None) };
    /// Numbers as a share of the bar (the width they need).
    static PCT_MODE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Size contrast: cell size ratios are raised to this power.
    static CONTRAST: std::cell::Cell<f32> = const { std::cell::Cell::new(1.0) };
    /// Stored sizes are divided by this when written (Settings > Data > Show sizes as).
    static SIZE_DIV: std::cell::Cell<f64> = const { std::cell::Cell::new(1.0) };
    /// Units in one lot of the chart's market.
    static SIZE_LOT: std::cell::Cell<f64> = const { std::cell::Cell::new(1.0) };
}

/// Numbers drawn from here on are for sizes traded near `price`.
fn set_size_price(price: f64) {
    SIZE_DIV.set(data::util::size_divisor(price, SIZE_LOT.get()));
}

fn shown(q: f64) -> f64 {
    q / SIZE_DIV.get()
}

fn set_footprint_percent_base(footprint: &KlineTrades) {
    PCT_BASE.set(Some(
        footprint
            .rows()
            .values()
            .map(|group| group.total_qty().to_f64())
            .sum(),
    ));
}

/// A cell's number: its quantity, or its share of the bar's volume.
fn fmt_qty(q: f64) -> String {
    if PCT_MODE.get() {
        return match PCT_BASE.get() {
            Some(total) if total > 0.0 => {
                let pct = q / total * 100.0;
                if pct.abs() >= 9.95 {
                    format!("{pct:.0}%")
                } else {
                    format!("{pct:.1}%")
                }
            }
            _ => "00.0%".to_owned(),
        };
    }
    data::util::fmt_size_value(shown(q))
}

fn fmt_qty_compact(q: f64) -> String {
    if PCT_MODE.get() {
        return fmt_qty(q);
    }
    let q = shown(q);
    let magnitude = q.abs();
    if magnitude < 1.0 {
        return data::util::fmt_size_value(q);
    }
    let (scaled, suffix) = if magnitude >= 999_500_000.0 {
        (q / 1_000_000_000.0, "b")
    } else if magnitude >= 999_500.0 {
        (q / 1_000_000.0, "m")
    } else if magnitude >= 999.5 {
        (q / 1_000.0, "k")
    } else {
        (q, "")
    };
    if scaled.abs() >= 9.95 {
        format!("{scaled:.0}{suffix}")
    } else {
        let value = format!("{scaled:.1}");
        format!(
            "{}{suffix}",
            value.trim_end_matches('0').trim_end_matches('.')
        )
    }
}

/// A size ratio (0..1) with the user's contrast: above 1 the big cells stand out more.
fn shape(ratio: f32) -> f32 {
    let c = CONTRAST.get();
    if (c - 1.0).abs() < 1e-3 {
        ratio
    } else {
        ratio.clamp(0.0, 1.0).powf(c)
    }
}

/// The footprint's palette: the user's buy / sell colours (or the colour-blind pair) and opacity.
pub(super) fn footprint_palette(
    base: &Extended,
    colors: &data::chart::kline::FootprintColors,
    accents: &[iced::Color; ACCENT_COUNT],
) -> Extended {
    let mut p = *base;
    let (buy, sell) = if colors.colorblind {
        (
            iced::Color::from_rgb8(0, 114, 178),
            iced::Color::from_rgb8(230, 159, 0),
        )
    } else {
        (
            crate::widget::resolve_theme_color(colors.buy, base, accents),
            crate::widget::resolve_theme_color(colors.sell, base, accents),
        )
    };
    let alpha = f32::from(colors.opacity_pct.clamp(10, 100)) / 100.0;
    p.success.base.color = buy.scale_alpha(alpha);
    p.success.strong.color = buy;
    p.success.weak.color = buy.scale_alpha(0.5 * alpha);
    p.danger.base.color = sell.scale_alpha(alpha);
    p.danger.strong.color = sell;
    p.danger.weak.color = sell.scale_alpha(0.5 * alpha);
    p
}

/// Bid x Ask with each row's delta between them, the row tinted by the delta.
fn draw_footprint_bid_ask_delta_row(
    frame: &mut PaintInputs,
    layout: FootprintColumnLayout,
    y: f32,
    row_height: f32,
    min_row_height: f32,
    sell_qty: f64,
    buy_qty: f64,
    max_side_qty: f64,
    text_mode: FootprintTextMode,
    palette: &Extended,
) {
    let row_height = row_height.max(min_row_height);
    let cell_height = (row_height - min_row_height).max(min_row_height);
    let top = y - cell_height * 0.5;
    let full = layout.profile_cluster;
    let delta = buy_qty - sell_qty;
    let ratio = if max_side_qty > 0.0 {
        shape((delta.abs() / max_side_qty).clamp(0.0, 1.0) as f32)
    } else {
        0.0
    };
    let tint = if delta >= 0.0 {
        palette.success.base.color
    } else {
        palette.danger.base.color
    };
    let text_size = text_mode.size();
    let fill = (0.08 + 0.6 * ratio) * if text_size.is_some() { 0.55 } else { 1.0 };
    if full.width > 0.0 && (sell_qty > 0.0 || buy_qty > 0.0) {
        frame.fill_rectangle(
            Point::new(full.left, top),
            Size::new(full.width, cell_height),
            tint.scale_alpha(fill),
        );
    }
    let Some(size) = text_size else {
        return;
    };
    let text_y = y + size * 0.08;
    let third = full.width / 3.0;
    let background = composite_color(tint.scale_alpha(fill), palette.background.base.color);
    let text = super::readable_foreground(
        layout.readability,
        palette.background.weakest.text,
        background,
    );
    if sell_qty > 0.0 {
        draw_footprint_text(
            frame,
            text_mode.quantity(sell_qty),
            Point::new(
                full.left + third - FOOTPRINT_TEXT_HORIZONTAL_INSET_PX,
                text_y,
            ),
            size,
            text,
            iced::Alignment::End,
        );
    }
    if sell_qty > 0.0 || buy_qty > 0.0 {
        let content = if delta > 0.0 {
            format!("+{}", text_mode.quantity(delta))
        } else if delta < 0.0 {
            format!("-{}", text_mode.quantity(-delta))
        } else {
            "0".to_owned()
        };
        let color = if delta >= 0.0 {
            palette.success.strong.color
        } else {
            palette.danger.strong.color
        };
        draw_footprint_text(
            frame,
            content,
            Point::new(full.left + full.width * 0.5, text_y),
            size,
            super::readable_foreground(layout.readability, color, background),
            iced::Alignment::Center,
        );
    }
    if buy_qty > 0.0 {
        draw_footprint_text(
            frame,
            text_mode.quantity(buy_qty),
            Point::new(
                full.right() - third + FOOTPRINT_TEXT_HORIZONTAL_INSET_PX,
                text_y,
            ),
            size,
            text,
            iced::Alignment::Start,
        );
    }
}

/// Bid x Ask where only the imbalanced side of a row stands out (the rest faint).
fn draw_footprint_imbalance_row(
    frame: &mut PaintInputs,
    layout: FootprintColumnLayout,
    y: f32,
    row_height: f32,
    min_row_height: f32,
    sell_qty: f64,
    buy_qty: f64,
    max_side_qty: f64,
    text_mode: FootprintTextMode,
    palette: &Extended,
    sides: Option<ImbalanceSides>,
) {
    let (sell_hot, buy_hot) = sides.map_or((false, false), |s| (s.sell, s.buy));
    let row_height = row_height.max(min_row_height);
    let cell_height = (row_height - min_row_height).max(min_row_height);
    let top = y - cell_height * 0.5;
    let text_size = text_mode.size();
    let lanes = [
        (
            layout.sell_cluster,
            sell_qty,
            sell_hot,
            (palette.danger.base.color, palette.danger.strong.color),
            iced::Alignment::End,
        ),
        (
            layout.buy_cluster,
            buy_qty,
            buy_hot,
            (palette.success.base.color, palette.success.strong.color),
            iced::Alignment::Start,
        ),
    ];
    for (lane, qty, hot, colors, align) in lanes {
        if qty <= 0.0 || lane.width <= 0.0 {
            continue;
        }
        let ratio = if max_side_qty > 0.0 {
            shape((qty / max_side_qty).clamp(0.0, 1.0) as f32)
        } else {
            0.0
        };
        let width = (lane.width * ratio).max(min_row_height).min(lane.width);
        let left = if matches!(align, iced::Alignment::End) {
            lane.right() - width
        } else {
            lane.left
        };
        frame.fill_rectangle(
            Point::new(left, top),
            Size::new(width, cell_height),
            colors.0.scale_alpha(if hot { 0.75 } else { 0.07 }),
        );
        if let Some(size) = text_size {
            let x = if matches!(align, iced::Alignment::End) {
                lane.right() - FOOTPRINT_TEXT_HORIZONTAL_INSET_PX
            } else {
                lane.left + FOOTPRINT_TEXT_HORIZONTAL_INSET_PX
            };
            let color = if hot {
                palette.background.base.text
            } else {
                palette.background.weakest.text.scale_alpha(0.3)
            };
            draw_footprint_text(
                frame,
                text_mode.quantity(qty),
                Point::new(x, y + size * 0.08),
                size,
                super::readable_foreground(
                    layout.readability,
                    color,
                    composite_color(
                        colors.0.scale_alpha(if hot { 0.75 } else { 0.07 }),
                        palette.background.base.color,
                    ),
                ),
                align,
            );
        }
    }
}

/// Bid and ask cells coloured by size: a heatmap of where size traded.
fn draw_footprint_heatmap_row(
    frame: &mut PaintInputs,
    layout: FootprintColumnLayout,
    y: f32,
    row_height: f32,
    min_row_height: f32,
    sell_qty: f64,
    buy_qty: f64,
    max_side_qty: f64,
    text_mode: FootprintTextMode,
    palette: &Extended,
) {
    let row_height = row_height.max(min_row_height);
    let cell_height = (row_height - min_row_height).max(min_row_height);
    let top = y - cell_height * 0.5;
    let text_size = text_mode.size();
    for (lane, qty, colors, align) in [
        (
            layout.sell_cluster,
            sell_qty,
            (palette.danger.base.color, palette.danger.strong.color),
            iced::Alignment::End,
        ),
        (
            layout.buy_cluster,
            buy_qty,
            (palette.success.base.color, palette.success.strong.color),
            iced::Alignment::Start,
        ),
    ] {
        if qty <= 0.0 || lane.width <= 0.0 {
            continue;
        }
        let ratio = if max_side_qty > 0.0 {
            shape((qty / max_side_qty).clamp(0.0, 1.0) as f32)
        } else {
            0.0
        };
        let cell = colors.1.scale_alpha(0.06 + 0.86 * ratio);
        frame.fill_rectangle(
            Point::new(lane.left, top),
            Size::new(lane.width, cell_height),
            cell,
        );
        if let Some(size) = text_size {
            let x = if matches!(align, iced::Alignment::End) {
                lane.right() - FOOTPRINT_TEXT_HORIZONTAL_INSET_PX
            } else {
                lane.left + FOOTPRINT_TEXT_HORIZONTAL_INSET_PX
            };
            draw_footprint_text(
                frame,
                text_mode.quantity(qty),
                Point::new(x, y + size * 0.08),
                size,
                layout.cell_foreground(cell, palette),
                align,
            );
        }
    }
}

fn footprint_table_text_color(cell_color: iced::Color, palette: &Extended) -> iced::Color {
    let cell_background = composite_color(cell_color, palette.background.base.color);
    let default_color = palette.background.weakest.text;
    let inverted_color = palette.background.base.color;

    if contrast_ratio(cell_background, inverted_color)
        > contrast_ratio(cell_background, default_color)
    {
        inverted_color
    } else {
        default_color
    }
}

/// Three significant digits at most: 24.2m, 572k, 9.8k, 312 (in the user's size mode).
fn short_qty(q: f64) -> String {
    short_qty_shown(shown(q))
}

fn short_qty_shown(q: f64) -> String {
    if q.abs() < 10.0 || q.abs() >= 1000.0 {
        return data::util::fmt_size_value(q);
    }
    let (v, unit) = match q {
        q if q >= 1e9 => (q / 1e9, "b"),
        q if q >= 1e6 => (q / 1e6, "m"),
        q if q >= 1e3 => (q / 1e3, "k"),
        q => (q, ""),
    };
    if v >= 100.0 || unit.is_empty() {
        format!("{v:.0}{unit}")
    } else if v >= 10.0 {
        format!("{v:.1}{unit}")
    } else {
        format!("{v:.2}{unit}")
    }
}

fn compact_delta_label(delta: f64, width: f32) -> Option<(String, f32)> {
    if width < 17.0 || !delta.is_finite() {
        return None;
    }
    let capacity = ((width - 1.0) / (6.0 * 0.6)).floor() as usize;
    let delta = shown(delta);
    let sign = if delta < 0.0 { "-" } else { "" };
    let magnitude = delta.abs();
    let full = format!("{sign}{}", short_qty_shown(magnitude));
    let fitted = |text: String| {
        let size = ((width - 1.0) / (text.len().max(3) as f32 * 0.6)).clamp(6.0, 8.0);
        (text, size)
    };
    if full.len() <= capacity {
        return Some(fitted(full));
    }
    let units = [(1., ""), (1e3, "k"), (1e6, "m"), (1e9, "b"), (1e12, "t")];
    let first = units
        .partition_point(|(divisor, _)| *divisor <= magnitude)
        .saturating_sub(1);
    for (divisor, suffix) in units.into_iter().skip(first) {
        let scaled = magnitude / divisor;
        for decimals in (0..=2).rev() {
            let digits = format!("{scaled:.decimals$}");
            let digits = if decimals > 0 {
                digits.trim_end_matches('0').trim_end_matches('.')
            } else {
                &digits
            };
            if digits == "0" {
                continue;
            }
            let normalized = digits.strip_prefix("0.").map_or(digits, |_| &digits[1..]);
            let text = format!("{sign}{normalized}{suffix}");
            if text.len() <= capacity {
                return Some(fitted(text));
            }
        }
    }
    None
}

fn draw_footprint_candle(
    frame: &mut PaintInputs,
    layout: FootprintColumnLayout,
    y_open: f32,
    y_high: f32,
    y_low: f32,
    y_close: f32,
    pixels: PixelGeometry,
    color: iced::Color,
    fill_alpha: f32,
) {
    if [y_open, y_high, y_low, y_close, pixels.origin().y]
        .into_iter()
        .any(|value| !value.is_finite())
    {
        return;
    }
    let body = pixels.snapped_y_span(y_open, y_close);
    let wick = pixels.snapped_y_span(y_high, y_low);
    let stroke_width = pixels.quantized_stroke_width(1.0).0;

    if fill_alpha > 0.0 {
        // the wick under a solid body
        if fill_alpha >= 1.0 {
            frame.stroke(
                &canvas::Path::line(
                    Point::new(layout.candle_center(), wick.start),
                    Point::new(layout.candle_center(), wick.start + wick.size),
                ),
                canvas::Stroke::default()
                    .with_width(stroke_width.max(1.0))
                    .with_color(color),
            );
        }
        frame.fill_rectangle(
            Point::new(layout.candle.left, body.start),
            Size::new(layout.candle_width(), body.size.max(1.0)),
            color.scale_alpha(fill_alpha),
        );
        if fill_alpha >= 1.0 {
            return;
        }
    }
    frame.stroke(
        &canvas::Path::rectangle(
            Point::new(layout.candle.left, body.start),
            Size::new(layout.candle_width(), body.size),
        ),
        canvas::Stroke::default()
            .with_width(stroke_width)
            .with_color(color),
    );
    frame.stroke(
        &canvas::Path::line(
            Point::new(layout.candle_center(), wick.start),
            Point::new(layout.candle_center(), wick.start + wick.size),
        ),
        canvas::Stroke::default()
            .with_width(stroke_width)
            .with_color(color.scale_alpha(0.6)),
    );
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct FootprintSelection {
    ticker: exchange::TickerInfo,
    basis: data::chart::Basis,
    bar: UnixMs,
    row: Option<(Price, Price)>,
}

pub(super) struct FootprintPin {
    selection: FootprintSelection,
    open_left: bool,
    lines: Vec<(String, iced::Color)>,
}

impl FootprintPin {
    pub(super) fn same_selection(&self, other: &Self) -> bool {
        self.selection == other.selection
    }
}

struct FootprintInspectRow {
    /// Of buy + sell, what other venues traded (merged gold footprint).
    others: f64,
    low: Price,
    high: Price,
    buy: f64,
    sell: f64,
    y: f32,
    height: f32,
    x: f32,
    /// Bought (Ask) one row up and sold (Bid) one row down: the diagonals an imbalance is
    /// read against (None past the bar's top / bottom).
    above_buy: Option<f64>,
    below_sell: Option<f64>,
    /// Holds the bar's POC: its single busiest price (the yellow line).
    poc: bool,
    /// The busiest row at this row size, when that is not the POC's row (rows group several
    /// prices, so the two can differ).
    busiest: bool,
}

pub(super) struct FootprintRenderer<'a> {
    pub(super) text_readability: data::chart::kline::TextReadability,
    pub(super) series: &'a [KlineSeries],
    pub(super) candlestick: &'a CandlestickConfig,
    pub(super) footprint: &'a FootprintConfig,
}

impl FootprintRenderer<'_> {
    /// Sizes are written for this chart's market at its latest price (bars refine it).
    fn begin_size_text(&self) {
        let Some(series) = self.series.first() else {
            return;
        };
        SIZE_LOT.set(data::util::size_lot(&series.ticker_info.ticker));
        let price = series
            .latest_point()
            .map_or(f64::NAN, |point| point.kline.close.to_f64());
        set_size_price(price);
    }

    pub(super) fn candlestick_color(
        &self,
        bullish: bool,
        palette: &Extended,
        generated_accents: &[iced::Color; ACCENT_COUNT],
    ) -> iced::Color {
        let slot = if bullish {
            CandlestickColorSlot::Bullish
        } else {
            CandlestickColorSlot::Bearish
        };
        match self.candlestick.colors.rgb_for(slot) {
            Some([r, g, b]) => iced::Color::from_rgb8(r, g, b),
            None => crate::widget::resolve_theme_color(
                self.candlestick.colors.color_for(slot),
                palette,
                generated_accents,
            ),
        }
        .scale_alpha(self.candlestick.opacity_ratio())
    }

    /// ATAS Cluster Search: the price cells with the most volume on screen (the top 1 %), framed
    /// in yellow. `cell_left` / `cell_width` say where a bar's cells are drawn.
    fn fill_cluster_search(
        &self,
        frame: &mut PaintInputs,
        scene: &Scene,
        cell: impl Fn(f32) -> (f32, f32),
    ) {
        let anchor = scene
            .primary
            .series_percent_anchors
            .first()
            .copied()
            .flatten();
        let Some(tick_size) = self.series.first().map(KlineSeries::tick_size) else {
            return;
        };
        let in_view = |x_unit: i64| x_unit >= scene.x.min_unit && x_unit <= scene.x.max_unit;
        // (x, price, volume, buyers' share), by the rows as displayed (grouped when zoomed out)
        let group = footprint_row_group(scene, tick_size, anchor);
        let mut cells: Vec<(f32, Price, f64, f64)> = Vec::new();
        scene.for_each_bar(self.series, |series_index, _, _, x_unit, point| {
            if series_index != 0 || !in_view(x_unit) {
                return;
            }
            let x = scene.map_x_plot(x_unit);
            for (price, buy, sell) in grouped_footprint_rows(&point.footprint, tick_size, group) {
                let (buy, sell) = (buy.to_f64(), sell.to_f64());
                let volume = buy + sell;
                cells.push((
                    x,
                    price,
                    volume,
                    if volume > 0.0 { buy / volume } else { 0.5 },
                ));
            }
        });
        if cells.len() < 20 {
            return;
        }
        let mut volumes: Vec<f64> = cells.iter().map(|c| c.2).collect();
        volumes.sort_by(f64::total_cmp);
        // big orders (ATAS Cluster Search): the top 1 % of the cells on screen and at least 3x
        // the average cell, ringed green where buyers were the aggressors, red where sellers were
        let average = volumes.iter().sum::<f64>() / volumes.len() as f64;
        let threshold = volumes[(volumes.len() as f64 * 0.99) as usize - 1].max(3.0 * average);
        let buy = iced::Color::from_rgb8(40, 220, 130);
        let sell = iced::Color::from_rgb8(255, 70, 80);
        for (x, price, volume, buy_share) in cells {
            if volume < threshold || volume <= 0.0 {
                continue;
            }
            let high = price
                .checked_add_steps(group - 1, tick_size)
                .unwrap_or(price);
            let y = (scene.map_primary_plot_with_anchor_f32(price.to_f32_lossy(), anchor)
                + scene.map_primary_plot_with_anchor_f32(high.to_f32_lossy(), anchor))
                * 0.5;
            let h = (row_height(scene, price, tick_size, anchor) * group as f32).max(6.0);
            let (left, width) = cell(x);
            let color = if buy_share >= 0.5 { buy } else { sell };
            let ring = canvas::Path::rounded_rectangle(
                Point::new(left - 2.0, y - h * 0.5 - 1.0),
                Size::new(width + 4.0, h + 2.0),
                ((h + 2.0) * 0.5).into(),
            );
            frame.fill(&ring, color.scale_alpha(0.16));
            frame.stroke(
                &ring,
                canvas::Stroke::default().with_color(color).with_width(2.0),
            );
        }
    }

    /// ATAS Dynamic Levels: the UTC day's volume POC and 70 % value area as they developed,
    /// bar by bar, drawn as stepped lines (POC yellow, VAH / VAL pale).
    fn fill_dynamic_levels(&self, frame: &mut PaintInputs, scene: &Scene, palette: &Extended) {
        const DAY_MS: u64 = 86_400_000;
        let anchor = scene
            .primary
            .series_percent_anchors
            .first()
            .copied()
            .flatten();
        let half = scene.logical_bar_spacing() * 0.5;
        let mut profile: BTreeMap<Price, f64> = BTreeMap::new();
        let mut day = u64::MAX;
        // per visible bar: x, poc, vah, val
        let mut steps: Vec<(f32, Price, Price, Price)> = Vec::new();
        scene.for_each_bar(self.series, |series_index, _, _, x_unit, point| {
            if series_index != 0 {
                return;
            }
            let time = point.kline.time.as_u64();
            if time / DAY_MS != day {
                day = time / DAY_MS;
                profile.clear();
            }
            for (price, group) in point.footprint.rows() {
                *profile.entry(*price).or_default() +=
                    group.buy_qty.to_f64() + group.sell_qty.to_f64();
            }
            if x_unit < scene.x.min_unit || x_unit > scene.x.max_unit || profile.is_empty() {
                return;
            }
            let levels: Vec<(Price, f64)> = profile.iter().map(|(p, v)| (*p, *v)).collect();
            let total: f64 = levels.iter().map(|l| l.1).sum();
            let Some(poc_i) = levels
                .iter()
                .enumerate()
                .max_by(|a, b| a.1.1.total_cmp(&b.1.1))
                .map(|(i, _)| i)
            else {
                return;
            };
            // value area: grow from the POC toward the larger neighbour until 70 %
            let (mut lo, mut hi, mut inside) = (poc_i, poc_i, levels[poc_i].1);
            while inside < total * 0.7 && (lo > 0 || hi + 1 < levels.len()) {
                let below = if lo > 0 { levels[lo - 1].1 } else { -1.0 };
                let above = if hi + 1 < levels.len() {
                    levels[hi + 1].1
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
            steps.push((
                scene.map_x_plot(x_unit),
                levels[poc_i].0,
                levels[hi].0,
                levels[lo].0,
            ));
        });
        let y = |p: Price| scene.map_primary_plot_with_anchor_f32(p.to_f32_lossy(), anchor);
        let poc_color = iced::Color::from_rgb8(255, 214, 10).scale_alpha(0.85);
        let va_color = palette.background.base.text.scale_alpha(0.45);
        for (pick, color, width) in [
            (0usize, poc_color, 1.5_f32),
            (1, va_color, 1.0),
            (2, va_color, 1.0),
        ] {
            let path = canvas::Path::new(|b| {
                let mut started = false;
                for &(x, poc, vah, val) in &steps {
                    let level = [poc, vah, val][pick];
                    let yy = y(level);
                    if !yy.is_finite() {
                        continue;
                    }
                    if started {
                        b.line_to(Point::new(x - half, yy));
                    } else {
                        b.move_to(Point::new(x - half, yy));
                        started = true;
                    }
                    b.line_to(Point::new(x + half, yy));
                }
            });
            frame.stroke(
                &path,
                canvas::Stroke::default()
                    .with_color(color)
                    .with_width(width),
            );
        }
    }

    /// A footprint bar's own marks: its value area as a bracket beside the cells, cells of at
    /// least N times the bar's average row framed, and its biggest buy and sell cell outlined.
    #[allow(clippy::too_many_arguments)]
    fn fill_bar_marks(
        &self,
        frame: &mut PaintInputs,
        scene: &Scene,
        palette: &Extended,
        layout: FootprintColumnLayout,
        footprint: &KlineTrades,
        anchor: Option<f32>,
        row_h: f32,
        cells_bottom: f32,
    ) {
        let display = self.footprint.display;
        if !(display.value_area || display.large_cells || display.strongest) {
            return;
        }
        let mut rows: Vec<(Price, f64, f64)> = footprint
            .rows()
            .iter()
            .map(|(price, g)| (*price, g.buy_qty.to_f64(), g.sell_qty.to_f64()))
            .collect();
        rows.sort_by_key(|r| r.0);
        if rows.is_empty() {
            return;
        }
        let y_of =
            |price: Price| scene.map_primary_plot_with_anchor_f32(price.to_f32_lossy(), anchor);
        let h = (row_h - 1.0).max(1.0);
        let visible = |y: f32| y.is_finite() && y + h * 0.5 <= cells_bottom;
        if display.value_area
            && let Some((lo, hi)) = footprint_reads::value_area(
                &rows,
                f64::from(display.value_area_pct.clamp(10, 100)) / 100.0,
            )
        {
            let (y_top, y_bot) = (y_of(rows[hi].0) - h * 0.5, y_of(rows[lo].0) + h * 0.5);
            if y_top.is_finite() && y_bot.is_finite() {
                let x = layout.profile_cluster.left - 2.5;
                let y_bot = y_bot.min(cells_bottom);
                let color = palette.primary.strong.color.scale_alpha(0.85);
                let mut path = canvas::path::Builder::new();
                path.move_to(Point::new(x + 3.0, y_top));
                path.line_to(Point::new(x, y_top));
                path.line_to(Point::new(x, y_bot));
                path.line_to(Point::new(x + 3.0, y_bot));
                frame.stroke(
                    &path.build(),
                    canvas::Stroke::default().with_color(color).with_width(1.5),
                );
            }
        }
        if display.large_cells {
            let average = rows.iter().map(|r| r.1 + r.2).sum::<f64>() / rows.len() as f64;
            let limit = average * f64::from(display.large_x10.max(10)) / 10.0;
            let color = palette.warning.strong.color;
            for &(price, buy, sell) in &rows {
                let y = y_of(price);
                if buy + sell >= limit && rows.len() > 2 && visible(y) {
                    frame.stroke(
                        &canvas::Path::rectangle(
                            Point::new(layout.profile_cluster.left, y - h * 0.5),
                            Size::new(layout.profile_cluster.width, h),
                        ),
                        canvas::Stroke::default().with_color(color).with_width(1.3),
                    );
                }
            }
        }
        if display.strongest {
            let biggest = |side: fn(&(Price, f64, f64)) -> f64| {
                rows.iter()
                    .copied()
                    .max_by(|a, b| side(a).total_cmp(&side(b)))
                    .filter(|r| side(r) > 0.0)
            };
            for (row, lane, color) in [
                (
                    biggest(|r| r.1),
                    layout.buy_cluster,
                    palette.success.strong.color,
                ),
                (
                    biggest(|r| r.2),
                    layout.sell_cluster,
                    palette.danger.strong.color,
                ),
            ] {
                let Some((price, _, _)) = row else { continue };
                let y = y_of(price);
                if visible(y) {
                    frame.stroke(
                        &canvas::Path::rectangle(
                            Point::new(lane.left + 0.5, y - h * 0.5 + 0.5),
                            Size::new((lane.width - 1.0).max(1.0), (h - 1.0).max(1.0)),
                        ),
                        canvas::Stroke::default().with_color(color).with_width(1.6),
                    );
                }
            }
        }
    }

    fn behavior_tag(
        &self,
        frame: &mut PaintInputs,
        scene: &Scene,
        palette: &Extended,
        text: &str,
        x: f32,
        high: f64,
        low: f64,
        below: bool,
        lane: usize,
        color: iced::Color,
    ) {
        let Some(series) = self.series.first() else {
            return;
        };
        let anchor = scene
            .primary
            .series_percent_anchors
            .first()
            .copied()
            .flatten();
        let high = Price::from_f64(high);
        let low = Price::from_f64(low);
        let step = series.tick_size();
        let group = footprint_row_group(scene, step, anchor) as f32;
        let padding =
            group * row_height(scene, high, step, anchor).max(row_height(scene, low, step, anchor));
        let top = scene.map_primary_plot_with_anchor_f32(high.to_f32_lossy(), anchor) - padding;
        let bottom = scene.map_primary_plot_with_anchor_f32(low.to_f32_lossy(), anchor) + padding;
        let plot = *scene.primary_plot();
        let spacing = scene.logical_bar_spacing();
        let width = text.chars().count() as f32 * 6.2 + 8.0;
        if width + 2.0 > spacing
            || x - width * 0.5 < plot.x
            || x + width * 0.5 > plot.x + plot.width
        {
            return;
        }
        let Some(y) = behavior_tag_top(
            top,
            bottom,
            below,
            lane,
            plot.y + 20.0,
            plot.y + plot.height - stats_band_px(self.footprint),
        ) else {
            return;
        };
        let hint = match lane {
            0 => "EX · Thin trading at the bar extreme",
            1 => "Delta flip · Aggressor dominance changed sides",
            2 => "POC migration · Highest-volume price moved",
            3 => "ABS · Heavy aggression without price progress",
            4 => "Stop run · Price crossed a recent extreme and closed back inside",
            _ => "",
        };
        let area = Rectangle::new(Point::new(x - width * 0.5, y), Size::new(width, 14.0));
        BAR_BOXES.with(|boxes| boxes.borrow_mut().push(area));
        BEHAVIOR_HINTS.with(|hints| {
            hints.borrow_mut().push((
                area,
                hint,
            ))
        });
        frame.fill_rectangle(
            Point::new(x - width * 0.5, y),
            Size::new(width, 14.0),
            palette.background.base.color,
        );
        frame.fill_text(canvas::Text {
            content: text.to_owned(),
            position: Point::new(x, y + 7.0),
            color,
            size: 10.0.into(),
            align_x: iced::Alignment::Center.into(),
            align_y: iced::Alignment::Center.into(),
            font: style::MONO,
            ..Default::default()
        });
    }

    /// POC migration (the bars' POCs joined, "POC ↑" / "POC ↓" after three bars moving one way)
    /// and delta flips ("Δ flip" under / over a bar whose delta turned against the one before).
    fn fill_poc_migration_and_flips(
        &self,
        frame: &mut PaintInputs,
        scene: &Scene,
        palette: &Extended,
    ) {
        const RUN: usize = 3;
        const FLIP_RATIO: f64 = 0.15;
        let reads = &self.footprint.reads;
        let anchor = scene
            .primary
            .series_percent_anchors
            .first()
            .copied()
            .flatten();
        let y_of = |p: f64| scene.map_primary_plot_with_anchor_f32(p as f32, anchor);
        let mut pocs: Vec<Option<f64>> = Vec::new();
        let mut sides: Vec<(f64, f64)> = Vec::new();
        let mut bars: Vec<(i64, f32, f64, f64)> = Vec::new();
        scene.for_each_bar(self.series, |series_index, _, _, x_unit, point| {
            if series_index != 0 {
                return;
            }
            let (buy, sell) = point
                .footprint
                .rows()
                .values()
                .fold((0.0, 0.0), |(b, s), g| {
                    (b + g.buy_qty.to_f64(), s + g.sell_qty.to_f64())
                });
            pocs.push(
                point
                    .footprint
                    .poc_price()
                    .map(|p| p.to_f64())
                    .filter(|_| buy + sell > 0.0),
            );
            sides.push((buy, sell));
            bars.push((
                x_unit,
                scene.map_x_plot(x_unit),
                point.kline.high.to_f64(),
                point.kline.low.to_f64(),
            ));
        });
        let on_screen = |i: usize| bars[i].0 >= scene.x.min_unit && bars[i].0 <= scene.x.max_unit;
        let up_c = palette.success.strong.color;
        let down_c = palette.danger.strong.color;
        let label = |frame: &mut PaintInputs,
                     text: &str,
                     x: f32,
                     high: f64,
                     low: f64,
                     below: bool,
                     lane: usize,
                     color: iced::Color| {
            self.behavior_tag(
                frame, scene, palette, text, x, high, low, below, lane, color,
            );
        };
        if reads.poc_migration {
            let mut path = canvas::path::Builder::new();
            let mut open = false;
            for (i, poc) in pocs.iter().enumerate() {
                let y = poc.map(&y_of).filter(|y| y.is_finite());
                match y {
                    Some(y) if on_screen(i) || (i + 1 < bars.len() && on_screen(i + 1)) => {
                        if open
                            && i > 0
                            && !super::painting::marks::chart_units_have_gap(
                                bars[i - 1].0,
                                bars[i].0,
                            )
                        {
                            path.line_to(Point::new(bars[i].1, y));
                        } else {
                            path.move_to(Point::new(bars[i].1, y));
                            open = true;
                        }
                    }
                    _ => open = false,
                }
            }
            frame.stroke(
                &path.build(),
                canvas::Stroke::default()
                    .with_color(iced::Color::from_rgb8(240, 200, 60).scale_alpha(0.55))
                    .with_width(1.0),
            );
            for (i, up) in footprint_reads::poc_runs(&pocs, RUN) {
                if !on_screen(i) {
                    continue;
                }
                let (_, x, high, low) = bars[i];
                let text = if up { "POC ↑" } else { "POC ↓" };
                label(
                    frame,
                    text,
                    x,
                    high,
                    low,
                    up,
                    2,
                    if up { up_c } else { down_c },
                );
            }
        }
        if reads.delta_flip {
            for (i, to_buying) in footprint_reads::delta_flips(&sides, FLIP_RATIO) {
                if !on_screen(i) {
                    continue;
                }
                let (_, x, high, low) = bars[i];
                label(
                    frame,
                    "Δ flip",
                    x,
                    high,
                    low,
                    to_buying,
                    1,
                    if to_buying { up_c } else { down_c },
                );
            }
        }
    }

    /// Stop runs (see `footprint_reads::stop_runs`): a dashed line at the level that was run,
    /// from the bars it was taken from to the run bar, named "BUY STOPS" / "SELL STOPS".
    fn fill_stop_runs(&self, frame: &mut PaintInputs, scene: &Scene, palette: &Extended) {
        const LOOKBACK: usize = 20;
        let anchor = scene
            .primary
            .series_percent_anchors
            .first()
            .copied()
            .flatten();
        let mut bars: Vec<(f64, f64, f64, f64)> = Vec::new();
        let mut xs: Vec<(i64, f32)> = Vec::new();
        scene.for_each_bar(self.series, |series_index, _, _, x_unit, point| {
            if series_index != 0 {
                return;
            }
            let k = point.kline;
            let volume: f64 = point
                .footprint
                .rows()
                .values()
                .map(|g| g.buy_qty.to_f64() + g.sell_qty.to_f64())
                .sum();
            bars.push((k.high.to_f64(), k.low.to_f64(), k.close.to_f64(), volume));
            xs.push((x_unit, scene.map_x_plot(x_unit)));
        });
        let spacing = scene.logical_bar_spacing().max(1.0);
        for (i, level, buy_stops) in footprint_reads::stop_runs(&bars, LOOKBACK, 1.5) {
            let (x_unit, x) = xs[i];
            if x_unit < scene.x.min_unit || x_unit > scene.x.max_unit {
                continue;
            }
            let y = scene.map_primary_plot_with_anchor_f32(level as f32, anchor);
            if !y.is_finite() {
                continue;
            }
            let color = if buy_stops {
                palette.danger.strong.color
            } else {
                palette.success.strong.color
            };
            let x0 = x - spacing * 6.0;
            frame.stroke(
                &canvas::Path::line(Point::new(x0, y), Point::new(x + spacing * 0.5, y)),
                canvas::Stroke {
                    line_dash: canvas::LineDash {
                        segments: &[4.0, 3.0],
                        offset: 0,
                    },
                    ..Default::default()
                }
                .with_color(color.scale_alpha(0.9))
                .with_width(1.5),
            );
            let (high, low, _, _) = bars[i];
            self.behavior_tag(
                frame,
                scene,
                palette,
                if buy_stops { "Buy stops" } else { "Sell stops" },
                x,
                high,
                low,
                !buy_stops,
                4,
                color,
            );
        }
    }

    /// ATAS-style compact footprint: a filled candle per bar, the bar's point of control as a
    /// yellow dash across it, and above the high a small box with the bar's volume and its delta
    /// (green buying, red selling). The per-price numbers stay out, so many bars fit on screen.
    /// Footprint zoomed out below a readable column (ATAS / Exocharts): the compact candles with
    /// each bar's POC, volume / delta where they fit, the order-flow reads, and the cluster
    /// statistic band under the chart as coloured cells (numbers once they fit).
    pub(super) fn fill_footprint_zoomed_out(
        &self,
        frame: &mut PaintInputs,
        scene: &Scene,
        palette: &Extended,
        generated_accents: &[iced::Color; ACCENT_COUNT],
        pixels: PixelGeometry,
    ) {
        self.fill_compact(frame, scene, palette, generated_accents, pixels);
        let width = (scene.logical_bar_spacing() - 1.0).max(1.0);
        let plot = *scene.primary_plot();
        frame.with_clip(plot, |frame| {
            self.fill_footprint_stats(frame, scene, palette, width);
        });
    }

    fn fill_compact(
        &self,
        frame: &mut PaintInputs,
        scene: &Scene,
        palette: &Extended,
        generated_accents: &[iced::Color; ACCENT_COUNT],
        pixels: PixelGeometry,
    ) {
        let primary_plot = *scene.primary_plot();
        let anchor = scene
            .primary
            .series_percent_anchors
            .first()
            .copied()
            .flatten();
        let spacing = scene.logical_bar_spacing().max(1.0);
        let body_w = (spacing * 0.55).clamp(1.0, 14.0);
        let in_view = |x_unit: i64| x_unit >= scene.x.min_unit && x_unit <= scene.x.max_unit;
        let poc_color = iced::Color::from_rgb8(255, 214, 10);
        let buy = palette.success.base.color;
        let sell = palette.danger.base.color;
        let stroke = pixels.quantized_stroke_width(1.0).0;
        let Some(base_tick) = self.series.first().map(KlineSeries::tick_size) else {
            return;
        };
        // labels only where they fit: about 4 characters per bar (smaller type on narrow bars)
        let label_size = if spacing < 27.0 { 8.0_f32 } else { 9.5_f32 };
        let show_labels = spacing >= 4.0 * label_size * 0.6 + 4.0;
        let legend = super::chrome::footprint_summary_legend_rects(scene);
        let cells_bottom = primary_plot.y + primary_plot.height - stats_band_px(self.footprint);
        frame.with_clip(primary_plot, |frame| {
            scene.for_each_bar(self.series, |series_index, _, _, x_unit, point| {
                if series_index != 0 || !in_view(x_unit) {
                    return;
                }
                let k = point.kline;
                set_size_price(k.close.to_f64());
                let y = |p: exchange::unit::Price| {
                    scene.map_primary_plot_with_anchor_f32(p.to_f32_lossy(), anchor)
                };
                let (yo, yh, yl, yc) = (y(k.open), y(k.high), y(k.low), y(k.close));
                if ![yo, yh, yl, yc].iter().all(|v| v.is_finite()) {
                    return;
                }
                let x = scene.map_x_plot(x_unit);
                let bullish = k.close >= k.open;
                let color = self.candlestick_color(bullish, palette, generated_accents);
                frame.stroke(
                    &canvas::Path::line(Point::new(x, yh), Point::new(x, yl)),
                    canvas::Stroke::default()
                        .with_width(stroke)
                        .with_color(color),
                );
                let top = yo.min(yc);
                frame.fill_rectangle(
                    Point::new(x - body_w * 0.5, top),
                    Size::new(body_w, (yo - yc).abs().max(1.0)),
                    color,
                );

                let trades = point.footprint.rows();
                if trades.is_empty() {
                    return;
                }
                let (mut volume, mut delta) = (0.0_f64, 0.0_f64);
                let mut poc: Option<(exchange::unit::Price, f64)> = None;
                for (price, group) in trades {
                    let (b, s) = (group.buy_qty.to_f64(), group.sell_qty.to_f64());
                    volume += b + s;
                    delta += b - s;
                    if poc.is_none_or(|(_, q)| b + s > q) {
                        poc = Some((*price, b + s));
                    }
                }
                if let Some((price, _)) = poc {
                    let py = y(price);
                    let half = (body_w * 0.5 + 2.0).min(spacing * 0.45);
                    frame.fill_rectangle(
                        Point::new(x - half, py - 1.0),
                        Size::new(half * 2.0, 2.0),
                        poc_color,
                    );
                }
                // order-flow reads, as on the full footprint
                let reads = self.footprint.reads;
                let tick = base_tick;
                let mut cells: Vec<(exchange::unit::Price, f64, f64)> = trades
                    .iter()
                    .map(|(p, g)| (*p, g.buy_qty.to_f64(), g.sell_qty.to_f64()))
                    .collect();
                cells.sort_by_key(|c| c.0);
                let step = tick.units.max(1);
                let rows: Vec<Row> = cells
                    .iter()
                    .map(|&(p, b, s)| Row {
                        level: p.units.div_euclid(step),
                        buy: b,
                        sell: s,
                    })
                    .collect();
                let in_steps = |p: exchange::unit::Price| p.units as f64 / step as f64;
                let read = footprint_reads::read_bar(
                    &rows,
                    in_steps(k.open),
                    in_steps(k.close),
                    self.footprint.imbalance.threshold_percent,
                    self.footprint.imbalance.ignore_zeros,
                );
                let side_w = (spacing * 0.12).clamp(2.0, 4.0);
                if reads.stacked {
                    for stack in &read.stacks {
                        let top = y(cells[stack.last].0) - 1.5;
                        let bottom = y(cells[stack.first].0) + 1.5;
                        let (x0, color) = if stack.buy {
                            (x + body_w * 0.5 + 1.0, buy)
                        } else {
                            (x - body_w * 0.5 - 1.0 - side_w, sell)
                        };
                        frame.fill_rectangle(
                            Point::new(x0, top),
                            Size::new(side_w, (bottom - top).max(2.0)),
                            color,
                        );
                    }
                }
                let mut mark = |text: &str, at: f32, below: bool, color: iced::Color| {
                    frame.fill_text(canvas::Text {
                        content: text.to_owned(),
                        position: Point::new(x, at),
                        color,
                        size: 8.5.into(),
                        align_x: iced::Alignment::Center.into(),
                        align_y: if below {
                            iced::Alignment::Start
                        } else {
                            iced::Alignment::End
                        }
                        .into(),
                        font: style::MONO,
                        ..Default::default()
                    });
                };
                // below the low: absorption / exhaustion of sellers
                let low_y = yl + 2.0;
                if reads.exhaustion && read.exhaustion_low {
                    mark("EX", low_y, true, buy);
                }
                // above the high (under the volume box): the same for buyers
                let high_y = yh - 2.0;
                if reads.exhaustion && read.exhaustion_high {
                    mark("EX", high_y, false, sell);
                }
                let extent = FootprintBarExtent {
                    top: yh
                        - if reads.exhaustion && read.exhaustion_high {
                            12.0
                        } else {
                            0.0
                        },
                    bottom: yl
                        + if reads.exhaustion && read.exhaustion_low {
                            12.0
                        } else {
                            0.0
                        },
                };
                let diverges = reads.divergence
                    && footprint_reads::delta_divergence(
                        k.open.to_f64(),
                        k.close.to_f64(),
                        volume.max(0.0) * 0.5 + delta * 0.5,
                        volume.max(0.0) * 0.5 - delta * 0.5,
                        0.1,
                    );

                let vol_text = short_qty(volume);
                let delta_text = if delta >= 0.0 {
                    short_qty(delta)
                } else {
                    format!("-{}", short_qty(-delta))
                };
                let chars = vol_text.chars().count().max(delta_text.chars().count()) as f32;
                let w = chars * label_size * 0.6 + 4.0;
                let h = label_size * 2.0 + 4.0;
                let rect = (show_labels && w <= spacing - 2.0)
                    .then(|| {
                        extent.summary_box(x, Size::new(w, h), primary_plot, cells_bottom, &legend)
                    })
                    .flatten();
                let Some(rect) = rect else {
                    extent.paint_compact_delta(
                        frame,
                        x,
                        spacing,
                        delta,
                        if delta >= 0.0 { buy } else { sell },
                        primary_plot,
                        cells_bottom,
                        &legend,
                    );
                    return;
                };
                let box_top = rect.y;
                // amber outline: the bar closed against its own delta
                let frame_color = if diverges {
                    iced::Color::from_rgb8(255, 176, 32)
                } else {
                    palette.background.strong.color
                };
                frame.fill_rectangle(
                    Point::new(x - w * 0.5, box_top),
                    Size::new(w, h),
                    palette.background.base.color.scale_alpha(0.85),
                );
                frame.stroke(
                    &canvas::Path::rectangle(Point::new(x - w * 0.5, box_top), Size::new(w, h)),
                    canvas::Stroke::default()
                        .with_width(1.0)
                        .with_color(frame_color),
                );
                for (i, (content, color)) in [
                    (vol_text, palette.background.base.text),
                    (delta_text, if delta >= 0.0 { buy } else { sell }),
                ]
                .into_iter()
                .enumerate()
                {
                    frame.fill_text(canvas::Text {
                        content,
                        position: Point::new(x, box_top + 2.0 + label_size * (i as f32 + 0.5)),
                        color,
                        size: label_size.into(),
                        align_x: iced::Alignment::Center.into(),
                        align_y: iced::Alignment::Center.into(),
                        font: style::MONO,
                        ..Default::default()
                    });
                }
            });
            if self.footprint.reads.unfinished {
                self.fill_unfinished_auctions(frame, scene, anchor);
            }
            if self.footprint.reads.absorption {
                self.fill_absorption_levels(frame, scene, palette, anchor);
            }
            if self.footprint.reads.stop_runs {
                self.fill_stop_runs(frame, scene, palette);
            }
            if self.footprint.reads.poc_migration || self.footprint.reads.delta_flip {
                self.fill_poc_migration_and_flips(frame, scene, palette);
            }
            if self.footprint.reads.dynamic_levels {
                self.fill_dynamic_levels(frame, scene, palette);
            }
            if self.footprint.reads.cluster_search {
                let w = (spacing * 0.55).clamp(1.0, 14.0) + 4.0;
                self.fill_cluster_search(frame, scene, |x| (x - w * 0.5, w));
            }
        });
    }

    pub(super) fn fill_footprint_overlay(
        &self,
        frame: &mut PaintInputs,
        scene: &Scene,
        palette: &Extended,
        generated_accents: &[iced::Color; ACCENT_COUNT],
        draw_clusters: bool,
        pixels: PixelGeometry,
    ) {
        let Some(base_series) = self.series.first() else {
            return;
        };
        let custom_palette = footprint_palette(palette, &self.footprint.colors, generated_accents);
        let palette = &custom_palette;
        CONTRAST
            .set((f32::from(self.footprint.colors.contrast_pct.clamp(25, 250)) / 100.0).max(0.25));
        PCT_MODE.set(self.footprint.display.percent);
        PCT_BASE.set(None);
        self.begin_size_text();
        if self.footprint.cluster_kind == ClusterKind::Compact {
            self.fill_compact(frame, scene, palette, generated_accents, pixels);
            return;
        }
        let tick_size = base_series.tick_size();
        use FootprintCandleBody as Body;
        let candle_placement = match self.footprint.display.candle_body {
            Body::Left => Body::Left,
            Body::Right => Body::Right,
            Body::Center
                if matches!(
                    self.footprint.cluster_kind,
                    ClusterKind::BidAsk | ClusterKind::Imbalance | ClusterKind::Heatmap
                ) =>
            {
                Body::Center
            }
            _ => Body::Auto,
        };
        let slim_candle = candle_placement != Body::Auto;
        let anchor = scene
            .primary
            .series_percent_anchors
            .first()
            .copied()
            .flatten();
        let min_row_height = pixels.logical_width_from_physical(1);
        let in_visible_range =
            |x_unit: i64| x_unit >= scene.x.min_unit && x_unit <= scene.x.max_unit;
        let row_group = if draw_clusters {
            footprint_row_group(scene, tick_size, anchor)
        } else {
            1
        };
        let coalesce = row_group > 1;
        let group_row_height = row_height(
            scene,
            scene.primary_domain_value_range().0,
            tick_size,
            anchor,
        )
        .max(0.0)
            * row_group as f32;

        let mut grouped_rows = BTreeMap::new();
        if coalesce {
            scene.for_each_bar(self.series, |series_index, index, _, x_unit, point| {
                if series_index != 0
                    || point.footprint.rows().is_empty()
                    || !in_visible_range(x_unit)
                {
                    return;
                }
                grouped_rows.insert(
                    index,
                    grouped_footprint_rows(point.footprint, tick_size, row_group),
                );
            });
        }
        let max_cluster_qty = if coalesce {
            grouped_rows
                .values()
                .map(|rows| grouped_max_qty(self.footprint.cluster_kind, rows))
                .max()
                .unwrap_or_default()
                .to_f64()
        } else if draw_clusters {
            let visible_point_range = scene.bar_units.first().map(|units| {
                let range = units.index_range(scene.x.min_unit, scene.x.max_unit);
                let (start, end) = (range.start, range.end);
                let end = end.min(units.values().len()).min(
                    base_series
                        .point_count()
                        .saturating_sub(units.start_index()),
                );
                units.global_range(start..end)
            });
            let (lowest, highest) = scene.primary_domain_value_range();
            visible_point_range
                .map(|point_range| {
                    base_series
                        .max_cluster_qty_in_point_range(
                            self.footprint.cluster_kind,
                            point_range,
                            lowest,
                            highest,
                        )
                        .to_f64()
                })
                .unwrap_or_default()
        } else {
            0.0
        };

        let primary_plot = *scene.primary_plot();
        let primary_plot_bottom = primary_plot.y + primary_plot.height;
        let footprint_width =
            (scene.logical_bar_spacing() - FOOTPRINT_CELL_INSET_PX * 2.0).max(1.0);
        // imbalances are marked by the order-flow reads below (also on coalesced rows), so the
        // per-row marker lanes stay unused
        let imbalance: Option<(usize, bool, iced::Color)> = None;
        // the Imbalance cluster type judges each row itself (no marker lanes)
        let imbalance_kind: Option<(usize, bool, iced::Color)> =
            (self.footprint.cluster_kind == ClusterKind::Imbalance).then_some((
                self.footprint.imbalance.threshold_percent,
                self.footprint.imbalance.ignore_zeros,
                iced::Color::TRANSPARENT,
            ));
        let marker_color = self.footprint.imbalance.show.then(|| {
            crate::widget::resolve_theme_color(
                self.footprint.imbalance.color,
                palette,
                generated_accents,
            )
        });
        // canvas text paints over every fill, so cells under the summary band are not drawn
        let cells_bottom = if draw_clusters && footprint_width >= STATS_MIN_WIDTH_PX {
            primary_plot_bottom - stats_band_px(self.footprint)
        } else {
            primary_plot_bottom
        };
        let reads = self.footprint.reads;
        let read_rows = draw_clusters
            && (marker_color.is_some() || reads.stacked || reads.absorption || reads.exhaustion);
        let row_step_units = tick_size.units.saturating_mul(row_group).max(1);
        let draw_candlesticks = self.candlestick.visible
            && matches!(scene.primary.mark, MarkKind::Candle | MarkKind::Bar(_));
        let legend = super::chrome::footprint_summary_legend_rects(scene);

        frame.with_clip(primary_plot, |frame| {
            scene.for_each_bar(
                self.series,
                |series_index, index, _series, x_unit, point| {
                    if series_index != 0 || !in_visible_range(x_unit) {
                        return;
                    }

                    let series_anchor = scene
                        .primary
                        .series_percent_anchors
                        .first()
                        .copied()
                        .flatten();
                    let y_open = scene.map_primary_plot_with_anchor_f32(
                        point.kline.open.to_f32_lossy(),
                        series_anchor,
                    );
                    let y_high = scene.map_primary_plot_with_anchor_f32(
                        point.kline.high.to_f32_lossy(),
                        series_anchor,
                    );
                    let y_low = scene.map_primary_plot_with_anchor_f32(
                        point.kline.low.to_f32_lossy(),
                        series_anchor,
                    );
                    let y_close = scene.map_primary_plot_with_anchor_f32(
                        point.kline.close.to_f32_lossy(),
                        series_anchor,
                    );
                    let footprint = point.footprint;
                    set_size_price(point.kline.close.to_f64());
                    let mut extent = FootprintBarExtent {
                        top: y_high,
                        bottom: y_low,
                    };
                    let x_center = scene.map_x_plot(x_unit);
                    let mut layout = FootprintColumnLayout::new(
                        x_center,
                        footprint_width,
                        imbalance.is_some() && !footprint.rows().is_empty(),
                    );
                    layout.readability = self.text_readability;
                    if slim_candle && draw_clusters && !footprint.rows().is_empty() {
                        layout = layout.with_candle_placement(candle_placement);
                    }
                    let kind = self.footprint.cluster_kind;
                    if draw_clusters && self.footprint.display.percent {
                        set_footprint_percent_base(footprint);
                    }

                    if let Some(rows) = grouped_rows.get(&index) {
                        let scale = self.footprint.cluster_scaling.effective_qty(
                            max_cluster_qty,
                            grouped_max_qty(self.footprint.cluster_kind, rows),
                        );
                        for &(low, buy, sell) in rows {
                            let high = low
                                .checked_add_steps(row_group - 1, tick_size)
                                .unwrap_or(low);
                            let y = (scene
                                .map_primary_plot_with_anchor_f32(low.to_f32_lossy(), anchor)
                                + scene
                                    .map_primary_plot_with_anchor_f32(high.to_f32_lossy(), anchor))
                                * 0.5;
                            let cell_height = group_row_height.max(min_row_height);
                            if y + cell_height * 0.5 > cells_bottom {
                                continue;
                            }
                            if y + (cell_height * 0.5).max(TEXT_SIZE) < primary_plot.y {
                                continue;
                            }
                            let sell = sell.to_f64();
                            let buy = buy.to_f64();
                            let text_mode =
                                resolve_footprint_text_mode(layout, kind, cell_height, sell, buy);
                            if !text_mode.row_intersects_plot(
                                y,
                                cell_height,
                                min_row_height,
                                primary_plot,
                            ) {
                                continue;
                            }
                            extent.include_row(y, cell_height, text_mode);
                            draw_footprint_cluster_row(
                                frame,
                                self.footprint.cluster_kind,
                                layout,
                                y,
                                cell_height,
                                min_row_height,
                                sell,
                                buy,
                                scale,
                                text_mode,
                                palette,
                                None,
                            );
                        }
                    } else if draw_clusters && !coalesce {
                        let cluster_scale = self.footprint.cluster_scaling.effective_qty(
                            max_cluster_qty,
                            footprint.max_cluster_qty_all(self.footprint.cluster_kind),
                        );
                        for (price, group) in footprint.rows() {
                            let row_height =
                                row_height(scene, *price, tick_size, anchor).max(min_row_height);
                            let y = scene
                                .map_primary_plot_with_anchor_f32(price.to_f32_lossy(), anchor);
                            if y + row_height * 0.5 > cells_bottom {
                                continue;
                            }
                            if y + (row_height * 0.5).max(TEXT_SIZE) < primary_plot.y {
                                continue;
                            }
                            let sell = group.sell_qty.to_f64();
                            let buy = group.buy_qty.to_f64();
                            let text_mode =
                                resolve_footprint_text_mode(layout, kind, row_height, sell, buy);
                            if !text_mode.row_intersects_plot(
                                y,
                                row_height,
                                min_row_height,
                                primary_plot,
                            ) {
                                continue;
                            }
                            extent.include_row(y, row_height, text_mode);
                            draw_footprint_cluster_row(
                                frame,
                                self.footprint.cluster_kind,
                                layout,
                                y,
                                row_height,
                                min_row_height,
                                sell,
                                buy,
                                cluster_scale,
                                text_mode,
                                palette,
                                imbalance.or(imbalance_kind).map(
                                    |(threshold_percent, ignore_zeros, color)| {
                                        FootprintImbalance::new(
                                            footprint,
                                            *price,
                                            tick_size,
                                            threshold_percent,
                                            ignore_zeros,
                                            color,
                                        )
                                    },
                                ),
                            );
                        }
                    }

                    if draw_clusters && !coalesce && !footprint.rows().is_empty() {
                        let row_h = row_height(scene, point.kline.close, tick_size, anchor)
                            .max(min_row_height);
                        self.fill_bar_marks(
                            frame,
                            scene,
                            palette,
                            layout,
                            footprint,
                            anchor,
                            row_h,
                            cells_bottom,
                        );
                    }
                    if read_rows && !footprint.rows().is_empty() {
                        let mut cells: Vec<(Price, f64, f64)> = match grouped_rows.get(&index) {
                            Some(rows) => rows
                                .iter()
                                .map(|&(price, buy, sell)| (price, buy.to_f64(), sell.to_f64()))
                                .collect(),
                            None => footprint
                                .rows()
                                .iter()
                                .map(|(price, group)| {
                                    (*price, group.buy_qty.to_f64(), group.sell_qty.to_f64())
                                })
                                .collect(),
                        };
                        cells.sort_by_key(|cell| cell.0);
                        let rows: Vec<Row> = cells
                            .iter()
                            .map(|&(price, buy, sell)| Row {
                                level: price.units.div_euclid(row_step_units),
                                buy,
                                sell,
                            })
                            .collect();
                        let in_steps = |price: Price| price.units as f64 / row_step_units as f64;
                        let read = footprint_reads::read_bar(
                            &rows,
                            in_steps(point.kline.open),
                            in_steps(point.kline.close),
                            self.footprint.imbalance.threshold_percent,
                            self.footprint.imbalance.ignore_zeros,
                        );
                        // absorption and exhaustion are judged on the bar's real rows, not on
                        // the rows merged for display when zoomed out (a merged row swallows the
                        // wick's thin bottom and the heavy row just above it)
                        let edges = if grouped_rows.contains_key(&index) {
                            let step = tick_size.units.max(1);
                            let mut real: Vec<Row> = footprint
                                .rows()
                                .iter()
                                .map(|(price, group)| Row {
                                    level: price.units.div_euclid(step),
                                    buy: group.buy_qty.to_f64(),
                                    sell: group.sell_qty.to_f64(),
                                })
                                .collect();
                            real.sort_by_key(|row| row.level);
                            let steps = |price: Price| price.units as f64 / step as f64;
                            footprint_reads::read_bar(
                                &real,
                                steps(point.kline.open),
                                steps(point.kline.close),
                                self.footprint.imbalance.threshold_percent,
                                self.footprint.imbalance.ignore_zeros,
                            )
                        } else {
                            read.clone()
                        };
                        let cell_height = if coalesce {
                            group_row_height
                        } else {
                            row_height(scene, point.kline.close, tick_size, anchor)
                        }
                        .max(min_row_height);
                        let row_y = |price: Price| {
                            let low = scene
                                .map_primary_plot_with_anchor_f32(price.to_f32_lossy(), anchor);
                            if !coalesce {
                                return low;
                            }
                            let high = price
                                .checked_add_steps(row_group - 1, tick_size)
                                .unwrap_or(price);
                            (low + scene
                                .map_primary_plot_with_anchor_f32(high.to_f32_lossy(), anchor))
                                * 0.5
                        };
                        let buy_color = palette.success.strong.color;
                        let sell_color = palette.danger.strong.color;
                        if let Some(color) = marker_color {
                            let width = (footprint_width * 0.04).clamp(1.5, 3.0);
                            let height = (cell_height - 1.0).max(min_row_height);
                            for (cell, flags) in cells.iter().zip(&read.imbalances) {
                                let top = row_y(cell.0) - height * 0.5;
                                if flags.sell {
                                    frame.fill_rectangle(
                                        Point::new(layout.sell_cluster.left, top),
                                        Size::new(width, height),
                                        color,
                                    );
                                }
                                if flags.buy {
                                    frame.fill_rectangle(
                                        Point::new(layout.buy_cluster.right() - width, top),
                                        Size::new(width, height),
                                        color,
                                    );
                                }
                            }
                        }
                        if reads.stacked {
                            for stack in &read.stacks {
                                let (lane, color) = if stack.buy {
                                    (layout.buy_cluster, buy_color)
                                } else {
                                    (layout.sell_cluster, sell_color)
                                };
                                let top = row_y(cells[stack.last].0) - cell_height * 0.5;
                                let bottom = row_y(cells[stack.first].0) + cell_height * 0.5;
                                frame.fill_rectangle(
                                    Point::new(lane.left, top),
                                    Size::new(lane.width, bottom - top),
                                    color.scale_alpha(0.22),
                                );
                                let edge = (footprint_width * 0.05).clamp(2.0, 4.0);
                                let x = if stack.buy {
                                    lane.right() - edge
                                } else {
                                    lane.left
                                };
                                frame.fill_rectangle(
                                    Point::new(x, top),
                                    Size::new(edge, bottom - top),
                                    color,
                                );
                            }
                        }
                        if reads.exhaustion {
                            let high = point.kline.high.to_f64();
                            let low = point.kline.low.to_f64();
                            if edges.exhaustion_low {
                                self.behavior_tag(
                                    frame, scene, palette, "EX", x_center, high, low, true, 0,
                                    buy_color,
                                );
                            }
                            if edges.exhaustion_high {
                                self.behavior_tag(
                                    frame, scene, palette, "EX", x_center, high, low, false, 0,
                                    sell_color,
                                );
                            }
                        }
                    }

                    // ATAS: the bar's cluster framed in its candle colour, its volume and delta
                    // in a box above the high
                    if draw_clusters && !footprint.rows().is_empty() {
                        let color = self.candlestick_color(
                            point.kline.close >= point.kline.open,
                            palette,
                            generated_accents,
                        );
                        let half_row = row_height(scene, point.kline.high, tick_size, anchor) * 0.5;
                        let left = layout.sell_cluster.left - 1.0;
                        let right = layout.buy_cluster.right() + 1.0;
                        let top = y_high - half_row;
                        let bottom = y_low + half_row;
                        if !slim_candle {
                            frame.stroke(
                                &canvas::Path::rectangle(
                                    Point::new(left, top),
                                    Size::new(right - left, (bottom - top).max(1.0)),
                                ),
                                canvas::Stroke::default().with_width(1.5).with_color(color),
                            );
                        }
                        let (mut volume, mut delta) = (0.0_f64, 0.0_f64);
                        for group in footprint.rows().values() {
                            let (b, s) = (group.buy_qty.to_f64(), group.sell_qty.to_f64());
                            volume += b + s;
                            delta += b - s;
                        }
                        let size = 10.0_f32;
                        let vol_text = short_qty(volume);
                        let delta_text = if delta >= 0.0 {
                            short_qty(delta)
                        } else {
                            format!("-{}", short_qty(-delta))
                        };
                        let chars = vol_text.chars().count().max(delta_text.chars().count()) as f32;
                        let w = chars * size * 0.6 + 6.0;
                        let h = size * 2.0 + 4.0;
                        extent.top = extent.top.min(top);
                        extent.bottom = extent.bottom.max(bottom);
                        // the numbers reach past the candle's high and low: names stay off them
                        BAR_BOXES.with(|boxes| {
                            boxes.borrow_mut().push(Rectangle::new(
                                Point::new(left, extent.top),
                                Size::new(right - left, extent.bottom - extent.top),
                            ));
                        });
                        if w <= footprint_width
                            && let Some(rect) = extent.summary_box(
                                x_center,
                                Size::new(w, h),
                                primary_plot,
                                cells_bottom,
                                &legend,
                            )
                        {
                            let box_top = rect.y;
                            let bx = rect.x;
                            frame.fill_rectangle(
                                Point::new(bx, box_top),
                                Size::new(w, h),
                                palette.background.base.color.scale_alpha(0.9),
                            );
                            frame.stroke(
                                &canvas::Path::rectangle(Point::new(bx, box_top), Size::new(w, h)),
                                canvas::Stroke::default()
                                    .with_width(1.0)
                                    .with_color(palette.primary.base.color.scale_alpha(0.7)),
                            );
                            for (i, (content, c)) in [
                                (vol_text, palette.background.base.text),
                                (
                                    delta_text,
                                    if delta >= 0.0 {
                                        palette.success.base.color
                                    } else {
                                        palette.danger.base.color
                                    },
                                ),
                            ]
                            .into_iter()
                            .enumerate()
                            {
                                frame.fill_text(canvas::Text {
                                    content,
                                    position: Point::new(
                                        x_center,
                                        box_top + 2.0 + size * (i as f32 + 0.5),
                                    ),
                                    color: c,
                                    size: size.into(),
                                    align_x: iced::Alignment::Center.into(),
                                    align_y: iced::Alignment::Center.into(),
                                    font: style::MONO,
                                    ..Default::default()
                                });
                            }
                        } else {
                            extent.paint_compact_delta(
                                frame,
                                x_center,
                                footprint_width,
                                delta,
                                if delta >= 0.0 {
                                    palette.success.base.color
                                } else {
                                    palette.danger.base.color
                                },
                                primary_plot,
                                cells_bottom,
                                &legend,
                            );
                        }
                    }

                    if draw_candlesticks {
                        draw_footprint_candle(
                            frame,
                            layout,
                            y_open,
                            y_high,
                            y_low,
                            y_close,
                            pixels,
                            self.candlestick_color(
                                point.kline.close >= point.kline.open,
                                palette,
                                generated_accents,
                            ),
                            {
                                let has_cells = draw_clusters && !footprint.rows().is_empty();
                                match self.footprint.display.candle_body {
                                    Body::Outline => 0.0,
                                    Body::Center | Body::Left | Body::Right => {
                                        if slim_candle || !has_cells { 1.0 } else { 0.0 }
                                    }
                                    Body::Solid if has_cells => 0.3,
                                    Body::Solid => 1.0,
                                    Body::Auto if has_cells => 0.0,
                                    Body::Auto => 1.0,
                                }
                            },
                        );
                    }
                },
            );
            if draw_clusters {
                if reads.dynamic_levels {
                    self.fill_dynamic_levels(frame, scene, palette);
                }
                if reads.cluster_search {
                    let w = footprint_width;
                    self.fill_cluster_search(frame, scene, |x| (x - w * 0.5, w));
                }
                if reads.stop_runs {
                    self.fill_stop_runs(frame, scene, palette);
                }
                if reads.poc_migration || reads.delta_flip {
                    self.fill_poc_migration_and_flips(frame, scene, palette);
                }
                if reads.unfinished {
                    self.fill_unfinished_auctions(frame, scene, anchor);
                }
                if self.footprint.reads.absorption {
                    self.fill_absorption_levels(frame, scene, palette, anchor);
                }
                self.fill_footprint_stats(frame, scene, palette, footprint_width);
            }
        });
    }

    /// The bars' absorption levels (ATAS: heavy aggression into a bar's lower / upper third
    /// that did not move price on), from the bar still trading on: "ABS?" faint while it
    /// holds, "ABS" solid once price moved away, "ABS x" dotted for a few bars after price
    /// traded through it.
    pub(super) fn absorption_inputs(
        &self,
    ) -> Option<(Vec<UnixMs>, Vec<footprint_reads::AbsBar>, i64)> {
        const LOOKBACK_BARS: usize = 400;
        let base_series = self.series.first()?;
        let data::chart::kline::series::KlineSeriesPoints::Time(points) = base_series.points()
        else {
            return None;
        };
        let step = base_series.tick_size().units.max(1);
        let skip = base_series.point_count().saturating_sub(LOOKBACK_BARS);
        let mut times = Vec::new();
        let mut bars = Vec::new();
        for (_, point) in points.skip(skip) {
            let k = &point.kline;
            let in_steps = |p: exchange::unit::Price| p.units as f64 / step as f64;
            let (high, low) = (in_steps(k.high), in_steps(k.low));
            let trades = point.footprint.rows();
            let mut bar = footprint_reads::AbsBar {
                high,
                low,
                close: in_steps(k.close),
                ..Default::default()
            };
            if !trades.is_empty() {
                let third = (high - low) / 3.0;
                let mut total = 0.0;
                for (price, g) in trades {
                    let (b, s) = (g.buy_qty.to_f64(), g.sell_qty.to_f64());
                    total += b + s;
                    let level = price.units.div_euclid(step);
                    let row = footprint_reads::Row {
                        level,
                        buy: b,
                        sell: s,
                    };
                    if (level as f64) <= low + third {
                        bar.low_zone.push(row);
                    } else if (level as f64) >= high - third {
                        bar.high_zone.push(row);
                    }
                }
                bar.low_zone.sort_by_key(|r| r.level);
                bar.high_zone.sort_by_key(|r| r.level);
                bar.average_row = total / trades.len() as f64;
            }
            times.push(k.time);
            bars.push(bar);
        }
        Some((times, bars, step))
    }

    pub(super) fn absorption_rule(&self) -> footprint_reads::AbsRule {
        let r = self.footprint.reads;
        footprint_reads::AbsRule {
            ratio: f64::from(r.abs_ratio_pct) / 100.0,
            heavy: f64::from(r.abs_heavy_pct) / 100.0,
            stack: usize::from(r.abs_stack.max(1)),
            bounce: f64::from(r.abs_bounce_pct) / 100.0,
            hold: 0.15,
        }
    }

    fn fill_absorption_levels(
        &self,
        frame: &mut PaintInputs,
        scene: &Scene,
        palette: &Extended,
        anchor: Option<f32>,
    ) {
        // a failed level stays this many bars, dotted, then goes
        const FAILED_BARS: usize = 10;
        let Some((times, bars, step)) = self.absorption_inputs() else {
            return;
        };
        let levels = footprint_reads::absorption_levels(&bars, &self.absorption_rule());
        let Some(last) = bars.last() else {
            return;
        };
        let now = last.close;
        let newest = bars.len() - 1;
        let mut shown: Vec<&footprint_reads::AbsLevel> = levels
            .iter()
            .filter(|l| match l.state {
                footprint_reads::AbsState::Failed(at) => newest - at < FAILED_BARS,
                _ => true,
            })
            .collect();
        // the nearest to the price: N above and N below (0 = all)
        let lines = usize::from(self.footprint.reads.abs_lines);
        if lines > 0 {
            let mut above: Vec<_> = shown
                .iter()
                .copied()
                .filter(|l| l.level as f64 >= now)
                .collect();
            let mut below: Vec<_> = shown
                .iter()
                .copied()
                .filter(|l| (l.level as f64) < now)
                .collect();
            above.sort_by_key(|l| l.level);
            below.sort_by_key(|l| std::cmp::Reverse(l.level));
            above.truncate(lines);
            below.truncate(lines);
            shown = above.into_iter().chain(below).collect();
        }
        let plot = *scene.primary_plot();
        let end_x =
            plot.x + scene.map_x_plot(0) + (8.0 * scene.logical_bar_spacing()).clamp(30.0, 140.0);
        for level in shown {
            let price = exchange::unit::Price::from_units(level.level * step).to_f64();
            let y = scene.map_primary_plot_with_anchor_f32(price as f32, anchor);
            let Some(x) = scene
                .x
                .axis
                .unit_from_time_f32(times[level.bar])
                .map(|unit| scene.map_x_plot_f32(unit))
            else {
                continue;
            };
            if !x.is_finite()
                || !y.is_finite()
                || y < plot.y
                || y > plot.y + plot.height
                || x > end_x
            {
                continue;
            }
            // who won the auction there: sellers absorbed at a low = buyers pushed back (green,
            // support); buyers absorbed at a high = sellers pushed back (red, resistance)
            let base = if level.at_high {
                palette.danger.base.color
            } else {
                palette.success.base.color
            };
            // the how-manyth time this price (within 2 rows) was absorbed, either side: a level
            // defended again and again is a strong one (a thicker ring, "ABS x2")
            let times = 1 + levels
                .iter()
                .filter(|o| o.bar < level.bar && (o.level - level.level).abs() <= 2)
                .count();
            let (alpha, width, dash, tag): (f32, f32, &[f32], &str) = match level.state {
                footprint_reads::AbsState::Forming => (0.6, 1.0, &[5.0, 3.0], "ABS?"),
                footprint_reads::AbsState::Confirmed => (1.0, 1.5, &[], "ABS"),
                footprint_reads::AbsState::Failed(_) => (0.35, 1.0, &[1.5, 3.0], "ABS x"),
            };
            let color = base.scale_alpha(alpha);
            let spacing = scene.logical_bar_spacing().max(1.0);
            // the line from the ring on to the live bar: the level it left behind
            let ring_w = (spacing * 0.9).clamp(12.0, 120.0);
            frame.stroke(
                &canvas::Path::line(Point::new(x + ring_w * 0.5, y), Point::new(end_x, y)),
                canvas::Stroke {
                    line_dash: canvas::LineDash {
                        segments: dash,
                        offset: 0,
                    },
                    ..Default::default()
                }
                .with_color(color)
                .with_width(width),
            );
            // the ring round the exact price that was absorbed, in its bar
            let next = exchange::unit::Price::from_units((level.level + 1) * step).to_f64();
            let row_px = (scene.map_primary_plot_with_anchor_f32(next as f32, anchor) - y).abs();
            let ring_h = (row_px + 6.0).clamp(10.0, 40.0);
            let ring = canvas::Path::rounded_rectangle(
                Point::new(x - ring_w * 0.5, y - ring_h * 0.5),
                Size::new(ring_w, ring_h),
                (ring_h * 0.5).into(),
            );
            frame.fill(&ring, base.scale_alpha(0.22 * alpha.max(0.5)));
            frame.stroke(
                &ring,
                canvas::Stroke::default()
                    .with_color(base.scale_alpha(alpha.max(0.5)))
                    .with_width(if times > 1 { 3.0 } else { 2.0 }),
            );
            let bar = &bars[level.bar];
            let label = if times > 1 {
                format!("{tag} ×{times}")
            } else {
                tag.to_string()
            };
            self.behavior_tag(
                frame,
                scene,
                palette,
                &label,
                x,
                Price::from_units((bar.high * step as f64).round() as i64).to_f64(),
                Price::from_units((bar.low * step as f64).round() as i64).to_f64(),
                !level.at_high,
                3,
                base.scale_alpha(alpha.max(0.65)),
            );
            super::painting::marks::push_level_label(super::painting::marks::LevelLabelOut {
                price,
                y,
                end_x,
                text: format!("{tag} {price:.2} {:.1}x", level.times_average),
                color,
            });
        }
    }

    /// Unfinished auctions ("unfinished business"): highs / lows of closed bars where both
    /// sides traded at the exact extreme price, drawn until a later bar trades through them.
    fn fill_unfinished_auctions(
        &self,
        frame: &mut PaintInputs,
        scene: &Scene,
        anchor: Option<f32>,
    ) {
        const LOOKBACK_BARS: usize = 400;
        let Some(base_series) = self.series.first() else {
            return;
        };
        let data::chart::kline::series::KlineSeriesPoints::Time(points) = base_series.points()
        else {
            return;
        };
        let skip = base_series.point_count().saturating_sub(LOOKBACK_BARS);
        let rule = self.footprint.reads.ua_rule();
        let mut bars: Vec<(UnixMs, f64, f64, bool, bool)> = points
            .skip(skip)
            .map(|(_, point)| {
                // the ATAS rule (both sides traded at the extreme row) plus the mode's filter:
                // the smaller side at least `balance` of the larger (not a stray print), the row
                // at least `row` of the bar's average row (the tails of any bar are thinner than
                // its middle) and each side at least `min_volume` (the ATAS volume filter)
                let trades = point.footprint.rows();
                let average_row = if trades.is_empty() {
                    0.0
                } else {
                    trades.values().map(|g| g.total_qty().to_f64()).sum::<f64>()
                        / trades.len() as f64
                };
                let real = |price: Option<&exchange::unit::Price>| {
                    price.and_then(|p| trades.get(p)).is_some_and(|g| {
                        let (b, s) = (g.buy_qty.to_f64(), g.sell_qty.to_f64());
                        b > 0.0
                            && s > 0.0
                            && b.min(s) >= rule.balance * b.max(s)
                            && b + s >= rule.row * average_row
                            && b.min(s) >= rule.min_volume
                    })
                };
                let (low_open, high_open) = (real(trades.keys().min()), real(trades.keys().max()));
                (
                    point.kline.time,
                    point.kline.high.to_f64(),
                    point.kline.low.to_f64(),
                    high_open,
                    low_open,
                )
            })
            .collect();
        // the newest bar is still trading: not an auction yet, but price reaching a level in it
        // already finishes that level
        if let Some(live) = bars.last_mut() {
            live.3 = false;
            live.4 = false;
        }
        let extremes: Vec<(f64, f64, bool, bool)> = bars
            .iter()
            .map(|bar| (bar.1, bar.2, bar.3, bar.4))
            .collect();
        let plot = *scene.primary_plot();
        let color = iced::Color::from_rgb8(255, 190, 60);
        // to a few bars past the live bar, like every level line: its label follows the end
        let end_x =
            plot.x + scene.map_x_plot(0) + (8.0 * scene.logical_bar_spacing()).clamp(30.0, 140.0);
        let mut found = footprint_reads::open_unfinished(&extremes);
        // only the nearest to the price: N above and N below
        if let Some(nearest) = rule.lines
            && let Some(last) = bars.last().map(|b| (b.1 + b.2) / 2.0)
        {
            let price_of =
                |(i, is_high): &(usize, bool)| if *is_high { bars[*i].1 } else { bars[*i].2 };
            let mut above: Vec<(usize, bool)> = found
                .iter()
                .copied()
                .filter(|f| price_of(f) >= last)
                .collect();
            let mut below: Vec<(usize, bool)> = found
                .iter()
                .copied()
                .filter(|f| price_of(f) < last)
                .collect();
            above.sort_by(|a, b| price_of(a).total_cmp(&price_of(b)));
            below.sort_by(|a, b| price_of(b).total_cmp(&price_of(a)));
            above.truncate(nearest);
            below.truncate(nearest);
            found = above.into_iter().chain(below).collect();
        }
        // test hook: the auctions found, with the two sides at their extreme row
        if std::env::var("VAYNEX_DEBUG_UA").is_ok() {
            static LAST: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
            let points: Vec<_> = match base_series.points() {
                data::chart::kline::series::KlineSeriesPoints::Time(points) => {
                    points.skip(skip).collect()
                }
                _ => Vec::new(),
            };
            let text = found
                .iter()
                .filter_map(|(index, is_high)| {
                    let (_, point) = points.get(*index)?;
                    let trades = point.footprint.rows();
                    let row = if *is_high {
                        trades.keys().max()?
                    } else {
                        trades.keys().min()?
                    };
                    let g = trades.get(row)?;
                    Some(format!(
                        "{} {} row {:.1} buy {:.4} sell {:.4} (bar H {:.1} L {:.1})",
                        point.kline.time.as_u64(),
                        if *is_high { "HIGH" } else { "LOW" },
                        row.to_f64(),
                        g.buy_qty.to_f64(),
                        g.sell_qty.to_f64(),
                        point.kline.high.to_f64(),
                        point.kline.low.to_f64()
                    ))
                })
                .collect::<Vec<_>>()
                .join(" | ");
            // and every bar's absorption / exhaustion on its real rows
            let reads: Vec<String> = points
                .iter()
                .filter(|(_, p)| !p.footprint.rows().is_empty())
                .filter_map(|(_, point)| {
                    let step = base_series.tick_size().units.max(1);
                    let mut rows: Vec<footprint_reads::Row> = point
                        .footprint
                        .rows()
                        .iter()
                        .map(|(price, g)| footprint_reads::Row {
                            level: price.units.div_euclid(step),
                            buy: g.buy_qty.to_f64(),
                            sell: g.sell_qty.to_f64(),
                        })
                        .collect();
                    rows.sort_by_key(|row| row.level);
                    let steps = |price: exchange::unit::Price| price.units as f64 / step as f64;
                    let r = footprint_reads::read_bar(
                        &rows,
                        steps(point.kline.open),
                        steps(point.kline.close),
                        self.footprint.imbalance.threshold_percent,
                        self.footprint.imbalance.ignore_zeros,
                    );
                    let flags = [(r.exhaustion_low, "EX_LOW"), (r.exhaustion_high, "EX_HIGH")];
                    let on: Vec<&str> = flags.iter().filter(|f| f.0).map(|f| f.1).collect();
                    (!on.is_empty())
                        .then(|| format!("{} {}", point.kline.time.as_u64(), on.join("+")))
                })
                .collect();
            let absorption = match self.absorption_inputs() {
                Some((times, bars, step)) => {
                    footprint_reads::absorption_levels(&bars, &self.absorption_rule())
                        .iter()
                        .map(|l| {
                            format!(
                                "{} {} {:.1} {} agg {:.0} other {:.0} x{:.2}",
                                times[l.bar].as_u64(),
                                if l.at_high { "HIGH" } else { "LOW" },
                                exchange::unit::Price::from_units(l.level * step).to_f64(),
                                match l.state {
                                    footprint_reads::AbsState::Failed(at) =>
                                        format!("Failed@{}", times[at].as_u64()),
                                    state => format!("{state:?}"),
                                },
                                l.aggressor,
                                l.other,
                                l.times_average
                            )
                        })
                        .collect::<Vec<_>>()
                        .join(" | ")
                }
                None => String::new(),
            };
            let filled = points
                .iter()
                .filter(|(_, p)| !p.footprint.rows().is_empty())
                .count();
            let text = format!(
                "[{filled} bars with trades] {} || reads: {} || abs: {}",
                if text.is_empty() {
                    "none".to_string()
                } else {
                    text
                },
                reads.join(" | "),
                absorption
            );
            if let Ok(mut last) = LAST.lock()
                && *last != text
            {
                log::info!("UA debug: {text}");
                *last = text;
            }
        }
        for (index, is_high) in found {
            let bar = bars[index];
            let price = if is_high { bar.1 } else { bar.2 };
            let y = scene.map_primary_plot_with_anchor_f32(price as f32, anchor);
            let Some(x) = scene
                .x
                .axis
                .unit_from_time_f32(bar.0)
                .map(|unit| scene.map_x_plot_f32(unit))
            else {
                continue;
            };
            if !x.is_finite()
                || !y.is_finite()
                || y < plot.y
                || y > plot.y + plot.height
                || x > end_x
            {
                continue;
            }
            frame.stroke(
                &canvas::Path::line(Point::new(x, y), Point::new(end_x, y)),
                canvas::Stroke {
                    line_dash: canvas::LineDash {
                        segments: &[2.0, 3.0],
                        offset: 0,
                    },
                    ..Default::default()
                }
                .with_color(color.scale_alpha(0.85))
                .with_width(1.0),
            );
            super::painting::marks::push_level_label(super::painting::marks::LevelLabelOut {
                price,
                y,
                end_x,
                text: format!("UA {} {price:.2}", if is_high { "HIGH" } else { "LOW" }),
                color,
            });
        }
    }

    /// Statistics band at the bottom of the price pane (as ATAS / Sierra Chart footprint
    /// "summary"): per bar delta (heat shaded), delta as a share of volume, the day's
    /// cumulative delta and total traded volume. A delta cell outlined in amber is a bar that
    /// closed against its own delta.
    fn fill_footprint_stats(
        &self,
        frame: &mut PaintInputs,
        scene: &Scene,
        palette: &Extended,
        footprint_width: f32,
    ) {
        const STATS_TEXT_PX: f32 = 10.0;
        const LABELS_PX: f32 = 44.0;
        const DAY_MS: u64 = 86_400_000;
        const DIVERGENCE_MIN_DELTA_RATIO: f64 = 0.08;
        let rows = self.footprint.stats.rows();
        if footprint_width < 1.0 || rows.is_empty() {
            return;
        }
        self.begin_size_text();
        let band_px = stats_band_px(self.footprint);
        // narrow bars keep their coloured cells; the numbers come back once they fit
        let numbers = footprint_width >= STATS_MIN_WIDTH_PX;
        let plot = *scene.primary_plot();
        let band_top = plot.y + plot.height - band_px;
        frame.fill_rectangle(
            Point::new(plot.x, band_top),
            Size::new(plot.width, plot.y + plot.height - band_top),
            palette.background.base.color.scale_alpha(0.92),
        );
        frame.fill_rectangle(
            Point::new(plot.x, band_top),
            Size::new(plot.width, 1.0),
            palette.background.strong.color.scale_alpha(0.6),
        );
        let muted = palette.background.base.text.scale_alpha(0.55);
        let in_visible_range =
            |x_unit: i64| x_unit >= scene.x.min_unit && x_unit <= scene.x.max_unit;

        struct BarStats {
            x: f32,
            time: UnixMs,
            buy: f64,
            sell: f64,
            diverges: bool,
            close: f64,
        }
        let mut bars = Vec::new();
        scene.for_each_bar(self.series, |series_index, _, _, x_unit, point| {
            if series_index != 0 || !in_visible_range(x_unit) {
                return;
            }
            let Some(summary) = point.footprint.shown_summary() else {
                return;
            };
            let (buy, sell) = (summary.buy_qty.to_f64(), summary.sell_qty.to_f64());
            let x = scene.map_x_plot(x_unit);
            if x - footprint_width * 0.5 < plot.x + LABELS_PX {
                return;
            }
            bars.push(BarStats {
                x,
                time: point.kline.time,
                buy,
                sell,
                diverges: footprint_reads::delta_divergence(
                    point.kline.open.to_f64(),
                    point.kline.close.to_f64(),
                    buy,
                    sell,
                    DIVERGENCE_MIN_DELTA_RATIO,
                ),
                close: point.kline.close.to_f64(),
            });
        });
        if bars.is_empty() {
            return;
        }

        // cumulative delta since 00:00 UTC of each bar's day, and over every loaded bar
        let mut session_cvd: BTreeMap<u64, f64> = BTreeMap::new();
        let mut total_cvd: BTreeMap<u64, f64> = BTreeMap::new();
        if let Some(base_series) = self.series.first()
            && let data::chart::kline::series::KlineSeriesPoints::Time(points) =
                base_series.points()
        {
            let (mut day, mut running, mut total) = (u64::MAX, 0.0, 0.0);
            for (_, point) in points {
                let time = point.kline.time.as_u64();
                if time / DAY_MS != day {
                    day = time / DAY_MS;
                    running = 0.0;
                }
                if let Some(summary) = point.footprint.shown_summary() {
                    let delta = summary.buy_qty.to_f64() - summary.sell_qty.to_f64();
                    running += delta;
                    total += delta;
                }
                session_cvd.insert(time, running);
                total_cvd.insert(time, total);
            }
        }

        // ATAS Cluster Statistic: one coloured cell per bar and row, deeper for larger values
        let deltas: Vec<f64> = bars.iter().map(|bar| bar.buy - bar.sell).collect();
        let changes: Vec<Option<f64>> = (0..bars.len())
            .map(|i| (i > 0).then(|| deltas[i] - deltas[i - 1]))
            .collect();
        let sessions: Vec<Option<f64>> = bars
            .iter()
            .map(|bar| session_cvd.get(&bar.time.as_u64()).copied())
            .collect();
        let totals: Vec<Option<f64>> = bars
            .iter()
            .map(|bar| total_cvd.get(&bar.time.as_u64()).copied())
            .collect();
        let volumes: Vec<f64> = bars.iter().map(|bar| bar.buy + bar.sell).collect();
        let delta_pcts: Vec<Option<f64>> = deltas
            .iter()
            .zip(&volumes)
            .map(|(delta, volume)| (*volume > 0.0).then(|| 100.0 * delta / volume))
            .collect();
        // forced liquidations per bar (longs, shorts), quote currency; a bar ends where the
        // next visible one starts, the last one now
        let liq_symbol = rows
            .contains(&FootprintStatsRow::Liquidations)
            .then(|| self.series.first())
            .flatten()
            .and_then(|series| crate::liquidations::symbol_for(&series.ticker_info.ticker));
        let liquidations: Vec<Option<(f64, f64)>> = (0..bars.len())
            .map(|i| {
                let symbol = liq_symbol.as_deref()?;
                let from = bars[i].time.as_u64();
                let to = bars
                    .get(i + 1)
                    .map_or_else(exchange::clock::now_ms, |next| next.time.as_u64());
                crate::liquidations::totals(symbol, from, to.max(from + 1))
            })
            .collect();
        let max_abs =
            |values: &mut dyn Iterator<Item = f64>| values.map(f64::abs).fold(0.0, f64::max);
        let max_delta = max_abs(&mut deltas.iter().copied());
        let max_change = max_abs(&mut changes.iter().flatten().copied());
        let max_session = max_abs(&mut sessions.iter().flatten().copied());
        let max_total = max_abs(&mut totals.iter().flatten().copied());
        let max_volume = max_abs(&mut volumes.iter().copied());
        let max_liq = max_abs(&mut liquidations.iter().flatten().map(|(l, s)| l + s));
        let signed = |value: f64| {
            if value > 0.0 {
                short_qty(value)
            } else if value < 0.0 {
                format!("-{}", short_qty(-value))
            } else {
                "0".to_string()
            }
        };
        let side_color = |value: f64| {
            if value > 0.0 {
                palette.success.base.color
            } else if value < 0.0 {
                palette.danger.base.color
            } else {
                muted
            }
        };
        let text = palette.background.base.text;
        let cell_left = |x: f32| x - footprint_width * 0.5 + 0.5;
        let row_top = |row: f32| band_top + 2.0 + STATS_ROW_PX * row;
        let cell = |frame: &mut PaintInputs,
                    x: f32,
                    row: f32,
                    value: f64,
                    max: f64,
                    fill: iced::Color,
                    label: String| {
            let heat = if max > 0.0 {
                (value.abs() / max) as f32
            } else {
                0.0
            };
            let background = fill.scale_alpha(0.14 + 0.62 * heat);
            frame.fill_rectangle(
                Point::new(cell_left(x), row_top(row)),
                Size::new((footprint_width - 1.0).max(1.0), STATS_ROW_PX - 1.0),
                background,
            );
            if !numbers {
                return;
            }
            let size = (STATS_TEXT_PX * self.text_readability.scale())
                .min(STATS_ROW_PX - 1.0)
                .min(footprint_width / (label.len().max(4) as f32 * (CHAR_W / TEXT_SIZE)));
            draw_footprint_text(
                frame,
                label,
                Point::new(x, row_top(row) + STATS_ROW_PX * 0.5),
                size,
                super::readable_foreground(
                    self.text_readability,
                    text,
                    composite_color(background, palette.background.base.color),
                ),
                iced::Alignment::Center,
            );
        };
        for (i, bar) in bars.iter().enumerate() {
            set_size_price(bar.close);
            for (row, kind) in rows.iter().enumerate() {
                let row = row as f32;
                match kind {
                    FootprintStatsRow::Delta => {
                        let delta = deltas[i];
                        cell(
                            frame,
                            bar.x,
                            row,
                            delta,
                            max_delta,
                            side_color(delta),
                            signed(delta),
                        );
                        if self.footprint.reads.divergence && bar.diverges {
                            frame.stroke(
                                &canvas::Path::rectangle(
                                    Point::new(cell_left(bar.x) + 0.5, row_top(row) + 0.5),
                                    Size::new(footprint_width - 2.0, STATS_ROW_PX - 2.0),
                                ),
                                canvas::Stroke::default()
                                    .with_color(iced::Color::from_rgb8(255, 190, 60))
                                    .with_width(1.0),
                            );
                        }
                    }
                    // strength against a fully one-sided bar (100 %), not the screen's largest
                    FootprintStatsRow::DeltaPct => {
                        if let Some(pct) = delta_pcts[i] {
                            let label = if pct.abs() < 0.5 {
                                "0%".to_owned()
                            } else {
                                format!("{pct:+.0}%")
                            };
                            cell(frame, bar.x, row, pct, 60.0, side_color(pct), label);
                        }
                    }
                    FootprintStatsRow::SessionDelta => {
                        if let Some(session) = sessions[i] {
                            cell(
                                frame,
                                bar.x,
                                row,
                                session,
                                max_session,
                                side_color(session),
                                signed(session),
                            );
                        }
                    }
                    FootprintStatsRow::DeltaChange => {
                        if let Some(change) = changes[i] {
                            cell(
                                frame,
                                bar.x,
                                row,
                                change,
                                max_change,
                                side_color(change),
                                signed(change),
                            );
                        }
                    }
                    FootprintStatsRow::Cvd => {
                        if let Some(total) = totals[i] {
                            cell(
                                frame,
                                bar.x,
                                row,
                                total,
                                max_total,
                                side_color(total),
                                signed(total),
                            );
                        }
                    }
                    FootprintStatsRow::Volume => {
                        let volume = volumes[i];
                        cell(
                            frame,
                            bar.x,
                            row,
                            volume,
                            max_volume,
                            palette.background.strong.color,
                            short_qty(volume),
                        );
                    }
                    // red = mostly longs liquidated (forced selling), green = mostly shorts
                    FootprintStatsRow::Liquidations => match liquidations[i] {
                        Some((long, short)) if long + short > 0.0 => {
                            cell(
                                frame,
                                bar.x,
                                row,
                                long + short,
                                max_liq,
                                side_color(short - long),
                                short_qty(long + short),
                            );
                        }
                        Some(_) => cell(frame, bar.x, row, 0.0, max_liq, muted, "0".to_owned()),
                        None if liq_symbol.is_some() && numbers => draw_footprint_text(
                            frame,
                            "-".to_owned(),
                            Point::new(bar.x, row_top(row) + STATS_ROW_PX * 0.5),
                            STATS_TEXT_PX,
                            muted,
                            iced::Alignment::Center,
                        ),
                        None => {}
                    },
                }
            }
        }

        frame.fill_rectangle(
            Point::new(plot.x, band_top + 1.0),
            Size::new(LABELS_PX, band_px - 1.0),
            palette.background.base.color,
        );
        let labels: Vec<&str> = rows
            .iter()
            .map(|row| match row {
                FootprintStatsRow::Liquidations if liq_symbol.is_none() => "LIQ n/a",
                row => row.label(),
            })
            .collect();
        frame.fill_text(canvas::Text {
            content: labels.join("\n"),
            position: Point::new(plot.x + 3.0, band_top + 2.0),
            color: muted.scale_alpha(1.5),
            size: STATS_TEXT_PX.into(),
            line_height: iced::widget::text::LineHeight::Absolute(STATS_ROW_PX.into()),
            font: style::MONO,
            ..Default::default()
        });
    }

    pub(super) fn fill_footprint_poc_overlay(
        &self,
        frame: &mut PaintInputs,
        scene: &Scene,
        palette: &Extended,
        generated_accents: &[iced::Color; ACCENT_COUNT],
        pixels: PixelGeometry,
    ) {
        if !self.footprint.visible {
            return;
        }

        let config = self.footprint.poc;
        if !config.show_poc && !config.show_npoc {
            return;
        }
        let Some(base_series) = self.series.first() else {
            return;
        };
        let point_count = base_series.point_count();
        let (earliest, latest) = match scene.x.axis {
            XAxis::Time { .. } => {
                let (Some(earliest), Some(latest)) = (
                    scene.x.axis.time_from_unit(scene.x.min_unit),
                    scene.x.axis.time_from_unit(scene.x.max_unit),
                ) else {
                    return;
                };
                (earliest, latest)
            }
            XAxis::Tick { .. } => {
                let to_forward_index = |unit: i64| {
                    scene
                        .x
                        .axis
                        .tick_from_unit(unit)
                        .map(|from_latest| {
                            point_count
                                .saturating_sub(1)
                                .saturating_sub(from_latest.as_u64() as usize)
                        })
                        .unwrap_or_default()
                };
                (
                    UnixMs::new(to_forward_index(scene.x.min_unit) as u64),
                    UnixMs::new(to_forward_index(scene.x.max_unit) as u64),
                )
            }
        };
        let lines = base_series.footprint_poc_lines(earliest, latest);
        if lines.is_empty() {
            return;
        }

        let primary_plot = *scene.primary_plot();
        let tick_size = base_series.tick_size();
        let min_row_height = pixels.logical_width_from_physical(1);
        let naked_line_end = primary_plot.x + primary_plot.width;
        let npoc_color = crate::widget::resolve_theme_color(
            config.colors.color_for(FootprintPocColorSlot::Npoc),
            palette,
            generated_accents,
        )
        .scale_alpha(0.7);
        let poc_color = crate::widget::resolve_theme_color(
            config.colors.color_for(FootprintPocColorSlot::Poc),
            palette,
            generated_accents,
        )
        .scale_alpha(0.85);
        let anchor = scene
            .primary
            .series_percent_anchors
            .first()
            .copied()
            .flatten();
        let x_for_time = |value: UnixMs| -> Option<f32> {
            scene
                .x
                .axis
                .unit_from_time_f32(value)
                .map(|unit| scene.map_x_plot_f32(unit))
        };
        let x_for_tick_from_latest = |value: UnixMs| -> Option<f32> {
            Some(
                scene
                    .x
                    .axis
                    .unit_from_tick(TickIndex::from_u64(value.as_u64())) as f32,
            )
            .map(|unit| scene.map_x_plot_f32(unit))
        };
        let x_for_tick_start = |value: UnixMs| -> Option<f32> {
            let index = usize::try_from(value.as_u64()).ok()?;
            let from_latest = point_count.checked_sub(index.checked_add(1)?)?;
            x_for_tick_from_latest(UnixMs::new(from_latest as u64))
        };
        frame.with_clip(primary_plot, |frame| {
            for line in lines {
                let start_x = match scene.x.axis {
                    XAxis::Time { .. } => x_for_time(line.start),
                    XAxis::Tick { .. } => x_for_tick_start(line.start),
                };
                let Some(start_x) = start_x else {
                    continue;
                };
                let (end_x, color) = match line.poc.status {
                    NPoc::Naked if config.show_poc || config.show_npoc => {
                        (naked_line_end, npoc_color)
                    }
                    NPoc::Filled { at } if config.show_poc => {
                        let x = match at {
                            PocFillAt::Time(time) => x_for_time(time),
                            PocFillAt::TickBar(index) => {
                                x_for_tick_start(UnixMs::new(index as u64))
                            }
                        };
                        (x.unwrap_or(naked_line_end), poc_color)
                    }
                    NPoc::Filled { .. } => continue,
                    NPoc::None => continue,
                    _ => continue,
                };
                if !start_x.is_finite() || !end_x.is_finite() {
                    continue;
                }

                let poc_y =
                    scene.map_primary_plot_with_anchor_f32(line.poc.price.to_f32_lossy(), anchor);
                if !poc_y.is_finite() {
                    continue;
                }
                let poc_price = line.poc.price;
                let Some(line) = pixels.positive_x_span(start_x, end_x) else {
                    continue;
                };
                let raw_line_height = row_height(scene, poc_price, tick_size, anchor)
                    .abs()
                    .max(min_row_height)
                    .min(1.0_f32.max(min_row_height));
                let line_span = pixels
                    .snapped_y_span(poc_y - raw_line_height * 0.5, poc_y + raw_line_height * 0.5);
                frame.fill_rectangle(
                    Point::new(line.start, line_span.start),
                    Size::new(line.size, line_span.size),
                    color,
                );
            }
        });
    }
}

const FOOTPRINT_CELL_INSET_PX: f32 = 2.0;
const STATS_ROW_PX: f32 = 13.0;
const STATS_MIN_WIDTH_PX: f32 = 30.0;

/// Height of the statistics table under the footprint (0 with every row off).
pub(super) fn stats_band_px(footprint: &FootprintConfig) -> f32 {
    let rows = footprint.stats.rows().len();
    if rows == 0 {
        0.0
    } else {
        STATS_ROW_PX * rows as f32 + 4.0
    }
}

impl FootprintRenderer<'_> {
    /// The footprint cell under the mouse: its price, the buying and selling at it, the delta,
    /// its volume and its share of the candle, next to the cursor.
    fn inspect_footprint(
        &self,
        scene: &Scene,
        mut inspect: impl FnMut(
            &KlineSeries,
            data::chart::kline::series::KlineSeriesPoint<'_>,
            Option<FootprintInspectRow>,
            f64,
            Point,
        ),
    ) {
        if !self.footprint.visible
            || !matches!(
                scene.interaction.target,
                super::scene::CursorTarget::Plot(_)
            )
        {
            return;
        }
        let (Some(cursor), Some(series)) = (scene.interaction.cursor, self.series.first()) else {
            return;
        };
        self.begin_size_text();
        let at = Point::new(cursor.x_plot, cursor.y_plot);
        if !scene.primary_plot().contains(at) {
            return;
        }
        let tick = series.tick_size();
        let anchor = scene
            .primary
            .series_percent_anchors
            .first()
            .copied()
            .flatten();
        let group = footprint_row_group(scene, tick, anchor);
        let spacing = scene.logical_bar_spacing().max(1.0);
        let map_y =
            |price: Price| scene.map_primary_plot_with_anchor_f32(price.to_f32_lossy(), anchor);
        let mut found = false;
        scene.for_each_bar(self.series, |series_index, _, _, x_unit, point| {
            if found
                || series_index != 0
                || point.footprint.rows().is_empty()
                || (scene.map_x_plot(x_unit) - at.x).abs() >= spacing * 0.5
            {
                return;
            }
            let rows = grouped_footprint_rows(point.footprint, tick, group);
            // neighbours by price (a row with no trades counts as 0 inside the bar)
            let by_low: std::collections::BTreeMap<Price, (f64, f64)> = rows
                .iter()
                .map(|(low, buy, sell)| (*low, (buy.to_f64(), sell.to_f64())))
                .collect();
            let (first, last) = (
                by_low.keys().next().copied(),
                by_low.keys().next_back().copied(),
            );
            let poc_low = by_low
                .iter()
                .max_by(|a, b| (a.1.0 + a.1.1).total_cmp(&(b.1.0 + b.1.1)))
                .map(|(low, _)| *low);
            let neighbour = |low: Price, steps: i64| -> Option<(f64, f64)> {
                let price = low.checked_add_steps(steps * group, tick)?;
                if first.is_none_or(|f| price < f) || last.is_none_or(|l| price > l) {
                    return None;
                }
                Some(by_low.get(&price).copied().unwrap_or((0.0, 0.0)))
            };
            let rows_len = rows.len();
            let poc_price = point.footprint.poc_price();
            let mut hit = None::<FootprintInspectRow>;
            let mut total = 0.0;
            for (low, buy, sell) in rows {
                let buy = buy.to_f64();
                let sell = sell.to_f64();
                total += buy + sell;
                let high = low.checked_add_steps(group - 1, tick).unwrap_or(low);
                let y = (map_y(low) + map_y(high)) * 0.5;
                let height = (row_height(scene, low, tick, anchor) * group as f32).max(4.0);
                if (y - at.y).abs() <= height * 0.5
                    && hit
                        .as_ref()
                        .is_none_or(|other| (y - at.y).abs() < (other.y - at.y).abs())
                {
                    let own: f64 = point
                        .footprint
                        .trades
                        .iter()
                        .filter(|(price, _)| **price >= low && **price <= high)
                        .map(|(_, group)| group.total_qty().to_f64())
                        .sum();
                    hit = Some(FootprintInspectRow {
                        others: (buy + sell - own).max(0.0),
                        low,
                        high,
                        buy,
                        sell,
                        y,
                        height,
                        x: scene.map_x_plot(x_unit),
                        above_buy: neighbour(low, 1).map(|n| n.0),
                        below_sell: neighbour(low, -1).map(|n| n.1),
                        poc: poc_price.is_some_and(|p| p >= low && p <= high) && rows_len > 1,
                        busiest: poc_low == Some(low)
                            && rows_len > 1
                            && !poc_price.is_some_and(|p| p >= low && p <= high),
                    });
                }
            }
            let a = map_y(point.kline.low);
            let b = map_y(point.kline.high);
            if hit.is_some() || (a.min(b) - 8.0..=a.max(b) + 8.0).contains(&at.y) {
                found = true;
                set_size_price(point.kline.close.to_f64());
                inspect(series, point, hit, total, at);
            }
        });
    }

    pub(super) fn pin_footprint(&self, scene: &Scene) -> Option<FootprintPin> {
        let mut pin = None;
        self.inspect_footprint(scene, |series, point, row, total, at| {
            let tick = series.ticker_info.min_ticksize;
            let price = |p: Price| p.to_string(tick);
            let mut lines = vec![
                (
                    "Footprint snapshot  ·  Esc to close".to_owned(),
                    FP_INSPECT_TEXT,
                ),
                (
                    format!(
                        "Bar {} UTC",
                        inspect_time(point.kline.time, "%m-%d %H:%M:%S")
                    ),
                    FP_INSPECT_MUTED,
                ),
            ];
            if let Some(row) = &row {
                lines.push(("PRICE LEVEL".to_owned(), FP_INSPECT_MUTED));
                lines.extend(inspect_row_lines(
                    row,
                    tick,
                    total,
                    self.footprint.imbalance.threshold_percent,
                    self.footprint.imbalance.ignore_zeros,
                ));
            }
            lines.push(("CANDLE".to_owned(), FP_INSPECT_MUTED));
            let mut rows: Vec<_> = point
                .footprint
                .rows()
                .iter()
                .map(|(&p, g)| (p, g.buy_qty.to_f64(), g.sell_qty.to_f64()))
                .collect();
            rows.sort_unstable_by_key(|row| row.0);
            let buy = rows.iter().map(|r| r.1).sum::<f64>();
            let sell = rows.iter().map(|r| r.2).sum::<f64>();
            let delta = buy - sell;
            lines.push((
                format!("Bid {}   Ask {}", short_qty(sell), short_qty(buy)),
                FP_INSPECT_TEXT,
            ));
            lines.push((
                format!(
                    "Vol {}   Δ {:+.1}% ({})",
                    short_qty(buy + sell),
                    100.0 * delta / (buy + sell).max(f64::MIN_POSITIVE),
                    signed_qty(delta)
                ),
                delta_color(delta),
            ));
            if let Some(poc) = point.footprint.poc_price() {
                lines.push((format!("POC {}", price(poc)), FP_INSPECT_TEXT));
            }
            let share = f64::from(self.footprint.display.value_area_pct.clamp(10, 100)) / 100.0;
            if let Some((low, high)) = footprint_reads::value_area(&rows, share) {
                lines.push((
                    format!(
                        "VA {:.0}%  {} to {}",
                        share * 100.0,
                        price(rows[low].0),
                        price(rows[high].0)
                    ),
                    FP_INSPECT_TEXT,
                ));
            }
            lines.push((
                "LATEST RECORDED TRADES  ·  UTC".to_owned(),
                FP_INSPECT_MUTED,
            ));
            let tape = series.recent_trades_for_bar(point.kline.time, 5);
            if tape.is_empty() {
                lines.push((
                    "No individual trades available".to_owned(),
                    FP_INSPECT_MUTED,
                ));
            }
            for trade in tape.into_iter().rev() {
                let side = if trade.is_sell { "Sell" } else { "Buy " };
                lines.push((
                    format!(
                        "{}  {}  {}  {}",
                        inspect_time(trade.time, "%H:%M:%S%.3f"),
                        side,
                        price(trade.price),
                        short_qty(trade.qty.to_f64())
                    ),
                    if trade.is_sell {
                        FP_INSPECT_SELL
                    } else {
                        FP_INSPECT_BUY
                    },
                ));
            }
            let plot = scene.primary_plot();
            pin = Some(FootprintPin {
                selection: FootprintSelection {
                    ticker: series.ticker_info,
                    basis: series.basis(),
                    bar: point.kline.time,
                    row: row.map(|row| (row.low, row.high)),
                },
                open_left: at.x > plot.x + plot.width * 0.5,
                lines,
            });
        });
        pin
    }

    pub(super) fn fill_footprint_hover(
        &self,
        frame: &mut PaintInputs,
        scene: &Scene,
        pin: Option<&FootprintPin>,
    ) {
        if !self.footprint.visible {
            return;
        }
        let plot = *scene.primary_plot();
        if let Some(pin) = pin.filter(|pin| {
            self.series.first().is_some_and(|series| {
                series.ticker_info == pin.selection.ticker && series.basis() == pin.selection.basis
            })
        }) {
            paint_inspect_box(frame, plot, &pin.lines, |width, _| {
                Point::new(
                    if pin.open_left {
                        plot.x + 8.0
                    } else {
                        plot.x + plot.width - width - 8.0
                    },
                    plot.y + 50.0,
                )
            });
            return;
        }
        self.inspect_footprint(scene, |series, _, row, total, at| {
            let Some(row) = row else { return };
            let spacing = scene.logical_bar_spacing().max(1.0);
            frame.with_clip(plot, |frame| {
                frame.fill_rectangle(
                    Point::new(row.x - spacing * 0.46, row.y - row.height * 0.5),
                    Size::new(spacing * 0.92, row.height),
                    FP_INSPECT_TEXT.scale_alpha(0.12),
                )
            });
            let lines = inspect_row_lines(
                &row,
                series.ticker_info.min_ticksize,
                total,
                self.footprint.imbalance.threshold_percent,
                self.footprint.imbalance.ignore_zeros,
            );
            paint_inspect_box(frame, plot, &lines, |width, height| {
                let x = if at.x + 18.0 + width < plot.x + plot.width {
                    at.x + 18.0
                } else {
                    at.x - width - 18.0
                };
                let y = if row.y - height - 12.0 > plot.y {
                    row.y - height - 12.0
                } else {
                    row.y + row.height * 0.5 + 8.0
                };
                Point::new(x, y)
            });
        });
    }
}

pub(super) type BehaviorHint = (Rectangle, &'static str);

thread_local! {
    /// The volume / delta boxes and tags of the bars painted last: no indicator name goes there.
    pub(super) static BAR_BOXES: std::cell::RefCell<Vec<Rectangle>> =
        const { std::cell::RefCell::new(Vec::new()) };
    pub(super) static BEHAVIOR_HINTS: std::cell::RefCell<Vec<BehaviorHint>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

pub(super) fn paint_behavior_hint(
    frame: &mut PaintInputs,
    scene: &Scene,
    hints: &[BehaviorHint],
) -> bool {
    let Some(cursor) = scene.interaction.cursor else {
        return false;
    };
    let at = Point::new(cursor.x_plot, cursor.y_plot);
    let Some((bounds, text)) = hints.iter().rev().find(|(bounds, _)| bounds.contains(at)) else {
        return false;
    };
    paint_inspect_box(
        frame,
        *scene.primary_plot(),
        &[(text.to_string(), FP_INSPECT_TEXT)],
        |_, height| Point::new(bounds.x, bounds.y - height - 6.0),
    );
    true
}

const FP_INSPECT_TEXT: iced::Color = iced::Color::from_rgb(0.91, 0.92, 0.95);
const FP_INSPECT_MUTED: iced::Color = iced::Color::from_rgb(0.67, 0.72, 0.82);
const FP_INSPECT_BUY: iced::Color = iced::Color::from_rgb(0.34, 0.88, 0.64);
const FP_INSPECT_SELL: iced::Color = iced::Color::from_rgb(1.0, 0.47, 0.50);

fn signed_qty(value: f64) -> String {
    format!(
        "{}{}",
        if value < 0.0 { "-" } else { "+" },
        short_qty(value.abs())
    )
}

fn delta_color(value: f64) -> iced::Color {
    if value == 0.0 {
        FP_INSPECT_TEXT
    } else if value > 0.0 {
        FP_INSPECT_BUY
    } else {
        FP_INSPECT_SELL
    }
}

fn inspect_time(time: UnixMs, format: &str) -> String {
    chrono::DateTime::from_timestamp_millis(time.as_u64() as i64)
        .map_or_else(|| "—".to_owned(), |time| time.format(format).to_string())
}

fn inspect_row_lines(
    row: &FootprintInspectRow,
    tick: exchange::unit::MinTicksize,
    total: f64,
    threshold_percent: usize,
    ignore_zeros: bool,
) -> Vec<(String, iced::Color)> {
    let price = if row.low == row.high {
        row.low.to_string(tick)
    } else {
        format!("{}–{}", row.low.to_string(tick), row.high.to_string(tick))
    };
    let delta = row.buy - row.sell;
    let volume = row.buy + row.sell;
    let share = if total > 0.0 {
        100.0 * volume / total
    } else {
        0.0
    };
    let mut lines = vec![
        (
            if row.poc {
                format!("{price}   POC: the bar's busiest price")
            } else if row.busiest {
                format!("{price}   busiest row (POC is elsewhere)")
            } else {
                price
            },
            FP_INSPECT_TEXT,
        ),
        (
            format!(
                "Bid {}   Ask {}   Vol {}",
                short_qty(row.sell),
                short_qty(row.buy),
                short_qty(volume)
            ),
            FP_INSPECT_TEXT,
        ),
        (
            format!("Δ {}   {:.1}% of bar volume", signed_qty(delta), share),
            delta_color(delta),
        ),
    ];
    if row.others > volume * 1e-6 {
        lines.push((
            format!(
                "Binance {}   other exchanges {}",
                short_qty(volume - row.others),
                short_qty(row.others)
            ),
            FP_INSPECT_MUTED,
        ));
    }
    // diagonal imbalance, as the footprint marks it: Ask against the Bid one row down,
    // Bid against the Ask one row up, past the footprint's threshold
    let ratio = |qty: f64, diagonal: f64| {
        if diagonal > 0.0 {
            format!("{:.1}x", qty / diagonal)
        } else {
            "vs 0".to_owned()
        }
    };
    if let Some(below) = row.below_sell
        && exceeds_diagonal_threshold(row.buy, below, threshold_percent, ignore_zeros)
        && row.buy > 0.0
    {
        lines.push((
            format!(
                "Buy imbalance: Ask {} the Bid below ({})",
                ratio(row.buy, below),
                short_qty(below)
            ),
            FP_INSPECT_BUY,
        ));
    }
    if let Some(above) = row.above_buy
        && exceeds_diagonal_threshold(row.sell, above, threshold_percent, ignore_zeros)
        && row.sell > 0.0
    {
        lines.push((
            format!(
                "Sell imbalance: Bid {} the Ask above ({})",
                ratio(row.sell, above),
                short_qty(above)
            ),
            FP_INSPECT_SELL,
        ));
    }
    lines
}

fn paint_inspect_box(
    frame: &mut PaintInputs,
    plot: Rectangle,
    lines: &[(String, iced::Color)],
    locate: impl FnOnce(f32, f32) -> Point,
) {
    let width = (lines
        .iter()
        .map(|(line, _)| line.chars().count())
        .max()
        .unwrap_or(0) as f32
        * 6.6
        + 20.0)
        .min(plot.width - 8.0);
    let height = lines.len() as f32 * 15.0 + 12.0;
    if width < 80.0 || height > plot.height - 8.0 {
        return;
    }
    let at = locate(width, height);
    let x = at.x.clamp(plot.x + 4.0, plot.x + plot.width - width - 4.0);
    let y =
        at.y.clamp(plot.y + 4.0, plot.y + plot.height - height - 4.0);
    let bounds = Rectangle::new(Point::new(x, y), Size::new(width, height));
    let rect = canvas::Path::rounded_rectangle(bounds.position(), bounds.size(), 6.0.into());
    frame.fill(&rect, iced::Color::from_rgba8(20, 23, 31, 0.97));
    frame.stroke(
        &rect,
        canvas::Stroke::default()
            .with_color(FP_INSPECT_MUTED.scale_alpha(0.45))
            .with_width(1.0),
    );
    frame.with_clip(bounds, |frame| {
        for (i, (content, color)) in lines.iter().enumerate() {
            frame.fill_text(canvas::Text {
                content: content.clone(),
                position: Point::new(x + 10.0, y + 13.0 + 15.0 * i as f32),
                color: *color,
                size: 10.5.into(),
                align_y: iced::Alignment::Center.into(),
                font: style::MONO,
                ..Default::default()
            });
        }
    });
}

fn behavior_tag_top(
    top: f32,
    bottom: f32,
    below: bool,
    lane: usize,
    limit_top: f32,
    limit_bottom: f32,
) -> Option<f32> {
    let offset = 16.0 * lane as f32;
    let y = if below {
        bottom + 4.0 + offset
    } else {
        top - 44.0 - offset
    };
    (y >= limit_top && y + 14.0 <= limit_bottom).then_some(y)
}

#[cfg(test)]
mod behavior_tag_tests {
    use super::behavior_tag_top;

    #[test]
    fn behavior_tags_stay_outside_cells_and_skip_clipped_space() {
        assert_eq!(
            behavior_tag_top(100.0, 200.0, false, 0, 0.0, 300.0),
            Some(56.0)
        );
        assert_eq!(
            behavior_tag_top(100.0, 200.0, true, 1, 0.0, 300.0),
            Some(220.0)
        );
        assert_eq!(behavior_tag_top(10.0, 200.0, false, 0, 0.0, 300.0), None);
        assert_eq!(behavior_tag_top(100.0, 298.0, true, 0, 0.0, 300.0), None);
    }
}
