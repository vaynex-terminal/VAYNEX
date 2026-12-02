use super::super::chrome::PreparedChrome;
use super::super::interaction::{LayerContext, LayerEffects, LayerGesture, NavigationFallback};
use super::super::painting::PaintInputs;
use super::super::painting::PixelGeometry;
use super::super::painting::RenderRequest;
use super::super::scene::Scene;
use super::super::{CHAR_W, TEXT_SIZE};
use super::{LayerHit, LayerPaintPhase, LayerPointerInput, StudyObjectKey};
use crate::style;
use data::chart::Basis;
use data::chart::kline::{TpoBoundaryEdits, TpoColorConfig, TpoProfile, TpoProfileStatus};
use data::config::theme::ACCENT_COUNT;
use exchange::UnixMs;
use iced::theme::palette::Extended;
use iced::widget::canvas;
use iced::{Point, Rectangle, Size};

const TPO_BOUNDARY_HIT_PX: f32 = 7.0;
const TPO_ACTION_BUTTON_WIDTH_PX: f32 = 62.0;
const TPO_ACTION_BUTTON_HEIGHT_PX: f32 = 20.0;
const TPO_RESET_BUTTON_WIDTH_PX: f32 = 48.0;
const TPO_ACTION_BUTTON_GAP_PX: f32 = 3.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TpoInteraction {
    SplitAt { boundary: UnixMs },
    MergeLeft { boundary: UnixMs },
    MoveBoundary { from: UnixMs, to: UnixMs },
    Reset { start: UnixMs, end: UnixMs },
}

#[derive(Debug, Clone, Copy)]
struct TpoProfileGeometry {
    index: usize,
    start: UnixMs,
    end: UnixMs,
    overlay_bounds: Rectangle,
    control_row_y: f32,
    button_bounds: Option<Rectangle>,
    reset_button_bounds: Option<Rectangle>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TpoHit {
    Click(TpoClick),
    Boundary {
        boundary: UnixMs,
        minimum: Option<UnixMs>,
        maximum: Option<UnixMs>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TpoClick {
    Reset {
        start: UnixMs,
        end: UnixMs,
    },
    Profile {
        start: UnixMs,
    },
    MergeLeft {
        boundary: UnixMs,
        left_start: UnixMs,
    },
}

pub struct TpoObject<'a> {
    key: StudyObjectKey,
    profiles: &'a [TpoProfile],
    edits: &'a TpoBoundaryEdits,
    colors: Option<TpoColorConfig>,
}

#[derive(Default)]
pub struct TpoState {
    selected_profile: Option<UnixMs>,
    pending_click: Option<TpoClick>,
    drag: Option<TpoDrag>,
}

impl TpoState {
    fn clear_selection(&mut self) -> bool {
        self.selected_profile.take().is_some()
    }
}

impl<'a> TpoObject<'a> {
    pub fn new(
        key: data::chart::kline::KlineStudyId,
        profiles: &'a [TpoProfile],
        edits: &'a TpoBoundaryEdits,
        colors: Option<TpoColorConfig>,
    ) -> Self {
        Self {
            key: StudyObjectKey::Study(key),
            profiles,
            edits,
            colors,
        }
    }

    fn view<'b>(&'b self, context: LayerContext<'b>) -> TpoView<'b> {
        TpoView {
            object: self,
            context,
        }
    }
}

struct TpoView<'a> {
    object: &'a TpoObject<'a>,
    context: LayerContext<'a>,
}

impl TpoView<'_> {
    fn tpo_hit_test(&self, point: Point, selected_profile: Option<UnixMs>) -> Option<TpoHit> {
        let scene = self.context.scene;
        let geometries = self.tpo_profile_geometries(selected_profile);

        for geometry in &geometries {
            if geometry
                .reset_button_bounds
                .is_some_and(|bounds| super::super::layout::contains_inclusive(bounds, point))
            {
                return Some(TpoHit::Click(TpoClick::Reset {
                    start: geometry.start,
                    end: geometry.end,
                }));
            }
            if geometry
                .button_bounds
                .is_some_and(|bounds| super::super::layout::contains_inclusive(bounds, point))
            {
                let left_start = self
                    .object
                    .profiles
                    .get(geometry.index.saturating_sub(1))?
                    .start;
                return Some(TpoHit::Click(TpoClick::MergeLeft {
                    boundary: geometry.start,
                    left_start,
                }));
            }
        }

        if selected_profile.is_some() {
            let snap_timeframe = match self.context.coordinates.basis {
                Basis::Time(timeframe) => timeframe,
                Basis::Tick(_) | Basis::Event(_) => return None,
            };
            let selected_index = selected_profile.and_then(|start| {
                self.object
                    .profiles
                    .iter()
                    .position(|profile| profile.start == start)
            });
            let plot = scene.primary_plot();
            let plot_top = scene.layout.regions.plot.y + plot.y;
            let plot_bottom = plot_top + plot.height;
            for (index, profile) in self.object.profiles.iter().enumerate().skip(1) {
                let Some(boundary_unit) = scene.x.axis.unit_from_time_f32(profile.start) else {
                    continue;
                };
                let boundary_x = scene.layout.regions.plot.x + scene.map_x_plot_f32(boundary_unit);
                if (point.x - boundary_x).abs() <= TPO_BOUNDARY_HIT_PX
                    && point.y >= plot_top
                    && point.y <= plot_bottom
                {
                    let Some((minimum, maximum)) = selected_index.and_then(|selected_index| {
                        let selected = self.object.profiles.get(selected_index)?;
                        if index == selected_index {
                            Some((
                                None,
                                Some(selected.end.offset_by_timeframe(snap_timeframe, -1)),
                            ))
                        } else if index == selected_index + 1 {
                            Some((
                                Some(selected.start.offset_by_timeframe(snap_timeframe, 1)),
                                None,
                            ))
                        } else {
                            None
                        }
                    }) else {
                        continue;
                    };
                    return Some(TpoHit::Boundary {
                        boundary: profile.start,
                        minimum,
                        maximum,
                    });
                }
            }
        }

        geometries
            .iter()
            .rev()
            .find(|geometry| {
                super::super::layout::contains_inclusive(geometry.overlay_bounds, point)
            })
            .map(|geometry| {
                TpoHit::Click(TpoClick::Profile {
                    start: geometry.start,
                })
            })
    }

