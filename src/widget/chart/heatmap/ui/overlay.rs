use crate::screen::dashboard::pane::content::heatmap::iceberg::Mark as IcebergMark;
use crate::screen::dashboard::pane::content::heatmap::venues::VenueBooks;
use crate::style;
use crate::widget::chart::heatmap::Message;
use crate::widget::chart::heatmap::scene::Scene;
use crate::widget::chart::heatmap::scene::depth_grid::GridRing;
use crate::widget::chart::heatmap::ui;
use crate::widget::chart::heatmap::view;

use exchange::UnixMs;
use exchange::unit::Qty;
use exchange::unit::{Price, PriceStep};

use iced::widget::canvas::Path;
use iced::{Alignment, Point, Rectangle, Renderer, Theme, mouse, widget::canvas};

/// The traded price is held as a level this long over quiet seconds; a longer hole stays open.
const TRADE_PRICE_HOLD_MS: u64 = 60_000;

const TOOLTIP_WIDTH: f32 = 64.0;
const TOOLTIP_HEIGHT: f32 = 20.0;
const TOOLTIP_PADDING: f32 = 12.0;
const TOOLTIP_COL_GAP_PX: f32 = 2.0;

const OVERLAY_LABEL_PAD_PX: f32 = 6.0;
const OVERLAY_SCALE_LABEL_TEXT_SIZE: f32 = style::text_size::TINY;

// one value, the cell under the cursor (as Bookmap): a grid of neighbours read as clutter
const TOOLTIP_ROW_OFFSETS: [i64; 1] = [0];
const TOOLTIP_COL_OFFSETS: [i64; 1] = [0];

const HIGHLIGHT_CROSSHAIR_GAP_PX: f32 = 1.0;
const HIGHLIGHT_BORDER_WIDTH_PX: f32 = 1.0;
const HIGHLIGHT_BORDER_ALPHA: f32 = 0.95;

const PAUSED_CTRL_TEXT: &str = "Paused";
const PAUSED_CTRL_ICON_GAP_PX: f32 = 6.0;
const PAUSED_CTRL_LABEL_TEXT_SIZE: f32 = style::text_size::SMALL;
const PAUSED_CTRL_BG_PAD_X: f32 = 6.0;

#[derive(Debug, Default)]
pub enum Interaction {
    #[default]
    Hovering,
    Panning {
        last_position: iced::Point,
    },
}

#[derive(Debug, Clone, Copy)]
struct TooltipLayout {
    rect: Rectangle,
    cell_w: f32,
    cell_h: f32,
    col_gap: f32,
}

impl TooltipLayout {
    fn from_cursor(bounds: Rectangle, local_x: f32, local_y: f32) -> Self {
        let should_draw_below = local_y < TOOLTIP_HEIGHT + TOOLTIP_PADDING;
        let should_draw_left = local_x > bounds.width - (TOOLTIP_WIDTH + TOOLTIP_PADDING);

        let x = if should_draw_left {
            local_x - TOOLTIP_WIDTH - TOOLTIP_PADDING
        } else {
            local_x + TOOLTIP_PADDING
        };

        let y = if should_draw_below {
            local_y + TOOLTIP_PADDING
        } else {
            local_y - TOOLTIP_HEIGHT - TOOLTIP_PADDING
        };

        let rect = Rectangle {
            x: x.max(0.0),
            y: y.max(0.0),
            width: TOOLTIP_WIDTH,
            height: TOOLTIP_HEIGHT,
        };

        let col_count = TOOLTIP_COL_OFFSETS.len() as f32;
        let col_gap = TOOLTIP_COL_GAP_PX;
        let cell_w = (TOOLTIP_WIDTH - ((col_count - 1.0) * col_gap)) / col_count;
        let cell_h = TOOLTIP_HEIGHT / (TOOLTIP_ROW_OFFSETS.len() as f32);

        Self {
            rect,
            cell_w,
            cell_h,
            col_gap,
        }
    }

    fn cell_center(&self, row_idx: usize, col_idx: usize) -> Point {
        let x = self.rect.x + ((col_idx as f32) * (self.cell_w + self.col_gap)) + self.cell_w / 2.0;
        let y = self.rect.y + ((row_idx as f32) * self.cell_h) + self.cell_h / 2.0;
        Point::new(x, y)
    }

    fn avoid_overlap(mut self, bounds: Rectangle, blocked: Rectangle) -> Self {
        if !Self::rects_overlap(self.rect, blocked) {
            return self;
        }

        let max_x = (bounds.width - self.rect.width).max(0.0);
        let max_y = (bounds.height - self.rect.height).max(0.0);

        let move_left_x = (blocked.x - TOOLTIP_PADDING - self.rect.width).clamp(0.0, max_x);
        let left_rect = Rectangle {
            x: move_left_x,
            ..self.rect
        };
        if !Self::rects_overlap(left_rect, blocked) {
            self.rect = left_rect;
            return self;
        }

        let move_down_y = (blocked.y + blocked.height + TOOLTIP_PADDING).clamp(0.0, max_y);
        let down_rect = Rectangle {
            y: move_down_y,
            ..self.rect
        };
        if !Self::rects_overlap(down_rect, blocked) {
            self.rect = down_rect;
            return self;
        }

        let move_up_y = (blocked.y - TOOLTIP_PADDING - self.rect.height).clamp(0.0, max_y);
        self.rect.y = move_up_y;
        self
    }

    fn rects_overlap(a: Rectangle, b: Rectangle) -> bool {
        let a_right = a.x + a.width;
        let a_bottom = a.y + a.height;
        let b_right = b.x + b.width;
        let b_bottom = b.y + b.height;

        a.x < b_right && a_right > b.x && a.y < b_bottom && a_bottom > b.y
    }
}

pub struct OverlayCanvas<'a> {
    pub tooltip_cache: &'a iced::widget::canvas::Cache,
    pub scale_labels_cache: &'a iced::widget::canvas::Cache,

    pub scene: &'a Scene,
    pub depth_grid: &'a GridRing,
    pub base_price: Option<Price>,
    pub step: PriceStep,
    pub scroll_ref_bucket: i64,
    pub qty_scale: f32,

    pub geometry: Option<view::OverlayGeometry>,
    pub quote_history: Option<&'a data::chart::heatmap::HistoricalDepth>,
    pub depth_history: &'a data::chart::heatmap::HistoricalDepth,
    pub uses_cfd_session: bool,
    pub live_quotes: Option<(Price, Price)>,
    /// Size of the last trade, and whether it was a sale.
    pub last_trade: Option<(Qty, bool)>,
    pub venue_books: &'a VenueBooks,
    pub own_exchange: &'static str,
    pub precision: exchange::unit::MinTicksize,
    /// Units the shown prices lie above the rows'.
    pub drift: i64,
    pub book_meters: bool,
    /// Exchanges whose books the map adds up.
    pub books: usize,
    pub icebergs: &'a std::collections::VecDeque<IcebergMark>,
    pub time: view::TimeView<'a>,
    pub viewing_cache: bool,
    pub historical_trades:
        &'a std::collections::BTreeMap<UnixMs, data::chart::heatmap::HeatmapDataPoint>,
    pub trade_history_until: Option<UnixMs>,

    /// Max qty used to scale the volume strip bars (display units).
    pub volume_strip_max_qty: Option<Qty>,
    /// Max qty used to scale the latest profile bars (display units).
    pub depth_profile_max_qty: Option<Qty>,
    /// The order-book column's rows (world y, qty, is bid), numbered like Bookmap's COB.
    pub depth_profile_rows: &'a [(f32, Qty, bool)],
    /// Buy and sell volume of the last minute, for the "Vol" meter under "Book".
    pub volume_balance: Option<(f64, f64)>,
    /// The trade bubbles on screen, labelled with their value.
    pub bubble_marks: &'a [crate::widget::chart::heatmap::instance::BubbleMark],
    /// (smallest radius px labelled, value in quote currency) while the labels are on.
    pub bubble_values: Option<(f32, bool)>,
    /// Max qty used to scale the volume profile bars (display units, total=buy+sell).
    pub volume_profile_max_qty: Option<Qty>,
    pub volume_profile_label: &'static str,
    pub volume_profile_poc_y: Option<f32>,

    pub is_paused: bool,
    /// Units per lot of the market (0: sizes are not converted), see `data::util::size_lot`.
    pub size_lot: f64,
}

