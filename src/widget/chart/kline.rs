use super::{
    LEGEND_CHAR_WIDTH as CHAR_W, LEGEND_LEFT_PAD as TOOLTIP_ROW_LEFT_PAD,
    LEGEND_PADDING as TICKER_LEGEND_PADDING, LEGEND_ROW_HEIGHT as TICKER_LEGEND_ROW_H,
    LEGEND_TEXT_SIZE as TEXT_SIZE, LEGEND_TOP_PAD as PANEL_TITLE_TOP_PAD,
};
mod axes;
mod chrome;
pub mod dom_histogram;
pub mod drawing;
mod footprint;
mod footprint_reads;
mod goldflow_bias;
mod goldflow_ob;
mod goldflow_profiles;
mod interaction;
mod labels;
mod layout;
mod liquidation_map;
mod mtf_divergence;
pub mod options_em;
mod order_flow;
mod overlay;
mod painting;
pub use painting::heavy_lately;
mod harmonic;
mod held;
mod day_range;
mod insight;
mod patterns;
mod presentation;
mod scene;
mod smc_zones;
pub mod studies;
pub mod sync;
mod wyckoff;

use axes::AxisInputs;

use iced::widget::canvas;
use scene::{
    BarUnitWindow, CursorInfo, IndicatorPanelScene, LegendTarget, PanelDomainState,
    PanelValueScale, PrimaryPercentScaleState, PrimaryScale, SceneBase, SceneCacheEntry, XViewport,
};

pub use chrome::{StudiesLegend, StudyLegendRow};

use crate::widget::chart::kline::chrome::PreparedPanelControls;
use crate::widget::chart::{PANEL_SPLITTER_HEIGHT, Y_AXIS_LABEL_LEFT_INSET};
use crate::{style, theme::ThemeState, window::PixelRatio};
use composition::{
    BarMode, ChartComposition, DEFAULT_MIN_PANEL_RATIO, HistogramMode, MarkKind, PanelId,
    PanelScaleMode, PanelValueId, PanelValuePrecision,
};
use data::UserTimezone;
use data::chart::Basis;
use data::chart::kline::composition;
use data::chart::kline::series::KlineSeries;
pub use data::chart::kline::viewport::PrimaryViewportState;
use data::chart::kline::{
    CandlestickConfig, DEFAULT_HORIZONTAL_SPACING_PX, FootprintConfig, KlineStudyId,
    LegendVisibility,
};
use data::chart::kline::{HorizontalWorld, IndicatorHost, IndicatorInstanceStore};
pub use data::chart::kline::{YUnit, YUnitRange};

use drawing::{
    DrawingMeasure, DrawingPointerInput, DrawingSnapshot, DrawingTool, DrawingView,
    KlineWidgetDrawingEvent, WidgetDrawingState,
};
use exchange::TickerInfo;
pub(super) use interaction::SceneActivity;
pub use interaction::SelectionDisposition;
use interaction::{
    DragAction, GestureSource, LayerContext, PointerMove, PressAction, ReleasedGesture,
    UserInteraction,
};
use layout::{KlinePanelKind, LayoutHitZone, PanelLayoutTree};
use painting::{
    CanvasLayer, CanvasLayers, LayerPlacement, PaintInputs, PixelGeometry, RenderRequest,
    RenderScheduler, ResolvedLayer,
};
pub use presentation::IndicatorPresentationStatus;
pub use presentation::{
    IndicatorPresentationContext, ResolvedIndicatorLayer, ResolvedIndicatorPresentation,
    ResolvedIndicatorStyleSlot, resolve_indicator_presentation_status,
};
use scene::{ChartCoordinates, CursorTarget, Scene, SceneCache, XAxis};
use studies::{
    LayerPaintPhase, LayerPointerInput, StudyObject, StudyObjectEvent, StudyObjectKey, StudyStates,
};

use iced::advanced::widget::tree::{self, Tree};
use iced::advanced::{self, Clipboard, Layout, Shell, Widget, layout as iced_layout, renderer};
use iced::theme::palette::Extended;
use iced::{
    Element, Event, Length, Point, Rectangle, Renderer, Size, Theme, Vector, keyboard, mouse,
    window,
};
use iced_core::renderer::Quad;
use std::{sync::Arc, time::Duration};

const Y_AXIS_GUTTER: f32 = 66.0;
const X_AXIS_HEIGHT: f32 = 24.0;
pub const MIN_FULL_CACHE_REFRESH_INTERVAL: Duration = Duration::from_micros(33_333);

#[derive(Clone, Copy)]
pub(crate) struct LivePriceTiming {
    pub(crate) trade: exchange::UnixMs,
    pub(crate) price: exchange::unit::price::Price,
    pub(crate) applied: std::time::Instant,
    pub(crate) aggregate_id: u64,
}

pub(crate) fn profile_live_price() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("VAYNEX_PROFILE_LIVE_PRICE").is_some())
}

/// The submission order used by [`KlineWidget::draw`]; Iced may merge compatible layers.
///
/// # Note
///
/// Keep plot, widget, and legend passes separate because `iced_wgpu` renders
/// quads before meshes and text within each renderer layer.
const PAINT_ORDER: [PaintStep; 21] = [
    PaintStep::Canvas(CanvasLayer::PlotUnderlay),
    PaintStep::Canvas(CanvasLayer::StudyUnderlay),
    PaintStep::Canvas(CanvasLayer::SeriesPlots),
    PaintStep::Canvas(CanvasLayer::LivePriceLine),
    PaintStep::Canvas(CanvasLayer::SavedDrawings),
    PaintStep::Canvas(CanvasLayer::PriceBars),
    PaintStep::Canvas(CanvasLayer::Notes),
    PaintStep::Canvas(CanvasLayer::YAxisLabels),
    PaintStep::Canvas(CanvasLayer::XAxisLabels),
    PaintStep::Canvas(CanvasLayer::MarketOverlay),
    PaintStep::Canvas(CanvasLayer::Overlay),
    PaintStep::Canvas(CanvasLayer::DrawingsInFront),
    PaintStep::Canvas(CanvasLayer::SelectionMarquee),
    PaintStep::AxisBadges,
    PaintStep::StudyChrome,
    PaintStep::Legends,
    PaintStep::Canvas(CanvasLayer::ReplayEntries),
    PaintStep::ChartSeparators,
    PaintStep::PanelControls,
    PaintStep::LivePriceBadge,
    PaintStep::CursorPriceBadge,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PaintStep {
    /// Time and drawing readouts above the selection marquee.
    AxisBadges,
    /// The live price and timer sit above indicator and drawing tags.
    LivePriceBadge,
    /// The price under the crosshair has priority on the right axis.
    CursorPriceBadge,
    /// Ticker, footprint, study, and indicator legend rows, including their actions.
    Legends,
    /// Panel splitters and the plot's axis boundaries.
    ChartSeparators,
    /// Panel move/close buttons and the primary autoscale/scale-mode buttons.
    PanelControls,
    /// Study-specific controls and markers, such as TPO merge/reset and handles.
    StudyChrome,
    Canvas(CanvasLayer),
}

struct MarqueeGesture {
    panel_index: usize,
    start: Point,
    current: Point,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct GutterCacheKey {
    version: u64,
    width: f32,
    height: f32,
    panel_count: usize,
}

struct State {
    layers: CanvasLayers,
    scheduler: RenderScheduler,
    axis_badge_inputs: Option<overlay::AxisBadgeInputs>,
    axis_badges: Option<overlay::ResolvedAxisBadges>,
    price_scene: Option<(exchange::Ticker, Scene)>,
    fast_price_badge: Option<chrome::PreparedChrome>,
    fast_price_key: Option<(exchange::unit::price::Price, bool, u64)>,
    live_price_timing: Option<LivePriceTiming>,
    last_drawn_trade: std::cell::Cell<Option<std::time::Instant>>,
    last_live_price_log: std::cell::Cell<Option<std::time::Instant>>,
    panel_controls: Option<chrome::PreparedPanelControls>,
    study_chrome: Option<chrome::PreparedChrome>,
    legends: Option<chrome::PreparedChrome>,
    scene_cache: SceneCache,
    interaction: UserInteraction,
    /// Where this chart's Pine tables take a click.
    places: painting::pine::ChartPlaces,
    study_objects: StudyStates,
    drawing: WidgetDrawingState,
    y_axis_gutter_width: f32,
    gutter_cache_key: Option<GutterCacheKey>,
    /// Indicator levels painted in the last plot paint, tagged on the price axis.
    indicator_level_tags: Vec<(f64, iced::Color)>,
    /// Level labels of the last plot paint, laid out together in the overlay.
    level_labels: Vec<painting::marks::LevelLabelOut>,
    /// The names and mouse-overs the plot layers asked for, and the boxes of the labels they
    /// painted themselves; placed in the overlay with the others.
    names: (Vec<labels::Request>, Vec<labels::Tip>),
    label_slots: Vec<Rectangle>,
    /// Lines and texts of the drawings (below the candles, notes above).
    drawn_marks: [Vec<painting::DrawnMark>; 2],
    /// The boxes of the labels in the current Overlay.
    label_boxes: Vec<Rectangle>,
    /// The boxes the footprint wrote over and under its bars.
    bar_boxes: Vec<Rectangle>,
    /// Order Flow's marks, for its panel and mouse-over.
    order_flow_marks: order_flow::Marks,
    /// Every mouse-over of the last overlay paint.
    tips: Vec<labels::Tip>,
    dom_hover: Option<dom_histogram::DomHover>,
    /// The mouse was last seen over this chart (keyboard shortcuts: Windows hides the cursor
    /// position from the key after Alt).
    pointer_inside: bool,
    /// The shared crosshair version this chart last drew (sync::version).
    sync_seen: u64,
    /// Zoom to area: the box being dragged (widget coordinates, start and end).
    zoom_box: Option<(Point, Point)>,
    /// A Bar Replay position's stop (true) / target being dragged: (position id, stop).
    replay_drag: Option<(u32, bool)>,
    /// Bar Replay: the waiting order whose line is being dragged.
    replay_order_drag: Option<u32>,
    footprint_pin: Option<footprint::FootprintPin>,
    footprint_hints: Vec<footprint::BehaviorHint>,
    /// The Order Flow summary panel's size button, where it was last painted.
    order_flow_button: Option<iced::Rectangle>,
    /// The Options Insight panel's heading.
    insight_heading: Option<iced::Rectangle>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            layers: CanvasLayers::default(),
            scheduler: RenderScheduler::default(),
            axis_badge_inputs: None,
            axis_badges: None,
            price_scene: None,
            fast_price_badge: None,
            fast_price_key: None,
            live_price_timing: None,
            last_drawn_trade: std::cell::Cell::new(None),
            last_live_price_log: std::cell::Cell::new(None),
            panel_controls: None,
            study_chrome: None,
            legends: None,
            interaction: UserInteraction::default(),
            places: painting::pine::ChartPlaces::default(),
            zoom_box: None,
            replay_drag: None,
            replay_order_drag: None,
            footprint_pin: None,
            footprint_hints: Vec::new(),
            study_objects: StudyStates::default(),
            drawing: WidgetDrawingState::default(),
            y_axis_gutter_width: Y_AXIS_GUTTER,
            gutter_cache_key: None,
            scene_cache: SceneCache::default(),
            indicator_level_tags: Vec::new(),
            pointer_inside: false,
            sync_seen: 0,
            order_flow_button: None,
            insight_heading: None,
            level_labels: Vec::new(),
            names: Default::default(),
            label_slots: Vec::new(),
            drawn_marks: Default::default(),
            label_boxes: Vec::new(),
            bar_boxes: Vec::new(),
            order_flow_marks: Default::default(),
            tips: Vec::new(),
            dom_hover: None,
        }
    }
}

impl State {
    fn marquee(&self) -> Option<MarqueeGesture> {
        let DragAction::Marquee { panel_index, .. } = self.interaction.drag_action()? else {
            return None;
        };
        let motion = self.interaction.motion()?;
        Some(MarqueeGesture {
            panel_index,
            start: motion.origin,
            current: motion.current,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PanelInteraction {
    YViewportChanged {
        panel_id: PanelId,
        range: YUnitRange,
    },
    YViewportReset {
        panel_id: PanelId,
    },
    SplitChanged {
        index: usize,
        split: f32,
    },
    MoveUp {
        index: usize,
    },
    MoveDown {
        index: usize,
    },
    Close {
        index: usize,
    },
}

#[derive(Debug, Clone)]
pub enum KlineWidgetEvent {
    /// A Bar Replay position's stop (or target) dragged to a price.
    /// Bar Replay: a key (Shift + arrows, Shift + B / S).
    ReplayHotkey(ReplayHotkey),
    /// Bar Replay: a closed trade's box clicked (None: clicked off every box).
    ReplaySelectTrade(Option<usize>),
    /// Bar Replay: the ✕ in a closed trade's box clicked (the trade is removed).
    ReplayDeleteTrade(usize),
    /// Bar Replay: a waiting order's line dragged to this price.
    ReplayOrderDragged {
        id: u32,
        price: f64,
    },
    ReplayLevelDragged {
        id: u32,
        stop: bool,
        price: f64,
    },
    UndoRequested,
    RedoRequested,
    EscapePressed,
    PrimaryScaleInversionRequested,
    HorizontalWorldChanged(HorizontalWorld),
    HorizontalOffsetChanged(f32),
    PlotWidthChanged(f32),
    PrimaryAutoscaleDisabled,
    PrimaryAutoscaleToggled,
    PrimaryScaleModeCycleRequested,
    PanelInteraction(PanelInteraction),
    Drawing(KlineWidgetDrawingEvent),
    Study(StudyObjectEvent),
    StudySettings(KlineStudyId),
    StudyVisibilityToggled(KlineStudyId),
    StudyRemove(KlineStudyId),
    StudiesVisibilityToggled,
    StudiesExpansionToggled,
    StudiesRemove,
    TickerSettings(TickerInfo),
    FootprintSettings,
    TickerRemove(TickerInfo),
    TickerVisibilityToggled(TickerInfo),
    FootprintsVisibilityToggled,
    IndicatorSettings(PanelValueId),
    IndicatorVisibilityToggled(PanelValueId),
    IndicatorRemove(PanelValueId),
    XAxisDoubleClick,
    DeletePressed,
    /// TradingView's drawing shortcuts (Alt + T / H / J / V / C / F / R / P).
    ToolShortcut(data::chart::kline::DrawingTool),
    /// Alt + 1..9: a favorite drawing tool by its place in the bar, from 0.
    FavoriteShortcut(usize),
    /// Ctrl + Alt + H: hide every drawing (or show them again), as in TradingView.
    ToggleHideDrawings,
    /// Ctrl+C / Ctrl+V / Ctrl+D on the chart: copy, paste, clone drawings.
    DrawingClipboard(DrawingClipboardKey),
    /// Right click on the chart, position relative to the chart widget, and what was under
    /// the cursor (a drawing right-clicked is selected first), and the price-chart point under
    /// the cursor ("Add alert at …"; None off the price chart).
    ContextMenuRequested(
        Point,
        ContextTarget,
        Option<data::chart::kline::drawing::DrawingAnchor>,
    ),
    /// Bar Replay: a position box's Place order button (long, entry, stop, target).
    ReplayPlaceOrder(bool, f64, f64, f64),
}

/// What a right click landed on: the chart's own menu, an indicator's or a drawing's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextTarget {
    Chart,
    /// An indicator's legend row.
    Indicator(PanelValueId),
    /// A drawing (now the selected one).
    Drawing,
}

impl From<KlineWidgetDrawingEvent> for KlineWidgetEvent {
    fn from(event: KlineWidgetDrawingEvent) -> Self {
        Self::Drawing(event)
    }
}

pub struct KlineWidget<'a> {
    series: &'a [KlineSeries],
    indicator_host: &'a IndicatorHost,
    composition: &'a ChartComposition,
    indicator_instances: &'a IndicatorInstanceStore,
    drawing_snapshot: DrawingSnapshot<'a>,
    study_objects: studies::StudyObjects<'a>,
    study_legend: Option<chrome::StudiesLegend>,
    legend_visibility: LegendVisibility,
    candlestick: CandlestickConfig,
    footprint: FootprintConfig,
    readability: data::chart::kline::ChartReadability,
    trade_data_enabled: bool,
    oi_walls: Option<std::sync::Arc<crate::oi_zones::Walls>>,
    dom_book: Option<&'a dom_histogram::DomBook>,
    alert_levels: Vec<f64>,
    level_tags: Vec<LevelTag>,
    basis: Basis,
    horizontal_world: HorizontalWorld,
    known_plot_width: Option<f32>,
    autoscale_plot_width_offset: f32,
    pixel_ratio: PixelRatio,
    primary_viewport: PrimaryViewportState,
    primary_scale_inverted: bool,
    indicator_y_ranges: &'a [(PanelId, YUnitRange)],
    indicator_presentation: IndicatorPresentationContext,
    timezone: UserTimezone,
    version: u64,
    live_price_timing: Option<LivePriceTiming>,
    fast_price: bool,
    theme: &'a ThemeState,
    should_capture_escape: bool,
}

impl<'a> KlineWidget<'a> {
    pub fn new(
        series: &'a [KlineSeries],
        indicator_host: &'a IndicatorHost,
        basis: Basis,
        composition: &'a ChartComposition,
        indicator_instances: &'a IndicatorInstanceStore,
        indicator_presentation: IndicatorPresentationContext,
        theme: &'a ThemeState,
    ) -> Self {
        Self {
            series,
            indicator_host,
            composition,
            indicator_instances,
            drawing_snapshot: DrawingSnapshot::new(
                DrawingTool::Cursor,
                false,
                &[],
                &[],
                None,
                None,
            ),
            study_objects: studies::StudyObjects::default(),
            study_legend: None,
            legend_visibility: LegendVisibility::default(),
            candlestick: CandlestickConfig::default(),
            footprint: FootprintConfig::default(),
            readability: Default::default(),
            trade_data_enabled: false,
            oi_walls: None,
            dom_book: None,
            alert_levels: Vec::new(),
            level_tags: Vec::new(),
            basis,
            horizontal_world: HorizontalWorld::new(DEFAULT_HORIZONTAL_SPACING_PX, 0.0),
            known_plot_width: None,
            autoscale_plot_width_offset: 0.0,
            pixel_ratio: PixelRatio::default(),
            primary_viewport: PrimaryViewportState::Auto,
            primary_scale_inverted: false,
            indicator_y_ranges: &[],
            indicator_presentation,
            timezone: UserTimezone::Utc,
            version: 0,
            live_price_timing: None,
            fast_price: false,
            theme,
            should_capture_escape: false,
        }
    }

    pub fn with_study_legend(mut self, legend: chrome::StudiesLegend) -> Self {
        self.study_legend = Some(legend);
        self
    }

    pub fn with_drawing_snapshot(mut self, drawing_snapshot: DrawingSnapshot<'a>) -> Self {
        self.drawing_snapshot = drawing_snapshot;
        self
    }

    pub fn with_legend_visibility(mut self, visibility: LegendVisibility) -> Self {
        self.legend_visibility = visibility;
        self
    }

    pub fn with_candlestick_config(mut self, config: CandlestickConfig) -> Self {
        self.candlestick = config;
        self
    }

    pub fn with_footprint_config(mut self, config: FootprintConfig) -> Self {
        self.footprint = config;
        self
    }

    pub fn with_readability(mut self, readability: data::chart::kline::ChartReadability) -> Self {
        self.readability = readability;
        self
    }

    pub fn with_level_tags(mut self, tags: Vec<LevelTag>) -> Self {
        self.level_tags = tags;
        self
    }

    pub fn with_alert_levels(mut self, levels: Vec<f64>) -> Self {
        self.alert_levels = levels;
        self
    }

    pub fn with_oi_walls(mut self, walls: Option<std::sync::Arc<crate::oi_zones::Walls>>) -> Self {
        self.oi_walls = walls;
        self
    }

    pub fn with_dom_book(mut self, book: Option<&'a dom_histogram::DomBook>) -> Self {
        self.dom_book = book;
        self
    }

    pub fn with_trade_data_enabled(mut self, enabled: bool) -> Self {
        self.trade_data_enabled = enabled;
        self
    }

    pub fn with_coordinate_state(
        mut self,
        horizontal_world: HorizontalWorld,
        pixel_ratio: PixelRatio,
    ) -> Self {
        self.horizontal_world = horizontal_world;
        self.pixel_ratio = pixel_ratio;
        self
    }

    pub fn with_primary_viewport(mut self, viewport: PrimaryViewportState) -> Self {
        self.primary_viewport = viewport;
        self
    }

    pub fn with_primary_scale_inverted(mut self, inverted: bool) -> Self {
        self.primary_scale_inverted = inverted;
        self
    }

    pub fn with_known_plot_width(mut self, plot_width: Option<f32>) -> Self {
        self.known_plot_width = plot_width;
        self
    }

    pub fn with_autoscale_plot_width_offset(mut self, offset: f32) -> Self {
        self.autoscale_plot_width_offset = if offset.is_finite() {
            offset.max(0.0)
        } else {
            0.0
        };
        self
    }

    pub fn with_indicator_ranges(mut self, ranges: &'a [(PanelId, YUnitRange)]) -> Self {
        self.indicator_y_ranges = ranges;
        self
    }

    pub fn with_timezone(mut self, tz: UserTimezone) -> Self {
        self.timezone = tz;
        self
    }

    fn indicator_is_unavailable(&self, value_id: Option<PanelValueId>) -> bool {
        self.indicators().indicator_is_unavailable(value_id)
    }

    pub fn with_version(mut self, rev: u64) -> Self {
        self.version = rev;
        self
    }

    pub(crate) fn with_live_price_timing(mut self, timing: Option<LivePriceTiming>) -> Self {
        self.live_price_timing = timing;
        self
    }

    pub(crate) fn with_fast_price(mut self, live: bool) -> Self {
        self.fast_price = live;
        self
    }

    pub fn with_should_capture_escape(mut self, should_capture_escape: bool) -> Self {
        self.should_capture_escape = should_capture_escape;
        self
    }

    fn plot_renderer(&self) -> painting::plot::PlotRenderer<'_> {
        painting::plot::PlotRenderer {
            coordinates: self.coordinates(),
            indicators: self.indicators(),
            footprints: footprint::FootprintRenderer {
                text_readability: self.readability.footprint,
                series: self.series,
                candlestick: &self.candlestick,
                footprint: &self.footprint,
            },
            study_objects: &self.study_objects,
            trade_data_enabled: self.trade_data_enabled,
        }
    }

    fn overlay_view<'b>(&'b self, scene: &'b Scene) -> overlay::OverlayView<'b> {
        overlay::OverlayView {
            point_figure_close_source: matches!(
                self.basis,
                Basis::Event(data::aggr::EventBars::PointAndFigure { .. })
            ) && self
                .candlestick
                .point_figure_source
                .timeframe()
                .is_some(),
            coordinates: self.coordinates(),
            indicators: self.indicators(),
            drawing: self.drawing_view(scene),
            price_readability: self.readability.price,
        }
    }

    fn legend_view(&self) -> chrome::legend::LegendView<'_> {
        chrome::legend::LegendView {
            coordinates: self.coordinates(),
            indicators: self.indicators(),
            candlestick: &self.candlestick,
            footprint: &self.footprint,
            study_legend: self.study_legend.as_ref(),
            legend_visibility: self.legend_visibility,
        }
    }

