use crate::{
    modal::pane::mini_tickers_list::RowSelection,
    style::{self, Icon, icon_text},
    widget::tooltip_with_delay,
};
use data::{
    InternalError, MarketMetadata, MetadataSource,
    layout::pane::ContentKind,
    tickers_table::{
        PriceChange, Settings, SortOptions, TickerDisplayData, TickerRowData, calc_search_rank,
        compare_ticker_rows_by_sort, compute_display_data,
    },
};
use exchange::{
    Ticker, TickerInfo, TickerStats,
    adapter::{AdapterHandles, Exchange, MarketKind, Venue},
};
use iced::{
    Alignment, Element, Length, Renderer, Size, Subscription, Task, Theme,
    alignment::{self, Horizontal, Vertical},
    padding,
    widget::{
        Button, Space, button, column, container, row, rule,
        scrollable::{self, AbsoluteOffset},
        space, text, text_input,
    },
};
use rustc_hash::{FxHashMap, FxHashSet};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

/// How often to refresh stats while the ticker table is visible (seconds).
const ACTIVE_UPDATE_INTERVAL: u64 = 5;
/// Binance's all-market 24h ticker snapshot is weighted and shares capacity with history.
const BINANCE_STATS_INTERVAL: Duration = Duration::from_secs(15);

/// How often to refresh stats while the ticker table is hidden (seconds).
const INACTIVE_UPDATE_INTERVAL: u64 = 300;

/// Wait this long after exchange toggles before firing one merged stats fetch (milliseconds).
const EXCHANGE_TOGGLE_DEBOUNCE_MS: u64 = 1_000;

/// Internal tick for debounce checks and loading-dot animation updates (milliseconds).
const EXCHANGE_TOGGLE_DEBOUNCE_TICK_MS: u64 = 200;

/// Number of extra cards to render for visibility during scrolling
const OVERSCAN_BUFFER: isize = 3;
const TICKER_CARD_HEIGHT: f32 = 34.0;

const FAVORITES_SEPARATOR_HEIGHT: f32 = 12.0;
const FAVORITES_EMPTY_HINT_HEIGHT: f32 = 32.0;

const TOP_BAR_HEIGHT: f32 = 40.0;
const SORT_AND_FILTER_HEIGHT: f32 = 200.0;

const COMPACT_ROW_HEIGHT: f32 = 40.0;

const EXCHANGE_UNAVAILABLE_TOOLTIP: &str = "Metadata unavailable.\nCheck logs for details.";

fn available_markets(venue: Venue) -> &'static [MarketKind] {
    match venue {
        Venue::Binance | Venue::Bybit | Venue::Okex => &MarketKind::ALL,
        Venue::Hyperliquid => &[MarketKind::Spot, MarketKind::LinearPerps],
        // Skip metadata fetch for Mexc spot as it requires protobuf for websocket
        // TODO: include after protobuf implementation and Mexc spot markets ready to stream
        Venue::Mexc => &[MarketKind::LinearPerps, MarketKind::InversePerps],
        Venue::Mt5 | Venue::Dukascopy => &[MarketKind::Spot],
    }
}

pub enum Action {
    TickerSelected(TickerInfo, Option<ContentKind>),
    ErrorOccurred(data::InternalError),
    Fetch(Task<Message>),
    FocusWidget(iced::widget::Id),
}

#[derive(Debug, Clone)]
pub enum Message {
    UpdateSearchQuery(String),
    ChangeSortOption(SortOptions),
    ShowSortingOptions,
    TickerSelected(Ticker, Option<ContentKind>),
    ExpandTickerCard(Option<Ticker>),
    FavoriteTicker(Ticker),
    Scrolled(scrollable::Viewport),
    ToggleMarketFilter(MarketKind),
    ToggleExchangeFilter(Venue),
    DebounceExchangeFetchTick,
    ToggleTable,
    ToggleFavorites,
    /// Fold / unfold a watchlist group.
    ToggleWatchGroup(crate::screen::symbols::Category),
    ToggleWatchFilters,
    WatchMinChange(String),
    WatchMaxChange(String),
    WatchMinVolume(String),
    WatchRsi(WatchRsi),
    WatchRsiLoaded(FxHashMap<Ticker, f64>),
    ClearWatchFilters,
    /// Ask the app to open the TradingView-style symbol search.
    OpenSymbolSearch,
    FetchStats,
    /// Once a second while the watchlist shows: last prices of the Binance perpetuals.
    QuickPriceTick,
    QuickPrices(HashMap<String, f64>),
    /// Once a minute while the symbol card shows a Binance perpetual: funding and basis.
    FundingTick,
    Funding(HashMap<String, Funding>),
    /// Metadata for a venue, tagged with its origin. A fresh network result
    /// is always applied; a cache seed carries the venue's on-disk freshness
    /// stamp and is applied only if nothing newer has landed. A stale seed is
    /// served immediately; the queued background refresh replaces it when it
    /// lands.
    UpdateMetadata(Venue, HashMap<Ticker, Option<TickerInfo>>, MetadataSource),
    PersistMetadata,
    UpdateStats(Venue, HashMap<Ticker, TickerStats>),
    RetryMetadataFetch(Venue),
    MetadataFetchFailed(Venue, data::InternalError),
    StatsFetchFailed(Venue, data::InternalError),
}

pub struct TickersTable {
    pub metadata: MarketMetadata,
    metadata_save_pending: bool,
    ticker_rows: Vec<TickerRowData>,
    pub favorited_tickers: FxHashSet<Ticker>,
    display_cache: FxHashMap<Ticker, TickerDisplayData>,
    live_last: FxHashMap<Ticker, (exchange::UnixMs, exchange::unit::price::Price)>,
    dirty_live_last: FxHashSet<Ticker>,
    next_live_refresh: Instant,
    pub expand_ticker_card: Option<Ticker>,
    scroll_offset: AbsoluteOffset,
    pub is_shown: bool,
    /// Symbol of the chart the user is working on (set by the app each frame) for the info card.
    pub active_ticker: std::cell::Cell<Option<Ticker>>,
    unavailable_exchanges: FxHashSet<Venue>,
    selected_exchanges: FxHashSet<Venue>,
    selected_markets: FxHashSet<MarketKind>,
    search_query: String,
    selected_sort_option: SortOptions,
    show_favorites: bool,
    show_sort_options: bool,
    row_index: FxHashMap<Ticker, usize>,
    metadata_fetch_state: MetadataFetchState,
    stats_fetch_state: StatsFetchState,
    handles: AdapterHandles,
    /// Folded watchlist groups.
    folded_groups: FxHashSet<crate::screen::symbols::Category>,
    watch_filters_open: bool,
    watch_min_change: String,
    watch_max_change: String,
    watch_min_volume: String,
    watch_rsi_filter: WatchRsi,
    watch_rsi: FxHashMap<Ticker, f64>,
    watch_rsi_pending: bool,
    /// Binance USD-M funding and basis by symbol (premiumIndex, one request for all).
    funding: HashMap<String, Funding>,
}

/// A Binance perpetual's funding: the rate of the coming payment, when it is paid, and the
/// mark price against the index (basis).
#[derive(Debug, Clone, Copy)]
pub struct Funding {
    pub rate: f64,
    pub next_ms: u64,
    pub mark: f64,
    pub index: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchRsi {
    Any,
    Low,
    High,
}

impl std::fmt::Display for WatchRsi {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Any => "RSI H1: any",
            Self::Low => "RSI H1: ≤ 30",
            Self::High => "RSI H1: ≥ 70",
        })
    }
}

fn cached_watch_rsi(info: &TickerInfo) -> Option<f64> {
    const HOUR: u64 = 3_600_000;
    let now = exchange::clock::now_ms();
    let mut candles = crate::kline_cache::load_saved(info, exchange::Timeframe::H1);
    candles.retain(|bar| bar.time.as_u64().saturating_add(HOUR) <= now);
    if now.saturating_sub(candles.last()?.time.as_u64()) > 4 * 24 * HOUR {
        return None;
    }
    let sessions = data::chart::kline::viewport::AxisSessions::for_ticker(&info.ticker);
    let mut start = candles.len().saturating_sub(120);
    for (index, pair) in candles[start..].windows(2).enumerate().rev() {
        let from = pair[0].time.as_u64();
        let until = pair[1].time.as_u64();
        if until.saturating_sub(from) > 7 * 24 * HOUR
            || (from.saturating_add(HOUR)..until)
                .step_by(HOUR as usize)
                .any(|time| {
                    !sessions.scheduled_closed(exchange::Timeframe::H1, exchange::UnixMs::new(time))
                })
        {
            start += index + 1;
            break;
        }
    }
    let candles = &candles[start..];
    if candles.len() < 15 {
        return None;
    }
    let mut up = 0.0;
    let mut down = 0.0;
    for (index, pair) in candles.windows(2).enumerate() {
        let delta = pair[1].close.to_f64() - pair[0].close.to_f64();
        let weight = if index < 14 { 1.0 } else { 13.0 / 14.0 };
        up = weight * up + delta.max(0.0) / 14.0;
        down = weight * down + (-delta).max(0.0) / 14.0;
    }
    Some(if up + down == 0.0 {
        50.0
    } else {
        100.0 * up / (up + down)
    })
}

fn watch_threshold(text: &str, minimum: f64) -> Result<Option<f64>, ()> {
    if text.trim().is_empty() {
        return Ok(None);
    }
    text.trim()
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite() && *value >= minimum)
        .map(Some)
        .ok_or(())
}

impl TickersTable {
    pub fn new(handles: AdapterHandles, metadata: MarketMetadata) -> (Self, Task<Message>) {
        Self::new_with_settings(&Settings::default(), handles, metadata)
    }

    pub fn new_with_settings(
        settings: &Settings,
        handles: AdapterHandles,
        mut metadata: MarketMetadata,
    ) -> (Self, Task<Message>) {
        let mut selected_exchanges = settings.selected_exchanges.to_vec();
        // MT5 broker feeds are not part of VAYNEX, and Dukascopy only feeds XAUUSD CFD's early
        // history: neither is a market list (older saved settings may still list them)
        selected_exchanges.retain(|venue| !matches!(venue, Venue::Mt5 | Venue::Dukascopy));

        let fetch_metadata = selected_exchanges
            .iter()
            .map(|venue: &Venue| {
                metadata.begin_fetch(*venue);
                fetch_metadata_task_with_cache(&handles, &metadata, *venue)
            })
            .collect::<Vec<_>>();

        (
            Self {
                metadata,
                metadata_save_pending: false,
                ticker_rows: Vec::new(),
                display_cache: FxHashMap::default(),
                live_last: FxHashMap::default(),
                dirty_live_last: FxHashSet::default(),
                next_live_refresh: Instant::now(),
                favorited_tickers: settings
                    .favorited_tickers
                    .iter()
                    .cloned()
                    .filter(|ticker| *ticker != exchange::adapter::dukascopy::ticker())
                    // XAUUSD CFD is built into the watchlist, whatever the saved list says
                    .chain(std::iter::once(exchange::adapter::convert::ticker()))
                    .collect(),
                search_query: String::new(),
                show_sort_options: false,
                watch_filters_open: false,
                watch_min_change: String::new(),
                watch_max_change: String::new(),
                watch_min_volume: String::new(),
                watch_rsi_filter: WatchRsi::Any,
                watch_rsi: FxHashMap::default(),
                watch_rsi_pending: false,
                funding: HashMap::new(),
                selected_sort_option: settings.selected_sort_option,
                expand_ticker_card: None,
                scroll_offset: AbsoluteOffset::default(),
                is_shown: true,
                active_ticker: std::cell::Cell::new(None),
                unavailable_exchanges: FxHashSet::default(),
                selected_exchanges: selected_exchanges.iter().cloned().collect(),
                selected_markets: settings.selected_markets.iter().cloned().collect(),
                show_favorites: settings.show_favorites,
                row_index: FxHashMap::default(),
                metadata_fetch_state: MetadataFetchState::default(),
                stats_fetch_state: StatsFetchState::default(),
                handles,
                folded_groups: FxHashSet::default(),
            },
            Task::batch(fetch_metadata),
        )
    }

    /// Markets for the screener: the watchlist, or the busiest by 24 h volume.
    pub fn screener_markets(&self, watchlist: bool, limit: usize) -> Vec<(TickerInfo, String)> {
        let mut rows: Vec<&TickerRowData> = self
            .ticker_rows
            .iter()
            .filter(|row| !watchlist || self.favorited_tickers.contains(&row.ticker))
            .collect();
        rows.sort_by(|a, b| {
            b.stats
                .daily_volume
                .to_f64()
                .total_cmp(&a.stats.daily_volume.to_f64())
        });
        rows.into_iter()
            .filter_map(|row| {
                let info = self
                    .metadata
                    .tickers()
                    .get(&row.ticker)
                    .copied()
                    .flatten()?;
                Some((info, crate::screen::symbols::describe(&row.ticker).symbol))
            })
            .take(limit)
            .collect()
    }

    pub fn adapter_handles(&self) -> AdapterHandles {
        self.handles.clone()
    }

    /// The watchlist's 24 h stats of a market (price, change), when it has them.
    pub fn stats_of(&self, ticker: &Ticker) -> Option<TickerStats> {
        self.row_index
            .get(ticker)
            .and_then(|i| self.ticker_rows.get(*i))
            .map(|row| row.stats)
    }

    pub fn settings(&self) -> Settings {
        Settings {
            favorited_tickers: self.favorited_tickers.iter().copied().collect(),
            convert_offered: true,
            show_favorites: self.show_favorites,
            selected_sort_option: self.selected_sort_option,
            selected_exchanges: self.selected_exchanges.iter().cloned().collect(),
            selected_markets: self.selected_markets.iter().cloned().collect(),
        }
    }