impl OverlayCanvas<'_> {
    /// A size in the user's size mode (Settings > Data > Show sizes as), at the current price.
    fn size_text(&self, qty: f64) -> String {
        let price = self.base_price.map_or(f64::NAN, |p| p.to_f64());
        data::util::size_text(qty, price, self.size_lot)
    }

    /// A resting order book size (Settings > Data > Order book and tape sizes), at the current price.
    fn book_size_text(&self, qty: f64) -> String {
        let price = self.base_price.map_or(f64::NAN, |p| p.to_f64());
        data::util::book_size_text(qty, price, self.size_lot)
    }
}

impl<'a> canvas::Program<Message> for OverlayCanvas<'a> {
    type State = Interaction;

    fn update(
        &self,
        interaction: &mut Interaction,
        event: &iced::Event,
        bounds: Rectangle,
        cursor: iced_core::mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        match event {
            iced::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(cursor_in_abs) = cursor.position_over(bounds) {
                    if self.is_paused && self.paused_control_contains(bounds, cursor_in_abs) {
                        return Some(canvas::Action::publish(Message::PauseBtnClicked));
                    }

                    *interaction = Interaction::Panning {
                        last_position: cursor_in_abs,
                    };
                }
                None
            }
            iced::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                *interaction = Interaction::Hovering;
                None
            }
            _ => None,
        }
    }

    fn draw(
        &self,
        interaction: &Interaction,
        renderer: &Renderer,
        theme: &Theme,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        if bounds.width <= 1.0 || bounds.height <= 1.0 {
            return vec![];
        }

        let scale_labels = self
            .scale_labels_cache
            .draw(renderer, bounds.size(), |frame| {
                let palette = theme.extended_palette();

                if self.is_paused {
                    self.draw_paused_control(frame, theme, bounds, cursor);
                }

                let strip_h_px = self
                    .geometry
                    .map(|g| (g.volume_strip_height_world * self.scene.camera.scale()).max(0.0))
                    .unwrap_or(0.0)
                    .clamp(0.0, bounds.height);
                let strip_top_y = (bounds.height - strip_h_px).clamp(0.0, bounds.height);

                // Volume strip denom label:
                // HUD-anchored to the overlay bounds (top-right of the whole overlay).
                if let Some(qty) = self.volume_strip_max_qty
                    && strip_h_px >= 16.0
                {
                    let x_pos = bounds.width - OVERLAY_LABEL_PAD_PX;

                    frame.fill_text(canvas::Text {
                        content: self.size_text(f64::from(qty)),
                        position: Point::new(x_pos, strip_top_y),
                        size: iced::Pixels(OVERLAY_SCALE_LABEL_TEXT_SIZE),
                        color: palette.background.base.text.scale_alpha(0.85),
                        font: style::MONO,
                        align_x: Alignment::End.into(),
                        align_y: Alignment::Center.into(),
                        ..canvas::Text::default()
                    });
                }

                if self.viewing_cache {
                    let text = palette.background.base.text;
                    frame.fill_rectangle(
                        Point::new(7.0, 7.0),
                        iced::Size::new(180.0, 20.0),
                        palette.background.base.color.scale_alpha(0.92),
                    );
                    frame.fill_text(canvas::Text {
                        content: "Cached book · waiting for live".to_owned(),
                        position: Point::new(12.0, 11.0),
                        size: iced::Pixels(OVERLAY_SCALE_LABEL_TEXT_SIZE),
                        font: style::MONO,
                        color: text,
                        ..canvas::Text::default()
                    });
                }

                // Depth profile denom label:
                // anchored to the *world-space end* of the profile scale (x = profile_max_w_world).
                if let Some(qty) = self.depth_profile_max_qty {
                    let vw_px = bounds.width;

                    let profile_max_w_world = self
                        .geometry
                        .map(|g| g.depth_profile_max_width_world)
                        .unwrap_or(0.0);

                    if profile_max_w_world > 0.0 {
                        // Profile ends at world x = profile_max_w_world (since it starts at x=0)
                        let profile_end_px_x = self
                            .scene
                            .camera
                            .world_to_screen_x(profile_max_w_world, vw_px);

                        let title = if self.books > 1 {
                            format!("Depth · {} venues", self.books)
                        } else {
                            "Order depth".to_owned()
                        };
                        // Only draw if visible.
                        let book_x = self.scene.camera.world_to_screen_x(0.0, vw_px);
                        if (0.0..=vw_px).contains(&book_x) && profile_end_px_x > book_x {
                            Self::draw_profile_heading(
                                frame,
                                palette,
                                book_x,
                                profile_end_px_x,
                                strip_top_y,
                                &title,
                                "Depth",
                                self.book_size_text(f64::from(qty)),
                            );
                        }
                    }
                }

                // Trade profile denom label:
                // anchored to the *world-space end* of the volume-profile zone.
                if let Some(qty) = self.volume_profile_max_qty {
                    let vw_px = bounds.width;

                    let left_edge_world = self.geometry.map(|g| g.left_edge_world);
                    let volume_profile_max_w_world =
                        self.geometry.map(|g| g.volume_profile_max_width_world);

                    if let (Some(left_edge_world), Some(volume_profile_max_w_world)) =
                        (left_edge_world, volume_profile_max_w_world)
                        && left_edge_world.is_finite()
                        && volume_profile_max_w_world.is_finite()
                        && volume_profile_max_w_world > 0.0
                    {
                        // the volume column sits right of the order-book column
                        let depth_w = self
                            .geometry
                            .map_or(0.0, |g| g.depth_profile_max_width_world);
                        let start = if depth_w > 0.0 {
                            depth_w * 1.04
                        } else {
                            left_edge_world
                        };
                        let volume_profile_end_world_x = start + volume_profile_max_w_world;

                        let end_px_x = self
                            .scene
                            .camera
                            .world_to_screen_x(volume_profile_end_world_x, vw_px);

                        if end_px_x.is_finite() && (0.0..=vw_px).contains(&end_px_x) {
                            if let Some(y) = self.volume_profile_poc_y {
                                let y =
                                    self.scene.camera.world_to_screen_y(y, vw_px, bounds.height);
                                let left = self.scene.camera.world_to_screen_x(start, vw_px);
                                if (46.0..strip_top_y).contains(&y) {
                                    let ink = palette.background.base.text;
                                    frame.stroke(
                                        &Path::line(Point::new(left, y), Point::new(end_px_x, y)),
                                        canvas::Stroke::default()
                                            .with_width(1.0)
                                            .with_color(ink.scale_alpha(0.85)),
                                    );
                                    frame.fill_rectangle(
                                        Point::new(left + 2.0, y - 14.0),
                                        iced::Size::new(26.0, 13.0),
                                        palette.background.strong.color.scale_alpha(0.93),
                                    );
                                    frame.fill_text(canvas::Text {
                                        content: "POC".to_owned(),
                                        position: Point::new(left + 3.0, y - 2.0),
                                        size: iced::Pixels(OVERLAY_SCALE_LABEL_TEXT_SIZE),
                                        color: ink,
                                        font: style::MONO,
                                        align_y: Alignment::End.into(),
                                        ..canvas::Text::default()
                                    });
                                }
                            }
                            let start_px_x = self.scene.camera.world_to_screen_x(start, vw_px);
                            Self::draw_profile_heading(
                                frame,
                                palette,
                                start_px_x,
                                end_px_x,
                                strip_top_y,
                                self.volume_profile_label,
                                "Volume",
                                self.size_text(f64::from(qty)),
                            );
                        }
                    }
                }
                if self.book_meters {
                    self.draw_book_column(frame, bounds, palette);
                }
            });

        // The quote paths and bubble labels follow the live map each frame.
        let trade_overlay = {
            let mut frame = canvas::Frame::new(renderer, bounds.size());
            self.draw_price_path(&mut frame, bounds);
            self.draw_bubble_values(&mut frame, theme, bounds);
            self.draw_icebergs(&mut frame, theme, bounds);
            self.draw_quote_guides(&mut frame, theme, bounds);
            frame.into_geometry()
        };

        let Some(pos) = cursor.position_over(bounds) else {
            return vec![trade_overlay, scale_labels];
        };

        if self.is_paused && self.paused_control_contains(bounds, pos) {
            return vec![trade_overlay, scale_labels];
        }

        let tooltip = self.tooltip_cache.draw(renderer, bounds.size(), |frame| {
            let cell_width = self.scene.cell.width_world();
            let cell_height = self.scene.cell.height_world();

            let tex_w = self.depth_grid.tex_w() as i64;
            let tex_h = self.depth_grid.tex_h() as i64;

            if tex_w <= 0 || tex_h <= 0 {
                return;
            }

            let origin0 = self.scene.params.origin_x();
            if !origin0.is_finite() || cell_width <= 0.0 || cell_height <= 0.0 {
                return;
            }

            let local_x = pos.x - bounds.x;
            let local_y = pos.y - bounds.y;

            let [world_x, world_y] =
                self.scene
                    .camera
                    .screen_to_world(local_x, local_y, bounds.width, bounds.height);

            let x_bin_rel_f = (world_x / cell_width) + origin0;
            if !x_bin_rel_f.is_finite() {
                return;
            }

            // a column spans its bucket's start to its end
            let x_bin_rel = x_bin_rel_f.floor();
            let snapped_world_x = (x_bin_rel + 0.5 - origin0) * cell_width;

            let steps_per_y_bin = self.scene.params.steps_per_y_bin();
            let base_rel_y_bin = {
                let steps_at_y = super::step_floor_from_world_y(world_y, cell_height);
                steps_at_y.div_euclid(steps_per_y_bin.max(1))
            };

            let snapped_world_y =
                super::world_y_for_y_bin_center(base_rel_y_bin, steps_per_y_bin, cell_height);

            let snap_px_x = self
                .scene
                .camera
                .world_to_screen_x(snapped_world_x, bounds.width);
            let snap_px_y =
                self.scene
                    .camera
                    .world_to_screen_y(snapped_world_y, bounds.width, bounds.height);

            let x = (snap_px_x.round() + 0.5).clamp(0.0, bounds.width);
            let y = (snap_px_y.round() + 0.5).clamp(0.0, bounds.height);

            if let Interaction::Panning { .. } = interaction {
                self.draw_full_crosshair(frame, theme, bounds, x, y);
                return;
            }

            // over the live book's column: what each exchange rests at this price
            if world_x > 0.0
                && let Some(base) = self.base_price
            {
                let rows = steps_per_y_bin.max(1);
                let units = self.step.units.max(1);
                let low = base
                    .units
                    .saturating_add(base_rel_y_bin.saturating_mul(rows).saturating_mul(units));
                let split = self.venue_books.at_row(
                    self.own_exchange,
                    Price::from_units(low),
                    rows,
                    self.step,
                    exchange::clock::now_ms(),
                );
                if split.iter().any(|(_, bid, ask)| bid + ask > 0.0) {
                    self.draw_full_crosshair(frame, theme, bounds, x, y);
                    let price = Price::from_units(low.saturating_add(self.drift));
                    draw_book_split(
                        frame,
                        theme,
                        bounds,
                        Point::new(local_x, y),
                        price.to_string(self.precision),
                        &split,
                        |size| self.book_size_text(size),
                    );
                    return;
                }
            }

            let base_bucket_abs = self.scroll_ref_bucket.saturating_add(x_bin_rel as i64);

            let bucket_time =
                UnixMs::new((base_bucket_abs.max(0) as u64).saturating_mul(self.time.interval_ms));
            if base_bucket_abs >= 0
                && self
                    .depth_history
                    .latest_time()
                    .is_some_and(|latest| bucket_time <= latest)
                && self
                    .depth_history
                    .best_quotes(bucket_time, bucket_time)
                    .next()
                    .is_none()
            {
                let message = if self.uses_cfd_session
                    && exchange::adapter::convert::cfd_closed(bucket_time.as_u64())
                {
                    "CFD session closed · no depth recorded"
                } else {
                    "No depth recorded"
                };
                self.draw_full_crosshair(frame, theme, bounds, x, y);
                self.draw_depth_gap_label(frame, theme, bounds, x, y, message);
                return;
            }

            let y_start_bin = self.scene.params.heatmap_start_bin();

            let any_nonzero = self.tooltip_neighborhood_has_data(
                tex_w,
                tex_h,
                base_rel_y_bin,
                base_bucket_abs,
                y_start_bin,
            );

            if !any_nonzero {
                self.draw_full_crosshair(frame, theme, bounds, x, y);
                return;
            }

            if let Some(neighborhood_rect) = self.tooltip_neighborhood_rect_px(
                bounds,
                origin0,
                cell_width,
                cell_height,
                steps_per_y_bin,
                base_rel_y_bin,
                base_bucket_abs,
            ) {
                self.draw_crosshair_around_rect(frame, theme, bounds, x, y, neighborhood_rect);
                self.draw_neighborhood_outline(frame, theme, neighborhood_rect);
            } else {
                self.draw_full_crosshair(frame, theme, bounds, x, y);
            }

            let palette = theme.extended_palette();
            let bg = palette.background.weakest.color.scale_alpha(0.90);
            let mut layout = TooltipLayout::from_cursor(bounds, local_x, local_y);

            if self.is_paused {
                layout = layout.avoid_overlap(bounds, self.paused_control_local_rect(bounds));
            }

            frame.fill_rectangle(layout.rect.position(), layout.rect.size(), bg);

            for (row_idx, &dy) in TOOLTIP_ROW_OFFSETS.iter().enumerate() {
                let rel_y_bin = base_rel_y_bin.saturating_add(dy);
                let y_tex = rel_y_bin.saturating_sub(y_start_bin);
                if y_tex < 0 || y_tex >= tex_h {
                    continue;
                }

                for (col_idx, &dx) in TOOLTIP_COL_OFFSETS.iter().enumerate() {
                    let bucket = base_bucket_abs.saturating_add(dx);
                    let x_ring = self.depth_grid.ring_x_for_bucket(bucket) as i64;
                    if x_ring < 0 || x_ring >= tex_w {
                        continue;
                    }

                    let idx = (y_tex as usize) * (tex_w as usize) + (x_ring as usize);
                    if idx >= self.depth_grid.bids_len() || idx >= self.depth_grid.asks_len() {
                        continue;
                    }

                    let (bid_u32, ask_u32) =
                        match (self.depth_grid.get_bid(idx), self.depth_grid.get_ask(idx)) {
                            (Some(b), Some(a)) => (b, a),
                            _ => continue,
                        };

                    if bid_u32 == 0 && ask_u32 == 0 {
                        continue;
                    }

                    let (is_bid, qty_u32) = if bid_u32 >= ask_u32 {
                        (true, bid_u32)
                    } else {
                        (false, ask_u32)
                    };

                    let qty: f32 = (qty_u32 as f32) / self.qty_scale;
                    let color = if is_bid {
                        palette.success.strong.color
                    } else {
                        palette.danger.strong.color
                    };

                    frame.fill_text(canvas::Text {
                        content: self.book_size_text(qty as f64),
                        position: layout.cell_center(row_idx, col_idx),
                        size: iced::Pixels(crate::style::text_size::TINY),
                        color: color.scale_alpha(0.95),
                        align_x: Alignment::Center.into(),
                        align_y: Alignment::Center.into(),
                        font: crate::style::MONO,
                        ..canvas::Text::default()
                    });
                }
            }
        });

        // each is its own layer (`HeatmapShaderWidget`): the box under the pointer covers the texts
        vec![trade_overlay, scale_labels, tooltip]
    }

    fn mouse_interaction(
        &self,
        interaction: &Interaction,
        bounds: iced::Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if let Some(pos) = cursor.position_over(bounds) {
            if self.is_paused && self.paused_control_contains(bounds, pos) {
                return mouse::Interaction::Pointer;
            }

            if let Interaction::Panning { .. } = interaction {
                mouse::Interaction::Grabbing
            } else {
                mouse::Interaction::Crosshair
            }
        } else {
            mouse::Interaction::default()
        }
    }
}

