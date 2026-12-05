pub mod camera;
pub mod cell;
pub mod depth_grid;
pub mod indicator;
pub mod pipeline;
mod uniform;

use super::Message;
use crate::window::PixelRatio;
use cell::Cell;
use exchange::unit::{Price, PriceStep};
use pipeline::Pipeline;
use pipeline::circle::CircleInstance;
use pipeline::rectangle::RectInstance;
use pipeline::{DrawItem, DrawLayer, DrawOp};
use uniform::ParamsUniform;

use iced::Rectangle;
use iced::mouse;
use iced::wgpu;
use iced::widget::shader::{self, Viewport};

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

const PX_PER_NOTCH: f32 = 120.0;
const ZOOM_BASE_PER_NOTCH: f32 = 1.08;
const MAX_ABS_NOTCHES_PER_EVENT: f32 = 6.0;

#[derive(Clone, Debug)]
pub struct HeatmapColumnCpu {
    pub x: u32,
    pub texels: Arc<Vec<[u32; 2]>>,
}

#[derive(Clone, Debug)]
pub struct HeatmapBand {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub texels: Vec<[u32; 2]>,
}

#[derive(Clone, Debug)]
pub enum HeatmapUpload {
    Full {
        width: u32,
        height: u32,
        bands: Arc<Vec<HeatmapBand>>,
    },
    Cols {
        width: u32,
        height: u32,
        cols: Arc<[HeatmapColumnCpu]>,
    },
}

#[derive(Default)]
struct PendingHeatmap {
    acknowledged: Arc<AtomicU64>,
    full: Option<(u64, HeatmapUpload)>,
    columns: BTreeMap<u32, (u64, HeatmapColumnCpu)>,
    size: (u32, u32),
}

impl PendingHeatmap {
    fn clear(&mut self) {
        self.full = None;
        self.columns.clear();
    }

    fn schedule(&mut self, generation: u64, upload: HeatmapUpload) {
        let applied = self.acknowledged.load(Ordering::Relaxed);
        if self
            .full
            .as_ref()
            .is_some_and(|&(queued, _)| queued <= applied)
        {
            self.full = None;
        }
        self.columns.retain(|_, (queued, _)| *queued > applied);
        match upload {
            HeatmapUpload::Full { .. } => {
                self.columns.clear();
                self.full = Some((generation, upload));
            }
            HeatmapUpload::Cols {
                width,
                height,
                cols,
            } => {
                self.size = (width, height);
                self.columns.extend(
                    cols.iter()
                        .map(|column| (column.x, (generation, column.clone()))),
                );
            }
        }
    }

    fn pending(&self) -> Vec<(u64, HeatmapUpload)> {
        let applied = self.acknowledged.load(Ordering::Relaxed);
        let mut pending = Vec::new();
        if let Some((generation, upload)) = &self.full
            && *generation > applied
        {
            pending.push((*generation, upload.clone()));
        }
        let mut columns = Vec::new();
        let mut latest = applied;
        for (generation, column) in self.columns.values() {
            if *generation > applied {
                columns.push(column.clone());
                latest = latest.max(*generation);
            }
        }
        if !columns.is_empty() {
            pending.push((
                latest,
                HeatmapUpload::Cols {
                    width: self.size.0,
                    height: self.size.1,
                    cols: Arc::from(columns),
                },
            ));
        }
        pending
    }
}

impl Default for Scene {
    fn default() -> Self {
        Self::new()
    }
}

pub struct Scene {
    pub id: u64,

    pub rectangles: Arc<[RectInstance]>,
    pub rectangles_gen: u64,

    pub circles: Arc<[CircleInstance]>,
    pub circles_gen: u64,

    pub draw_list: Arc<[DrawItem]>,

    pub camera: camera::Camera,
    pub params: ParamsUniform,

    pub heatmap_tex_gen: u64,
    heatmap_upload: PendingHeatmap,

    pub cell: cell::Cell,
}

impl Drop for Scene {
    fn drop(&mut self) {
        enqueue_dropped_scene_id(self.id);
    }
}

fn dropped_scene_ids() -> &'static Mutex<Vec<u64>> {
    static DROPPED_SCENE_IDS: OnceLock<Mutex<Vec<u64>>> = OnceLock::new();
    DROPPED_SCENE_IDS.get_or_init(|| Mutex::new(Vec::new()))
}

fn enqueue_dropped_scene_id(id: u64) {
    if let Ok(mut dropped) = dropped_scene_ids().lock() {
        dropped.push(id);
    }
}

fn drain_dropped_scene_ids() -> Vec<u64> {
    match dropped_scene_ids().lock() {
        Ok(mut dropped) => std::mem::take(&mut *dropped),
        Err(_) => Vec::new(),
    }
}

