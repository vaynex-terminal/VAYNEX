#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod alert_channels;
mod alert_sound;
mod alerts;
mod audio;
mod backup;
mod calendar_feed;
mod chart_image;
mod clock_sync;
mod connector;
mod deferred;
mod docking;
mod dom_levels;
mod htf_feed;
mod kline_cache;
mod layout;
mod liquidations;
mod logger;
mod market_flow;
mod market_series;
mod modal;
mod notify;
mod oi_zones;
#[cfg(windows)]
mod renderer_startup;
mod screen;
mod spot_flow;
mod style;
mod telegram;
mod theme;
mod trade_recorder;
mod updater;
mod version;
mod widget;
mod window;

use connector::client::DataSources;
use data::chart::kline::indicators::manifest;
use data::{
    layout::{WindowSpec, pane::ContentKind},
    sidebar,
};
use deferred::Deferred;
use layout::{LayoutId, configuration};
use modal::dashboard_modal;
use modal::{
    LayoutManager, ThemeEditor,
    audio::AudioStream,
    network_editor::{self, NetworkEditor},
};
use notify::Notifications;
use screen::dashboard::{self, Dashboard};
use theme::ThemeState;
use widget::{
    toast::{self, Toast},
    tooltip,
};

use iced::{
    Alignment, Element, Subscription, Task, keyboard, padding,
    widget::{
        button, column, container, pane_grid, row, rule, text, tooltip::Position as TooltipPosition,
    },
};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

mod gold_archive;
mod gold_history;
mod gold_venue_archive;
mod gold_venues;
mod gold_watch;
mod gold_zone_volume;

/// When the program started, for the log.
fn started() -> std::time::Instant {
    static STARTED: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    *STARTED.get_or_init(std::time::Instant::now)
}

fn main() {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--gold-history-build")) {
        if let Err(e) = gold_history::build() {
            logger::report_stderr(&e);
            std::process::exit(1);
        }
        return;
    }
    if std::env::args_os().nth(1).as_deref()
        == Some(std::ffi::OsStr::new("--installer-cache-smoke"))
    {
        if let Err(error) = kline_cache::installer_smoke() {
            logger::report_stderr(&error);
            std::process::exit(1);
        }
        return;
    }
    if dashboard::bookmap_worker::handle_cli() {
        return;
    }
    #[cfg(windows)]
    let fast_renderer = renderer_startup::enable_fast_renderer();
    let _ = started(); // first use sets it
    // all of the program from the disk before the tabs' data keeps it busy
    std::thread::spawn(|| {
        data::background::read_program_in();
        log::info!(
            "perf: start: program read in at {} ms",
            started().elapsed().as_millis()
        );
    });
    // reading the system's fonts takes ~0.4 s: done while the graphics start, not after them
    std::thread::spawn(|| {
        iced::advanced::graphics::text::font_system();
        log::info!(
            "perf: start: fonts read at {} ms",
            started().elapsed().as_millis()
        );
    });
    logger::install_panic_hook();
    // a restore picked in Settings > Data is applied before anything reads the files
    backup::apply_pending_restore();
    // before anything asks for the CFD level: the one saved there goes on
    exchange::adapter::set_data_dir(data::market_cache_root());
    clock_sync::start();
    // which OKX host answers here (a DNS lookup), off the UI and network threads
    std::thread::spawn(|| {
        exchange::adapter::okx_origin();
    });
    calendar_feed::start();
    exchange::asset_class::init(data::data_path(Some("asset-classes.json")));
    trade_recorder::init();
    htf_feed::init_broker_day();
    widget::chart::kline::sync::init();
    updater::init();
    // small settings that are otherwise read while a chart draws
    data::util::size_display();
    data::util::book_size_display();
    data::util::size_short_numbers();
    oi_zones::start();
    market_series::start();
    if let Err(err) = logger::setup(cfg!(debug_assertions)) {
        logger::report_stderr(&format!("Failed to initialize logger: {err}"));
    }

    let stage = |name: &str| {
        log::info!("perf: start: {name} at {} ms", started().elapsed().as_millis());
    };
    stage("log open");
    exchange::adapter::convert::start();

    if let Err(error) = data::initialize_indicator_catalog() {
        logger::report_stderr(&error);
        std::process::exit(1);
    }

    stage("indicators read");
    std::thread::spawn(data::cleanup_old_market_data);
    std::thread::spawn(backup::auto_backup_if_due);

    let boot = data::load_boot_settings();

    let daemon = iced::daemon(
        move || Flowsurface::new(boot),
        Flowsurface::update,
        Flowsurface::view,
    )
    .settings(iced::Settings {
        antialiasing: boot.antialiasing,
        fonts: style::FONT_BYTES
            .iter()
            .chain(std::iter::once(&style::ICONS_BYTES))
            .map(|bytes| Cow::Borrowed(*bytes))
            .collect(),
        default_font: style::UI,
        default_text_size: style::text_size::BODY.into(),
        ..Default::default()
    })
    .title(Flowsurface::title)
    .theme(Flowsurface::theme)
    .scale_factor(Flowsurface::scale_factor)
    .subscription(Flowsurface::subscription);

    let result = daemon.run();
    dashboard::bookmap_worker::shutdown();
    // Keep the final backfill wave even if the window closes before the recorder's next tick.
    trade_recorder::agg::flush();
    if let Err(err) = result {
        #[cfg(windows)]
        if let (Some(renderer), iced::Error::GraphicsCreationFailed(_)) = (fast_renderer, &err) {
            log::warn!(
                "Fast renderer initialization failed: {err:?}. Retrying compatible graphics."
            );
            match renderer.restart_compatible() {
                Ok(()) => return,
                Err(error) => log::error!("Could not restart with compatible graphics: {error}"),
            }
        }
        let message = format!("Runtime error: {err:?}");
        log::error!("{message}");
        logger::report_stderr(&message);
    }
}

/// The time frame of the chart the Bookmap workspace replaced, to go back to it.
static TF_BEFORE_BOOKMAP: std::sync::Mutex<Option<exchange::Timeframe>> =
    std::sync::Mutex::new(None);
/// The single chart (indicators, drawings, settings, time frame) "Bookmap" replaced, put back by
/// "Candles" / "Footprint".
static CHART_BEFORE_BOOKMAP: std::sync::Mutex<Option<data::Pane>> = std::sync::Mutex::new(None);
/// Charts of split layouts switched to Bookmap one pane at a time, by pane.
static PANES_BEFORE_BOOKMAP: std::sync::Mutex<
    Vec<(window::Id, iced::widget::pane_grid::Pane, data::Pane)>,
> = std::sync::Mutex::new(Vec::new());

struct Flowsurface {
    main_window: window::Window,
    window_geometry: HashMap<window::Id, WindowSpec>,
    /// A tab or pane header being dragged (docking.rs).
    dock: Option<docking::Drag>,
    /// Native handles of our windows, to tell which one the cursor is over during a drag.
    window_handles: HashMap<window::Id, u64>,
    /// Whether any tab loads or calculates: the live work then runs at the screen's pace.
    is_loading: bool,
    /// When the live work last ran (`Message::Tick`).
    last_tick: std::time::Instant,
    /// New windows not on the screen yet, with the paints seen so far.
    unpainted_windows: HashMap<window::Id, u8>,
    /// The main window opens maximized.
    start_maximized: bool,
    sidebar: screen::sidebar::Sidebar,
    layout_manager: LayoutManager,
    tab_settings_copy: Option<TabSettingsCopy>,
    theme_editor: ThemeEditor,
    network_editor: NetworkEditor,
    data_sources: Arc<DataSources>,
    audio_stream: AudioStream,
    settings: modal::settings::Settings,
    theme: ThemeState,
    notifications: Notifications,
    window_scale_factors: window::WindowScaleFactors,
    network: Deferred<data::Network>,
    symbol_search: Option<screen::symbol_search::State>,
    screener: screen::screener::State,
    /// The OI Zones settings panel is open.
    oi_settings_open: bool,
    /// The top bar's Templates menu, while open.
    templates_menu: Option<screen::templates_menu::State>,
    /// Updates from GitHub Releases.
    updater: updater::State,
    /// The chart history download (public build, first start) was started.
    history_started: bool,
    /// The tabs not on screen: when each was last looked after, when one last opened its charts.
    hidden_ticks: rustc_hash::FxHashMap<uuid::Uuid, std::time::Instant>,
    /// Where the drawings with a bell are on the charts of the tabs in the background, and when
    /// that was looked up (`check_alerts`).
    hidden_targets: (
        Option<(std::time::Instant, Option<uuid::Uuid>)>,
        Vec<(u64, Vec<alerts::DrawingTarget>)>,
    ),
    /// The prices traded since the alerts were last checked.
    alert_ranges: rustc_hash::FxHashMap<exchange::Ticker, alerts::Range>,
    hidden_opened: Option<std::time::Instant>,
    /// When the tab on screen was gone to, until its charts are complete.
    tab_shown: Option<std::time::Instant>,
    /// Loads of other venues' trades that came in and wait for a frame (pane, epoch).
    venue_loads:
        std::collections::VecDeque<(uuid::Uuid, uuid::Uuid, std::sync::Arc<gold_venues::Load>)>,
    alert_dialog: Option<screen::alert_dialog::State>,
    /// Streams that dropped and have not come back yet (their debug form).
    dropped_streams: HashSet<exchange::adapter::StreamKind>,
}

struct TabSettingsCopy {
    source: uuid::Uuid,
    targets: HashSet<uuid::Uuid>,
    sections: Vec<data::chart::kline::CopySection>,
}

#[derive(Debug, Clone)]
enum Message {
    Sidebar(screen::sidebar::Message),
    MarketWsEvent(exchange::Event),
    Dashboard {
        /// If `None`, the active layout is used for the event.
        layout_id: Option<uuid::Uuid>,
        event: dashboard::Message,
    },
    Tick(std::time::Instant),
    /// The same work from a timer, for when no frames are painted.
    TimerTick(std::time::Instant),
    Updater(updater::Message),
    /// A backup / restore finished: Ok(what happened) or Err(why not).
    BackupResult(Result<String, String>),
    /// The chart history download finished: (markets loaded, failed).
    HistoryReady((usize, usize)),
    WindowEvent(window::Event),
    GoBack,
    RemoveNotification(usize),
    WindowScaleFactorUpdated {
        window: window::Id,
        scale_factor: window::WindowScaleFactor,
    },
    ThemeEditor(modal::theme_editor::Message),
    Settings(modal::settings::Message),
    NetworkEditor(modal::network_editor::Message),
    Layouts(modal::layout_manager::Message),
    SharedChartResources(manifest::Message),
    AudioStream(modal::audio::Message),
    Calendar(modal::calendar::Message),
    TopBar(screen::topbar::Message),
    SymbolSearch(screen::symbol_search::Message),
    Screener(screen::screener::Message),
    AlertDialog(screen::alert_dialog::Message),
    OiSettings(screen::oi_settings::Message),
    TemplatesMenu(screen::templates_menu::Message),
    /// Test hook: add these indicator ids to the target chart (VAYNEX_DEBUG_INDICATORS).
    DebugAddIndicators(Vec<String>),
    /// Trades of a watchlist market recorded in the background (trade_recorder).
    RecorderTrades(exchange::adapter::StreamKind, Box<[exchange::Trade]>),
    /// Another exchange's order book for a chart's VAYNEX DOM.
    VenueBook(Box<exchange::adapter::venue_books::VenueBook>),
    /// Market Delta's streams got trades (the charts redraw).
    MarketFlow,
    /// Other exchanges' gold trades for the XAUUSD CFD footprint (`gold_venues`).
    GoldVenueTrades(usize, Vec<exchange::Trade>),
    /// Recorded gold venue trades a chart asked for: pane, its trade sequence, trades.
    GoldVenueHistory(uuid::Uuid, uuid::Uuid, std::sync::Arc<gold_venues::Load>),
    /// Test hook: the symbol search opened with this query (VAYNEX_DEBUG_OPEN=search:US100).
    DebugSearch(String),
    DebugCaptureBookmap(bool),
    /// Higher-time-frame bars for a symbol landed in `data::htf` (charts pick them up on tick).
    HtfLoaded,
    /// Chart tabs (each tab is a layout): switch, open a new one, close one.
    TabSelect(uuid::Uuid),
    /// Test hook: the tab at this place in the row, from 1.
    DebugTab(usize),
    /// Ctrl+1..8 (the tab at that place, from 1), Ctrl+9 (0: the last tab).
    TabShortcut(usize),
    TabAdd,
    TabClose(uuid::Uuid),
    /// A tab pressed: a click selects it, a drag moves it (docking.rs).
    TabPress(uuid::Uuid),
    /// The cursor moved / the button went up while a tab or pane header is dragged.
    DockMoved(window::Id, iced::Point),
    DockReleased,
    /// A window's native handle (drop targets across windows).
    WindowHandle(window::Id, u64),
    /// A window that is not on the screen yet paints.
    WindowPaints(window::Id),
    /// The tab into its own window (a second screen), without leaving a copy.
    TabPopout(uuid::Uuid),
    TabCopyOpen(uuid::Uuid),
    TabCopyTarget(uuid::Uuid, bool),
    TabCopySection(data::chart::kline::CopySection, bool),
    TabCopyApply,
    TabCopyClose,
}