impl<'a> OverlayCanvas<'a> {
    fn paused_control_contains(&self, bounds: Rectangle, point_abs: Point) -> bool {
        ui::paused_control_rect(bounds).contains(point_abs)
    }

    fn paused_control_local_rect(&self, bounds: Rectangle) -> Rectangle {
        let control_abs = ui::paused_control_rect(bounds);

        Rectangle {
            x: control_abs.x - bounds.x,
            y: control_abs.y - bounds.y,
            width: control_abs.width,
            height: control_abs.height,
        }
    }

    /// Value labels beside the trade bubbles ("$5.8M"), the biggest first; one that would
    /// overlap a label already placed is skipped.
    fn price_y(&self, base: Price, price: Price, bounds: Rectangle) -> f32 {
        let rows = price.saturating_sub(base).units as f64 / self.step.units.max(1) as f64;
        let world_y = -(rows as f32 + 0.5) * self.scene.cell.height_world();
        self.scene
            .camera
            .world_to_screen_y(world_y, bounds.width, bounds.height)
    }

    fn draw_quote_guides(&self, frame: &mut canvas::Frame, theme: &Theme, bounds: Rectangle) {
        let (Some((bid, ask)), Some(base)) = (self.live_quotes, self.base_price) else {
            return;
        };
        let x = self.scene.camera.world_to_screen_x(0.0, bounds.width);
        if x < 0.0 || x + 28.0 > bounds.width || bounds.height < 45.0 {
            return;
        }
        let palette = theme.extended_palette();
        let bid_color = palette.success.strong.color;
        let ask_color = palette.danger.strong.color;
        let text = palette.background.base.text;
        let bid_y = self.price_y(base, bid, bounds);
        let ask_y = self.price_y(base, ask, bounds);
        let side = self
            .last_trade
            .map_or(text, |(_, sold)| if sold { ask_color } else { bid_color });
        let midpoint = (bid_y + ask_y) * 0.5;
        let guides = if bid_y - ask_y >= 5.0 {
            [Some((bid_y, bid_color)), Some((ask_y, ask_color))]
        } else {
            [Some((midpoint, side)), None]
        };
        // from the live edge to the price axis, as Bookmap draws them
        let line = |frame: &mut canvas::Frame, y: f32, color, width, segments: &'static [f32]| {
            frame.stroke(
                &Path::line(Point::new(x + 2.0, y), Point::new(bounds.width, y)),
                canvas::Stroke {
                    line_dash: canvas::LineDash {
                        segments,
                        offset: 0,
                    },
                    ..canvas::Stroke::default()
                        .with_width(width)
                        .with_color(color)
                },
            );
        };
        for (y, color) in guides.into_iter().flatten() {
            if (18.0..bounds.height).contains(&y) {
                // readable over the book's bars
                line(
                    frame,
                    y,
                    palette.background.base.color.scale_alpha(0.85),
                    3.5,
                    &[],
                );
                line(frame, y, color, 1.5, &[7.0, 4.0]);
            }
        }
        let Some((qty, _)) = self.last_trade else {
            return;
        };
        if !(26.0..bounds.height - 8.0).contains(&midpoint) {
            return;
        }
        let content = self.size_text(qty.to_f64());
        let width = content.chars().count() as f32 * 6.7 + 8.0;
        let left = bounds.width - width - 2.0;
        if left < x + 40.0 {
            return;
        }
        frame.fill_rectangle(
            Point::new(left, midpoint - 8.0),
            iced::Size::new(width, 16.0),
            palette.background.base.color,
        );
        frame.fill_text(canvas::Text {
            content,
            position: Point::new(left + width * 0.5, midpoint),
            size: iced::Pixels(11.0),
            color: side,
            font: style::MONO,
            align_x: Alignment::Center.into(),
            align_y: Alignment::Center.into(),
            ..canvas::Text::default()
        });
    }

    fn draw_price_path(&self, frame: &mut canvas::Frame, bounds: Rectangle) {
        let (Some(history), Some(base)) = (self.quote_history, self.base_price) else {
            return;
        };
        let step = self.time.interval_ms;
        let left = self.time.time_at_x(0.0, bounds.width).as_u64();
        let right = self.time.time_at_x(bounds.width, bounds.width).as_u64();
        let from = UnixMs::new(left.saturating_sub(step));
        let latest = (self.time.latest_bucket.max(0) as u64).saturating_mul(step);
        let to = UnixMs::new(right.saturating_add(step).min(latest));
        if from > to {
            return;
        }

        let to_y = |price| self.price_y(base, price, bounds);
        let mut bid_path = canvas::path::Builder::new();
        let mut ask_path = canvas::path::Builder::new();
        let mut mid_path = canvas::path::Builder::new();
        let mut previous: Option<(UnixMs, f32, f32, f32)> = None;
        for (time, bid, ask) in history.best_quotes(from, to) {
            let x = self.time.screen_x(time, bounds.width);
            let bid = to_y(bid);
            let ask = to_y(ask);
            let quotes = (time, x, bid, ask);
            if let Some((prev_time, prev_x, prev_bid, prev_ask)) = previous
                && time.as_u64().saturating_sub(prev_time.as_u64()) == step
            {
                let stairs = |path: &mut canvas::path::Builder, first, second| {
                    path.move_to(Point::new(prev_x, first));
                    path.line_to(Point::new(x, first));
                    path.line_to(Point::new(x, second));
                };
                if prev_bid - prev_ask >= 3.0 && bid - ask >= 3.0 {
                    stairs(&mut bid_path, prev_bid, bid);
                    stairs(&mut ask_path, prev_ask, ask);
                } else {
                    stairs(
                        &mut mid_path,
                        (prev_bid + prev_ask) * 0.5,
                        (bid + ask) * 0.5,
                    );
                }
            }
            previous = Some(quotes);
        }

        let mut executions = canvas::path::Builder::new();
        let mut last_trade: Option<(UnixMs, Point)> = None;
        let mut historical_visible = false;
        let quote_point = |(time, bid, ask): (UnixMs, Price, Price)| {
            let y = (to_y(bid) + to_y(ask)) * 0.5;
            (time, Point::new(self.time.screen_x(time, bounds.width), y))
        };
        // Quiet seconds have no trades: the price holds its level until the next one.
        let mut join = |(start_time, start): (UnixMs, Point), (end_time, end): (UnixMs, Point)| {
            let apart = end_time.saturating_diff(start_time);
            if apart > (step * 3).max(TRADE_PRICE_HOLD_MS) {
                return;
            }
            executions.move_to(start);
            if apart > step * 3 {
                executions.line_to(Point::new(end.x, start.y));
            }
            executions.line_to(end);
            historical_visible = true;
        };
        for (&time, point) in self.historical_trades.range(from..=to) {
            if self.trade_history_until.is_some_and(|until| time >= until) {
                break;
            }
            if let Some(last) = last_trade
                && let Some(quote) = history.best_quotes(last.0, time).next()
            {
                // the recorded book starts here: its own line goes on
                join(last, quote_point(quote));
                last_trade = None;
            }
            if history.best_quotes(time, time).next().is_some() {
                continue;
            }
            if last_trade.is_none() {
                let before = UnixMs::new(time.as_u64().saturating_sub(TRADE_PRICE_HOLD_MS));
                last_trade = history.best_quotes(before, time).last().map(quote_point);
            }
            let (weighted, size) =
                point
                    .grouped_trades
                    .iter()
                    .fold((0.0, 0.0), |(value, size), trade| {
                        let qty = trade.qty.to_f64();
                        (value + trade.price.to_f64() * qty, size + qty)
                    });
            if size <= 0.0 {
                continue;
            }
            let end = Point::new(
                self.time.screen_x(time, bounds.width),
                to_y(Price::from_f64(weighted / size)),
            );
            if let Some(last) = last_trade {
                join(last, (time, end));
            }
            last_trade = Some((time, end));
        }
        if let Some(last) = last_trade
            && let Some(quote) = history.best_quotes(last.0, to).next()
        {
            join(last, quote_point(quote));
        }
        if historical_visible {
            let color = iced::Color::from_rgb8(139, 188, 255);
            frame.stroke(
                &executions.build(),
                canvas::Stroke::default().with_width(1.5).with_color(color),
            );
            frame.fill_text(canvas::Text {
                content: "Trade history".to_owned(),
                position: Point::new(12.0, 11.0),
                size: iced::Pixels(OVERLAY_SCALE_LABEL_TEXT_SIZE),
                color,
                font: style::MONO,
                ..canvas::Text::default()
            });
        }

        let colors = [
            iced::Color::from_rgb8(75, 223, 167),
            iced::Color::from_rgb8(255, 113, 108),
            iced::Color::from_rgb8(244, 242, 213),
        ];
        let paths = [bid_path.build(), ask_path.build(), mid_path.build()];
        // A dark outline keeps each line readable across bright liquidity bands.
        for path in &paths {
            frame.stroke(
                path,
                canvas::Stroke::default()
                    .with_width(3.2)
                    .with_color(iced::Color::from_rgba8(11, 18, 27, 0.78)),
            );
        }
        for (path, color) in paths.iter().zip(colors) {
            frame.stroke(
                path,
                canvas::Stroke::default().with_width(1.5).with_color(color),
            );
        }

        if let Some((time, x, bid, ask)) = previous
            && time.as_u64() == latest
            && (0.0..bounds.width).contains(&x)
        {
            if bid - ask >= 3.0 {
                frame.fill(&Path::circle(Point::new(x, bid), 2.8), colors[0]);
                frame.fill(&Path::circle(Point::new(x, ask), 2.8), colors[1]);
            } else {
                frame.fill(
                    &Path::circle(Point::new(x, (bid + ask) * 0.5), 2.8),
                    colors[2],
                );
            }
        }
    }

    fn draw_bubble_values(&self, frame: &mut canvas::Frame, theme: &Theme, bounds: Rectangle) {
        const TEXT_PX: f32 = 10.0;
        let Some((min_radius, quote)) = self.bubble_values else {
            return;
        };
        let palette = theme.extended_palette();
        let camera = &self.scene.camera;
        let now_rel = self.scene.params.origin_x();
        let col_w = self.scene.params.column_width_world();
        let mut marks: Vec<_> = self
            .bubble_marks
            .iter()
            .filter(|m| m.radius_px >= min_radius)
            .collect();
        marks.sort_by(|a, b| (b.qty * b.price).total_cmp(&(a.qty * a.price)));
        let mut taken: Vec<Rectangle> = Vec::new();
        for mark in marks.into_iter().take(400) {
            let world_x = -((now_rel - mark.x_rel) * col_w);
            let [x, y] = camera.world_to_screen(world_x, mark.y_world, bounds.width, bounds.height);
            if !x.is_finite() || !y.is_finite() {
                continue;
            }
            let content = if quote {
                crate::widget::chart::kline::money_label(mark.qty * mark.price)
            } else {
                crate::widget::chart::kline::base_label(mark.qty)
            };
            let width = content.len() as f32 * TEXT_PX * 0.62 + 4.0;
            let rect = Rectangle::new(
                Point::new(x + mark.radius_px + 2.0, y - TEXT_PX * 0.5 - 1.0),
                iced::Size::new(width, TEXT_PX + 2.0),
            );
            if rect.x < 0.0
                || rect.x + rect.width > bounds.width
                || rect.y < 0.0
                || rect.y + rect.height > bounds.height
            {
                continue;
            }
            if taken.iter().any(|t| t.intersects(&rect)) {
                continue;
            }
            taken.push(rect);
            frame.fill_rectangle(
                rect.position(),
                rect.size(),
                palette.background.base.color.scale_alpha(0.6),
            );
            let color = if mark.buy {
                palette.success.strong.color
            } else {
                palette.danger.strong.color
            };
            frame.fill_text(canvas::Text {
                content,
                position: Point::new(rect.x + 2.0, y),
                size: iced::Pixels(TEXT_PX),
                color,
                font: style::MONO,
                align_x: Alignment::Start.into(),
                align_y: Alignment::Center.into(),
                ..canvas::Text::default()
            });
        }
    }

    /// Estimated icebergs: a bracket along the price from the first to the last hidden fill.
    fn draw_icebergs(&self, frame: &mut canvas::Frame, theme: &Theme, bounds: Rectangle) {
        const TEXT_PX: f32 = 10.0;
        let Some(base) = self.base_price else {
            return;
        };
        let palette = theme.extended_palette();
        let live_x = self.scene.camera.world_to_screen_x(0.0, bounds.width);
        let mut taken: Vec<Rectangle> = Vec::new();
        for mark in self.icebergs.iter().rev() {
            let y = self.price_y(base, mark.price, bounds);
            let from = self.time.screen_x(mark.from, bounds.width);
            let until = self.time.screen_x(mark.until, bounds.width).max(from + 8.0);
            if until < 0.0 || from > live_x.min(bounds.width) || !(0.0..bounds.height).contains(&y)
            {
                continue;
            }
            let until = until.min(live_x.max(from));
            // the resting side: bids under the price, asks over it
            let (color, out) = if mark.is_bid {
                (iced::Color::from_rgb8(94, 234, 212), 5.0)
            } else {
                (iced::Color::from_rgb8(251, 146, 190), -5.0)
            };
            let line = Path::new(|path| {
                path.move_to(Point::new(from, y));
                path.line_to(Point::new(from, y + out));
                path.line_to(Point::new(until, y + out));
                path.line_to(Point::new(until, y));
            });
            for (width, color) in [(3.6, iced::Color::from_rgba8(8, 12, 18, 0.8)), (1.6, color)] {
                frame.stroke(
                    &line,
                    canvas::Stroke::default()
                        .with_width(width)
                        .with_color(color),
                );
            }
            let content = format!("ICE~ {}", self.size_text(mark.hidden));
            let size = iced::Size::new(content.len() as f32 * TEXT_PX * 0.62 + 6.0, TEXT_PX + 3.0);
            let top = if mark.is_bid {
                y + out + 2.0
            } else {
                y + out - 2.0 - size.height
            };
            let rect = Rectangle::new(Point::new(from.max(2.0), top), size);
            if taken.iter().any(|t| t.intersects(&rect)) {
                continue;
            }
            taken.push(rect);
            frame.fill_rectangle(
                rect.position(),
                rect.size(),
                palette.background.base.color.scale_alpha(0.82),
            );
            frame.fill_text(canvas::Text {
                content,
                position: Point::new(rect.x + 3.0, rect.center_y()),
                size: iced::Pixels(TEXT_PX),
                color,
                font: style::MONO,
                align_y: Alignment::Center.into(),
                ..canvas::Text::default()
            });
        }
    }

    fn draw_profile_heading(
        frame: &mut canvas::Frame,
        palette: &iced::theme::palette::Extended,
        start: f32,
        end: f32,
        bottom: f32,
        title: &str,
        short_title: &str,
        maximum: String,
    ) {
        let start = start.max(0.0);
        let end = end.min(frame.width());
        let width = end - start;
        if width < 34.0 || bottom < 38.0 {
            return;
        }
        let title = if width >= 85.0 { title } else { short_title };
        frame.fill_rectangle(
            Point::new(start, 0.0),
            iced::Size::new(width, 34.0),
            palette.background.weak.color.scale_alpha(0.94),
        );
        frame.fill_rectangle(
            Point::new(start, 34.0),
            iced::Size::new(1.0, bottom - 34.0),
            palette.background.strong.color.scale_alpha(0.66),
        );
        for (content, y, size, alpha) in [
            (title.to_owned(), 11.0, 11.0, 1.0),
            (maximum, 25.0, 10.0, 0.68),
        ] {
            frame.fill_text(canvas::Text {
                content,
                position: Point::new(start + 5.0, y),
                size: iced::Pixels(size),
                color: palette.background.weak.text.scale_alpha(alpha),
                font: style::MONO,
                align_y: Alignment::Center.into(),
                ..canvas::Text::default()
            });
        }
    }

    /// Signed balance of visible resting depth and executed volume over the last minute.
    fn draw_book_column(
        &self,
        frame: &mut canvas::Frame,
        bounds: Rectangle,
        palette: &iced::theme::palette::Extended,
    ) {
        let rows = self.depth_profile_rows;
        if rows.is_empty() {
            return;
        }
        let camera = &self.scene.camera;
        let vw = bounds.width;
        let x0 = camera.world_to_screen_x(0.0, vw);
        let end = self.geometry.map_or(x0, |g| {
            camera.world_to_screen_x(g.depth_profile_max_width_world, vw)
        });
        let w = (end.min(vw) - x0 - 7.0).min(132.0);
        if !x0.is_finite() || x0 < 0.0 || w < 77.0 {
            return;
        }
        let (mut bids, mut asks) = (0.0_f64, 0.0_f64);
        for &(_, qty, is_bid) in rows {
            if is_bid {
                bids += f64::from(qty);
            } else {
                asks += f64::from(qty);
            }
        }
        let total = bids + asks;
        if total <= 0.0 {
            return;
        }
        let meters = [
            Some(("Depth", bids, asks)),
            self.volume_balance
                .filter(|(b, s)| b + s > 0.0)
                .map(|(b, s)| ("Flow 1m", b, s)),
        ];
        let mut y = 38.0;
        for (name, buy, sell) in meters.into_iter().flatten() {
            let total = buy + sell;
            let imbalance = (buy - sell) / total * 100.0;
            let color = if imbalance >= 0.0 {
                palette.success.base.color
            } else {
                palette.danger.base.color
            };
            let text = format!("{imbalance:+.0}%");
            let at = Point::new(x0 + 2.0, y);
            frame.fill_rectangle(
                at,
                iced::Size::new(w, 18.0),
                palette.background.base.color.scale_alpha(0.95),
            );
            // the buy share as a bar under the text
            let buy_w = (w * (buy / total) as f32).clamp(0.0, w);
            frame.fill_rectangle(
                Point::new(at.x, at.y + 15.0),
                iced::Size::new(buy_w, 2.0),
                palette.success.base.color,
            );
            frame.fill_rectangle(
                Point::new(at.x + buy_w, at.y + 15.0),
                iced::Size::new(w - buy_w, 2.0),
                palette.danger.base.color,
            );
            frame.fill_text(canvas::Text {
                content: if w >= 99.0 {
                    name
                } else if name == "Depth" {
                    "Depth"
                } else {
                    "1m"
                }
                .to_owned(),
                position: Point::new(at.x + 4.0, at.y + 7.0),
                size: iced::Pixels(10.0),
                color: palette.background.base.text.scale_alpha(0.82),
                font: style::MONO,
                align_y: Alignment::Center.into(),
                ..canvas::Text::default()
            });
            frame.fill_text(canvas::Text {
                content: text,
                position: Point::new(at.x + w - 4.0, at.y + 7.0),
                size: iced::Pixels(10.0),
                color,
                font: style::MONO,
                align_x: Alignment::End.into(),
                align_y: Alignment::Center.into(),
                ..canvas::Text::default()
            });
            y += 21.0;
        }
    }

    fn draw_paused_control(
        &self,
        frame: &mut canvas::Frame,
        theme: &Theme,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) {
        let palette = theme.extended_palette();
        let control_rect = self.paused_control_local_rect(bounds);

        let icon_size = ui::pause_icon_size(bounds);
        let icon_rect = Rectangle {
            x: control_rect.x + control_rect.width - PAUSED_CTRL_BG_PAD_X - icon_size,
            y: control_rect.y + ((control_rect.height - icon_size) * 0.5),
            width: icon_size,
            height: icon_size,
        };

        let hovered = cursor
            .position_over(bounds)
            .map(|p| self.paused_control_contains(bounds, p))
            .unwrap_or(false);

        let alpha = if hovered { 0.72 } else { 0.50 };
        let bg_alpha = if hovered { 0.66 } else { 0.54 };

        frame.fill_rectangle(
            control_rect.position(),
            control_rect.size(),
            if palette.is_dark {
                palette.background.weak.color.scale_alpha(bg_alpha)
            } else {
                palette.background.strong.color.scale_alpha(bg_alpha)
            },
        );

        let inset = (icon_rect.width * 0.18).max(1.0);
        let left = icon_rect.x + inset;
        let right = icon_rect.x + icon_rect.width - inset;
        let top = icon_rect.y + inset;
        let bottom = icon_rect.y + icon_rect.height - inset;
        let mid_y = (top + bottom) * 0.5;

        let mut b = canvas::path::Builder::new();
        b.move_to(Point::new(left, top));
        b.line_to(Point::new(right, mid_y));
        b.line_to(Point::new(left, bottom));
        b.close();

        frame.fill(&b.build(), palette.primary.strong.color.scale_alpha(alpha));

        frame.fill_text(canvas::Text {
            content: PAUSED_CTRL_TEXT.to_owned(),
            position: Point::new(
                icon_rect.x - PAUSED_CTRL_ICON_GAP_PX,
                control_rect.y + (control_rect.height * 0.5),
            ),
            size: iced::Pixels(PAUSED_CTRL_LABEL_TEXT_SIZE),
            color: palette.background.base.text.scale_alpha(0.82),
            font: style::MONO,
            align_x: Alignment::End.into(),
            align_y: Alignment::Center.into(),
            ..canvas::Text::default()
        });
    }

    fn draw_full_crosshair(
        &self,
        frame: &mut canvas::Frame,
        theme: &Theme,
        bounds: Rectangle,
        x: f32,
        y: f32,
    ) {
        let stroke = style::chart_crosshair(theme);

        frame.stroke(
            &Path::line(Point::new(x, 0.0), Point::new(x, bounds.height)),
            stroke,
        );
        frame.stroke(
            &Path::line(Point::new(0.0, y), Point::new(bounds.width, y)),
            stroke,
        );
    }

    fn draw_depth_gap_label(
        &self,
        frame: &mut canvas::Frame,
        theme: &Theme,
        bounds: Rectangle,
        x: f32,
        y: f32,
        text: &str,
    ) {
        let width = text.chars().count() as f32 * 7.0 + 16.0;
        let height = 24.0;
        if bounds.width < width || bounds.height < height {
            return;
        }
        let palette = theme.extended_palette();
        let position = Point::new(
            (x + 10.0).clamp(0.0, bounds.width - width),
            (y - height - 8.0).clamp(0.0, bounds.height - height),
        );
        frame.fill_rectangle(
            position,
            iced::Size::new(width, height),
            palette.background.weakest.color.scale_alpha(0.95),
        );
        frame.fill_text(canvas::Text {
            content: text.to_owned(),
            position: Point::new(position.x + 8.0, position.y + height * 0.5),
            size: iced::Pixels(style::text_size::TINY),
            color: palette.background.base.text,
            font: style::MONO,
            align_y: Alignment::Center.into(),
            ..canvas::Text::default()
        });
    }

    fn draw_crosshair_around_rect(
        &self,
        frame: &mut canvas::Frame,
        theme: &Theme,
        bounds: Rectangle,
        x: f32,
        y: f32,
        rect: Rectangle,
    ) {
        let stroke = style::chart_crosshair(theme);

        let cut_left = (rect.x - HIGHLIGHT_CROSSHAIR_GAP_PX).clamp(0.0, bounds.width);
        let cut_right = (rect.x + rect.width + HIGHLIGHT_CROSSHAIR_GAP_PX).clamp(0.0, bounds.width);
        let cut_top = (rect.y - HIGHLIGHT_CROSSHAIR_GAP_PX).clamp(0.0, bounds.height);
        let cut_bottom =
            (rect.y + rect.height + HIGHLIGHT_CROSSHAIR_GAP_PX).clamp(0.0, bounds.height);

        if (cut_left..=cut_right).contains(&x) {
            if cut_top > 0.0 {
                frame.stroke(
                    &Path::line(Point::new(x, 0.0), Point::new(x, cut_top)),
                    stroke,
                );
            }
            if cut_bottom < bounds.height {
                frame.stroke(
                    &Path::line(Point::new(x, cut_bottom), Point::new(x, bounds.height)),
                    stroke,
                );
            }
        } else {
            frame.stroke(
                &Path::line(Point::new(x, 0.0), Point::new(x, bounds.height)),
                stroke,
            );
        }

        if (cut_top..=cut_bottom).contains(&y) {
            if cut_left > 0.0 {
                frame.stroke(
                    &Path::line(Point::new(0.0, y), Point::new(cut_left, y)),
                    stroke,
                );
            }
            if cut_right < bounds.width {
                frame.stroke(
                    &Path::line(Point::new(cut_right, y), Point::new(bounds.width, y)),
                    stroke,
                );
            }
        } else {
            frame.stroke(
                &Path::line(Point::new(0.0, y), Point::new(bounds.width, y)),
                stroke,
            );
        }
    }

    fn draw_neighborhood_outline(&self, frame: &mut canvas::Frame, theme: &Theme, rect: Rectangle) {
        let mut rect_w = rect.width.max(0.0);
        let mut rect_h = rect.height.max(0.0);

        if rect_w < 1.0 || rect_h < 1.0 {
            return;
        }

        let palette = theme.extended_palette();

        let stroke = canvas::Stroke {
            style: canvas::Style::Solid(
                palette
                    .secondary
                    .strong
                    .color
                    .scale_alpha(HIGHLIGHT_BORDER_ALPHA),
            ),
            width: HIGHLIGHT_BORDER_WIDTH_PX,
            ..canvas::Stroke::default()
        };

        let x = rect.x.round() + 0.5;
        let y = rect.y.round() + 0.5;
        rect_w = (rect_w.round() - 1.0).max(0.0);
        rect_h = (rect_h.round() - 1.0).max(0.0);

        frame.stroke(
            &Path::rectangle(Point::new(x, y), iced::Size::new(rect_w, rect_h)),
            stroke,
        );
    }

    fn tooltip_neighborhood_has_data(
        &self,
        tex_w: i64,
        tex_h: i64,
        base_rel_y_bin: i64,
        base_bucket_abs: i64,
        y_start_bin: i64,
    ) -> bool {
        for &dy in &TOOLTIP_ROW_OFFSETS {
            let rel_y_bin = base_rel_y_bin.saturating_add(dy);
            let y_tex = rel_y_bin.saturating_sub(y_start_bin);
            if y_tex < 0 || y_tex >= tex_h {
                continue;
            }

            for &dx in &TOOLTIP_COL_OFFSETS {
                let bucket = base_bucket_abs.saturating_add(dx);
                let x_ring = self.depth_grid.ring_x_for_bucket(bucket) as i64;
                if x_ring < 0 || x_ring >= tex_w {
                    continue;
                }

                let idx = (y_tex as usize) * (tex_w as usize) + (x_ring as usize);

                if let Some((bid, ask)) = self.depth_grid.get_pair(idx)
                    && (bid != 0 || ask != 0)
                {
                    return true;
                }
            }
        }

        false
    }

    fn tooltip_neighborhood_rect_px(
        &self,
        bounds: Rectangle,
        origin0: f32,
        cell_width: f32,
        cell_height: f32,
        steps_per_y_bin: i64,
        base_rel_y_bin: i64,
        base_bucket_abs: i64,
    ) -> Option<Rectangle> {
        let min_col = TOOLTIP_COL_OFFSETS.iter().copied().min()?;
        let max_col = TOOLTIP_COL_OFFSETS.iter().copied().max()?;
        let min_row = TOOLTIP_ROW_OFFSETS.iter().copied().min()?;
        let max_row = TOOLTIP_ROW_OFFSETS.iter().copied().max()?;

        let left_bucket = base_bucket_abs.saturating_add(min_col);
        let right_bucket_excl = base_bucket_abs.saturating_add(max_col.saturating_add(1));

        let left_world_x = (((left_bucket - self.scroll_ref_bucket) as f32) - origin0) * cell_width;
        let right_world_x =
            (((right_bucket_excl - self.scroll_ref_bucket) as f32) - origin0) * cell_width;

        let min_rel_y_bin = base_rel_y_bin.saturating_add(min_row);
        let max_rel_y_bin = base_rel_y_bin.saturating_add(max_row);
        let y_bin_h_world = (steps_per_y_bin.max(1) as f32) * cell_height;

        let top_world_y = -((max_rel_y_bin as f32 + 1.0) * y_bin_h_world);
        let bottom_world_y = -((min_rel_y_bin as f32) * y_bin_h_world);

        let [x0_px, y0_px] = self.scene.camera.world_to_screen(
            left_world_x,
            top_world_y,
            bounds.width,
            bounds.height,
        );
        let [x1_px, y1_px] = self.scene.camera.world_to_screen(
            right_world_x,
            bottom_world_y,
            bounds.width,
            bounds.height,
        );

        if !x0_px.is_finite() || !y0_px.is_finite() || !x1_px.is_finite() || !y1_px.is_finite() {
            return None;
        }

        let left_px = x0_px.min(x1_px).clamp(0.0, bounds.width);
        let right_px = x0_px.max(x1_px).clamp(0.0, bounds.width);
        let top_px = y0_px.min(y1_px).clamp(0.0, bounds.height);
        let bottom_px = y0_px.max(y1_px).clamp(0.0, bounds.height);

        let rect_w = (right_px - left_px).max(0.0);
        let rect_h = (bottom_px - top_px).max(0.0);

        if rect_w < 1.0 || rect_h < 1.0 {
            return None;
        }

        Some(Rectangle {
            x: left_px,
            y: top_px,
            width: rect_w,
            height: rect_h,
        })
    }
}

