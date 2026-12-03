use data::chart::kline::OpenInterestSeries;
use data::chart::kline::fetch_plan::supports_open_interest;
use exchange::adapter::{AdapterError, AdapterHandles, Exchange, KlinePage, StreamKind};
use exchange::{Kline, TickerInfo, Timeframe, Trade, UnixMs};
use iced::{
    Task,
    task::{Handle, Straw, sipper},
};
use rustc_hash::FxHashMap;
use std::path::PathBuf;
use std::sync::RwLock;
use uuid::Uuid;

use crate::connector::client::{DataSources, ServerClient};

pub use data::TradeFetchMode;
pub use data::chart::kline::FetchRange;

static TRADE_FETCH_MODE: RwLock<TradeFetchMode> = RwLock::new(TradeFetchMode::Exchange);

/// Maximum trades to request per Arrow IPC call to server.
const ARROW_LIMIT: usize = 400_000;

/// Override the global trade-fetch mode at runtime.
pub fn set_trade_fetch_mode(mode: TradeFetchMode) {
    if let Ok(mut guard) = TRADE_FETCH_MODE.write() {
        *guard = mode;
    } else {
        log::error!("Trade fetch mode lock poisoned — resetting to Off");
    }
}

/// Return the current global trade-fetch mode.
pub fn trade_fetch_mode() -> TradeFetchMode {
    TRADE_FETCH_MODE
        .read()
        .map(|g| g.clone())
        .unwrap_or(TradeFetchMode::Off)
}

/// Returns `true` when a trade-fetch source (server or exchange API) is
/// active.
pub fn is_trade_fetch_enabled() -> bool {
    trade_fetch_mode() != TradeFetchMode::Off
}

#[derive(Debug, Clone)]
pub enum FetchedData {
    Trades {
        batch: Vec<Trade>,
        /// Upper bound of the fetch gap — trades beyond this timestamp
        /// already exist on the chart and must be filtered out.
        until_time: UnixMs,
        /// Whether the paging task has finished producing batches.
        is_batches_done: bool,
        /// Whether the source returned any trade data for the request.
        has_data: bool,
        /// Optional request ID to mark completion on the chart's
        /// [`RequestHandler`] once the batch is processed.
        req_id: Option<Uuid>,
    },
    Klines {
        data: Vec<Kline>,
        req_id: Option<uuid::Uuid>,
        is_batches_done: bool,
        has_data: bool,
    },
    OpenInterest {
        series: OpenInterestSeries,
        req_id: Option<uuid::Uuid>,
    },
}

#[derive(thiserror::Error, Debug, Clone)]
pub enum ReqError {
    #[error("Request overlaps with an existing request")]
    Overlaps,
    #[error("Source has no data for the requested range")]
    NoData,
    /// A previous attempt for this range failed and the retry cooldown
    /// has not yet elapsed.
    #[error("Previous request failed, retry not yet allowed")]
    Failed,
}

/// Lifecycle of a fetch request.
///
/// * `Failed` is retried after the cooldown (transient errors may resolve).
/// * `Completed` and `NoData` retain coverage evidence for non-profile inputs.
/// * Profile coverage lives in `ProfileKlineSource`, so completed profile
///   requests are removed.
#[derive(PartialEq, Clone, Debug)]
enum RequestStatus {
    Pending,
    /// Fetch succeeded and data was inserted.
    Completed,
    /// The source returned an empty result for this range.
    NoData,
    /// The fetch failed (network error, parse error, etc.).
    Failed(u64),
}

#[derive(Default)]
pub struct RequestHandler {
    requests: FxHashMap<Uuid, FetchRequest>,
}

impl RequestHandler {
    const RETRY_AFTER_MS: u64 = 30_000;

    pub fn add_request(&mut self, fetch: FetchRange) -> Result<Option<Uuid>, ReqError> {
        let request = FetchRequest::new(fetch);
        let id = Uuid::new_v4();

        if let Some((existing_id, status)) = self.requests.iter().find_map(|(k, v)| {
            if v.same_with(&request) {
                Some((*k, v.status.clone()))
            } else {
                None
            }
        }) {
            match status {
                RequestStatus::Completed => return Ok(None),
                RequestStatus::NoData => return Err(ReqError::NoData),
                RequestStatus::Pending if !is_history_fetch(&fetch) => {
                    return Err(ReqError::Overlaps);
                }
                RequestStatus::Failed(ts) if !is_history_fetch(&fetch) => {
                    let now_ms = exchange::clock::now_ms();
                    if now_ms.saturating_sub(ts) > Self::RETRY_AFTER_MS {
                        if let Some(existing) = self.requests.get_mut(&existing_id) {
                            existing.status = RequestStatus::Pending;
                            existing.received_trades = 0;
                        }
                        return Ok(Some(existing_id));
                    }
                    return Err(ReqError::Failed);
                }
                RequestStatus::Pending | RequestStatus::Failed(_) => {}
            }
        }

        if is_history_fetch(&fetch) {
            if self.requests.values().any(|existing| {
                existing.status == RequestStatus::Pending && existing.overlaps(&fetch)
            }) {
                return Err(ReqError::Overlaps);
            }

            let now_ms = exchange::clock::now_ms();
            let mut expired_failed = Vec::new();
            for (existing_id, existing) in &self.requests {
                let RequestStatus::Failed(failed_at) = existing.status else {
                    continue;
                };
                if !existing.overlaps(&fetch) {
                    continue;
                }
                if now_ms.saturating_sub(failed_at) <= Self::RETRY_AFTER_MS {
                    return Err(ReqError::Failed);
                }
                expired_failed.push(*existing_id);
            }
            for existing_id in expired_failed {
                self.requests.remove(&existing_id);
            }
        }

        self.requests.insert(id, request);
        Ok(Some(id))
    }

    pub fn is_pending(&self, id: Uuid) -> bool {
        self.requests
            .get(&id)
            .is_some_and(|request| request.status == RequestStatus::Pending)
    }

    pub fn is_profile_request(&self, id: Uuid) -> bool {
        self.requests.get(&id).is_some_and(|request| {
            request.status == RequestStatus::Pending
                && matches!(request.fetch_type, FetchRange::ProfileKline { .. })
        })
    }