    fn tpo_boundary_from_cursor(
        &self,
        cursor: Point,
        boundary: UnixMs,
        minimum: Option<UnixMs>,
        maximum: Option<UnixMs>,
    ) -> Option<UnixMs> {
        let scene = self.context.scene;
        let pair_index = self
            .object
            .profiles
            .windows(2)
            .position(|profiles| profiles[1].start == boundary)?;
        let left_profile = self.object.profiles.get(pair_index)?;
        let snap_timeframe = match self.context.coordinates.basis {
            Basis::Time(timeframe) => timeframe,
            Basis::Tick(_) | Basis::Event(_) => return None,
        };
        let period_ms = snap_timeframe.to_milliseconds().max(1);
        let raw_time = scene.time_from_plot_x_f32(cursor.x - scene.layout.regions.plot.x)?;
        let (before_anchor, elapsed) = if raw_time >= left_profile.start {
            (false, raw_time.as_u64() - left_profile.start.as_u64())
        } else {
            (true, left_profile.start.as_u64() - raw_time.as_u64())
        };
        let whole_periods = elapsed / period_ms;
        let rounded_periods =
            whole_periods.saturating_add(u64::from(elapsed % period_ms >= period_ms / 2));
        let intervals = i64::try_from(rounded_periods).unwrap_or(i64::MAX);
        let candidate = left_profile.start.offset_by_timeframe(
            snap_timeframe,
            if before_anchor { -intervals } else { intervals },
        );
        let minimum = minimum.unwrap_or(self.object.profiles.first()?.start);
        let maximum = maximum.unwrap_or(self.object.profiles.last()?.end);
        (minimum <= maximum).then(|| candidate.clamp(minimum, maximum))
    }

