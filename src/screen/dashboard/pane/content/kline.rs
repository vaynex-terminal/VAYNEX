mod calendar_footprint;
mod data_status;
pub(crate) mod drawing;
mod export;
mod fetch;
mod history;
pub mod indicator_browser;
mod layout;
mod point_figure;
mod presentation;
mod profile;
mod rebuild;
pub(crate) mod replay;
mod settings;
mod strategy_report;
mod studies;
mod toolbar;
mod updates;
mod viewport;

use crate::connector::fetcher::FetchSpec;
use crate::layout::ChartResourcesMessage;
use crate::screen::dashboard::pane::ChartAction;
use crate::style;
use crate::theme::{ThemeAccents, ThemeState};
use crate::widget::chart::kline::studies::StudyObjectEvent;
use crate::widget::chart::kline::{
    ContextTarget, IndicatorPresentationContext, KlineWidget, KlineWidgetEvent,
    MIN_FULL_CACHE_REFRESH_INTERVAL, PanelInteraction,
};
use crate::widget::inspector::{InspectorBody, InspectorContent, InspectorFooter};
use crate::widget::series_editor;
use crate::window::PixelRatio;

use drawing::{DrawingMessage, DrawingState, DrawingTools, DrawingUpdate};
use fetch::FetchCoordinator;
use layout::{IndicatorRebuildReason, IndicatorState};
use settings::{InspectorEffect, InspectorState, SettingsContext};
use studies::{StudyChange, StudyCommand, StudySnapshot, StudyState};
use updates::DataUpdateEffect;
use viewport::ViewportState;

pub use fetch::FetchUpdate;
pub use layout::{IndicatorCommand, IndicatorInputCommand, IndicatorStyleCommand};
pub use settings::Message as SettingsMessage;
pub use updates::DataUpdate;

use data::chart::Basis;
use data::chart::kline::composition::{
    ChartComposition, DEFAULT_MIN_PANEL_RATIO, MarkKind, PanelId, PanelScaleMode,
};
use data::chart::kline::footprint::{ClusterKind, ClusterScaling};
use data::chart::kline::indicators::manifest;
use data::chart::kline::series::KlineSeries;
use data::chart::kline::viewport::XAxis;
use data::chart::kline::{
    self as persisted, CandlestickConfig, ChartOptions, ChartSettings,
    DEFAULT_HORIZONTAL_SPACING_PX, FetchBatch, FetchPlanInput, FootprintImbalanceConfig,
    FootprintPocConfig, FootprintReadsConfig, HorizontalWorld, IndicatorId, IndicatorInputSource,
    IndicatorInstanceId, IndicatorInstanceStore, IndicatorOutputRef, KlineData, KlineStudy,
    LegendVisibility, LineStrokeStyle, SeriesColor, SettingsSnapshot, visible_window,
};

use exchange::adapter::StreamKind;
use exchange::{TickMultiplier, TickerInfo, UnixMs};

use std::time::Instant;

/// Empty bars right of the live bar on open / reset (TradingView-style right margin), where
/// level lines end and their labels sit.
const DEFAULT_HORIZONTAL_OFFSET_UNITS: f32 = 36.0;
const FOOTPRINT_SPACING_PX: f32 = 96.0;
/// The compact (ATAS) footprint shows no per-price numbers: bars only need room for the
/// volume / delta box.
const COMPACT_SPACING_PX: f32 = 30.0;
const DEFAULT_TICK_MULTIPLIER: TickMultiplier = TickMultiplier(25);
const FLOATING_TOOLBAR_MARGIN: f32 = 8.0;
const FLOATING_TOOLBAR_HANDLE_WIDTH: f32 = 28.0;
const FLOATING_TOOLBAR_HEIGHT: f32 = 36.0;
const SETTINGS_SIDEBAR_WIDTH: f32 = 240.0;

pub enum Action {
    RemoveSeries(TickerInfo),
    RequestFetch(Vec<FetchSpec>),
    OpenUrl(String),
    OpenNetworkSettings,
    /// Right click on an alert line → Settings: the Alert settings dialog.
    OpenAlertSettings,
    FocusWidget(iced::widget::Id),
    SharedChartResources(Box<ChartResourcesMessage>),
    /// Put this text on the clipboard (Copy price).
    CopyText(String),
    /// Open the pane's settings (right click > Chart settings…).
    OpenPaneSettings,
    /// Close the pane's settings (another chart settings tab shows instead).
    ClosePaneSettings,
    /// Open the indicators panel (the Pine Editor shows in it).
    OpenIndicatorsPanel,
    /// The Pine button: the Pine Editor opened, or closed when it is the page showing.
    TogglePineEditor,
    /// Save this part of the window (the chart) as a PNG named after the chart.
    SaveImage(iced::Rectangle, String),
}

#[derive(Debug, Clone)]
pub enum Message {
    ToggleDataStatus,
    ToggleDataDiagnostics,
    RefreshDataStatus,
    ToggleBarValues,
    DataStatusLoaded(Option<data_status::Coverage>),
    CachedCandlesLoaded(uuid::Uuid, std::sync::Arc<Vec<exchange::Kline>>),
    CalendarFootprintLoaded {
        request: uuid::Uuid,
        ticker: TickerInfo,
        snapshot: Option<std::sync::Arc<calendar_footprint::Snapshot>>,
    },
    /// Fetch the days the weekly / monthly footprints shown lack.
    FillCalendarFootprint,
    CancelCalendarFill,
    CalendarDayFilled {
        id: uuid::Uuid,
        added: Option<usize>,
    },
    SelectDataGapTimeframe(exchange::Timeframe),
    JumpDataGap(exchange::Timeframe, data_status::Gap),
    ExportVisibleCsv,
    VisibleCsvSaved(Option<String>),
    ReplayDepthLoaded {
        session: uuid::Uuid,
        history: std::sync::Arc<crate::screen::dashboard::recorder::ReplayDepth>,
    },
    /// Bar Replay's controls and practice account.
    Replay(replay::Message),
    ReplayArchiveLoaded {
        session: uuid::Uuid,
        window: (u64, u64),
        trades: std::sync::Arc<Vec<exchange::Trade>>,
        contiguous_spans: Vec<(u64, u64)>,
        over_budget: bool,
    },
    /// Clean / Pro / Institutional / Custom footprint (the top bar's picker).
    FootprintMode(data::chart::kline::FootprintMode),
    PriceChartType(data::chart::kline::PriceChartType),
    /// The Pine Editor (the right sidebar's Pine button).
    OpenPineEditor,
    Chart(KlineWidgetEvent),
    Drawing(drawing::Event),
    ToggleDrawingSidebar,
    CloseContextualSettings,
    SeriesEditor(series_editor::Message),
    IndicatorBrowser(indicator_browser::Message),
    IndicatorRebuildCompleted {
        job_id: u64,
    },
    Settings(SettingsMessage),
    OpenNetworkSettings,
    /// Open the candle colours and style.
    OpenCandleSettings,
    FitPointFigureColumns,
    /// Open the footprint's settings.
    OpenFootprintSettings,
    /// The chart settings' tabs: Chart / Candles / Footprint.
    SettingsTab(SettingsTab),
    ReadabilityChanged(persisted::ChartReadability),
    /// How strongly every chart draws its indicators against the candles (percent).
    IndicatorOpacity(u8),
    /// Background grid lines on every chart.
    GridVisible(bool),
    /// Economic calendar marks on every chart.
    EventsVisible(bool),
    /// Short (initials) labels on the candles.
    ShortLabels(bool),
    ContextMenu(ContextAction),
    CloseContextMenu,
    /// Test hook (VAYNEX_DEBUG_INDICATORS="draw:N"): a set of sample drawings on the chart.
    DebugDrawDemo(u8),
}

/// A chart in a background tab follows every trade and bar, but corrections of its history (they
/// come every second or two while other venues' trades arrive, and each has everything calculated
/// again) are taken together: one round of them at most every `PAUSE`, or `PAUSE_ALERTS` when its
/// indicators have alerts on.
#[derive(Default)]
struct Rest {
    background: bool,
    /// Others calculate: this chart begins nothing new for now.
    wait_turn: bool,
    alerts: bool,
    /// When all was last calculated, and the venues' corrections last read.
    calculated: Option<Instant>,
    venues: Option<Instant>,
}

impl Rest {
    const PAUSE: std::time::Duration = std::time::Duration::from_secs(20);
    const PAUSE_ALERTS: std::time::Duration = std::time::Duration::from_secs(3);

    fn is_due_later(&self, last: Option<Instant>) -> bool {
        let pause = if self.alerts {
            Self::PAUSE_ALERTS
        } else {
            Self::PAUSE
        };
        self.background && last.is_some_and(|at| at.elapsed() < pause)
    }
}

pub struct KlineChart {
    /// The Gold Plans replay this chart's plans have taken (`gold_live::replay_version`).
    gold_replay: u64,
    /// Bars of a load of other venues' trades still to take, some a frame.
    venue_parts: (uuid::Uuid, data::chart::kline::VenueBars),
    pub selected_preset: Option<uuid::Uuid>,
    basis: Basis,
    viewport: ViewportState,
    options: ChartOptions,
    data: KlineData,
    indicators: IndicatorState,
    fetch: FetchCoordinator,
    drawings: DrawingState,
    live_drawings: Option<DrawingState>,
    replay_live_quote: Option<(UnixMs, f64)>,
    show_data_status: bool,
    data_status_loading: bool,
    data_status: Option<data_status::Coverage>,
    show_data_diagnostics: bool,
    data_live: data_status::LiveState,
    data_repair: Option<data_status::Repair>,
    data_gap_timeframe: Option<exchange::Timeframe>,
    pending_csv: Option<export::Snapshot>,
    csv_pending: bool,
    csv_status: Option<String>,
    studies: StudyState,
    inspector: InspectorState,
    indicator_browser: indicator_browser::State,
    drawing_sidebar_visible: bool,
    settings_reconfigure_pending: bool,
    /// when this chart was made (its loading state, perf lines)
    opened_at: Instant,
    /// painted from the disk cache: fetch the bars from this one on (once)
    cache_topup: Option<UnixMs>,
    /// Trades missed while the stream was down: the last trade before the drop and how many
    /// raw trades the chart held then (the first live trade after it ends the hole).
    trade_hole: Option<TradeReconnectGap>,
    first_live_trade: Option<(UnixMs, u64)>,
    event_history_end: UnixMs,
    point_figure_history: point_figure::CloseHistory,
    last_timeframe: Option<exchange::Timeframe>,
    /// Bar Replay: the chart cut at a past bar, moving forward bar by bar.
    replay: Option<replay::Replay>,
    /// Candles the replay needs for a new time frame, sent with the next fetch round.
    replay_pending_fetch: Option<FetchSpec>,
    /// The last replay's choices (speed, step, exits, Random range...), for the next one.
    replay_prefs: Option<replay::Choices>,
    /// This chart's number among the open charts (which chart leads a synced replay).
    replay_chart: u64,
    /// The lead replay this chart left (it does not follow that one again).
    replay_left: Option<u64>,
    /// The replay itself is feeding the chart (other data waits while it runs).
    replay_feeding: bool,
    cache_saved_at: Option<Instant>,
    cache_save_pending: bool,
    /// Set while the disk cache this chart painted from lacks recent bars: the chart shows
    /// "Loading chart..." until the top-up is in (briefly), never old candles that then jump.
    cache_gap_since: Option<Instant>,
    first_bars_logged: bool,
    cache_restore: Option<CacheRestore>,
    calendar_footprint: calendar_footprint::State,
    render_invalidation: RenderInvalidation,
    last_maintenance_at: Instant,
    rest: Rest,
    /// The OI Zones walls version last drawn: new walls (a CME file, a refresh) redraw it.
    oi_version: u64,
    /// The room kept right of the live bar for the OI levels and the GEX / DEX columns (px).
    oi_room: f32,
    /// Deleted Pine scripts seen so far: a new one takes its instances off this chart.
    removed_scripts: u64,
    /// The open right-click menu: where, for what (the chart, an indicator, a drawing), and the
    /// price-chart point under the click (for "Add alert at …").
    context_menu: Option<(
        iced::Point,
        ContextTarget,
        Option<data::chart::kline::drawing::DrawingAnchor>,
    )>,
    /// VAYNEX perf log: when the last time frame switch started, until candles show.
    basis_switch_started: Option<(Basis, Instant)>,
    prefetch: KlinePrefetch,
    /// The live order book while "VAYNEX DOM (order book)" is on the chart.
    dom_book: Option<Box<crate::widget::chart::kline::dom_histogram::DomBook>>,
}

/// Background prefetch of the top-bar time frames the chart is not showing, so the first
/// switch to any of them draws at once (TradingView-like) instead of "Waiting for data".
/// One request at a time; each cache is refreshed when its forming candle closes.
#[derive(Default)]
struct KlinePrefetch {
    in_flight: Option<(uuid::Uuid, Instant)>,
    /// Keeps the running request alive (dropping it aborts the fetch).
    handle: Option<iced::task::Handle>,
    lease: Option<std::sync::Arc<()>>,
    /// `data::htf` version of this symbol the indicators were last built with.
    htf_version: u64,
}

/// Test switch: VAYNEX_NO_PREFETCH=1 turns the prefetch off (before/after timings).
fn prefetch_disabled() -> bool {
    static OFF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OFF.get_or_init(|| std::env::var_os("VAYNEX_NO_PREFETCH").is_some())
}

/// A request that never finished stops blocking the queue after this.
const PREFETCH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);

/// Entries of the chart's right-click menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextAction {
    ResetView,
    ToggleOiZones,
    UpdateGoldOi,
    ToggleFootprint,
    ToggleStudies,
    RemoveStudies,
    RemoveDrawings,
    /// Candle colours and style.
    CandleSettings,
    /// Hide every indicator, or show them all again.
    ToggleIndicators,
    // an indicator's menu (right click on its legend row)
    IndicatorSettings(IndicatorInstanceId),
    IndicatorToggleVisible(IndicatorInstanceId),
    IndicatorRemove(IndicatorInstanceId),
    /// Inputs and style back to the indicator's defaults.
    IndicatorReset(IndicatorInstanceId),
    // a drawing's menu (right click on a drawing, which selects it)
    DrawingSettings,
    DrawingClone,
    DrawingCopy,
    DrawingToggleLock,
    DrawingHide,
    DrawingDelete,
    /// An alert line at the price under the right click.
    AddAlert,
    /// Bar Replay from the bar under the right click.
    ReplayHere,
    /// Bar Replay from the bar in the middle of the screen (the top bar's Replay); stops a
    /// running replay.
    ReplayToggle,
    /// The price under the right click to the clipboard.
    CopyPrice,
    /// A horizontal line at the price under the right click.
    HorizontalLine,
    /// The price scale fits the visible bars again.
    AutoFit,
    /// Regular <-> logarithmic price scale.
    LogScale,
    /// Upside-down price scale.
    InvertScale,
    /// Background grid on / off (every chart).
    ToggleGrid,
    /// The next left drag draws a box the chart zooms into.
    ZoomBox,
    /// The chart's settings (TradingView's Settings… / Properties).
    ChartSettings,
    /// The chart as a PNG in Pictures\VAYNEX.
    SaveImage,
    // an alert line's menu
    AlertRemove,
    AlertToggle,
    AlertSettings,
}

struct PreparedSettings {
    primary_scale_inverted: bool,
    primary_series_style: Option<persisted::PrimarySeriesStyle>,
    options: ChartOptions,
    studies: StudySnapshot,
    composition: ChartComposition,
    instances: IndicatorInstanceStore,
}

impl PreparedSettings {
    fn from_snapshot(snapshot: &SettingsSnapshot, basis: Basis) -> Result<Self, String> {
        let instances = snapshot.indicator_instance_store();
        let composition = if snapshot.panels.is_empty() {
            let mut composition = ChartComposition::prototype_kline();
            let volume = IndicatorId::parse("core.volume").expect("static ID is valid");
            if let Some(instance) = instances
                .instances()
                .iter()
                .find(|instance| instance.kind == volume)
            {
                let _ = composition.add_indicator(instance.id, volume);
            }
            composition
        } else {
            ChartComposition::from_parts(
                snapshot
                    .panels
                    .iter()
                    .map(persisted::panel_spec_from_config)
                    .collect(),
                snapshot.splits.clone(),
            )
            .ok_or("A chart must have exactly one price panel.")?
        };

        Ok(Self {
            primary_scale_inverted: snapshot.primary_scale_inverted,
            primary_series_style: snapshot.primary_series_style,
            options: snapshot.options,
            studies: StudySnapshot::from_settings(snapshot).normalized_for_basis(basis),
            composition,
            instances,
        })
    }

    fn settings_snapshot(&self) -> SettingsSnapshot {
        SettingsSnapshot {
            primary_scale_inverted: self.primary_scale_inverted,
            primary_series_style: self.primary_series_style,
            options: self.options,
            panels: self
                .composition
                .panels
                .iter()
                .map(persisted::panel_config_from_spec)
                .collect(),
            splits: self.composition.splits.clone(),
            active_studies: self.studies.active.clone(),
            study_configs: self.studies.configs.clone(),
            tpo_profile_edits: self.studies.edits.clone(),
            indicator_instances: self.instances.instances().to_vec(),
        }
    }
}

/// A chart closed or replaced (another symbol) leaves its bars on disk as they are now, so
/// opening it again paints the latest bars.
impl Drop for KlineChart {
    fn drop(&mut self) {
        self.save_disk_cache_now();
    }
}

impl KlineChart {
    pub fn new(basis: Basis, tickers: &[TickerInfo]) -> Self {
        let base_ticker = tickers
            .first()
            .copied()
            .expect("Kline chart requires a base ticker");
        let tick_multiplier = DEFAULT_TICK_MULTIPLIER;
        let indicators = IndicatorState::new();

        let mut chart = Self {
            gold_replay: 0,
            venue_parts: Default::default(),
            selected_preset: None,
            basis,
            viewport: ViewportState::default(),
            options: ChartOptions::default(),
            data: KlineData::new(base_ticker, tick_multiplier),
            indicators,
            fetch: FetchCoordinator::new(&[]),
            drawings: DrawingState::default(),
            live_drawings: None,
            replay_live_quote: None,
            show_data_status: false,
            data_status_loading: false,
            data_status: None,
            show_data_diagnostics: false,
            data_live: Default::default(),
            data_repair: None,
            data_gap_timeframe: None,
            pending_csv: None,
            csv_pending: false,
            csv_status: None,
            studies: StudyState::default(),
            inspector: InspectorState::default(),
            indicator_browser: indicator_browser::State::default(),
            drawing_sidebar_visible: true,
            last_maintenance_at: Instant::now(),
            rest: Rest::default(),
            oi_version: 0,
            oi_room: 0.0,
            removed_scripts: data::chart::kline::indicators::removed_scripts(),
            basis_switch_started: None,
            prefetch: KlinePrefetch::default(),
            render_invalidation: RenderInvalidation::new(),
            context_menu: None,
            settings_reconfigure_pending: false,
            opened_at: Instant::now(),
            cache_topup: None,
            trade_hole: None,
            first_live_trade: None,
            event_history_end: UnixMs::now(),
            point_figure_history: Default::default(),
            last_timeframe: match basis {
                Basis::Time(tf) => Some(tf),
                _ => None,
            },
            replay: None,
            replay_pending_fetch: None,
            replay_chart: {
                static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            },
            replay_left: None,
            replay_prefs: None,
            replay_feeding: false,
            dom_book: None,
            cache_saved_at: None,
            cache_save_pending: false,
            cache_gap_since: None,
            first_bars_logged: false,
            cache_restore: None,
            calendar_footprint: Default::default(),
        };

        if matches!(
            basis,
            Basis::Event(data::aggr::EventBars::PointAndFigure { .. })
        ) {
            chart.viewport.horizontal_world = chart.default_world();
        }
        let _ = chart.data.add_ticker(base_ticker, chart.basis);
        for ticker in tickers.iter().copied() {
            if ticker != base_ticker {
                let _ = chart.data.add_ticker(ticker, chart.basis);
            }
        }

        let selected_tickers = chart.data.selected_tickers();
        chart.fetch.rebuild_handlers(&selected_tickers);
        chart.data.configure_series_for_basis(chart.basis);
        chart.drawings.tools.set_basis(basis);
        chart.sync_tick_drawing_sequence();
        chart
            .indicators
            .composition
            .sync_comparison_sources(chart.data.base_ticker(), &selected_tickers);
        chart.refresh_indicator_presentation();
        chart.paint_from_disk_cache();
        chart
    }

    /// Merge shared and disk candles even when a short per-tab prefetch already exists.
    fn paint_from_disk_cache(&mut self) {
        self.cache_restore = self
            .basis
            .is_time()
            .then(|| CacheRestore::Queued(uuid::Uuid::new_v4()));
    }