    pub fn request_ids(&self) -> impl Iterator<Item = Uuid> + '_ {
        self.requests.keys().copied()
    }

    pub fn checked_trade_range(&self, from: UnixMs, to: UnixMs) -> bool {
        self.requests.values().any(|request| {
            matches!(request.status, RequestStatus::Completed | RequestStatus::NoData)
                && matches!(request.fetch_type, FetchRange::Trades(start, end) if start <= from && to <= end)
        })
    }

    pub fn has_pending_trade_fetch(&self) -> bool {
        self.requests.values().any(|request| {
            request.status == RequestStatus::Pending
                && matches!(request.fetch_type, FetchRange::Trades(..))
        })
    }

    pub fn has_pending_profile_fetch(&self) -> bool {
        self.requests.values().any(|request| {
            request.status == RequestStatus::Pending
                && matches!(request.fetch_type, FetchRange::ProfileKline { .. })
        })
    }

    pub fn pending_ranges(&self) -> impl Iterator<Item = FetchRange> + '_ {
        self.requests
            .values()
            .filter(|request| request.status == RequestStatus::Pending)
            .map(|request| request.fetch_type)
    }

    pub fn pending_trade_count(&self) -> Option<usize> {
        self.requests.values().find_map(|request| {
            (request.status == RequestStatus::Pending
                && matches!(request.fetch_type, FetchRange::Trades(..)))
            .then_some(request.received_trades)
        })
    }

    pub fn record_trade_batch(&mut self, id: Uuid, count: usize) -> bool {
        let Some(request) = self.requests.get_mut(&id) else {
            return false;
        };

        if request.status != RequestStatus::Pending
            || !matches!(request.fetch_type, FetchRange::Trades(..))
        {
            return false;
        }

        request.received_trades = request.received_trades.saturating_add(count);
        true
    }

    pub fn mark_completed(&mut self, id: Uuid) -> bool {
        if self.is_profile_request(id) {
            return self.mark_profile_completed(id).is_some();
        }

        let Some(request) = self.requests.get_mut(&id) else {
            return false;
        };
        if request.status != RequestStatus::Pending {
            return false;
        }

        request.status = RequestStatus::Completed;
        true
    }

    pub fn mark_profile_completed(&mut self, id: Uuid) -> Option<FetchRange> {
        let request = self.requests.get(&id)?;
        if request.status != RequestStatus::Pending
            || !matches!(request.fetch_type, FetchRange::ProfileKline { .. })
        {
            return None;
        }
        self.requests.remove(&id).map(|request| request.fetch_type)
    }

    /// Mark a request as completed with no data — the source returned an
    /// empty result.  The range will never be retried.
    pub fn mark_no_data(&mut self, id: Uuid) -> bool {
        if self.is_profile_request(id) {
            self.requests.remove(&id);
            return true;
        }

        let Some(request) = self.requests.get_mut(&id) else {
            return false;
        };
        if request.status != RequestStatus::Pending {
            return false;
        }
        request.status = RequestStatus::NoData;
        true
    }

    pub fn mark_failed(&mut self, id: Uuid) -> bool {
        if let Some(request) = self.requests.get_mut(&id) {
            if request.status != RequestStatus::Pending {
                return false;
            }
            let timestamp = exchange::clock::now_ms();
            request.status = RequestStatus::Failed(timestamp);
            true
        } else {
            false
        }
    }

    pub fn clear_open_interest_requests(&mut self) -> Vec<Uuid> {
        let removed = self
            .requests
            .iter()
            .filter(|(_, request)| matches!(request.fetch_type, FetchRange::OpenInterest { .. }))
            .map(|(id, _)| *id)
            .collect();
        self.requests
            .retain(|_, request| !matches!(request.fetch_type, FetchRange::OpenInterest { .. }));
        removed
    }

    pub fn clear_pending_profile_requests(&mut self) -> Vec<Uuid> {
        let removed = self
            .requests
            .iter()
            .filter(|(_, request)| {
                matches!(request.fetch_type, FetchRange::ProfileKline { .. })
                    && request.status == RequestStatus::Pending
            })
            .map(|(id, _)| *id)
            .collect();
        self.requests.retain(|_, request| {
            !matches!(request.fetch_type, FetchRange::ProfileKline { .. })
                || request.status != RequestStatus::Pending
        });
        removed
    }

    pub fn clear_pending_trade_requests(&mut self) -> Vec<Uuid> {
        let removed = self
            .requests
            .iter()
            .filter(|(_, request)| {
                matches!(request.fetch_type, FetchRange::Trades(..))
                    && request.status == RequestStatus::Pending
            })
            .map(|(id, _)| *id)
            .collect();
        self.requests.retain(|_, request| {
            !matches!(request.fetch_type, FetchRange::Trades(..))
                || request.status != RequestStatus::Pending
        });
        removed
    }

    pub fn reset_for_basis_change(&mut self) {
        self.requests.clear();
    }
}

#[derive(PartialEq, Debug)]
struct FetchRequest {
    fetch_type: FetchRange,
    status: RequestStatus,
    received_trades: usize,
}

impl FetchRequest {
    fn new(fetch_type: FetchRange) -> Self {
        FetchRequest {
            fetch_type,
            status: RequestStatus::Pending,
            received_trades: 0,
        }
    }

    fn same_with(&self, other: &FetchRequest) -> bool {
        self.same_with_range(&other.fetch_type)
    }

    /// Check whether the stored [`FetchRange`] matches a given range.
    fn same_with_range(&self, range: &FetchRange) -> bool {
        match (&self.fetch_type, range) {
            (FetchRange::Kline(s1, e1), FetchRange::Kline(s2, e2)) => e1 == e2 && s1 == s2,
            (
                FetchRange::ProfileKline {
                    timeframe: t1,
                    from: s1,
                    to: e1,
                },
                FetchRange::ProfileKline {
                    timeframe: t2,
                    from: s2,
                    to: e2,
                },
            ) => t1 == t2 && e1 == e2 && s1 == s2,
            (
                FetchRange::OpenInterest { from: s1, to: e1 },
                FetchRange::OpenInterest { from: s2, to: e2 },
            ) => e1 == e2 && s1 == s2,
            (FetchRange::Trades(s1, e1), FetchRange::Trades(s2, e2)) => e1 == e2 && s1 == s2,
            _ => false,
        }
    }

    fn overlaps(&self, range: &FetchRange) -> bool {
        match (&self.fetch_type, range) {
            (FetchRange::Kline(s1, e1), FetchRange::Kline(s2, e2)) => s1 <= e2 && s2 <= e1,
            (
                FetchRange::OpenInterest { from: s1, to: e1 },
                FetchRange::OpenInterest { from: s2, to: e2 },
            ) => s1 <= e2 && s2 <= e1,
            (
                FetchRange::ProfileKline {
                    timeframe: t1,
                    from: s1,
                    to: e1,
                },
                FetchRange::ProfileKline {
                    timeframe: t2,
                    from: s2,
                    to: e2,
                },
            ) => t1 == t2 && s1 < e2 && s2 < e1,
            _ => false,
        }
    }
}

fn is_history_fetch(range: &FetchRange) -> bool {
    matches!(
        range,
        FetchRange::Kline(..) | FetchRange::ProfileKline { .. } | FetchRange::OpenInterest { .. }
    )
}

pub struct FetchSpec {
    pub req_id: uuid::Uuid,
    pub fetch: FetchRange,
    pub stream: Option<StreamKind>,
    /// Kline fetch that also returns the forming candle (background prefetch of a time
    /// frame that is not shown, so its cache is live the moment the user switches to it).
    pub include_forming: bool,
}

impl FetchSpec {
    pub fn prefetch_klines(
        req_id: uuid::Uuid,
        ticker_info: TickerInfo,
        timeframe: Timeframe,
        from: UnixMs,
    ) -> Self {
        let now = UnixMs::now();
        FetchSpec {
            req_id,
            fetch: FetchRange::Kline(from, now),
            stream: Some(StreamKind::Kline {
                ticker_info,
                timeframe,
            }),
            include_forming: true,
        }
    }
}

impl From<(uuid::Uuid, FetchRange, Option<StreamKind>)> for FetchSpec {
    fn from(t: (uuid::Uuid, FetchRange, Option<StreamKind>)) -> Self {
        FetchSpec {
            req_id: t.0,
            fetch: t.1,
            stream: t.2,
            include_forming: false,
        }
    }
}

impl std::fmt::Debug for FetchSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FetchSpec")
            .field("req_id", &self.req_id)
            .field("fetch", &self.fetch)
            .field("stream", &self.stream)
            .finish()
    }
}

impl Clone for FetchSpec {
    fn clone(&self) -> Self {
        FetchSpec {
            req_id: self.req_id,
            fetch: self.fetch,
            stream: self.stream,
            include_forming: self.include_forming,
        }
    }
}

#[derive(Debug, Clone)]
pub enum FetchUpdate {
    Data {
        pane_id: Uuid,
        stream: StreamKind,
        data: FetchedData,
    },
    Error {
        pane_id: Uuid,
        error: String,
        req_id: Option<Uuid>,
    },
}