    fn tpo_profile_geometries(&self, selected_profile: Option<UnixMs>) -> Vec<TpoProfileGeometry> {
        let scene = self.context.scene;
        if self.object.profiles.is_empty() || !self.context.coordinates.basis.is_time() {
            return Vec::new();
        }
        if self.object.colors.is_none() {
            return Vec::new();
        }

        let plot = *scene.primary_plot();
        let anchor = scene
            .primary
            .series_percent_anchors
            .first()
            .copied()
            .flatten();
        let plot_right = plot.x + plot.width;
        let plot_bottom = plot.y + plot.height;

        self.object
            .profiles
            .iter()
            .enumerate()
            .filter_map(|(index, profile)| {
                let start_unit = scene.x.axis.unit_from_time_f32(profile.start)?;
                let end_unit = scene.x.axis.unit_from_time_f32(profile.end)?;
                let left = scene.map_x_plot_f32(start_unit);
                let right = scene.map_x_plot_f32(end_unit);
                let (line_start, line_end) = (left.min(right), left.max(right));
                if line_end < plot.x || line_start > plot_right {
                    return None;
                }

                let row_height = tpo_row_height(scene, profile, anchor);
                if row_height <= 0.0 || profile.rows.is_empty() {
                    return None;
                }

                let mut top = f32::INFINITY;
                let mut bottom = f32::NEG_INFINITY;
                for row in &profile.rows {
                    let y =
                        scene.map_primary_plot_with_anchor_f32(row.price.to_f32_lossy(), anchor);
                    if y.is_finite() {
                        top = top.min(y - row_height * 0.5);
                        bottom = bottom.max(y + row_height * 0.5);
                    }
                }
                if !top.is_finite() || !bottom.is_finite() {
                    return None;
                }

                let visible_left = line_start.max(plot.x);
                let visible_right = line_end.min(plot_right);
                let visible_top = top.max(plot.y);
                let visible_bottom = bottom.min(plot_bottom);
                if visible_right <= visible_left || visible_bottom <= visible_top {
                    return None;
                }

                let overlay_bounds = Rectangle {
                    x: scene.layout.regions.plot.x + visible_left,
                    y: scene.layout.regions.plot.y + visible_top,
                    width: visible_right - visible_left,
                    height: visible_bottom - visible_top,
                };
                let button_y =
                    (overlay_bounds.y - TPO_ACTION_BUTTON_GAP_PX - TPO_ACTION_BUTTON_HEIGHT_PX)
                        .max(scene.layout.regions.plot.y + plot.y);
                let selected = selected_profile == Some(profile.start);
                let reset_visible = selected
                    && self
                        .object
                        .edits
                        .has_boundary_in_range(profile.start, profile.end);
                let merge_with_reset_width = TPO_RESET_BUTTON_WIDTH_PX
                    + TPO_ACTION_BUTTON_WIDTH_PX
                    + TPO_ACTION_BUTTON_GAP_PX * 3.0;
                let button_bounds = (selected
                    && index > 0
                    && overlay_bounds.width
                        >= if reset_visible {
                            merge_with_reset_width
                        } else {
                            TPO_ACTION_BUTTON_WIDTH_PX + TPO_ACTION_BUTTON_GAP_PX * 2.0
                        })
                .then_some(Rectangle {
                    x: overlay_bounds.x + overlay_bounds.width
                        - TPO_ACTION_BUTTON_WIDTH_PX
                        - TPO_ACTION_BUTTON_GAP_PX,
                    y: button_y,
                    width: TPO_ACTION_BUTTON_WIDTH_PX,
                    height: TPO_ACTION_BUTTON_HEIGHT_PX,
                });
                let reset_button_bounds = (selected
                    && reset_visible
                    && overlay_bounds.width
                        >= TPO_RESET_BUTTON_WIDTH_PX + TPO_ACTION_BUTTON_GAP_PX * 2.0)
                    .then(|| {
                        let x = button_bounds.map_or(
                            overlay_bounds.x + overlay_bounds.width
                                - TPO_RESET_BUTTON_WIDTH_PX
                                - TPO_ACTION_BUTTON_GAP_PX,
                            |button| {
                                button.x - TPO_ACTION_BUTTON_GAP_PX - TPO_RESET_BUTTON_WIDTH_PX
                            },
                        );
                        Rectangle {
                            x,
                            y: button_y,
                            width: TPO_RESET_BUTTON_WIDTH_PX,
                            height: TPO_ACTION_BUTTON_HEIGHT_PX,
                        }
                    });

                Some(TpoProfileGeometry {
                    index,
                    start: profile.start,
                    end: profile.end,
                    overlay_bounds,
                    control_row_y: button_y,
                    button_bounds,
                    reset_button_bounds,
                })
            })
            .collect()
    }