    fn restore_cache_task(&mut self) -> Option<iced::Task<Message>> {
        let Basis::Time(timeframe) = self.basis else {
            return None;
        };
        let Some(CacheRestore::Queued(id)) = self.cache_restore else {
            return None;
        };
        if self.replay.is_some() {
            return None;
        }
        self.cache_restore = Some(CacheRestore::Reading(id));
        let ticker = self.data.base_ticker();
        Some(iced::Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    crate::kline_cache::load(&ticker, timeframe).unwrap_or_default()
                })
                .await
                .map(std::sync::Arc::new)
                .unwrap_or_default()
            },
            move |bars| Message::CachedCandlesLoaded(id, bars),
        ))
    }

    fn restore_cache_batch(&mut self, now: Instant) {
        let Some(CacheRestore::Applying { next, .. }) = &self.cache_restore else {
            return;
        };
        if now < *next || self.replay.is_some() {
            return;
        }
        let Some(CacheRestore::Applying { mut bars, .. }) = self.cache_restore.take() else {
            return;
        };
        let batch = bars.split_off(bars.len().saturating_sub(2_048));
        self.merge_cached_candles(batch);
        if !bars.is_empty() {
            self.cache_restore = Some(CacheRestore::Applying {
                bars,
                next: now + std::time::Duration::from_millis(16),
            });
        }
    }

    fn merge_cached_candles(&mut self, mut klines: Vec<exchange::Kline>) {
        let Basis::Time(timeframe) = self.basis else {
            return;
        };
        let started = Instant::now();
        let base = self.data.base_ticker();
        if let Some(series) = self.data.base_series() {
            klines.retain(|bar| series.time_index_range(bar.time, bar.time).is_empty());
        }
        if !klines.is_empty() {
            self.apply_data(DataUpdate::HistoricalKlines {
                req_id: None,
                timeframe,
                ticker_info: base,
                klines: &klines,
                is_batches_done: true,
                has_data: true,
            });
            log::info!(
                "perf: chart {} {timeframe}: {} bars merged from shared cache in {} ms",
                base.ticker,
                klines.len(),
                started.elapsed().as_millis()
            );
        }
        if let Some(last) = self
            .data
            .base_series()
            .and_then(|series| series.latest_point())
            .map(|point| point.kline.time)
        {
            let last_needed = UnixMs::now()
                .floor_to_in(timeframe, base.exchange().trading_day())
                .offset_by_timeframe(timeframe, -1);
            self.cache_gap_since = (last < last_needed).then(Instant::now);
            self.cache_topup = Some(cache_reconcile_start(base, timeframe, last));
        }
    }

    /// Keeps the shown time frame's candles on disk (at most every few seconds).
    fn save_disk_cache(&mut self) {
        self.cache_save_pending = true;
        self.flush_disk_cache_if_due(Instant::now());
    }

    fn flush_disk_cache_if_due(&mut self, now: Instant) {
        if self.cache_save_pending
            && self.cache_saved_at.is_none_or(|at| {
                now.saturating_duration_since(at) >= std::time::Duration::from_secs(5)
            })
        {
            if let Some((ticker, timeframe, klines)) = self.disk_cache_bars() {
                self.cache_saved_at = Some(Instant::now());
                self.cache_save_pending = false;
                // merging them into the cache takes a while: not on the window's thread
                let saving = std::thread::Builder::new()
                    .name("vaynex-cache-merge".into())
                    .spawn(move || crate::kline_cache::save(&ticker, timeframe, &klines));
                if let Err(error) = saving {
                    log::warn!("Candle cache not saved: {error}");
                }
            }
        }
    }

    /// Saves before it returns (the chart closes or shows another time frame).
    fn save_disk_cache_now(&mut self) {
        if let Some((ticker, timeframe, klines)) = self.disk_cache_bars() {
            crate::kline_cache::save(&ticker, timeframe, &klines);
            self.cache_saved_at = Some(Instant::now());
            self.cache_save_pending = false;
        }
    }

    fn disk_cache_bars(&self) -> Option<(TickerInfo, exchange::Timeframe, Vec<exchange::Kline>)> {
        let Basis::Time(timeframe) = self.basis else {
            return None;
        };
        // Skip a replay's truncated series and a cache that still needs a live top-up.
        if self.replay.is_some() || self.cache_gap_since.is_some() {
            return None;
        }
        let klines = self
            .data
            .base_series()?
            .klines_in_range(UnixMs::new(0), UnixMs::new(u64::MAX));
        (klines.len() >= 2).then(|| (self.data.base_ticker(), timeframe, klines))
    }

    /// While a chart's history is on its way it shows a loading state, not the lone live bar
    /// its stream may already have built.
    fn awaiting_history(&self) -> bool {
        // A populated cache can be shown while the latest candles are fetched. The
        // fetch status still indicates that the visible series is being caught up.
        let bars = self.data.base_series().map_or(0, KlineSeries::point_count);
        bars <= 1
            && (self.opened_at.elapsed() < std::time::Duration::from_secs(3)
                || self
                    .fetch
                    .pending_activity()
                    .iter()
                    .any(|a| matches!(a, fetch::FetchActivity::Kline)))
    }

    fn log_first_bars(&mut self, source: &str) {
        if self.first_bars_logged {
            return;
        }
        let bars = self.data.base_series().map_or(0, KlineSeries::point_count);
        if bars > 1 {
            self.first_bars_logged = true;
            log::info!(
                "perf: chart {} {:?}: {bars} bars shown {} ms after it opened ({source})",
                self.data.base_ticker().ticker,
                self.basis,
                self.opened_at.elapsed().as_millis()
            );
        }
    }

    pub fn new_with_config(
        basis: Basis,
        tickers: &[TickerInfo],
        config: &persisted::Config,
    ) -> Self {
        let mut chart = Self::new(basis, tickers);
        chart.apply_persisted_config(config);
        chart.viewport.reset_autoscale();
        chart
    }

    pub fn update(
        &mut self,
        message: Message,
        chart_settings: &mut ChartSettings,
    ) -> Option<Action> {
        use data::chart::kline::viewport::AxisSessions;
        let session_axis = match self.basis {
            Basis::Time(timeframe) if !timeframe.is_calendar() => {
                let sessions = AxisSessions::for_series(self.data.series());
                (sessions != AxisSessions::Continuous).then_some((timeframe, sessions))
            }
            _ => None,
        };
        data::chart::kline::drawing::set_session_axis(session_axis);
        match message {
            Message::ReadabilityChanged(readability) => {
                if self.options.readability != readability {
                    self.options.readability = readability;
                    self.render_invalidation.invalidate();
                }
            }
            Message::CachedCandlesLoaded(id, bars) => {
                if self.replay.is_none()
                    && matches!(self.cache_restore, Some(CacheRestore::Reading(current)) if current == id)
                {
                    let now = Instant::now();
                    self.cache_restore = Some(CacheRestore::Applying {
                        bars: std::sync::Arc::unwrap_or_clone(bars),
                        next: now,
                    });
                    self.restore_cache_batch(now);
                }
            }
            Message::CalendarFootprintLoaded {
                request,
                ticker,
                snapshot,
            } => {
                if !self
                    .calendar_footprint
                    .pending
                    .is_some_and(|(id, _)| id == request)
                {
                    return None;
                }
                self.calendar_footprint.pending = None;
                if ticker == self.data.base_ticker()
                    && self.replay.is_none()
                    && let Some(snapshot) = snapshot
                {
                    let snapshot = std::sync::Arc::unwrap_or_clone(snapshot);
                    self.calendar_footprint
                        .coverage
                        .insert(snapshot.bucket, (snapshot.coverage, Instant::now()));
                    self.calendar_footprint
                        .missing
                        .insert(snapshot.bucket, snapshot.missing);
                    if snapshot.coverage != calendar_footprint::Coverage::Empty
                        && self
                            .data
                            .set_calendar_footprint(snapshot.bucket, snapshot.footprint)
                    {
                        self.indicators.mark_for_trade_ticker(
                            &self.data,
                            ticker,
                            IndicatorRebuildReason::InputFetch,
                        );
                    }
                }
                self.render_invalidation.invalidate();
            }
            Message::FillCalendarFootprint => {
                let days = self.calendar_missing_days();
                self.calendar_footprint.not_published = 0;
                self.calendar_footprint.stopped = false;
                self.calendar_footprint.fill = calendar_footprint::Fill::new(days);
                self.render_invalidation.invalidate();
            }
            Message::CancelCalendarFill => {
                self.calendar_footprint.fill = None;
                self.calendar_footprint.stopped = true;
                // what has come in shows
                self.calendar_footprint.coverage.clear();
            }
            Message::CalendarDayFilled { id, added } => {
                let state = &mut self.calendar_footprint;
                let Some(fill) = state.fill.as_mut().filter(|fill| fill.id == id) else {
                    return None;
                };
                fill.running = false;
                if let Some((bucket, day)) = fill.days.pop_front() {
                    state.tried.insert(day);
                    // read again, with its new days, once the last of them is in
                    if fill.days.front().is_none_or(|(next, _)| *next != bucket) {
                        state.coverage.remove(&bucket);
                    }
                    if added.is_none() {
                        state.not_published += 1;
                        log::info!("calendar Footprint: no day file for {}", day);
                    }
                }
                if state.fill.as_ref().is_some_and(|fill| fill.days.is_empty()) {
                    state.fill = None;
                }
                self.render_invalidation.invalidate();
            }
            Message::ToggleDataStatus => {
                self.show_data_status = !self.show_data_status;
                if self.show_data_status {
                    self.data_status = None;
                }
            }
            Message::RefreshDataStatus => self.data_status = None,
            Message::ToggleDataDiagnostics => {
                self.show_data_diagnostics = !self.show_data_diagnostics
            }
            Message::SelectDataGapTimeframe(timeframe) => self.data_gap_timeframe = Some(timeframe),
            Message::JumpDataGap(timeframe, gap) => {
                if self.replay.is_some() {
                    return None;
                }
                if self.basis != Basis::Time(timeframe) {
                    self.apply_command_inner(ChartCommand::SetBasis(Basis::Time(timeframe)));
                }
                let axis = XAxis::for_series(self.basis, self.data.series())?;
                let bounds = axis.data_bounds(self.data.series())?;
                let (_, extension) = axis.output_domain_expansion(
                    self.indicators.instances.max_positive_output_offset(),
                );
                let view_width = self.viewport.plot_width.unwrap_or(800.0);
                let world = self.viewport.horizontal_world;
                let center = axis.unit_from_time(UnixMs::new(gap.from)) as f32;
                let offset = center - bounds.1.saturating_add(extension) as f32
                    + (view_width / world.spacing()) * 0.5;
                self.viewport.horizontal_world = world.with_offset(offset);
                self.render_invalidation.invalidate();
                self.prepare_visible_trade_profile();
                let ticker = self.data.base_ticker();
                let from = UnixMs::new(gap.from);
                let last = (timeframe.bucket_index(gap.from) + 499)
                    .min(timeframe.bucket_index(gap.to) - 1);
                let range = persisted::FetchRange::Kline(
                    from,
                    UnixMs::new(timeframe.bucket_start_at(last)),
                );
                let requests = self
                    .fetch
                    .collect_requests([(range, vec![ticker])], self.basis);
                if let Some(request) = requests.first() {
                    self.data_repair = Some(data_status::Repair {
                        id: request.req_id,
                        timeframe,
                        from,
                        to: UnixMs::new(timeframe.bucket_start_at(last)),
                        result: None,
                    });
                    return Some(Action::RequestFetch(requests));
                }
            }
            Message::ExportVisibleCsv => {
                if !self.csv_pending {
                    self.pending_csv = export::Snapshot::visible(self);
                    self.csv_pending = self.pending_csv.is_some();
                    self.csv_status = Some(if self.csv_pending {
                        "Choose where to save the visible bars".into()
                    } else {
                        "No bars are visible to export".into()
                    });
                }
            }
            Message::VisibleCsvSaved(result) => {
                self.csv_pending = false;
                self.csv_status = result;
            }
            Message::ToggleBarValues => {
                crate::widget::chart::kline::sync::toggle_data_window();
                self.render_invalidation.invalidate();
            }
            Message::DataStatusLoaded(coverage) => {
                self.data_status_loading = false;
                if let Some(coverage) =
                    coverage.filter(|entry| entry.ticker == self.data.base_ticker())
                {
                    self.data_status = Some(coverage);
                } else {
                    self.show_data_status = false;
                }
            }
            Message::PriceChartType(kind) => {
                return self.apply_inspector_effect(InspectorEffect::Command(
                    ChartCommand::SetPriceChartType { kind, period: None },
                ));
            }
            Message::IndicatorRebuildCompleted { job_id } => {
                // (else the next frames take it)
                if self.frames_ready() {
                    self.complete_indicator_rebuild(job_id);
                }
            }
            Message::CloseContextMenu => {
                self.context_menu = None;
            }
            Message::ContextMenu(action) => {
                let clicked = self.context_menu.take().and_then(|(_, _, anchor)| anchor);
                match action {
                    ContextAction::ReplayHere => {
                        let at = clicked.and_then(|anchor| match anchor.x {
                            data::chart::kline::drawing::DrawingX::Time(t) => Some(t),
                            _ => None,
                        });
                        self.replay_start(at);
                    }
                    ContextAction::ReplayToggle => {
                        if self.replay.is_some() {
                            self.replay_exit();
                        } else {
                            let at = match self.basis {
                                Basis::Time(timeframe) => visible_window(
                                    self.data.series(),
                                    self.viewport.horizontal_world.offset(),
                                    timeframe,
                                    self.visible_points(),
                                )
                                .map(|(a, b)| {
                                    UnixMs::new(
                                        a.as_u64() + (b.as_u64().saturating_sub(a.as_u64())) / 2,
                                    )
                                }),
                                Basis::Tick(_) | Basis::Event(_) => None,
                            };
                            self.replay_start(at);
                        }
                    }
                    ContextAction::CopyPrice => {
                        if let Some(price) =
                            clicked.and_then(|anchor| self.format_anchor_price(anchor))
                        {
                            let plain: String = price
                                .chars()
                                .filter(|c| c.is_ascii_digit() || *c == '.' || *c == '-')
                                .collect();
                            return Some(Action::CopyText(plain));
                        }
                    }
                    ContextAction::HorizontalLine => {
                        if let Some(anchor) = clicked {
                            let update = self.drawings.alert_edit(|tools| {
                                tools.add_horizontal_line(anchor.panel_id, anchor.y_unit, anchor.x);
                                true
                            });
                            self.apply_drawing_update(update);
                        }
                    }
                    ContextAction::AutoFit => {
                        self.viewport.reset_autoscale();
                        self.render_invalidation.invalidate();
                    }
                    ContextAction::LogScale => {
                        let primary = self.indicators.composition.primary_panel_id()?;
                        let panel = self.indicators.composition.panel(primary)?;
                        if panel.uses_multi_source() {
                            return None;
                        }
                        let next = if panel.preferred_scale == PanelScaleMode::Logarithmic {
                            PanelScaleMode::Absolute
                        } else {
                            PanelScaleMode::Logarithmic
                        };
                        if self
                            .indicators
                            .composition
                            .set_panel_preferred_scale(primary, next)
                        {
                            self.viewport.primary.reset();
                            self.refresh_indicator_presentation();
                            self.render_invalidation.invalidate();
                        }
                    }
                    ContextAction::InvertScale => {
                        return self.update(
                            Message::Chart(KlineWidgetEvent::PrimaryScaleInversionRequested),
                            chart_settings,
                        );
                    }
                    ContextAction::SaveImage => {
                        if let Some(bounds) = crate::widget::chart::kline::sync::menu_chart_bounds()
                        {
                            let name = format!("{} {}", self.data.base_ticker().ticker, self.basis);
                            return Some(Action::SaveImage(bounds, name));
                        }
                    }
                    ContextAction::ChartSettings => {
                        self.close_contextual_settings();
                        return Some(Action::OpenPaneSettings);
                    }
                    ContextAction::ZoomBox => {
                        crate::widget::chart::kline::sync::set_zoom_box_armed(true);
                    }
                    ContextAction::ToggleGrid => {
                        let on = !crate::widget::chart::kline::sync::grid_visible();
                        crate::widget::chart::kline::sync::set_grid_visible(on);
                        self.render_invalidation.invalidate();
                    }
                    ContextAction::AddAlert => {
                        if let Some(anchor) = clicked {
                            let update = self.drawings.alert_edit(|tools| {
                                tools.add_alert_line(anchor.panel_id, anchor.y_unit, anchor.x);
                                true
                            });
                            self.apply_drawing_update(update);
                        }
                    }
                    ContextAction::AlertRemove | ContextAction::AlertToggle => {
                        let selected = self.drawings.tools.snapshot().selected_drawings.to_vec();
                        let on = self.drawings.tools.selected_alert_lines() == Some(false);
                        let remove = action == ContextAction::AlertRemove;
                        let update = self.drawings.alert_edit(|tools| {
                            let mut changed = false;
                            for id in selected {
                                changed |= if remove {
                                    tools.remove_alert_line(id)
                                } else {
                                    tools.set_alert(id, on)
                                };
                            }
                            changed
                        });
                        self.apply_drawing_update(update);
                    }
                    ContextAction::AlertSettings => return Some(Action::OpenAlertSettings),
                    ContextAction::ResetView => {
                        self.viewport.horizontal_world = self.default_world();
                        self.viewport.reset_autoscale();
                        self.render_invalidation.invalidate();
                    }
                    ContextAction::UpdateGoldOi => {
                        if self.replay.is_none() {
                            crate::oi_zones::cme::update_from_chart(&self.base_ticker());
                            crate::oi_zones::cme_nq::update_from_chart(&self.base_ticker());
                        }
                    }
                    ContextAction::ToggleOiZones => {
                        crate::oi_zones::toggle();
                        crate::oi_zones::turned_on(&self.base_ticker());
                        self.render_invalidation.invalidate();
                    }
                    ContextAction::ToggleFootprint => {
                        let _ = self.apply_command(ChartCommand::SetFootprintVisible {
                            visible: !self.options.footprint.visible,
                        });
                    }
                    ContextAction::ToggleStudies => {
                        let _ = self
                            .apply_command(ChartCommand::Study(StudyCommand::ToggleAllVisibility));
                    }
                    ContextAction::RemoveStudies => {
                        let _ = self.apply_command(ChartCommand::Study(StudyCommand::RemoveAll));
                    }
                    ContextAction::CandleSettings => {
                        self.change_settings_target(|inspector| inspector.open_candlestick());
                    }
                    ContextAction::ToggleIndicators => {
                        return self.update(
                            Message::Drawing(drawing::Event::Tools(
                                DrawingMessage::ToggleAllIndicators,
                            )),
                            chart_settings,
                        );
                    }
                    ContextAction::RemoveDrawings => {
                        let update = self.drawings.update(
                            drawing::Event::Tools(DrawingMessage::DeleteAllDrawings),
                            &mut chart_settings.drawing,
                        );
                        self.apply_drawing_update(update);
                    }
                    ContextAction::IndicatorSettings(id) => {
                        if let Some(indicator) = self.indicator_kind(id) {
                            self.change_settings_target(|inspector| {
                                inspector.open_indicator(id, indicator);
                            });
                        }
                    }
                    ContextAction::IndicatorToggleVisible(id) => {
                        let _ = self.apply_command(ChartCommand::indicator_style(
                            IndicatorStyleCommand::ToggleVisibility(id),
                        ));
                    }
                    ContextAction::IndicatorRemove(id) => {
                        let _ = self.apply_command(ChartCommand::RemoveIndicator(id));
                    }
                    ContextAction::IndicatorReset(id) => {
                        let _ = self.apply_command(ChartCommand::indicator_input(
                            IndicatorInputCommand::Reset(id),
                        ));
                        let _ = self.apply_command(ChartCommand::indicator_style(
                            IndicatorStyleCommand::Reset(id),
                        ));
                        // an open settings panel of it shows the defaults, not its typed drafts
                        if self.inspector.indicator_target() == Some(id)
                            && let Some(indicator) = self.indicator_kind(id)
                        {
                            self.change_settings_target(|inspector| {
                                inspector.open_indicator(id, indicator);
                            });
                        }
                    }
                    ContextAction::DrawingSettings
                    | ContextAction::DrawingClone
                    | ContextAction::DrawingCopy
                    | ContextAction::DrawingToggleLock
                    | ContextAction::DrawingHide
                    | ContextAction::DrawingDelete => {
                        let panel = self.indicators.composition.panels.first().map(|p| p.id);
                        let message = match action {
                            ContextAction::DrawingSettings => Some(DrawingMessage::OpenSettings),
                            ContextAction::DrawingClone => Some(DrawingMessage::DuplicateSelected),
                            ContextAction::DrawingCopy => panel.map(DrawingMessage::CopySelected),
                            ContextAction::DrawingToggleLock => {
                                Some(DrawingMessage::ToggleSelectedLock)
                            }
                            ContextAction::DrawingHide => {
                                Some(DrawingMessage::ToggleSelectedVisible)
                            }
                            _ => Some(DrawingMessage::DeleteSelectedDrawing),
                        };
                        if let Some(message) = message {
                            let update = self.drawings.update(
                                drawing::Event::Tools(message),
                                &mut chart_settings.drawing,
                            );
                            self.apply_drawing_update(update);
                        }
                    }
                }
            }
            Message::ToggleDrawingSidebar => {
                if !self.close_contextual_settings() {
                    self.drawing_sidebar_visible = !self.drawing_sidebar_visible;
                    self.render_invalidation.invalidate();
                }
            }
            Message::CloseContextualSettings => {
                self.close_contextual_settings();
            }
            Message::IndicatorBrowser(message) => match message {
                indicator_browser::Message::OpenCatalog => {
                    self.indicator_browser.open_catalog();
                    return Some(Action::SharedChartResources(Box::new(
                        ChartResourcesMessage::IndicatorCatalog(manifest::Message::Open),
                    )));
                }
                indicator_browser::Message::Back => {
                    self.indicator_browser.go_back();
                    return Some(Action::FocusWidget(self.indicator_browser.search_box_id()));
                }
                indicator_browser::Message::CatalogSearchChanged(query) => {
                    self.indicator_browser.set_catalog_query(query);
                }
                indicator_browser::Message::ToggleCatalogEntry(id) => {
                    self.indicator_browser.toggle_catalog_entry(id);
                }
                indicator_browser::Message::Catalog(message) => {
                    return Some(Action::SharedChartResources(Box::new(
                        ChartResourcesMessage::IndicatorCatalog(message),
                    )));
                }
                indicator_browser::Message::SearchChanged(query) => {
                    self.indicator_browser.set_search_query(query);
                }
                indicator_browser::Message::ToggleCategory(category) => {
                    self.indicator_browser.toggle_category(category);
                }
                indicator_browser::Message::ToggleFavorite(indicator) => {
                    self.indicator_browser.toggle_favorite(&indicator);
                }
                indicator_browser::Message::ToggleIndicator(indicator) => {
                    // on the chart already: a second click takes it off (the newest copy)
                    let newest = self
                        .indicators
                        .composition
                        .selected_indicators()
                        .into_iter()
                        .filter(|id| self.indicator_kind(*id).as_ref() == Some(&indicator))
                        .last();
                    if let Some(id) = newest {
                        return self.apply_browser_action(ChartCommand::RemoveIndicator(id));
                    }
                    // indicators built from individual trades request the chart's trades first
                    // instead of sitting greyed out
                    if !self.trade_data_enabled()
                        && matches!(
                            presentation::IndicatorPresentationResolver::new(
                                &self.indicators,
                                &self.data,
                                self.basis,
                                false,
                            )
                            .unavailable_reason(&indicator),
                            Some(data::chart::kline::IndicatorUnsupportedReason::MissingRequiredInput {
                                source: data::chart::kline::indicators::IndicatorInputSource::Trades
                            })
                        )
                    {
                        // trades only: the footprint stays as it is
                        self.options.trade_data_requested = true;
                    }
                    return self.apply_browser_action(ChartCommand::AddIndicator(indicator));
                }
                indicator_browser::Message::AddAnotherIndicator(indicator) => {
                    return self.apply_browser_action(ChartCommand::AddIndicator(indicator));
                }
                indicator_browser::Message::OpenIndicatorSettings(indicator) => {
                    if let Some(id) = self
                        .indicators
                        .instances
                        .instances()
                        .iter()
                        .find(|instance| instance.kind == indicator)
                        .map(|instance| instance.id)
                    {
                        self.change_settings_target(|inspector| {
                            inspector.open_indicator(id, indicator);
                        });
                    }
                }
                indicator_browser::Message::OpenPineImport => {
                    self.indicator_browser.open_pine_import();
                }
                indicator_browser::Message::PineEdit(action) => {
                    self.indicator_browser.edit_pine(action);
                }
                indicator_browser::Message::ImportPine => {
                    if let Some((indicator, existed)) = self.indicator_browser.import_pine() {
                        let on_chart = self.reload_pine_instances(&indicator, existed);
                        if !on_chart {
                            return self
                                .apply_browser_action(ChartCommand::AddIndicator(indicator));
                        }
                    }
                }
                indicator_browser::Message::PineNew => self.indicator_browser.pine_new(),
                indicator_browser::Message::PineOpen(script) => {
                    self.indicator_browser.pine_open(&script)
                }
                indicator_browser::Message::PineSave => {
                    if let Some((indicator, existed)) = self.indicator_browser.pine_save() {
                        let _ = self.reload_pine_instances(&indicator, existed);
                    }
                }
                indicator_browser::Message::PineAskDelete => {
                    self.indicator_browser.pine_ask_delete(true)
                }
                indicator_browser::Message::PineKeep => {
                    self.indicator_browser.pine_ask_delete(false)
                }
                indicator_browser::Message::PineDelete => {
                    self.indicator_browser.pine_delete();
                    self.drop_deleted_scripts();
                }
                indicator_browser::Message::ToggleStudy(study) => {
                    // the template's recurring profile (15m) means "AUTO period" (GoldFlow)
                    let study = match study.volume_profile_schedule() {
                        Some(data::chart::kline::VolumeProfileSchedule::Recurring { interval })
                            if interval == data::chart::kline::studies::volume_profile::DEFAULT_RECURRING_VOLUME_PROFILE_INTERVAL =>
                        {
                            study.with_auto_recurring_interval(self.basis())
                        }
                        _ => study,
                    };
                    // studies built from individual trades switch the chart's trade data on
                    // first, instead of sitting greyed out
                    let adding = !self.studies().any(|active| active.is_same_type(study));
                    if adding && study.requires_trade_data() && !self.trade_data_enabled() {
                        let _ = self.apply_browser_action(ChartCommand::SetTradeDataEnabled(true));
                    }
                    return self
                        .apply_browser_action(ChartCommand::Study(StudyCommand::Toggle(study)));
                }
            },
            Message::OpenNetworkSettings => return Some(Action::OpenNetworkSettings),
            Message::IndicatorOpacity(percent) => {
                crate::widget::chart::kline::sync::set_indicator_opacity(percent);
                self.render_invalidation.invalidate();
            }
            Message::OpenPineEditor => {
                return Some(Action::TogglePineEditor);
            }
            Message::FootprintMode(mode) => {
                let config = self.options.footprint.with_mode(mode);
                let _ = self.apply_command(ChartCommand::SetFootprintConfig { config });
                self.render_invalidation.invalidate();
            }
            Message::ReplayDepthLoaded { session, history } => {
                if self.basis.is_time()
                    && let Some(r) = self.replay.as_ref()
                    && r.archive_session == session
                    && let Some(end) = self.replay_clock()
                {
                    if let Some(r) = self.replay.as_mut() {
                        r.depth_history = history;
                        r.update_book(end);
                    }
                }
            }
            Message::ReplayArchiveLoaded {
                session,
                window,
                trades,
                contiguous_spans,
                over_budget,
            } => {
                let mut step = 0;
                if let Some(replay) = self.replay.as_mut()
                    && replay.archive_session == session
                    && replay.archive_window == Some(window)
                {
                    replay.archive_pending = false;
                    replay.archive_over_budget = over_budget;
                    step = std::mem::take(&mut replay.queued_archive_step);
                    replay.trades.clear();
                    replay.contiguous_trade_spans.clear();
                    let key = match replay.forming {
                        Some(forming) => Some(forming.clock),
                        None => replay
                            .full
                            .get(replay.pos + 1)
                            .or_else(|| replay.current())
                            .map(|bar| bar.time.as_u64()),
                    };
                    if !trades.is_empty()
                        && key.is_some_and(|key| (window.0..window.1).contains(&key))
                    {
                        replay.trades = std::sync::Arc::unwrap_or_clone(trades);
                        replay.contiguous_trade_spans = contiguous_spans;
                        log::debug!(
                            "Replay: using {} footprint trades from {:?}",
                            replay.trades.len(),
                            window,
                        );
                        let shown = replay.shown_bars();
                        self.replay_show(&shown);
                    }
                }
                if step > 0 {
                    self.replay_step(step);
                    self.sync_replay_marks();
                }
            }
            Message::Replay(message) => {
                // the choices made in the bar carry over to the next replay (Random, Go,
                // a new start)
                if let Some(r) = self.replay.as_ref().filter(|r| !r.follower) {
                    self.replay_prefs = Some(r.choices());
                }
                match message {
                    replay::Message::Step => self.replay_step(1),
                    replay::Message::StepTen => self.replay_step(10),
                    replay::Message::Back => self.replay_step(-1),
                    replay::Message::Random => {
                        let days = self
                            .replay
                            .as_ref()
                            .and_then(|r| replay::random_range_days(r.random_range));
                        match days {
                            None => self.replay_start(None),
                            Some(days) => {
                                let seed = std::time::SystemTime::now()
                                    .duration_since(std::time::UNIX_EPOCH)
                                    .map_or(7, |d| d.as_nanos() as u64);
                                let (at, typed) =
                                    replay::random_start(UnixMs::now().as_u64(), days, seed);
                                if let Some(replay) = self.replay.as_mut() {
                                    replay.resume_session = None;
                                }
                                if let Some(request) = self.replay_go_to(UnixMs::new(at), typed) {
                                    return Some(Action::RequestFetch(vec![request]));
                                }
                            }
                        }
                    }
                    replay::Message::GoTo | replay::Message::CalendarDay(_) => {
                        if let Some(replay) = self.replay.as_mut() {
                            replay.resume_session = None;
                        }
                        let (typed, date) = match message {
                            replay::Message::CalendarDay(ms) => (
                                chrono::DateTime::from_timestamp_millis(ms as i64)
                                    .map_or_else(String::new, |time| {
                                        time.format("%Y-%m-%d").to_string()
                                    }),
                                Some(ms),
                            ),
                            _ => {
                                let typed = self
                                    .replay
                                    .as_ref()
                                    .map(|r| r.date_text.clone())
                                    .unwrap_or_default();
                                let date = replay::parse_date(&typed);
                                (typed, date)
                            }
                        };
                        if let Some(ms) = date {
                            if let Some(request) = self.replay_go_to(UnixMs::new(ms), typed) {
                                return Some(Action::RequestFetch(vec![request]));
                            }
                        } else if let Some(r) = self.replay.as_mut() {
                            r.set_note("Type the date as YYYY-MM-DD or YYYY-MM-DD HH:MM (UTC).");
                        }
                    }
                    replay::Message::Exit => self.replay_exit(),
                    replay::Message::ToStart => {
                        if let Some(index) = self
                            .replay
                            .as_ref()
                            .map(replay::Replay::first_playable_index)
                        {
                            self.replay_seek(index);
                        }
                    }
                    replay::Message::PositionTool(long) => {
                        let tool = if long {
                            data::chart::kline::DrawingTool::LongPosition
                        } else {
                            data::chart::kline::DrawingTool::ShortPosition
                        };
                        let update = self.drawings.update(
                            drawing::Event::Tools(DrawingMessage::SelectTool(tool)),
                            &mut chart_settings.drawing,
                        );
                        self.apply_drawing_update(update);
                        if let Some(r) = self.replay.as_mut() {
                            r.set_note("Click the entry once: the box is placed for you. Drag its handles to adjust TP / SL / width, then press Place order beside it.");
                        }
                    }
                    // dragging the timeline only moves its handle and the time shown: the
                    // chart (and its indicators) is not redrawn until the handle is let go
                    replay::Message::Scrub(v) => {
                        if let Some(r) = self.replay.as_mut() {
                            r.update(&replay::Message::Scrub(v));
                        }
                        return None;
                    }
                    replay::Message::ScrubDone => {
                        if let Some(target) = self.replay.as_mut().and_then(|r| r.scrub.take()) {
                            self.replay_seek(target);
                        }
                    }
                    replay::Message::LoadSession(name) => {
                        if let Some(r) = self.replay.as_mut() {
                            r.update(&replay::Message::LoadSession(name));
                        }
                        let at = self
                            .replay
                            .as_ref()
                            .and_then(|r| r.resume_session.as_ref())
                            .map(|session| session.at);
                        if let Some(at) = at
                            && let Some(request) =
                                self.replay_go_to(UnixMs::new(at), data_status::utc(at))
                        {
                            return Some(Action::RequestFetch(vec![request]));
                        }
                    }
                    replay::Message::ShowTrade(i) => {
                        let (at, end_bar, busy) =
                            self.replay.as_mut().map_or((None, None, false), |r| {
                                r.update(&replay::Message::ShowTrade(i));
                                (r.trade_time(i), r.trade_end_bar(i), r.has_open_orders())
                            });
                        // the replay goes back to the bar the trade ended in (its TP / SL is
                        // the last bar shown), then the chart shows the trade
                        let mut rewound = false;
                        if let Some(bar) = end_bar
                            && self.replay.as_ref().is_some_and(|r| bar != r.pos)
                        {
                            self.replay_seek(bar);
                            rewound = true;
                        }
                        if let Some(r) = self.replay.as_mut() {
                            r.update(&replay::Message::ShowTrade(i));
                            if busy {
                                r.note = "Shown on the chart. Close the open positions and waiting orders to rewind the replay to a trade's exit.".to_owned();
                            }
                        }
                        if rewound || end_bar.is_some() {
                            // the exit is the newest bar: it sits at 70% of the width, room on
                            // the right as when the replay goes on
                            self.latest_bar_at(0.7);
                        } else if let Some(at) = at {
                            self.center_on_time(at);
                        }
                    }
                    other => {
                        if let Some(replay) = self.replay.as_mut() {
                            replay.update(&other);
                        }
                    }
                }
                self.sync_replay_marks();
            }
            Message::GridVisible(on) => {
                crate::widget::chart::kline::sync::set_grid_visible(on);
                self.render_invalidation.invalidate();
            }
            Message::EventsVisible(on) => {
                crate::widget::chart::kline::sync::set_events_visible(on);
                self.render_invalidation.invalidate();
            }
            Message::ShortLabels(on) => {
                crate::widget::chart::kline::sync::set_short_labels(on);
                self.render_invalidation.invalidate();
            }
            Message::OpenCandleSettings => {
                self.change_settings_target(|inspector| inspector.open_candlestick());
            }
            Message::FitPointFigureColumns => {
                if matches!(
                    self.basis,
                    Basis::Event(data::aggr::EventBars::PointAndFigure { .. })
                ) {
                    self.fit_point_figure_columns();
                    self.render_invalidation.invalidate();
                }
            }
            Message::OpenFootprintSettings => {
                self.change_settings_target(|inspector| inspector.open_footprint());
            }
            Message::SettingsTab(tab) => {
                return match tab {
                    SettingsTab::Chart => {
                        self.close_contextual_settings();
                        Some(Action::OpenPaneSettings)
                    }
                    SettingsTab::Candles => {
                        self.change_settings_target(|inspector| inspector.open_candlestick());
                        Some(Action::ClosePaneSettings)
                    }
                    SettingsTab::Footprint => {
                        self.change_settings_target(|inspector| inspector.open_footprint());
                        Some(Action::ClosePaneSettings)
                    }
                };
            }
            Message::Settings(message) => {
                let effect = self
                    .with_settings_context(|inspector, context| inspector.update(message, context));
                let action = self.apply_inspector_effect(effect);
                self.reconcile_settings_target();
                return action;
            }
            Message::SeriesEditor(message) => {
                let effect = self.with_settings_context(|inspector, context| {
                    inspector.update(SettingsMessage::SeriesEditor(message), context)
                });
                let action = self.apply_inspector_effect(effect);
                self.reconcile_settings_target();
                return action;
            }
            Message::Drawing(drawing::Event::Tools(
                drawing::DrawingMessage::ToggleAllIndicators,
            )) => {
                // any shown: hide those; all hidden: show them all
                let composition = &self.indicators.composition;
                let ids = composition.selected_indicators();
                let shown: Vec<_> = ids
                    .iter()
                    .copied()
                    .filter(|id| composition.indicator_shown(*id))
                    .collect();
                let flip = if shown.is_empty() { ids } else { shown };
                for id in flip {
                    let _ = self.apply_command(ChartCommand::indicator_style(
                        IndicatorStyleCommand::ToggleVisibility(id),
                    ));
                }
            }
            Message::Drawing(message) => {
                let update = self.drawings.update(message, &mut chart_settings.drawing);
                self.apply_drawing_update(update);
            }
            Message::DebugDrawDemo(set) => {
                self.debug_draw_demo(set, &chart_settings.drawing);
            }
            Message::Chart(event) => {
                match event {
                    KlineWidgetEvent::Drawing(event) => {
                        let update = self
                            .drawings
                            .handle_widget_drawing_event(event, &chart_settings.drawing);
                        self.apply_drawing_update(update);
                    }
                    KlineWidgetEvent::Study(event) => {
                        let _ = self.apply_command(ChartCommand::StudyInteraction(event));
                    }
                    KlineWidgetEvent::StudySettings(id) => {
                        if self.studies.study(id).is_some() {
                            self.change_settings_target(|inspector| inspector.open_study(id));
                        }
                    }
                    KlineWidgetEvent::StudyVisibilityToggled(id) => {
                        let _ = self
                            .apply_command(ChartCommand::Study(StudyCommand::ToggleVisibility(id)));
                    }
                    KlineWidgetEvent::StudyRemove(id) => {
                        let _ = self.apply_command(ChartCommand::Study(StudyCommand::Remove(id)));
                    }
                    KlineWidgetEvent::StudiesVisibilityToggled => {
                        let _ = self
                            .apply_command(ChartCommand::Study(StudyCommand::ToggleAllVisibility));
                    }
                    KlineWidgetEvent::StudiesExpansionToggled => {
                        let _ =
                            self.apply_command(ChartCommand::Study(StudyCommand::ToggleExpansion));
                    }
                    KlineWidgetEvent::StudiesRemove => {
                        let _ = self.apply_command(ChartCommand::Study(StudyCommand::RemoveAll));
                    }
                    KlineWidgetEvent::ReplayHotkey(hotkey) => {
                        use crate::widget::chart::kline::ReplayHotkey;
                        match hotkey {
                            ReplayHotkey::Step => self.replay_step(1),
                            ReplayHotkey::Back => self.replay_step(-1),
                            ReplayHotkey::PlayPause | ReplayHotkey::Buy | ReplayHotkey::Sell => {
                                if let Some(replay) = self.replay.as_mut() {
                                    match hotkey {
                                        ReplayHotkey::PlayPause => {
                                            replay.update(&replay::Message::PlayPause);
                                        }
                                        ReplayHotkey::Buy | ReplayHotkey::Sell => {
                                            replay.update(&replay::Message::OrderKind("Market"));
                                            replay.update(&if hotkey == ReplayHotkey::Buy {
                                                replay::Message::Buy
                                            } else {
                                                replay::Message::Sell
                                            });
                                        }
                                        _ => {}
                                    }
                                }
                            }
                        }
                        self.sync_replay_marks();
                    }
                    KlineWidgetEvent::ReplayOrderDragged { id, price } => {
                        if let Some(replay) = self.replay.as_mut() {
                            replay.update(&replay::Message::MoveOrder { id, price });
                        }
                        self.sync_replay_marks();
                    }
                    KlineWidgetEvent::ReplayLevelDragged { id, stop, price } => {
                        if let Some(replay) = self.replay.as_mut() {
                            replay.update(&replay::Message::MoveLevel { id, stop, price });
                        }
                        self.sync_replay_marks();
                    }
                    KlineWidgetEvent::UndoRequested => return self.undo_edit(),
                    KlineWidgetEvent::RedoRequested => return self.redo_edit(),
                    KlineWidgetEvent::EscapePressed => {
                        let _ = self.handle_escape();
                    }
                    KlineWidgetEvent::PrimaryScaleInversionRequested => {
                        self.drawings.finish_pending_edit();
                        self.viewport.primary_scale_inverted =
                            !self.viewport.primary_scale_inverted;
                        self.render_invalidation.invalidate();
                    }
                    KlineWidgetEvent::PanelInteraction(interaction) => match interaction {
                        PanelInteraction::YViewportChanged { panel_id, range } => {
                            let composition = &self.indicators.composition;
                            if self.viewport.set_panel_range(composition, panel_id, range) {
                                self.render_invalidation.invalidate();
                            }
                        }
                        PanelInteraction::YViewportReset { panel_id } => {
                            let composition = &self.indicators.composition;
                            if self.viewport.reset_panel_range(composition, panel_id) {
                                self.render_invalidation.invalidate();
                            }
                        }
                        PanelInteraction::SplitChanged { index, split } => {
                            self.drawings.finish_pending_edit();
                            if self.indicators.composition.set_split(
                                index,
                                split,
                                DEFAULT_MIN_PANEL_RATIO,
                            ) {
                                self.drawings.clear_history();
                                self.render_invalidation.invalidate();
                            }
                        }
                        PanelInteraction::MoveUp { index } => {
                            self.drawings.finish_pending_edit();
                            if index > 0 && self.indicators.composition.move_panel(index, index - 1)
                            {
                                self.refresh_indicator_presentation();
                                self.render_invalidation.invalidate();
                            }
                        }
                        PanelInteraction::MoveDown { index } => {
                            self.drawings.finish_pending_edit();
                            let target = index.saturating_add(1);
                            if target < self.indicators.composition.panels.len()
                                && self.indicators.composition.move_panel(index, target)
                            {
                                self.refresh_indicator_presentation();
                                self.render_invalidation.invalidate();
                            }
                        }
                        PanelInteraction::Close { index } => {
                            self.close_panel_at_index(index);
                        }
                    },
                    KlineWidgetEvent::HorizontalWorldChanged(world) => {
                        self.viewport.horizontal_world = world;
                        self.render_invalidation.invalidate();
                    }
                    KlineWidgetEvent::HorizontalOffsetChanged(offset) => {
                        self.viewport.horizontal_world =
                            self.viewport.horizontal_world.with_offset(offset);
                        self.render_invalidation.invalidate();
                    }
                    KlineWidgetEvent::PlotWidthChanged(plot_width) => {
                        if self.viewport.plot_width == Some(plot_width) {
                            return None;
                        }

                        let first_layout = self.viewport.plot_width.is_none();
                        self.viewport.plot_width = Some(plot_width);
                        if first_layout
                            && self.point_figure_close_timeframe().is_some()
                            && self
                                .data
                                .base_series()
                                .is_some_and(|series| !series.is_empty())
                        {
                            self.fit_point_figure_columns();
                        }
                        // the empty space right of the live bar may not hide the bars of a
                        // narrow pane (it is 180 px by default)
                        let world = self.viewport.horizontal_world;
                        let max_offset =
                            Self::max_right_gap_px(plot_width).max(self.oi_room) / world.spacing();
                        if world.offset() > max_offset {
                            self.viewport.horizontal_world = world.with_offset(max_offset);
                        }
                        self.render_invalidation.invalidate();
                    }
                    KlineWidgetEvent::PrimaryAutoscaleDisabled => {
                        if self.viewport.primary.disable() {
                            self.render_invalidation.invalidate();
                        }
                    }
                    KlineWidgetEvent::PrimaryAutoscaleToggled => {
                        self.indicators.composition.primary_panel_id()?;
                        if self
                            .viewport
                            .toggle_primary_autoscale(&self.indicators.composition)
                        {
                            self.render_invalidation.invalidate();
                        }
                    }
                    KlineWidgetEvent::PrimaryScaleModeCycleRequested => {
                        self.drawings.finish_pending_edit();
                        let primary_panel_id = self.indicators.composition.primary_panel_id()?;
                        let panel = self.indicators.composition.panel(primary_panel_id)?;

                        if panel.uses_multi_source() {
                            // Multi-source primary scale is forced to percent.
                            return None;
                        }

                        let next_scale = match panel.preferred_scale {
                            PanelScaleMode::Absolute => PanelScaleMode::Logarithmic,
                            PanelScaleMode::Logarithmic => PanelScaleMode::PercentFromBase,
                            PanelScaleMode::PercentFromBase => PanelScaleMode::Absolute,
                            PanelScaleMode::FitVisible | PanelScaleMode::FitVisibleIncludeZero => {
                                PanelScaleMode::Absolute
                            }
                        };

                        if self
                            .indicators
                            .composition
                            .set_panel_preferred_scale(primary_panel_id, next_scale)
                        {
                            self.viewport.primary.reset();

                            self.refresh_indicator_presentation();
                            self.render_invalidation.invalidate();
                        }
                    }
                    KlineWidgetEvent::TickerSettings(ticker) => {
                        let is_base_ticker = ticker == self.data.base_ticker();
                        self.change_settings_target(|inspector| {
                            if is_base_ticker {
                                inspector.open_candlestick();
                            } else {
                                inspector.open_series(ticker);
                            }
                        });
                    }
                    KlineWidgetEvent::FootprintSettings => {
                        self.change_settings_target(InspectorState::open_footprint);
                    }
                    KlineWidgetEvent::TickerVisibilityToggled(ticker_info) => {
                        let command = if ticker_info == self.data.base_ticker() {
                            ChartCommand::SetCandlestickVisible {
                                visible: !self.options.candlestick.visible,
                            }
                        } else {
                            ChartCommand::ToggleComparisonVisibility { ticker_info }
                        };
                        let _ = self.apply_command(command);
                    }
                    KlineWidgetEvent::FootprintsVisibilityToggled => {
                        return self.apply_inspector_effect(InspectorEffect::Command(
                            ChartCommand::SetFootprintVisible {
                                visible: !self.options.footprint.visible,
                            },
                        ));
                    }
                    KlineWidgetEvent::IndicatorSettings(id) => {
                        if let Some(indicator) = self.indicator_kind(id) {
                            self.change_settings_target(|inspector| {
                                inspector.open_indicator(id, indicator);
                            });
                        }
                    }
                    KlineWidgetEvent::IndicatorVisibilityToggled(id) => {
                        let _ = self.apply_command(ChartCommand::indicator_style(
                            IndicatorStyleCommand::ToggleVisibility(id),
                        ));
                    }
                    KlineWidgetEvent::IndicatorRemove(id) => {
                        let _ = self.apply_command(ChartCommand::RemoveIndicator(id));
                    }
                    KlineWidgetEvent::TickerRemove(ticker) if ticker != self.data.base_ticker() => {
                        return Some(Action::RemoveSeries(ticker));
                    }
                    KlineWidgetEvent::TickerRemove(_ticker) => {}
                    KlineWidgetEvent::ContextMenuRequested(position, target, anchor) => {
                        self.context_menu = Some((position, target, anchor));
                    }
                    KlineWidgetEvent::ReplayPlaceOrder(long, entry, stop, target) => {
                        if let Some(replay) = self.replay.as_mut() {
                            replay.place_bracket(long, entry, stop, target);
                        }
                        // the box became the order: it is drawn by the replay from now on
                        if let Some((_, scale, _)) = self.price_scale() {
                            use data::chart::kline::drawing::{DrawingObject, LevelsKind};
                            let ids: Vec<_> = self
                                .drawings
                                .tools
                                .snapshot()
                                .entities
                                .iter()
                                .filter(|d| match d.object {
                                    DrawingObject::Levels {
                                        start,
                                        kind: LevelsKind::Long | LevelsKind::Short,
                                        ..
                                    } => (scale.unit_to_value(start.y_unit) - entry).abs() < 1e-6,
                                    _ => false,
                                })
                                .map(|d| d.id)
                                .collect();
                            if !ids.is_empty() {
                                let update = self.drawings.alert_edit(|tools| {
                                    let mut changed = false;
                                    for id in ids {
                                        changed |= tools.remove_drawing(id);
                                    }
                                    changed
                                });
                                self.apply_drawing_update(update);
                            }
                        }
                        self.sync_replay_marks();
                    }
                    KlineWidgetEvent::XAxisDoubleClick => {
                        let world = self.default_world();
                        self.viewport.horizontal_world = world;
                        self.render_invalidation.invalidate();
                    }
                    KlineWidgetEvent::ToolShortcut(tool) => {
                        let update = self.drawings.update(
                            drawing::Event::Tools(DrawingMessage::SelectTool(tool)),
                            &mut chart_settings.drawing,
                        );
                        self.apply_drawing_update(update);
                    }
                    KlineWidgetEvent::FavoriteShortcut(index) => {
                        let update = self.drawings.update(
                            drawing::Event::Tools(DrawingMessage::SelectFavorite(index)),
                            &mut chart_settings.drawing,
                        );
                        self.apply_drawing_update(update);
                    }
                    KlineWidgetEvent::DrawingClipboard(key) => {
                        use crate::widget::chart::kline::DrawingClipboardKey as Key;
                        let panel = self.indicators.composition.panels.first().map(|p| p.id);
                        let message = match (key, panel) {
                            (Key::Copy, Some(panel)) => Some(DrawingMessage::CopySelected(panel)),
                            (Key::Paste, Some(panel)) => Some(DrawingMessage::Paste(panel)),
                            (Key::Duplicate, _) => Some(DrawingMessage::DuplicateSelected),
                            _ => None,
                        };
                        if let Some(message) = message {
                            let update = self.drawings.update(
                                drawing::Event::Tools(message),
                                &mut chart_settings.drawing,
                            );
                            self.apply_drawing_update(update);
                        }
                    }
                    KlineWidgetEvent::ToggleHideDrawings => {
                        let update = self.drawings.update(
                            drawing::Event::Tools(DrawingMessage::ToggleHideAll),
                            &mut chart_settings.drawing,
                        );
                        self.apply_drawing_update(update);
                    }
                    KlineWidgetEvent::DeletePressed
                        if self
                            .replay
                            .as_ref()
                            .is_some_and(|r| r.selected_trade.is_some()) =>
                    {
                        if let Some(r) = self.replay.as_mut()
                            && let Some(i) = r.selected_trade
                        {
                            r.update(&replay::Message::DeleteTrade(i));
                        }
                        self.sync_replay_marks();
                    }
                    KlineWidgetEvent::ReplayDeleteTrade(i) => {
                        if let Some(r) = self.replay.as_mut() {
                            r.update(&replay::Message::DeleteTrade(i));
                        }
                        self.sync_replay_marks();
                    }
                    KlineWidgetEvent::ReplaySelectTrade(i) => {
                        if let Some(r) = self.replay.as_mut() {
                            r.update(&replay::Message::SelectTrade(i));
                        }
                        self.sync_replay_marks();
                    }
                    KlineWidgetEvent::DeletePressed => {
                        let update = self.drawings.update(
                            drawing::Event::Tools(DrawingMessage::DeleteSelectedDrawing),
                            &mut chart_settings.drawing,
                        );
                        self.apply_drawing_update(update);
                    }
                }
                self.reconcile_settings_target();
            }
        }
        self.prepare_visible_trade_profile();
        None
    }

    pub fn view<'a>(
        &'a self,
        timezone: data::UserTimezone,
        pixel_ratio: PixelRatio,
        theme: &'a ThemeState,
        inspector_open: bool,
    ) -> iced::Element<'a, Message> {
        let theme_accents = theme.accents();
        let chart: iced::Element<'_, Message> = if self
            .data
            .series()
            .iter()
            .all(KlineSeries::is_empty)
            || self.awaiting_history()
        {
            let message = match self.basis {
                Basis::Event(_) if self.point_figure_close_timeframe().is_some() => {
                    if self.point_figure_history.failed {
                        "Candle history unavailable. Retrying..."
                    } else if self.point_figure_history.pending.is_some() {
                        "Loading closed candles for Point & Figure..."
                    } else {
                        "No closed candles in this range. Choose another range or source."
                    }
                }
                Basis::Event(_)
                    if self.fetch.pending_activity().iter().any(|activity| {
                        matches!(activity, fetch::FetchActivity::Trades { .. })
                    }) =>
                {
                    "Loading trades for this chart..."
                }
                Basis::Event(_) => {
                    "Waiting for enough trades to form the first bar. Check the chart size in Settings."
                }
                _ => "Loading chart...",
            };
            iced::widget::center(iced::widget::text(message).size(15)).into()
        } else {
            let indicator_presentation = self
                .indicator_presentation_context()
                .with_rebuild_in_flight_ids(self.indicators.rebuild_in_flight_ids())
                .with_pending_input_ids(self.indicators.pending_input_ids(&self.data, &self.fetch));
            let trade_data_enabled = self.trade_data_enabled();
            let drawing_snapshot = self.drawings.tools.snapshot();
            let chart = KlineWidget::new(
                self.data.series(),
                self.data.indicator_host(),
                self.basis,
                &self.indicators.composition,
                &self.indicators.instances,
                indicator_presentation,
                theme,
            )
            .with_drawing_snapshot(drawing_snapshot)
            .with_candlestick_config(self.options.candlestick)
            .with_footprint_config(self.options.footprint)
            .with_readability(self.options.readability)
            .with_trade_data_enabled(trade_data_enabled)
            .with_oi_walls(self.oi_walls())
            .with_dom_book(if self.replay.is_none() {
                self.dom_book.as_deref()
            } else {
                None
            })
            .with_alert_levels(crate::alerts_levels(&self.data.base_ticker().ticker))
            .with_fast_price(
                self.replay.is_none() && self.basis.is_time() && self.options.footprint.visible,
            )
            .with_live_price_timing(
                self.data_live
                    .trade_at
                    .zip(self.data_live.trade_price)
                    .zip(self.data_live.trade_applied_at)
                    .filter(|_| self.replay.is_none())
                    .map(|((trade, price), applied)| {
                        crate::widget::chart::kline::LivePriceTiming {
                            trade,
                            price,
                            applied,
                            aggregate_id: self.data_live.trade_id,
                        }
                    }),
            );
            let chart = self
                .studies
                .configure_widget(
                    chart,
                    self.basis,
                    &self.data,
                    trade_data_enabled,
                    self.render_invalidation.revision(),
                )
                .with_legend_visibility(self.options.legend_visibility);

            let chart: iced::Element<'_, Message> = chart
                .with_coordinate_state(self.viewport.horizontal_world, pixel_ratio)
                .with_primary_viewport(self.viewport.primary)
                .with_primary_scale_inverted(self.viewport.primary_scale_inverted)
                .with_known_plot_width(self.viewport.plot_width)
                .with_autoscale_plot_width_offset(self.autoscale_plot_width_offset())
                .with_indicator_ranges(self.viewport.indicator_y_ranges.as_slice())
                .with_timezone(timezone)
                .with_version(
                    self.render_invalidation
                        .revision()
                        .wrapping_add(self.studies.runtime_revision()),
                )
                .with_should_capture_escape(inspector_open || self.can_handle_escape())
                .into();

            iced::widget::container(chart)
                .width(iced::Length::Fill)
                .height(iced::Length::Fill)
                .padding(1)
                .into()
        };

        let chart = {
            let chart_stack = iced::widget::Stack::new()
                .width(iced::Length::Fill)
                .height(iced::Length::Fill)
                .push(chart)
                .push(self.drawings.view(theme_accents).map(Message::Drawing));

            let fetch_activity = self.fetch.pending_activity();
            let trade_history = matches!(self.basis, Basis::Event(_)) && self.replay.is_none();
            let close_source = self.point_figure_close_timeframe().is_some();
            let loading_closes = self.point_figure_history.pending.is_some();
            let loading_trades = fetch_activity
                .iter()
                .any(|activity| matches!(activity, fetch::FetchActivity::Trades { .. }));
            let base_ticker = self.data.base_ticker();
            let trade_status = match self.basis {
                Basis::Time(timeframe) if self.replay.is_none() && self.footprint_visible() => {
                    let issue = visible_window(
                        self.data.series(),
                        self.viewport.horizontal_world.offset(),
                        timeframe,
                        self.visible_points(),
                    )
                    .and_then(|(from, to)| {
                        let margin = timeframe.to_milliseconds();
                        self.fetch.trade_history_issue(
                            base_ticker,
                            from.saturating_sub(margin),
                            to.saturating_add(margin),
                        )
                    });
                    if timeframe.is_calendar() {
                        issue.or_else(|| self.calendar_footprint_status())
                    } else if exchange::adapter::convert::is_convert(&base_ticker.ticker)
                        && self.viewport.horizontal_world.offset() >= -1.0
                        && exchange::adapter::convert::cfd_closed(UnixMs::now().as_u64())
                    {
                        Some("CFD session closed · historical trades can still load")
                    } else {
                        issue
                    }
                }
                _ => None,
            };
            let opening_limit = if self.replay.is_none() && self.data_requirements().trades {
                self.fetch.opening_trade_limit(self.data.base_ticker())
            } else {
                None
            };
            let fetch_activity: Option<iced::Element<'_, Message>> = if fetch_activity.is_empty()
                && !trade_history
                && opening_limit.is_none()
                && trade_status.is_none()
            {
                None
            } else {
                let mut lines = iced::widget::column![].spacing(2);
                if let Some(status) = trade_status {
                    lines = lines.push(iced::widget::text(status).size(11));
                }
                if let Some(fill) = self.calendar_fill_view() {
                    lines = lines.push(fill);
                }
                if let Some(limit) = opening_limit {
                    let from = settings::trade_history_stamp(limit.candle_start);
                    let covered = settings::trade_history_stamp(limit.covered_from);
                    lines = lines
                        .push(
                            iced::widget::text(format!(
                                "Opening Footprint partial · {:.1}M trade limit",
                                limit.count as f64 / 1_000_000.0
                            ))
                            .size(11),
                        )
                        .push(
                            iced::widget::text(format!(
                                "Opening trade coverage starts {covered} UTC"
                            ))
                            .size(11),
                        )
                        .push(
                            iced::widget::text(format!(
                                "Earlier trades in candle from {from} UTC are missing"
                            ))
                            .size(11),
                        );
                }
                for activity in fetch_activity {
                    let line = match activity {
                        fetch::FetchActivity::Kline => "Fetching Klines...".to_string(),
                        fetch::FetchActivity::Trades {
                            fetched,
                            waiting: true,
                        } => {
                            format!("Waiting for trade history · {fetched} loaded")
                        }
                        fetch::FetchActivity::Trades { fetched: 0, .. } => {
                            "Loading Footprint history…".to_string()
                        }
                        fetch::FetchActivity::Trades { fetched, .. } => {
                            format!("Loading Footprint history… {fetched} trades shown")
                        }
                        fetch::FetchActivity::OpenInterest => {
                            "Fetching Open Interest...".to_string()
                        }
                    };
                    lines = lines.push(iced::widget::text(line).size(12));
                }
                if trade_history {
                    let series = self.data.base_series();
                    let range = series.and_then(KlineSeries::trade_time_range);
                    let config = self.options.candlestick;
                    let count = series.map_or(0, |series| series.raw_trades().len());
                    let inputs = if close_source { "closes" } else { "trades" };
                    if close_source {
                        let source = config.point_figure_source;
                        let label = if loading_closes {
                            format!("Loading {source} history...")
                        } else {
                            format!("Source: {source}")
                        };
                        lines = lines.push(iced::widget::text(label).size(11));
                        if self.point_figure_history.failed {
                            lines = lines.push(
                                iced::widget::text("Candle history unavailable. Retrying...")
                                    .size(11),
                            );
                        }
                        let missing = self.point_figure_history.missing_closes;
                        if missing > 0 {
                            lines = lines.push(
                                iced::widget::text(format!(
                                    "{missing} scheduled candles unavailable in this history",
                                ))
                                .size(11),
                            );
                        }
                    }
                    let points = series.map_or(0, KlineSeries::point_count);
                    let units = if matches!(
                        self.basis,
                        Basis::Event(data::aggr::EventBars::PointAndFigure { .. })
                    ) {
                        "columns"
                    } else {
                        "bars"
                    };
                    if let Some((first, last)) = range {
                        lines = lines.push(
                            iced::widget::text(format!(
                                "{points} {units} / {count} {inputs} | {} to {} UTC",
                                settings::trade_history_stamp(first.as_u64()),
                                settings::trade_history_stamp(last.as_u64()),
                            ))
                            .size(11),
                        );
                    } else if !loading_trades && !loading_closes {
                        let status = if close_source {
                            "No closed candles loaded"
                        } else if crate::connector::fetcher::is_trade_fetch_enabled() {
                            "No trades loaded"
                        } else {
                            "Trade history is off"
                        };
                        lines = lines.push(iced::widget::text(status).size(11));
                    }
                    if !close_source
                        && count >= data::chart::kline::TradeBarHistory::MAX_TRADES_PER_VIEW
                    {
                        lines = lines
                            .push(iced::widget::text("500,000 trade page limit reached").size(11));
                    }
                    use settings::CandlestickSettingsMessage as History;
                    let older = range.map(|(first, _)| first.as_u64()).filter(|&first| {
                        !loading_trades
                            && !loading_closes
                            && config.older_history_end(self.basis, first).is_some()
                    });
                    let history_message =
                        |action| Message::Settings(SettingsMessage::CandlestickSettings(action));
                    let mut history_buttons = iced::widget::row![
                        iced::widget::button(iced::widget::text("Older").size(11))
                            .style(iced::widget::button::secondary)
                            .on_press_maybe(
                                older.map(|first| history_message(History::HistoryOlder(first)))
                            ),
                        iced::widget::button(iced::widget::text("Newer").size(11))
                            .style(iced::widget::button::secondary)
                            .on_press_maybe(
                                self.inspector
                                    .can_go_newer()
                                    .then(|| history_message(History::HistoryNewer))
                            ),
                        iced::widget::button(
                            iced::widget::text(
                                if matches!(
                                    self.basis,
                                    Basis::Event(data::aggr::EventBars::PointAndFigure { .. })
                                ) {
                                    "P&F settings"
                                } else {
                                    "History settings"
                                },
                            )
                            .size(11)
                        )
                        .style(iced::widget::button::secondary)
                        .on_press(Message::SettingsTab(SettingsTab::Candles)),
                    ]
                    .spacing(4);
                    if matches!(
                        self.basis,
                        Basis::Event(data::aggr::EventBars::PointAndFigure { .. })
                    ) {
                        history_buttons = history_buttons.push(
                            iced::widget::button(iced::widget::text("Fit columns").size(11))
                                .style(iced::widget::button::secondary)
                                .on_press_maybe(
                                    (points > 0).then_some(Message::FitPointFigureColumns),
                                ),
                        );
                    }
                    lines = lines.push(history_buttons);
                }

                Some(
                    iced::widget::row![
                        iced::widget::space::horizontal(),
                        iced::widget::opaque(
                            iced::widget::container(lines)
                                .style(move |theme| {
                                    if trade_history {
                                        style::chart_toolbar(theme)
                                    } else {
                                        style::chart_info_tooltip(theme)
                                    }
                                })
                                .padding([4, 8])
                        ),
                    ]
                    .padding(8)
                    .into(),
                )
            };

            // Keep the manual CME refresh outside the canvas and clear of fetch notices.
            let update = if self.replay.is_none() && crate::oi_zones::enabled() {
                crate::oi_zones::cme::chart_prompt(&base_ticker.ticker)
                    .or_else(|| crate::oi_zones::cme_nq::chart_prompt(&base_ticker.ticker))
            } else {
                None
            };
            let chart_stack = if let Some((label, ready)) = update {
                let action = iced::widget::button(iced::widget::text(label).size(12))
                    .padding([5, 10])
                    .style(|theme, status| style::button::accent_toggle(theme, status, true))
                    .on_press_maybe(
                        ready.then_some(Message::ContextMenu(ContextAction::UpdateGoldOi)),
                    );
                let control = iced::widget::row![
                    iced::widget::space::horizontal(),
                    iced::widget::opaque(action),
                ]
                .padding(8);
                chart_stack.push(iced::widget::column![control].extend(fetch_activity))
            } else if let Some(fetch_activity) = fetch_activity {
                chart_stack.push(fetch_activity)
            } else {
                chart_stack
            };
            // all hidden at once (the ƒx button of the side bar) looks like a broken chart
            let hidden = self.hidden_indicator_count();
            let chart_stack = if hidden > 1 {
                let show = iced::widget::button(
                    iced::widget::text(format!("{hidden} indicators hidden · Show")).size(12),
                )
                .padding([4, 10])
                .style(iced::widget::button::secondary)
                .on_press(Message::Drawing(drawing::Event::Tools(
                    drawing::DrawingMessage::ToggleAllIndicators,
                )));
                chart_stack.push(iced::widget::column![
                    iced::widget::space::vertical(),
                    iced::widget::row![
                        iced::widget::space::horizontal(),
                        iced::widget::opaque(show),
                        iced::widget::space::horizontal(),
                    ]
                    .padding(iced::Padding {
                        bottom: 34.0,
                        ..iced::Padding::ZERO
                    }),
                ])
            } else {
                chart_stack
            };
            // Bar Replay's One Click trade, left of the price axis
            let chart_stack = match self.replay.as_ref().and_then(replay::Replay::quick_view) {
                Some(quick) => chart_stack.push(
                    iced::widget::row![
                        iced::widget::space::horizontal(),
                        quick.map(Message::Replay)
                    ]
                    .padding(iced::Padding {
                        top: 6.0,
                        right: 78.0,
                        bottom: 0.0,
                        left: 0.0,
                    }),
                ),
                None => chart_stack,
            };

            let chart_stack = match self.context_menu {
                Some((at, target, anchor)) => {
                    let alert_at = anchor.and_then(|anchor| self.format_anchor_price(anchor));
                    let snapshot = self.drawings.tools.snapshot();
                    let selected: Vec<_> = snapshot
                        .entities
                        .iter()
                        .filter(|drawing| snapshot.selected_drawings.contains(&drawing.id))
                        .collect();
                    let menu = match target {
                        ContextTarget::Chart => ContextMenu::Chart {
                            footprint_visible: self.options.footprint.visible,
                            oi_zones: crate::oi_zones::enabled(),
                            alert_at,
                            log: self.primary_log_scale(),
                            inverted: self.viewport.primary_scale_inverted,
                        },
                        ContextTarget::Drawing
                            if let Some(on) = self.drawings.tools.selected_alert_lines() =>
                        {
                            ContextMenu::AlertLine { on }
                        }
                        ContextTarget::Indicator(id) => ContextMenu::Indicator {
                            id,
                            name: self.indicator_kind(id).map_or_else(
                                || "Indicator".to_owned(),
                                |kind| {
                                    data::chart::kline::indicators::display_name(&kind).to_owned()
                                },
                            ),
                            visible: self.indicators.composition.indicator_shown(id),
                        },
                        ContextTarget::Drawing if !selected.is_empty() => ContextMenu::Drawing {
                            locked: selected.iter().all(|drawing| drawing.locked),
                        },
                        ContextTarget::Drawing => ContextMenu::Chart {
                            footprint_visible: self.options.footprint.visible,
                            oi_zones: crate::oi_zones::enabled(),
                            alert_at,
                            log: self.primary_log_scale(),
                            inverted: self.viewport.primary_scale_inverted,
                        },
                    };
                    chart_stack.push(context_menu_overlay(at, menu))
                }
                None => chart_stack,
            };

            chart_stack.clip(true).into()
        };

        let chart: iced::Element<'_, Message> = if self.show_data_status {
            let loaded = self.data.series().first().and_then(|series| {
                let mut bars = series.points();
                let first = bars.next()?.kline.time.as_u64();
                Some((
                    first,
                    bars.next_back()
                        .map_or(first, |bar| bar.kline.time.as_u64()),
                ))
            });
            let loading = self.awaiting_history()
                || self.cache_gap_since.is_some()
                || self
                    .fetch
                    .pending_activity()
                    .iter()
                    .any(|activity| matches!(activity, fetch::FetchActivity::Kline));
            let pending: Vec<_> = self
                .fetch
                .candle_request_statuses(self.data.base_ticker())
                .collect();
            let panel = data_status::view(
                self.data.base_ticker(),
                self.basis.to_string(),
                loaded,
                loading,
                self.data_status.as_ref(),
                match (self.basis, self.replay.is_some()) {
                    (Basis::Time(tf), false) => Some(tf),
                    _ => None,
                },
                &pending,
                self.csv_status.as_deref(),
                self.data_repair.as_ref(),
                self.replay.is_some(),
                self.data_gap_timeframe,
                self.show_data_diagnostics.then(|| self.data_diagnostics()),
            );
            iced::widget::stack![
                chart,
                iced::widget::container(panel)
                    .width(iced::Length::Fill)
                    .align_x(iced::Alignment::End)
                    .padding(8)
            ]
            .into()
        } else {
            chart
        };
        let sidebar = if self.has_settings_target() {
            self.contextual_settings_sidebar(theme_accents)
        } else if self.drawing_sidebar_visible {
            Some(
                self.drawings
                    .sidebar_view(&self.indicators.composition)
                    .map(Message::Drawing),
            )
        } else {
            None
        };
        // the open drawing group's tools, beside the sidebar (always a stack: the chart below
        // keeps its state when the list opens)
        let group_list = (self.drawing_sidebar_visible && !self.has_settings_target())
            .then(|| self.drawings.group_list_view())
            .flatten()
            .map(|list| list.map(Message::Drawing));
        let chart: iced::Element<'_, Message> = iced::widget::stack![chart]
            .push(group_list)
            .width(iced::Length::Fill)
            .height(iced::Length::Fill)
            .into();
        // Bar Replay's controls over the chart
        let chart: iced::Element<'_, Message> = match &self.replay {
            Some(replay) if replay.follower => {
                iced::widget::column![chart, replay.follower_view().map(Message::Replay)]
                    .width(iced::Length::Fill)
                    .height(iced::Length::Fill)
                    .into()
            }
            Some(replay) => {
                let middle: iced::Element<'_, Message> = match replay.side_view() {
                    Some(side) => iced::widget::row![chart, side.map(Message::Replay)]
                        .width(iced::Length::Fill)
                        .height(iced::Length::Fill)
                        .into(),
                    // the panel folded away: a slim tab at the right edge brings it back
                    None => match replay.side_rail() {
                        Some(rail) => iced::widget::row![chart, rail.map(Message::Replay)]
                            .width(iced::Length::Fill)
                            .height(iced::Length::Fill)
                            .into(),
                        None => chart,
                    },
                };
                let timeframe = match self.basis {
                    Basis::Time(timeframe) => timeframe,
                    _ => exchange::Timeframe::M1,
                };
                let trading_day = self.data.base_ticker().exchange().trading_day();
                iced::widget::column![
                    middle,
                    replay
                        .bottom_view(
                            timeframe,
                            trading_day,
                            self.data_status
                                .as_ref()
                                .filter(|coverage| coverage.ticker == self.data.base_ticker()),
                        )
                        .map(Message::Replay)
                ]
                .width(iced::Length::Fill)
                .height(iced::Length::Fill)
                .into()
            }
            None => chart,
        };
        let Some(sidebar) = sidebar else {
            return chart;
        };

        // the chart settings pages sit on the right, where the chart settings panel is; the
        // drawing tools' sidebar stays on the left
        if self.inspector.settings_tab().is_some() {
            return iced::widget::row![
                chart,
                iced::widget::rule::vertical(1.0).style(style::split_ruler),
                sidebar,
            ]
            .width(iced::Length::Fill)
            .height(iced::Length::Fill)
            .into();
        }
        iced::widget::row![
            sidebar,
            iced::widget::rule::vertical(1.0).style(style::split_ruler),
            chart,
        ]
        .width(iced::Length::Fill)
        .height(iced::Length::Fill)
        .into()
    }

    pub fn invalidate(&mut self, now: Option<Instant>) -> Option<ChartAction> {
        if let Some(ts) = now {
            self.last_maintenance_at = ts;
            // a drawing group's button held: its list opens while it is still down
            if self.drawings.tools.poll_group_hold() {
                self.render_invalidation.invalidate();
            }
            if self.replay.as_mut().is_some_and(|r| r.due(ts)) {
                self.replay_step(1);
                self.sync_replay_marks();
            }
            self.replay_sync_charts(ts);

            if self.flush_settings_update() {
                self.render_invalidation.invalidate();
            }

            self.drop_deleted_scripts();

            // new OI walls reach the chart even while no trades arrive (market closed)
            let oi_version = crate::oi_zones::version();
            self.make_room_for_oi();
            if oi_version != self.oi_version {
                self.oi_version = oi_version;
                if crate::oi_zones::enabled() {
                    self.render_invalidation.invalidate();
                }
            }

            if self.studies.rebuild(self.basis, &self.data, UnixMs::now()) {
                self.render_invalidation.invalidate();
            }

            let mut requests = self.request_fetch_action(true).unwrap_or_default();
            if let Some(prefetch) = self.prefetch_request(ts) {
                requests.push(prefetch);
            }
            let action = (!requests.is_empty()).then_some(ChartAction::RequestFetch(requests));
            self.recalculate_indicators();
            // (nobody sees a tab in the background, and only its alerts read the forming bar)
            if !self.rest.background || self.rest.alerts {
                self.preview_clean_indicators();
            }
            self.redraw_data_if_due(ts);
            self.prepare_visible_trade_profile();
            return action;
        }

        self.render_invalidation.invalidate();
        self.prepare_visible_trade_profile();
        None
    }

    pub fn rebuild_indicators(
        &mut self,
        exchange: &exchange::adapter::AdapterHandles,
    ) -> Option<iced::Task<Message>> {
        let archive = self.replay_archive_task(exchange);
        let restore = self.restore_cache_task();
        let calendar = self.calendar_footprint_task();
        let fill = self.calendar_fill_task();
        let indicators = if self.cache_restore.is_none() || self.replay.is_some() {
            self.rebuild_indicator_task()
        } else {
            None
        };
        let status = self.data_status_task();
        let depth = self.replay_depth_task();
        let csv = self
            .pending_csv
            .take()
            .map(|snapshot| iced::Task::perform(snapshot.save(), Message::VisibleCsvSaved));
        let tasks: Vec<_> = [
            restore, archive, calendar, fill, indicators, status, depth, csv,
        ]
        .into_iter()
        .flatten()
        .collect();
        (!tasks.is_empty()).then(|| iced::Task::batch(tasks))
    }

    fn calendar_visible_buckets(&self) -> Option<std::ops::Range<usize>> {
        let Basis::Time(timeframe) = self.basis else {
            return None;
        };
        let series = self.data.base_series()?;
        let (left, right) = visible_window(
            std::slice::from_ref(series),
            self.viewport.horizontal_world.offset(),
            timeframe,
            self.visible_points().max(2),
        )?;
        Some(series.time_index_range(left, right.min(UnixMs::now().floor_to(timeframe))))
    }

    fn calendar_footprint_status(&self) -> Option<&'static str> {
        let series = self.data.base_series()?;
        if !calendar_footprint::Market::supported(self.data.base_ticker()) {
            return Some("Historical Footprint unavailable from this market's local recorder");
        }
        if self.calendar_footprint.pending.is_some() {
            return Some("Loading Footprint history from the shared trade cache…");
        }
        let mut has_rows = false;
        let mut missing = false;
        for index in self.calendar_visible_buckets()?.rev() {
            let Some(point) = series.point_at(index) else {
                continue;
            };
            let bucket = point.kline.time;
            let Basis::Time(timeframe) = self.basis else {
                break;
            };
            if bucket >= UnixMs::now().floor_to(timeframe) {
                continue;
            }
            match self
                .calendar_footprint
                .coverage
                .get(&bucket)
                .map(|entry| entry.0)
            {
                Some(calendar_footprint::Coverage::Complete) => has_rows = true,
                Some(calendar_footprint::Coverage::Partial) => {
                    has_rows = true;
                    missing = true;
                }
                Some(calendar_footprint::Coverage::Empty) | None => missing = true,
            }
        }
        match (has_rows, missing) {
            (true, true) => Some("Footprint history · shared cache covers only part of this view"),
            (true, false) => Some("Footprint history · shared trade cache"),
            (false, true) => Some("No recorded Footprint history for this view"),
            _ => None,
        }
    }

    /// Past days the weekly / monthly footprints shown lack, the newest first.
    fn calendar_missing_days(&self) -> Vec<(UnixMs, u64)> {
        let (Some(series), Some(shown)) =
            (self.data.base_series(), self.calendar_visible_buckets())
        else {
            return Vec::new();
        };
        let oldest = crate::trade_recorder::agg::oldest_kept_day(UnixMs::now().as_u64());
        let mut days = self
            .calendar_footprint
            .missing_in(shown.filter_map(|index| Some(series.point_at(index)?.kline.time)));
        // older days would not be kept
        days.retain(|(_, day)| *day >= oldest);
        days
    }

    /// The line under the footprint's status that fetches what is missing.
    fn calendar_fill_view(&self) -> Option<iced::Element<'_, Message>> {
        let Basis::Time(timeframe) = self.basis else {
            return None;
        };
        if !timeframe.is_calendar() || !self.footprint_visible() {
            return None;
        }
        let action = |label: &'static str, message: Message| {
            iced::widget::button(iced::widget::text(label).size(11))
                .style(iced::widget::button::secondary)
                .padding([2, 6])
                .on_press(message)
        };
        let row = if let Some(fill) = &self.calendar_footprint.fill {
            let done = fill.total - fill.days.len();
            let day = fill
                .days
                .front()
                .and_then(|(_, day)| UnixMs::new(*day).format_utc("%-d %b"))
                .unwrap_or_default();
            iced::widget::row![
                iced::widget::text(format!(
                    "Getting {day} from Binance · {} of {} days",
                    done + 1,
                    fill.total
                ))
                .size(11),
                action("Stop", Message::CancelCalendarFill),
            ]
        } else {
            let days = self.calendar_missing_days().len();
            if days == 0 || !crate::connector::fetcher::is_trade_fetch_enabled() {
                return None;
            }
            let label = match self.calendar_footprint.not_published {
                0 => format!("{days} days not complete here"),
                none => format!("{days} days not complete here · {none} not on Binance (yet)"),
            };
            iced::widget::row![
                iced::widget::text(label).size(11),
                action("Get them from Binance", Message::FillCalendarFootprint),
            ]
        };
        Some(row.spacing(6).align_y(iced::Alignment::Center).into())
    }

    fn calendar_fill_task(&mut self) -> Option<iced::Task<Message>> {
        let ticker = self.data.base_ticker();
        let calendar = &self.calendar_footprint;
        // on its own once every candle shown has been read
        if calendar.fill.is_none()
            && !calendar.stopped
            && calendar.pending.is_none()
            && !calendar.missing.is_empty()
            && calendar.tried.len() < calendar_footprint::AUTO_DAYS
            && self.replay.is_none()
            && self.footprint_visible()
            && matches!(self.basis, Basis::Time(timeframe) if timeframe.is_calendar())
            && crate::connector::fetcher::is_trade_fetch_enabled()
        {
            self.calendar_footprint.fill = calendar.fill_unasked(self.calendar_missing_days());
        }
        let fill = self.calendar_footprint.fill.as_mut()?;
        if fill.running {
            return None;
        }
        let (_, day) = *fill.days.front()?;
        fill.running = true;
        let id = fill.id;
        Some(iced::Task::perform(
            crate::connector::fetcher::fill_day(ticker, day),
            move |added| Message::CalendarDayFilled { id, added },
        ))
    }

    fn calendar_footprint_task(&mut self) -> Option<iced::Task<Message>> {
        let Basis::Time(timeframe) = self.basis else {
            return None;
        };
        let ticker = self.data.base_ticker();
        if !timeframe.is_calendar()
            || self.replay.is_some()
            || self.cache_restore.is_some()
            || !self.footprint_visible()
            || self.calendar_footprint.pending.is_some()
            || !calendar_footprint::Market::supported(ticker)
        {
            return None;
        }
        let now = UnixMs::now();
        let oldest = crate::trade_recorder::agg::oldest_kept_day(now.as_u64());
        let series = self.data.base_series()?;
        let day = ticker.exchange().trading_day();
        let (bucket, from, to) = self.calendar_visible_buckets()?.rev().find_map(|index| {
            let bucket = series.point_at(index)?.kline.time;
            let from = timeframe.bucket_open_in(bucket.as_u64(), day);
            let to = timeframe.bucket_open_in(timeframe.next_bucket_start(bucket.as_u64()), day);
            if to <= oldest || to.saturating_add(120_000) > now.as_u64() {
                return None;
            }
            if self
                .calendar_footprint
                .coverage
                .get(&bucket)
                .is_some_and(|&(coverage, read)| {
                    coverage == calendar_footprint::Coverage::Complete
                        || read.elapsed() < std::time::Duration::from_secs(300)
                })
            {
                return None;
            }
            Some((bucket, from, to))
        })?;
        let request = uuid::Uuid::new_v4();
        self.calendar_footprint.pending = Some((request, bucket));
        let market = calendar_footprint::Market::new(ticker);
        Some(iced::Task::perform(
            async move {
                let permit = calendar_footprint::DISK_WORK.acquire().await.ok()?;
                let result = tokio::task::spawn_blocking(move || {
                    calendar_footprint::load(market, bucket, from, to)
                })
                .await
                .ok();
                drop(permit);
                result.map(std::sync::Arc::new)
            },
            move |snapshot| Message::CalendarFootprintLoaded {
                request,
                ticker,
                snapshot,
            },
        ))
    }

    fn data_status_task(&mut self) -> Option<iced::Task<Message>> {
        if !(self.show_data_status || self.replay.is_some())
            || self.data_status_loading
            || self.data_status.is_some()
        {
            return None;
        }
        self.data_status_loading = true;
        let ticker = self.data.base_ticker();
        Some(iced::Task::perform(
            async move {
                tokio::task::spawn_blocking(move || data_status::load(ticker))
                    .await
                    .ok()
            },
            Message::DataStatusLoaded,
        ))
    }

    /// How many indicators the chart has when every one of them is hidden, else 0.
    fn hidden_indicator_count(&self) -> usize {
        let composition = &self.indicators.composition;
        let ids = composition.selected_indicators();
        if ids.iter().any(|id| composition.indicator_shown(*id)) {
            0
        } else {
            ids.len()
        }
    }

    fn rebuild_indicator_task(&mut self) -> Option<iced::Task<Message>> {
        // new higher-time-frame bars (htf.value, order blocks): rebuild with them
        crate::market_series::name_market(&self.data.base_ticker());
        let htf_key = data::htf_key(&self.data.base_ticker());
        // both only grow: their sum changes when either does
        let htf_version = data::htf::version(htf_key) + data::feed::version(htf_key);
        // a rebuild under way may have read the old bars: it finishes first, then runs again (marked
        // now, the change would count as part of the running one and be lost)
        // (until it is marked, the indicators go on with the live bars: a pause delays no alert)
        if htf_version != self.prefetch.htf_version
            && !self.rest.is_due_later(self.rest.calculated)
            && self.indicators.pending_rebuild_job().is_none()
        {
            self.prefetch.htf_version = htf_version;
            self.indicators
                .mark_rebuild_pending(IndicatorRebuildReason::HistoricalDataChanged(
                    data::chart::kline::IndicatorUpdateScope::Full,
                ));
            self.render_invalidation.invalidate();
        }
        if !self.frames_ready() {
            return None;
        }
        if let Some(job_id) = self.indicators.pending_rebuild_job() {
            self.complete_indicator_rebuild(job_id);
        }
        if self.settings_reconfigure_pending {
            return None;
        }

        // (what it shows stays until then)
        if self.rest.is_due_later(self.rest.calculated)
            || (self.rest.background
                && self.rest.wait_turn
                && self.indicators.pending_rebuild_job().is_none())
        {
            return None;
        }

        let trade_data_enabled = self.trade_data_enabled();
        let worker = self.indicators.begin_full_rebuild(
            &self.data,
            &self.fetch,
            trade_data_enabled,
            (self.show_data_status && self.show_data_diagnostics)
                || std::env::var_os("VAYNEX_PROFILE_CHARTS").is_some(),
        )?;
        self.refresh_indicator_presentation();
        self.render_invalidation.invalidate();
        Some(iced::Task::perform(worker, |job_id| {
            Message::IndicatorRebuildCompleted { job_id }
        }))
    }

    /// Whether the bars are ready to be calculated from; if not, some of the work is done now
    /// and the rest in the next frames.
    fn frames_ready(&mut self) -> bool {
        const A_FRAME: std::time::Duration = std::time::Duration::from_millis(3);
        if !self.indicators.needs_rebuild() && self.indicators.pending_rebuild_job().is_none() {
            return true;
        }
        let trades = self.trade_data_enabled();
        self.venue_parts.1.is_empty()
            && self.data.work_out_frames(trades, A_FRAME)
            && self.indicators.make_frames(&self.data, trades, A_FRAME)
    }

    fn complete_indicator_rebuild(&mut self, job_id: u64) {
        let trade_data_enabled = self.trade_data_enabled();
        let pending = self.indicators.pending_rebuild_job();
        let applied =
            self.indicators
                .complete_full_rebuild(&mut self.data, job_id, trade_data_enabled);
        if applied {
            self.rest.calculated = Some(Instant::now());
            self.render_invalidation.invalidate();
        }
        if applied || pending != self.indicators.pending_rebuild_job() {
            self.refresh_indicator_presentation();
        }
    }

    fn request_settings_update(&mut self, policy: UpdatePolicy) {
        match policy {
            UpdatePolicy::Redraw => self.render_invalidation.invalidate(),
            UpdatePolicy::DeferredReconfigure => self.settings_reconfigure_pending = true,
            UpdatePolicy::ImmediateReconfigure => {
                self.settings_reconfigure_pending = true;
                self.flush_settings_update();
                self.render_invalidation.invalidate();
            }
        }
    }

    fn flush_settings_update(&mut self) -> bool {
        if !std::mem::take(&mut self.settings_reconfigure_pending) {
            return false;
        }

        self.data.configure_series_for_basis(self.basis);
        self.reconcile_indicator_layout(false);
        self.sync_tick_drawing_sequence();
        self.prune_stale_indicator_y_ranges();
        self.refresh_indicator_presentation();
        true
    }

    pub fn pane_settings_view(&self) -> InspectorContent<'static, Message> {
        super::settings::kline_cfg_view(
            self.trade_data_enabled(),
            self.options.legend_visibility,
            self.trade_data_setting_lock_reason(),
            self.price_chart_type(),
            self.options.readability,
        )
    }

    pub fn indicator_browser_view<'a>(
        &'a self,
        catalog: &'a manifest::State,
    ) -> iced::Element<'a, Message> {
        self.indicator_browser
            .view(self, catalog)
            .map(Message::IndicatorBrowser)
    }

    /// The side panel shows the Pine Editor (its Pine tab).
    pub fn indicator_browser_is_pine(&self) -> bool {
        self.indicator_browser.is_pine()
    }

    pub fn indicator_browser_open_pine(&mut self) {
        self.indicator_browser.open_pine_import();
    }

    pub fn indicator_browser_go_back(&mut self) -> bool {
        self.indicator_browser.go_back()
    }

    pub fn indicator_browser_title(&self) -> &'static str {
        self.indicator_browser.title()
    }

    pub fn indicator_browser_focus_id(&self) -> iced::widget::Id {
        self.indicator_browser.search_box_id()
    }

    pub fn indicator_kind(&self, id: IndicatorInstanceId) -> Option<IndicatorId> {
        self.indicators.indicator_kind(id)
    }

    pub(super) fn preserve_indicator_browser_state_from(&mut self, source: &Self) {
        self.indicator_browser = source.indicator_browser.clone();
    }

    fn autoscale_plot_width_offset(&self) -> f32 {
        let width = if self.has_settings_target() {
            SETTINGS_SIDEBAR_WIDTH
        } else if self.drawing_sidebar_visible {
            self.drawings.tools.sidebar_width()
        } else {
            return 0.0;
        };
        (width - DrawingTools::compact_sidebar_width()).max(0.0)
    }

    fn has_settings_target(&self) -> bool {
        self.inspector.has_contextual_target()
    }

    pub fn base_ticker_info(&self) -> TickerInfo {
        self.data.base_ticker()
    }

    pub fn series(&self) -> &[KlineSeries] {
        self.data.series()
    }

    pub fn studies(&self) -> impl Iterator<Item = KlineStudy> + Clone + '_ {
        self.studies.active()
    }

    pub fn last_price(&self) -> Option<f64> {
        let base = self.data.base_series()?;
        if matches!(self.basis, Basis::Event(_)) {
            return self
                .options
                .candlestick
                .trade_bar_end_utc
                .is_none()
                .then(|| base.latest_trade_price())
                .flatten()
                .map(|p| p.to_f64());
        }
        base.latest_point().map(|point| point.kline.close.to_f64())
    }

    pub fn is_replaying(&self) -> bool {
        self.replay.is_some()
    }

    pub fn alert_price(&self) -> Option<f64> {
        if self.replay.is_some() {
            self.replay_live_quote.map(|(_, price)| price)
        } else {
            self.last_price()
        }
    }

    fn price_scale(
        &self,
    ) -> Option<(
        data::chart::kline::composition::PanelId,
        data::chart::value::PanelValueScale,
        TickerInfo,
    )> {
        let series = self.data.series().first()?;
        let panel = self.indicators.composition.panels.first()?;
        let scale = data::chart::value::PanelValueScale::new(
            panel.value_precision,
            Some(series.ticker_info),
        );
        Some((panel.id, scale, series.ticker_info))
    }

    /// A price on the chart's tick grid, as the price axis writes it.
    fn format_price(&self, price: f64) -> String {
        let decimals = self
            .price_scale()
            .map_or(2, |(_, _, info)| (-info.min_ticksize.power).max(0) as usize);
        format!("{price:.decimals$}")
    }

    fn primary_log_scale(&self) -> bool {
        let composition = &self.indicators.composition;
        composition
            .primary_panel_id()
            .and_then(|id| composition.panel(id))
            .is_some_and(|panel| panel.preferred_scale == PanelScaleMode::Logarithmic)
    }

    fn format_anchor_price(
        &self,
        anchor: data::chart::kline::drawing::DrawingAnchor,
    ) -> Option<String> {
        let (panel_id, scale, _) = self.price_scale()?;
        (anchor.panel_id == panel_id).then(|| self.format_price(scale.unit_to_value(anchor.y_unit)))
    }

    /// This chart's alert lines: (drawing id, price, on).
    pub fn alert_lines(&self) -> Vec<(u64, f64, bool)> {
        if self.replay.is_some() {
            return Vec::new();
        }
        use data::chart::kline::drawing::DrawingObject;
        let Some((_, scale, _)) = self.price_scale() else {
            return Vec::new();
        };
        self.drawings
            .tools
            .alert_lines()
            .filter_map(|drawing| match drawing.object {
                DrawingObject::HorizontalLine { y_unit, .. } => {
                    Some((drawing.id.0, scale.unit_to_value(y_unit), drawing.alert))
                }
                _ => None,
            })
            .collect()
    }

    /// Alert settings: switch an alert line on / off, or remove it.
    pub fn alert_line_command(&mut self, id: u64, command: AlertLineCommand) {
        let id = data::chart::kline::drawing::DrawingId(id);
        let update = self.drawings.alert_edit(|tools| match command {
            AlertLineCommand::Enable(on) => tools.set_alert(id, on),
            AlertLineCommand::Remove => tools.remove_alert_line(id),
        });
        self.apply_drawing_update(update);
    }

    /// The drawings with their bell on, where they are at the current time (price chart only).
    pub fn drawing_alert_targets(&self) -> Vec<crate::alerts::DrawingTarget> {
        use crate::alerts::{DrawingTarget, Shape};
        use data::chart::kline::drawing::{DrawingAnchor, DrawingObject, DrawingX, PointsKind};
        let Some(series) = self.data.series().first() else {
            return Vec::new();
        };
        let Some(panel) = self.indicators.composition.panels.first() else {
            return Vec::new();
        };
        let now = if self.replay.is_some() {
            self.replay_live_quote.map(|(time, _)| time.as_u64() as f64)
        } else {
            self.last_bar_time()
        };
        let Some(now) = now else {
            return Vec::new();
        };
        let panel_id = panel.id;
        let scale = data::chart::value::PanelValueScale::new(
            panel.value_precision,
            Some(series.ticker_info),
        );
        let price = |a: &DrawingAnchor| scale.unit_to_value(a.y_unit);
        let time = |x: DrawingX| match x {
            DrawingX::Time(t) => Some(t.as_u64() as f64),
            DrawingX::Tick(_) => None,
        };
        // a line through two anchors, at `now`; None before it starts / after it ends
        let line_at =
            |a: &DrawingAnchor, b: &DrawingAnchor, left: bool, right: bool| -> Option<f64> {
                let (ta, tb) = (time(a.x)?, time(b.x)?);
                let (pa, pb) = (price(a), price(b));
                let ((t0, p0), (t1, p1)) = if ta <= tb {
                    ((ta, pa), (tb, pb))
                } else {
                    ((tb, pb), (ta, pa))
                };
                let (left, right) = if ta <= tb {
                    (left, right)
                } else {
                    (right, left)
                };
                if (now > t1 && !right) || (now < t0 && !left) {
                    return None;
                }
                if (t1 - t0).abs() < 1.0 {
                    return Some(p1);
                }
                Some(p0 + (p1 - p0) * (now - t0) / (t1 - t0))
            };
        let mut targets = Vec::new();
        let drawings = self.live_drawings.as_ref().unwrap_or(&self.drawings);
        for drawing in drawings.tools.alert_drawings() {
            let id = drawing.id.0;
            let shape = match &drawing.object {
                DrawingObject::Trendline { start, end } if start.panel_id == panel_id => line_at(
                    start,
                    end,
                    drawing.style.extend_left,
                    drawing.style.extend_right,
                )
                .map(|p| (Shape::Line(p), "trend line")),
                DrawingObject::HorizontalLine {
                    panel_id: on,
                    y_unit,
                    x,
                    ray,
                } if *on == panel_id => {
                    let started = !*ray || time(*x).is_none_or(|t| now >= t);
                    started.then(|| {
                        (
                            Shape::Line(scale.unit_to_value(*y_unit)),
                            if *ray {
                                "horizontal ray"
                            } else {
                                "horizontal line"
                            },
                        )
                    })
                }
                DrawingObject::Box {
                    start,
                    end,
                    extend_right,
                } if start.panel_id == panel_id => {
                    let (a, b) = (price(start), price(end));
                    let ends = time(start.x).zip(time(end.x)).map(|(x0, x1)| x0.max(x1));
                    let live = *extend_right || ends.is_none_or(|t| now <= t);
                    live.then(|| {
                        (
                            Shape::Zone {
                                low: a.min(b),
                                high: a.max(b),
                            },
                            "rectangle",
                        )
                    })
                }
                DrawingObject::Points {
                    kind: PointsKind::ParallelChannel,
                    points,
                    ..
                } if points.len() >= 3 && points[0].panel_id == panel_id => {
                    let base = line_at(
                        &points[0],
                        &points[1],
                        drawing.style.extend_left,
                        drawing.style.extend_right,
                    );
                    let at_third = line_at(&points[0], &points[1], true, true).and_then(|_| {
                        // the base line's price at the third point's time
                        let saved = time(points[2].x)?;
                        let (t0, t1) = (time(points[0].x)?, time(points[1].x)?);
                        let (p0, p1) = (price(&points[0]), price(&points[1]));
                        Some(if (t1 - t0).abs() < 1.0 {
                            p1
                        } else {
                            p0 + (p1 - p0) * (saved - t0) / (t1 - t0)
                        })
                    });
                    base.zip(at_third).map(|(base, base_at_third)| {
                        let other = base + (price(&points[2]) - base_at_third);
                        (
                            Shape::Channel {
                                low: base.min(other),
                                high: base.max(other),
                            },
                            "channel",
                        )
                    })
                }
                _ => None,
            };
            if let Some((shape, name)) = shape {
                let name = if drawing.alert_line { "alert" } else { name };
                // the drawing moved (dragged, edited): its alert re-arms instead of firing
                let revision = {
                    use std::hash::{Hash, Hasher};
                    let mut hasher = std::hash::DefaultHasher::new();
                    format!(
                        "{:?}{}{}",
                        drawing.object, drawing.style.extend_left, drawing.style.extend_right
                    )
                    .hash(&mut hasher);
                    hasher.finish()
                };
                targets.push(DrawingTarget {
                    id,
                    name,
                    shape,
                    revision,
                });
            }
        }
        self.indicator_level_targets(series.point_count(), &mut targets);
        targets
    }

    /// The live level lines of the indicators whose level alert is on (HVN, absorption,
    /// Confluence zones, ADR …): each fires like an alert line when the price crosses it.
    fn indicator_level_targets(
        &self,
        point_count: usize,
        targets: &mut Vec<crate::alerts::DrawingTarget>,
    ) {
        use crate::alerts::{DrawingTarget, Shape};
        use std::hash::{Hash, Hasher};
        if point_count == 0 {
            return;
        }
        let host = self.data.indicator_host();
        for instance in self.indicators.instances.instances() {
            if !instance.style_overrides.level_alerts {
                continue;
            }
            let name = data::chart::kline::indicators::display_name(&instance.kind);
            for segment in host.segment_outputs_for(instance.id, 0..point_count, |_, _| true) {
                let live = segment.end_index + 1 >= point_count;
                let (Some(start), Some(end)) = (segment.start_value, segment.end_value) else {
                    continue;
                };
                if !live || segment.id == "status" || start != end || !end.is_finite() {
                    continue;
                }
                // one alert per level line of this indicator; a level that moves re-arms
                let mut hasher = std::hash::DefaultHasher::new();
                (format!("{:?}", instance.id), &segment.id).hash(&mut hasher);
                let id = hasher.finish() | (1 << 63);
                targets.push(DrawingTarget {
                    id,
                    name,
                    shape: Shape::Line(end),
                    revision: end.to_bits(),
                });
            }
            // live zones (boxes still reaching the last bar) fire when price enters them
            for region in host.region_outputs_for_range(instance.id, None) {
                let live = region.extend_right || region.right_index + 1 >= point_count;
                let (low, high) = (
                    region.lower.min(region.upper),
                    region.lower.max(region.upper),
                );
                if !live || !low.is_finite() || !high.is_finite() || high <= low {
                    continue;
                }
                let mut hasher = std::hash::DefaultHasher::new();
                (format!("{:?}", instance.id), &region.id, region.key).hash(&mut hasher);
                let id = hasher.finish() | (1 << 63);
                let mut revision = std::hash::DefaultHasher::new();
                (low.to_bits(), high.to_bits()).hash(&mut revision);
                targets.push(DrawingTarget {
                    id,
                    name,
                    shape: Shape::Zone { low, high },
                    revision: revision.finish(),
                });
            }
        }
    }

    /// Alerts the chart's Pine scripts raised on the newest closed bar or the open bar
    /// (scripts with their alert checkbox on): (script sources, events).
    pub fn script_alert_events(&self) -> (Vec<u64>, Vec<crate::alerts::ScriptEvent>) {
        use std::hash::{Hash, Hasher};
        let (mut sources, mut events) = (Vec::new(), Vec::new());
        if self.replay.is_some() {
            return (sources, events);
        }
        let Some(series) = self.data.base_series() else {
            return (sources, events);
        };
        let count = series.point_count();
        let (symbol, _) = self.base_ticker().display_symbol_and_type();
        let host = self.data.indicator_host();
        for instance in self.indicators.instances.instances() {
            if !instance.style_overrides.level_alerts {
                continue;
            }
            let mut hasher = std::hash::DefaultHasher::new();
            (
                "script",
                format!("{:?}", instance.id),
                symbol.as_str(),
                // a copied tab on another time frame is a script of its own
                format!("{:?}", self.basis),
            )
                .hash(&mut hasher);
            let source = hasher.finish();
            sources.push(source);
            let name = data::chart::kline::indicators::display_name(&instance.kind);
            for (index, closed, alert) in host.alert_outputs_for(instance.id) {
                if index + 2 < count || (alert.close_only && !closed) {
                    continue;
                }
                let Some(point) = series.point_at(index) else {
                    continue;
                };
                let bar_time = point.kline.time.as_u64();
                let mut hasher = std::hash::DefaultHasher::new();
                (source, &alert.id, bar_time).hash(&mut hasher);
                let message = if alert.message.is_empty() {
                    "alert".to_owned()
                } else {
                    alert.message
                };
                events.push(crate::alerts::ScriptEvent {
                    source,
                    key: hasher.finish(),
                    text: format!("{symbol} · {name}: {message}"),
                });
            }
        }
        (sources, events)
    }

    fn last_bar_time(&self) -> Option<f64> {
        let point = self.data.base_series()?.latest_point()?;
        // lines are measured now (never before the live bar opened)
        let open = point.kline.time.as_u64() as f64;
        let now = exchange::clock::now_ms() as f64;
        Some(now.max(open))
    }

    pub fn base_ticker(&self) -> exchange::Ticker {
        self.data.base_ticker().ticker
    }

    pub fn oi_zones_enabled(&self) -> bool {
        crate::oi_zones::enabled()
    }

    fn oi_walls(&self) -> Option<std::sync::Arc<crate::oi_zones::Walls>> {
        // the options indicators (Expected Move, GEX Profile) read the same data
        let options_indicator = self
            .indicators
            .instances
            .instances()
            .iter()
            .any(|instance| {
                crate::widget::chart::kline::options_em::IDS.contains(&instance.kind.as_str())
            });
        if !crate::oi_zones::enabled() && !options_indicator {
            return None;
        }
        use exchange::adapter::convert;
        let ticker_info = self.data.base_ticker();
        let ticker = ticker_info.ticker;
        let walls = crate::oi_zones::for_ticker(&ticker).unwrap_or_else(|| {
            let (symbol, _) = ticker.display_symbol_and_type();
            crate::oi_zones::unavailable(&symbol)
        });
        let mut moved = if let Some(replay) = &self.replay {
            let historical = replay.current().and_then(|bar| {
                let at = bar.time.as_u64() / 1000;
                if walls.asset != crate::oi_zones::Asset::Gold && walls.available_at(at as f64) {
                    Some(walls.clone())
                } else {
                    None
                }
            });
            historical
                .as_deref()
                .cloned()
                .unwrap_or_else(|| crate::oi_zones::Walls::replay_unavailable(walls.asset))
        } else {
            (*walls).clone()
        };
        // the OI Zones settings travel with the walls, so a change redraws the chart
        moved.view = crate::oi_zones::view();
        if moved.asset == crate::oi_zones::Asset::Nasdaq {
            moved.view.strike_min_pct = moved.view.us100_strike_min_pct;
        } else if moved.is_cme() {
            moved.view.strike_min_pct = moved.view.cme_strike_min_pct;
        }
        moved.zones_on = crate::oi_zones::enabled();
        if moved.binance_gold() {
            return Some(std::sync::Arc::new(moved.project_binance_gold(
                convert::option_strike_projection(&ticker_info),
            )));
        }
        let premium = if convert::is_gold_source(&ticker) {
            -convert::price_offset(&ticker_info)
        } else {
            crate::oi_zones::premium(&ticker.to_string())
        };
        if moved.asset == crate::oi_zones::Asset::Gold && premium != 0.0 {
            moved.shift_price_levels(premium);
        }
        Some(std::sync::Arc::new(moved))
    }

    /// The footprint's mode while the footprint shows (the top bar's picker).
    pub fn footprint_mode(&self) -> Option<data::chart::kline::FootprintMode> {
        self.options
            .footprint
            .visible
            .then_some(self.options.footprint.mode)
    }

    pub fn footprint_visible(&self) -> bool {
        self.options.footprint.visible
    }

    pub fn price_chart_type(&self) -> data::chart::kline::PriceChartType {
        data::chart::kline::PriceChartType::for_display(
            self.options.candlestick.price_chart_type,
            self.indicators.primary_mark().unwrap_or(MarkKind::Candle),
            self.basis,
        )
    }

    pub fn basis(&self) -> Basis {
        self.basis
    }

    /// Whether an indicator of this kind is on the chart.
    pub fn has_indicator_kind(&self, id: &str) -> bool {
        self.indicators
            .instances
            .instances()
            .iter()
            .any(|instance| instance.kind.as_str() == id)
    }

    pub fn selected_indicators(&self) -> Vec<IndicatorInstanceId> {
        self.indicators.selected_indicators()
    }

    /// Whether the chart's tab is in the background (`Rest`).
    pub fn set_in_background(&mut self, background: bool, wait_turn: bool) {
        self.rest.background = background;
        self.rest.wait_turn = wait_turn;
        self.rest.alerts = background && self.has_indicator_alerts();
    }

    fn has_indicator_alerts(&self) -> bool {
        self.indicators
            .instances
            .instances()
            .iter()
            .any(|instance| instance.style_overrides.level_alerts)
    }

    /// Whether anything on this chart can raise an alert.
    pub fn has_alerts(&self) -> bool {
        self.has_indicator_alerts() || self.drawings.tools.alert_drawings().next().is_some()
    }

    pub fn last_maintenance_at(&self) -> Instant {
        self.last_maintenance_at
    }

    pub fn tick_multiplier(&self) -> TickMultiplier {
        self.data.tick_multiplier()
    }

    fn contextual_settings_sidebar(
        &self,
        theme_accents: ThemeAccents,
    ) -> Option<iced::Element<'_, Message>> {
        let title = self
            .inspector
            .contextual_title(self.settings_view_context())?;

        let back = iced::widget::button(style::icon_text(style::Icon::Return, 14))
            .on_press(Message::CloseContextualSettings)
            .style(|theme, status| style::button::transparent(theme, status, false));

        let header = iced::widget::row![
            crate::widget::text::section(title)
                .wrapping(iced::widget::text::Wrapping::Word)
                .width(iced::Length::Fill),
            back,
        ]
        .align_y(iced::Alignment::Center)
        .spacing(8);

        let active = self.inspector.settings_tab();
        let tabs: iced::Element<'_, Message> = match active {
            Some(active) => settings_tabs(active, self.price_chart_type()),
            None => iced::widget::Space::new().into(),
        };
        Some(
            iced::widget::container(iced::widget::column![
                header,
                tabs,
                iced::widget::rule::horizontal(1.0).style(style::split_ruler),
                iced::widget::responsive(move |size| {
                    let Some((tab, body)) = self
                        .inspector
                        .contextual_content(self.settings_view_context(), theme_accents)
                    else {
                        return iced::widget::column![].into();
                    };
                    let footer = self
                        .inspector
                        .footer_view(self.settings_view_context(), tab);
                    let footer_height = footer.as_ref().map_or(0.0, |(height, _)| *height);
                    let mut content = iced::widget::column![InspectorBody::view(
                        body,
                        (size.height - footer_height).max(0.0),
                    )];
                    if let Some((height, footer)) = footer {
                        content = content.push(InspectorFooter::view(footer, height));
                    }
                    content.into()
                }),
            ])
            .width(SETTINGS_SIDEBAR_WIDTH)
            .height(iced::Length::Fill)
            .padding([4, 8])
            .style(style::chart_sidebar_container)
            .into(),
        )
    }

    fn can_handle_escape(&self) -> bool {
        self.has_settings_target()
            || self.inspector.is_confirming_reset()
            || self.drawings.tools.can_handle_escape()
    }

    fn change_settings_target(&mut self, change: impl FnOnce(&mut InspectorState)) {
        self.flush_settings_update();
        change(&mut self.inspector);
        self.render_invalidation.invalidate();
    }

    fn close_contextual_settings(&mut self) -> bool {
        if !self.has_settings_target() {
            return false;
        }
        self.change_settings_target(InspectorState::close_contextual_settings);
        true
    }

    pub fn go_back(&mut self) -> bool {
        self.inspector.dismiss_reset_confirmation() || self.close_contextual_settings()
    }

    pub fn left_sidebar_visible(&self) -> bool {
        self.has_settings_target() || self.drawing_sidebar_visible
    }

    fn remove_ticker(&mut self, ticker_info: TickerInfo) -> bool {
        if ticker_info == self.data.base_ticker() || !self.data.remove_ticker(ticker_info) {
            return false;
        }

        let was_multi_source = self.indicators.composition.primary_uses_multi_source();
        self.fetch.remove_ticker(ticker_info);
        let selected_tickers = self.data.selected_tickers();
        self.indicators
            .composition
            .sync_comparison_sources(self.data.base_ticker(), &selected_tickers);
        if was_multi_source
            && !self.indicators.composition.primary_uses_multi_source()
            && self
                .indicators
                .composition
                .restore_primary_scale_after_comparisons()
        {
            self.viewport.primary.reset();
        }

        self.indicators.mark_for_candle_ticker(
            &self.data,
            ticker_info,
            IndicatorRebuildReason::IndicatorStructureChanged,
        );
        true
    }

    fn indicator_presentation_context(&self) -> IndicatorPresentationContext {
        self.indicators.presentation_context()
    }

    fn indicator_history_requirement(
        &self,
        active_indicators: &[IndicatorInstanceId],
        visible_points: u64,
    ) -> persisted::IndicatorHistoryRequirement {
        let reference_time = match self.basis {
            Basis::Time(timeframe) => visible_window(
                self.data.series(),
                self.viewport.horizontal_world.offset(),
                timeframe,
                visible_points,
            )
            .map(|(start, _)| start)
            .unwrap_or_else(UnixMs::now),
            Basis::Tick(_) | Basis::Event(_) => UnixMs::now(),
        };
        self.indicators
            .history_requirement(active_indicators, self.basis, reference_time)
    }

    fn recalculate_indicators(&mut self) -> bool {
        let trade_data_enabled = self.trade_data_enabled();
        let changed = self
            .indicators
            .recalculate(&mut self.data, &self.fetch, trade_data_enabled);
        if changed {
            self.refresh_indicator_presentation();
            self.render_invalidation.invalidate();
        }
        changed
    }

    fn preview_clean_indicators(&mut self) -> bool {
        let trade_data_enabled = self.trade_data_enabled();
        let changed = self
            .indicators
            .preview_clean(&mut self.data, trade_data_enabled);
        if changed {
            self.refresh_indicator_presentation();
            self.render_invalidation.invalidate();
        }
        changed
    }

    fn reconcile_indicator_layout(&mut self, rebuild_all: bool) {
        let selected_tickers = self.data.selected_tickers();
        self.indicators
            .composition
            .sync_comparison_sources(self.data.base_ticker(), &selected_tickers);
        let _ = self.indicators.reconcile_attached_indicator_placements();
        let active_indicators = self.indicators.selected_indicators();
        self.configure_indicator_runtimes(&active_indicators, rebuild_all);
        self.studies
            .configure_caches(self.basis, &mut self.data, &mut self.fetch);
    }

    fn configure_indicator_runtimes(
        &mut self,
        active_indicators: &[IndicatorInstanceId],
        rebuild_all: bool,
    ) {
        let changed_indicator_ids = self
            .data
            .configure_indicators(&self.indicators.instances, active_indicators);
        self.indicators.retain_dirty_for(active_indicators);
        if rebuild_all {
            self.indicators
                .mark_rebuild_pending(IndicatorRebuildReason::IndicatorStructureChanged);
        }
        for id in changed_indicator_ids {
            let reason = self
                .indicators
                .rebuild_reason(id)
                .unwrap_or(IndicatorRebuildReason::IndicatorStructureChanged);
            self.indicators
                .mark_with_dependents(&self.data, &[id], reason);
        }
    }

    fn refresh_indicator_presentation(&mut self) {
        let trade_data_enabled = self.trade_data_enabled();
        self.indicators
            .refresh_presentation(&self.data, self.basis, trade_data_enabled);
    }

    fn reconcile_settings_target(&mut self) {
        let was_open = self.has_settings_target();
        self.with_settings_context(|inspector, context| {
            inspector.reconcile_missing_target(context)
        });
        if was_open && !self.has_settings_target() {
            self.flush_settings_update();
            self.render_invalidation.invalidate();
        }
    }

    fn settings_view_context(&self) -> SettingsContext<'_> {
        SettingsContext {
            basis: self.basis,
            options: &self.options,
            data: &self.data,
            indicators: &self.indicators,
            studies: &self.studies,
            trade_data_enabled: self.trade_data_enabled(),
        }
    }

    fn with_settings_context<R>(
        &mut self,
        update: impl for<'a> FnOnce(&mut InspectorState, &SettingsContext<'a>) -> R,
    ) -> R {
        let trade_data_enabled = self.trade_data_enabled();
        let context = SettingsContext::new(
            self.basis,
            &self.options,
            &self.data,
            &self.indicators,
            &self.studies,
            trade_data_enabled,
        );
        update(&mut self.inspector, &context)
    }

    pub fn handle_escape(&mut self) -> bool {
        if self.go_back() {
            return true;
        }

        let update = self.drawings.handle_escape();
        if matches!(update, DrawingUpdate::None) {
            return false;
        }

        self.apply_drawing_update(update);
        true
    }

    fn reconcile_data_requirements(&mut self, previous: DataRequirements) {
        let current = self.data_requirements();
        if previous.trades != current.trades {
            self.indicators.mark_for_inputs(
                &self.data,
                &[
                    IndicatorInputSource::Trades,
                    IndicatorInputSource::DirectionalVolume,
                ],
                IndicatorRebuildReason::TradeDataModeChanged,
            );
        }
        if previous.trades && !current.trades {
            self.fetch.clear_pending_trade_requests();
        }
        if !current.open_interest {
            self.fetch.clear_open_interest_requests();
        }
    }

    fn sync_tick_drawing_sequence(&mut self) {
        let sequence_id = if self.basis.is_time() {
            None
        } else {
            self.data
                .base_series()
                .map(|series| series.trade_sequence_id())
        };
        if self.drawings.tools.sync_tick_sequence(sequence_id) {
            self.drawings.clear_history();
        }
    }

    pub(super) fn redraw_data_if_due(&mut self, now: Instant) {
        self.restore_cache_batch(now);
        self.flush_disk_cache_if_due(now);
        let revision = self.render_invalidation.revision();
        self.render_invalidation.flush_data_redraw_if_due(now);
        if self.render_invalidation.revision() != revision {
            self.prepare_visible_trade_profile();
        }
    }

    fn prepare_visible_trade_profile(&mut self) {
        if !self.studies.active().any(|study| {
            study.visible()
                && study.source() == data::chart::kline::StudyDataSource::Trades
                && study.volume_profile_schedule()
                    == Some(data::chart::kline::VolumeProfileSchedule::VisibleRange)
        }) {
            return;
        }
        let (Basis::Time(_), Some(width)) = (self.basis, self.viewport.plot_width) else {
            return;
        };
        let Some(axis) = XAxis::for_series(self.basis, self.data.series()) else {
            return;
        };
        let Some(data_bounds) = axis.data_bounds(self.data.series()) else {
            return;
        };
        let (left, right, _) = axis.visible_window(
            data_bounds,
            self.indicators.instances.max_positive_output_offset(),
            self.viewport.horizontal_world,
            width,
        );
        if let (Some(earliest), Some(latest)) =
            (axis.time_from_unit(left), axis.time_from_unit(right))
        {
            self.data.prepare_trade_price_distribution(earliest, latest);
        }
    }

    /// The stream came back after a drop: the last bars are fetched again, so the ones built
    /// from a broken stream (or missed while it was down) are put right.
    pub fn on_reconnected(&mut self) {
        if self.replay.is_some() {
            return;
        }
        let Basis::Time(timeframe) = self.basis else {
            return;
        };
        if let Some(latest) = self
            .data
            .base_series()
            .and_then(|s| s.latest_point())
            .map(|p| p.kline.time)
        {
            self.cache_topup = Some(cache_reconcile_start(
                self.data.base_ticker(),
                timeframe,
                latest,
            ));
        }
    }

    pub fn on_stream_disconnected(&mut self, stream: &StreamKind) {
        if stream.ticker_info() != self.data.base_ticker() {
            return;
        }
        match stream {
            StreamKind::Kline { timeframe, .. } if self.basis == Basis::Time(*timeframe) => {
                self.data_live.candle_disconnected = true;
            }
            StreamKind::Trades { .. } => {
                self.data_live.trades_disconnected = true;
                if self.trade_hole.is_none()
                    && self.replay.is_none()
                    && self.basis.is_time()
                    && let Some(last) = self.data_live.trade_at
                {
                    self.trade_hole = Some(TradeReconnectGap {
                        last,
                        last_id: self.data_live.trade_id,
                        first_after: None,
                    });
                }
            }
            _ => {}
        }
    }

    fn data_diagnostics(&self) -> String {
        use data::chart::kline::indicators::display_name;
        let mut details = self.data_live.description(self.replay.is_some());
        let mut times: Vec<_> = self
            .data
            .indicator_host()
            .rebuild_times()
            .filter_map(|(id, time)| {
                self.indicators
                    .indicator(id)
                    .map(|indicator| (display_name(&indicator.kind), time))
            })
            .collect();
        times.sort_unstable_by_key(|&(_, time)| std::cmp::Reverse(time));
        if self.indicators.pending_rebuild_job().is_some() {
            details.push_str("\nIndicators: calculating…");
        }
        if times.is_empty() {
            details.push_str("\nIndicator timings appear after the next rebuild.");
        } else {
            details.push_str("\nSlowest measured indicator calculations");
            for (name, time) in times.into_iter().take(3) {
                details.push_str(&format!("\n{name}: {:.1} ms", time.as_secs_f64() * 1000.0));
            }
        }
        details
    }

    /// The trades missed while the stream was down, once the first live trade after it came:
    /// (after the last trade before the drop, before the first one after it).
    fn trade_hole_range(&self) -> Option<(UnixMs, UnixMs)> {
        self.trade_hole?.range()
    }

    /// Test hook: the last bars' footprint volume against the bar volume (log).
    pub fn debug_footprint_check(&self) {
        let Some(series) = self.data.base_series() else {
            return;
        };
        let data::chart::kline::series::KlineSeriesPoints::Time(points) = series.points() else {
            return;
        };
        let points: Vec<_> = points.collect();
        for (_, point) in points.iter().rev().take(8).rev() {
            let footprint: f64 = point
                .footprint
                .trades
                .values()
                .map(|g| g.buy_qty.to_f64() + g.sell_qty.to_f64())
                .sum();
            let volume = point.kline.volume.total().to_f64();
            log::info!(
                "debug drop check {} bar {}: footprint {footprint:.3} / bar volume {volume:.3} ({:.1}%)",
                self.data.base_ticker().ticker,
                point.kline.time.as_u64(),
                if volume > 0.0 {
                    footprint / volume * 100.0
                } else {
                    0.0
                }
            );
        }
    }

    /// The Candles / Footprint settings pages, closed (the app settings opened).
    pub fn close_settings_pages(&mut self) {
        self.close_contextual_settings();
    }

    /// A Pine script saved again: its instances on this chart are put back so they run the new
    /// version. Returns whether it is on the chart.
    fn reload_pine_instances(
        &mut self,
        indicator: &data::chart::kline::IndicatorId,
        saved_again: bool,
    ) -> bool {
        let instances: Vec<_> = self
            .indicators
            .composition
            .selected_indicators()
            .into_iter()
            .filter(|id| self.indicator_kind(*id).as_ref() == Some(indicator))
            .collect();
        if instances.is_empty() {
            return false;
        }
        if saved_again {
            for id in instances {
                let _ = self.apply_command(ChartCommand::RemoveIndicator(id));
            }
            let _ = self.apply_command(ChartCommand::AddIndicator(indicator.clone()));
        }
        true
    }

    /// A Pine script was deleted (here or on another chart): its instances leave this chart.
    fn drop_deleted_scripts(&mut self) {
        let removed = data::chart::kline::indicators::removed_scripts();
        if removed == self.removed_scripts {
            return;
        }
        self.removed_scripts = removed;
        let gone: Vec<_> = self
            .indicators
            .composition
            .selected_indicators()
            .into_iter()
            .filter(|id| {
                self.indicator_kind(*id)
                    .is_some_and(|kind| kind.as_str().starts_with("pine.") && !kind.is_registered())
            })
            .collect();
        for id in gone {
            let _ = self.apply_command(ChartCommand::RemoveIndicator(id));
        }
    }

    /// Every loaded bar of the base series, oldest first.
    fn loaded_klines(&self) -> Vec<exchange::Kline> {
        match self.data.base_series().map(|s| s.points()) {
            Some(data::chart::kline::series::KlineSeriesPoints::Time(points)) => {
                points.map(|(_, p)| p.kline).collect()
            }
            _ => Vec::new(),
        }
    }

    /// The chart shows `bars` only (indicators rebuilt on them).
    fn replay_show(&mut self, bars: &[exchange::Kline]) {
        let Basis::Time(timeframe) = self.basis else {
            return;
        };
        let ticker_info = self.data.base_ticker();
        let open_interest = self
            .data
            .base_series()
            .and_then(KlineSeries::open_interest)
            .cloned();
        self.data.reset_for_basis(self.basis, false);
        self.indicators
            .mark_rebuild_pending_keep_output(IndicatorRebuildReason::BasisChanged);
        self.replay_feeding = true;
        self.apply_data(DataUpdate::HistoricalKlines {
            req_id: None,
            timeframe,
            ticker_info,
            klines: bars,
            is_batches_done: true,
            has_data: !bars.is_empty(),
        });
        self.replay_feeding = false;
        // open interest is read as of each bar's time: what the chart held stays usable
        if let Some(series) = open_interest {
            self.data.insert_historical_open_interest(
                ticker_info,
                &series,
                &self.indicators.instances,
            );
        }
        // the footprint of the bars shown, from the first trade again
        if let Some(replay) = self.replay.as_mut() {
            replay.trade_next = 0;
            replay.clear_execution_status();
        }
        if let Some(last) = bars.last() {
            let mut end = self.replay_bar_end(timeframe, last.time);
            // a bar known only up to the replay clock: no trade after it
            if let Some(forming) = self.replay.as_ref().and_then(|r| r.forming)
                && forming.shown.time == last.time
            {
                end = end.min(forming.clock);
            }
            if let Some(replay) = self.replay.as_mut() {
                replay.update_book(end);
            }
            self.replay_feed_trades(end, false);
        }
        self.render_invalidation.invalidate();
    }

    /// The replay's trades up to `until` (ms, exclusive) into the chart's footprint.
    fn replay_bar_end(&self, timeframe: exchange::Timeframe, key: UnixMs) -> u64 {
        timeframe.bucket_open_in(
            timeframe.next_bucket_start(key.as_u64()),
            self.data.base_ticker().exchange().trading_day(),
        )
    }

    fn replay_feed_trades(&mut self, until: u64, incremental: bool) {
        let Some(replay) = self.replay.as_mut() else {
            return;
        };
        let start = replay.trade_next;
        let end = start + replay.trades[start..].partition_point(|t| t.time.as_u64() < until);
        if end == start {
            return;
        }
        replay.trade_next = end;
        let trades = std::mem::take(&mut replay.trades);
        let chunk = &trades[start..end];
        let ticker_info = self.data.base_ticker();
        self.replay_feeding = true;
        if incremental {
            self.apply_data(DataUpdate::LiveTrades {
                ticker_info: &ticker_info,
                trades: chunk,
            });
        } else {
            self.apply_data(DataUpdate::HistoricalTrades {
                ticker_info,
                trades: chunk,
                is_batches_done: true,
                req_id: None,
            });
        }
        self.replay_feeding = false;
        self.replay
            .as_mut()
            .expect("replay feeds its own trades")
            .trades = trades;
    }

    /// Starts Bar Replay at the bar at `at` (else a random bar in the loaded history).
    fn replay_start(&mut self, at: Option<UnixMs>) {
        if !self.basis.is_time() {
            return;
        }
        let (full, trades) = match self.replay.take() {
            Some(previous) => (
                previous.full,
                if previous.archive_managed {
                    Vec::new()
                } else {
                    previous.trades
                },
            ),
            None => {
                // the footprint's trades, by time (backfills arrive out of order)
                const MAX_TRADES: usize = 30_000_000;
                let mut trades: Vec<exchange::Trade> = match self.data.base_series() {
                    Some(series) if series.raw_trades().len() <= MAX_TRADES => {
                        series.raw_trades().iter().collect()
                    }
                    _ => Vec::new(),
                };
                trades.sort_by_key(|t| t.time);
                (self.loaded_klines(), trades)
            }
        };
        if full.len() < 30 {
            return;
        }
        let pos = match at {
            Some(t) => full
                .iter()
                .position(|k| k.time >= t)
                .unwrap_or(full.len() - 1),
            None => {
                let (lo, hi) = (
                    full.len() / 5,
                    full.len().saturating_sub(20).max(full.len() / 5 + 1),
                );
                let seed = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(7, |d| d.subsec_nanos() as usize);
                lo + seed % (hi - lo)
            }
        }
        .max(replay::WARMUP_BARS)
        .min(full.len() - 1);
        self.replay_begin(full, trades, pos);
    }

    fn replay_begin(
        &mut self,
        full: Vec<exchange::Kline>,
        trades: Vec<exchange::Trade>,
        pos: usize,
    ) {
        if self.live_drawings.is_none() {
            self.live_drawings = Some(std::mem::take(&mut self.drawings));
            self.drawings.tools.set_basis(self.basis);
        }
        let shown = full[..=pos].to_vec();
        let contract = replay::lot_units(&self.data.base_ticker().ticker.to_string());
        let mut replay = replay::Replay::new(full, pos, contract);
        replay.label = format!("{} {}", self.data.base_ticker().ticker, self.basis);
        replay.market = Some(self.data.base_ticker().exchange().to_string());
        let source = exchange::adapter::aggtrades::source_info(self.data.base_ticker()).ticker;
        replay.archive_managed = matches!(self.basis, Basis::Time(tf) if tf <= exchange::Timeframe::D1)
            && crate::trade_recorder::agg::covers(source.exchange);
        replay.trades = trades;
        replay.full_tf = match self.basis {
            Basis::Time(timeframe) => Some(timeframe),
            _ => None,
        };
        replay.warmup_bars = pos.min(replay::WARMUP_BARS);
        if let Some(prefs) = self
            .replay
            .as_ref()
            .filter(|r| !r.follower)
            .map(replay::Replay::choices)
            .or_else(|| self.replay_prefs.clone())
        {
            replay.apply_choices(prefs);
        }
        if exchange::adapter::convert::is_gold(&self.data.base_ticker().ticker) {
            replay.calendar_first_year = 2003;
        }
        self.replay = Some(replay);
        // Live requests are discarded during Replay. Their pending inputs must not block studies.
        self.fetch.reset_for_basis_change();
        self.replay_show(&shown);
    }

    fn replay_archive_task(
        &mut self,
        exchange: &exchange::adapter::AdapterHandles,
    ) -> Option<iced::Task<Message>> {
        let ticker_info = self.data.base_ticker();
        let source = exchange::adapter::aggtrades::source_info(ticker_info).ticker;
        if !crate::trade_recorder::agg::covers(source.exchange) {
            return None;
        }
        let replay = self
            .replay
            .as_mut()
            .filter(|replay| replay.archive_managed)?;
        let Basis::Time(timeframe) = self.basis else {
            return None;
        };
        if replay.retime_clock.is_some() {
            return None;
        }
        let at = match replay.forming {
            // the rest of a bar known only up to the replay clock
            Some(forming) => forming.clock,
            None => replay
                .full
                .get(replay.pos + 1)
                .or_else(|| replay.current())?
                .time
                .as_u64(),
        };
        const HOUR: u64 = 3_600_000;
        const DAY: u64 = 24 * HOUR;
        let today = exchange::clock::now_ms() / DAY * DAY;
        let width = if at >= today {
            match timeframe {
                exchange::Timeframe::M1 | exchange::Timeframe::M5 => HOUR / 12,
                exchange::Timeframe::M3 | exchange::Timeframe::M15 => HOUR / 4,
                exchange::Timeframe::M30 => HOUR / 2,
                _ => HOUR,
            }
        } else {
            HOUR
        };
        let focus = at / width * width;
        let first_bar = replay.full.first()?.time.as_u64();
        let window = if timeframe >= exchange::Timeframe::H1 {
            let end = timeframe.bucket_open_in(
                timeframe.next_bucket_start(at),
                ticker_info.exchange().trading_day(),
            );
            (at.saturating_sub(60_000), end.saturating_add(60_000))
        } else {
            // Boundary trades prove coverage of the first and last candles of the hour.
            (
                focus
                    .saturating_sub(if at >= today { 0 } else { HOUR })
                    .max(first_bar)
                    .saturating_sub(60_000),
                focus.saturating_add(width + 60_000),
            )
        };
        if replay.archive_pending || replay.archive_window == Some(window) {
            return None;
        }
        replay.archive_window = Some(window);
        replay.archive_pending = true;
        let session = replay.archive_session;
        let work = crate::connector::fetcher::replay_footprint_trades(
            exchange.clone(),
            ticker_info,
            window,
            at,
            timeframe >= exchange::Timeframe::H1,
        );
        Some(iced::Task::perform(work, move |batch| {
            Message::ReplayArchiveLoaded {
                session,
                window,
                trades: std::sync::Arc::new(batch.trades),
                contiguous_spans: batch.contiguous_spans,
                over_budget: batch.over_budget,
            }
        }))
    }

    fn replay_depth_task(&mut self) -> Option<iced::Task<Message>> {
        let ticker = self.data.base_ticker();
        let replay = self.replay.as_mut()?;
        if replay.depth_requested {
            return None;
        }
        replay.depth_requested = true;
        let session = replay.archive_session;
        Some(iced::Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    crate::screen::dashboard::recorder::replay_depth(ticker)
                })
                .await
                .unwrap_or_default()
                .into()
            },
            move |history| Message::ReplayDepthLoaded { session, history },
        ))
    }

    fn replay_go_to(&mut self, at: UnixMs, typed: String) -> Option<FetchSpec> {
        let Basis::Time(timeframe) = self.basis else {
            return None;
        };
        let now = UnixMs::now();
        let r = self.replay.as_mut()?;
        r.date_text = typed.clone();
        if at > now {
            r.set_note("Choose a date or time in the past (UTC).");
            return None;
        }
        let (target, end) = replay::history_target(at, timeframe);
        let (target, end) = if r.resume_session.is_some() {
            (at, UnixMs::new(at.as_u64().saturating_add(1)))
        } else {
            (target, end)
        };
        let in_loaded_window = r
            .full
            .first()
            .zip(r.full.last())
            .is_some_and(|(first, last)| first.time <= target && target <= last.time);
        if in_loaded_window && let Some(pos) = replay::history_position(&r.full, target, end) {
            let previous = self.replay.take()?;
            let trades = if previous.archive_managed {
                Vec::new()
            } else {
                previous.trades
            };
            self.replay_begin(previous.full, trades, pos);
            if let Some(r) = self.replay.as_mut() {
                r.verified_ticks_only = previous.verified_ticks_only;
                r.date_text = typed;
                if let Some(session) = previous.resume_session {
                    r.restore_session(session);
                }
            }
            return None;
        }

        let id = uuid::Uuid::new_v4();
        let ticker_info = self.data.base_ticker();
        let bucket = target.floor_to(timeframe);
        let (before, after) = match timeframe {
            exchange::Timeframe::MN1 | exchange::Timeframe::W1 => (24, 24),
            _ => (120, 300),
        };
        let from = bucket.offset_by_timeframe(timeframe, -before);
        let to = bucket.offset_by_timeframe(timeframe, after).max(end);
        let cached: Vec<_> = crate::kline_cache::load(&ticker_info, timeframe)
            .unwrap_or_default()
            .into_iter()
            .filter(|bar| from <= bar.time)
            .collect();
        if let Some(pos) = replay::history_position(&cached, target, end) {
            let strict = r.verified_ticks_only;
            let resume = r.resume_session.take();
            self.replay_begin(cached, Vec::new(), pos);
            if let Some(r) = self.replay.as_mut() {
                r.verified_ticks_only = strict;
                r.date_text = typed;
                r.set_note("Historical candles loaded from the local cache.");
                if let Some(session) = resume {
                    r.restore_session(session);
                }
            }
            return None;
        }
        r.begin_history_request(replay::HistoryRequest {
            interval: None,
            id,
            target,
            end,
            bars: cached.into_iter().take_while(|bar| bar.time < to).collect(),
            handle: None,
        });
        self.render_invalidation.invalidate();
        Some(FetchSpec::from((
            id,
            data::chart::kline::FetchRange::ProfileKline {
                from,
                to,
                timeframe,
            },
            Some(exchange::adapter::StreamKind::Kline {
                ticker_info,
                timeframe,
            }),
        )))
    }

    fn apply_replay_history(&mut self, update: &DataUpdate<'_>) {
        let DataUpdate::HistoricalKlines {
            req_id: Some(id),
            timeframe,
            ticker_info,
            klines,
            is_batches_done,
            ..
        } = update
        else {
            return;
        };
        if self.data.base_ticker() == *ticker_info
            && let Some(r) = self.replay.as_mut()
            && let Some(request) = r
                .history_request
                .as_mut()
                .filter(|request| request.id == *id && request.interval == Some(*timeframe))
        {
            request.bars.extend_from_slice(klines);
            if *is_batches_done && let Some(mut request) = r.history_request.take() {
                request.bars.sort_by_key(|bar| bar.time);
                request.bars.dedup_by_key(|bar| bar.time);
                let loaded = request.bars.len();
                r.add_fine_bars(*timeframe, request.bars);
                r.set_note(&if loaded == 0 {
                    format!("No {timeframe} candles returned: Next moves whole bars.")
                } else {
                    format!("{timeframe} candles loaded: Next moves {timeframe} at a time.")
                });
                if loaded == 0 {
                    r.interval = None;
                }
                self.render_invalidation.invalidate();
            }
            return;
        }
        if self.basis != Basis::Time(*timeframe) || self.data.base_ticker() != *ticker_info {
            return;
        }
        let Some(r) = self.replay.as_mut() else {
            return;
        };
        let Some(request) = r
            .history_request
            .as_mut()
            .filter(|request| request.id == *id)
        else {
            return;
        };
        request.bars.extend_from_slice(klines);
        if !is_batches_done {
            return;
        }
        let Some(mut request) = r.history_request.take() else {
            return;
        };
        request.bars.sort_by_key(|bar| bar.time);
        request.bars.dedup_by_key(|bar| bar.time);
        if let Some(clock) = r.retime_clock {
            if !self.replay_rebase(*timeframe, request.bars, clock, true)
                && let Some(r) = self.replay.as_mut()
            {
                r.set_note(
                    "No candles of this time frame reach the replay time. Switch back to the earlier time frame to go on.",
                );
            }
            self.render_invalidation.invalidate();
            return;
        }
        if let Some(pos) = replay::history_position(&request.bars, request.target, request.end) {
            let strict = r.verified_ticks_only;
            let typed = r.date_text.clone();
            let resume = r.resume_session.take();
            self.replay_begin(request.bars, Vec::new(), pos);
            if let Some(r) = self.replay.as_mut() {
                r.verified_ticks_only = strict;
                r.date_text = typed;
                r.set_note("Historical candles loaded for the selected date.");
                if let Some(session) = resume {
                    r.restore_session(session);
                }
            }
            self.sync_replay_marks();
        } else {
            r.resume_session = None;
            r.set_note("No candles returned for that date and timeframe. Try another trading day.");
        }
        self.render_invalidation.invalidate();
    }

    /// Moves the replay `n` bars forward (negative: back).
    fn replay_step(&mut self, n: i64) {
        let ticker_info = self.data.base_ticker();
        let Some(replay) = self.replay.as_mut() else {
            return;
        };
        if replay.resume_session.is_some() || replay.retime_clock.is_some() {
            return;
        }
        replay.clear_timeframe_note();
        let Basis::Time(timeframe) = self.basis else {
            return;
        };
        if n < 0 {
            replay.forming = None;
            let pos = replay
                .pos
                .saturating_sub(n.unsigned_abs() as usize)
                .max(replay.first_playable_index());
            replay.pos = pos;
            let shown = replay.full[..=pos].to_vec();
            self.replay_show(&shown);
            return;
        }
        if let Some(interval) = replay
            .interval
            .filter(|i| i.to_milliseconds() < timeframe.to_milliseconds())
        {
            self.replay_step_fine(timeframe, interval, n);
            return;
        }
        if replay.forming.is_some() {
            self.replay_finish_forming(timeframe, n);
            return;
        }
        let start = replay.pos;
        let mut target = start
            .saturating_add(n as usize)
            .min(replay.full.len().saturating_sub(1));
        if target == start {
            return;
        }
        let next_key = replay.full[start + 1].time.as_u64();
        let end_of = |key: UnixMs| {
            timeframe.bucket_open_in(
                timeframe.next_bucket_start(key.as_u64()),
                ticker_info.exchange().trading_day(),
            )
        };
        let requested_window = replay.archive_window.is_some_and(|(from, until)| {
            from <= next_key && end_of(UnixMs::new(next_key)) <= until.saturating_sub(60_000)
        });
        if replay.archive_managed && (!requested_window || replay.archive_pending) {
            replay.queued_archive_step = replay.queued_archive_step.max(n);
            replay.set_note("Waiting for recorded trades before advancing.");
            return;
        }
        if replay.archive_managed
            && let Some((_, until)) = replay.archive_window
        {
            let last_ready = replay
                .full
                .partition_point(|bar| end_of(bar.time) <= until.saturating_sub(60_000))
                .saturating_sub(1);
            let available = target.min(last_ready);
            replay.queued_archive_step =
                replay.queued_archive_step.max((target - available) as i64);
            target = available;
        }
        let started = Instant::now();
        let trades = std::mem::take(&mut replay.trades);
        let tick = f64::from(ticker_info.min_ticksize.as_f32());
        let sessions = data::chart::kline::viewport::AxisSessions::for_ticker(&ticker_info.ticker);
        // All intermediate prices still run through the order simulator in chronological order.
        while replay.pos < target {
            if replay.verified_ticks_only {
                let next = replay.full[replay.pos + 1].time.as_u64();
                let mut expected = end_of(replay.full[replay.pos].time);
                while expected < next && sessions.scheduled_closed(timeframe, UnixMs::new(expected))
                {
                    let after = end_of(UnixMs::new(expected));
                    if after <= expected {
                        break;
                    }
                    expected = after;
                }
                if expected < next {
                    replay.pause_unverified("a candle is missing during market hours");
                    break;
                }
            }
            replay.pos += 1;
            let end = end_of(replay.full[replay.pos].time);
            if !replay.on_market_bar(end, tick, &trades) {
                replay.pos -= 1;
                break;
            }
        }
        replay.trades = trades;
        let target = replay.pos;
        if target == start {
            return;
        }
        let last = replay.full[target];
        replay.update_book(end_of(last.time));
        let incremental = target == start + 1;
        self.replay_feeding = true;
        if incremental {
            // Commit the previous candle with its footprint already present. The new candle's
            // trades update its preview without invalidating committed indicator frames.
            self.apply_data(DataUpdate::LiveKline {
                timeframe,
                ticker_info: &ticker_info,
                kline: &last,
            });
        } else {
            let bars = replay.full[start + 1..=target].to_vec();
            self.apply_data(DataUpdate::HistoricalKlines {
                req_id: None,
                timeframe,
                ticker_info,
                klines: &bars,
                is_batches_done: true,
                has_data: true,
            });
        }
        self.replay_feeding = false;
        self.replay_feed_trades(self.replay_bar_end(timeframe, last.time), incremental);
        self.render_invalidation.invalidate();
        log::debug!(
            "replay: advanced {} bars ({timeframe}, incremental={incremental}) in {:.2} ms",
            target - start,
            started.elapsed().as_secs_f64() * 1000.0,
        );
    }

    /// Moves the replay to bar `target` (forward: bar by bar, so orders fill and close on the
    /// way; back: the chart cut there again).
    fn replay_seek(&mut self, target: usize) {
        let Some(replay) = self.replay.as_ref() else {
            return;
        };
        let target = target.clamp(
            replay.first_playable_index(),
            replay.full.len().saturating_sub(1),
        );
        let pos = replay.pos;
        // a bar still forming: the first step only finishes it
        let finish = i64::from(replay.forming.is_some());
        // the timeline moves whole bars, whatever Next steps by
        let interval = self.replay.as_mut().and_then(|r| r.interval.take());
        let started = std::time::Instant::now();
        // a long jump forward with nothing open or waiting: straight there, as a jump back
        // does (stepping would load the recorded trades hour by hour, tens of seconds for a
        // few days); nothing is left whose fills those bars could change
        let jump = target > pos + 30
            && self
                .replay
                .as_ref()
                .is_some_and(|r| !r.has_open_orders() && r.scrub_jump_ok());
        if jump {
            if let Some(replay) = self.replay.as_mut() {
                replay.forming = None;
                replay.queued_archive_step = 0;
                replay.pos = target;
                let shown = replay.full[..=target].to_vec();
                self.replay_show(&shown);
            }
        } else if target > pos {
            self.replay_step((target - pos) as i64 + finish);
        } else if target < pos {
            self.replay_step(-((pos - target) as i64));
        }
        log::debug!(
            "replay seek {pos} -> {target} took {} ms",
            started.elapsed().as_millis()
        );
        if let Some(r) = self.replay.as_mut() {
            r.interval = interval;
        }
        self.sync_replay_marks();
    }

    /// The replay clock (ms, exclusive): the close of the bar the replay stands on, or how far
    /// a bar still forming is known.
    fn replay_clock(&self) -> Option<u64> {
        let replay = self.replay.as_ref()?;
        if let Some(clock) = replay.retime_clock {
            return Some(clock);
        }
        if let Some(forming) = replay.forming {
            return Some(forming.clock);
        }
        let timeframe = replay.full_tf.or(match self.basis {
            Basis::Time(timeframe) => Some(timeframe),
            _ => None,
        })?;
        let bar = replay.full.get(replay.pos)?;
        Some(self.replay_bar_end(timeframe, bar.time))
    }

    /// Next on a bar known only up to the replay clock: the rest of the bar runs through the
    /// orders (from the finer bars or the recorded trades), the bar is drawn whole, then any
    /// further steps go on bar by bar.
    fn replay_finish_forming(&mut self, timeframe: exchange::Timeframe, n: i64) {
        let ticker_info = self.data.base_ticker();
        let day = ticker_info.exchange().trading_day();
        let tick = f64::from(ticker_info.min_ticksize.as_f32());
        let Some(replay) = self.replay.as_mut() else {
            return;
        };
        let Some(forming) = replay.forming else {
            return;
        };
        let pos = replay.pos;
        let whole = replay.full[pos];
        let close = timeframe.bucket_open_in(timeframe.next_bucket_start(whole.time.as_u64()), day);
        if replay.archive_managed {
            let ready = replay.archive_window.is_some_and(|(from, until)| {
                from <= forming.clock && close <= until.saturating_sub(60_000)
            });
            if !ready || replay.archive_pending {
                replay.queued_archive_step = replay.queued_archive_step.max(n);
                replay.set_note("Waiting for recorded trades before advancing.");
                return;
            }
        }
        let trades = std::mem::take(&mut replay.trades);
        replay.forming = None;
        let ok = match forming.rest {
            Some(rest) => {
                replay.full[pos] = rest;
                let ok = replay.on_market_bar(close, tick, &trades);
                replay.full[pos] = whole;
                ok
            }
            None => true,
        };
        replay.trades = trades;
        if !ok {
            replay.forming = Some(forming);
            return;
        }
        replay.set_note(if forming.rest_exact {
            "Bar finished."
        } else {
            "Bar finished. Its rest ran on the whole bar's high and low: no finer candles were loaded for it."
        });
        replay.update_book(close);
        self.replay_feeding = true;
        self.apply_data(DataUpdate::LiveKline {
            timeframe,
            ticker_info: &ticker_info,
            kline: &whole,
        });
        self.replay_feeding = false;
        self.replay_feed_trades(close, true);
        self.render_invalidation.invalidate();
        if n > 1 {
            self.replay_step(n - 1);
        }
    }

    /// Synced replay (TradingView's "All charts"): the leading chart publishes its clock, every
    /// other time chart follows it, showing only what was known at that time. A follower
    /// leaves when the lead ends or goes quiet.
    fn replay_sync_charts(&mut self, _now: Instant) {
        match self.replay.as_ref() {
            Some(replay) if !replay.follower => {
                if replay.sync_charts
                    && let Some(clock) = self.replay_clock()
                {
                    let generation = replay.generation;
                    replay::publish_lead(Some(replay::Lead {
                        chart: self.replay_chart,
                        generation,
                        clock,
                        at: Instant::now(),
                    }));
                } else {
                    replay::end_lead(self.replay_chart);
                }
            }
            Some(_) => match replay::lead() {
                Some(lead) if lead.chart != self.replay_chart => self.replay_follow(lead.clock),
                _ => {
                    self.replay_exit();
                    self.replay_left = None;
                }
            },
            None => {
                let Some(lead) = replay::lead() else {
                    self.replay_left = None;
                    return;
                };
                if lead.chart == self.replay_chart
                    || self.replay_left == Some(lead.generation)
                    || !self.basis.is_time()
                {
                    return;
                }
                self.replay_follow_start(lead.clock);
            }
        }
    }

    fn replay_follow_start(&mut self, clock: u64) {
        let Basis::Time(timeframe) = self.basis else {
            return;
        };
        if self.live_drawings.is_none() {
            self.live_drawings = Some(std::mem::take(&mut self.drawings));
            self.drawings.tools.set_basis(self.basis);
        }
        let contract = replay::lot_units(&self.data.base_ticker().ticker.to_string());
        let mut replay = replay::Replay::new(Vec::new(), 0, contract);
        replay.follower = true;
        replay.followed_clock = clock;
        replay.label = format!("{} {}", self.data.base_ticker().ticker, self.basis);
        self.replay = Some(replay);
        self.fetch.reset_for_basis_change();
        self.replay_retimeframe(timeframe, clock);
    }

    /// A follower moves to the lead's clock: a step or two as new candles, a jump as a fresh
    /// cut of the chart. Its bar still open at the clock shows when finer candles of it are
    /// loaded, else once it closes.
    fn replay_follow(&mut self, clock: u64) {
        let Basis::Time(timeframe) = self.basis else {
            return;
        };
        let ticker_info = self.data.base_ticker();
        let day = ticker_info.exchange().trading_day();
        let Some(replay) = self.replay.as_mut() else {
            return;
        };
        if replay.followed_clock == clock
            || replay.retime_clock.is_some()
            || replay.history_request.is_some()
        {
            return;
        }
        replay.followed_clock = clock;
        let end_tf = |t: u64| timeframe.bucket_open_in(timeframe.next_bucket_start(t), day);
        let fine_tf = replay.fine.as_ref().map(|(tf, _)| *tf);
        let place = replay::place_at_clock(
            &replay.full,
            clock,
            true,
            end_tf,
            replay.fine.as_ref().map(|(_, bars)| bars.as_slice()),
            |t| fine_tf.map_or(t, |f| f.bucket_open_in(f.next_bucket_start(t), day)),
        );
        let (to, forming) = match place {
            replay::ClockPlace::At(to, forming) => (to, forming),
            replay::ClockPlace::MovedBack(to) => (to, None),
            replay::ClockPlace::NotLoaded => {
                // past the loaded window: load the candles around the clock again
                self.replay_retimeframe(timeframe, clock);
                return;
            }
        };
        let from = replay.pos;
        let had_forming = replay.forming.is_some();
        if to < from || to > from + 3 || replay.full.is_empty() {
            replay.pos = to;
            replay.forming = forming;
            let shown = replay.shown_bars();
            self.replay_show(&shown);
            return;
        }
        replay.pos = to;
        replay.forming = forming;
        let mut bars: Vec<exchange::Kline> = Vec::new();
        if to > from && had_forming {
            bars.push(replay.full[from]);
        }
        bars.extend(replay.full[(from + 1).min(to)..to].iter().copied());
        bars.extend(replay.current().copied());
        let end = forming.map_or_else(|| end_tf(replay.full[to].time.as_u64()), |f| f.clock);
        replay.update_book(end);
        self.replay_feeding = true;
        for bar in &bars {
            self.apply_data(DataUpdate::LiveKline {
                timeframe,
                ticker_info: &ticker_info,
                kline: bar,
            });
        }
        self.replay_feeding = false;
        self.replay_feed_trades(end, true);
        self.render_invalidation.invalidate();
    }

    /// Next with a step smaller than the bar (TradingView's replay interval): the orders run
    /// through each finer candle in turn, and the chart's bar grows up to the replay clock.
    fn replay_step_fine(
        &mut self,
        timeframe: exchange::Timeframe,
        interval: exchange::Timeframe,
        n: i64,
    ) {
        let ticker_info = self.data.base_ticker();
        let day = ticker_info.exchange().trading_day();
        let tick = f64::from(ticker_info.min_ticksize.as_f32());
        let end_tf = |t: u64| timeframe.bucket_open_in(timeframe.next_bucket_start(t), day);
        let end_fine = |t: u64| interval.bucket_open_in(interval.next_bucket_start(t), day);
        let mut done = 0;
        let mut loaded = false;
        while done < n {
            let Some(clock) = self.replay_clock() else {
                return;
            };
            let Some(replay) = self.replay.as_mut() else {
                return;
            };
            if replay.history_request.is_some() {
                return;
            }
            let next = replay
                .fine
                .as_ref()
                .filter(|(fine, _)| *fine == interval)
                .and_then(|(_, bars)| {
                    bars.get(bars.partition_point(|bar| bar.time.as_u64() < clock))
                        .copied()
                });
            let Some(step) = next else {
                // from the local cache the step goes on at once; from the exchange it waits
                if !loaded && self.replay_load_interval(interval, clock) {
                    loaded = true;
                    continue;
                }
                return;
            };
            let step_end = end_fine(step.time.as_u64());
            if replay.archive_managed {
                let ready = replay.archive_window.is_some_and(|(from, until)| {
                    from <= step.time.as_u64() && step_end <= until.saturating_sub(60_000)
                });
                if !ready || replay.archive_pending {
                    replay.queued_archive_step = replay.queued_archive_step.max(n - done);
                    replay.set_note("Waiting for recorded trades before advancing.");
                    return;
                }
            }
            let place = {
                let fine = replay.fine.as_ref().map(|(_, bars)| bars.as_slice());
                replay::place_at_clock(&replay.full, step_end, true, end_tf, fine, end_fine)
            };
            let replay::ClockPlace::At(to, forming) = place else {
                replay.set_note("The loaded candles end here: Next moves whole bars again.");
                replay.interval = None;
                return;
            };
            let from = replay.pos;
            let had_forming = replay.forming.is_some();
            let trades = std::mem::take(&mut replay.trades);
            // whole bars the finer candles skip (a gap in them) still run through the orders
            let mut ok = true;
            for index in from + 1..to {
                let bar = replay.full[index];
                ok &= replay.market_bar(bar, end_tf(bar.time.as_u64()), tick, &trades);
            }
            if ok && step.time.as_u64() >= clock {
                ok = replay.market_bar(step, step_end, tick, &trades);
            }
            replay.trades = trades;
            if !ok {
                return;
            }
            replay.pos = to;
            replay.forming = forming;
            let mut bars: Vec<exchange::Kline> = Vec::new();
            if to > from && had_forming {
                bars.push(replay.full[from]);
            }
            bars.extend(replay.full[(from + 1).min(to)..to].iter().copied());
            bars.extend(replay.current().copied());
            replay.update_book(step_end);
            self.replay_feeding = true;
            for bar in &bars {
                self.apply_data(DataUpdate::LiveKline {
                    timeframe,
                    ticker_info: &ticker_info,
                    kline: bar,
                });
            }
            self.replay_feeding = false;
            self.replay_feed_trades(step_end, true);
            done += 1;
        }
        self.render_invalidation.invalidate();
    }

    /// Loads the finer candles Next steps through, from the replay clock on (local cache
    /// first, else the exchange).
    fn replay_load_interval(&mut self, interval: exchange::Timeframe, clock: u64) -> bool {
        let ticker_info = self.data.base_ticker();
        let start = UnixMs::new(clock).floor_to(interval);
        let from = start.offset_by_timeframe(interval, -2);
        let to = start.offset_by_timeframe(interval, 1500).min(UnixMs::now());
        let cached: Vec<_> = crate::kline_cache::load(&ticker_info, interval)
            .unwrap_or_default()
            .into_iter()
            .filter(|bar| from <= bar.time && bar.time < to)
            .collect();
        let Some(replay) = self.replay.as_mut() else {
            return false;
        };
        let covers = cached.first().is_some_and(|bar| bar.time.as_u64() <= clock)
            && cached
                .iter()
                .filter(|bar| bar.time.as_u64() >= clock)
                .count()
                >= 30;
        if covers {
            replay.add_fine_bars(interval, cached);
            return true;
        }
        let id = uuid::Uuid::new_v4();
        replay.begin_history_request(replay::HistoryRequest {
            interval: Some(interval),
            id,
            target: UnixMs::new(clock),
            end: to,
            bars: Vec::new(),
            handle: None,
        });
        replay.set_note(&format!("Loading {interval} candles to step through…"));
        self.replay_pending_fetch = Some(FetchSpec::from((
            id,
            data::chart::kline::FetchRange::ProfileKline {
                from,
                to,
                timeframe: interval,
            },
            Some(exchange::adapter::StreamKind::Kline {
                ticker_info,
                timeframe: interval,
            }),
        )));
        self.render_invalidation.invalidate();
        false
    }

    /// The time frame changed during Bar Replay: the new time frame's candles are placed at the
    /// same replay clock, from the local cache or, if it does not reach it, from the exchange.
    fn replay_retimeframe(&mut self, timeframe: exchange::Timeframe, clock: u64) {
        let ticker_info = self.data.base_ticker();
        let bucket = UnixMs::new(clock.saturating_sub(1)).floor_to(timeframe);
        let (before, after) = match timeframe {
            exchange::Timeframe::MN1 | exchange::Timeframe::W1 => (60, 24),
            _ => (400, 300),
        };
        let from = bucket.offset_by_timeframe(timeframe, -before);
        let to = bucket.offset_by_timeframe(timeframe, after);
        let cached: Vec<_> = crate::kline_cache::load(&ticker_info, timeframe)
            .unwrap_or_default()
            .into_iter()
            .filter(|bar| from <= bar.time)
            .collect();
        let starts_early = cached
            .first()
            .is_some_and(|bar| bar.time <= bucket.offset_by_timeframe(timeframe, -60));
        if starts_early && self.replay_rebase(timeframe, cached.clone(), clock, false) {
            return;
        }
        let Some(replay) = self.replay.as_mut() else {
            return;
        };
        let id = uuid::Uuid::new_v4();
        replay.retime_clock = Some(clock);
        replay.begin_history_request(replay::HistoryRequest {
            interval: None,
            id,
            target: UnixMs::new(clock),
            end: to,
            bars: cached.into_iter().take_while(|bar| bar.time < to).collect(),
            handle: None,
        });
        replay.set_note(&format!("Loading {timeframe} candles for the replay time…"));
        self.replay_show(&[]);
        self.replay_pending_fetch = Some(FetchSpec::from((
            id,
            data::chart::kline::FetchRange::ProfileKline {
                from,
                to,
                timeframe,
            },
            Some(exchange::adapter::StreamKind::Kline {
                ticker_info,
                timeframe,
            }),
        )));
        self.render_invalidation.invalidate();
    }

    /// Puts the replay on `bars` (time frame `timeframe`) at `clock`; false when they do not
    /// reach it.
    fn replay_rebase(
        &mut self,
        timeframe: exchange::Timeframe,
        bars: Vec<exchange::Kline>,
        clock: u64,
        from_exchange: bool,
    ) -> bool {
        let ticker_info = self.data.base_ticker();
        let day = ticker_info.exchange().trading_day();
        let Some(replay) = self.replay.as_ref() else {
            return false;
        };
        let fine = replay
            .fine
            .as_ref()
            .filter(|(fine, _)| fine.to_milliseconds() < timeframe.to_milliseconds());
        let fine_tf = fine.map(|(fine, _)| *fine);
        let place = replay::place_at_clock(
            &bars,
            clock,
            from_exchange,
            |t| timeframe.bucket_open_in(timeframe.next_bucket_start(t), day),
            fine.map(|(_, bars)| bars.as_slice()),
            |t| fine_tf.map_or(t, |f| f.bucket_open_in(f.next_bucket_start(t), day)),
        );
        let (pos, forming, moved_back) = match place {
            replay::ClockPlace::NotLoaded => return false,
            replay::ClockPlace::At(pos, forming) => (pos, forming, false),
            replay::ClockPlace::MovedBack(pos) => (pos, None, true),
        };
        let source = exchange::adapter::aggtrades::source_info(ticker_info).ticker;
        let archive_managed = timeframe <= exchange::Timeframe::D1
            && crate::trade_recorder::agg::covers(source.exchange);
        let label = format!("{} {}", ticker_info.ticker, Basis::Time(timeframe));
        let Some(replay) = self.replay.as_mut() else {
            return false;
        };
        if !replay.archive_managed && archive_managed {
            replay.trades.clear();
        }
        replay.archive_managed = archive_managed;
        replay.rebase(timeframe, bars, pos, forming);
        replay.label = label;
        replay.set_note(if moved_back {
            "Time frame changed. The finer candles do not line up with this bar, so the replay stands on the last whole bar before the replay time."
        } else if forming.is_some() {
            "Time frame changed at the same replay time. The last bar shows only what traded so far; Next finishes it. Positions and orders are kept."
        } else {
            "Time frame changed at the same replay time. Positions, orders and the journal are kept."
        });
        let shown = replay.shown_bars();
        self.replay_show(&shown);
        self.sync_replay_marks();
        true
    }

    /// The replay's trades for the chart to draw (none once the replay ends).
    /// Scrolls the chart so the newest bar sits at `fraction` of the view's width from the left
    /// (the zoom stays), prices fitted.
    fn latest_bar_at(&mut self, fraction: f32) {
        let Some(axis) = XAxis::for_series(self.basis, self.data.series()) else {
            return;
        };
        let (_, extension) =
            axis.output_domain_expansion(self.indicators.instances.max_positive_output_offset());
        let view_width = self.viewport.plot_width.unwrap_or(800.0);
        let world = self.viewport.horizontal_world;
        let offset = (view_width / world.spacing()) * (1.0 - fraction) - extension as f32;
        self.viewport.horizontal_world = world.with_offset(offset);
        self.viewport.reset_autoscale();
        self.render_invalidation.invalidate();
        self.prepare_visible_trade_profile();
    }

    /// Scrolls the chart so `time` sits in the middle of the view (the zoom stays).
    fn center_on_time(&mut self, time: u64) {
        let Some(axis) = XAxis::for_series(self.basis, self.data.series()) else {
            return;
        };
        let Some(bounds) = axis.data_bounds(self.data.series()) else {
            return;
        };
        let (_, extension) =
            axis.output_domain_expansion(self.indicators.instances.max_positive_output_offset());
        let view_width = self.viewport.plot_width.unwrap_or(800.0);
        let world = self.viewport.horizontal_world;
        let center = axis.unit_from_time(UnixMs::new(time)) as f32;
        let offset = center - bounds.1.saturating_add(extension) as f32
            + (view_width / world.spacing()) * 0.5;
        self.viewport.horizontal_world = world.with_offset(offset);
        // the prices there may be far from the ones in view: fit them (as Auto fit does)
        self.viewport.reset_autoscale();
        self.render_invalidation.invalidate();
        self.prepare_visible_trade_profile();
    }

    fn sync_replay_marks(&mut self) {
        if self.replay.as_ref().is_some_and(|r| r.follower) {
            self.render_invalidation.invalidate();
            return;
        }
        let symbol = self.data.base_ticker().ticker.to_string();
        crate::widget::chart::kline::sync::set_replay_marks(
            self.replay.as_ref().map(|r| r.marks(&symbol)),
        );
        crate::widget::chart::kline::sync::set_replay_account(
            self.replay.as_ref().map(replay::Replay::account),
        );
        // one click on the long / short tool: a stop of 1.5 average bars, 20 bars wide
        if let (Some(r), Some((_, scale, _)), Basis::Time(timeframe)) =
            (self.replay.as_ref(), self.price_scale(), self.basis)
            && let Some(k) = r.current()
        {
            let close = k.close.to_f64();
            let risk = r.default_stop();
            let units = (scale.value_to_unit(close).0 - scale.value_to_unit(close - risk).0).abs();
            data::chart::kline::drawing::set_position_defaults(
                units,
                timeframe.to_milliseconds() * 20,
            );
        }
        self.render_invalidation.invalidate();
    }

    /// Back to the live chart.
    fn replay_exit(&mut self) {
        if self.replay.as_ref().is_some_and(|r| r.follower) {
            self.replay_left = replay::lead().map(|lead| lead.generation);
        } else {
            replay::end_lead(self.replay_chart);
            crate::widget::chart::kline::sync::set_replay_marks(None);
            crate::widget::chart::kline::sync::set_replay_account(None);
            data::chart::kline::drawing::set_position_defaults(0, 0);
        }
        self.replay_live_quote = None;
        if let Some(drawings) = self.live_drawings.take() {
            self.drawings = drawings;
            self.drawings.tools.set_basis(self.basis);
        }
        if self.replay.take().is_some() {
            self.calendar_footprint = Default::default();
            self.data.reset_for_basis(self.basis, false);
            self.indicators
                .mark_rebuild_pending(IndicatorRebuildReason::BasisChanged);
            self.fetch.reset_for_basis_change();
            self.paint_from_disk_cache();
            self.render_invalidation.invalidate();
        }
    }

    fn point_figure_close_timeframe(&self) -> Option<exchange::Timeframe> {
        if matches!(
            self.basis,
            Basis::Event(data::aggr::EventBars::PointAndFigure { .. })
        ) {
            self.options.candlestick.point_figure_source.timeframe()
        } else {
            None
        }
    }

    fn request_fetch_action(&mut self, allow_trade: bool) -> Option<Vec<FetchSpec>> {
        if let Some(spec) = self.replay_pending_fetch.take() {
            return Some(vec![spec]);
        }
        if self.replay.is_some() {
            return self.replay_open_interest_fetch();
        }
        if self.cache_restore.is_some() {
            return None;
        }
        let horizontal_offset = self.viewport.horizontal_world.offset();
        let visible_points = self.visible_points();
        let active_indicators = self.selected_indicators();
        let data_requirements = self.data_requirements();

        if let Some(timeframe) = self.point_figure_close_timeframe() {
            return match self.point_figure_history.request(
                self.data.base_ticker(),
                timeframe,
                self.options.candlestick,
                UnixMs::now(),
            ) {
                Some(point_figure::CloseRequest::Fetch(request)) => Some(vec![request]),
                Some(point_figure::CloseRequest::Cached(closes)) => {
                    self.commit_point_figure_closes(&closes);
                    None
                }
                None => None,
            };
        }
        let history_requirement =
            self.indicator_history_requirement(&active_indicators, visible_points);
        let base_ticker = self.data.base_ticker();

        let input = FetchPlanInput {
            basis: self.basis,
            horizontal_offset,
            base_ticker,
            series: self.data.series(),
            open_interest_required: data_requirements.open_interest,
            trade_data_required: data_requirements.trades,
            full_history_trades: self.basis == Basis::Time(exchange::Timeframe::M1)
                && base_ticker.ticker.to_string().contains("XAUUSD_CFD")
                && self
                    .indicators
                    .instances
                    .instances()
                    .iter()
                    .any(|instance| instance.kind.as_str() == "core.gold-plans-flow"),
            trade_fetch_enabled: crate::connector::fetcher::is_trade_fetch_enabled(),
            visible_points,
            history_requirement,
            now: UnixMs::now(),
        };

        let mut batches = input.desired_fetch_batches(|ticker, range| {
            self.fetch
                .can_repair_klines(ticker, range, input.now.as_u64())
        });
        // painted from the disk cache: the bars since it was saved, once it is out (a fetch
        // still running over the same bars refuses it: it is asked again next time, never lost,
        // or the chart would end on the cached bars until restarted)
        let mut topup_queued = None;
        if let Some(from) = self.cache_topup.take() {
            let range = data::chart::kline::FetchRange::Kline(from, UnixMs::now());
            topup_queued = Some((from, range));
            // Fresh candles must not wait behind an overlapping, older repair.
            batches.insert(
                0,
                FetchBatch {
                    range,
                    tickers: vec![base_ticker],
                },
            );
        }

        // A cached viewport can end well before the latest market candle at startup.
        // Give the candle top-up a short head start before loading trades for that view.
        let allow_trade = allow_trade
            && !(self.basis.is_time()
                && horizontal_offset >= -1.0
                && self
                    .cache_gap_since
                    .is_some_and(|since| since.elapsed() < std::time::Duration::from_secs(3)));

        // the footprint's hole from a dropped stream (only what was missed: no trade twice)
        let mut hole_queued = None;
        if let Some((from, to)) = self.trade_hole_range() {
            const MAX_HOLE_MS: u64 = 6 * 60 * 60 * 1000;
            let span = to.saturating_diff(from);
            if !data_requirements.trades
                || !input.trade_fetch_enabled
                || span == 0
                || span > MAX_HOLE_MS
            {
                self.trade_hole = None;
            } else if allow_trade {
                hole_queued = Some((from, to, self.trade_hole.and_then(TradeReconnectGap::ids)));
            }
        }
        // A candle already populated by live trades is skipped by the historical
        // viewport scan. Explicitly repair its prefix, even after it closes.
        let can_repair_opening = data_requirements.trades
            && input.trade_fetch_enabled
            && crate::connector::fetcher::trade_fetch_mode() == data::TradeFetchMode::Exchange
            && base_ticker.exchange() == exchange::adapter::Exchange::BinanceLinear
            && matches!(self.basis, Basis::Time(_));
        let opening_prefix = if allow_trade && can_repair_opening {
            self.first_live_trade.and_then(|(first, id)| {
                opening_footprint_prefix(self.basis, base_ticker, first, id)
            })
        } else {
            None
        };
        let opening_prefix = opening_prefix.filter(|&(from, to, _)| {
            if self.fetch.checked_trade_range(base_ticker, from, to)
                || self.fetch.opening_trade_limited(base_ticker)
            {
                self.first_live_trade = None;
                false
            } else {
                true
            }
        });
        // Give the current candle a head start before older trade pages use up
        // the venue's shared REST allowance. Bound the wait so a stalled feed
        // still gets historical Footprint data.
        let defer_viewport_trade_history = can_repair_opening
            && ((self.data_live.trade_at.is_none()
                && self.opened_at.elapsed() < std::time::Duration::from_secs(2))
                || (opening_prefix.is_some()
                    && self.opened_at.elapsed() < std::time::Duration::from_secs(12)));
        if hole_queued.is_none()
            && allow_trade
            && matches!(self.basis, Basis::Event(_))
            && input.trade_fetch_enabled
            && (matches!(
                base_ticker.exchange(),
                exchange::adapter::Exchange::BinanceSpot
                    | exchange::adapter::Exchange::BinanceLinear
                    | exchange::adapter::Exchange::BinanceInverse
                    | exchange::adapter::Exchange::Mt5Cfd
            ) || crate::trade_recorder::has_record(&base_ticker.ticker)
                || crate::connector::fetcher::trade_fetch_mode() == data::TradeFetchMode::Server)
        {
            const HOUR: u64 = 3_600_000;
            let config = self.options.candlestick;
            let mut anchor = config
                .trade_bar_end_utc
                .map(UnixMs::new)
                .unwrap_or(self.event_history_end)
                .min(input.now);
            let cfd = exchange::adapter::convert::is_convert(&base_ticker.ticker);
            if cfd && exchange::adapter::convert::cfd_closed(anchor.saturating_sub(1).as_u64()) {
                let last_hour = anchor.saturating_sub(1).floor_to(exchange::Timeframe::H1);
                if let Some(open) = (1..=72)
                    .map(|hours| last_hour.saturating_sub(hours * HOUR))
                    .find(|time| !exchange::adapter::convert::cfd_closed(time.as_u64()))
                {
                    anchor = open.saturating_add(HOUR);
                }
            }
            let series = self.data.base_series();
            let points = series.map_or(0, KlineSeries::point_count);
            let count = series.map_or(0, |s| s.raw_trades().len());
            let oldest = series
                .and_then(|s| s.trade_time_range())
                .map(|(first, _)| first)
                .unwrap_or(anchor);
            let cutoff = oldest.min(anchor);
            if count < data::chart::kline::TradeBarHistory::MAX_TRADES_PER_VIEW
                && (config.trade_bar_history != data::chart::kline::TradeBarHistory::Auto
                    || config.trade_bar_start_utc.is_some()
                    || points < data::chart::kline::TradeBarHistory::AUTO_TARGET_BARS
                    || cutoff == anchor)
            {
                let earliest = config.trade_bar_start_utc.map_or_else(
                    || anchor.saturating_sub(config.trade_bar_history.days() * 24 * HOUR),
                    |start| {
                        UnixMs::new(start).max(
                            anchor
                                .saturating_sub(data::chart::kline::TradeBarHistory::MAX_WINDOW_MS),
                        )
                    },
                );
                let limit = anchor.saturating_diff(earliest);
                let aligned = anchor.saturating_sub(HOUR);
                // Request the most recent hour first, with a partial hour at the lower bound.
                let first_slice = anchor.saturating_diff(cutoff) / HOUR;
                for index in first_slice..limit.div_ceil(HOUR) {
                    let from = aligned.saturating_sub(index * HOUR).max(earliest);
                    let end = anchor.saturating_sub(index * HOUR).min(cutoff);
                    let fully_closed = cfd
                        && exchange::adapter::convert::cfd_closed(from.as_u64())
                        && exchange::adapter::convert::cfd_closed(end.saturating_sub(1).as_u64());
                    if from < end
                        && !fully_closed
                        && !self.fetch.checked_trade_range(base_ticker, from, end)
                    {
                        batches.push(FetchBatch {
                            range: data::chart::kline::FetchRange::Trades(from, end),
                            tickers: vec![base_ticker],
                        });
                        break;
                    }
                }
            }
        } else if hole_queued.is_none()
            && allow_trade
            && data_requirements.trades
            && input.trade_fetch_enabled
            && !defer_viewport_trade_history
        {
            // A transport failure can leave the last received Footprint bar half filled.
            // Retry the original visible range even when it already contains some trades.
            let retry = match self.basis {
                Basis::Time(timeframe) if !timeframe.is_calendar() => visible_window(
                    self.data.series(),
                    horizontal_offset,
                    timeframe,
                    visible_points,
                )
                .and_then(|(from, to)| {
                    let margin = timeframe.to_milliseconds();
                    self.fetch.failed_trade_range(
                        base_ticker,
                        from.saturating_sub(margin),
                        to.saturating_add(margin),
                    )
                }),
                _ => None,
            };
            if let Some(range) = retry.or_else(|| {
                input.desired_trade_fetch_range(base_ticker, |from, to| {
                    self.fetch.checked_trade_range(base_ticker, from, to)
                })
            }) {
                batches.push(FetchBatch {
                    range,
                    tickers: vec![base_ticker],
                });
            }
        }

        let window = match self.basis {
            Basis::Time(timeframe) => visible_window(
                self.data.series(),
                horizontal_offset,
                timeframe,
                visible_points,
            ),
            Basis::Tick(_) | Basis::Event(_) => None,
        };
        let study_ranges = self.studies.fetch_ranges(
            self.basis,
            &self.data,
            window,
            UnixMs::now(),
            &mut self.fetch,
            &mut batches,
        );

        let mut opening_request = None;
        if let Some((from, to, first_id)) = opening_prefix {
            opening_request = self.fetch.queue_trade_fetch(
                base_ticker,
                data::chart::kline::FetchRange::Trades(from, to),
                self.basis,
                true,
                Some((0, first_id)),
            );
            if opening_request.is_some() {
                log::info!(
                    "chart {} fills opening Footprint [{}, {}) before trade {first_id}",
                    base_ticker.ticker,
                    from.as_u64(),
                    to.as_u64()
                );
            }
        }
        let mut requests = self.fetch.collect_requests(
            batches
                .into_iter()
                .map(|batch| (batch.range, batch.tickers)),
            self.basis,
        );
        requests.extend(opening_request);

        // a fetch up to now (first load, cache top-up) brings the forming candle too, so the
        // last price is right at once, not the previous close until the live stream connects
        if let Basis::Time(timeframe) = self.basis {
            let forming_open = UnixMs::now().floor_to(timeframe);
            for request in &mut requests {
                if matches!(request.fetch, data::chart::kline::FetchRange::Kline(_, to) if to >= forming_open)
                {
                    request.include_forming = true;
                }
            }
        }
        if let Some((from, range)) = topup_queued {
            if requests.iter().any(|r| r.fetch == range) {
                log::info!(
                    "perf: chart {} tops up its cached bars from {}",
                    base_ticker.ticker,
                    from.as_u64()
                );
            } else {
                self.cache_topup = Some(from);
            }
        }
        requests.extend(self.fetch.collect_requests(study_ranges, self.basis));
        if let Some((from, to, ids)) = hole_queued
            && let Some(request) = self.fetch.queue_trade_fetch(
                base_ticker,
                data::chart::kline::FetchRange::Trades(from, to),
                self.basis,
                true,
                ids,
            )
        {
            log::info!(
                "chart {} refills the trades missed while offline ({} s)",
                base_ticker.ticker,
                to.saturating_diff(from) / 1000,
            );
            requests.push(request);
            self.trade_hole = None;
        }
        if self.basis.is_time() {
            for request in &mut requests {
                request.prefer_cached_trades =
                    matches!(request.fetch, data::chart::kline::FetchRange::Trades(..));
            }
        }
        if requests.is_empty() {
            return None;
        }
        Some(requests)
    }

    /// Replay asks for nothing live, but open interest (Open Interest, Liquidation Heatmap)
    /// comes only by REST: one request over the replay's bars. Indicators read it as of each
    /// bar's time, so a sample after the replay clock is never seen.
    fn replay_open_interest_fetch(&mut self) -> Option<Vec<FetchSpec>> {
        let Basis::Time(timeframe) = self.basis else {
            return None;
        };
        if !self.data_requirements().open_interest {
            return None;
        }
        let replay = self.replay.as_ref()?;
        let from = replay.full.first()?.time;
        let to = replay
            .full
            .last()?
            .time
            .saturating_add(timeframe.to_milliseconds());
        let step =
            data::chart::kline::fetch_plan::open_interest_period(timeframe).to_milliseconds();
        if let Some((first, last)) = self
            .data
            .base_series()
            .and_then(KlineSeries::open_interest_range)
            && first.as_u64() <= from.as_u64().saturating_add(step)
            && last.saturating_add(step) >= to.min(UnixMs::now())
        {
            return None;
        }
        let requests = self.fetch.collect_requests(
            [(
                data::chart::kline::FetchRange::open_interest(from, to.min(UnixMs::now())),
                vec![self.data.base_ticker()],
            )],
            self.basis,
        );
        (!requests.is_empty()).then_some(requests)
    }

    fn visible_points(&self) -> u64 {
        let Some(plot_width) = self.viewport.plot_width else {
            return 2;
        };

        let spacing = self.viewport.horizontal_world.spacing();
        let autoscale_plot_width = plot_width + self.autoscale_plot_width_offset();
        let visible_units = (autoscale_plot_width / spacing).max(1.0).ceil() as u64;
        visible_units.saturating_add(1).max(2)
    }

    fn prune_stale_indicator_y_ranges(&mut self) {
        let composition = &self.indicators.composition;
        self.viewport
            .indicator_y_ranges
            .retain(|panel_id| composition.panel(panel_id).is_some());
    }

    fn set_basis(&mut self, basis: Basis) {
        // Bar Replay keeps running on another time frame at the same replay time (TradingView,
        // NinjaTrader Playback, Forex Tester): the account, positions, orders and drawings stay.
        let retime = match (self.basis, basis) {
            (Basis::Time(from), Basis::Time(to)) if from != to => self.replay_clock(),
            _ => None,
        };
        if retime.is_none() && self.replay.is_some() && basis != self.basis {
            self.replay_exit();
        }
        if retime.is_some()
            && let Some(replay) = self.replay.as_mut()
        {
            replay.keep_fine_bars();
            replay.forming = None;
        }
        self.set_basis_inner(basis);
        if let (Some(clock), Basis::Time(timeframe)) = (retime, basis) {
            self.replay_retimeframe(timeframe, clock);
        }
    }

    fn set_basis_inner(&mut self, basis: Basis) {
        self.drawings.finish_pending_edit();
        let previous_basis = self.basis;
        let basis_changed = previous_basis != basis;
        if basis_changed {
            self.drawings.clear_history();
            self.calendar_footprint = Default::default();
        }
        self.drawings.tools.set_basis(basis);
        if matches!(basis, Basis::Tick(_) | Basis::Event(_)) {
            let base_ticker = self.data.base_ticker();
            let secondary_tickers = self
                .data
                .selected_tickers()
                .into_iter()
                .filter(|ticker| *ticker != base_ticker)
                .collect::<Vec<_>>();
            for ticker in secondary_tickers {
                self.remove_ticker(ticker);
            }
        }
        let closes_selected = self
            .options
            .candlestick
            .point_figure_source
            .timeframe()
            .is_some()
            && [previous_basis, basis].into_iter().any(|basis| {
                matches!(
                    basis,
                    Basis::Event(data::aggr::EventBars::PointAndFigure { .. })
                )
            });
        let preserve_raw_trades = !closes_selected
            && matches!(
                (previous_basis, basis),
                (Basis::Time(_), Basis::Time(_))
                    | (
                        Basis::Tick(_) | Basis::Event(_),
                        Basis::Tick(_) | Basis::Event(_)
                    )
            );
        if let Basis::Time(timeframe) = basis {
            self.last_timeframe = Some(timeframe);
        }
        if basis_changed {
            if self.cache_save_pending {
                self.save_disk_cache_now();
            }
            self.cache_saved_at = None;
            self.cache_save_pending = false;
        }
        self.basis = basis;
        if basis_changed {
            self.data_live.candle_received = None;
            self.data_live.candle_disconnected = false;
        }
        self.studies.set_basis(basis);
        let entering_point_figure = matches!(
            basis,
            Basis::Event(data::aggr::EventBars::PointAndFigure { .. })
        ) && !matches!(
            previous_basis,
            Basis::Event(data::aggr::EventBars::PointAndFigure { .. })
        );
        if entering_point_figure {
            self.viewport.horizontal_world = self.default_world();
            self.viewport.primary.reset();
        }

        let switch_started = Instant::now();
        self.data.reset_for_basis(self.basis, preserve_raw_trades);
        if basis_changed {
            self.basis_switch_started = Some((basis, switch_started));
            self.log_basis_switch_progress();
        }
        self.sync_tick_drawing_sequence();
        self.indicators
            .mark_rebuild_pending(IndicatorRebuildReason::BasisChanged);
        if basis_changed {
            self.fetch.reset_for_basis_change();
            self.point_figure_history = Default::default();
            // volume / indicator panels rescale to the new time frame's values
            self.viewport.indicator_y_ranges = Default::default();
            self.cache_topup = None;
            self.trade_hole = None;
            self.first_live_trade = None;
            if !matches!((previous_basis, basis), (Basis::Event(_), Basis::Event(_))) {
                self.event_history_end = UnixMs::now();
            }
            self.cache_gap_since = None;
            self.paint_from_disk_cache();
        } else {
            let selected_tickers = self.data.selected_tickers();
            self.fetch.rebuild_handlers(&selected_tickers);
        }
    }

    /// Warm other timeframes when the chart's own candles are ready.
    fn prefetch_request(&mut self, now: Instant) -> Option<FetchSpec> {
        if self.replay.is_some() || prefetch_disabled() {
            return None;
        }
        if let Some((_, started)) = self.prefetch.in_flight {
            if now.saturating_duration_since(started) < PREFETCH_TIMEOUT {
                return None;
            }
            self.finish_prefetch();
        }
        let Basis::Time(current) = self.basis else {
            return None;
        };
        if self
            .fetch
            .pending_activity()
            .contains(&fetch::FetchActivity::Kline)
        {
            return None;
        }
        let series = self.data.base_series()?;
        if series.is_empty() {
            return None;
        }
        let ticker_info = series.ticker_info;
        let (timeframe, from, lease) =
            crate::kline_cache::claim_background_prefetch(ticker_info, current, now)?;
        let req_id = uuid::Uuid::new_v4();
        self.prefetch.in_flight = Some((req_id, now));
        self.prefetch.lease = Some(lease);
        log::debug!("prefetch {timeframe} candles for {}", ticker_info.ticker);
        Some(FetchSpec::prefetch_klines(
            req_id,
            ticker_info,
            timeframe,
            from,
        ))
    }

    fn finish_prefetch(&mut self) {
        self.prefetch.in_flight = None;
        self.prefetch.handle = None;
        self.prefetch.lease = None;
    }

    /// Takes prefetched candles (or the end / failure of a prefetch); `true` when consumed.
    fn apply_prefetch(&mut self, update: &DataUpdate<'_>) -> bool {
        let DataUpdate::HistoricalKlines {
            req_id: Some(req_id),
            timeframe,
            ticker_info,
            klines,
            is_batches_done,
            ..
        } = update
        else {
            return false;
        };
        if self.prefetch.in_flight.map(|(id, _)| id) != Some(*req_id) {
            return false;
        }
        self.data
            .insert_basis_cache_klines(*ticker_info, *timeframe, klines);
        if *is_batches_done {
            crate::kline_cache::persist_prefetch(ticker_info, *timeframe);
            self.finish_prefetch();
        }
        true
    }

    /// Logs how long a time frame switch left the chart without candles ("perf:" lines).
    fn log_basis_switch_progress(&mut self) {
        let Some((basis, started)) = self.basis_switch_started else {
            return;
        };
        if basis != self.basis {
            self.basis_switch_started = None;
            return;
        }
        if self.data.series().iter().all(KlineSeries::is_empty) {
            return;
        }
        let bars = self.data.base_series().map_or(0, KlineSeries::point_count);
        log::info!(
            "perf: switch to {basis} showed {bars} candles after {} ms",
            started.elapsed().as_millis()
        );
        self.basis_switch_started = None;
    }

    fn undo_edit(&mut self) -> Option<Action> {
        if self.drawings.undo() {
            self.render_invalidation.invalidate();
        }
        None
    }

    fn redo_edit(&mut self) -> Option<Action> {
        if self.drawings.redo() {
            self.render_invalidation.invalidate();
        }
        None
    }

    fn close_panel_at_index(&mut self, index: usize) -> bool {
        self.drawings.finish_pending_edit();
        let previous_requirements = self.data_requirements();

        let Some(panel) = self.indicators.composition.panels.get(index) else {
            return false;
        };
        if panel.id.is_main() {
            return false;
        }

        let panel_id = panel.id;
        let indicator_ids = panel
            .layers
            .iter()
            .filter_map(|layer| layer.source.indicator_output())
            .map(|output| output.instance_id)
            .fold(Vec::new(), |mut ids, id| {
                if !ids.contains(&id) {
                    ids.push(id);
                }
                ids
            });
        let before_drawings = self.drawings.tools.edit_state();

        let _ = self.drawings.tools.prune_panel_drawings(panel_id);

        let mut indicator_removed = false;
        for id in indicator_ids {
            indicator_removed |= self.indicators.remove_indicator_instance(id);
        }
        let panel_removed = self.indicators.composition.panel(panel_id).is_some()
            && self.indicators.composition.remove_panel(panel_id);
        let changed = indicator_removed || panel_removed;

        if !changed {
            self.drawings.tools.restore_edit_state(before_drawings);
            return false;
        }

        self.reconcile_data_requirements(previous_requirements);
        let _ = self.viewport.indicator_y_ranges.reset(panel_id);
        self.drawings.clear_history();
        self.request_settings_update(UpdatePolicy::ImmediateReconfigure);
        true
    }

    fn apply_browser_action(&mut self, command: ChartCommand) -> Option<Action> {
        match self.apply_command(command) {
            Some(ChartAction::RequestFetch(fetch)) => Some(Action::RequestFetch(fetch)),
            _ => None,
        }
    }

    fn apply_inspector_effect(&mut self, effect: InspectorEffect) -> Option<Action> {
        match effect {
            InspectorEffect::None => None,
            InspectorEffect::Command(command) => match self.apply_command_inner(command) {
                Some(ChartAction::RequestFetch(fetch)) => Some(Action::RequestFetch(fetch)),
                _ => None,
            },
            InspectorEffect::StudyConfigurator(message) => {
                let command = self.studies.update_configurator(message)?;
                let _ = self.apply_command_inner(ChartCommand::Study(command));
                None
            }
            InspectorEffect::OpenUrl(url) => Some(Action::OpenUrl(url)),
        }
    }

    pub fn apply_fetch_update(&mut self, update: FetchUpdate) -> bool {
        let pending = self
            .replay
            .as_mut()
            .and_then(|r| r.history_request.as_mut());
        match update {
            FetchUpdate::Failed(req_id)
                if pending.as_ref().is_some_and(|request| request.id == req_id) =>
            {
                if let Some(r) = self.replay.as_mut() {
                    r.history_request = None;
                    r.resume_session = None;
                    r.set_note("Could not download candles for that date. Try again.");
                }
                self.render_invalidation.invalidate();
                true
            }
            FetchUpdate::FetchHandle { req_id, handle }
                if pending.as_ref().is_some_and(|request| request.id == req_id) =>
            {
                if let Some(request) = pending {
                    request.handle = Some(handle);
                }
                true
            }
            FetchUpdate::Failed(req_id) if self.point_figure_history.matches(req_id) => {
                self.point_figure_history.fail();
                self.render_invalidation.invalidate();
                true
            }
            FetchUpdate::FetchHandle { req_id, handle }
                if self.point_figure_history.matches(req_id) =>
            {
                if let Some(pending) = self.point_figure_history.pending.as_mut() {
                    pending.handle = Some(handle);
                }
                true
            }
            FetchUpdate::Failed(req_id)
                if self.prefetch.in_flight.map(|(id, _)| id) == Some(req_id) =>
            {
                // background prefetch: retried later, no error toast
                self.finish_prefetch();
                false
            }
            FetchUpdate::Failed(req_id) => {
                let handled = self.fetch.mark_failed(req_id);
                if handled
                    && let Some(repair) = self
                        .data_repair
                        .as_mut()
                        .filter(|repair| repair.id == req_id)
                {
                    repair.result = Some("Request failed · retry after 30 seconds".into());
                }
                handled
            }
            FetchUpdate::FetchHandle { req_id, handle }
                if self.prefetch.in_flight.map(|(id, _)| id) == Some(req_id) =>
            {
                self.prefetch.handle = Some(handle);
                true
            }
            FetchUpdate::TradeFetchNoData {
                ticker_info,
                req_id,
            } => self.fetch.mark_no_data(ticker_info, req_id),
            FetchUpdate::FetchHandle { req_id, handle } => self.fetch.set_handle(req_id, handle),
        }
    }

    pub fn apply_data(&mut self, update: DataUpdate<'_>) {
        // open interest asked by the replay itself (read as of each bar: nothing ahead shows)
        let replay_input = matches!(update, DataUpdate::HistoricalOpenInterest { .. });
        if self.replay.is_some() && !self.replay_feeding && !replay_input {
            let base = self.data.base_ticker();
            match &update {
                DataUpdate::LiveTrades {
                    ticker_info,
                    trades,
                } if **ticker_info == base => {
                    if let Some(last) = trades.last() {
                        self.replay_live_quote = Some((last.time, last.price.to_f64()));
                    }
                }
                DataUpdate::LiveKline {
                    ticker_info, kline, ..
                } if **ticker_info == base => {
                    self.replay_live_quote = Some((UnixMs::now(), kline.close.to_f64()));
                }
                _ => {}
            }
            self.apply_replay_history(&update);
            return;
        }
        if self.point_figure_close_timeframe().is_some() && self.apply_point_figure_closes(&update)
        {
            return;
        }
        if matches!(self.basis, Basis::Event(_))
            && (self.options.candlestick.trade_bar_end_utc.is_some()
                || self.point_figure_close_timeframe().is_some())
            && matches!(update, DataUpdate::LiveTrades { .. })
        {
            return;
        }
        if self.apply_prefetch(&update) {
            return;
        }
        if let Some(timeframe) = update.kline_timeframe()
            && self.basis != Basis::Time(timeframe)
        {
            self.apply_study_kline_update(&update);
            return;
        }

        if self.replay.is_none()
            && let (
                Basis::Time(timeframe),
                DataUpdate::LiveTrades {
                    ticker_info,
                    trades,
                },
            ) = (self.basis, &update)
            && **ticker_info == self.data.base_ticker()
            && uses_binance_linear_trades(**ticker_info)
            && let Some(latest) = self
                .data
                .base_series()
                .and_then(|series| series.latest_point())
            && let Some(bar) = next_traded_bar(
                timeframe,
                ticker_info.exchange().trading_day(),
                latest.kline.time,
                trades,
            )
        {
            if std::env::var_os("VAYNEX_PROFILE_CHARTS").is_some() {
                log::info!(
                    "perf: {} {timeframe} rollover from trades at {} ({} ms from boundary)",
                    ticker_info.ticker,
                    bar.time.as_u64(),
                    UnixMs::now().as_u64().saturating_sub(bar.time.as_u64())
                );
            }
            self.apply_data(DataUpdate::LiveKline {
                timeframe,
                ticker_info,
                kline: &bar,
            });
        }

        if self.replay.is_none()
            && let DataUpdate::LiveKline {
                timeframe,
                ticker_info,
                kline,
            } = update
        {
            crate::kline_cache::remember_live(ticker_info, timeframe, *kline);
            if *ticker_info == self.data.base_ticker() {
                self.data_live.candle_received = Some(UnixMs::now());
                self.data_live.candle_disconnected = false;
            }
        }
        if self.replay.is_none()
            && let DataUpdate::LiveTrades {
                ticker_info,
                trades,
            } = update
            && *ticker_info == self.data.base_ticker()
            && let Some(trade) = trades
                .iter()
                .max_by_key(|trade| (trade.time, trade.aggregate_id))
        {
            if self.data_live.trade_at.is_none()
                && let Some(first) = trades
                    .iter()
                    .filter(|trade| trade.aggregate_id != 0)
                    .min_by_key(|trade| (trade.time, trade.aggregate_id))
            {
                self.first_live_trade = Some((first.time, first.aggregate_id));
            }
            if let Some(gap) = self.trade_hole.as_mut() {
                gap.observe_live(trades);
            }
            self.data_live.trade_received = Some(UnixMs::now());
            if self
                .data_live
                .trade_at
                .is_none_or(|last| trade.time >= last)
            {
                self.data_live.trade_at = Some(trade.time);
                self.data_live.trade_id = trade.aggregate_id;
                self.data_live.trade_price = Some(trade.price);
                self.data_live.trade_applied_at =
                    crate::widget::chart::kline::profile_live_price().then(Instant::now);
            }
            self.data_live.trades_disconnected = false;
        }
        let corrected;
        let update = if self.replay.is_none()
            && let DataUpdate::LiveKline {
                timeframe,
                ticker_info,
                kline,
            } = &update
            && **ticker_info == self.data.base_ticker()
            && uses_binance_linear_trades(**ticker_info)
            && let Some((time, price)) = self.data_live.trade_at.zip(self.data_live.trade_price)
            && time.floor_to_in(*timeframe, ticker_info.exchange().trading_day()) == kline.time
            && UnixMs::now().floor_to_in(*timeframe, ticker_info.exchange().trading_day())
                == kline.time
        {
            corrected = exchange::Kline {
                close: price,
                high: kline.high.max(price),
                low: kline.low.min(price),
                ..**kline
            };
            DataUpdate::LiveKline {
                timeframe: *timeframe,
                ticker_info: *ticker_info,
                kline: &corrected,
            }
        } else {
            update
        };
        let trade_data_enabled = self.trade_data_enabled();
        let fetched_base_klines = matches!(
            update,
            DataUpdate::HistoricalKlines { req_id: Some(_), ticker_info, is_batches_done: true, .. }
                if ticker_info == self.data.base_ticker()
        );
        let source = match update {
            DataUpdate::HistoricalKlines { req_id: None, .. } => "shared cache",
            DataUpdate::HistoricalKlines { .. } => "fetched",
            _ => "live",
        };
        let repair_finished = match update {
            DataUpdate::HistoricalKlines {
                req_id: Some(id),
                is_batches_done: true,
                has_data,
                ..
            } if self.fetch.accepts_data(id) => Some((id, has_data)),
            _ => None,
        };
        let partial_footprint_batch = self.replay.is_none()
            && self.basis.is_time()
            && matches!(
                update,
                DataUpdate::HistoricalTrades {
                    is_batches_done: false,
                    ..
                }
            );
        let effect = update.apply(
            self.basis,
            &mut self.data,
            &mut self.fetch,
            &mut self.indicators,
            trade_data_enabled,
        );
        if let Some((id, has_data)) = repair_finished
            && let Some(repair) = self.data_repair.as_mut().filter(|repair| repair.id == id)
        {
            let expected = repair
                .timeframe
                .buckets_between(repair.from.as_u64(), repair.to.as_u64())
                + 1;
            let present = self.data.base_series().map_or(0, |series| {
                series.time_index_range(repair.from, repair.to).len() as i64
            });
            let missing = expected.saturating_sub(present).max(0);
            repair.result = Some(if missing == 0 {
                "Range repaired".into()
            } else if !has_data {
                format!("Source returned no candles · {missing} still missing · retry after 1 hour")
            } else {
                format!("{missing} still missing in this page · retry after 2 minutes")
            });
        }
        self.sync_tick_drawing_sequence();
        self.log_basis_switch_progress();
        if !matches!(effect, DataUpdateEffect::Unchanged) {
            self.log_first_bars(source);
        }
        if fetched_base_klines {
            if let Some(series) = self.data.base_series()
                && let Some(latest) = series.latest_point()
            {
                log::info!(
                    "perf: chart {} fetched bars in; {} bars, newest {}",
                    self.data.base_ticker().ticker,
                    series.point_count(),
                    latest.kline.time.as_u64()
                );
            }
            self.cache_gap_since = None;
            self.save_disk_cache();
            self.data_status = None;
        }
        match effect {
            DataUpdateEffect::Unchanged => {}
            DataUpdateEffect::HistoricalChanged if partial_footprint_batch => {
                self.render_invalidation.request_data_redraw();
            }
            DataUpdateEffect::HistoricalChanged => {
                self.render_invalidation.invalidate();
            }
            DataUpdateEffect::LiveChanged => {
                self.render_invalidation.request_data_redraw();
                self.redraw_data_if_due(Instant::now());
            }
        }
        self.studies
            .apply_data_update(&update, &effect, self.data.base_ticker());
        if !matches!(effect, DataUpdateEffect::Unchanged) && !partial_footprint_batch {
            self.refresh_indicator_presentation();
            if !self.render_invalidation.data_redraw_pending {
                self.prepare_visible_trade_profile();
            }
        }
        if self.replay.is_none()
            && let DataUpdate::LiveTrades { ticker_info, .. } = &update
            && **ticker_info == self.data.base_ticker()
            && uses_binance_linear_trades(**ticker_info)
            && std::env::var_os("VAYNEX_PROFILE_CHARTS").is_some()
            && self
                .data_live
                .trade_latency_logged
                .is_none_or(|last| last.elapsed() >= std::time::Duration::from_secs(1))
            && let Some(time) = self.data_live.trade_at
        {
            self.data_live.trade_latency_logged = Some(Instant::now());
            log::info!(
                "perf: {} trade applied in {} ms from exchange time ({:?})",
                ticker_info.ticker,
                UnixMs::now().as_u64().saturating_sub(time.as_u64()),
                self.basis
            );
        }
    }

    fn apply_point_figure_closes(&mut self, update: &DataUpdate<'_>) -> bool {
        let DataUpdate::HistoricalKlines {
            req_id: Some(id),
            ticker_info,
            klines,
            is_batches_done,
            ..
        } = update
        else {
            return false;
        };
        if *ticker_info != self.data.base_ticker() || !self.point_figure_history.matches(*id) {
            return false;
        }
        if let Some(closes) = self.point_figure_history.apply(klines, *is_batches_done) {
            self.commit_point_figure_closes(&closes);
        }
        true
    }

    fn commit_point_figure_closes(&mut self, closes: &[exchange::Trade]) {
        if !closes.is_empty() {
            let first_batch = self.data.base_series().is_none_or(KlineSeries::is_empty);
            self.data.append_point_figure_closes(closes);
            if first_batch {
                self.fit_point_figure_columns();
            }
            self.sync_tick_drawing_sequence();
            self.log_basis_switch_progress();
            self.indicators
                .mark_rebuild_pending(IndicatorRebuildReason::HistoricalDataChanged(
                    persisted::IndicatorUpdateScope::Full,
                ));
            self.refresh_indicator_presentation();
        }
        self.render_invalidation.invalidate();
    }

    fn apply_study_kline_update(&mut self, update: &DataUpdate<'_>) {
        let applied = match update {
            DataUpdate::LiveKline {
                timeframe,
                ticker_info,
                kline,
            } => self.studies.apply_live_kline(
                self.basis,
                &self.data,
                *timeframe,
                **ticker_info,
                kline,
            ),
            DataUpdate::HistoricalKlines {
                req_id,
                timeframe,
                ticker_info,
                klines,
                is_batches_done,
                has_data,
            } => {
                let is_study_request =
                    req_id.is_some_and(|req_id| self.fetch.is_profile_request(req_id));
                let applied = is_study_request
                    && self.studies.insert_historical_klines(
                        self.basis,
                        &self.data,
                        &mut self.fetch,
                        *req_id,
                        *timeframe,
                        *ticker_info,
                        klines,
                        *is_batches_done,
                        *has_data,
                    );
                if !applied {
                    log::warn!(
                        "Ignoring stale kline fetch for timeframe {:?}; chart basis = {:?}",
                        timeframe,
                        self.basis
                    );
                }
                applied
            }
            _ => false,
        };
        if applied {
            self.render_invalidation.request_data_redraw();
        }
    }

    pub fn apply_command(&mut self, command: ChartCommand) -> Option<ChartAction> {
        let action = self.apply_command_inner(command);
        self.reconcile_settings_target();
        self.prepare_visible_trade_profile();
        action
    }

    fn apply_command_inner(&mut self, command: ChartCommand) -> Option<ChartAction> {
        let mut request_fetch = false;
        let previous_requirements = self.data_requirements();
        let previous_panels = self
            .indicators
            .composition
            .panels
            .iter()
            .map(|panel| panel.id)
            .collect::<Vec<_>>();

        let policy = match command {
            ChartCommand::SetBasis(basis) => {
                self.set_basis(basis);
                Some(UpdatePolicy::ImmediateReconfigure)
            }
            ChartCommand::SetTradeDataEnabled(enabled) => self
                .apply_trade_data_enabled(enabled)
                .then_some(UpdatePolicy::ImmediateReconfigure),
            ChartCommand::SetLegendVisibility(visibility) => self
                .apply_legend_visibility(visibility)
                .then_some(UpdatePolicy::Redraw),
            ChartCommand::SetPriceChartType { kind, period } => {
                let old_basis = self.basis;
                if kind.is_event() && (kind != self.price_chart_type() || period.is_some()) {
                    let info = self.data.base_ticker();
                    let label = crate::screen::symbols::describe(&info.ticker);
                    let ticks =
                        if label.symbol.starts_with("XAU") || label.symbol.starts_with("BTC") {
                            100
                        } else {
                            25
                        };
                    let amount = if kind == data::chart::kline::PriceChartType::VolumeBars {
                        // Older trade batches use the same normalized quantity as the live feed.
                        1_000
                    } else {
                        ticks
                    };
                    if let Some(period) = period.or_else(|| kind.event(amount, 3)) {
                        let basis = Basis::Event(period);
                        if basis != self.basis {
                            if self.replay.is_some() {
                                self.replay_exit();
                            }
                            self.set_basis(basis);
                        }
                    }
                } else if !kind.is_event() && matches!(self.basis, Basis::Event(_)) {
                    self.set_basis(Basis::default_kline_time(
                        Some(self.data.base_ticker()),
                        self.last_timeframe.unwrap_or(exchange::Timeframe::M5),
                    ));
                }
                if kind.is_event() {
                    self.options.footprint = self.options.footprint.with_visible(false);
                }
                self.options.candlestick = CandlestickConfig {
                    visible: true,
                    price_chart_type: if kind.is_event() {
                        data::chart::kline::PriceChartType::Candles
                    } else {
                        kind
                    },
                    ..self.options.candlestick
                };
                self.indicators
                    .composition
                    .set_primary_mark(if kind.is_line() {
                        MarkKind::Line
                    } else {
                        MarkKind::Candle
                    });
                if old_basis != self.basis {
                    Some(UpdatePolicy::ImmediateReconfigure)
                } else {
                    Some(UpdatePolicy::Redraw)
                }
            }
            ChartCommand::SetCandlestickConfig { config } => {
                let previous = self.options.candlestick;
                self.options.candlestick = config;
                if matches!(self.basis, Basis::Event(_))
                    && previous.history_selection_changed(&config)
                {
                    self.reset_event_history();
                    Some(UpdatePolicy::ImmediateReconfigure)
                } else {
                    (previous != config).then_some(UpdatePolicy::Redraw)
                }
            }
            ChartCommand::ResetCandlestickSettings => {
                let default_style = self.options.candlestick.with_default_style();
                let config_changed = self.options.candlestick != default_style;
                let mark_changed = self.indicators.composition.reset_primary_mark();
                let ticker_info = self.data.base_ticker();
                let series_changed = self.data.reset_series_style(ticker_info);
                self.options.candlestick = default_style;
                (config_changed || mark_changed || series_changed).then_some(UpdatePolicy::Redraw)
            }
            ChartCommand::SetCandlestickMark { mark } => self
                .indicators
                .composition
                .set_primary_mark(mark)
                .then_some(UpdatePolicy::Redraw),
            ChartCommand::SetCandlestickVisible { visible } => {
                let changed = self.options.candlestick.visible != visible;
                self.options.candlestick = self.options.candlestick.with_visible(visible);
                changed.then_some(UpdatePolicy::Redraw)
            }
            ChartCommand::SetFootprintVisible { visible } => {
                if visible && matches!(self.basis, Basis::Event(_)) {
                    self.set_basis(Basis::default_kline_time(
                        Some(self.data.base_ticker()),
                        self.last_timeframe.unwrap_or(exchange::Timeframe::M5),
                    ));
                }
                let changed = self.options.footprint.visible != visible;
                self.options.footprint = self.options.footprint.with_visible(visible);
                // Footprint cells need room for their numbers (ATAS and TradingView open footprints
                // zoomed in); going back to candles restores the normal spacing.
                if changed {
                    let world = self.viewport.horizontal_world;
                    let spacing = if visible {
                        world.spacing().max(self.footprint_spacing())
                    } else {
                        DEFAULT_HORIZONTAL_SPACING_PX
                    };
                    // keep the same right-edge gap in pixels, not in bars
                    let offset = world.offset() * world.spacing() / spacing;
                    self.viewport.horizontal_world = HorizontalWorld::new(spacing, offset);
                    self.render_invalidation.invalidate();
                }
                changed.then_some(UpdatePolicy::DeferredReconfigure)
            }
            ChartCommand::SetFootprintClusterKind { kind } => {
                let changed = self.options.footprint.cluster_kind != kind;
                self.options.footprint =
                    self.options.footprint.with_cluster_kind(kind).settle_mode();
                changed.then_some(UpdatePolicy::Redraw)
            }
            ChartCommand::SetFootprintClusterScaling { scaling } => {
                let changed = self.options.footprint.cluster_scaling != scaling;
                self.options.footprint = self.options.footprint.with_cluster_scaling(scaling);
                changed.then_some(UpdatePolicy::Redraw)
            }
            ChartCommand::SetFootprintImbalanceConfig { config } => {
                let changed = self.options.footprint.imbalance != config;
                self.options.footprint =
                    self.options.footprint.with_imbalance(config).settle_mode();
                changed.then_some(UpdatePolicy::Redraw)
            }
            ChartCommand::SetFootprintStatsConfig { config } => {
                let changed = self.options.footprint.stats != config;
                self.options.footprint = self.options.footprint.with_stats(config).settle_mode();
                // the table's height changes the autoscale inset
                changed.then_some(UpdatePolicy::ImmediateReconfigure)
            }
            ChartCommand::SetFootprintConfig { config } => {
                let config = data::chart::kline::FootprintConfig {
                    visible: self.options.footprint.visible,
                    ..config
                }
                .settle_mode();
                let changed = self.options.footprint != config;
                self.options.footprint = config;
                changed.then_some(UpdatePolicy::ImmediateReconfigure)
            }
            ChartCommand::SetFootprintReadsConfig { config } => {
                let changed = self.options.footprint.reads != config;
                self.options.footprint = self.options.footprint.with_reads(config).settle_mode();
                changed.then_some(UpdatePolicy::Redraw)
            }
            ChartCommand::SetFootprintPocConfig { config } => {
                let changed = self.options.footprint.poc != config;
                self.options.footprint = self.options.footprint.with_poc(config).settle_mode();
                changed.then_some(UpdatePolicy::Redraw)
            }
            ChartCommand::ResetFootprintSettings => {
                let default_options = self.options.footprint.with_default_options();
                let changed = self.options.footprint != default_options;
                self.options.footprint = default_options;
                changed.then_some(UpdatePolicy::Redraw)
            }
            ChartCommand::SetTickMultiplier { multiplier } => self
                .data
                .set_tick_multiplier(multiplier)
                .then_some(UpdatePolicy::ImmediateReconfigure),
            ChartCommand::AddIndicator(kind) => {
                let change = self.indicators.add_indicator(kind, self.basis, &self.data);
                let (policy, fetch) = change.apply(&mut self.indicators, &self.data);
                request_fetch = fetch;
                policy
            }
            ChartCommand::AddIndicatorOnSource {
                kind,
                input_id,
                source,
            } => {
                let change = self
                    .indicators
                    .add_indicator_on_source(kind, input_id, source, self.basis, &self.data);
                let (policy, fetch) = change.apply(&mut self.indicators, &self.data);
                request_fetch = fetch;
                policy
            }
            ChartCommand::RemoveIndicator(id) => {
                let change = self.indicators.remove_indicator(id);
                let (policy, fetch) = change.apply(&mut self.indicators, &self.data);
                request_fetch = fetch;
                policy
            }
            ChartCommand::Indicator(command) => {
                let change = self.indicators.apply(command);
                let (policy, fetch) = change.apply(&mut self.indicators, &self.data);
                request_fetch = fetch;
                policy
            }
            ChartCommand::Study(command) => self.apply_study_command(command),
            ChartCommand::StudyInteraction(event) => {
                self.studies
                    .apply_interaction(event, self.basis, &self.data);
                Some(UpdatePolicy::Redraw)
            }
            ChartCommand::ToggleComparisonVisibility { ticker_info } => self
                .indicators
                .composition
                .toggle_comparison_visibility(ticker_info)
                .then_some(UpdatePolicy::Redraw),
            ChartCommand::SetSeriesColor { ticker_info, color } => self
                .data
                .set_series_color(ticker_info, color)
                .then_some(UpdatePolicy::Redraw),
            ChartCommand::SetSeriesLineWidth { ticker_info, width } => self
                .data
                .set_series_line_width(ticker_info, width)
                .then_some(UpdatePolicy::Redraw),
            ChartCommand::SetSeriesStrokeStyle {
                ticker_info,
                stroke_style,
            } => self
                .data
                .set_series_stroke_style(ticker_info, stroke_style)
                .then_some(UpdatePolicy::Redraw),
            ChartCommand::ResetSeriesSettings { ticker_info } => self
                .data
                .reset_series_style(ticker_info)
                .then_some(UpdatePolicy::Redraw),
            ChartCommand::AddTicker { ticker_info } => {
                let changed = ticker_info != self.data.base_ticker()
                    && self.data.add_ticker(ticker_info, self.basis);
                if changed {
                    self.fetch.add_ticker(ticker_info);
                    let selected_tickers = self.data.selected_tickers();
                    self.indicators
                        .composition
                        .sync_comparison_sources(self.data.base_ticker(), &selected_tickers);
                    self.indicators.mark_for_candle_ticker(
                        &self.data,
                        ticker_info,
                        IndicatorRebuildReason::IndicatorStructureChanged,
                    );
                }
                changed.then_some(UpdatePolicy::ImmediateReconfigure)
            }
            ChartCommand::RemoveTicker { ticker_info } => self
                .remove_ticker(ticker_info)
                .then_some(UpdatePolicy::ImmediateReconfigure),
        };

        self.reconcile_data_requirements(previous_requirements);
        let removed_panels = previous_panels
            .into_iter()
            .filter(|panel_id| self.indicators.composition.panel(*panel_id).is_none())
            .collect();
        self.prune_drawings_for_removed_panels(removed_panels);

        if let Some(policy) = policy {
            self.request_settings_update(policy);
            if policy != UpdatePolicy::ImmediateReconfigure {
                self.refresh_indicator_presentation();
            }
            if request_fetch && policy == UpdatePolicy::ImmediateReconfigure {
                return self
                    .request_fetch_action(false)
                    .map(ChartAction::RequestFetch);
            }
        }
        None
    }

    fn apply_drawing_update(&mut self, update: DrawingUpdate) {
        if update.should_bump() {
            self.render_invalidation.invalidate();
        }
    }

    fn apply_trade_data_enabled(&mut self, enabled: bool) -> bool {
        if !enabled && self.trade_data_setting_lock_reason().is_some() {
            return false;
        }
        self.options.set_trade_data_requested(enabled, self.basis)
    }

    fn apply_legend_visibility(&mut self, visibility: LegendVisibility) -> bool {
        let changed = self.options.legend_visibility != visibility;
        self.options.legend_visibility = visibility;
        changed
    }

    fn apply_study_command(&mut self, command: StudyCommand) -> Option<UpdatePolicy> {
        let previous_ids = self
            .studies
            .active()
            .map(|study| study.id())
            .collect::<Vec<_>>();
        let change = self
            .studies
            .apply(command, self.basis, self.trade_data_enabled());
        let policy = match change {
            StudyChange::Unchanged => return None,
            StudyChange::Visual => UpdatePolicy::Redraw,
            StudyChange::Reconfigure => UpdatePolicy::DeferredReconfigure,
        };
        Some(
            if previous_ids
                .into_iter()
                .eq(self.studies.active().map(|study| study.id()))
            {
                policy
            } else {
                UpdatePolicy::ImmediateReconfigure
            },
        )
    }

    /// The view a chart opens with / resets to: footprints zoomed in far enough for the cell
    /// numbers, candles at the normal spacing; the same right-edge gap in pixels either way.
    fn footprint_spacing(&self) -> f32 {
        if self.options.footprint.cluster_kind
            == data::chart::kline::footprint::ClusterKind::Compact
        {
            COMPACT_SPACING_PX
        } else {
            FOOTPRINT_SPACING_PX
        }
    }

    fn fit_point_figure_columns(&mut self) {
        let width = self.viewport.plot_width.unwrap_or(960.0);
        let columns = self
            .data
            .base_series()
            .map_or(0, KlineSeries::point_count)
            .clamp(12, 100);
        let spacing = ((width - 32.0) / columns as f32).clamp(3.0, 42.0);
        self.viewport.horizontal_world = HorizontalWorld::new(spacing, 24.0 / spacing);
        self.viewport.primary.reset();
    }

    fn default_world(&self) -> HorizontalWorld {
        let spacing = if matches!(
            self.basis,
            Basis::Event(data::aggr::EventBars::PointAndFigure { .. })
        ) {
            14.0
        } else if self.options.footprint.visible {
            self.footprint_spacing()
        } else {
            DEFAULT_HORIZONTAL_SPACING_PX
        };
        let mut gap_px = if matches!(
            self.basis,
            Basis::Event(data::aggr::EventBars::PointAndFigure { .. })
        ) {
            24.0
        } else {
            DEFAULT_HORIZONTAL_OFFSET_UNITS * DEFAULT_HORIZONTAL_SPACING_PX
        };
        if let Some(plot_width) = self.viewport.plot_width {
            gap_px = gap_px.min(Self::max_right_gap_px(plot_width));
        }
        gap_px = gap_px.max(self.oi_room);
        HorizontalWorld::new(spacing, gap_px / spacing)
    }

    /// With the OI levels and the GEX / DEX columns on the right, a chart standing at its usual
    /// distance from the price axis moves over so they do not lie on the candles, and goes back
    /// when they are gone. A chart moved elsewhere by hand stays.
    fn make_room_for_oi(&mut self) {
        let Some(plot_width) = self.viewport.plot_width else {
            return;
        };
        let room = if crate::oi_zones::enabled() && self.replay.is_none() {
            let view = crate::oi_zones::view();
            let columns = crate::oi_zones::for_ticker(&self.base_ticker()).map_or(0.0, |walls| {
                crate::widget::chart::kline::options_em::lanes_room(&walls, &view).1
            });
            if columns > 0.0 {
                let labels = if view.oi == crate::oi_zones::Place::Right {
                    270.0
                } else {
                    30.0
                };
                let dom = crate::widget::chart::kline::options_em::dom_width(
                    self.indicators.instances.instances().iter(),
                    plot_width,
                );
                let most = if dom > 0.0 { 0.65 } else { 0.5 };
                (columns + dom + labels).min(plot_width * most)
            } else {
                0.0
            }
        } else {
            0.0
        };
        if (room - self.oi_room).abs() < 1.0 {
            return;
        }
        let world = self.viewport.horizontal_world;
        let usual = |chart: &Self| {
            let world = chart.default_world();
            world.offset() * world.spacing()
        };
        let before = usual(self);
        self.oi_room = room;
        if (world.offset() * world.spacing() - before).abs() < 2.0 {
            self.viewport.horizontal_world = world.with_offset(usual(self) / world.spacing());
            self.render_invalidation.invalidate();
        }
    }

    /// The most empty space the default view leaves right of the live bar: a quarter of the plot.
    fn max_right_gap_px(plot_width: f32) -> f32 {
        plot_width * 0.25
    }

    fn reset_event_history(&mut self) {
        self.point_figure_history = Default::default();
        self.event_history_end = UnixMs::now();
        self.trade_hole = None;
        self.data.reset_for_basis(self.basis, false);
        self.fetch.reset_for_basis_change();
        self.indicators
            .mark_rebuild_pending(IndicatorRebuildReason::BasisChanged);
        self.sync_tick_drawing_sequence();
    }

    fn apply_shared_settings(&mut self, settings: PreparedSettings) {
        self.settings_reconfigure_pending = false;
        let previous_requirements = self.data_requirements();
        self.indicators.instances = settings.instances;
        self.indicators.composition = settings.composition;

        self.viewport.primary_scale_inverted = settings.primary_scale_inverted;
        if let Some(style) = settings.primary_series_style {
            let ticker = self.data.base_ticker();
            let _ = self.data.set_series_color(ticker, style.color);
            let _ = self.data.set_series_line_width(ticker, style.line_width);
            let _ = self
                .data
                .set_series_stroke_style(ticker, style.stroke_style);
        }

        let previous = self.options.candlestick;
        self.options = settings.options;
        if matches!(self.basis, Basis::Event(_))
            && previous.history_selection_changed(&self.options.candlestick)
        {
            self.reset_event_history();
        }
        // a saved footprint chart opens with room for its numbers, not at candle spacing
        if self.options.footprint.visible
            && self.viewport.horizontal_world.spacing() < self.footprint_spacing() * 0.5
        {
            self.viewport.horizontal_world = self.default_world();
        }
        self.studies.restore_snapshot(settings.studies);

        self.reconcile_indicator_layout(true);
        self.sync_tick_drawing_sequence();
        self.prune_stale_indicator_y_ranges();
        self.reconcile_data_requirements(previous_requirements);
    }

    fn apply_persisted_config(&mut self, config: &persisted::Config) {
        let Ok(settings) = PreparedSettings::from_snapshot(&config.settings, self.basis) else {
            log::error!("Ignoring saved chart with an invalid panel composition");
            return;
        };

        self.selected_preset = config.selected_preset;
        self.drawings.clear_history();
        self.apply_shared_settings(settings);

        self.drawing_sidebar_visible = config.drawing_sidebar_visible;
        self.drawings.floating_toolbar =
            toolbar::FloatingToolbarState::from_position(config.floating_toolbar_position);
        self.drawings.tools =
            DrawingTools::from_parts(config.active_drawing_tool, config.drawings.clone());
        self.drawings.tools.set_basis(self.basis);

        for series_config in &config.series {
            if config.settings.primary_series_style.is_some()
                && series_config.ticker == self.data.base_ticker().ticker
            {
                continue;
            }
            let Some(index) = self
                .data
                .series()
                .iter()
                .position(|series| series.ticker_info.ticker == series_config.ticker)
            else {
                continue;
            };

            let series_color = series_config
                .accent
                .map(|accent| SeriesColor::theme(Some(accent), series_config.shade))
                .or_else(|| series_config.color.map(SeriesColor::Custom))
                .unwrap_or_else(|| SeriesColor::theme(None, series_config.shade));
            let Some(ticker_info) = self
                .data
                .series()
                .get(index)
                .map(|series| series.ticker_info)
            else {
                continue;
            };

            let _ = self.data.set_series_color(ticker_info, series_color);
            let _ = self
                .data
                .set_series_line_width(ticker_info, series_config.line_width);
            let _ = self
                .data
                .set_series_stroke_style(ticker_info, series_config.stroke_style);
        }

        self.indicators.allow_partial_rebuilds();
        self.refresh_indicator_presentation();
        self.render_invalidation.invalidate();
    }

    pub fn apply_settings_snapshot(
        &mut self,
        snapshot: &SettingsSnapshot,
    ) -> Option<Vec<FetchSpec>> {
        let settings = PreparedSettings::from_snapshot(snapshot, self.basis).ok()?;
        self.apply_prepared_settings(settings)
    }

    fn prune_drawings_for_removed_panels(&mut self, removed_panels: Vec<PanelId>) {
        if removed_panels.is_empty() {
            return;
        }

        for panel_id in removed_panels {
            self.drawings.tools.prune_panel_drawings(panel_id);
        }

        self.drawings.clear_history();
    }

    fn apply_prepared_settings(&mut self, settings: PreparedSettings) -> Option<Vec<FetchSpec>> {
        let previous_panels = self
            .indicators
            .composition
            .panels
            .iter()
            .map(|panel| panel.id)
            .collect::<Vec<_>>();
        let removed_panels = previous_panels
            .into_iter()
            .filter(|panel_id| settings.composition.panel(*panel_id).is_none())
            .collect();
        self.prune_drawings_for_removed_panels(removed_panels);

        self.apply_shared_settings(settings);
        let selected_tickers = self.data.selected_tickers();
        self.fetch.rebuild_handlers(&selected_tickers);
        self.refresh_indicator_presentation();
        self.reconcile_settings_target();
        self.render_invalidation.invalidate();

        self.request_fetch_action(false)
    }

    pub fn trade_data_enabled(&self) -> bool {
        self.data_requirements().trades
    }

    fn trade_data_setting_lock_reason(&self) -> Option<&'static str> {
        if self.point_figure_close_timeframe().is_some() {
            return Some("Candle close history does not include exchange trades");
        }
        if matches!(self.basis, Basis::Tick(_) | Basis::Event(_)) {
            return Some("Trade data is required for tick-based charts");
        }

        self.consumer_data_requirements()
            .trades
            .then_some("Trade data is required by an active indicator or study")
    }

    fn consumer_data_requirements(&self) -> DataRequirements {
        let mut requirements = self
            .indicators
            .data_requirements(self.basis, self.data.base_ticker());
        requirements.trades |= matches!(self.basis, Basis::Tick(_) | Basis::Event(_))
            || self.studies.requires_trade_data();
        if self.point_figure_close_timeframe().is_some() {
            requirements.trades = false;
        }
        requirements
    }

    fn data_requirements(&self) -> DataRequirements {
        let mut requirements = self.consumer_data_requirements();
        requirements.trades |= self.options.trade_data_requested || self.options.footprint.visible;
        // Volume Bubbles place their bubbles from the footprint (every trade, by price)
        requirements.trades |= self
            .indicators
            .instances
            .instances()
            .iter()
            .any(|instance| {
                matches!(
                    instance.kind.as_str(),
                    "core.vaynex-volume-bubbles"
                        | "core.vaynex-order-flow"
                        | "core.vaynex-flow-marks"
                )
            });
        if self.point_figure_close_timeframe().is_some() {
            requirements.trades = false;
        }
        requirements
    }

    pub fn preset_settings(&self) -> SettingsSnapshot {
        self.settings_snapshot().preset_settings()
    }

    pub fn preset_modified(&self, settings: &SettingsSnapshot) -> bool {
        let Ok(applied) = PreparedSettings::from_snapshot(settings, self.basis) else {
            return true;
        };
        let mut applied = applied.settings_snapshot().preset_settings();
        applied.primary_series_style = applied
            .primary_series_style
            .or_else(|| self.primary_series_style());
        self.preset_settings() != applied
    }

    fn prepare_preset_settings(
        &self,
        settings: &SettingsSnapshot,
    ) -> Result<PreparedSettings, String> {
        let missing = settings
            .indicator_instances
            .iter()
            .filter(|instance| !instance.kind.is_registered())
            .map(|instance| instance.kind.to_string())
            .collect::<std::collections::BTreeSet<_>>();
        if !missing.is_empty() {
            return Err(format!(
                "Install these indicators before applying: {}",
                missing.into_iter().collect::<Vec<_>>().join(", ")
            ));
        }

        let prepared =
            PreparedSettings::from_snapshot(&settings.clone().normalized_preset(), self.basis)
                .map_err(|_| "This preset must have exactly one price panel.".to_string())?;
        let active = prepared.composition.selected_indicators();
        if prepared.instances.instances().len() != settings.indicator_instances.len() {
            return Err(
                "This preset contains invalid or duplicate indicator configurations.".into(),
            );
        }
        for instance in prepared.instances.instances() {
            for input in instance.source_bindings.keys() {
                prepared
                    .instances
                    .validate_source_binding(&active, instance.id, input)
                    .map_err(|error| format!("{}: {error}", instance.kind))?;
            }
        }

        Ok(prepared)
    }

    /// A built-in template (Templates > Explore): the chart's own settings with its indicators
    /// replaced by `indicators` at their defaults, each placed as when added by hand, and the
    /// footprint on or off. No saved template is selected afterwards.
    pub fn apply_builtin_template(
        &mut self,
        indicators: &[&str],
        footprint: bool,
    ) -> Result<Option<Action>, String> {
        let mut settings = self.preset_settings();
        settings.panels.clear();
        settings.splits.clear();
        settings.indicator_instances = indicators
            .iter()
            .filter_map(|id| IndicatorId::parse(id).ok())
            .map(|kind| {
                data::chart::kline::IndicatorInstance::new(
                    IndicatorInstanceId::default_for(&kind),
                    kind,
                )
            })
            .collect();
        settings.options.footprint.visible = footprint;
        let mut prepared = self.prepare_preset_settings(&settings)?;
        let added: Vec<(IndicatorInstanceId, IndicatorId)> = prepared
            .instances
            .instances()
            .iter()
            .map(|instance| (instance.id, instance.kind.clone()))
            .collect();
        for (id, kind) in added {
            // volume is already in the prototype layout
            let _ = prepared.composition.add_indicator(id, kind);
        }
        prepared
            .composition
            .copy_comparison_layers_from(&self.indicators.composition);
        prepared.studies.edits = self.studies.snapshot().edits;
        self.selected_preset = None;
        Ok(self
            .apply_prepared_settings(prepared)
            .map(Action::RequestFetch))
    }

    pub fn apply_preset(
        &mut self,
        id: uuid::Uuid,
        settings: &SettingsSnapshot,
    ) -> Result<Option<Action>, String> {
        let mut prepared = self.prepare_preset_settings(settings)?;
        prepared
            .composition
            .copy_comparison_layers_from(&self.indicators.composition);
        prepared.studies.edits = self.studies.snapshot().edits;
        self.selected_preset = Some(id);
        Ok(self
            .apply_prepared_settings(prepared)
            .map(Action::RequestFetch))
    }

    fn debug_draw_demo(&mut self, set: u8, settings: &data::chart::kline::DrawingSettings) {
        // test hooks: 30 opens the footprint settings; 31-34 switch to Clean / Pro / Institutional /
        // Custom; 35-37 show Bid x Ask + Delta / Imbalance / Heatmap
        if (30..=37).contains(&set) {
            use data::chart::kline::FootprintMode as M;
            let fp = self.options.footprint;
            let config = match set {
                31 => Some(fp.with_mode(M::Clean)),
                32 => Some(fp.with_mode(M::Pro)),
                33 => Some(fp.with_mode(M::Institutional)),
                34 => Some(fp.with_mode(M::Custom)),
                35 => Some(
                    fp.with_cluster_kind(data::chart::kline::footprint::ClusterKind::BidAskDelta),
                ),
                36 => Some(
                    fp.with_cluster_kind(data::chart::kline::footprint::ClusterKind::Imbalance),
                ),
                37 => {
                    Some(fp.with_cluster_kind(data::chart::kline::footprint::ClusterKind::Heatmap))
                }
                _ => None,
            };
            match config {
                Some(config) => {
                    let _ = self.apply_command(ChartCommand::SetFootprintConfig { config });
                }
                None => self.change_settings_target(|inspector| inspector.open_footprint()),
            }
            return;
        }
        use data::chart::kline::drawing::{
            DrawingAnchor, DrawingObject, DrawingX, LevelsKind, PointsKind,
        };
        let Some(series) = self.data.series().first() else {
            return;
        };
        let bars: Vec<exchange::Kline> = match series.points() {
            data::chart::kline::series::KlineSeriesPoints::Time(points) => {
                points.map(|(_, point)| point.kline).collect()
            }
            _ => return,
        };
        let n = bars.len();
        if n < 220 {
            return;
        }
        let Some(panel) = self.indicators.composition.panels.first() else {
            return;
        };
        let panel_id = panel.id;
        let scale = data::chart::value::PanelValueScale::new(
            panel.value_precision,
            Some(series.ticker_info),
        );
        // (bars back, high?) -> the bar's high or low
        let at = |back: usize, high: bool| {
            let bar = bars[n - 1 - back];
            DrawingAnchor {
                panel_id,
                x: DrawingX::Time(bar.time),
                y_unit: scale.value_to_unit(if high {
                    bar.high.to_f64()
                } else {
                    bar.low.to_f64()
                }),
            }
        };
        // the swing extreme in a window of bars back
        let swing = |from: usize, to: usize, high: bool| {
            let back = (to..=from)
                .max_by(|a, b| {
                    let (x, y) = (bars[n - 1 - *a], bars[n - 1 - *b]);
                    if high {
                        x.high.to_f64().total_cmp(&y.high.to_f64())
                    } else {
                        y.low.to_f64().total_cmp(&x.low.to_f64())
                    }
                })
                .unwrap_or(to);
            at(back, high)
        };
        let up = bars[n - 1].close.to_f64() > bars[n - 120].close.to_f64();
        let mut objects: Vec<(DrawingObject, data::chart::kline::DrawingTool)> = Vec::new();
        let points = |kind: PointsKind, pts: Vec<DrawingAnchor>| DrawingObject::Points {
            kind,
            points: pts,
            text: String::new(),
        };
        use data::chart::kline::DrawingTool as T;
        // test hook: 38 = a finished measurement
        if set == 38 {
            self.drawings
                .tools
                .debug_measure(swing(60, 35, false), swing(35, 12, true));
            return;
        }
        match set {
            1 => {
                // fib (labels right), Elliott impulse, text, ray
                let (lo, hi) = (swing(60, 35, false), swing(35, 12, true));
                let (a, b) = if up {
                    (lo, hi)
                } else {
                    (swing(60, 35, true), swing(35, 12, false))
                };
                objects.push((
                    DrawingObject::Levels {
                        start: a,
                        end: b,
                        kind: LevelsKind::Fib,
                        target: None,
                    },
                    T::FibRetracement,
                ));
                let mut wave = Vec::new();
                for (i, (from, to)) in [
                    (115, 106),
                    (106, 98),
                    (98, 88),
                    (88, 78),
                    (78, 70),
                    (70, 62),
                ]
                .iter()
                .enumerate()
                {
                    wave.push(swing(*from, *to, (i % 2 == 1) == up));
                }
                objects.push((points(PointsKind::ElliottImpulse, wave), T::ElliottImpulse));
                objects.push((
                    DrawingObject::Points {
                        kind: PointsKind::Text,
                        points: vec![at(70, true)],
                        text: "VAYNEX note".to_owned(),
                    },
                    T::Text,
                ));
                objects.push((
                    DrawingObject::Trendline {
                        start: swing(150, 135, false),
                        end: swing(110, 90, false),
                    },
                    T::Ray,
                ));
            }
            2 => {
                // XABCD, parallel channel, pitchfork, fib extension
                let mut x = Vec::new();
                for (i, (from, to)) in [(110, 100), (100, 92), (92, 84), (84, 76), (76, 66)]
                    .iter()
                    .enumerate()
                {
                    x.push(swing(*from, *to, i % 2 == 1));
                }
                objects.push((points(PointsKind::Xabcd, x), T::XabcdPattern));
                objects.push((
                    points(
                        PointsKind::ParallelChannel,
                        vec![
                            swing(60, 52, false),
                            swing(40, 30, false),
                            swing(52, 42, true),
                        ],
                    ),
                    T::ParallelChannel,
                ));
                objects.push((
                    points(
                        PointsKind::FibExtension,
                        vec![
                            swing(50, 40, false),
                            swing(40, 30, true),
                            swing(30, 20, false),
                        ],
                    ),
                    T::FibExtension,
                ));
            }
            5 => {
                // fib channel, fib time zone, speed fan, trend-based fib time
                objects.push((
                    points(
                        PointsKind::FibChannel,
                        vec![
                            swing(150, 140, false),
                            swing(120, 110, false),
                            swing(140, 125, true),
                        ],
                    ),
                    T::FibChannel,
                ));
                objects.push((
                    points(PointsKind::FibTimeZone, vec![at(100, true), at(97, true)]),
                    T::FibTimeZone,
                ));
                objects.push((
                    points(
                        PointsKind::FibSpeedFan,
                        vec![swing(70, 60, !up), swing(45, 30, up)],
                    ),
                    T::FibSpeedFan,
                ));
                objects.push((
                    points(
                        PointsKind::TrendFibTime,
                        vec![
                            swing(30, 24, false),
                            swing(24, 18, true),
                            swing(18, 12, false),
                        ],
                    ),
                    T::TrendFibTime,
                ));
            }
            6 => {
                // fib circles, speed arcs, pitchfan, gann box, gann fan
                objects.push((
                    points(
                        PointsKind::FibCircles,
                        vec![swing(150, 140, false), swing(135, 125, true)],
                    ),
                    T::FibCircles,
                ));
                objects.push((
                    points(
                        PointsKind::FibSpeedArcs,
                        vec![swing(110, 100, false), swing(95, 85, true)],
                    ),
                    T::FibSpeedArcs,
                ));
                objects.push((
                    points(
                        PointsKind::Pitchfan,
                        vec![
                            swing(80, 72, false),
                            swing(72, 64, true),
                            swing(64, 56, false),
                        ],
                    ),
                    T::Pitchfan,
                ));
                objects.push((
                    points(
                        PointsKind::GannBox,
                        vec![swing(50, 44, false), swing(36, 30, true)],
                    ),
                    T::GannBox,
                ));
                objects.push((
                    points(
                        PointsKind::GannFan,
                        vec![swing(28, 22, false), swing(12, 6, true)],
                    ),
                    T::GannFan,
                ));
            }
            7 => {
                // lines and channels
                objects.push((
                    points(
                        PointsKind::RegressionTrend,
                        vec![at(100, true), at(70, true)],
                    ),
                    T::RegressionTrend,
                ));
                objects.push((
                    points(
                        PointsKind::FlatTopBottom,
                        vec![
                            swing(68, 62, false),
                            swing(56, 50, false),
                            swing(62, 52, true),
                        ],
                    ),
                    T::FlatTopBottom,
                ));
                objects.push((
                    points(
                        PointsKind::DisjointChannel,
                        vec![
                            swing(48, 44, true),
                            swing(40, 36, true),
                            swing(48, 44, false),
                            swing(40, 36, false),
                        ],
                    ),
                    T::DisjointChannel,
                ));
                objects.push((
                    points(
                        PointsKind::SchiffPitchfork,
                        vec![
                            swing(34, 30, false),
                            swing(30, 24, true),
                            swing(24, 18, false),
                        ],
                    ),
                    T::SchiffPitchfork,
                ));
                objects.push((
                    points(
                        PointsKind::ModifiedSchiffPitchfork,
                        vec![
                            swing(20, 16, true),
                            swing(16, 12, false),
                            swing(12, 8, true),
                        ],
                    ),
                    T::ModifiedSchiffPitchfork,
                ));
                objects.push((
                    DrawingObject::HorizontalLine {
                        panel_id,
                        y_unit: at(90, true).y_unit,
                        x: at(90, true).x,
                        ray: true,
                    },
                    T::HorizontalLine,
                ));
            }
            8 => {
                // patterns and Elliott combinations
                let leg = |start: usize, count: usize, width: usize, first_high: bool| {
                    (0..count)
                        .map(|i| {
                            let from = start - i * width;
                            swing(from, from - width + 1, (i % 2 == 1) != first_high)
                        })
                        .collect::<Vec<_>>()
                };
                objects.push((
                    points(PointsKind::Cypher, leg(160, 5, 8, false)),
                    T::CypherPattern,
                ));
                objects.push((
                    points(PointsKind::TrianglePattern, leg(115, 4, 8, true)),
                    T::TrianglePattern,
                ));
                objects.push((
                    points(PointsKind::ThreeDrives, leg(80, 7, 5, false)),
                    T::ThreeDrives,
                ));
                objects.push((
                    points(PointsKind::ElliottDoubleCombo, leg(42, 4, 6, true)),
                    T::ElliottDoubleCombo,
                ));
                objects.push((
                    points(PointsKind::ElliottTripleCombo, leg(150, 6, 4, true)),
                    T::ElliottTripleCombo,
                ));
            }
            9 => {
                // info line, trend angle, cross line, gann square (cycles: set 10)
                objects.push((
                    points(
                        PointsKind::InfoLine,
                        vec![swing(80, 70, true), swing(60, 50, false)],
                    ),
                    T::InfoLine,
                ));
                objects.push((
                    points(
                        PointsKind::TrendAngle,
                        vec![swing(50, 44, true), swing(40, 30, false)],
                    ),
                    T::TrendAngle,
                ));
                objects.push((
                    points(PointsKind::Crossline, vec![at(25, true)]),
                    T::Crossline,
                ));
                objects.push((
                    points(
                        PointsKind::GannSquare,
                        vec![swing(35, 30, false), swing(20, 10, true)],
                    ),
                    T::GannSquare,
                ));
            }
            11 => {
                // drawings with their bell on: a horizontal line at the price (fires on the next cross), a
                // rectangle, a trend ray
                let last = bars[n - 1];
                let above = DrawingAnchor {
                    panel_id,
                    x: DrawingX::Time(last.time),
                    y_unit: scale.value_to_unit(last.close.to_f64()),
                };
                objects.push((
                    DrawingObject::HorizontalLine {
                        panel_id,
                        y_unit: above.y_unit,
                        x: above.x,
                        ray: false,
                    },
                    T::HorizontalLine,
                ));
                objects.push((
                    DrawingObject::Box {
                        start: swing(60, 50, true),
                        end: swing(40, 30, false),
                        extend_right: true,
                    },
                    T::Box,
                ));
                objects.push((
                    DrawingObject::Trendline {
                        start: swing(80, 60, true),
                        end: swing(40, 20, true),
                    },
                    T::Ray,
                ));
            }
            12 => {
                objects.push((
                    points(
                        PointsKind::FibSpiral,
                        vec![swing(60, 50, false), swing(50, 40, true)],
                    ),
                    T::FibSpiral,
                ));
                objects.push((
                    points(
                        PointsKind::FibWedge,
                        vec![
                            swing(110, 95, false),
                            swing(80, 70, true),
                            swing(70, 60, false),
                        ],
                    ),
                    T::FibWedge,
                ));
                objects.push((
                    points(
                        PointsKind::GannSquareFixed,
                        vec![swing(40, 34, false), swing(26, 20, true)],
                    ),
                    T::GannSquareFixed,
                ));
                objects.push((
                    points(
                        PointsKind::InsidePitchfork,
                        vec![
                            swing(30, 25, true),
                            swing(25, 18, false),
                            swing(18, 10, true),
                        ],
                    ),
                    T::InsidePitchfork,
                ));
            }
            10 => {
                objects.push((
                    points(PointsKind::CyclicLines, vec![at(80, true), at(68, true)]),
                    T::CyclicLines,
                ));
                objects.push((
                    points(
                        PointsKind::TimeCycles,
                        vec![swing(80, 70, false), at(60, false)],
                    ),
                    T::TimeCycles,
                ));
                objects.push((
                    points(
                        PointsKind::SineLine,
                        vec![swing(60, 50, true), swing(50, 40, false)],
                    ),
                    T::SineLine,
                ));
            }
            13 => {
                // shapes, freehand, notes
                let mut add = |kind: PointsKind, tool: T, pts: Vec<DrawingAnchor>, text: &str| {
                    objects.push((
                        DrawingObject::Points {
                            kind,
                            points: pts,
                            text: text.to_owned(),
                        },
                        tool,
                    ));
                };
                let wave = |from: usize, high: bool| -> Vec<DrawingAnchor> {
                    (0..24).rev().map(|i| at(from + i, high)).collect()
                };
                use PointsKind as K;
                add(K::Ellipse, T::Ellipse, vec![at(118, true), at(100, false)], "");
                add(
                    K::TriangleShape,
                    T::TriangleShape,
                    vec![at(95, false), at(84, true), at(74, false)],
                    "",
                );
                add(K::Arc, T::Arc, vec![at(70, false), at(48, false), at(59, true)], "");
                add(K::Brush, T::Brush, wave(24, true), "");
                add(K::Highlighter, T::Highlighter, wave(2, false), "");
                add(
                    K::Callout,
                    T::Callout,
                    vec![swing(60, 50, false), at(40, false)],
                    "Swept here",
                );
                add(K::PriceLabel, T::PriceLabel, vec![swing(30, 4, true)], "");
                add(K::ArrowUp, T::ArrowUp, vec![swing(30, 4, false)], "long");
                add(K::ArrowDown, T::ArrowDown, vec![swing(110, 80, true)], "");
            }
            4 => {
                // fixed range volume profile and TPO
                objects.push((
                    points(PointsKind::VolumeProfile, vec![at(110, true), at(62, true)]),
                    T::FixedRangeVolumeProfile,
                ));
                objects.push((
                    points(PointsKind::Tpo, vec![at(55, true), at(8, true)]),
                    T::FixedRangeTpo,
                ));
            }
            _ => {
                // Wyckoff accumulation labels, H&S, Elliott correction
                let mut w = Vec::new();
                let highs = [false, false, true, false, true, false, false, true, false];
                for (i, high) in highs.iter().enumerate() {
                    let from = 150 - i * 12;
                    w.push(swing(from, from - 11, *high));
                }
                objects.push((
                    points(PointsKind::WyckoffAccumulation, w),
                    T::WyckoffAccumulation,
                ));
                let mut hs = Vec::new();
                for i in 0..7 {
                    let from = 40 - i * 5;
                    hs.push(swing(from + 4, from.saturating_sub(1).max(1), i % 2 == 1));
                }
                objects.push((
                    points(PointsKind::HeadAndShoulders, hs),
                    T::HeadAndShoulders,
                ));
            }
        }
        // VAYNEX_DEBUG_OPACITY=N: the sample drawings and every indicator at N %
        let opacity = std::env::var("VAYNEX_DEBUG_OPACITY")
            .ok()
            .and_then(|v| v.trim().parse::<u8>().ok());
        for (object, tool) in objects {
            let mut style = settings.style_defaults.style_for(tool);
            // the triangle and the price label of set 13: 1h and longer only
            if set == 13 && matches!(tool, T::TriangleShape | T::PriceLabel) {
                style.shown_on.from_ms = 3_600_000;
            }
            if let Some(opacity) = opacity {
                style.opacity = opacity;
            }
            self.drawings.tools.debug_push(object, style);
        }
        if let Some(percent) = opacity {
            let ids: Vec<_> = self
                .indicators
                .instances
                .instances()
                .iter()
                .map(|instance| instance.id)
                .collect();
            for id in ids {
                let _ = self.apply_command(ChartCommand::indicator_style(
                    IndicatorStyleCommand::Opacity { id, percent },
                ));
            }
        }
        if set == 11 {
            self.drawings.tools.debug_bells();
        }
        if set == 1 || set == 4 {
            // the fib (the volume profile) selected with its settings open (screenshot of the
            // toolbar and panel)
            self.drawings.tools.debug_select_first_with_settings();
        }
        self.apply_drawing_update(DrawingUpdate::AtomicEdit);
    }

    fn primary_series_style(&self) -> Option<persisted::PrimarySeriesStyle> {
        self.data
            .base_series()
            .map(|series| persisted::PrimarySeriesStyle {
                color: series.color(),
                line_width: series.line_width(),
                stroke_style: series.stroke_style(),
            })
    }

    pub fn settings_snapshot(&self) -> SettingsSnapshot {
        let studies = self.studies.snapshot();
        SettingsSnapshot {
            primary_scale_inverted: self.viewport.primary_scale_inverted,
            primary_series_style: self.primary_series_style(),
            options: self.options,
            panels: self
                .indicators
                .composition
                .panels
                .iter()
                .map(persisted::panel_config_from_spec)
                .collect(),
            splits: self.indicators.composition.splits.clone(),
            active_studies: studies.active,
            study_configs: studies.configs,
            tpo_profile_edits: studies.edits,
            indicator_instances: self.indicators.instances.instances().to_vec(),
        }
    }

    /// "VAYNEX DOM (order book)" is on the chart: it streams the full book.
    pub fn dom_book_wanted(&self) -> bool {
        self.indicators
            .instances
            .instances()
            .iter()
            .any(|instance| {
                instance.kind.as_str() == crate::widget::chart::kline::dom_histogram::ID
            })
    }

    /// A new book from the depth stream (VAYNEX DOM); redraws a few times a second at most.
    pub fn insert_depth(
        &mut self,
        depth: &std::sync::Arc<exchange::depth::Depth>,
        update_t: UnixMs,
    ) {
        if !self.dom_book_wanted() {
            self.dom_book = None;
            return;
        }
        if self
            .dom_book
            .get_or_insert_default()
            .on_depth(depth, update_t)
        {
            self.render_invalidation.request_data_redraw();
            self.redraw_data_if_due(Instant::now());
        }
    }

    /// The markets "VAYNEX Market Delta" listens to: (asset, `market_flow::VENUES` index).
    pub fn market_flow_wants(&self) -> Vec<(String, usize)> {
        let Some(instance) = self
            .indicators
            .instances
            .instances()
            .iter()
            .find(|instance| instance.kind.as_str() == crate::market_flow::ID)
        else {
            return Vec::new();
        };
        let Some(asset) = crate::market_flow::asset_of(&self.data.base_ticker().ticker.to_string())
        else {
            return Vec::new();
        };
        crate::market_flow::VENUES
            .iter()
            .enumerate()
            .filter(|(_, venue)| {
                instance
                    .config
                    .value()
                    .get(venue.input)
                    .and_then(|v| v.as_bool())
                    .unwrap_or(venue.on)
            })
            .map(|(i, _)| (asset.clone(), i))
            .collect()
    }

    /// The base asset ("XAU") whose OKX / Bybit books the DOM adds, while it is on and asks
    /// for any of them.
    pub fn venue_book_base(&self) -> Option<String> {
        let [okx, bybit, .., hyperliquid] = self.dom_sources()?;
        if !okx && !bybit && !hyperliquid {
            return None;
        }
        exchange::adapter::venue_books::base_of(self.data.base_ticker())
    }

    /// The spot books (Coinbase, Binance spot, Bitstamp, Bitfinex) the DOM adds, with their base asset.
    pub fn spot_book_wants(&self) -> Vec<(String, exchange::adapter::venue_books::Venue)> {
        use exchange::adapter::venue_books::Venue;
        let Some([_, _, coinbase, binance_spot, bitstamp, bitfinex, _]) = self.dom_sources() else {
            return Vec::new();
        };
        let Some(base) = exchange::adapter::venue_books::base_of(self.data.base_ticker()) else {
            return Vec::new();
        };
        [
            (coinbase, Venue::Coinbase),
            (binance_spot, Venue::BinanceSpot),
            (bitstamp, Venue::Bitstamp),
            (bitfinex, Venue::Bitfinex),
        ]
        .into_iter()
        .filter(|(on, _)| *on)
        .map(|(_, venue)| (base.clone(), venue))
        .collect()
    }

    /// The DOM's other-exchange switches (OKX, Bybit, Coinbase, Binance spot), while the DOM
    /// is on.
    fn dom_sources(&self) -> Option<[bool; 7]> {
        let dom = self
            .indicators
            .instances
            .instances()
            .iter()
            .find(|instance| {
                instance.kind.as_str() == crate::widget::chart::kline::dom_histogram::ID
            })?;
        let on = |name: &str| {
            dom.config
                .value()
                .get(name)
                .and_then(|v| v.as_bool())
                .unwrap_or(true)
        };
        Some([
            on("src_okx"),
            on("src_bybit"),
            on("src_coinbase"),
            on("src_binance_spot"),
            on("src_bitstamp"),
            on("src_bitfinex"),
            on("src_hyperliquid"),
        ])
    }

    /// Another exchange's book for the DOM.
    pub fn insert_venue_book(&mut self, book: &exchange::adapter::venue_books::VenueBook) {
        use exchange::adapter::venue_books::Venue;
        let wanted = match book.venue {
            Venue::Coinbase | Venue::BinanceSpot | Venue::Bitstamp | Venue::Bitfinex => self
                .spot_book_wants()
                .into_iter()
                .any(|(base, venue)| venue == book.venue && base == book.base),
            Venue::Okx | Venue::Bybit | Venue::Hyperliquid => {
                self.venue_book_base().as_deref() == Some(book.base.as_str())
            }
        };
        if !wanted {
            return;
        }
        self.dom_book.get_or_insert_default().on_venue(book.clone());
        self.render_invalidation.request_data_redraw();
        self.redraw_data_if_due(Instant::now());
    }

    /// The market whose other venues this chart merges (`crate::gold_venues`): the XAUUSD or
    /// US100 CFD's on a time basis, not in Bar Replay.
    pub fn venue_market(&self) -> Option<crate::gold_venues::Market> {
        crate::gold_venues::Market::of(&self.data.base_ticker().ticker)
            .filter(|_| self.replay.is_none() && self.basis.is_time())
    }

    fn takes_gold(&self) -> bool {
        self.venue_market() == Some(crate::gold_venues::Market::Gold)
    }

    /// Whether an indicator that counts the other venues' trades is on this chart.
    fn venue_volume_indicators(&self) -> Vec<data::chart::kline::IndicatorInstanceId> {
        self.indicators
            .selected_indicators()
            .into_iter()
            .filter(|id| {
                self.indicators.indicator_kind(*id).is_some_and(|kind| {
                    data::chart::kline::indicators::scripting::VENUE_VOLUME.contains(&kind.as_str())
                })
            })
            .collect()
    }

    /// Whether a zone indicator that reads higher-time-frame volume is on this chart.
    fn shows_zones(&self) -> bool {
        self.indicators.selected_indicators().into_iter().any(|id| {
            self.indicators
                .indicator_kind(id)
                .is_some_and(|kind| crate::gold_zone_volume::ZONES.contains(&kind.as_str()))
        })
    }

    /// The Gold Plans on this chart: they read the merged flow.
    fn gold_plans(&self) -> Vec<data::chart::kline::IndicatorInstanceId> {
        self.indicators
            .selected_indicators()
            .into_iter()
            .filter(|id| {
                self.indicators.indicator_kind(*id).is_some_and(|kind| {
                    kind.as_str() == data::chart::kline::indicators::scripting::GOLD_PLANS
                })
            })
            .collect()
    }

    /// Recomputes the Gold Plans after past trades of the other venues came in or left. Live
    /// ones that arrive after their candle closed do not: a signal given at the close stays.
    fn refresh_gold_plans(&mut self) {
        let ids = self.gold_plans();
        if !ids.is_empty() {
            self.indicators.mark_with_dependents(
                &self.data,
                &ids,
                IndicatorRebuildReason::HistoricalDataChanged(
                    data::chart::kline::IndicatorUpdateScope::Full,
                ),
            );
        }
    }

    /// Spans of stored other-venue trades this chart still needs (epoch, from, to, from where
    /// single trades are needed): sums per minute for the bars' volume, single trades where the
    /// chart has its own (the footprint).
    pub fn gold_venue_history_wants(&mut self) -> Vec<(uuid::Uuid, u64, u64, u64)> {
        let Some(market) = self.venue_market() else {
            return Vec::new();
        };
        if self.takes_gold() && self.shows_zones() {
            crate::gold_zone_volume::want(data::htf_key(&self.data.base_ticker()));
        }
        let wants = self.venue_wants(market);
        if self.takes_gold() {
            self.tend_gold_plans();
        }
        wants
    }

    /// Runs the Gold Plans again once what they read has changed (every 30 s while a long
    /// history comes in), and notes from when on their bars close on complete data.
    fn tend_gold_plans(&mut self) {
        let plans = !self.gold_plans().is_empty();
        let m1 = self.basis == Basis::Time(exchange::Timeframe::M1);
        if plans && m1 {
            crate::gold_history::keep_ready();
        }
        let replay = data::chart::kline::indicators::scripting::gold_live::replay_version();
        let loading = self.trades_loading();
        let rebuilding = self.indicators.needs_rebuild();
        let Some(series) = self.data.base_series_mut() else {
            return;
        };
        let has_bars = series.candle_span().is_some();
        let span = &mut series.venue_span;
        let quiet = span.quiet() && !loading && has_bars;
        if m1 && self.gold_replay != replay {
            self.gold_replay = replay;
            if quiet && span.settled_since.is_some() {
                // only the first days of the chart change: its live bars stay good
                self.refresh_gold_plans();
                return;
            }
            span.plans_stale = true;
        }
        if plans
            && span.plans_stale
            && has_bars
            && (quiet || span.plans_at.is_none_or(|at| at.elapsed().as_secs() >= 30))
        {
            span.plans_stale = false;
            span.plans_at = Some(Instant::now());
            span.settled_since = None;
            self.refresh_gold_plans();
            return;
        }
        if !quiet || span.plans_stale {
            if span.settled_since.take().is_some() {
                log::debug!("gold plans: data coming in (trades or candles: {loading})");
            }
        } else if span.settled_since.is_none() && !rebuilding {
            // (a rebuild under way may still be over what was there before)
            span.settled_since = Some(exchange::clock::now_ms() as i64);
            if std::env::var_os("VAYNEX_DEBUG_GOLD_VENUES").is_some() {
                self.check_venue_totals();
            }
        }
    }

    /// Debug: the other venues' volume on the chart against the store's for the same bars, up to
    /// ten minutes ago.
    fn check_venue_totals(&self) {
        let Basis::Time(timeframe) = self.basis else {
            return;
        };
        let end = UnixMs::new(exchange::clock::now_ms().saturating_sub(600_000))
            .floor_to_in(timeframe, self.data.base_ticker().exchange().trading_day());
        let Some(series) = self.data.base_series() else {
            return;
        };
        let mut chart = 0.0;
        let mut bars = std::collections::BTreeSet::new();
        for point in series.points() {
            let time = point.kline.time;
            let [buy, sell] = point.footprint.venue_volume();
            if time < end && buy + sell > 0.0 {
                chart += buy + sell;
                bars.insert(time);
            }
        }
        let Some(first) = bars.first().copied() else {
            return;
        };
        let day = self.data.base_ticker().exchange().trading_day();
        std::thread::spawn(move || {
            let stored: f64 = crate::gold_venues::load(
                crate::gold_venues::Market::Gold,
                first.as_u64(),
                end.as_u64().saturating_sub(1),
                0,
            )
            .iter()
            .filter(|t| bars.contains(&t.time.floor_to_in(timeframe, day)))
            .map(|t| t.qty.to_f64())
            .sum();
            log::info!(
                "gold venues: {} bars hold {chart:.0}, the store {stored:.0} ({:+.4}%)",
                bars.len(),
                100.0 * (chart / stored - 1.0)
            );
        });
    }

    /// Still loading its candles or trades.
    pub fn is_loading(&self) -> bool {
        self.cache_restore.is_some()
            || self
                .data
                .base_series()
                .is_none_or(|series| series.is_empty())
            || self.trades_loading()
            || !self.venue_parts.1.is_empty()
    }

    /// Still loading its candles or trades, or calculating its indicators.
    pub fn is_busy(&self) -> bool {
        self.is_loading()
            || self.is_calculating()
            || self.indicators.needs_rebuild()
    }

    pub fn is_calculating(&self) -> bool {
        self.indicators.pending_rebuild_job().is_some()
    }

    fn trades_loading(&self) -> bool {
        self.fetch.pending_requests().any(|(_, range)| {
            matches!(
                range,
                crate::connector::fetcher::FetchRange::Trades(..)
                    | crate::connector::fetcher::FetchRange::Kline(..)
            )
        })
    }

    fn venue_wants(
        &mut self,
        market: crate::gold_venues::Market,
    ) -> Vec<(uuid::Uuid, u64, u64, u64)> {
        use data::chart::venue_span;
        let Basis::Time(timeframe) = self.basis else {
            return Vec::new();
        };
        if self.trades_loading() {
            return Vec::new();
        }
        let volume = timeframe.to_milliseconds() >= 60_000
            && timeframe.to_milliseconds() <= venue_span::MAX_VOLUME_FRAME_MS
            && crate::gold_venues::in_volume()
            && !self.venue_volume_indicators().is_empty();
        let now = exchange::clock::now_ms();
        let day = self.data.base_ticker().exchange().trading_day();
        let Some(series) = self.data.base_series_mut() else {
            return Vec::new();
        };
        let Some((first, last)) = series.candle_span() else {
            return Vec::new();
        };
        let first = first.as_u64();
        let end = last.offset_by_timeframe(timeframe, 1).as_u64();
        // the footprint: from the start of the bar its own trades begin in
        let detail = series.trade_time_range().map_or(u64::MAX, |(from, _)| {
            from.floor_to_in(timeframe, day).as_u64().max(first)
        });
        let mut from = detail;
        if volume {
            // whole bars only
            let oldest = now.saturating_sub(venue_span::HISTORY_DAYS * 86_400_000);
            let bar = timeframe.to_milliseconds();
            from = from.min(first.max(oldest.div_ceil(bar) * bar));
        }
        let to = now.min(end.saturating_sub(1));
        let generation = crate::gold_venues::generation();
        if from.saturating_add(10_000) >= to {
            // nothing to show (any more): the switches in Settings may have changed that
            if series.venue_span.generation != generation {
                series.venue_span.generation = generation;
                series.reset_venue_trades();
                self.refresh_venue_volume(Some(0));
                self.render_invalidation.invalidate();
            }
            return Vec::new();
        }
        crate::gold_venue_archive::want(market, from);
        let resting = self.rest.is_due_later(self.rest.venues);
        let span = &mut series.venue_span;
        let new = if resting {
            Vec::new()
        } else {
            let (new, seen) = crate::gold_venues::arrivals(market, span.seen);
            span.seen = seen;
            if !new.is_empty() {
                self.rest.venues = Some(Instant::now());
            }
            new
        };
        if span.generation != generation {
            span.restart();
            span.generation = generation;
            span.detail_from = detail;
        } else {
            for (a, b) in new {
                span.mark_stale(a, b);
            }
            // the chart's own trades reach further back now: single trades there, not sums
            if detail < span.detail_from {
                span.mark_stale(detail, span.detail_from.saturating_sub(1));
                span.detail_from = detail;
            }
        }
        let epoch = span.epoch();
        let mut wants: Vec<_> = span
            .wants(from, to, now)
            .into_iter()
            .map(|(a, b)| (epoch, a, b, detail))
            .collect();
        if wants.is_empty() && !resting {
            let bar = |t: u64| {
                let start = UnixMs::new(t).floor_to_in(timeframe, day);
                let next = start.offset_by_timeframe(timeframe, 1).as_u64();
                (start.as_u64(), next.saturating_sub(1))
            };
            wants.extend(
                span.refreshes(now, bar)
                    .into_iter()
                    .map(|r| (r.id, r.from, r.to, detail)),
            );
            if !wants.is_empty() {
                self.rest.venues = Some(Instant::now());
            }
        }
        wants
    }

    pub fn venue_shape(&self) -> Option<crate::gold_venues::Shape> {
        let (Basis::Time(timeframe), Some(series)) = (self.basis, self.data.base_series()) else {
            return None;
        };
        Some(crate::gold_venues::Shape {
            ticker: self.data.base_ticker(),
            timeframe,
            step: series.tick_size(),
        })
    }

    fn insert_venue_load(&mut self, load: crate::gold_venues::Load) {
        let bars = match load {
            crate::gold_venues::Load::Trades(trades) => {
                self.insert_venue_trades(&trades, false);
                return;
            }
            crate::gold_venues::Load::Bars(bars) => bars,
        };
        if self.venue_market().is_none() {
            return;
        }
        let Some(series) = self.data.base_series_mut() else {
            return;
        };
        self.venue_parts = (series.venue_span.epoch(), bars);
        self.take_venue_part();
    }

    /// Takes the next bars of the other venues' load, a ms or two of work; whether there were any.
    pub fn take_venue_part(&mut self) -> bool {
        const PRICES: usize = 6_000;
        if self.venue_parts.1.is_empty() {
            return false;
        }
        let Some(series) = self
            .data
            .base_series_mut()
            .filter(|series| series.venue_span.epoch() == self.venue_parts.0)
        else {
            // for bars the chart no longer shows
            self.venue_parts = Default::default();
            return true;
        };
        let started = Instant::now();
        let (added, closed) = series.insert_venue_bars(self.venue_parts.1.take_part(PRICES));
        self.venue_trades_in(added, closed, false, started);
        true
    }

    /// Stored other-venue trades asked for by `gold_venue_history_wants`.
    pub fn insert_venue_history(&mut self, epoch: uuid::Uuid, load: crate::gold_venues::Load) {
        // a load before this one goes in first: this one may replace some of it
        while self.take_venue_part() {}
        let Some(series) = self.data.base_series_mut() else {
            return;
        };
        if let Some((refresh, held)) = series.venue_span.refreshed(epoch) {
            series.venue_span.plans_stale = true;
            series.clear_venue_trades_in(refresh.from, refresh.to);
            self.insert_venue_load(load);
            // on the CFD's level already
            self.add_venue_trades(held, true);
            return;
        }
        if series.venue_span.epoch() != epoch {
            return;
        }
        let held = series.venue_span.replaced();
        series.venue_span.plans_stale |= held.is_some() || !load.is_empty();
        if held.is_some() {
            series.clear_venue_trades();
        }
        self.insert_venue_load(load);
        if let Some(held) = held {
            // on the CFD's level already
            self.add_venue_trades(held, true);
            self.refresh_venue_volume(Some(0));
            self.render_invalidation.invalidate();
        }
    }

    /// Other venues' trades (on Binance's level): volume added to the footprint as
    /// shown, to the volume / CVD indicators and to the Gold Plans. Candles and the other
    /// indicators keep Binance's trades alone.
    pub fn insert_venue_trades(&mut self, trades: &[exchange::Trade], live: bool) {
        if self.venue_market().is_none() {
            return;
        }
        let trades = crate::gold_venues::on_cfd_level(&self.data.base_ticker(), trades);
        self.add_venue_trades(trades, live);
    }

    fn add_venue_trades(&mut self, mut trades: Vec<exchange::Trade>, live: bool) {
        let Some(series) = self.data.base_series_mut() else {
            return;
        };
        if live {
            series.venue_span.take_live(&mut trades);
        }
        let started = Instant::now();
        let (added, closed) = series.insert_venue_trades(&trades);
        self.venue_trades_in(added, closed, live, started);
    }

    /// `added` trades of other venues came in, `closed` = the first closed bar among them.
    fn venue_trades_in(
        &mut self,
        added: usize,
        closed: Option<usize>,
        live: bool,
        started: Instant,
    ) {
        if std::env::var_os("VAYNEX_DEBUG_GOLD_VENUES").is_some() {
            log::info!(
                "gold venues: chart took {added} trades in {:.1} ms, live {live}",
                started.elapsed().as_secs_f64() * 1000.0
            );
        }
        if added == 0 {
            return;
        }
        self.refresh_venue_volume(closed);
        if live {
            self.render_invalidation.request_data_redraw();
            self.redraw_data_if_due(Instant::now());
        } else {
            self.render_invalidation.invalidate();
        }
    }

    /// Recomputes the volume / CVD indicators from bar `from` on, when closed bars changed (the
    /// forming bar is computed again with every trade of the chart's own).
    fn refresh_venue_volume(&mut self, from: Option<usize>) {
        let Some(from) = from else {
            return;
        };
        let ids = self.venue_volume_indicators();
        if ids.is_empty() || !crate::gold_venues::in_volume() && from > 0 {
            return;
        }
        self.indicators.mark_with_dependents(
            &self.data,
            &ids,
            IndicatorRebuildReason::HistoricalDataChanged(
                data::chart::kline::IndicatorUpdateScope::From(from),
            ),
        );
    }

    /// The chart's live trades, for the book's iceberg / pulled-wall reads.
    pub fn dom_book_trades(&mut self, ticker_info: TickerInfo, trades: &[exchange::Trade]) {
        if ticker_info == self.data.base_ticker()
            && let Some(book) = self.dom_book.as_mut()
        {
            book.on_trades(trades);
        }
    }

    pub fn desired_streams(&self) -> Vec<StreamKind> {
        let mut streams = self.desired_streams_inner();
        if self.dom_book_wanted() {
            streams.push(crate::screen::dashboard::book_stream(
                self.data.base_ticker(),
            ));
        }
        streams
    }

    fn desired_streams_inner(&self) -> Vec<StreamKind> {
        match self.basis {
            Basis::Time(timeframe) => {
                let mut streams = Vec::new();

                // Always stream trades: the forming candle moves on every tick (MT5 / TradingView
                // behaviour) instead of waiting for the exchange's timed kline pushes.
                streams.push(StreamKind::Trades {
                    ticker_info: self.data.base_ticker(),
                });
                streams.extend(self.data.selected_tickers().into_iter().map(|ticker_info| {
                    StreamKind::Kline {
                        ticker_info,
                        timeframe,
                    }
                }));

                streams.extend(self.studies.additional_streams(self.basis, &self.data));
                streams
            }
            Basis::Tick(_) | Basis::Event(_) => vec![StreamKind::Trades {
                ticker_info: self.data.base_ticker(),
            }],
        }
    }

    pub fn serializable_config(&self) -> persisted::Config {
        let drawings = self.live_drawings.as_ref().unwrap_or(&self.drawings);
        persisted::Config {
            selected_preset: self.selected_preset,
            settings: self.settings_snapshot(),
            drawings: drawings.tools.time_drawings().to_vec(),
            active_drawing_tool: drawings.tools.active_tool(),
            floating_toolbar_position: drawings.floating_toolbar.position,
            drawing_sidebar_visible: self.drawing_sidebar_visible,
            series: self
                .data
                .series()
                .iter()
                .filter(|series| series.ticker_info != self.data.base_ticker())
                .map(|series| {
                    let color = series.color();
                    persisted::SeriesConfig {
                        ticker: series.ticker_info.ticker,
                        color: match color {
                            SeriesColor::Custom(color) => Some(color),
                            SeriesColor::Theme(_) => None,
                        },
                        accent: color.accent_value(),
                        shade: color
                            .theme_color()
                            .map_or(data::config::theme::ThemeColorShade::Base, |color| {
                                color.shade
                            }),
                        line_width: series.line_width(),
                        stroke_style: series.stroke_style(),
                    }
                })
                .collect(),
        }
    }
}

