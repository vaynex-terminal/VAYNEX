pub(crate) mod bookmap_worker;
pub mod dock;
pub mod pane;
mod recorder;
pub use recorder::{RecordedHistory, book_stream};
pub mod template;

use super::DashboardError;
use crate::layout::{ChartResourcesMessage, SharedChartResources};
use crate::{
    connector::{
        client::DataSources,
        fetcher::{self, FetchSpec, FetchedData},
        stream::ResolvedStream,
    },
    screen::sidebar::tickers_table::TickersTable,
    style,
    theme::ThemeState,
    widget::toast::Toast,
    window::{self, PixelRatio, Window},
};
use data::{
    UserTimezone,
    chart::kline::{ChartSettings, indicators::manifest},
    layout::{WindowSpec, pane::ContentKind, presets},
    stream::PersistStreamKind,
};
use exchange::{
    Kline, PushFrequency, StreamPairKind, TickerInfo, Trade, UnixMs,
    adapter::{
        AdapterHandles, MAX_KLINE_STREAMS_PER_STREAM, MAX_TRADE_TICKERS_PER_STREAM, StreamConfig,
        StreamKind, StreamTicksize, UniqueStreams,
    },
    depth::Depth,
};

use iced::{
    Element, Length, Subscription, Task, Vector,
    widget::{
        PaneGrid, center, container,
        pane_grid::{self, Configuration},
    },
};
use std::{collections::HashMap, time::Instant, vec};

#[derive(Debug, Clone)]
pub enum Message {
    Pane(window::Id, pane::Message),
    ErrorOccurred(Option<uuid::Uuid>, DashboardError),
    Notification(Toast),
    DistributeFetchedData {
        pane_id: uuid::Uuid,
        stream: StreamKind,
        data: FetchedData,
    },
    ResolveStreams(uuid::Uuid, Vec<PersistStreamKind>),
    RequestPalette,
}

/// A span of stored venue trades a chart asks for (`Dashboard::gold_venue_history_wants`).
pub type VenueWant = (
    crate::gold_venues::Market,
    uuid::Uuid,
    uuid::Uuid,
    u64,
    u64,
    u64,
    Option<crate::gold_venues::Shape>,
);

/// How a tab in the background is ticked.
#[derive(Debug, Clone, Copy)]
pub struct Hidden {
    /// Its charts not made since the start are made now.
    pub open: bool,
    /// Its charts begin no calculation now: enough others calculate.
    pub wait_turn: bool,
}

pub struct Dashboard {
    pub panes: pane_grid::State<pane::State>,
    pub focus: Option<(window::Id, pane_grid::Pane)>,
    pub popout: HashMap<window::Id, (pane_grid::State<pane::State>, WindowSpec)>,
    pub streams: UniqueStreams,
    pub chart_settings: ChartSettings,
    /// Background book recording for the active candle chart's symbol (heatmap history).
    depth_recorder: Option<recorder::DepthRecorder>,
}

pub const DEFAULT_SYMBOL: &str = "XAUUSDT";
/// Gap between panes; the drop-zone hit tests use the same layout as the grids.
pub const GRID_SPACING: f32 = 6.0;
pub const MAIN_MIN_PANE: f32 = 240.0;
pub const POPOUT_MIN_PANE: f32 = 50.0;

impl Default for Dashboard {
    fn default() -> Self {
        Self {
            panes: pane_grid::State::with_configuration(Self::default_pane_config()),
            focus: None,
            streams: UniqueStreams::default(),
            popout: HashMap::new(),
            depth_recorder: None,
            chart_settings: ChartSettings::default(),
        }
    }
}

#[derive(Debug, Clone)]
pub enum Event {
    OpenUrlRequested(String),
    OpenNetworkSettings,
    OpenAlertSettings,
    Notification(Toast),
    ResolveStreams {
        pane_id: uuid::Uuid,
        streams: Vec<PersistStreamKind>,
    },
    RequestPalette,
    PresetCommand {
        window: window::Id,
        pane: pane_grid::Pane,
        command: presets::Command,
    },
    IndicatorCatalog(manifest::Message),
    /// A pop-out's chart goes back into the main window as a tab of its own.
    BackAsTab(window::Id, pane_grid::Pane),
}

impl Dashboard {
    pub fn from_config(
        panes: Configuration<pane::State>,
        popout_windows: Vec<(Configuration<pane::State>, WindowSpec)>,
        chart_settings: ChartSettings,
    ) -> Self {
        let panes = pane_grid::State::with_configuration(panes);

        let mut popout = HashMap::new();

        if window::MULTI_WINDOW_SUPPORTED {
            for (pane, specs) in popout_windows {
                popout.insert(
                    window::Id::unique(),
                    (pane_grid::State::with_configuration(pane), specs),
                );
            }
        }

        Self {
            panes,
            focus: None,
            streams: UniqueStreams::default(),
            popout,
            chart_settings,
            depth_recorder: None,
        }
    }

    pub fn load_layout(&mut self, main_window: window::Id) -> Task<Message> {
        debug_assert!(window::MULTI_WINDOW_SUPPORTED || self.popout.is_empty());

        let mut open_popouts_tasks: Vec<Task<Message>> = vec![];
        let mut new_popout = Vec::new();
        let mut keys_to_remove = Vec::new();

        for (old_window_id, (_, specs)) in &self.popout {
            keys_to_remove.push((*old_window_id, *specs));
        }

        // remove keys and open new windows
        for (old_window_id, window_spec) in keys_to_remove {
            let (window, task) = window::open(window::Settings {
                position: window::restored_position(Some(window_spec)),
                size: window::restored_size(Some(window_spec)),
                exit_on_close_request: false,
                ..window::settings()
            });

            open_popouts_tasks.push(task.then(|_| Task::none()));

            if let Some((removed_pane, specs)) = self.popout.remove(&old_window_id) {
                new_popout.push((window, (removed_pane, specs)));
            }
        }

        // assign new windows to old panes
        for (window, (pane, specs)) in new_popout {
            self.popout.insert(window, (pane, specs));
        }

        Task::batch(open_popouts_tasks).chain(self.refresh_streams(main_window))
    }

    pub fn update(
        &mut self,
        message: Message,
        main_window: &Window,
        data_sources: &DataSources,
        chart_resources: &SharedChartResources,
    ) -> (Task<Message>, Option<Event>) {
        match message {
            Message::ErrorOccurred(pane_id, err) => match pane_id {
                Some(id) => {
                    if let Some(state) = self.get_mut_pane_state_by_uuid(main_window.id, id) {
                        if let DashboardError::Fetch(msg, Some(req_id)) = &err {
                            if !state.content.apply_fetch_failure(*req_id) {
                                return (Task::none(), None);
                            }
                            log::error!("Fetch error: {msg}");
                        }
                        state.notifications.push(Toast::error(err.to_string()));
                    }
                }
                _ => {
                    return (
                        Task::none(),
                        Some(Event::Notification(Toast::error(err.to_string()))),
                    );
                }
            },
            Message::Pane(window, message) => match message {
                pane::Message::PaneClicked(pane) => {
                    self.set_focus(window, pane);
                }
                pane::Message::PaneResized(pane_grid::ResizeEvent { split, ratio }) => {
                    self.panes.resize(split, ratio);
                }
                pane::Message::PaneDragged(event) => {
                    if let pane_grid::DragEvent::Dropped { pane, target } = event {
                        if window == main_window.id {
                            self.panes.drop(pane, target);
                        } else if let Some((panes, _)) = self.popout.get_mut(&window) {
                            panes.drop(pane, target);
                        }
                    }
                }
                pane::Message::SplitPane(axis, pane) => {
                    // the new pane joins the split one's link group (symbol sync)
                    let mut new_state = pane::State::new();
                    new_state.link_group = self.panes.get(pane).and_then(|state| state.link_group);
                    let focus_pane =
                        if let Some((new_pane, _)) = self.panes.split(axis, pane, new_state) {
                            Some(new_pane)
                        } else {
                            None
                        };

                    if let Some(focus_pane) = focus_pane {
                        self.set_focus(window, focus_pane);
                    }
                }
                pane::Message::ClosePane(pane) => {
                    if let Some((_, sibling)) = self.panes.close(pane) {
                        self.set_focus(window, sibling);
                    }
                }
                pane::Message::MaximizePane(pane) => {
                    self.panes.maximize(pane);
                }
                pane::Message::Restore => {
                    self.panes.restore();
                }
                pane::Message::ReplacePane(pane) => {
                    if let Some(pane) = self.panes.get_mut(pane) {
                        *pane = pane::State::new();
                    }

                    return (self.refresh_streams(main_window.id), None);
                }
                pane::Message::VisualConfigChanged(pane, cfg, to_sync) => {
                    if to_sync {
                        let snapshot =
                            self.get_pane(main_window.id, window, pane)
                                .and_then(|state| {
                                    state.settings_snapshot(data::PaneSettingsTransfer::Visual(
                                        Some(cfg.clone()),
                                    ))
                                });
                        if let Some(snapshot) = snapshot {
                            self.iter_all_panes_mut(main_window.id)
                                .for_each(|(_, _, state)| {
                                    let _ = state.apply_settings_snapshot(&snapshot);
                                });
                        }
                    } else if let Some(state) = self.get_mut_pane(main_window.id, window, pane) {
                        state.settings.visual_config = Some(cfg.clone());
                        state.content.change_visual_config(cfg);
                    }
                }
                pane::Message::SwitchLinkGroup(pane, group) => {
                    if group.is_none() {
                        if let Some(state) = self.get_mut_pane(main_window.id, window, pane) {
                            state.link_group = None;
                        }
                        return (Task::none(), None);
                    }

                    let maybe_ticker_info = self
                        .iter_all_panes(main_window.id)
                        .filter(|(w, p, _)| !(*w == window && *p == pane))
                        .find_map(|(_, _, other_state)| {
                            if other_state.link_group == group {
                                other_state.stream_pair()
                            } else {
                                None
                            }
                        });

                    let linked_content =
                        self.get_mut_pane(main_window.id, window, pane)
                            .and_then(|state| {
                                state.link_group = group;
                                state.modal = None;

                                if let Some(ticker_info) = maybe_ticker_info
                                    && state.stream_pair() != Some(ticker_info)
                                {
                                    Some((ticker_info, state.content.kind()))
                                } else {
                                    None
                                }
                            });

                    if let Some((ticker_info, content_kind)) = linked_content {
                        let task = self.init_pane(
                            data_sources,
                            main_window.id,
                            window,
                            pane,
                            ticker_info,
                            content_kind,
                        );
                        return (task, None);
                    }
                }
                pane::Message::GripPressed(_) | pane::Message::SymbolPressed(_) => {}
                pane::Message::Popout => {
                    return (self.popout_pane(main_window), None);
                }
                pane::Message::Merge => {
                    if let Some((window, pane)) = self.focus
                        && window != main_window.id
                    {
                        return (Task::none(), Some(Event::BackAsTab(window, pane)));
                    }
                    return (self.merge_pane(main_window), None);
                }
                pane::Message::ToggleInspector(pane, page) => {
                    self.set_focus(window, pane);
                    let task = self
                        .get_mut_pane(main_window.id, window, pane)
                        .and_then(|state| state.toggle_inspector(page))
                        .map(iced::widget::operation::focus)
                        .unwrap_or_else(Task::none);
                    return (task, None);
                }
                pane::Message::InspectorTab(pane, tab) => {
                    self.set_focus(window, pane);
                    let task = self
                        .get_mut_pane(main_window.id, window, pane)
                        .and_then(|state| state.select_inspector_tab(tab))
                        .map(iced::widget::operation::focus)
                        .unwrap_or_else(Task::none);
                    return (task, None);
                }
                pane::Message::SyncKlineSettings(pane) => {
                    return (
                        self.sync_kline_settings(main_window.id, window, pane, data_sources),
                        None,
                    );
                }
                pane::Message::PaneEvent(pane, event) => {
                    let mut chart_settings = self.chart_settings;
                    let effect = self
                        .get_mut_pane(main_window.id, window, pane)
                        .map(|state| state.update(event, &mut chart_settings, chart_resources));
                    self.chart_settings = chart_settings;
                    return self.dispatch_pane_effect(
                        effect.flatten(),
                        main_window.id,
                        window,
                        pane,
                        data_sources,
                    );
                }
            },
            Message::RequestPalette => {
                return (Task::none(), Some(Event::RequestPalette));
            }
            Message::DistributeFetchedData {
                pane_id,
                data,
                stream,
            } => {
                return (
                    self.distribute_fetched_data(main_window.id, pane_id, data, stream),
                    None,
                );
            }
            Message::ResolveStreams(pane_id, streams) => {
                return (
                    Task::none(),
                    Some(Event::ResolveStreams { pane_id, streams }),
                );
            }
            Message::Notification(toast) => {
                return (Task::none(), Some(Event::Notification(toast)));
            }
        }

        (Task::none(), None)
    }