    /// MT5 DrawTPO / GoldFlow Pine look: square cells, one per letter, coloured by WHEN price
    /// first reached the row (early teal -> late red), the POC row white, single prints purple;
    /// POC / VAH / VAL / IB lines with "TPO POC 3889.45" labels and an "HL= IB= TPOs= row="
    /// footer. Rows are merged at draw time so a row is ~14 px tall, as the Pine follows the zoom.
    fn fill_tpo_profile_overlay(
        &self,
        frame: &mut PaintInputs,
        _palette: &Extended,
        _generated_accents: &[iced::Color; ACCENT_COUNT],
        _pixels: PixelGeometry,
    ) {
        let scene = self.context.scene;
        if self.object.profiles.is_empty() || !self.context.coordinates.basis.is_time() {
            return;
        }
        if self.object.colors.is_none() {
            return;
        }
        let plot = *scene.primary_plot();
        let anchor = scene
            .primary
            .series_percent_anchors
            .first()
            .copied()
            .flatten();
        let y_of = |price: f64| scene.map_primary_plot_with_anchor_f32(price as f32, anchor);
        let bar_px = scene.logical_bar_spacing().max(1.0);
        let rgb = iced::Color::from_rgb8;
        let grid = iced::Color::from_rgba8(10, 12, 16, 0.8);
        let poc_color = rgb(235, 235, 235);
        let va_color = rgb(200, 170, 80);
        let ib_color = rgb(230, 160, 40);
        let footer_color = rgb(150, 156, 168);

        frame.with_clip(plot, |frame| {
            for profile in self.object.profiles {
                let Some(start_unit) = scene.x.axis.unit_from_time_f32(profile.start) else {
                    continue;
                };
                let Some(end_unit) = scene.x.axis.unit_from_time_f32(profile.end) else {
                    continue;
                };
                let left = scene.map_x_plot_f32(start_unit);
                let right = scene.map_x_plot_f32(end_unit);
                let (x0, x_end) = (left.min(right), left.max(right));
                if x_end < plot.x || x0 > plot.x + plot.width || profile.rows.is_empty() {
                    continue;
                }
                let Some(grid_rows) = merged_rows(profile, &y_of) else {
                    continue;
                };
                let TpoGrid { rows, step, row_px } = grid_rows;
                let counts: Vec<usize> = rows.iter().map(|row| row.periods.len()).collect();
                let total: usize = counts.iter().sum();
                let Some(max_count) = counts.iter().copied().max().filter(|max| *max > 0) else {
                    continue;
                };
                // POC: most TPOs, ties -> nearer the middle (MT5 / Pine)
                let middle = rows.len() as f32 / 2.0;
                let mut poc = 0;
                for (q, count) in counts.iter().enumerate() {
                    if *count > counts[poc]
                        || (*count == counts[poc]
                            && (q as f32 - middle).abs() < (poc as f32 - middle).abs())
                    {
                        poc = q;
                    }
                }
                // value area 70%, grown from the POC by pairs of rows (CBOT)
                let (mut vah, mut val, mut va) = (poc, poc, counts[poc]);
                while (va as f32) < 0.70 * total as f32 && (vah + 1 < rows.len() || val > 0) {
                    let up: usize = (1..=2).filter_map(|k| counts.get(vah + k)).sum();
                    let dn: usize = (1..=2)
                        .filter_map(|k| val.checked_sub(k).map(|i| counts[i]))
                        .sum();
                    if up >= dn && vah + 1 < rows.len() {
                        va += up;
                        vah = (vah + 2).min(rows.len() - 1);
                    } else if val > 0 {
                        va += dn;
                        val = val.saturating_sub(2);
                    } else {
                        va += up;
                        vah = (vah + 2).min(rows.len() - 1);
                    }
                }
                let last_period = rows
                    .iter()
                    .flat_map(|row| row.periods.iter().copied())
                    .max()
                    .unwrap_or(0)
                    .max(1) as f32;

                // square cells, but the widest row must fit in the session
                let session_px = (x_end - x0).max(1.0);
                let cell = row_px.min(session_px * 0.95 / max_count as f32).max(1.0);
                let show_letters = cell >= 8.0 && row_px >= 8.0;
                let letter_size = (row_px * 0.72).min(cell * 0.85).min(13.0);

                for (q, row) in rows.iter().enumerate() {
                    if row.periods.is_empty() {
                        continue;
                    }
                    let y_low = y_of(row.low);
                    let y_high = y_of(row.low + step * 0.92);
                    let (top, bottom) = (y_high.min(y_low), y_high.max(y_low));
                    if bottom < plot.y || top > plot.y + plot.height {
                        continue;
                    }
                    let fill = if q == poc {
                        rgb(230, 230, 230)
                    } else if row.periods.len() == 1 {
                        rgb(150, 70, 160)
                    } else {
                        tpo_time_color(f32::from(row.first) / last_period)
                    };
                    let luminance =
                        fill.r * 255.0 * 0.30 + fill.g * 255.0 * 0.59 + fill.b * 255.0 * 0.11;
                    let text_color = if luminance > 120.0 {
                        rgb(12, 14, 20)
                    } else {
                        rgb(230, 233, 238)
                    };
                    for (col, period) in row.periods.iter().enumerate() {
                        let cx = x0 + col as f32 * cell;
                        frame.fill_rectangle(
                            Point::new(cx, top),
                            Size::new(cell, (bottom - top).max(1.0)),
                            fill.scale_alpha(0.85),
                        );
                        if cell >= 4.0 {
                            frame.stroke(
                                &canvas::Path::rectangle(
                                    Point::new(cx, top),
                                    Size::new(cell, (bottom - top).max(1.0)),
                                ),
                                canvas::Stroke::default().with_color(grid).with_width(1.0),
                            );
                        }
                        if show_letters {
                            frame.fill_text(canvas::Text {
                                content: TpoProfile::letter_label(usize::from(*period)),
                                position: Point::new(cx + cell * 0.5, (top + bottom) * 0.5),
                                color: text_color,
                                size: letter_size.into(),
                                align_x: iced::Alignment::Center.into(),
                                align_y: iced::Alignment::Center.into(),
                                font: style::MONO,
                                ..Default::default()
                            });
                        }
                    }
                }

                let lo = rows.first().map_or(0.0, |row| row.low);
                let hi = rows.last().map_or(0.0, |row| row.low + step);
                let poc_price = rows[poc].low + step * 0.45;
                let vah_price = rows[vah].low + step;
                let val_price = rows[val].low;
                let xe = x0 + max_count as f32 * cell + 2.0 * bar_px;
                let hline = |frame: &mut PaintInputs,
                             price: f64,
                             to: f32,
                             color: iced::Color,
                             width: f32,
                             dotted: bool| {
                    let y = y_of(price);
                    let stroke = if dotted {
                        canvas::Stroke {
                            line_dash: canvas::LineDash {
                                segments: &[2.0, 3.0],
                                offset: 0,
                            },
                            ..Default::default()
                        }
                    } else {
                        canvas::Stroke::default()
                    };
                    frame.stroke(
                        &canvas::Path::line(Point::new(x0, y), Point::new(to, y)),
                        stroke.with_color(color).with_width(width),
                    );
                };
                let label =
                    |frame: &mut PaintInputs, price: f64, content: String, color: iced::Color| {
                        let y = y_of(price);
                        let width = content.chars().count() as f32 * 12.0 * 0.6;
                        let center =
                            crate::widget::chart::kline::painting::marks::reserve_label_slot(
                                xe + 4.0,
                                xe + 4.0 + width,
                                y,
                                14.0,
                            );
                        frame.fill_text(canvas::Text {
                            content,
                            position: Point::new(xe + 4.0, center),
                            color,
                            size: 12.0.into(),
                            align_x: iced::Alignment::Start.into(),
                            align_y: iced::Alignment::Center.into(),
                            font: style::MONO,
                            ..Default::default()
                        });
                    };
                hline(frame, poc_price, xe, poc_color, 2.0, false);
                hline(frame, vah_price, xe, va_color, 1.0, true);
                hline(frame, val_price, xe, va_color, 1.0, true);
                label(
                    frame,
                    poc_price,
                    format!("TPO POC {poc_price:.2}"),
                    poc_color,
                );
                label(
                    frame,
                    vah_price,
                    format!("TPO VAH {vah_price:.2}"),
                    va_color,
                );
                label(
                    frame,
                    val_price,
                    format!("TPO VAL {val_price:.2}"),
                    va_color,
                );

                let ib = profile
                    .initial_balance_high
                    .zip(profile.initial_balance_low)
                    .map(|(h, l)| (h.to_f64(), l.to_f64()))
                    .filter(|(h, l)| h > l);
                if let Some((ib_high, ib_low)) = ib {
                    let xi = x0 + (max_count.max(8) as f32) * cell;
                    for (price, name) in [(ib_high, "IBH"), (ib_low, "IBL")] {
                        hline(frame, price, xi, ib_color, 1.0, false);
                        frame.fill_text(canvas::Text {
                            content: name.to_owned(),
                            position: Point::new(x0 - 3.0, y_of(price)),
                            color: ib_color,
                            size: 10.5.into(),
                            align_x: iced::Alignment::End.into(),
                            align_y: iced::Alignment::Center.into(),
                            font: style::MONO,
                            ..Default::default()
                        });
                    }
                }
                let ib_range = ib.map_or(0.0, |(h, l)| h - l);
                let developing = matches!(profile.status, TpoProfileStatus::Developing);
                frame.fill_text(canvas::Text {
                    content: format!(
                        "HL={:.1}  IB={ib_range:.1}  TPOs={total}  row={}{}",
                        hi - lo,
                        trim_number(step),
                        if developing { "  (developing)" } else { "" }
                    ),
                    position: Point::new(x0, y_of(lo).max(y_of(hi)) + 4.0),
                    color: footer_color,
                    size: 10.5.into(),
                    align_x: iced::Alignment::Start.into(),
                    align_y: iced::Alignment::Start.into(),
                    font: style::MONO,
                    ..Default::default()
                });
            }
        });
    }