impl Flowsurface {
    fn new(boot: data::BootSettings) -> (Self, Task<Message>) {
        let stage = |name: &str| {
            log::info!("perf: start: {name} at {} ms", started().elapsed().as_millis());
        };
        stage("app begins");
        let saved_state = layout::load_saved_state();
        stage("layouts read");
        dashboard::bookmap_worker::initialize(
            saved_state.network.proxy.as_ref(),
            saved_state.volume_size_unit,
        );

        let saved_geometry = saved_state
            .main_window
            .filter(|spec| window::valid_geometry(*spec));
        let start_maximized = saved_geometry.is_some_and(|spec| spec.maximized);

        let (main_window_id, open_main_window) = {
            let (position, size) = saved_state.window();
            let config = window::Settings {
                size,
                position,
                exit_on_close_request: false,
                ..window::settings()
            };
            window::open(config)
        };

        let data_sources = Arc::new(DataSources::new(&saved_state.network));

        let (sidebar, launch_sidebar) = screen::sidebar::Sidebar::new(
            &saved_state.sidebar,
            saved_state.cache_market_metadata,
            data_sources.exchange.clone(),
        );

        stage("sidebar");
        let (audio_stream, audio_init_err) = AudioStream::new(saved_state.audio_cfg);
        stage("sound");

        let settings = modal::settings::Settings::new(
            saved_state.timezone,
            saved_state.scale_factor,
            saved_state.volume_size_unit,
            boot,
        );
        let network = Deferred::new(saved_state.network);

        let mut state = Self {
            main_window: window::Window::new(main_window_id),
            window_geometry: HashMap::from([(main_window_id, saved_geometry.unwrap_or_default())]),
            dock: None,
            window_handles: HashMap::new(),
            is_loading: true,
            last_tick: std::time::Instant::now(),
            unpainted_windows: HashMap::new(),
            start_maximized,
            layout_manager: saved_state.layout_manager,
            tab_settings_copy: None,
            theme_editor: ThemeEditor::new(saved_state.custom_theme),
            window_scale_factors: window::WindowScaleFactors::new(main_window_id),
            audio_stream,
            sidebar,
            data_sources,
            settings,
            theme: ThemeState::new(saved_state.theme),
            notifications: Notifications::new(),
            network_editor: NetworkEditor::new(&network),
            network,
            symbol_search: None,
            screener: screen::screener::State::load(),
            oi_settings_open: false,
            templates_menu: None,
            updater: updater::State::default(),
            history_started: false,
            venue_loads: Default::default(),
            hidden_ticks: Default::default(),
            hidden_targets: Default::default(),
            alert_ranges: Default::default(),
            hidden_opened: None,
            tab_shown: None,
            alert_dialog: None,
            dropped_streams: Default::default(),
        };

        for diagnostic in data::chart::kline::indicators::catalog().diagnostics() {
            state.notifications.push(Toast::warn(format!(
                "Indicator source quarantined: {diagnostic}"
            )));
        }

        if let Some(err) = audio_init_err {
            state
                .notifications
                .push(Toast::error(format!("Audio disabled: {err}")));
        }

        if state.layout_manager.layouts.is_empty() {
            log::error!("No layouts available after loading state; creating a default layout");
            state.layout_manager.ensure_layout();
        }

        let active_layout_id = state
            .layout_manager
            .active_layout_id()
            .or_else(|| {
                state
                    .layout_manager
                    .layouts
                    .first()
                    .map(|layout| &layout.id)
            })
            .map(|layout| layout.unique);

        let load_layout = active_layout_id
            .map(|uid| state.load_layout(uid, main_window_id))
            .unwrap_or_else(|| {
                log::error!("No active layout could be selected at startup");
                Task::none()
            });

        let open_main_window = open_main_window.then(move |window_id| {
            window::scale_factor(window_id, |window, scale_factor| {
                Message::WindowScaleFactorUpdated {
                    window,
                    scale_factor,
                }
            })
        });

        // Test hook: VAYNEX_DEBUG_OPEN=indicators|layouts|settings|footprint|heatmap opens that view
        // a few seconds after start, so screenshots can verify UI without driving the mouse.
        let debug_open = std::env::var("VAYNEX_DEBUG_OPEN")
            .ok()
            .and_then(|what| {
                use dashboard::template::Template;
                use screen::topbar::{ChartKind, Message as Top};
                let template =
                    |t| Message::Layouts(modal::layout_manager::Message::ApplyTemplate(t));
                let message = match what.as_str() {
                    "indicators" => Message::TopBar(Top::Indicators),
                    "layouts" => Message::TopBar(Top::Layouts),
                    "settings" | "settingsdata" => Message::TopBar(Top::Settings),
                    "footprint" => Message::TopBar(Top::Chart(ChartKind::Footprint)),
                    "heatmap" => Message::TopBar(Top::Chart(ChartKind::Heatmap)),
                    "oizones" => Message::TopBar(Top::OiZones),
                    "oisettings" => Message::TopBar(Top::OiSettings),
                    "datastatus" => Message::TopBar(Top::DataWindow),
                    "templates" => Message::TopBar(Top::Templates),
                    // the Templates menu on its Explore tab (templates_menu reads the same variable)
                    "explore" => Message::TopBar(Top::Templates),
                    // OI Zones on without their settings panel, for a clean chart shot
                    "oilines" => Message::TopBar(Top::OiZones),
                    "alert" => Message::TopBar(Top::Alert),
                    "screener" => Message::TopBar(Top::Screener),
                    "orderflow" => template(Template::OrderFlow),
                    "four" => template(Template::Four),
                    "scalper" => template(Template::Scalper),
                    "bookmap" => template(Template::Bookmap),
                    "light" => Message::TopBar(Top::ToggleTheme),
                    "candlesfp" => template(Template::CandlesFootprint),
                    search if search.starts_with("search:") => {
                        Message::DebugSearch(search["search:".len()..].to_owned())
                    }
                    "calendar" => Message::Sidebar(screen::sidebar::Message::ToggleSidebarMenu(
                        Some(data::sidebar::Menu::Calendar),
                    )),
                    _ => return None,
                };
                // VAYNEX_DEBUG_OPEN_SECS delays it (default 8 s)
                let delay = std::env::var("VAYNEX_DEBUG_OPEN_SECS")
                    .ok()
                    .and_then(|secs| secs.parse::<u64>().ok())
                    .unwrap_or(8);
                Some(Task::perform(
                    async move {
                        let (tx, rx) = tokio::sync::oneshot::channel();
                        std::thread::spawn(move || {
                            std::thread::sleep(std::time::Duration::from_secs(delay));
                            let _ = tx.send(());
                        });
                        let _ = rx.await;
                    },
                    move |()| message.clone(),
                ))
            })
            .unwrap_or_else(Task::none);
        if std::env::var_os("VAYNEX_DEBUG_NOTIFY").is_some() {
            std::thread::spawn(|| {
                std::thread::sleep(std::time::Duration::from_secs(10));
                alert_channels::debug_desktop_test();
            });
        }
        // VAYNEX_DEBUG_REPLAY_SECS: the top bar's Replay that many seconds after start
        let debug_open = match std::env::var("VAYNEX_DEBUG_REPLAY_SECS")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
        {
            Some(secs) => Task::batch([
                debug_open,
                Task::perform(
                    async move {
                        let (tx, rx) = tokio::sync::oneshot::channel();
                        std::thread::spawn(move || {
                            std::thread::sleep(std::time::Duration::from_secs(secs));
                            let _ = tx.send(());
                        });
                        let _ = rx.await;
                    },
                    |()| Message::TopBar(screen::topbar::Message::Replay),
                ),
            ]),
            None => debug_open,
        };
        let debug_indicators = std::env::var("VAYNEX_DEBUG_INDICATORS")
            .ok()
            .map(|list| {
                let ids: Vec<String> = list.split(',').map(|s| s.trim().to_owned()).collect();
                Task::perform(
                    async {
                        let (tx, rx) = tokio::sync::oneshot::channel();
                        std::thread::spawn(move || {
                            std::thread::sleep(std::time::Duration::from_secs(7));
                            let _ = tx.send(());
                        });
                        let _ = rx.await;
                    },
                    move |()| Message::DebugAddIndicators(ids.clone()),
                )
            })
            .unwrap_or_else(Task::none);
        // Test hook: VAYNEX_DEBUG_REPLAY_STEPS="30:replay:ten,40:replay:step" sends those replay
        // buttons (or indicator ids) to the target chart at those seconds after start.
        let debug_indicators = match std::env::var("VAYNEX_DEBUG_REPLAY_STEPS") {
            Ok(list) => {
                let mut tasks = vec![debug_indicators];
                for item in list.split(',') {
                    let Some((secs, id)) = item.trim().split_once(':') else {
                        continue;
                    };
                    let Ok(secs) = secs.parse::<f64>() else {
                        continue;
                    };
                    let id = id.to_owned();
                    tasks.push(Task::perform(
                        async move {
                            let (tx, rx) = tokio::sync::oneshot::channel();
                            std::thread::spawn(move || {
                                std::thread::sleep(std::time::Duration::from_secs_f64(secs));
                                let _ = tx.send(());
                            });
                            let _ = rx.await;
                        },
                        move |()| Message::DebugAddIndicators(vec![id.clone()]),
                    ));
                }
                Task::batch(tasks)
            }
            Err(_) => debug_indicators,
        };
        // Test hook: VAYNEX_DEBUG_TF="15m@10,1h@14" switches the target chart's time frame
        // at those seconds after start, so switch timings can be measured from the log.
        let debug_tf = std::env::var("VAYNEX_DEBUG_TF")
            .ok()
            .map(|list| {
                let steps = list
                    .split(',')
                    .filter_map(|step| {
                        let (label, secs) = step.trim().split_once('@')?;
                        let tf = exchange::Timeframe::KLINE
                            .into_iter()
                            .find(|tf| tf.to_string() == label)?;
                        Some((tf, secs.parse::<f32>().ok()?))
                    })
                    .map(|(tf, secs)| {
                        Task::perform(
                            async move {
                                let (tx, rx) = tokio::sync::oneshot::channel();
                                std::thread::spawn(move || {
                                    std::thread::sleep(std::time::Duration::from_secs_f32(secs));
                                    let _ = tx.send(());
                                });
                                let _ = rx.await;
                            },
                            move |()| Message::TopBar(screen::topbar::Message::Timeframe(tf)),
                        )
                    })
                    .collect::<Vec<_>>();
                Task::batch(steps)
            })
            .unwrap_or_else(Task::none);
        // Test hook: VAYNEX_DEBUG_LIGHT=1 switches to the light theme 3 s after start.
        let debug_light = if std::env::var_os("VAYNEX_DEBUG_LIGHT").is_some() {
            Task::perform(
                async {
                    let (tx, rx) = tokio::sync::oneshot::channel();
                    std::thread::spawn(move || {
                        std::thread::sleep(std::time::Duration::from_secs(3));
                        let _ = tx.send(());
                    });
                    let _ = rx.await;
                },
                |()| Message::TopBar(screen::topbar::Message::ToggleTheme),
            )
        } else {
            Task::none()
        };
        // Test hook: VAYNEX_DEBUG_SWITCH="BTCUSDT@8,HL:xyz:XYZ100@12" opens those symbols on the
        // focused chart at those seconds after start (symbol switch timings, "perf:" lines).
        let debug_switch = std::env::var("VAYNEX_DEBUG_SWITCH")
            .ok()
            .map(|list| {
                let steps = list
                    .split(',')
                    .filter_map(|step| {
                        let (symbol, secs) = step.trim().rsplit_once('@')?;
                        let ticker = if let Some(mexc) = symbol.strip_prefix("MEXC:") {
                            exchange::Ticker::new(mexc, exchange::adapter::Exchange::MexcLinear)
                        } else if let Some(hl) = symbol.strip_prefix("HL:") {
                            exchange::Ticker::new_with_display(
                                hl,
                                exchange::adapter::Exchange::HyperliquidLinear,
                                Some(&format!("{hl}USDC")),
                            )
                        } else if symbol == exchange::adapter::convert_us100::SYMBOL {
                            exchange::adapter::convert_us100::ticker()
                        } else if symbol == exchange::adapter::convert::SYMBOL {
                            exchange::adapter::convert::ticker()
                        } else {
                            exchange::Ticker::new(
                                symbol,
                                exchange::adapter::Exchange::BinanceLinear,
                            )
                        };
                        Some((ticker, secs.parse::<f32>().ok()?))
                    })
                    .map(|(ticker, secs)| {
                        Task::perform(
                            async move {
                                let (tx, rx) = tokio::sync::oneshot::channel();
                                std::thread::spawn(move || {
                                    std::thread::sleep(std::time::Duration::from_secs_f32(secs));
                                    let _ = tx.send(());
                                });
                                let _ = rx.await;
                            },
                            move |()| {
                                Message::Sidebar(screen::sidebar::Message::TickersTable(
                                    screen::sidebar::tickers_table::Message::TickerSelected(
                                        ticker, None,
                                    ),
                                ))
                            },
                        )
                    })
                    .collect::<Vec<_>>();
                Task::batch(steps)
            })
            .unwrap_or_else(Task::none);
        // Test hook: VAYNEX_DEBUG_TAB_STEPS="2@30,1@40" goes to the 2nd tab 30 s after start, ...
        // Step "0@90": every tab logs its charts' last footprints against the bar volumes.
        let debug_tab_steps = Task::batch(
            std::env::var("VAYNEX_DEBUG_TAB_STEPS")
                .unwrap_or_default()
                .split(',')
                .filter_map(|step| {
                    let (tab, secs) = step.trim().split_once('@')?;
                    Some((tab.parse::<usize>().ok()?, secs.parse::<f32>().ok()?))
                })
                .map(|(tab, secs)| {
                    Task::perform(
                        async move {
                            let (tx, rx) = tokio::sync::oneshot::channel();
                            std::thread::spawn(move || {
                                std::thread::sleep(std::time::Duration::from_secs_f32(secs));
                                let _ = tx.send(());
                            });
                            let _ = rx.await;
                        },
                        move |()| Message::DebugTab(tab),
                    )
                }),
        );
        // Test hook: VAYNEX_DEBUG_TABS=3 opens tabs up to 3 a few seconds after start (drag tests).
        let debug_tabs = std::env::var("VAYNEX_DEBUG_TABS")
            .ok()
            .and_then(|n| n.parse::<usize>().ok())
            .map(|n| {
                Task::batch((1..n).map(|i| {
                    Task::perform(
                        async move {
                            let (tx, rx) = tokio::sync::oneshot::channel();
                            std::thread::spawn(move || {
                                std::thread::sleep(std::time::Duration::from_millis(
                                    4000 + 1500 * i as u64,
                                ));
                                let _ = tx.send(());
                            });
                            let _ = rx.await;
                        },
                        |()| Message::Layouts(modal::layout_manager::Message::AddLayout),
                    )
                }))
            })
            .unwrap_or_else(Task::none);
        // A foreground-independent screenshot of the isolated QA workspace.
        let debug_bookmap = if std::env::var_os("VAYNEX_DEBUG_BOOKMAP_CAPTURE").is_some()
            && data::data_path(None)
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("testdata-"))
        {
            let capture_seconds = std::env::var("VAYNEX_DEBUG_CAPTURE_SECS")
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .filter(|seconds| (1..=900).contains(seconds))
                .unwrap_or(17);
            Task::batch([
                iced::window::resize(main_window_id, iced::Size::new(1920.0, 1080.0)),
                Task::perform(
                    tokio::time::sleep(std::time::Duration::from_secs(capture_seconds)),
                    |()| Message::DebugCaptureBookmap(false),
                ),
                Task::perform(
                    tokio::time::sleep(std::time::Duration::from_secs(capture_seconds + 5)),
                    |()| Message::DebugCaptureBookmap(true),
                ),
            ])
        } else {
            Task::none()
        };
        let debug_open = Task::batch([
            debug_open,
            debug_indicators,
            debug_tf,
            debug_light,
            debug_switch,
            debug_tabs,
            debug_tab_steps,
            debug_bookmap,
        ]);