impl From<KlineWidgetEvent> for Message {
    fn from(event: KlineWidgetEvent) -> Self {
        Self::Chart(event)
    }
}

fn cache_reconcile_start(info: TickerInfo, timeframe: exchange::Timeframe, last: UnixMs) -> UnixMs {
    let closed_bars = if uses_binance_linear_trades(info)
        && !exchange::adapter::convert::is_convert(&info.ticker)
    {
        // Reconcile the most recent confirmed native candles in the normal
        // top-up request, inside a single 500-bar page when the cache is current.
        (86_400_000 / timeframe.to_milliseconds()).clamp(3, 288)
    } else {
        3
    };
    crate::kline_cache::repair_from(
        &info,
        timeframe,
        last.offset_by_timeframe(timeframe, -(closed_bars as i64)),
    )
}

fn uses_binance_linear_trades(info: TickerInfo) -> bool {
    info.exchange() == exchange::adapter::Exchange::BinanceLinear
}

fn opening_footprint_prefix(
    basis: Basis,
    ticker: TickerInfo,
    first: UnixMs,
    first_id: u64,
) -> Option<(UnixMs, UnixMs, u64)> {
    let Basis::Time(timeframe) = basis else {
        return None;
    };
    if first_id == 0 {
        return None;
    }
    let from = first.floor_to_in(timeframe, ticker.exchange().trading_day());
    // The last included timestamp can equal the first live trade's timestamp.
    // The fetch uses its ID as the exclusive end to avoid duplicate volume.
    Some((from, first.saturating_add(1), first_id))
}