impl Scene {
    pub fn new() -> Self {
        let cell = Cell::default();

        let mut params = ParamsUniform::default();
        params.set_cell_world(cell.width_world(), cell.height_world());

        Self {
            id: next_scene_id(),
            rectangles: Arc::from(Vec::<RectInstance>::new()),
            rectangles_gen: 1,
            circles: Arc::from(Vec::<CircleInstance>::new()),
            circles_gen: 1,
            draw_list: Arc::from(Vec::<DrawItem>::new()),
            camera: camera::Camera::default(),
            params,
            heatmap_tex_gen: 1,
            heatmap_upload: PendingHeatmap::default(),
            cell,
        }
    }

    pub fn clear(&mut self) {
        self.set_rectangles(vec![]);
        self.set_circles(vec![]);
        self.set_draw_list(vec![DrawItem::new(DrawLayer::HEATMAP, DrawOp::Heatmap)]);
        self.heatmap_upload.clear();
    }

    pub fn set_rectangles(&mut self, rectangles: Vec<RectInstance>) {
        self.rectangles = Arc::from(rectangles);
        self.rectangles_gen = self.rectangles_gen.wrapping_add(1);
    }

    pub fn set_circles(&mut self, circles: Vec<CircleInstance>) {
        self.circles = Arc::from(circles);
        self.circles_gen = self.circles_gen.wrapping_add(1);
    }

    /// Layering API: the draw order is *only* defined by `draw_list`.
    pub fn set_draw_list(&mut self, mut draw_list: Vec<DrawItem>) {
        draw_list.sort_by_key(|d| d.layer);
        self.draw_list = Arc::from(draw_list);
    }

    fn bump_heatmap_gen(&mut self) -> u64 {
        self.heatmap_tex_gen = self.heatmap_tex_gen.wrapping_add(1);
        self.heatmap_tex_gen
    }

    fn schedule_heatmap_upload(&mut self, upload: HeatmapUpload) {
        let generation = self.bump_heatmap_gen();
        self.heatmap_upload.schedule(generation, upload);
    }

    /// Is the *profile start boundary* (world x=0) visible on screen?
    /// Uses the camera's full world->screen mapping (includes right_pad_frac).
    #[inline]
    pub fn profile_start_visible_x0(&self, viewport_size: iced::Size) -> bool {
        let [vw_px, vh_px] = viewport_size.into();

        if !vw_px.is_finite() || vw_px <= 1.0 || !vh_px.is_finite() || vh_px <= 1.0 {
            return true;
        }

        let y = self.camera.offset[1];
        let [sx, _sy] = self.camera.world_to_screen(0.0, y, vw_px, vh_px);

        sx.is_finite() && (0.0..=vw_px).contains(&sx)
    }

    pub fn set_default_column_width(&mut self) {
        self.cell.set_default_width();
        self.sync_cell_world_uniform();
    }

    fn sync_cell_world_uniform(&mut self) {
        self.params
            .set_cell_world(self.cell.width_world(), self.cell.height_world());
    }

    /// Synchronizes heatmap texture parameters with the depth grid state
    pub fn sync_heatmap_texture(
        &mut self,
        depth_grid: &depth_grid::GridRing,
        base_price: Price,
        step: PriceStep,
        qty_scale: f32,
        latest_time: u64,
        aggr_time: u64,
        scroll_ref_bucket: i64,
    ) {
        let tex_w = depth_grid.tex_w();
        let tex_h = depth_grid.tex_h();

        if tex_w == 0 || tex_h == 0 {
            return;
        }

        let latest_bucket: i64 = (latest_time / aggr_time) as i64;
        let latest_rel: i64 = latest_bucket - scroll_ref_bucket;

        self.params.set_heatmap_latest_rel_bucket(latest_rel);

        let latest_x_ring: u32 = depth_grid.ring_x_for_bucket(latest_bucket);
        self.params.set_heatmap_latest_x_ring(latest_x_ring);

        self.params.set_heatmap_tex_info(tex_w, tex_h, qty_scale);

        self.params
            .set_heatmap_y_start_bin(depth_grid.heatmap_y_start_bin(base_price, step));
    }

    /// Pulls an upload from the grid and schedules it on the scene.
    /// Returns `true` if a full texture upload was scheduled.
    pub fn sync_heatmap_upload_from_grid(
        &mut self,
        grid: &mut depth_grid::GridRing,
        force_full: bool,
    ) -> bool {
        let Some(upload) = grid.upload_to_scene(force_full) else {
            return false;
        };

        let is_full = matches!(&upload, HeatmapUpload::Full { .. });
        self.schedule_heatmap_upload(upload);
        is_full
    }