        (
            state,
            Task::batch([
                open_main_window.chain(load_layout).chain(debug_open),
                launch_sidebar.map(Message::Sidebar),
            ]),
        )
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        if !perf_timing() {
            return self.update_inner(message);
        }
        use std::fmt::Write as _;
        struct Preview(String);
        impl std::fmt::Write for Preview {
            fn write_str(&mut self, value: &str) -> std::fmt::Result {
                let remaining = 90usize.saturating_sub(self.0.len());
                if value.len() <= remaining {
                    self.0.push_str(value);
                    return Ok(());
                }
                let mut end = remaining;
                while !value.is_char_boundary(end) {
                    end -= 1;
                }
                self.0.push_str(&value[..end]);
                Err(std::fmt::Error)
            }
        }
        let mut label = Preview(String::with_capacity(90));
        let _ = write!(label, "{message:?}");
        let started = std::time::Instant::now();
        let task = self.update_inner(message);
        let ms = started.elapsed().as_secs_f64() * 1000.0;
        if ms > 30.0 {
            let label = label.0;
            log::info!("perf slow update {ms:.0} ms: {label}");
        }
        perf_note(&PERF_UPDATE, "update", started);
        task
    }

    fn update_inner(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::MarketWsEvent(event) => {
                let main_window_id = self.main_window.id;
                let Some(active) = self.layout_manager.active_layout_id().map(|l| l.unique) else {
                    return Task::none();
                };
                if let exchange::Event::TradesReceived(stream, _, trades) = &event {
                    self.alert_ranges
                        .entry(stream.ticker_info().ticker)
                        .or_default()
                        .add(trades);
                    match debug_drop::phase(*stream) {
                        debug_drop::Phase::Started => {
                            log::info!("debug drop: pausing live trades");
                            self.on_streams_disconnected(
                                std::slice::from_ref(stream),
                                main_window_id,
                            );
                            return Task::none();
                        }
                        debug_drop::Phase::Dropped => return Task::none(),
                        debug_drop::Phase::Reconnect => {
                            log::info!("debug drop: trades are back, the charts refill");
                            self.on_streams_connected(std::slice::from_ref(stream), main_window_id);
                        }
                        debug_drop::Phase::Check => self
                            .active_dashboard_mut()
                            .debug_footprint_check(main_window_id),
                        debug_drop::Phase::Normal => {}
                    }
                }
                // the other tabs keep their candles and footprints live
                for layout in self
                    .layout_manager
                    .layouts
                    .iter_mut()
                    .filter(|l| l.id.unique != active)
                {
                    match &event {
                        exchange::Event::TradesReceived(stream, update_t, buffer) => {
                            let _ = layout.dashboard.ingest_live_trades(
                                stream,
                                buffer,
                                *update_t,
                                main_window_id,
                            );
                        }
                        exchange::Event::KlineReceived(stream, kline) => {
                            let _ =
                                layout
                                    .dashboard
                                    .ingest_live_kline(stream, kline, main_window_id);
                        }
                        exchange::Event::DepthReceived(stream, update_t, depth) => {
                            layout.dashboard.ingest_hidden_depth(
                                stream,
                                *update_t,
                                depth,
                                main_window_id,
                            );
                        }
                        _ => {}
                    }
                }
                match event {
                    exchange::Event::FinalKlineReceived(
                        exchange::adapter::StreamKind::Kline {
                            ticker_info,
                            timeframe,
                        },
                        kline,
                    ) => {
                        return Task::perform(
                            async move {
                                let _ = tokio::task::spawn_blocking(move || {
                                    crate::kline_cache::remember_confirmed(
                                        &ticker_info,
                                        timeframe,
                                        kline,
                                    );
                                })
                                .await;
                            },
                            |()| Message::HtfLoaded,
                        );
                    }
                    exchange::Event::FinalKlineReceived(..) => {}
                    exchange::Event::Connected(streams) => {
                        self.on_streams_connected(&streams, main_window_id);
                    }
                    exchange::Event::Disconnected(streams, reason) => {
                        log::info!("a stream disconnected from WS: {reason:?}");
                        self.on_streams_disconnected(&streams, main_window_id);
                    }
                    exchange::Event::DepthReceived(stream, update_t, depth) => {
                        let task = self.active_dashboard_mut().ingest_live_depth(
                            &stream,
                            update_t,
                            depth,
                            main_window_id,
                        );
                        return self.map_dashboard_task(task, None);
                    }
                    exchange::Event::TradesReceived(stream, update_t, buffer) => {
                        let ticker_info = stream.ticker_info();
                        self.sidebar
                            .tickers_table
                            .receive_last_trade(ticker_info.ticker, &buffer);
                        if !self
                            .sidebar
                            .tickers_table
                            .favorited_tickers
                            .contains(&ticker_info.ticker)
                        {
                            trade_recorder::record(&ticker_info, &buffer);
                        }
                        let dashboard = self.active_dashboard_mut();
                        let task = dashboard.ingest_live_trades(
                            &stream,
                            &buffer,
                            update_t,
                            main_window_id,
                        );

                        if let Some(msg) = self.audio_stream.try_play_sound(&stream, &buffer) {
                            self.notifications.push(Toast::error(msg));
                        }

                        return self.map_dashboard_task(task, None);
                    }
                    exchange::Event::KlineReceived(stream, kline) => {
                        let task = self.active_dashboard_mut().ingest_live_kline(
                            &stream,
                            &kline,
                            main_window_id,
                        );
                        return self.map_dashboard_task(task, None);
                    }
                }
            }
            Message::TimerTick(now) => {
                // the painted frames do this work while there are any
                if now.saturating_duration_since(self.last_tick) >= TIMER_TICK_AFTER {
                    return self.update(Message::Tick(now));
                }
            }
            Message::Tick(now) => {
                self.last_tick = now;
                connector::fetcher::frame_drawn();
                self.sidebar.tickers_table.flush_last_trades(now);
                self.take_venue_loads();
                if let Some(task) = self.gold_venue_history(now) {
                    return task;
                }
                if perf_timing() {
                    static LAST: std::sync::Mutex<Option<std::time::Instant>> =
                        std::sync::Mutex::new(None);
                    if let Ok(mut last) = LAST.lock() {
                        if let Some(prev) = last.replace(now) {
                            let gap = now.duration_since(prev).as_secs_f64() * 1000.0;
                            if gap > 100.0 {
                                static N: std::sync::atomic::AtomicU64 =
                                    std::sync::atomic::AtomicU64::new(0);
                                log::info!(
                                    "perf long frame gap {gap:.0} ms (tick {})",
                                    N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                                );
                            }
                            perf_note_ms(&PERF_TICK, "frame interval", gap);
                        }
                    }
                }
                // a drag that ended anywhere (a grid's own drop too) takes its card along
                if self.dock.is_none() {
                    crate::widget::dock::ghost_hide();
                }
                // the windows without focus keep painting (live charts on the other screen)
                crate::widget::dock::keep_painting(self.window_handles.values().copied());
                self.check_alerts();
                let main_window_id = self.main_window.id;
                let data_sources = Arc::clone(&self.data_sources);
                if self.layout_manager.active_layout_id().is_none() {
                    return Task::none();
                }

                // keep M5..W1 bars of every charted symbol for the indicators (htf.value)
                let htf_tasks: Vec<Task<Message>> = self
                    .layout_manager
                    .layouts
                    .iter()
                    .flat_map(|layout| layout.dashboard.open_chart_ticker_infos())
                    .collect::<rustc_hash::FxHashSet<_>>()
                    .into_iter()
                    .filter_map(|info| htf_feed::claim_due(&info, now).map(|claim| (info, claim)))
                    .map(|(info, claim)| {
                        Task::perform(
                            htf_feed::fetch(self.data_sources.exchange.clone(), info, claim),
                            |()| Message::HtfLoaded,
                        )
                    })
                    .collect();

                let task = self
                    .active_dashboard_mut()
                    .tick(now, &data_sources, main_window_id);
                let task = self.map_dashboard_task(task, None);
                let task = Task::batch([task, self.tick_hidden_tabs(now)]);
                if let Some(shown) = self.tab_shown
                    && self.active_dashboard().is_complete(main_window_id)
                {
                    log::info!(
                        "perf: the tab's charts were complete {} ms after it was opened",
                        shown.elapsed().as_millis()
                    );
                    self.tab_shown = None;
                }
                let task = match self.updater.tick(now) {
                    Some(check) => Task::batch([task, check.map(Message::Updater)]),
                    None => task,
                };
                // a new PC with the public build (or the installer's "download chart history"):
                // the old bars come down once, in the background
                let task = if self.history_started {
                    task
                } else {
                    self.history_started = true;
                    let asked = std::env::args().any(|a| a == "--prefetch-history");
                    let first_start = !exchange::adapter::history_prefetch::BUNDLED
                        && !data::data_path(Some("history-ready")).exists();
                    if asked || first_start {
                        Task::batch([
                            task,
                            Task::perform(
                                exchange::adapter::history_prefetch::run(),
                                Message::HistoryReady,
                            ),
                        ])
                    } else {
                        task
                    }
                };
                return if htf_tasks.is_empty() {
                    task
                } else {
                    Task::batch(htf_tasks.into_iter().chain(std::iter::once(task)))
                };
            }
            Message::HtfLoaded => {}
            Message::TabPress(id) => {
                self.dock_start(docking::Source::Tab(id));
            }
            Message::DockMoved(window, position) => {
                self.dock_moved(window, position);
                self.dock_card();
            }
            Message::DockReleased => {
                let task = self.dock_released();
                // the drag is over (or carries on in a grid until its own drop): the card goes
                // with it
                if self.dock.is_none_or(|drag| !drag.moved) {
                    crate::widget::dock::ghost_hide();
                }
                return task;
            }
            Message::WindowHandle(window, handle) => {
                log::info!(
                    "perf: start: window handle at {} ms",
                    started().elapsed().as_millis()
                );
                self.window_handles.insert(window, handle);
                window::recover_window_position(handle);
                window::cloak(handle);
                self.unpainted_windows.insert(window, 0);
                let show = iced::window::set_mode(window, iced::window::Mode::Windowed);
                if window == self.main_window.id && self.start_maximized {
                    return show.chain(iced::window::maximize(window, true));
                }
                if let Some(spec) = self
                    .active_dashboard()
                    .popout
                    .get(&window)
                    .map(|(_, spec)| *spec)
                    && spec.maximized
                    && window::valid_geometry(spec)
                {
                    // The raw handle is now known, so resize events can distinguish
                    // the maximized dimensions from the saved restore rectangle.
                    self.window_geometry.insert(window, spec);
                    return show.chain(iced::window::maximize(window, true));
                }
                return show;
            }
            Message::WindowPaints(window) => {
                // the third paint begins: two frames are on the window
                if let Some(paints) = self.unpainted_windows.get_mut(&window) {
                    *paints += 1;
                    log::info!(
                        "perf: start: paint {paints} begins at {} ms",
                        started().elapsed().as_millis()
                    );
                    if *paints >= 3 {
                        self.unpainted_windows.remove(&window);
                        if let Some(&handle) = self.window_handles.get(&window) {
                            window::uncloak(handle);
                            log::info!(
                                "perf: window on the screen {} ms after the start",
                                started().elapsed().as_millis()
                            );
                        }
                    }
                }
            }
            Message::TabPopout(id) => return self.tab_popout(id),
            Message::TabCopyOpen(source) => {
                self.tab_settings_copy = Some(TabSettingsCopy {
                    source,
                    targets: HashSet::new(),
                    sections: Vec::new(),
                });
            }
            Message::TabCopyClose => self.tab_settings_copy = None,
            Message::TabCopyTarget(id, selected) => {
                if let Some(copy) = self.tab_settings_copy.as_mut()
                    && id != copy.source
                {
                    if selected {
                        copy.targets.insert(id);
                    } else {
                        copy.targets.remove(&id);
                    }
                }
            }
            Message::TabCopySection(section, selected) => {
                if let Some(copy) = self.tab_settings_copy.as_mut() {
                    copy.sections.retain(|item| *item != section);
                    if selected {
                        copy.sections.push(section);
                    }
                }
            }
            Message::TabCopyApply => return self.apply_tab_settings_copy(),
            Message::DebugTab(0) => {
                let main = self.main_window.id;
                for (place, layout) in self.layout_manager.layouts.iter_mut().enumerate() {
                    log::info!("debug: footprints of tab {}", place + 1);
                    layout.dashboard.debug_footprint_check(main);
                }
            }
            Message::DebugTab(tab) => {
                let id = self.layout_manager.layouts.get(tab.saturating_sub(1));
                if let Some(id) = id.map(|layout| layout.id.unique) {
                    log::info!("debug: tab {tab}");
                    return self.update(Message::TabSelect(id));
                }
            }
            Message::TabShortcut(tab) => {
                let layouts = &self.layout_manager.layouts;
                let layout = match tab {
                    0 => layouts.last(),
                    place => layouts.get(place - 1),
                };
                if let Some(id) = layout.map(|layout| layout.id.unique) {
                    return self.update(Message::TabSelect(id));
                }
            }
            Message::TabSelect(id) => {
                if self.layout_manager.active_layout_id().map(|l| l.unique) != Some(id) {
                    return self.update(Message::Layouts(
                        modal::layout_manager::Message::SelectActive(id),
                    ));
                }
            }
            Message::TabAdd => {
                // a new tab opens on a chart, with symbol search up so the symbol is picked at once
                let switch =
                    self.update(Message::Layouts(modal::layout_manager::Message::AddLayout));
                let search = Task::perform(
                    async {
                        let (tx, rx) = tokio::sync::oneshot::channel();
                        std::thread::spawn(move || {
                            std::thread::sleep(std::time::Duration::from_millis(400));
                            let _ = tx.send(());
                        });
                        let _ = rx.await;
                    },
                    |()| Message::TopBar(screen::topbar::Message::SymbolSearch),
                );
                return switch.chain(search);
            }
            Message::TabClose(id) => {
                if self.layout_manager.layouts.len() <= 1 {
                    return Task::none();
                }
                let active = self.layout_manager.active_layout_id().map(|l| l.unique);
                let mut task = Task::none();
                if active == Some(id) {
                    let index = self
                        .layout_manager
                        .layouts
                        .iter()
                        .position(|layout| layout.id.unique == id)
                        .unwrap_or(0);
                    let neighbour = self.layout_manager.layouts
                        [if index > 0 { index - 1 } else { 1 }]
                    .id
                    .unique;
                    task = self.update(Message::Layouts(
                        modal::layout_manager::Message::SelectActive(neighbour),
                    ));
                }
                let _ = self
                    .layout_manager
                    .update(modal::layout_manager::Message::RemoveLayout(id));
                self.layout_manager.edit_mode = modal::layout_manager::Editing::None;
                return task;
            }
            Message::WindowEvent(event) => return self.handle_window_event(event),
            Message::WindowScaleFactorUpdated {
                window,
                scale_factor,
            } => {
                self.window_scale_factors.set(window, scale_factor);
            }
            Message::GoBack => {
                let main_window = self.main_window.id;

                if self.screener.open {
                    self.screener.open = false;
                } else if let Some(menu) = &mut self.templates_menu {
                    if menu.escape() {
                        self.templates_menu = None;
                    }
                } else if self.sidebar.active_menu().is_some() {
                    self.sidebar.set_menu(None);
                } else {
                    if self.active_dashboard_mut().go_back(main_window) {
                        return Task::none();
                    } else if self.active_dashboard().focus.is_some() {
                        self.active_dashboard_mut().clear_focus();
                    } else {
                        self.sidebar.hide_tickers_table();
                    }
                }
            }
            Message::Dashboard {
                layout_id: None,
                event: dashboard::Message::Pane(window, dashboard::pane::Message::PaneDragged(drag)),
            } if window::MULTI_WINDOW_SUPPORTED
                && !matches!(drag, iced::widget::pane_grid::DragEvent::Dropped { .. }) =>
            {
                match drag {
                    iced::widget::pane_grid::DragEvent::Picked { pane } => {
                        self.dock_start(docking::Source::Pane(window, pane));
                    }
                    iced::widget::pane_grid::DragEvent::Canceled { pane } => {
                        return self.dock_pane_released(window, pane);
                    }
                    iced::widget::pane_grid::DragEvent::Dropped { .. } => {}
                }
            }
            Message::Dashboard {
                layout_id: None,
                event: dashboard::Message::Pane(window, dashboard::pane::Message::Popout),
            } if window == self.main_window.id => return self.pane_popout(),
            Message::Dashboard {
                layout_id: None,
                event: dashboard::Message::Pane(window, dashboard::pane::Message::GripPressed(pane)),
            } if window::MULTI_WINDOW_SUPPORTED => {
                self.dock_start(docking::Source::Pane(window, pane));
                if let Some(drag) = self.dock.as_mut() {
                    drag.via_grip = true;
                }
            }
            Message::Dashboard {
                layout_id: None,
                event:
                    dashboard::Message::Pane(window, dashboard::pane::Message::SymbolPressed(pane)),
            } => {
                self.dock_start(docking::Source::Pane(window, pane));
                if let Some(drag) = self.dock.as_mut() {
                    drag.via_grip = true;
                    drag.click_opens_list = true;
                }
            }
            Message::Dashboard {
                layout_id: id,
                event: msg,
            } => {
                if let dashboard::Message::Pane(
                    window,
                    dashboard::pane::Message::PaneDragged(drag),
                ) = &msg
                {
                    // dropped in the middle of the main window: a whole tab of its own
                    if let iced::widget::pane_grid::DragEvent::Dropped { pane, .. } = drag
                        && let Some(dragged) = self.dock.filter(|d| {
                            d.moved && d.source == docking::Source::Pane(*window, *pane)
                        })
                        && let target @ docking::Target::FullTab { .. } = self.dock_target(&dragged)
                    {
                        let source = docking::Source::Pane(*window, *pane);
                        self.dock = None;
                        return self.dock_apply(source, target);
                    }
                    // dropped elsewhere inside its own grid: the grid moves it
                    self.dock = None;
                }
                let Some(active_layout) = self.layout_manager.active_layout_id() else {
                    log::error!("No active layout to handle dashboard message");
                    return Task::none();
                };

                let main_window = self.main_window;
                let active_layout_id = active_layout.unique;
                let layout_id = id.unwrap_or(active_layout_id);

                let Some((main_task, event)) = self.layout_manager.update_dashboard(
                    msg,
                    &main_window,
                    &layout_id,
                    &self.data_sources,
                ) else {
                    return Task::none();
                };

                let additional_task = match event {
                    Some(dashboard::Event::OpenUrlRequested(url)) => {
                        self.open_url(&url);
                        Task::none()
                    }
                    Some(dashboard::Event::Notification(toast)) => {
                        self.notifications.push(toast);
                        Task::none()
                    }
                    Some(dashboard::Event::ResolveStreams { pane_id, streams }) => {
                        let tickers_info = self.sidebar.tickers_info();

                        let resolved_streams =
                            streams.into_iter().try_fold(vec![], |mut acc, persist| {
                                let resolver =
                                    |t: &exchange::Ticker| tickers_info.get(t).and_then(|opt| *opt);

                                match persist.into_stream_kinds(resolver) {
                                    Ok(mut resolved) => {
                                        acc.append(&mut resolved);
                                        Ok(acc)
                                    }
                                    Err(err) => Err(err),
                                }
                            });

                        log::debug!(
                            "resolve streams for pane {pane_id}: {}",
                            match &resolved_streams {
                                Ok(r) => format!("ok ({})", r.len()),
                                Err(e) => format!("waiting ({e})"),
                            }
                        );
                        match resolved_streams {
                            Ok(resolved) => {
                                if resolved.is_empty() {
                                    Task::none()
                                } else {
                                    let task = self
                                        .layout_manager
                                        .mut_dashboard(layout_id)
                                        .map(|dashboard| {
                                            dashboard.resolve_streams(
                                                main_window.id,
                                                pane_id,
                                                resolved,
                                            )
                                        })
                                        .unwrap_or_else(Task::none);
                                    self.map_dashboard_task(task, Some(layout_id))
                                }
                            }
                            Err(err) => {
                                if self.sidebar.is_metadata_loading() {
                                    // Metadata fetches are still in flight
                                    log::debug!(
                                        "Deferring stream resolution for pane {pane_id}: metadata still loading ({err})"
                                    );
                                } else if let Some(dashboard) =
                                    self.layout_manager.mut_dashboard(layout_id)
                                {
                                    log::debug!("Blocking streams for pane {pane_id}: {err}");
                                    dashboard.block_streams(
                                        main_window.id,
                                        pane_id,
                                        format!("Metadata not available: {err}"),
                                    );
                                }
                                Task::none()
                            }
                        }
                    }
                    Some(dashboard::Event::OpenAlertSettings) => {
                        return self.open_alert_settings();
                    }
                    Some(dashboard::Event::OpenNetworkSettings) => {
                        return self.update(Message::Sidebar(
                            screen::sidebar::Message::ToggleSidebarMenu(Some(
                                sidebar::Menu::Network,
                            )),
                        ));
                    }
                    Some(dashboard::Event::BackAsTab(window, pane)) => {
                        let end = self.layout_manager.layouts.len();
                        self.dock_apply(
                            docking::Source::Pane(window, pane),
                            docking::Target::Strip(end),
                        )
                    }
                    Some(dashboard::Event::RequestPalette) => {
                        let theme = self.theme.current().clone();

                        if let Some(dashboard) = self.layout_manager.mut_dashboard(layout_id) {
                            dashboard.theme_updated(main_window.id, &theme);
                        }

                        Task::none()
                    }
                    Some(dashboard::Event::PresetCommand {
                        window,
                        pane,
                        command,
                    }) => {
                        self.layout_manager.apply_preset_command(
                            main_window.id,
                            layout_id,
                            window,
                            pane,
                            command,
                        );
                        Task::none()
                    }
                    Some(dashboard::Event::IndicatorCatalog(message)) => {
                        self.update_shared_chart_resources(message)
                    }
                    None => Task::none(),
                };

                return self
                    .map_dashboard_task(main_task, Some(layout_id))
                    .chain(additional_task);
            }
            Message::RemoveNotification(index) => {
                self.notifications.remove(index);
            }
            Message::SharedChartResources(message) => {
                return self.update_shared_chart_resources(message);
            }
            Message::Layouts(message) => {
                let previous_layout = self.layout_manager.active_layout_id().map(|l| l.unique);
                let action = self.layout_manager.update(message);

                match action {
                    Some(modal::layout_manager::Action::ApplyTemplate(template)) => {
                        let target = self.top_bar_target();
                        let ticker = target.ticker.map(|info| info.ticker).unwrap_or_else(|| {
                            exchange::Ticker::new(
                                dashboard::DEFAULT_SYMBOL,
                                exchange::adapter::Exchange::BinanceLinear,
                            )
                        });
                        let timeframe = match target.basis {
                            Some(data::chart::Basis::Time(tf)) => tf,
                            _ => exchange::Timeframe::M5,
                        };
                        let main = self.main_window.id;
                        let task = self
                            .active_dashboard_mut()
                            .apply_template(template, ticker, timeframe, main);
                        self.sidebar.set_menu(None);
                        return self.map_dashboard_task(task, None);
                    }
                    Some(modal::layout_manager::Action::Select(layout))
                        if previous_layout == Some(layout) => {}
                    Some(modal::layout_manager::Action::Select(layout))
                        if window::MULTI_WINDOW_SUPPORTED && previous_layout.is_some() =>
                    {
                        // pop-out windows stay open and live across tab switches: they move to
                        // the tab that becomes active
                        let main = self.main_window.id;
                        let carried = previous_layout
                            .and_then(|id| self.layout_manager.mut_dashboard(id))
                            .map(Dashboard::take_popouts)
                            .unwrap_or_default();
                        let task = self.load_layout(layout, main);
                        if let Some(dashboard) = self.layout_manager.mut_dashboard(layout) {
                            dashboard.adopt_popouts(carried, main);
                        }
                        return task;
                    }
                    Some(modal::layout_manager::Action::Select(layout)) => {
                        return self.load_layout(layout, self.main_window.id);
                    }
                    Some(modal::layout_manager::Action::Clone(id)) => {
                        let manager = &mut self.layout_manager;

                        let source_data = manager.get(id).map(|layout| {
                            (
                                layout.id.name.clone(),
                                data::Dashboard::from(&layout.dashboard),
                            )
                        });

                        if let Some((name, ser_dashboard)) = source_data {
                            let new_uid = uuid::Uuid::new_v4();
                            let new_layout = LayoutId {
                                unique: new_uid,
                                name: manager.ensure_unique_name(&name, new_uid),
                            };

                            let mut popout_windows = Vec::new();

                            for (pane, window_spec) in &ser_dashboard.popout {
                                let configuration = configuration(pane.clone());
                                popout_windows.push((configuration, *window_spec));
                            }

                            let dashboard = Dashboard::from_config(
                                configuration(ser_dashboard.pane.clone()),
                                popout_windows,
                                ser_dashboard.chart_settings,
                            );

                            manager.insert_layout(new_layout.clone(), dashboard);
                        }
                    }
                    None => {}
                }
            }
            Message::MarketFlow => {}
            Message::GoldVenueTrades(venue, trades) => {
                let market = gold_venues::VENUES[venue].market;
                let main = self.main_window.id;
                for layout in self.layout_manager.layouts.iter_mut() {
                    layout
                        .dashboard
                        .ingest_gold_venue_trades(market, venue, &trades, main);
                }
            }
            Message::GoldVenueHistory(pane, sequence, load) => {
                self.venue_loads.push_back((pane, sequence, load));
            }
            Message::VenueBook(book) => {
                let main = self.main_window.id;
                for layout in self.layout_manager.layouts.iter_mut() {
                    layout.dashboard.ingest_venue_book(&book, main);
                }
            }
            Message::RecorderTrades(stream, trades) => {
                self.sidebar
                    .tickers_table
                    .receive_last_trade(stream.ticker_info().ticker, &trades);
                // Binance's are kept by the aggregate-trade tap of the stream itself
                if trade_recorder::needs_recording(stream.ticker_info().exchange()) {
                    trade_recorder::record(&stream.ticker_info(), &trades);
                }
            }
            Message::DebugCaptureBookmap(settings) => {
                let main = self.main_window.id;
                let prepare = if settings {
                    let dashboard = self.active_dashboard();
                    let target = if std::env::var_os("VAYNEX_DEBUG_BOOKMAP_CAPTURE")
                        .is_some_and(|value| value == "tape")
                    {
                        dashboard.first_tape_pane(main)
                    } else {
                        dashboard.target_pane(main)
                    };
                    target.map_or_else(Task::none, |(window, pane)| {
                        use dashboard::pane::content::kline::{
                            Message as KlineMessage, SettingsTab,
                        };
                        use dashboard::pane::{Event, InspectorPage, Message as PaneMessage};
                        let action = if std::env::var_os("VAYNEX_DEBUG_BOOKMAP_CAPTURE")
                            .is_some_and(|value| value == "trade-bars")
                        {
                            PaneMessage::PaneEvent(
                                pane,
                                Event::KlineInteraction(KlineMessage::SettingsTab(
                                    SettingsTab::Candles,
                                )),
                            )
                        } else {
                            PaneMessage::ToggleInspector(pane, InspectorPage::PaneSettings)
                        };
                        Task::done(Message::Dashboard {
                            layout_id: None,
                            event: dashboard::Message::Pane(window, action),
                        })
                    })
                } else {
                    Task::none()
                };
                return prepare.chain(
                    Task::perform(
                        tokio::time::sleep(std::time::Duration::from_millis(900)),
                        |()| (),
                    )
                    .then(move |()| iced::window::screenshot(main))
                    .then(move |shot| {
                        let path = data::data_path(Some(if settings {
                            "bookmap-settings.png"
                        } else {
                            "bookmap.png"
                        }));
                        if let Err(error) = crate::chart_image::write_qa_snapshot(&shot, &path) {
                            log::warn!("Bookmap QA screenshot failed: {error}");
                        }
                        Task::none()
                    }),
                );
            }
            Message::DebugSearch(query) => {
                let task = self.open_symbol_search();
                if let Some(state) = &mut self.symbol_search {
                    state.query = query;
                }
                return task;
            }
            Message::Calendar(message) => {
                if let Some(modal::calendar::Action::OpenUrl(url)) =
                    modal::calendar::update(message)
                {
                    self.open_url(url);
                }
            }
            Message::AudioStream(message) => {
                if let Some(event) = self.audio_stream.update(message) {
                    match event {
                        modal::audio::UpdateEvent::RetryFailed(err) => {
                            self.notifications
                                .push(Toast::error(format!("Audio still unavailable: {err}")));
                        }
                        modal::audio::UpdateEvent::RetrySucceeded => {
                            self.notifications.push(Toast::info(
                                "Audio output re-initialized successfully".to_string(),
                            ));
                        }
                    }
                }
            }
            Message::ThemeEditor(msg) => {
                let action = self.theme_editor.update(msg, self.theme.current());

                match action {
                    Some(modal::theme_editor::Action::Exit) => {
                        self.sidebar.set_menu(Some(sidebar::Menu::Settings));
                    }
                    Some(modal::theme_editor::Action::UpdateTheme(theme)) => {
                        self.replace_theme(theme);
                    }
                    None => {}
                }
            }
            Message::BackupResult(result) => match result {
                Ok(note) if note.is_empty() => {}
                Ok(note) => self.notifications.push(Toast::info(note)),
                Err(error) => self
                    .notifications
                    .push(Toast::error(format!("Backup: {error}"))),
            },
            Message::HistoryReady((loaded, failed)) => {
                if failed == 0 {
                    let _ = std::fs::write(data::data_path(Some("history-ready")), b"ok");
                    self.notifications.push(Toast::info(format!(
                        "Chart history ready: {loaded} markets downloaded."
                    )));
                } else {
                    self.notifications.push(Toast::warn(format!(
                        "Chart history: {loaded} markets downloaded, {failed} did not load (the rest loads when you open them; it is tried again next start)."
                    )));
                }
                return Task::none();
            }
            Message::Updater(message) => {
                return match self.updater.update(message) {
                    updater::Effect::None => Task::none(),
                    updater::Effect::Task(task) => task.map(Message::Updater),
                    updater::Effect::Note(note) => {
                        self.notifications.push(Toast::info(note));
                        Task::none()
                    }
                    updater::Effect::Exit => {
                        // the installer is running: leave so it can replace the program
                        self.hide_windows();
                        self.save_window_state();
                        iced::exit()
                    }
                };
            }
            Message::Settings(message) => {
                use modal::settings::Action;

                match self.settings.update(message) {
                    Some(Action::Persist) => return self.save_now(),
                    Some(Action::ThemeSelected(theme)) => {
                        self.theme_editor.reset_input();
                        self.replace_theme(theme);
                    }
                    Some(Action::SetMetadataCaching(enabled)) => {
                        self.sidebar.set_cache_enabled(enabled);
                    }
                    Some(Action::RefreshMetadata) => {
                        if let Some(task) = self.sidebar.force_refresh_metadata() {
                            return task.map(Message::Sidebar);
                        }
                    }
                    Some(Action::Updater(message)) => {
                        return self.update(Message::Updater(message));
                    }
                    Some(Action::RedrawCharts) => {
                        let main_window = self.main_window.id;
                        self.active_dashboard_mut()
                            .invalidate_all_panes(main_window);
                    }
                    Some(Action::OpenChartSettings) => {
                        // one settings place at a time: the app's closes, the chart's opens
                        self.sidebar.set_menu(None);
                        return self
                            .update(Message::TopBar(screen::topbar::Message::ChartSettings));
                    }
                    Some(Action::Backup(what)) => return self.backup(what),
                    Some(Action::OpenDataFolder) => {
                        if let Err(err) = data::open_data_folder() {
                            self.notifications
                                .push(Toast::error(format!("Failed to open data folder: {err}")));
                        }
                    }
                    Some(Action::OpenUrl(url)) => self.open_url(url.as_ref()),
                    Some(Action::Sidebar(message)) => {
                        return self.update(Message::Sidebar(message));
                    }
                    None => {}
                }
            }
            Message::NetworkEditor(msg) => {
                let action = self.network_editor.update(msg);

                match action {
                    Some(network_editor::Action::ApplyProxy(ref proxy)) => {
                        if let Some(proxy) = proxy {
                            data::config::auth::save_proxy_auth(proxy);
                        } else if let Some(ref old_proxy) = self.network.wanted().proxy {
                            data::config::auth::delete_proxy_auth(old_proxy);
                        }

                        self.network.set_wanted(data::Network {
                            proxy: proxy.clone(),
                            ..self.network.wanted().clone()
                        });

                        return self.save_now();
                    }
                    Some(network_editor::Action::ApplyServerConfig {
                        mode,
                        url,
                        auth_token,
                    }) => {
                        if let Some(ref url) = url
                            && let Some(ref token) = auth_token
                        {
                            data::config::auth::save_server_token(url, token);
                        } else if let Some(ref old_url) = self.network.wanted().server_url {
                            data::config::auth::delete_server_token(old_url);
                        }

                        self.network.set_wanted(data::Network {
                            server_url: url,
                            server_auth_token: auth_token,
                            trade_fetch_mode: mode,
                            ..self.network.wanted().clone()
                        });

                        return self.save_now();
                    }
                    Some(network_editor::Action::Exit) => {
                        self.sidebar.set_menu(Some(sidebar::Menu::Settings));
                    }
                    None => {}
                }
            }
            Message::TopBar(message) => return self.update_top_bar(message),
            Message::Sidebar(screen::sidebar::Message::TickersTable(
                screen::sidebar::tickers_table::Message::OpenSymbolSearch,
            )) => return self.open_symbol_search(),
            Message::OiSettings(message) => {
                let copy = match &message {
                    screen::oi_settings::Message::CopyLink(which) => Some(which.url()),
                    _ => None,
                };
                self.oi_settings_open = screen::oi_settings::update(message);
                if let Some(link) = copy {
                    return iced::clipboard::write(link.to_owned());
                }
            }
            Message::TemplatesMenu(message) => {
                use screen::templates_menu::Outcome;
                let Some(state) = &mut self.templates_menu else {
                    return Task::none();
                };
                let library = self.layout_manager.chart_resources().presets();
                match state.update(message, library) {
                    Outcome::None => {}
                    Outcome::Close => self.templates_menu = None,
                    Outcome::Focus(id) => return iced::widget::operation::focus(id),
                    Outcome::Editor(editor, close) => {
                        if close {
                            self.templates_menu = None;
                        }
                        let main = self.main_window.id;
                        let Some((window, pane)) = self.active_dashboard().target_pane(main) else {
                            return Task::none();
                        };
                        return self.update(Message::Dashboard {
                            layout_id: None,
                            event: dashboard::Message::Pane(
                                window,
                                dashboard::pane::Message::PaneEvent(
                                    pane,
                                    dashboard::pane::Event::PresetEditor(editor),
                                ),
                            ),
                        });
                    }
                }
            }
            Message::AlertDialog(message) => {
                use screen::alert_dialog::Message as A;
                match message {
                    A::LineEnable(tab, pane, id, on) => {
                        if let Some(dashboard) = self.layout_manager.mut_dashboard(tab) {
                            dashboard.alert_line_command(
                                pane,
                                id,
                                dashboard::pane::content::kline::AlertLineCommand::Enable(on),
                            );
                        }
                    }
                    A::LineRemove(tab, pane, id) => {
                        if let Some(dashboard) = self.layout_manager.mut_dashboard(tab) {
                            dashboard.alert_line_command(
                                pane,
                                id,
                                dashboard::pane::content::kline::AlertLineCommand::Remove,
                            );
                        }
                    }
                    A::ToggleGuide(channel) => {
                        if let Some(state) = &mut self.alert_dialog {
                            state.toggle_guide(channel);
                        }
                    }
                    A::NtfyOpenApp => self.open_url(alert_channels::NTFY_APP_URL),
                    A::SoundImport => {
                        return Task::perform(alert_sound::pick_and_import(), |result| {
                            Message::AlertDialog(screen::alert_dialog::Message::SoundImported(
                                result,
                            ))
                        });
                    }
                    A::OpenGmailAppPasswords => {
                        self.open_url(alert_channels::GMAIL_APP_PASSWORDS_URL)
                    }
                    A::Test(_)
                    | A::Desktop(_)
                    | A::News(_)
                    | A::NtfyOn(_)
                    | A::NtfyTopic(_)
                    | A::NtfyRandomTopic
                    | A::DiscordOn(_)
                    | A::DiscordWebhook(_)
                    | A::EmailOn(_)
                    | A::EmailHost(_)
                    | A::EmailPort(_)
                    | A::EmailUser(_)
                    | A::EmailPassword(_)
                    | A::EmailTo(_)
                    | A::EmailProvider(_)
                    | A::SoundAlert(_)
                    | A::SoundNews(_)
                    | A::SoundVolume(_)
                    | A::SoundTest(_)
                    | A::SoundImported(_)
                    | A::SoundRemove(_) => {
                        if let Some(state) = &mut self.alert_dialog {
                            screen::alert_dialog::update_channels(state, &message);
                        }
                    }
                    A::Remove(id) => {
                        alerts_store().lock().map(|mut a| a.remove(id)).ok();
                    }
                    A::Close => self.alert_dialog = None,
                    A::TgTokenInput(value) => {
                        if let Some(state) = &mut self.alert_dialog {
                            state.tg_token = value;
                        }
                    }
                    A::TgSaveToken => {
                        if let Some(state) = &mut self.alert_dialog {
                            telegram::set_token(std::mem::take(&mut state.tg_token));
                        }
                    }
                    A::TgOpenBotFather => self.open_url(telegram::BOTFATHER_URL),
                    A::TgOpenBot => {
                        let bot = telegram::config().bot_username;
                        self.open_url(&format!("https://t.me/{bot}"));
                    }
                    A::TgConnect => telegram::connect(),
                    A::TgTest => telegram::send_test(),
                    A::TgAlerts(on) => telegram::set_alerts(on),
                    A::TgNews(on) => telegram::set_news(on),
                    A::TgDisconnect => telegram::disconnect(),
                }
            }
            Message::Screener(message) => {
                use screen::screener::Message as S;
                let state = &mut self.screener;
                let settings = !matches!(
                    message,
                    S::Scan | S::Tick | S::Scanned(..) | S::Close | S::Select(_)
                );
                match message {
                    S::Universe(universe) => state.universe = universe,
                    S::Timeframe(timeframe) => state.timeframe = timeframe,
                    S::Preset(preset) => state.toggle(preset),
                    S::ShowAll => state.presets.clear(),
                    S::Sort(sort) => state.sort = sort,
                    S::Auto(on) => state.auto = on,
                    S::Alerts(on) => state.alerts = on,
                    S::Tick if !state.due(exchange::UnixMs::now().as_u64()) => {}
                    S::Scan | S::Tick => {
                        let by_itself = matches!(message, S::Tick);
                        let table = &self.sidebar.tickers_table;
                        let markets = table.screener_markets(
                            state.universe == screen::screener::Universe::Watchlist,
                            screen::screener::MAX_MARKETS,
                        );
                        return state
                            .scan(table.adapter_handles(), markets, by_itself)
                            .map(Message::Screener);
                    }
                    S::Scanned(rows, failed) => {
                        if let Some(text) = state.finish(rows, failed) {
                            log::info!("screener alert: {text}");
                            self.notifications
                                .push(Toast::warn(format!("ALERT  {text}")));
                            alert_channels::alert(&format!("🔔 {text}"), "");
                        }
                    }
                    S::Close => state.open = false,
                    S::Select(ticker) => {
                        state.open = false;
                        return self.update(Message::Sidebar(
                            screen::sidebar::Message::TickersTable(
                                screen::sidebar::tickers_table::Message::TickerSelected(
                                    ticker, None,
                                ),
                            ),
                        ));
                    }
                }
                if settings {
                    self.screener.save();
                }
            }
            Message::SymbolSearch(message) => {
                use screen::symbol_search::Message as S;
                match message {
                    S::Query(query) => {
                        if let Some(state) = &mut self.symbol_search {
                            state.query = query;
                        }
                    }
                    S::Category(category) => {
                        if let Some(state) = &mut self.symbol_search {
                            state.category = category;
                        }
                    }
                    S::Close => self.symbol_search = None,
                    S::Submit => {
                        let top = self.symbol_search.as_ref().and_then(|state| {
                            self.sidebar
                                .tickers_table
                                .search_hits(&state.query, state.category, 1)
                                .into_iter()
                                .next()
                        });
                        if let Some(hit) = top {
                            return self.update(Message::SymbolSearch(S::Select(hit.ticker)));
                        }
                    }
                    S::Select(ticker) => {
                        self.symbol_search = None;
                        return self.update(Message::Sidebar(
                            screen::sidebar::Message::TickersTable(
                                screen::sidebar::tickers_table::Message::TickerSelected(
                                    ticker, None,
                                ),
                            ),
                        ));
                    }
                    S::ToggleFavorite(ticker) => {
                        return self.update(Message::Sidebar(
                            screen::sidebar::Message::TickersTable(
                                screen::sidebar::tickers_table::Message::FavoriteTicker(ticker),
                            ),
                        ));
                    }
                }
            }
            Message::DebugAddIndicators(ids) => {
                let main = self.main_window.id;
                let Some((window, pane)) = self.active_dashboard().target_pane(main) else {
                    return Task::none();
                };
                use dashboard::pane::content::kline::indicator_browser::Message as Browser;
                // "study:N" = KlineStudy::ALL[N] (profiles); anything else is an indicator id
                let messages = ids
                    .iter()
                    .filter_map(|id| match id.strip_prefix("study:") {
                        Some(n) => n
                            .parse::<usize>()
                            .ok()
                            .and_then(|n| {
                                data::chart::kline::studies::KlineStudy::ALL.get(n).copied()
                            })
                            .map(Browser::ToggleStudy),
                        None => data::chart::kline::IndicatorId::parse(id)
                            .ok()
                            .map(Browser::ToggleIndicator),
                    })
                    .collect::<Vec<_>>();
                // "pine:open=Title" / "pine:ask" / "pine:keep" / "pine:delete" = the Pine Editor's
                // buttons
                let messages = messages.into_iter().chain(ids.iter().filter_map(|id| {
                    use dashboard::pane::content::kline::indicator_browser::pine::SavedScript;
                    Some(match id.strip_prefix("pine:")? {
                        "ask" => Browser::PineAskDelete,
                        "keep" => Browser::PineKeep,
                        "delete" => Browser::PineDelete,
                        other => {
                            let title = other.strip_prefix("open=")?;
                            let (id, title) = data::chart::kline::indicators::pine_scripts()
                                .into_iter()
                                .find(|(_, t)| t == title)?;
                            Browser::PineOpen(SavedScript { id, title })
                        }
                    })
                }));
                // "star:Tool" / "tool:Tool" / "group:N" = the drawing sidebar: star a tool, pick
                // it, open the list of the Nth group
                let sidebar = ids
                    .iter()
                    .filter_map(|id| {
                        use dashboard::pane::content::kline::{Message as K, drawing};
                        use drawing::DrawingMessage as D;
                        let (what, name) = id.split_once(':')?;
                        let tool = || {
                            serde_json::from_value(serde_json::Value::String(name.to_owned())).ok()
                        };
                        let message = match what {
                            "star" => D::ToggleFavorite(tool()?),
                            "tool" => D::SelectTool(tool()?),
                            "favorites" => D::ToggleFavoritesBar,
                            "favorite" => D::SelectFavorite(name.parse().ok()?),
                            "select" => D::OpenDrawingToolbar(data::chart::kline::drawing::DrawingId(
                                name.parse().ok()?,
                            )),
                            "settings" => D::OpenSettings,
                            "name" => D::StyleNameInput(name.to_owned()),
                            "save" => D::SaveStyle,
                            "apply" => D::ApplyStyle(name.to_owned()),
                            "group" => D::GroupMenu(
                                *data::chart::kline::drawing::ToolGroup::ALL
                                    .get(name.parse::<usize>().ok()?)?,
                            ),
                            _ => return None,
                        };
                        Some(K::Drawing(drawing::Event::Tools(message)))
                    })
                    .collect::<Vec<_>>();
                // "draw:N" = a set of sample drawings (drawing tool test runs)
                // "replay:step" / "replay:ten" / "replay:back" = the replay bar's buttons
                let messages = messages
                    .map(dashboard::pane::content::kline::Message::IndicatorBrowser)
                    .chain(ids.iter().filter_map(|id| {
                        id.strip_prefix("draw:")
                            .and_then(|n| n.parse::<u8>().ok())
                            .map(dashboard::pane::content::kline::Message::DebugDrawDemo)
                    }))
                    .chain(ids.iter().filter_map(|id| {
                        use dashboard::pane::content::kline::replay::Message as R;
                        let step = match id.as_str() {
                            "replay:step" => R::Step,
                            "replay:ten" => R::StepTen,
                            "replay:back" => R::Back,
                            "replay:go" => R::GoTo,
                            other if other.starts_with("replay:scrub=") => {
                                R::Scrub(other["replay:scrub=".len()..].parse().unwrap_or(0.0))
                            }
                            "replay:buy" => R::QuickTrade(true),
                            "replay:sell" => R::QuickTrade(false),
                            "replay:lots" => R::SizeMode("Lots"),
                            "replay:confirm" => R::QuickConfirm,
                            "replay:compact" => R::ToggleCompact,
                            "replay:trade" => R::Panel(Some(
                                dashboard::pane::content::kline::replay::Panel::Trade,
                            )),
                            "replay:account" => R::Panel(Some(
                                dashboard::pane::content::kline::replay::Panel::Account,
                            )),
                            "replay:stats" => R::Panel(Some(
                                dashboard::pane::content::kline::replay::Panel::Stats,
                            )),
                            "replay:panel" => R::Panel(None),
                            "replay:history" => R::Panel(Some(
                                dashboard::pane::content::kline::replay::Panel::History,
                            )),
                            "replay:show0" => R::ShowTrade(0),
                            "replay:show1" => R::ShowTrade(1),
                            "replay:scrubdone" => R::ScrubDone,
                            "replay:play" => R::PlayPause,
                            "replay:sel0" => R::SelectTrade(Some(0)),
                            "replay:del0" => R::DeleteTrade(0),
                            other => R::DateInput(other.strip_prefix("replay:date=")?.to_owned()),
                        };
                        Some(dashboard::pane::content::kline::Message::Replay(step))
                    }))
                    .chain(sidebar)
                    .collect::<Vec<_>>();
                let tasks = messages
                    .into_iter()
                    .map(|message| {
                        self.update(Message::Dashboard {
                            layout_id: None,
                            event: dashboard::Message::Pane(
                                window,
                                dashboard::pane::Message::PaneEvent(
                                    pane,
                                    dashboard::pane::Event::KlineInteraction(message),
                                ),
                            ),
                        })
                    })
                    .collect::<Vec<_>>();
                return Task::batch(tasks);
            }
            Message::Sidebar(message) => {
                let (task, action) = self.sidebar.update(message);

                match action {
                    Some(screen::sidebar::Action::MenuChanged(Some(sidebar::Menu::Network))) => {
                        self.network_editor = NetworkEditor::new(&self.network);
                    }
                    Some(screen::sidebar::Action::MenuChanged(Some(sidebar::Menu::Calendar))) => {
                        return Task::batch([
                            task.map(Message::Sidebar),
                            modal::calendar::scroll_to_now(),
                        ]);
                    }
                    Some(screen::sidebar::Action::MenuChanged(Some(sidebar::Menu::Settings))) => {
                        // one settings place at a time: the charts' settings panels close
                        let main = self.main_window.id;
                        self.active_dashboard_mut().close_chart_settings(main);
                    }
                    Some(screen::sidebar::Action::MenuChanged(_)) => {}
                    Some(screen::sidebar::Action::PineEditor) => {
                        return self.update(Message::TopBar(screen::topbar::Message::PineEditor));
                    }

                    Some(screen::sidebar::Action::TickerSelected(ticker_info, content)) => {
                        let main_window_id = self.main_window.id;
                        let data_sources = Arc::clone(&self.data_sources);
                        if self.layout_manager.active_layout_id().is_none() {
                            return task.map(Message::Sidebar);
                        }

                        let dashboard_task = {
                            if let Some(kind) = content {
                                self.active_dashboard_mut().init_focused_pane(
                                    &data_sources,
                                    main_window_id,
                                    ticker_info,
                                    kind,
                                )
                            } else {
                                self.active_dashboard_mut().switch_tickers_in_group(
                                    &data_sources,
                                    main_window_id,
                                    ticker_info,
                                )
                            }
                        };

                        return self.map_dashboard_task(dashboard_task, None);
                    }
                    Some(screen::sidebar::Action::ErrorOccurred(err)) => {
                        self.notifications.push(Toast::error(err.to_string()));
                    }
                    None => {}
                }

                return task.map(Message::Sidebar);
            }
        }
        Task::none()
    }

    fn backup(&mut self, what: modal::settings::Backup) -> Task<Message> {
        use modal::settings::Backup;
        let done = |result: Option<Result<String, String>>| match result {
            Some(result) => Message::BackupResult(result),
            None => Message::BackupResult(Ok(String::new())),
        };
        match what {
            Backup::Now => {
                // the layouts as they are now, not as at the last exit
                self.save_window_state();
                Task::perform(
                    async {
                        let file = rfd::AsyncFileDialog::new()
                            .add_filter("VAYNEX backup", &["zip"])
                            .set_file_name(backup::default_name())
                            .save_file()
                            .await?;
                        let mut path = file.path().to_path_buf();
                        if path.extension().is_none() {
                            path.set_extension("zip");
                        }
                        let shown = path.display().to_string();
                        Some(
                            tokio::task::spawn_blocking(move || backup::create(&path))
                                .await
                                .map_err(|e| e.to_string())
                                .and_then(|r| r)
                                .map(|n| format!("Backed up {n} files to {shown}")),
                        )
                    },
                    done,
                )
            }
            Backup::Restore => Task::perform(
                async {
                    let file = rfd::AsyncFileDialog::new()
                        .add_filter("VAYNEX backup", &["zip"])
                        .pick_file()
                        .await?;
                    let path = file.path().to_path_buf();
                    Some(
                        tokio::task::spawn_blocking(move || backup::stage_restore(&path))
                            .await
                            .map_err(|e| e.to_string())
                            .and_then(|r| r)
                            .map(|n| {
                                format!(
                                    "Restore ready ({n} files): close and reopen VAYNEX to load it. What it replaces is kept in the data folder's backups."
                                )
                            }),
                    )
                },
                done,
            ),
            Backup::ChooseAutoFolder => Task::perform(
                async {
                    let folder = rfd::AsyncFileDialog::new().pick_folder().await?;
                    let folder = folder.path().to_path_buf();
                    backup::set_auto_folder(Some(folder.clone()));
                    let wrote = tokio::task::spawn_blocking(backup::auto_backup_if_due)
                        .await
                        .ok()
                        .flatten();
                    Some(Ok(format!(
                        "Daily backup to {}{}",
                        folder.display(),
                        if wrote.is_some() {
                            " (today's copy written)"
                        } else {
                            ""
                        }
                    )))
                },
                done,
            ),
            Backup::AutoOff => {
                backup::set_auto_folder(None);
                Task::done(Message::BackupResult(Ok("Daily backup off".to_string())))
            }
        }
    }

    fn save_now(&mut self) -> Task<Message> {
        self.save_window_state();
        Task::none()
    }

    fn save_window_state(&mut self) {
        let windows = self.window_geometry.clone();
        self.save_state_to_disk(&windows);
    }

    fn view(&self, id: window::Id) -> Element<'_, Message> {
        if !perf_timing() {
            return self.view_inner(id);
        }
        let started = std::time::Instant::now();
        let element = self.view_inner(id);
        let ms = started.elapsed().as_secs_f64() * 1000.0;
        if ms > 30.0 {
            log::info!("perf slow view {ms:.0} ms");
        }
        perf_note(&PERF_VIEW, "view", started);
        element
    }

    fn view_inner(&self, id: window::Id) -> Element<'_, Message> {
        let dashboard = self.active_dashboard();
        let sidebar_pos = self.sidebar.position();

        let pixel_ratio = self
            .window_scale_factors
            .pixel_ratio_for_window(id, self.settings.scale_factor);

        let tickers_table = &self.sidebar.tickers_table;

        let content = if id == self.main_window.id {
            let sidebar_view = self
                .sidebar
                .view(self.audio_stream.volume())
                .map(Message::Sidebar);
            let dashboard_view = dashboard
                .view(
                    &self.main_window,
                    tickers_table,
                    self.settings.timezone,
                    pixel_ratio,
                    &self.theme,
                    self.layout_manager.chart_resources(),
                )
                .map(move |msg| Message::Dashboard {
                    layout_id: None,
                    event: msg,
                });

            let header_title = {
                #[cfg(target_os = "macos")]
                {
                    iced::widget::center(
                        text("VAYNEX")
                            .font(iced::Font {
                                weight: iced::font::Weight::Bold,
                                ..Default::default()
                            })
                            .size(crate::style::text_size::TITLE)
                            .style(style::title_text),
                    )
                    .height(20)
                    .align_y(Alignment::Center)
                    .padding(padding::top(4))
                }
                #[cfg(not(target_os = "macos"))]
                {
                    column![]
                }
            };

            let dashboard_row = match sidebar_pos {
                sidebar::Position::Left => row![sidebar_view, dashboard_view],
                sidebar::Position::Right => row![dashboard_view, sidebar_view],
            };

            let top_bar = screen::topbar::view(
                self.top_bar_target(),
                screen::topbar::MenuState {
                    layouts_open: self.sidebar.is_menu_active(sidebar::Menu::Layout),
                    templates_open: self.templates_menu.is_some(),
                    settings_open: self.sidebar.is_menu_active(sidebar::Menu::Settings)
                        || self.sidebar.is_menu_active(sidebar::Menu::ThemeEditor)
                        || self.sidebar.is_menu_active(sidebar::Menu::Network),
                    light: data::config::theme::is_light_theme(self.theme.current()),
                },
            )
            .map(Message::TopBar);

            self.sidebar
                .tickers_table
                .active_ticker
                .set(self.top_bar_target().ticker.map(|info| info.ticker));

            let base = column![
                header_title,
                top_bar,
                self.tab_strip(),
                self.tab_settings_copy_panel(),
                dashboard_row.spacing(4).padding([6, 6]),
            ];
            let base: Element<'_, Message> = match &self.alert_dialog {
                Some(state) => {
                    let snapshot = alerts_store()
                        .lock()
                        .map(|a| a.active.clone())
                        .unwrap_or_default();
                    let active = self.layout_manager.active_layout_id().map(|l| l.unique);
                    let mut lines: Vec<_> = self
                        .layout_manager
                        .layouts
                        .iter()
                        .enumerate()
                        .flat_map(|(index, layout)| {
                            let tab = layout.id.unique;
                            let number = (Some(tab) != active).then_some(index + 1);
                            layout.dashboard.alert_lines().into_iter().map(
                                move |(pane, id, ticker, price, on)| {
                                    screen::alert_dialog::LineRow {
                                        tab,
                                        number,
                                        pane,
                                        id,
                                        symbol: ticker.display_symbol_and_type().0,
                                        price,
                                        on,
                                    }
                                },
                            )
                        })
                        .collect();
                    // the open tab's first
                    lines.sort_by_key(|line| line.number);
                    iced::widget::stack![
                        base,
                        screen::alert_dialog::view(state, lines, snapshot)
                            .map(Message::AlertDialog)
                    ]
                    .into()
                }
                None => base.into(),
            };
            // the chart history download's progress (first start of the public build)
            let base: Element<'_, Message> = match exchange::adapter::history_prefetch::progress() {
                Some((done, total, label)) => {
                    let card = iced::widget::container(
                        iced::widget::column![
                            iced::widget::text("Downloading chart history (once)")
                                .size(12.5)
                                .font(style::UI_BOLD),
                            iced::widget::progress_bar(0.0..=total.max(1) as f32, done as f32)
                                .girth(6),
                            iced::widget::text(format!("{done} / {total}  ·  {label}")).size(11.5),
                        ]
                        .spacing(6)
                        .width(260),
                    )
                    .padding(10)
                    .style(style::chart_modal);
                    iced::widget::stack![
                        base,
                        iced::widget::container(card)
                            .width(iced::Length::Fill)
                            .height(iced::Length::Fill)
                            .align_x(Alignment::Start)
                            .align_y(Alignment::End)
                            .padding(iced::Padding {
                                left: 60.0,
                                bottom: 40.0,
                                ..iced::Padding::ZERO
                            })
                    ]
                    .into()
                }
                None => base,
            };
            let base: Element<'_, Message> = if self.oi_settings_open {
                iced::widget::stack![base, screen::oi_settings::view().map(Message::OiSettings)]
                    .into()
            } else {
                base
            };
            let base: Element<'_, Message> = match (&self.templates_menu, self.templates_status()) {
                (Some(state), Some(status)) => iced::widget::stack![
                    base,
                    state
                        .view(self.layout_manager.chart_resources().presets(), status)
                        .map(Message::TemplatesMenu)
                ]
                .into(),
                _ => base,
            };
            let base: Element<'_, Message> = if self.screener.open {
                iced::widget::stack![
                    base,
                    screen::screener::view(&self.screener).map(Message::Screener)
                ]
                .into()
            } else {
                base
            };
            let base: Element<'_, Message> = match &self.symbol_search {
                Some(state) => iced::widget::stack![
                    base,
                    screen::symbol_search::view(state, tickers_table).map(Message::SymbolSearch)
                ]
                .into(),
                None => base.into(),
            };

            let base = if let Some(menu) = self.sidebar.active_menu() {
                self.view_with_modal(base, dashboard, menu)
            } else {
                base
            };
            // The update dialog must also receive input over the Settings panel.
            match self.updater.view() {
                Some(window) => iced::widget::stack![base, window.map(Message::Updater)].into(),
                None => base,
            }
        } else {
            container(
                dashboard
                    .view_window(
                        id,
                        &self.main_window,
                        tickers_table,
                        self.settings.timezone,
                        pixel_ratio,
                        &self.theme,
                        self.layout_manager.chart_resources(),
                    )
                    .map(move |msg| Message::Dashboard {
                        layout_id: None,
                        event: msg,
                    }),
            )
            .padding(padding::top(style::TITLE_PADDING_TOP))
            .into()
        };

        let content: Element<'_, Message> =
            iced::widget::stack![content, self.dock_zones(id)].into();

        toast::Manager::new(
            content,
            self.notifications.toasts(),
            match sidebar_pos {
                sidebar::Position::Left => Alignment::Start,
                sidebar::Position::Right => Alignment::End,
            },
            Message::RemoveNotification,
        )
        .into()
    }

    fn theme(&self, _window: window::Id) -> iced_core::Theme {
        self.theme.current().clone()
    }

    /// Chart tabs, TradingView-style: one per layout, named after its main chart's symbol.
    /// A tab's title: the symbol of its chart ("BTCUSDT · Binance"), else the layout's name.
    pub(crate) fn tab_title(&self, id: uuid::Uuid) -> String {
        let Some(layout) = self
            .layout_manager
            .layouts
            .iter()
            .find(|l| l.id.unique == id)
        else {
            return String::new();
        };
        let named = |ticker: exchange::Ticker| {
            let (symbol, _) = ticker.display_symbol_and_type();
            let venue = screen::symbols::venue_name(ticker.exchange.venue());
            format!("{symbol} · {venue}")
        };
        layout
            .dashboard
            .chart_ticker_infos()
            .first()
            .map(|info| named(info.ticker))
            .or_else(|| layout.dashboard.saved_tickers().first().map(|t| named(*t)))
            .unwrap_or_else(|| layout.id.name.clone())
    }

    fn tab_strip(&self) -> Element<'_, Message> {
        use iced::widget::{button, container, row, text};
        let active = self.layout_manager.active_layout_id().map(|l| l.unique);
        let mut tabs = row![].spacing(2).align_y(Alignment::Center);
        let closable = self.layout_manager.layouts.len() > 1;
        for layout in &self.layout_manager.layouts {
            let id = layout.id.unique;
            let selected = active == Some(id);
            let title = layout
                .dashboard
                .chart_ticker_infos()
                .first()
                .map(|info| {
                    let (symbol, _) = info.ticker.display_symbol_and_type();
                    let venue = screen::symbols::venue_name(info.ticker.exchange.venue());
                    format!("{symbol} · {venue}")
                })
                // a tab not opened yet: the symbol it was saved with
                .or_else(|| {
                    layout.dashboard.saved_tickers().first().map(|ticker| {
                        let (symbol, _) = ticker.display_symbol_and_type();
                        let venue = screen::symbols::venue_name(ticker.exchange.venue());
                        format!("{symbol} · {venue}")
                    })
                })
                .unwrap_or_else(|| layout.id.name.clone());
            let mut content = row![text(title).size(12)]
                .spacing(8)
                .align_y(Alignment::Center);
            if closable {
                content = content.push(
                    button(text("×").size(13))
                        .padding([0, 4])
                        .style(|theme, status| style::button::transparent(theme, status, false))
                        .on_press(Message::TabClose(id)),
                );
            }
            if selected {
                content = content.push(iced::widget::tooltip(
                    button(text("⧉").size(12))
                        .padding([0, 4])
                        .style(|theme, status| style::button::transparent(theme, status, false))
                        .on_press(Message::TabPopout(id)),
                    container(text("Open in a new window (the tab moves there)").size(11.5))
                        .padding([4, 8])
                        .style(style::tooltip),
                    iced::widget::tooltip::Position::Bottom,
                ));
            }
            // a click selects, a drag moves the tab (docking.rs)
            let dragging = self
                .dock
                .is_some_and(|drag| drag.moved && drag.source == docking::Source::Tab(id));
            let tab = iced::widget::mouse_area(container(content).padding([4, 10]).style(
                move |theme: &iced::Theme| {
                    let p = theme.extended_palette();
                    container::Style {
                        background: Some(
                            if selected || dragging {
                                p.background.strong.color
                            } else {
                                p.background.weak.color
                            }
                            .scale_alpha(if selected { 1.0 } else { 0.5 })
                            .into(),
                        ),
                        border: iced::Border {
                            color: if selected {
                                p.primary.base.color
                            } else {
                                iced::Color::TRANSPARENT
                            },
                            width: 1.0,
                            radius: 4.0.into(),
                        },
                        text_color: Some(p.background.base.text),
                        ..Default::default()
                    }
                },
            ))
            .on_press(Message::TabPress(id))
            .interaction(if dragging {
                iced::mouse::Interaction::Grabbing
            } else {
                iced::mouse::Interaction::Pointer
            });
            let tab = iced::widget::tooltip(
                iced::widget::stack![
                    tab,
                    crate::widget::dock::probe(crate::widget::dock::Key::Tab(id))
                ],
                container(text(docking::tab_tip()).size(11.5))
                    .padding([4, 8])
                    .style(style::tooltip),
                iced::widget::tooltip::Position::Bottom,
            )
            .delay(std::time::Duration::from_millis(900));
            tabs = tabs.push(tab);
        }
        tabs = tabs.push(
            button(text("+").size(14))
                .padding([2, 10])
                .style(|theme, status| style::button::top_bar(theme, status, false))
                .on_press(Message::TabAdd),
        );
        let main = self.main_window.id;
        if let Some(source) = active
            && self
                .layout_manager
                .get(source)
                .is_some_and(|layout| layout.dashboard.has_copyable_charts(main))
            && self.layout_manager.layouts.iter().any(|layout| {
                layout.id.unique != source && layout.dashboard.has_copyable_charts(main)
            })
        {
            tabs = tabs.push(tooltip(
                button(style::icon_text(style::Icon::Clone, 13))
                    .padding([4, 8])
                    .style(|theme, status| style::button::top_bar(theme, status, false))
                    .on_press(Message::TabCopyOpen(source)),
                Some("Copy settings"),
                TooltipPosition::Bottom,
            ));
        }
        // the whole strip (not only the tabs) takes a dropped chart
        iced::widget::stack![
            container(tabs).padding([2, 8]).width(iced::Length::Fill),
            crate::widget::dock::probe(crate::widget::dock::Key::TabStrip)
        ]
        .into()
    }

    fn apply_tab_settings_copy(&mut self) -> Task<Message> {
        let Some(copy) = self.tab_settings_copy.take() else {
            return Task::none();
        };
        let main = self.main_window.id;
        let Some(source) = self
            .layout_manager
            .get(copy.source)
            .and_then(|layout| layout.dashboard.tab_chart_settings(main))
        else {
            return Task::none();
        };
        let mut tasks = Vec::new();
        let mut changed = 0;
        for id in copy.targets {
            if id == copy.source || copy.sections.is_empty() {
                continue;
            }
            if let Some(layout) = self.layout_manager.get_mut(id) {
                let (count, task) = layout.dashboard.copy_tab_chart_settings(
                    main,
                    &source,
                    &copy.sections,
                    &self.data_sources,
                );
                changed += count;
                tasks.push(task.map(move |event| Message::Dashboard {
                    layout_id: Some(id),
                    event,
                }));
            }
        }
        tasks.push(Task::done(Message::Dashboard {
            layout_id: None,
            event: dashboard::Message::Notification(Toast::info(if changed == 0 {
                "Selected charts already use these settings".into()
            } else {
                format!("Copied settings to {changed} chart(s)")
            })),
        }));
        Task::batch(tasks)
    }

    fn tab_settings_copy_panel(&self) -> Element<'_, Message> {
        use data::chart::kline::CopySection;
        use iced::widget::{button, checkbox, column, container, row, scrollable, text};
        let Some(copy) = &self.tab_settings_copy else {
            return iced::widget::Space::new().into();
        };
        let sections = column(CopySection::ALL.into_iter().map(|section| {
            checkbox(copy.sections.contains(&section))
                .label(section.label())
                .on_toggle(move |enabled| Message::TabCopySection(section, enabled))
                .into()
        }))
        .spacing(6);
        let mut selected = 0;
        let targets = column(self.layout_manager.layouts.iter().enumerate().filter_map(
            |(index, layout)| {
                let id = layout.id.unique;
                if id == copy.source || !layout.dashboard.has_copyable_charts(self.main_window.id) {
                    return None;
                }
                let checked = copy.targets.contains(&id);
                selected += usize::from(checked);
                Some(
                    checkbox(checked)
                        .label(format!("{}  {}", index + 1, self.tab_title(id)))
                        .on_toggle(move |enabled| Message::TabCopyTarget(id, enabled))
                        .into(),
                )
            },
        ))
        .spacing(6);
        container(
            column![
                text(format!("Copy from {}", self.tab_title(copy.source))).size(14),
                row![
                    column![text("Settings").size(12), sections].spacing(6),
                    column![
                        text("Destination tabs · all charts").size(12),
                        scrollable(targets).height(100)
                    ]
                    .spacing(6)
                ]
                .spacing(22),
                row![
                    button("Apply").on_press_maybe(
                        (selected > 0 && !copy.sections.is_empty())
                            .then_some(Message::TabCopyApply)
                    ),
                    button("Cancel").on_press(Message::TabCopyClose)
                ]
                .spacing(8)
            ]
            .spacing(8),
        )
        .padding([8, 14])
        .style(style::inspector_control)
        .into()
    }

    fn title(&self, _window: window::Id) -> String {
        "VAYNEX".to_string()
    }

    fn scale_factor(&self, _window: window::Id) -> f32 {
        self.settings.scale_factor.into()
    }

    fn subscription(&self) -> Subscription<Message> {
        let window_events = window::events().map(Message::WindowEvent);
        let sidebar = self.sidebar.subscription().map(Message::Sidebar);

        let exchange_streams = self.market_subscriptions().map(Message::MarketWsEvent);

        // Windows paints no frames of a minimized window, so the live work (alerts, charts, the
        // tabs in the background) needs a timer there: 20 times a second. The slow timer keeps
        // it going when frames stop for another reason (locked screen, display off).
        let tick = if self.all_minimized() {
            iced::time::every(MINIMIZED_ROUND).map(Message::TimerTick)
        } else {
            Subscription::batch([
                if hands_on::now() || self.is_loading || steady_round().is_zero() {
                    iced::window::frames().map(Message::Tick)
                } else {
                    // every round paints: a 144 Hz screen would more than double the work for
                    // prices that change a few times a second
                    let heavy = widget::chart::kline::heavy_lately();
                    let round = steady_round().max(if heavy { HEAVY_ROUND } else { std::time::Duration::ZERO });
                    iced::time::every(round).map(Message::Tick)
                },
                iced::time::every(FALLBACK_ROUND).map(Message::TimerTick),
            ])
        };
        let paints = if self.unpainted_windows.is_empty() {
            Subscription::none()
        } else {
            window::redraws().map(Message::WindowPaints)
        };

        let hotkeys = keyboard::listen().filter_map(|event| {
            let keyboard::Event::KeyPressed {
                key,
                physical_key,
                modifiers,
                ..
            } = event
            else {
                return None;
            };
            if let Some(tab) = tab_shortcut(physical_key, modifiers) {
                return Some(Message::TabShortcut(tab));
            }
            match key {
                keyboard::Key::Named(keyboard::key::Named::Escape) => Some(Message::GoBack),
                _ => None,
            }
        });

        // Use the watchlist stream for prices and for background history when enabled.
        let recorder = if self.sidebar.tickers_table.is_shown || trade_recorder::enabled() {
            let infos = self.sidebar.tickers_info();
            let mut by_exchange: std::collections::BTreeMap<
                String,
                (exchange::adapter::Exchange, Vec<exchange::TickerInfo>),
            > = Default::default();
            let mut favorites: Vec<_> = self
                .sidebar
                .tickers_table
                .favorited_tickers
                .iter()
                .copied()
                .collect();
            // the Gold Plans' live record needs XAUUSDT's trades, watched or not
            if gold_watch::active() {
                use exchange::adapter::convert;
                let watched =
                    |t: &exchange::Ticker| convert::is_gold(t) || convert::is_gold_source(t);
                if !favorites.iter().any(watched) {
                    favorites.push(convert::source_ticker());
                }
            }
            favorites.sort_by_key(|t| t.to_full_symbol_and_type().0);
            for ticker in favorites {
                // Binance USD-M (and the gold CFD made from it) is listened to as well: its
                // aggregate trades go to the footprint store (`trade_recorder::agg`), so a
                // watchlist symbol's footprint opens from disk at once instead of paging
                // through today's trades
                let binance_kept = trade_recorder::agg::covers(ticker.exchange);
                if matches!(
                    ticker.exchange.venue(),
                    exchange::adapter::Venue::Mt5 | exchange::adapter::Venue::Dukascopy
                ) || (!self.sidebar.tickers_table.is_shown
                    && !trade_recorder::needs_recording(ticker.exchange)
                    && !binance_kept)
                {
                    continue;
                }
                if let Some(Some(info)) = infos.get(&ticker) {
                    by_exchange
                        .entry(format!("{:?}", ticker.exchange))
                        .or_insert_with(|| (ticker.exchange, Vec::new()))
                        .1
                        .push(*info);
                }
            }
            {
                static LOGGED: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
                let summary: String = by_exchange
                    .values()
                    .map(|(exchange, tickers)| {
                        format!(
                            "{exchange:?}: {}",
                            tickers
                                .iter()
                                .map(|t| t.ticker.to_string())
                                .collect::<Vec<_>>()
                                .join(", ")
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(" | ");
                if let Ok(mut logged) = LOGGED.lock()
                    && *logged != summary
                {
                    log::info!("trade recorder listens to {summary}");
                    *logged = summary;
                }
            }
            Subscription::batch(by_exchange.into_values().map(|(exchange, tickers)| {
                let config = exchange::adapter::StreamConfig::new(
                    tickers,
                    exchange,
                    None,
                    exchange::PushFrequency::ServerDefault,
                );
                Subscription::run_with((self.data_sources.exchange.clone(), config), |data| {
                    data.0.trade_stream(&data.1)
                })
                .filter_map(|event| match event {
                    exchange::Event::TradesReceived(stream, _, trades) => {
                        Some(Message::RecorderTrades(stream, trades))
                    }
                    _ => None,
                })
            }))
        } else {
            Subscription::none()
        };

        // the cursor in any window while a tab / pane header is dragged
        // the release is always listened for: a quick click ends before a new subscription would
        // be running, and the drag it started would hang
        let dock_release = iced::event::listen_with(|event, _status, _window| match event {
            iced::Event::Mouse(
                iced::mouse::Event::WheelScrolled { .. } | iced::mouse::Event::ButtonPressed(_),
            )
            | iced::Event::Keyboard(keyboard::Event::KeyPressed { .. }) => {
                hands_on::used(matches!(
                    event,
                    iced::Event::Mouse(iced::mouse::Event::ButtonPressed(_))
                ));
                None
            }
            iced::Event::Mouse(iced::mouse::Event::ButtonReleased(button)) => {
                hands_on::used(false);
                (button == iced::mouse::Button::Left).then_some(Message::DockReleased)
            }
            _ => None,
        });
        let dock = if self.dock.is_some() {
            Subscription::batch([
                dock_release,
                iced::event::listen_with(|event, _status, window| match event {
                    iced::Event::Mouse(iced::mouse::Event::CursorMoved { position }) => {
                        Some(Message::DockMoved(window, position))
                    }
                    _ => None,
                }),
            ])
        } else {
            dock_release
        };

        let venue_books = Subscription::batch(
            self.wanted_books(Dashboard::venue_book_bases)
                .into_iter()
                .map(|base| {
                    Subscription::run_with(base, |base| {
                        exchange::adapter::venue_books::stream(base.clone())
                    })
                    .map(|book| Message::VenueBook(Box::new(book)))
                }),
        );

        let spot_books = Subscription::batch(
            self.wanted_books(Dashboard::spot_book_wants)
                .into_iter()
                .map(|want| {
                    Subscription::run_with(want, |(base, venue)| {
                        exchange::adapter::venue_books::spot_stream(base.clone(), *venue)
                    })
                    .map(|book| Message::VenueBook(Box::new(book)))
                }),
        );

        let mut venues = gold_watch::wanted_venues();
        for market in [gold_venues::Market::Gold, gold_venues::Market::Us100] {
            let shown = self
                .layout_manager
                .layouts
                .iter()
                .any(|layout| layout.dashboard.wants_venues(market, self.main_window.id));
            if shown {
                venues.extend(gold_venues::wanted(market));
            }
        }
        venues.sort_unstable();
        venues.dedup();
        let gold_venues = Subscription::batch(venues.into_iter().map(|index| {
            Subscription::run_with(index, |index| gold_venues::stream(*index))
                .with(index)
                .map(|(index, trades)| Message::GoldVenueTrades(index, trades))
        }));

        let market_flows = Subscription::batch(
            self.wanted_books(Dashboard::market_flow_wants)
                .into_iter()
                .map(|(asset, venue)| {
                    Subscription::run_with(
                        (self.data_sources.exchange.clone(), asset, venue),
                        |data| market_flow::stream(data.0.clone(), data.1.clone(), data.2),
                    )
                    .map(|()| Message::MarketFlow)
                }),
        );

        let screener = if self.screener.auto {
            iced::time::every(std::time::Duration::from_secs(10))
                .map(|_| Message::Screener(screen::screener::Message::Tick))
        } else {
            Subscription::none()
        };

        Subscription::batch(vec![
            screener,
            gold_venues,
            market_flows,
            venue_books,
            spot_books,
            exchange_streams,
            recorder,
            sidebar,
            window_events,
            tick,
            paints,
            hotkeys,
            dock,
        ])
    }

    /// The loads that came in, a few ms of them a frame: a chart reads two weeks, day by day.
    fn take_venue_loads(&mut self) {
        let started = std::time::Instant::now();
        let main = self.main_window.id;
        while started.elapsed() < std::time::Duration::from_millis(4) {
            // (a load is a day, taken in parts)
            if self
                .layout_manager
                .layouts
                .iter_mut()
                .any(|layout| layout.dashboard.take_venue_part(main))
            {
                continue;
            }
            let Some((pane, sequence, load)) = self.venue_loads.pop_front() else {
                break;
            };
            let mut load = Some(std::sync::Arc::unwrap_or_clone(load));
            for layout in self.layout_manager.layouts.iter_mut() {
                layout
                    .dashboard
                    .ingest_gold_venue_history(pane, sequence, &mut load, main);
            }
        }
    }

    /// Every 2 s: the recorded gold venue trades the XAUUSD CFD charts still need, read in the
    /// background.
    fn gold_venue_history(&mut self, now: std::time::Instant) -> Option<Task<Message>> {
        static LAST: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
        {
            let mut last = LAST.lock().ok()?;
            if last.is_some_and(|at| now.duration_since(at) < std::time::Duration::from_secs(2)) {
                return None;
            }
            *last = Some(now);
        }
        gold_watch::keep_running(&self.data_sources.exchange);
        let main = self.main_window.id;
        let wants: Vec<_> = self
            .layout_manager
            .layouts
            .iter_mut()
            .flat_map(|layout| layout.dashboard.gold_venue_history_wants(main))
            .collect();
        if wants.is_empty() {
            return None;
        }
        Some(Task::batch(wants.into_iter().map(
            |(market, pane, sequence, from, to, detail_from, shape)| {
                Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || {
                            data::background::in_turn(|| {
                                gold_venues::load_for(market, from, to, detail_from, shape)
                            })
                        })
                        .await
                        .unwrap_or_else(|_| (0, gold_venues::Load::Trades(Vec::new())))
                    },
                    move |(count, load)| {
                        if count > 0 {
                            log::info!(
                                "gold venues: {count} stored trades for a chart ({from}..{to})"
                            );
                        }
                        Message::GoldVenueHistory(pane, sequence, std::sync::Arc::new(load))
                    },
                )
            },
        )))
    }

    /// What the charts of all tabs want, each once, in a stable order.
    fn wanted_books<T: Ord>(&self, wants: impl Fn(&Dashboard, window::Id) -> Vec<T>) -> Vec<T> {
        let mut all: Vec<T> = self
            .layout_manager
            .layouts
            .iter()
            .flat_map(|layout| wants(&layout.dashboard, self.main_window.id))
            .collect();
        all.sort();
        all.dedup();
        all
    }

    /// The tabs not on screen go on loading and calculating, one of them a frame: each about once a
    /// second, those that load or calculate more often. Tabs not opened since the start are
    /// opened one after the other once the open tab is done, so it comes first.
    fn tick_hidden_tabs(&mut self, now: std::time::Instant) -> Task<Message> {
        const QUIET: std::time::Duration = std::time::Duration::from_millis(1000);
        const BUSY: std::time::Duration = std::time::Duration::from_millis(100);
        // its scripts and zones are looked at for alerts
        const ALERTS: std::time::Duration = std::time::Duration::from_millis(250);
        const OPEN_PAUSE: std::time::Duration = std::time::Duration::from_secs(3);
        const OPEN_ANYWAY: std::time::Duration = std::time::Duration::from_secs(45);
        // test switch: VAYNEX_NO_HIDDEN=1 (before/after timings)
        static OFF: std::sync::LazyLock<bool> =
            std::sync::LazyLock::new(|| std::env::var_os("VAYNEX_NO_HIDDEN").is_some());
        if *OFF {
            return Task::none();
        }
        let main = self.main_window.id;
        let Some(active) = self.layout_manager.active_layout_id().map(|l| l.unique) else {
            return Task::none();
        };
        let active_busy = self.active_dashboard().is_busy(main);
        // the open tab comes first: nothing new begins behind it while it calculates, or while
        // the user drags, scrolls or types
        let after_active = self.active_dashboard().is_calculating(main) || hands_on::now();
        let hidden = || {
            self.layout_manager
                .layouts
                .iter()
                .filter(|layout| layout.id.unique != active)
        };
        self.hidden_ticks
            .retain(|id, _| hidden().any(|layout| layout.id.unique == *id));
        let busy: Vec<_> = hidden()
            .filter(|layout| layout.dashboard.is_busy(main))
            .map(|layout| layout.id.unique)
            .collect();
        // few calculate at a time (one on a small PC), the others' turn comes after
        static AT_ONCE: std::sync::LazyLock<usize> = std::sync::LazyLock::new(|| {
            let threads = data::background::cores();
            if threads >= 8 { 2 } else { 1 }
        });
        let calculating: Vec<_> = hidden()
            .filter(|layout| layout.dashboard.is_calculating(main))
            .map(|layout| layout.id.unique)
            .collect();
        self.is_loading = active_busy || !busy.is_empty();
        let free = calculating.len() < *AT_ONCE;
        let loading = hidden().any(|layout| layout.dashboard.is_loading(main));
        // a tab opens its charts once the one before has its data (one that never gets it holds the
        // others up for a while only)
        let opened = self.hidden_opened.unwrap_or_else(started).elapsed();
        let next = (opened >= OPEN_PAUSE
            && !hands_on::now()
            && ((free && !loading && !active_busy) || opened >= OPEN_ANYWAY)
            && window::memory_to_spare())
            .then(|| {
                // those with alerts first
                hidden()
                    .filter(|layout| layout.dashboard.has_unopened(main))
                    .min_by_key(|layout| !layout.dashboard.has_alerts(main))
                    .map(|layout| layout.id.unique)
            })
            .flatten();
        let due = hidden()
            .map(|layout| (layout.id.unique, layout.dashboard.has_alerts(main)))
            .filter_map(|(id, alerts)| {
                let pause = if busy.contains(&id) || Some(id) == next {
                    BUSY
                } else if alerts {
                    ALERTS
                } else {
                    QUIET
                };
                match self.hidden_ticks.get(&id) {
                    Some(last) => {
                        let waited = now.saturating_duration_since(*last);
                        (waited >= pause).then_some((waited, id))
                    }
                    None => Some((std::time::Duration::MAX, id)),
                }
            })
            .max_by_key(|(waited, _)| *waited)
            .map(|(_, id)| id);
        let Some(id) = due else {
            return Task::none();
        };
        self.hidden_ticks.insert(id, now);
        let data_sources = Arc::clone(&self.data_sources);
        let task = self.layout_manager.mut_dashboard(id).map(|dashboard| {
            let how = dashboard::Hidden {
                open: Some(id) == next,
                wait_turn: (!free || after_active) && !calculating.contains(&id),
            };
            dashboard.tick_hidden(now, &data_sources, main, how)
        });
        if Some(id) == next {
            self.hidden_opened = Some(now);
            log::info!("perf: a tab in the background opens its charts");
        }
        task.map_or_else(Task::none, |task| self.map_dashboard_task(task, Some(id)))
    }

    /// The active tab's streams plus the candles, trades and DOM books of every other tab, so a
    /// tab switch shows up-to-date charts at once.
    fn market_subscriptions(&self) -> Subscription<exchange::Event> {
        let Some(active) = self.layout_manager.active_layout_id().map(|l| l.unique) else {
            return Subscription::none();
        };
        let mut streams = self.active_dashboard().streams.clone();
        for layout in self
            .layout_manager
            .layouts
            .iter()
            .filter(|layout| layout.id.unique != active)
        {
            streams.extend(
                layout.dashboard.streams.iter().filter(|stream| {
                    !matches!(stream, exchange::adapter::StreamKind::Depth { .. })
                }),
            );
            streams.extend(layout.dashboard.hidden_depth_streams(self.main_window.id));
        }
        Dashboard::market_subscriptions(&streams, &self.data_sources.exchange)
    }

    /// The top-bar chart's template and whether it changed since applied (`None`: no chart).
    fn templates_status(&self) -> Option<(Option<uuid::Uuid>, bool)> {
        let main = self.main_window.id;
        let dashboard = self.active_dashboard();
        let (window, pane) = dashboard.target_pane(main)?;
        dashboard
            .pane_state(window, pane, main)?
            .template_status(self.layout_manager.chart_resources().presets())
    }

    fn top_bar_target(&self) -> screen::topbar::Target {
        let dashboard = self.active_dashboard();
        let main = self.main_window.id;
        let Some(state) = dashboard
            .target_pane(main)
            .and_then(|(window, pane)| dashboard.pane_state(window, pane, main))
        else {
            return screen::topbar::Target::default();
        };
        screen::topbar::Target {
            ticker: state.stream_pair(),
            basis: state.top_bar_basis(),
            chart: state.top_bar_chart_kind(),
            price_chart_type: state.price_chart_type(),
            indicators_open: state.is_inspector_open(dashboard::pane::InspectorPage::Indicators),
            oi_zones: state.oi_zones_enabled(),
            update: self.updater.badge().is_some(),
            footprint_mode: state.footprint_mode(),
        }
    }

    /// Nothing is painted, so nobody looks at the charts.
    fn all_minimized(&self) -> bool {
        !self.window_handles.is_empty()
            && self
                .window_handles
                .values()
                .all(|handle| window::placement(Some(*handle)) == window::Placement::Minimized)
    }

    fn check_alerts(&mut self) {
        telegram::check_news(self.settings.timezone);
        if self.layout_manager.active_layout_id().is_none() {
            return;
        }
        /// How often a tab in the background looks where its drawings and levels are. Its prices
        /// are compared with them every time.
        const LOOK: std::time::Duration = std::time::Duration::from_millis(500);
        let main = self.main_window.id;
        let active = self.layout_manager.active_layout_id().map(|l| l.unique);
        // (a tab just left has to be looked at now: its alerts would be armed anew otherwise)
        let look = self
            .hidden_targets
            .0
            .is_none_or(|(looked, open)| looked.elapsed() >= LOOK || open != active);
        // where the prices went since the last time: a spike through a line and back counts too
        let ranges = std::mem::take(&mut self.alert_ranges);
        let path = |ticker: &exchange::Ticker, last: f64| {
            ranges
                .get(ticker)
                .map_or_else(|| vec![last], |range| range.path(last))
        };
        let Ok(mut store) = alerts_store().lock() else {
            return;
        };
        // the open tab first; what another one says carries its number
        let mut tabs: Vec<_> = self.layout_manager.layouts.iter().enumerate().collect();
        tabs.sort_by_key(|(_, layout)| Some(layout.id.unique) != active);
        let (mut prices, mut drawings, mut scripts) = (Vec::new(), Vec::new(), Vec::new());
        let mut hidden_targets = Vec::new();
        let mut charts = Vec::new();
        for (index, layout) in tabs {
            let hidden = Some(layout.id.unique) != active;
            let from = if hidden {
                format!("  ·  tab {}", index + 1)
            } else {
                String::new()
            };
            let own = layout.dashboard.chart_prices(layout.id.unique, main);
            let mut targets = if hidden {
                Vec::new()
            } else {
                layout.dashboard.drawing_alert_targets(layout.id.unique, main)
            };
            if hidden && look {
                hidden_targets.extend(layout.dashboard.drawing_alert_targets(layout.id.unique, main));
            }
            for (chart, ticker, last, live) in own {
                charts.push(chart);
                // two charts of a symbol can be a trade apart: one price for its alerts
                if prices.iter().all(|(known, _)| *known != ticker) {
                    prices.push((ticker, last));
                }
                let targets = targets
                    .iter_mut()
                    .find(|(of, _)| *of == chart)
                    .map(|(_, targets)| std::mem::take(targets));
                drawings.push((chart, ticker, last, live, targets, hidden, from.clone()));
            }
            if !hidden || look {
                let found = layout
                    .dashboard
                    .script_alert_events(layout.id.unique, main, |source| store.knows_script(source));
                scripts.push((found, from));
            }
        }
        if look {
            self.hidden_targets = (Some((std::time::Instant::now(), active)), hidden_targets);
        }
        store.keep_charts(&charts);
        for (ticker, last) in prices {
            let fired: Vec<_> = path(&ticker, last)
                .into_iter()
                .flat_map(|price| store.on_price(&ticker, price))
                .collect();
            for fired in fired {
                self.notifications.push(Toast::warn(format!(
                    "ALERT  {} crossed {:.2}  (last {:.2})",
                    fired.symbol, fired.price, fired.last
                )));
                let direction = if fired.last >= fired.price {
                    "up through"
                } else {
                    "down through"
                };
                alert_channels::alert(
                    &format!("🔔 {} crossed {direction} {:.2}", fired.symbol, fired.price),
                    &format!("Last price {:.2}", fired.last),
                );
            }
        }
        for (chart, ticker, last, live, targets, hidden, from) in &drawings {
            let targets = if *hidden {
                self.hidden_targets
                    .1
                    .iter()
                    .find(|(of, _)| of == chart)
                    .map(|(_, targets)| targets.as_slice())
            } else {
                targets.as_deref()
            };
            let targets = targets.unwrap_or_default();
            let prices = if *live {
                path(ticker, *last)
            } else {
                vec![*last]
            };
            let fired: Vec<_> = prices
                .into_iter()
                .flat_map(|price| store.on_drawings(*chart, ticker, price, targets))
                .collect();
            for fired in fired {
                log::info!("drawing alert: {}{from}", fired.text);
                self.notifications
                    .push(Toast::warn(format!("ALERT  {}{from}", fired.text)));
                let (title, body) = fired.text.rsplit_once(" (last ").map_or_else(
                    || (fired.text.clone(), String::new()),
                    |(title, last)| {
                        (
                            title.to_owned(),
                            format!("Last price {}", last.trim_end_matches(')')),
                        )
                    },
                );
                alert_channels::alert(&format!("🔔 {title}"), &body);
            }
        }
        for ((sources, events), from) in scripts {
            for text in store.on_script(&sources, &events) {
                log::info!("script alert: {text}{from}");
                self.notifications
                    .push(Toast::warn(format!("ALERT  {text}{from}")));
                alert_channels::alert(&format!("🔔 {text}"), "");
            }
        }
    }

    fn open_alert_settings(&mut self) -> Task<Message> {
        self.alert_dialog = Some(screen::alert_dialog::State::new());
        Task::none()
    }

    fn open_symbol_search(&mut self) -> Task<Message> {
        let state = screen::symbol_search::State::new();
        let id = state.input_id.clone();
        self.symbol_search = Some(state);
        iced::widget::operation::focus(id)
    }

    fn update_top_bar(&mut self, message: screen::topbar::Message) -> Task<Message> {
        use screen::topbar::{ChartKind, Message as Top};

        let main = self.main_window.id;
        let target = self.active_dashboard().target_pane(main);
        let window = target.map_or(main, |(w, _)| w);
        let pane_message = move |event: dashboard::pane::Message| Message::Dashboard {
            layout_id: None,
            event: dashboard::Message::Pane(window, event),
        };

        match message {
            Top::Layouts => self.update(Message::Sidebar(
                screen::sidebar::Message::ToggleSidebarMenu(Some(sidebar::Menu::Layout)),
            )),
            Top::Settings => self.update(Message::Sidebar(
                screen::sidebar::Message::ToggleSidebarMenu(Some(sidebar::Menu::Settings)),
            )),
            Top::ScrollBar(pixels) => iced::widget::operation::scroll_by(
                screen::topbar::scroll_id(),
                iced::widget::scrollable::AbsoluteOffset { x: pixels, y: 0.0 },
            ),
            Top::ToggleTheme => {
                let next = if data::config::theme::is_light_theme(self.theme.current()) {
                    iced_core::Theme::Custom(data::config::theme::default_theme().into())
                } else {
                    iced_core::Theme::Custom(data::config::theme::light_theme().into())
                };
                self.replace_theme(next);
                Task::none()
            }
            Top::SymbolSearch => self.open_symbol_search(),
            Top::Screener => {
                self.screener.open = true;
                Task::none()
            }
            Top::Alert => self.open_alert_settings(),
            Top::PriceChartType(kind) => match target {
                Some((_, pane)) => self.update(pane_message(dashboard::pane::Message::PaneEvent(
                    pane,
                    dashboard::pane::Event::KlineInteraction(
                        dashboard::pane::content::kline::Message::PriceChartType(kind),
                    ),
                ))),
                None => Task::none(),
            },
            Top::FootprintMode(mode) => match target {
                Some((_, pane)) => self.update(pane_message(dashboard::pane::Message::PaneEvent(
                    pane,
                    dashboard::pane::Event::KlineInteraction(
                        dashboard::pane::content::kline::Message::FootprintMode(mode),
                    ),
                ))),
                None => Task::none(),
            },
            Top::Update => self.update(Message::Updater(updater::Message::Open)),
            Top::PineEditor => match target {
                Some((_, pane)) => self.update(pane_message(dashboard::pane::Message::PaneEvent(
                    pane,
                    dashboard::pane::Event::KlineInteraction(
                        dashboard::pane::content::kline::Message::OpenPineEditor,
                    ),
                ))),
                None => Task::none(),
            },
            Top::ChartSettings => match target {
                Some((_, pane)) => self.update(pane_message(dashboard::pane::Message::PaneEvent(
                    pane,
                    dashboard::pane::Event::KlineInteraction(
                        dashboard::pane::content::kline::Message::ContextMenu(
                            dashboard::pane::content::kline::ContextAction::ChartSettings,
                        ),
                    ),
                ))),
                None => Task::none(),
            },
            Top::Replay => match target {
                Some((_, pane)) => self.update(pane_message(dashboard::pane::Message::PaneEvent(
                    pane,
                    dashboard::pane::Event::KlineInteraction(
                        dashboard::pane::content::kline::Message::ContextMenu(
                            dashboard::pane::content::kline::ContextAction::ReplayToggle,
                        ),
                    ),
                ))),
                None => Task::none(),
            },
            Top::Timeframe(tf) => match target {
                Some((_, pane)) => self.update(pane_message(dashboard::pane::Message::PaneEvent(
                    pane,
                    dashboard::pane::Event::QuickBasis(data::chart::Basis::Time(tf)),
                ))),
                None => Task::none(),
            },
            Top::DataWindow => match target {
                Some((_, pane)) => self.update(pane_message(dashboard::pane::Message::PaneEvent(
                    pane,
                    dashboard::pane::Event::KlineInteraction(
                        dashboard::pane::content::kline::Message::ToggleDataStatus,
                    ),
                ))),
                None => Task::none(),
            },
            Top::OiSettings => {
                self.oi_settings_open = !self.oi_settings_open;
                Task::none()
            }
            Top::OiZones => match target {
                Some((_, pane)) => {
                    let task = self.update(pane_message(dashboard::pane::Message::PaneEvent(
                        pane,
                        dashboard::pane::Event::KlineInteraction(
                            dashboard::pane::content::kline::Message::ContextMenu(
                                dashboard::pane::content::kline::ContextAction::ToggleOiZones,
                            ),
                        ),
                    )));
                    // turning the zones on brings their settings up; off puts them away
                    self.oi_settings_open = self.top_bar_target().oi_zones == Some(true)
                        && std::env::var("VAYNEX_DEBUG_OPEN").map_or(true, |v| v != "oilines");
                    task
                }
                None => Task::none(),
            },
            Top::Templates => {
                self.templates_menu = match self.templates_menu {
                    Some(_) => None,
                    None => self
                        .templates_status()
                        .map(|_| screen::templates_menu::State::default()),
                };
                Task::none()
            }
            Top::Indicators => match target {
                Some((_, pane)) => {
                    self.update(pane_message(dashboard::pane::Message::ToggleInspector(
                        pane,
                        dashboard::pane::InspectorPage::Indicators,
                    )))
                }
                None => Task::none(),
            },
            Top::Chart(kind) => {
                let Some((window, pane)) = target else {
                    return Task::none();
                };
                let current = self.top_bar_target();
                let Some(ticker_info) = current.ticker else {
                    return Task::none();
                };
                let is_kline = matches!(
                    current.chart,
                    Some(ChartKind::Candles | ChartKind::Footprint)
                );
                let wants_footprint = kind == ChartKind::Footprint;
                let has_footprint = current.chart == Some(ChartKind::Footprint);
                log::debug!("top bar chart {kind:?}: current {:?}", current.chart);

                // "Bookmap" on a single chart opens the whole workspace (heatmap, DOM, time &
                // sales); "Candles" / "Footprint" from that workspace go back to one chart on the
                // time frame it had. Layouts the user split themselves only change the one pane.
                let main = self.main_window.id;
                let ticker = ticker_info.ticker;
                if kind == ChartKind::Heatmap
                    && is_kline
                    && self.active_dashboard().panes.len() == 1
                {
                    let timeframe = match current.basis {
                        Some(data::chart::Basis::Time(tf)) => tf,
                        _ => exchange::Timeframe::M5,
                    };
                    if let Ok(mut before) = TF_BEFORE_BOOKMAP.lock() {
                        *before = Some(timeframe);
                    }
                    if let Some((_, state)) = self.active_dashboard().panes.iter().next()
                        && let Ok(mut saved) = CHART_BEFORE_BOOKMAP.lock()
                    {
                        *saved = Some(data::Pane::from(state));
                    }
                    let task = self.active_dashboard_mut().apply_template(
                        dashboard::template::Template::Bookmap,
                        ticker,
                        timeframe,
                        main,
                    );
                    return self.map_dashboard_task(task, None);
                }
                if kind == ChartKind::Heatmap && self.active_dashboard().is_bookmap_workspace() {
                    return Task::none();
                }
                if kind != ChartKind::Heatmap && self.active_dashboard().is_bookmap_workspace() {
                    let timeframe = TF_BEFORE_BOOKMAP
                        .lock()
                        .ok()
                        .and_then(|before| *before)
                        .unwrap_or(exchange::Timeframe::M5);
                    // the chart from before, with its indicators and drawings
                    let saved = CHART_BEFORE_BOOKMAP
                        .lock()
                        .ok()
                        .and_then(|mut saved| saved.take());
                    if let Some(saved) = saved {
                        let saved_ticker = match &saved {
                            data::Pane::KlineChart { stream_type, .. } => {
                                stream_type.iter().find_map(|s| match s {
                                    data::stream::PersistStreamKind::Kline { ticker, .. } => {
                                        Some(*ticker)
                                    }
                                    _ => None,
                                })
                            }
                            _ => None,
                        };
                        let task = self.active_dashboard_mut().apply_pane(saved, main);
                        let mut tasks = vec![self.map_dashboard_task(task, None)];
                        // the symbol was changed in the Bookmap workspace: the chart follows
                        if saved_ticker.is_some_and(|t| t != ticker) {
                            tasks.push(self.update(Message::Sidebar(
                                screen::sidebar::Message::TickersTable(
                                    screen::sidebar::tickers_table::Message::TickerSelected(
                                        ticker, None,
                                    ),
                                ),
                            )));
                        }
                        if wants_footprint != has_footprint_before(&self.active_dashboard().panes) {
                            // footprint on / off as asked
                            let first = self
                                .active_dashboard()
                                .panes
                                .iter()
                                .next()
                                .map(|(pane, _)| *pane);
                            if let Some(pane) = first {
                                tasks.push(self.update(Message::Dashboard {
                                    layout_id: None,
                                    event: dashboard::Message::Pane(
                                        main,
                                        dashboard::pane::Message::PaneEvent(
                                            pane,
                                            dashboard::pane::Event::KlineInteraction(
                                                dashboard::pane::content::kline::Message::Chart(
                                                    widget::chart::kline::KlineWidgetEvent::FootprintsVisibilityToggled,
                                                ),
                                            ),
                                        ),
                                    ),
                                }));
                            }
                        }
                        return Task::batch(tasks);
                    }
                    let task = self.active_dashboard_mut().apply_single_chart(
                        ticker,
                        timeframe,
                        wants_footprint,
                        main,
                    );
                    return self.map_dashboard_task(task, None);
                }

                match kind {
                    ChartKind::Heatmap if current.chart != Some(ChartKind::Heatmap) => {
                        // keep the chart (indicators, drawings) for when this pane goes back
                        if is_kline
                            && let Some(state) = self.active_dashboard().pane_state(window, pane, main)
                            && let Ok(mut saved) = PANES_BEFORE_BOOKMAP.lock()
                        {
                            saved.retain(|(w, p, _)| !(*w == window && *p == pane));
                            saved.push((window, pane, data::Pane::from(state)));
                        }
                        self.reinit_pane(window, pane, ticker_info, ContentKind::ShaderHeatmap)
                    }
                    ChartKind::Candles | ChartKind::Footprint if !is_kline => {
                        let saved = PANES_BEFORE_BOOKMAP.lock().ok().and_then(|mut saved| {
                            let at = saved.iter().position(|(w, p, _)| *w == window && *p == pane)?;
                            Some(saved.remove(at).2)
                        });
                        match saved {
                            Some(saved) if window == main => {
                                let task = self.active_dashboard_mut().restore_pane(pane, saved, main);
                                self.map_dashboard_task(task, None)
                            }
                            _ => self.reinit_pane(window, pane, ticker_info, ContentKind::CandlestickChart),
                        }
                    }
                    ChartKind::Candles | ChartKind::Footprint
                        if wants_footprint != has_footprint =>
                    {
                        self.update(pane_message(dashboard::pane::Message::PaneEvent(
                            pane,
                            dashboard::pane::Event::KlineInteraction(
                                dashboard::pane::content::kline::Message::Chart(
                                    widget::chart::kline::KlineWidgetEvent::FootprintsVisibilityToggled,
                                ),
                            ),
                        )))
                    }
                    _ => Task::none(),
                }
            }
        }
    }

    fn reinit_pane(
        &mut self,
        window: window::Id,
        pane: iced::widget::pane_grid::Pane,
        ticker_info: exchange::TickerInfo,
        kind: ContentKind,
    ) -> Task<Message> {
        let main_window_id = self.main_window.id;
        let data_sources = Arc::clone(&self.data_sources);
        let dashboard = self.active_dashboard_mut();
        dashboard.focus = Some((window, pane));
        let task = dashboard.init_focused_pane(&data_sources, main_window_id, ticker_info, kind);
        self.map_dashboard_task(task, None)
    }

    fn active_dashboard(&self) -> &Dashboard {
        let active_layout = self
            .layout_manager
            .active_layout_id()
            .expect("No active layout");
        self.layout_manager
            .get(active_layout.unique)
            .map(|layout| &layout.dashboard)
            .expect("No active dashboard")
    }

    fn active_dashboard_mut(&mut self) -> &mut Dashboard {
        let active_layout = self
            .layout_manager
            .active_layout_id()
            .expect("No active layout");
        self.layout_manager
            .get_mut(active_layout.unique)
            .map(|layout| &mut layout.dashboard)
            .expect("No active dashboard")
    }

    fn update_shared_chart_resources(&mut self, message: manifest::Message) -> Task<Message> {
        self.layout_manager
            .update_chart_resources(message, &self.data_sources.catalog_http)
            .map(Message::SharedChartResources)
    }

    fn map_dashboard_task(
        &self,
        task: Task<dashboard::Message>,
        layout_id: Option<uuid::Uuid>,
    ) -> Task<Message> {
        let Some(layout_id) = layout_id.or_else(|| {
            self.layout_manager
                .active_layout_id()
                .map(|layout| layout.unique)
        }) else {
            return Task::none();
        };

        task.map(move |event| Message::Dashboard {
            layout_id: Some(layout_id),
            event,
        })
    }

    fn open_url(&mut self, url: &str) {
        if let Err(err) = data::open_url(url) {
            self.notifications
                .push(Toast::error(format!("Failed to open link: {err}")));
        }
    }

    fn replace_theme(&mut self, theme: iced_core::Theme) {
        if !self.theme.replace(theme.clone()) {
            return;
        }

        let main_window = self.main_window.id;
        self.active_dashboard_mut()
            .theme_updated(main_window, &theme);
    }

    fn handle_window_event(&mut self, event: window::Event) -> Task<Message> {
        match event {
            window::Event::Opened(window_id, position, size) => {
                let spec = self.window_geometry.entry(window_id).or_default();
                let maximized = spec.maximized;
                window::record_geometry(spec, position, Some(size), window::Placement::Normal);
                spec.maximized = maximized;
                Task::batch([
                    window::scale_factor(window_id, |window, scale_factor| {
                        Message::WindowScaleFactorUpdated {
                            window,
                            scale_factor,
                        }
                    }),
                    iced::window::raw_id::<Message>(window_id)
                        .map(move |handle| Message::WindowHandle(window_id, handle)),
                ])
            }
            window::Event::Moved(window_id, position) => {
                let placement = window::placement(self.window_handles.get(&window_id).copied());
                window::record_geometry(
                    self.window_geometry.entry(window_id).or_default(),
                    Some(position),
                    None,
                    placement,
                );
                Task::none()
            }
            window::Event::Resized(window_id, size) => {
                let placement = window::placement(self.window_handles.get(&window_id).copied());
                window::record_geometry(
                    self.window_geometry.entry(window_id).or_default(),
                    None,
                    Some(size),
                    placement,
                );
                if let Some(&handle) = self.window_handles.get(&window_id) {
                    window::recover_window_position(handle);
                }
                Task::none()
            }
            window::Event::Closed(window_id) => {
                self.window_geometry.remove(&window_id);
                self.window_handles.remove(&window_id);
                self.unpainted_windows.remove(&window_id);
                Task::none()
            }
            window::Event::Rescaled(window_id, scale_factor) => {
                self.window_scale_factors.set(window_id, scale_factor);
                if let Some(&handle) = self.window_handles.get(&window_id) {
                    window::recover_window_position(handle);
                }
                Task::none()
            }
            window::Event::CloseRequested(window_id) => {
                let main_window = self.main_window.id;

                if window_id != main_window {
                    // its charts come back as a tab
                    self.window_scale_factors.remove(window_id);
                    return self.dock_window_closed(window_id);
                }

                // A closing or already-disposed pop-out may never answer a native
                // geometry query. Save observed geometry and complete shutdown now.
                self.hide_windows();
                self.save_window_state();
                iced::exit()
            }
        }
    }

    /// Before the last work of the program: a window that no longer paints turns white.
    fn hide_windows(&self) {
        for handle in self.window_handles.values() {
            window::hide(*handle);
        }
    }

    fn load_layout(&mut self, layout_uid: uuid::Uuid, main_window: window::Id) -> Task<Message> {
        if let Err(err) = self.layout_manager.set_active_layout(layout_uid) {
            log::error!("Failed to set active layout: {}", err);
            return Task::none();
        }

        self.tab_shown = Some(std::time::Instant::now());
        self.layout_manager
            .park_inactive_layouts(layout_uid, main_window);

        let task = self
            .layout_manager
            .get_mut(layout_uid)
            .map(|layout| layout.dashboard.load_layout(main_window));

        task.map(|task| self.map_dashboard_task(task, Some(layout_uid)))
            .unwrap_or_else(|| {
                log::error!("Active layout missing after selection: {}", layout_uid);
                Task::none()
            })
    }

    fn view_with_modal<'a>(
        &'a self,
        base: Element<'a, Message>,
        dashboard: &'a Dashboard,
        menu: sidebar::Menu,
    ) -> Element<'a, Message> {
        let sidebar_pos = self.sidebar.position();

        match menu {
            sidebar::Menu::Settings => {
                let settings_modal = self
                    .settings
                    .view(
                        &self.theme,
                        self.theme_editor.custom_theme.as_ref(),
                        &self.sidebar,
                        sidebar_pos,
                        &self.updater,
                    )
                    .map(Message::Settings);

                let (align_x, padding) = match sidebar_pos {
                    sidebar::Position::Left => (Alignment::Start, padding::left(44).bottom(4)),
                    sidebar::Position::Right => (Alignment::End, padding::right(44).bottom(4)),
                };

                dashboard_modal(
                    base,
                    settings_modal,
                    Message::Sidebar(screen::sidebar::Message::ToggleSidebarMenu(None)),
                    padding,
                    Alignment::End,
                    align_x,
                )
            }
            sidebar::Menu::Layout => {
                let main_window = self.main_window.id;

                let manage_pane = if let Some((window_id, pane_id)) = dashboard.focus {
                    let selected_pane_str =
                        if let Some(state) = dashboard.get_pane(main_window, window_id, pane_id) {
                            let link_group_name: String =
                                state.link_group.as_ref().map_or_else(String::new, |g| {
                                    " - Group ".to_string() + &g.to_string()
                                });

                            state.content.to_string() + &link_group_name
                        } else {
                            "".to_string()
                        };

                    let is_main_window = window_id == main_window;

                    let reset_pane_button = {
                        let btn = button(text("Reset").align_x(Alignment::Center))
                            .width(iced::Length::Fill);
                        if is_main_window {
                            let dashboard_msg = Message::Dashboard {
                                layout_id: None,
                                event: dashboard::Message::Pane(
                                    main_window,
                                    dashboard::pane::Message::ReplacePane(pane_id),
                                ),
                            };

                            btn.on_press(dashboard_msg)
                        } else {
                            btn
                        }
                    };
                    let split_pane_button = {
                        let btn = button(text("Split").align_x(Alignment::Center))
                            .width(iced::Length::Fill);
                        if is_main_window {
                            let dashboard_msg = Message::Dashboard {
                                layout_id: None,
                                event: dashboard::Message::Pane(
                                    main_window,
                                    dashboard::pane::Message::SplitPane(
                                        pane_grid::Axis::Horizontal,
                                        pane_id,
                                    ),
                                ),
                            };
                            btn.on_press(dashboard_msg)
                        } else {
                            btn
                        }
                    };

                    column![
                        text(selected_pane_str),
                        row![
                            tooltip(
                                reset_pane_button,
                                if is_main_window {
                                    Some("Reset selected pane")
                                } else {
                                    None
                                },
                                TooltipPosition::Top,
                            ),
                            tooltip(
                                split_pane_button,
                                if is_main_window {
                                    Some("Split selected pane horizontally")
                                } else {
                                    None
                                },
                                TooltipPosition::Top,
                            ),
                        ]
                        .spacing(8)
                    ]
                    .spacing(8)
                } else {
                    column![
                        text("No pane selected"),
                        text("Click a chart to select it, then reset or split it here.")
                            .size(12)
                            .style(style::secondary_text),
                    ]
                    .spacing(8)
                };

                let manage_layout_modal = {
                    let col = column![
                        manage_pane,
                        rule::horizontal(1.0).style(style::split_ruler),
                        self.layout_manager.view().map(Message::Layouts)
                    ]
                    .spacing(20);

                    container(col.align_x(Alignment::Center))
                        .width(260)
                        .padding(24)
                        .style(style::dashboard_modal)
                };

                let (align_x, padding) = match sidebar_pos {
                    sidebar::Position::Left => (Alignment::Start, padding::left(44).top(40)),
                    sidebar::Position::Right => (Alignment::End, padding::right(44).top(40)),
                };

                dashboard_modal(
                    base,
                    manage_layout_modal,
                    Message::Sidebar(screen::sidebar::Message::ToggleSidebarMenu(None)),
                    padding,
                    Alignment::Start,
                    align_x,
                )
            }
            sidebar::Menu::Audio => {
                let (align_x, padding) = match sidebar_pos {
                    sidebar::Position::Left => (Alignment::Start, padding::left(44).top(76)),
                    sidebar::Position::Right => (Alignment::End, padding::right(44).top(76)),
                };

                let trade_streams_list = dashboard.streams.trade_streams(None);

                dashboard_modal(
                    base,
                    self.audio_stream
                        .view(trade_streams_list)
                        .map(Message::AudioStream),
                    Message::Sidebar(screen::sidebar::Message::ToggleSidebarMenu(None)),
                    padding,
                    Alignment::Start,
                    align_x,
                )
            }
            sidebar::Menu::Calendar => {
                let (align_x, padding) = match sidebar_pos {
                    sidebar::Position::Left => (Alignment::Start, padding::left(44).top(40)),
                    sidebar::Position::Right => (Alignment::End, padding::right(44).top(40)),
                };

                dashboard_modal(
                    base,
                    modal::calendar::view(self.settings.timezone).map(Message::Calendar),
                    Message::Sidebar(screen::sidebar::Message::ToggleSidebarMenu(None)),
                    padding,
                    Alignment::Start,
                    align_x,
                )
            }
            sidebar::Menu::ThemeEditor => {
                let (align_x, padding) = match sidebar_pos {
                    sidebar::Position::Left => (Alignment::Start, padding::left(44).bottom(4)),
                    sidebar::Position::Right => (Alignment::End, padding::right(44).bottom(4)),
                };

                dashboard_modal(
                    base,
                    self.theme_editor
                        .view(self.theme.current())
                        .map(Message::ThemeEditor),
                    Message::Sidebar(screen::sidebar::Message::ToggleSidebarMenu(None)),
                    padding,
                    Alignment::End,
                    align_x,
                )
            }
            sidebar::Menu::Network => {
                let (align_x, padding) = match sidebar_pos {
                    sidebar::Position::Left => (Alignment::Start, padding::left(44).bottom(4)),
                    sidebar::Position::Right => (Alignment::End, padding::right(44).bottom(4)),
                };

                dashboard_modal(
                    base,
                    self.network_editor
                        .view(&self.network)
                        .map(Message::NetworkEditor),
                    Message::Sidebar(screen::sidebar::Message::ToggleSidebarMenu(None)),
                    padding,
                    Alignment::End,
                    align_x,
                )
            }
        }
    }

    fn save_state_to_disk(&mut self, windows: &HashMap<window::Id, WindowSpec>) {
        self.active_dashboard_mut()
            .popout
            .iter_mut()
            .for_each(|(id, (_, window_spec))| {
                if let Some(new_window_spec) = windows.get(id) {
                    *window_spec = *new_window_spec;
                }
            });

        self.sidebar.sync_tickers_table_settings();

        let mut ser_layouts = vec![];
        for layout in &self.layout_manager.layouts {
            if let Some(layout) = self.layout_manager.get(layout.id.unique) {
                let serialized_dashboard = data::Dashboard::from(&layout.dashboard);
                ser_layouts.push(data::Layout {
                    name: layout.id.name.clone(),
                    dashboard: serialized_dashboard,
                });
            }
        }

        let layouts = data::Layouts {
            chart_presets: self.layout_manager.presets().entries().to_vec(),
            layouts: ser_layouts,
            active_layout: self
                .layout_manager
                .active_layout_id()
                .map(|layout| layout.name.to_string())
                .clone(),
        };

        let main_window_spec = self.window_geometry.get(&self.main_window.id).copied();

        let audio_cfg = data::AudioStream::from(&self.audio_stream);

        let state = data::State::from_parts(
            layouts,
            self.theme.data_theme(),
            self.theme_editor.custom_theme.clone().map(data::Theme),
            main_window_spec,
            self.settings.timezone,
            self.sidebar.state.clone(),
            self.settings.scale_factor,
            audio_cfg,
            self.network.wanted().for_persistence(),
            *self.settings.volume_size_unit.wanted(),
            self.sidebar.cache_enabled(),
            *self.settings.boot.wanted(),
        );

        match serde_json::to_string(&state) {
            Ok(layout_str) => {
                let file_name = data::SAVED_STATE_PATH;
                if let Err(e) = data::write_json_to_file(&layout_str, file_name) {
                    log::error!("Failed to write layout state to file: {}", e);
                } else {
                    log::info!("Persisted state to {file_name}");
                }
            }
            Err(e) => log::error!("Failed to serialize layout: {}", e),
        }

        self.sidebar.persist_metadata_cache();
    }
}