    fn indicators(&self) -> presentation::IndicatorView<'_> {
        presentation::IndicatorView {
            series: self.series,
            composition: self.composition,
            host: self.indicator_host,
            instances: self.indicator_instances,
            presentation: &self.indicator_presentation,
        }
    }

    fn coordinates(&self) -> ChartCoordinates<'_> {
        ChartCoordinates {
            series: self.series,
            composition: self.composition,
            basis: self.basis,
            timezone: self.timezone,
        }
    }

    fn axes<'b>(&'b self, scene: &'b Scene) -> axes::AxisView<'b> {
        axes::AxisView {
            scene,
            coordinates: self.coordinates(),
            indicators: self.indicators(),
            readability: self.readability,
        }
    }

    fn navigation(&self) -> interaction::navigation::NavigationView<'_> {
        interaction::navigation::NavigationView {
            viewports: self.viewports(),
            horizontal_world: self.horizontal_world,
        }
    }

    /// Zoom into the box between `a` and `b` (widget coordinates): its bars fill the width and
    /// its prices the height (the price scale leaves autoscale).
    fn apply_zoom_box<M: From<KlineWidgetEvent>>(
        &self,
        scene: &Scene,
        a: Point,
        b: Point,
        shell: &mut advanced::Shell<'_, M>,
    ) {
        if (a.x - b.x).abs() < 6.0 || (a.y - b.y).abs() < 6.0 {
            return;
        }
        let plot_x = scene.layout.regions.plot.x;
        let width = scene.x_axis_plot_width().max(1.0);
        let world = self.horizontal_world.zoom_to_span(
            scene.effective_right_x_unit(),
            a.x - plot_x,
            b.x - plot_x,
            width,
            width,
        );
        shell.publish(M::from(KlineWidgetEvent::HorizontalWorldChanged(world)));
        let LayoutHitZone::PanelPlot(index) = scene.layout.hit_test(a) else {
            return;
        };
        let viewports = self.viewports();
        let found = viewports.primary_range_for_box(scene, index, a.y, b.y);
        log::debug!(
            "zoom to area: x {:.0}-{:.0}, y {:.0}-{:.0}, panel {index}, range {}",
            a.x,
            b.x,
            a.y,
            b.y,
            found.is_some()
        );
        if let Some(range) = found
            && let Some(panel_id) = viewports.coordinates.panel_id(index)
        {
            shell.publish(M::from(KlineWidgetEvent::PrimaryAutoscaleDisabled));
            shell.publish(M::from(KlineWidgetEvent::PanelInteraction(
                PanelInteraction::YViewportChanged { panel_id, range },
            )));
        }
    }

    fn viewports(&self) -> scene::viewport::PanelViewportView<'_> {
        scene::viewport::PanelViewportView {
            coordinates: self.coordinates(),
            pixel_ratio: self.pixel_ratio,
            primary_viewport: self.primary_viewport,
            indicator_y_ranges: self.indicator_y_ranges,
        }
    }

    fn layer_context<'b>(
        &'b self,
        scene: &'b Scene,
        position: Option<Point>,
        modifiers: keyboard::Modifiers,
    ) -> LayerContext<'b> {
        LayerContext {
            scene,
            coordinates: self.coordinates(),
            position,
            modifiers,
        }
    }

    fn prepare_render_inputs(
        &self,
        state: &mut State,
        scene: Option<&Scene>,
        bounds: Rectangle,
        request: RenderRequest,
        utc_ms: u64,
    ) {
        if request == RenderRequest::None {
            state.axis_badges = state
                .axis_badge_inputs
                .as_ref()
                .map(|prepared| prepared.resolve(utc_ms));
            self.prepare_fast_price(state, bounds, utc_ms);
            return;
        }
        state.fast_price_badge = None;
        state.fast_price_key = None;
        state.places.enter();
        if request == RenderRequest::All {
            state.places.clear();
        }
        let Some(scene) = scene else {
            let root_origin = bounds.position();
            for (layer, cache) in &mut state.layers {
                if request == RenderRequest::All || layer.is_interaction() {
                    cache.prepare(ResolvedLayer {
                        root_origin,
                        placement: LayerPlacement::Widget(bounds.size()),
                        pixel_ratio: self.pixel_ratio,
                        inputs: PaintInputs::default(),
                    });
                }
            }
            state.axis_badge_inputs = None;
            state.axis_badges = None;
            state.price_scene = None;
            state.live_price_timing = None;
            state.panel_controls = None;
            state.study_chrome = None;
            state.legends = None;
            state.dom_hover = None;
            return;
        };
        let palette = self.theme.current().extended_palette();
        painting::set_light(!palette.is_dark);

        state.panel_controls = Some(PreparedPanelControls::new(
            scene,
            bounds,
            palette,
            self.primary_viewport.is_auto(),
        ));

        let generated_accents = self.theme.accents();
        let accents = generated_accents.as_array();

        let root_origin = Point::new(bounds.x, bounds.y);
        let root_pixels = PixelGeometry::new(self.pixel_ratio, root_origin);
        let drawing_magnet = self.drawing_magnet_enabled(state.interaction.modifiers());

        let mut legends = chrome::PreparedChrome::new(bounds);
        self.legend_view()
            .fill_legends(&mut legends, scene, palette, accents);
        state.legends = Some(legends);
        let mut study_chrome = chrome::PreparedChrome::new(bounds);
        self.study_objects.prepare_controls(
            self.layer_context(scene, None, state.interaction.modifiers()),
            &state.study_objects,
            &mut study_chrome,
            palette,
            root_pixels,
        );
        state.study_chrome = Some(study_chrome);

        let prepared = self.overlay_view(scene).axis_badge_inputs(
            scene,
            bounds,
            palette,
            drawing_magnet,
            root_pixels,
        );
        state.axis_badges = Some(prepared.resolve(utc_ms));
        state.axis_badge_inputs = Some(prepared);
        state.live_price_timing = self.matching_live_price_timing();
        if request == RenderRequest::All
            && self.fast_price
            && let Some(point) = self.series.first().and_then(|base| base.latest_point())
        {
            let bar = point.kline;
            state.fast_price_key = Some((bar.close, bar.close >= bar.open, utc_ms / 1000));
        }

        for step in PAINT_ORDER {
            let PaintStep::Canvas(layer) = step else {
                continue;
            };
            if request != RenderRequest::All
                && !(request == RenderRequest::Interaction && layer.is_interaction())
            {
                continue;
            }
            if layer == CanvasLayer::LivePriceLine && self.fast_price {
                self.prepare_live_price_line(&mut state.layers, scene, bounds, palette);
                continue;
            }
            let placement = match layer {
                CanvasLayer::PlotUnderlay
                | CanvasLayer::StudyUnderlay
                | CanvasLayer::SeriesPlots
                | CanvasLayer::PriceBars => LayerPlacement::Plot(scene.plot_rect()),
                CanvasLayer::YAxisLabels => LayerPlacement::Axis(scene.layout.regions.y_axis),
                CanvasLayer::XAxisLabels => LayerPlacement::Axis(scene.layout.regions.x_axis),
                _ => LayerPlacement::Widget(bounds.size()),
            };
            let origin = placement.origin();
            let pixels = PixelGeometry::new(
                self.pixel_ratio,
                Point::new(bounds.x + origin.x, bounds.y + origin.y),
            );
            let mut inputs = PaintInputs::default();
            // the indicators at the indicator opacity; the candles (PriceBars) at full strength
            painting::set_dim(matches!(
                layer,
                CanvasLayer::PlotUnderlay | CanvasLayer::StudyUnderlay | CanvasLayer::SeriesPlots
            ));
            match layer {
                CanvasLayer::PlotUnderlay
                | CanvasLayer::StudyUnderlay
                | CanvasLayer::SeriesPlots
                | CanvasLayer::PriceBars => {
                    // indicator levels tag the price axis; collected from every plot layer
                    if layer == CanvasLayer::PlotUnderlay {
                        state.indicator_level_tags.clear();
                        state.level_labels.clear();
                        state.names = Default::default();
                        let _ = labels::take();
                        painting::marks::LEVEL_LABELS.with(|list| list.borrow_mut().clear());
                        painting::marks::clear_label_slots();
                        if sync::grid_visible() {
                            self.paint_grid(&mut inputs, scene, pixels);
                        }
                        self.paint_liquidation_map(&mut inputs, scene);
                        self.paint_goldflow_profiles(&mut inputs, scene);
                        self.paint_sessions(&mut inputs, scene);
                        self.paint_killzones(&mut inputs, scene);
                        // OI zones, strikes and their labels sit under the candles
                        self.paint_gamma_zones(&mut inputs, scene);
                        self.paint_oi_walls(&mut inputs, scene, palette);
                    }
                    painting::marks::LEVEL_TAGS.with(|tags| tags.borrow_mut().clear());
                    if layer == CanvasLayer::PriceBars {
                        footprint::BEHAVIOR_HINTS.with(|hints| hints.borrow_mut().clear());
                        footprint::BAR_BOXES.with(|boxes| boxes.borrow_mut().clear());
                    }
                    // Order Flow's lines and dots go behind the candles
                    let footprint = self.trade_data_enabled && self.footprint.visible;
                    if layer == CanvasLayer::SeriesPlots && !footprint {
                        state.order_flow_marks = self.paint_order_flow_marks(&mut inputs, scene);
                    }
                    self.plot_renderer().paint(
                        &mut inputs,
                        scene,
                        &state.study_objects,
                        palette,
                        accents,
                        pixels,
                        layer,
                    );
                    if layer == CanvasLayer::PriceBars {
                        // (over the footprint's cells, which would hide them)
                        if footprint {
                            painting::set_dim(true);
                            state.order_flow_marks =
                                self.paint_order_flow_marks(&mut inputs, scene);
                            painting::set_dim(false);
                        }
                        state.footprint_hints = footprint::BEHAVIOR_HINTS
                            .with(|hints| std::mem::take(&mut *hints.borrow_mut()));
                        state.bar_boxes = footprint::BAR_BOXES
                            .with(|boxes| std::mem::take(&mut *boxes.borrow_mut()));
                    }
                    state.indicator_level_tags.extend(
                        painting::marks::LEVEL_TAGS
                            .with(|tags| std::mem::take(&mut *tags.borrow_mut())),
                    );
                    if layer == CanvasLayer::SeriesPlots {
                        self.fill_panel_titles(&mut inputs, scene, palette);
                        if !self.fast_price {
                            self.overlay_view(scene).paint_last_price_line(
                                &mut inputs,
                                scene,
                                palette,
                            );
                        }
                        self.paint_expected_move(&mut inputs, scene, palette);
                        self.paint_gex_profile(&mut inputs, scene, palette);
                        self.paint_flow_marks(&mut inputs, scene, palette);
                        self.paint_spot_perp_cvd(&mut inputs, scene, palette);
                        self.paint_market_delta(&mut inputs, scene, palette);
                        self.paint_period_profiles(&mut inputs, scene, palette);
                        self.paint_low_volume_nodes(&mut inputs, scene);
                        self.paint_mtf_divergence(&mut inputs, scene);
                        self.paint_replay_marks(&mut inputs, scene);
                        self.paint_liquidity_and_breakers(&mut inputs, scene);
                        self.paint_dom_levels(&mut inputs, scene, palette);
                        let ob_tags = self.paint_order_blocks(&mut inputs, scene);
                        state.indicator_level_tags.extend(ob_tags);
                        let untouched_tags = self.paint_untouched_levels(&mut inputs, scene);
                        state.indicator_level_tags.extend(untouched_tags);
                        if sync::events_visible() {
                            self.paint_calendar_events(&mut inputs, scene, palette);
                        }
                        let pattern_tags = self.paint_patterns(&mut inputs, scene);
                        state.indicator_level_tags.extend(pattern_tags);
                        self.paint_alert_levels(&mut inputs, scene);
                    }
                    state.level_labels.extend(
                        painting::marks::LEVEL_LABELS
                            .with(|list| std::mem::take(&mut *list.borrow_mut())),
                    );
                    let (names, tips) = labels::take();
                    state.names.0.extend(names);
                    state.names.1.extend(tips);
                    state.label_slots = painting::marks::label_slots();
                }
                CanvasLayer::SavedDrawings | CanvasLayer::Notes => {
                    let notes = layer == CanvasLayer::Notes;
                    self.drawing_view_at(scene, None, state.interaction.modifiers())
                        .fill_drawing_objects(&mut inputs, palette, accents, pixels, notes);
                    state.drawn_marks[usize::from(notes)] = inputs.drawn_marks();
                }
                CanvasLayer::DrawingsInFront => {
                    for marks in &state.drawn_marks {
                        inputs.drawings_in_front(marks, &state.label_boxes);
                    }
                }
                CanvasLayer::YAxisLabels => self.fill_y_axis_labels(
                    &mut inputs,
                    scene,
                    state
                        .scene_cache
                        .get(self.version)
                        .map(|entry| &entry.y_axis_labels),
                    palette,
                ),
                CanvasLayer::XAxisLabels => {
                    self.axes(scene)
                        .x_labels(pixels)
                        .paint(&mut inputs, palette, &[])
                }
                CanvasLayer::MarketOverlay => {
                    painting::set_dim(true);
                    self.paint_volume_bubbles(&mut inputs, scene);
                    painting::set_dim(true);
                    state.dom_hover = self.paint_dom_book(&mut inputs, scene, palette);
                }
                CanvasLayer::Overlay => {
                    if let Some(dom) = &state.dom_hover {
                        self.paint_dom_hover(&mut inputs, scene, dom);
                    }
                    // the order flow panel is solid: marks behind a see-through panel printed
                    // through its text
                    painting::set_dim(false);
                    let _ = labels::take();
                    painting::marks::LEVEL_LABELS.with(|list| list.borrow_mut().clear());
                    let order_flow = self.paint_order_flow_summary(
                        &mut inputs,
                        scene,
                        &state.order_flow_marks,
                    );
                    state.order_flow_button = order_flow.map(|o| o.0);
                    self.paint_insight_marks(&mut inputs, scene, palette);
                    state.insight_heading =
                        self.paint_options_insight(&mut inputs, scene, palette);
                    let plot = *scene.primary_plot();
                    let floor = state.insight_heading.map_or_else(
                        || plot.y + plot.height - self.insight_lift(plot),
                        |heading| heading.y - 4.0,
                    );
                    self.paint_day_range(&mut inputs, scene, palette, floor);
                    painting::set_dim(true);
                    self.paint_trend_bias(&mut inputs, scene);
                    painting::set_dim(false);
                    // every label of the chart in one place: the level column first, then the
                    // names on the candles around it
                    let plot = *scene.primary_plot();
                    let mut levels = state.level_labels.clone();
                    levels.extend(
                        painting::marks::LEVEL_LABELS
                            .with(|list| std::mem::take(&mut *list.borrow_mut())),
                    );
                    let mut room = self.label_room(scene, plot);
                    let candles_end = self.newest_candle_end(scene).unwrap_or(plot.x);
                    let mut boxes = painting::marks::layout_level_labels(
                        &mut inputs,
                        plot,
                        candles_end,
                        &state.label_slots,
                        levels,
                    );
                    for rect in &boxes {
                        room.take(*rect);
                    }
                    for rect in chrome::legend::footprint_summary_legend_rects(scene)
                        .into_iter()
                        .chain(state.label_slots.iter().copied())
                        .chain(state.bar_boxes.iter().copied())
                        .chain(order_flow.map(|o| o.1))
                    {
                        room.take(rect);
                    }
                    let (mut names, mut tips) = labels::take();
                    names.extend(state.names.0.iter().cloned());
                    // past the footprint's own boxes, which stand next to the bars
                    if !state.bar_boxes.is_empty() {
                        for name in &mut names {
                            name.reach += 34.0;
                        }
                    }
                    tips.extend(state.names.1.iter().cloned());
                    boxes.extend(labels::paint(&mut inputs, plot, &mut room, names));
                    state.label_boxes = boxes;
                    state.tips = tips;
                    self.paint_level_tags(&mut inputs, scene, &state.indicator_level_tags);
                    self.overlay_view(scene).paint(
                        &mut inputs,
                        scene,
                        palette,
                        accents,
                        root_pixels,
                        drawing_magnet,
                    );
                    self.study_objects.paint(
                        LayerPaintPhase::Overlay,
                        self.layer_context(scene, None, state.interaction.modifiers()),
                        &state.study_objects,
                        &mut inputs,
                        palette,
                        accents,
                        root_pixels,
                    );
                    if self.drawing_snapshot.has_state() {
                        self.drawing_view_at(scene, None, state.interaction.modifiers())
                            .fill_drawing_interaction(&mut inputs, palette, accents, root_pixels);
                    }
                }
                CanvasLayer::SelectionMarquee => {
                    // mouse-overs above everything: text painted in the Overlay layer (level
                    // labels, Pine tables) would print through them there, text being drawn
                    // after shapes
                    self.overlay_view(scene).fill_pine_tooltip(
                        &mut inputs,
                        scene,
                        palette,
                        accents,
                        root_pixels,
                    );
                    if self.trade_data_enabled
                        && self.footprint.visible
                        && (state.footprint_pin.is_some()
                            || !footprint::paint_behavior_hint(
                                &mut inputs,
                                scene,
                                &state.footprint_hints,
                            ))
                    {
                        footprint::FootprintRenderer {
                            text_readability: self.readability.footprint,
                            series: self.series,
                            candlestick: &self.candlestick,
                            footprint: &self.footprint,
                        }
                        .fill_footprint_hover(
                            &mut inputs,
                            scene,
                            state.footprint_pin.as_ref(),
                        );
                    }
                    painting::set_dim(false);
                    let shown = scene
                        .interaction
                        .cursor
                        .map(|cursor| Point::new(cursor.x_plot, cursor.y_plot))
                        .or_else(labels::debug_cursor)
                        .is_some_and(|at| {
                            labels::paint_tip(&mut inputs, *scene.primary_plot(), at, &state.tips)
                        });
                    if !shown
                        && self
                            .instances_shown()
                            .any(|instance| instance.kind.as_str() == order_flow::ID)
                    {
                        let _full = painting::AlphaScope::new(1.0);
                        order_flow::paint_tooltip(&mut inputs, scene);
                    }
                    if let Some(marquee) = state.marquee()
                        && let Some(rect) = self.drawing_view(scene).clipped_marquee_rect(
                            marquee.panel_index,
                            marquee.start,
                            marquee.current,
                        )
                    {
                        drawing::fill_marquee_rectangle(&mut inputs, rect, palette);
                    }
                }
                CanvasLayer::ReplayEntries => {
                    self.paint_replay_entries(&mut inputs, scene, palette);
                }
                CanvasLayer::LivePriceLine => {}
            }
            state.layers[layer].prepare(ResolvedLayer {
                root_origin,
                placement,
                pixel_ratio: self.pixel_ratio,
                inputs,
            });
        }
    }

    fn matching_live_price_timing(&self) -> Option<LivePriceTiming> {
        self.live_price_timing.filter(|timing| {
            let (Basis::Time(interval), Some(base)) = (self.basis, self.series.first()) else {
                return false;
            };
            base.latest_point().is_some_and(|point| {
                point.kline.close == timing.price
                    && point.kline.time
                        == timing
                            .trade
                            .floor_to_in(interval, base.ticker_info.exchange().trading_day())
            })
        })
    }

    fn prepare_fast_price(&self, state: &mut State, bounds: Rectangle, utc_ms: u64) {
        if !self.fast_price {
            return;
        }
        let (Some((ticker, scene)), Some(inputs), Some(base)) = (
            state.price_scene.as_ref(),
            state.axis_badge_inputs.as_ref(),
            self.series.first(),
        ) else {
            return;
        };
        if base.ticker_info.ticker != *ticker {
            return;
        }
        let Some(point) = base.latest_point() else {
            return;
        };
        let bar = point.kline;
        let key = (bar.close, bar.close >= bar.open, utc_ms / 1000);
        if state.fast_price_key != Some(key) {
            let palette = self.theme.current().extended_palette();
            let timer = inputs.timer(utc_ms);
            let mut badge = chrome::PreparedChrome::new(bounds);
            let mut filter = drawing::AxisBadgeFilter::default();
            let overlay = self.overlay_view(scene);
            if let (Some(mut text), Some(timer)) = (
                overlay.fill_last_price_axis_badge(
                    &mut badge,
                    scene,
                    palette,
                    &mut filter,
                    timer.as_deref(),
                ),
                timer,
            ) {
                text.content = timer;
                badge.fill_text(text);
            }
            state.fast_price_badge = Some(badge);
            state.fast_price_key = Some(key);
            self.prepare_live_price_line(&mut state.layers, scene, bounds, palette);
        }
        state.live_price_timing = self.matching_live_price_timing();
    }

    fn prepare_live_price_line(
        &self,
        layers: &mut CanvasLayers,
        scene: &Scene,
        bounds: Rectangle,
        palette: &Extended,
    ) {
        let placement = LayerPlacement::Plot(scene.plot_rect());
        let mut inputs = PaintInputs::default();
        painting::set_dim(true);
        self.overlay_view(scene)
            .paint_last_price_line(&mut inputs, scene, palette);
        painting::set_dim(false);
        layers[CanvasLayer::LivePriceLine].prepare(ResolvedLayer {
            root_origin: bounds.position(),
            placement,
            pixel_ratio: self.pixel_ratio,
            inputs,
        });
    }
    fn drawing_view<'b>(&'b self, scene: &'b Scene) -> DrawingView<'b> {
        self.drawing_view_at(scene, None, keyboard::Modifiers::empty())
    }

    fn drawing_view_at<'b>(
        &'b self,
        scene: &'b Scene,
        position: Option<Point>,
        modifiers: keyboard::Modifiers,
    ) -> DrawingView<'b> {
        DrawingView::new(
            self.drawing_snapshot,
            self.layer_context(scene, position, modifiers),
            self.readability,
        )
    }

    fn begin_study_object_interaction<M>(
        &self,
        key: StudyObjectKey,
        scene: &Scene,
        position: Point,
        state: &mut State,
        shell: &mut Shell<'_, M>,
    ) -> bool
    where
        M: Clone + From<KlineWidgetEvent>,
    {
        let Some(effects) = self.study_objects.pointer(
            key,
            LayerPointerInput::Pressed,
            self.layer_context(scene, Some(position), state.interaction.modifiers()),
            &mut state.study_objects,
        ) else {
            return false;
        };
        let (_, gesture) = effects.apply(&mut state.scheduler, shell, |event| {
            M::from(KlineWidgetEvent::Study(event))
        });
        let Some(gesture) = gesture else { return false };
        state.interaction.begin_layer_gesture(
            gesture,
            GestureSource::Study(key),
            position,
            scene.layout.hit_test(position),
        )
    }

    fn begin_drawing_interaction<M>(
        &self,
        scene: &Scene,
        position: Point,
        state: &mut State,
        shell: &mut Shell<'_, M>,
    ) -> bool
    where
        M: Clone + From<KlineWidgetEvent>,
    {
        let view = self.drawing_view_at(scene, Some(position), state.interaction.modifiers());
        let Some(hit) = view.hit(position) else {
            return false;
        };
        let effects = view.begin(hit, &mut state.drawing);
        let (_, gesture) = effects.apply(&mut state.scheduler, shell, |event| {
            M::from(KlineWidgetEvent::Drawing(event))
        });
        let Some(gesture) = gesture else { return false };

        state.interaction.begin_layer_gesture(
            gesture,
            GestureSource::Drawing,
            position,
            scene.layout.hit_test(position),
        )
    }

    /// What is under a right click: an indicator's legend row, a drawing (selected now, like
    /// TradingView, so the menu acts on it) or the chart.
    fn context_target<M>(
        &self,
        state: &State,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        shell: &mut Shell<'_, M>,
    ) -> ContextTarget
    where
        M: Clone + From<KlineWidgetEvent>,
    {
        let Some(scene) = self.cached_scene(state, layout, cursor) else {
            return ContextTarget::Chart;
        };
        match scene.interaction.target {
            CursorTarget::Legend(LegendTarget::Indicator { row, .. }) => scene
                .chrome
                .indicator_legend
                .as_ref()
                .and_then(|legend| legend.rows.get(row))
                .map_or(ContextTarget::Chart, |row| {
                    ContextTarget::Indicator(row.value_id)
                }),
            CursorTarget::Drawing(hit) => {
                let (drawing::DrawingHit::Handle { id, .. } | drawing::DrawingHit::Body { id, .. }) =
                    hit;
                if !self.drawing_snapshot.selected_drawings.contains(&id) {
                    shell.publish(M::from(KlineWidgetEvent::from(
                        KlineWidgetDrawingEvent::Selected(Some(id)),
                    )));
                }
                ContextTarget::Drawing
            }
            _ => ContextTarget::Chart,
        }
    }

    /// The price chart's point under a right click (its y is the price, on the tick grid).
    fn price_anchor_at(
        &self,
        state: &State,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        position: Point,
    ) -> Option<data::chart::kline::drawing::DrawingAnchor> {
        let scene = self.cached_scene(state, layout, cursor)?;
        let LayoutHitZone::PanelPlot(index) = scene.layout.hit_test(position) else {
            return None;
        };
        if !matches!(
            scene.layout.panel(index)?.kind,
            KlinePanelKind::PrimaryChart
        ) {
            return None;
        }
        let panel_id = self.panel_id(index)?;
        self.drawing_view(&scene)
            .drawing_anchor_from_scene_point(panel_id, position)
    }

    fn is_command_modifier(modifiers: keyboard::Modifiers) -> bool {
        modifiers.intersects(keyboard::Modifiers::COMMAND)
    }

    /// An arrow key: the selected drawings moved `bars` sideways or `pixels` up / down (ten
    /// times that with Shift), as one drag (one undo step).
    fn nudge_events(
        &self,
        scene: &Scene,
        bars: i64,
        pixels: f32,
        shift: bool,
    ) -> Option<[KlineWidgetDrawingEvent; 3]> {
        let step = if shift { 10 } else { 1 };
        let snapshot = &self.drawing_snapshot;
        let drawing = snapshot.entities.iter().find(|drawing| {
            snapshot.selected_drawings.contains(&drawing.id) && drawing.visible && !drawing.locked
        })?;
        let panel_id = drawing.object.panel_id()?;
        let (from, to) =
            self.drawing_view(scene)
                .nudge_anchors(panel_id, bars * step, pixels * step as f32)?;
        let id = drawing.id;
        let target = data::chart::kline::drawing::DrawingDragTarget::Translate;
        Some([
            KlineWidgetDrawingEvent::DragStarted {
                id,
                target,
                operation: data::chart::kline::drawing::DrawingDragOperation::Move,
                anchor: from,
            },
            KlineWidgetDrawingEvent::DragMoved {
                id,
                target,
                anchor: to,
            },
            KlineWidgetDrawingEvent::DragFinished { id },
        ])
    }

    /// The draft's next point: held level / upright / at 45° (a square for boxes) against the
    /// last point placed while Shift is down, else on the cursor (or the magnet's price).
    fn draft_anchor(
        &self,
        scene: &Scene,
        panel_id: PanelId,
        cursor_pos: Point,
        modifiers: keyboard::Modifiers,
    ) -> Option<data::chart::kline::drawing::DrawingAnchor> {
        let view = self.drawing_view(scene);
        if self
            .drawing_snapshot
            .active_tool
            .points_kind()
            .is_some_and(|kind| kind.is_freehand())
        {
            return view.freehand_anchor(panel_id, cursor_pos);
        }
        if modifiers.shift()
            && let Some((origin, square)) = self
                .drawing_snapshot
                .drawing_draft
                .and_then(|draft| draft.shift_origin())
            && let Some(anchor) = view.shift_constrained_anchor(
                origin,
                cursor_pos,
                if square {
                    drawing::ShiftLock::Square
                } else {
                    drawing::ShiftLock::Angle
                },
            )
        {
            return Some(anchor);
        }
        view.drawing_draft_anchor_from_scene_point(
            panel_id,
            cursor_pos,
            self.drawing_magnet_enabled(modifiers),
        )
    }

    fn drawing_magnet_enabled(&self, modifiers: keyboard::Modifiers) -> bool {
        self.drawing_snapshot.active_tool.supports_magnet()
            && (self.drawing_snapshot.magnet_enabled != Self::is_command_modifier(modifiers))
    }

    fn apply_study_object_pointer<M>(
        &self,
        key: StudyObjectKey,
        input: LayerPointerInput,
        context: LayerContext<'_>,
        state: &mut State,
        shell: &mut Shell<'_, M>,
    ) -> bool
    where
        M: Clone + From<KlineWidgetEvent>,
    {
        self.study_objects
            .pointer(key, input, context, &mut state.study_objects)
            .is_some_and(|effects| {
                effects
                    .apply(&mut state.scheduler, shell, |event| {
                        M::from(KlineWidgetEvent::Study(event))
                    })
                    .0
            })
    }

    fn broadcast_study_object_pointer<M>(
        &self,
        input: LayerPointerInput,
        context: LayerContext<'_>,
        state: &mut State,
        shell: &mut Shell<'_, M>,
    ) -> bool
    where
        M: Clone + From<KlineWidgetEvent>,
    {
        let effects = self
            .study_objects
            .pointer_all(input, context, &mut state.study_objects);
        let mut captured = false;
        for effects in effects {
            captured |= effects
                .apply(&mut state.scheduler, shell, |event| {
                    M::from(KlineWidgetEvent::Study(event))
                })
                .0;
        }
        captured
    }

    fn apply_drawing_pointer<M>(
        &self,
        input: DrawingPointerInput,
        context: LayerContext<'_>,
        state: &mut State,
        shell: &mut Shell<'_, M>,
    ) -> bool
    where
        M: Clone + From<KlineWidgetEvent>,
    {
        let view = self.drawing_view_at(context.scene, context.position, context.modifiers);
        let effects = view.pointer(input, &mut state.drawing);
        effects
            .apply(&mut state.scheduler, shell, |event| {
                M::from(KlineWidgetEvent::Drawing(event))
            })
            .0
    }

    fn cancel_pointer<M>(
        &self,
        state: &mut State,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        shell: &mut Shell<'_, M>,
    ) where
        M: Clone + From<KlineWidgetEvent>,
    {
        let drag = state.interaction.drag_action();
        let press = state.interaction.cancel_pointer();
        let drawing_active =
            press.is_some_and(PressAction::is_drawing) || drag.is_some_and(DragAction::is_drawing);
        let key = press
            .and_then(PressAction::layer_key)
            .or_else(|| drag.and_then(DragAction::layer_key));
        if let (Some(key), Some(scene)) = (key, self.cached_scene(state, layout, cursor)) {
            self.apply_study_object_pointer(
                key,
                LayerPointerInput::Cancelled,
                self.layer_context(
                    &scene,
                    cursor.position_in(layout.bounds()),
                    state.interaction.modifiers(),
                ),
                state,
                shell,
            );
        }
        if drawing_active && let Some(scene) = self.cached_scene(state, layout, cursor) {
            self.apply_drawing_pointer(
                DrawingPointerInput::Cancelled,
                self.layer_context(
                    &scene,
                    cursor.position_in(layout.bounds()),
                    state.interaction.modifiers(),
                ),
                state,
                shell,
            );
        }
    }

    fn finish_interaction_release<M>(
        &self,
        state: &mut State,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        outside_bounds: bool,
        shell: &mut Shell<'_, M>,
    ) where
        M: Clone + 'static + From<KlineWidgetEvent>,
    {
        let position = (!outside_bounds)
            .then(|| cursor.position_in(layout.bounds()))
            .flatten();
        let outcome = state.interaction.release(position);
        let (selection, had_gesture) = match outcome {
            ReleasedGesture::Idle => return,
            ReleasedGesture::Pressed { action, click } => (
                if click == interaction::ClickOutcome::Confirmed {
                    action.selection_disposition()
                } else {
                    SelectionDisposition::Preserve
                },
                action.captures_outside_release(),
            ),
            ReleasedGesture::Drag { action, .. } => (action.selection_disposition(), true),
        };
        let mut capture = outside_bounds && had_gesture;

        let scene = self.cached_scene(state, layout, cursor);
        let layer_context = scene
            .as_ref()
            .map(|scene| self.layer_context(scene, position, state.interaction.modifiers()));

        if matches!(
            outcome,
            ReleasedGesture::Pressed {
                action: PressAction::Ordinary,
                click: interaction::ClickOutcome::Confirmed,
            }
        ) && self.trade_data_enabled
            && state.interaction.modifiers().is_empty()
            && let Some(scene) = scene.as_ref()
            && let Some(pin) = (footprint::FootprintRenderer {
                text_readability: self.readability.footprint,
                series: self.series,
                candlestick: &self.candlestick,
                footprint: &self.footprint,
            })
            .pin_footprint(scene)
        {
            state.footprint_pin = if state
                .footprint_pin
                .as_ref()
                .is_some_and(|old| old.same_selection(&pin))
            {
                None
            } else {
                Some(pin)
            };
            state.scheduler.request(RenderRequest::Interaction);
        }

        if selection == SelectionDisposition::Clear
            && let Some(context) = layer_context
        {
            capture |= self.apply_drawing_pointer(
                DrawingPointerInput::SelectionCleared,
                context,
                state,
                shell,
            );
        }

        if let ReleasedGesture::Pressed {
            action,
            click: interaction::ClickOutcome::Confirmed,
        } = outcome
            && let Some(context) = layer_context
            && position.is_some_and(|point| {
                matches!(
                    context.scene.layout.hit_test(point),
                    LayoutHitZone::PanelPlot(_)
                )
            })
        {
            capture |= self.broadcast_study_object_pointer(
                LayerPointerInput::PlotClicked {
                    target: action.layer_key(),
                },
                context,
                state,
                shell,
            );
        }

        match outcome {
            ReleasedGesture::Pressed {
                action: PressAction::Layer { key, .. },
                click,
            } => {
                if let Some(context) = layer_context {
                    capture |= self.apply_study_object_pointer(
                        key,
                        LayerPointerInput::Clicked {
                            confirmed: click == interaction::ClickOutcome::Confirmed,
                        },
                        context,
                        state,
                        shell,
                    );
                }
            }
            ReleasedGesture::Drag {
                action: DragAction::Layer { key, .. },
                ..
            } => {
                if let Some(context) = layer_context {
                    capture |= self.apply_study_object_pointer(
                        key,
                        LayerPointerInput::DragReleased,
                        context,
                        state,
                        shell,
                    );
                }
            }
            ReleasedGesture::Drag {
                action: DragAction::Drawing { .. },
                ..
            } => {
                if let Some(context) = layer_context {
                    capture |= self.apply_drawing_pointer(
                        DrawingPointerInput::DragReleased,
                        context,
                        state,
                        shell,
                    );
                }
            }
            ReleasedGesture::Drag {
                action: DragAction::Marquee { panel_index, .. },
                origin,
                position: Some(current),
                press_action,
            } => {
                if let Some(scene) = scene.as_ref()
                    && self
                        .drawing_view(scene)
                        .clipped_marquee_rect(panel_index, origin, current)
                        .is_some()
                {
                    let selected = self.drawing_view(scene).marquee_selected_drawings(
                        panel_index,
                        origin,
                        current,
                    );
                    shell.publish(M::from(KlineWidgetEvent::from(
                        KlineWidgetDrawingEvent::MarqueeSelected(selected),
                    )));
                }
                state.scheduler.request(RenderRequest::All);
                capture = true;
                if let (Some(context), Some(key)) =
                    (layer_context, press_action.and_then(PressAction::layer_key))
                {
                    capture |= self.apply_study_object_pointer(
                        key,
                        LayerPointerInput::Cancelled,
                        context,
                        state,
                        shell,
                    );
                }
            }
            ReleasedGesture::Drag {
                action,
                press_action,
                ..
            } => {
                if let (Some(context), Some(key)) =
                    (layer_context, press_action.and_then(PressAction::layer_key))
                    && action.layer_key() != Some(key)
                {
                    capture |= self.apply_study_object_pointer(
                        key,
                        LayerPointerInput::Cancelled,
                        context,
                        state,
                        shell,
                    );
                }
            }
            _ => {}
        }

        if outside_bounds {
            state.scheduler.request(RenderRequest::All);
        }
        if capture {
            shell.capture_event();
        }
    }

    fn panel_count(&self) -> usize {
        self.composition.panel_count().max(1)
    }

    fn panel_id(&self, panel_index: usize) -> Option<composition::PanelId> {
        self.coordinates().panel_id(panel_index)
    }

    fn panel_value_precision(&self, panel_index: usize) -> Option<PanelValuePrecision> {
        self.coordinates().panel_value_precision(panel_index)
    }

    fn default_mark_for_panel(kind: KlinePanelKind) -> MarkKind {
        match kind {
            KlinePanelKind::PrimaryChart => MarkKind::Candle,
            KlinePanelKind::Indicator => MarkKind::Bar(BarMode::Histogram(HistogramMode::Plain)),
        }
    }

    fn resolved_panel_mark(&self, panel_index: usize, panel_kind: KlinePanelKind) -> MarkKind {
        let Some(panel_id) = self.panel_id(panel_index) else {
            return Self::default_mark_for_panel(panel_kind);
        };

        self.composition
            .panel_effective_mark(panel_id)
            .unwrap_or_else(|| Self::default_mark_for_panel(panel_kind))
    }

    fn resolved_panel_scale_mode(&self, panel_index: usize) -> PanelScaleMode {
        let Some(panel) = self.composition.panels.get(panel_index) else {
            return PanelScaleMode::Absolute;
        };

        self.composition
            .panel_effective_scale_mode(panel.id)
            .unwrap_or(PanelScaleMode::Absolute)
    }

    fn base_ticker_info(&self) -> Option<exchange::TickerInfo> {
        self.coordinates().base_ticker_info()
    }

    fn panel_value_scale(&self, panel_index: usize) -> PanelValueScale {
        self.coordinates().panel_value_scale(panel_index)
    }

    fn build_bar_units(&self, axis: XAxis, min: i64, max: i64) -> Vec<BarUnitWindow> {
        self.series
            .iter()
            .map(|series| series.bar_unit_window(axis, min, max))
            .collect()
    }

    fn apply_cursor_interaction(
        &self,
        scene: &mut Scene,
        cursor_root_local: Option<Point>,
        primary_panel: usize,
        primary_plot: Rectangle,
        show_legend_values: bool,
        activity: SceneActivity,
        layers: &StudyStates,
    ) {
        let Some(local) = cursor_root_local else {
            return;
        };

        let hovered_control =
            chrome::hit_panel_control(&scene.layout, &scene.chrome.panel_controls, local);
        let hovered_corner_control =
            chrome::hit_corner_control(&scene.chrome.corner_controls, local);

        let mut ticker_hit = scene
            .chrome
            .ticker_legend
            .as_ref()
            .and_then(|legend| legend.hit_test(&scene.layout, local));

        if ticker_hit.is_some() {
            scene.chrome.ticker_legend = self.legend_view().build_ticker_legend_layout(
                &scene.layout,
                primary_panel,
                self.legend_visibility.legend_values_always_visible(),
                true,
            );
            ticker_hit = scene
                .chrome
                .ticker_legend
                .as_ref()
                .and_then(|legend| legend.hit_test(&scene.layout, local));
        }

        let footprint_hit = scene
            .chrome
            .footprint_legend
            .as_ref()
            .and_then(|legend| legend.hit_test(&scene.layout, local));

        let study_hit = scene
            .chrome
            .study_legend
            .as_ref()
            .and_then(|legend| legend.hit_test(&scene.layout, local));

        let mut indicator_hit = scene
            .chrome
            .indicator_legend
            .as_ref()
            .and_then(|legend| legend.hit_test(&scene.layout, local));

        if indicator_hit.is_some() {
            scene.chrome.indicator_legend = self.legend_view().build_indicator_legend_layout(
                &scene.layout,
                primary_panel,
                chrome::legend::tooltip_rows_before_indicators(
                    scene.chrome.ticker_legend.as_ref(),
                    scene.chrome.footprint_legend.as_ref(),
                    scene.chrome.study_legend.as_ref(),
                    show_legend_values,
                ),
            );
            indicator_hit = scene
                .chrome
                .indicator_legend
                .as_ref()
                .and_then(|legend| legend.hit_test(&scene.layout, local));
        }

        scene.interaction.controls_visible_for_panel = hovered_control
            .map(|hit| hit.panel_index)
            .or_else(|| match scene.layout.hit_test(local) {
                LayoutHitZone::PanelPlot(panel_index) | LayoutHitZone::PanelXAxis(panel_index) => {
                    Some(panel_index)
                }
                _ => None,
            });

        let zone = scene.layout.hit_test(local);

        let layer_target = if self.drawing_snapshot.allows_panning() {
            let drawing_hit = self.drawing_view(scene).hit(local);
            let study_hit = self.study_objects.hit_test(
                self.layer_context(scene, Some(local), iced::keyboard::Modifiers::empty()),
                layers,
            );
            match (drawing_hit, study_hit) {
                (Some(drawing), Some(study)) if drawing.priority() >= study.priority => {
                    Some(CursorTarget::Drawing(drawing))
                }
                (_, Some(study)) => Some(CursorTarget::StudyObject(study)),
                (Some(drawing), None) => Some(CursorTarget::Drawing(drawing)),
                (None, None) => None,
            }
        } else {
            None
        };

        let target = match activity {
            SceneActivity::Pan => CursorTarget::ActivePan,
            SceneActivity::Drag => CursorTarget::ActiveDrag,
            SceneActivity::Idle => {
                if let Some(hit) = ticker_hit {
                    CursorTarget::Legend(LegendTarget::from(hit))
                } else if let Some(hit) = footprint_hit {
                    CursorTarget::Legend(LegendTarget::from(hit))
                } else if let Some(hit) = study_hit {
                    CursorTarget::Legend(LegendTarget::from(hit))
                } else if let Some(hit) = indicator_hit {
                    CursorTarget::Legend(LegendTarget::from(hit))
                } else if let Some(control) = hovered_corner_control {
                    CursorTarget::CornerControl(control.kind)
                } else if let Some(control) = hovered_control {
                    CursorTarget::PanelControl {
                        panel_index: control.panel_index,
                        kind: control.kind,
                    }
                } else if let Some(target) = layer_target {
                    target
                } else {
                    match zone {
                        LayoutHitZone::PanelPlot(panel_index) => CursorTarget::Plot(panel_index),
                        LayoutHitZone::Splitter(index) => CursorTarget::Splitter(index),
                        LayoutHitZone::YAxis(index) => CursorTarget::YAxis(index),
                        LayoutHitZone::PanelXAxis(index) => CursorTarget::PanelXAxis(index),
                        LayoutHitZone::BottomXAxis => CursorTarget::BottomXAxis,
                        LayoutHitZone::Outside => CursorTarget::Outside,
                    }
                }
            }
        };
        scene.interaction.target = target;

        if !matches!(zone, LayoutHitZone::PanelPlot(_)) {
            return;
        }

        let Some(plot_local) = scene.layout.plot_local_point(local) else {
            return;
        };

        let x_plot = plot_local.x.clamp(0.0, primary_plot.width.max(1.0));
        let snapped_x_unit = scene.unit_from_plot_x(x_plot);
        let snapped_x_plot = scene
            .map_x_plot(snapped_x_unit)
            .clamp(0.0, scene.x_axis_plot_width().max(1.0));

        let LayoutHitZone::PanelPlot(panel_index) = zone else {
            return;
        };
        let Some(panel) = scene.layout.panel(panel_index) else {
            return;
        };

        let value_scale = self.panel_value_scale(panel_index);
        let y_in_panel = (plot_local.y - panel.plot.y).clamp(0.0, panel.plot.height.max(1.0));

        let (y_primary_unit, y_indicator_unit, snapped_y_plot) = match panel.kind {
            KlinePanelKind::PrimaryChart => {
                let value_ratio = scene.primary_value_ratio_at_plot_y(y_in_panel);
                let uses_display_transform = scene
                    .primary
                    .mode
                    .uses_display_transform(scene.can_use_log_primary_scale());

                let (y_primary_unit, snapped_y_plot) = if uses_display_transform {
                    let (min_display, max_display) = scene.primary_domain_display_values();
                    let y_display_value = min_display + ((max_display - min_display) * value_ratio);
                    let y_primary_unit = value_scale
                        .value_to_unit_f32(scene.primary_display_to_value(y_display_value));
                    let y_primary_value = value_scale.unit_to_value_f32(y_primary_unit);
                    let y_plot = scene
                        .map_primary_plot_with_anchor_f32(y_primary_value, scene.primary.anchor)
                        .clamp(panel.plot.y, panel.plot.y + panel.plot.height);

                    (y_primary_unit, y_plot)
                } else {
                    let y_primary_unit = scene.primary.domain.active().unit_at_ratio(value_ratio);
                    let y_plot = scene
                        .map_primary_plot_unit(y_primary_unit)
                        .clamp(panel.plot.y, panel.plot.y + panel.plot.height);

                    (y_primary_unit, y_plot)
                };

                (Some(y_primary_unit), None, snapped_y_plot)
            }
            KlinePanelKind::Indicator => {
                if self.indicator_is_unavailable(
                    self.indicators().indicator_panel_value_id(panel_index),
                ) {
                    (None, None, panel.plot.y + y_in_panel)
                } else {
                    let indicator_ratio = 1.0 - (y_in_panel / panel.plot.height.max(1.0));
                    let y_indicator_unit = scene
                        .indicator_panel_config(panel_index)
                        .map(|indicator| indicator.domain.active().unit_at_ratio(indicator_ratio))
                        .unwrap_or_else(|| {
                            YUnitRange::new(YUnit(0), YUnit(1)).unit_at_ratio(indicator_ratio)
                        });
                    let snapped_y_plot = scene
                        .map_indicator_plot_unit(panel_index, y_indicator_unit)
                        .map(|y| y.clamp(panel.plot.y, panel.plot.y + panel.plot.height))
                        .unwrap_or(panel.plot.y + y_in_panel);

                    (None, Some(y_indicator_unit), snapped_y_plot)
                }
            }
        };

        scene.interaction.cursor = Some(CursorInfo {
            x_unit: snapped_x_unit,
            panel_index,
            y_primary_unit,
            y_indicator_unit,
            x_plot: snapped_x_plot,
            y_plot: snapped_y_plot,
        });
    }

    fn ensure_scene_base<'s>(
        &self,
        state: &'s mut State,
        layout: Layout<'_>,
    ) -> Option<&'s SceneCacheEntry> {
        let Some(panel_layout) = PanelLayoutTree::from_layout(layout, &self.composition.panels)
        else {
            state.scene_cache = SceneCache::default();
            return None;
        };

        state
            .scene_cache
            .get_or_build(self.version, panel_layout, |panel_layout| {
                let base = self.compute_scene_base(panel_layout)?;
                let scene = self.build_scene_from_base(
                    &base,
                    layout.bounds(),
                    mouse::Cursor::Unavailable,
                    SceneActivity::Idle,
                    &state.study_objects,
                )?;
                let labels = self.axes(&scene).y_labels();
                Some((base, labels))
            })
    }

    fn cached_scene(
        &self,
        state: &State,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
    ) -> Option<Scene> {
        let root_bounds = layout.bounds();
        let entry = state.scene_cache.get(self.version)?;
        let activity = state
            .interaction
            .drag_action()
            .map_or(SceneActivity::Idle, DragAction::scene_activity);

        let mut scene = self.build_scene_from_base(
            &entry.base,
            root_bounds,
            cursor,
            activity,
            &state.study_objects,
        )?;

        scene.interaction.target = state.interaction.resolve_cursor_target(
            scene.interaction.target,
            cursor
                .position_in(root_bounds)
                .map_or(LayoutHitZone::Outside, |local| scene.layout.hit_test(local)),
            &self.drawing_snapshot,
        );

        Some(scene)
    }

    fn compute_scene_base(&self, panel_layout: PanelLayoutTree) -> Option<SceneBase> {
        let primary_panel = panel_layout
            .panels
            .iter()
            .position(|panel| panel.kind == KlinePanelKind::PrimaryChart)?;
        let primary_mark = self.resolved_panel_mark(primary_panel, KlinePanelKind::PrimaryChart);
        let primary_scale_mode = self.resolved_panel_scale_mode(primary_panel);
        let primary_plot = panel_layout.panel(primary_panel)?.plot;

        let x_axis_plot_width = panel_layout.primary_plot_width()?;
        let horizontal_world = self.horizontal_world;
        let autoscale_plot_width = (x_axis_plot_width + self.autoscale_plot_width_offset).max(1.0);

        let x_axis = XAxis::for_series(self.basis, self.series)?;
        let data_bounds = x_axis.data_bounds(self.series)?;
        let data_max_x = data_bounds.1;
        let output_offset = self.indicator_instances.max_positive_output_offset();
        let (min_x_unit, max_x_unit, right_x_unit) = x_axis.visible_window(
            data_bounds,
            output_offset,
            horizontal_world,
            x_axis_plot_width,
        );
        let (autoscale_min_x_unit, autoscale_max_x_unit, _) = x_axis.visible_window(
            data_bounds,
            output_offset,
            horizontal_world,
            autoscale_plot_width,
        );
        let source_offsets = self.indicator_instances.source_offsets();
        let (source_min_x_unit, source_max_x_unit) =
            x_axis.source_window(autoscale_min_x_unit, autoscale_max_x_unit, &source_offsets);
        let bar_units: Arc<[BarUnitWindow]> =
            Arc::from(self.build_bar_units(x_axis, source_min_x_unit, source_max_x_unit));
        let x_world = horizontal_world.axis_at_right_unit(right_x_unit);
        let fractional_x_offset = right_x_unit - max_x_unit as f32;
        let domains = scene::domain::WindowDomains {
            windows: data::chart::kline::series::KlineWindows {
                series: self.series,
                windows: bar_units.as_ref(),
                axis: x_axis,
            },
            indicators: self.indicators(),
            coordinates: self.coordinates(),
            min_x_unit: autoscale_min_x_unit,
            max_x_unit: autoscale_max_x_unit,
            include_footprint_range: self.trade_data_enabled && self.footprint.visible,
            bottom_inset_px: if self.trade_data_enabled && self.footprint.visible {
                footprint::stats_band_px(&self.footprint)
            } else {
                0.0
            },
        };
        let primary_value_precision = self.panel_value_precision(primary_panel);
        let primary_value_scale = self.panel_value_scale(primary_panel);

        let indicator_panels: Vec<IndicatorPanelScene> = panel_layout
            .panels
            .iter()
            .enumerate()
            .filter_map(|(panel_index, panel)| {
                if panel.kind != KlinePanelKind::Indicator || panel.plot.height <= 0.0 {
                    return None;
                }

                let scale_mode = self.resolved_panel_scale_mode(panel_index);

                let value_id = self.indicators().indicator_panel_value_id(panel_index);
                let output_layers = self
                    .indicators()
                    .panel_output_layers(panel_index)
                    .into_iter()
                    .filter(|layer| layer.visible && layer.purpose.is_plot())
                    .collect::<Vec<_>>();
                let value_precision = self.panel_value_precision(panel_index);
                let value_scale = self.panel_value_scale(panel_index);
                let independent_domain_units =
                    domains.indicator_domain(&output_layers, value_precision, true, scale_mode);
                let independent_domain = independent_domain_units
                    .map(|(min_unit, max_unit)| YUnitRange::new(min_unit, max_unit));
                let (min_unit, max_unit) = domains
                    .indicator_domain(&output_layers, value_precision, false, scale_mode)
                    .or(independent_domain_units)
                    .unwrap_or((YUnit(0), YUnit(1)));
                let domain = PanelDomainState::new(YUnitRange::new(min_unit, max_unit));

                Some(IndicatorPanelScene {
                    panel_index,
                    value_id,
                    value_scale,
                    domain,
                    independent_domain,
                    presentation: self
                        .composition
                        .panels
                        .get(panel_index)
                        .map(|panel| panel.presentation)
                        .unwrap_or_default(),
                })
            })
            .collect();

        let resolve_primary_scale = |domains: &scene::domain::WindowDomains<'_>| {
            domains
                .primary_domain(primary_value_precision, primary_mark, primary_plot.height)
                .zip(domains.percent_scale_state(primary_mark, primary_scale_mode))
        };
        let (
            (min_primary_unit, max_primary_unit),
            PrimaryPercentScaleState {
                primary_scale_anchor,
                series_percent_anchors,
                primary_domain_display_override,
            },
        ) = resolve_primary_scale(&domains).or_else(|| {
            let fallback_min = data_max_x
                .saturating_sub(autoscale_max_x_unit.saturating_sub(autoscale_min_x_unit));
            let (source_min, source_max) =
                x_axis.source_window(fallback_min, data_max_x, &source_offsets);
            let fallback_bar_units = self.build_bar_units(x_axis, source_min, source_max);
            let fallback_domains = scene::domain::WindowDomains {
                windows: data::chart::kline::series::KlineWindows {
                    series: self.series,
                    windows: &fallback_bar_units,
                    axis: x_axis,
                },
                min_x_unit: fallback_min,
                max_x_unit: data_max_x,
                ..domains
            };
            resolve_primary_scale(&fallback_domains)
        })?;

        let panel_controls =
            chrome::build_panel_control_hits(self.coordinates(), &panel_layout, primary_panel);
        let corner_controls = chrome::build_corner_control_hits(&panel_layout, primary_scale_mode);
        let primary_value_step = primary_value_scale.quantization_step_f32();
        let primary_value_decimals = primary_value_precision
            .and_then(|precision| precision.decimals(self.base_ticker_info()));
        Some(SceneBase {
            layout: panel_layout,
            x: XViewport {
                axis: x_axis,
                world: x_world,
                fractional_offset: fractional_x_offset,
                min_unit: min_x_unit,
                max_unit: max_x_unit,
            },
            bar_units,
            primary: PrimaryScale {
                panel_index: primary_panel,
                domain: PanelDomainState::new(YUnitRange::new(min_primary_unit, max_primary_unit)),
                display_domain_override: primary_domain_display_override,
                value_scale: primary_value_scale,
                mark: primary_mark,
                mode: primary_scale_mode,
                inverted: self.primary_scale_inverted,
                anchor: primary_scale_anchor,
                value_step: primary_value_step,
                value_decimals: primary_value_decimals,
                series_percent_anchors,
            },
            indicator_panels,
            panel_controls,
            corner_controls,
        })
    }

    fn build_scene_from_base(
        &self,
        base: &SceneBase,
        root_bounds: Rectangle,
        cursor: mouse::Cursor,
        activity: SceneActivity,
        layers: &StudyStates,
    ) -> Option<Scene> {
        let primary_panel = base.primary.panel_index;
        let primary_plot = base.layout.panel(primary_panel)?.plot;
        let cursor_root_local = cursor.position_in(root_bounds);
        let hovering_plot = cursor_root_local
            .map(|local| matches!(base.layout.hit_test(local), LayoutHitZone::PanelPlot(_)))
            .unwrap_or(false);
        let show_legend_values = self.legend_visibility.legend_values_always_visible()
            || (activity == SceneActivity::Idle && hovering_plot);
        let show_legends = self.legend_visibility.legend_always_visible() || hovering_plot;
        let keep_ticker_names = self.series.len() > 1;

        let mut scene = Scene::from_base(base);
        self.viewports().apply_panel_viewports(&mut scene);
        scene.chrome.ticker_legend = if show_legends || keep_ticker_names {
            self.legend_view().build_ticker_legend_layout(
                &base.layout,
                primary_panel,
                show_legend_values,
                false,
            )
        } else {
            None
        };

        if self.trade_data_enabled && show_legends && !matches!(self.basis, Basis::Event(_)) {
            scene.chrome.footprint_legend = chrome::legend::FootprintLegendLayout::new(
                &base.layout,
                primary_panel,
                chrome::legend::tooltip_rows_before_studies(
                    scene.chrome.ticker_legend.as_ref(),
                    None,
                    show_legend_values,
                ),
                self.footprint.cluster_kind,
                self.footprint
                    .display
                    .source_note
                    .then(|| {
                        self.series
                            .first()
                            .map(|s| chrome::legend::footprint_source(&s.ticker_info))
                    })
                    .flatten(),
            );
        }
        if show_legends {
            scene.chrome.study_legend = self.legend_view().build_study_legend_layout(
                &base.layout,
                primary_panel,
                chrome::legend::tooltip_rows_before_studies(
                    scene.chrome.ticker_legend.as_ref(),
                    scene.chrome.footprint_legend.as_ref(),
                    show_legend_values,
                ),
            );
            scene.chrome.indicator_legend = self.legend_view().build_indicator_legend_layout(
                &base.layout,
                primary_panel,
                chrome::legend::tooltip_rows_before_indicators(
                    scene.chrome.ticker_legend.as_ref(),
                    scene.chrome.footprint_legend.as_ref(),
                    scene.chrome.study_legend.as_ref(),
                    show_legend_values,
                ),
            );
        }

        self.apply_cursor_interaction(
            &mut scene,
            cursor_root_local,
            primary_panel,
            primary_plot,
            show_legend_values,
            activity,
            layers,
        );
        Some(scene)
    }

    fn fill_panel_titles(&self, frame: &mut PaintInputs, scene: &Scene, palette: &Extended) {
        for (panel_index, panel) in scene.layout.panels.iter().enumerate() {
            if panel.plot.height <= 0.0 {
                continue;
            }
            let Some(title) = self
                .coordinates()
                .resolved_panel_title(panel_index, panel.kind)
            else {
                continue;
            };

            if panel.kind == KlinePanelKind::Indicator
                && self
                    .indicators()
                    .indicator_panel_value_id(panel_index)
                    .is_some()
            {
                continue;
            }

            let value_id = self.indicators().indicator_panel_value_id(panel_index);
            let title_x = value_id.map_or(panel.plot.x + TOOLTIP_ROW_LEFT_PAD, |value_id| {
                self.legend_view().indicator_label_x(panel.plot.x, value_id)
            });
            let title_y = panel.plot.y + PANEL_TITLE_TOP_PAD + TICKER_LEGEND_ROW_H * 0.5;

            if let Some(value_id) = value_id
                && let Some((marker, loading)) = self.legend_view().indicator_marker(value_id)
            {
                frame.fill_text(canvas::Text {
                    content: marker.to_owned(),
                    position: Point::new(chrome::legend::indicator_marker_x(panel.plot.x), title_y),
                    color: if loading {
                        palette.background.base.text.scale_alpha(0.72)
                    } else {
                        palette.danger.base.color
                    },
                    size: TEXT_SIZE.into(),
                    align_x: iced::Alignment::Start.into(),
                    align_y: iced::Alignment::Center.into(),
                    font: style::MONO,
                    ..Default::default()
                });
            }

            frame.fill_text(canvas::Text {
                content: title.to_string(),
                position: Point::new(title_x, title_y),
                color: palette.background.base.text,
                size: TEXT_SIZE.into(),
                align_x: iced::Alignment::Start.into(),
                align_y: iced::Alignment::Center.into(),
                font: style::MONO,
                ..Default::default()
            });
        }
    }

    fn fill_y_axis_labels(
        &self,
        frame: &mut PaintInputs,
        scene: &Scene,
        measured: Option<&AxisInputs>,
        palette: &Extended,
    ) {
        let fallback;
        let labels = match measured {
            Some(labels) => labels,
            None => {
                fallback = self.axes(scene).y_labels();
                &fallback
            }
        };
        let centers: Vec<f32> = self
            .overlay_view(scene)
            .series_end_label_positions(scene)
            .into_iter()
            .map(|(_, center)| center)
            .collect();
        labels.paint(frame, palette, &centers);
    }

    fn point_figure_hidden_panels(&self) -> Vec<usize> {
        if !matches!(
            self.basis,
            Basis::Event(data::aggr::EventBars::PointAndFigure { .. })
        ) || self.candlestick.point_figure_source.timeframe().is_none()
        {
            return Vec::new();
        }
        self.composition
            .panels
            .iter()
            .enumerate()
            .filter_map(|(index, panel)| {
                (!panel.id.is_main()
                    && !panel.layers.is_empty()
                    && panel.layers.iter().all(|layer| {
                        layer
                            .source
                            .indicator_output()
                            .and_then(|output| self.indicator_instances.get(output.instance_id))
                            .is_some_and(|instance| instance.kind.as_str() == "core.volume")
                    }))
                .then_some(index)
            })
            .collect()
    }

    fn normalized_panel_splits(&self) -> Vec<f32> {
        if self.panel_count() <= 1 {
            Vec::new()
        } else {
            self.composition.normalized_splits(DEFAULT_MIN_PANEL_RATIO)
        }
    }

    pub fn with_study_object(mut self, object: StudyObject<'a>) -> Self {
        self.study_objects.register(object);
        self
    }
}