    fn new_pane(
        &mut self,
        axis: pane_grid::Axis,
        main_window: &Window,
        pane_state: Option<pane::State>,
    ) -> Task<Message> {
        if self
            .focus
            .filter(|(window, _)| *window == main_window.id)
            .is_some()
        {
            // If there is any focused pane on main window, split it
            return self.split_pane(axis, main_window);
        } else {
            // If there is no focused pane, split the last pane or create a new empty grid
            let pane = self.panes.iter().last().map(|(pane, _)| pane).copied();

            if let Some(pane) = pane {
                let result = self.panes.split(axis, pane, pane_state.unwrap_or_default());

                if let Some((pane, _)) = result {
                    return self.focus_pane(main_window.id, pane);
                }
            } else {
                let (state, pane) = pane_grid::State::new(pane_state.unwrap_or_default());
                self.panes = state;

                return self.focus_pane(main_window.id, pane);
            }
        }

        Task::none()
    }

    pub fn focused_pane(&self, main_window: window::Id) -> Option<&pane::State> {
        let (window, pane) = self.focus?;
        self.get_pane(main_window, window, pane)
    }

    pub fn has_copyable_charts(&self, main_window: window::Id) -> bool {
        self.iter_all_panes(main_window)
            .any(|(_, _, state)| matches!(state.content, pane::Content::Kline { .. }))
    }

    pub fn tab_chart_settings(
        &self,
        main_window: window::Id,
    ) -> Option<data::chart::kline::SettingsSnapshot> {
        let snapshot = |state: &pane::State| match &state.content {
            pane::Content::Kline {
                chart: Some(chart), ..
            } => Some(chart.settings_snapshot()),
            pane::Content::Kline {
                layout: Some(layout),
                ..
            } => Some(layout.settings.clone()),
            _ => None,
        };
        self.focused_pane(main_window)
            .and_then(snapshot)
            .or_else(|| {
                self.iter_all_panes(main_window)
                    .find_map(|(_, _, state)| snapshot(state))
            })
    }

    pub fn copy_tab_chart_settings(
        &mut self,
        main_window: window::Id,
        source: &data::chart::kline::SettingsSnapshot,
        sections: &[data::chart::kline::CopySection],
        data_sources: &DataSources,
    ) -> (usize, Task<Message>) {
        let mut updated = 0;
        let mut tasks = Vec::new();
        for (_, _, state) in self.iter_all_panes_mut(main_window) {
            match &mut state.content {
                pane::Content::Kline {
                    chart: Some(chart), ..
                } => {
                    let mut target = chart.settings_snapshot();
                    let previous = target.clone();
                    target.copy_sections_from(source, sections);
                    if target == previous {
                        continue;
                    }
                    let snapshot = data::PaneSettingsSnapshot::Kline(target);
                    if let Some(requests) = state.apply_settings_snapshot(&snapshot) {
                        tasks.push(
                            state
                                .request_fetch(data_sources, requests)
                                .map(Message::from),
                        );
                    }
                    updated += 1;
                }
                pane::Content::Kline {
                    chart: None,
                    layout,
                } => {
                    let config = layout.get_or_insert_with(Default::default);
                    let previous = config.settings.clone();
                    config.settings.copy_sections_from(source, sections);
                    if config.settings != previous {
                        config.selected_preset = None;
                        updated += 1;
                    }
                }
                _ => {}
            }
        }
        if updated > 0 {
            tasks.push(self.refresh_streams(main_window));
        }
        (updated, Task::batch(tasks))
    }

    fn set_focus(&mut self, window: window::Id, pane: pane_grid::Pane) {
        self.focus = Some((window, pane));
    }

    pub fn clear_focus(&mut self) {
        self.focus = None;
    }

    /// VAYNEX opens on one full-size chart, the way TradingView does: Binance XAUUSDT
    /// (real exchange order flow for gold), 5-minute candles. Splits are one click away.
    fn default_pane_config() -> Configuration<pane::State> {
        Configuration::Pane(pane::State::from_config(
            pane::Content::Kline {
                chart: None,
                layout: None,
            },
            vec![PersistStreamKind::Kline {
                ticker: {
                    // test hook; "XAUUSD@IUX" style names are MT5 broker symbols
                    let symbol = std::env::var("VAYNEX_DEBUG_SYMBOL")
                        .unwrap_or_else(|_| DEFAULT_SYMBOL.to_owned());
                    if symbol.contains('@') {
                        // as the MT5 adapter names it: "XAUUSD.iux@IUX" shown as "XAUUSD"
                        let display: String = symbol
                            .chars()
                            .take_while(char::is_ascii_alphanumeric)
                            .collect::<String>()
                            .to_ascii_uppercase();
                        exchange::Ticker::new_with_display(
                            &symbol,
                            exchange::adapter::Exchange::Mt5Cfd,
                            Some(&display),
                        )
                    } else if let Some(bybit) = symbol.strip_prefix("BYBIT:") {
                        exchange::Ticker::new(bybit, exchange::adapter::Exchange::BybitLinear)
                    } else if let Some(mexc) = symbol.strip_prefix("MEXC:") {
                        exchange::Ticker::new(mexc, exchange::adapter::Exchange::MexcLinear)
                    } else if let Some(hl) = symbol.strip_prefix("HL:") {
                        // "HL:xyz:XYZ100" -> shown as "xyz:XYZ100USDC"
                        exchange::Ticker::new_with_display(
                            hl,
                            exchange::adapter::Exchange::HyperliquidLinear,
                            Some(&format!("{hl}USDC")),
                        )
                    } else if symbol == exchange::adapter::convert_us100::SYMBOL {
                        exchange::adapter::convert_us100::ticker()
                    } else if symbol == exchange::adapter::convert::SYMBOL {
                        exchange::adapter::convert::ticker()
                    } else if symbol.eq_ignore_ascii_case("XAUUSD_SPOT") {
                        exchange::adapter::dukascopy::ticker()
                    } else {
                        exchange::Ticker::new(&symbol, exchange::adapter::Exchange::BinanceLinear)
                    }
                },
                timeframe: debug_timeframe().unwrap_or(exchange::Timeframe::M5),
            }],
            data::layout::pane::Settings {
                selected_basis: debug_timeframe().map(data::chart::Basis::Time),
                ..Default::default()
            },
            Some(data::layout::pane::LinkGroup::A),
        ))
    }

    /// Replace the pane grid with a layout template on `ticker`. Popout windows stay as they are.
    pub fn apply_template(
        &mut self,
        template: template::Template,
        ticker: exchange::Ticker,
        timeframe: exchange::Timeframe,
        main_window: window::Id,
    ) -> Task<Message> {
        self.panes =
            pane_grid::State::with_configuration(template.configuration(ticker, timeframe));
        self.focus = None;
        self.load_layout(main_window)
    }