    pub fn update(&mut self, message: Message) -> Option<Action> {
        match message {
            Message::UpdateSearchQuery(query) => {
                self.search_query = query.to_uppercase();
            }
            Message::ToggleWatchFilters => self.watch_filters_open = !self.watch_filters_open,
            Message::WatchMinChange(value) => self.watch_min_change = value,
            Message::WatchMaxChange(value) => self.watch_max_change = value,
            Message::WatchMinVolume(value) => self.watch_min_volume = value,
            Message::WatchRsi(filter) => {
                self.watch_rsi_filter = filter;
                if filter != WatchRsi::Any && !self.watch_rsi_pending {
                    self.watch_rsi_pending = true;
                    let tickers: Vec<_> = self
                        .favorited_tickers
                        .iter()
                        .filter_map(|ticker| self.metadata.tickers().get(ticker).copied().flatten())
                        .collect();
                    return Some(Action::Fetch(Task::perform(
                        async move {
                            tokio::task::spawn_blocking(move || {
                                tickers
                                    .into_iter()
                                    .filter_map(|info| {
                                        Some((info.ticker, cached_watch_rsi(&info)?))
                                    })
                                    .collect::<FxHashMap<_, _>>()
                            })
                            .await
                            .unwrap_or_default()
                        },
                        Message::WatchRsiLoaded,
                    )));
                }
            }
            Message::WatchRsiLoaded(values) => {
                self.watch_rsi = values;
                self.watch_rsi_pending = false;
            }
            Message::ClearWatchFilters => {
                self.watch_min_change.clear();
                self.watch_max_change.clear();
                self.watch_min_volume.clear();
                self.watch_rsi_filter = WatchRsi::Any;
            }
            Message::ChangeSortOption(option) => {
                self.change_sort_option(option);
            }
            Message::ShowSortingOptions => {
                self.show_sort_options = !self.show_sort_options;
            }
            Message::ExpandTickerCard(is_ticker) => {
                self.expand_ticker_card = is_ticker;
            }
            Message::FavoriteTicker(ticker) => {
                self.favorite_ticker(ticker);
            }
            Message::Scrolled(viewport) => {
                self.scroll_offset = viewport.absolute_offset();
            }
            Message::ToggleMarketFilter(market) => {
                if self.selected_markets.contains(&market) {
                    self.selected_markets.remove(&market);
                } else {
                    self.selected_markets.insert(market);
                }
            }
            Message::ToggleExchangeFilter(exch) => {
                if self.unavailable_exchanges.contains(&exch) {
                    return None;
                }

                let was_selected = self.selected_exchanges.contains(&exch);

                if was_selected {
                    self.selected_exchanges.remove(&exch);
                    self.stats_fetch_state.on_exchange_disabled(exch);
                } else {
                    self.selected_exchanges.insert(exch);

                    if self.metadata.needs_fetch(exch) {
                        if self.metadata.begin_fetch(exch) {
                            return Some(Action::Fetch(fetch_metadata_task_with_cache(
                                &self.handles,
                                &self.metadata,
                                exch,
                            )));
                        }

                        return None;
                    }

                    self.stats_fetch_state
                        .on_exchange_enabled(exch, Instant::now());
                }
            }
            Message::DebounceExchangeFetchTick => {
                self.metadata_fetch_state
                    .tick_loading_phase(self.metadata.any_in_flight());
                self.stats_fetch_state.tick_loading_phase();

                if !self.stats_fetch_state.debounce_is_ready(Instant::now()) {
                    return None;
                }

                self.stats_fetch_state.clear_debounce();

                if let Some(task) = self.selected_stats_fetch_task() {
                    return Some(Action::Fetch(task));
                }
            }
            Message::ToggleFavorites => {
                self.show_favorites = !self.show_favorites;
            }
            Message::ToggleWatchGroup(category) => {
                if !self.folded_groups.remove(&category) {
                    self.folded_groups.insert(category);
                }
            }
            Message::TickerSelected(ticker, content) => {
                let ticker_info = self.metadata.tickers().get(&ticker).cloned().flatten();

                if let Some(ticker_info) = ticker_info {
                    return Some(Action::TickerSelected(ticker_info, content));
                } else {
                    log::warn!(
                        "Ticker info not found for {ticker:?} on {:?}",
                        ticker.exchange
                    );
                }
            }
            Message::OpenSymbolSearch => {}
            Message::ToggleTable => {
                self.is_shown = !self.is_shown;

                if self.is_shown {
                    self.display_cache.clear();
                    for row in self.ticker_rows.iter_mut() {
                        row.previous_stats = None;
                        let precision = self
                            .metadata
                            .tickers()
                            .get(&row.ticker)
                            .and_then(|info| info.as_ref().map(|ti| ti.min_ticksize));
                        self.display_cache.insert(
                            row.ticker,
                            compute_display_data(&row.ticker, &row.stats, None, precision),
                        );
                    }

                    return Some(Action::FocusWidget("full_ticker_search_box".into()));
                }
            }
            Message::FetchStats => {
                let mut tasks = Vec::new();
                if let Some(task) = self.selected_stats_fetch_task() {
                    tasks.push(task);
                }
                if !tasks.is_empty() {
                    return Some(Action::Fetch(Task::batch(tasks)));
                }
            }
            Message::RetryMetadataFetch(venue) => {
                if self.unavailable_exchanges.contains(&venue) && self.metadata.begin_fetch(venue) {
                    self.selected_exchanges.insert(venue);
                    return Some(Action::Fetch(fetch_metadata_task(&self.handles, venue)));
                }
            }
            Message::QuickPriceTick => {
                // Hyperliquid builder exchanges ("xyz") of the watchlist: their mid prices
                let mut dexes: Vec<String> = self
                    .favorited_tickers
                    .iter()
                    .filter(|t| t.exchange == Exchange::HyperliquidLinear)
                    .map(|t| {
                        t.to_string()
                            .split_once(':')
                            .map_or(String::new(), |(dex, _)| dex.to_owned())
                    })
                    .collect();
                dexes.sort();
                dexes.dedup();
                return Some(Action::Fetch(Task::perform(
                    fetch_quick_prices(dexes),
                    Message::QuickPrices,
                )));
            }
            Message::FundingTick => {
                return Some(Action::Fetch(Task::perform(
                    fetch_binance_funding(),
                    Message::Funding,
                )));
            }
            Message::Funding(funding) => {
                if !funding.is_empty() {
                    self.funding = funding;
                }
            }
            Message::QuickPrices(prices) => {
                // only the price moves; 24h change is kept against the same day open
                let offset = exchange::adapter::convert::offset();
                let updates: HashMap<Ticker, TickerStats> = self
                    .ticker_rows
                    .iter()
                    .filter(|row| {
                        row.is_favorited && row.ticker.exchange == Exchange::BinanceLinear
                    })
                    .filter_map(|row| {
                        let is_us100 = exchange::adapter::convert_us100::is_convert(&row.ticker);
                        let is_convert = exchange::adapter::convert::is_gold(&row.ticker);
                        let symbol = if is_convert {
                            "XAUUSDT".to_string()
                        } else if is_us100 {
                            "QQQUSDT".to_string()
                        } else {
                            row.ticker.to_string()
                        };
                        // the CFD stands at its close over the weekend (Binance trades on)
                        let price = match exchange::adapter::convert::closed_price()
                            .filter(|_| is_convert)
                        {
                            Some(close) => close,
                            None if is_us100 => {
                                if exchange::adapter::convert::cfd_closed(exchange::clock::now_ms())
                                {
                                    return None;
                                }
                                prices.get(&symbol)? * exchange::adapter::convert_us100::ratio()
                            }
                            None => prices.get(&symbol)? + if is_convert { offset } else { 0.0 },
                        };
                        let old = row.stats.mark_price.to_f64();
                        let open = old / (1.0 + f64::from(row.stats.daily_price_chg) / 100.0);
                        let chg = if open > 0.0 {
                            ((price / open - 1.0) * 100.0) as f32
                        } else {
                            row.stats.daily_price_chg
                        };
                        Some((
                            row.ticker,
                            TickerStats {
                                mark_price: exchange::unit::price::Price::from_f64(price),
                                daily_price_chg: chg,
                                ..row.stats
                            },
                        ))
                    })
                    .collect();
                if !updates.is_empty() {
                    self.update_ticker_rows(Venue::Binance, updates);
                }
                let hl_updates: HashMap<Ticker, TickerStats> = self
                    .ticker_rows
                    .iter()
                    .filter(|row| {
                        row.is_favorited && row.ticker.exchange == Exchange::HyperliquidLinear
                    })
                    .filter_map(|row| {
                        let price = *prices.get(&format!("hl:{}", row.ticker))?;
                        let old = row.stats.mark_price.to_f64();
                        let open = old / (1.0 + f64::from(row.stats.daily_price_chg) / 100.0);
                        let chg = if open > 0.0 {
                            ((price / open - 1.0) * 100.0) as f32
                        } else {
                            row.stats.daily_price_chg
                        };
                        Some((
                            row.ticker,
                            TickerStats {
                                mark_price: exchange::unit::price::Price::from_f64(price),
                                daily_price_chg: chg,
                                ..row.stats
                            },
                        ))
                    })
                    .collect();
                if !hl_updates.is_empty() {
                    self.update_ticker_rows(Venue::Hyperliquid, hl_updates);
                }
            }
            Message::UpdateStats(venue, stats) => {
                let can_sort = self.stats_fetch_state.complete_venue(venue);
                self.update_ticker_rows(venue, stats);

                if can_sort {
                    self.sort_ticker_rows();
                }
            }
            Message::StatsFetchFailed(venue, err) => {
                let can_sort = self.stats_fetch_state.complete_venue(venue);

                if can_sort {
                    self.sort_ticker_rows();
                }

                // the watchlist keeps the last prices and retries in a few seconds: a busy or
                // briefly unreachable exchange is no reason for a pop-up
                log::warn!("24h stats of {venue:?} not updated: {err}");
            }
            Message::UpdateMetadata(venue, info, source) => {
                log::debug!("metadata {venue:?}: {} tickers ({source:?})", info.len());
                self.metadata.ingest(venue, &info, source);
                let save = if matches!(source, MetadataSource::Fresh)
                    && self.metadata.cache_enabled()
                    && !self.metadata_save_pending
                {
                    self.metadata_save_pending = true;
                    Task::perform(tokio::time::sleep(Duration::from_millis(350)), |()| {
                        Message::PersistMetadata
                    })
                } else {
                    Task::none()
                };

                if !matches!(
                    source,
                    MetadataSource::Cached {
                        refresh_pending: true,
                        ..
                    }
                ) {
                    self.complete_metadata_fetch(venue);
                }

                if self.selected_exchanges.contains(&venue) {
                    let venues = std::iter::once(venue).collect::<FxHashSet<_>>();
                    if let Some(task) = self.build_stats_fetch_task(venues) {
                        return Some(Action::Fetch(Task::batch([save, task])));
                    }
                }
                return Some(Action::Fetch(save));
            }
            Message::PersistMetadata => {
                self.metadata_save_pending = false;
                if self.metadata.cache_enabled() {
                    let snapshot = self.metadata.clone();
                    let save = Task::future(async move {
                        let _ = tokio::task::spawn_blocking(move || snapshot.save_to_file()).await;
                    });
                    return Some(Action::Fetch(save.discard()));
                }
            }
            Message::MetadataFetchFailed(venue, err) => {
                self.metadata.complete_fetch(venue);

                if self.metadata.usable_entries_for(venue).is_empty() {
                    self.unavailable_exchanges.insert(venue);
                    self.stats_fetch_state.on_exchange_disabled(venue);
                    // an exchange that cannot be reached from this network (OKX in some
                    // regions) only leaves its markets out of the list; no error pop-up on
                    // every start for something the user cannot act on
                    log::warn!("{venue:?} market list unavailable: {err}");
                    return None;
                }

                log::warn!(
                    "Ticker metadata refresh failed for {venue:?}, continuing with cached data: {err}"
                );
            }
        }
        None
    }

    pub fn subscription(&self) -> Subscription<Message> {
        let stats_fetch = iced::time::every(Duration::from_secs(if self.is_shown {
            ACTIVE_UPDATE_INTERVAL
        } else {
            INACTIVE_UPDATE_INTERVAL
        }))
        .map(|_| Message::FetchStats);

        let debounce_tick =
            iced::time::every(Duration::from_millis(EXCHANGE_TOGGLE_DEBOUNCE_TICK_MS))
                .map(|_| Message::DebounceExchangeFetchTick);

        // the watchlist's prices every second (one cheap request), the 24h stats every 5 s
        let quick = if self.is_shown && self.show_favorites && self.search_query.is_empty() {
            iced::time::every(Duration::from_secs(1)).map(|_| Message::QuickPriceTick)
        } else {
            Subscription::none()
        };

        // funding / basis of the shown Binance perpetual (or the CFD's XAUUSDT) once a minute
        let funding = if self.is_shown
            && self
                .active_ticker
                .get()
                .is_some_and(|t| t.exchange == Exchange::BinanceLinear)
        {
            // soon after the card first shows, then once a minute
            let every = if self.funding.is_empty() { 5 } else { 60 };
            iced::time::every(Duration::from_secs(every)).map(|_| Message::FundingTick)
        } else {
            Subscription::none()
        };

        Subscription::batch([stats_fetch, debounce_tick, quick, funding])
    }

    pub fn is_metadata_loading(&self) -> bool {
        self.metadata.any_in_flight()
    }

    /// The most recent metadata freshness stamp across the selected venues.
    pub fn last_metadata_update(&self) -> Option<chrono::DateTime<chrono::Utc>> {
        self.metadata.latest_update_for(&self.selected_exchanges)
    }

    /// Loads one venue's market list again .
    pub fn refetch_venue(&mut self, venue: Venue) -> Option<Task<Message>> {
        self.selected_exchanges.insert(venue);
        self.unavailable_exchanges.remove(&venue);
        self.metadata
            .begin_fetch(venue)
            .then(|| fetch_metadata_task(&self.handles, venue))
    }

    /// Refetch metadata for all selected venues now, bypassing the cache.
    /// Venues already being fetched are skipped; results merge in and stamp
    /// freshness, so the on-disk cache is refreshed on shutdown.
    pub fn force_refresh_metadata(&mut self) -> Option<Task<Message>> {
        let tasks = self
            .selected_exchanges
            .iter()
            .copied()
            .filter(|venue| self.metadata.begin_fetch(*venue))
            .map(|venue| fetch_metadata_task(&self.handles, venue))
            .collect::<Vec<_>>();

        (!tasks.is_empty()).then(|| Task::batch(tasks))
    }

