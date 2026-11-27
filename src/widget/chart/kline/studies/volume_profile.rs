use super::super::interaction::LayerContext;
use super::super::painting::PaintInputs;
use super::LayerPaintPhase;
use crate::widget::chart::kline::footprint::{self, PixelRows};
use crate::widget::chart::kline::painting::PixelGeometry;
use crate::widget::chart::kline::scene::Scene;
use crate::widget::resolve_theme_color;
use data::chart::Basis;
use data::chart::kline::footprint::ClusterKind;
use data::chart::kline::poc::{NPoc, PocFillAt};
use data::chart::kline::{
    KlineStudy, ProfileDistribution, RecurringKlineProfileIndex, StudyDataSource,
    VolumeProfileColorConfig, VolumeProfileColorSlot, VolumeProfileSchedule,
};
use data::config::theme::ACCENT_COUNT;
use exchange::unit::{PriceStep, Qty};
use exchange::{Kline, TickerInfo, Timeframe, UnixMs};
use iced::theme::palette::Extended;
use iced::widget::canvas;
use iced::{Point, Size};
use std::collections::BTreeMap;
use std::{cell::RefCell, sync::Arc};

pub enum ProfileBarSource<'a> {
    Empty,
    External {
        bars: &'a BTreeMap<UnixMs, Kline>,
        revision: u64,
    },
    Chart {
        retained: (UnixMs, UnixMs),
        revision: u64,
    },
}