    fn fill_tpo_profile_interaction(
        &self,
        frame: &mut PaintInputs,
        palette: &Extended,
        pixels: PixelGeometry,
        selected_profile: Option<UnixMs>,
        boundary_preview: Option<UnixMs>,
    ) {
        let scene = self.context.scene;
        let geometries = self.tpo_profile_geometries(selected_profile);
        if geometries.is_empty() {
            return;
        }

        let (border_width, _) = pixels.quantized_stroke_width(1.25);
        let border_color = palette.primary.base.color.scale_alpha(0.95);
        for geometry in geometries
            .iter()
            .filter(|geometry| selected_profile == Some(geometry.start))
        {
            frame.stroke(
                &canvas::Path::rectangle(
                    geometry.overlay_bounds.position(),
                    geometry.overlay_bounds.size(),
                ),
                canvas::Stroke::default()
                    .with_color(border_color)
                    .with_width(border_width),
            );
        }

        let Some(boundary_preview) = boundary_preview else {
            return;
        };
        let Some(unit) = scene.x.axis.unit_from_time_f32(boundary_preview) else {
            return;
        };
        let plot = scene.primary_plot();
        let x = scene.layout.regions.plot.x + scene.map_x_plot_f32(unit);
        let y = scene.layout.regions.plot.y + plot.y;
        frame.stroke(
            &canvas::Path::line(Point::new(x, y), Point::new(x, y + plot.height)),
            style::dashed_line_from_palette(palette)
                .with_color(palette.primary.base.color)
                .with_width(border_width),
        );
    }