    /// The main window is exactly the Bookmap template: a heatmap, a DOM and a tape.
    pub fn is_bookmap_workspace(&self) -> bool {
        let count = |wanted: fn(&pane::Content) -> bool| {
            self.panes
                .iter()
                .filter(|(_, state)| wanted(&state.content))
                .count()
        };
        self.panes.len() == 3
            && count(|c| matches!(c, pane::Content::ShaderHeatmap(_))) == 1
            && count(|c| matches!(c, pane::Content::Ladder(_))) == 1
            && count(|c| matches!(c, pane::Content::TimeAndSales(_))) == 1
    }

    /// Replace the pane grid with one candle or footprint chart.
    /// Put one saved pane back in place of `pane` (main window), its data loaded again.
    pub fn restore_pane(
        &mut self,
        pane: pane_grid::Pane,
        saved: data::Pane,
        main_window: window::Id,
    ) -> Task<Message> {
        let Configuration::Pane(state) = crate::layout::configuration(saved) else {
            return Task::none();
        };
        if let Some(slot) = self.panes.get_mut(pane) {
            *slot = state;
        }
        self.refresh_streams(main_window)
    }

    /// Put back one saved pane (a chart with its indicators, drawings and settings).
    pub fn apply_pane(&mut self, pane: data::Pane, main_window: window::Id) -> Task<Message> {
        self.panes = pane_grid::State::with_configuration(crate::layout::configuration(pane));
        self.focus = None;
        self.load_layout(main_window)
    }

    pub fn apply_single_chart(
        &mut self,
        ticker: exchange::Ticker,
        timeframe: exchange::Timeframe,
        footprint: bool,
        main_window: window::Id,
    ) -> Task<Message> {
        self.panes = pane_grid::State::with_configuration(template::single_chart(
            ticker, timeframe, footprint,
        ));
        self.focus = None;
        self.load_layout(main_window)
    }

    /// The markets of the charts created so far (higher-time-frame feed).
    pub fn open_chart_ticker_infos(&self) -> Vec<exchange::TickerInfo> {
        self.panes
            .iter()
            .filter_map(|(_, state)| {
                state
                    .content
                    .initialized()
                    .then(|| state.stream_pair())
                    .flatten()
            })
            .collect()
    }

    /// Symbols of every chart in the main window.
    pub fn chart_ticker_infos(&self) -> Vec<exchange::TickerInfo> {
        let mut infos: Vec<exchange::TickerInfo> = Vec::new();
        for (_, state) in self.panes.iter() {
            let info = match &state.content {
                pane::Content::Kline {
                    chart: Some(chart), ..
                } => Some(chart.base_ticker_info()),
                // bookmap, DOM, time & sales: the symbol they stream
                _ => state.stream_pair(),
            };
            if let Some(info) = info
                && !infos.contains(&info)
            {
                infos.push(info);
            }
        }
        infos
    }

    /// The symbols the panes were saved with (a tab whose charts have not loaded yet).
    pub fn saved_tickers(&self) -> Vec<exchange::Ticker> {
        let mut out: Vec<exchange::Ticker> = Vec::new();
        for (_, state) in self.panes.iter() {
            if let Some(ticker) = state.saved_ticker()
                && !out.contains(&ticker)
            {
                out.push(ticker);
            }
        }
        out
    }

    /// The charts of the tab, its other windows' too, each with its number (for the alerts).
    fn numbered_charts(
        &self,
        tab: uuid::Uuid,
        main_window: window::Id,
    ) -> impl Iterator<Item = (u64, &pane::content::kline::KlineChart)> {
        use std::hash::{Hash, Hasher};
        self.iter_all_panes(main_window)
            .filter_map(move |(_, _, state)| match &state.content {
                pane::Content::Kline {
                    chart: Some(chart), ..
                } => {
                    let mut hasher = std::hash::DefaultHasher::new();
                    (tab, state.unique_id()).hash(&mut hasher);
                    Some((hasher.finish(), &**chart))
                }
                _ => None,
            })
    }

    /// Charts with drawings whose bell is on: (chart, where the drawings are).
    pub fn drawing_alert_targets(
        &self,
        tab: uuid::Uuid,
        main_window: window::Id,
    ) -> Vec<(u64, Vec<crate::alerts::DrawingTarget>)> {
        self.numbered_charts(tab, main_window)
            .map(|(number, chart)| (number, chart.drawing_alert_targets()))
            .filter(|(_, targets)| !targets.is_empty())
            .collect()
    }

    /// Pine script alerts of every chart: (script sources, events). Not of a chart that has yet to
    /// load or calculate: what its scripts find then on the newest bars is old.
    pub fn script_alert_events(
        &self,
        tab: uuid::Uuid,
        main_window: window::Id,
        known: impl Fn(u64) -> bool,
    ) -> (Vec<u64>, Vec<crate::alerts::ScriptEvent>) {
        let (mut sources, mut events) = (Vec::new(), Vec::new());
        for (_, chart) in self.numbered_charts(tab, main_window) {
            let (mut s, mut e) = chart.script_alert_events();
            if !s.is_empty() && chart.is_busy() {
                s.retain(|source| known(*source));
                e.retain(|event| known(event.source));
            }
            sources.extend(s);
            events.extend(e);
        }
        (sources, events)
    }

    /// Last price of every chart, and whether it is the live one (not a replay's).
    pub fn chart_prices(
        &self,
        tab: uuid::Uuid,
        main_window: window::Id,
    ) -> Vec<(u64, exchange::Ticker, f64, bool)> {
        self.numbered_charts(tab, main_window)
            .filter_map(|(number, chart)| {
                let live = !chart.is_replaying();
                Some((number, chart.base_ticker(), chart.alert_price()?, live))
            })
            .collect()
    }

    /// The alert lines of every chart in the main window: (pane, drawing id, symbol, price, on).
    pub fn alert_lines(&self) -> Vec<(pane_grid::Pane, u64, exchange::Ticker, f64, bool)> {
        let mut lines = Vec::new();
        for (pane, state) in self.panes.iter() {
            if let pane::Content::Kline {
                chart: Some(chart), ..
            } = &state.content
            {
                let ticker = chart.base_ticker();
                lines.extend(
                    chart
                        .alert_lines()
                        .into_iter()
                        .map(|(id, price, on)| (*pane, id, ticker, price, on)),
                );
            }
        }
        lines
    }

    /// Alert settings: switch an alert line on / off or remove it.
    pub fn alert_line_command(
        &mut self,
        pane: pane_grid::Pane,
        id: u64,
        command: pane::content::kline::AlertLineCommand,
    ) {
        if let Some(state) = self.panes.get_mut(pane)
            && let pane::Content::Kline {
                chart: Some(chart), ..
            } = &mut state.content
        {
            chart.alert_line_command(id, command);
        }
    }

    /// The pane the top bar acts on: the focused one, else the only pane in the main window.
    pub fn target_pane(&self, main_window: window::Id) -> Option<(window::Id, pane_grid::Pane)> {
        // focused pane, else the first chart, else the only pane
        self.focus.or_else(|| {
            self.panes
                .iter()
                .find(|(_, state)| matches!(state.content, pane::Content::Kline { .. }))
                .or_else(|| {
                    self.panes
                        .iter()
                        .find(|(_, state)| matches!(state.content, pane::Content::ShaderHeatmap(_)))
                })
                .or_else(|| self.panes.iter().next())
                .map(|(pane, _)| (main_window, *pane))
        })
    }

    pub(crate) fn first_tape_pane(
        &self,
        main_window: window::Id,
    ) -> Option<(window::Id, pane_grid::Pane)> {
        self.iter_all_panes(main_window)
            .find(|(_, _, state)| matches!(state.content, pane::Content::TimeAndSales(_)))
            .map(|(window, pane, _)| (window, pane))
    }

    pub fn pane_state(
        &self,
        window: window::Id,
        pane: pane_grid::Pane,
        main_window: window::Id,
    ) -> Option<&pane::State> {
        if window == main_window {
            self.panes.get(pane)
        } else {
            self.popout
                .get(&window)
                .and_then(|(panes, _)| panes.get(pane))
        }
    }

    /// The upstream first-run layout was five empty "Starter" panes. A saved layout that is
    /// still only empty panes carries no user work, so it is replaced by the VAYNEX default.
    pub fn is_untouched_starter_grid(pane: &data::Pane) -> bool {
        match pane {
            data::Pane::Starter { .. } => true,
            data::Pane::Split { a, b, .. } => {
                Self::is_untouched_starter_grid(a) && Self::is_untouched_starter_grid(b)
            }
            _ => false,
        }
    }

    fn focus_pane(&mut self, window: window::Id, pane: pane_grid::Pane) -> Task<Message> {
        if self.focus != Some((window, pane)) {
            self.set_focus(window, pane);
        }

        Task::none()
    }

    fn split_pane(&mut self, axis: pane_grid::Axis, main_window: &Window) -> Task<Message> {
        if let Some((window, pane)) = self.focus
            && window == main_window.id
        {
            let result = self.panes.split(axis, pane, pane::State::new());

            if let Some((pane, _)) = result {
                return self.focus_pane(main_window.id, pane);
            }
        }

        Task::none()
    }

    /// Pops the focused pane (else the first one) of the main window into its own window.
    pub fn popout_main(&mut self, main_window: &Window) -> Task<Message> {
        let pane = match self.focus {
            Some((window, pane)) if window == main_window.id => pane,
            _ => match self.panes.iter().next() {
                Some((pane, _)) => *pane,
                None => return Task::none(),
            },
        };
        self.focus = Some((main_window.id, pane));
        self.popout_pane(main_window)
    }