#[test]
fn opening_footprint_prefix_keeps_the_boundary_millisecond() {
    use exchange::Ticker;
    let ticker = TickerInfo::new(
        Ticker::new("BTCUSDT", exchange::adapter::Exchange::BinanceLinear),
        0.1,
        0.001,
        None,
    );
    assert_eq!(
        opening_footprint_prefix(
            Basis::Time(exchange::Timeframe::M1),
            ticker,
            UnixMs::new(96_115),
            42
        ),
        Some((UnixMs::new(60_000), UnixMs::new(96_116), 42))
    );
    let trade = UnixMs::new(1_796_620_001_345);
    for timeframe in exchange::Timeframe::KLINE {
        assert_eq!(
            opening_footprint_prefix(Basis::Time(timeframe), ticker, trade, 42),
            Some((trade.floor_to(timeframe), trade.saturating_add(1), 42))
        );
    }
}

/// Build the new candle from the first real prints while the venue's OHLC update is in flight.
fn next_traded_bar(
    timeframe: exchange::Timeframe,
    trading_day: exchange::TradingDay,
    current: UnixMs,
    trades: &[exchange::Trade],
) -> Option<exchange::Kline> {
    let last = trades.iter().max_by_key(|trade| trade.time)?;
    let time = last.time.floor_to_in(timeframe, trading_day);
    if time <= current {
        return None;
    }
    let in_bar = || trades.iter().filter(move |trade| trade.time >= time);
    let first = in_bar().min_by_key(|trade| trade.time)?;
    let (high, low, buy, sell) = in_bar().fold(
        (
            first.price,
            first.price,
            exchange::unit::qty::Qty::from_units(0),
            exchange::unit::qty::Qty::from_units(0),
        ),
        |(high, low, buy, sell), trade| {
            (
                high.max(trade.price),
                low.min(trade.price),
                if trade.is_sell { buy } else { buy + trade.qty },
                if trade.is_sell {
                    sell + trade.qty
                } else {
                    sell
                },
            )
        },
    );
    Some(exchange::Kline {
        time,
        open: first.price,
        high,
        low,
        close: last.price,
        volume: exchange::Volume::BuySell(buy, sell),
    })
}

