use crate::connector::catalog;
use crate::modal::layout_manager::LayoutManager;
use crate::screen::dashboard::{Dashboard, pane};
use data::{
    UserTimezone,
    chart::kline::indicators::manifest::{
        self, Message as CatalogMessage, SourceAction, SourceChange, Trigger,
    },
    layout::{WindowSpec, pane::Axis, presets},
};

use iced::Task;
use iced::widget::pane_grid::{self, Configuration};
use std::vec;
use uuid::Uuid;

pub struct Layout {
    pub id: LayoutId,
    pub dashboard: Dashboard,
}

#[derive(Debug, Clone)]
pub struct LayoutId {
    pub unique: Uuid,
    pub name: String,
}

#[derive(Default)]
pub struct SharedChartResources {
    presets: presets::Library,
    indicator_catalog: manifest::State,
}

#[derive(Debug, Clone)]
pub enum ChartResourcesMessage {
    Presets(presets::Command),
    IndicatorCatalog(manifest::Message),
}

impl SharedChartResources {
    pub fn from_config(presets: Vec<data::chart::kline::ChartPreset>) -> Self {
        Self {
            presets: presets::Library::from_config(presets),
            indicator_catalog: manifest::State::default(),
        }
    }

    pub fn presets(&self) -> &presets::Library {
        &self.presets
    }

    pub fn indicator_catalog(&self) -> &manifest::State {
        &self.indicator_catalog
    }

    pub fn update(
        &mut self,
        message: CatalogMessage,
        catalog_http: &reqwest::Client,
    ) -> Task<CatalogMessage> {
        let fetch = |started: bool| {
            if started {
                Task::perform(
                    catalog::fetch(catalog_http.clone()),
                    CatalogMessage::Fetched,
                )
            } else {
                Task::none()
            }
        };

        match message {
            CatalogMessage::Open => fetch(self.indicator_catalog.begin_load(Trigger::Open)),
            CatalogMessage::Refresh => fetch(self.indicator_catalog.begin_load(Trigger::Refresh)),
            CatalogMessage::ToggleSource(id) => match self.indicator_catalog.begin_toggle(&id) {
                Some(SourceAction::Remove(target)) => {
                    Task::perform(catalog::remove(target.clone()), move |result| {
                        CatalogMessage::SourceChanged {
                            id: target,
                            change: SourceChange::Removed,
                            result,
                        }
                    })
                }
                Some(SourceAction::Install { entry, base }) => {
                    let id = entry.id.clone();
                    Task::perform(
                        catalog::install(entry, base, catalog_http.clone()),
                        move |result| CatalogMessage::SourceChanged {
                            id,
                            change: SourceChange::Installed,
                            result,
                        },
                    )
                }
                None => Task::none(),
            },
            CatalogMessage::Fetched(result) => {
                match result {
                    Ok(fetched) => self.indicator_catalog.loaded(fetched),
                    Err(error) => self.indicator_catalog.failed(error),
                }
                Task::none()
            }
            CatalogMessage::SourceChanged { id, change, result } => {
                match result {
                    Ok(()) => self.indicator_catalog.operation_succeeded(id, change),
                    Err(error) => self.indicator_catalog.operation_failed(id, error),
                }
                Task::none()
            }
        }
    }

    pub fn update_presets(&mut self, command: presets::Command) -> Result<Option<Uuid>, String> {
        self.presets.update(command)
    }
}

pub struct SavedState {
    pub layout_manager: LayoutManager,
    pub main_window: Option<WindowSpec>,
    pub scale_factor: data::ScaleFactor,
    pub timezone: data::UserTimezone,
    pub sidebar: data::Sidebar,
    pub theme: data::Theme,
    pub custom_theme: Option<data::Theme>,
    pub audio_cfg: data::AudioStream,
    pub volume_size_unit: exchange::SizeUnit,
    pub network: data::Network,
    pub cache_market_metadata: bool,
}

impl SavedState {
    pub fn window(&self) -> (iced::window::Position, iced::Size) {
        (
            crate::window::restored_position(self.main_window),
            crate::window::restored_size(self.main_window),
        )
    }
}