pub fn request_fetch(
    sources: &DataSources,
    pane_id: Uuid,
    ready_streams: &[StreamKind],
    req_id: Uuid,
    fetch: FetchRange,
    stream: Option<StreamKind>,
    include_forming: bool,
    on_fetch_handle: &mut impl FnMut(Uuid, Handle),
) -> Task<FetchUpdate> {
    let handles = sources.exchange.clone();

    match fetch {
        FetchRange::Kline(from, to) | FetchRange::ProfileKline { from, to, .. } => {
            let kline_stream = if let Some(s) = stream {
                Some((s, pane_id))
            } else {
                ready_streams.iter().find_map(|stream| {
                    if let StreamKind::Kline { .. } = stream {
                        Some((*stream, pane_id))
                    } else {
                        None
                    }
                })
            };

            if let Some((
                StreamKind::Kline {
                    ticker_info,
                    timeframe,
                },
                pane_uid,
            )) = kline_stream
            {
                let now = UnixMs::now();
                let (timeframe, from, to) = match fetch {
                    FetchRange::ProfileKline { timeframe, .. } => {
                        (timeframe, from, to.min(now.floor_to(timeframe)))
                    }
                    _ => {
                        let forming = now.floor_to(timeframe);
                        // a prefetch reaches past the forming candle's open, so it is included
                        let cap = if include_forming {
                            forming.offset_by_timeframe(timeframe, 1)
                        } else {
                            forming
                        };
                        (
                            timeframe,
                            from.floor_to(timeframe),
                            to.floor_to(timeframe)
                                .offset_by_timeframe(timeframe, 1)
                                .min(cap),
                        )
                    }
                };
                let (task, handle) = Task::sip(
                    fetch_klines_paged(
                        handles,
                        ticker_info,
                        timeframe,
                        from,
                        to,
                        include_forming && matches!(fetch, FetchRange::Kline(..)),
                    ),
                    move |batch| FetchUpdate::Data {
                        pane_id: pane_uid,
                        stream: StreamKind::Kline {
                            ticker_info,
                            timeframe,
                        },
                        data: FetchedData::Klines {
                            data: batch,
                            req_id: Some(req_id),
                            is_batches_done: false,
                            has_data: true,
                        },
                    },
                    move |result| match result {
                        Ok(has_data) => FetchUpdate::Data {
                            pane_id: pane_uid,
                            stream: StreamKind::Kline {
                                ticker_info,
                                timeframe,
                            },
                            data: FetchedData::Klines {
                                data: Vec::new(),
                                req_id: Some(req_id),
                                is_batches_done: true,
                                has_data,
                            },
                        },
                        Err(err) => {
                            log::error!("Kline fetch failed: {err}");
                            FetchUpdate::Error {
                                pane_id: pane_uid,
                                error: err.ui_message(),
                                req_id: Some(req_id),
                            }
                        }
                    },
                )
                .abortable();

                on_fetch_handle(req_id, handle.abort_on_drop());
                return task;
            }
        }
        FetchRange::OpenInterest { from, to } => {
            let kline_stream = if let Some(s) = stream {
                Some((s, pane_id))
            } else {
                ready_streams.iter().find_map(|stream| {
                    if let StreamKind::Kline { .. } = stream {
                        Some((*stream, pane_id))
                    } else {
                        None
                    }
                })
            };

            if let Some((stream, pane_uid)) = kline_stream {
                return open_interest_fetch_task(
                    handles,
                    pane_uid,
                    stream,
                    Some(req_id),
                    Some((from, to)),
                    on_fetch_handle,
                );
            }
        }
        FetchRange::Trades(from_time, to_time) => {
            let trade_stream = stream
                .filter(|stream| matches!(stream, StreamKind::Trades { .. }))
                .or_else(|| {
                    ready_streams.iter().find_map(|stream| {
                        if let StreamKind::Trades { .. } = stream {
                            Some(*stream)
                        } else {
                            None
                        }
                    })
                });

            if let Some(trade_stream @ StreamKind::Trades { ticker_info }) = trade_stream {
                // Binance serves trade history directly; MT5 serves quote ticks over the bridge.
                let is_binance = matches!(
                    ticker_info.exchange(),
                    Exchange::BinanceSpot
                        | Exchange::BinanceLinear
                        | Exchange::BinanceInverse
                        | Exchange::Mt5Cfd
                );
                let mode = trade_fetch_mode();
                let server = sources.server.clone();
                let data_path = data::data_path(Some("market_data/binance/"));

                if let Some(ref client) = server {
                    log::debug!(
                        "Trade fetch: using server at {} ({})",
                        client.base_url(),
                        ticker_info.exchange()
                    );
                } else if mode == TradeFetchMode::Server {
                    log::error!(
                        "Server mode selected but server URL is invalid, check Network Manager settings"
                    );
                    return Task::done(FetchUpdate::Error {
                        pane_id,
                        error: "Server mode selected but the server URL is invalid.".to_string(),
                        req_id: Some(req_id),
                    });
                } else if is_binance {
                    log::debug!(
                        "Trade fetch: using direct exchange API for {}",
                        ticker_info.exchange()
                    );
                } else if crate::trade_recorder::has_record(&ticker_info.ticker) {
                    log::debug!("Trade fetch: recorded trades for {}", ticker_info.ticker);
                } else {
                    log::warn!(
                        "Trade fetch via exchange API is only supported for Binance, got {}",
                        ticker_info.exchange()
                    );
                    return Task::done(FetchUpdate::Error {
                        pane_id,
                        error: format!(
                            "Trade fetch via exchange API is only supported for Binance, got {}",
                            ticker_info.exchange()
                        ),
                        req_id: Some(req_id),
                    });
                }

                let (task, handle) = Task::sip(
                    fetch_trades_paged(server, handles, ticker_info, from_time, to_time, data_path),
                    move |batch| {
                        let data = FetchedData::Trades {
                            batch,
                            req_id: Some(req_id),
                            until_time: to_time,
                            is_batches_done: false,
                            has_data: true,
                        };

                        FetchUpdate::Data {
                            pane_id,
                            data,
                            stream: trade_stream,
                        }
                    },
                    move |result| match result {
                        Ok(true) => FetchUpdate::Data {
                            pane_id,
                            data: FetchedData::Trades {
                                batch: Vec::new(),
                                req_id: Some(req_id),
                                until_time: to_time,
                                is_batches_done: true,
                                has_data: true,
                            },
                            stream: trade_stream,
                        },
                        Ok(false) => {
                            // Source returned no data for this range. Produce
                            // an empty batch so the dashboard calls mark_no_data.
                            FetchUpdate::Data {
                                pane_id,
                                data: FetchedData::Trades {
                                    batch: Vec::new(),
                                    req_id: Some(req_id),
                                    until_time: to_time,
                                    is_batches_done: true,
                                    has_data: false,
                                },
                                stream: trade_stream,
                            }
                        }
                        Err(err) => {
                            log::error!("Trade fetch failed: {err}");
                            FetchUpdate::Error {
                                pane_id,
                                error: err.ui_message(),
                                req_id: Some(req_id),
                            }
                        }
                    },
                )
                .abortable();

                on_fetch_handle(req_id, handle.abort_on_drop());

                return task;
            }
        }
    }

    Task::none()
}

pub fn request_fetch_many(
    sources: &DataSources,
    pane_id: Uuid,
    ready_streams: &[StreamKind],
    reqs: impl IntoIterator<Item = FetchSpec>,
    mut on_fetch_handle: impl FnMut(Uuid, Handle),
) -> Task<FetchUpdate> {
    Task::batch(reqs.into_iter().map(|spec| {
        request_fetch(
            sources,
            pane_id,
            ready_streams,
            spec.req_id,
            spec.fetch,
            spec.stream,
            spec.include_forming,
            &mut on_fetch_handle,
        )
    }))
}