    pub fn sync_palette(&mut self, palette: Option<&depth_grid::HeatmapPalette>) {
        if let Some(p) = palette {
            self.params.set_palette_rgb(p.bid_rgb, p.ask_rgb);
        }
    }

    pub fn zoom_column_world_keep_screen_anchor(
        &mut self,
        factor: f32,
        anchor_screen_x: f32,
        vw_px: f32,
    ) {
        self.camera.zoom_column_world_keep_screen_anchor(
            factor,
            anchor_screen_x,
            vw_px,
            &mut self.cell,
        );

        self.sync_cell_world_uniform();
    }

    pub fn zoom_row_h_at(&mut self, factor: f32, cursor_y: f32, vh_px: f32) {
        self.camera
            .zoom_row_h_at(factor, cursor_y, vh_px, &mut self.cell);

        self.sync_cell_world_uniform();
    }

    pub fn zoom_column_world_at(&mut self, factor: f32, cursor_x: f32, vw_px: f32) {
        self.camera
            .zoom_column_world_at(factor, cursor_x, vw_px, &mut self.cell);

        self.sync_cell_world_uniform();
    }

    pub fn price_at_center(&self, base_price: Price, step: PriceStep) -> Option<Price> {
        self.camera
            .price_at_center(self.cell.height_world(), base_price, step)
    }
}

impl shader::Program<Message> for Scene {
    type State = Interaction;
    type Primitive = Primitive;