impl<'a, M> Widget<M, Theme, Renderer> for KlineWidget<'a>
where
    M: Clone + 'static + From<KlineWidgetEvent>,
{
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        let mut state = State::default();
        self.study_objects
            .reconcile_states(&mut state.study_objects);
        tree::State::new(state)
    }

    fn diff(&self, tree: &mut Tree) {
        let state = tree.state.downcast_mut::<State>();
        let active_key = state
            .interaction
            .press_action()
            .and_then(PressAction::layer_key)
            .or_else(|| {
                state
                    .interaction
                    .drag_action()
                    .and_then(DragAction::layer_key)
            });
        if let Some(key) = active_key {
            let current_object = self.study_objects.get(key);
            let previous_state = state.study_objects.get(&key);
            let state_matches = match (current_object, previous_state) {
                (Some(object), Some(previous_state)) => object.matches_state(previous_state),
                (None, None) => true,
                _ => false,
            };
            if !state_matches {
                let _ = state.interaction.cancel_pointer();
                state.scheduler.request(RenderRequest::All);
            }
        }
        self.study_objects
            .reconcile_states(&mut state.study_objects);
    }

    fn size(&self) -> Size<Length> {
        Size {
            width: Length::Fill,
            height: Length::Fill,
        }
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        _renderer: &Renderer,
        limits: &iced_layout::Limits,
    ) -> iced_layout::Node {
        let panel_count = self.panel_count();
        let hidden_panels = self.point_figure_hidden_panels();
        let primary_panel = self
            .composition
            .panels
            .iter()
            .position(|panel| panel.id.is_main())
            .unwrap_or(0);

        let time_axis_height = X_AXIS_HEIGHT.max(TEXT_SIZE * self.readability.time.scale() + 10.0);
        let build_layout = |y_axis_gutter: f32| {
            let row_node = iced_layout::next_to_each_other(
                &limits.shrink(Size::new(0.0, time_axis_height)),
                0.0,
                |l| {
                    let stack_node = iced_layout::atomic(
                        &l.shrink(Size::new(y_axis_gutter, 0.0)),
                        Length::Fill,
                        Length::Fill,
                    );

                    layout::build_panel_stack(
                        panel_count,
                        &self.normalized_panel_splits(),
                        stack_node.size(),
                        PANEL_SPLITTER_HEIGHT,
                        &hidden_panels,
                        primary_panel,
                    )
                },
                |l| iced_layout::atomic(l, y_axis_gutter, Length::Fill),
            );

            let x_axis_node = iced_layout::next_to_each_other(
                limits,
                0.0,
                |l| {
                    iced_layout::atomic(
                        &l.shrink(Size::new(y_axis_gutter, 0.0)),
                        Length::Fill,
                        time_axis_height,
                    )
                },
                |l| iced_layout::atomic(l, y_axis_gutter, time_axis_height),
            );

            let row_h = row_node.size().height;
            let total_w = row_node.size().width;
            let total_h = row_h + time_axis_height;

            iced_layout::Node::with_children(
                Size::new(total_w, total_h),
                vec![
                    row_node.move_to(Point::new(0.0, 0.0)),
                    x_axis_node.move_to(Point::new(0.0, row_h)),
                ],
            )
        };

        let layout_size = limits.max();
        let gutter_cache_key = GutterCacheKey {
            version: self.version,
            width: layout_size.width,
            height: layout_size.height,
            panel_count,
        };
        let state = tree.state.downcast_mut::<State>();
        let preserve_y_axis_gutter =
            self.composition
                .panels
                .iter()
                .enumerate()
                .any(|(panel_index, panel)| {
                    panel.id.is_aux()
                        && self
                            .indicators()
                            .indicator_panel_value_id(panel_index)
                            .is_some_and(|value_id| {
                                self.indicator_presentation.is_loading(value_id)
                            })
                });

        let y_axis_gutter = if preserve_y_axis_gutter
            && state.gutter_cache_key.is_some()
            && self.readability.price.scale() == 1.0
        {
            state.gutter_cache_key = Some(gutter_cache_key);
            state.y_axis_gutter_width
        } else if state.gutter_cache_key == Some(gutter_cache_key) {
            state.y_axis_gutter_width
        } else {
            let mut gutter = state.y_axis_gutter_width;
            let mut node = build_layout(gutter);

            for _ in 0..2 {
                let required = self
                    .ensure_scene_base(state, iced_layout::Layout::new(&node))
                    .map(|entry| entry.y_axis_labels.required_gutter());

                let Some(required) = required else {
                    break;
                };

                if (required - gutter).abs() <= f32::EPSILON {
                    break;
                }

                gutter = required;
                node = build_layout(gutter);
            }

            state.y_axis_gutter_width = gutter;
            state.gutter_cache_key = Some(gutter_cache_key);
            gutter
        };

        let node = build_layout(y_axis_gutter);
        self.ensure_scene_base(state, iced_layout::Layout::new(&node));
        node
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
        _viewport: &Rectangle,
    ) {
        if shell.is_event_captured() {
            return;
        }

        if let Some(at) = debug_click() {
            let bounds = layout.bounds();
            let cursor = mouse::Cursor::Available(bounds.position() + Vector::new(at.x, at.y));
            for press in [
                mouse::Event::ButtonPressed(mouse::Button::Left),
                mouse::Event::ButtonReleased(mouse::Button::Left),
            ] {
                let event = Event::Mouse(press);
                self.update(tree, &event, layout, cursor, _renderer, _clipboard, shell, _viewport);
            }
            return;
        }

        let state = tree.state.downcast_mut::<State>();
        state.places.enter();

        match event {
            Event::Keyboard(keyboard::Event::KeyPressed {
                key,
                physical_key,
                modifiers,
                ..
            }) => {
                state.interaction.set_modifiers(*modifiers);
                state.scheduler.request(RenderRequest::Interaction);
                let pointer_here = match cursor {
                    mouse::Cursor::Unavailable => state.pointer_inside,
                    _ => cursor.land().is_over(layout.bounds()),
                };

                if pointer_here
                    && matches!(key, keyboard::Key::Named(keyboard::key::Named::Escape))
                    && state.footprint_pin.take().is_some()
                {
                    shell.capture_event();
                    return;
                }

                if self.should_capture_escape
                    && cursor.is_over(layout.bounds())
                    && matches!(key, keyboard::Key::Named(keyboard::key::Named::Escape))
                {
                    shell.publish(M::from(KlineWidgetEvent::EscapePressed));
                    shell.capture_event();
                    return;
                }

                if cursor.is_over(layout.bounds())
                    && let Some(event) = history_shortcut(key.as_ref(), *physical_key, *modifiers)
                {
                    shell.publish(M::from(event));
                    shell.capture_event();
                    return;
                }

                // Alt can raise an overlay over the chart (the cursor then "levitates"): the
                // Alt shortcuts still belong to the chart under the mouse
                if pointer_here
                    && let Some(key) = drawing_clipboard_shortcut(*physical_key, *modifiers)
                {
                    shell.publish(M::from(KlineWidgetEvent::DrawingClipboard(key)));
                    shell.capture_event();
                    return;
                }

                if pointer_here
                    && modifiers.alt()
                    && modifiers.contains(keyboard::Modifiers::COMMAND)
                    && !modifiers.shift()
                    && *physical_key == keyboard::key::Code::KeyH
                {
                    shell.publish(M::from(KlineWidgetEvent::ToggleHideDrawings));
                    shell.capture_event();
                    return;
                }

                // arrows move the selected drawings: a bar sideways, a pixel up / down
                // (Shift: 10 of them)
                if pointer_here
                    && !modifiers.alt()
                    && !modifiers.contains(keyboard::Modifiers::COMMAND)
                    && let keyboard::Key::Named(named) = key.as_ref()
                    && let Some((bars, pixels)) = match named {
                        keyboard::key::Named::ArrowLeft => Some((-1, 0.0)),
                        keyboard::key::Named::ArrowRight => Some((1, 0.0)),
                        keyboard::key::Named::ArrowUp => Some((0, -1.0)),
                        keyboard::key::Named::ArrowDown => Some((0, 1.0)),
                        _ => None,
                    }
                    && let Some(scene) = self.cached_scene(state, layout, cursor)
                    && let Some(events) = self.nudge_events(&scene, bars, pixels, modifiers.shift())
                {
                    for event in events {
                        shell.publish(M::from(KlineWidgetEvent::from(event)));
                    }
                    state.scheduler.request(RenderRequest::All);
                    shell.capture_event();
                    return;
                }

                // Bar Replay (TradingView keys): Shift + Right / Left steps, Shift + Down plays
                // or pauses, Shift + B / S buys / sells at market
                if pointer_here
                    && sync::replay_marks().is_some()
                    && let Some(hotkey) = replay_hotkey(key.as_ref(), *physical_key, *modifiers)
                {
                    shell.publish(M::from(KlineWidgetEvent::ReplayHotkey(hotkey)));
                    state.scheduler.request(RenderRequest::All);
                    shell.capture_event();
                    return;
                }

                if pointer_here && let Some(tool) = drawing_tool_shortcut(*physical_key, *modifiers)
                {
                    shell.publish(M::from(KlineWidgetEvent::ToolShortcut(tool)));
                    shell.capture_event();
                    return;
                }

                if pointer_here && let Some(index) = favorite_shortcut(*physical_key, *modifiers) {
                    shell.publish(M::from(KlineWidgetEvent::FavoriteShortcut(index)));
                    shell.capture_event();
                    return;
                }

                if pointer_here && primary_scale_inversion_shortcut(*physical_key, *modifiers) {
                    shell.publish(M::from(KlineWidgetEvent::PrimaryScaleInversionRequested));
                    shell.capture_event();
                    return;
                }

                shell.publish(M::from(KlineWidgetEvent::from(
                    KlineWidgetDrawingEvent::MagnetModifierChanged(Self::is_command_modifier(
                        *modifiers,
                    )),
                )));

                match key.as_ref() {
                    keyboard::Key::Named(keyboard::key::Named::Backspace)
                    | keyboard::Key::Named(keyboard::key::Named::Delete)
                        if cursor.is_over(layout.bounds()) =>
                    {
                        shell.publish(M::from(KlineWidgetEvent::DeletePressed));
                        shell.capture_event();
                    }
                    _ => {}
                }
            }
            Event::Keyboard(
                keyboard::Event::KeyReleased { modifiers, .. }
                | keyboard::Event::ModifiersChanged(modifiers),
            ) => {
                state.interaction.set_modifiers(*modifiers);
                state.scheduler.request(RenderRequest::Interaction);
                shell.publish(M::from(KlineWidgetEvent::from(
                    KlineWidgetDrawingEvent::MagnetModifierChanged(Self::is_command_modifier(
                        *modifiers,
                    )),
                )));
            }
            Event::Mouse(mouse_event) => {
                match mouse_event {
                    mouse::Event::CursorMoved { .. } => {
                        let inside = cursor.land().is_over(layout.bounds());
                        if state.pointer_inside && !inside {
                            sync::publish(None);
                        }
                        state.pointer_inside = inside;
                    }
                    mouse::Event::CursorLeft => {
                        if state.pointer_inside {
                            sync::publish(None);
                        }
                        state.pointer_inside = false;
                    }
                    _ => {}
                }
                // Bar Replay: drag an open position's stop / target line
                {
                    let bounds = layout.bounds();
                    match mouse_event {
                        mouse::Event::ButtonPressed(mouse::Button::Left)
                            if state.replay_drag.is_none()
                                && state.replay_order_drag.is_none()
                                && sync::replay_marks().is_some() =>
                        {
                            if let Some(p) = cursor.position_in(bounds)
                                && let Some(scene) = self.cached_scene(state, layout, cursor)
                            {
                                if let Some(hit) = self.replay_level_at(&scene, p) {
                                    state.replay_drag = Some(hit);
                                    shell.capture_event();
                                    return;
                                }
                                if let Some(id) = self.replay_order_at(&scene, p) {
                                    state.replay_order_drag = Some(id);
                                    shell.capture_event();
                                    return;
                                }
                                // a closed trade's ✕: removed
                                if let Some(i) = self.replay_trade_close_at(&scene, p) {
                                    shell.publish(M::from(KlineWidgetEvent::ReplayDeleteTrade(i)));
                                    state.scheduler.request(RenderRequest::All);
                                    shell.capture_event();
                                    return;
                                }
                                // a closed trade's box: selected (Delete removes it)
                                let hit = self.replay_trade_box_at(&scene, p);
                                let selected = sync::replay_marks().and_then(|m| m.selected);
                                if hit.is_some() || selected.is_some() {
                                    shell
                                        .publish(M::from(KlineWidgetEvent::ReplaySelectTrade(hit)));
                                    state.scheduler.request(RenderRequest::All);
                                }
                                if hit.is_some() {
                                    shell.capture_event();
                                    return;
                                }
                            }
                        }
                        mouse::Event::CursorMoved { .. } if state.replay_order_drag.is_some() => {
                            if let (Some(id), Some(p)) =
                                (state.replay_order_drag, cursor.position_in(bounds))
                                && let Some(scene) = self.cached_scene(state, layout, cursor)
                                && let Some(price) = self.replay_price_at(&scene, p.y)
                            {
                                shell.publish(M::from(KlineWidgetEvent::ReplayOrderDragged {
                                    id,
                                    price,
                                }));
                                state.scheduler.request(RenderRequest::All);
                                shell.request_redraw();
                            }
                            shell.capture_event();
                            return;
                        }
                        mouse::Event::ButtonReleased(mouse::Button::Left)
                            if state.replay_order_drag.is_some() =>
                        {
                            state.replay_order_drag = None;
                            state.scheduler.request(RenderRequest::All);
                            shell.capture_event();
                            return;
                        }
                        mouse::Event::CursorMoved { .. } if state.replay_drag.is_some() => {
                            if let (Some((id, stop)), Some(p)) =
                                (state.replay_drag, cursor.position_in(bounds))
                                && let Some(scene) = self.cached_scene(state, layout, cursor)
                                && let Some(price) = self.replay_price_at(&scene, p.y)
                            {
                                shell.publish(M::from(KlineWidgetEvent::ReplayLevelDragged {
                                    id,
                                    stop,
                                    price,
                                }));
                                state.scheduler.request(RenderRequest::All);
                                shell.request_redraw();
                            }
                            shell.capture_event();
                            return;
                        }
                        mouse::Event::ButtonReleased(mouse::Button::Left)
                            if state.replay_drag.is_some() =>
                        {
                            state.replay_drag = None;
                            state.scheduler.request(RenderRequest::All);
                            shell.capture_event();
                            return;
                        }
                        _ => {}
                    }
                }
                // a brush stroke ends where the button is let go
                if matches!(
                    mouse_event,
                    mouse::Event::ButtonReleased(mouse::Button::Left)
                ) && self
                    .drawing_snapshot
                    .active_tool
                    .points_kind()
                    .is_some_and(|kind| kind.is_freehand())
                    && let Some(panel_id) = self.drawing_snapshot.draft_panel_id()
                    && let Some(position) = cursor.position_in(layout.bounds())
                    && let Some(scene) = self.cached_scene(state, layout, cursor)
                    && let Some(anchor) = self.draft_anchor(
                        &scene,
                        panel_id,
                        position,
                        state.interaction.modifiers(),
                    )
                {
                    shell.publish(M::from(KlineWidgetEvent::from(
                        KlineWidgetDrawingEvent::AnchorPressed(anchor),
                    )));
                    state.scheduler.request(RenderRequest::All);
                }
                // Zoom to area (right click menu): drag a box, the chart zooms into it
                if state.zoom_box.is_some() || sync::zoom_box_armed() {
                    let bounds = layout.bounds();
                    let local = cursor
                        .position()
                        .map(|g| Point::new(g.x - bounds.x, g.y - bounds.y));
                    match mouse_event {
                        mouse::Event::ButtonPressed(mouse::Button::Left)
                            if state.zoom_box.is_none() =>
                        {
                            if let Some(p) = cursor.position_in(bounds) {
                                sync::set_zoom_box_armed(false);
                                state.zoom_box = Some((p, p));
                                state.scheduler.request(RenderRequest::Interaction);
                                shell.capture_event();
                                return;
                            }
                        }
                        mouse::Event::CursorMoved { .. } if state.zoom_box.is_some() => {
                            if let (Some((start, _)), Some(p)) = (state.zoom_box, local) {
                                state.zoom_box = Some((start, p));
                                state.scheduler.request(RenderRequest::Interaction);
                                shell.request_redraw();
                            }
                            shell.capture_event();
                            return;
                        }
                        mouse::Event::ButtonReleased(mouse::Button::Left)
                            if state.zoom_box.is_some() =>
                        {
                            if let Some((start, end)) = state.zoom_box.take()
                                && let Some(scene) = self.cached_scene(state, layout, cursor)
                            {
                                self.apply_zoom_box(&scene, start, end, shell);
                            }
                            state.scheduler.request(RenderRequest::All);
                            shell.capture_event();
                            return;
                        }
                        mouse::Event::ButtonPressed(mouse::Button::Right) => {
                            sync::set_zoom_box_armed(false);
                            state.zoom_box = None;
                        }
                        _ => {}
                    }
                }
                if matches!(mouse_event, mouse::Event::WheelScrolled { .. })
                    && matches!(
                        state.interaction.drag_action(),
                        Some(DragAction::XAxisScale { .. } | DragAction::YAxisScale { .. })
                    )
                {
                    shell.capture_event();
                    return;
                }

                let bounds = layout.bounds();
                if matches!(
                    mouse_event,
                    mouse::Event::ButtonReleased(mouse::Button::Left)
                ) {
                    if state.interaction.motion().is_some() {
                        self.finish_interaction_release(
                            state,
                            layout,
                            cursor,
                            cursor.position_in(bounds).is_none(),
                            shell,
                        );
                    }
                    return;
                }

                let cursor_pos = if let Some(local) = cursor.position_in(bounds) {
                    local
                } else if state
                    .interaction
                    .drag_action()
                    .is_some_and(DragAction::active_outside_bounds)
                {
                    if let Some(global) = cursor.position() {
                        Point::new(global.x - bounds.x, global.y - bounds.y)
                    } else {
                        state.scheduler.request(RenderRequest::Interaction);
                        return;
                    }
                } else {
                    state.scheduler.request(RenderRequest::Interaction);
                    return;
                };

                let pointer_delta = match mouse_event {
                    mouse::Event::CursorMoved { .. } => {
                        state.scheduler.request(RenderRequest::Interaction);
                        match state.interaction.pointer_moved(cursor_pos) {
                            PointerMove::Pending => {
                                shell.capture_event();
                                return;
                            }
                            PointerMove::Moving { delta } => delta,
                            PointerMove::Idle => Vector::new(0.0, 0.0),
                        }
                    }
                    // right click: cancel what is being drawn, else put the picked tool down
                    mouse::Event::ButtonPressed(mouse::Button::Right)
                        if self.drawing_snapshot.drawing_draft.is_some()
                            || self.drawing_snapshot.active_tool
                                != data::chart::kline::drawing::DrawingTool::Cursor =>
                    {
                        shell.publish(M::from(KlineWidgetEvent::from(
                            KlineWidgetDrawingEvent::DraftCanceled,
                        )));
                        self.cancel_pointer(state, layout, cursor, shell);
                        state.scheduler.request(RenderRequest::All);
                        shell.capture_event();
                        return;
                    }
                    mouse::Event::ButtonPressed(mouse::Button::Right) => {
                        if let Some(position) = cursor.position_in(layout.bounds()) {
                            sync::set_menu_chart_bounds(layout.bounds());
                            let target = self.context_target(state, layout, cursor, shell);
                            let anchor = self.price_anchor_at(state, layout, cursor, position);
                            shell.publish(M::from(KlineWidgetEvent::ContextMenuRequested(
                                position, target, anchor,
                            )));
                            state.scheduler.request(RenderRequest::All);
                            shell.capture_event();
                        }
                        return;
                    }
                    mouse::Event::WheelScrolled { .. }
                    | mouse::Event::ButtonPressed(mouse::Button::Left) => Vector::new(0.0, 0.0),
                    _ => return,
                };

                let Some(layout_tree) = state
                    .scene_cache
                    .get(self.version)
                    .map(|entry| entry.base.layout.clone())
                    .or_else(|| PanelLayoutTree::from_layout(layout, &self.composition.panels))
                else {
                    return;
                };
                let zone = layout_tree.hit_test(cursor_pos);
                let scene = self.cached_scene(state, layout, cursor);
                let cursor_target = scene.as_ref().map(|scene| scene.interaction.target);

                match mouse_event {
                    mouse::Event::WheelScrolled { delta } => {
                        // over a scrollable Pine table (`table.set_scroll`): scroll its rows
                        let dy = match delta {
                            mouse::ScrollDelta::Lines { y, .. } => *y,
                            mouse::ScrollDelta::Pixels { y, .. } => *y / 40.0,
                        };
                        let rows = if dy > 0.0 {
                            -1
                        } else if dy < 0.0 {
                            1
                        } else {
                            0
                        };
                        if rows != 0 && painting::pine::scroll_table_at(cursor_pos, rows) {
                            state.scheduler.request(RenderRequest::All);
                            shell.request_redraw();
                            shell.capture_event();
                            return;
                        }
                        let effects = self.navigation().wheel(
                            *delta,
                            zone,
                            cursor_pos,
                            state.interaction.modifiers(),
                            scene.as_ref(),
                        );
                        effects.apply(&mut state.scheduler, shell, M::from);
                    }
                    mouse::Event::ButtonPressed(mouse::Button::Left) => {
                        // the arrow over the GEX / DEX columns: folds them or opens them
                        if scene.as_ref().is_some_and(|s| self.gamma_fold_at(s, cursor_pos)) {
                            let mut view = crate::oi_zones::view();
                            view.folded = !view.folded;
                            crate::oi_zones::set_view(view);
                            state.scheduler.request(RenderRequest::All);
                            shell.request_redraw();
                            shell.capture_event();
                            return;
                        }
                        // the top rows of a collapsible Pine table (`table.set_collapse`)
                        if painting::pine::click_table_toggle(cursor_pos) {
                            state.scheduler.request(RenderRequest::All);
                            shell.request_redraw();
                            shell.capture_event();
                            return;
                        }
                        // a linked row of a Pine table (`table.cell_set_link`): move the chart
                        // so its time is in the middle and open its group
                        if let Some(pan) = painting::pine::click_table_link(cursor_pos) {
                            let offset = self.horizontal_world.offset()
                                - pan / self.horizontal_world.spacing();
                            shell.publish(M::from(KlineWidgetEvent::HorizontalOffsetChanged(
                                offset,
                            )));
                            state.scheduler.request(RenderRequest::All);
                            shell.request_redraw();
                            shell.capture_event();
                            return;
                        }
                        let chrome_click =
                            scene
                                .as_ref()
                                .map_or(chrome::ChromeClick::Outside, |scene| {
                                    scene
                                        .chrome
                                        .resolve_click(cursor_target, self.study_legend.as_ref())
                                });
                        match chrome_click {
                            chrome::ChromeClick::Event(event) => {
                                shell.publish(M::from(event));
                                state.scheduler.request(RenderRequest::All);
                                shell.capture_event();
                                return;
                            }
                            chrome::ChromeClick::Blocked => return,
                            chrome::ChromeClick::Outside => {}
                        }

                        // Bar Replay: a position box's Place order button
                        if let Some((long, entry, stop, target)) = sync::place_chip_at(cursor_pos) {
                            shell.publish(M::from(KlineWidgetEvent::ReplayPlaceOrder(
                                long, entry, stop, target,
                            )));
                            state.scheduler.request(RenderRequest::All);
                            shell.capture_event();
                            return;
                        }
                        // a Pine label with a group: show / hide its boxes and lines
                        if painting::pine::click_group() {
                            state.scheduler.request(RenderRequest::All);
                            shell.request_redraw();
                            shell.capture_event();
                            return;
                        }
                        // the Options Insight heading folds the panel
                        if state.insight_heading.is_some_and(|h| h.contains(cursor_pos)) {
                            let mut view = crate::oi_zones::view();
                            view.insight_folded = !view.insight_folded;
                            crate::oi_zones::set_view(view);
                            state.scheduler.request(RenderRequest::All);
                            shell.request_redraw();
                            shell.capture_event();
                            return;
                        }
                        // the Order Flow panel's size button: full -> compact -> hidden
                        if state
                            .order_flow_button
                            .is_some_and(|b| b.contains(cursor_pos))
                        {
                            order_flow::cycle_panel();
                            state.scheduler.request(RenderRequest::All);
                            shell.capture_event();
                            return;
                        }

                        let click_kind = state.interaction.begin_press(
                            cursor_pos,
                            cursor.position(),
                            PressAction::Ordinary,
                        );

                        if let Some(effects) = self.navigation().axis_reset(zone, click_kind) {
                            effects.apply(&mut state.scheduler, shell, M::from);
                            return;
                        }

                        let layer_hit = match cursor_target {
                            Some(CursorTarget::StudyObject(hit)) => Some(hit),
                            _ => None,
                        };
                        let drawing_hit = match cursor_target {
                            Some(CursorTarget::Drawing(hit)) => Some(hit),
                            _ => None,
                        };
                        // Shift + click measures only with the cursor tool on empty chart: with a
                        // drawing tool in hand, or on a drawing, Shift holds the angle instead
                        if (self.drawing_snapshot.measure.is_some()
                            || (state
                                .interaction
                                .modifiers()
                                .intersects(keyboard::Modifiers::SHIFT)
                                && self.drawing_snapshot.allows_panning()
                                && self.drawing_snapshot.drawing_draft.is_none()
                                && drawing_hit.is_none())
                            || self.drawing_snapshot.active_tool == DrawingTool::Measure)
                            && let LayoutHitZone::PanelPlot(panel_index) = zone
                        {
                            let measure_panel =
                                self.drawing_snapshot.measure.map(|m| m.state().panel_id);
                            let panel_id = measure_panel.or_else(|| self.panel_id(panel_index));

                            if let Some(panel_id) = panel_id
                                && let Some(scene) = scene.as_ref()
                                && let Some(anchor) = self
                                    .drawing_view(scene)
                                    .drawing_anchor_from_scene_point(panel_id, cursor_pos)
                            {
                                shell.publish(M::from(KlineWidgetEvent::from(
                                    KlineWidgetDrawingEvent::MeasureClick(anchor),
                                )));
                                state.scheduler.request(RenderRequest::All);
                                shell.capture_event();
                                return;
                            }
                        }
                        if let Some(hit) = layer_hit.filter(|hit| hit.precedes_tools)
                            && let Some(scene) = scene.as_ref()
                            && self.begin_study_object_interaction(
                                hit.key, scene, cursor_pos, state, shell,
                            )
                        {
                            return;
                        }

                        if let Some(hit) = layer_hit.filter(|hit| !hit.precedes_tools)
                            && let Some(scene) = scene.as_ref()
                            && self.begin_study_object_interaction(
                                hit.key, scene, cursor_pos, state, shell,
                            )
                        {
                            return;
                        }

                        if drawing_hit.is_some()
                            && let Some(scene) = scene.as_ref()
                            && self.begin_drawing_interaction(scene, cursor_pos, state, shell)
                        {
                            return;
                        }

                        if self.drawing_snapshot.allows_panning()
                            && Self::is_command_modifier(state.interaction.modifiers())
                            && let LayoutHitZone::PanelPlot(panel_index) = zone
                        {
                            state.interaction.begin_drag_candidate(
                                cursor_pos,
                                DragAction::Marquee {
                                    panel_index,
                                    source_layer: None,
                                },
                            );
                            state.scheduler.request(RenderRequest::Interaction);
                            shell.capture_event();
                            return;
                        }

                        if matches!(
                            zone,
                            LayoutHitZone::Splitter(_)
                                | LayoutHitZone::YAxis(_)
                                | LayoutHitZone::PanelXAxis(_)
                                | LayoutHitZone::BottomXAxis
                        ) {
                            if let Some(effects) = self.navigation().begin_axis_drag(
                                zone,
                                &layout_tree,
                                scene.as_ref(),
                                cursor_pos,
                                &mut state.interaction,
                            ) {
                                effects.apply(&mut state.scheduler, shell, M::from);
                            } else {
                                self.cancel_pointer(state, layout, cursor, shell);
                            }
                        } else if !self.drawing_snapshot.allows_panning() {
                            let modifiers = state.interaction.modifiers();
                            let panel_id = self.drawing_snapshot.draft_panel_id().or_else(|| {
                                if let LayoutHitZone::PanelPlot(panel_index) = zone {
                                    self.panel_id(panel_index)
                                } else {
                                    None
                                }
                            });
                            let anchor = panel_id.and_then(|panel_id| {
                                self.draft_anchor(scene.as_ref()?, panel_id, cursor_pos, modifiers)
                            });

                            if let Some(anchor) = anchor {
                                state
                                    .interaction
                                    .begin_click(cursor_pos, PressAction::DrawingPlacement);
                                shell.publish(M::from(KlineWidgetEvent::from(
                                    KlineWidgetDrawingEvent::AnchorPressed(anchor),
                                )));
                                state.scheduler.request(RenderRequest::All);
                                shell.capture_event();
                            } else {
                                self.cancel_pointer(state, layout, cursor, shell);
                            }
                        } else if self.drawing_snapshot.allows_panning()
                            && let LayoutHitZone::PanelPlot(panel_index) = zone
                        {
                            state.interaction.begin_click_or_drag(
                                cursor_pos,
                                PressAction::Ordinary,
                                DragAction::Pan {
                                    panel_index,
                                    source_layer: None,
                                },
                            );
                        }
                    }
                    mouse::Event::CursorMoved { .. } => {
                        if let Some(DrawingMeasure::Pending(measure_state)) =
                            self.drawing_snapshot.measure
                            && let Some(scene) = scene.as_ref()
                            && let Some(anchor) = self
                                .drawing_view(scene)
                                .drawing_anchor_from_scene_point(measure_state.panel_id, cursor_pos)
                        {
                            shell.publish(M::from(KlineWidgetEvent::from(
                                KlineWidgetDrawingEvent::MeasureMove(anchor),
                            )));
                        }

                        let drag_action = state.interaction.drag_action();
                        if let Some(DragAction::Layer { key, .. }) = drag_action {
                            if let Some(scene) = scene.as_ref()
                                && let Some(effects) = self.study_objects.pointer(
                                    key,
                                    LayerPointerInput::Moved,
                                    self.layer_context(
                                        scene,
                                        Some(cursor_pos),
                                        state.interaction.modifiers(),
                                    ),
                                    &mut state.study_objects,
                                )
                            {
                                effects.apply(&mut state.scheduler, shell, |event| {
                                    M::from(KlineWidgetEvent::Study(event))
                                });
                            }
                        } else if let Some(DragAction::Drawing { .. }) = drag_action {
                            if let Some(scene) = scene.as_ref() {
                                self.apply_drawing_pointer(
                                    DrawingPointerInput::Moved,
                                    self.layer_context(
                                        scene,
                                        Some(cursor_pos),
                                        state.interaction.modifiers(),
                                    ),
                                    state,
                                    shell,
                                );
                            }
                        } else if let Some(
                            action @ (DragAction::XAxisScale { .. }
                            | DragAction::Split(_)
                            | DragAction::YAxisScale { .. }),
                        ) = drag_action
                        {
                            if let Some(motion) = state.interaction.motion() {
                                let effects = self.navigation().drag(
                                    action,
                                    motion,
                                    pointer_delta,
                                    &layout_tree,
                                    scene.as_ref(),
                                );
                                effects.apply(&mut state.scheduler, shell, M::from);
                            }
                        } else if state.marquee().is_some() {
                            state.scheduler.request(RenderRequest::Interaction);
                            shell.capture_event();
                        } else if let Some(draft_panel_id) = self.drawing_snapshot.draft_panel_id()
                            && !matches!(
                                cursor_target,
                                Some(
                                    CursorTarget::PanelControl { .. }
                                        | CursorTarget::CornerControl(_)
                                        | CursorTarget::Legend(_)
                                )
                            )
                            && let Some(scene) = scene.as_ref()
                            && let Some(anchor) = self.draft_anchor(
                                scene,
                                draft_panel_id,
                                cursor_pos,
                                state.interaction.modifiers(),
                            )
                        {
                            shell.publish(M::from(KlineWidgetEvent::from(
                                KlineWidgetDrawingEvent::AnchorMoved(anchor),
                            )));
                            state.scheduler.request(RenderRequest::Interaction);
                            shell.capture_event();
                        } else if let Some(action @ DragAction::Pan { .. }) = drag_action
                            && let Some(motion) = state.interaction.motion()
                        {
                            let effects = self.navigation().drag(
                                action,
                                motion,
                                pointer_delta,
                                &layout_tree,
                                scene.as_ref(),
                            );
                            effects.apply(&mut state.scheduler, shell, M::from);
                        }
                    }
                    _ => {}
                }
            }
            Event::Window(window::Event::RedrawRequested(now)) => {
                if state
                    .dom_hover
                    .as_ref()
                    .is_some_and(|dom| dom.needs_refresh(exchange::clock::now_ms()))
                {
                    state.scheduler.request(RenderRequest::All);
                }
                // another chart moved the shared crosshair (or the Data Window was switched)
                let sync_version = sync::version();
                if state.sync_seen != sync_version {
                    state.sync_seen = sync_version;
                    state.scheduler.request(RenderRequest::Interaction);
                }
                let layout_tree = state
                    .scene_cache
                    .get(self.version)
                    .map(|entry| entry.base.layout.clone())
                    .or_else(|| PanelLayoutTree::from_layout(layout, &self.composition.panels));
                if let Some(panel_layout) = layout_tree.as_ref()
                    && (state.scene_cache.get(self.version).is_some()
                        || state.scheduler.presentation().is_some())
                {
                    let request = state.scheduler.admit(
                        self.version,
                        *now,
                        layout.bounds(),
                        panel_layout,
                        self.pixel_ratio,
                        self.theme.accents().generation(),
                    );
                    let frame_started = std::time::Instant::now();
                    let scene = (request != RenderRequest::None)
                        .then(|| self.cached_scene(state, layout, cursor))
                        .flatten();
                    if let Some(scene) = scene.as_ref() {
                        for (panel_id, range) in self.viewports().reconciled_y_ranges(scene) {
                            shell.publish(M::from(KlineWidgetEvent::PanelInteraction(
                                PanelInteraction::YViewportChanged { panel_id, range },
                            )));
                        }
                    }
                    let utc_ms = exchange::clock::now_ms();
                    self.prepare_render_inputs(
                        state,
                        scene.as_ref(),
                        layout.bounds(),
                        request,
                        utc_ms,
                    );
                    if request == RenderRequest::All {
                        state.scheduler.note_full_cost(frame_started.elapsed());
                        state
                            .scheduler
                            .settle_after(held::take_used().then(|| *now + held::KEPT_FOR));
                        state.price_scene = self
                            .fast_price
                            .then_some(scene)
                            .flatten()
                            .zip(self.series.first().map(|base| base.ticker_info.ticker))
                            .map(|(scene, ticker)| (ticker, scene));
                    }
                    // test hook (VAYNEX_PERF_FRAMES): the time to build a frame, every 60 frames
                    if request != RenderRequest::None
                        && std::env::var_os("VAYNEX_PERF_FRAMES").is_some()
                    {
                        static FRAMES: std::sync::Mutex<(u32, f64, f64)> =
                            std::sync::Mutex::new((0, 0.0, 0.0));
                        let ms = frame_started.elapsed().as_secs_f64() * 1000.0;
                        if ms >= 25.0 {
                            log::info!("perf slow chart preparation {ms:.1} ms");
                        }
                        if let Ok(mut f) = FRAMES.lock() {
                            f.0 += 1;
                            f.1 += ms;
                            f.2 = f.2.max(ms);
                            if f.0 >= 60 {
                                log::info!(
                                    "perf frames: {} frames, avg {:.2} ms, max {:.2} ms",
                                    f.0,
                                    f.1 / f64::from(f.0),
                                    f.2
                                );
                                *f = (0, 0.0, 0.0);
                            }
                        }
                    }
                    if let Some(deadline) = state.scheduler.data_deadline(self.version, *now) {
                        shell.request_redraw_at(deadline);
                    }
                    if let Some(deadline) = state.scheduler.settles_at() {
                        shell.request_redraw_at(deadline);
                    }
                }

                if let Some(plot_width) = layout_tree.and_then(|layout| layout.primary_plot_width())
                    && self.known_plot_width != Some(plot_width)
                {
                    shell.publish(M::from(KlineWidgetEvent::PlotWidthChanged(plot_width)));
                }
            }
            _ => {}
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_ref::<State>();
        // the Zoom to area box, over everything
        if let Some((a, b)) = state.zoom_box {
            use advanced::Renderer as _;
            let origin = layout.bounds().position();
            let rect = Rectangle {
                x: origin.x + a.x.min(b.x),
                y: origin.y + a.y.min(b.y),
                width: (a.x - b.x).abs(),
                height: (a.y - b.y).abs(),
            };
            let accent = theme.extended_palette().primary.strong.color;
            renderer.with_layer(layout.bounds(), |renderer| {
                renderer.fill_quad(
                    advanced::renderer::Quad {
                        bounds: rect,
                        border: iced::Border {
                            color: accent,
                            width: 1.0,
                            radius: 0.0.into(),
                        },
                        ..Default::default()
                    },
                    accent.scale_alpha(0.12),
                );
            });
        }

        use advanced::Renderer as _;
        use advanced::graphics::geometry::Renderer as _;
        use advanced::text::Renderer as _;
        for step in PAINT_ORDER {
            match step {
                PaintStep::AxisBadges => {
                    if let Some(badges) = &state.axis_badges {
                        badges.other.draw(renderer);
                    }
                }
                PaintStep::LivePriceBadge => {
                    if let Some(badges) = &state.axis_badges
                        && state
                            .fast_price_badge
                            .as_ref()
                            .unwrap_or(&badges.live_price)
                            .draw_badge(renderer)
                        && let Some(timing) = state.live_price_timing
                        && state.last_drawn_trade.replace(Some(timing.applied))
                            != Some(timing.applied)
                        && state
                            .last_live_price_log
                            .get()
                            .is_none_or(|logged| logged.elapsed() >= Duration::from_secs(1))
                        && let Some(base) = self.series.first()
                    {
                        let now = std::time::Instant::now();
                        state.last_live_price_log.set(Some(now));
                        let source = exchange::adapter::aggtrades::source_info(base.ticker_info);
                        let socket = exchange::adapter::aggtrades::live_arrival(
                            source.ticker,
                            timing.aggregate_id,
                        );
                        let socket_metrics = socket.map_or_else(String::new, |received| {
                            format!(
                                " socket_to_chart_ms={} socket_to_draw_ms={}",
                                timing
                                    .applied
                                    .saturating_duration_since(received)
                                    .as_millis(),
                                now.saturating_duration_since(received).as_millis(),
                            )
                        });
                        log::info!(
                            "perf live price {} {:?}: exchange_to_draw_ms={} apply_to_draw_ms={} trade_id={} trade_price={}{}",
                            base.ticker_info.ticker,
                            self.basis,
                            exchange::clock::now_ms().saturating_sub(timing.trade.as_u64()),
                            now.saturating_duration_since(timing.applied).as_millis(),
                            timing.aggregate_id,
                            timing.price.to_f64(),
                            socket_metrics,
                        );
                    }
                }
                PaintStep::CursorPriceBadge => {
                    if let Some(badges) = &state.axis_badges {
                        badges.cursor_price.draw_badge(renderer);
                    }
                }
                PaintStep::StudyChrome => {
                    if let Some(controls) = &state.study_chrome {
                        controls.draw(renderer);
                    }
                }
                PaintStep::Legends => {
                    if let Some(legends) = &state.legends {
                        legends.draw(renderer);
                    }
                }
                PaintStep::ChartSeparators => {
                    if let Some(environment) = state.scheduler.presentation() {
                        let origin = environment.bounds.position();

                        renderer.with_translation(Vector::new(origin.x, origin.y), |renderer| {
                            renderer.with_layer(
                                Rectangle::with_size(environment.bounds.size()),
                                |renderer| {
                                    let layout = &environment.layout;
                                    let plot_rect = layout.regions.plot;
                                    let splitter_color = style::split_ruler(theme).color;

                                    for splitter in &layout.splitters {
                                        renderer.fill_quad(
                                            Quad {
                                                bounds: Rectangle {
                                                    x: plot_rect.x + splitter.x,
                                                    y: plot_rect.y + splitter.y,
                                                    width: splitter.width
                                                        + layout.regions.y_axis.width,
                                                    height: splitter.height,
                                                },
                                                snap: true,
                                                ..Default::default()
                                            },
                                            splitter_color,
                                        );
                                    }

                                    renderer.fill_quad(
                                        Quad {
                                            bounds: Rectangle {
                                                x: plot_rect.x,
                                                y: plot_rect.y + plot_rect.height,
                                                width: plot_rect.width
                                                    + layout.regions.y_axis.width,
                                                height: 1.0,
                                            },
                                            snap: true,
                                            ..Default::default()
                                        },
                                        splitter_color,
                                    );

                                    renderer.fill_quad(
                                        Quad {
                                            bounds: Rectangle {
                                                x: plot_rect.x + plot_rect.width,
                                                y: plot_rect.y,
                                                width: 1.0,
                                                height: plot_rect.height,
                                            },
                                            snap: true,
                                            ..Default::default()
                                        },
                                        splitter_color,
                                    );
                                },
                            );
                        });
                    }
                }
                PaintStep::PanelControls => {
                    if let Some(controls) = &state.panel_controls {
                        renderer.with_translation(
                            Vector::new(controls.bounds.x, controls.bounds.y),
                            |renderer| {
                                let clip = Rectangle::with_size(controls.bounds.size());
                                renderer.with_layer(clip, |renderer| {
                                    for control in &controls.buttons {
                                        renderer.fill_quad(
                                            Quad {
                                                bounds: control.bounds,
                                                snap: false,
                                                ..Default::default()
                                            },
                                            control.background,
                                        );
                                        renderer.fill_text(
                                            control.text.clone(),
                                            control.bounds.center(),
                                            control.text_color,
                                            clip,
                                        );
                                    }
                                });
                            },
                        );
                    }
                }
                PaintStep::Canvas(layer_kind) => {
                    let cache = &state.layers[layer_kind];
                    let Some(layer) = cache.resolved() else {
                        continue;
                    };
                    let geometry = cache
                        .geometry
                        .draw(renderer, layer.placement.size(), |frame| {
                            layer.inputs.replay(frame)
                        });

                    renderer.with_translation(
                        Vector::new(layer.root_origin.x, layer.root_origin.y),
                        |renderer| match layer.placement {
                            LayerPlacement::Axis(bounds) => renderer
                                .with_translation(Vector::new(bounds.x, bounds.y), |renderer| {
                                    renderer.draw_geometry(geometry)
                                }),
                            LayerPlacement::Plot(bounds) => {
                                renderer.with_layer(bounds, |renderer| {
                                    renderer.with_translation(
                                        Vector::new(bounds.x, bounds.y),
                                        |renderer| renderer.draw_geometry(geometry),
                                    );
                                })
                            }
                            LayerPlacement::Widget(size) => {
                                let clip = if matches!(
                                    layer_kind,
                                    CanvasLayer::SavedDrawings | CanvasLayer::Notes
                                ) {
                                    let Some(environment) = state.scheduler.presentation() else {
                                        return;
                                    };
                                    environment.layout.regions.plot
                                } else {
                                    Rectangle::with_size(size)
                                };
                                renderer
                                    .with_layer(clip, |renderer| renderer.draw_geometry(geometry))
                            }
                        },
                    );
                }
            }
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: advanced::mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &Renderer,
    ) -> advanced::mouse::Interaction {
        let state = tree.state.downcast_ref::<State>();
        state.places.enter();

        if state.replay_drag.is_some() || state.replay_order_drag.is_some() {
            return advanced::mouse::Interaction::ResizingVertically;
        }
        if sync::replay_marks().is_some()
            && let Some(p) = cursor.position_in(layout.bounds())
            && let Some(scene) = self.cached_scene(state, layout, cursor)
            && (self.replay_level_at(&scene, p).is_some()
                || self.replay_order_at(&scene, p).is_some())
        {
            return advanced::mouse::Interaction::ResizingVertically;
        }

        if let Some(appearance) = state
            .interaction
            .drag_action()
            .and_then(DragAction::cursor_appearance)
        {
            return appearance;
        }

        if state.interaction.motion().is_none() && !cursor.is_over(layout.bounds()) {
            return advanced::mouse::Interaction::default();
        }
        if let Some(p) = cursor.position_in(layout.bounds())
            && (painting::pine::table_link_at(p) || painting::pine::table_toggle_at(p))
        {
            return advanced::mouse::Interaction::Pointer;
        }

        let scene = self.cached_scene(state, layout, cursor);
        if let (Some(scene), Some(p)) = (scene.as_ref(), cursor.position_in(layout.bounds()))
            && (self.gamma_fold_at(scene, p)
                || state.insight_heading.is_some_and(|h| h.contains(p)))
        {
            return advanced::mouse::Interaction::Pointer;
        }
        let Some(target) = scene.map(|scene| scene.interaction.target) else {
            return advanced::mouse::Interaction::default();
        };

        match target {
            CursorTarget::Legend(target) if target.has_icon() => {
                advanced::mouse::Interaction::Pointer
            }
            CursorTarget::Legend(_)
            | CursorTarget::Outside
            | CursorTarget::ActiveDrag
            | CursorTarget::ActivePan => advanced::mouse::Interaction::default(),
            CursorTarget::PanelControl { .. } | CursorTarget::CornerControl(_) => {
                advanced::mouse::Interaction::Pointer
            }
            CursorTarget::Drawing(hit) => hit.cursor_appearance(),
            CursorTarget::StudyObject(hit) => hit.cursor,
            CursorTarget::Splitter(_) | CursorTarget::YAxis(_) => {
                advanced::mouse::Interaction::ResizingVertically
            }
            CursorTarget::PanelXAxis(_) | CursorTarget::BottomXAxis => {
                advanced::mouse::Interaction::ResizingHorizontally
            }
            CursorTarget::Plot(_) if !self.drawing_snapshot.allows_panning() => {
                advanced::mouse::Interaction::Pointer
            }
            CursorTarget::Plot(_) if !self.drawing_snapshot.selected_drawings.is_empty() => {
                advanced::mouse::Interaction::default()
            }
            CursorTarget::Plot(_) => advanced::mouse::Interaction::Crosshair,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrawingClipboardKey {
    Copy,
    Paste,
    Duplicate,
}

fn drawing_clipboard_shortcut(
    physical_key: keyboard::key::Physical,
    modifiers: keyboard::Modifiers,
) -> Option<DrawingClipboardKey> {
    use keyboard::key::Code;
    if !modifiers.contains(keyboard::Modifiers::COMMAND) || modifiers.shift() || modifiers.alt() {
        return None;
    }
    match physical_key {
        keyboard::key::Physical::Code(Code::KeyC) => Some(DrawingClipboardKey::Copy),
        keyboard::key::Physical::Code(Code::KeyV) => Some(DrawingClipboardKey::Paste),
        keyboard::key::Physical::Code(Code::KeyD) => Some(DrawingClipboardKey::Duplicate),
        _ => None,
    }
}

/// A Bar Replay key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplayHotkey {
    Step,
    Back,
    PlayPause,
    Buy,
    Sell,
}

fn replay_hotkey(
    key: keyboard::Key<&str>,
    physical_key: keyboard::key::Physical,
    modifiers: keyboard::Modifiers,
) -> Option<ReplayHotkey> {
    use keyboard::key::{Code, Named, Physical};
    if !modifiers.shift() || modifiers.alt() || modifiers.contains(keyboard::Modifiers::COMMAND) {
        return None;
    }
    match key {
        keyboard::Key::Named(Named::ArrowRight) => return Some(ReplayHotkey::Step),
        keyboard::Key::Named(Named::ArrowLeft) => return Some(ReplayHotkey::Back),
        keyboard::Key::Named(Named::ArrowDown) => return Some(ReplayHotkey::PlayPause),
        _ => {}
    }
    match physical_key {
        Physical::Code(Code::KeyB) => Some(ReplayHotkey::Buy),
        Physical::Code(Code::KeyS) => Some(ReplayHotkey::Sell),
        _ => None,
    }
}

fn history_shortcut(
    key: keyboard::Key<&str>,
    physical_key: keyboard::key::Physical,
    modifiers: keyboard::Modifiers,
) -> Option<KlineWidgetEvent> {
    use keyboard::key::{Code, Physical};
    if !modifiers.contains(keyboard::Modifiers::COMMAND) || modifiers.alt() {
        return None;
    }
    // the key's place first (with Ctrl held Windows may hand over a control character, not
    // the letter), its letter for other layouts
    let letter = |code: Code, name: &str| {
        physical_key == Physical::Code(code)
            || matches!(key, keyboard::Key::Character(c) if c.eq_ignore_ascii_case(name))
    };
    // Ctrl + Y redoes too (Windows habit, TradingView)
    if letter(Code::KeyY, "y") && !modifiers.shift() {
        return Some(KlineWidgetEvent::RedoRequested);
    }
    if !letter(Code::KeyZ, "z") {
        return None;
    }

    Some(if modifiers.shift() {
        KlineWidgetEvent::RedoRequested
    } else {
        KlineWidgetEvent::UndoRequested
    })
}

/// Alt + letter picks a drawing tool, as in TradingView.
const TOOL_KEYS: [(
    keyboard::key::Code,
    &str,
    data::chart::kline::DrawingTool,
); 9] = {
    use data::chart::kline::DrawingTool as T;
    use keyboard::key::Code;
    [
        (Code::KeyT, "T", T::Trendline),
        (Code::KeyH, "H", T::HorizontalLine),
        (Code::KeyJ, "J", T::HorizontalRay),
        (Code::KeyV, "V", T::VerticalLine),
        (Code::KeyC, "C", T::Crossline),
        (Code::KeyF, "F", T::FibRetracement),
        (Code::KeyR, "R", T::Box),
        (Code::KeyP, "P", T::Path),
        (Code::KeyM, "M", T::Measure),
    ]
};

/// The letter that picks a tool with Alt.
pub fn tool_key(tool: data::chart::kline::DrawingTool) -> Option<&'static str> {
    TOOL_KEYS
        .iter()
        .find(|(_, _, t)| *t == tool)
        .map(|(_, key, _)| *key)
}

fn alt_code(
    physical_key: keyboard::key::Physical,
    modifiers: keyboard::Modifiers,
) -> Option<keyboard::key::Code> {
    if !modifiers.alt() || modifiers.control() || modifiers.shift() || modifiers.logo() {
        return None;
    }
    match physical_key {
        keyboard::key::Physical::Code(code) => Some(code),
        keyboard::key::Physical::Unidentified(_) => None,
    }
}

fn drawing_tool_shortcut(
    physical_key: keyboard::key::Physical,
    modifiers: keyboard::Modifiers,
) -> Option<data::chart::kline::DrawingTool> {
    let code = alt_code(physical_key, modifiers)?;
    TOOL_KEYS
        .iter()
        .find(|(key, _, _)| *key == code)
        .map(|(_, _, tool)| *tool)
}

/// Alt + 1..9 (the row above the letters): the favorite's place in the bar, from 0.
fn favorite_shortcut(
    physical_key: keyboard::key::Physical,
    modifiers: keyboard::Modifiers,
) -> Option<usize> {
    use keyboard::key::Code;
    let code = alt_code(physical_key, modifiers)?;
    [
        Code::Digit1,
        Code::Digit2,
        Code::Digit3,
        Code::Digit4,
        Code::Digit5,
        Code::Digit6,
        Code::Digit7,
        Code::Digit8,
        Code::Digit9,
    ]
    .iter()
    .position(|digit| *digit == code)
}

fn primary_scale_inversion_shortcut(
    physical_key: keyboard::key::Physical,
    modifiers: keyboard::Modifiers,
) -> bool {
    modifiers.alt() && physical_key == keyboard::key::Code::KeyI
}

impl<'a, M> From<KlineWidget<'a>> for Element<'a, M, Theme, Renderer>
where
    M: Clone + 'a + 'static + From<KlineWidgetEvent>,
{
    fn from(chart: KlineWidget<'a>) -> Self {
        Self::new(chart)
    }
}

/// OI Zones max pain line.
const OI_MAX_PAIN_COLOR: iced::Color = iced::Color::from_rgb(0.78, 0.55, 1.0);

/// A key level's price in a coloured box on the price axis (TradingView-style).
pub struct LevelTag {
    pub price: f64,
    pub color: iced::Color,
}

impl KlineWidget<'_> {
    /// GoldFlow Market Profile (time at price per AUTO period: day up to H1, week up to H4, month
    /// above; newest 8, histogram from the right) and Swing Profile (volume of each of the last 6
    /// swing legs + the live one, legs from pivots 15 bars each side and 4 ATR apart), while
    /// "VAYNEX Market Profile" / "VAYNEX Swing Profile" are on the chart.
    fn paint_goldflow_profiles(&self, frame: &mut painting::PaintInputs, scene: &Scene) {
        let has = |id: &str| {
            self.instances_shown()
                .any(|instance| instance.kind.as_str() == id)
        };
        let (mp, sp) = (
            has("core.vaynex-market-profile"),
            has("core.vaynex-swing-profile"),
        );
        if !mp && !sp {
            return;
        }
        let XAxis::Time { timeframe, .. } = scene.x.axis else {
            return;
        };
        let Some(series) = self.coordinates().series.first() else {
            return;
        };
        let klines: Vec<exchange::Kline> = match series.points() {
            data::chart::kline::series::KlineSeriesPoints::Time(points) => {
                points.map(|(_, point)| point.kline).collect()
            }
            _ => return,
        };
        if klines.len() < 30 {
            return;
        }
        let plot = *scene.primary_plot();
        let bar_px = scene.logical_bar_spacing().max(1.0);
        let x_of = |k: &exchange::Kline| {
            scene
                .x
                .axis
                .unit_from_time_f32(k.time)
                .map_or(f32::NAN, |unit| scene.map_x_plot_f32(unit))
        };
        let x_now = x_of(klines.last().expect("checked")) + 3.0 * bar_px;
        // the POC stays "naked" until a later bar trades through it
        let poc_end = |profile: &goldflow_profiles::Profile, after: usize| -> (f32, bool) {
            let poc = profile.poc_price();
            klines[after..]
                .iter()
                .find(|k| k.low.to_f64() <= poc && k.high.to_f64() >= poc)
                .map_or((x_now, true), |k| (x_of(k), false))
        };
        frame.with_clip(plot, |frame| {
            if mp {
                let _alpha = self.indicator_alpha("core.vaynex-market-profile");
                let tf_ms = timeframe.to_milliseconds();
                let period: u64 = match self
                    .input_str("core.vaynex-market-profile", "period", "Auto")
                    .as_str()
                {
                    "Day" => 86_400_000,
                    "Week" => 7 * 86_400_000,
                    "Month" => 31 * 86_400_000,
                    _ if tf_ms <= 3_600_000 => 86_400_000,
                    _ if tf_ms <= 14_400_000 => 7 * 86_400_000,
                    _ => 31 * 86_400_000,
                };
                let mut sessions: Vec<(usize, usize)> = Vec::new();
                for (i, k) in klines.iter().enumerate() {
                    // weeks start Monday (epoch day 4 is a Monday)
                    let key = if period == 7 * 86_400_000 {
                        (k.time.as_u64() / 86_400_000 + 3) / 7
                    } else {
                        k.time.as_u64() / period
                    };
                    match sessions.last_mut() {
                        Some((start, end))
                            if klines[*start].time.as_u64() / 86_400_000 != u64::MAX && {
                                let s = &klines[*start];
                                let skey = if period == 7 * 86_400_000 {
                                    (s.time.as_u64() / 86_400_000 + 3) / 7
                                } else {
                                    s.time.as_u64() / period
                                };
                                skey == key
                            } =>
                        {
                            *end = i + 1;
                        }
                        _ => sessions.push((i, i + 1)),
                    }
                }
                const MPID: &str = "core.vaynex-market-profile";
                let shown = self.input_f64(MPID, "profiles", 8.0).clamp(1.0, 30.0) as usize;
                let rgb_of = |(r, g, b): (u8, u8, u8)| iced::Color::from_rgb8(r, g, b);
                let mp_style = goldflow_profiles::Style {
                    value_area: goldflow_profiles::rgb8(self.input_color(
                        MPID,
                        "va_color",
                        rgb_of(goldflow_profiles::MP.value_area),
                    )),
                    outside: goldflow_profiles::rgb8(self.input_color(
                        MPID,
                        "outside_color",
                        rgb_of(goldflow_profiles::MP.outside),
                    )),
                    poc: goldflow_profiles::rgb8(self.input_color(
                        MPID,
                        "poc_color",
                        rgb_of(goldflow_profiles::MP.poc),
                    )),
                    line: goldflow_profiles::rgb8(self.input_color(
                        MPID,
                        "line_color",
                        rgb_of(goldflow_profiles::MP.line),
                    )),
                };
                let mp_width =
                    self.input_f64(MPID, "width", 45.0).clamp(10.0, 100.0) as f32 / 100.0;
                let mp_look = goldflow_profiles::Look {
                    labels: self.input_bool(MPID, "show_labels", true),
                    value_area_lines: self.input_bool(MPID, "show_va", true),
                    line_scale: self.input_f64(MPID, "line_width", 1.0).clamp(0.5, 3.0) as f32,
                    opacity: self.input_f64(MPID, "opacity", 100.0).clamp(10.0, 130.0) as f32
                        / 100.0,
                };
                let first = sessions.len().saturating_sub(shown);
                let last_index = sessions.len().saturating_sub(1);
                // the oldest loaded session usually starts mid-period (history began there):
                // a profile of part of its bars would be wrong, so it is left out
                let starts_whole = |start: usize| {
                    let t = klines[start].time.as_u64();
                    let period_start = if period == 7 * 86_400_000 {
                        ((t / 86_400_000 + 3) / 7 * 7 - 3) * 86_400_000
                    } else {
                        t / period * period
                    };
                    start > 0 || t < period_start + tf_ms
                };
                for (n, (a, b)) in sessions.iter().enumerate().skip(first) {
                    if !starts_whole(*a) {
                        continue;
                    }
                    let Some(profile) = goldflow_profiles::profile_of(&klines[*a..*b], true) else {
                        continue;
                    };
                    let live = n == last_index;
                    let x0 = x_of(&klines[*a]);
                    let x1 = if live {
                        x_now - 2.0 * bar_px
                    } else {
                        x_of(&klines[*b - 1]) + bar_px
                    };
                    if !x0.is_finite() || !x1.is_finite() || x1 < plot.x || x0 > plot.x + plot.width
                    {
                        continue;
                    }
                    let (end, naked) = if live {
                        (x_now, false)
                    } else {
                        poc_end(&profile, *b)
                    };
                    goldflow_profiles::draw(
                        frame,
                        scene,
                        &profile,
                        x0,
                        x1,
                        mp_width,
                        true,
                        mp_style,
                        "MP",
                        end,
                        naked,
                        if live { x_now } else { x1 },
                        mp_look,
                    );
                }
            }
            if sp {
                const SP: &str = "core.vaynex-swing-profile";
                let _alpha = self.indicator_alpha(SP);
                let pivot_bars = self.input_f64(SP, "pivot_bars", 15.0).clamp(3.0, 50.0) as usize;
                let min_atr = self.input_f64(SP, "min_atr", 4.0).clamp(1.0, 10.0);
                let piv = goldflow_profiles::pivots(&klines, pivot_bars, min_atr, 600);
                // picked leg colours: the default ones keep their hand-tuned shades
                let up_default = iced::Color::from_rgb8(32, 140, 92);
                let down_default = iced::Color::from_rgb8(185, 110, 40);
                let up_pick = self.input_color(SP, "up_color", up_default);
                let down_pick = self.input_color(SP, "down_color", down_default);
                let poc_pick = goldflow_profiles::rgb8(self.input_color(
                    SP,
                    "poc_color",
                    iced::Color::from_rgb8(235, 60, 60),
                ));
                let lighten = |c: iced::Color| {
                    iced::Color::from_rgb(
                        (c.r * 1.5 + 0.08).min(1.0),
                        (c.g * 1.5 + 0.08).min(1.0),
                        (c.b * 1.5 + 0.08).min(1.0),
                    )
                };
                let leg_style = |pick: iced::Color,
                                 default: iced::Color,
                                 outside: (u8, u8, u8),
                                 line: (u8, u8, u8)| {
                    let custom = !same_rgb(pick, default);
                    goldflow_profiles::Style {
                        value_area: goldflow_profiles::rgb8(pick),
                        outside: if custom {
                            goldflow_profiles::rgb8(shade_color(pick, 0.58))
                        } else {
                            outside
                        },
                        poc: poc_pick,
                        line: if custom {
                            goldflow_profiles::rgb8(lighten(pick))
                        } else {
                            line
                        },
                    }
                };
                let sp_width = self.input_f64(SP, "width", 50.0).clamp(10.0, 100.0) as f32 / 100.0;
                let sp_look = goldflow_profiles::Look {
                    labels: self.input_bool(SP, "show_labels", true),
                    value_area_lines: self.input_bool(SP, "show_va", true),
                    line_scale: self.input_f64(SP, "line_width", 1.0).clamp(0.5, 3.0) as f32,
                    opacity: self.input_f64(SP, "opacity", 100.0).clamp(10.0, 130.0) as f32 / 100.0,
                };
                let show_leg = self.input_bool(SP, "show_leg", true);
                if piv.len() >= 2 {
                    let legs = self.input_f64(SP, "legs", 6.0).clamp(1.0, 20.0) as usize;
                    let from = piv.len().saturating_sub(legs + 1);
                    for leg in from..piv.len() {
                        let live = leg == piv.len() - 1;
                        let (a, pa, _) = piv[leg];
                        let (b, pb, up) = if live {
                            let last = klines.len() - 1;
                            (last, klines[last].close.to_f64(), piv[leg].2 < 0)
                        } else {
                            (piv[leg + 1].0, piv[leg + 1].1, piv[leg + 1].2 > 0)
                        };
                        let bars = &klines[a..=b.min(klines.len() - 1)];
                        let Some(profile) = goldflow_profiles::profile_of(bars, false) else {
                            continue;
                        };
                        let style = if live {
                            goldflow_profiles::Style {
                                value_area: (95, 98, 110),
                                outside: (55, 57, 66),
                                poc: poc_pick,
                                line: (150, 150, 160),
                            }
                        } else if up {
                            leg_style(up_pick, up_default, (22, 78, 52), (90, 200, 140))
                        } else {
                            leg_style(down_pick, down_default, (98, 60, 26), (230, 150, 70))
                        };
                        let x0 = x_of(&klines[a]);
                        let x1 = x_of(&klines[b]) + bar_px;
                        if !x0.is_finite()
                            || !x1.is_finite()
                            || x1 < plot.x
                            || x0 > plot.x + plot.width
                        {
                            continue;
                        }
                        let (end, naked) = if live {
                            (x_now, false)
                        } else {
                            poc_end(&profile, b + 1)
                        };
                        goldflow_profiles::draw(
                            frame,
                            scene,
                            &profile,
                            x0,
                            x1,
                            sp_width,
                            false,
                            style,
                            "SP",
                            end,
                            naked,
                            if live { x_now } else { x1 },
                            sp_look,
                        );
                        if !show_leg {
                            continue;
                        }
                        // the leg itself, dotted, and its move / volume at the end
                        let anchor = scene
                            .primary
                            .series_percent_anchors
                            .first()
                            .copied()
                            .flatten();
                        let ya = scene.map_primary_plot_with_anchor_f32(pa as f32, anchor);
                        let yb = scene.map_primary_plot_with_anchor_f32(pb as f32, anchor);
                        let line_color =
                            iced::Color::from_rgb8(style.line.0, style.line.1, style.line.2);
                        frame.stroke(
                            &canvas::Path::line(Point::new(x0, ya), Point::new(x1 - bar_px, yb)),
                            canvas::Stroke {
                                line_dash: canvas::LineDash {
                                    segments: &[2.0, 3.0],
                                    offset: 0,
                                },
                                ..Default::default()
                            }
                            .with_color(line_color)
                            .with_width(1.0),
                        );
                        // in the user's size mode (Settings > Data > Show sizes as), bar by bar
                        let lot = self
                            .series
                            .first()
                            .map_or(1.0, |s| data::util::size_lot(&s.ticker_info.ticker));
                        let volume: f64 = bars
                            .iter()
                            .map(|k| {
                                k.volume.total().to_f64()
                                    / data::util::size_divisor(k.close.to_f64(), lot)
                            })
                            .sum();
                        let change = if pa != 0.0 {
                            100.0 * (pb - pa) / pa
                        } else {
                            0.0
                        };
                        frame.fill_text(canvas::Text {
                            content: format!(
                                "{}{change:+.2}%  V {}",
                                if live { "now " } else { "" },
                                data::util::fmt_size_value(volume)
                            ),
                            position: Point::new(
                                x1 - bar_px,
                                if pb >= pa { yb - 6.0 } else { yb + 6.0 },
                            ),
                            color: line_color,
                            size: 10.0.into(),
                            align_x: iced::Alignment::Center.into(),
                            align_y: if pb >= pa {
                                iced::Alignment::End
                            } else {
                                iced::Alignment::Start
                            }
                            .into(),
                            font: style::MONO,
                            ..Default::default()
                        });
                    }
                }
            }
        });
    }
}

impl KlineWidget<'_> {
    /// Harmonic patterns, the automatic Elliott count and critical zones, each while its
    /// indicator ("Harmonic Patterns", "Elliott Wave", "Critical Zones") is on the chart.
    fn paint_patterns(
        &self,
        frame: &mut painting::PaintInputs,
        scene: &Scene,
    ) -> Vec<(f64, iced::Color)> {
        let mut tags = Vec::new();
        let has = |id: &str| {
            self.instances_shown()
                .any(|instance| instance.kind.as_str() == id)
        };
        let (harmonic, elliott, critical, wyckoff_on) = (
            has("core.harmonic-patterns"),
            has("core.elliott-wave"),
            has("core.critical-zones"),
            has("core.vaynex-wyckoff"),
        );
        if !harmonic && !elliott && !critical && !wyckoff_on {
            return tags;
        }
        let Some(series) = self.coordinates().series.first() else {
            return tags;
        };
        let bars: Vec<exchange::Kline> = match series.points() {
            data::chart::kline::series::KlineSeriesPoints::Time(points) => {
                points.map(|(_, point)| point.kline).collect()
            }
            _ => return tags,
        };
        if bars.len() < 60 {
            return tags;
        }
        if std::env::var_os("VAYNEX_DEBUG_SEGMENTS").is_some() {
            let z5 = patterns::zigzag(&bars, 5, 1.0);
            let z8 = patterns::zigzag(&bars, 8, 2.0);
            log::info!(
                "patterns: {} bars, zigzag5 {} pivots, harmonics {:?}, zigzag8 {} pivots, elliott {:?}",
                bars.len(),
                z5.len(),
                harmonic::patterns(&bars, &[harmonic::MEDIUM], &harmonic::Options::default())
                    .iter()
                    .map(|h| (h.name, h.d().0, h.reached, h.end))
                    .collect::<Vec<_>>(),
                z8.len(),
                patterns::elliott(&z8).map(|e| (
                    e.impulse[0].0,
                    e.impulse[5].0,
                    e.correction.len()
                ))
            );
        }
        let plot = *scene.primary_plot();
        let anchor = scene
            .primary
            .series_percent_anchors
            .first()
            .copied()
            .flatten();
        let at = |pivot: &patterns::Pivot| {
            let x = scene
                .x
                .axis
                .unit_from_time_f32(bars[pivot.0].time)
                .map_or(f32::NAN, |unit| scene.map_x_plot_f32(unit));
            Point::new(
                x,
                scene.map_primary_plot_with_anchor_f32(pivot.1 as f32, anchor),
            )
        };
        let label = |frame: &mut painting::PaintInputs,
                     point: Point,
                     high: bool,
                     content: String,
                     color: iced::Color,
                     size: f32| {
            frame.fill_text(canvas::Text {
                content,
                position: Point::new(point.x, if high { point.y - 5.0 } else { point.y + 5.0 }),
                color,
                size: size.into(),
                align_x: iced::Alignment::Center.into(),
                align_y: if high {
                    iced::Alignment::End
                } else {
                    iced::Alignment::Start
                }
                .into(),
                font: style::MONO,
                ..Default::default()
            });
        };
        let mut notes: Vec<String> = Vec::new();
        frame.with_clip(plot, |frame| {
            if harmonic {
                const HA: &str = "core.harmonic-patterns";
                let _alpha = self.indicator_alpha(HA);
                let options = harmonic::Options {
                    tolerance: self.input_f64(HA, "tolerance", 10.0).clamp(1.0, 30.0) / 100.0,
                    on: harmonic::NAMES.map(|(_, id)| self.input_bool(HA, id, true)),
                    abcd: self.input_bool(HA, "abcd", false),
                };
                let mut sizes = vec![harmonic::MEDIUM];
                if self.input_bool(HA, "small_swings", true) {
                    sizes.push(harmonic::SMALL);
                }
                if self.input_bool(HA, "large_swings", true) {
                    sizes.push(harmonic::LARGE);
                }
                let show_forming = self.input_bool(HA, "show_forming", true);
                let key = (HA, held::bars_key(series), format!("{sizes:?} {options:?} {show_forming}"));
                let findings = held::held(key, || {
                    let forming = show_forming
                        .then(|| harmonic::forming(&bars, harmonic::MEDIUM, &options))
                        .flatten();
                    (harmonic::patterns(&bars, &sizes, &options), forming)
                });
                let (found, forming) = &*findings;
                let show_levels = self.input_bool(HA, "show_levels", true);
                let count = self.input_f64(HA, "show_last", 1.0).clamp(1.0, 5.0) as usize;
                let side = |bullish: bool| {
                    if bullish {
                        iced::Color::from_rgb8(38, 200, 140)
                    } else {
                        iced::Color::from_rgb8(240, 80, 90)
                    }
                };
                let dashed = |color: iced::Color, segments: &'static [f32]| {
                    canvas::Stroke {
                        line_dash: canvas::LineDash { segments, offset: 0 },
                        ..Default::default()
                    }
                    .with_color(color)
                    .with_width(1.0)
                };
                let bar_px = scene.logical_bar_spacing().max(1.0);
                let x_end = (scene.map_x_plot(0) + 8.0 * bar_px).min(plot.x + plot.width);
                let map_y = |price: f64| scene.map_primary_plot_with_anchor_f32(price as f32, anchor);
                for pattern in found.iter().rev().take(count) {
                    // the next one grows out of a finished one's swings: their letters collide
                    if count == 1 && pattern.end.is_some() && forming.is_some() {
                        continue;
                    }
                    // over: still there to look back at, but out of the way
                    let over = pattern.end.is_some();
                    let color = side(pattern.bullish).scale_alpha(if over { 0.55 } else { 1.0 });
                    let pts: Vec<Point> = pattern.points.iter().map(at).collect();
                    if pts.iter().any(|p| !p.x.is_finite()) {
                        continue;
                    }
                    let five = pts.len() == 5;
                    for tri in pts.windows(3).step_by(2).filter(|_| five) {
                        let path = canvas::Path::new(|b| {
                            b.move_to(tri[0]);
                            b.line_to(tri[1]);
                            b.line_to(tri[2]);
                            b.close();
                        });
                        frame.fill(&path, color.scale_alpha(if over { 0.05 } else { 0.1 }));
                    }
                    for pair in pts.windows(2) {
                        frame.stroke(
                            &canvas::Path::line(pair[0], pair[1]),
                            canvas::Stroke::default().with_color(color).with_width(1.6),
                        );
                    }
                    let ties: &[(usize, usize)] = if five { &[(0, 2), (2, 4), (1, 3)] } else { &[(0, 2), (1, 3)] };
                    for (a, b) in ties {
                        frame.stroke(
                            &canvas::Path::line(pts[*a], pts[*b]),
                            dashed(color.scale_alpha(0.5), &[3.0, 3.0]),
                        );
                    }
                    let names: &[&str] = if five { &["X", "A", "B", "C", "D"] } else { &["A", "B", "C", "D"] };
                    for (i, name) in names.iter().enumerate() {
                        label(frame, pts[i], pattern.points[i].2 > 0, (*name).to_owned(), color, 11.0);
                    }
                    let d = pts[pts.len() - 1];
                    let high = !pattern.bullish;
                    let state = match (pattern.end, pattern.reached) {
                        (Some((_, harmonic::End::Stopped)), 0) => "failed".to_owned(),
                        (Some((_, harmonic::End::Stopped)), n) => format!("T{n}, then back"),
                        (Some((_, harmonic::End::Target)), _) => "all targets".to_owned(),
                        (Some((_, harmonic::End::Expired)), 0) => "no result".to_owned(),
                        (_, 0) => "D confirmed".to_owned(),
                        (_, n) => format!("T{n} reached"),
                    };
                    label(
                        frame,
                        Point::new(d.x, if high { d.y - 16.0 } else { d.y + 16.0 }),
                        high,
                        format!(
                            "{} {} · {state} · {:.0}% off",
                            if pattern.bullish { "Bullish" } else { "Bearish" },
                            pattern.name,
                            pattern.deviation * 100.0
                        ),
                        color,
                        10.5,
                    );
                    if over || !show_levels {
                        continue;
                    }
                    let levels = [
                        (pattern.stop, "invalid".to_owned(), iced::Color::from_rgb8(200, 150, 70)),
                        (pattern.targets[0], "T1".to_owned(), color),
                        (pattern.targets[1], "T2".to_owned(), color),
                        (pattern.targets[2], "T3".to_owned(), color),
                    ];
                    for (i, (price, name, line)) in levels.into_iter().enumerate() {
                        let done = i > 0 && i <= usize::from(pattern.reached);
                        let y = map_y(price);
                        if y < plot.y || y > plot.y + plot.height {
                            continue;
                        }
                        let line = line.scale_alpha(if done { 0.35 } else { 0.8 });
                        frame.stroke(
                            &canvas::Path::line(Point::new(d.x, y), Point::new(x_end, y)),
                            dashed(line, &[5.0, 3.0]),
                        );
                        painting::marks::push_level_label(painting::marks::LevelLabelOut {
                            price,
                            y,
                            end_x: x_end,
                            text: format!("{} {name} {price:.2}{}", pattern.name, if done { " ✓" } else { "" }),
                            color: line,
                        });
                    }
                }
                if let Some(next) = &forming {
                    let color = side(next.bullish).scale_alpha(0.75);
                    let pts: Vec<Point> = next.points.iter().map(at).collect();
                    if pts.iter().all(|p| p.x.is_finite()) {
                        for pair in pts.windows(2) {
                            frame.stroke(
                                &canvas::Path::line(pair[0], pair[1]),
                                canvas::Stroke::default().with_color(color).with_width(1.2),
                            );
                        }
                        for (i, name) in ["X", "A", "B", "C"].iter().enumerate() {
                            label(frame, pts[i], next.points[i].2 > 0, (*name).to_owned(), color, 11.0);
                        }
                        let (lo, hi) = next.zone;
                        let mid = (lo + hi) / 2.0;
                        let (y_lo, y_hi, y_mid) = (map_y(lo), map_y(hi), map_y(mid));
                        frame.stroke(
                            &canvas::Path::line(pts[3], Point::new(x_end, y_mid)),
                            dashed(color, &[4.0, 4.0]),
                        );
                        frame.fill_rectangle(
                            Point::new(pts[3].x, y_hi),
                            Size::new((x_end - pts[3].x).max(1.0), (y_lo - y_hi).max(1.0)),
                            color.scale_alpha(0.1),
                        );
                        painting::marks::push_level_label(painting::marks::LevelLabelOut {
                            price: mid,
                            y: y_mid,
                            end_x: x_end,
                            text: format!(
                                "{} D? {lo:.1}-{hi:.1}",
                                next.name
                            ),
                            color,
                        });
                    }
                }
                if found.is_empty() && forming.is_none() {
                    notes.push("Harmonic: no pattern within the tolerance in the loaded bars".to_owned());
                } else if self.input_bool(HA, "show_record", true) {
                    let (n, won, fair) = harmonic::record(&found, &bars);
                    if n > 0 {
                        notes.push(format!(
                            "Harmonic, loaded bars: T1 before the stop in {won} of {n} ({:.0}%), {:.0}% by chance alone",
                            100.0 * won as f64 / n as f64,
                            100.0 * fair / n as f64
                        ));
                    }
                }
            }
            if elliott {
                let _alpha = self.indicator_alpha("core.elliott-wave");
                // the newest valid impulse over four swing sizes, the swing still forming
                // included (its label gets a "?": it can still extend or fail)
                let live_from = bars.len().saturating_sub(1);
                let sizes: &[(usize, f64)] = match self.input_str("core.elliott-wave", "swing_size", "All").as_str() {
                    "Large" => &[(8, 2.0)],
                    "Medium" => &[(5, 1.5), (5, 1.0)],
                    "Small" => &[(3, 0.8)],
                    _ => &[(8, 2.0), (5, 1.5), (5, 1.0), (3, 0.8)],
                };
                let best = sizes
                    .iter()
                    .filter_map(|(p, k)| {
                        let pivots = patterns::zigzag(&bars, *p, *k);
                        let live = patterns::with_live_pivot(&bars, &pivots, *k);
                        patterns::elliott(&live).or_else(|| patterns::elliott(&pivots))
                    })
                    .max_by_key(|count| {
                        count.correction.last().map_or(count.impulse[5].0, |pivot| pivot.0)
                    });
                // a pivot after the last confirmed one is the forming swing
                let confirmed_until = sizes
                    .iter()
                    .filter_map(|(p, k)| patterns::zigzag(&bars, *p, *k).last().map(|pivot| pivot.0))
                    .max()
                    .unwrap_or(live_from);
                let provisional = |pivot: &patterns::Pivot| pivot.0 > confirmed_until;
                if best.is_none() {
                    notes.push("Elliott: no six-pivot run keeps the impulse rules at these swing sizes".to_owned());
                }
                if let Some(count) = best {
                    let blue = iced::Color::from_rgb8(90, 160, 245);
                    let orange = iced::Color::from_rgb8(240, 160, 60);
                    let pts: Vec<Point> = count.impulse.iter().map(at).collect();
                    if pts[5].x.is_finite() && pts[5].x < plot.x {
                        // the count is real but left of the view: say where it is
                        notes.push(format!(
                            "Elliott: the last {} impulse ended {} bars ago - scroll left to see it",
                            if count.bullish { "up" } else { "down" },
                            bars.len() - 1 - count.impulse[5].0
                        ));
                    }
                    if pts.iter().all(|p| p.x.is_finite()) {
                        for pair in pts.windows(2) {
                            frame.stroke(
                                &canvas::Path::line(pair[0], pair[1]),
                                canvas::Stroke::default().with_color(blue).with_width(1.6),
                            );
                        }
                        for (i, name) in ["0", "①", "②", "③", "④", "⑤"].iter().enumerate().skip(1) {
                            let text = if provisional(&count.impulse[i]) {
                                format!("{name}?")
                            } else {
                                (*name).to_owned()
                            };
                            label(frame, pts[i], count.impulse[i].2 > 0, text, blue, 13.0);
                        }
                        let mut prev = pts[5];
                        for (i, pivot) in count.correction.iter().enumerate() {
                            let point = at(pivot);
                            if !point.x.is_finite() {
                                break;
                            }
                            frame.stroke(
                                &canvas::Path::line(prev, point),
                                canvas::Stroke {
                                    line_dash: canvas::LineDash { segments: &[5.0, 3.0], offset: 0 },
                                    ..Default::default()
                                }
                                .with_color(orange)
                                .with_width(1.4),
                            );
                            let name = ["(A)", "(B)", "(C)"][i];
                            let text = if provisional(pivot) { format!("{name}?") } else { name.to_owned() };
                            label(frame, point, pivot.2 > 0, text, orange, 12.0);
                            prev = point;
                        }
                    }
                }
            }
            if critical {
                let _alpha = self.indicator_alpha("core.critical-zones");
                const CZ: &str = "core.critical-zones";
                let zones = patterns::critical_zones(
                    &bars,
                    5,
                    self.input_f64(CZ, "lookback", 600.0).clamp(100.0, 3000.0) as usize,
                    self.input_f64(CZ, "tolerance", 0.25).clamp(0.05, 1.0),
                    self.input_f64(CZ, "min_touches", 3.0).clamp(2.0, 10.0) as usize,
                );
                let bar_px = scene.logical_bar_spacing().max(1.0);
                let x_end = (scene.map_x_plot(0) + 8.0 * bar_px).min(plot.x + plot.width);
                let resist_color = self.input_color(CZ, "resist_color", iced::Color::from_rgb8(235, 110, 90));
                let support_color = self.input_color(CZ, "support_color", iced::Color::from_rgb8(80, 200, 140));
                let width_scale = self.input_f64(CZ, "line_width", 1.0).clamp(0.5, 3.0) as f32;
                let show_labels = self.input_bool(CZ, "show_labels", true);
                let show_tags = self.input_bool(CZ, "show_tags", true);
                let max_zones = self.input_f64(CZ, "max_zones", 6.0).clamp(1.0, 20.0) as usize;
                for zone in zones.iter().take(max_zones) {
                    let y = scene.map_primary_plot_with_anchor_f32(zone.price as f32, anchor);
                    if y < plot.y || y > plot.y + plot.height {
                        continue;
                    }
                    let x0 = scene
                        .x
                        .axis
                        .unit_from_time_f32(bars[zone.first_bar].time)
                        .map_or(plot.x, |unit| scene.map_x_plot_f32(unit))
                        .max(plot.x);
                    let color = if zone.resistance { resist_color } else { support_color };
                    frame.stroke(
                        &canvas::Path::line(Point::new(x0, y), Point::new(x_end, y)),
                        canvas::Stroke::default()
                            .with_color(color)
                            .with_width(if zone.touches >= 5 { 2.5 } else { 1.6 } * width_scale),
                    );
                    if show_labels {
                        painting::marks::push_level_label(painting::marks::LevelLabelOut {
                            price: zone.price,
                            y,
                            end_x: x_end,
                            text: format!("CRITICAL {:.2} · {} turns", zone.price, zone.touches),
                            color,
                        });
                    }
                    if show_tags {
                        tags.push((zone.price, color));
                    }
                }
            }
            if wyckoff_on {
                let _alpha = self.indicator_alpha("core.vaynex-wyckoff");
                let series: Vec<wyckoff::Bar> = bars
                    .iter()
                    .map(|k| wyckoff::Bar {
                        high: k.high.to_f64(),
                        low: k.low.to_f64(),
                        close: k.close.to_f64(),
                        volume: k.volume.total().to_f64(),
                    })
                    .collect();
                let rules = match self.input_str("core.vaynex-wyckoff", "strictness", "Strict").as_str() {
                    "Loose" => wyckoff::LOOSE,
                    "Normal" => wyckoff::NORMAL,
                    _ => wyckoff::STRICT,
                };
                match wyckoff::detect(&series, &rules) {
                    None => notes.push("Wyckoff: no trading range in play by these rules".to_owned()),
                    Some(schematic) if schematic.waiting => notes.push(format!(
                        "Wyckoff: {} at {:.2}, waiting for its range to be tested",
                        if schematic.accumulation { "selling climax" } else { "buying climax" },
                        if schematic.accumulation { schematic.bottom } else { schematic.top },
                    )),
                    Some(schematic) => {
                        const WY: &str = "core.vaynex-wyckoff";
                        let color = if schematic.accumulation {
                            self.input_color(WY, "acc_color", iced::Color::from_rgb8(60, 190, 140))
                        } else {
                            self.input_color(WY, "dist_color", iced::Color::from_rgb8(235, 95, 95))
                        };
                        let fill = self.input_f64(WY, "fill_opacity", 6.0).clamp(0.0, 50.0) as f32 / 100.0;
                        let line_width = self.input_f64(WY, "line_width", 1.4).clamp(0.5, 4.0) as f32;
                        let show_events = self.input_bool(WY, "show_events", true);
                        let bar_px = scene.logical_bar_spacing().max(1.0);
                        let x_of = |bar: usize| {
                            scene
                                .x
                                .axis
                                .unit_from_time_f32(bars[bar].time)
                                .map_or(f32::NAN, |unit| scene.map_x_plot_f32(unit))
                        };
                        let x0 = x_of(schematic.start);
                        let live = schematic.end + 1 >= bars.len() && !schematic.failed;
                        let x1 = if live {
                            (scene.map_x_plot(0) + 6.0 * bar_px).min(plot.x + plot.width)
                        } else {
                            x_of(schematic.end)
                        };
                        let y_top = scene.map_primary_plot_with_anchor_f32(schematic.top as f32, anchor);
                        let y_bottom = scene.map_primary_plot_with_anchor_f32(schematic.bottom as f32, anchor);
                        let (show_box, show_phases, show_volume) = (
                            self.input_bool(WY, "show_box", true),
                            self.input_bool(WY, "show_phases", true),
                            self.input_bool(WY, "show_volume", true),
                        );
                        if x0.is_finite() && x1.is_finite() && show_box {
                            frame.fill_rectangle(
                                Point::new(x0, y_top),
                                Size::new((x1 - x0).max(1.0), (y_bottom - y_top).max(1.0)),
                                color.scale_alpha(fill),
                            );
                            for (y, price, name) in [
                                (
                                    y_top,
                                    schematic.top,
                                    if schematic.accumulation { "Creek (AR high)" } else { "BC high (resistance)" },
                                ),
                                (
                                    y_bottom,
                                    schematic.bottom,
                                    if schematic.accumulation { "SC low (support)" } else { "Ice (AR low)" },
                                ),
                            ] {
                                frame.stroke(
                                    &canvas::Path::line(Point::new(x0, y), Point::new(x1, y)),
                                    canvas::Stroke::default().with_color(color.scale_alpha(0.85)).with_width(line_width),
                                );
                                frame.fill_text(canvas::Text {
                                    content: format!("{name} {price:.2}"),
                                    position: Point::new(x1 - 4.0, y - 3.0),
                                    color: color.scale_alpha(0.9),
                                    size: 10.0.into(),
                                    align_x: iced::Alignment::End.into(),
                                    align_y: iced::Alignment::End.into(),
                                    font: style::MONO,
                                    ..Default::default()
                                });
                            }
                            // phases A-E along the bottom of the range
                            let band_y = y_bottom + 38.0;
                            for (i, (phase, start)) in schematic.phases.iter().enumerate().filter(|_| show_phases) {
                                let from = x_of(*start);
                                let to = schematic.phases.get(i + 1).map_or(x1, |(_, next)| x_of(*next));
                                if !from.is_finite() || !to.is_finite() {
                                    continue;
                                }
                                if i > 0 {
                                    frame.stroke(
                                        &canvas::Path::line(Point::new(from, y_top), Point::new(from, band_y + 6.0)),
                                        canvas::Stroke {
                                            line_dash: canvas::LineDash { segments: &[1.5, 3.0], offset: 0 },
                                            ..Default::default()
                                        }
                                        .with_color(color.scale_alpha(0.6))
                                        .with_width(1.0),
                                    );
                                }
                                frame.fill_text(canvas::Text {
                                    content: format!("Phase {phase}"),
                                    position: Point::new((from + to) / 2.0, band_y),
                                    color: color.scale_alpha(0.9),
                                    size: 10.5.into(),
                                    align_x: iced::Alignment::Center.into(),
                                    align_y: iced::Alignment::Center.into(),
                                    font: style::MONO,
                                    ..Default::default()
                                });
                            }
                        }
                        let text_color = iced::Color::from_rgb8(225, 228, 235);
                        let checks = wyckoff::volume_confirms(&schematic);
                        for (event, check) in schematic.events.iter().zip(checks).filter(|_| show_events) {
                            let x = x_of(event.bar);
                            if !x.is_finite() {
                                continue;
                            }
                            let y = scene.map_primary_plot_with_anchor_f32(event.price as f32, anchor);
                            let point = Point::new(x, y);
                            frame.fill(&canvas::Path::circle(point, 2.5), color);
                            label(frame, point, event.high, event.name.to_owned(), text_color, 11.5);
                            if !show_volume {
                                continue;
                            }
                            // effort vs result: does the volume behave as Wyckoff expects here
                            let (mark, vol_color) = match check {
                                Some(true) => (" ✓", iced::Color::from_rgb8(90, 210, 140)),
                                Some(false) => (" ✗", iced::Color::from_rgb8(240, 170, 70)),
                                None => ("", color.scale_alpha(0.85)),
                            };
                            label(
                                frame,
                                Point::new(x, if event.high { y - 13.0 } else { y + 13.0 }),
                                event.high,
                                format!("vol {:.1}x{mark}", event.volume_ratio),
                                vol_color,
                                9.0,
                            );
                        }
                        let phase = schematic.phases.last().map_or('A', |(p, _)| *p);
                        // the range left of the view: say where it is instead of a bare note
                        let right_x = if live { x1 } else { x_of(schematic.end) };
                        if right_x.is_finite() && right_x < plot.x {
                            notes.push(format!(
                                "Wyckoff: the {} range ended {} bars ago - scroll left to see it",
                                if schematic.accumulation { "accumulation" } else { "distribution" },
                                bars.len().saturating_sub(1 + schematic.end)
                            ));
                        }
                        notes.push(format!(
                            "Wyckoff {}: range {:.2} - {:.2}, {} events, phase {}{}",
                            if schematic.accumulation { "accumulation" } else { "distribution" },
                            schematic.bottom,
                            schematic.top,
                            schematic.events.len(),
                            phase,
                            if schematic.failed {
                                if schematic.accumulation {
                                    " - broke down: no spring recovery, the range failed"
                                } else {
                                    " - broke up: no UTAD failure, the range failed"
                                }
                            } else {
                                ""
                            }
                        ));
                    }
                }
            }
            for (i, note) in notes.iter().enumerate() {
                frame.fill_text(canvas::Text {
                    content: note.clone(),
                    position: Point::new(plot.x + 8.0, plot.y + plot.height - 22.0 - 14.0 * i as f32),
                    color: iced::Color::from_rgba8(160, 165, 178, 0.85),
                    size: 10.5.into(),
                    align_x: iced::Alignment::Start.into(),
                    align_y: iced::Alignment::End.into(),
                    font: style::MONO,
                    ..Default::default()
                });
            }
        });
        tags
    }
}