    fn popout_pane(&mut self, main_window: &Window) -> Task<Message> {
        // the main window's last pane stays (the whole tab moves out from the tab strip instead,
        // see main.rs): no empty grid and no copy left behind
        if self
            .focus
            .is_some_and(|(window, _)| window == main_window.id)
            && self.panes.len() <= 1
        {
            return Task::none();
        }
        if window::MULTI_WINDOW_SUPPORTED
            && let Some((_, id)) = self.focus.take()
            && let Some((mut pane, _)) = self.panes.close(id)
        {
            // a popped-out chart is its own chart: symbol changes in the main window (any tab)
            // no longer follow into it through the link group
            pane.link_group = None;
            let (window, task) = window::open(window::Settings {
                position: main_window
                    .position
                    .map(|point| window::Position::Specific(point + Vector::new(20.0, 20.0)))
                    .unwrap_or_default(),
                exit_on_close_request: false,
                min_size: Some(iced::Size::new(400.0, 300.0)),
                ..window::settings()
            });

            let (state, id) = pane_grid::State::new(pane);
            self.popout.insert(window, (state, WindowSpec::default()));

            return task.then(move |window| {
                Task::done(Message::Pane(window, pane::Message::PaneClicked(id)))
            });
        }

        Task::none()
    }

    /// A dashboard showing these panes (a pane dragged onto the tab strip becomes a tab).
    pub fn with_panes(panes: pane_grid::State<pane::State>, chart_settings: ChartSettings) -> Self {
        Self {
            panes,
            chart_settings,
            ..Self::default()
        }
    }

    /// The tab's grid and pop-outs, for a tab dragged into another window or tab.
    pub fn into_grid(
        mut self,
    ) -> (
        pane_grid::State<pane::State>,
        HashMap<window::Id, (pane_grid::State<pane::State>, WindowSpec)>,
    ) {
        let popouts = std::mem::take(&mut self.popout);
        let panes = std::mem::replace(&mut self.panes, pane_grid::State::new(pane::State::new()).0);
        (panes, popouts)
    }

    /// Takes a pane out of its grid. The main window keeps at least one pane; a pop-out
    /// window left without panes closes.
    pub fn take_pane(
        &mut self,
        window: window::Id,
        pane: pane_grid::Pane,
        main_window: window::Id,
    ) -> (Option<pane::State>, Task<Message>) {
        if self.focus == Some((window, pane)) {
            self.focus = None;
        }
        if window == main_window {
            if self.panes.len() <= 1 {
                return (None, Task::none());
            }
            let taken = self.panes.close(pane).map(|(state, _)| state);
            let _ = self.refresh_streams(main_window);
            return (taken, Task::none());
        }
        let Some((panes, _)) = self.popout.get_mut(&window) else {
            return (None, Task::none());
        };
        if panes.len() > 1 {
            let taken = panes.close(pane).map(|(state, _)| state);
            let _ = self.refresh_streams(main_window);
            return (taken, Task::none());
        }
        let taken = self
            .popout
            .remove(&window)
            .and_then(|(mut panes, _)| panes.panes.remove(&pane));
        if self.focus.is_some_and(|(focused, _)| focused == window) {
            self.focus = None;
        }
        let _ = self.refresh_streams(main_window);
        (taken, window::close(window))
    }

    /// Takes a pop-out window's whole grid (the window is closing).
    pub fn take_popout_grid(
        &mut self,
        window: window::Id,
    ) -> Option<pane_grid::State<pane::State>> {
        if self.focus.is_some_and(|(focused, _)| focused == window) {
            self.focus = None;
        }
        self.popout.remove(&window).map(|(panes, _)| panes)
    }

    /// Puts `config` at `edge` of `target` in the window's grid (the main window's or a
    /// pop-out's) and focuses the first docked pane.
    pub fn dock_into(
        &mut self,
        window: window::Id,
        target: Option<pane_grid::Pane>,
        edge: pane_grid::Edge,
        config: Configuration<pane::State>,
        main_window: window::Id,
    ) {
        fn first_id(config: &Configuration<pane::State>) -> uuid::Uuid {
            match config {
                Configuration::Pane(state) => state.unique_id(),
                Configuration::Split { a, .. } => first_id(a),
            }
        }
        let docked = first_id(&config);
        let grid = if window == main_window {
            Some(&mut self.panes)
        } else {
            self.popout.get_mut(&window).map(|(panes, _)| panes)
        };
        let Some(grid) = grid else {
            return;
        };
        let current = std::mem::replace(grid, pane_grid::State::new(pane::State::new()).0);
        *grid = dock::insert_beside(current, target, edge, config);
        let focus = grid
            .iter()
            .find(|(_, state)| state.unique_id() == docked)
            .map(|(pane, _)| *pane);
        self.focus = focus.map(|pane| (window, pane));
        let _ = self.refresh_streams(main_window);
    }

    /// Opens a pop-out window showing `panes`, at `position` (logical screen pixels).
    pub fn open_window(
        &mut self,
        mut panes: pane_grid::State<pane::State>,
        position: Option<iced::Point>,
        size: iced::Size,
        main_window: window::Id,
    ) -> Task<Message> {
        // a window of its own is its own chart: symbol changes elsewhere no longer follow it
        for (_, state) in panes.iter_mut() {
            state.link_group = None;
        }
        let (window, task) = window::open(window::Settings {
            position: position.map(window::Position::Specific).unwrap_or_default(),
            size,
            exit_on_close_request: false,
            min_size: Some(iced::Size::new(400.0, 300.0)),
            ..window::settings()
        });
        let first = panes.iter().next().map(|(pane, _)| *pane);
        self.popout.insert(window, (panes, WindowSpec::default()));
        let _ = self.refresh_streams(main_window);
        task.then(move |window| match first {
            Some(pane) => Task::done(Message::Pane(window, pane::Message::PaneClicked(pane))),
            None => Task::none(),
        })
    }

    /// Hands the pop-out windows over to another tab (they stay open and live on a tab switch).
    pub fn take_popouts(
        &mut self,
    ) -> HashMap<window::Id, (pane_grid::State<pane::State>, WindowSpec)> {
        if self
            .focus
            .is_some_and(|(window, _)| self.popout.contains_key(&window))
        {
            self.focus = None;
        }
        std::mem::take(&mut self.popout)
    }

    pub fn adopt_popouts(
        &mut self,
        popouts: HashMap<window::Id, (pane_grid::State<pane::State>, WindowSpec)>,
        main_window: window::Id,
    ) {
        if popouts.is_empty() {
            return;
        }
        self.popout.extend(popouts);
        let _ = self.refresh_streams(main_window);
    }

    fn merge_pane(&mut self, main_window: &Window) -> Task<Message> {
        if let Some((window, pane)) = self.focus.take()
            && let Some(pane_state) = self
                .popout
                .remove(&window)
                .and_then(|(mut panes, _)| panes.panes.remove(&pane))
        {
            let task = self.new_pane(pane_grid::Axis::Horizontal, main_window, Some(pane_state));

            return Task::batch(vec![window::close(window), task]);
        }

        Task::none()
    }

    pub fn get_pane(
        &self,
        main_window: window::Id,
        window: window::Id,
        pane: pane_grid::Pane,
    ) -> Option<&pane::State> {
        if main_window == window {
            self.panes.get(pane)
        } else {
            self.popout
                .get(&window)
                .and_then(|(panes, _)| panes.get(pane))
        }
    }

    fn get_mut_pane(
        &mut self,
        main_window: window::Id,
        window: window::Id,
        pane: pane_grid::Pane,
    ) -> Option<&mut pane::State> {
        if main_window == window {
            self.panes.get_mut(pane)
        } else {
            self.popout
                .get_mut(&window)
                .and_then(|(panes, _)| panes.get_mut(pane))
        }
    }

    fn get_mut_pane_state_by_uuid(
        &mut self,
        main_window: window::Id,
        uuid: uuid::Uuid,
    ) -> Option<&mut pane::State> {
        self.iter_all_panes_mut(main_window)
            .find(|(_, _, state)| state.unique_id() == uuid)
            .map(|(_, _, state)| state)
    }

    fn iter_all_panes(
        &self,
        main_window: window::Id,
    ) -> impl Iterator<Item = (window::Id, pane_grid::Pane, &pane::State)> {
        self.panes
            .iter()
            .map(move |(pane, state)| (main_window, *pane, state))
            .chain(self.popout.iter().flat_map(|(window_id, (panes, _))| {
                panes.iter().map(|(pane, state)| (*window_id, *pane, state))
            }))
    }

    fn iter_all_panes_mut(
        &mut self,
        main_window: window::Id,
    ) -> impl Iterator<Item = (window::Id, pane_grid::Pane, &mut pane::State)> {
        self.panes
            .iter_mut()
            .map(move |(pane, state)| (main_window, *pane, state))
            .chain(self.popout.iter_mut().flat_map(|(window_id, (panes, _))| {
                panes
                    .iter_mut()
                    .map(|(pane, state)| (*window_id, *pane, state))
            }))
    }