pub fn open_interest_fetch_task(
    handles: AdapterHandles,
    pane_id: Uuid,
    stream: StreamKind,
    req_id: Option<Uuid>,
    range: Option<(UnixMs, UnixMs)>,
    on_fetch_handle: &mut impl FnMut(Uuid, Handle),
) -> Task<FetchUpdate> {
    let fetch_task = match stream {
        StreamKind::Kline {
            ticker_info,
            timeframe,
        } => {
            if !supports_open_interest(ticker_info, timeframe) {
                return Task::done(FetchUpdate::Error {
                    pane_id,
                    error: format!(
                        "Open Interest is not available for {}",
                        ticker_info.exchange()
                    ),
                    req_id,
                });
            }

            let fetch = async move {
                handles
                    .fetch_open_interest(ticker_info, timeframe, range)
                    .await
                    .map(|data| {
                        OpenInterestSeries::from_points(
                            data.into_iter().map(|point| (point.time, point.value)),
                        )
                    })
            };

            Task::perform(
                iced::futures::TryFutureExt::map_err(fetch, move |err| {
                    log::error!("Open Interest fetch failed: {err}");
                    err.ui_message()
                }),
                move |result| match result {
                    Ok(batch) => {
                        let data = FetchedData::OpenInterest {
                            series: batch,
                            req_id,
                        };
                        FetchUpdate::Data {
                            pane_id,
                            data,
                            stream,
                        }
                    }
                    Err(err) => FetchUpdate::Error {
                        pane_id,
                        error: err,
                        req_id,
                    },
                },
            )
        }
        _ => Task::none(),
    };

    let (task, handle) = fetch_task.abortable();
    if let Some(req_id) = req_id {
        on_fetch_handle(req_id, handle.abort_on_drop());
    }
    task
}

type CandlePageKey = (TickerInfo, Timeframe, UnixMs, UnixMs);
type SharedCandlePage = std::sync::Arc<tokio::sync::OnceCell<(KlinePage, UnixMs)>>;
type CandleRequests = FxHashMap<CandlePageKey, (std::time::Instant, SharedCandlePage)>;

async fn shared_primary_page(
    handles: &AdapterHandles,
    ticker: TickerInfo,
    timeframe: Timeframe,
    from: UnixMs,
    end: UnixMs,
) -> Result<(KlinePage, UnixMs), AdapterError> {
    use std::sync::{Arc, Mutex, OnceLock};
    use std::time::{Duration, Instant};
    static PAGES: OnceLock<Mutex<CandleRequests>> = OnceLock::new();
    let key = (ticker, timeframe, from, end);
    let now = Instant::now();
    let mut exact_only = false;
    loop {
        let (page_from, page) = {
            let mut pages = PAGES
                .get_or_init(Default::default)
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            pages.retain(|_, (created, slot)| {
                slot.get().is_none() && Arc::strong_count(slot) > 1
                    || now.saturating_duration_since(*created) < Duration::from_secs(4)
            });
            // Keep an exact entry when one exists. Otherwise a slightly wider page
            // reaching the same end can serve a second chart requesting the same tail.
            let candidate = (!exact_only && !pages.contains_key(&key))
                .then(|| {
                    pages
                        .keys()
                        .filter(|(market, tf, start, to)| {
                            *market == ticker
                                && *tf == timeframe
                                && *to == end
                                && *start < from
                                && *start >= from.offset_by_timeframe(timeframe, -64)
                        })
                        .max_by_key(|(_, _, start, _)| *start)
                        .copied()
                })
                .flatten();
            let selected = candidate.unwrap_or(key);
            (
                selected.2,
                Arc::clone(
                    &pages
                        .entry(selected)
                        .or_insert_with(|| (now, SharedCandlePage::default()))
                        .1,
                ),
            )
        };
        let result = page
            .get_or_try_init(|| async {
                let (result, earlier_until) = handles
                    .fetch_primary_klines_page(ticker, timeframe, page_from, end)
                    .await?;
                crate::kline_cache::remember_page(&ticker, timeframe, &result.data);
                Ok((result, earlier_until))
            })
            .await
            .cloned();
        if page_from == from {
            return result;
        }
        if let Ok((mut fetched, earlier_until)) = result
            && fetched.next_from > from
        {
            fetched.data.retain(|bar| bar.time >= from);
            return Ok((fetched, earlier_until));
        }
        // The shared page stopped before this range or failed. Try the exact range.
        exact_only = true;
    }
}

async fn recover_cfd_partial_bars(
    handles: &AdapterHandles,
    ticker: TickerInfo,
    timeframe: Timeframe,
    from: UnixMs,
    to: UnixMs,
) -> Vec<Kline> {
    use exchange::adapter::convert::{cfd_partial_bar_first_open, cfd_partial_bar_from_hours};
    let now = exchange::clock::now_ms();
    let starts: Vec<_> = crate::kline_cache::partial_session_starts(from, to, timeframe).collect();
    if starts.is_empty() {
        return Vec::new();
    }
    let cached = crate::kline_cache::load(&ticker, Timeframe::H1).unwrap_or_default();
    let mut recovered = Vec::new();
    let mut missing = Vec::new();
    for start in starts {
        if let Some(bar) = cfd_partial_bar_from_hours(start, timeframe, &cached, now) {
            recovered.push(bar);
        } else if let Some(reopen) =
            cfd_partial_bar_first_open(start, timeframe).filter(|&t| t <= now)
        {
            missing.push((start, reopen));
        }
    }
    let hour = Timeframe::H1.to_milliseconds();
    let width = timeframe.to_milliseconds();
    // Bound requests by the provider page size and share the H1 history with other charts.
    let mut remaining = missing.as_slice();
    while let Some(&(_, first)) = remaining.first() {
        let count = remaining.partition_point(|&(_, reopen)| reopen < first + 900 * hour);
        let (group, tail) = remaining.split_at(count);
        remaining = tail;
        let last = (group[group.len() - 1].0 + width).min(now.saturating_add(1));
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            handles.fetch_primary_klines_page(
                ticker,
                Timeframe::H1,
                UnixMs::new(first),
                UnixMs::new(last),
            ),
        )
        .await;
        if let Ok(Ok((page, _))) = result {
            for &(start, _) in group {
                if let Some(bar) = cfd_partial_bar_from_hours(start, timeframe, &page.data, now) {
                    recovered.push(bar);
                }
            }
            crate::kline_cache::remember_page(&ticker, Timeframe::H1, &page.data);
        }
    }
    recovered
}

fn fetch_klines_paged(
    handles: AdapterHandles,
    ticker_info: TickerInfo,
    timeframe: Timeframe,
    from_time: UnixMs,
    to_time: UnixMs,
    refresh_live_edge: bool,
) -> impl Straw<bool, Vec<Kline>, AdapterError> {
    sipper(async move |mut progress| {
        // A stale cache may need several provider pages. Refresh its live edge before
        // filling the middle so opening the chart doesn't leave it behind the market.
        let split =
            if refresh_live_edge && from_time < to_time.offset_by_timeframe(timeframe, -1000) {
                to_time.offset_by_timeframe(timeframe, -500).max(from_time)
            } else {
                from_time
            };
        let mut had_data = false;
        for (mut cursor, end) in [(split, to_time), (from_time, split)] {
            while cursor < end {
                let (page, earlier_until) = match shared_primary_page(
                    &handles,
                    ticker_info,
                    timeframe,
                    cursor,
                    end,
                )
                .await
                {
                    Ok(page) => page,
                    Err(error)
                        if exchange::adapter::convert::is_convert(&ticker_info.ticker)
                            && end.as_u64() <= exchange::adapter::convert::binance_bars_from() =>
                    {
                        // An older gold range can still be served by the spot history source.
                        let earlier = handles
                            .fetch_earlier_klines(ticker_info, timeframe, cursor, end)
                            .await;
                        if earlier.is_empty() {
                            return Err(error);
                        }
                        crate::kline_cache::remember_page(&ticker_info, timeframe, &earlier);
                        progress.send(earlier).await;
                        had_data = true;
                        break;
                    }
                    Err(error) => return Err(error),
                };
                let next_cursor = advance_kline_page(cursor, end, &page)?;
                // Deliver the exchange's bars before retrieving optional pre-listing history.
                if !page.data.is_empty() {
                    had_data = true;
                    progress.send(page.data).await;
                }
                if exchange::adapter::convert::is_convert(&ticker_info.ticker)
                    && exchange::adapter::convert::cfd_uses_session_hours(timeframe)
                {
                    let listing = UnixMs::new(exchange::adapter::convert::binance_bars_from());
                    let recovered = recover_cfd_partial_bars(
                        &handles,
                        ticker_info,
                        timeframe,
                        cursor.max(listing),
                        next_cursor,
                    )
                    .await;
                    if !recovered.is_empty() {
                        had_data = true;
                        crate::kline_cache::remember_page(&ticker_info, timeframe, &recovered);
                        progress.send(recovered).await;
                    }
                }
                let earlier = handles
                    .fetch_earlier_klines(ticker_info, timeframe, cursor, earlier_until)
                    .await;
                if !earlier.is_empty() {
                    had_data = true;
                    crate::kline_cache::remember_page(&ticker_info, timeframe, &earlier);
                    progress.send(earlier).await;
                }
                cursor = next_cursor;
            }
        }

        Ok(had_data)
    })
}