impl KlineWidget<'_> {
    /// Volume bubbles on the candles while "VAYNEX Volume Bubbles" is on the chart: a bubble
    /// where a candle's volume is at least 2x its 20-bar average, sized by that ratio, green when
    /// buyers were the aggressors (delta > 0) and red when sellers were; a white ring marks
    /// absorption (heavy volume, small body: the other side absorbed the aggression).
    fn paint_volume_bubbles(&self, frame: &mut painting::PaintInputs, scene: &Scene) {
        let _alpha = self.indicator_alpha("core.vaynex-volume-bubbles");
        let Some(instance) = self
            .instances_shown()
            .find(|instance| instance.kind.as_str() == "core.vaynex-volume-bubbles")
        else {
            return;
        };
        let config = instance.config.value();
        let input =
            |name: &str, default: f64| config.get(name).and_then(|v| v.as_f64()).unwrap_or(default);
        let show_pct = input("show_pct", 2.0).clamp(0.2, 20.0);
        let min_vs_avg = input("min_vs_avg", 4.0).clamp(1.0, 20.0);
        let text_input = |name: &str, default: &str| {
            config
                .get(name)
                .and_then(|v| v.as_str())
                .unwrap_or(default)
                .to_owned()
        };
        let labels = BubbleLabels {
            show: config
                .get("show_values")
                .and_then(|v| v.as_bool())
                .unwrap_or(true),
            quote: text_input("value_unit", "Quote $") != "Base",
            min_radius: input("label_min", 8.0).clamp(3.0, 30.0) as f32,
            inside: text_input("label_pos", "Beside") == "Inside",
            size: input("label_size", 10.0).clamp(7.0, 16.0) as f32,
            buy: config_color(
                config,
                "label_buy_color",
                iced::Color::from_rgb8(150, 240, 200),
            ),
            sell: config_color(
                config,
                "label_sell_color",
                iced::Color::from_rgb8(255, 170, 175),
            ),
        };
        let look = BubbleLook {
            buy: config_color(config, "buy_color", iced::Color::from_rgb8(38, 200, 140)),
            sell: config_color(config, "sell_color", iced::Color::from_rgb8(240, 80, 90)),
            fill: input("fill_opacity", 100.0).clamp(0.0, 250.0) as f32 / 100.0,
            size: input("size", 1.0).clamp(0.3, 3.0) as f32,
            ring: config
                .get("show_ring")
                .and_then(|v| v.as_bool())
                .unwrap_or(true),
        };
        let Some(series) = self.coordinates().series.first() else {
            return;
        };
        let points: Vec<&data::chart::kline::bar::KlineDataPoint> = match series.points() {
            data::chart::kline::series::KlineSeriesPoints::Time(points) => {
                points.map(|(_, point)| point).collect()
            }
            _ => return,
        };
        if self.paint_volume_clusters(frame, scene, &points, show_pct, min_vs_avg, labels, look) {
            return;
        }
        let klines: Vec<exchange::Kline> = points.iter().map(|p| p.kline).collect();
        if klines.len() < 22 {
            return;
        }
        let plot = *scene.primary_plot();
        let anchor = scene
            .primary
            .series_percent_anchors
            .first()
            .copied()
            .flatten();
        let spacing = scene.logical_bar_spacing().max(1.0);
        let volume = |k: &exchange::Kline| k.volume.total().to_f64();
        let market = series.ticker_info.market_type();
        let mut placed: Vec<BubbleLabel> = Vec::new();
        frame.with_clip(plot, |frame| {
            for i in 20..klines.len() {
                let k = &klines[i];
                let average = klines[i - 20..i].iter().map(volume).sum::<f64>() / 20.0;
                if average <= 0.0 {
                    continue;
                }
                let ratio = volume(k) / average;
                if ratio < 2.0 {
                    continue;
                }
                let Some(x) = scene
                    .x
                    .axis
                    .unit_from_time_f32(k.time)
                    .map(|unit| scene.map_x_plot_f32(unit))
                else {
                    continue;
                };
                if x < plot.x - 40.0 || x > plot.x + plot.width + 40.0 {
                    continue;
                }
                let (high, low, open, close) = (
                    k.high.to_f64(),
                    k.low.to_f64(),
                    k.open.to_f64(),
                    k.close.to_f64(),
                );
                // aggressor side: the exchange's buy / sell split, else the candle's direction
                let delta = match k.volume {
                    exchange::Volume::BuySell(buy, sell) => buy.to_f64() - sell.to_f64(),
                    exchange::Volume::TotalOnly(_) => close - open,
                };
                let color = if delta >= 0.0 { look.buy } else { look.sell };
                let y = scene
                    .map_primary_plot_with_anchor_f32(((high + low + close) / 3.0) as f32, anchor);
                let radius = (spacing * 0.9 * (ratio as f32).sqrt()).clamp(3.0, 28.0) * look.size;
                let center = Point::new(x, y);
                placed.push(BubbleLabel {
                    center,
                    radius,
                    base: base_size(market, volume(k), (high + low + close) / 3.0),
                    price: (high + low + close) / 3.0,
                    buy: delta >= 0.0,
                });
                frame.fill(
                    &canvas::Path::circle(center, radius),
                    color.scale_alpha((0.38 * look.fill).min(1.0)),
                );
                frame.stroke(
                    &canvas::Path::circle(center, radius),
                    canvas::Stroke::default()
                        .with_color(color.scale_alpha(0.9))
                        .with_width(1.0),
                );
                let range = high - low;
                if look.ring && range > 0.0 && (close - open).abs() < 0.3 * range && ratio >= 2.5 {
                    frame.stroke(
                        &canvas::Path::circle(center, radius + 2.5),
                        canvas::Stroke::default()
                            .with_color(iced::Color::from_rgba8(235, 235, 240, 0.85))
                            .with_width(1.2),
                    );
                }
            }
            paint_bubble_labels(frame, plot, placed, labels);
        });
    }
}