    fn update(
        &self,
        interaction: &mut Interaction,
        event: &iced::Event,
        bounds: Rectangle,
        cursor: iced_core::mouse::Cursor,
    ) -> Option<shader::Action<Message>> {
        match event {
            iced::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let cursor_in_abs = cursor.position_over(bounds)?;

                *interaction = Interaction {
                    last_bounds: interaction.last_bounds,
                    kind: InteractionKind::Panning {
                        last_position: cursor_in_abs,
                    },
                };
                None
            }
            iced::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                interaction.kind = InteractionKind::None;
                None
            }
            iced::Event::Mouse(mouse::Event::WheelScrolled { delta }) => {
                let cursor_in_relative = cursor.position_in(bounds)?;

                let notches: f32 = match delta {
                    mouse::ScrollDelta::Lines { y, .. } => *y,
                    mouse::ScrollDelta::Pixels { y, .. } => *y / PX_PER_NOTCH,
                }
                .clamp(-MAX_ABS_NOTCHES_PER_EVENT, MAX_ABS_NOTCHES_PER_EVENT);

                let factor = ZOOM_BASE_PER_NOTCH.powf(notches).clamp(0.01, 100.0);

                Some(shader::Action::publish(Message::ZoomAt {
                    factor,
                    cursor: cursor_in_relative,
                }))
            }
            iced::Event::Mouse(mouse::Event::CursorMoved { position }) => {
                if let InteractionKind::Panning { last_position } = &mut interaction.kind
                    && cursor.position_over(bounds).is_some()
                {
                    let delta_px = *position - *last_position;
                    *last_position = *position;

                    Some(shader::Action::publish(Message::PanDeltaPx(delta_px)))
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    fn draw(
        &self,
        _state: &Self::State,
        _cursor: mouse::Cursor,
        _bounds: Rectangle,
    ) -> Self::Primitive {
        Primitive::new(
            self.id,
            self.rectangles.clone(),
            self.rectangles_gen,
            self.circles.clone(),
            self.circles_gen,
            self.draw_list.clone(),
            self.camera,
            self.params,
            self.heatmap_upload.pending(),
            self.heatmap_upload.acknowledged.clone(),
        )
    }

    fn mouse_interaction(
        &self,
        _interaction: &Interaction,
        _bounds: Rectangle,
        _cursor: iced_core::mouse::Cursor,
    ) -> iced_core::mouse::Interaction {
        // NOTE: this gets overridden by the overlay widget in heatmap/widget.rs
        iced_core::mouse::Interaction::default()
    }
}

#[derive(Debug)]
pub struct Primitive {
    id: u64,
    camera: camera::Camera,
    params: ParamsUniform,

    rectangles: Arc<[RectInstance]>,
    rectangles_gen: u64,

    circles: Arc<[CircleInstance]>,
    circles_gen: u64,

    draw_list: Arc<[DrawItem]>,

    heatmap_upload: Vec<(u64, HeatmapUpload)>,
    heatmap_acknowledged: Arc<AtomicU64>,
}

impl Primitive {
    fn new(
        id: u64,
        rectangles: Arc<[RectInstance]>,
        rectangles_gen: u64,
        circles: Arc<[CircleInstance]>,
        circles_gen: u64,
        draw_list: Arc<[DrawItem]>,
        camera: camera::Camera,
        params: ParamsUniform,
        heatmap_upload: Vec<(u64, HeatmapUpload)>,
        heatmap_acknowledged: Arc<AtomicU64>,
    ) -> Self {
        Self {
            id,
            rectangles,
            rectangles_gen,
            circles,
            circles_gen,
            draw_list,
            camera,
            params,
            heatmap_upload,
            heatmap_acknowledged,
        }
    }
}

impl shader::Primitive for Primitive {
    type Pipeline = Pipeline;

    fn prepare(
        &self,
        pipeline: &mut Pipeline,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        bounds: &Rectangle,
        viewport: &Viewport,
    ) {
        pipeline.cleanup_dropped_scenes();

        let cam_u = self
            .camera
            .to_uniform(*bounds, PixelRatio::from_product(viewport.scale_factor()));

        pipeline.update_camera(self.id, device, queue, &cam_u);
        pipeline.update_params(self.id, device, queue, &self.params);

        pipeline.update_rect_instances(
            self.id,
            device,
            queue,
            self.rectangles.as_ref(),
            self.rectangles_gen,
        );
        pipeline.update_circle_instances(
            self.id,
            device,
            queue,
            self.circles.as_ref(),
            self.circles_gen,
        );

        for (generation, upload) in &self.heatmap_upload {
            match upload {
                HeatmapUpload::Full {
                    width,
                    height,
                    bands,
                } => {
                    pipeline.update_heatmap_textures_u32(
                        self.id,
                        device,
                        queue,
                        *width,
                        *height,
                        bands.clone(),
                        *generation,
                    );
                }
                HeatmapUpload::Cols {
                    width,
                    height,
                    cols,
                } => {
                    pipeline.update_heatmap_columns_u32(
                        self.id,
                        device,
                        queue,
                        *width,
                        *height,
                        cols.as_ref(),
                        *generation,
                    );
                }
            }
            self.heatmap_acknowledged
                .fetch_max(*generation, Ordering::Relaxed);
        }
        pipeline.advance_heatmap_history(self.id, queue);
    }

    fn draw(&self, pipeline: &Pipeline, pass: &mut wgpu::RenderPass<'_>) -> bool {
        pipeline.draw_ordered(
            self.id,
            pass,
            self.rectangles.len() as u32,
            self.circles.len() as u32,
            self.draw_list.as_ref(),
        );
        true
    }
}

impl shader::Pipeline for Pipeline {
    fn new(device: &wgpu::Device, queue: &wgpu::Queue, format: wgpu::TextureFormat) -> Pipeline {
        Self::new(device, queue, format)
    }

    fn trim(&mut self) {
        self.trim_pipeline_cache();
    }
}

fn next_scene_id() -> u64 {
    static NEXT_ID: AtomicU64 = AtomicU64::new(1);
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

#[derive(Debug, Default)]
pub struct Interaction {
    pub last_bounds: Rectangle,
    pub kind: InteractionKind,
}

#[derive(Debug, Default)]
pub enum InteractionKind {
    #[default]
    None,
    Panning {
        last_position: iced::Point,
    },
}

#[cfg(test)]
mod upload_tests {
    use super::*;

    #[test]
    fn gpu_gets_the_reset_and_each_latest_column_even_if_the_ui_redraws_late() {
        let mut pending = PendingHeatmap::default();
        let full = || HeatmapUpload::Full {
            width: 10,
            height: 1,
            bands: Arc::new(vec![]),
        };
        let col = |x, qty| HeatmapUpload::Cols {
            width: 10,
            height: 1,
            cols: Arc::from([HeatmapColumnCpu {
                x,
                texels: Arc::new(vec![[qty, 0]]),
            }]),
        };
        pending.schedule(2, full());
        pending.schedule(3, col(1, 20));
        pending.schedule(4, col(2, 40));
        pending.schedule(5, col(1, 0));
        let uploads = pending.pending();
        assert!(matches!(&uploads[0], (2, HeatmapUpload::Full { .. })));
        let (5, HeatmapUpload::Cols { cols, .. }) = &uploads[1] else {
            panic!("missing live columns")
        };
        assert_eq!(
            cols.iter()
                .map(|col| (col.x, col.texels[0]))
                .collect::<Vec<_>>(),
            vec![(1, [0, 0]), (2, [40, 0])]
        );
        pending.acknowledged.store(5, Ordering::Relaxed);
        assert!(pending.pending().is_empty());
        pending.schedule(6, col(3, 9));
        pending.schedule(7, full());
        assert!(matches!(
            pending.pending().as_slice(),
            [(7, HeatmapUpload::Full { .. })]
        ));
    }
}