#[cfg(test)]
#[test]
fn btc_trade_rollover_uses_real_open_and_respects_timeframe_boundaries() {
    let trade = |time, price| exchange::Trade {
        aggregate_id: 0,
        time: UnixMs::new(time),
        price: exchange::unit::price::Price::from_f64(price),
        qty: exchange::unit::qty::Qty::from_f64(1.0),
        is_sell: false,
    };
    let current = UnixMs::new(0);
    let mixed = [
        trade(299_999, 100.0),
        trade(300_000, 102.0),
        trade(300_001, 101.0),
    ];
    for frame in [exchange::Timeframe::M1, exchange::Timeframe::M5] {
        let bar = next_traded_bar(frame, exchange::TradingDay::Utc, current, &mixed).unwrap();
        assert_eq!(bar.time, UnixMs::new(300_000));
        assert_eq!(bar.open.to_f64(), 102.0);
        assert_eq!(bar.close.to_f64(), 101.0);
        assert_eq!(bar.volume.total().to_f64(), 2.0);
        assert!(next_traded_bar(frame, exchange::TradingDay::Utc, bar.time, &mixed).is_none());
    }
}

#[derive(Clone, Copy)]
struct TradeReconnectGap {
    last: UnixMs,
    last_id: u64,
    first_after: Option<(UnixMs, u64)>,
}