/// "VAYNEX Volume Bubbles" label inputs.
#[derive(Clone, Copy)]
struct BubbleLabels {
    pub show: bool,
    /// Value in quote currency (volume x price, "$5.8M"); false = size in the base asset.
    pub quote: bool,
    /// Bubbles smaller than this radius (px) stay unlabelled.
    pub min_radius: f32,
    /// Text centred in the bubble; false = beside it, on the right.
    pub inside: bool,
    pub size: f32,
    pub buy: iced::Color,
    pub sell: iced::Color,
}

/// One drawn bubble that may get a value label.
struct BubbleLabel {
    pub center: Point,
    pub radius: f32,
    /// Traded size in the base asset.
    pub base: f64,
    /// Where it traded (for the quote value).
    pub price: f64,
    pub buy: bool,
}

/// A traded size as the chart stores it, in the base asset: VAYNEX can keep volume in quote
/// currency (the Quote size unit) and inverse perpetuals count it in quote contracts.
pub(crate) fn base_size(market: exchange::adapter::MarketKind, qty: f64, price: f64) -> f64 {
    let in_quote = exchange::unit::qty::volume_size_unit() == exchange::SizeUnit::Quote;
    if price > 0.0 && (in_quote || market == exchange::adapter::MarketKind::InversePerps) {
        qty / price
    } else {
        qty
    }
}