impl ProfileBarSource<'_> {
    fn collect_visible(
        &self,
        series: &data::chart::kline::series::KlineSeries,
        earliest: UnixMs,
        latest: UnixMs,
    ) -> Vec<Kline> {
        if earliest >= latest {
            return Vec::new();
        }
        match self {
            Self::Empty => Vec::new(),
            Self::External { bars, .. } => {
                bars.range(earliest..latest).map(|(_, bar)| *bar).collect()
            }
            Self::Chart { retained, .. } => {
                let start = earliest.max(retained.0);
                let end = latest.min(retained.1);
                series.klines_in_range(start, end)
            }
        }
    }

    fn key(&self) -> ProfileSourceKey {
        match self {
            Self::Empty => ProfileSourceKey::Empty,
            Self::External { revision, .. } => ProfileSourceKey::External(*revision),
            Self::Chart { retained, revision } => ProfileSourceKey::Chart {
                retained: *retained,
                revision: *revision,
            },
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ProfileSourceKey {
    Empty,
    External(u64),
    Chart {
        retained: (UnixMs, UnixMs),
        revision: u64,
    },
}

#[derive(PartialEq)]
struct VisibleProfileKey {
    source: ProfileSourceKey,
    ticker: TickerInfo,
    basis: Basis,
    earliest: UnixMs,
    latest: UnixMs,
    tick_size: PriceStep,
}

struct VisibleProfile {
    key: VisibleProfileKey,
    distribution: Option<Arc<ProfileDistribution>>,
}

#[derive(Default)]
pub struct VolumeProfileState {
    visible: RefCell<Option<VisibleProfile>>,
}

impl VolumeProfileState {
    fn resolve(
        &self,
        key: VisibleProfileKey,
        calculate: impl FnOnce() -> Option<ProfileDistribution>,
    ) -> Option<Arc<ProfileDistribution>> {
        let mut cached = self.visible.borrow_mut();
        if cached.as_ref().is_none_or(|profile| profile.key != key) {
            *cached = Some(VisibleProfile {
                key,
                distribution: calculate().map(Arc::new),
            });
        }
        cached.as_ref()?.distribution.clone()
    }
}

pub struct VolumeProfileObject<'a> {
    studies: Vec<KlineStudy>,
    profile_bars: ProfileBarSource<'a>,
    recurring_profiles: &'a BTreeMap<Timeframe, RecurringKlineProfileIndex>,
}

impl<'a> VolumeProfileObject<'a> {
    pub fn new(
        studies: Vec<KlineStudy>,
        profile_bars: ProfileBarSource<'a>,
        recurring_profiles: &'a BTreeMap<Timeframe, RecurringKlineProfileIndex>,
    ) -> Self {
        Self {
            studies,
            profile_bars,
            recurring_profiles,
        }
    }

    pub(super) fn paint(
        &self,
        phase: LayerPaintPhase,
        context: LayerContext<'_>,
        state: &VolumeProfileState,
        frame: &mut PaintInputs,
        palette: &Extended,
        accents: &[iced::Color; ACCENT_COUNT],
        pixels: PixelGeometry,
    ) {
        if phase == LayerPaintPhase::BeforeIndicators {
            self.fill_volume_profile_overlay(frame, context, state, palette, accents, pixels);
        }
    }

    fn draw_profile_distribution(
        &self,
        frame: &mut PaintInputs,
        scene: &Scene,
        palette: &Extended,
        generated_accents: &[iced::Color; ACCENT_COUNT],
        distribution: &ProfileDistribution,
        colors: VolumeProfileColorConfig,
        profile_edge: f32,
        profile_width: f32,
        bar_alpha: f32,
        opacity_scale: f32,
        line_start: f32,
        naked_line_end: f32,
        grow_right: bool,
        pixels: PixelGeometry,
    ) {
        let tick_size = distribution.price_step;
        let max_qty = distribution.max_qty.to_f64();
        if max_qty <= 0.0 {
            return;
        }

        let anchor = scene
            .primary
            .series_percent_anchors
            .first()
            .copied()
            .flatten();
        let min_row_height = pixels.logical_width_from_physical(1);
        let sell_color = resolve_theme_color(
            colors.color_for(VolumeProfileColorSlot::Sell),
            palette,
            generated_accents,
        )
        .scale_alpha(bar_alpha);
        let buy_color = resolve_theme_color(
            colors.color_for(VolumeProfileColorSlot::Buy),
            palette,
            generated_accents,
        )
        .scale_alpha(bar_alpha);

        let plot = *scene.primary_plot();
        let body_left = if grow_right {
            profile_edge
        } else {
            profile_edge - profile_width
        };
        if profile_width > 0.0
            && body_left < plot.x + plot.width
            && body_left + profile_width > plot.x
        {
            let profile_width = profile_width.max(min_row_height);
            let rows =
                footprint::coalesce_price_rows(scene, tick_size, anchor, pixels).then(|| {
                    let mut rows = PixelRows::new(*scene.primary_plot(), pixels);
                    for level in &distribution.levels {
                        rows.add(
                            scene.map_primary_plot_with_anchor_f32(
                                level.price.to_f32_lossy(),
                                anchor,
                            ),
                            level.positive_qty,
                            level.negative_qty,
                        );
                    }
                    rows
                });
            let max_qty = rows.as_ref().map_or(max_qty, |rows| {
                let coalesced_max = rows.max_qty(ClusterKind::VolumeProfile).to_f64();
                if coalesced_max > 0.0 {
                    coalesced_max
                } else {
                    max_qty
                }
            });
            let mut draw_row = |y: f32, row_height: f32, positive: Qty, negative: Qty| {
                let row_height = row_height.max(min_row_height);
                let row_top = y - row_height * 0.5;
                let row_bottom = row_top + row_height;
                if row_bottom < scene.primary_plot().y
                    || row_top > scene.primary_plot().y + scene.primary_plot().height
                {
                    return;
                }
                let total_qty = (positive + negative).to_f64();
                if total_qty <= 0.0 {
                    return;
                }

                let total_width = profile_width * (total_qty / max_qty).clamp(0.0, 1.0) as f32;
                if total_width <= 0.0 {
                    return;
                }

                let row_span = pixels.snapped_y_span(
                    row_top,
                    row_top + (row_height - min_row_height).max(min_row_height),
                );

                let left = if grow_right {
                    profile_edge
                } else {
                    profile_edge - total_width
                };
                let left_span = pixels.snapped_x_span(left, left + total_width);
                let negative_width =
                    left_span.size * (negative.to_f64() / total_qty).clamp(0.0, 1.0) as f32;
                let positive_width = left_span.size - negative_width;

                if negative_width > 0.0 {
                    frame.fill_rectangle(
                        Point::new(left_span.start, row_span.start),
                        Size::new(negative_width, row_span.size),
                        sell_color,
                    );
                }
                if positive_width > 0.0 {
                    frame.fill_rectangle(
                        Point::new(left_span.start + negative_width, row_span.start),
                        Size::new(positive_width, row_span.size),
                        buy_color,
                    );
                }
            };
            if let Some(rows) = rows {
                for (y, positive, negative) in rows.rows() {
                    draw_row(y, rows.bucket_height, positive, negative);
                }
            } else {
                for level in &distribution.levels {
                    let y =
                        scene.map_primary_plot_with_anchor_f32(level.price.to_f32_lossy(), anchor);
                    draw_row(
                        y,
                        footprint::row_height(scene, level.price, tick_size, anchor),
                        level.positive_qty,
                        level.negative_qty,
                    );
                }
            }
        }

        let Some(poc) = distribution.poc else {
            return;
        };
        let (line_end, line_color) = match poc.status {
            NPoc::Naked if colors.show_poc || colors.show_npoc => (
                naked_line_end,
                resolve_theme_color(
                    colors.color_for(VolumeProfileColorSlot::NakedPoc),
                    palette,
                    generated_accents,
                )
                .scale_alpha((0.7 * opacity_scale).min(1.0)),
            ),
            NPoc::Filled {
                at: PocFillAt::Time(at),
            } if colors.show_poc => (
                scene
                    .x
                    .axis
                    .unit_from_time_f32(at)
                    .map(|unit| scene.map_x_plot_f32(unit))
                    .unwrap_or(naked_line_end),
                resolve_theme_color(
                    colors.color_for(VolumeProfileColorSlot::FilledPoc),
                    palette,
                    generated_accents,
                )
                .scale_alpha((0.85 * opacity_scale).min(1.0)),
            ),
            _ => return,
        };
        if !line_start.is_finite() || !line_end.is_finite() {
            return;
        }

        let poc_y = scene.map_primary_plot_with_anchor_f32(poc.price.to_f32_lossy(), anchor);
        if !poc_y.is_finite() {
            return;
        }
        let Some(line) = pixels.positive_x_span(line_start, line_end) else {
            return;
        };
        let raw_line_height = footprint::row_height(scene, poc.price, tick_size, anchor)
            .abs()
            .max(min_row_height)
            .min(1.0_f32.max(min_row_height));
        let line_span =
            pixels.snapped_y_span(poc_y - raw_line_height * 0.5, poc_y + raw_line_height * 0.5);

        frame.fill_rectangle(
            Point::new(line.start, line_span.start),
            Size::new(line.size, line_span.size),
            line_color,
        );
    }

    fn fill_volume_profile_overlay(
        &self,
        frame: &mut PaintInputs,
        context: LayerContext<'_>,
        state: &VolumeProfileState,
        palette: &Extended,
        generated_accents: &[iced::Color; ACCENT_COUNT],
        pixels: PixelGeometry,
    ) {
        let scene = context.scene;
        let Some(base_series) = context.coordinates.series.first() else {
            return;
        };

        let Some(earliest) = scene.x.axis.time_from_unit(scene.x.min_unit) else {
            return;
        };
        let Some(latest) = scene.x.axis.time_from_unit(scene.x.max_unit) else {
            return;
        };

        let tick_size = base_series.tick_size();
        let visible_profile = self.studies.iter().find_map(|study| {
            if !study.visible() {
                return None;
            }

            if study.volume_profile_schedule()? != VolumeProfileSchedule::VisibleRange {
                return None;
            }

            let colors = study.volume_profile_colors()?;
            let width_ratio = study.volume_profile_width_ratio()?;
            let opacity_ratio = study.volume_profile_opacity_ratio()?;
            let opacity_scale = study.volume_profile_opacity_scale()?;
            let profile = match study.source() {
                StudyDataSource::Kline => state.resolve(
                    VisibleProfileKey {
                        source: self.profile_bars.key(),
                        ticker: base_series.ticker_info,
                        basis: context.coordinates.basis,
                        earliest,
                        latest,
                        tick_size,
                    },
                    || {
                        let bars = self
                            .profile_bars
                            .collect_visible(base_series, earliest, latest);
                        data::chart::kline::kline_volume_profile(&bars, earliest, latest, tick_size)
                    },
                ),
                StudyDataSource::Trades => {
                    base_series.trade_price_distribution(earliest, latest, tick_size)
                }
            };
            profile.map(|profile| (profile, colors, width_ratio, opacity_ratio, opacity_scale))
        });
        let recurring_intervals = self
            .studies
            .iter()
            .filter(|study| study.visible())
            .filter_map(|study| {
                let VolumeProfileSchedule::Recurring { interval } =
                    study.volume_profile_schedule()?
                else {
                    return None;
                };
                if !study.is_interval_available(context.coordinates.basis) {
                    return None;
                }
                Some((
                    study.source(),
                    interval,
                    study.volume_profile_colors()?,
                    study.volume_profile_width_ratio()?,
                    study.volume_profile_opacity_ratio()?,
                    study.volume_profile_opacity_scale()?,
                    tick_size,
                ))
            });
        let profiles = recurring_intervals
            .flat_map(
                |(
                    source,
                    interval,
                    colors,
                    width_ratio,
                    opacity_ratio,
                    opacity_scale,
                    tick_size,
                )| {
                    let profiles = match source {
                        StudyDataSource::Kline => self
                            .recurring_profiles
                            .get(&interval)
                            .map(|index| index.visible_profiles(earliest, latest))
                            .unwrap_or_default(),
                        StudyDataSource::Trades => base_series.recurring_trade_price_distributions(
                            interval, tick_size, earliest, latest,
                        ),
                    };
                    profiles.into_iter().map(move |profile| {
                        (profile, colors, width_ratio, opacity_ratio, opacity_scale)
                    })
                },
            )
            .collect::<Vec<_>>();
        // the newest 8 periods, the last one still developing (Pine "VP/MP periods shown")
        let mut profiles = profiles;
        profiles.sort_by_key(|(profile, ..)| profile.start);
        let skip = profiles.len().saturating_sub(8);
        let profiles: Vec<_> = profiles.into_iter().skip(skip).collect();
        if visible_profile.is_none() && profiles.is_empty() {
            return;
        }

        let primary_plot = *scene.primary_plot();
        let min_profile_width = pixels.logical_width_from_physical(1);
        let latest_bar_time = base_series
            .latest_point()
            .map(|point| point.kline.time)
            .unwrap_or(latest);
        frame.with_clip(primary_plot, |frame| {
            if let Some((profile, colors, width_ratio, opacity_ratio, opacity_scale)) =
                visible_profile.as_ref()
            {
                self.draw_profile_distribution(
                    frame,
                    scene,
                    palette,
                    generated_accents,
                    profile,
                    *colors,
                    primary_plot.x + primary_plot.width,
                    primary_plot.width * width_ratio,
                    *opacity_ratio,
                    *opacity_scale,
                    primary_plot.x,
                    primary_plot.x + primary_plot.width,
                    false,
                    pixels,
                );
            }

            for (anchored_profile, colors, width_ratio, opacity_ratio, opacity_scale) in profiles {
                let Some(start_unit) = scene.x.axis.unit_from_time_f32(anchored_profile.start)
                else {
                    continue;
                };
                let Some(end_unit) = scene.x.axis.unit_from_time_f32(anchored_profile.end) else {
                    continue;
                };

                let segment_left = scene.map_x_plot_f32(start_unit);
                let segment_right = scene.map_x_plot_f32(end_unit);
                if !width_ratio.is_finite() || width_ratio <= 0.0 {
                    continue;
                }
                let segment_width = (segment_right - segment_left).abs();
                if !segment_width.is_finite() || segment_width <= 0.0 {
                    continue;
                }
                let _ = (
                    colors,
                    width_ratio,
                    opacity_ratio,
                    opacity_scale,
                    min_profile_width,
                );
                let live = anchored_profile.end > latest_bar_time;
                // a session that began left of the view is drawn from the plot's left edge, so
                // the whole histogram shows (anchored off-screen only its longest rows poked in)
                let plot_left = scene.primary_plot().x;
                let right = segment_left.max(segment_right);
                if right <= plot_left + 4.0 {
                    continue;
                }
                draw_goldflow_profile(
                    frame,
                    scene,
                    &anchored_profile.distribution,
                    segment_left.min(segment_right).max(plot_left),
                    right,
                    0.45,
                    live,
                    GOLDFLOW_VP,
                );
            }
        });
    }
}

/// Colours of one GoldFlow profile kind (Pine drawProfile arguments).
#[derive(Clone, Copy)]
struct ProfileStyle {
    value_area: (u8, u8, u8),
    outside: (u8, u8, u8),
    poc: (u8, u8, u8),
    line: (u8, u8, u8),
    label: &'static str,
}

/// VP: blue histogram, red POC, light-blue VAH / VAL (GoldFlow MT5 / Pine).
const GOLDFLOW_VP: ProfileStyle = ProfileStyle {
    value_area: (38, 98, 150),
    outside: (28, 52, 78),
    poc: (230, 70, 70),
    line: (110, 170, 230),
    label: "VP",
};

const PROFILE_ROWS: usize = 40;
const DENSITY_BANDS: usize = 5;

/// Pine drawProfile: the session's volume in 40 rows, growing right from the session start up
/// to `frac` of its width, shaded in five density bands from the dim colour to a bright version
/// of the value-area colour; POC (3 px) running until price trades back through it ("naked"
/// when it never has), VAH / VAL (2 px) to the session end, or past the live bar when live.
#[allow(clippy::too_many_arguments)]
fn draw_goldflow_profile(
    frame: &mut PaintInputs,
    scene: &Scene,
    distribution: &ProfileDistribution,
    x0: f32,
    x1: f32,
    frac: f32,
    live: bool,
    style: ProfileStyle,
) {
    let levels = &distribution.levels;
    if levels.len() < 2 {
        return;
    }
    let anchor = scene
        .primary
        .series_percent_anchors
        .first()
        .copied()
        .flatten();
    let y_of = |price: f64| scene.map_primary_plot_with_anchor_f32(price as f32, anchor);
    let step = distribution.price_step.to_f64_lossy().max(f64::EPSILON);
    let lo = levels
        .iter()
        .map(|l| l.price.to_f64())
        .fold(f64::INFINITY, f64::min)
        - step * 0.5;
    let hi = levels
        .iter()
        .map(|l| l.price.to_f64())
        .fold(f64::NEG_INFINITY, f64::max)
        + step * 0.5;
    if !(hi > lo) {
        return;
    }
    let row_h = (hi - lo) / PROFILE_ROWS as f64;
    let mut rows = [0.0f64; PROFILE_ROWS];
    for level in levels {
        let k = (((level.price.to_f64() - lo) / row_h) as usize).min(PROFILE_ROWS - 1);
        rows[k] += level.total_qty().to_f64();
    }
    let max_row = rows.iter().copied().fold(0.0, f64::max);
    if max_row <= 0.0 {
        return;
    }

    // POC = fullest price level; value area = densest levels first until 70% (Pine profileOf)
    let mut order: Vec<(f64, f64)> = levels
        .iter()
        .map(|l| (l.price.to_f64(), l.total_qty().to_f64()))
        .collect();
    order.sort_by(|a, b| b.1.total_cmp(&a.1));
    let total: f64 = order.iter().map(|(_, q)| q).sum();
    let poc_price = order[0].0;
    let (mut va_hi, mut va_lo, mut cum) = (poc_price, poc_price, 0.0);
    for (price, qty) in &order {
        cum += qty;
        va_hi = va_hi.max(*price);
        va_lo = va_lo.min(*price);
        if cum >= 0.70 * total {
            break;
        }
    }
    let va_hi = va_hi + step * 0.5;
    let va_lo = va_lo - step * 0.5;

    let rgb = |(r, g, b): (u8, u8, u8)| iced::Color::from_rgb8(r, g, b);
    let top = {
        let (r, g, b) = style.value_area;
        let lift = |c: u8| (f32::from(c) * 1.7 + 25.0).min(255.0) / 255.0;
        iced::Color::from_rgb(lift(r), lift(g), lift(b))
    };
    let dim = rgb(style.outside);
    let span = (x1 - x0).max(1.0) * frac;
    let bar_px = scene.logical_bar_spacing().max(1.0);
    let min_w = (bar_px / 3.0).max(1.0);
    for (k, qty) in rows.iter().enumerate() {
        if *qty <= 0.0 {
            continue;
        }
        let density = (*qty / max_row) as f32;
        let band = ((density * DENSITY_BANDS as f32) as usize).min(DENSITY_BANDS - 1);
        let t = (band as f32 + 0.5) / DENSITY_BANDS as f32;
        let color = iced::Color::from_rgb(
            dim.r + (top.r - dim.r) * t,
            dim.g + (top.g - dim.g) * t,
            dim.b + (top.b - dim.b) * t,
        )
        .scale_alpha(if band + 2 >= DENSITY_BANDS { 0.9 } else { 0.75 });
        let y_bottom = y_of(lo + k as f64 * row_h);
        let y_top = y_of(lo + (k + 1) as f64 * row_h);
        let width = (span * density).max(min_w);
        frame.fill_rectangle(
            Point::new(x0, y_top.min(y_bottom)),
            Size::new(width, (y_bottom - y_top).abs().max(1.0)),
            color,
        );
    }

    // lines and labels
    let latest_x = scene.map_x_plot(0);
    let x_now = latest_x + 3.0 * bar_px;
    let (poc_end, naked) = match distribution.poc.map(|poc| poc.status) {
        _ if live => (x_now, false),
        Some(NPoc::Filled {
            at: PocFillAt::Time(at),
        }) => (
            scene
                .x
                .axis
                .unit_from_time_f32(at)
                .map(|unit| scene.map_x_plot_f32(unit))
                .unwrap_or(x1),
            false,
        ),
        Some(NPoc::Naked) => (x_now, true),
        _ => (x1, false),
    };
    let va_end = if live { x_now } else { x1 };
    let line = |frame: &mut PaintInputs, price: f64, to: f32, color: iced::Color, width: f32| {
        let y = y_of(price);
        frame.stroke(
            &canvas::Path::line(Point::new(x0, y), Point::new(to, y)),
            canvas::Stroke::default()
                .with_color(color)
                .with_width(width),
        );
    };
    let label =
        |frame: &mut PaintInputs, x: f32, price: f64, content: String, color: iced::Color| {
            let width = content.chars().count() as f32 * 12.0 * 0.6;
            let center = crate::widget::chart::kline::painting::marks::reserve_label_slot(
                x + 4.0,
                x + 4.0 + width,
                y_of(price),
                14.0,
            );
            frame.fill_text(canvas::Text {
                content,
                position: Point::new(x + 4.0, center),
                color,
                size: 12.0.into(),
                align_x: iced::Alignment::Start.into(),
                align_y: iced::Alignment::Center.into(),
                font: crate::style::MONO,
                ..Default::default()
            });
        };
    let line_color = rgb(style.line);
    let poc_color = rgb(style.poc);
    line(frame, poc_price, poc_end, poc_color, 3.0);
    line(frame, va_hi, va_end, line_color, 2.0);
    line(frame, va_lo, va_end, line_color, 2.0);
    label(frame, va_end, va_hi, format!("VAH {va_hi:.2}"), line_color);
    label(frame, va_end, va_lo, format!("VAL {va_lo:.2}"), line_color);
    label(
        frame,
        poc_end,
        poc_price,
        format!(
            "{} POC {poc_price:.2}{}",
            style.label,
            if naked { " naked" } else { "" }
        ),
        poc_color,
    );
}