#[cfg(test)]
#[test]
fn footprint_reconnect_uses_first_live_trade_as_the_exclusive_end() {
    use exchange::unit::{Price, Qty};
    let mut gap = TradeReconnectGap {
        last: UnixMs::new(10_000),
        last_id: 0,
        first_after: None,
    };
    assert!(gap.range().is_none());
    let batch = [10_350, 10_120, 9_999].map(|time| exchange::Trade {
        aggregate_id: 0,
        time: UnixMs::new(time),
        price: Price::from_f64(100.0),
        qty: Qty::from_f64(1.0),
        is_sell: false,
    });
    gap.observe_live(&batch);
    gap.observe_live(&batch[..1]);
    assert_eq!(
        gap.range(),
        Some((UnixMs::new(10_001), UnixMs::new(10_120)))
    );
}

#[cfg(test)]
#[test]
fn reconnect_keeps_missing_ids_when_both_boundaries_share_a_timestamp() {
    let time = UnixMs::new(10_000);
    let mut gap = TradeReconnectGap {
        last: time,
        last_id: 90,
        first_after: None,
    };
    gap.observe_live(&[exchange::Trade {
        aggregate_id: 93,
        time,
        price: exchange::unit::Price::from_units(0),
        qty: exchange::unit::Qty::ZERO,
        is_sell: false,
    }]);
    assert_eq!(gap.ids(), Some((91, 93)));
    assert_eq!(gap.range(), Some((time, time.saturating_add(1))));
}