/// Alerts live outside the app struct so every chart can draw its levels.
/// Whether the restored chart shows its footprint (its saved layout says so).
fn has_footprint_before(panes: &iced::widget::pane_grid::State<dashboard::pane::State>) -> bool {
    panes
        .iter()
        .next()
        .is_some_and(|(_, state)| match &state.content {
            dashboard::pane::Content::Kline {
                chart: Some(chart), ..
            } => chart.footprint_visible(),
            dashboard::pane::Content::Kline {
                layout: Some(layout),
                ..
            } => layout.settings.options.footprint.visible,
            _ => false,
        })
}

fn alerts_store() -> &'static std::sync::Mutex<alerts::Alerts> {
    static STORE: std::sync::OnceLock<std::sync::Mutex<alerts::Alerts>> =
        std::sync::OnceLock::new();
    STORE.get_or_init(|| std::sync::Mutex::new(alerts::Alerts::load()))
}

/// Alert levels of a symbol, for the chart widget.
pub(crate) fn alerts_levels(ticker: &exchange::Ticker) -> Vec<f64> {
    alerts_store()
        .lock()
        .map(|a| a.levels_for(ticker))
        .unwrap_or_default()
}

/// Test hook (VAYNEX_PERF_FRAMES): time of the app's update and view, every 120 calls.
fn perf_timing() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VAYNEX_PERF_FRAMES").is_some())
}

