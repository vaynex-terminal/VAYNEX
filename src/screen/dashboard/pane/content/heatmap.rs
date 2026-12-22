use crate::widget::chart::heatmap::{
    self as heatmap_widget, DEFAULT_Y_AXIS_GUTTER, HeatmapShaderWidget, InstanceBuilder,
    scene::{
        Scene,
        depth_grid::{GridRing, HeatmapPalette},
    },
    ui::{
        CanvasCaches, CanvasInvalidation, axisx::AxisXLabelCanvas, axisy::AxisYLabelCanvas,
        overlay::OverlayCanvas,
    },
    view::{self, ViewConfig, ViewInputs, ViewWindow},
};

use super::super::BackgroundJob;
use crate::screen::dashboard::pane::ChartAction as Action;
use crate::screen::dashboard::pane::settings::HeatmapIndicatorMessage;
use crate::screen::dashboard::recorder::{HistoryCache, RecordedHistory};
use data::aggr::time::TimeSeries;
use data::chart::heatmap::indicators::{
    DepthDistance, DepthReplayResult, DepthSource, HeatmapIndicator, HeatmapIndicatorConfig,
    HeatmapIndicators, HeatmapPanel, HeatmapReplay,
};
use data::chart::{
    Basis,
    heatmap::{DepthSnapshotUpdate, HeatmapDataPoint, HistoricalDepth},
};
use enum_map::EnumMap;
use exchange::depth::Depth;
use exchange::unit::{Price, PriceStep};
use exchange::{TickerInfo, Trade, UnixMs};

use std::time::{Duration, Instant};

// Volume strip
const STRIP_HEIGHT_FRAC: f32 = 0.10;

// Debounce heavy CPU rebuilds (notably `rebuild_from_historical`) during interaction
const REBUILD_DEBOUNCE_MS: u64 = 250;

// If rendering stalls longer than this, assume GPU heatmap texture may have been lost/desynced
const HEATMAP_RESYNC_AFTER_STALL_MS: u64 = 750;

// Volume profile width as % of viewport width
const VOLUME_PROFILE_WIDTH_PCT: f32 = 0.10;

// Depth profile width in pixels fixed
const DEPTH_PROFILE_WIDTH_PX: f32 = 160.0;
const OPEN_BOOK_WINDOW_MS: u64 = 5 * 60_000;
const MIN_OPEN_BOOK_WINDOW_MS: u64 = 8_000;

pub type Message = heatmap_widget::Message;

#[derive(Debug, Clone)]
pub enum BackgroundMessage {
    ReplayCompleted {
        job_id: u64,
    },
    TradesBackfilled {
        ticker: TickerInfo,
        until: UnixMs,
        trades: Vec<Trade>,
    },
}

pub enum HeatmapContent {
    Active(Box<HeatmapShader>),
    Parked(HeatmapIndicatorConfig),
}

impl HeatmapContent {
    pub fn indicator_config(&self) -> &HeatmapIndicatorConfig {
        match self {
            Self::Active(chart) => chart.indicator_config(),
            Self::Parked(config) => config,
        }
    }

    pub fn set_indicator_config(&mut self, config: HeatmapIndicatorConfig) {
        match self {
            Self::Active(chart) => chart.set_indicator_config(config),
            Self::Parked(previous) => *previous = config,
        }
    }

    pub fn park(&mut self) {
        if let Self::Active(chart) = self {
            *self = Self::Parked(chart.indicator_config().clone());
        }
    }
}

/// The gold CFD's offset to Binance is measured again every 20 s, which would move the whole book
/// by a few cents (a step in every line at once). The rows keep the level of the first book
/// instead and the shown prices follow the offset.
#[derive(Debug, Clone, Copy, Default)]
struct SteadyLevel {
    /// (Offset the rows are on, latest offset, since when), in price units.
    held: Option<(i64, i64, UnixMs)>,
}

impl SteadyLevel {
    /// Past prices would be shown this far (USD) from the candles': the rows take the new level.
    const MAX_DRIFT: f64 = 0.25;

    /// Notes the offset of a new book; whether the shown prices changed.
    fn update(&mut self, shift: i64, time: UnixMs) -> bool {
        let before = self.drift();
        self.held = match self.held {
            Some((rows, _, since))
                if (shift - rows).abs() < Price::from_f64(Self::MAX_DRIFT).units =>
            {
                Some((rows, shift, since))
            }
            _ => Some((shift, shift, time)),
        };
        self.drift() != before
    }

    /// Units a price of now lies above its row's.
    fn drift(&self) -> i64 {
        self.held.map_or(0, |(rows, latest, _)| latest - rows)
    }

    fn shown(&self, price: Price) -> Price {
        Price::from_units(price.units.saturating_add(self.drift()))
    }

    /// Trades since the level is held, moved to the rows' level.
    fn trades_to_rows(&self, trades: &mut [Trade]) {
        let Some((_, _, since)) = self.held.filter(|_| self.drift() != 0) else {
            return;
        };
        for trade in trades.iter_mut().filter(|trade| trade.time >= since) {
            trade.price = Price::from_units(trade.price.units.saturating_sub(self.drift()));
        }
    }
}

/// The market's own trades with other venues' added, each held between the lowest and highest
/// of its column's quotes and own trades, from `from` on. None without venue trades there.
fn merged_trades(
    own: &TimeSeries<HeatmapDataPoint>,
    venues: &TimeSeries<HeatmapDataPoint>,
    depth: &HistoricalDepth,
    from: UnixMs,
) -> Option<TimeSeries<HeatmapDataPoint>> {
    let (&first, _) = venues.datapoints.range(from..).next()?;
    let mut merged = TimeSeries::<HeatmapDataPoint>::new(Basis::Time(own.interval), own.tick_size);
    merged.datapoints = own
        .datapoints
        .range(from..)
        .map(|(time, column)| (*time, column.clone()))
        .collect();
    let mut quotes = depth.best_quotes(first, UnixMs::new(u64::MAX)).peekable();
    let mut quote = depth.best_quotes(UnixMs::ZERO, first).next_back();
    let mut buffer = Vec::new();
    for (&time, column) in venues.datapoints.range(first..) {
        while let Some(next) = quotes.next_if(|(at, _, _)| *at <= time) {
            quote = Some(next);
        }
        let bounds = own
            .datapoints
            .get(&time)
            .into_iter()
            .flat_map(|own| own.grouped_trades.iter().map(|t| t.price))
            .chain(quote.into_iter().flat_map(|(_, bid, ask)| [bid, ask]))
            .fold(None, |range: Option<(Price, Price)>, price| {
                Some(range.map_or((price, price), |(low, high)| {
                    (low.min(price), high.max(price))
                }))
            });
        let Some((low, high)) = bounds else {
            continue;
        };
        buffer.clear();
        buffer.extend(column.grouped_trades.iter().map(|t| Trade {
            aggregate_id: 0,
            time,
            is_sell: t.is_sell,
            price: t.price.max(low).min(high),
            qty: t.qty,
        }));
        merged.ingest_trades_bucket(time, &buffer, own.tick_size);
    }
    Some(merged)
}

struct StartupBookGap {
    from: UnixMs,
    until: UnixMs,
    next_check: Instant,
    deadline: Instant,
    pending: Option<std::sync::mpsc::Receiver<Option<RecordedHistory>>>,
}

pub struct HeatmapShader {
    pub last_tick: Option<Instant>,
    scene: Scene,
    viewport: Option<iced::Rectangle>,
    palette: Option<HeatmapPalette>,
    instances: InstanceBuilder,
    canvas_caches: CanvasCaches,
    canvas_invalidation: CanvasInvalidation,

    step: PriceStep,
    pub basis: Basis,
    pub ticker_info: TickerInfo,
    pub config: data::chart::heatmap::Config,
    trades: TimeSeries<HeatmapDataPoint>,
    /// Other gold venues' trades (`crate::gold_venues`), apart from `trades`: those are saved
    /// and feed the CVD.
    venue_trades: TimeSeries<HeatmapDataPoint>,
    venue_span: data::chart::venue_span::VenueSpan,
    level: SteadyLevel,
    depth_history: HistoricalDepth,
    last_replay_book_bucket: Option<u64>,

    base_price: Option<Price>,
    clock: view::ExchangeClock,
    anchor: view::Anchor,
    y_axis_gutter: iced::Length,

    depth_grid: GridRing,
    depth_norm: view::DepthNormCache,
    data_gen: u64,
    qty_scale: f32,
    rebuild_policy: view::RebuildPolicy,
    indicators: HeatmapIndicators,
    indicator_panels: EnumMap<HeatmapPanel, heatmap_widget::scene::indicator::Panel>,
    depth_distance_input: String,
    replay: BackgroundJob<HeatmapReplay, HistoricalDepth, DepthReplayResult>,
    replay_requested: Option<HeatmapReplay>,
    cache: HistoryCache,
    pending_history: Option<std::sync::mpsc::Receiver<Option<RecordedHistory>>>,
    pending_shared_history: Option<std::sync::mpsc::Receiver<Option<RecordedHistory>>>,
    history_load_started: Instant,
    backfill_until: Option<UnixMs>,
    backfill_queued: bool,
    fit_open_window: bool,
    last_open_window_fit_ms: Option<u64>,
    startup_book_gap: Option<StartupBookGap>,
    history_controls: bool,
    history_time: String,
    history_notice: Option<&'static str>,
    history_view: bool,
    requested_history: Option<(
        UnixMs,
        Instant,
        std::sync::mpsc::Receiver<Option<RecordedHistory>>,
    )>,
}