impl TradeReconnectGap {
    fn observe_live(&mut self, trades: &[exchange::Trade]) {
        if self.first_after.is_none() {
            self.first_after = trades
                .iter()
                .filter(|trade| {
                    if self.last_id > 0 && trade.aggregate_id > 0 {
                        trade.aggregate_id > self.last_id
                    } else {
                        trade.time > self.last
                    }
                })
                .map(|trade| (trade.time, trade.aggregate_id))
                .min();
        }
    }

    fn ids(self) -> Option<(u64, u64)> {
        let (_, next) = self.first_after?;
        (self.last_id > 0 && next > self.last_id).then_some((self.last_id.saturating_add(1), next))
    }

    fn range(self) -> Option<(UnixMs, UnixMs)> {
        let (first_after, _) = self.first_after?;
        match self.ids() {
            Some((first, end)) if first < end => {
                Some((self.last.min(first_after), first_after.saturating_add(1)))
            }
            Some(_) => Some((first_after, first_after)),
            None => Some((self.last.saturating_add(1), first_after)),
        }
    }
}

enum CacheRestore {
    Queued(uuid::Uuid),
    Reading(uuid::Uuid),
    Applying {
        bars: Vec<exchange::Kline>,
        next: Instant,
    },
}

struct RenderInvalidation {
    revision: u64,
    last_invalidated_at: Instant,
    data_redraw_pending: bool,
}