    fn complete_metadata_fetch(&mut self, venue: Venue) {
        self.metadata.complete_fetch(venue);
        self.unavailable_exchanges.remove(&venue);
    }

    fn selected_stats_fetch_task(&mut self) -> Option<Task<Message>> {
        let selected_venues = self
            .metadata
            .tickers()
            .keys()
            .map(|t| t.exchange.venue())
            .filter(|venue| {
                self.selected_exchanges.contains(venue)
                    && !self.unavailable_exchanges.contains(venue)
            })
            .collect::<FxHashSet<_>>();

        self.build_stats_fetch_task(selected_venues)
    }

    fn build_stats_fetch_task(&mut self, venues: FxHashSet<Venue>) -> Option<Task<Message>> {
        if venues.is_empty() {
            return None;
        }

        let now = Instant::now();
        let min_interval = Duration::from_secs(ACTIVE_UPDATE_INTERVAL);

        let scheduled = self
            .stats_fetch_state
            .schedule_venues(venues, now, min_interval);

        if scheduled.is_empty() {
            return None;
        }

        let fetch_tasks = scheduled
            .into_iter()
            .map(|venue| fetch_ticker_stats_task(&self.handles, venue, self.metadata.tickers()))
            .collect::<Vec<Task<Message>>>();

        Some(Task::batch(fetch_tasks))
    }

    fn change_sort_option(&mut self, option: SortOptions) {
        if self.selected_sort_option == option {
            self.selected_sort_option = match self.selected_sort_option {
                SortOptions::VolumeDesc => SortOptions::VolumeAsc,
                SortOptions::VolumeAsc => SortOptions::VolumeDesc,
                SortOptions::ChangeDesc => SortOptions::ChangeAsc,
                SortOptions::ChangeAsc => SortOptions::ChangeDesc,
            };
        } else {
            self.selected_sort_option = option;
        }

        self.sort_ticker_rows();
    }

    fn favorite_ticker(&mut self, ticker: Ticker) {
        // XAUUSD CFD is built into the watchlist
        if exchange::adapter::convert::is_convert(&ticker) {
            return;
        }
        if let Some(&idx) = self.row_index.get(&ticker) {
            let row = &mut self.ticker_rows[idx];
            row.is_favorited = !row.is_favorited;

            if row.is_favorited {
                self.favorited_tickers.insert(ticker);
            } else {
                self.favorited_tickers.remove(&ticker);
                self.live_last.remove(&ticker);
                self.dirty_live_last.remove(&ticker);
            }
        }
    }

    pub fn receive_last_trade(&mut self, ticker: Ticker, trades: &[exchange::Trade]) {
        if self.favorited_tickers.contains(&ticker)
            && let Some(trade) = trades.iter().max_by_key(|trade| trade.time)
            && self
                .live_last
                .get(&ticker)
                .is_none_or(|&(time, _)| trade.time >= time)
        {
            self.live_last.insert(ticker, (trade.time, trade.price));
            self.dirty_live_last.insert(ticker);
        }
    }

    pub fn flush_last_trades(&mut self, now: Instant) {
        if !self.is_shown || self.dirty_live_last.is_empty() || now < self.next_live_refresh {
            return;
        }
        self.next_live_refresh = now + Duration::from_millis(50);
        let profile = std::env::var_os("VAYNEX_PROFILE_WATCHLIST").is_some();
        for ticker in self.dirty_live_last.drain() {
            let Some(&idx) = self.row_index.get(&ticker) else {
                continue;
            };
            let Some(&(at, price)) = self.live_last.get(&ticker) else {
                continue;
            };
            if exchange::adapter::convert::is_gold(&ticker)
                && exchange::adapter::convert::closed_price().is_some()
            {
                continue;
            }
            let row = &mut self.ticker_rows[idx];
            let previous = row.stats.mark_price;
            if previous != price {
                row.previous_stats = Some(row.stats);
                set_last_trade_price(&mut row.stats, price);
                let precision = self
                    .metadata
                    .tickers()
                    .get(&ticker)
                    .and_then(|info| info.as_ref().map(|info| info.min_ticksize));
                self.display_cache.insert(
                    ticker,
                    compute_display_data(&ticker, &row.stats, Some(previous), precision),
                );
                if profile {
                    let elapsed = exchange::UnixMs::now().as_u64().saturating_sub(at.as_u64());
                    log::info!("perf: Watchlist {} Last ready in {elapsed} ms", ticker);
                }
            }
        }
    }

    fn update_ticker_rows(&mut self, venue: Venue, stats: HashMap<Ticker, TickerStats>) {
        let iter = stats.into_iter().filter(|(t, _)| {
            self.metadata.tickers().contains_key(t) && t.exchange.venue() == venue
        });

        for (ticker, mut new_stats) in iter {
            if exchange::adapter::convert::is_gold(&ticker)
                && let Some(close) = exchange::adapter::convert::closed_price()
            {
                new_stats.mark_price = exchange::unit::price::Price::from_f64(close);
            } else if let Some(&(_, price)) = self.live_last.get(&ticker) {
                set_last_trade_price(&mut new_stats, price);
            }
            let precision = self
                .metadata
                .tickers()
                .get(&ticker)
                .and_then(|info| info.as_ref().map(|ti| ti.min_ticksize));

            if let Some(&idx) = self.row_index.get(&ticker) {
                let row = &mut self.ticker_rows[idx];
                let previous_price = Some(row.stats.mark_price);
                row.previous_stats = Some(row.stats);
                row.stats = new_stats;

                self.display_cache.insert(
                    ticker,
                    compute_display_data(&ticker, &row.stats, previous_price, precision),
                );
            } else {
                let new_row = TickerRowData {
                    exchange: ticker.exchange,
                    ticker,
                    stats: new_stats,
                    previous_stats: None,
                    is_favorited: self.favorited_tickers.contains(&ticker),
                };
                self.ticker_rows.push(new_row);
                let idx = self.ticker_rows.len() - 1;
                self.row_index.insert(ticker, idx);

                self.display_cache.insert(
                    ticker,
                    compute_display_data(&ticker, &self.ticker_rows[idx].stats, None, precision),
                );
            }
        }
    }

    fn sort_ticker_rows(&mut self) {
        self.ticker_rows
            .sort_unstable_by(|a, b| compare_ticker_rows_by_sort(a, b, self.selected_sort_option));
        self.rebuild_index();
    }

    fn rebuild_index(&mut self) {
        self.row_index.clear();
        for (i, row) in self.ticker_rows.iter().enumerate() {
            self.row_index.insert(row.ticker, i);
        }
    }
}

fn set_last_trade_price(stats: &mut TickerStats, price: exchange::unit::price::Price) {
    let open = stats.mark_price.to_f64() / (1.0 + f64::from(stats.daily_price_chg) / 100.0);
    if open.is_finite() && open > 0.0 {
        stats.daily_price_chg = ((price.to_f64() / open - 1.0) * 100.0) as f32;
    }
    stats.mark_price = price;
}

impl TickersTable {
    /// Full table view with search, sorting, and filtering options.
    /// Rows matching `query` (symbol or description), best match first then by 24h volume.
    pub fn search_hits(
        &self,
        query: &str,
        category: Option<crate::screen::symbols::Category>,
        limit: usize,
    ) -> Vec<SearchHit> {
        let query_upper = query.trim().to_uppercase();
        let mut hits: Vec<(SearchHit, (u8, u16), f64)> = self
            .ticker_rows
            .iter()
            .filter_map(|row| {
                let info = crate::screen::symbols::describe(&row.ticker);
                if category.is_some_and(|c| c != info.category) {
                    return None;
                }
                let rank = calc_search_rank(&row.ticker, &query_upper)
                    .map(|rank| (rank.bucket, rank.pos))
                    .or_else(|| {
                        (!query_upper.is_empty()
                            && (info.description.to_uppercase().contains(&query_upper)
                                || info.keywords.contains(&query_upper)))
                        .then_some((9, 0))
                    })?;
                let volume = row.stats.daily_volume.to_f64();
                Some((
                    SearchHit {
                        ticker: row.ticker,
                        info,
                        price: row.stats.mark_price.to_f64(),
                        change_pct: f64::from(row.stats.daily_price_chg),
                        volume,
                        favorited: row.is_favorited,
                    },
                    rank,
                    volume,
                ))
            })
            .collect();
        hits.sort_by(|a, b| a.1.cmp(&b.1).then(b.2.total_cmp(&a.2)));
        hits.into_iter()
            .take(limit)
            .map(|(hit, _, _)| hit)
            .collect()
    }

    pub fn search_box_id(&self) -> iced::widget::Id {
        "full_ticker_search_box".into()
    }