    pub fn view<'a>(
        &'a self,
        main_window: &'a Window,
        tickers_table: &'a TickersTable,
        timezone: UserTimezone,
        pixel_ratio: PixelRatio,
        theme: &'a ThemeState,
        chart_resources: &'a SharedChartResources,
    ) -> Element<'a, Message> {
        let pane_grid: Element<_> = PaneGrid::new(&self.panes, |id, pane, maximized| {
            let is_focused = self.focus == Some((main_window.id, id));
            pane.view(
                id,
                self.panes.len(),
                is_focused,
                maximized,
                main_window.id,
                main_window,
                timezone,
                pixel_ratio,
                tickers_table,
                theme,
                chart_resources,
            )
        })
        .min_size(MAIN_MIN_PANE)
        .on_click(pane::Message::PaneClicked)
        .on_drag(pane::Message::PaneDragged)
        .on_resize(8, pane::Message::PaneResized)
        .spacing(GRID_SPACING)
        .style(style::pane_grid)
        .into();
        let pane_grid: Element<_> = iced::widget::stack![
            pane_grid,
            crate::widget::dock::probe(crate::widget::dock::Key::Grid(main_window.id))
        ]
        .into();

        pane_grid.map(move |message| Message::Pane(main_window.id, message))
    }

    pub fn view_window<'a>(
        &'a self,
        window: window::Id,
        main_window: &'a Window,
        tickers_table: &'a TickersTable,
        timezone: UserTimezone,
        pixel_ratio: PixelRatio,
        theme: &'a ThemeState,
        chart_resources: &'a SharedChartResources,
    ) -> Element<'a, Message> {
        if let Some((state, _)) = self.popout.get(&window) {
            let content = container(
                PaneGrid::new(state, |id, pane, _maximized| {
                    let is_focused = self.focus == Some((window, id));
                    pane.view(
                        id,
                        state.len(),
                        is_focused,
                        false,
                        window,
                        main_window,
                        timezone,
                        pixel_ratio,
                        tickers_table,
                        theme,
                        chart_resources,
                    )
                })
                .on_click(pane::Message::PaneClicked)
                .on_drag(pane::Message::PaneDragged)
                .spacing(GRID_SPACING)
                .style(style::pane_grid),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .padding(8);
            let content = iced::widget::stack![
                content,
                container(crate::widget::dock::probe(crate::widget::dock::Key::Grid(
                    window
                )))
                .padding(8)
            ];

            Element::new(content).map(move |message| Message::Pane(window, message))
        } else {
            Element::new(center("No pane found for window"))
                .map(move |message| Message::Pane(window, message))
        }
    }

    pub fn go_back(&mut self, main_window: window::Id) -> bool {
        let Some((window, pane)) = self.focus else {
            return false;
        };

        let Some(state) = self.get_mut_pane(main_window, window, pane) else {
            return false;
        };

        if state.modal.is_some() {
            state.modal = None;
            return true;
        }

        state.go_back()
    }

    fn handle_error(
        &mut self,
        pane_id: Option<uuid::Uuid>,
        err: &DashboardError,
        main_window: window::Id,
    ) -> Task<Message> {
        match pane_id {
            Some(id) => {
                if let Some(state) = self.get_mut_pane_state_by_uuid(main_window, id) {
                    state.notifications.push(Toast::error(err.to_string()));
                }
                Task::none()
            }
            _ => Task::done(Message::Notification(Toast::error(err.to_string()))),
        }
    }

    /// Borrow visual settings from an existing pane of the same content kind.
    ///
    /// `exclude` is the pane that is being initialized, it is skipped so that
    /// a freshly-set placeholder (from `ContentSelected`) doesn't shadow an
    /// already-configured pane of the same kind.
    fn borrow_synced_settings(
        &self,
        main_window: window::Id,
        content_kind: ContentKind,
        exclude: Option<(window::Id, pane_grid::Pane)>,
    ) -> Option<data::PaneSettingsSnapshot> {
        self.iter_all_panes(main_window)
            .find_map(|(win, pane, state)| {
                if state.content.kind() == content_kind && (exclude != Some((win, pane))) {
                    state.settings_snapshot(data::PaneSettingsTransfer::Visual(
                        state.settings.visual_config.clone(),
                    ))
                } else {
                    None
                }
            })
    }

    fn init_pane(
        &mut self,
        data_sources: &DataSources,
        main_window: window::Id,
        window: window::Id,
        selected_pane: pane_grid::Pane,
        ticker_info: TickerInfo,
        content_kind: ContentKind,
    ) -> Task<Message> {
        let synced =
            self.borrow_synced_settings(main_window, content_kind, Some((window, selected_pane)));

        let recording = if content_kind == ContentKind::ShaderHeatmap {
            self.depth_recorder
                .take_if(|recorder| recorder.ticker_info == ticker_info)
        } else {
            None
        };
        let (streams, task) = {
            let Some(state) = self.get_mut_pane(main_window, window, selected_pane) else {
                return Task::none();
            };

            if let Some(cfg) = synced
                .as_ref()
                .and_then(data::PaneSettingsSnapshot::visual_config)
                && (state.settings.visual_config.is_none() || state.content.kind() != content_kind)
            {
                state.settings.visual_config = Some(cfg);
            } else if state.content.kind() != content_kind {
                state.settings.visual_config = None;
            }

            let streams = state.set_content_and_streams(vec![ticker_info], content_kind);

            if let Some(snapshot) = &synced {
                let _ = state.content.apply_settings_snapshot(snapshot);
            }

            if let Some(recorder) = recording {
                let secs = recorder.recorded_secs();
                let (basis, step) = (recorder.basis, recorder.step);
                if state
                    .content
                    .seed_heatmap_history(basis, step, recorder.into_history())
                {
                    log::info!("perf: heatmap opened with {secs} s of recorded book history");
                }
            }

            let task = match state.invalidate(Instant::now()) {
                Some(pane::Action::Chart(pane::ChartAction::RequestFetch(requests))) => state
                    .request_fetch(data_sources, requests)
                    .map(Message::from),
                _ => Task::none(),
            };

            (streams, task)
        };

        self.streams.extend(streams.iter());
        task
    }

    pub fn init_focused_pane(
        &mut self,
        data_sources: &DataSources,
        main_window: window::Id,
        ticker_info: TickerInfo,
        content_kind: ContentKind,
    ) -> Task<Message> {
        let initial_pane = if self.focus.is_none() && self.panes.len() == 1 {
            self.panes.iter().next().map(|(pane_id, _)| *pane_id)
        } else {
            None
        };
        if let Some(pane_id) = initial_pane {
            self.set_focus(main_window, pane_id);
        }

        let Some((window, selected_pane)) = self.focus else {
            return Task::done(Message::Notification(Toast::warn(
                "No focused pane found".to_string(),
            )));
        };

        if let Some(state) = self.get_mut_pane(main_window, window, selected_pane) {
            let previous_ticker = state.stream_pair();
            if previous_ticker.is_some() && previous_ticker != Some(ticker_info) {
                state.link_group = None;
            }
        } else {
            return Task::done(Message::Notification(Toast::warn(
                "No focused pane found".to_string(),
            )));
        }

        self.init_pane(
            data_sources,
            main_window,
            window,
            selected_pane,
            ticker_info,
            content_kind,
        )
    }

    pub fn switch_tickers_in_group(
        &mut self,
        data_sources: &DataSources,
        main_window: window::Id,
        ticker_info: TickerInfo,
    ) -> Task<Message> {
        let initial_pane = if self.focus.is_none() && self.panes.len() == 1 {
            self.panes.iter().next().map(|(pane_id, _)| *pane_id)
        } else {
            None
        };
        if let Some(pane_id) = initial_pane {
            self.set_focus(main_window, pane_id);
        }

        let link_group = self.focus.and_then(|(window, pane)| {
            self.get_pane(main_window, window, pane)
                .and_then(|state| state.link_group)
        });

        if let Some(group) = link_group {
            let pane_infos: Vec<(window::Id, pane_grid::Pane, ContentKind)> = self
                .iter_all_panes_mut(main_window)
                .filter_map(|(window, pane, state)| {
                    if state.link_group == Some(group) {
                        Some((window, pane, state.content.kind()))
                    } else {
                        None
                    }
                })
                .collect();

            let tasks: Vec<Task<Message>> = pane_infos
                .iter()
                .map(|(window, pane, content_kind)| {
                    self.init_pane(
                        data_sources,
                        main_window,
                        *window,
                        *pane,
                        ticker_info,
                        *content_kind,
                    )
                })
                .collect();

            Task::batch(tasks)
        } else if let Some((window, pane)) = self.focus {
            if let Some(state) = self.get_mut_pane(main_window, window, pane) {
                let content_kind = state.content.kind();
                self.init_focused_pane(data_sources, main_window, ticker_info, content_kind)
            } else {
                Task::done(Message::Notification(Toast::warn(
                    "Couldn't get focused pane's content".to_string(),
                )))
            }
        } else {
            Task::done(Message::Notification(Toast::warn(
                "No link group or focused pane found".to_string(),
            )))
        }
    }

    pub fn distribute_fetched_data(
        &mut self,
        main_window: window::Id,
        pane_id: uuid::Uuid,
        data: FetchedData,
        stream_type: StreamKind,
    ) -> Task<Message> {
        match data {
            FetchedData::Trades {
                batch,
                req_id,
                until_time,
                is_batches_done,
                has_data,
            } => {
                if batch.is_empty() {
                    if is_batches_done && has_data {
                        if let Err(reason) = self.insert_fetched_trades(
                            main_window,
                            pane_id,
                            stream_type.ticker_info(),
                            &batch,
                            true,
                            req_id,
                        ) {
                            return self.handle_error(Some(pane_id), &reason, main_window);
                        }
                    } else if let Some(pane_state) =
                        self.get_mut_pane_state_by_uuid(main_window, pane_id)
                        && let Some(req_id) = req_id
                    {
                        pane_state
                            .content
                            .apply_trade_fetch_no_data(stream_type.ticker_info(), req_id);
                    }
                } else {
                    let filtered_batch = batch
                        .into_iter()
                        .filter(|trade| trade.time <= until_time)
                        .collect::<Vec<_>>();

                    if let Err(reason) = self.insert_fetched_trades(
                        main_window,
                        pane_id,
                        stream_type.ticker_info(),
                        &filtered_batch,
                        is_batches_done,
                        req_id,
                    ) {
                        return self.handle_error(Some(pane_id), &reason, main_window);
                    }
                }
            }
            FetchedData::Klines {
                data,
                req_id,
                is_batches_done,
                has_data,
            } => {
                if let Some(pane_state) = self.get_mut_pane_state_by_uuid(main_window, pane_id)
                    && let StreamKind::Kline {
                        timeframe,
                        ticker_info,
                    } = stream_type
                {
                    pane_state.insert_hist_klines(
                        req_id,
                        timeframe,
                        ticker_info,
                        &data,
                        is_batches_done,
                        has_data,
                    );
                }
            }
            FetchedData::OpenInterest { series, req_id } => {
                if let Some(pane_state) = self.get_mut_pane_state_by_uuid(main_window, pane_id)
                    && let StreamKind::Kline { ticker_info, .. } = stream_type
                {
                    pane_state.insert_hist_open_interest(req_id, ticker_info, &series);
                }
            }
        }

        Task::none()
    }

    fn insert_fetched_trades(
        &mut self,
        main_window: window::Id,
        pane_id: uuid::Uuid,
        ticker_info: TickerInfo,
        trades: &[Trade],
        is_batches_done: bool,
        req_id: Option<uuid::Uuid>,
    ) -> Result<(), DashboardError> {
        let Some(pane_state) = self.get_mut_pane_state_by_uuid(main_window, pane_id) else {
            return if req_id.is_some() {
                Ok(())
            } else {
                Err(DashboardError::Unknown(
                    "No matching pane state found for fetched trades".to_string(),
                ))
            };
        };

        pane_state
            .content
            .insert_historical_trades(ticker_info, trades, is_batches_done, req_id)
            .map_err(|reason| DashboardError::Unknown(reason.to_string()))
    }

    /// A stream came back after a drop: its charts fetch their last bars again.
    /// Test hook: each chart logs its last bars' footprint volume against the bar volume.
    pub fn debug_footprint_check(&mut self, main_window: window::Id) {
        self.iter_all_panes_mut(main_window)
            .for_each(|(_, _, pane_state)| {
                if let pane::Content::Kline {
                    chart: Some(chart), ..
                } = &pane_state.content
                {
                    chart.debug_footprint_check();
                }
            });
    }

    /// Close every chart's settings panel (the app settings opened).
    pub fn close_chart_settings(&mut self, main_window: window::Id) {
        self.iter_all_panes_mut(main_window)
            .for_each(|(_, _, pane_state)| {
                pane_state.close_chart_settings();
            });
    }

    pub fn on_streams_disconnected(&mut self, streams: &[StreamKind], main_window: window::Id) {
        for (_, _, pane_state) in self.iter_all_panes_mut(main_window) {
            for stream in streams {
                if pane_state.matches_stream(stream) {
                    pane_state.content.on_stream_disconnected(stream);
                }
            }
        }
    }

    pub fn on_streams_reconnected(&mut self, streams: &[StreamKind], main_window: window::Id) {
        self.iter_all_panes_mut(main_window)
            .for_each(|(_, _, pane_state)| {
                if streams
                    .iter()
                    .any(|stream| pane_state.matches_stream(stream))
                {
                    pane_state.content.on_reconnected();
                }
            });
    }

    pub fn ingest_live_kline(
        &mut self,
        stream: &StreamKind,
        kline: &Kline,
        main_window: window::Id,
    ) -> Task<Message> {
        let mut found_match = false;

        self.iter_all_panes_mut(main_window)
            .for_each(|(_, _, pane_state)| {
                if pane_state.matches_stream(stream) {
                    pane_state.content.ingest_live_kline(stream, kline);
                    found_match = true;
                }
            });

        if found_match {
            Task::none()
        } else {
            log::debug!("{stream:?} stream had no matching panes - dropping");
            self.refresh_streams(main_window)
        }
    }

    /// Base assets whose OKX / Bybit books a chart's DOM wants.
    /// Every (asset, market) a chart's Market Delta listens to.
    pub fn market_flow_wants(&self, main_window: window::Id) -> Vec<(String, usize)> {
        let mut wants: Vec<(String, usize)> = self
            .iter_all_panes(main_window)
            .flat_map(|(_, _, pane_state)| pane_state.content.market_flow_wants())
            .collect();
        wants.sort();
        wants.dedup();
        wants
    }

    pub fn venue_book_bases(&self, main_window: window::Id) -> Vec<String> {
        let mut bases: Vec<String> = self
            .iter_all_panes(main_window)
            .filter_map(|(_, _, pane_state)| pane_state.content.venue_book_base())
            .collect();
        bases.sort();
        bases.dedup();
        bases
    }

    pub fn spot_book_wants(
        &self,
        main_window: window::Id,
    ) -> Vec<(String, exchange::adapter::venue_books::Venue)> {
        let mut bases: Vec<_> = self
            .iter_all_panes(main_window)
            .flat_map(|(_, _, pane_state)| pane_state.content.spot_book_wants())
            .collect();
        bases.sort();
        bases.dedup();
        bases
    }

    /// Whether a chart here merges the market's other venues.
    pub fn wants_venues(
        &self,
        market: crate::gold_venues::Market,
        main_window: window::Id,
    ) -> bool {
        self.iter_all_panes(main_window)
            .any(|(_, _, pane_state)| pane_state.content.venue_market() == Some(market))
    }

    /// Live trades of the market's other venues (Binance's level) for its charts and Bookmaps.
    pub fn ingest_gold_venue_trades(
        &mut self,
        market: crate::gold_venues::Market,
        venue: usize,
        trades: &[exchange::Trade],
        main_window: window::Id,
    ) {
        self.iter_all_panes_mut(main_window)
            .filter(|(_, _, pane_state)| pane_state.content.venue_market() == Some(market))
            .for_each(|(_, _, pane_state)| {
                pane_state.content.insert_gold_venue_trades(venue, trades)
            });
    }

    /// Spans of stored venue trades the charts still need: (market, pane, epoch, from, to, from
    /// where single trades are needed, not sums per minute).
    /// Each is noted as asked for.
    pub fn gold_venue_history_wants(&mut self, main_window: window::Id) -> Vec<VenueWant> {
        self.iter_all_panes_mut(main_window)
            .filter_map(|(_, _, pane_state)| {
                let market = pane_state.content.venue_market()?;
                Some((market, pane_state))
            })
            .flat_map(|(market, pane_state)| {
                let pane = pane_state.unique_id();
                let shape = pane_state.content.venue_shape();
                pane_state
                    .content
                    .gold_venue_history_wants()
                    .into_iter()
                    .map(move |(epoch, from, to, detail)| {
                        (market, pane, epoch, from, to, detail, shape)
                    })
            })
            .collect()
    }

    pub fn ingest_gold_venue_history(
        &mut self,
        pane: uuid::Uuid,
        epoch: uuid::Uuid,
        load: &mut Option<crate::gold_venues::Load>,
        main_window: window::Id,
    ) {
        if let Some((_, _, state)) = self
            .iter_all_panes_mut(main_window)
            .find(|(_, _, pane_state)| pane_state.unique_id() == pane)
            && let Some(load) = load.take()
        {
            state.content.insert_gold_venue_history(epoch, load);
        }
    }

    /// The next part of a load a chart here still takes; whether there was one.
    pub fn take_venue_part(&mut self, main_window: window::Id) -> bool {
        self.iter_all_panes_mut(main_window)
            .any(|(_, _, state)| match &mut state.content {
                pane::Content::Kline {
                    chart: Some(chart), ..
                } => chart.take_venue_part(),
                _ => false,
            })
    }

    pub fn ingest_venue_book(
        &mut self,
        book: &exchange::adapter::venue_books::VenueBook,
        main_window: window::Id,
    ) {
        self.iter_all_panes_mut(main_window)
            .for_each(|(_, _, pane_state)| pane_state.content.ingest_venue_book(book));
    }

    pub fn ingest_live_depth(
        &mut self,
        stream: &StreamKind,
        update_t: UnixMs,
        depth: std::sync::Arc<Depth>,
        main_window: window::Id,
    ) -> Task<Message> {
        let mut found_match = self
            .depth_recorder
            .as_mut()
            .is_some_and(|recorder| recorder.insert_depth(stream, &depth, update_t));

        self.iter_all_panes_mut(main_window)
            .for_each(|(_, _, pane_state)| {
                if pane_state.matches_stream(stream) {
                    pane_state
                        .content
                        .ingest_live_depth(stream, &depth, update_t);
                    found_match = true;
                }
            });

        if found_match {
            Task::none()
        } else {
            self.refresh_streams(main_window)
        }
    }

    pub fn ingest_live_trades(
        &mut self,
        stream: &StreamKind,
        buffer: &[Trade],
        update_t: UnixMs,
        main_window: window::Id,
    ) -> Task<Message> {
        let mut found_match = self
            .depth_recorder
            .as_mut()
            .is_some_and(|recorder| recorder.insert_trades(stream, buffer, update_t));

        self.iter_all_panes_mut(main_window)
            .for_each(|(_, _, pane_state)| {
                if pane_state.matches_stream(stream) {
                    pane_state
                        .content
                        .ingest_live_trades(stream, buffer, update_t);
                    found_match = true;
                }
            });

        if found_match {
            Task::none()
        } else {
            self.refresh_streams(main_window)
        }
    }

    pub fn invalidate_all_panes(&mut self, main_window: window::Id) {
        self.iter_all_panes_mut(main_window)
            .for_each(|(_, _, state)| {
                let _ = state.invalidate(Instant::now());
            });
    }

    pub fn park_for_inactive_layout(&mut self, main_window: window::Id) {
        self.iter_all_panes_mut(main_window)
            .for_each(|(_, _, state)| state.park_for_inactive_layout());
    }

    pub fn tick(
        &mut self,
        now: Instant,
        data_sources: &DataSources,
        main_window: window::Id,
    ) -> Task<Message> {
        self.sync_depth_recorder(main_window);
        if let Some(recorder) = &mut self.depth_recorder {
            recorder.poll_saved_history();
        }
        self.tick_panes(now, data_sources, main_window, None)
    }

    /// A tab that is not on screen: its charts keep loading and calculating, so it is ready when
    /// it is opened. Bookmaps wait (their book is recorded apart). `open`: charts not opened yet
    /// may be created now.
    pub fn tick_hidden(
        &mut self,
        now: Instant,
        data_sources: &DataSources,
        main_window: window::Id,
        hidden: Hidden,
    ) -> Task<Message> {
        self.tick_panes(now, data_sources, main_window, Some(hidden))
    }

    /// Whether a chart of this tab still loads its candles or trades.
    pub fn is_loading(&self, main_window: window::Id) -> bool {
        self.iter_all_panes(main_window)
            .any(|(_, _, state)| state.content.is_loading())
    }

    /// Whether a chart of this tab is still loading or calculating.
    pub fn is_busy(&self, main_window: window::Id) -> bool {
        self.iter_all_panes(main_window)
            .any(|(_, _, state)| state.content.initialized() && state.content.is_busy())
    }

    /// Whether every chart here has its data and indicators.
    pub fn is_complete(&self, main_window: window::Id) -> bool {
        !self
            .iter_all_panes(main_window)
            .any(|(_, _, state)| state.content.is_busy())
    }

    pub fn is_calculating(&self, main_window: window::Id) -> bool {
        self.iter_all_panes(main_window)
            .any(|(_, _, state)| state.content.is_calculating())
    }

    /// Whether something in this tab can raise an alert.
    pub fn has_alerts(&self, main_window: window::Id) -> bool {
        self.iter_all_panes(main_window)
            .any(|(_, _, state)| state.content.has_alerts())
    }

    /// Whether charts of this tab wait to be created, with their markets known.
    pub fn has_unopened(&self, main_window: window::Id) -> bool {
        let maximized = self.panes.maximized();
        self.iter_all_panes(main_window).any(|(window, pane, state)| {
            // the panes `tick_panes` reaches
            (window != main_window || maximized.is_none_or(|maximized| maximized == pane))
                && state.content.kind() != ContentKind::ShaderHeatmap
                && !state.content.initialized()
                && state.stream_pair_kind().is_some()
        })
    }

    /// The order books the charts of a hidden tab go on reading.
    pub fn hidden_depth_streams(
        &self,
        main_window: window::Id,
    ) -> impl Iterator<Item = &StreamKind> {
        self.iter_all_panes(main_window)
            .filter(|(_, _, state)| state.content.keeps_book())
            .flat_map(|(_, _, state)| state.streams.ready_iter().into_iter().flatten())
            .filter(|stream| matches!(stream, StreamKind::Depth { .. }))
    }

    /// A new book for a hidden tab's charts (its recorder rests: the open tab has its own).
    pub fn ingest_hidden_depth(
        &mut self,
        stream: &StreamKind,
        update_t: UnixMs,
        depth: &std::sync::Arc<Depth>,
        main_window: window::Id,
    ) {
        self.iter_all_panes_mut(main_window)
            .filter(|(_, _, state)| state.content.keeps_book() && state.matches_stream(stream))
            .for_each(|(_, _, state)| state.content.ingest_live_depth(stream, depth, update_t));
    }

    /// `hidden`: None for the open tab, else whether charts may be created.
    fn tick_panes(
        &mut self,
        now: Instant,
        data_sources: &DataSources,
        main_window: window::Id,
        hidden: Option<Hidden>,
    ) -> Task<Message> {
        let mut tasks = vec![];

        let mut tick_state = |window: window::Id,
                              pane_id: pane_grid::Pane,
                              state: &mut pane::State| {
            if let Some(Hidden { open, .. }) = hidden
                && !state.streams_waiting()
                && (state.content.kind() == ContentKind::ShaderHeatmap
                    || (!open && !state.content.initialized()))
            {
                return;
            }
            if let pane::Content::Kline {
                chart: Some(chart), ..
            } = &mut state.content
            {
                chart.set_in_background(
                    hidden.is_some(),
                    hidden.is_some_and(|hidden| hidden.wait_turn),
                );
            }
            let (action, indicator_task) = state.tick(now, pane_id, &data_sources.exchange);
            if let pane::Content::ShaderHeatmap(pane::HeatmapContent::Active(chart)) =
                &mut state.content
                && let Some(task) = chart.trade_backfill(&data_sources.exchange)
            {
                tasks.push(task.map(move |message| {
                    Message::Pane(
                        window,
                        pane::Message::PaneEvent(pane_id, pane::Event::HeatmapBackground(message)),
                    )
                }));
            }
            match action {
                Some(pane::Action::Chart(action)) => match action {
                    pane::ChartAction::RequestFetch(reqs) => {
                        tasks.push(state.request_fetch(data_sources, reqs).map(Message::from));
                    }
                    pane::ChartAction::RequestPalette => {
                        tasks.push(Task::done(Message::RequestPalette));
                    }
                },
                Some(pane::Action::ResolveStreams(streams)) => {
                    tasks.push(Task::done(Message::ResolveStreams(
                        state.unique_id(),
                        streams,
                    )));
                }
                Some(pane::Action::ResolveContent) => match state.stream_pair_kind() {
                    Some(StreamPairKind::MultiSource(tickers)) => {
                        state.set_content_and_streams(tickers, state.content.kind());
                    }
                    Some(StreamPairKind::SingleSource(ticker)) => {
                        state.set_content_and_streams(vec![ticker], state.content.kind());
                    }
                    None => {}
                },
                None => {}
            }

            tasks.push(indicator_task.map(move |message| Message::Pane(window, message)));
        };

        // tick only the maximized pane if there is any, otherwise tick all panes
        let maximized_pane = self.panes.maximized();
        for (pane_id, state) in self.panes.iter_mut() {
            if maximized_pane.is_some_and(|maximized| *pane_id != maximized) {
                continue;
            }

            tick_state(main_window, *pane_id, state);
        }

        for (window, (popout_state, _)) in self.popout.iter_mut() {
            for (pane_id, state) in popout_state.iter_mut() {
                tick_state(*window, *pane_id, state);
            }
        }

        Task::batch(tasks)
    }

    pub fn resolve_streams(
        &mut self,
        main_window: window::Id,
        pane_id: uuid::Uuid,
        streams: Vec<StreamKind>,
    ) -> Task<Message> {
        if let Some(state) = self.get_mut_pane_state_by_uuid(main_window, pane_id) {
            state.streams = ResolvedStream::Ready(streams.clone());
            if matches!(&state.content, pane::Content::Kline { .. }) {
                state.streams.canonicalize_kline_trade_streams();
            }
        }
        self.refresh_streams(main_window)
    }

    pub fn block_streams(&mut self, main_window: window::Id, pane_id: uuid::Uuid, reason: String) {
        if let Some(state) = self.get_mut_pane_state_by_uuid(main_window, pane_id) {
            match &mut state.streams {
                ResolvedStream::Waiting { streams, .. } => {
                    state.streams = ResolvedStream::Blocked {
                        streams: streams.clone(),
                        reason,
                        last_attempt: None,
                    };
                }
                ResolvedStream::Blocked {
                    reason: old_reason, ..
                } => {
                    *old_reason = reason;
                }
                _ => {}
            }
        }
    }

    /// The live streams for `streams` (the active tab's, plus the other tabs' candles and trades).
    pub fn market_subscriptions(
        streams: &UniqueStreams,
        handles: &AdapterHandles,
    ) -> Subscription<exchange::Event> {
        let unique_streams = streams
            .combined_used()
            .flat_map(|(exchange, specs)| {
                let mut subs = vec![];

                if !specs.depth.is_empty() {
                    let depth_subs = specs
                        .depth
                        .iter()
                        .map(|(ticker, aggr, push_freq)| {
                            let tick_mltp = match aggr {
                                StreamTicksize::Client => None,
                                StreamTicksize::ServerSide(tick_mltp) => Some(*tick_mltp),
                            };

                            let config = StreamConfig::new(
                                *ticker,
                                ticker.exchange(),
                                tick_mltp,
                                *push_freq,
                            );

                            let data = (handles.clone(), config);
                            Subscription::run_with(data, |data| data.0.depth_stream(&data.1))
                        })
                        .collect::<Vec<_>>();

                    if !depth_subs.is_empty() {
                        subs.push(Subscription::batch(depth_subs));
                    }
                }

                if !specs.trade.is_empty() {
                    let trade_subs = specs
                        .trade
                        .chunks(MAX_TRADE_TICKERS_PER_STREAM)
                        .map(|tickers| {
                            let config = StreamConfig::new(
                                tickers.to_vec(),
                                exchange,
                                None,
                                PushFrequency::ServerDefault,
                            );

                            let data = (handles.clone(), config);
                            Subscription::run_with(data, |data| data.0.trade_stream(&data.1))
                        })
                        .collect::<Vec<_>>();

                    if !trade_subs.is_empty() {
                        subs.push(Subscription::batch(trade_subs));
                    }
                }

                if !specs.kline.is_empty() {
                    let kline_subs = specs
                        .kline
                        .chunks(MAX_KLINE_STREAMS_PER_STREAM)
                        .map(|streams| {
                            let config = StreamConfig::new(
                                streams.to_vec(),
                                exchange,
                                None,
                                PushFrequency::ServerDefault,
                            );

                            let data = (handles.clone(), config);
                            Subscription::run_with(data, |data| data.0.kline_stream(&data.1))
                        })
                        .collect::<Vec<_>>();

                    if !kline_subs.is_empty() {
                        subs.push(Subscription::batch(kline_subs));
                    }
                }

                subs
            })
            .collect::<Vec<Subscription<exchange::Event>>>();

        Subscription::batch(unique_streams)
    }

    pub fn theme_updated(&mut self, main_window: window::Id, theme: &iced_core::Theme) {
        self.iter_all_panes_mut(main_window)
            .for_each(|(_, _, state)| {
                state.content.update_theme(theme);
            });
    }

    fn apply_settings_snapshot_to_pane(
        &mut self,
        main_window: window::Id,
        window: window::Id,
        pane: pane_grid::Pane,
        snapshot: &data::PaneSettingsSnapshot,
        data_sources: &DataSources,
    ) -> Task<Message> {
        let Some(state) = self.get_mut_pane(main_window, window, pane) else {
            return Task::none();
        };

        match state.apply_settings_snapshot(snapshot) {
            Some(requests) => self.request_fetch(main_window, window, pane, requests, data_sources),
            None => self.refresh_streams(main_window),
        }
    }

    fn request_fetch(
        &mut self,
        main_window: window::Id,
        window: window::Id,
        pane: pane_grid::Pane,
        requests: Vec<FetchSpec>,
        data_sources: &DataSources,
    ) -> Task<Message> {
        let Some(state) = self.get_mut_pane(main_window, window, pane) else {
            return Task::none();
        };

        state
            .request_fetch(data_sources, requests)
            .map(Message::from)
            .chain(self.refresh_streams(main_window))
    }

    pub fn reconcile_selected_presets(
        &mut self,
        main_window: window::Id,
        presets: &presets::Library,
    ) {
        for (_, _, state) in self.iter_all_panes_mut(main_window) {
            state.clear_missing_preset(presets);
        }
    }

    pub fn preset_command_completed(
        &mut self,
        main_window: window::Id,
        window: window::Id,
        pane: pane_grid::Pane,
        response: Result<Option<uuid::Uuid>, String>,
    ) {
        if let Some(state) = self.get_mut_pane(main_window, window, pane) {
            state.preset_command_completed(response);
        }
    }

    fn dispatch_pane_effect(
        &mut self,
        effect: Option<pane::Effect>,
        main_window: window::Id,
        window: window::Id,
        pane: pane_grid::Pane,
        data_sources: &DataSources,
    ) -> (Task<Message>, Option<Event>) {
        match effect {
            Some(pane::Effect::RefreshStreams) => (self.refresh_streams(main_window), None),
            Some(pane::Effect::RequestFetch(requests)) => (
                self.request_fetch(main_window, window, pane, requests, data_sources),
                None,
            ),
            Some(pane::Effect::SwitchTickersInGroup(ticker_info)) => (
                self.switch_tickers_in_group(data_sources, main_window, ticker_info),
                None,
            ),
            Some(pane::Effect::FocusWidget(id)) => (iced::widget::operation::focus(id), None),
            Some(pane::Effect::PresetFile(request)) => {
                use pane::settings::presets as preset_editor;
                (
                    Task::perform(preset_editor::run_file_request(request), move |result| {
                        Message::Pane(
                            window,
                            pane::Message::PaneEvent(
                                pane,
                                pane::Event::PresetEditor(preset_editor::Message::FileDone(result)),
                            ),
                        )
                    }),
                    None,
                )
            }
            Some(pane::Effect::OpenNetworkSettings) => {
                (Task::none(), Some(Event::OpenNetworkSettings))
            }
            Some(pane::Effect::OpenAlertSettings) => (Task::none(), Some(Event::OpenAlertSettings)),
            Some(pane::Effect::OpenUrl(url)) => (Task::none(), Some(Event::OpenUrlRequested(url))),
            Some(pane::Effect::CopyText(text)) => (iced::clipboard::write(text), None),
            Some(pane::Effect::SaveImage(bounds, name)) => (
                // a moment first, so the closing right-click menu is not in the picture
                Task::perform(
                    tokio::time::sleep(std::time::Duration::from_millis(250)),
                    |()| (),
                )
                .then(move |()| iced::window::screenshot(window))
                .then(move |shot| {
                    let name = name.clone();
                    Task::perform(
                        async move {
                            fetcher::off_the_window().await;
                            crate::chart_image::save(&shot, bounds, &name)
                        },
                        |result| {
                            Message::Notification(match result {
                                Ok(path) => {
                                    Toast::info(format!("Chart image saved: {}", path.display()))
                                }
                                Err(err) => Toast::error(format!("Chart image not saved: {err}")),
                            })
                        },
                    )
                }),
                None,
            ),
            Some(pane::Effect::SharedChartResources(message)) => match *message {
                ChartResourcesMessage::Presets(command) => (
                    Task::none(),
                    Some(Event::PresetCommand {
                        window,
                        pane,
                        command,
                    }),
                ),
                ChartResourcesMessage::IndicatorCatalog(message) => {
                    (Task::none(), Some(Event::IndicatorCatalog(message)))
                }
            },
            None => (Task::none(), None),
        }
    }

    fn sync_kline_settings(
        &mut self,
        main_window: window::Id,
        source_window: window::Id,
        source_pane: pane_grid::Pane,
        data_sources: &DataSources,
    ) -> Task<Message> {
        let Some(source) = self.get_pane(main_window, source_window, source_pane) else {
            return Task::none();
        };
        let Some(snapshot) = source.settings_snapshot(data::PaneSettingsTransfer::Kline) else {
            return Task::none();
        };

        let targets = self
            .iter_all_panes(main_window)
            .filter(|(_, _, state)| {
                matches!(state.content, pane::Content::Kline { chart: Some(_), .. })
            })
            .map(|(window, pane, _)| (window, pane))
            .collect::<Vec<_>>();

        Task::batch(targets.into_iter().map(|(window, pane)| {
            self.apply_settings_snapshot_to_pane(main_window, window, pane, &snapshot, data_sources)
        }))
    }

    pub fn refresh_streams(&mut self, main_window: window::Id) -> Task<Message> {
        let all_pane_streams = self
            .iter_all_panes(main_window)
            .flat_map(|(_, _, pane_state)| pane_state.streams.ready_iter().into_iter().flatten());
        self.streams = UniqueStreams::from(all_pane_streams);
        if let Some(recorder) = &self.depth_recorder {
            self.streams.extend(recorder.streams());
        }

        Task::none()
    }

    /// Keeps the background book recorder on the symbol of the focused candle chart; none
    /// while a heatmap of that symbol is open (the heatmap records itself then).
    fn sync_depth_recorder(&mut self, main_window: window::Id) {
        let focused = self
            .focus
            .and_then(|(window, pane)| self.get_pane(main_window, window, pane))
            .or_else(|| {
                (self.panes.len() == 1)
                    .then(|| self.panes.iter().next().map(|(_, s)| s))
                    .flatten()
            });
        let wanted = focused
            .filter(|state| state.content.kind() == ContentKind::CandlestickChart)
            .and_then(pane::State::stream_pair)
            // test switch: VAYNEX_NO_RECORDER=1 (before/after timings)
            .filter(|_| std::env::var_os("VAYNEX_NO_RECORDER").is_none())
            .filter(|ticker| {
                !self.iter_all_panes(main_window).any(|(_, _, state)| {
                    state.content.kind() == ContentKind::ShaderHeatmap
                        && state.stream_pair() == Some(*ticker)
                })
            });
        if self.depth_recorder.as_ref().map(|r| r.ticker_info) == wanted {
            return;
        }
        // A heatmap of the recorded symbol was opened (the Bookmap button builds its panes from
        // a template, so they did not go through init_pane): hand it the recorded book, and
        // keep recording until that heatmap is ready to take it.
        if let Some(recorder) = &self.depth_recorder {
            let ticker = recorder.ticker_info;
            let (basis, step) = (recorder.basis, recorder.step);
            let mut waiting = false;
            let mut target: Option<(window::Id, pane_grid::Pane)> = None;
            for (window, pane, state) in self.iter_all_panes(main_window) {
                if state.content.kind() != ContentKind::ShaderHeatmap {
                    continue;
                }
                match state.content.heatmap_accepts(basis, step) {
                    None if state.stream_pair().is_none_or(|info| info == ticker) => waiting = true,
                    Some(true) if state.stream_pair() == Some(ticker) => {
                        target = Some((window, pane));
                    }
                    _ => {}
                }
            }
            if let Some((window, pane)) = target
                && let Some(recorder) = self.depth_recorder.take()
            {
                let secs = recorder.recorded_secs();
                if let Some(state) = self.get_mut_pane(main_window, window, pane)
                    && state
                        .content
                        .seed_heatmap_history(basis, step, recorder.into_history())
                {
                    log::info!("perf: Bookmap opened with {secs} s of recorded book history");
                }
            } else if waiting && wanted.is_none() {
                return;
            }
        }
        if let Some(mut previous) = self.depth_recorder.take() {
            previous.flush();
        }
        self.depth_recorder = wanted.and_then(recorder::DepthRecorder::new);
        if let Some(recorder) = &self.depth_recorder {
            bookmap_worker::prewarm(recorder.ticker_info, recorder.basis, recorder.step);
            log::info!(
                "recording book of {} for the heatmap",
                recorder.ticker_info.ticker
            );
        }
        let _ = self.refresh_streams(main_window);
    }
}