static PERF_UPDATE: std::sync::Mutex<(u32, f64, f64)> = std::sync::Mutex::new((0, 0.0, 0.0));
static PERF_VIEW: std::sync::Mutex<(u32, f64, f64)> = std::sync::Mutex::new((0, 0.0, 0.0));

static PERF_TICK: std::sync::Mutex<(u32, f64, f64)> = std::sync::Mutex::new((0, 0.0, 0.0));

fn perf_note(acc: &std::sync::Mutex<(u32, f64, f64)>, what: &str, started: std::time::Instant) {
    perf_note_ms(acc, what, started.elapsed().as_secs_f64() * 1000.0);
}

fn perf_note_ms(acc: &std::sync::Mutex<(u32, f64, f64)>, what: &str, ms: f64) {
    if let Ok(mut f) = acc.lock() {
        f.0 += 1;
        f.1 += ms;
        f.2 = f.2.max(ms);
        if f.0 >= 120 {
            log::info!(
                "perf {what}: {} calls, avg {:.2} ms, max {:.2} ms",
                f.0,
                f.1 / f64::from(f.0),
                f.2
            );
            *f = (0, 0.0, 0.0);
        }
    }
}

impl Flowsurface {
    fn on_streams_disconnected(
        &mut self,
        streams: &[exchange::adapter::StreamKind],
        main_window: iced::window::Id,
    ) {
        self.dropped_streams.extend(streams.iter().copied());
        for layout in &mut self.layout_manager.layouts {
            layout
                .dashboard
                .on_streams_disconnected(streams, main_window);
        }
    }