    pub fn view(&self, bounds: Size) -> Element<'_, Message> {
        if self.search_query.is_empty() && self.show_favorites {
            return self.watchlist_view(bounds.width);
        }
        self.market_list_view(bounds)
    }

    /// TradingView-style watchlist: favourites grouped by category, then an info card for the
    /// symbol on the chart.
    fn watchlist_view(&self, width: f32) -> Element<'_, Message> {
        // the change in price gets its own column when the list is wide enough for it
        let wide = width >= 330.0;
        use crate::screen::symbols::{Category, describe};
        let min_change = watch_threshold(&self.watch_min_change, f64::MIN);
        let max_change = watch_threshold(&self.watch_max_change, f64::MIN);
        let min_volume = watch_threshold(&self.watch_min_volume, 0.0);
        let lower = min_change.ok().flatten();
        let upper = max_change.ok().flatten();
        let volume = min_volume.ok().flatten();
        let rsi_filter = self.watch_rsi_filter != WatchRsi::Any;
        let filtering = lower.is_some() || upper.is_some() || volume.is_some() || rsi_filter;

        let header = row![
            text("Watchlist").size(14).style(style::text_color::title),
            Space::new().width(Length::Fill).height(Length::Shrink),
            button(text("+ Add symbol").size(12))
                .padding([4, 8])
                .style(|theme, status| style::button::transparent(theme, status, false))
                .on_press(Message::OpenSymbolSearch),
            button(text(if filtering { "Filter •" } else { "Filter" }).size(11))
                .padding([4, 5])
                .style(|theme, status| style::button::transparent(theme, status, false))
                .on_press(Message::ToggleWatchFilters),
            button(icon_text(Icon::Sort, 12))
                .padding([4, 6])
                .style(|theme, status| style::button::transparent(theme, status, false))
                .on_press(Message::ToggleFavorites),
        ]
        .spacing(4)
        .align_y(Alignment::Center);

        let columns = row![
            text("Symbol")
                .size(10.5)
                .style(style::text_color::muted)
                .width(Length::FillPortion(WATCH_COLS[0])),
            container(text("Last").size(10.5).style(style::text_color::muted))
                .width(Length::FillPortion(WATCH_COLS[1]))
                .align_x(Horizontal::Right),
            if wide {
                Element::from(
                    container(text("Chg").size(10.5).style(style::text_color::muted))
                        .width(Length::FillPortion(WATCH_COLS[2]))
                        .align_x(Horizontal::Right),
                )
            } else {
                Space::new()
                    .width(Length::Shrink)
                    .height(Length::Shrink)
                    .into()
            },
            container(text("Chg%").size(10.5).style(style::text_color::muted))
                .width(Length::FillPortion(WATCH_COLS[3]))
                .align_x(Horizontal::Right),
        ]
        .spacing(4)
        .padding(padding::left(8).right(16));

        let mut groups: Vec<(Category, Vec<&TickerRowData>)> = Vec::new();
        for row in self.ticker_rows.iter().filter(|row| row.is_favorited) {
            let change = f64::from(row.stats.daily_price_chg);
            let passes_rsi = match self.watch_rsi_filter {
                WatchRsi::Any => true,
                WatchRsi::Low => self
                    .watch_rsi
                    .get(&row.ticker)
                    .is_some_and(|&rsi| rsi <= 30.0),
                WatchRsi::High => self
                    .watch_rsi
                    .get(&row.ticker)
                    .is_some_and(|&rsi| rsi >= 70.0),
            };
            if lower.is_some_and(|minimum| change < minimum)
                || upper.is_some_and(|maximum| change > maximum)
                || volume.is_some_and(|minimum| row.stats.daily_volume.to_f64() < minimum)
                || !passes_rsi
            {
                continue;
            }
            let category = describe(&row.ticker).category;
            match groups.iter_mut().find(|(c, _)| *c == category) {
                Some((_, rows)) => rows.push(row),
                None => groups.push((category, vec![row])),
            }
        }
        groups.sort_by_key(|(c, _)| crate::screen::symbols::watchlist_rank(*c));
        // inside a group: the default list's order (most popular first), then the rest by volume
        let defaults = data::tickers_table::watchlist_defaults();
        for (_, rows) in &mut groups {
            rows.sort_by_key(|row| {
                defaults
                    .iter()
                    .position(|t| *t == row.ticker)
                    .unwrap_or(usize::MAX)
            });
        }

        let no_matches = groups.is_empty();
        let mut list = column![].spacing(0);
        let profile_frames = watchlist_frame_profiling();
        for (category, rows) in groups {
            let folded = !filtering && self.folded_groups.contains(&category);
            list = list.push(
                button(
                    row![
                        icon_text(
                            if folded {
                                Icon::ChevronRight
                            } else {
                                Icon::ChevronDown
                            },
                            9
                        )
                        .style(style::text_color::muted),
                        text(category.label().to_uppercase())
                            .size(10.5)
                            .style(style::text_color::muted),
                        text(format!("{}", rows.len()))
                            .size(9.5)
                            .style(style::text_color::muted),
                    ]
                    .spacing(5)
                    .align_y(Alignment::Center),
                )
                .width(Length::Fill)
                .padding(padding::top(8).left(4).bottom(2))
                .style(|theme, status| style::button::transparent(theme, status, false))
                .on_press(Message::ToggleWatchGroup(category)),
            );
            if folded {
                continue;
            }
            for row in rows {
                if let Some(display_data) = self.display_cache.get(&row.ticker) {
                    let widget = Self::watch_row(
                        row,
                        display_data,
                        self.active_ticker.get() == Some(row.ticker),
                        wide,
                    );
                    if profile_frames
                        && let Some(&(time, price)) = self.live_last.get(&row.ticker)
                        && row.stats.mark_price == price
                    {
                        let marker = iced::widget::canvas(WatchlistFrame {
                            ticker: row.ticker,
                            time,
                        })
                        .width(2)
                        .height(2);
                        list = list.push(iced::widget::stack![widget, marker]);
                    } else {
                        list = list.push(widget);
                    }
                }
            }
        }
        if self.favorited_tickers.is_empty() {
            list = list.push(
                text("Star symbols in the search to add them here.")
                    .size(12)
                    .style(style::text_color::muted),
            );
        } else if filtering && no_matches {
            list = list.push(text("No symbols match the filters.").size(12));
        }

        let list = scrollable::Scrollable::with_direction(
            list.padding(padding::right(8)),
            scrollable::Direction::Vertical(
                scrollable::Scrollbar::new().width(6).scroller_width(4),
            ),
        )
        .style(style::scroll_bar)
        .height(Length::Fill);

        let mut panel = column![header];
        if self.watch_filters_open {
            panel = panel.push(
                column![
                    text("24h filters").size(11),
                    row![
                        text_input("Min change %", &self.watch_min_change)
                            .on_input(Message::WatchMinChange)
                            .size(11),
                        text_input("Max change %", &self.watch_max_change)
                            .on_input(Message::WatchMaxChange)
                            .size(11),
                    ]
                    .spacing(4),
                    text_input("Minimum volume (quote units)", &self.watch_min_volume)
                        .on_input(Message::WatchMinVolume)
                        .size(11),
                    iced::widget::pick_list(
                        [WatchRsi::Any, WatchRsi::Low, WatchRsi::High],
                        Some(self.watch_rsi_filter),
                        Message::WatchRsi
                    )
                    .text_size(11)
                    .padding(4),
                    button("Clear")
                        .on_press(Message::ClearWatchFilters)
                        .padding([2, 6]),
                ]
                .spacing(4),
            );
            if min_change.is_err() || max_change.is_err() || min_volume.is_err() {
                panel =
                    panel.push(text("Enter a number and use zero or more for volume.").size(10));
            } else if lower.zip(upper).is_some_and(|(min, max)| min > max) {
                panel = panel.push(text("Minimum change must be at most the maximum.").size(10));
            }
            if rsi_filter {
                panel = panel.push(
                    text(if self.watch_rsi_pending {
                        "Reading saved H1 candles…".to_owned()
                    } else {
                        format!(
                            "Saved RSI available for {}/{} symbols",
                            self.watch_rsi.len(),
                            self.favorited_tickers.len()
                        )
                    })
                    .size(10),
                );
            }
        }
        panel
            .push(columns)
            .push(list)
            .push(self.info_card())
            .spacing(6)
            .padding(padding::right(4))
            .height(Length::Fill)
            .into()
    }

    /// Details of the chart's symbol: name, venue and contract, price, change, 24h volume and
    /// where its order-flow data comes from.
    fn info_card(&self) -> Element<'_, Message> {
        let Some(ticker) = self.active_ticker.get() else {
            return column![].into();
        };
        let info = crate::screen::symbols::describe(&ticker);
        let row = self.ticker_rows.iter().find(|row| row.ticker == ticker);
        let (price, change, volume) = row
            .map(|row| {
                (
                    self.display_cache
                        .get(&ticker)
                        .and_then(|d| d.mark_price_display.clone())
                        .unwrap_or_else(|| row.stats.mark_price.to_f64().to_string()),
                    f64::from(row.stats.daily_price_chg),
                    data::util::abbr_large_numbers(row.stats.daily_volume.to_f64()),
                )
            })
            .unwrap_or_else(|| ("-".to_owned(), 0.0, "-".to_owned()));
        // a perpetual's funding (the CFD shows its Binance XAUUSDT's: who pays to hold it)
        let funding_symbol = if exchange::adapter::convert_us100::is_convert(&ticker) {
            Some("QQQUSDT".to_string())
        } else if exchange::adapter::convert::is_convert(&ticker) {
            Some("XAUUSDT".to_string())
        } else {
            (ticker.exchange == Exchange::BinanceLinear).then(|| ticker.to_string())
        };
        let funding_rows: Element<'_, Message> = match funding_symbol
            .as_ref()
            .and_then(|symbol| Some((symbol, self.funding.get(symbol)?)))
        {
            Some((symbol, f)) => {
                let (rate, basis) = funding_lines(f, exchange::clock::now_ms());
                let label = if exchange::adapter::convert::is_convert(&ticker) {
                    format!("{symbol} funding")
                } else {
                    "Funding".to_string()
                };
                let sign_color = move |positive: bool| {
                    move |theme: &Theme| {
                        let palette = theme.extended_palette();
                        iced::widget::text::Style {
                            color: Some(if positive {
                                palette.success.base.color
                            } else {
                                palette.danger.base.color
                            }),
                        }
                    }
                };
                let rate_positive = f.rate >= 0.0;
                let basis_positive = f.mark >= f.index;
                iced::widget::tooltip(
                    column![
                        row![
                            text(label).size(11).style(style::text_color::muted),
                            Space::new().width(Length::Fill).height(Length::Shrink),
                            text(rate)
                                .size(12)
                                .font(style::UI_SEMIBOLD)
                                .style(sign_color(rate_positive)),
                        ],
                        row![
                            text("Basis (mark vs index)")
                                .size(11)
                                .style(style::text_color::muted),
                            Space::new().width(Length::Fill).height(Length::Shrink),
                            text(basis)
                                .size(12)
                                .font(style::UI_SEMIBOLD)
                                .style(sign_color(basis_positive)),
                        ],
                    ]
                    .spacing(5),
                    container(
                        text("Funding is paid every 8 hours between long and short holders of the perpetual. Positive: longs pay shorts (more traders are long). Negative: shorts pay longs. Basis: the perpetual's mark price against the spot index; positive = trading above spot.")
                            .size(11.5)
                            .width(280),
                    )
                    .padding([4, 8])
                    .style(style::tooltip),
                    iced::widget::tooltip::Position::Top,
                )
                .into()
            }
            None => column![].into(),
        };
        let negative = change < 0.0;
        let price_now = row.map_or(0.0, |r| r.stats.mark_price.to_f64());
        let change_abs = if price_now > 0.0 {
            price_now - price_now / (1.0 + change / 100.0)
        } else {
            0.0
        };
        let quote = quote_currency(&info.symbol);
        let closed = exchange::adapter::convert::is_convert(&ticker)
            && exchange::adapter::convert::cfd_closed(exchange::clock::now_ms());
        let change_color = move |theme: &Theme| {
            let palette = theme.extended_palette();
            iced::widget::text::Style {
                color: Some(if negative {
                    palette.danger.base.color
                } else {
                    palette.success.base.color
                }),
            }
        };

        let card = column![
            row![
                symbol_badge(&info.symbol, 26.0),
                column![
                    text(info.symbol.clone()).size(15).font(style::UI_BOLD),
                    row![
                        icon_text(style::venue_icon(ticker.exchange.venue()), 10)
                            .style(style::text_color::muted),
                        text(format!("{} · {}", info.description, info.venue))
                            .size(11)
                            .style(style::text_color::muted),
                    ]
                    .spacing(4)
                    .align_y(Alignment::Center),
                ]
                .spacing(1),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
            text(format!("{} · {}", info.category.short(), info.contract))
                .size(11)
                .style(style::text_color::muted),
            row![
                text(price).size(26).font(style::UI_BOLD),
                text(quote).size(11).style(style::text_color::muted),
            ]
            .spacing(5)
            .align_y(Alignment::End),
            row![
                text(signed_amount(change_abs))
                    .size(13)
                    .font(style::UI_SEMIBOLD)
                    .style(change_color),
                text(format!("{change:+.2}%"))
                    .size(13)
                    .font(style::UI_SEMIBOLD)
                    .style(change_color),
                text("24h").size(11).style(style::text_color::muted),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
            row![
                text("●").size(10).style(move |theme: &Theme| {
                    let palette = theme.extended_palette();
                    iced::widget::text::Style {
                        color: Some(if closed {
                            palette.background.strong.color
                        } else {
                            palette.success.base.color
                        }),
                    }
                }),
                text(if closed {
                    "Market closed"
                } else {
                    "Market open"
                })
                .size(11.5)
                .style(move |theme: &Theme| {
                    let palette = theme.extended_palette();
                    iced::widget::text::Style {
                        color: Some(if closed {
                            palette.background.strong.text
                        } else {
                            palette.success.base.color
                        }),
                    }
                }),
            ]
            .spacing(5)
            .align_y(Alignment::Center),
            iced::widget::rule::horizontal(1).style(style::split_ruler),
            row![
                text("Volume 24h").size(11).style(style::text_color::muted),
                Space::new().width(Length::Fill).height(Length::Shrink),
                text(format!("${volume}")).size(12).font(style::UI_SEMIBOLD),
            ],
            funding_rows,
            text(info.data_note)
                .size(10.5)
                .style(style::text_color::muted),
        ]
        .spacing(5);

        container(card)
            .padding(10)
            .width(Length::Fill)
            .style(style::context_menu)
            .into()
    }

    fn market_list_view(&self, bounds: Size) -> Element<'_, Message> {
        let (fav_rows, rest_rows) = self.filtered_rows(&self.search_query, None);
        let fav_n = fav_rows.len();
        let rest_n = rest_rows.len();
        let has_any_favorites = !self.favorited_tickers.is_empty();

        let top_bar = self.top_bar();
        let sort_and_filter = self.sort_and_filter_col(fav_n, rest_n);

        let sep_block_height = self.separator_height(fav_n);
        let header_offset = self.header_offset();

        let virtual_list_cfg = VirtualListConfig {
            row_height: TICKER_CARD_HEIGHT,
            header_offset,
            overscan: OVERSCAN_BUFFER as usize,
            gap: if self.show_favorites {
                Some((fav_n, sep_block_height))
            } else {
                None
            },
        };
        let total_rows = fav_n + rest_n;
        let win = virtual_list_cfg.window(self.scroll_offset.y, bounds.height, total_rows);

        let list = self.virtual_list(
            &virtual_list_cfg,
            win,
            &fav_rows,
            &rest_rows,
            sep_block_height,
            has_any_favorites,
        );

        let mut content = column![top_bar]
            .spacing(8)
            .padding(padding::right(8))
            .width(Length::Fill);

        if self.show_sort_options {
            content = content.push(sort_and_filter);
        }
        content = content.push(list);

        scrollable::Scrollable::with_direction(
            content,
            scrollable::Direction::Vertical(
                scrollable::Scrollbar::new().width(8).scroller_width(6),
            ),
        )
        .on_scroll(Message::Scrolled)
        .style(style::scroll_bar)
        .into()
    }

    fn virtual_list<'a>(
        &'a self,
        vcfg: &VirtualListConfig,
        win: VirtualWindow,
        fav_rows: &[&'a TickerRowData],
        rest_rows: &[&'a TickerRowData],
        sep_block_height: f32,
        has_any_favorites: bool,
    ) -> Element<'a, Message> {
        let fav_n = fav_rows.len();

        let top_space = Space::new()
            .width(Length::Shrink)
            .height(Length::Fixed(win.top_space));
        let bottom_space = Space::new()
            .width(Length::Shrink)
            .height(Length::Fixed(win.bottom_space));

        let mut cards = column![top_space].spacing(4);

        for idx in win.first..win.last {
            match vcfg.virtual_to_item(idx) {
                VirtualItemIndex::Gap => {
                    cards = cards.push(Self::favorites_block_separator(
                        fav_n,
                        sep_block_height,
                        has_any_favorites,
                    ));
                }
                VirtualItemIndex::Row(data_idx) => {
                    let row_ref = if data_idx < fav_n {
                        fav_rows[data_idx]
                    } else {
                        rest_rows[data_idx - fav_n]
                    };
                    if let Some(display_data) = self.display_cache.get(&row_ref.ticker) {
                        cards = cards.push(self.ticker_card_container(
                            row_ref.exchange,
                            &row_ref.ticker,
                            display_data,
                            row_ref.is_favorited,
                        ));
                    }
                }
            }
        }

        cards = cards.push(bottom_space);
        cards.into()
    }

    fn market_filter_btn<'a>(&'a self, label: &'a str, market: MarketKind) -> Button<'a, Message> {
        let selected = self.selected_markets.contains(&market);

        button(text(label).align_x(Alignment::Center))
            .on_press(Message::ToggleMarketFilter(market))
            .style(move |theme, status| style::button::transparent(theme, status, selected))
    }

    fn exchange_filter_btn<'a>(&'a self, venue: Venue) -> Element<'a, Message> {
        let unavailable = self.unavailable_exchanges.contains(&venue);
        let selected = self.selected_exchanges.contains(&venue);
        let stats_loading = self.stats_fetch_state.is_in_flight(venue);
        let metadata_loading = self.metadata.is_in_flight(venue);

        let mut content = row![
            icon_text(style::venue_icon(venue), 12).align_x(Alignment::Center),
            text(venue.to_string()),
        ]
        .spacing(4)
        .width(Length::Fill)
        .align_y(Vertical::Center);

        if metadata_loading {
            content = content.push(text(self.metadata_fetch_state.loading_dots()));
        } else if stats_loading {
            content = content.push(text(self.stats_fetch_state.loading_dots()));
        } else if unavailable {
            let unavailable_mark = text("!").style(move |theme: &Theme| {
                let palette = theme.extended_palette();
                iced::widget::text::Style {
                    color: Some(palette.danger.base.color),
                }
            });
            content = content.push(unavailable_mark);
        }

        if selected && !unavailable {
            content = content
                .push(space::horizontal())
                .push(container(icon_text(Icon::Checkmark, 12)));
        }

        let btn = button(content)
            .style(move |theme, status| style::button::modifier(theme, status, selected))
            .width(Length::Fill);

        let btn = if unavailable {
            btn
        } else {
            btn.on_press(Message::ToggleExchangeFilter(venue))
        };

        let btn_with_tooltip = tooltip_with_delay(
            btn,
            if unavailable {
                Some(EXCHANGE_UNAVAILABLE_TOOLTIP)
            } else {
                None
            },
            iced::widget::tooltip::Position::Top,
            Duration::from_millis(250),
        );

        let row_content: Element<'a, Message> = if unavailable {
            let retry_btn = button(text("Retry"))
                .style(move |theme, status| style::button::bordered_toggle(theme, status, false));

            let retry_btn = if metadata_loading {
                retry_btn
            } else {
                retry_btn.on_press(Message::RetryMetadataFetch(venue))
            };

            let controls = row![retry_btn]
                .spacing(2)
                .align_y(Vertical::Center)
                .width(Length::Shrink);

            row![container(btn_with_tooltip).width(Length::Fill), controls]
                .spacing(4)
                .align_y(Vertical::Center)
                .into()
        } else {
            btn_with_tooltip
        };

        container(row_content)
            .padding(2)
            .style(style::dragger_row_container)
            .into()
    }

    fn separator_height(&self, fav_n: usize) -> f32 {
        if self.show_favorites {
            FAVORITES_SEPARATOR_HEIGHT
                + if fav_n == 0 {
                    FAVORITES_EMPTY_HINT_HEIGHT
                } else {
                    0.0
                }
        } else {
            0.0
        }
    }

    fn favorites_block_separator<'a>(
        fav_n: usize,
        sep_block_height: f32,
        has_any_favorites: bool,
    ) -> Element<'a, Message> {
        let col = if fav_n == 0 {
            let hint = if has_any_favorites {
                "No favorited tickers match filters"
            } else {
                "Favorited tickers will appear here"
            };
            column![
                text(hint).size(crate::style::text_size::SMALL),
                rule::horizontal(2.0).style(style::split_ruler),
            ]
            .spacing(8)
            .align_x(Horizontal::Center)
            .width(Length::Fill)
        } else {
            column![rule::horizontal(2.0).style(style::split_ruler),]
                .align_x(Horizontal::Center)
                .spacing(16)
                .width(Length::Fill)
        };

        container(col)
            .width(Length::Fill)
            .height(Length::Fixed(sep_block_height))
            .padding(padding::top(if fav_n == 0 { 12 } else { 4 }))
            .into()
    }

    fn sort_and_filter_col(&self, fav_n: usize, rest_n: usize) -> Element<'_, Message> {
        let volume_sort_button = self.sort_btn("Volume", SortOptions::VolumeAsc);
        let volume_sort = volume_sort_button.style(move |theme, status| {
            style::button::transparent(
                theme,
                status,
                matches!(
                    self.selected_sort_option,
                    SortOptions::VolumeAsc | SortOptions::VolumeDesc
                ),
            )
        });

        let change_sort_button = self.sort_btn("Change", SortOptions::ChangeAsc);
        let daily_change = change_sort_button.style(move |theme, status| {
            style::button::transparent(
                theme,
                status,
                matches!(
                    self.selected_sort_option,
                    SortOptions::ChangeAsc | SortOptions::ChangeDesc
                ),
            )
        });

        let spot_market_button = self.market_filter_btn("Spot", MarketKind::Spot);
        let linear_markets_btn = self.market_filter_btn("Linear", MarketKind::LinearPerps);
        let inverse_markets_btn = self.market_filter_btn("Inverse", MarketKind::InversePerps);

        let exchange_filters = {
            let mut col = column![];
            for venue in Venue::ALL {
                col = col.push(self.exchange_filter_btn(venue));
            }
            col.spacing(4)
        };

        let total = rest_n + fav_n;

        column![
            rule::horizontal(2.0).style(style::split_ruler),
            row![
                Space::new()
                    .width(Length::FillPortion(2))
                    .height(Length::Shrink),
                volume_sort,
                Space::new()
                    .width(Length::FillPortion(1))
                    .height(Length::Shrink),
                daily_change,
                Space::new()
                    .width(Length::FillPortion(2))
                    .height(Length::Shrink),
            ]
            .spacing(4),
            rule::horizontal(1.0).style(style::split_ruler),
            row![
                spot_market_button.width(Length::Fill),
                linear_markets_btn.width(Length::Fill),
                inverse_markets_btn.width(Length::Fill),
            ]
            .spacing(4),
            rule::horizontal(1.0).style(style::split_ruler),
            exchange_filters,
            rule::horizontal(1.0).style(style::split_ruler),
            text(if total == 0 {
                "No tickers match filters".to_string()
            } else {
                let ticker_str = if total == 1 { "ticker" } else { "tickers" };
                let exchanges = self.selected_exchanges.len();
                let exchange_str = if exchanges == 1 {
                    "exchange"
                } else {
                    "exchanges"
                };
                format!(
                    "Showing {} {} from {} {}",
                    total, ticker_str, exchanges, exchange_str
                )
            })
            .align_x(Alignment::Center),
            rule::horizontal(2.0).style(style::split_ruler),
        ]
        .align_x(Alignment::Center)
        .spacing(8)
        .into()
    }

    fn sort_btn<'a>(
        &'a self,
        label: &'a str,
        sort_option: SortOptions,
    ) -> Button<'a, Message, Theme, Renderer> {
        let (asc_variant, desc_variant) = match sort_option {
            SortOptions::VolumeAsc => (SortOptions::VolumeAsc, SortOptions::VolumeDesc),
            SortOptions::ChangeAsc => (SortOptions::ChangeAsc, SortOptions::ChangeDesc),
            _ => (sort_option, sort_option), // fallback
        };

        button(
            row![
                text(label),
                icon_text(
                    if self.selected_sort_option == desc_variant {
                        Icon::SortDesc
                    } else {
                        Icon::SortAsc
                    },
                    14
                )
            ]
            .spacing(4)
            .align_y(Vertical::Center),
        )
        .on_press(Message::ChangeSortOption(asc_variant))
    }

    fn header_offset(&self) -> f32 {
        TOP_BAR_HEIGHT
            + if self.show_sort_options {
                SORT_AND_FILTER_HEIGHT
            } else {
                0.0
            }
    }

    fn top_bar(&self) -> Element<'_, Message> {
        row![
            text_input("Search for a ticker...", &self.search_query)
                .style(|theme, status| style::validated_text_input(theme, status, true))
                .on_input(Message::UpdateSearchQuery)
                .id("full_ticker_search_box")
                .align_x(Horizontal::Left)
                .padding(6),
            button(
                icon_text(Icon::Sort, 14)
                    .align_x(Horizontal::Center)
                    .align_y(Vertical::Center)
            )
            .height(28)
            .width(28)
            .on_press(Message::ShowSortingOptions)
            .style(move |theme, status| style::button::transparent(
                theme,
                status,
                self.show_sort_options
            )),
            button(
                icon_text(Icon::StarFilled, 12)
                    .align_x(Horizontal::Center)
                    .align_y(Vertical::Center)
            )
            .width(28)
            .height(28)
            .on_press(Message::ToggleFavorites)
            .style(move |theme, status| {
                style::button::transparent(theme, status, self.show_favorites)
            })
        ]
        .align_y(Vertical::Center)
        .spacing(4)
        .into()
    }

    fn filtered_rows<'a>(
        &'a self,
        search_upper: &str,
        excluded: Option<&FxHashSet<Ticker>>,
    ) -> (Vec<&'a TickerRowData>, Vec<&'a TickerRowData>) {
        let matches_market =
            |row: &TickerRowData| self.selected_markets.contains(&row.ticker.market_type());
        let matches_exchange =
            |row: &TickerRowData| self.selected_exchanges.contains(&row.exchange.venue());

        // Collect fav_rows with search ranks
        let mut fav_rows: Vec<_> = if self.show_favorites {
            self.ticker_rows
                .iter()
                .filter(|row| {
                    row.is_favorited
                        && !excluded.is_some_and(|ex| ex.contains(&row.ticker))
                        && matches_market(row)
                        && matches_exchange(row)
                })
                .filter_map(|row| {
                    calc_search_rank(&row.ticker, search_upper).map(|rank| (row, rank))
                })
                .collect()
        } else {
            Vec::new()
        };

        // Sort by (match bucket/pos), then selected sort, then length as last resort
        fav_rows.sort_by(|(a, ra), (b, rb)| {
            (ra.bucket, ra.pos)
                .cmp(&(rb.bucket, rb.pos))
                .then_with(|| compare_ticker_rows_by_sort(a, b, self.selected_sort_option))
                .then_with(|| ra.len.cmp(&rb.len))
        });
        let fav_rows: Vec<&TickerRowData> = fav_rows.into_iter().map(|(row, _)| row).collect();

        // Collect rest_rows with search ranks
        let mut rest_rows: Vec<_> = self
            .ticker_rows
            .iter()
            .filter(|row| {
                (!self.show_favorites || !row.is_favorited)
                    && !excluded.is_some_and(|ex| ex.contains(&row.ticker))
                    && matches_market(row)
                    && matches_exchange(row)
            })
            .filter_map(|row| calc_search_rank(&row.ticker, search_upper).map(|rank| (row, rank)))
            .collect();

        // Sort by (match bucket/pos), then selected sort, then length as last resort
        rest_rows.sort_by(|(a, ra), (b, rb)| {
            (ra.bucket, ra.pos)
                .cmp(&(rb.bucket, rb.pos))
                .then_with(|| compare_ticker_rows_by_sort(a, b, self.selected_sort_option))
                .then_with(|| ra.len.cmp(&rb.len))
        });
        let rest_rows: Vec<&TickerRowData> = rest_rows.into_iter().map(|(row, _)| row).collect();

        (fav_rows, rest_rows)
    }

    fn ticker_card_container<'a>(
        &self,
        exchange: Exchange,
        ticker: &'a Ticker,
        display_data: &'a TickerDisplayData,
        is_fav: bool,
    ) -> Element<'a, Message> {
        if let Some(selected_ticker) = &self.expand_ticker_card {
            let selected_exchange = selected_ticker.exchange;
            if ticker == selected_ticker && exchange == selected_exchange {
                container(Self::expanded_ticker_card(ticker, display_data, is_fav))
                    .style(style::ticker_card)
                    .into()
            } else {
                Self::ticker_card(
                    ticker,
                    display_data,
                    self.active_ticker.get() == Some(*ticker),
                )
            }
        } else {
            Self::ticker_card(
                ticker,
                display_data,
                self.active_ticker.get() == Some(*ticker),
            )
        }
    }

    /// One watchlist row, TradingView style: a coloured symbol badge, the symbol, the last price
    /// (green / red as it ticks up / down), the day's change and change %; no boxes, the
    /// chart's own symbol highlighted.
    fn watch_row<'a>(
        row: &TickerRowData,
        display_data: &'a TickerDisplayData,
        active: bool,
        wide: bool,
    ) -> Element<'a, Message> {
        let ticker = row.ticker;
        let label = crate::screen::symbols::watchlist_label(&ticker).unwrap_or_else(|| {
            format!(
                "{}{}",
                display_data.display_ticker,
                data::tickers_table::ticker_suffix(&ticker)
            )
        });
        let tick = display_data.price_change;
        let price = display_data
            .mark_price_display
            .clone()
            .unwrap_or_else(|| "-".to_owned());
        let pct = row.stats.daily_price_chg;
        let last = row.stats.mark_price.to_f64();
        let change_abs = if last > 0.0 {
            last - last / (1.0 + f64::from(pct) / 100.0)
        } else {
            0.0
        };
        let sign_color = move |theme: &Theme| {
            let palette = theme.extended_palette();
            iced::widget::text::Style {
                color: Some(if pct < 0.0 {
                    palette.danger.base.color
                } else {
                    palette.success.base.color
                }),
            }
        };
        let badge = symbol_badge(&label, 18.0);
        let content = row![
            container(
                row![
                    badge,
                    text(label)
                        .size(12.5)
                        .font(if active {
                            style::UI_SEMIBOLD
                        } else {
                            style::UI
                        })
                        .wrapping(iced::widget::text::Wrapping::None),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            // a long name is cut at its column, never drawn over the price
            .clip(true)
            .width(Length::FillPortion(WATCH_COLS[0])),
            container(text(price).size(12.5).style(move |theme: &Theme| {
                let palette = theme.extended_palette();
                iced::widget::text::Style {
                    color: Some(match tick {
                        Some(PriceChange::Increased) => palette.success.base.color,
                        Some(PriceChange::Decreased) => palette.danger.base.color,
                        None => palette.background.base.text,
                    }),
                }
            }))
            .width(Length::FillPortion(WATCH_COLS[1]))
            .align_x(Horizontal::Right),
            if wide {
                Element::from(
                    container(text(signed_amount(change_abs)).size(11).style(sign_color))
                        .width(Length::FillPortion(WATCH_COLS[2]))
                        .align_x(Horizontal::Right),
                )
            } else {
                Space::new()
                    .width(Length::Shrink)
                    .height(Length::Shrink)
                    .into()
            },
            container(text(format!("{pct:+.2}%")).size(11.5).style(sign_color))
                .width(Length::FillPortion(WATCH_COLS[3]))
                .align_x(Horizontal::Right),
        ]
        .spacing(4)
        .padding(padding::left(6).right(8))
        .align_y(Alignment::Center)
        .height(Length::Fill);

        container(
            button(content)
                .padding(0)
                .height(Length::Fill)
                .width(Length::Fill)
                .style(move |theme: &Theme, status| {
                    let palette = theme.extended_palette();
                    let background = match (active, status) {
                        (true, _) => Some(
                            iced::Color {
                                a: 0.14,
                                ..palette.primary.base.color
                            }
                            .into(),
                        ),
                        (
                            false,
                            iced::widget::button::Status::Hovered
                            | iced::widget::button::Status::Pressed,
                        ) => Some(palette.background.weak.color.into()),
                        _ => None,
                    };
                    iced::widget::button::Style {
                        background,
                        text_color: palette.background.base.text,
                        border: iced::Border {
                            radius: 3.0.into(),
                            width: 0.0,
                            color: iced::Color::TRANSPARENT,
                        },
                        ..Default::default()
                    }
                })
                .on_press(Message::TickerSelected(ticker, None)),
        )
        .height(Length::Fixed(28.0))
        .into()
    }

    fn ticker_card<'a>(
        ticker: &Ticker,
        display_data: &'a TickerDisplayData,
        active: bool,
    ) -> Element<'a, Message> {
        let color_column = container(column![])
            .height(Length::Fill)
            .width(Length::Fixed(2.0))
            .style(move |theme| style::ticker_card_bar(theme, display_data.card_color_alpha));

        let price_display =
            if let Some(unchanged_part) = display_data.price_unchanged_part.as_deref() {
                let changed_part = display_data
                    .price_changed_part
                    .as_deref()
                    .unwrap_or_default();
                if changed_part.is_empty() {
                    row![text(unchanged_part)]
                } else {
                    row![
                        text(unchanged_part),
                        text(changed_part).style(move |theme: &Theme| {
                            let palette = theme.extended_palette();
                            iced::widget::text::Style {
                                color: Some(match display_data.price_change.as_ref() {
                                    Some(PriceChange::Increased) => palette.success.base.color,
                                    Some(PriceChange::Decreased) => palette.danger.base.color,
                                    _ => palette.background.base.text,
                                }),
                            }
                        })
                    ]
                }
            } else {
                row![text("-")]
            };

        let icon = icon_text(style::venue_icon(ticker.exchange.venue()), 12);
        let display_ticker = if let Some(label) = crate::screen::symbols::watchlist_label(ticker) {
            label
        } else {
            if display_data.display_ticker.chars().count() >= 11 {
                let truncated: String = display_data.display_ticker.chars().take(9).collect();
                format!("{}...", truncated)
            } else {
                format!(
                    "{}{}",
                    display_data.display_ticker,
                    data::tickers_table::ticker_suffix(&ticker)
                )
            }
        };

        // TradingView-style watchlist row: symbol · last · change %, one line; a click loads the
        // symbol into the chart (the details card moved to the star / info area).
        let change_color = display_data.daily_change_pct.starts_with('-');
        container(
            button(
                row![
                    color_column,
                    row![
                        icon,
                        text(display_ticker)
                            .size(12.5)
                            .font(if active {
                                style::UI_SEMIBOLD
                            } else {
                                style::UI
                            })
                            .wrapping(iced::widget::text::Wrapping::None)
                    ]
                    .spacing(4)
                    .width(Length::FillPortion(5))
                    .align_y(alignment::Vertical::Center),
                    container(price_display.spacing(0))
                        .width(Length::FillPortion(4))
                        .align_x(Horizontal::Right),
                    container(text(&display_data.daily_change_pct).size(12).style(
                        move |theme: &Theme| {
                            let palette = theme.extended_palette();
                            iced::widget::text::Style {
                                color: Some(if change_color {
                                    palette.danger.base.color
                                } else {
                                    palette.success.base.color
                                }),
                            }
                        }
                    ))
                    .width(Length::FillPortion(3))
                    .align_x(Horizontal::Right),
                ]
                .spacing(6)
                .padding(padding::right(8))
                .align_y(Alignment::Center),
            )
            .padding(0)
            // the chart's own symbol stands out in the list
            .style(move |theme: &Theme, status| {
                let mut look = style::button::ticker_card(theme, status);
                if active {
                    let accent = theme.extended_palette().primary.base.color;
                    look.background = Some(iced::Color { a: 0.16, ..accent }.into());
                    look.border = iced::Border {
                        color: iced::Color { a: 0.7, ..accent },
                        width: 1.0,
                        radius: 4.0.into(),
                    };
                }
                look
            })
            .on_press(Message::TickerSelected(*ticker, None)),
        )
        .height(Length::Fixed(30.0))
        .into()
    }

    fn expanded_ticker_card<'a>(
        ticker: &Ticker,
        display_data: &'a TickerDisplayData,
        is_fav: bool,
    ) -> Element<'a, Message> {
        let (ticker_str, market) = ticker.display_symbol_and_type();
        let exchange_icon = style::venue_icon(ticker.exchange.venue());

        let init_content_btn = |content: ContentKind, ticker: Ticker, width: f32| {
            let label = content.to_string();
            button(text(label).align_x(Horizontal::Center))
                .on_press(Message::TickerSelected(ticker, Some(content)))
                .width(Length::Fixed(width))
        };

        column![
            row![
                button(icon_text(Icon::Return, 11))
                    .on_press(Message::ExpandTickerCard(None))
                    .style(move |theme, status| style::button::transparent(theme, status, false)),
                button(if is_fav {
                    icon_text(Icon::StarFilled, 11)
                } else {
                    icon_text(Icon::Star, 11)
                })
                .on_press(Message::FavoriteTicker(*ticker))
                .style(move |theme, status| { style::button::transparent(theme, status, false) }),
            ]
            .spacing(2),
            row![
                icon_text(exchange_icon, 12),
                text(
                    ticker_str
                        + " "
                        + &market.to_string()
                        + match market {
                            MarketKind::Spot => "",
                            MarketKind::LinearPerps | MarketKind::InversePerps => " Perp",
                        }
                ),
            ]
            .spacing(2),
            container(
                column![
                    row![
                        text("Last Updated Price: ").size(crate::style::text_size::SMALL),
                        Space::new().width(Length::Fill).height(Length::Shrink),
                        text(display_data.mark_price_display.as_deref().unwrap_or("-"))
                    ],
                    row![
                        text("Daily Change: ").size(crate::style::text_size::SMALL),
                        Space::new().width(Length::Fill).height(Length::Shrink),
                        text(&display_data.daily_change_pct),
                    ],
                    row![
                        text("Daily Volume: ").size(crate::style::text_size::SMALL),
                        Space::new().width(Length::Fill).height(Length::Shrink),
                        text(&display_data.volume_display),
                    ],
                ]
                .spacing(2)
            )
            .style(|theme: &Theme| {
                let palette = theme.extended_palette();
                iced::widget::container::Style {
                    text_color: Some(palette.background.base.text.scale_alpha(0.9)),
                    ..Default::default()
                }
            }),
            column![
                init_content_btn(ContentKind::ShaderHeatmap, *ticker, 180.0),
                init_content_btn(ContentKind::CandlestickChart, *ticker, 180.0),
                init_content_btn(ContentKind::TimeAndSales, *ticker, 160.0),
                init_content_btn(ContentKind::Ladder, *ticker, 160.0),
            ]
            .width(Length::Fill)
            .spacing(2)
        ]
        .padding(padding::top(8).right(16).left(16).bottom(16))
        .spacing(12)
        .into()
    }
}