/// The live book's size at one price, exchange by exchange.
pub fn draw_book_split(
    frame: &mut canvas::Frame,
    theme: &Theme,
    bounds: Rectangle,
    at: Point,
    price: String,
    split: &[(&'static str, f64, f64)],
    size_text: impl Fn(f64) -> String,
) {
    const ROW: f32 = 16.0;
    const WIDTH: f32 = 176.0;
    let height = ROW * (split.len() + 2) as f32 + 10.0;
    if bounds.width < WIDTH || bounds.height < height {
        return;
    }
    let palette = theme.extended_palette();
    let ink = palette.background.base.text;
    let (bids, asks) = split
        .iter()
        .fold((0.0, 0.0), |(b, a), (_, bid, ask)| (b + bid, a + ask));
    let total = bids + asks;
    let (side, color) = if bids >= asks {
        ("Bid", palette.success.base.color)
    } else {
        ("Ask", palette.danger.base.color)
    };
    // beside the pointer: the row it points at stays free
    let right = at.x + 14.0;
    let left = if right + WIDTH <= bounds.width {
        right
    } else {
        (at.x - WIDTH - 14.0).max(0.0)
    };
    let top = (at.y - height * 0.5).clamp(0.0, bounds.height - height);
    let area = Rectangle::new(Point::new(left, top), iced::Size::new(WIDTH, height));
    frame.fill_rectangle(
        area.position(),
        area.size(),
        palette.background.weakest.color,
    );
    frame.stroke_rectangle(
        area.position(),
        area.size(),
        canvas::Stroke::default()
            .with_width(1.0)
            .with_color(palette.background.strong.color),
    );
    let mut line = |index: usize, name: String, value: String, name_ink, value_ink| {
        let y = top + 5.0 + ROW * (index as f32 + 0.5);
        for (content, x, color, align) in [
            (name, left + 8.0, name_ink, Alignment::Start),
            (value, left + WIDTH - 8.0, value_ink, Alignment::End),
        ] {
            frame.fill_text(canvas::Text {
                content,
                position: Point::new(x, y),
                size: iced::Pixels(11.0),
                color,
                font: style::MONO,
                align_x: align.into(),
                align_y: Alignment::Center.into(),
                ..canvas::Text::default()
            });
        }
    };
    line(0, price, side.to_owned(), ink, color);
    for (index, (name, bid, ask)) in split.iter().enumerate() {
        let size = bid + ask;
        let value = if size > 0.0 {
            format!("{} {:>3.0}%", size_text(size), size / total * 100.0)
        } else {
            "-".to_owned()
        };
        line(
            index + 1,
            (*name).to_owned(),
            value,
            ink.scale_alpha(0.8),
            ink,
        );
    }
    line(
        split.len() + 1,
        "Total".to_owned(),
        size_text(total),
        ink,
        color,
    );
}