impl Default for SavedState {
    fn default() -> Self {
        SavedState {
            layout_manager: LayoutManager::new(),
            main_window: None,
            scale_factor: data::ScaleFactor::default(),
            timezone: UserTimezone::default(),
            sidebar: data::Sidebar::default(),
            theme: data::Theme::default(),
            custom_theme: None,
            audio_cfg: data::AudioStream::default(),
            volume_size_unit: exchange::SizeUnit::default(),
            network: data::Network::default(),
            cache_market_metadata: true,
        }
    }
}

impl From<&Dashboard> for data::Dashboard {
    fn from(dashboard: &Dashboard) -> Self {
        use pane_grid::Node;

        fn from_layout(panes: &pane_grid::State<pane::State>, node: pane_grid::Node) -> data::Pane {
            match node {
                Node::Split {
                    axis, ratio, a, b, ..
                } => data::Pane::Split {
                    axis: match axis {
                        pane_grid::Axis::Horizontal => Axis::Horizontal,
                        pane_grid::Axis::Vertical => Axis::Vertical,
                    },
                    ratio,
                    a: Box::new(from_layout(panes, *a)),
                    b: Box::new(from_layout(panes, *b)),
                },
                Node::Pane(pane) => panes
                    .get(pane)
                    .map_or(data::Pane::default(), data::Pane::from),
            }
        }

        let main_window_layout = dashboard.panes.layout().clone();

        let popouts_layout: Vec<(data::Pane, WindowSpec)> = dashboard
            .popout
            .iter()
            .map(|(_, (pane, spec))| (from_layout(pane, pane.layout().clone()), *spec))
            .collect();

        data::Dashboard {
            pane: from_layout(&dashboard.panes, main_window_layout),
            popout: popouts_layout
                .iter()
                .map(|(pane, window_spec)| (pane.clone(), *window_spec))
                .collect(),
            chart_settings: dashboard.chart_settings,
        }
    }
}

impl From<&pane::State> for data::Pane {
    fn from(pane: &pane::State) -> Self {
        let streams = pane.streams.clone().into_waiting();

        match &pane.content {
            pane::Content::Starter => data::Pane::Starter {
                link_group: pane.link_group,
            },
            pane::Content::ShaderHeatmap(heatmap) => data::Pane::ShaderHeatmap {
                indicators: heatmap.indicator_config().clone(),
                stream_type: streams,
                settings: pane.settings.clone(),
                link_group: pane.link_group,
            },
            pane::Content::Kline { chart, layout, .. } => data::Pane::KlineChart {
                layout: chart
                    .as_ref()
                    .map(|chart| Box::new(chart.serializable_config()))
                    .or_else(|| layout.clone()),
                stream_type: streams,
                settings: pane.settings.clone(),
                link_group: pane.link_group,
            },
            pane::Content::TimeAndSales(_) => data::Pane::TimeAndSales {
                stream_type: streams,
                settings: pane.settings.clone(),
                link_group: pane.link_group,
            },
            pane::Content::Ladder(_) => data::Pane::Ladder {
                stream_type: streams,
                settings: pane.settings.clone(),
                link_group: pane.link_group,
            },
        }
    }
}

pub fn configuration(pane: data::Pane) -> Configuration<pane::State> {
    match pane {
        data::Pane::Split { axis, ratio, a, b } => Configuration::Split {
            axis: match axis {
                Axis::Horizontal => pane_grid::Axis::Horizontal,
                Axis::Vertical => pane_grid::Axis::Vertical,
            },
            ratio,
            a: Box::new(configuration(*a)),
            b: Box::new(configuration(*b)),
        },
        data::Pane::Starter { link_group } => Configuration::Pane(pane::State::from_config(
            pane::Content::Starter,
            vec![],
            data::layout::pane::Settings::default(),
            link_group,
        )),
        data::Pane::ShaderHeatmap {
            indicators,
            stream_type,
            settings,
            link_group,
        } => {
            let content = pane::Content::ShaderHeatmap(pane::HeatmapContent::Parked(indicators));

            Configuration::Pane(pane::State::from_config(
                content,
                stream_type,
                settings,
                link_group,
            ))
        }
        data::Pane::KlineChart {
            layout,
            stream_type,
            settings,
            link_group,
        } => {
            let content = pane::Content::Kline {
                chart: None,
                layout,
            };

            Configuration::Pane(pane::State::from_config(
                content,
                stream_type,
                settings,
                link_group,
            ))
        }
        data::Pane::TimeAndSales {
            stream_type,
            settings,
            link_group,
        } => {
            let content = pane::Content::TimeAndSales(None);

            Configuration::Pane(pane::State::from_config(
                content,
                stream_type,
                settings,
                link_group,
            ))
        }
        data::Pane::Ladder {
            stream_type,
            settings,
            link_group,
        } => {
            let content = pane::Content::Ladder(None);

            Configuration::Pane(pane::State::from_config(
                content,
                stream_type,
                settings,
                link_group,
            ))
        }
    }
}