fn watchlist_frame_profiling() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("VAYNEX_PROFILE_WATCHLIST_FRAME").is_some())
}

struct WatchlistFrame {
    ticker: Ticker,
    time: exchange::UnixMs,
}

impl iced::widget::canvas::Program<Message> for WatchlistFrame {
    type State = std::cell::Cell<Option<(Ticker, exchange::UnixMs)>>;

    fn draw(
        &self,
        state: &Self::State,
        _renderer: &Renderer,
        _theme: &Theme,
        _bounds: iced::Rectangle,
        _cursor: iced::mouse::Cursor,
    ) -> Vec<iced::widget::canvas::Geometry> {
        let sample = Some((self.ticker, self.time));
        if state.replace(sample) != sample {
            let now = exchange::UnixMs::now().as_u64();
            log::info!(
                "perf: Watchlist {} Last drawn in {} ms",
                self.ticker,
                now.saturating_sub(self.time.as_u64())
            );
        }
        Vec::new()
    }
}

impl TickersTable {
    /// Compact table view with a denser layout and no sorting/filtering options.
    ///
    /// Sorting and filtering is still applied based on the main table's settings.
    /// Includes a separate section at the top for tickers used in the pane.
    pub fn view_compact_with<'a, M, FSelect, FSearch, FScroll>(
        &'a self,
        bounds: Size,
        search_query: &'a str,
        search_box_id: &'a iced::widget::Id,
        scroll_offset: AbsoluteOffset,
        on_select: FSelect,
        on_search: FSearch,
        on_scroll: FScroll,
        selected_tickers: Option<impl Iterator<Item = TickerInfo> + Clone>,
        base_ticker: Option<TickerInfo>,
    ) -> Element<'a, M>
    where
        M: 'a + Clone,
        FSelect: 'static + Copy + Fn(RowSelection) -> M,
        FSearch: 'static + Copy + Fn(String) -> M,
        FScroll: 'static + Copy + Fn(scrollable::Viewport) -> M,
    {
        let injected_q = search_query.to_uppercase();

        let selection_enabled = selected_tickers.is_some();

        let mut selected_set: FxHashSet<Ticker> = selected_tickers
            .clone()
            .map(|tickers| tickers.map(|info| info.ticker).collect())
            .unwrap_or_default();
        if let Some(bt) = base_ticker {
            selected_set.insert(bt.ticker);
        }

        let (fav_rows, rest_rows) = self.filtered_rows_compact(&injected_q, &selected_set);

        let base_ticker_id = base_ticker.map(|bt| bt.ticker);
        let selected_count = selected_tickers.clone().map_or(0, |tickers| {
            tickers
                .filter(|info| Some(info.ticker) != base_ticker_id)
                .count()
        }) + usize::from(base_ticker_id.is_some());

        let virtual_list = VirtualListConfig {
            row_height: COMPACT_ROW_HEIGHT,
            header_offset: self.header_offset_compact(selected_count),
            overscan: OVERSCAN_BUFFER as usize,
            gap: None,
        };
        let total_n = fav_rows.len() + rest_rows.len();
        let win = virtual_list.window(scroll_offset.y, bounds.height, total_n);

        let top_bar = self.compact_top_bar(search_query, search_box_id, on_search);
        let selected_section =
            self.compact_selected_section(base_ticker, selected_tickers, on_select, selected_count);

        let list = self.compact_virtual_list(
            &virtual_list,
            win,
            &fav_rows,
            &rest_rows,
            on_select,
            selection_enabled,
        );

        let mut content = column![top_bar]
            .spacing(8)
            .padding(padding::right(8))
            .width(Length::Fill);
        if let Some(sel) = selected_section {
            content = content
                .push(sel)
                .push(rule::horizontal(1.0).style(style::split_ruler));
        }
        content = content.push(list);

        scrollable::Scrollable::with_direction(
            content,
            scrollable::Direction::Vertical(
                scrollable::Scrollbar::new().width(8).scroller_width(6),
            ),
        )
        .on_scroll(on_scroll)
        .style(style::scroll_bar)
        .into()
    }

    fn compact_virtual_list<'a, M, FSelect>(
        &'a self,
        vcfg: &VirtualListConfig,
        win: VirtualWindow,
        fav_rows: &[&'a TickerRowData],
        rest_rows: &[&'a TickerRowData],
        on_select: FSelect,
        selection_enabled: bool,
    ) -> Element<'a, M>
    where
        M: 'a + Clone,
        FSelect: 'static + Copy + Fn(RowSelection) -> M,
    {
        let top_space = Space::new()
            .width(Length::Shrink)
            .height(Length::Fixed(win.top_space));
        let bottom_space = Space::new()
            .width(Length::Shrink)
            .height(Length::Fixed(win.bottom_space));

        let mut list = column![top_space].spacing(2);
        for idx in win.first..win.last {
            let VirtualItemIndex::Row(data_idx) = vcfg.virtual_to_item(idx) else {
                continue;
            };
            let row_ref = if data_idx < fav_rows.len() {
                fav_rows[data_idx]
            } else {
                rest_rows[data_idx - fav_rows.len()]
            };

            let label = self.label_with_suffix(row_ref.ticker);
            let info_opt: Option<TickerInfo> = self
                .metadata
                .tickers()
                .get(&row_ref.ticker)
                .cloned()
                .flatten();

            let (left_action, right_action) = if selection_enabled {
                (
                    info_opt.map(RowSelection::Switch),
                    Some(("+ Compare", info_opt.map(RowSelection::Add))),
                )
            } else {
                (info_opt.map(RowSelection::Switch), None)
            };

            let row_el = Self::mini_ticker_card(
                row_ref.ticker,
                label,
                left_action,
                right_action,
                None,
                on_select,
            );

            list = list.push(row_el);
        }
        list = list.push(bottom_space);

        list.into()
    }

    fn compact_top_bar<'a, M, FSearch>(
        &'a self,
        search_query: &'a str,
        search_box_id: &'a iced::widget::Id,
        on_search: FSearch,
    ) -> Element<'a, M>
    where
        M: 'a + Clone,
        FSearch: 'static + Copy + Fn(String) -> M,
    {
        row![
            text_input("Search for a ticker...", search_query)
                .style(|theme, status| crate::style::validated_text_input(theme, status, true))
                .on_input(on_search)
                .id(search_box_id.clone())
                .align_x(Alignment::Start)
                .padding(6),
        ]
        .align_y(Alignment::Center)
        .spacing(4)
        .into()
    }

    fn compact_selected_section<'a, M, FSelect>(
        &'a self,
        base_ticker: Option<TickerInfo>,
        selected_tickers: Option<impl Iterator<Item = TickerInfo>>,
        on_select: FSelect,
        selected_count: usize,
    ) -> Option<Element<'a, M>>
    where
        M: 'a + Clone,
        FSelect: 'static + Copy + Fn(RowSelection) -> M,
    {
        let base_ticker_id = base_ticker.map(|bt| bt.ticker);
        if selected_count == 0 {
            return None;
        }

        let mut col = column![].spacing(2);

        if let Some(bt) = base_ticker {
            let label = self.label_with_suffix(bt.ticker);
            col = col.push(Self::mini_ticker_card(
                bt.ticker, label, None, None, None, on_select,
            ));
        }

        if let Some(selected_tickers) = selected_tickers {
            for info in selected_tickers.filter(|info| Some(info.ticker) != base_ticker_id) {
                let label = self.label_with_suffix(info.ticker);

                col = col.push(Self::mini_ticker_card(
                    info.ticker,
                    label,
                    Some(RowSelection::Switch(info)),
                    Some(("Remove", Some(RowSelection::Remove(info)))),
                    None,
                    on_select,
                ));
            }
        }

        Some(col.into())
    }

    fn label_with_suffix(&self, ticker: Ticker) -> String {
        let mut s = if let Some(dd) = self.display_cache.get(&ticker) {
            dd.display_ticker.clone()
        } else {
            let (s, _) = ticker.display_symbol_and_type();
            s
        };

        s.push_str(data::tickers_table::ticker_suffix(&ticker));
        s
    }

    fn filtered_rows_compact<'a>(
        &'a self,
        injected_q: &str,
        excluded: &FxHashSet<Ticker>,
    ) -> (Vec<&'a TickerRowData>, Vec<&'a TickerRowData>) {
        self.filtered_rows(injected_q, Some(excluded))
    }

    fn header_offset_compact(&self, selected_count: usize) -> f32 {
        const GAP: f32 = 8.0;
        const RULE_H: f32 = 1.0;

        let selected_block_height = if selected_count > 0 {
            let rows_h = (selected_count as f32) * COMPACT_ROW_HEIGHT;
            let gaps_h = ((selected_count.saturating_sub(1)) as f32) * 2.0;
            rows_h + gaps_h
        } else {
            0.0
        };

        TOP_BAR_HEIGHT
            + GAP
            + if selected_count > 0 {
                selected_block_height + RULE_H + (2.0 * GAP)
            } else {
                0.0
            }
    }

    /// A symbol row as TradingView's symbol search shows it: the code in bold with a market tag,
    /// and under it the full name, exchange / broker and contract ("Gold / TetherUS · Binance ·
    /// Perpetual").
    fn mini_ticker_card<'a, M, FSelect>(
        ticker: Ticker,
        label: String,
        left_action: Option<RowSelection>,
        right_label_and_action: Option<(&'static str, Option<RowSelection>)>,
        chip_label: Option<&'static str>,
        on_select: FSelect,
    ) -> Element<'a, M>
    where
        M: 'a + Clone,
        FSelect: 'static + Copy + Fn(RowSelection) -> M,
    {
        // the same symbol badge as the watchlist (the venue is named on the second line)
        let icon = symbol_badge::<M>(&label, 24.0);
        let info = crate::screen::symbols::describe(&ticker);
        let tag = match info.contract {
            "Perpetual" => "PERP",
            "Inverse perpetual" => "INV PERP",
            "Spot" => "SPOT",
            "CFD" => "CFD",
            other => other,
        };
        let symbol = label
            .trim_end_matches(".P")
            .trim_end_matches("_PERP")
            .to_owned();
        let first_line = row![
            text(symbol).size(13).font(style::UI_BOLD),
            container(text(tag).size(9.5))
                .padding([1, 4])
                .style(style::dragger_row_container),
        ]
        .spacing(6)
        .align_y(alignment::Vertical::Center);
        // exchange / broker first: it is what tells same-named symbols apart
        let second_line = text(format!("{} · {}", info.venue, info.description))
            .size(10.5)
            .style(style::text_color::muted);

        let left_btn_base = button(
            row![
                icon,
                iced::widget::column![first_line, second_line].spacing(1)
            ]
            .spacing(8)
            .align_y(alignment::Vertical::Center)
            .height(Length::Fill),
        )
        .style(|theme, status| style::button::transparent(theme, status, false))
        .width(Length::Fill)
        .height(Length::Fill);

        let left_btn = if let Some(sel) = left_action {
            left_btn_base.on_press(on_select(sel))
        } else {
            left_btn_base
        };

        let right_el: Option<Element<'a, M>> = right_label_and_action.map(|(lbl, action)| {
            let btn_base = button(
                row![text(lbl).size(crate::style::text_size::SMALL)]
                    .align_y(alignment::Vertical::Center)
                    .height(Length::Fill),
            )
            .style(|theme, status| style::button::transparent(theme, status, false))
            .height(Length::Fill);

            let btn = if let Some(act) = action {
                btn_base.on_press(on_select(act))
            } else {
                btn_base
            };

            btn.into()
        });

        let chip_el: Option<Element<'a, M>> = chip_label.map(|lbl| {
            container(text(lbl).size(crate::style::text_size::SMALL))
                .padding([2, 6])
                .style(style::dragger_row_container)
                .into()
        });

        let mut row_content = row![left_btn].align_y(alignment::Vertical::Center);

        if let Some(chip) = chip_el {
            row_content = row_content.push(chip);
        }
        if let Some(right) = right_el {
            row_content = row_content.push(iced::widget::rule::vertical(1.0));
            row_content = row_content.push(right);
        }

        container(row_content)
            .style(style::ticker_card)
            .height(Length::Fixed(COMPACT_ROW_HEIGHT))
            .width(Length::Fill)
            .into()
    }
}