fn advance_kline_page(
    cursor: UnixMs,
    end: UnixMs,
    page: &KlinePage,
) -> Result<UnixMs, AdapterError> {
    if page.next_from <= cursor {
        return Err(AdapterError::ParseError(
            "Kline paging range did not advance".to_string(),
        ));
    }
    if page.next_from > end {
        return Err(AdapterError::ParseError(
            "Kline paging cursor exceeded requested end".to_string(),
        ));
    }
    Ok(page.next_from)
}

/// Fetch trades from the configured source using a single forward-paging
/// loop (oldest → newest).
///
/// Returns `Ok(true)` when at least one trade was received, `Ok(false)`
/// when the source confirmed the range has no data.
/// Windows of `from..to`, newest first: 15-minute windows of today (each paged from the
/// exchange's trade endpoint), then whole earlier days (each one daily archive file).
fn newest_first_windows(from: UnixMs, to: UnixMs) -> Vec<(UnixMs, UnixMs)> {
    const WINDOW: u64 = 15 * 60_000;
    const DAY: u64 = 86_400_000;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    let today = now - now % DAY;
    let (from, to) = (from.as_u64(), to.as_u64());
    let mut windows = Vec::new();
    let mut end = to;
    while end > from.max(today) {
        let start = end.saturating_sub(WINDOW).max(from.max(today));
        windows.push((UnixMs::new(start), UnixMs::new(end)));
        end = start;
    }
    while end > from {
        let start = (end - 1) - (end - 1) % DAY;
        windows.push((UnixMs::new(start.max(from)), UnixMs::new(end)));
        end = start;
    }
    windows
}

/// `[from, to)` from the trade-history endpoints by time, newest window first (the bars on
/// screen fill before the older ones).
async fn fetch_time_windows(
    handles: &AdapterHandles,
    ticker_info: TickerInfo,
    from_time: UnixMs,
    to_time: UnixMs,
    data_path: &PathBuf,
    progress: &mut sipper::Sender<Vec<Trade>>,
) -> Result<bool, AdapterError> {
    let mut had_data = false;
    for (start, end) in newest_first_windows(from_time, to_time) {
        let mut cursor = start;
        while cursor < end {
            let mut batch = handles
                .fetch_trades(ticker_info, cursor, Some(data_path.clone()))
                .await?;
            let next = batch.last().map(|t| t.time.saturating_add(1));
            batch.retain(|t| t.time >= start && t.time < end);
            if !batch.is_empty() {
                had_data = true;
                progress.send(batch).await;
            }
            match next {
                Some(next) if next > cursor => cursor = next,
                _ => break,
            }
        }
    }
    Ok(had_data)
}

/// Trades VAYNEX is missing between two kept ones (or a range end).
#[derive(Debug, Clone, Copy)]
struct TradeGap {
    /// The kept trade just before (id, time), if any.
    after: Option<(u64, u64)>,
    /// The kept trade just after (id, time), if any.
    before: Option<(u64, u64)>,
}

/// A gap's part in an earlier day from 3 hours on (or busy, see ARCHIVE_TRADES) comes from that
/// day's file (every trade of the day, with ids) instead of id pages (1000 trades each).
const ARCHIVE_GAP_MS: u64 = 3 * 3_600_000;

const DAY_MS: u64 = 86_400_000;

fn binance_usdm_rest_start(now: u64) -> u64 {
    // Binance counts the 48-hour window at the server. Leave room for request latency.
    now.saturating_sub(2 * DAY_MS - 5_000)
}

fn use_binance_trade_archive(day_start: u64, span: u64, busy: bool, rest_start: u64) -> bool {
    day_start < rest_start || span >= ARCHIVE_GAP_MS || busy
}
/// A day's part of a gap with this many trades or more comes from the day file (about 2 s of
/// download for a busy BTC day, against a page of 1000 trades every half second).
const ARCHIVE_TRADES: u128 = 40_000;

type TradeArchive = std::sync::Arc<[exchange::adapter::aggtrades::AggTrade]>;
type SharedTradeArchive = std::sync::Arc<tokio::sync::OnceCell<Option<TradeArchive>>>;
type TradeArchiveRequests =
    FxHashMap<(exchange::Ticker, u64), (std::time::Instant, SharedTradeArchive)>;

/// Share an archive download across gaps, chart panes and time frames for the same source.
async fn archive_day(info: TickerInfo, day: u64) -> Option<TradeArchive> {
    use std::sync::{Arc, Mutex, OnceLock};
    use std::time::{Duration, Instant};

    static ARCHIVES: OnceLock<Mutex<TradeArchiveRequests>> = OnceLock::new();
    let ticker = exchange::adapter::aggtrades::source_info(info).ticker;
    let key = (ticker, day);
    let now = Instant::now();
    let slot = {
        let mut archives = ARCHIVES
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        archives.retain(|_, (used, slot)| match slot.get() {
            Some(Some(_)) => now.saturating_duration_since(*used) < Duration::from_secs(90),
            Some(None) => now.saturating_duration_since(*used) < Duration::from_secs(1800),
            None => Arc::strong_count(slot) > 1,
        });
        if let Some((used, slot)) = archives.get_mut(&key) {
            if matches!(slot.get(), Some(Some(_))) {
                *used = now;
            }
            Arc::clone(slot)
        } else {
            // Retain two completed files at most, plus downloads that still have a reader.
            if let Some(oldest) = archives
                .iter()
                .filter(|(_, (_, slot))| matches!(slot.get(), Some(Some(_))))
                .map(|(key, (used, _))| (*used, *key))
                .min_by_key(|(used, _)| *used)
                .map(|(_, key)| key)
                .filter(|_| {
                    archives
                        .values()
                        .filter(|(_, slot)| matches!(slot.get(), Some(Some(_))))
                        .count()
                        >= 2
                })
            {
                archives.remove(&oldest);
            }
            let slot = SharedTradeArchive::default();
            archives.insert(key, (now, Arc::clone(&slot)));
            slot
        }
    };
    slot.get_or_init(|| async {
        let started = Instant::now();
        match exchange::adapter::aggtrades::fetch_day_archive(info, day).await {
            Ok(Some(trades)) if !trades.is_empty() => {
                log::info!(
                    "trade fetch {ticker}: day file {} with {} trades in {} ms",
                    day / DAY_MS,
                    trades.len(),
                    started.elapsed().as_millis()
                );
                Some(trades.into())
            }
            Err(err) => {
                log::warn!("trade fetch {ticker}: day file failed: {err}");
                None
            }
            Ok(_) => None,
        }
    })
    .await
    .clone()
}