impl HeatmapShader {
    pub fn new(
        basis: Basis,
        step: PriceStep,
        ticker_info: TickerInfo,
        config: Option<data::chart::heatmap::Config>,
        indicators: HeatmapIndicatorConfig,
    ) -> Self {
        let depth_history = HistoricalDepth::new(ticker_info.min_qty, step, basis);
        let trades = TimeSeries::<HeatmapDataPoint>::new(basis, step);
        let qty_scale: f32 = match exchange::unit::qty::volume_size_unit() {
            exchange::SizeUnit::Base => {
                let min_qty_f: f32 = ticker_info.min_qty.into();
                1.0 / min_qty_f
            }
            exchange::SizeUnit::Quote => 1.0,
        };

        let depth_distance_input = indicators.distance.to_string();
        let mut shader = Self {
            indicators: HeatmapIndicators::new(indicators, ticker_info.exchange().venue()),
            indicator_panels: EnumMap::default(),
            depth_distance_input,
            replay: BackgroundJob::default(),
            replay_requested: None,
            last_tick: None,
            scene: Scene::new(),
            viewport: None,
            palette: None,
            qty_scale,
            depth_history,
            last_replay_book_bucket: None,
            step,
            basis,
            ticker_info,
            trades,
            venue_trades: TimeSeries::<HeatmapDataPoint>::new(basis, step),
            venue_span: Default::default(),
            level: SteadyLevel::default(),
            base_price: None,
            clock: view::ExchangeClock::Uninit,
            y_axis_gutter: DEFAULT_Y_AXIS_GUTTER,
            instances: InstanceBuilder::default(),
            canvas_caches: CanvasCaches::default(),
            canvas_invalidation: CanvasInvalidation::default(),
            depth_grid: GridRing::default(),
            depth_norm: view::DepthNormCache::new(),
            data_gen: 1,
            rebuild_policy: view::RebuildPolicy::Idle,
            anchor: view::Anchor::default(),
            config: config.unwrap_or_default(),
            cache: HistoryCache::new(ticker_info, basis, step),
            pending_history: HistoryCache::load_background(ticker_info, basis, step, None),
            pending_shared_history: HistoryCache::load_shared_background(ticker_info, basis, step),
            history_load_started: Instant::now(),
            backfill_until: None,
            backfill_queued: false,
            fit_open_window: true,
            last_open_window_fit_ms: None,
            startup_book_gap: None,
            history_controls: false,
            history_time: String::new(),
            history_notice: None,
            history_view: false,
            requested_history: None,
        };
        if data::data_path(None)
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("testdata-"))
            && let Ok(date) = std::env::var("VAYNEX_DEBUG_BOOKMAP_HISTORY")
        {
            shader.update(Message::EditHistoryTime(date));
            shader.update(Message::OpenHistory);
        }
        crate::screen::dashboard::bookmap_worker::register(ticker_info, basis, step);
        shader
    }

    fn restore_saved(&mut self) {
        let Some(pending) = self.pending_history.as_ref() else {
            return;
        };
        let result = pending.try_recv();
        if matches!(result, Err(std::sync::mpsc::TryRecvError::Empty)) {
            return;
        }
        self.pending_history = None;
        if let Ok(Some(history)) = result
            && self.seed_history(history.depth, history.trades)
        {
            self.last_open_window_fit_ms = None;
            log::info!(
                "Bookmap loaded local history for {} in {} ms",
                self.ticker_info.ticker,
                self.history_load_started.elapsed().as_millis()
            );
        }
    }

    fn restore_shared(&mut self) {
        let Some(pending) = self.pending_shared_history.as_ref() else {
            return;
        };
        let result = pending.try_recv();
        if matches!(result, Err(std::sync::mpsc::TryRecvError::Empty)) {
            return;
        }
        self.pending_shared_history = None;
        if let Ok(Some(history)) = result
            && self.seed_history(history.depth, history.trades)
        {
            self.last_open_window_fit_ms = None;
            log::info!(
                "Bookmap imported independent recorder history for {}",
                self.ticker_info.ticker
            );
        }
    }

    fn reset_history_view(&mut self) {
        self.pending_history = None;
        self.pending_shared_history = None;
        self.startup_book_gap = None;
        self.backfill_until = None;
        self.backfill_queued = false;
        self.replay.cancel();
        self.replay_requested = None;
        self.base_price = None;
        self.clock = view::ExchangeClock::Uninit;
        self.anchor = view::Anchor::default();
        self.depth_history = HistoricalDepth::new(self.ticker_info.min_qty, self.step, self.basis);
        self.trades = TimeSeries::<HeatmapDataPoint>::new(self.basis, self.step);
        self.reset_venue_trades();
        self.level = SteadyLevel::default();
        self.indicators = HeatmapIndicators::new(
            self.indicators.config().clone(),
            self.ticker_info.exchange().venue(),
        );
        self.scene = Scene::new();
        self.scene.sync_palette(self.palette.as_ref());
        self.instances = InstanceBuilder::default();
        self.depth_norm = view::DepthNormCache::new();
        self.depth_grid.force_full_upload();
        self.canvas_invalidation.mark_all();
        self.last_open_window_fit_ms = None;
        self.rebuild_policy = self
            .rebuild_policy
            .request_rebuild_from_historical()
            .promote_to_immediate();
    }

    fn restore_requested_history(&mut self) {
        let Some((at, started, pending)) = self.requested_history.as_ref() else {
            return;
        };
        let result = pending.try_recv();
        if matches!(result, Err(std::sync::mpsc::TryRecvError::Empty))
            && started.elapsed() < Duration::from_secs(5)
        {
            return;
        }
        let at = *at;
        self.requested_history = None;
        let Ok(Some(history)) = result else {
            self.history_notice = Some("No recorded Depth near that time");
            return;
        };
        self.reset_history_view();
        self.history_view = true;
        self.fit_open_window = false;
        let latest = history.depth.latest_time().unwrap_or(at);
        self.seed_history(history.depth, history.trades);
        if let Some(size) = self.viewport_size_px() {
            self.scene
                .camera
                .reset_to_live_edge(size.width, false, false);
            let ago = latest.saturating_diff(at) / self.depth_history.aggr_time_ms();
            self.scene.camera.offset[0] -= ago as f32 * self.scene.cell.width_world();
        }
        self.history_notice = Some("Recorded Depth · select Live to resume");
        log::info!(
            "Bookmap opened recorded Depth for {} at {}",
            self.ticker_info.ticker,
            at.as_u64()
        );
    }

    pub fn update(&mut self, message: Message) {
        if matches!(
            message,
            Message::PanDeltaPx(_)
                | Message::ZoomAt { .. }
                | Message::ScrolledAxisX { .. }
                | Message::DragZoomAxisXKeepAnchor { .. }
        ) {
            self.fit_open_window = false;
        }
        match message {
            Message::ToggleHistory => self.history_controls = !self.history_controls,
            Message::EditHistoryTime(value) => self.history_time = value,
            Message::OpenHistory => {
                if let Some(at) =
                    super::kline::replay::parse_date(&self.history_time).map(UnixMs::new)
                {
                    self.requested_history =
                        HistoryCache::load_shared_at(self.ticker_info, self.basis, self.step, at)
                            .map(|read| (at, Instant::now(), read));
                    self.history_notice = Some(if self.requested_history.is_some() {
                        "Reading recorded Depth…"
                    } else {
                        "Recorder path unavailable or busy"
                    });
                } else {
                    self.history_notice = Some("Enter YYYY-MM-DD HH:mm in UTC");
                }
            }
            Message::ReturnToLive => {
                self.requested_history = None;
                if self.history_view {
                    self.reset_history_view();
                    self.history_view = false;
                    self.fit_open_window = true;
                    self.pending_history = HistoryCache::load_background(
                        self.ticker_info,
                        self.basis,
                        self.step,
                        None,
                    );
                    self.pending_shared_history = HistoryCache::load_shared_background(
                        self.ticker_info,
                        self.basis,
                        self.step,
                    );
                }
                self.history_notice = None;
            }
            Message::IndicatorYRangeChanged { kind, range } => {
                self.indicator_panels[kind].set_range(range);
            }
            Message::PanelSplitChanged { index, split } => {
                self.indicators.set_panel_split(index, split);
                self.canvas_invalidation.mark_all();
            }
            Message::BoundsChanged(bounds) => {
                self.viewport = Some(bounds);
                self.canvas_invalidation.mark_all();

                self.rebuild_policy = self.rebuild_policy.promote_to_immediate();
                self.rebuild_all(None);
            }
            Message::DragZoomAxisXKeepAnchor {
                factor,
                anchor_screen_x,
                viewport_w,
            } => {
                self.scene.zoom_column_world_keep_screen_anchor(
                    factor,
                    anchor_screen_x,
                    viewport_w,
                );
                self.canvas_invalidation.mark_axis_x_motion();

                let resumed = self.try_resume_if_x0_visible();
                self.try_rebuild_instances();
                if !resumed {
                    self.rebuild_policy = self.rebuild_policy.mark_input(Instant::now());
                }
            }
            Message::PanDeltaPx(delta_px) => {
                let cam_scale = self.scene.camera.scale();

                let dx_world = delta_px.x / cam_scale;
                let dy_world = delta_px.y / cam_scale;

                self.scene.camera.offset[0] -= dx_world;
                self.scene.camera.offset[1] -= dy_world;
                self.canvas_invalidation.mark_axes_motion();

                let resumed = self.try_resume_if_x0_visible();
                self.try_rebuild_instances();
                if !resumed {
                    self.rebuild_policy = self.rebuild_policy.mark_input(Instant::now());
                }
            }
            Message::ZoomAt { factor, cursor } => {
                let Some(size) = self.viewport_size_px() else {
                    return;
                };

                let current_scale = self.scene.camera.scale();
                let desired_scale = current_scale * factor;

                let Some((min_scale, max_scale)) = self.scene.cell.camera_scale_bounds_for_pixels()
                else {
                    return;
                };

                let target_scale = desired_scale.clamp(min_scale, max_scale);

                self.scene.camera.zoom_at_cursor_to_scale(
                    target_scale,
                    cursor.x,
                    cursor.y,
                    size.width,
                    size.height,
                );
                self.canvas_invalidation.mark_axes_motion();

                let resumed = self.try_resume_if_x0_visible();
                self.try_rebuild_instances();
                self.force_rebuild_if_ybin_changed();

                if !resumed {
                    self.rebuild_policy = self.rebuild_policy.mark_input(Instant::now());
                }
            }
            Message::ScrolledAxisY {
                factor,
                cursor_y,
                viewport_h,
            } => {
                self.scene.zoom_row_h_at(factor, cursor_y, viewport_h);
                self.canvas_invalidation.mark_axis_y_motion();

                self.try_rebuild_instances();
                self.force_rebuild_if_ybin_changed();

                self.rebuild_policy = self.rebuild_policy.mark_input(Instant::now());
            }
            Message::ScrolledAxisX {
                factor,
                cursor_x,
                viewport_w,
            } => {
                self.scene
                    .zoom_column_world_at(factor, cursor_x, viewport_w);
                self.canvas_invalidation.mark_axis_x_motion();

                let resumed = self.try_resume_if_x0_visible();
                self.try_rebuild_instances();
                if !resumed {
                    self.rebuild_policy = self.rebuild_policy.mark_input(Instant::now());
                }
            }
            Message::AxisYDoubleClicked => {
                self.scene.camera.offset[1] = 0.0;
                self.canvas_invalidation.mark_axis_y_motion();

                self.try_rebuild_instances();
                self.force_rebuild_if_ybin_changed();

                self.rebuild_policy = self.rebuild_policy.mark_input(Instant::now());
            }
            Message::AxisXDoubleClicked => {
                if let Some(size) = self.viewport_size_px() {
                    self.scene
                        .camera
                        .reset_to_live_edge(size.width, false, false);
                    self.scene.set_default_column_width();
                    self.fit_open_window = true;
                    self.last_open_window_fit_ms = None;
                    self.canvas_invalidation.mark_axis_x_motion();

                    let resumed = self.try_resume_if_x0_visible();
                    self.try_rebuild_instances();
                    if !resumed {
                        self.rebuild_policy = self.rebuild_policy.mark_input(Instant::now());
                    }
                }
            }
            Message::PauseBtnClicked => {
                if let Some(size) = self.viewport_size_px() {
                    self.scene.camera.reset_to_live_edge(size.width, true, true);
                    self.canvas_invalidation.mark_axis_x_motion();

                    let resumed = self.try_resume_if_x0_visible();

                    self.try_rebuild_instances();

                    if !resumed {
                        self.rebuild_policy = self.rebuild_policy.mark_input(Instant::now());
                    }
                }
            }
            Message::CursorMoved => {
                self.canvas_invalidation
                    .mark_cursor_moved(self.anchor.is_paused());
            }
        }
    }

    pub fn view(
        &self,
        timezone: data::UserTimezone,
        pixel_ratio: crate::window::PixelRatio,
    ) -> iced::Element<'_, Message> {
        let live_clock = self.clock.estimate_now_ms(Instant::now());
        let now = live_clock.unwrap_or_else(exchange::clock::now_ms);
        let snapshot_age = self
            .depth_history
            .snapshot_time()
            .map(|last| now.saturating_sub(last.as_u64()));
        let is_live = live_clock.is_some() && snapshot_age.is_some_and(|age| age <= 10_000);
        let quotes = self.depth_history.latest_time().and_then(|time| {
            self.depth_history
                .best_quotes(time, time)
                .next()
                .map(|(_, bid, ask)| (bid, ask))
        });
        let shown_quotes = quotes.map(|(bid, ask)| (self.level.shown(bid), self.level.shown(ask)));
        let recent_book_ms = self.depth_history.recent_book_span_ms(OPEN_BOOK_WINDOW_MS);
        let has_gap = self
            .depth_history
            .recorded_book_extent_ms(OPEN_BOOK_WINDOW_MS)
            > recent_book_ms.saturating_add(self.depth_history.aggr_time_ms() * 3);
        let header = self.bookmap_header(
            shown_quotes,
            is_live,
            live_clock.is_some(),
            snapshot_age,
            recent_book_ms,
            has_gap,
        );
        let mut top = iced::widget::column![
            header,
            iced::widget::button(if self.history_controls {
                "Hide history"
            } else {
                "History by time"
            })
            .on_press(Message::ToggleHistory)
            .padding([2, 6])
        ]
        .spacing(2);
        if self.history_controls || self.history_view {
            top = top.push(
                iced::widget::row![
                    iced::widget::text_input("YYYY-MM-DD HH:mm UTC", &self.history_time)
                        .on_input(Message::EditHistoryTime)
                        .on_submit(Message::OpenHistory)
                        .width(220)
                        .size(11),
                    iced::widget::button("Go")
                        .on_press(Message::OpenHistory)
                        .padding([2, 6]),
                    iced::widget::button("Live")
                        .on_press(Message::ReturnToLive)
                        .padding([2, 6]),
                    iced::widget::text(self.history_notice.unwrap_or("")).size(11),
                ]
                .spacing(5),
            );
        }
        if self.base_price.is_none() {
            let waiting = iced::widget::center(
                iced::widget::text(
                    if self.pending_history.is_some() || self.pending_shared_history.is_some() {
                        "Loading recorded Order Book"
                    } else if self.cfd_session_closed() {
                        "Market closed · Order Book resumes with the next session"
                    } else {
                        "Waiting for the first Order Book update"
                    },
                )
                .size(crate::style::text_size::BODY),
            )
            .width(iced::Length::Fill)
            .height(iced::Length::Fill);
            return top.push(waiting).into();
        }

        let render_latest_time = self.anchor.render_latest_time();
        let scroll_ref_bucket = self.anchor.scroll_ref_bucket();
        let is_paused = self.anchor.is_paused();

        let aggr_time = self.depth_history.aggr_time_ms();
        let latest_bucket = (render_latest_time / aggr_time) as i64;
        let render_base_price = self.anchor.effective_base_price(self.base_price);

        let overlay_geometry = self.viewport.and_then(|vp| {
            view::OverlayGeometry::compute(
                &self.scene.camera,
                vp.size(),
                view::OverlayGeometryConfig {
                    depth_profile_col_width_px: DEPTH_PROFILE_WIDTH_PX,
                    volume_strip_height_pct: STRIP_HEIGHT_FRAC,
                    volume_profile_width_pct: VOLUME_PROFILE_WIDTH_PCT,
                },
            )
        });

        let x_axis = AxisXLabelCanvas {
            cache: &self.canvas_caches.x_axis,
            time: view::TimeView {
                camera: &self.scene.camera,
                latest_bucket,
                interval_ms: aggr_time,
                column_world: self.scene.cell.width_world(),
                phase: self.anchor.x_phase_bucket(),
            },
            timezone,
            plot_bounds: self.viewport,
            is_paused,
            is_x0_visible: self
                .viewport
                .map(|vp| self.scene.profile_start_visible_x0(vp.size())),
        };
        let y_axis = AxisYLabelCanvas {
            cache: &self.canvas_caches.y_axis,
            plot_bounds: self.viewport,
            is_paused,
            camera: &self.scene.camera,
            base_price: render_base_price,
            drift: self.level.drift(),
            step: self.step,
            row_h: self.scene.cell.height_world(),
            label_precision: self.ticker_info.min_ticksize,
        };

        let overlay = OverlayCanvas {
            scene: &self.scene,
            depth_grid: &self.depth_grid,
            base_price: render_base_price,
            step: self.step,
            scroll_ref_bucket,
            qty_scale: self.qty_scale,
            tooltip_cache: &self.canvas_caches.overlay,
            scale_labels_cache: &self.canvas_caches.scale_labels,
            geometry: overlay_geometry,
            quote_history: self.config.price_path.then_some(&self.depth_history),
            depth_history: &self.depth_history,
            uses_cfd_session: exchange::adapter::convert::is_convert(&self.ticker_info.ticker),
            live_quotes: if self.config.quote_guides && is_live && !is_paused {
                quotes
            } else {
                None
            },
            book_meters: self.config.book_meters,
            time: x_axis.time,
            viewing_cache: matches!(self.clock, view::ExchangeClock::Uninit),
            historical_trades: &self.trades.datapoints,
            trade_history_until: self.backfill_until,
            is_paused,
            volume_strip_max_qty: self.instances.volume_strip_scale_max_qty,
            depth_profile_max_qty: self.instances.depth_profile_scale_max_qty,
            depth_profile_rows: &self.instances.depth_profile_rows,
            bubble_marks: &self.instances.bubble_marks,
            bubble_values: self.config.bubble_values.then_some((
                self.config.bubble_value_min_px,
                self.config.bubble_value_quote,
            )),
            volume_balance: {
                // buy / sell volume of the last minute of trades
                let latest = self
                    .trades
                    .datapoints
                    .range(..=UnixMs::new(render_latest_time))
                    .next_back()
                    .map(|(t, _)| t.as_u64());
                latest.map(|latest| {
                    let minute = UnixMs::new(latest.saturating_sub(60_000))..=UnixMs::new(latest);
                    self.trades
                        .datapoints
                        .range(minute.clone())
                        .chain(self.venue_trades.datapoints.range(minute))
                        .fold((0.0, 0.0), |(b, s), (_, p)| {
                            (b + p.buy_sell.0.to_f64(), s + p.buy_sell.1.to_f64())
                        })
                })
            },
            volume_profile_max_qty: self.instances.volume_profile_scale_max_qty,
            volume_profile_poc_y: self.instances.volume_profile_poc_y,
            volume_profile_label: match self.indicators.config().volume_profile {
                Some(data::chart::heatmap::ProfileKind::VisibleRange) => "Traded volume",
                _ => "Recent volume",
            },
            size_lot: data::util::size_lot(&self.ticker_info.ticker),
        };

        let chart = HeatmapShaderWidget::new(
            &self.scene,
            x_axis,
            y_axis,
            overlay,
            &self.indicators,
            self.ticker_info,
            &self.indicator_panels,
            pixel_ratio,
        )
        .with_y_axis_gutter(self.y_axis_gutter);

        top.push(iced::widget::container(chart).padding(1))
            .height(iced::Length::Fill)
            .into()
    }

    fn cfd_session_closed(&self) -> bool {
        exchange::adapter::convert::is_convert(&self.ticker_info.ticker)
            && exchange::adapter::convert::cfd_closed(exchange::clock::now_ms())
    }

    fn bookmap_header(
        &self,
        quotes: Option<(Price, Price)>,
        is_live: bool,
        has_connected: bool,
        snapshot_age: Option<u64>,
        recent_book_ms: u64,
        has_gap: bool,
    ) -> iced::Element<'_, Message> {
        use iced::widget::{column, container, responsive, row, text};
        use iced::{Alignment, Color, Length};
        let muted = crate::style::text_color::muted;
        let precision = self.ticker_info.min_ticksize;
        let has_history = !self.depth_history.is_empty();
        let closed = self.cfd_session_closed();
        let loading = self.pending_history.is_some() || self.pending_shared_history.is_some();
        let status = if self.history_view {
            "HISTORICAL"
        } else if closed {
            "MARKET CLOSED"
        } else if is_live {
            "LIVE"
        } else if has_connected {
            "DEPTH STALE"
        } else if loading && !has_history {
            "LOADING"
        } else if has_history {
            "CACHED"
        } else {
            "CONNECTING"
        };
        let status_color = if is_live && !closed && !self.history_view {
            Color::from_rgb8(84, 208, 177)
        } else {
            Color::from_rgb8(221, 181, 107)
        };
        let recent = match (recent_book_ms, loading, has_history) {
            (0, true, _) => "Loading history".to_owned(),
            (0, false, true) => "Available".to_owned(),
            (0, false, false) if closed => "Awaiting market open".to_owned(),
            (0, false, false) => "Awaiting first update".to_owned(),
            (span, _, _) => {
                let span = data::util::format_duration_ms(span);
                if has_gap {
                    format!("{span} · gap")
                } else {
                    span
                }
            }
        };
        let age = snapshot_age.map_or_else(
            || "—".to_owned(),
            |age| {
                if age < 1_000 {
                    "<1s".to_owned()
                } else {
                    format!("{} ago", data::util::format_duration_ms(age))
                }
            },
        );
        let show_quotes = self.config.quote_guides;
        container(responsive(move |size| {
            let field = |label: &'static str, value: String, color: Color| {
                container(
                    column![
                        text(label).size(10).style(muted),
                        text(value).size(13).font(crate::style::MONO).color(color),
                    ]
                    .spacing(2),
                )
                .width(Length::Fill)
            };
            let price = |price: Option<Price>| {
                price.map_or_else(|| "—".to_owned(), |p| p.to_string(precision))
            };
            let state = field("ORDER BOOK", status.to_owned(), status_color);
            let coverage = field(
                "RECENT DEPTH",
                recent.clone(),
                Color::from_rgb8(145, 180, 224),
            );
            let mut fields = row![state].align_y(Alignment::Center).spacing(8);
            if show_quotes && size.width >= 265.0 {
                fields = fields
                    .push(field(
                        "BEST BID",
                        price(quotes.map(|pair| pair.0)),
                        Color::from_rgb8(84, 208, 177),
                    ))
                    .push(field(
                        "BEST ASK",
                        price(quotes.map(|pair| pair.1)),
                        Color::from_rgb8(248, 136, 127),
                    ));
                if size.width >= 325.0 {
                    fields = fields.push(field(
                        "SPREAD",
                        price(quotes.map(|(bid, ask)| ask.saturating_sub(bid))),
                        Color::from_rgb8(204, 204, 241),
                    ));
                }
            }
            fields = fields.push(coverage);
            if size.width >= 460.0 {
                fields = fields.push(field("LAST UPDATE", age.clone(), status_color));
            }
            fields.into()
        }))
        .width(Length::Fill)
        .height(44)
        .padding([5, 9])
        .style(crate::style::inspector_control)
        .into()
    }

    fn schedule_startup_book_gap(&mut self, latest: UnixMs, until: UnixMs) {
        let from = latest.saturating_add(self.depth_history.aggr_time_ms());
        if self.startup_book_gap.is_none()
            && from < until
            && until.as_u64().saturating_sub(from.as_u64()) <= 45_000
        {
            let now = Instant::now();
            self.startup_book_gap = Some(StartupBookGap {
                from,
                until,
                next_check: now,
                deadline: now + Duration::from_secs(30),
                pending: None,
            });
        }
    }

    fn bridge_startup_book(&mut self, now: Instant) {
        let Some(gap) = self.startup_book_gap.as_mut() else {
            return;
        };
        if now >= gap.deadline {
            self.startup_book_gap = None;
            return;
        }
        let Some(pending) = gap.pending.as_ref() else {
            if now >= gap.next_check {
                gap.next_check = now + Duration::from_secs(2);
                gap.pending = HistoryCache::load_background(
                    self.ticker_info,
                    self.basis,
                    self.step,
                    Some(gap.until),
                );
            }
            return;
        };
        let result = pending.try_recv();
        if matches!(result, Err(std::sync::mpsc::TryRecvError::Empty)) {
            return;
        }
        gap.pending = None;
        let Ok(Some(history)) = result else {
            return;
        };
        let from = gap.from;
        let until = gap.until;
        if self.depth_history.bridge_book(&history.depth, from, until) {
            self.startup_book_gap = None;
            for (time, trades) in history.trades.datapoints.range(from..until) {
                self.trades
                    .datapoints
                    .entry(*time)
                    .or_insert_with(|| HeatmapDataPoint {
                        grouped_trades: trades.grouped_trades.clone(),
                        buy_sell: trades.buy_sell,
                    });
            }
            self.restore_cvd();
            self.canvas_invalidation.mark_all();
            self.rebuild_policy = self
                .rebuild_policy
                .request_rebuild_from_historical()
                .promote_to_immediate();
            log::info!(
                "Bookmap joined recorder depth to the live view for {}",
                self.ticker_info.ticker
            );
        }
    }

    fn fit_recent_book(&mut self, width: f32) {
        if !self.config.fit_recent_book || !self.fit_open_window || self.anchor.is_paused() {
            return;
        }
        let span = self
            .depth_history
            .recorded_book_extent_ms(OPEN_BOOK_WINDOW_MS);
        if span == 0 {
            return;
        }
        let window = span
            .saturating_add((span / 20).min(5_000))
            .clamp(MIN_OPEN_BOOK_WINDOW_MS, OPEN_BOOK_WINDOW_MS);
        if self.last_open_window_fit_ms.is_some_and(|previous| {
            previous == window
                || (window != OPEN_BOOK_WINDOW_MS
                    && window.abs_diff(previous) < (previous / 10).clamp(2_000, 10_000))
        }) {
            return;
        }
        let camera = &self.scene.camera;
        let edge_x = camera.world_to_screen_x(0.0, width);
        if edge_x < 40.0 {
            return;
        }
        let column_px = camera.world_to_screen_x(self.scene.cell.width_world(), width) - edge_x;
        let target_px = edge_x * self.depth_history.aggr_time_ms() as f32 / window as f32;
        if !column_px.is_finite() || column_px <= 0.0 {
            return;
        }
        self.scene
            .zoom_column_world_keep_screen_anchor(target_px / column_px, edge_x, width);
        if std::env::var_os("VAYNEX_PROFILE_CHARTS").is_some() {
            log::info!(
                "Bookmap opening fit for {}: {span} ms recorded, {window} ms target",
                self.ticker_info.ticker
            );
        }
        self.last_open_window_fit_ms = Some(window);
        self.canvas_invalidation.mark_axis_x_motion();
        self.rebuild_policy = self.rebuild_policy.promote_to_immediate();
    }

    pub fn update_theme(&mut self, theme: &iced_core::Theme) {
        let palette = HeatmapPalette::from_theme(theme);
        self.palette = Some(palette);

        self.scene.sync_palette(self.palette.as_ref());
        self.canvas_invalidation.mark_all();
    }

    pub fn tick_size(&self) -> PriceStep {
        self.step
    }

    /// called periodically on every window frame
    /// to update time-based rendering and animate/scroll
    pub fn invalidate(&mut self, now: Option<Instant>) -> Option<Action> {
        let now_i = now.unwrap_or_else(Instant::now);
        if let Some(gap) = self
            .last_tick
            .map(|last| now_i.saturating_duration_since(last))
            && gap >= Duration::from_millis(40)
            && std::env::var_os("VAYNEX_PROFILE_CHARTS").is_some()
        {
            log::info!(
                "perf: {} Bookmap frame late, {} ms after the last",
                self.ticker_info.ticker,
                gap.as_millis()
            );
        }
        self.last_tick = Some(now_i);

        if self.palette.is_none() {
            return Some(Action::RequestPalette);
        }
        self.restore_saved();
        self.restore_shared();
        self.restore_requested_history();
        let viewport_size = self.viewport_size_px()?;
        self.bridge_startup_book(now_i);
        self.fit_recent_book(viewport_size.width);

        if let Some(exchange_now_ms) = self.clock.estimate_now_ms(now_i) {
            let aggr_time = self.depth_history.aggr_time_ms();
            let x0_visible = self.scene.profile_start_visible_x0(viewport_size);

            let state_change = self.anchor.tick_live_and_auto_follow(
                exchange_now_ms,
                aggr_time,
                x0_visible,
                self.base_price,
            );

            self.auto_update_anchor(state_change);

            if !self.anchor.is_paused() {
                self.canvas_invalidation.mark_axis_x();
                self.canvas_invalidation.mark_overlay_tooltip();
            }
        }

        if let Some(w) = self.compute_view_window(viewport_size) {
            self.invalidate_with_view_window(now_i, self.depth_history.aggr_time_ms(), &w);
        }
        self.canvas_invalidation.apply(&self.canvas_caches);
        None
    }

    pub fn insert_depth(&mut self, depth: &Depth, update_t: UnixMs) {
        if self.history_view {
            return;
        }
        let received = depth;
        if self.level.update(received.shift, update_t) {
            self.canvas_invalidation.mark_axis_y();
            if std::env::var_os("VAYNEX_PROFILE_CHARTS").is_some() {
                log::info!(
                    "Bookmap level of {}: offset {:+.2}, rows held {:+.2} away",
                    self.ticker_info.ticker,
                    Price::from_units(received.shift).to_f64(),
                    Price::from_units(self.level.drift()).to_f64()
                );
            }
        }
        let on_rows = (self.level.drift() != 0)
            .then(|| exchange::adapter::convert::shift_depth(received, -self.level.drift()));
        let depth = on_rows.as_ref().unwrap_or(received);
        let last_cached = self.depth_history.latest_time();
        if matches!(
            self.depth_history.insert_latest_depth(depth, update_t),
            DepthSnapshotUpdate::Stale
        ) {
            return;
        }
        crate::screen::dashboard::recorder::DepthRecorder::sample_for_replay(
            self.ticker_info,
            false,
            &mut self.last_replay_book_bucket,
            update_t,
            received,
        );
        let was_cached = matches!(self.clock, view::ExchangeClock::Uninit);
        if was_cached && self.backfill_until.is_none() {
            let until = update_t.floor_to(self.depth_history.aggr_time);
            self.backfill_until = Some(until);
        }
        if let Some(last_cached) = last_cached {
            let bucket = update_t.floor_to(self.depth_history.aggr_time);
            // shorter silences are held (`BOOK_HOLD_MS`); the recorder's book may be on a slightly
            // different CFD level, a notch in every line
            if bucket.saturating_diff(last_cached)
                > data::chart::heatmap::BOOK_HOLD_MS.max(self.depth_history.aggr_time_ms() * 3)
            {
                self.schedule_startup_book_gap(last_cached, bucket);
            }
        }
        if was_cached {
            self.canvas_invalidation.mark_overlay_scale_labels();
        }

        self.indicators.ingest(
            HeatmapPanel::Spread,
            depth,
            update_t,
            self.depth_history.aggr_time,
            DepthSource::Live,
            self.step,
        );
        self.mark_needs_full_upload_if_stalled();
        let prev_effective_base = self.anchor.effective_base_price(self.base_price);

        let paused = self.anchor.is_paused();
        let is_interacting = matches!(self.rebuild_policy, view::RebuildPolicy::Debounced { .. });

        let aggr_interval = self.depth_history.aggr_time;
        let aggr_time = aggr_interval.to_milliseconds();
        let update_t_ms = update_t.as_u64();
        let rounded_t = update_t.floor_to(aggr_interval);
        let rounded_t_ms = rounded_t.as_u64();

        if let Some(mid) = depth.mid_price() {
            let mid_rounded = mid.round_to_step(self.step);
            self.anchor
                .apply_mid_price(mid_rounded, &mut self.base_price);
        }

        self.clock = self.clock.anchor_with_update(update_t_ms);

        self.anchor
            .set_scroll_ref_bucket_if_zero((rounded_t_ms / aggr_time) as i64);

        self.depth_grid.ensure_layout(aggr_time);
        if self.indicator_config().depth {
            self.indicators.ingest(
                HeatmapPanel::Depth,
                depth,
                update_t,
                aggr_interval,
                DepthSource::Live,
                self.step,
            );
        }

        if !paused {
            self.update_live_ring_and_scene(depth, rounded_t_ms, is_interacting);
        }

        self.data_gen = self.data_gen.wrapping_add(1);

        if (self.data_gen & 0x3F) == 0 {
            self.cleanup_old_data();
        }

        if !paused && !is_interacting {
            self.rebuild_policy = self.rebuild_policy.promote_to_immediate();
        }

        if self.anchor.effective_base_price(self.base_price) != prev_effective_base {
            self.refresh_y_axis_gutter();
            self.canvas_invalidation.mark_axis_y();
        }
        if self.pending_history.is_none() {
            self.cache.save(&self.depth_history, &self.trades, false);
        }
        if self.data_gen % 8 == 0 && std::env::var_os("VAYNEX_PROFILE_CHARTS").is_some() {
            log::info!(
                "perf: {} Bookmap depth applied in {} ms from exchange time",
                self.ticker_info.ticker,
                UnixMs::now().saturating_diff(update_t),
            );
        }
    }

    /// Show disk history immediately and adopt a newer snapshot from the background recorder.
    pub fn seed_history(
        &mut self,
        mut depth_history: HistoricalDepth,
        mut trades: TimeSeries<HeatmapDataPoint>,
    ) -> bool {
        if depth_history.is_empty() || depth_history.latest_time().is_none() {
            return false;
        }
        // Disk reads run while live depth starts. Keep the live side of the handoff if
        // the first WebSocket updates reach the chart before the cached history does.
        if depth_history.snapshot_time() < self.depth_history.snapshot_time() {
            let current_first = self
                .depth_history
                .best_quotes(UnixMs::ZERO, UnixMs::new(u64::MAX))
                .next();
            let recorded_first = depth_history
                .best_quotes(UnixMs::ZERO, UnixMs::new(u64::MAX))
                .next();
            if current_first
                .zip(recorded_first)
                .is_none_or(|(live, cached)| cached.0 >= live.0)
            {
                let latest = self.depth_history.latest_time().unwrap_or(UnixMs::ZERO);
                if self
                    .depth_history
                    .merge_missing_book(&depth_history, latest.saturating_sub(5 * 60_000))
                    == 0
                {
                    return false;
                }
                self.canvas_invalidation.mark_all();
                self.rebuild_policy = self
                    .rebuild_policy
                    .request_rebuild_from_historical()
                    .promote_to_immediate();
                return true;
            }
            std::mem::swap(&mut depth_history, &mut self.depth_history);
            std::mem::swap(&mut trades, &mut self.trades);
        }
        let latest = depth_history.latest_time().expect("history has a snapshot");
        let aggr_time = depth_history.aggr_time_ms();
        let mid = depth_history.depth_at(latest).mid_price();
        if self.base_price.is_none()
            && let Some(mid) = mid
        {
            self.anchor
                .apply_mid_price(mid.round_to_step(self.step), &mut self.base_price);
        }
        if matches!(self.clock, view::ExchangeClock::Uninit) {
            self.anchor
                .set_scroll_ref_bucket_if_zero((latest.as_u64() / aggr_time) as i64);
            self.anchor.update_live_timing(latest.as_u64(), 0.0);
        }

        // The candle recorder may only have a few seconds newer than the disk cache.
        // Keep the cached history before its first observation instead of replacing it.
        let first_quote = depth_history.best_quotes(UnixMs::ZERO, latest).next();
        if let Some((boundary, _, _)) = first_quote {
            if let Some(previous) = self.depth_history.latest_time() {
                self.schedule_startup_book_gap(previous, boundary);
            }
            let older = std::mem::replace(
                &mut self.depth_history,
                HistoricalDepth::new(self.ticker_info.min_qty, self.step, self.basis),
            );
            depth_history
                .merge_missing_book(&older, boundary.max(latest.saturating_sub(5 * 60_000)));
            depth_history.prepend_before(older, boundary);
            let older_trades = &mut self.trades.datapoints;
            drop(older_trades.split_off(&boundary));
            older_trades.append(&mut trades.datapoints);
            std::mem::swap(&mut trades.datapoints, older_trades);
        }

        self.depth_history = depth_history;
        // The candle recorder can inherit the older cache, placing the handoff gap
        // inside the incoming history instead of at its first quote.
        let from = UnixMs::new(latest.as_u64().saturating_sub(45_000));
        let interval = self.depth_history.aggr_time_ms();
        let mut next = latest;
        let gap = self
            .depth_history
            .best_quotes(from, latest)
            .rev()
            .find_map(|(time, _, _)| {
                let until = std::mem::replace(&mut next, time);
                (until.as_u64().saturating_sub(time.as_u64()) > interval * 3)
                    .then_some((time, until))
            });
        if let Some((last_quote, next_quote)) = gap {
            self.schedule_startup_book_gap(last_quote, next_quote);
        }
        self.trades = trades;
        self.restore_cvd();
        self.depth_grid.ensure_layout(aggr_time);
        self.depth_grid.force_full_upload();
        self.refresh_y_axis_gutter();
        self.canvas_invalidation.mark_all();
        self.rebuild_policy = self
            .rebuild_policy
            .request_rebuild_from_historical()
            .promote_to_immediate();
        true
    }

    pub fn insert_trades(&mut self, buffer: &[Trade], _update_t: UnixMs) {
        if self.history_view || buffer.is_empty() {
            return;
        }

        let mut on_rows = buffer.to_vec();
        self.level.trades_to_rows(&mut on_rows);
        let buffer = on_rows.as_slice();

        let aggr_interval = self.depth_history.aggr_time;
        self.trades.ingest_timed_trades(buffer);
        self.indicators.ingest_trades(buffer, aggr_interval);

        self.canvas_invalidation.mark_overlay_tooltip();
        self.canvas_invalidation.mark_overlay_scale_labels();
        self.try_rebuild_instances();
    }

    /// Whether this Bookmap shows the other gold venues' trades: the XAUUSD CFD's.
    pub fn takes_gold_venues(&self) -> bool {
        exchange::adapter::convert::is_gold(&self.ticker_info.ticker)
    }

    fn reset_venue_trades(&mut self) {
        self.venue_trades = TimeSeries::<HeatmapDataPoint>::new(self.basis, self.step);
        self.venue_span.reset();
    }

    /// The CVD panel from the trades held, the other venues' included when they count.
    fn restore_cvd(&mut self) {
        self.indicators.restore_cvd(&self.trades);
        if self.takes_gold_venues() && crate::gold_venues::in_volume() {
            let flow: Vec<Trade> = self
                .venue_trades
                .datapoints
                .iter()
                .flat_map(|(&time, column)| {
                    [(false, column.buy_sell.0), (true, column.buy_sell.1)].map(
                        move |(is_sell, qty)| Trade {
                            aggregate_id: 0,
                            time,
                            is_sell,
                            price: Price::from_f64(0.0),
                            qty,
                        },
                    )
                })
                .collect();
            self.indicators
                .add_flow(&flow, self.depth_history.aggr_time);
        }
    }

    /// Spans of stored other-venue trades still needed (epoch, from, to, single trades from):
    /// the shown book's.
    pub fn gold_venue_history_wants(&mut self) -> Vec<(uuid::Uuid, u64, u64, u64)> {
        if !self.takes_gold_venues()
            || self.pending_history.is_some()
            || self.pending_shared_history.is_some()
        {
            return Vec::new();
        }
        let first = self
            .depth_history
            .best_quotes(UnixMs::ZERO, UnixMs::new(u64::MAX))
            .next()
            .map(|(time, _, _)| time);
        let Some((first, last)) = first.zip(self.depth_history.latest_time()) else {
            return Vec::new();
        };
        let from = first.max(self.history_cutoff().unwrap_or(first)).as_u64();
        let (to, now) = (last.as_u64(), exchange::clock::now_ms());
        if from.saturating_add(10_000) >= to.min(now) {
            return Vec::new();
        }
        crate::gold_venue_archive::want(from);
        let generation = crate::gold_venues::generation();
        // its range is short: any arrival in it and all is read again
        let (new, seen) = crate::gold_venues::arrivals(self.venue_span.seen);
        self.venue_span.seen = seen;
        let arrived = new.iter().any(|(a, b)| *a <= to && *b >= from);
        if self.venue_span.generation != generation || arrived {
            self.venue_span.restart();
            self.venue_span.generation = generation;
        }
        let epoch = self.venue_span.epoch();
        self.venue_span
            .wants(from, to, now)
            .into_iter()
            .map(|(a, b)| (epoch, a, b, 0))
            .collect()
    }

    pub fn insert_venue_history(&mut self, epoch: uuid::Uuid, trades: &[Trade]) {
        if self.venue_span.epoch() != epoch {
            return;
        }
        let held = self.venue_span.replaced();
        if held.is_some() {
            self.venue_trades = TimeSeries::<HeatmapDataPoint>::new(self.basis, self.step);
            self.restore_cvd();
        }
        self.insert_venue_trades(trades, false);
        if let Some(held) = held {
            self.add_venue_trades(held, true);
        }
    }

    /// Other gold venues' trades (on Binance XAUUSDT's level) for the bubbles, the volume strip,
    /// the volume profile and the CVD.
    pub fn insert_venue_trades(&mut self, trades: &[Trade], live: bool) {
        if !self.takes_gold_venues() || (live && self.history_view) {
            return;
        }
        let mut trades = crate::gold_venues::on_cfd_level(&self.ticker_info, trades);
        self.level.trades_to_rows(&mut trades);
        self.add_venue_trades(trades, live);
    }

    fn add_venue_trades(&mut self, mut trades: Vec<Trade>, live: bool) {
        if live {
            self.venue_span.take_live(&mut trades);
        }
        if trades.is_empty() {
            return;
        }
        self.venue_trades.ingest_timed_trades(&trades);
        if crate::gold_venues::in_volume() {
            self.indicators
                .add_flow(&trades, self.depth_history.aggr_time);
        }
        if std::env::var_os("VAYNEX_DEBUG_GOLD_VENUES").is_some() {
            log::info!(
                "gold venues: Bookmap took {} trades, live {live}, {} columns",
                trades.len(),
                self.venue_trades.datapoints.len()
            );
        }
        self.canvas_invalidation.mark_overlay_tooltip();
        self.canvas_invalidation.mark_overlay_scale_labels();
        // live ones are drawn with the next book update, a few tenths of a second away at most
        if !live {
            self.try_rebuild_instances();
        }
    }

    pub fn indicator_config(&self) -> &HeatmapIndicatorConfig {
        self.indicators.config()
    }

    pub fn depth_distance_input(&self) -> &str {
        &self.depth_distance_input
    }

    pub fn set_indicator_config(&mut self, config: HeatmapIndicatorConfig) {
        if self.indicator_config() == &config {
            return;
        }

        for kind in HeatmapPanel::ALL {
            let previous = self.indicators.config();
            if (previous.is_enabled(kind.into()) && !config.is_enabled(kind.into()))
                || (kind == HeatmapPanel::Spread && previous.spread_unit != config.spread_unit)
                || (kind == HeatmapPanel::Depth && previous.distance != config.distance)
            {
                self.indicator_panels[kind] = Default::default();
            }
        }

        let overlays_changed = self.indicator_config().volume != config.volume
            || self.indicator_config().volume_profile != config.volume_profile;

        if self.indicator_config().distance != config.distance {
            self.depth_distance_input = config.distance.to_string();
        }

        if let Some(mut request) = self.indicators.reconfigure(config) {
            if let Some(queued) = self.replay_requested.take() {
                request.include(&queued);
            }
            self.replay_requested = Some(request);
        }
        self.replay_requested = self
            .replay_requested
            .take()
            .filter(|request| request.matches(self.indicator_config()));

        let obsolete = self
            .replay
            .snapshot()
            .is_some_and(|request| !request.matches(self.indicator_config()));
        if self.replay_requested.is_some() || obsolete {
            if let Some(request) = &mut self.replay_requested
                && let Some(previous) = self.replay.snapshot()
            {
                request.include(previous);
            }
            self.replay.cancel();
        }

        if overlays_changed {
            self.try_rebuild_instances();
        }

        self.canvas_invalidation.mark_all();
    }

    pub fn trade_backfill(
        &mut self,
        handles: &exchange::adapter::AdapterHandles,
    ) -> Option<iced::Task<BackgroundMessage>> {
        if self.history_view {
            return None;
        }
        let until = self.backfill_until?;
        let ticker = self.ticker_info;
        if self.backfill_queued
            || self.pending_history.is_some()
            || exchange::adapter::aggtrades::source_info(ticker)
                .exchange()
                .venue()
                != exchange::adapter::Venue::Binance
        {
            return None;
        }

        self.backfill_queued = true;
        let interval = self.depth_history.aggr_time_ms();
        let window_ms = self.viewport_size_px().map_or(360_000, |viewport| {
            let left = self.scene.camera.screen_to_world_x(0.0, viewport.width);
            (((-left / self.scene.cell.width_world()) * interval as f32) as u64)
                .clamp(120_000, 600_000)
        });
        let from = until.as_u64().saturating_sub(window_ms);

        // A warm switch already has virtually a screen of trade data.
        let expected = window_ms / interval;
        let have = self
            .trades
            .datapoints
            .range(UnixMs::new(from)..until)
            .count() as u64;
        if have * 10 >= expected * 9 {
            return None;
        }

        let handles = handles.clone();
        let fetch = matches!(
            crate::connector::fetcher::trade_fetch_mode(),
            crate::connector::fetcher::TradeFetchMode::Exchange,
        );
        Some(iced::Task::perform(
            async move {
                crate::connector::fetcher::bookmap_recent_trades(
                    &handles,
                    ticker,
                    from,
                    until.as_u64(),
                    fetch,
                )
                .await
            },
            move |trades| BackgroundMessage::TradesBackfilled {
                ticker,
                until,
                trades,
            },
        ))
    }

    fn install_trade_backfill(&mut self, until: UnixMs, trades: Vec<Trade>) {
        let interval = self.depth_history.aggr_time;
        let mut filled = TimeSeries::<HeatmapDataPoint>::new(self.basis, self.step);
        let cutoff = self.history_cutoff().unwrap_or(UnixMs::ZERO);
        for trade in trades {
            let bucket = trade.time.floor_to(interval);
            if bucket < until && bucket >= cutoff && !self.trades.datapoints.contains_key(&bucket) {
                filled.ingest_trades_bucket(bucket, std::slice::from_ref(&trade), self.step);
            }
        }
        if filled.datapoints.is_empty() {
            return;
        }
        log::info!(
            "Bookmap backfilled {} trade columns for {}",
            filled.datapoints.len(),
            self.ticker_info.ticker
        );
        self.trades.datapoints.append(&mut filled.datapoints);
        self.restore_cvd();
        self.try_rebuild_instances();
        self.canvas_invalidation.mark_all();
    }

    pub fn rebuild_indicators(&mut self) -> Option<iced::Task<BackgroundMessage>> {
        if let Some(job_id) = self.replay.pending_job() {
            self.complete_replay(job_id);
        }
        if self.replay.pending_job().is_some() {
            return None;
        }

        let request = self.replay_requested.take()?;
        let start = self.history_cutoff().unwrap_or_default();

        let history = self.depth_history.clone();
        self.replay.prepare(request.clone(), history);
        let worker = self.replay.launch(move |history, cancelled| {
            request
                .run(&history, start, || cancelled.check())
                .continue_value()
        })?;

        Some(iced::Task::perform(worker, |job_id| {
            BackgroundMessage::ReplayCompleted { job_id }
        }))
    }

    pub fn update_background(&mut self, message: BackgroundMessage) {
        if self.history_view {
            return;
        }
        match message {
            BackgroundMessage::ReplayCompleted { job_id } => self.complete_replay(job_id),
            BackgroundMessage::TradesBackfilled {
                ticker,
                until,
                trades,
            } => {
                if ticker == self.ticker_info && self.backfill_until == Some(until) {
                    self.install_trade_backfill(until, trades);
                }
            }
        }
    }

    fn complete_replay(&mut self, job_id: u64) {
        let Some(completed) = self.replay.poll(job_id) else {
            return;
        };
        if self
            .indicators
            .merge_replay(completed.output, self.history_cutoff().unwrap_or_default())
        {
            self.canvas_invalidation.mark_all();
        }
    }

    pub fn update_indicator_settings(&mut self, message: HeatmapIndicatorMessage) {
        let mut config = self.indicator_config().clone();
        match message {
            HeatmapIndicatorMessage::SpreadUnit(unit) => config.spread_unit = unit,
            HeatmapIndicatorMessage::VolumeProfile(kind) => config.volume_profile = Some(kind),
            HeatmapIndicatorMessage::Enabled(kind, enabled) => config.set_enabled(kind, enabled),
            HeatmapIndicatorMessage::DistanceEdited(value) => {
                self.depth_distance_input = value;
                return;
            }
            HeatmapIndicatorMessage::DistanceSubmitted => {
                let Some(distance) = DepthDistance::from_percent(&self.depth_distance_input) else {
                    return;
                };
                self.depth_distance_input = distance.to_string();
                config.distance = distance;
            }
        }
        self.set_indicator_config(config);
    }

    pub fn visual_config(&self) -> data::chart::heatmap::Config {
        self.config
    }

    pub fn set_visual_config(&mut self, config: data::chart::heatmap::Config) {
        if self.config == config {
            return;
        }

        let prev = self.config;
        self.config = config;

        let order_filter_changed =
            prev.order_size_filter.to_bits() != self.config.order_size_filter.to_bits();
        let trade_visual_changed = prev.trade_size_filter.to_bits()
            != self.config.trade_size_filter.to_bits()
            || prev.trade_size_scale != self.config.trade_size_scale
            || prev.trade_bubbles != self.config.trade_bubbles
            || prev.trade_filter_auto != self.config.trade_filter_auto
            || prev.auto_trade_show_pct.to_bits() != self.config.auto_trade_show_pct.to_bits();

        self.canvas_invalidation.mark_overlay_tooltip();
        self.canvas_invalidation.mark_overlay_scale_labels();

        if trade_visual_changed || order_filter_changed {
            self.try_rebuild_instances();
        }

        if order_filter_changed {
            self.data_gen = self.data_gen.wrapping_add(1);
            self.rebuild_policy = self
                .rebuild_policy
                .request_rebuild_from_historical()
                .mark_input(Instant::now());
        }
    }

    fn history_cutoff(&self) -> Option<UnixMs> {
        let aggr_time = self.depth_history.aggr_time_ms();
        let keep_buckets: u64 = (self.depth_grid.tex_w().max(1)) as u64;
        let keep_ms = keep_buckets.saturating_mul(aggr_time);
        let cutoff = self
            .depth_history
            .latest_time()?
            .as_u64()
            .saturating_sub(keep_ms);
        let cutoff_rounded = (cutoff / aggr_time) * aggr_time;
        Some(UnixMs::new(cutoff_rounded))
    }

    fn cleanup_old_data(&mut self) {
        // Keep CPU history aligned with what the ring can represent
        let Some(cutoff) = self.history_cutoff() else {
            return;
        };
        self.indicators.prune_before(cutoff);

        // Prune trades (TimeSeries datapoints are bucket timestamps)
        let keep = self.trades.datapoints.split_off(&cutoff);
        self.trades.datapoints = keep;
        let keep = self.venue_trades.datapoints.split_off(&cutoff);
        self.venue_trades.datapoints = keep;

        self.depth_history.cleanup_old_price_levels(cutoff);
    }

    fn compute_view_window(&self, viewport_size: iced::Size) -> Option<ViewWindow> {
        let latest_time = self.depth_history.latest_time()?.as_u64();
        let base_price = self.anchor.effective_base_price(self.base_price)?;

        let cfg = ViewConfig {
            depth_profile_col_width_px: DEPTH_PROFILE_WIDTH_PX,
            volume_strip_height_pct: STRIP_HEIGHT_FRAC,
            volume_profile_width_pct: VOLUME_PROFILE_WIDTH_PCT,
            max_steps_per_y_bin: i64::from(self.depth_grid.tex_h()),
        };

        let latest_render = self.anchor.effective_render_latest_time(latest_time);
        let latest_data_for_view = if self.anchor.is_paused() && latest_render > 0 {
            latest_render
        } else {
            latest_time
        };

        let input = ViewInputs {
            aggr_time: self.depth_history.aggr_time_ms(),
            latest_time_data: latest_data_for_view,
            latest_time_render: latest_render,
            base_price,
            step: self.step,
            cell: self.scene.cell,
        };

        ViewWindow::compute(cfg, &self.scene.camera, viewport_size, input)
    }

    /// Rebuild only CPU overlay instances (profile/volume/trades). This is intended to be
    /// cheap enough to run during interaction, unlike [`GridRing::rebuild_from_historical()`].
    fn rebuild_instances(&mut self, w: &ViewWindow) {
        let started = Instant::now();
        self.build_scene_instances(w);
        if std::env::var_os("VAYNEX_PROFILE_CHARTS").is_some() {
            log::info!(
                "perf: {} Bookmap trades built in {:.2} ms",
                self.ticker_info.ticker,
                started.elapsed().as_secs_f64() * 1000.0
            );
        }
    }

    fn build_scene_instances(&mut self, w: &ViewWindow) {
        let Some(palette) = &self.palette else {
            return;
        };
        let latest_time = match self.depth_history.latest_time().map(UnixMs::as_u64) {
            Some(time) => time,
            None => return,
        };
        let latest_time = if self.anchor.is_paused() {
            self.anchor.effective_render_latest_time(latest_time)
        } else {
            latest_time
        };
        let base_price = match self.anchor.effective_base_price(self.base_price) {
            Some(price) => price,
            None => return,
        };

        // Keep trade-profile fade params synchronized with the same window used for
        // instance building so overlay labels anchor to current geometry immediately.
        self.scene.params.set_trade_fade(w);

        // If we are interacting (debounced), keep overlays on the *same* y-binning
        let mut effective_window = *w;
        if matches!(self.rebuild_policy, view::RebuildPolicy::Debounced { .. }) {
            let heatmap_steps_per_y_bin: i64 = self.scene.params.steps_per_y_bin();

            if effective_window.steps_per_y_bin != heatmap_steps_per_y_bin {
                effective_window.steps_per_y_bin = heatmap_steps_per_y_bin;
                effective_window.y_bin_h_world =
                    effective_window.row_h * (heatmap_steps_per_y_bin as f32);
            }
        }

        let latest_depth = self
            .depth_history
            .order_runs_at(
                effective_window.highest,
                effective_window.lowest,
                UnixMs::new(latest_time),
            )
            .map(|(price, run)| (*price, run.qty, run.is_bid));

        // only what is drawn: this runs with every update
        let aggr = self.depth_history.aggr_time_ms().max(1);
        let profile = match self.indicators.config().volume_profile.as_ref() {
            Some(data::chart::heatmap::ProfileKind::FixedWindow(columns)) => latest_time
                .min(effective_window.latest_vis)
                .saturating_sub((*columns as u64 + 1).saturating_mul(aggr)),
            _ => u64::MAX,
        };
        let from = effective_window.earliest.min(profile) / aggr * aggr;
        let merged = merged_trades(
            &self.trades,
            &self.venue_trades,
            &self.depth_history,
            UnixMs::new(from),
        );
        let built = self.instances.build_instances(
            &effective_window,
            merged.as_ref().unwrap_or(&self.trades),
            latest_depth,
            base_price,
            self.step,
            self.depth_grid.y_anchor_price(),
            latest_time,
            self.anchor.scroll_ref_bucket(),
            palette,
            &self.config,
            &self.ticker_info.market_type(),
            self.indicators.config().volume_profile.as_ref(),
            self.indicators
                .config()
                .is_enabled(HeatmapIndicator::Volume),
        );

        let draw_list = built.draw_list();

        self.scene.set_circles(built.circles);
        self.scene.set_rectangles(built.rects);
        self.scene.set_draw_list(draw_list);
        self.canvas_invalidation.mark_overlay_scale_labels();
    }

    fn try_rebuild_instances(&mut self) {
        let Some(size) = self.viewport_size_px() else {
            return;
        };
        let Some(w) = self.compute_view_window(size) else {
            return;
        };

        self.rebuild_instances(&w);
    }

    fn rebuild_all(&mut self, window: Option<ViewWindow>) {
        let Some(w) = window.or_else(|| {
            let size = self.viewport_size_px()?;
            self.compute_view_window(size)
        }) else {
            self.scene.clear();
            self.depth_grid.force_full_upload();
            return;
        };

        let latest_time = match self.depth_history.latest_time().map(UnixMs::as_u64) {
            Some(time) => time,
            None => return,
        };
        let base_price = match self.anchor.effective_base_price(self.base_price) {
            Some(price) => price,
            None => return,
        };

        let aggr_time: u64 = self.depth_history.aggr_time_ms();
        let market_type = self.ticker_info.market_type();
        let size_in_quote_ccy =
            exchange::unit::qty::volume_size_unit() == exchange::SizeUnit::Quote;
        let order_size_filter = self.config.order_size_filter.max(0.0);

        let Some(recenter_target) = self.scene.price_at_center(base_price, self.step) else {
            return;
        };

        let prev_steps_per_y_bin: i64 = self.scene.params.steps_per_y_bin();
        let new_steps_per_y_bin: i64 = w.steps_per_y_bin.max(1);

        self.scene.params.set_steps_per_y_bin(new_steps_per_y_bin);

        // Consume one-shot rebuild directives.
        let force_from_policy = self.rebuild_policy.take_force_rebuild_from_historical();
        let force_full_rebuild = force_from_policy;

        let need_full_rebuild = self.depth_grid.should_full_rebuild(
            prev_steps_per_y_bin,
            new_steps_per_y_bin,
            recenter_target,
            self.step,
            force_full_rebuild,
        );

        let effective_latest = if self.anchor.is_paused() {
            self.anchor.effective_render_latest_time(latest_time).max(1)
        } else {
            latest_time.max(1)
        };

        let final_latest = if need_full_rebuild {
            self.depth_grid.ensure_layout(aggr_time);

            let (oldest, newest) = self
                .depth_grid
                .horizon_time_window_ms(effective_latest, aggr_time);

            let (rebuild_highest, rebuild_lowest) = self.depth_grid.rebuild_price_bounds(
                recenter_target,
                self.step,
                new_steps_per_y_bin,
            );

            let rebuild_started = Instant::now();
            self.depth_grid.rebuild_from_historical(
                &self.depth_history,
                oldest,
                newest,
                recenter_target,
                self.step,
                new_steps_per_y_bin,
                self.qty_scale,
                rebuild_highest,
                rebuild_lowest,
                &market_type,
                size_in_quote_ccy,
                order_size_filter,
            );
            if std::env::var_os("VAYNEX_PROFILE_CHARTS").is_some() {
                log::info!(
                    "perf: {} Bookmap grid rebuilt in {} ms",
                    self.ticker_info.ticker,
                    rebuild_started.elapsed().as_millis()
                );
            }

            self.data_gen = self.data_gen.wrapping_add(1);

            newest
        } else {
            effective_latest
        };

        self.scene.sync_heatmap_texture(
            &self.depth_grid,
            base_price,
            self.step,
            self.qty_scale,
            final_latest,
            aggr_time,
            self.anchor.scroll_ref_bucket(),
        );

        // Guard for callers that trigger `rebuild_all` outside `invalidate` (e.g. resume
        // actions from `update`) which can lead to stale texture data but new y-mapping.
        self.scene
            .sync_heatmap_upload_from_grid(&mut self.depth_grid, need_full_rebuild);

        self.rebuild_instances(&w);
    }

    /// If the y-binning (steps_per_y_bin) would change, we must rebuild the heatmap texture.
    fn force_rebuild_if_ybin_changed(&mut self) {
        if matches!(self.rebuild_policy, view::RebuildPolicy::Debounced { .. }) {
            return;
        }

        let Some(viewport_size) = self.viewport_size_px() else {
            return;
        };
        let Some(w) = self.compute_view_window(viewport_size) else {
            return;
        };

        let cur_steps_per_y_bin: i64 = self.scene.params.steps_per_y_bin();
        if w.steps_per_y_bin != cur_steps_per_y_bin {
            self.rebuild_policy = self.rebuild_policy.promote_to_immediate();
            self.rebuild_all(Some(w));
        }
    }

    fn viewport_size_px(&self) -> Option<iced::Size<f32>> {
        self.viewport.map(|r| r.size())
    }

    fn invalidate_with_view_window(&mut self, now_i: Instant, aggr_time: u64, w: &ViewWindow) {
        let latest_time = match self.depth_history.latest_time().map(UnixMs::as_u64) {
            Some(time) => time,
            None => return,
        };
        let base_price = match self.anchor.effective_base_price(self.base_price) {
            Some(price) => price,
            None => return,
        };

        self.scene.params.set_trade_fade(w);
        if let Some(recenter_target) = self.scene.price_at_center(base_price, self.step)
            && self.depth_grid.should_recenter(recenter_target, self.step)
        {
            // Recenter implies a y-mapping change: force rebuild-from-historical so older cols
            // get repopulated under the new anchor
            self.rebuild_policy = self
                .rebuild_policy
                .request_rebuild_from_historical()
                .promote_to_immediate();
        }

        let aggr_time = aggr_time.max(1);
        let render_latest_time_eff = self.anchor.effective_render_latest_time(latest_time);
        let render_bucket: i64 = (render_latest_time_eff / aggr_time) as i64;

        let (scroll_ref_bucket, origin_x) = self.anchor.sync_scroll_ref_and_origin_x(render_bucket);

        let latest_time_for_heatmap = if self.anchor.is_paused() {
            render_latest_time_eff
        } else {
            latest_time
        };

        self.scene.params.set_origin_x(origin_x);
        self.scene.sync_heatmap_texture(
            &self.depth_grid,
            base_price,
            self.step,
            self.qty_scale,
            latest_time_for_heatmap,
            aggr_time,
            scroll_ref_bucket,
        );

        let (do_overlays, do_full, next_policy) =
            self.rebuild_policy.decide(now_i, REBUILD_DEBOUNCE_MS);

        if do_overlays {
            self.rebuild_instances(w);
        }
        if do_full {
            self.rebuild_all(Some(*w));
        }

        self.scene
            .sync_heatmap_upload_from_grid(&mut self.depth_grid, false);

        self.rebuild_policy = next_policy;

        self.update_depth_norm_and_params(*w, now_i);
    }

    fn update_depth_norm_and_params(&mut self, w: ViewWindow, now_i: Instant) {
        let latest_incl = w.latest_vis.saturating_add(w.aggr_time);
        let is_interacting = matches!(self.rebuild_policy, view::RebuildPolicy::Debounced { .. });

        let norm_gen = if is_interacting || self.anchor.is_paused() {
            self.data_gen
        } else {
            latest_incl / w.aggr_time.max(1)
        };

        let denom = self.depth_norm.compute_throttled(
            &self.depth_history,
            &w,
            latest_incl,
            self.step,
            &self.ticker_info.market_type(),
            self.config.order_size_filter.max(0.0),
            self.config.upper_cutoff_pct,
            norm_gen,
            now_i,
            is_interacting,
        );

        self.scene.params.set_depth_denom(denom);
        self.scene
            .params
            .set_color_scale(self.config.color_scale.shader_mode());
        self.scene.params.set_depth_curve(
            (self.config.lower_cutoff_pct / 100.0).clamp(0.0, 0.9),
            self.config.contrast.clamp(0.4, 3.0),
        );
    }

    fn mark_needs_full_upload_if_stalled(&mut self) {
        if let Some(last) = self.last_tick
            && last.elapsed() >= Duration::from_millis(HEATMAP_RESYNC_AFTER_STALL_MS)
        {
            self.depth_grid.force_full_upload();
        }
    }

    /// Resume paused mode immediately if x=0 becomes visible due user input (pan/zoom/reset).
    /// Returns whether a Paused -> Live transition happened.
    fn try_resume_if_x0_visible(&mut self) -> bool {
        if !self.anchor.is_paused() {
            return false;
        }

        let Some(viewport_size) = self.viewport_size_px() else {
            return false;
        };

        if !self.scene.profile_start_visible_x0(viewport_size) {
            return false;
        }

        let resumed = self.anchor.resume_to_live();
        if resumed {
            self.refresh_y_axis_gutter();
            self.canvas_invalidation.mark_all();

            self.rebuild_policy = self
                .rebuild_policy
                .request_rebuild_from_historical()
                .promote_to_immediate();

            self.rebuild_all(None);
            self.rebuild_policy = view::RebuildPolicy::Idle;
        }

        resumed
    }

    fn update_live_ring_and_scene(&mut self, depth: &Depth, rounded_t: u64, is_interacting: bool) {
        let Some(base_price) = self.base_price else {
            return;
        };

        let steps_per_y_bin: i64 = self.scene.params.steps_per_y_bin();

        let recenter_target = if is_interacting {
            self.depth_grid.y_anchor_price().unwrap_or(base_price)
        } else {
            self.scene
                .price_at_center(base_price, self.step)
                .or_else(|| self.depth_grid.y_anchor_price())
                .unwrap_or(base_price)
        };

        // If live ingest is about to recenter, schedule a forced rebuild-from-historical
        if self.depth_grid.should_recenter(recenter_target, self.step) {
            self.rebuild_policy = self
                .rebuild_policy
                .request_rebuild_from_historical()
                .promote_to_immediate();
        }

        self.depth_grid.ingest_snapshot(
            depth,
            rounded_t,
            self.step,
            self.qty_scale,
            recenter_target,
            steps_per_y_bin,
            &self.ticker_info.market_type(),
            exchange::unit::qty::volume_size_unit() == exchange::SizeUnit::Quote,
            self.config.order_size_filter.max(0.0),
        );
    }

    /// Apply follow-transition side effects after anchor timing/auto-follow has been updated.
    fn auto_update_anchor(&mut self, state_change: view::FollowStateChange) {
        if state_change == view::FollowStateChange::Unchanged {
            return;
        }

        self.refresh_y_axis_gutter();
        self.canvas_invalidation.mark_all();
        self.rebuild_policy = self.rebuild_policy.promote_to_immediate();

        if state_change == view::FollowStateChange::ResumedToLive {
            self.rebuild_policy = self
                .rebuild_policy
                .request_rebuild_from_historical()
                .promote_to_immediate();

            self.rebuild_all(None);
            self.rebuild_policy = view::RebuildPolicy::Idle;
        }
    }

    fn refresh_y_axis_gutter(&mut self) {
        self.y_axis_gutter = AxisYLabelCanvas::width(
            self.anchor.effective_base_price(self.base_price),
            self.ticker_info.min_ticksize,
        )
        .unwrap_or(DEFAULT_Y_AXIS_GUTTER);
    }
}