    fn on_streams_connected(
        &mut self,
        streams: &[exchange::adapter::StreamKind],
        main_window: iced::window::Id,
    ) {
        let restored: Vec<_> = streams
            .iter()
            .copied()
            .filter(|stream| self.dropped_streams.remove(stream))
            .collect();
        if !restored.is_empty() {
            log::info!(
                "{} live streams reconnected: matching charts top up their last bars",
                restored.len()
            );
            for layout in &mut self.layout_manager.layouts {
                layout
                    .dashboard
                    .on_streams_reconnected(&restored, main_window);
            }
        }
    }
}

/// Whether the user is working with the program right now: a mouse button held, or a click, a
/// turn of the wheel or a key a moment ago.
mod hands_on {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    const A_MOMENT: Duration = Duration::from_millis(700);
    /// A release outside our windows is not told: a button counts as held this long at most.
    const HELD: Duration = Duration::from_secs(15);

    /// The last use, and whether it left a button held.
    static LAST: Mutex<Option<(Instant, bool)>> = Mutex::new(None);

    pub fn used(held: bool) {
        if let Ok(mut last) = LAST.lock() {
            *last = Some((Instant::now(), held));
        }
    }

    pub fn now() -> bool {
        LAST.lock().is_ok_and(|last| {
            last.is_some_and(|(at, held)| at.elapsed() < if held { HELD } else { A_MOMENT })
        })
    }
}