/// "$5.8M", "$950K", "$12.1M": a traded value in quote currency, OpenMarket style.
pub(crate) fn money_label(value: f64) -> String {
    let (v, unit) = match value.abs() {
        v if v >= 1e9 => (value / 1e9, "B"),
        v if v >= 1e6 => (value / 1e6, "M"),
        v if v >= 1e3 => (value / 1e3, "K"),
        _ => (value, ""),
    };
    if v.abs() >= 100.0 || unit.is_empty() {
        format!("${v:.0}{unit}")
    } else {
        format!("${v:.1}{unit}")
    }
}

/// A size in the base asset: "12.4", "1.25K".
pub(crate) fn base_label(value: f64) -> String {
    match value.abs() {
        v if v >= 1e6 => format!("{:.2}M", value / 1e6),
        v if v >= 1e3 => format!("{:.2}K", value / 1e3),
        v if v >= 100.0 => format!("{value:.0}"),
        v if v >= 1.0 => format!("{value:.1}"),
        _ => format!("{value:.3}"),
    }
}

/// Value labels on the bubbles, the biggest first; a label that would overlap one already
/// placed (or leave the plot) is skipped, so they never pile up.
fn paint_bubble_labels(
    frame: &mut painting::PaintInputs,
    plot: Rectangle,
    mut bubbles: Vec<BubbleLabel>,
    labels: BubbleLabels,
) {
    if !labels.show {
        return;
    }
    bubbles.retain(|b| b.radius >= labels.min_radius);
    bubbles.sort_by(|a, b| (b.base * b.price).total_cmp(&(a.base * a.price)));
    let char_w = labels.size * 0.62;
    let mut taken: Vec<Rectangle> = Vec::new();
    for bubble in bubbles {
        let content = if labels.quote {
            money_label(bubble.base * bubble.price)
        } else {
            base_label(bubble.base)
        };
        let width = content.chars().count() as f32 * char_w + 2.0;
        let height = labels.size + 2.0;
        let (left, align) = if labels.inside {
            (bubble.center.x - width * 0.5, iced::Alignment::Center)
        } else {
            (
                bubble.center.x + bubble.radius + 3.0,
                iced::Alignment::Start,
            )
        };
        let rect = Rectangle::new(
            Point::new(left, bubble.center.y - height * 0.5),
            Size::new(width, height),
        );
        if rect.x < plot.x
            || rect.x + rect.width > plot.x + plot.width
            || rect.y < plot.y
            || rect.y + rect.height > plot.y + plot.height
        {
            continue;
        }
        if taken.iter().any(|t| t.intersects(&rect)) {
            continue;
        }
        taken.push(rect);
        let color = if bubble.buy { labels.buy } else { labels.sell };
        frame.fill_text(canvas::Text {
            content,
            position: Point::new(
                if labels.inside {
                    bubble.center.x
                } else {
                    left + 1.0
                },
                bubble.center.y,
            ),
            color,
            size: labels.size.into(),
            align_x: align.into(),
            align_y: iced::Alignment::Center.into(),
            font: style::MONO,
            ..Default::default()
        });
    }
}

/// "VAYNEX Volume Bubbles" style inputs.
#[derive(Clone, Copy)]
struct BubbleLook {
    buy: iced::Color,
    sell: iced::Color,
    /// Fill opacity against the default (1.0).
    fill: f32,
    /// Bubble size against the default (1.0).
    size: f32,
    /// The white ring round absorption bubbles (small body, big volume).
    ring: bool,
}

impl KlineWidget<'_> {
    /// Volume bubbles from the footprint: the price levels with the most traded volume on
    /// screen, each at its exact price, area proportional to that volume. False when the
    /// visible candles carry no trades (the candle-volume bubbles are drawn instead).
    fn paint_volume_clusters(
        &self,
        frame: &mut painting::PaintInputs,
        scene: &Scene,
        points: &[&data::chart::kline::bar::KlineDataPoint],
        show_pct: f64,
        min_vs_avg: f64,
        labels: BubbleLabels,
        look: BubbleLook,
    ) -> bool {
        let plot = *scene.primary_plot();
        let anchor = scene
            .primary
            .series_percent_anchors
            .first()
            .copied()
            .flatten();
        let spacing = scene.logical_bar_spacing().max(1.0);
        // (x, price, volume, delta, small body)
        let mut cells: Vec<(f32, f64, f64, f64, bool)> = Vec::new();
        for point in points {
            if point.footprint.trades.is_empty() {
                continue;
            }
            let Some(x) = scene
                .x
                .axis
                .unit_from_time_f32(point.kline.time)
                .map(|u| scene.map_x_plot_f32(u))
            else {
                continue;
            };
            if x < plot.x - 30.0 || x > plot.x + plot.width + 30.0 {
                continue;
            }
            let k = &point.kline;
            let range = k.high.to_f64() - k.low.to_f64();
            let small_body =
                range > 0.0 && (k.close.to_f64() - k.open.to_f64()).abs() < 0.3 * range;
            for (price, cell) in &point.footprint.trades {
                let (buy, sell) = (cell.buy_qty.to_f64(), cell.sell_qty.to_f64());
                if buy + sell > 0.0 {
                    cells.push((x, price.to_f64(), buy + sell, buy - sell, small_body));
                }
            }
        }
        if cells.len() < 20 {
            return false;
        }
        let mut volumes: Vec<f64> = cells.iter().map(|c| c.2).collect();
        let average = volumes.iter().sum::<f64>() / volumes.len() as f64;
        let rank = ((volumes.len() as f64) * (1.0 - show_pct / 100.0)).floor() as usize;
        let rank = rank.min(volumes.len() - 1);
        let (_, cut, _) = volumes.select_nth_unstable_by(rank, |a, b| a.total_cmp(b));
        let threshold = cut.max(average * min_vs_avg);
        let biggest = cells.iter().map(|c| c.2).fold(0.0_f64, f64::max);
        if biggest <= 0.0 {
            return true;
        }
        let max_radius = (spacing * 1.6).clamp(10.0, 34.0) * look.size;
        let min_radius = 3.5_f32 * look.size;
        let mut picked: Vec<_> = cells.into_iter().filter(|c| c.2 >= threshold).collect();
        // small ones first: the big bubbles stay on top
        picked.sort_by(|a, b| a.2.total_cmp(&b.2));
        let market = self
            .series
            .first()
            .map_or(exchange::adapter::MarketKind::Spot, |s| {
                s.ticker_info.market_type()
            });
        let mut placed: Vec<BubbleLabel> = Vec::new();
        frame.with_clip(plot, |frame| {
            for (x, price, volume, delta, small_body) in picked {
                let y = scene.map_primary_plot_with_anchor_f32(price as f32, anchor);
                if !(plot.y - 40.0..=plot.y + plot.height + 40.0).contains(&y) {
                    continue;
                }
                // area proportional to volume
                let radius = (max_radius * (volume / biggest).sqrt() as f32).max(min_radius);
                let imbalance = (delta.abs() / volume).clamp(0.0, 1.0) as f32;
                let color = if delta >= 0.0 { look.buy } else { look.sell };
                let center = Point::new(x, y);
                frame.fill(
                    &canvas::Path::circle(center, radius),
                    color.scale_alpha(((0.18 + 0.4 * imbalance) * look.fill).min(1.0)),
                );
                frame.stroke(
                    &canvas::Path::circle(center, radius),
                    canvas::Stroke::default()
                        .with_color(color.scale_alpha(0.95))
                        .with_width(1.2),
                );
                if look.ring && small_body && volume >= biggest * 0.5 {
                    frame.stroke(
                        &canvas::Path::circle(center, radius + 2.5),
                        canvas::Stroke::default()
                            .with_color(iced::Color::from_rgba8(235, 235, 240, 0.85))
                            .with_width(1.2),
                    );
                }
                placed.push(BubbleLabel {
                    center,
                    radius,
                    base: base_size(market, volume, price),
                    price,
                    buy: delta >= 0.0,
                });
            }
            paint_bubble_labels(frame, plot, placed, labels);
        });
        true
    }

    /// Liquidation heatmap (estimated from the exchange's open interest) behind the candles,
    /// with the live levels stacked by leverage on the right edge, while "VAYNEX Liquidation
    /// Heatmap" is on the chart.
    fn paint_liquidation_map(&self, frame: &mut painting::PaintInputs, scene: &Scene) {
        let _alpha = self.indicator_alpha("core.vaynex-liquidation-heatmap");
        if !self
            .instances_shown()
            .any(|instance| instance.kind.as_str() == "core.vaynex-liquidation-heatmap")
        {
            return;
        }
        let Some(series) = self.coordinates().series.first() else {
            return;
        };
        let plot = *scene.primary_plot();
        let note = |frame: &mut painting::PaintInputs, text: &str| {
            frame.fill_text(canvas::Text {
                content: text.to_owned(),
                position: Point::new(plot.x + plot.width - 8.0, plot.y + 8.0),
                color: iced::Color::from_rgb8(200, 160, 255),
                size: 11.0.into(),
                align_x: iced::Alignment::End.into(),
                align_y: iced::Alignment::Start.into(),
                font: style::MONO,
                ..Default::default()
            });
        };
        let Some(oi) = series.open_interest().filter(|oi| !oi.values.is_empty()) else {
            note(
                frame,
                "LIQUIDATION HEATMAP · waiting for open interest (perpetual futures only)",
            );
            return;
        };
        let mut klines: Vec<exchange::Kline> = match series.points() {
            data::chart::kline::series::KlineSeriesPoints::Time(points) => {
                points.map(|(_, point)| point.kline).collect()
            }
            _ => return,
        };
        if klines.len() > 1500 {
            klines.drain(..klines.len() - 1500);
        }
        let levels = liquidation_map::levels(&klines, &oi.values);
        if levels.is_empty() {
            note(
                frame,
                "LIQUIDATION HEATMAP · no open-interest build-up in the loaded range",
            );
            return;
        }
        let anchor = scene
            .primary
            .series_percent_anchors
            .first()
            .copied()
            .flatten();
        let y_of = |price: f64| scene.map_primary_plot_with_anchor_f32(price as f32, anchor);
        let xs: Vec<f32> = klines
            .iter()
            .map(|k| {
                scene
                    .x
                    .axis
                    .unit_from_time_f32(k.time)
                    .map_or(f32::NAN, |unit| scene.map_x_plot_f32(unit))
            })
            .collect();
        let right_edge = plot.x + plot.width;
        // normalise on the 98th percentile so one huge level does not wash the rest out
        let mut amounts: Vec<f64> = levels
            .iter()
            .map(|l| l.amount)
            .filter(|a| *a > 0.0)
            .collect();
        amounts.sort_by(f64::total_cmp);
        let scale = amounts
            .get(amounts.len().saturating_sub(1) * 98 / 100)
            .copied()
            .unwrap_or(1.0)
            .max(f64::EPSILON);
        const LIQ: &str = "core.vaynex-liquidation-heatmap";
        let band = self.input_f64(LIQ, "band", 3.0).clamp(1.0, 12.0) as f32;
        let intensity = self.input_f64(LIQ, "intensity", 1.0).clamp(0.3, 3.0) as f32;
        let hide_below = self.input_f64(LIQ, "hide_below", 2.0).clamp(0.0, 50.0) as f32 / 100.0;
        let show_live = self.input_bool(LIQ, "show_live", true);
        let live_width = self.input_f64(LIQ, "live_width", 22.0).clamp(5.0, 60.0) as f32 / 100.0;
        let show_legend = self.input_bool(LIQ, "show_legend", true);
        // "Heat" keeps the cold-to-hot ramp; "Single colour" shades the picked colour
        let single = (self.input_str(LIQ, "scheme", "Heat") == "Single colour")
            .then(|| self.input_color(LIQ, "single_color", iced::Color::from_rgb8(200, 160, 255)));
        let heat = |t: f32| match single {
            Some(color) => color,
            None => liquidation_map::heat_color(t),
        };
        frame.with_clip(plot, |frame| {
            for level in &levels {
                let t = (level.amount / scale) as f32 * intensity;
                if t < hide_below.max(0.02) {
                    continue;
                }
                let y = y_of(level.price);
                if y < plot.y || y > plot.y + plot.height {
                    continue;
                }
                let x0 = xs.get(level.start).copied().unwrap_or(f32::NAN);
                let x1 = level
                    .end
                    .and_then(|end| xs.get(end).copied())
                    .unwrap_or(right_edge);
                if !x0.is_finite() || x1 < plot.x || x0 > right_edge {
                    continue;
                }
                frame.fill_rectangle(
                    Point::new(x0.max(plot.x), y - band * 0.5),
                    Size::new((x1 - x0.max(plot.x)).max(1.0), band),
                    heat(t.min(1.0)).scale_alpha(0.22 + 0.6 * t.min(1.0)),
                );
            }

            if !show_live {
                return;
            }
            // live (not yet liquidated) levels by price, stacked by leverage, at the right edge
            let rows = 160usize;
            let mut bins = vec![[0.0f64; 4]; rows];
            for level in levels.iter().filter(|l| l.end.is_none()) {
                let y = y_of(level.price);
                if y < plot.y || y > plot.y + plot.height {
                    continue;
                }
                let row = (((y - plot.y) / plot.height) * rows as f32) as usize;
                bins[row.min(rows - 1)][level.tier] += level.amount;
            }
            let max_bin = bins
                .iter()
                .map(|b| b.iter().sum::<f64>())
                .fold(0.0, f64::max);
            if max_bin > 0.0 {
                let row_h = plot.height / rows as f32;
                let width = plot.width * live_width;
                for (row, tiers) in bins.iter().enumerate() {
                    let mut x = right_edge;
                    for (tier, amount) in tiers.iter().enumerate() {
                        let w = (amount / max_bin) as f32 * width;
                        if w < 0.5 {
                            continue;
                        }
                        x -= w;
                        frame.fill_rectangle(
                            Point::new(x, plot.y + row as f32 * row_h),
                            Size::new(w, (row_h - 0.5).max(1.0)),
                            liquidation_map::tier_color(tier).scale_alpha(0.75),
                        );
                    }
                }
            }
            if !show_legend {
                return;
            }
            let legend = ["10x", "25x", "50x", "100x"];
            let mut x = right_edge - 8.0;
            for (tier, name) in legend.iter().enumerate().rev() {
                frame.fill_text(canvas::Text {
                    content: format!("■ {name}"),
                    position: Point::new(x, plot.y + plot.height - 8.0),
                    color: liquidation_map::tier_color(tier),
                    size: 10.5.into(),
                    align_x: iced::Alignment::End.into(),
                    align_y: iced::Alignment::End.into(),
                    font: style::MONO,
                    ..Default::default()
                });
                x -= (name.len() as f32 + 3.0) * 6.3;
            }
            frame.fill_text(canvas::Text {
                content: "LIQUIDATION LEVELS (est. from OI)".to_owned(),
                position: Point::new(x, plot.y + plot.height - 8.0),
                color: iced::Color::from_rgb8(200, 160, 255),
                size: 10.5.into(),
                align_x: iced::Alignment::End.into(),
                align_y: iced::Alignment::End.into(),
                font: style::MONO,
                ..Default::default()
            });
        });
    }
}

impl KlineWidget<'_> {
    /// GoldFlow TREND BIAS table, bottom-right of the price panel, while "VAYNEX Trend Bias" is
    /// on the chart (MT5 DrawBiasPanel).
    fn paint_trend_bias(&self, frame: &mut painting::PaintInputs, scene: &Scene) {
        let _alpha = self.indicator_alpha("core.vaynex-trend-bias");
        if !self
            .instances_shown()
            .any(|instance| instance.kind.as_str() == "core.vaynex-trend-bias")
        {
            return;
        }
        let Some(series) = self.coordinates().series.first() else {
            return;
        };
        let klines: Vec<exchange::Kline> = match series.points() {
            data::chart::kline::series::KlineSeriesPoints::Time(points) => {
                points.map(|(_, point)| point.kline).collect()
            }
            _ => return,
        };
        let rows = goldflow_bias::rows(&klines, data::htf_key(&series.ticker_info));
        let (flow_text, flow_color) = goldflow_bias::flow_line(&rows);
        const TB: &str = "core.vaynex-trend-bias";
        // the table's default colours, swapped for the picked ones
        let up = self.input_color(TB, "up_color", iced::Color::from_rgb8(70, 225, 130));
        let down = self.input_color(TB, "down_color", iced::Color::from_rgb8(245, 90, 90));
        let flat = self.input_color(TB, "flat_color", iced::Color::from_rgb8(120, 124, 134));
        let recolor = |color: iced::Color| {
            if same_rgb(color, iced::Color::from_rgb8(70, 225, 130)) {
                up
            } else if same_rgb(color, iced::Color::from_rgb8(245, 90, 90)) {
                down
            } else if same_rgb(color, iced::Color::from_rgb8(120, 124, 134)) {
                flat
            } else {
                color
            }
        };
        let mut lines: Vec<(String, iced::Color)> = vec![
            (
                "▸ TREND BIAS".to_owned(),
                iced::Color::from_rgb8(150, 175, 200),
            ),
            (flow_text, recolor(flow_color)),
        ];
        lines.extend(rows.iter().map(|row| (row.text(), recolor(row.color()))));

        let plot = *scene.primary_plot();
        let size = self.input_f64(TB, "text_size", 11.0).clamp(8.0, 16.0) as f32;
        let row_h = size + 4.0;
        let position = self.input_str(TB, "position", "Bottom right");
        let width = lines
            .iter()
            .map(|(text, _)| text.chars().count() as f32 * size * 0.6)
            .fold(0.0, f32::max)
            + 16.0;
        let height = lines.len() as f32 * row_h + 10.0;
        let right_side = position.ends_with("right");
        let left = if right_side {
            plot.x + plot.width - width - 8.0
        } else {
            plot.x + 8.0
        };
        let top = if position.starts_with("Top") {
            plot.y + 8.0 + 60.0
        } else {
            plot.y + plot.height - height - 8.0
        };
        if left < plot.x || top < plot.y {
            return;
        }
        let background = self.input_f64(TB, "background", 0.0).clamp(0.0, 100.0) as f32 / 100.0;
        frame.fill_rectangle(
            Point::new(left, top),
            Size::new(width, height),
            iced::Color::from_rgba8(12, 14, 19, background),
        );
        for (i, (text, color)) in lines.into_iter().enumerate() {
            frame.fill_text(canvas::Text {
                content: text,
                position: Point::new(left + 8.0, top + 5.0 + row_h * (i as f32 + 0.5)),
                color,
                size: size.into(),
                align_x: iced::Alignment::Start.into(),
                align_y: iced::Alignment::Center.into(),
                font: style::MONO,
                ..Default::default()
            });
        }
    }
}

impl KlineWidget<'_> {
    /// GoldFlow order blocks (MT5 DrawOrderBlocks) while "VAYNEX Order Blocks" is on the chart:
    /// a line at each fresh block's proximal edge from its candle to 10 bars past the live bar,
    /// labelled "OB M5·H1↑ fresh 3870.31", brighter and thicker the higher its time frame.
    /// "VAYNEX Daily Zones" (gold, input "Untouched older weekly / monthly H / L"): weekly and
    /// monthly highs / lows that price has not traded back to since - the two nearest on each
    /// side, up to 26 weeks / 24 months back - from the exchange's weekly and daily bars, so they
    /// reach far past the chart's own history. Dashed, labelled "UNTOUCHED W-HIGH 5w ago".
    fn paint_untouched_levels(
        &self,
        frame: &mut painting::PaintInputs,
        scene: &Scene,
    ) -> Vec<(f64, iced::Color)> {
        let _alpha = self.indicator_alpha("core.vaynex-daily-zones");
        let mut tags = Vec::new();
        let Some(instance) = self
            .instances_shown()
            .find(|instance| instance.kind.as_str() == "core.vaynex-daily-zones")
        else {
            return tags;
        };
        if !instance
            .config
            .value()
            .get("show_naked")
            .and_then(|v| v.as_bool())
            .unwrap_or(true)
        {
            return tags;
        }
        let Some(series) = self.coordinates().series.first() else {
            return tags;
        };
        if data::asset_code(&series.ticker_info) != 1 {
            return tags;
        }
        let key = data::htf_key(&series.ticker_info);
        let Some(last) = series.latest_point().map(|point| point.kline) else {
            return tags;
        };
        let now = last.time.as_u64() as i64;
        // (bars back, price) of the untouched highs / lows: nearest first
        let untouched = |code: &str, depth: usize| -> (Vec<(usize, f64)>, Vec<(usize, f64)>) {
            let Some(bars) = data::htf::bars_for(key, code) else {
                return (Vec::new(), Vec::new());
            };
            let current = bars.partition_point(|bar| bar.time <= now);
            if current == 0 {
                return (Vec::new(), Vec::new());
            }
            let current = current - 1;
            // the live price belongs to the newest bar too
            let mut later_high = bars[current].high.max(last.high.to_f64());
            let mut later_low = bars[current].low.min(last.low.to_f64());
            let (mut highs, mut lows) = (Vec::new(), Vec::new());
            for ago in 1..=depth.min(current) {
                let bar = bars[current - ago];
                // the previous bar itself is already drawn (PW / PM high and low)
                if ago >= 2 {
                    if bar.high > later_high {
                        highs.push((ago, bar.high));
                    }
                    if bar.low < later_low {
                        lows.push((ago, bar.low));
                    }
                }
                later_high = later_high.max(bar.high);
                later_low = later_low.min(bar.low);
            }
            highs.sort_by(|a, b| a.1.total_cmp(&b.1));
            lows.sort_by(|a, b| b.1.total_cmp(&a.1));
            highs.truncate(2);
            lows.truncate(2);
            (highs, lows)
        };
        let (week_highs, week_lows) = untouched("W", 26);
        let (month_highs, month_lows) = untouched("M", 24);
        let weekly = iced::Color::from_rgb8(255, 205, 90);
        let monthly = iced::Color::from_rgb8(190, 110, 255);
        let plot = *scene.primary_plot();
        let anchor = scene
            .primary
            .series_percent_anchors
            .first()
            .copied()
            .flatten();
        let bar_px = scene.logical_bar_spacing().max(1.0);
        let x_last = scene
            .x
            .axis
            .unit_from_time_f32(last.time)
            .map_or(plot.x + plot.width, |unit| scene.map_x_plot_f32(unit));
        // the same span as the daily zones: the last 80 bars
        let x_start = (x_last - 80.0 * bar_px).max(plot.x);
        let x_end = (x_last + 2.0 * bar_px).min(plot.x + plot.width);
        let mut off_above: Option<(f64, String, iced::Color)> = None;
        let mut off_below: Option<(f64, String, iced::Color)> = None;
        frame.with_clip(plot, |frame| {
            for (levels, name, unit, color) in [
                (&week_highs, "W-HIGH", "w", weekly),
                (&week_lows, "W-LOW", "w", weekly),
                (&month_highs, "M-HIGH", "m", monthly),
                (&month_lows, "M-LOW", "m", monthly),
            ] {
                for (rank, (ago, price)) in levels.iter().enumerate() {
                    let y = scene.map_primary_plot_with_anchor_f32(*price as f32, anchor);
                    if !y.is_finite() || y < plot.y || y > plot.y + plot.height {
                        // off the view: the nearest one each way gets an edge pointer below
                        let above = y < plot.y;
                        let slot = if above {
                            &mut off_above
                        } else {
                            &mut off_below
                        };
                        let nearer = slot
                            .as_ref()
                            .is_none_or(|(p, ..)| if above { price < p } else { price > p });
                        if nearer {
                            *slot =
                                Some((*price, format!("UNTOUCHED {name} {ago}{unit} ago"), color));
                        }
                        continue;
                    }
                    frame.stroke(
                        &canvas::Path::line(Point::new(x_start, y), Point::new(x_end, y)),
                        canvas::Stroke {
                            line_dash: canvas::LineDash {
                                segments: &[6.0, 4.0],
                                offset: 0,
                            },
                            ..Default::default()
                        }
                        .with_color(color.scale_alpha(if rank == 0 { 0.95 } else { 0.7 }))
                        .with_width(if rank == 0 { 2.0 } else { 1.2 }),
                    );
                    painting::marks::push_level_label(painting::marks::LevelLabelOut {
                        price: *price,
                        y,
                        end_x: x_end,
                        text: format!("◆ UNTOUCHED {name} {ago}{unit} ago {price:.2}"),
                        color,
                    });
                    tags.push((*price, color));
                }
            }
            // like the OI zones: where the nearest untouched level beyond the view is
            for (level, above) in [(off_above.take(), true), (off_below.take(), false)] {
                let Some((price, name, color)) = level else {
                    continue;
                };
                let content = format!("{} {name} {price:.2}", if above { "▲" } else { "▼" });
                let at = Point::new(
                    plot.x + plot.width - 8.0,
                    if above {
                        plot.y + 38.0
                    } else {
                        plot.y + plot.height - 40.0
                    },
                );
                let width = labels::text_width(&content, 10.5);
                painting::marks::reserve_label_slot(at.x - width - 3.0, at.x + 3.0, at.y, 14.0);
                frame.fill_text(canvas::Text {
                    content,
                    position: at,
                    color,
                    size: 10.5.into(),
                    align_x: iced::Alignment::End.into(),
                    align_y: iced::Alignment::Center.into(),
                    font: style::MONO,
                    ..Default::default()
                });
            }
        });
        tags
    }

    /// Economic calendar events (Forex Factory, by the calendar panel's chart filter - USD high
    /// impact by default): a faint dashed line at the release time, past or ahead of the last
    /// bar, and a flag at the bottom of the price pane with the currency and the event name.
    fn paint_calendar_events(
        &self,
        frame: &mut painting::PaintInputs,
        scene: &Scene,
        palette: &Extended,
    ) {
        if !matches!(self.coordinates().basis, Basis::Time(_)) {
            return;
        }
        let events = data::calendar::chart_events();
        if events.is_empty() {
            return;
        }
        let plot = *scene.primary_plot();
        // in Bar Replay "now" is the replay's bar: releases after it are still to come
        let now = sync::replay_marks()
            .filter(|marks| marks.now > 0)
            .map_or(exchange::clock::now_ms() as i64, |marks| marks.now as i64);
        // events at the same minute share one marker
        let mut groups: Vec<(i64, Vec<&data::calendar::Event>)> = Vec::new();
        for event in &events {
            match groups.last_mut() {
                Some((time, list)) if *time == event.time_ms => list.push(event),
                _ => groups.push((event.time_ms, vec![event])),
            }
        }
        // newest first: the coming release keeps its label when two would overlap
        let mut taken_left = f32::MAX;
        frame.with_clip(plot, |frame| {
            for (time, list) in groups.iter().rev() {
                let Some(unit) = scene
                    .x
                    .axis
                    .unit_from_time_f32(exchange::UnixMs::new((*time).max(0) as u64))
                else {
                    continue;
                };
                let x = scene.map_x_plot_f32(unit);
                if x < plot.x - 1.0 || x > plot.x + plot.width + 1.0 {
                    continue;
                }
                let high = list
                    .iter()
                    .any(|e| e.impact == data::calendar::Impact::High);
                let color = crate::modal::calendar::impact_color(if high {
                    data::calendar::Impact::High
                } else {
                    data::calendar::Impact::Medium
                });
                let ahead = *time > now;
                frame.stroke(
                    &canvas::Path::line(Point::new(x, plot.y), Point::new(x, plot.y + plot.height)),
                    canvas::Stroke {
                        line_dash: canvas::LineDash {
                            segments: &[3.0, 4.0],
                            offset: 0,
                        },
                        ..Default::default()
                    }
                    .with_color(color.scale_alpha(if ahead { 0.55 } else { 0.3 }))
                    .with_width(1.0),
                );
                // flag: currency + first title (+ how many more), skipped where it would overlap
                let first = list[0];
                let mut name: String = first.title.chars().take(22).collect();
                if list.len() > 1 {
                    name.push_str(&format!(" +{}", list.len() - 1));
                }
                let label = format!("{} {name}", first.country);
                let w = label.chars().count() as f32 * 6.0 + 10.0;
                // at the right edge the flag hangs to the left of its line
                let left = if x + w > plot.x + plot.width {
                    x - w + 1.0
                } else {
                    x - 1.0
                };
                if left + w > taken_left - 4.0 {
                    // still the small square on the line
                    frame.fill_rectangle(
                        Point::new(x - 3.0, plot.y + plot.height - 9.0),
                        Size::new(6.0, 6.0),
                        color,
                    );
                    continue;
                }
                taken_left = left;
                let top = plot.y + plot.height - 18.0;
                let bar_x = if left < x - 2.0 { left + w - 3.0 } else { left };
                frame.fill_rectangle(Point::new(bar_x, top), Size::new(3.0, 15.0), color);
                frame.fill_text(canvas::Text {
                    content: label,
                    position: Point::new(left + 6.0, top + 7.5),
                    color: palette
                        .background
                        .base
                        .text
                        .scale_alpha(if ahead { 1.0 } else { 0.65 }),
                    size: 10.0.into(),
                    align_y: iced::Alignment::Center.into(),
                    font: style::MONO,
                    ..Default::default()
                });
            }
        });
    }

    fn paint_order_blocks(
        &self,
        frame: &mut painting::PaintInputs,
        scene: &Scene,
    ) -> Vec<(f64, iced::Color)> {
        let _alpha = self.indicator_alpha("core.vaynex-order-blocks");
        let mut tags = Vec::new();
        let Some(instance) = self
            .instances_shown()
            .find(|instance| instance.kind.as_str() == "core.vaynex-order-blocks")
        else {
            return tags;
        };
        // the indicator's inputs: MT5 InpOBFresh / InpOBMaxDistPct
        let config = instance.config.value();
        let settings = goldflow_ob::ObSettings {
            fresh_only: config
                .get("only_fresh")
                .and_then(|v| v.as_bool())
                .unwrap_or(true),
            max_dist_pct: config
                .get("max_dist")
                .and_then(|v| v.as_f64())
                .unwrap_or(8.0),
            max_dist_abs: None,
        };
        let bull_default = iced::Color::from_rgb8(90, 230, 140);
        let bear_default = iced::Color::from_rgb8(255, 120, 120);
        let bull = config_color(config, "bull_color", bull_default);
        let bear = config_color(config, "bear_color", bear_default);
        let width_scale = config
            .get("line_width")
            .and_then(|v| v.as_f64())
            .unwrap_or(1.0)
            .clamp(0.5, 4.0) as f32;
        let show_labels = config
            .get("show_labels")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let show_tags = config
            .get("show_tags")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let XAxis::Time { timeframe, .. } = scene.x.axis else {
            return tags;
        };
        let Some(series) = self.coordinates().series.first() else {
            return tags;
        };
        let bar_count = series.point_count();
        let key = (
            "order blocks",
            held::bars_key(series),
            timeframe.to_milliseconds(),
            format!("{settings:?}"),
        );
        let found = held::held(key, || {
            let klines: Vec<exchange::Kline> = match series.points() {
                data::chart::kline::series::KlineSeriesPoints::Time(points) => {
                    points.map(|(_, point)| point.kline).collect()
                }
                _ => return Vec::new(),
            };
            goldflow_ob::order_blocks(
                &klines,
                timeframe.to_milliseconds(),
                settings,
                data::htf_key(&series.ticker_info),
                data::asset_code(&series.ticker_info) == 2,
            )
        });
        let mut blocks = (*found).clone();
        if config.get("show_odds").and_then(|v| v.as_bool()) == Some(false) {
            for block in &mut blocks {
                block.odds = None;
            }
        }
        if std::env::var_os("VAYNEX_DEBUG_SEGMENTS").is_some() {
            log::info!(
                "order blocks: {} klines, {} blocks: {:?}",
                bar_count,
                blocks.len(),
                blocks.iter().map(|b| b.label()).collect::<Vec<_>>()
            );
        }
        let plot = *scene.primary_plot();
        if blocks.is_empty() {
            // say so: an empty chart reads as a broken indicator
            let note = format!(
                "ORDER BLOCKS · no {}block within {:.1}% of price on {} candles",
                if settings.fresh_only {
                    "fresh "
                } else {
                    "unbroken "
                },
                settings.max_dist_pct,
                bar_count
            );
            let line_h = 13.0;
            let width = note.chars().count() as f32 * 11.0 * 0.6;
            let center = painting::marks::reserve_label_slot_upward(
                plot.x + 8.0,
                plot.x + 8.0 + width,
                plot.y + plot.height - 6.0 - line_h * 0.5,
                line_h,
            );
            frame.fill_text(canvas::Text {
                content: note,
                position: Point::new(plot.x + 8.0, center),
                color: iced::Color::from_rgb8(150, 156, 172),
                size: 11.0.into(),
                align_x: iced::Alignment::Start.into(),
                align_y: iced::Alignment::Center.into(),
                font: style::MONO,
                ..Default::default()
            });
            return tags;
        }
        let anchor = scene
            .primary
            .series_percent_anchors
            .first()
            .copied()
            .flatten();
        let bar_px = scene.logical_bar_spacing().max(1.0);
        let x_end = (scene.map_x_plot(0) + 10.0 * bar_px).min(plot.x + plot.width);
        frame.with_clip(plot, |frame| {
            for block in &blocks {
                let y = scene.map_primary_plot_with_anchor_f32(block.price as f32, anchor);
                if y < plot.y || y > plot.y + plot.height {
                    continue;
                }
                let x0 = scene
                    .x
                    .axis
                    .unit_from_time_f32(block.start)
                    .map(|unit| scene.map_x_plot_f32(unit))
                    .unwrap_or(plot.x)
                    .max(plot.x);
                let (picked, default) = if block.side > 0 {
                    (bull, bull_default)
                } else {
                    (bear, bear_default)
                };
                let factor = match block.rank {
                    3.. => 1.0,
                    2 => 0.78,
                    _ => 0.55,
                };
                let color = ranked_color(picked, default, block.color(), factor)
                    // price came back into it once: weaker, and seen to be
                    .scale_alpha(if block.fresh { 1.0 } else { 0.45 });
                frame.stroke(
                    &canvas::Path::line(Point::new(x0, y), Point::new(x_end, y)),
                    canvas::Stroke::default()
                        .with_color(color)
                        .with_width(block.width() * width_scale),
                );
                if show_labels {
                    painting::marks::push_level_label(painting::marks::LevelLabelOut {
                        price: block.price,
                        y,
                        end_x: x_end,
                        text: block.label(),
                        color,
                    });
                }
                if show_tags && block.rank >= 2 {
                    tags.push((block.price, color));
                }
            }
        });
        tags
    }
}