#[derive(Clone, Copy, Debug)]
struct VirtualListConfig {
    row_height: f32,
    header_offset: f32,
    overscan: usize,
    /// Optional gap inserted at a specific virtual index (`usize`=idx), with a fixed height(`f32`).
    /// Used for the “favorites” separator in the full view. None for compact view.
    gap: Option<(usize, f32)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VirtualItemIndex {
    Row(usize),
    Gap,
}

#[derive(Clone, Copy, Debug)]
struct VirtualWindow {
    first: usize,
    last: usize,
    top_space: f32,
    bottom_space: f32,
}

impl VirtualListConfig {
    fn virtual_count(&self, total_rows: usize) -> usize {
        total_rows + self.gap.map(|_| 1).unwrap_or(0)
    }

    fn total_height(&self, total_rows: usize) -> f32 {
        (total_rows as f32) * self.row_height + self.gap.map(|(_, h)| h).unwrap_or(0.0)
    }

    fn index_start_y(&self, idx: usize) -> f32 {
        match self.gap {
            None => (idx as f32) * self.row_height,
            Some((gap_idx, gap_h)) => {
                let pre_gap_h = (gap_idx as f32) * self.row_height;
                if idx <= gap_idx {
                    (idx as f32) * self.row_height
                } else {
                    pre_gap_h + gap_h + ((idx - gap_idx - 1) as f32) * self.row_height
                }
            }
        }
    }