/// The live work's pace while every window is minimized.
const MINIMIZED_ROUND: std::time::Duration = std::time::Duration::from_millis(50);
/// The steady pace with a chart that is heavy to prepare (many indicators).
const HEAVY_ROUND: std::time::Duration = std::time::Duration::from_millis(33);
/// The pace while nobody touches the program and nothing loads; the screen's own otherwise.
/// Test switch: VAYNEX_STEADY_MS=0 keeps the screen's pace (before/after measurements).
fn steady_round() -> std::time::Duration {
    static ROUND: std::sync::LazyLock<std::time::Duration> = std::sync::LazyLock::new(|| {
        let ms = std::env::var("VAYNEX_STEADY_MS")
            .ok()
            .and_then(|ms| ms.parse().ok())
            .unwrap_or(16);
        std::time::Duration::from_millis(ms)
    });
    *ROUND
}
/// The pace when frames stop although a window is not minimized.
const FALLBACK_ROUND: std::time::Duration = std::time::Duration::from_millis(500);
/// A timer round is skipped when a frame did the work this recently.
const TIMER_TICK_AFTER: std::time::Duration = std::time::Duration::from_millis(40);

/// Ctrl+1..8: the tab at that place in the row (from 1). Ctrl+9: the last tab (0), as in
/// browsers. Physical keys, so it works on a Thai keyboard layout too.
fn tab_shortcut(
    key: keyboard::key::Physical,
    modifiers: keyboard::Modifiers,
) -> Option<usize> {
    use keyboard::key::{Code, Physical};
    // exactly Ctrl: AltGr arrives as Ctrl+Alt
    if modifiers != keyboard::Modifiers::COMMAND {
        return None;
    }
    let Physical::Code(code) = key else {
        return None;
    };
    Some(match code {
        Code::Digit1 => 1,
        Code::Digit2 => 2,
        Code::Digit3 => 3,
        Code::Digit4 => 4,
        Code::Digit5 => 5,
        Code::Digit6 => 6,
        Code::Digit7 => 7,
        Code::Digit8 => 8,
        Code::Digit9 => 0,
        _ => return None,
    })
}