impl From<fetcher::FetchUpdate> for Message {
    fn from(update: fetcher::FetchUpdate) -> Self {
        match update {
            fetcher::FetchUpdate::Data {
                pane_id,
                stream,
                data,
            } => Message::DistributeFetchedData {
                pane_id,
                stream,
                data,
            },
            fetcher::FetchUpdate::Error {
                pane_id,
                error,
                req_id,
            } => Message::ErrorOccurred(Some(pane_id), DashboardError::Fetch(error, req_id)),
        }
    }
}

/// `VAYNEX_DEBUG_TIMEFRAME=1h` etc.: the starter chart's time frame in test runs.
fn debug_timeframe() -> Option<exchange::Timeframe> {
    match std::env::var("VAYNEX_DEBUG_TIMEFRAME").ok()?.as_str() {
        "1m" => Some(exchange::Timeframe::M1),
        "5m" => Some(exchange::Timeframe::M5),
        "15m" => Some(exchange::Timeframe::M15),
        "30m" => Some(exchange::Timeframe::M30),
        "1h" => Some(exchange::Timeframe::H1),
        "4h" => Some(exchange::Timeframe::H4),
        "1d" => Some(exchange::Timeframe::D1),
        "1w" => Some(exchange::Timeframe::W1),
        "1M" => Some(exchange::Timeframe::MN1),
        _ => None,
    }
}