impl KlineWidget<'_> {
    /// Asia / London / New York sessions while "VAYNEX Sessions" is on the chart: a faint band
    /// over each session's high-low range with its high and low lines, named in writing
    /// ("LONDON 07-16 UTC · range 34.20"). Under the candles; intraday charts up to 1h.
    fn paint_sessions(&self, frame: &mut painting::PaintInputs, scene: &Scene) {
        let _alpha = self.indicator_alpha("core.vaynex-sessions");
        const HOUR_MS: u64 = 3_600_000;
        const DAY_MS: u64 = 24 * HOUR_MS;
        let Some(instance) = self
            .instances_shown()
            .find(|instance| instance.kind.as_str() == "core.vaynex-sessions")
        else {
            return;
        };
        let XAxis::Time { timeframe, .. } = scene.x.axis else {
            return;
        };
        if timeframe.to_milliseconds() > HOUR_MS {
            return;
        }
        let Some(series) = self.coordinates().series.first() else {
            return;
        };
        let config = instance.config.value();
        let on = |name: &str| config.get(name).and_then(|v| v.as_bool()).unwrap_or(true);
        let hour = |name: &str, default: u64| {
            config
                .get(name)
                .and_then(|v| v.as_f64())
                .map_or(default, |v| v.clamp(0.0, 24.0) as u64)
        };
        let days_kept = hour("days_kept", 5).max(1);
        let follow_dst = on("follow_dst");
        let show_labels = on("show_labels");
        let show_lines = on("show_lines");
        let fill = config
            .get("fill_opacity")
            .and_then(|v| v.as_f64())
            .unwrap_or(1.4)
            .clamp(0.0, 50.0) as f32
            / 100.0;
        let line_width = config
            .get("line_width")
            .and_then(|v| v.as_f64())
            .unwrap_or(1.0)
            .clamp(0.5, 4.0) as f32;
        let tint = |name: &str, default: (u8, u8, u8)| {
            config_color(
                config,
                name,
                iced::Color::from_rgb8(default.0, default.1, default.2),
            )
        };
        // (name, on, start, end, colour, summer time of: 0 none, 1 London, 2 New York)
        let sessions = [
            (
                "ASIA",
                on("asia_on"),
                hour("asia_start", 0),
                hour("asia_end", 8),
                tint("asia_color", (90, 140, 255)),
                0u8,
            ),
            (
                "LONDON",
                on("london_on"),
                hour("london_start", 8),
                hour("london_end", 17),
                tint("london_color", (255, 190, 60)),
                1,
            ),
            (
                "NEW YORK",
                on("ny_on"),
                hour("ny_start", 13),
                hour("ny_end", 22),
                tint("ny_color", (170, 120, 255)),
                2,
            ),
        ];
        // summer time opens London / New York an hour earlier in UTC: shift the clock instead
        let summer_shift = |region: u8, time: u64| -> u64 {
            let summer = follow_dst
                && match region {
                    1 => data::market_hours::london_dst(time as i64),
                    2 => data::market_hours::new_york_dst(time as i64),
                    _ => false,
                };
            if summer { HOUR_MS } else { 0 }
        };
        let data::chart::kline::series::KlineSeriesPoints::Time(points) = series.points() else {
            return;
        };
        let bars: Vec<(u64, f64, f64)> = points
            .map(|(_, point)| {
                (
                    point.kline.time.as_u64(),
                    point.kline.high.to_f64(),
                    point.kline.low.to_f64(),
                )
            })
            .collect();
        let Some(&(newest, _, _)) = bars.last() else {
            return;
        };
        let oldest_kept = newest.saturating_sub(days_kept * DAY_MS);
        let plot = *scene.primary_plot();
        let anchor = scene
            .primary
            .series_percent_anchors
            .first()
            .copied()
            .flatten();
        let half_bar = scene.logical_bar_spacing().max(1.0) * 0.5;
        let x_of = |time: u64| {
            scene
                .x
                .axis
                .unit_from_time_f32(exchange::UnixMs::new(time))
                .map_or(f32::NAN, |unit| scene.map_x_plot_f32(unit))
        };
        // the legend's corner (symbol row + one row per indicator) is taken
        let legend_rows = 1 + self.indicator_instances.instances().len();
        let mut placed = vec![Rectangle::new(
            Point::new(plot.x, plot.y),
            Size::new(240.0, 8.0 + 20.0 * legend_rows as f32),
        )];
        frame.with_clip(plot, |frame| {
            for (name, enabled, start, end, color, region) in sessions {
                if !enabled || start == end {
                    continue;
                }
                // session opening time -> (first bar, last bar, high, low)
                let mut ranges: std::collections::BTreeMap<u64, (u64, u64, f64, f64)> =
                    std::collections::BTreeMap::new();
                for &(time, high, low) in &bars {
                    if time < oldest_kept {
                        continue;
                    }
                    let shift = summer_shift(region, time);
                    let shifted = time + shift;
                    let day = shifted - shifted % DAY_MS - shift;
                    let h = (shifted % DAY_MS) / HOUR_MS;
                    let opened = if start < end {
                        (h >= start && h < end).then_some(day + start * HOUR_MS)
                    } else if h >= start {
                        Some(day + start * HOUR_MS)
                    } else if h < end {
                        // past midnight: the session opened yesterday
                        Some(day + start * HOUR_MS - DAY_MS)
                    } else {
                        None
                    };
                    let Some(opened) = opened else {
                        continue;
                    };
                    ranges
                        .entry(opened)
                        .and_modify(|range| {
                            range.1 = time;
                            range.2 = range.2.max(high);
                            range.3 = range.3.min(low);
                        })
                        .or_insert((time, time, high, low));
                }
                for (first, last, high, low) in ranges.into_values() {
                    let shift_h = summer_shift(region, first) / HOUR_MS;
                    let (start, end) = (start.saturating_sub(shift_h), end.saturating_sub(shift_h));
                    let (x0, x1) = (x_of(first) - half_bar, x_of(last) + half_bar);
                    if !x0.is_finite() || !x1.is_finite() || x1 < plot.x || x0 > plot.x + plot.width
                    {
                        continue;
                    }
                    let y_high = scene.map_primary_plot_with_anchor_f32(high as f32, anchor);
                    let y_low = scene.map_primary_plot_with_anchor_f32(low as f32, anchor);
                    frame.fill_rectangle(
                        Point::new(x0, y_high),
                        Size::new(x1 - x0, y_low - y_high),
                        color.scale_alpha(fill),
                    );
                    if show_lines {
                        for y in [y_high, y_low] {
                            frame.stroke(
                                &canvas::Path::line(Point::new(x0, y), Point::new(x1, y)),
                                canvas::Stroke::default()
                                    .with_color(color.scale_alpha(0.6))
                                    .with_width(line_width),
                            );
                        }
                        // the session's opening bar
                        frame.stroke(
                            &canvas::Path::line(Point::new(x0, y_high), Point::new(x0, y_low)),
                            canvas::Stroke {
                                line_dash: canvas::LineDash {
                                    segments: &[2.0, 3.0],
                                    offset: 0,
                                },
                                ..Default::default()
                            }
                            .with_color(color.scale_alpha(0.45))
                            .with_width(line_width),
                        );
                    }
                    if !show_labels {
                        continue;
                    }
                    let full = format!("{name} {start:02}-{end:02} UTC · range {:.2}", high - low);
                    let char_px = 10.0 * 0.6;
                    let short = format!("{name} · {:.2}", high - low);
                    let right = x1.min(plot.x + plot.width);
                    let lefts = [x0.max(plot.x) + 3.0, x0.max(plot.x + 240.0) + 3.0];
                    // above the high, else under the low, else inside under the high: the first
                    // spot in the plot that is clear of the legend and of the other sessions
                    let spots = [y_high - 14.0, y_low + 3.0, y_high + 3.0];
                    let pick = [full.as_str(), short.as_str(), name]
                        .into_iter()
                        .find_map(|text| {
                            let text_w = text.chars().count() as f32 * char_px;
                            // past the legend when the session's own left edge is under it
                            lefts
                                .into_iter()
                                .filter(|left| left + text_w <= right)
                                .find_map(|left| {
                                    spots.into_iter().find_map(|top| {
                                        let rect = Rectangle::new(
                                            Point::new(left, top),
                                            Size::new(text_w, 12.0),
                                        );
                                        let inside =
                                            top >= plot.y && top + 12.0 <= plot.y + plot.height;
                                        (inside
                                            && !placed
                                                .iter()
                                                .any(|other: &Rectangle| other.intersects(&rect)))
                                        .then_some((text.to_owned(), rect))
                                    })
                                })
                        });
                    let Some((content, rect)) = pick else {
                        continue;
                    };
                    placed.push(rect);
                    frame.fill_text(canvas::Text {
                        content,
                        position: Point::new(rect.x, rect.y),
                        color: color.scale_alpha(0.95),
                        size: 10.0.into(),
                        align_x: iced::Alignment::Start.into(),
                        align_y: iced::Alignment::Start.into(),
                        font: style::MONO,
                        ..Default::default()
                    });
                }
            }
        });
    }
}

impl KlineWidget<'_> {
    /// "VAYNEX Killzones (ICT)": the killzones in New York time (summer time followed), each
    /// boxed over its high-low range and named; the high and low run on until price trades
    /// through them; the New York midnight open as a dotted line. Intraday charts up to 1h.
    fn paint_killzones(&self, frame: &mut painting::PaintInputs, scene: &Scene) {
        let _alpha = self.indicator_alpha("core.vaynex-killzones");
        const MIN_MS: i64 = 60_000;
        const DAY_MS: i64 = 86_400_000;
        let Some(instance) = self
            .instances_shown()
            .find(|instance| instance.kind.as_str() == "core.vaynex-killzones")
        else {
            return;
        };
        let XAxis::Time { timeframe, .. } = scene.x.axis else {
            return;
        };
        if timeframe.to_milliseconds() > 3_600_000 {
            return;
        }
        let Some(series) = self.coordinates().series.first() else {
            return;
        };
        let config = instance.config.value();
        let on = |name: &str| config.get(name).and_then(|v| v.as_bool()).unwrap_or(true);
        let minute = |name: &str, default: f64| {
            (config
                .get(name)
                .and_then(|v| v.as_f64())
                .unwrap_or(default)
                .clamp(0.0, 24.0)
                * 60.0)
                .round() as i64
        };
        let days_kept = config
            .get("days_kept")
            .and_then(|v| v.as_f64())
            .unwrap_or(3.0)
            .clamp(1.0, 20.0) as i64;
        let show_labels = on("show_labels");
        let fill = config
            .get("fill_opacity")
            .and_then(|v| v.as_f64())
            .unwrap_or(7.0)
            .clamp(0.0, 50.0) as f32
            / 100.0;
        let line_width = config
            .get("line_width")
            .and_then(|v| v.as_f64())
            .unwrap_or(1.0)
            .clamp(0.5, 4.0) as f32;
        let tint = |name: &str, default: (u8, u8, u8)| {
            config_color(
                config,
                name,
                iced::Color::from_rgb8(default.0, default.1, default.2),
            )
        };
        let zones = [
            (
                "ASIA KZ",
                on("asia_on"),
                minute("asia_start", 20.0),
                minute("asia_end", 24.0),
                tint("asia_color", (60, 140, 255)),
            ),
            (
                "LONDON KZ",
                on("london_on"),
                minute("london_start", 2.0),
                minute("london_end", 5.0),
                tint("london_color", (255, 90, 80)),
            ),
            (
                "NY AM KZ",
                on("nyam_on"),
                minute("nyam_start", 9.5),
                minute("nyam_end", 11.0),
                tint("nyam_color", (20, 190, 140)),
            ),
            (
                "NY LUNCH",
                on("nylunch_on"),
                minute("nylunch_start", 12.0),
                minute("nylunch_end", 13.0),
                tint("nylunch_color", (240, 200, 60)),
            ),
            (
                "NY PM KZ",
                on("nypm_on"),
                minute("nypm_start", 13.5),
                minute("nypm_end", 16.0),
                tint("nypm_color", (170, 110, 255)),
            ),
        ];
        let data::chart::kline::series::KlineSeriesPoints::Time(points) = series.points() else {
            return;
        };
        // (utc ms, New York local ms, open, high, low)
        let bars: Vec<(i64, i64, f64, f64, f64)> = points
            .map(|(_, point)| {
                let time = point.kline.time.as_u64() as i64;
                (
                    time,
                    data::market_hours::new_york_local(time),
                    point.kline.open.to_f64(),
                    point.kline.high.to_f64(),
                    point.kline.low.to_f64(),
                )
            })
            .collect();
        let Some(&(newest, newest_local, ..)) = bars.last() else {
            return;
        };
        let oldest_kept = newest_local - newest_local.rem_euclid(DAY_MS) - (days_kept - 1) * DAY_MS;
        let plot = *scene.primary_plot();
        let right_edge = plot.x + plot.width;
        let anchor = scene
            .primary
            .series_percent_anchors
            .first()
            .copied()
            .flatten();
        let half_bar = scene.logical_bar_spacing().max(1.0) * 0.5;
        let x_of = |time: i64| {
            scene
                .x
                .axis
                .unit_from_time_f32(exchange::UnixMs::new(time.max(0) as u64))
                .map_or(f32::NAN, |unit| scene.map_x_plot_f32(unit))
        };
        let y_of = |price: f64| scene.map_primary_plot_with_anchor_f32(price as f32, anchor);
        let x_newest = x_of(newest) + half_bar;
        let clock = |m: i64| format!("{:02}:{:02}", m / 60 % 24, m % 60);
        frame.with_clip(plot, |frame| {
            for (name, enabled, start, end, color) in zones {
                if !enabled || start == end {
                    continue;
                }
                // killzone opening (NY local ms) -> (first bar, last bar index, high, low)
                let mut ranges: std::collections::BTreeMap<i64, (usize, usize, f64, f64)> =
                    Default::default();
                for (i, &(_, local, _, high, low)) in bars.iter().enumerate() {
                    if local < oldest_kept {
                        continue;
                    }
                    let day = local - local.rem_euclid(DAY_MS);
                    let m = local.rem_euclid(DAY_MS) / MIN_MS;
                    let opened = if start < end {
                        (m >= start && m < end).then_some(day + start * MIN_MS)
                    } else if m >= start {
                        Some(day + start * MIN_MS)
                    } else if m < end {
                        Some(day + start * MIN_MS - DAY_MS)
                    } else {
                        None
                    };
                    let Some(opened) = opened else {
                        continue;
                    };
                    ranges
                        .entry(opened)
                        .and_modify(|r| {
                            r.1 = i;
                            r.2 = r.2.max(high);
                            r.3 = r.3.min(low);
                        })
                        .or_insert((i, i, high, low));
                }
                for (first, last, high, low) in ranges.into_values() {
                    let (x0, x1) = (
                        x_of(bars[first].0) - half_bar,
                        x_of(bars[last].0) + half_bar,
                    );
                    if !x0.is_finite() || !x1.is_finite() || x0 > right_edge {
                        continue;
                    }
                    let (y_high, y_low) = (y_of(high), y_of(low));
                    // the killzone is still running when its last bar is the newest one
                    let running = last + 1 == bars.len();
                    if x1 >= plot.x {
                        frame.fill_rectangle(
                            Point::new(x0, y_high),
                            Size::new(x1 - x0, y_low - y_high),
                            color.scale_alpha(fill),
                        );
                        frame.stroke(
                            &canvas::Path::rectangle(
                                Point::new(x0, y_high),
                                Size::new(x1 - x0, y_low - y_high),
                            ),
                            canvas::Stroke::default()
                                .with_color(color.scale_alpha(0.55))
                                .with_width(line_width),
                        );
                        let label = format!("{name} {}-{}", clock(start), clock(end));
                        let short = name.to_owned();
                        let w = |t: &str| t.chars().count() as f32 * 6.0;
                        let text = if w(&label) <= (x1 - x0).max(0.0) + 40.0 {
                            label
                        } else {
                            short
                        };
                        if show_labels {
                            frame.fill_text(canvas::Text {
                                content: text,
                                position: Point::new(x0.max(plot.x) + 2.0, y_high - 3.0),
                                color: color.scale_alpha(0.95),
                                size: 10.0.into(),
                                align_x: iced::Alignment::Start.into(),
                                align_y: iced::Alignment::End.into(),
                                font: style::MONO,
                                ..Default::default()
                            });
                        }
                    }
                    if !on("extend_levels") || running {
                        continue;
                    }
                    // high / low run on until a later bar trades through them
                    for (price, is_high) in [(high, true), (low, false)] {
                        let taken = bars[last + 1..]
                            .iter()
                            .find(|bar| {
                                if is_high {
                                    bar.3 > price
                                } else {
                                    bar.4 < price
                                }
                            })
                            .map(|bar| bar.0);
                        let end_x = taken.map_or(x_newest.max(right_edge), |t| x_of(t));
                        if !end_x.is_finite() || end_x < plot.x {
                            continue;
                        }
                        let y = y_of(price);
                        frame.stroke(
                            &canvas::Path::line(Point::new(x1, y), Point::new(end_x, y)),
                            canvas::Stroke {
                                line_dash: canvas::LineDash {
                                    segments: if taken.is_some() {
                                        &[2.0, 3.0]
                                    } else {
                                        &[6.0, 3.0]
                                    },
                                    offset: 0,
                                },
                                ..Default::default()
                            }
                            .with_color(color.scale_alpha(if taken.is_some() { 0.3 } else { 0.8 }))
                            .with_width(line_width),
                        );
                        if taken.is_none() && show_labels {
                            painting::marks::push_level_label(painting::marks::LevelLabelOut {
                                price,
                                y,
                                end_x: right_edge.min(x_newest.max(x1 + 60.0)),
                                text: format!("{name} {}", if is_high { "HIGH" } else { "LOW" }),
                                color,
                            });
                        }
                    }
                }
            }
            if on("midnight_open") {
                // the first bar at or after 00:00 New York of each kept day
                let color = tint("midnight_color", (200, 200, 210));
                let mut day_seen = i64::MIN;
                for (i, &(time, local, open, ..)) in bars.iter().enumerate() {
                    let day = local - local.rem_euclid(DAY_MS);
                    if day == day_seen || local < oldest_kept {
                        continue;
                    }
                    day_seen = day;
                    let end = bars[i..]
                        .iter()
                        .take_while(|bar| bar.1 < day + DAY_MS)
                        .last()
                        .map_or(time, |bar| bar.0);
                    let (x0, mut x1) = (x_of(time) - half_bar, x_of(end) + half_bar);
                    if end == newest {
                        x1 = x1.max(right_edge);
                    }
                    if !x0.is_finite() || !x1.is_finite() || x1 < plot.x || x0 > right_edge {
                        continue;
                    }
                    let y = y_of(open);
                    frame.stroke(
                        &canvas::Path::line(Point::new(x0, y), Point::new(x1, y)),
                        canvas::Stroke {
                            line_dash: canvas::LineDash {
                                segments: &[1.5, 3.0],
                                offset: 0,
                            },
                            ..Default::default()
                        }
                        .with_color(color.scale_alpha(0.7))
                        .with_width(line_width),
                    );
                    if !show_labels {
                        continue;
                    }
                    frame.fill_text(canvas::Text {
                        content: "NY 00:00 OPEN".to_owned(),
                        position: Point::new(x1.min(right_edge - 60.0) - 2.0, y + 2.0),
                        color: color.scale_alpha(0.75),
                        size: 9.5.into(),
                        align_x: iced::Alignment::End.into(),
                        align_y: iced::Alignment::Start.into(),
                        font: style::MONO,
                        ..Default::default()
                    });
                }
            }
        });
    }
}

impl KlineWidget<'_> {
    /// A number input of the first instance of indicator `id` (its default when unset).
    /// The indicators on this chart whose eye is open: the ones VAYNEX paints itself skip a
    /// hidden one like the plotted ones do.
    fn instances_shown(&self) -> impl Iterator<Item = &data::chart::kline::IndicatorInstance> + '_ {
        self.indicator_instances
            .instances()
            .iter()
            .filter(|instance| self.composition.indicator_shown(instance.id))
    }

    fn input_f64(&self, id: &str, name: &str, default: f64) -> f64 {
        self.instances_shown()
            .find(|instance| instance.kind.as_str() == id)
            .and_then(|instance| instance.config.value().get(name).and_then(|v| v.as_f64()))
            .unwrap_or(default)
    }

    fn input_bool(&self, id: &str, name: &str, default: bool) -> bool {
        self.instances_shown()
            .find(|instance| instance.kind.as_str() == id)
            .and_then(|instance| instance.config.value().get(name).and_then(|v| v.as_bool()))
            .unwrap_or(default)
    }

    fn input_str(&self, id: &str, name: &str, default: &str) -> String {
        self.instances_shown()
            .find(|instance| instance.kind.as_str() == id)
            .and_then(|instance| {
                instance
                    .config
                    .value()
                    .get(name)
                    .and_then(|v| v.as_str().map(str::to_owned))
            })
            .unwrap_or_else(|| default.to_owned())
    }

    /// A colour input (`input.color(color.rgb(..))`) of the first instance of indicator `id`.
    /// Paints at the opacity of the shown indicator `id` (a built-in overlay drawn in Rust)
    /// while the returned scope lives.
    fn indicator_alpha(&self, id: &str) -> painting::AlphaScope {
        painting::AlphaScope::percent(
            self.instances_shown()
                .find(|instance| instance.kind.as_str() == id)
                .map_or(100, |instance| instance.style_overrides.opacity),
        )
    }

    fn input_color(&self, id: &str, name: &str, default: iced::Color) -> iced::Color {
        self.instances_shown()
            .find(|instance| instance.kind.as_str() == id)
            .map_or(default, |instance| {
                config_color(instance.config.value(), name, default)
            })
    }
}

/// A colour input read from an indicator's configuration (stored as 0xAARRGGBB).
pub(super) fn config_color(
    config: &serde_json::Value,
    name: &str,
    default: iced::Color,
) -> iced::Color {
    config
        .get(name)
        .and_then(serde_json::Value::as_u64)
        .map_or(default, |argb| {
            let [alpha, red, green, blue] = (argb as u32).to_be_bytes();
            iced::Color::from_rgba8(red, green, blue, f32::from(alpha) / 255.0)
        })
}

/// `color` scaled towards black (`factor` 1.0 keeps it): the dimmer ranks of a picked colour.
pub(super) fn shade_color(color: iced::Color, factor: f32) -> iced::Color {
    iced::Color {
        r: color.r * factor,
        g: color.g * factor,
        b: color.b * factor,
        a: color.a,
    }
}

/// `picked` when the user changed the colour, else the hand-tuned `table` colour for this rank
/// (the default look), else `picked` dimmed by `factor`.
pub(super) fn ranked_color(
    picked: iced::Color,
    default: iced::Color,
    table: iced::Color,
    factor: f32,
) -> iced::Color {
    if same_rgb(picked, default) {
        iced::Color {
            a: picked.a,
            ..table
        }
    } else {
        shade_color(picked, factor)
    }
}

pub(super) fn same_rgb(a: iced::Color, b: iced::Color) -> bool {
    let q = |v: f32| (v * 255.0).round() as i32;
    q(a.r) == q(b.r) && q(a.g) == q(b.g) && q(a.b) == q(b.b)
}

/// The time span (ms) the plot shows, from its left to its right edge.
fn scene_time_range(scene: &Scene, plot: Rectangle) -> Option<(u64, u64)> {
    let XAxis::Time { timeframe, .. } = scene.x.axis else {
        return None;
    };
    let unit_now = scene
        .x
        .axis
        .unit_from_time_f32(exchange::UnixMs::new(exchange::clock::now_ms()))?;
    let x_now = scene.map_x_plot_f32(unit_now);
    let px_per_ms =
        scene.logical_bar_spacing().max(0.01) / timeframe.to_milliseconds().max(1) as f32;
    let now = exchange::clock::now_ms() as f64;
    let from = now - f64::from((x_now - plot.x) / px_per_ms);
    let to = now + f64::from((plot.x + plot.width - x_now) / px_per_ms);
    Some((from.max(0.0) as u64, to.max(0.0) as u64))
}

impl KlineWidget<'_> {
    /// TradingView-style chart grid: faint vertical lines at the time labels and horizontal
    /// lines at the price labels of every panel.
    fn paint_grid(&self, frame: &mut painting::PaintInputs, scene: &Scene, pixels: PixelGeometry) {
        let (xs, ys) = self.axes(scene).grid_lines(pixels);
        let color = iced::Color::from_rgba8(120, 128, 150, 0.09);
        let stroke = canvas::Stroke::default().with_color(color).with_width(1.0);
        for panel in &scene.layout.panels {
            let plot = panel.plot;
            for x in &xs {
                if *x >= plot.x && *x <= plot.x + plot.width {
                    frame.stroke(
                        &canvas::Path::line(
                            Point::new(*x, plot.y),
                            Point::new(*x, plot.y + plot.height),
                        ),
                        stroke,
                    );
                }
            }
        }
        for (panel_index, y) in ys {
            let Some(panel) = scene.layout.panel(panel_index) else {
                continue;
            };
            let plot = panel.plot;
            if y > plot.y && y < plot.y + plot.height {
                frame.stroke(
                    &canvas::Path::line(Point::new(plot.x, y), Point::new(plot.x + plot.width, y)),
                    stroke,
                );
            }
        }
    }
}

impl KlineWidget<'_> {
    /// The candles on screen as what a name must not cover.
    fn label_room(&self, scene: &Scene, plot: Rectangle) -> labels::Room {
        let anchor = scene
            .primary
            .series_percent_anchors
            .first()
            .copied()
            .flatten();
        let y_of =
            |price: f64| scene.map_primary_plot_with_anchor_f32(price as f32, anchor);
        let coordinates = self.coordinates();
        let points: Vec<_> = match coordinates.series.first().map(|s| s.points()) {
            // from the newest back to the left edge: the rest of the history is off screen
            Some(data::chart::kline::series::KlineSeriesPoints::Time(points)) => {
                let unit_of = scene.x.axis.units_of_times();
                points
                    .rev()
                    .filter_map(|(_, point)| {
                        let x = scene.map_x_plot_f32(unit_of(point.kline.time)?);
                        Some((x, point))
                    })
                    .skip_while(|(x, _)| *x >= plot.x + plot.width + 20.0)
                    .take_while(|(x, _)| *x > plot.x - 20.0)
                    .map(|(x, point)| {
                        (
                            x,
                            y_of(point.kline.high.to_f64()),
                            y_of(point.kline.low.to_f64()),
                        )
                    })
                    .collect()
            }
            _ => Vec::new(),
        };
        // the footprint's table under the bars is no place for a name
        let mut area = plot;
        if self.trade_data_enabled && self.footprint.visible {
            area.height -= footprint::stats_band_px(&self.footprint);
        }
        labels::Room::new(
            area,
            points.into_iter(),
            (scene.logical_bar_spacing() * 0.4).max(1.0),
        )
    }

    /// The right edge of the newest candle.
    fn newest_candle_end(&self, scene: &Scene) -> Option<f32> {
        let base = self.series.first()?;
        let unit = scene.x_unit_for_time(base.latest_point()?.kline.time)?;
        Some(scene.map_x_plot(unit) + scene.logical_bar_spacing() * 0.5)
    }

    /// Price-axis tags of the levels that matter: OI confluence / heavy walls, gamma flip,
    /// alerts and indicator key levels. Drawn under the last-price tag.
    fn paint_level_tags(
        &self,
        frame: &mut painting::PaintInputs,
        scene: &Scene,
        indicator_tags: &[(f64, iced::Color)],
    ) {
        let mut tags: Vec<LevelTag> = Vec::new();
        if let Some(walls) = self
            .oi_walls
            .as_deref()
            .filter(|w| {
                w.zones_on && w.view.axis_tags && w.view.oi != crate::oi_zones::Place::Off
            })
        {
            for zone in walls.zones.iter().filter(|z| walls.zone_shown(z)) {
                if walls.is_confluence(zone) || walls.is_heavy(zone) {
                    tags.push(LevelTag {
                        price: zone.price,
                        color: if zone.is_put {
                            iced::Color::from_rgb8(46, 150, 80)
                        } else {
                            iced::Color::from_rgb8(200, 80, 50)
                        },
                    });
                }
            }
            if let Some(flip) = walls.gamma_flip.filter(|_| walls.view.gamma_flip) {
                tags.push(LevelTag {
                    price: flip,
                    color: iced::Color::from_rgb8(190, 150, 30),
                });
            }
            if let Some(pain) = walls.max_pain.filter(|_| walls.view.max_pain) {
                tags.push(LevelTag {
                    price: pain,
                    color: OI_MAX_PAIN_COLOR.scale_alpha(0.9),
                });
            }
            if walls.view.call_put_walls {
                if let Some((price, _)) = walls.call_wall {
                    tags.push(LevelTag {
                        price,
                        color: iced::Color::from_rgb8(200, 80, 50),
                    });
                }
                if let Some((price, _)) = walls.put_wall {
                    tags.push(LevelTag {
                        price,
                        color: iced::Color::from_rgb8(46, 150, 80),
                    });
                }
            }
        }
        for price in &self.alert_levels {
            tags.push(LevelTag {
                price: *price,
                color: iced::Color::from_rgb8(200, 140, 30),
            });
        }
        tags.extend(self.level_tags.iter().map(|t| LevelTag {
            price: t.price,
            color: t.color,
        }));
        tags.extend(indicator_tags.iter().map(|(price, color)| LevelTag {
            price: *price,
            color: color.scale_alpha(0.85),
        }));
        if tags.is_empty() {
            return;
        }
        let plot = *scene.primary_plot();
        let anchor = scene
            .primary
            .series_percent_anchors
            .first()
            .copied()
            .flatten();
        let scale = self.readability.price.scale();
        let text_size = TEXT_SIZE * scale;
        let height = text_size + 4.0;
        let map_price = |price| scene.map_primary_plot_with_anchor_f32(price, anchor);
        // tags step aside for each other and for the last price's (two lines high); one with no
        // room next to its price is left out: its level's label names the price
        let mut taken: Vec<(f32, f32)> = self
            .series
            .first()
            .and_then(|base| base.latest_point())
            .map(|point| (map_price(point.kline.close.to_f64() as f32), height * 1.5))
            .into_iter()
            .collect();
        for tag in tags {
            let y = map_price(tag.price as f32);
            let Some(y) = visible_axis_tag_center(y, plot)
                .and_then(|y| free_tag_center(y, height, &taken))
                .filter(|y| visible_axis_tag_center(*y, plot).is_some())
            else {
                continue;
            };
            taken.push((y, height));
            let content = scene.format_primary_cursor_label(tag.price as f32);
            let rect = scene.layout.y_axis_badge_bounds(
                y - height * 0.5,
                height,
                content.chars().count() as f32 * CHAR_W * scale,
            );
            frame.fill_rectangle(rect.position(), rect.size(), tag.color);
            frame.fill_text(canvas::Text {
                content,
                position: Point::new(rect.x + Y_AXIS_LABEL_LEFT_INSET, y),
                color: readable_foreground(self.readability.price, iced::Color::WHITE, tag.color),
                size: text_size.into(),
                align_x: iced::Alignment::Start.into(),
                align_y: iced::Alignment::Center.into(),
                font: style::MONO,
                ..Default::default()
            });
        }
    }
}

/// The free centre nearest to `y` for a tag `height` high among `taken` (centre, height), at
/// most a tag's height away; None when there is none, or another tag already shows this spot.
fn free_tag_center(y: f32, height: f32, taken: &[(f32, f32)]) -> Option<f32> {
    let gap = |other: f32| (height + other) * 0.5 + 1.0;
    let free = |c: f32| taken.iter().all(|(t, h)| (c - t).abs() >= gap(*h) - 0.01);
    if taken.iter().any(|(t, _)| (y - t).abs() < 1.5) {
        return None;
    }
    std::iter::once(y)
        .chain(taken.iter().flat_map(|(t, h)| [t - gap(*h), t + gap(*h)]))
        .filter(|c| (c - y).abs() <= height && free(*c))
        .min_by(|a, b| (a - y).abs().total_cmp(&(b - y).abs()))
}

/// Test hook: VAYNEX_DEBUG_CLICK="100,718@30,100,492@40" clicks those spots of the chart that
/// many seconds after the first event, through the chart's own mouse handling. Windows drops the
/// clicks a script posts to a window the real mouse is not over.
fn debug_click() -> Option<Point> {
    type Clicks = std::sync::Mutex<Vec<(Point, f32)>>;
    static CLICKS: std::sync::OnceLock<Option<(std::time::Instant, Clicks)>> =
        std::sync::OnceLock::new();
    let (start, clicks) = CLICKS
        .get_or_init(|| {
            let text = std::env::var("VAYNEX_DEBUG_CLICK").ok()?;
            let parts: Vec<f32> = text
                .split([',', '@'])
                .filter_map(|n| n.trim().parse().ok())
                .collect();
            let clicks = parts.chunks_exact(3).map(|c| (Point::new(c[0], c[1]), c[2])).collect();
            Some((std::time::Instant::now(), std::sync::Mutex::new(clicks)))
        })
        .as_ref()?;
    let mut clicks = clicks.lock().ok()?;
    let due = clicks.first().is_some_and(|c| start.elapsed().as_secs_f32() >= c.1);
    due.then(|| clicks.remove(0).0)
}

#[cfg(test)]
mod tag_tests {
    use super::free_tag_center;

    #[test]
    fn tags_step_aside_or_are_left_out() {
        assert_eq!(free_tag_center(100.0, 14.0, &[]), Some(100.0));
        // half over another: right under it
        assert_eq!(free_tag_center(106.0, 14.0, &[(100.0, 14.0)]), Some(115.0));
        assert_eq!(free_tag_center(94.0, 14.0, &[(100.0, 14.0)]), Some(85.0));
        // the same price twice, and no room near
        assert_eq!(free_tag_center(100.5, 14.0, &[(100.0, 14.0)]), None);
        let full = [(85.0, 14.0), (100.0, 14.0), (115.0, 14.0), (130.0, 14.0)];
        assert_eq!(free_tag_center(106.0, 14.0, &full), None);
    }
}