/// Test hook (VAYNEX_DEBUG_DROP="start:secs"): one live trade stream is dropped for `secs` from `start`
/// seconds after launch, as a broken connection would; then the reconnect path runs, and 60 s
/// later each chart logs its last bars' footprint volume against the bar volume.
mod debug_drop {
    use exchange::adapter::StreamKind;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    pub enum Phase {
        Normal,
        Started,
        Dropped,
        Reconnect,
        Check,
    }

    struct State {
        stream: StreamKind,
        started: Instant,
        from: Duration,
        until: Duration,
        dropped: bool,
        reconnected: bool,
        checked: bool,
    }

    static STATE: Mutex<Option<State>> = Mutex::new(None);

    pub fn phase(stream: StreamKind) -> Phase {
        let Ok(mut guard) = STATE.lock() else {
            return Phase::Normal;
        };
        if guard.is_none() {
            let Some((a, b)) = std::env::var("VAYNEX_DEBUG_DROP").ok().and_then(|v| {
                let (a, b) = v.split_once(':')?;
                Some((a.trim().parse::<u64>().ok()?, b.trim().parse::<u64>().ok()?))
            }) else {
                return Phase::Normal;
            };
            *guard = Some(State {
                stream,
                started: Instant::now(),
                from: Duration::from_secs(a),
                until: Duration::from_secs(a + b),
                dropped: false,
                reconnected: false,
                checked: false,
            });
        }
        let Some(state) = guard.as_mut() else {
            return Phase::Normal;
        };
        if stream != state.stream {
            return Phase::Normal;
        }
        let t = state.started.elapsed();
        if t >= state.from && t < state.until {
            if state.dropped {
                Phase::Dropped
            } else {
                state.dropped = true;
                Phase::Started
            }
        } else if t >= state.until && !state.reconnected {
            state.reconnected = true;
            Phase::Reconnect
        } else if state.reconnected && !state.checked && t >= state.until + Duration::from_secs(60)
        {
            state.checked = true;
            Phase::Check
        } else {
            Phase::Normal
        }
    }
}

#[cfg(test)]
mod tab_shortcut_tests {
    use super::tab_shortcut;
    use iced::keyboard::Modifiers;
    use iced::keyboard::key::{Code, Physical};

    #[test]
    fn ctrl_digits_pick_tabs_and_leave_alt_digits_to_the_favorites() {
        let key = |code, modifiers| tab_shortcut(Physical::Code(code), modifiers);
        assert_eq!(key(Code::Digit1, Modifiers::COMMAND), Some(1));
        assert_eq!(key(Code::Digit8, Modifiers::COMMAND), Some(8));
        assert_eq!(key(Code::Digit9, Modifiers::COMMAND), Some(0));
        assert_eq!(key(Code::Digit0, Modifiers::COMMAND), None);
        assert_eq!(key(Code::Digit1, Modifiers::ALT), None);
        assert_eq!(key(Code::Digit1, Modifiers::empty()), None);
        assert_eq!(key(Code::Digit1, Modifiers::COMMAND | Modifiers::ALT), None);
    }
}