pub fn load_saved_state() -> SavedState {
    match data::read_from_file(data::SAVED_STATE_PATH) {
        Ok(mut state) => {
            // VAYNEX keeps the market list on disk, always: charts open from it at once and the
            // network refresh runs in the background (without it every start waits ~3 s for
            // Binance's full market list before a chart can even begin loading).
            state.cache_market_metadata = true;
            // VAYNEX migration (once): settings saved by the pre-VAYNEX defaults get the VAYNEX
            // ones - local time axis, gold / BTC watchlist, OKX off (unreachable in some regions).
            // v2: also keep the market list on disk so charts open at once (MT5-style), with
            // the network refresh running in the background.
            let metadata_marker = data::data_path(Some("vaynex-migrated-metadata-cache-v1"));
            if !metadata_marker.exists() {
                state.cache_market_metadata = true;
                // Persist at once: the state file is otherwise only rewritten on a clean exit.
                let path = data::data_path(Some(data::SAVED_STATE_PATH));
                if let Ok(json) = std::fs::read_to_string(&path) {
                    let patched = json.replace(
                        "\"cache_market_metadata\":false",
                        "\"cache_market_metadata\":true",
                    );
                    if patched != json && std::fs::write(&path, patched).is_err() {
                        log::warn!("could not persist the metadata cache migration");
                    }
                }
                let _ = std::fs::write(&metadata_marker, b"1");
            }
            let defaults_marker = data::data_path(Some("vaynex-migrated-defaults-v1"));
            if !defaults_marker.exists() {
                state.timezone = data::UserTimezone::Local;
                if let Some(table) = state.sidebar.tickers_table.as_mut()
                    && table.favorited_tickers.is_empty()
                {
                    let defaults = data::tickers_table::Settings::default();
                    table.favorited_tickers = defaults.favorited_tickers;
                    table.show_favorites = true;
                    table.selected_exchanges = defaults.selected_exchanges;
                }
                let _ = std::fs::write(&defaults_marker, b"1");
            }
            // once: the indices, silver, oil and EUR/USD join an existing watchlist
            let watchlist_marker = data::data_path(Some("vaynex-migrated-watchlist-v2"));
            if !watchlist_marker.exists() {
                if let Some(table) = state.sidebar.tickers_table.as_mut() {
                    for ticker in data::tickers_table::traditional_defaults() {
                        if !table.favorited_tickers.contains(&ticker) {
                            table.favorited_tickers.push(ticker);
                        }
                    }
                }
                let _ = std::fs::write(&watchlist_marker, b"1");
            }
            // once: the TradingView-style default watchlist joins what the trader has
            let watchlist_v3 = data::data_path(Some("vaynex-migrated-watchlist-v3"));
            if !watchlist_v3.exists() {
                if let Some(table) = state.sidebar.tickers_table.as_mut() {
                    for ticker in data::tickers_table::watchlist_defaults() {
                        if !table.favorited_tickers.contains(&ticker) {
                            table.favorited_tickers.push(ticker);
                        }
                    }
                }
                let _ = std::fs::write(&watchlist_v3, b"1");
            }
            // once: the US100 CFD and Binance QQQUSDT join the indices, before XYZ100
            let watchlist_v4 = data::data_path(Some("vaynex-migrated-watchlist-v4"));
            if !watchlist_v4.exists() {
                if let Some(table) = state.sidebar.tickers_table.as_mut() {
                    let at = table
                        .favorited_tickers
                        .iter()
                        .position(|t| t.to_string().contains("XYZ100"))
                        .unwrap_or(table.favorited_tickers.len());
                    for (i, ticker) in data::tickers_table::nasdaq_defaults()
                        .into_iter()
                        .enumerate()
                    {
                        if !table.favorited_tickers.contains(&ticker) {
                            table
                                .favorited_tickers
                                .insert((at + i).min(table.favorited_tickers.len()), ticker);
                        }
                    }
                }
                let _ = std::fs::write(&watchlist_v4, b"1");
            }
            let mut de_layouts = vec![];

            for layout in &state.layout_manager.layouts {
                let mut popout_windows = Vec::new();

                for (pane, window_spec) in &layout.dashboard.popout {
                    let configuration = configuration(pane.clone());
                    popout_windows.push((configuration, *window_spec));
                }

                let layout_id = Uuid::new_v4();

                let dashboard = if layout.dashboard.popout.is_empty()
                    && Dashboard::is_untouched_starter_grid(&layout.dashboard.pane)
                {
                    Dashboard::default()
                } else {
                    Dashboard::from_config(
                        configuration(layout.dashboard.pane.clone()),
                        popout_windows,
                        layout.dashboard.chart_settings,
                    )
                };

                de_layouts.push((layout.name.clone(), layout_id, dashboard));
            }

            let layout_manager = {
                let mut layouts = Vec::with_capacity(de_layouts.len());

                for (name, layout_id, dashboard) in de_layouts {
                    let id = LayoutId {
                        unique: layout_id,
                        name,
                    };
                    layouts.push(Layout { id, dashboard });
                }

                if layouts.is_empty() {
                    log::error!(
                        "Saved state contained no layouts. Starting with a default layout."
                    );
                }

                let active_layout =
                    state
                        .layout_manager
                        .active_layout
                        .as_ref()
                        .and_then(|target_name| {
                            layouts
                                .iter()
                                .find(|layout| layout.id.name == *target_name)
                                .map(|layout| layout.id.clone())
                        });
                LayoutManager::from_config(
                    layouts,
                    active_layout,
                    state.layout_manager.chart_presets.clone(),
                )
            };

            // Hydrate secrets from keychain into the network config
            let mut network = state.network.clone();
            if network.server_auth_token.is_none()
                && let Some(ref url) = network.server_url
            {
                network.server_auth_token = data::config::auth::load_server_token(url);
            }
            exchange::unit::qty::set_preferred_currency(state.size_in_quote_ccy);
            // VAYNEX migration (once): layouts saved before footprints were backfilled by default
            // kept trade fetching Off, which left footprints and CVD without history.
            let migration_marker = data::data_path(Some("vaynex-migrated-trade-fetch-v1"));
            let mut fetch_mode = state.network.trade_fetch_mode.clone();
            if !migration_marker.exists() {
                if fetch_mode == data::config::network::TradeFetchMode::Off {
                    fetch_mode = data::config::network::TradeFetchMode::Exchange;
                }
                let _ = std::fs::write(&migration_marker, b"1");
            }
            crate::connector::fetcher::set_trade_fetch_mode(fetch_mode.clone());
            network.trade_fetch_mode = fetch_mode;

            if let Some(proxy) = network.proxy.as_mut()
                && proxy.auth().is_none()
                && let Some(auth) = data::config::auth::load_proxy_auth(proxy)
            {
                proxy.set_auth(Some(auth));
            }

            SavedState {
                theme: state.selected_theme,
                custom_theme: state.custom_theme,
                layout_manager,
                main_window: state.main_window,
                timezone: state.timezone,
                sidebar: state.sidebar,
                scale_factor: state.scale_factor,
                audio_cfg: state.audio_cfg,
                volume_size_unit: state.size_in_quote_ccy,
                network,
                cache_market_metadata: state.cache_market_metadata,
            }
        }
        Err(e) => {
            log::error!(
                "Failed to load/find layout state: {}. Starting with a new layout.",
                e
            );

            SavedState::default()
        }
    }
}