#[cfg(test)]
mod venue_tests {
    use super::*;

    #[test]
    fn the_rows_keep_their_level_while_the_cfd_offset_moves_a_little() {
        let units = |usd: f64| Price::from_f64(usd).units;
        let source = Price::from_f64(3596.13);
        let mut level = SteadyLevel::default();
        let mut rows = |offset: f64, time: u64| {
            let mut book = Depth::default();
            book.bids.insert(source, exchange::unit::Qty::from_f64(1.0));
            // as it arrives from the converted stream
            let book = exchange::adapter::convert::shift_depth(&book, units(offset));
            level.update(book.shift, UnixMs::new(time));
            let row = *exchange::adapter::convert::shift_depth(&book, -level.drift())
                .bids
                .keys()
                .next()
                .unwrap();
            let mut trade = [Trade {
                aggregate_id: 0,
                time: UnixMs::new(time),
                is_sell: false,
                price: *book.bids.keys().next().unwrap(),
                qty: exchange::unit::Qty::from_f64(1.0),
            }];
            level.trades_to_rows(&mut trade);
            assert_eq!(trade[0].price, row);
            (row, level.shown(row))
        };
        let price = |usd: f64| Price::from_f64(usd);
        assert_eq!(rows(-6.50, 1_000), (price(3589.63), price(3589.63)));
        // the line stays, the price shown is exact
        assert_eq!(rows(-6.53, 21_000), (price(3589.63), price(3589.60)));
        assert_eq!(rows(-6.40, 41_000), (price(3589.63), price(3589.73)));
        // too far from the candles: a new level
        assert_eq!(rows(-6.80, 61_000), (price(3589.33), price(3589.33)));
    }