    fn prepare_tpo_profile_controls(
        &self,
        frame: &mut PreparedChrome,
        palette: &Extended,
        pixels: PixelGeometry,
        selected_profile: Option<UnixMs>,
    ) {
        let scene = self.context.scene;
        let geometries = self.tpo_profile_geometries(selected_profile);
        let (border_width, _) = pixels.quantized_stroke_width(1.25);
        let border_color = palette.primary.base.color.scale_alpha(0.95);
        for geometry in &geometries {
            let Some(profile) = self.object.profiles.get(geometry.index) else {
                continue;
            };
            if profile.status == TpoProfileStatus::Incomplete {
                self.fill_tpo_incomplete_marker(frame, geometry, palette);
            }
        }

        for geometry in geometries
            .iter()
            .filter(|geometry| selected_profile == Some(geometry.start))
        {
            let plot = scene.primary_plot();
            let plot_left = scene.layout.regions.plot.x + plot.x;
            let plot_top = scene.layout.regions.plot.y + plot.y;
            let handle_y = geometry.overlay_bounds.center().y - 10.0;
            let boundaries = [
                (geometry.index > 0).then_some(geometry.start),
                self.object
                    .profiles
                    .get(geometry.index + 1)
                    .map(|profile| profile.start),
            ];
            for boundary in boundaries.into_iter().flatten() {
                let Some(unit) = scene.x.axis.unit_from_time_f32(boundary) else {
                    continue;
                };
                let x = scene.layout.regions.plot.x + scene.map_x_plot_f32(unit);
                if x - 6.0 < plot_left
                    || x + 6.0 > plot_left + plot.width
                    || handle_y < plot_top
                    || handle_y + 20.0 > plot_top + plot.height
                {
                    continue;
                }
                frame.fill_bordered_rectangle(
                    Rectangle::new(Point::new(x - 6.0, handle_y), Size::new(12.0, 20.0)),
                    palette.background.base.color,
                    border_color,
                    border_width,
                );
                for offset in [-2.0, 2.0] {
                    frame.fill_rectangle(
                        Point::new(x + offset - border_width * 0.5, handle_y + 6.0),
                        Size::new(border_width, 8.0),
                        border_color,
                    );
                }
            }

            for (button, label) in [
                (geometry.reset_button_bounds, "Reset"),
                (geometry.button_bounds, "Merge ←"),
            ] {
                let Some(button) = button else {
                    continue;
                };
                frame.fill_bordered_rectangle(
                    button,
                    palette.primary.base.color.scale_alpha(0.92),
                    palette.primary.strong.text.scale_alpha(0.85),
                    border_width,
                );
                frame.fill_text(canvas::Text {
                    content: label.to_owned(),
                    position: Point::new(
                        button.x + button.width * 0.5,
                        button.y + button.height * 0.5,
                    ),
                    color: palette.primary.base.text,
                    size: 10.0.into(),
                    align_x: iced::Alignment::Center.into(),
                    align_y: iced::Alignment::Center.into(),
                    font: style::MONO,
                    ..Default::default()
                });
            }
        }
    }

    fn fill_tpo_incomplete_marker(
        &self,
        frame: &mut PreparedChrome,
        geometry: &TpoProfileGeometry,
        palette: &Extended,
    ) {
        let marker_width = CHAR_W;
        let marker_height = TEXT_SIZE;
        let marker_right = geometry
            .reset_button_bounds
            .or(geometry.button_bounds)
            .map_or(
                geometry.overlay_bounds.x + geometry.overlay_bounds.width
                    - TPO_ACTION_BUTTON_GAP_PX,
                |button| button.x - TPO_ACTION_BUTTON_GAP_PX,
            );
        if marker_right - marker_width < geometry.overlay_bounds.x + TPO_ACTION_BUTTON_GAP_PX {
            return;
        }
        let marker_x = marker_right - marker_width * 0.5;
        let marker_y = geometry.control_row_y + TPO_ACTION_BUTTON_HEIGHT_PX * 0.5;

        frame.fill_text(canvas::Text {
            content: "!".to_owned(),
            position: Point::new(marker_x, marker_y),
            color: palette.danger.base.color,
            size: marker_height.into(),
            align_x: iced::Alignment::Center.into(),
            align_y: iced::Alignment::Center.into(),
            font: style::MONO,
            ..Default::default()
        });
    }
}

#[derive(Debug, Clone, Copy)]
struct TpoDrag {
    boundary: UnixMs,
    preview: UnixMs,
    minimum: Option<UnixMs>,
    maximum: Option<UnixMs>,
}

impl TpoState {
    fn selected_profile(&self) -> Option<UnixMs> {
        self.selected_profile
    }
}

impl TpoHit {
    fn priority(self) -> i16 {
        match self {
            Self::Click(TpoClick::Profile { .. }) => 0,
            _ => 3,
        }
    }

    fn cursor_appearance(self) -> iced::advanced::mouse::Interaction {
        match self {
            Self::Boundary { .. } => iced::advanced::mouse::Interaction::ResizingHorizontally,
            Self::Click(_) => iced::advanced::mouse::Interaction::Pointer,
        }
    }
}