    fn pos_to_index(&self, y_abs: f32) -> usize {
        let y = (y_abs - self.header_offset).max(0.0);
        match self.gap {
            None => (y / self.row_height).floor().max(0.0) as usize,
            Some((gap_idx, gap_h)) => {
                let pre_gap_h = (gap_idx as f32) * self.row_height;
                if y < pre_gap_h {
                    (y / self.row_height).floor().max(0.0) as usize
                } else if y < pre_gap_h + gap_h {
                    gap_idx
                } else {
                    let off = y - pre_gap_h - gap_h;
                    gap_idx + 1 + (off / self.row_height).floor().max(0.0) as usize
                }
            }
        }
    }

    fn virtual_to_item(&self, idx: usize) -> VirtualItemIndex {
        if let Some((gap_idx, _)) = self.gap {
            if idx == gap_idx {
                VirtualItemIndex::Gap
            } else if idx < gap_idx {
                VirtualItemIndex::Row(idx)
            } else {
                VirtualItemIndex::Row(idx - 1)
            }
        } else {
            VirtualItemIndex::Row(idx)
        }
    }

    fn window(&self, scroll_y: f32, viewport_h: f32, total_rows: usize) -> VirtualWindow {
        let vcount = self.virtual_count(total_rows);
        let scroll_y = scroll_y.max(0.0);
        let scroll_bottom = scroll_y + viewport_h;

        let mut first = self.pos_to_index(scroll_y).saturating_sub(self.overscan);
        if first > vcount {
            first = vcount;
        }
        let last = (self.pos_to_index(scroll_bottom) + 1 + self.overscan).min(vcount);

        let total_h = self.total_height(total_rows);
        let top_space = self.index_start_y(first);
        let bottom_space = (total_h - self.index_start_y(last)).max(0.0);

        VirtualWindow {
            first,
            last,
            top_space,
            bottom_space,
        }
    }
}

/// Small timer state for exchange-toggle debouncing.
#[derive(Debug)]
enum DebounceState {
    /// No debounce pending.
    Idle,
    /// Fetch is delayed until deadline.
    Waiting { deadline: Instant },
}

/// Tracks only the loading-dot animation; in-flight state lives in
/// [`MarketMetadata`], so fetch tracking has a single owner.
#[derive(Debug, Default)]
struct MetadataFetchState {
    loading_phase: u8,
}

impl MetadataFetchState {
    fn tick_loading_phase(&mut self, any_in_flight: bool) {
        if !any_in_flight {
            self.loading_phase = 0;
            return;
        }

        self.loading_phase = (self.loading_phase + 1) % 3;
    }

    fn loading_dots(&self) -> &'static str {
        match self.loading_phase {
            0 => ".",
            1 => "..",
            _ => "...",
        }
    }
}

fn fetch_ticker_stats_task(
    handles: &AdapterHandles,
    venue: Venue,
    tickers_info: &FxHashMap<Ticker, Option<TickerInfo>>,
) -> Task<Message> {
    let markets_to_fetch = available_markets(venue);
    let requires_contract_sizes = matches!(venue, Venue::Binance | Venue::Mexc);

    let contract_sizes = requires_contract_sizes.then(|| {
        tickers_info
            .iter()
            .filter_map(|(ticker, info)| {
                (ticker.exchange.venue() == venue).then_some(())?;
                let contract_size = info.as_ref()?.contract_size?;
                Some((*ticker, contract_size))
            })
            .collect()
    });

    let handles = handles.clone();
    let fetch = async move {
        handles
            .fetch_ticker_stats(venue, markets_to_fetch, contract_sizes)
            .await
    };

    Task::perform(fetch, move |result| match result {
        Ok(ticker_rows) => Message::UpdateStats(venue, ticker_rows),
        Err(err) => {
            log::error!("Ticker stats fetch failed for {venue:?}: {err}");
            Message::StatsFetchFailed(
                venue,
                InternalError::Fetch(format!("{venue:?}: {}", err.ui_message())),
            )
        }
    })
}

/// Metadata for a venue: served from the on-disk cache when it is enabled and
/// populated, with a background network refresh queued when the cache is
/// stale. Without a cache, the metadata is fetched from the network.
fn fetch_metadata_task_with_cache(
    handles: &AdapterHandles,
    metadata: &MarketMetadata,
    venue: Venue,
) -> Task<Message> {
    if metadata.cache_enabled() {
        let cached = metadata.usable_entries_for(venue);
        if !cached.is_empty() {
            let refresh_pending = metadata.needs_fetch(venue);
            let source = MetadataSource::Cached {
                fetched_at: metadata.last_updated_for(venue).unwrap_or_default(),
                refresh_pending,
            };
            let seed = Task::done(Message::UpdateMetadata(venue, cached, source));
            if refresh_pending {
                return Task::batch([seed, fetch_metadata_task(handles, venue)]);
            }
            return seed;
        }
    }
    fetch_metadata_task(handles, venue)
}

fn fetch_metadata_task(handles: &AdapterHandles, venue: Venue) -> Task<Message> {
    let markets_to_fetch = available_markets(venue);
    let handles = handles.clone();
    let fetch = async move { handles.fetch_ticker_metadata(venue, markets_to_fetch).await };

    Task::perform(fetch, move |result| match result {
        Ok(ticker_info) => Message::UpdateMetadata(venue, ticker_info, MetadataSource::Fresh),
        Err(err) => {
            log::error!("Ticker metadata fetch failed for {venue:?}: {err}");
            Message::MetadataFetchFailed(
                venue,
                InternalError::Fetch(format!("{venue:?}: {}", err.ui_message())),
            )
        }
    })
}

/// Keeps ticker-stats fetch behavior predictable and spam-safe.
///
/// - `debounce`: wait a short time after exchange toggles before fetching.
/// - `in_flight_venues`: exchanges currently being fetched (avoid duplicates).
/// - `last_started_at`: last fetch start times (enforce cooldown/rate-limit).
/// - `force_refresh_venues`: one-time cooldown bypass for first enable.
/// - `loading_phase`: simple frame counter for `.`, `..`, `...` indicator.
#[derive(Debug)]
struct StatsFetchState {
    debounce: DebounceState,
    in_flight_venues: FxHashSet<Venue>,
    last_started_at: FxHashMap<Venue, Instant>,
    force_refresh_venues: FxHashSet<Venue>,
    loading_phase: u8,
}

impl Default for StatsFetchState {
    fn default() -> Self {
        Self {
            debounce: DebounceState::Idle,
            in_flight_venues: FxHashSet::default(),
            last_started_at: FxHashMap::default(),
            force_refresh_venues: FxHashSet::default(),
            loading_phase: 0,
        }
    }
}

impl StatsFetchState {
    /// Called when user enables an exchange filter.
    /// Starts/restarts debounce and marks first-time venues for one immediate refresh.
    fn on_exchange_enabled(&mut self, venue: Venue, now: Instant) {
        // Allow one cooldown bypass when enabling a venue for the first time in-session.
        if !self.last_started_at.contains_key(&venue) {
            self.force_refresh_venues.insert(venue);
        }

        self.debounce = DebounceState::Waiting {
            deadline: now + Duration::from_millis(EXCHANGE_TOGGLE_DEBOUNCE_MS),
        };
    }

    fn on_exchange_disabled(&mut self, venue: Venue) {
        self.force_refresh_venues.remove(&venue);
    }

    /// Returns true when the pending debounce delay has elapsed.
    fn debounce_is_ready(&self, now: Instant) -> bool {
        matches!(self.debounce, DebounceState::Waiting { deadline } if now >= deadline)
    }

    /// Clears pending debounce after a debounced fetch attempt.
    fn clear_debounce(&mut self) {
        self.debounce = DebounceState::Idle;
    }

    /// Picks venues that are allowed to fetch now and marks them as started/in-flight.
    fn schedule_venues(
        &mut self,
        venues: FxHashSet<Venue>,
        now: Instant,
        min_interval: Duration,
    ) -> Vec<Venue> {
        let mut scheduled = Vec::new();

        for venue in venues.into_iter() {
            if self.in_flight_venues.contains(&venue) {
                continue;
            }

            let min_interval = if venue == Venue::Binance {
                min_interval.max(BINANCE_STATS_INTERVAL)
            } else {
                min_interval
            };
            let force_refresh = self.force_refresh_venues.contains(&venue);
            let within_cooldown = self
                .last_started_at
                .get(&venue)
                .is_some_and(|last| now.duration_since(*last) < min_interval);

            if within_cooldown && !force_refresh {
                continue;
            }

            scheduled.push(venue);
        }

        for venue in scheduled.iter().copied() {
            self.in_flight_venues.insert(venue);
            self.last_started_at.insert(venue, now);
            self.force_refresh_venues.remove(&venue);
        }

        scheduled
    }

