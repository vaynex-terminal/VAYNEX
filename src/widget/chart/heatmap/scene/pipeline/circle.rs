use data::chart::heatmap::GroupedTrade;
use exchange::unit::{Price, PriceStep, Qty, qty};

use crate::widget::chart::heatmap::scene::depth_grid::HeatmapPalette;
use crate::widget::chart::heatmap::view::ViewWindow;

pub const CIRCLE_VERTICES: &[[f32; 2]] = &[[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]];
pub const CIRCLE_INDICES: &[u16] = &[0, 1, 2, 2, 3, 0];

#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct CircleInstance {
    pub y_world: f32,
    pub x_bin_rel: i32,
    pub x_frac: f32,
    pub radius_px: f32,
    /// Share of the bubble drawn in `color` (buy); the rest is `sell_color`.
    pub buy_frac: f32,
    pub color: [f32; 4],
    pub sell_color: [f32; 4],
}

impl CircleInstance {
    pub const R_MIN_PX: f32 = 1.5;
    const R_MAX_PX: f32 = 25.0;
    const ALPHA: f32 = 0.8;
    const BUBBLE_R_MIN_PX: f32 = 2.5;
    const BUBBLE_ALPHA: f32 = 0.55;

    /// Bookmap-style bubble for all trades of `cluster` columns starting at `bucket`:
    /// area grows with volume (radius with its square root), buy / sell split as a pie.
    pub fn bubble(
        bucket: i64,
        columns: i64,
        ref_bucket: i64,
        price: Price,
        buy: f64,
        sell: f64,
        base_price: Price,
        step: PriceStep,
        y_anchor: Option<Price>,
        w: &ViewWindow,
        palette: &HeatmapPalette,
        max_qty: f64,
        trade_size_scale: Option<i32>,
    ) -> Self {
        let x_bin_rel = (bucket - ref_bucket).clamp(i32::MIN as i64, i32::MAX as i64) as i32;
        let x_frac = (columns.max(1) - 1) as f32 * 0.5;
        let y_world = w.y_center_for_price_texture_aligned(price, base_price, step, y_anchor);
        let total = buy + sell;
        let t = (total / max_qty.max(f64::MIN_POSITIVE))
            .clamp(0.0, 1.0)
            .sqrt() as f32;
        let scale = trade_size_scale.map_or(1.0, |pct| (pct as f32 / 100.0).max(0.0));
        let radius_px =
            Self::BUBBLE_R_MIN_PX + t * (Self::R_MAX_PX - Self::BUBBLE_R_MIN_PX) * scale;
        let rgba = |rgb: [f32; 3]| [rgb[0], rgb[1], rgb[2], Self::BUBBLE_ALPHA];
        Self {
            y_world,
            x_bin_rel,
            x_frac,
            radius_px,
            buy_frac: if total > 0.0 {
                (buy / total) as f32
            } else {
                1.0
            },
            color: rgba(palette.buy_rgb),
            sell_color: rgba(palette.sell_rgb),
        }
    }

    pub fn from_trade(
        trade: &GroupedTrade,
        bucket: i64,
        ref_bucket: i64,
        base_price: Price,
        step: PriceStep,
        y_anchor: Option<Price>,
        w: &ViewWindow,
        palette: &HeatmapPalette,
        max_trade_qty: Qty,
        trade_size_scale: Option<i32>,
        fallback_radius_px: f32,
    ) -> Self {
        let x_bin_rel = (bucket - ref_bucket).clamp(i32::MIN as i64, i32::MAX as i64) as i32;
        let x_frac = 0.0;

        let y_world = w.y_center_for_price_texture_aligned(trade.price, base_price, step, y_anchor);

        let q = trade.qty.max(qty::Qty::ZERO).to_f64();
        let t = (q / max_trade_qty.to_scale_or_one()).clamp(0.0, 1.0) as f32;
        let radius_px = if let Some(scale_pct) = trade_size_scale {
            let scale_factor = (scale_pct as f32 / 100.0).max(0.0);
            Self::R_MIN_PX + t * (Self::R_MAX_PX - Self::R_MIN_PX) * scale_factor
        } else {
            fallback_radius_px.max(Self::R_MIN_PX)
        };

        let rgba = if trade.is_sell {
            [
                palette.sell_rgb[0],
                palette.sell_rgb[1],
                palette.sell_rgb[2],
                Self::ALPHA,
            ]
        } else {
            [
                palette.buy_rgb[0],
                palette.buy_rgb[1],
                palette.buy_rgb[2],
                Self::ALPHA,
            ]
        };

        Self {
            y_world,
            x_bin_rel,
            x_frac,
            radius_px,
            buy_frac: 1.0,
            color: rgba,
            sell_color: rgba,
        }
    }
}