/// Fill replay windows outside the recorder with the same trades used by live Footprint.
#[derive(Debug, Default)]
pub(crate) struct ReplayTrades {
    pub(crate) trades: Vec<Trade>,
    pub(crate) contiguous_spans: Vec<(u64, u64)>,
}

pub(crate) async fn replay_footprint_trades(
    info: TickerInfo,
    window: (u64, u64),
    focus: u64,
) -> ReplayTrades {
    use exchange::adapter::{aggtrades, convert};
    let source = aggtrades::source_info(info).ticker;
    let mut raw = tokio::task::spawn_blocking(move || {
        crate::trade_recorder::agg::load(&source, window.0, window.1)
    })
    .await
    .unwrap_or_default();
    let today = UnixMs::now().as_u64() / DAY_MS * DAY_MS;
    let mut day = window.0 / DAY_MS * DAY_MS;
    while is_trade_fetch_enabled() && day < window.1.min(today) {
        let end = (day + DAY_MS).min(window.1);
        let start = day.max(window.0);
        if (!convert::is_convert(&info.ticker) || end > convert::binance_bars_from())
            && !raw.iter().any(|trade| (start..end).contains(&trade.time))
            && let Some(archive) = archive_day(info, day).await
        {
            let span = archive
                .iter()
                .filter(|trade| (start..end).contains(&trade.time))
                .copied()
                .collect::<Vec<_>>();
            raw.extend_from_slice(&span);
            crate::trade_recorder::agg::keep(&source, span);
        }
        day += DAY_MS;
    }
    tokio::task::spawn_blocking(move || {
        raw.sort_by_key(|trade| (trade.time, trade.id));
        raw.dedup_by_key(|trade| trade.id);
        // Future trades must not crowd the replayed hour out of the render budget.
        const MAX_TRADES: usize = 500_000;
        let focus = raw.partition_point(|trade| trade.time < focus);
        let start = focus
            .saturating_sub(MAX_TRADES / 4)
            .min(raw.len().saturating_sub(MAX_TRADES));
        let end = (start + MAX_TRADES).min(raw.len());
        let raw = &raw[start..end];
        let mut contiguous_spans = Vec::new();
        for span in raw.chunk_by(|a, b| a.id.checked_add(1) == Some(b.id)) {
            if let Some((first, last)) = span.first().zip(span.last())
                && first.time < last.time
            {
                contiguous_spans.push((first.time, last.time));
            }
        }
        ReplayTrades {
            trades: aggtrades::to_trades(info, raw),
            contiguous_spans,
        }
    })
    .await
    .unwrap_or_default()
}

/// Recent executions for the live heatmap, kept separate from order-book snapshots.
pub(crate) async fn bookmap_recent_trades(
    handles: &AdapterHandles,
    ticker: TickerInfo,
    from: u64,
    until: u64,
    fetch: bool,
) -> Vec<Trade> {
    use exchange::adapter::aggtrades::{self, AggFrom, PAGE_LIMIT};
    let source = aggtrades::source_info(ticker).ticker;
    let mut raw = crate::trade_recorder::agg::load(&source, from, until);
    if fetch {
        // Share the existing proxy-aware Binance adapter and its rate limiter.
        // Start near the right edge, and bound work for fast symbols.
        let edge = handles
            .fetch_agg_trades(ticker, AggFrom::Time(until.saturating_sub(5_000)))
            .await;
        if let Ok(edge) = edge {
            let mut high = edge
                .iter()
                .find(|trade| trade.time >= until)
                .map(|trade| trade.id)
                .or_else(|| edge.last().map(|trade| trade.id.saturating_add(1)))
                .unwrap_or(0);
            raw.extend(edge);
            for _ in 0..16 {
                if high == 0 {
                    break;
                }
                let low = high.saturating_sub(PAGE_LIMIT as u64);
                let Ok(page) = handles.fetch_agg_trades(ticker, AggFrom::Id(low)).await else {
                    break;
                };
                let Some(first) = page.first() else { break };
                let finished = low == 0 || first.time <= from;
                raw.extend(page.into_iter().filter(|trade| trade.id < high));
                if finished {
                    break;
                }
                high = low;
            }
        }
    }
    raw.retain(|trade| (from..until).contains(&trade.time));
    raw.sort_unstable_by_key(|trade| trade.id);
    raw.dedup_by_key(|trade| trade.id);
    aggtrades::to_trades(ticker, &raw)
}

/// Trade pages from `cursor` up to the trade `stop_id` (else the time `stop_time`), kept and
/// sent (those from `shown_from` on). Returns where it stopped, the trades and pages fetched,
/// and whether any were sent.
#[allow(clippy::too_many_arguments)]
async fn page_walk(
    handles: &AdapterHandles,
    ticker_info: TickerInfo,
    source: &exchange::Ticker,
    mut cursor: exchange::adapter::aggtrades::AggFrom,
    stop_id: Option<u64>,
    start_time: u64,
    stop_time: u64,
    shown_from: u64,
    progress: &mut sipper::Sender<Vec<Trade>>,
) -> Result<(exchange::adapter::aggtrades::AggFrom, usize, usize, bool), AdapterError> {
    use crate::trade_recorder::agg;
    use exchange::adapter::aggtrades::{self, AggFrom};
    let (mut fetched, mut pages, mut had_data) = (0usize, 0usize, false);
    let rest_start = binance_usdm_rest_start(exchange::clock::now_ms());
    if stop_time <= rest_start {
        return Ok((cursor, 0, 0, false));
    }
    if start_time < rest_start {
        cursor = AggFrom::Time(rest_start);
    }
    if let AggFrom::Time(t) = cursor
        && t >= stop_time
    {
        return Ok((cursor, 0, 0, false));
    }
    // Newest first when the end's trade id is known (or found with one page): ids run without
    // holes, so the pages before it are known exactly, and the bars on screen (the newest) fill
    // first instead of last.
    let upper = match stop_id {
        Some(id) => Some(id),
        None => {
            let page = handles
                .fetch_agg_trades(
                    ticker_info,
                    AggFrom::Time(stop_time.saturating_sub(5_000).max(rest_start)),
                )
                .await?;
            pages += 1;
            match page.iter().find(|t| t.time >= stop_time) {
                Some(t) => Some(t.id),
                None if page.len() < aggtrades::PAGE_LIMIT => page.last().map(|t| t.id + 1),
                None => None,
            }
        }
    };
    if let Some(upper) = upper {
        let (lo_id, lo_time) = match cursor {
            AggFrom::Id(id) => (id, 0),
            AggFrom::Time(t) => {
                // Resolve the first ID from its time before reverse paging. An ID computed by
                // subtracting an entire page may belong to a day the endpoint no longer serves.
                let page = handles
                    .fetch_agg_trades(ticker_info, AggFrom::Time(t))
                    .await?;
                pages += 1;
                let Some(first) = page.iter().find(|trade| trade.time >= t) else {
                    return Ok((cursor, 0, pages, false));
                };
                (first.id, t)
            }
        };
        let mut hi = upper;
        while hi > lo_id {
            let start = hi.saturating_sub(aggtrades::PAGE_LIMIT as u64).max(lo_id);
            let page = handles
                .fetch_agg_trades(ticker_info, AggFrom::Id(start))
                .await?;
            pages += 1;
            if page.is_empty() {
                break;
            }
            let older_than_range = page.first().is_some_and(|t| t.time < lo_time);
            let new: Vec<_> = page
                .into_iter()
                // by id when the end's id is known: the trades just before it often share its
                // millisecond, and a time cut would drop them every time
                .filter(|t| {
                    t.id >= start
                        && t.id < hi
                        && (stop_id.is_some() || t.time < stop_time)
                        && t.time >= lo_time
                })
                .collect();
            let shown: Vec<_> = new
                .iter()
                .filter(|t| t.time >= shown_from)
                .copied()
                .collect();
            fetched += new.len();
            agg::keep(source, new);
            let trades = aggtrades::to_trades(ticker_info, &shown);
            if !trades.is_empty() {
                had_data = true;
                progress.send(trades).await;
            }
            if older_than_range || start == 0 {
                break;
            }
            hi = start;
        }
        return Ok((AggFrom::Id(upper), fetched, pages, had_data));
    }
    loop {
        let page = handles.fetch_agg_trades(ticker_info, cursor).await?;
        pages += 1;
        let full = page.len() >= aggtrades::PAGE_LIMIT;
        let Some(last_id) = page.last().map(|t| t.id) else {
            break;
        };
        let mut done = false;
        let mut new = Vec::with_capacity(page.len());
        for t in page {
            if stop_id.is_some_and(|id| t.id >= id) || t.time >= stop_time {
                done = true;
                break;
            }
            new.push(t);
        }
        if let Some(last) = new.last() {
            cursor = AggFrom::Id(last.id + 1);
        }
        let shown: Vec<_> = new
            .iter()
            .filter(|t| t.time >= shown_from)
            .copied()
            .collect();
        fetched += new.len();
        agg::keep(source, new);
        let trades = aggtrades::to_trades(ticker_info, &shown);
        if !trades.is_empty() {
            had_data = true;
            progress.send(trades).await;
        }
        if done || !full {
            break;
        }
        cursor = AggFrom::Id(last_id + 1);
    }
    Ok((cursor, fetched, pages, had_data))
}