    /// Marks a venue request as completed and returns true when no fetches are in-flight.
    fn complete_venue(&mut self, venue: Venue) -> bool {
        self.in_flight_venues.remove(&venue);
        let empty = self.in_flight_venues.is_empty();
        if empty {
            self.loading_phase = 0;
        }
        empty
    }

    /// Returns true when this venue currently has a running stats fetch.
    fn is_in_flight(&self, venue: Venue) -> bool {
        self.in_flight_venues.contains(&venue)
    }

    /// Advances loading animation while any venue is in-flight.
    fn tick_loading_phase(&mut self) {
        if self.in_flight_venues.is_empty() {
            self.loading_phase = 0;
            return;
        }

        self.loading_phase = (self.loading_phase + 1) % 3;
    }

    /// Returns loading indicator frame: `.`, `..`, `...`.
    fn loading_dots(&self) -> &'static str {
        match self.loading_phase {
            0 => ".",
            1 => "..",
            _ => "...",
        }
    }
}

/// One result row of the symbol search dialog.
#[derive(Debug, Clone)]
pub struct SearchHit {
    pub ticker: Ticker,
    pub info: crate::screen::symbols::SymbolInfo,
    pub price: f64,
    pub change_pct: f64,
    pub volume: f64,
    pub favorited: bool,
}

/// Last price of every Binance USD-M perpetual in one request (weight 2), symbol -> price.
/// Binance last prices and the mid prices of the watchlist's Hyperliquid exchanges (keys
/// "hl:<coin>"; allMids is 2 weight, a fraction of the 24h stats).
async fn fetch_quick_prices(dexes: Vec<String>) -> HashMap<String, f64> {
    let mut prices = fetch_binance_last_prices().await;
    static LAST_HL: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
    let due = LAST_HL.lock().is_ok_and(|mut last| {
        let due = last.is_none_or(|at| at.elapsed() >= Duration::from_secs(2));
        if due {
            *last = Some(std::time::Instant::now());
        }
        due
    });
    if !due || dexes.is_empty() {
        return prices;
    }
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    let client = CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap_or_default()
    });
    for dex in dexes {
        let body = if dex.is_empty() {
            serde_json::json!({ "type": "allMids" })
        } else {
            serde_json::json!({ "type": "allMids", "dex": dex })
        };
        let Ok(response) = client
            .post("https://api.hyperliquid.xyz/info")
            .json(&body)
            .send()
            .await
        else {
            continue;
        };
        let Ok(mids) = response.json::<HashMap<String, String>>().await else {
            continue;
        };
        for (coin, mid) in mids {
            if let Ok(mid) = mid.parse::<f64>() {
                prices.insert(format!("hl:{coin}"), mid);
            }
        }
    }
    prices
}

/// Funding of every Binance USD-M perpetual in one request (premiumIndex, weight 10).
async fn fetch_binance_funding() -> HashMap<String, Funding> {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    let client = CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap_or_default()
    });
    let Ok(response) = client
        .get("https://fapi.binance.com/fapi/v1/premiumIndex")
        .send()
        .await
    else {
        return HashMap::new();
    };
    let Ok(rows) = response.json::<Vec<serde_json::Value>>().await else {
        return HashMap::new();
    };
    let num = |row: &serde_json::Value, key: &str| -> Option<f64> {
        row.get(key)?.as_str()?.parse::<f64>().ok()
    };
    rows.iter()
        .filter_map(|row| {
            Some((
                row.get("symbol")?.as_str()?.to_string(),
                Funding {
                    rate: num(row, "lastFundingRate")?,
                    next_ms: row.get("nextFundingTime")?.as_u64()?,
                    mark: num(row, "markPrice")?,
                    index: num(row, "indexPrice")?,
                },
            ))
        })
        .collect()
}

#[cfg(test)]
mod funding_tests {
    #[test]
    fn funding_lines_read_rate_countdown_and_basis() {
        let f = super::Funding {
            rate: 0.0001,
            next_ms: 3 * 3_600_000 + 12 * 60_000,
            mark: 100.02,
            index: 100.0,
        };
        let (rate, basis) = super::funding_lines(&f, 0);
        assert_eq!(rate, "+0.0100% · in 3h 12m");
        assert_eq!(basis, "+0.020%");
    }
}

/// "Funding +0.0100% · in 3h 12m" and "Basis +0.02%" for the symbol card.
fn funding_lines(f: &Funding, now_ms: u64) -> (String, String) {
    let left = f.next_ms.saturating_sub(now_ms) / 60_000;
    let next = if left >= 60 {
        format!("{}h {:02}m", left / 60, left % 60)
    } else {
        format!("{left}m")
    };
    let basis = if f.index > 0.0 {
        (f.mark / f.index - 1.0) * 100.0
    } else {
        0.0
    };
    (
        format!("{:+.4}% · in {next}", f.rate * 100.0),
        format!("{basis:+.3}%"),
    )
}

async fn fetch_binance_last_prices() -> HashMap<String, f64> {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    let client = CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap_or_default()
    });
    let Ok(response) = client
        .get("https://fapi.binance.com/fapi/v2/ticker/price")
        .send()
        .await
    else {
        return HashMap::new();
    };
    let Ok(rows) = response.json::<Vec<serde_json::Value>>().await else {
        return HashMap::new();
    };
    rows.iter()
        .filter_map(|row| {
            let symbol = row.get("symbol")?.as_str()?.to_string();
            let price = row.get("price")?.as_str()?.parse::<f64>().ok()?;
            Some((symbol, price))
        })
        .collect()
}

/// Column widths of the watchlist (Symbol, Last, Chg, Chg%).
const WATCH_COLS: [u16; 4] = [12, 8, 5, 5];

/// The quote currency shown after the price ("USDT", "USD").
fn quote_currency(symbol: &str) -> &'static str {
    let s = symbol.to_ascii_uppercase();
    if s.ends_with("USDT") || s.ends_with("USDT.P") {
        "USDT"
    } else if s.ends_with("USDC") {
        "USDC"
    } else {
        "USD"
    }
}

/// A change in price with its sign and a size-fitting number of decimals ("-697.12", "+0.84").
fn signed_amount(value: f64) -> String {
    let decimals = match value.abs() {
        v if v >= 1000.0 => 0,
        v if v >= 1.0 => 2,
        v if v >= 0.01 => 4,
        _ => 6,
    };
    format!("{value:+.decimals$}")
}

/// A round coloured badge with the asset's initials, like the logos in TradingView's watchlist.
fn symbol_badge<'a, M: 'a>(symbol: &str, size: f32) -> Element<'a, M> {
    // the asset itself, whatever the market's name ("NVDA", "NVDAUSDT", "NVDAUSDT.P" alike)
    let upper = symbol.to_ascii_uppercase();
    let upper = upper
        .rsplit(':')
        .next()
        .unwrap_or(&upper)
        .trim_end_matches(".P")
        .trim_end_matches("_PERP");
    let base = upper
        .strip_suffix("USDT")
        .or_else(|| upper.strip_suffix("USDC"))
        .or_else(|| upper.strip_suffix("USD"))
        .filter(|b| !b.is_empty())
        .unwrap_or(upper);
    let s = base.to_owned();
    if let Some(logo) = official_logo(&s, size) {
        return logo;
    }
    let (mark, color): (String, iced::Color) =
        if s.starts_with("XAU") || s.starts_with("PAXG") || s.contains("GOLD") {
            ("Au".into(), iced::Color::from_rgb8(212, 164, 40))
        } else if s.starts_with("XAG") || s.contains("SILVER") {
            ("Ag".into(), iced::Color::from_rgb8(150, 160, 170))
        } else if s.starts_with("BTC") {
            ("\u{20bf}".into(), iced::Color::from_rgb8(247, 147, 26))
        } else if s.starts_with("ETH") {
            ("\u{39e}".into(), iced::Color::from_rgb8(98, 126, 234))
        } else if s.starts_with("SOL") {
            ("S".into(), iced::Color::from_rgb8(153, 69, 255))
        } else if s.starts_with("XRP") {
            ("X".into(), iced::Color::from_rgb8(60, 70, 80))
        } else if s.starts_with("US100") || s.starts_with("NAS") || s.contains("XYZ100") {
            ("100".into(), iced::Color::from_rgb8(41, 98, 255))
        } else if s.starts_with("US500") || s.contains("SP500") {
            ("500".into(), iced::Color::from_rgb8(200, 40, 50))
        } else if s.starts_with("US30") {
            ("30".into(), iced::Color::from_rgb8(30, 140, 220))
        } else if s.starts_with("JP225") {
            ("225".into(), iced::Color::from_rgb8(190, 30, 45))
        } else if s.contains("OIL") || s.starts_with("CL") || s.starts_with("BZ") {
            ("Oil".into(), iced::Color::from_rgb8(70, 70, 80))
        } else if s.starts_with("NATGAS") || s.starts_with("NG") {
            ("NG".into(), iced::Color::from_rgb8(0, 150, 200))
        } else {
            // first letter, a steady colour per symbol
            let first: String = s
                .chars()
                .find(char::is_ascii_alphanumeric)
                .map(String::from)
                .unwrap_or_default();
            let hash = s
                .bytes()
                .fold(7u32, |h, b| h.wrapping_mul(31).wrapping_add(u32::from(b)));
            let hue = (hash % 360) as f32;
            let (r, g, b) = hsl(hue, 0.55, 0.45);
            (first, iced::Color::from_rgb(r, g, b))
        };
    let font_size = if mark.chars().count() >= 3 {
        size * 0.36
    } else {
        size * 0.5
    };
    container(
        text(mark)
            .size(font_size)
            .font(style::UI_BOLD)
            .color(iced::Color::WHITE),
    )
    .width(Length::Fixed(size))
    .height(Length::Fixed(size))
    .align_x(Horizontal::Center)
    .align_y(iced::alignment::Vertical::Center)
    .style(move |_theme: &Theme| container::Style {
        background: Some(color.into()),
        border: iced::Border {
            radius: (size / 2.0).into(),
            ..Default::default()
        },
        ..Default::default()
    })
    .into()
}

fn hsl(h: f32, s: f32, l: f32) -> (f32, f32, f32) {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = l - c / 2.0;
    let (r, g, b) = match h as u32 {
        0..=59 => (c, x, 0.0),
        60..=119 => (x, c, 0.0),
        120..=179 => (0.0, c, x),
        180..=239 => (0.0, x, c),
        240..=299 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    (r + m, g + m, b + m)
}

/// The real logo of a coin (its own round icon) or a company (Simple Icons mark, white on the
/// brand colour, as TradingView shows them), when one is bundled (assets/logos, CC0).
fn official_logo<'a, M: 'a>(base: &str, size: f32) -> Option<Element<'a, M>> {
    use iced::widget::svg;
    let coin = |bytes: &'static [u8]| -> Element<'a, M> {
        svg(svg::Handle::from_memory(bytes))
            .width(Length::Fixed(size))
            .height(Length::Fixed(size))
            .into()
    };
    let brand = |bytes: &'static [u8], color: iced::Color| -> Element<'a, M> {
        container(
            svg(svg::Handle::from_memory(bytes))
                .width(Length::Fixed(size * 0.58))
                .height(Length::Fixed(size * 0.58))
                .style(|_theme: &Theme, _status| svg::Style {
                    color: Some(iced::Color::WHITE),
                }),
        )
        .width(Length::Fixed(size))
        .height(Length::Fixed(size))
        .align_x(Horizontal::Center)
        .align_y(iced::alignment::Vertical::Center)
        .style(move |_theme: &Theme| container::Style {
            background: Some(color.into()),
            border: iced::Border {
                radius: (size / 2.0).into(),
                ..Default::default()
            },
            ..Default::default()
        })
        .into()
    };
    let rgb = iced::Color::from_rgb8;
    // indices by their country, forex pairs by their base currency (round flags)
    let us = include_bytes!("../../../assets/logos/flag-us.svg");
    let flag = if [
        "US100", "US500", "US30", "NAS100", "SP500", "XYZ100", "NDX", "SPX", "DJI",
    ]
    .iter()
    .any(|i| base.contains(i))
    {
        Some(&us[..])
    } else if base.contains("JP225") || base.contains("NIKKEI") {
        Some(&include_bytes!("../../../assets/logos/flag-jp.svg")[..])
    } else if base.starts_with("EUR") {
        Some(&include_bytes!("../../../assets/logos/flag-eu.svg")[..])
    } else if base.starts_with("GBP") {
        Some(&include_bytes!("../../../assets/logos/flag-gb.svg")[..])
    } else if base.starts_with("USDJPY") || base.starts_with("USDCHF") || base.starts_with("USDCAD")
    {
        Some(&us[..])
    } else {
        None
    };
    if let Some(bytes) = flag {
        return Some(coin(bytes));
    }
    Some(match base {
        "BTC" => coin(include_bytes!("../../../assets/logos/cc-btc.svg")),
        "ETH" => coin(include_bytes!("../../../assets/logos/cc-eth.svg")),
        "SOL" => coin(include_bytes!("../../../assets/logos/cc-sol.svg")),
        "XRP" => coin(include_bytes!("../../../assets/logos/cc-xrp.svg")),
        "PAXG" => coin(include_bytes!("../../../assets/logos/cc-paxg.svg")),
        "NVDA" => brand(
            include_bytes!("../../../assets/logos/si-nvidia.svg"),
            rgb(0x76, 0xB9, 0x00),
        ),
        "TSLA" => brand(
            include_bytes!("../../../assets/logos/si-tesla.svg"),
            rgb(0xCC, 0x00, 0x00),
        ),
        "AAPL" => brand(
            include_bytes!("../../../assets/logos/si-apple.svg"),
            rgb(0x1D, 0x1D, 0x1F),
        ),
        "META" => brand(
            include_bytes!("../../../assets/logos/si-meta.svg"),
            rgb(0x04, 0x67, 0xDF),
        ),
        "GOOGL" | "GOOG" => brand(
            include_bytes!("../../../assets/logos/si-google.svg"),
            rgb(0x42, 0x85, 0xF4),
        ),
        _ => return None,
    })
}