impl TpoView<'_> {
    fn hit(&self, point: Point, state: &TpoState) -> Option<TpoHit> {
        if self.context.scene.layout.hit_test(point)
            != super::super::layout::LayoutHitZone::PanelPlot(
                self.context.scene.primary.panel_index,
            )
        {
            return None;
        }
        self.tpo_hit_test(point, state.selected_profile)
    }

    fn update_drag(&self, drag: &mut TpoDrag) -> LayerEffects<TpoInteraction> {
        let Some(point) = self.context.position else {
            return LayerEffects::default();
        };
        if let Some(preview) =
            self.tpo_boundary_from_cursor(point, drag.boundary, drag.minimum, drag.maximum)
        {
            drag.preview = preview;
            LayerEffects::captured(RenderRequest::Interaction)
        } else {
            LayerEffects::default()
        }
    }
}

impl TpoState {
    fn begin(&mut self, hit: TpoHit) -> LayerEffects<TpoInteraction> {
        let mut effects = LayerEffects::captured(RenderRequest::Interaction);
        let gesture = match hit {
            TpoHit::Click(click) => {
                self.pending_click = Some(click);
                LayerGesture::ClickOrNavigate {
                    selection: super::super::SelectionDisposition::Clear,
                    captures_outside_release: true,
                    fallback: if matches!(click, TpoClick::Profile { .. }) {
                        NavigationFallback::PanOrMarquee
                    } else {
                        NavigationFallback::Pan
                    },
                }
            }
            TpoHit::Boundary {
                boundary,
                minimum,
                maximum,
            } => {
                self.selected_profile = Some(boundary);
                self.drag = Some(TpoDrag {
                    boundary,
                    preview: boundary,
                    minimum,
                    maximum,
                });
                LayerGesture::Drag {
                    selection: super::super::SelectionDisposition::Clear,
                    active_outside_bounds: true,
                    cursor: iced::advanced::mouse::Interaction::ResizingHorizontally,
                }
            }
        };
        effects.gesture = Some(gesture);
        effects
    }

    fn release_press(&mut self, press: TpoClick, confirmed: bool) -> LayerEffects<TpoInteraction> {
        if !confirmed {
            return LayerEffects::default();
        }
        let mut effects = LayerEffects::captured(RenderRequest::All);
        match press {
            TpoClick::Reset { start, end } => effects.publish(TpoInteraction::Reset { start, end }),
            TpoClick::MergeLeft {
                boundary,
                left_start,
            } => {
                self.selected_profile = Some(left_start);
                effects.publish(TpoInteraction::MergeLeft { boundary });
            }
            TpoClick::Profile { start } => {
                self.selected_profile = (self.selected_profile != Some(start)).then_some(start);
                effects.render_request = RenderRequest::Interaction;
            }
        }
        effects
    }

    fn release_drag(&mut self, drag: TpoDrag) -> LayerEffects<TpoInteraction> {
        self.selected_profile = Some(drag.preview);
        let mut effects = LayerEffects::captured(RenderRequest::All);
        if drag.boundary != drag.preview {
            effects.publish(TpoInteraction::MoveBoundary {
                from: drag.boundary,
                to: drag.preview,
            });
        }
        effects
    }
}

impl TpoState {
    fn plot_clicked(&mut self, target_is_self: bool) -> LayerEffects<TpoInteraction> {
        if !target_is_self && self.clear_selection() {
            LayerEffects::captured(RenderRequest::Interaction)
        } else {
            LayerEffects::default()
        }
    }
}

impl TpoObject<'_> {
    pub(super) fn key(&self) -> StudyObjectKey {
        self.key
    }

    pub(super) fn hit_test(&self, context: LayerContext<'_>, state: &TpoState) -> Option<LayerHit> {
        let point = context.position?;
        let hit = self.view(context).hit(point, state)?;
        Some(LayerHit {
            key: self.key,
            priority: hit.priority(),
            precedes_tools: true,
            readouts_visible: true,
            cursor: hit.cursor_appearance(),
        })
    }

    pub(super) fn pointer(
        &self,
        input: LayerPointerInput,
        context: LayerContext<'_>,
        state: &mut TpoState,
    ) -> LayerEffects<TpoInteraction> {
        match input {
            LayerPointerInput::PlotClicked { target } => {
                state.plot_clicked(target == Some(self.key))
            }
            LayerPointerInput::Pressed => {
                let Some(point) = context.position else {
                    return LayerEffects::default();
                };
                self.view(context)
                    .hit(point, state)
                    .map_or_else(LayerEffects::default, |hit| state.begin(hit))
            }
            LayerPointerInput::Moved => state
                .drag
                .as_mut()
                .map_or_else(LayerEffects::default, |drag| {
                    self.view(context).update_drag(drag)
                }),
            LayerPointerInput::Clicked { confirmed } => state
                .pending_click
                .take()
                .map_or_else(LayerEffects::default, |click| {
                    state.release_press(click, confirmed)
                }),
            LayerPointerInput::DragReleased => state
                .drag
                .take()
                .map_or_else(LayerEffects::default, |drag| state.release_drag(drag)),
            LayerPointerInput::Cancelled => {
                state.pending_click = None;
                state.drag = None;
                LayerEffects::default()
            }
        }
    }

    pub(super) fn prepare_controls(
        &self,
        context: LayerContext<'_>,
        state: &TpoState,
        controls: &mut PreparedChrome,
        palette: &Extended,
        pixels: PixelGeometry,
    ) {
        self.view(context).prepare_tpo_profile_controls(
            controls,
            palette,
            pixels,
            state.selected_profile(),
        );
    }

    pub(super) fn paint(
        &self,
        phase: LayerPaintPhase,
        context: LayerContext<'_>,
        state: &TpoState,
        frame: &mut PaintInputs,
        palette: &Extended,
        accents: &[iced::Color; ACCENT_COUNT],
        pixels: PixelGeometry,
    ) {
        let view = self.view(context);
        match phase {
            LayerPaintPhase::Underlay => {
                view.fill_tpo_profile_overlay(frame, palette, accents, pixels);
            }
            LayerPaintPhase::BeforeIndicators | LayerPaintPhase::AfterIndicators => {}
            LayerPaintPhase::Overlay => {
                view.fill_tpo_profile_interaction(
                    frame,
                    palette,
                    pixels,
                    state.selected_profile(),
                    state.drag.map(|drag| drag.preview),
                );
            }
        }
    }
}