/// Binance USD-M (and the XAUUSD CFD made from XAUUSDT): the trades kept on disk first (all at
/// once), then only the missing ones. Aggregate trade ids have no holes, so a jump between two
/// kept trades is exactly the trades VAYNEX did not see (it was closed, or the connection
/// dropped); a quiet market has no jump and nothing is fetched. Fetched trades are kept too.
async fn fetch_binance_kept(
    handles: &AdapterHandles,
    ticker_info: TickerInfo,
    from: u64,
    to: u64,
    progress: &mut sipper::Sender<Vec<Trade>>,
) -> Result<bool, AdapterError> {
    use crate::trade_recorder::agg;
    use exchange::adapter::aggtrades::{self, AggFrom};

    const MARGIN: u64 = 10 * 60_000;
    if to <= from {
        return Ok(false);
    }
    let started = std::time::Instant::now();
    let source = aggtrades::source_info(ticker_info).ticker;

    // 1. Where the kept trades have holes: one day at a time, newest first (two weeks of a busy
    //    market is tens of millions of trades), a few minutes around the range so its ends show
    //    whether they are complete. Nothing is sent yet.
    let at = |t: &aggtrades::AggTrade| (t.id, t.time);
    let (lo, hi) = (from.saturating_sub(MARGIN), to.saturating_add(MARGIN));
    let mut prev: Option<aggtrades::AggTrade> = None;
    let mut next: Option<aggtrades::AggTrade> = None;
    let mut first: Option<aggtrades::AggTrade> = None;
    let mut last: Option<aggtrades::AggTrade> = None;
    let mut gaps = Vec::new();
    let mut day = (hi - 1) - (hi - 1) % DAY_MS;
    loop {
        let kept = agg::load(&source, day.max(lo), (day + DAY_MS).min(hi));
        if prev.is_none() {
            prev = kept.iter().rev().find(|t| t.time < from).copied();
        }
        if let Some(n) = kept.iter().find(|t| t.time >= to) {
            next = Some(*n);
        }
        let mut inside = kept.iter().filter(|t| t.time >= from && t.time < to);
        let oldest = inside.next().copied();
        let mut previous = oldest;
        for t in inside {
            if let Some(p) = previous
                && t.id > p.id + 1
            {
                gaps.push(TradeGap {
                    after: Some(at(&p)),
                    before: Some(at(t)),
                });
            }
            previous = Some(*t);
        }
        let newest = previous;
        if let (Some(older), Some(newer)) = (newest, first)
            && newer.id > older.id + 1
        {
            gaps.push(TradeGap {
                after: Some(at(&older)),
                before: Some(at(&newer)),
            });
        }
        if last.is_none() {
            last = newest;
        }
        if oldest.is_some() {
            first = oldest;
        }
        if day <= lo {
            break;
        }
        day -= DAY_MS;
    }
    match (first, last) {
        (Some(first), Some(last)) => {
            if !prev.is_some_and(|p| p.id + 1 == first.id) {
                gaps.push(TradeGap {
                    after: prev.as_ref().map(at),
                    before: Some(at(&first)),
                });
            }
            if !next.is_some_and(|n| n.id == last.id + 1) {
                gaps.push(TradeGap {
                    after: Some(at(&last)),
                    before: next.as_ref().map(at),
                });
            }
        }
        _ => {
            if !prev.zip(next).is_some_and(|(p, n)| p.id + 1 == n.id) {
                gaps.push(TradeGap {
                    after: prev.as_ref().map(at),
                    before: next.as_ref().map(at),
                });
            }
        }
    }
    // newest first
    gaps.sort_by_key(|g| std::cmp::Reverse(g.after.map_or(0, |(_, t)| t + 1)));
    let scan_ms = started.elapsed().as_millis();

    // 2. Everything in time order from the newest bar back: a kept stretch from disk, then the
    //    hole below it (its newest part first), then the next kept stretch, and so on, so the
    //    bars fill from the live one backwards without skipping any.
    let now = exchange::clock::now_ms();
    let today = now - now % DAY_MS;
    let rest_start = binance_usdm_rest_start(now);
    let (mut sent, mut pages, mut fetched, mut archived, mut day_files) =
        (0usize, 0usize, 0usize, 0usize, 0usize);
    let mut had_data = false;
    let mut upper = to;
    let mut upper_min_id: Option<u64> = None;
    for gap in &gaps {
        let g_start = gap.after.map_or(from, |(_, t)| t.max(from));
        let g_end = gap.before.map_or(to, |(_, t)| t.min(to));
        // the kept stretch above the hole
        if let Some(before) = gap.before {
            let n = send_kept(
                &source,
                ticker_info,
                g_end,
                upper,
                Some(before.0),
                upper_min_id.map(|id| id.saturating_sub(1)),
                progress,
            )
            .await;
            sent += n;
            had_data |= n > 0;
        }
        upper = g_start;
        upper_min_id = None;
        let after_id = gap.after.map(|(id, _)| id);
        let stop_id = gap.before.map(|(id, _)| id);
        // Past slices outside Binance's REST window always need their daily archive.
        let missing = gap
            .after
            .zip(gap.before)
            .map(|((a, _), (b, _))| b.saturating_sub(a + 1));
        let mut file_days: Vec<u64> = Vec::new();
        let mut d = g_start - g_start % DAY_MS;
        while d < g_end.min(today) {
            let day_start = g_start.max(d);
            let span = g_end.min(d + DAY_MS) - day_start;
            let busy = missing.is_some_and(|m| {
                m as u128 * span as u128 / g_end.saturating_sub(g_start).max(1) as u128
                    >= ARCHIVE_TRADES
            });
            if use_binance_trade_archive(day_start, span, busy, rest_start) {
                file_days.push(d);
            }
            d += DAY_MS;
        }
        // the newest part of the hole (today, the part after the last day file) by pages
        let tail_from = file_days.last().map(|d| d + DAY_MS);
        let tail_cursor = match (tail_from, after_id) {
            (Some(t), _) if t > g_start => AggFrom::Time(t),
            (_, Some(id)) => AggFrom::Id(id + 1),
            _ => AggFrom::Time(from),
        };
        if tail_from.is_none_or(|t| t < g_end) {
            let (_, n, p, data) = page_walk(
                handles,
                ticker_info,
                &source,
                tail_cursor,
                stop_id,
                tail_from.unwrap_or(g_start),
                g_end,
                from,
                progress,
            )
            .await?;
            fetched += n;
            pages += p;
            had_data |= data;
        }
        // then the day files, newest first (a day not published yet: by pages)
        for &d in file_days.iter().rev() {
            let day_end = (d + DAY_MS).min(g_end);
            let day_start = d.max(g_start);
            match archive_day(ticker_info, d).await {
                Some(file) => {
                    day_files += 1;
                    let new: Vec<_> = file
                        .iter()
                        .copied()
                        .filter(|t| t.time >= day_start && t.time < day_end)
                        .filter(|t| {
                            after_id.is_none_or(|id| t.id > id)
                                && stop_id.is_none_or(|id| t.id < id)
                        })
                        .collect();
                    archived += new.len();
                    let shown: Vec<_> = new
                        .iter()
                        .filter(|t| t.time >= from && t.time < to)
                        .copied()
                        .collect();
                    for chunk in shown.rchunks(50_000) {
                        let trades = aggtrades::to_trades(ticker_info, chunk);
                        if !trades.is_empty() {
                            had_data = true;
                            progress.send(trades).await;
                        }
                    }
                    if d >= agg::oldest_kept_day(now) {
                        agg::keep(&source, new);
                    }
                }
                None => {
                    let cursor = if d <= g_start {
                        after_id.map_or(AggFrom::Time(from), |id| AggFrom::Id(id + 1))
                    } else {
                        AggFrom::Time(d)
                    };
                    let (_, n, p, data) = page_walk(
                        handles,
                        ticker_info,
                        &source,
                        cursor,
                        stop_id.filter(|_| day_end == g_end),
                        day_start,
                        day_end,
                        from,
                        progress,
                    )
                    .await?;
                    fetched += n;
                    pages += p;
                    had_data |= data;
                }
            }
        }
        // the oldest part of the hole, before its first day file, by pages
        if let Some(&oldest_file) = file_days.first()
            && oldest_file > g_start
        {
            let cursor = after_id.map_or(AggFrom::Time(from), |id| AggFrom::Id(id + 1));
            let (_, n, p, data) = page_walk(
                handles,
                ticker_info,
                &source,
                cursor,
                None,
                g_start,
                oldest_file,
                from,
                progress,
            )
            .await?;
            fetched += n;
            pages += p;
            had_data |= data;
        }
        // the kept stretch below continues from the trade before the hole
        if let Some((id, t)) = gap.after {
            upper = t.saturating_add(1).max(from);
            upper_min_id = Some(id + 1);
        }
    }
    // the oldest kept stretch
    if upper > from {
        let n = send_kept(
            &source,
            ticker_info,
            from,
            upper,
            None,
            upper_min_id.map(|id| id.saturating_sub(1)),
            progress,
        )
        .await;
        sent += n;
        had_data |= n > 0;
    }
    log::info!(
        "trade fetch {} [{from}, {to}): {sent} kept trades from disk (scan {scan_ms} ms), {} gaps -> {day_files} day files ({archived} trades) + {pages} pages ({fetched} trades), done in {} ms",
        ticker_info.ticker,
        gaps.len(),
        started.elapsed().as_millis()
    );
    Ok(had_data)
}