    #[test]
    fn venue_trades_join_the_bubbles_inside_their_column() {
        let step = PriceStep {
            units: Price::from_f64(0.1).units,
        };
        let basis = Basis::Time(exchange::Timeframe::MS1000);
        let trade = |time: u64, price: f64, qty: f64| Trade {
            aggregate_id: 0,
            time: UnixMs::new(time),
            is_sell: false,
            price: Price::from_f64(price),
            qty: exchange::unit::Qty::from_f64(qty),
        };
        let mut own = TimeSeries::<HeatmapDataPoint>::new(basis, step);
        own.ingest_timed_trades(&[trade(1_000, 4400.0, 1.0), trade(1_500, 4400.5, 1.0)]);
        let info = TickerInfo::new(
            exchange::Ticker::new("XAUUSDT", exchange::adapter::Exchange::BinanceLinear),
            0.01,
            0.001,
            None,
        );
        let depth = HistoricalDepth::new(info.min_qty, step, basis);
        let mut venues = TimeSeries::<HeatmapDataPoint>::new(basis, step);
        assert!(merged_trades(&own, &venues, &depth, UnixMs::ZERO).is_none());
        venues.ingest_timed_trades(&[trade(1_200, 4400.2, 2.0), trade(1_300, 4420.0, 3.0)]);
        assert!(merged_trades(&own, &venues, &depth, UnixMs::new(2_000)).is_none());
        let merged = merged_trades(&own, &venues, &depth, UnixMs::ZERO).expect("venue trades");
        let column = &merged.datapoints[&UnixMs::new(1_000)];
        let rows: Vec<(f64, f64)> = column
            .grouped_trades
            .iter()
            .map(|t| (t.price.to_f64(), t.qty.to_f64()))
            .collect();
        assert_eq!(rows, [(4400.0, 1.0), (4400.2, 2.0), (4400.5, 4.0)]);
        assert_eq!(column.buy_sell.0.to_f64(), 7.0);
        // the saved trades stay the market's own
        assert_eq!(own.datapoints[&UnixMs::new(1_000)].buy_sell.0.to_f64(), 2.0);
    }
}