fn tpo_row_height(scene: &Scene, profile: &TpoProfile, anchor: Option<f32>) -> f32 {
    let row_height = if profile.rows.len() < 2 {
        12.0
    } else {
        profile
            .rows
            .windows(2)
            .filter_map(|rows| {
                let y1 =
                    scene.map_primary_plot_with_anchor_f32(rows[0].price.to_f32_lossy(), anchor);
                let y2 =
                    scene.map_primary_plot_with_anchor_f32(rows[1].price.to_f32_lossy(), anchor);
                (y1.is_finite() && y2.is_finite()).then_some((y1 - y2).abs())
            })
            .fold(f32::INFINITY, f32::min)
    };

    if row_height.is_finite() {
        row_height
    } else {
        0.0
    }
}

/// A TPO row after merging: its low price, the letters (period indices) seen in it, and the
/// first period that reached it.
struct GridRow {
    low: f64,
    periods: Vec<u16>,
    first: u16,
}

struct TpoGrid {
    rows: Vec<GridRow>,
    /// Price height of one merged row.
    step: f64,
    /// Pixel height of one merged row.
    row_px: f32,
}

/// Merge the profile's rows so one row is ~14 px tall (MT5 cells; the Pine picks a nice row
/// size from the zoom). Ascending by price.
fn merged_rows(profile: &TpoProfile, y_of: &impl Fn(f64) -> f32) -> Option<TpoGrid> {
    let mut prices: Vec<f64> = profile.rows.iter().map(|row| row.price.to_f64()).collect();
    prices.sort_by(f64::total_cmp);
    prices.dedup();
    let base = prices
        .windows(2)
        .map(|w| w[1] - w[0])
        .filter(|d| *d > 0.0)
        .fold(f64::INFINITY, f64::min);
    let base = if base.is_finite() { base } else { return None };
    let base_px = (y_of(prices[0]) - y_of(prices[0] + base)).abs().max(0.01);
    let k = ((14.0 / base_px).ceil() as usize).max(1);
    let step = base * k as f64;
    let origin = (prices[0] / step).floor() * step;
    let count = (((prices[prices.len() - 1] - origin) / step).floor() as usize) + 1;
    let mut rows: Vec<GridRow> = (0..count)
        .map(|i| GridRow {
            low: origin + i as f64 * step,
            periods: Vec::new(),
            first: u16::MAX,
        })
        .collect();
    for row in &profile.rows {
        let i = (((row.price.to_f64() - origin) / step).floor() as usize).min(count - 1);
        let target = &mut rows[i];
        for period in &row.periods {
            if !target.periods.contains(period) {
                target.periods.push(*period);
            }
            target.first = target.first.min(*period);
        }
    }
    for row in &mut rows {
        row.periods.sort_unstable();
        if row.first == u16::MAX {
            row.first = 0;
        }
    }
    Some(TpoGrid {
        rows,
        step,
        row_px: base_px * k as f32,
    })
}

/// MT5 TPOTime: teal -> green -> yellow -> orange -> red over the session.
fn tpo_time_color(t: f32) -> iced::Color {
    let stops = [
        (30.0, 110.0, 140.0),
        (50.0, 170.0, 100.0),
        (220.0, 205.0, 60.0),
        (235.0, 140.0, 50.0),
        (215.0, 70.0, 60.0),
    ];
    let x = t.clamp(0.0, 0.9999) * 4.0;
    let i = x as usize;
    let f = x - i as f32;
    let (a, b) = (stops[i], stops[i + 1]);
    iced::Color::from_rgb(
        (a.0 + (b.0 - a.0) * f) / 255.0,
        (a.1 + (b.1 - a.1) * f) / 255.0,
        (a.2 + (b.2 - a.2) * f) / 255.0,
    )
}

fn trim_number(value: f64) -> String {
    let text = format!("{value:.4}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}