/// The kept trades of `[from, to)` (ids from `min_id`, up to `max_id`), newest first, in chunks.
/// Returns how many were sent.
async fn send_kept(
    source: &exchange::Ticker,
    ticker_info: TickerInfo,
    from: u64,
    to: u64,
    min_id: Option<u64>,
    max_id: Option<u64>,
    progress: &mut sipper::Sender<Vec<Trade>>,
) -> usize {
    use crate::trade_recorder::agg;
    use exchange::adapter::aggtrades;
    if to <= from {
        return 0;
    }
    let mut sent = 0;
    let mut day = (to - 1) - (to - 1) % DAY_MS;
    loop {
        let kept: Vec<_> = agg::load(source, day.max(from), (day + DAY_MS).min(to))
            .into_iter()
            .filter(|t| min_id.is_none_or(|id| t.id >= id) && max_id.is_none_or(|id| t.id <= id))
            .collect();
        for chunk in kept.rchunks(50_000) {
            let trades = aggtrades::to_trades(ticker_info, chunk);
            if !trades.is_empty() {
                sent += trades.len();
                progress.send(trades).await;
            }
        }
        if day <= from {
            break;
        }
        day -= DAY_MS;
    }
    sent
}

pub fn fetch_trades_paged(
    server: Option<ServerClient>,
    handles: AdapterHandles,
    ticker_info: TickerInfo,
    from_time: UnixMs,
    to_time: UnixMs,
    data_path: PathBuf,
) -> impl Straw<bool, Vec<Trade>, AdapterError> {
    sipper(async move |mut progress| {
        let mut cursor = from_time;
        let mut had_data = false;

        while cursor < to_time {
            let prev_cursor = cursor;

            if let Some(ref client) = server {
                let mut parsed = client
                    .fetch_trades_arrow(ticker_info, cursor, to_time, ARROW_LIMIT)
                    .await?;
                parsed.trades.retain(|trade| trade.time < to_time);

                let is_empty = parsed.raw_row_count == 0;
                if !is_empty {
                    had_data = had_data || !parsed.trades.is_empty();
                    cursor = parsed.last_ts.map_or(cursor, |t| t.saturating_add(1));
                }
                if !parsed.trades.is_empty() {
                    progress.send(parsed.trades).await;
                }
                if is_empty {
                    break;
                }
            } else if crate::trade_recorder::needs_recording(ticker_info.exchange()) {
                // the exchange keeps no trade history: what VAYNEX recorded, newest day first
                let days = crate::trade_recorder::days_newest_first(
                    &ticker_info.ticker,
                    from_time,
                    to_time,
                );
                for day in days {
                    had_data = true;
                    for chunk in day.chunks(50_000) {
                        progress.send(chunk.to_vec()).await;
                    }
                }
                break;
            } else if crate::trade_recorder::agg::covers(
                exchange::adapter::aggtrades::source_info(ticker_info).exchange(),
            ) {
                had_data = fetch_binance_kept(
                    &handles,
                    ticker_info,
                    from_time.as_u64(),
                    to_time.as_u64(),
                    &mut progress,
                )
                .await?;
                break;
            } else {
                had_data = fetch_time_windows(
                    &handles,
                    ticker_info,
                    from_time,
                    to_time,
                    &data_path,
                    &mut progress,
                )
                .await?;
                break;
            }

            if cursor <= prev_cursor {
                log::error!(
                    "paging cursor did not advance past {prev_cursor:?} despite a non-empty response; \
             aborting to avoid an infinite loop (source may be malformed)"
                );
                return Err(AdapterError::ParseError(
                    "Source may be malformed. Check logs for details.".to_string(),
                ));
            }
        }

        Ok(had_data)
    })
}

#[cfg(test)]
mod binance_history_tests {
    use super::*;

    #[test]
    fn old_short_gaps_use_archives_but_recent_short_gaps_use_rest() {
        let now = 100 * DAY_MS + 17 * 3_600_000;
        let rest_start = binance_usdm_rest_start(now);
        let five_minutes = 5 * 60_000;
        assert!(use_binance_trade_archive(
            rest_start - 1,
            five_minutes,
            false,
            rest_start
        ));
        assert!(!use_binance_trade_archive(
            rest_start,
            five_minutes,
            false,
            rest_start
        ));
        assert!(use_binance_trade_archive(
            rest_start,
            ARCHIVE_GAP_MS,
            false,
            rest_start
        ));
        assert!(use_binance_trade_archive(
            rest_start,
            five_minutes,
            true,
            rest_start
        ));
    }
}