fn readable_foreground(
    style: data::chart::kline::TextReadability,
    fallback: iced::Color,
    background: iced::Color,
) -> iced::Color {
    if !style.high_contrast {
        return fallback;
    }
    let linear = |channel: f32| {
        if channel <= 0.04045 {
            channel / 12.92
        } else {
            ((channel + 0.055) / 1.055).powf(2.4)
        }
    };
    let luminance = 0.2126 * linear(background.r)
        + 0.7152 * linear(background.g)
        + 0.0722 * linear(background.b);
    if luminance > 0.179 {
        iced::Color::BLACK
    } else {
        iced::Color::WHITE
    }
}

/// Keep the exact y coordinate even when nearby tags overlap.
fn visible_axis_tag_center(y: f32, plot: Rectangle) -> Option<f32> {
    (plot.y..=plot.y + plot.height).contains(&y).then_some(y)
}

#[cfg(test)]
#[test]
fn price_badges_stay_at_their_price_even_when_they_overlap() {
    let plot = Rectangle {
        x: 0.0,
        y: 10.0,
        width: 100.0,
        height: 110.0,
    };
    assert_eq!(
        [30.0, 33.0, 92.0, 30.0, 10.0, 121.0].map(|y| visible_axis_tag_center(y, plot)),
        [
            Some(30.0),
            Some(33.0),
            Some(92.0),
            Some(30.0),
            Some(10.0),
            None
        ],
    );
    assert!(PAINT_ORDER.ends_with(&[PaintStep::LivePriceBadge, PaintStep::CursorPriceBadge]));
}

impl KlineWidget<'_> {
    /// Active price alerts for this symbol: dashed amber line with a bell label.
    fn paint_alert_levels(&self, frame: &mut painting::PaintInputs, scene: &Scene) {
        if self.alert_levels.is_empty() {
            return;
        }
        let plot = *scene.primary_plot();
        let anchor = scene
            .primary
            .series_percent_anchors
            .first()
            .copied()
            .flatten();
        let color = iced::Color::from_rgb8(255, 190, 60);
        frame.with_clip(plot, |frame| {
            for price in &self.alert_levels {
                let y = scene.map_primary_plot_with_anchor_f32(*price as f32, anchor);
                if y < plot.y || y > plot.y + plot.height {
                    continue;
                }
                frame.stroke(
                    &canvas::Path::line(Point::new(plot.x, y), Point::new(plot.x + plot.width, y)),
                    canvas::Stroke {
                        line_dash: canvas::LineDash {
                            segments: &[3.0, 3.0],
                            offset: 0,
                        },
                        ..Default::default()
                    }
                    .with_color(color)
                    .with_width(1.0),
                );
                frame.fill_text(canvas::Text {
                    content: format!("ALERT {price:.2}"),
                    position: Point::new(plot.x + 8.0, y - 2.0),
                    color,
                    size: 11.0.into(),
                    align_x: iced::Alignment::Start.into(),
                    align_y: iced::Alignment::End.into(),
                    font: style::MONO,
                    ..Default::default()
                });
            }
        });
    }

    /// DOM Levels: the largest resting orders near the price (see `crate::dom_levels`), as lines
    /// from the plot's right edge, longer for bigger orders, with the size written beside them.
    #[allow(clippy::too_many_lines)]
    fn paint_dom_levels(
        &self,
        frame: &mut painting::PaintInputs,
        scene: &Scene,
        palette: &iced::theme::palette::Extended,
    ) {
        let _alpha = self.indicator_alpha("core.vaynex-dom-levels");
        // on while "VAYNEX DOM Levels" is on the chart (fx Indicators)
        if !self
            .instances_shown()
            .any(|instance| instance.kind.as_str() == "core.vaynex-dom-levels")
        {
            return;
        }
        let Some(series) = self.series.first() else {
            return;
        };
        let ticker = series.ticker_info.ticker;
        if ticker.exchange != exchange::adapter::Exchange::BinanceLinear {
            return;
        }
        if exchange::adapter::convert_us100::is_convert(&ticker) {
            return;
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
        let levels = crate::dom_levels::levels(&symbol);
        let plot = *scene.primary_plot();
        let anchor = scene
            .primary
            .series_percent_anchors
            .first()
            .copied()
            .flatten();
        // where the walls stood before: one line per run, from when the wall appeared to when
        // it left, stronger for bigger walls
        const DOM: &str = "core.vaynex-dom-levels";
        let show_live = self.input_bool(DOM, "show_live", true);
        let per_side = self.input_f64(DOM, "per_side", 6.0).clamp(1.0, 6.0) as usize;
        let history_min = self.input_f64(DOM, "history_min", 25.0).clamp(0.0, 90.0) / 100.0;
        // "Theme" follows the theme's buy / sell colours; "Custom" the picked ones
        let (bid_color, ask_color) = if self.input_str(DOM, "color_mode", "Theme") == "Custom" {
            (
                self.input_color(DOM, "bid_color", iced::Color::from_rgb8(70, 225, 130)),
                self.input_color(DOM, "ask_color", iced::Color::from_rgb8(245, 90, 90)),
            )
        } else {
            (palette.success.base.color, palette.danger.base.color)
        };
        let thickness = self.input_f64(DOM, "thickness", 3.0).clamp(1.0, 10.0) as f32;
        let opacity = self.input_f64(DOM, "opacity", 55.0).clamp(5.0, 100.0) as f32 / 100.0;
        let show_values = self.input_bool(DOM, "show_values", true);
        if self.input_bool(DOM, "show_history", false)
            && let Some((from, to)) = scene_time_range(scene, plot)
        {
            let runs = crate::dom_levels::runs(&symbol, from, to);
            let biggest = runs.iter().map(|r| r.qty).fold(0.0_f64, f64::max);
            if biggest > 0.0 {
                let x_of = |t: u64| {
                    scene
                        .x
                        .axis
                        .unit_from_time_f32(exchange::UnixMs::new(t))
                        .map(|unit| scene.map_x_plot_f32(unit))
                };
                frame.with_clip(plot, |frame| {
                    for run in &runs {
                        let (Some(x0), Some(x1)) = (x_of(run.start), x_of(run.end + 3_000)) else {
                            continue;
                        };
                        let y = scene
                            .map_primary_plot_with_anchor_f32((run.price + shift) as f32, anchor);
                        if !(plot.y..=plot.y + plot.height).contains(&y)
                            || x1 < plot.x
                            || x0 > plot.x + plot.width
                        {
                            continue;
                        }
                        if run.qty < biggest * history_min {
                            continue;
                        }
                        let strength = (run.qty / biggest).sqrt() as f32;
                        let color = if run.is_bid { bid_color } else { ask_color };
                        frame.fill_rectangle(
                            Point::new(x0, y - 1.0),
                            Size::new((x1 - x0).max(1.5), 2.0),
                            color.scale_alpha(0.12 + 0.5 * strength),
                        );
                    }
                });
            }
        }
        if !show_live {
            return;
        }
        // the biggest `per_side` walls of each side (the store keeps them biggest first)
        let levels: Vec<_> = [true, false]
            .into_iter()
            .flat_map(|bid| {
                levels
                    .iter()
                    .filter(move |l| l.is_bid == bid)
                    .take(per_side)
                    .copied()
            })
            .collect();
        let Some(max_qty) = levels.iter().map(|l| l.qty).reduce(f64::max) else {
            return;
        };
        frame.with_clip(plot, |frame| {
            // beside the GEX and DEX columns they keep to their own room
            let share = if self.columns_at_right() { options_em::DOM_LEVELS_SHARE } else { 0.3 };
            for level in &levels {
                let y =
                    scene.map_primary_plot_with_anchor_f32((level.price + shift) as f32, anchor);
                if !(plot.y..=plot.y + plot.height).contains(&y) {
                    continue;
                }
                let color = if level.is_bid { bid_color } else { ask_color };
                // only in the empty space right of the live bar: the candles stay readable
                let right = plot.x + plot.width - self.dom_inset();
                let last_bar = scene.map_x_plot(0) + scene.logical_bar_spacing() * 0.5 + 6.0;
                let room = (right - last_bar.max(plot.x)).clamp(24.0, plot.width * share);
                let length = room * (level.qty / max_qty).sqrt() as f32;
                frame.fill_rectangle(
                    Point::new(right - length, y - thickness * 0.5),
                    Size::new(length, thickness),
                    color.scale_alpha(opacity),
                );
                if !show_values {
                    continue;
                }
                frame.fill_text(canvas::Text {
                    content: data::util::size_text_units(
                        level.qty,
                        level.price,
                        data::util::lot_units(&symbol),
                    ),
                    position: Point::new(right - length - 4.0, y),
                    color: color.scale_alpha(0.95),
                    size: 10.0.into(),
                    align_x: iced::Alignment::End.into(),
                    align_y: iced::Alignment::Center.into(),
                    font: style::MONO,
                    ..Default::default()
                });
            }
        });
    }

    /// OI Zones: put and call open-interest concentrations as shaded bands across the price
    /// plot with a line at each zone's OI-weighted centre and a label at the right edge, the 1 sd
    /// expected-move band, and every source with its age.
    fn paint_oi_walls(
        &self,
        frame: &mut painting::PaintInputs,
        scene: &Scene,
        palette: &iced::theme::palette::Extended,
    ) {
        let Some(walls) = self.oi_walls.as_deref().filter(|w| w.zones_on) else {
            return;
        };
        let view = walls.view;
        if view.oi == crate::oi_zones::Place::Off {
            return;
        }
        let _alpha = painting::AlphaScope::percent(view.opacity);
        // what the price did at each zone over the last 24 hours of candles
        let states: Vec<crate::oi_zones::ZoneState> = {
            let bars: Vec<(u64, f64, f64, f64)> =
                match self.coordinates().series.first().map(|s| s.points()) {
                    Some(data::chart::kline::series::KlineSeriesPoints::Time(points)) => points
                        .map(|(_, p)| {
                            let k = &p.kline;
                            (
                                k.time.as_u64(),
                                k.high.to_f64(),
                                k.low.to_f64(),
                                k.close.to_f64(),
                            )
                        })
                        .collect(),
                    _ => Vec::new(),
                };
            let since = bars
                .last()
                .map_or(0, |b| b.0.saturating_sub(24 * 3_600_000));
            let start = bars.partition_point(|b| b.0 < since);
            let recent = &bars[start..];
            let unit = walls.reference.unwrap_or(0.0) * 0.0003;
            walls
                .zones
                .iter()
                .map(|z| {
                    crate::oi_zones::zone_state(z.price, ((z.hi - z.lo) / 2.0).max(unit), recent)
                })
                .collect()
        };
        let is_broken =
            |i: usize| matches!(states.get(i), Some(crate::oi_zones::ZoneState::Broken(_)));
        let shown = |i: usize, z: &crate::oi_zones::Zone| {
            walls.zone_shown(z) && !(view.hide_broken && is_broken(i))
        };
        let clock = |ms: u64| {
            chrono::DateTime::from_timestamp_millis(ms as i64)
                .map(|t| t.with_timezone(&chrono::Local).format("%H:%M").to_string())
                .unwrap_or_default()
        };
        let plot = *scene.primary_plot();
        let anchor = scene
            .primary
            .series_percent_anchors
            .first()
            .copied()
            .flatten();
        let y_of = |price: f64| scene.map_primary_plot_with_anchor_f32(price as f32, anchor);
        let in_view = |y: f32| y >= plot.y && y <= plot.y + plot.height;
        let support = iced::Color::from_rgb8(90, 200, 120);
        let resist = iced::Color::from_rgb8(255, 120, 80);
        let em_color = iced::Color::from_rgb8(120, 170, 255);
        // the GEX and DEX columns keep their own room
        let full = plot;
        let (left_room, right_room) = if self
            .instances_shown()
            .any(|i| i.kind.as_str() == options_em::GEX_PROFILE)
        {
            (0.0, 0.0)
        } else {
            // the DOM keeps the price axis, the columns stand left of it
            match options_em::lanes_room(walls, &view) {
                (left, right) if right > 0.0 => {
                    (left, right + options_em::dom_width(self.instances_shown(), plot.width))
                }
                rooms => rooms,
            }
        };
        let plot = iced::Rectangle {
            x: plot.x + left_room,
            width: (plot.width - left_room - right_room).max(1.0),
            ..plot
        };
        let label_x = plot.x + plot.width - 6.0;
        let size_mode = data::util::size_display();
        let oi_text = |oi: f64| options_em::oi_text(walls, size_mode, oi);
        let chart_strike = |price: f64| {
            walls.source_strike(price).map_or_else(
                || format!("{price:.2}"),
                |strike| format!("{price:.2} (K {strike:.2})"),
            )
        };
        let side = |zone: &crate::oi_zones::Zone| if zone.is_put { "PUT OI" } else { "CALL OI" };

        // the notes at the edges keep their place, the levels' labels stack around them
        let keep = |content: &str, y: f32| {
            let width = content.chars().count() as f32 * 10.5 * 0.6;
            painting::marks::reserve_label_slot(label_x - width, label_x, y, 13.0);
        };
        frame.with_clip(plot, |frame| {
            // Zones outside the visible range: the nearest three above and below are listed at
            // the top / bottom edge, so nothing important is hidden.
            let mut above: Vec<&crate::oi_zones::Zone> = Vec::new();
            let mut below: Vec<&crate::oi_zones::Zone> = Vec::new();
            for (_, zone) in walls
                .zones
                .iter()
                .enumerate()
                .filter(|(i, z)| view.offscreen && shown(*i, z))
            {
                if y_of(zone.lo) < plot.y {
                    above.push(zone);
                } else if y_of(zone.hi) > plot.y + plot.height {
                    below.push(zone);
                }
            }
            above.sort_by(|a, b| a.price.total_cmp(&b.price));
            below.sort_by(|a, b| b.price.total_cmp(&a.price));
            let near_edge = |edge_y: f32| {
                walls.zones.iter().any(|z| {
                    let y = y_of(z.price);
                    in_view(y) && (y - edge_y).abs() < 30.0
                })
            };
            let show_above = !near_edge(plot.y);
            let show_below = !near_edge(plot.y + plot.height - 30.0);
            for (i, zone) in above.iter().take(usize::from(show_above)).enumerate() {
                let content = format!("▲ {} {:.2}  {}", side(zone), zone.price, oi_text(zone.oi));
                let y = plot.y + 16.0 + 14.0 * i as f32;
                keep(&content, y);
                frame.fill_text(canvas::Text {
                    content,
                    position: Point::new(label_x, y),
                    color: (if zone.is_put { support } else { resist }).scale_alpha(0.8),
                    size: 10.5.into(),
                    align_x: iced::Alignment::End.into(),
                    align_y: iced::Alignment::Center.into(),
                    font: style::MONO,
                    ..Default::default()
                });
            }
            for (i, zone) in below.iter().take(usize::from(show_below)).enumerate() {
                let content = format!("▼ {} {:.2}  {}", side(zone), zone.price, oi_text(zone.oi));
                let y = plot.y + plot.height - 38.0 - 14.0 * i as f32;
                keep(&content, y);
                frame.fill_text(canvas::Text {
                    content,
                    position: Point::new(label_x, y),
                    color: (if zone.is_put { support } else { resist }).scale_alpha(0.8),
                    size: 10.5.into(),
                    align_x: iced::Alignment::End.into(),
                    align_y: iced::Alignment::Center.into(),
                    font: style::MONO,
                    ..Default::default()
                });
            }

            // max pain and the call / put walls beyond the screen, under the zone hint
            if view.offscreen {
                let mut levels: Vec<(String, f64, iced::Color)> = Vec::new();
                if let (Some(pain), true) = (walls.max_pain, view.max_pain) {
                    levels.push((format!("Max pain {pain:.2}"), pain, OI_MAX_PAIN_COLOR));
                }
                if view.call_put_walls {
                    if let Some((price, oi)) = walls.call_wall {
                        levels.push((
                            format!("Call wall {}  {}", chart_strike(price), oi_text(oi)),
                            price,
                            resist,
                        ));
                    }
                    if let Some((price, oi)) = walls.put_wall {
                        levels.push((
                            format!("Put wall {}  {}", chart_strike(price), oi_text(oi)),
                            price,
                            support,
                        ));
                    }
                }
                let (mut up, mut down) = (1.0_f32, 1.0_f32);
                for (name, price, color) in levels {
                    let y = y_of(price);
                    let (row_y, text) = if y < plot.y {
                        up += 1.0;
                        (plot.y + 16.0 + 14.0 * (up - 1.0), format!("▲ {name}"))
                    } else if y > plot.y + plot.height {
                        down += 1.0;
                        (
                            plot.y + plot.height - 38.0 - 14.0 * (down - 1.0),
                            format!("▼ {name}"),
                        )
                    } else {
                        continue;
                    };
                    keep(&text, row_y);
                    frame.fill_text(canvas::Text {
                        content: text,
                        position: Point::new(label_x, row_y),
                        color: color.scale_alpha(0.85),
                        size: 10.5.into(),
                        align_x: iced::Alignment::End.into(),
                        align_y: iced::Alignment::Center.into(),
                        font: style::MONO,
                        ..Default::default()
                    });
                }
            }

            // Lines like the GoldFlow Pine: from 90 bars back to 8 bars past the live bar, the
            // label at the line's end ("◆◆ PUT OI 3912.00  OI 1.2k oz"). No filled boxes.
            // TradingView / GoldFlow style: the lines run from 90 bars before the live bar to 8
            // after it, and each label sits right after its line's end, in the chart's own
            // coordinates: scrolling moves line and label together, and past the edge they are
            // cut off (never moved onto the candles to stay in view)
            let latest = full.x + scene.map_x_plot(0);
            let spacing = scene.logical_bar_spacing().max(1.0);
            // the end 8 bars on, but never far off when zoomed in (a wide footprint bar)
            let x0 = latest - 90.0 * spacing;
            let x1 = painting::marks::live_zone_endpoint(latest, spacing);
            // on the left or in the middle the labels keep their place, above their lines
            let pinned = match view.oi {
                crate::oi_zones::Place::Left => Some(plot.x + 8.0),
                crate::oi_zones::Place::Center => Some(plot.x + plot.width * 0.5 - 85.0),
                _ => None,
            };
            let x0 = pinned.map_or(x0, |left| left.min(x1));
            let label_left = pinned.unwrap_or(x1 + painting::marks::ZONE_LABEL_GAP);
            let label_lift = if pinned.is_some() { 7.0 } else { 0.0 };
            if view.oi == crate::oi_zones::Place::Left {
                // the chart's legend
                painting::marks::reserve_label_slot(plot.x, plot.x + 400.0, plot.y + 32.0, 64.0);
            }
            let label_at = |frame: &mut painting::PaintInputs,
                            y: f32,
                            content: String,
                            color: iced::Color,
                            size: f32| {
                let width_of = |s: &str| s.chars().count() as f32 * size * 0.6;
                // beside the columns a zone's price range gives way before it is cut in half
                let content = match content.match_indices("  ").nth(1) {
                    Some((at, _))
                        if right_room > 0.0
                            && label_left + width_of(&content) > plot.x + plot.width =>
                    {
                        content[..at].to_string()
                    }
                    _ => content,
                };
                let room = plot.x + plot.width - label_left;
                let size = if right_room > 0.0 && room > 0.0 && width_of(&content) > room {
                    (size * room / width_of(&content)).max(size.min(9.5))
                } else {
                    size
                };
                let width = content.chars().count() as f32 * size * 0.6;
                // only stacked out of each other's way, never moved sideways
                let centre = painting::marks::reserve_label_slot(
                    label_left,
                    label_left + width,
                    y - label_lift,
                    size + 2.0,
                );
                frame.fill_text(canvas::Text {
                    content,
                    position: Point::new(label_left, centre),
                    color,
                    size: size.into(),
                    align_x: iced::Alignment::Start.into(),
                    align_y: iced::Alignment::Center.into(),
                    font: style::MONO,
                    ..Default::default()
                });
            };
            let dashed = |segments: &'static [f32]| canvas::Stroke {
                line_dash: canvas::LineDash {
                    segments,
                    offset: 0,
                },
                ..Default::default()
            };

            // every strike: one line per price (puts + calls), thicker and brighter the more OI
            // it holds, green when puts dominate, orange when calls do; the heavier ones carry
            // their price and OI
            let mut per_strike: Vec<(f64, f64, f64)> = Vec::new();
            for &(price, oi, is_put) in &walls.strikes {
                let at = match per_strike.iter().position(|s| (s.0 - price).abs() < 0.05) {
                    Some(i) => i,
                    None => {
                        per_strike.push((price, 0.0, 0.0));
                        per_strike.len() - 1
                    }
                };
                if is_put {
                    per_strike[at].1 += oi;
                } else {
                    per_strike[at].2 += oi;
                }
            }
            // weighed against the heaviest strike near the price (within 2%), not the heaviest
            // on screen: a big strike scrolling into view must not hide the others, so a line
            // stays put while the chart is moved or zoomed
            let near = walls.reference.or_else(|| {
                self.coordinates()
                    .series
                    .first()
                    .and_then(|s| s.latest_point())
                    .map(|p| p.kline.close.to_f64())
            });
            let strongest = per_strike
                .iter()
                .filter(|s| match near {
                    Some(price) if price > 0.0 => (s.0 - price).abs() <= price * 0.02,
                    _ => in_view(y_of(s.0)),
                })
                .map(|s| s.1 + s.2)
                .fold(0.0_f64, f64::max);
            let min_oi = strongest * view.strike_min_pct / 100.0;
            if strongest > 0.0 && view.strikes {
                let strike_x0 = if pinned.is_some() {
                    x0
                } else {
                    x0 + (x1 - x0) * 0.35
                };
                let mut last_label_y = f32::NAN;
                for &(price, puts, calls) in &per_strike {
                    let y = y_of(price);
                    if !in_view(y) {
                        continue;
                    }
                    let oi = puts + calls;
                    if oi < min_oi {
                        continue;
                    }
                    let weight = (oi / strongest).sqrt().min(1.0) as f32;
                    let color = if puts >= calls { support } else { resist };
                    frame.stroke(
                        &canvas::Path::line(Point::new(strike_x0, y), Point::new(x1, y)),
                        canvas::Stroke::default()
                            .with_color(color.scale_alpha(0.3 + 0.65 * weight))
                            .with_width(0.8 + 2.6 * weight),
                    );
                    // every strike is named (like the MT5 walls); a crowded one gives way
                    if view.strike_labels && !(last_label_y - y).abs().lt(&11.0) {
                        last_label_y = y;
                        label_at(
                            frame,
                            y,
                            format!("{}  OI {}", chart_strike(price), oi_text(oi)),
                            color.scale_alpha(0.45 + 0.55 * weight),
                            9.5,
                        );
                    }
                }
            }
            for (zi, zone) in walls.zones.iter().enumerate().filter(|(i, z)| shown(*i, z)) {
                let state = states
                    .get(zi)
                    .copied()
                    .unwrap_or(crate::oi_zones::ZoneState::Fresh);
                let broken = matches!(state, crate::oi_zones::ZoneState::Broken(_));
                let y = y_of(zone.price);
                if !in_view(y) {
                    continue;
                }
                let confluence = walls.is_confluence(zone);
                let color = if zone.is_put { support } else { resist };
                let heavy = walls.is_heavy(zone);
                let width = if confluence {
                    2.5
                } else if heavy {
                    1.8
                } else {
                    1.0
                };
                let color = if broken {
                    color.scale_alpha(0.45)
                } else {
                    color
                };
                frame.stroke(
                    &canvas::Path::line(Point::new(x0, y), Point::new(x1, y)),
                    if broken {
                        dashed(&[7.0, 5.0]).with_color(color).with_width(width)
                    } else {
                        canvas::Stroke::default()
                            .with_color(color)
                            .with_width(width)
                    },
                );
                let status = match state {
                    crate::oi_zones::ZoneState::Fresh => String::new(),
                    crate::oi_zones::ZoneState::Tested(n) => format!("  · tested ×{n}"),
                    crate::oi_zones::ZoneState::Broken(at) => format!("  · broken {}", clock(at)),
                    crate::oi_zones::ZoneState::Retested(at, _) => {
                        format!("  · broken {} · retest held", clock(at))
                    }
                };
                let span = if zone.strikes > 1 && zone.hi > zone.lo {
                    format!("  {:.0}–{:.0}", zone.lo, zone.hi)
                } else {
                    String::new()
                };
                label_at(
                    frame,
                    y,
                    format!(
                        "{}{} {}  OI {}{span}{status}",
                        if confluence { "◆◆ " } else { "" },
                        side(zone),
                        chart_strike(zone.price),
                        oi_text(zone.oi),
                    ),
                    color,
                    if confluence { 12.0 } else { 10.5 },
                );
            }

            // the options' expected range (CME Vol2Vol style): 1 and 2 standard deviations of
            // the day around the reference, from the implied volatility
            if let (Some(reference), Some(em), true) =
                (walls.reference, walls.em_day, view.expected_move)
            {
                for (sds, alpha) in [(1.0, 1.0), (2.0, 0.6)] {
                    for (sign, name) in [(1.0, "+"), (-1.0, "-")] {
                        let y = y_of(reference + sign * sds * em);
                        if !in_view(y) {
                            continue;
                        }
                        frame.stroke(
                            &canvas::Path::line(Point::new(x0, y), Point::new(x1, y)),
                            dashed(&[6.0, 4.0])
                                .with_color(em_color.scale_alpha(alpha))
                                .with_width(1.0),
                        );
                        label_at(
                            frame,
                            y,
                            format!("{sds:.0}SD {name}{:.1}", sds * em),
                            em_color.scale_alpha(alpha),
                            10.5,
                        );
                    }
                }
            }

            if let (Some(flip), true) = (walls.gamma_flip, view.gamma_flip) {
                let y = y_of(flip);
                if in_view(y) {
                    let flip_color = iced::Color::from_rgb8(240, 200, 60);
                    frame.stroke(
                        &canvas::Path::line(Point::new(x0, y), Point::new(x1, y)),
                        dashed(&[2.0, 3.0]).with_color(flip_color).with_width(2.0),
                    );
                    label_at(
                        frame,
                        y,
                        format!("◆ Estimated gamma flip {flip:.2}"),
                        flip_color,
                        11.0,
                    );
                }
            }

            // max pain: where the option holders collect the least at expiry
            if let (Some(pain), true) = (walls.max_pain, view.max_pain) {
                let y = y_of(pain);
                if in_view(y) {
                    frame.stroke(
                        &canvas::Path::line(Point::new(x0, y), Point::new(x1, y)),
                        dashed(&[8.0, 3.0, 2.0, 3.0])
                            .with_color(OI_MAX_PAIN_COLOR)
                            .with_width(1.5),
                    );
                    label_at(
                        frame,
                        y,
                        format!("Max pain {pain:.2}"),
                        OI_MAX_PAIN_COLOR,
                        10.5,
                    );
                }
            }
            // call wall / put wall: the single strikes holding the most call / put OI
            if view.call_put_walls {
                for (wall, name, color) in [
                    (walls.call_wall, "Call wall", resist),
                    (walls.put_wall, "Put wall", support),
                ] {
                    let Some((price, oi)) = wall else { continue };
                    let y = y_of(price);
                    if !in_view(y) {
                        continue;
                    }
                    frame.stroke(
                        &canvas::Path::line(Point::new(x0, y), Point::new(x1, y)),
                        canvas::Stroke::default().with_color(color).with_width(3.0),
                    );
                    label_at(
                        frame,
                        y,
                        format!("{name} {price:.2}  OI {}", oi_text(oi)),
                        color,
                        11.0,
                    );
                }
            }

            // the expected-move cone: from the live bar into the future, the 1 sd move after t
            // days is em_day * sqrt(t) (trading days for gold), with the day and week marks
            if let (Some(em), true, Basis::Time(timeframe)) =
                (walls.em_day, view.em_cone, self.basis)
                && let Some(last) = self
                    .series
                    .first()
                    .and_then(|s| s.latest_point())
                    .map(|p| *p.kline)
            {
                let start_price = last.close.to_f64();
                let spacing = scene.logical_bar_spacing().max(0.01);
                let px_per_day = spacing / timeframe.to_milliseconds().max(1) as f32 * 86_400_000.0;
                let x_live = full.x + scene.map_x_plot(0);
                let right = plot.x + plot.width;
                if x_live < right && px_per_day.is_finite() {
                    let cone_color = em_color.scale_alpha(0.75);
                    let max_days = (((right - x_live) / px_per_day) as f64).min(7.0);
                    for sign in [1.0, -1.0] {
                        let mut path = canvas::path::Builder::new();
                        path.move_to(Point::new(x_live, y_of(start_price)));
                        let steps = 60;
                        for i in 1..=steps {
                            let days = max_days * f64::from(i) / f64::from(steps);
                            let price = start_price
                                + sign * crate::oi_zones::expected_move(walls.asset, em, days);
                            path.line_to(Point::new(
                                x_live + days as f32 * px_per_day,
                                y_of(price),
                            ));
                        }
                        frame.stroke(
                            &path.build(),
                            canvas::Stroke::default()
                                .with_color(cone_color)
                                .with_width(1.3),
                        );
                    }
                    for (days, name) in [(1.0, "Day"), (7.0, "Week")] {
                        let x = x_live + days as f32 * px_per_day;
                        for (sign, mark) in [(1.0, "+"), (-1.0, "-")] {
                            let price = start_price
                                + sign * crate::oi_zones::expected_move(walls.asset, em, days);
                            let y = y_of(price);
                            if !in_view(y) {
                                continue;
                            }
                            // the mark on the cone, then a dashed run to the axis with the label
                            let x = x.min(right);
                            frame.fill(&canvas::Path::circle(Point::new(x, y), 2.5), cone_color);
                            frame.stroke(
                                &canvas::Path::line(Point::new(x, y), Point::new(right, y)),
                                dashed(&[4.0, 4.0])
                                    .with_color(cone_color.scale_alpha(0.7))
                                    .with_width(1.0),
                            );
                            frame.fill_text(canvas::Text {
                                content: format!("{name} {mark}1σ {price:.2}"),
                                position: Point::new(right - 6.0, y - 7.0),
                                color: cone_color,
                                size: 10.0.into(),
                                align_x: iced::Alignment::End.into(),
                                align_y: iced::Alignment::Center.into(),
                                font: style::MONO,
                                ..Default::default()
                            });
                        }
                    }
                }
            }

            if !view.status {
                return;
            }
            let now = exchange::clock::now_ms() as f64 / 1000.0;
            let age = |h: f64| {
                if h < 1.0 {
                    format!("{:.0}m", (h * 60.0).max(0.0))
                } else {
                    format!("{h:.1}h")
                }
            };
            // every source: its age if it is in the merge, its last age and why if not
            let sources = walls
                .sources
                .iter()
                .map(|s| {
                    let name = match s.name {
                        "Deribit" | "Deribit (BTCFlow)" => format!("{} (OI delayed 8h)", s.name),
                        _ if s.proxy => format!("{} proxy", s.name),
                        _ => s.name.to_string(),
                    };
                    let why = s
                        .error
                        .as_deref()
                        .map(|e| format!(" ✕ {}", e.chars().take(32).collect::<String>()))
                        .unwrap_or_default();
                    match (s.used, s.updated_epoch_s) {
                        (true, Some(t)) => format!("{name} {}{why}", age((now - t) / 3600.0)),
                        (false, Some(t)) => {
                            format!("{name} stale {}{why}", age((now - t) / 3600.0))
                        }
                        _ if why.is_empty() => format!("{name} …"),
                        _ => format!("{name}{why}"),
                    }
                })
                .collect::<Vec<_>>()
                .join(" · ");
            let age_color = match walls.age_hours(now) {
                Some(h) if h <= 2.0 => support,
                Some(h) if h <= 24.0 => palette.warning.base.color,
                Some(_) => palette.danger.base.color,
                None => palette.background.strong.text,
            };
            let vrp = walls
                .vrp
                .map(|v| {
                    if v > 0.0 {
                        format!("IV above realised vol (VRP {v:+.1})")
                    } else {
                        format!("IV below realised vol (VRP {v:+.1})")
                    }
                })
                .unwrap_or_default();
            let expiries = match (walls.expiry, &walls.expiry_date) {
                (crate::oi_zones::ExpiryPick::Nearest, Some(date)) => format!(" (exp {date})"),
                (crate::oi_zones::ExpiryPick::Nearest, None) => " (nearest exp)".to_string(),
                (crate::oi_zones::ExpiryPick::Week, _) => " (exp ≤ 1 wk)".to_string(),
                (crate::oi_zones::ExpiryPick::All, _) => String::new(),
            };
            let mut footer = format!("OI ZONES{expiries} · {sources}");
            if let (Some(gex), true) = (walls.net_gex, view.net_gex && right_room + left_room <= 0.0) {
                let amount = money_label(gex.abs());
                let sign = if gex < 0.0 { "-" } else { "+" };
                footer = format!("{footer} · Est. net GEX {sign}{amount} per 1%");
            }
            if let Some(note) = &walls.note {
                footer = if sources.is_empty() {
                    format!("OI ZONES · {note}")
                } else {
                    format!("OI ZONES · {note} · {sources}")
                };
            }
            // one status line, bottom-left, moved up past any level label in the way
            if view.gamma_flip && walls.note.is_none() && walls.sources.iter().any(|s| s.used) {
                match walls.gamma_flip {
                    Some(flip) if !in_view(y_of(flip)) => {
                        let direction = if y_of(flip) < plot.y { "↑" } else { "↓" };
                        footer.push_str(&format!(
                            " · Est. Gamma Flip {flip:.2} {direction} off-screen"
                        ));
                    }
                    None => footer.push_str(" · Gamma Flip unavailable for these expiries"),
                    _ => {}
                }
            }
            if !vrp.is_empty() {
                footer = format!("{footer} · {vrp}");
            }
            let width = footer.chars().count() as f32 * 11.0 * 0.6;
            let line_h = 13.0;
            // a level line at the bottom edge carries its label just above it: go above that
            let bottom = plot.y + plot.height;
            let base = painting::marks::level_label_line_in(bottom - 2.0 * line_h - 8.0, bottom)
                .map_or(bottom - 6.0, |line_y| line_y - 16.0);
            let center = painting::marks::reserve_label_slot_upward(
                plot.x + 8.0,
                plot.x + 8.0 + width,
                base - line_h * 0.5,
                line_h,
            );
            frame.fill_text(canvas::Text {
                content: footer,
                position: Point::new(plot.x + 8.0, center),
                color: age_color,
                size: 11.0.into(),
                align_x: iced::Alignment::Start.into(),
                align_y: iced::Alignment::Center.into(),
                font: style::MONO,
                ..Default::default()
            });
        });
    }
}

#[cfg(test)]
mod shortcut_tests {
    use super::*;
    use data::chart::kline::DrawingTool;
    use keyboard::Modifiers;
    use keyboard::key::{Code, Physical};

    #[test]
    fn alt_digits_pick_favorites_and_alt_letters_tools() {
        let alt = Modifiers::ALT;
        assert_eq!(favorite_shortcut(Physical::Code(Code::Digit1), alt), Some(0));
        assert_eq!(favorite_shortcut(Physical::Code(Code::Digit9), alt), Some(8));
        assert_eq!(favorite_shortcut(Physical::Code(Code::Digit0), alt), None);
        assert_eq!(
            favorite_shortcut(Physical::Code(Code::Digit1), alt | Modifiers::CTRL),
            None
        );
        assert_eq!(
            favorite_shortcut(Physical::Code(Code::Digit1), Modifiers::empty()),
            None
        );
        assert_eq!(
            drawing_tool_shortcut(Physical::Code(Code::KeyT), alt),
            Some(DrawingTool::Trendline)
        );
        assert_eq!(tool_key(DrawingTool::Box), Some("R"));
    }
}