impl RenderInvalidation {
    fn new() -> Self {
        Self {
            revision: 0,
            last_invalidated_at: Instant::now(),
            data_redraw_pending: false,
        }
    }

    fn revision(&self) -> u64 {
        self.revision
    }

    fn invalidate(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.last_invalidated_at = Instant::now();
        self.data_redraw_pending = false;
    }

    fn request_data_redraw(&mut self) {
        self.data_redraw_pending = true;
    }

    fn flush_data_redraw_if_due(&mut self, now: Instant) {
        if self.data_redraw_pending
            && now.saturating_duration_since(self.last_invalidated_at)
                >= MIN_FULL_CACHE_REFRESH_INTERVAL
        {
            self.invalidate();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct DataRequirements {
    trades: bool,
    open_interest: bool,
}

pub enum ChartCommand {
    SetBasis(Basis),
    SetTradeDataEnabled(bool),
    SetLegendVisibility(LegendVisibility),

    SetPriceChartType {
        kind: data::chart::kline::PriceChartType,
        period: Option<data::aggr::EventBars>,
    },
    SetCandlestickConfig {
        config: CandlestickConfig,
    },
    ResetCandlestickSettings,
    SetCandlestickMark {
        mark: MarkKind,
    },
    SetCandlestickVisible {
        visible: bool,
    },

    SetFootprintVisible {
        visible: bool,
    },
    SetFootprintClusterKind {
        kind: ClusterKind,
    },
    SetFootprintClusterScaling {
        scaling: ClusterScaling,
    },
    SetFootprintImbalanceConfig {
        config: FootprintImbalanceConfig,
    },
    SetFootprintPocConfig {
        config: FootprintPocConfig,
    },
    SetFootprintStatsConfig {
        config: data::chart::kline::FootprintStatsConfig,
    },
    SetFootprintReadsConfig {
        config: FootprintReadsConfig,
    },
    /// Mode, display and colours: the whole footprint configuration at once.
    SetFootprintConfig {
        config: data::chart::kline::FootprintConfig,
    },
    ResetFootprintSettings,
    SetTickMultiplier {
        multiplier: TickMultiplier,
    },

    AddIndicator(IndicatorId),
    AddIndicatorOnSource {
        kind: IndicatorId,
        input_id: String,
        source: IndicatorOutputRef,
    },
    RemoveIndicator(IndicatorInstanceId),
    Indicator(IndicatorCommand),
    Study(StudyCommand),
    StudyInteraction(StudyObjectEvent),

    ToggleComparisonVisibility {
        ticker_info: TickerInfo,
    },
    SetSeriesColor {
        ticker_info: TickerInfo,
        color: SeriesColor,
    },
    SetSeriesLineWidth {
        ticker_info: TickerInfo,
        width: u8,
    },
    SetSeriesStrokeStyle {
        ticker_info: TickerInfo,
        stroke_style: LineStrokeStyle,
    },
    ResetSeriesSettings {
        ticker_info: TickerInfo,
    },
    AddTicker {
        ticker_info: TickerInfo,
    },
    RemoveTicker {
        ticker_info: TickerInfo,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum UpdatePolicy {
    Redraw,
    DeferredReconfigure,
    ImmediateReconfigure,
}

impl ChartCommand {
    fn indicator_input(command: IndicatorInputCommand) -> Self {
        Self::Indicator(IndicatorCommand::InputChanged(command))
    }

    fn indicator_style(command: IndicatorStyleCommand) -> Self {
        Self::Indicator(IndicatorCommand::StyleChanged(command))
    }
}

/// Alert settings acting on a chart's alert line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertLineCommand {
    Enable(bool),
    Remove,
}

/// Which right-click menu is open, with what its entries need to know.
#[derive(Clone)]
enum ContextMenu {
    /// `alert_at`: the price under the click ("Add alert at …"), None off the price chart.
    Chart {
        footprint_visible: bool,
        oi_zones: bool,
        alert_at: Option<String>,
        log: bool,
        inverted: bool,
    },
    Indicator {
        id: IndicatorInstanceId,
        name: String,
        visible: bool,
    },
    Drawing {
        locked: bool,
    },
    AlertLine {
        on: bool,
    },
}

/// TradingView-style right-click menu. A transparent layer behind it closes the menu on any
/// click outside, so it never traps the chart. Opened near the pane's right or bottom edge it
/// opens to the left / upwards, so it stays whole inside the pane (its shortcuts were cut off).
fn context_menu_overlay<'a>(at: iced::Point, menu: ContextMenu) -> iced::Element<'a, Message> {
    // the menu's size: 230 wide plus padding; ~29 px a row, ~5 a separator
    let (rows, separators) = match &menu {
        ContextMenu::Chart { alert_at, .. } => (if alert_at.is_some() { 21.0 } else { 18.0 }, 6.0),
        ContextMenu::Indicator { .. } => (5.0, 1.0),
        ContextMenu::Drawing { .. } => (7.0, 3.0),
        ContextMenu::AlertLine { .. } => (3.0, 1.0),
    };
    let (width, height) = (240.0_f32, rows * 29.0 + separators * 5.0 + 10.0);
    iced::widget::responsive(move |size| {
        let x = if at.x + width > size.width {
            (at.x - width).max(0.0)
        } else {
            at.x
        };
        let y = if at.y + height > size.height {
            (size.height - height).max(0.0)
        } else {
            at.y
        };
        context_menu_at(iced::Point::new(x, y), menu.clone())
    })
    .into()
}

fn context_menu_at<'a>(at: iced::Point, menu: ContextMenu) -> iced::Element<'a, Message> {
    use iced::widget::{button, column, container, mouse_area, opaque, row, space, text};

    let item = |label: &str, hint: &'static str, action: ContextAction| {
        button(
            row![
                text(label.to_owned()).size(12.5),
                space::horizontal(),
                text(hint).size(11).style(style::text_color::muted),
            ]
            .spacing(24)
            .align_y(iced::Alignment::Center),
        )
        .width(iced::Length::Fill)
        .padding([6, 12])
        .style(|theme, status| style::button::transparent(theme, status, false))
        .on_press(Message::ContextMenu(action))
    };
    let separator = || {
        container(space::horizontal())
            .height(1)
            .width(iced::Length::Fill)
            .style(style::top_bar_divider)
    };

    let entries = match menu {
        ContextMenu::Chart {
            footprint_visible,
            oi_zones,
            alert_at,
            log,
            inverted,
        } => column![
            item("Reset chart view", "", ContextAction::ResetView),
            item("Zoom to area (drag a box)", "", ContextAction::ZoomBox),
            separator(),
            match &alert_at {
                Some(price) => iced::Element::from(column![
                    item(&format!("Copy price {price}"), "", ContextAction::CopyPrice),
                    item(
                        &format!("🔔 Add alert at {price}"),
                        "",
                        ContextAction::AddAlert
                    ),
                    item(
                        &format!("Horizontal line at {price}"),
                        "",
                        ContextAction::HorizontalLine
                    ),
                    separator(),
                ]),
                None => space::vertical().height(0).into(),
            },
            item("Bar Replay from here", "", ContextAction::ReplayHere),
            item("Save chart image", "", ContextAction::SaveImage),
            item("Candle colours & style…", "", ContextAction::CandleSettings),
            separator(),
            item("Auto-fit price scale", "", ContextAction::AutoFit),
            item(
                if log { "✓ Log scale" } else { "Log scale" },
                "",
                ContextAction::LogScale
            ),
            item(
                if inverted {
                    "✓ Invert scale"
                } else {
                    "Invert scale"
                },
                "",
                ContextAction::InvertScale
            ),
            item(
                if crate::widget::chart::kline::sync::grid_visible() {
                    "Hide grid"
                } else {
                    "Show grid"
                },
                "",
                ContextAction::ToggleGrid,
            ),
            separator(),
            item(
                "Hide / show all indicators",
                "",
                ContextAction::ToggleIndicators
            ),
            item(
                if footprint_visible {
                    "Hide footprint"
                } else {
                    "Show footprint"
                },
                "",
                ContextAction::ToggleFootprint,
            ),
            item(
                if oi_zones {
                    "Hide OI zones"
                } else {
                    "Show OI zones"
                },
                "",
                ContextAction::ToggleOiZones,
            ),
            item("Hide / show studies", "", ContextAction::ToggleStudies),
            separator(),
            item("Remove all drawings", "", ContextAction::RemoveDrawings),
            item("Remove all studies", "", ContextAction::RemoveStudies),
            separator(),
            item("\u{2699} Chart settings…", "", ContextAction::ChartSettings),
        ],
        ContextMenu::Indicator { id, name, visible } => column![
            container(text(name).size(11).style(style::text_color::muted)).padding([4, 12]),
            item("Settings…", "", ContextAction::IndicatorSettings(id)),
            item(
                if visible { "Hide" } else { "Show" },
                "",
                ContextAction::IndicatorToggleVisible(id),
            ),
            item("Reset to defaults", "", ContextAction::IndicatorReset(id)),
            separator(),
            item("Remove", "", ContextAction::IndicatorRemove(id)),
        ],
        ContextMenu::Drawing { locked } => column![
            item("Settings…", "", ContextAction::DrawingSettings),
            separator(),
            item("Clone", "Ctrl+D", ContextAction::DrawingClone),
            item("Copy", "Ctrl+C", ContextAction::DrawingCopy),
            separator(),
            item(
                if locked { "Unlock" } else { "Lock" },
                "",
                ContextAction::DrawingToggleLock
            ),
            item("Hide", "", ContextAction::DrawingHide),
            separator(),
            item("Delete", "Del", ContextAction::DrawingDelete),
        ],
        ContextMenu::AlertLine { on } => column![
            item("Remove alert", "Del", ContextAction::AlertRemove),
            item(
                if on { "Disable" } else { "Enable" },
                "",
                ContextAction::AlertToggle
            ),
            separator(),
            item("Settings…", "", ContextAction::AlertSettings),
        ],
    };
    let menu = container(entries.spacing(2).width(230))
        .padding(4)
        .style(style::context_menu);

    let placed = container(opaque(menu)).padding(iced::Padding {
        top: at.y,
        left: at.x,
        ..iced::Padding::ZERO
    });

    mouse_area(
        container(placed)
            .width(iced::Length::Fill)
            .height(iced::Length::Fill),
    )
    .on_press(Message::CloseContextMenu)
    .on_right_press(Message::CloseContextMenu)
    .into()
}

/// The chart settings' pages, one panel: Chart (grid, labels, opacity, data, templates),
/// Candles (colours and style), Footprint (mode, cluster type, colours, reads).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTab {
    Chart,
    Candles,
    Footprint,
}

/// The tab row on top of every chart settings page.
pub fn settings_tabs<'a>(
    active: SettingsTab,
    chart_type: data::chart::kline::PriceChartType,
) -> iced::Element<'a, Message> {
    let label = if chart_type == data::chart::kline::PriceChartType::PointAndFigure {
        "P&F"
    } else if chart_type.is_event() {
        "Trade bars"
    } else {
        "Candles"
    };
    let tab = |label: &'static str, tab: SettingsTab| {
        let on = tab == active;
        iced::widget::button(
            iced::widget::text(label)
                .size(12)
                .width(iced::Length::Fill)
                .align_x(iced::Alignment::Center),
        )
        .width(iced::Length::Fill)
        .padding([4, 4])
        .style(move |theme, status| style::button::top_bar(theme, status, on))
        .on_press(Message::SettingsTab(tab))
    };
    iced::widget::row![
        tab("Chart", SettingsTab::Chart),
        tab(label, SettingsTab::Candles),
        tab("Footprint", SettingsTab::Footprint)
    ]
    .spacing(4)
    .into()
}
