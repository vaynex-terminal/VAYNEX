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
    /// The candle endpoint answered. The chart may still find an unresolved gap.
    KlineFinished {
        retry_at: u64,
        empty: bool,
    },
    /// The fetch failed (network error, parse error, etc.).
    Failed(u64),
}

#[derive(Default)]
pub struct RequestHandler {
    requests: FxHashMap<Uuid, FetchRequest>,
}

impl RequestHandler {
    const RETRY_AFTER_MS: u64 = 30_000;
    const PARTIAL_KLINE_RETRY_MS: u64 = 120_000;
    const EMPTY_KLINE_RETRY_MS: u64 = 60 * 60_000;

    pub fn can_repair_klines(&self, range: FetchRange, now: u64) -> bool {
        self.requests.values().all(|existing| {
            if !matches!(existing.fetch_type, FetchRange::Kline(..)) {
                return true;
            }
            match existing.status {
                RequestStatus::Pending => false,
                RequestStatus::KlineFinished { retry_at, .. } => {
                    !existing.same_with_range(&range) || now >= retry_at
                }
                RequestStatus::Failed(at) => {
                    !existing.overlaps(&range) || now.saturating_sub(at) > Self::RETRY_AFTER_MS
                }
                _ => true,
            }
        })
    }

    pub fn add_request(&mut self, fetch: FetchRange) -> Result<Option<Uuid>, ReqError> {
        if matches!(fetch, FetchRange::Kline(..)) {
            let now = exchange::clock::now_ms();
            self.requests.retain(|_, previous| {
                !matches!(previous.status, RequestStatus::KlineFinished { retry_at, .. } if now >= retry_at)
            });
        }
        let request = FetchRequest::new(fetch);
        let id = Uuid::new_v4();

        if let Some((existing_id, status)) = self.requests.iter().find_map(|(k, v)| {
            if v.same_with(&request) {
                Some((*k, v.status.clone()))
            } else {
                None
            }
        }) {
            if self.requests[&existing_id].opening_trade_limited() {
                return Ok(None);
            }
            match status {
                RequestStatus::Completed | RequestStatus::KlineFinished { .. } => return Ok(None),
                RequestStatus::NoData => return Err(ReqError::NoData),
                RequestStatus::Pending if !is_history_fetch(&fetch) => {
                    return Err(ReqError::Overlaps);
                }
                RequestStatus::Failed(ts)
                    if !is_history_fetch(&fetch)
                        || self.requests[&existing_id].reconnect_ids.is_some() =>
                {
                    let now_ms = exchange::clock::now_ms();
                    if now_ms.saturating_sub(ts) > Self::RETRY_AFTER_MS {
                        if let Some(existing) = self.requests.get_mut(&existing_id) {
                            existing.status = RequestStatus::Pending;
                            existing.last_trade_progress = std::time::Instant::now();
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
                if !existing.overlaps(&fetch) || existing.opening_trade_limited() {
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

    pub(crate) fn opening_trade_limit(&self) -> Option<OpeningTradeLimit> {
        self.requests
            .values()
            .find_map(FetchRequest::opening_trade_limit)
    }

    pub(crate) fn trade_delivery(&mut self, id: Uuid) -> Option<TradeDelivery> {
        let request = self.requests.get_mut(&id)?;
        Some(
            request
                .trade_delivery
                .get_or_insert_with(TradeDelivery::default)
                .clone(),
        )
    }

    pub fn reconnect_ids(&mut self, id: Uuid, new: Option<(u64, u64)>) -> Option<(u64, u64)> {
        let request = self.requests.get_mut(&id)?;
        request.reconnect_ids = new.or(request.reconnect_ids);
        request.reconnect_ids
    }

    pub fn failed_trade_range(&self, from: UnixMs, to: UnixMs) -> Option<FetchRange> {
        self.requests
            .values()
            .filter_map(|request| match (request.fetch_type, &request.status) {
                (FetchRange::Trades(start, end), RequestStatus::Failed(_))
                    if start < to && from < end && !request.opening_trade_limited() =>
                {
                    Some((end, request.fetch_type))
                }
                _ => None,
            })
            .max_by_key(|(end, _)| *end)
            .map(|(_, range)| range)
    }

    pub fn has_pending_trade_fetch(&self) -> bool {
        self.requests.values().any(|request| {
            request.status == RequestStatus::Pending
                && matches!(request.fetch_type, FetchRange::Trades(..))
        })
    }

    pub fn has_pending_trade_overlap(&self, from: UnixMs, to: UnixMs) -> bool {
        self.pending_ranges().any(
            |range| matches!(range, FetchRange::Trades(start, end) if start < to && from < end),
        )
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

    pub(crate) fn candle_request_statuses(
        &self,
        now: u64,
    ) -> impl Iterator<Item = (UnixMs, UnixMs, &'static str)> + '_ {
        self.requests.values().filter_map(move |request| {
            let FetchRange::Kline(from, until) = request.fetch_type else {
                return None;
            };
            let status = match request.status {
                RequestStatus::Pending => "Repairing",
                RequestStatus::KlineFinished { retry_at, empty } if now < retry_at => {
                    if empty {
                        "Source returned no candles"
                    } else {
                        "Partial reply · waiting to retry"
                    }
                }
                RequestStatus::Failed(at) if now.saturating_sub(at) <= Self::RETRY_AFTER_MS => {
                    "Request failed · waiting to retry"
                }
                _ => return None,
            };
            Some((from, until, status))
        })
    }

    pub fn pending_trade_progress(&self) -> Option<(usize, std::time::Duration)> {
        self.requests.values().find_map(|request| {
            (request.status == RequestStatus::Pending
                && matches!(request.fetch_type, FetchRange::Trades(..)))
            .then(|| {
                (
                    request.received_trades,
                    request.last_trade_progress.elapsed(),
                )
            })
        })
    }

    pub(crate) fn trade_history_issue(&self, from: UnixMs, to: UnixMs) -> Option<&'static str> {
        self.requests
            .values()
            .filter(|request| {
                matches!(request.fetch_type, FetchRange::Trades(start, end) if start < to && from < end)
            })
            .filter_map(|request| match request.status {
                RequestStatus::Failed(_) => Some((0, "Trade history incomplete · retrying when available")),
                RequestStatus::NoData => Some((1, "No trade history returned for part of this view")),
                _ => None,
            })
            .min_by_key(|(priority, _)| *priority)
            .map(|(_, label)| label)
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

        if count > 0 {
            if request.received_trades == 0 && std::env::var_os("VAYNEX_PROFILE_CHARTS").is_some() {
                log::info!(
                    "perf: Footprint first trade batch ({count} trades) applied in {} ms",
                    request.last_trade_progress.elapsed().as_millis()
                );
            }
            request.received_trades = request.received_trades.saturating_add(count);
            request.last_trade_progress = std::time::Instant::now();
        }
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

        request.status = if matches!(request.fetch_type, FetchRange::Kline(..)) {
            RequestStatus::KlineFinished {
                retry_at: exchange::clock::now_ms().saturating_add(Self::PARTIAL_KLINE_RETRY_MS),
                empty: false,
            }
        } else {
            RequestStatus::Completed
        };
        request.trade_delivery = None;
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
    /// empty result. Candle ranges can be checked again after their cooldown.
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
        request.status = if matches!(request.fetch_type, FetchRange::Kline(..)) {
            RequestStatus::KlineFinished {
                retry_at: exchange::clock::now_ms().saturating_add(Self::EMPTY_KLINE_RETRY_MS),
                empty: true,
            }
        } else {
            RequestStatus::NoData
        };
        request.trade_delivery = None;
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
    last_trade_progress: std::time::Instant,
    trade_delivery: Option<TradeDelivery>,
    reconnect_ids: Option<(u64, u64)>,
}

impl FetchRequest {
    fn opening_trade_limited(&self) -> bool {
        self.opening_trade_limit().is_some()
    }

    fn opening_trade_limit(&self) -> Option<OpeningTradeLimit> {
        self.trade_delivery.as_ref()?.opening_limit()
    }

    fn new(fetch_type: FetchRange) -> Self {
        FetchRequest {
            fetch_type,
            status: RequestStatus::Pending,
            received_trades: 0,
            last_trade_progress: std::time::Instant::now(),
            trade_delivery: None,
            reconnect_ids: None,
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
    pub prefer_cached_trades: bool,
    pub(crate) trade_delivery: Option<TradeDelivery>,
    pub(crate) reconnect_ids: Option<(u64, u64)>,
    background_warmup: bool,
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
            prefer_cached_trades: false,
            trade_delivery: None,
            reconnect_ids: None,
            background_warmup: true,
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
            prefer_cached_trades: false,
            trade_delivery: None,
            reconnect_ids: None,
            background_warmup: false,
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
            prefer_cached_trades: self.prefer_cached_trades,
            trade_delivery: self.trade_delivery.clone(),
            reconnect_ids: self.reconnect_ids,
            background_warmup: self.background_warmup,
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
    spec: FetchSpec,
    on_fetch_handle: &mut impl FnMut(Uuid, Handle),
) -> Task<FetchUpdate> {
    let FetchSpec {
        req_id,
        fetch,
        stream,
        include_forming,
        prefer_cached_trades,
        trade_delivery,
        reconnect_ids,
        background_warmup,
    } = spec;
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
                        background_warmup,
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
                let data_path = data::market_cache_path("market_data/binance/");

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
                    fetch_trades_paged(
                        server,
                        handles,
                        ticker_info,
                        from_time,
                        to_time,
                        data_path,
                        prefer_cached_trades,
                        trade_delivery,
                        reconnect_ids,
                    ),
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
    Task::batch(
        reqs.into_iter()
            .map(|spec| request_fetch(sources, pane_id, ready_streams, spec, &mut on_fetch_handle)),
    )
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
                // A tab opened a few seconds later can reuse the same successful tail.
                // The live stream keeps its forming candle current.
                let reuse = match slot.get() {
                    Some((page, _)) if !page.data.is_empty() => Duration::from_secs(20),
                    _ => Duration::from_secs(4),
                };
                slot.get().is_none() && Arc::strong_count(slot) > 1
                    || now.saturating_duration_since(*created) < reuse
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
                if std::env::var_os("VAYNEX_PROFILE_CHARTS").is_some() {
                    log::info!("perf: candle upstream {timeframe} {from:?}..{end:?}");
                }
                let (result, earlier_until) = handles
                    .fetch_primary_klines_page(ticker, timeframe, page_from, end)
                    .await?;
                crate::kline_cache::remember_page(&ticker, timeframe, &result.data);
                Ok((result, earlier_until))
            })
            .await
            .cloned();
        if std::env::var_os("VAYNEX_PROFILE_CHARTS").is_some() {
            log::info!("perf: candle consumer {timeframe} {from:?}..{end:?}");
        }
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
            shared_primary_page(
                handles,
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
    background_warmup: bool,
) -> impl Straw<bool, Vec<Kline>, AdapterError> {
    sipper(async move |mut progress| {
        off_the_window().await;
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
                if !background_warmup
                    && exchange::adapter::convert::is_gold(&ticker_info.ticker)
                    && end.as_u64() <= exchange::adapter::convert::binance_bars_from()
                {
                    // Before the handoff this chart uses spot bid candles. Reading the
                    // archive directly also avoids a network request for a local repair.
                    let earlier = exchange::adapter::convert::gold_archive_klines(
                        timeframe,
                        cursor.as_u64(),
                        end.as_u64(),
                    )
                    .await?;
                    if !earlier.is_empty() {
                        crate::kline_cache::remember_page(&ticker_info, timeframe, &earlier);
                        progress.send(earlier).await;
                        had_data = true;
                    }
                    break;
                }
                let (page, earlier_until) =
                    shared_primary_page(&handles, ticker_info, timeframe, cursor, end).await?;
                let next_cursor = advance_kline_page(cursor, end, &page)?;
                // Deliver the exchange's bars before retrieving optional pre-listing history.
                if !page.data.is_empty() {
                    had_data = true;
                    progress.send(page.data).await;
                }
                if exchange::adapter::convert::is_convert(&ticker_info.ticker)
                    && exchange::adapter::convert::cfd_uses_session_hours(timeframe)
                {
                    let listing =
                        UnixMs::new(exchange::adapter::convert::bars_from(&ticker_info.ticker));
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
                // Other timeframes only need their recent exchange candles. Archived
                // history is loaded when requested by the active chart or Replay.
                if !background_warmup && cursor < earlier_until {
                    let earlier = handles
                        .fetch_earlier_klines(ticker_info, timeframe, cursor, earlier_until)
                        .await;
                    if !earlier.is_empty() {
                        had_data = true;
                        crate::kline_cache::remember_page(&ticker_info, timeframe, &earlier);
                        progress.send(earlier).await;
                    }
                }
                cursor = next_cursor;
            }
        }
        if to_time.as_u64() + timeframe.to_milliseconds() >= exchange::clock::now_ms() {
            crate::kline_cache::note_repair(&ticker_info, timeframe, from_time);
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
    let now = exchange::clock::now_ms();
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

impl TradeGap {
    fn page_ids(self, from: u64, to: u64) -> (Option<u64>, Option<u64>) {
        // Keep an ID boundary only inside the requested time interval. In particular,
        // a live trade after the requested end cannot provide the exclusive end ID.
        (
            self.after
                .filter(|&(_, time)| time >= from)
                .map(|(id, _)| id),
            self.before.filter(|&(_, time)| time < to).map(|(id, _)| id),
        )
    }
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

/// A time Footprint never displays off-session CFD trades. Keep those hours out
/// of repair requests while preserving raw Binance history for native charts.
fn cfd_trade_repair_spans(start: u64, end: u64, include_end_ids: bool) -> Vec<(u64, u64)> {
    use exchange::adapter::convert::cfd_closed;
    const HOUR: u64 = 3_600_000;
    if start == end {
        return (include_end_ids && !cfd_closed(start))
            .then_some((start, end))
            .into_iter()
            .collect();
    }
    let mut spans: Vec<(u64, u64)> = Vec::new();
    let mut cursor = start;
    while cursor < end {
        let next = (cursor - cursor % HOUR).saturating_add(HOUR).min(end);
        if !cfd_closed(cursor) {
            if let Some(last) = spans.last_mut().filter(|last| last.1 == cursor) {
                last.1 = next;
            } else {
                spans.push((cursor, next));
            }
        }
        cursor = next;
    }
    if include_end_ids && !cfd_closed(end) && spans.last().is_none_or(|span| span.1 < end) {
        // At the reopen millisecond, earlier IDs can precede the first cached ID.
        spans.push((end, end));
    }
    spans
}
/// A day's part of a gap with this many trades or more comes from the day file (about 2 s of
/// download for a busy BTC day, against a page of 1000 trades every half second).
const ARCHIVE_TRADES: u128 = 40_000;

type TradeArchive = std::sync::Arc<[exchange::adapter::aggtrades::AggTrade]>;

fn archived_repair_rows(
    archive: &[exchange::adapter::aggtrades::AggTrade],
    start: u64,
    end: u64,
    after_id: Option<u64>,
    stop_id: Option<u64>,
) -> Option<&[exchange::adapter::aggtrades::AggTrade]> {
    let left =
        archive.partition_point(|row| row.time < start || after_id.is_some_and(|id| row.id <= id));
    let right = archive.partition_point(|row| stop_id.map_or(row.time < end, |id| row.id < id));
    let rows = archive.get(left..right)?;
    if let (Some(after), Some(stop)) = (after_id, stop_id)
        && stop.saturating_sub(after.saturating_add(1)) != rows.len() as u64
    {
        return None;
    }
    if let Some(first) = rows.first().filter(|_| after_id.is_some())
        && after_id.and_then(|id| id.checked_add(1)) != Some(first.id)
    {
        return None;
    }
    if let Some(last) = rows.last().filter(|_| stop_id.is_some())
        && last.id.checked_add(1) != stop_id
    {
        return None;
    }
    Some(rows)
}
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
            Ok(Some(trades))
                if !trades.is_empty()
                    && trades
                        .iter()
                        .all(|row| (day..day + DAY_MS).contains(&row.time))
                    && trades.windows(2).all(|pair| {
                        pair[0].id.checked_add(1) == Some(pair[1].id)
                            && pair[0].time <= pair[1].time
                    }) =>
            {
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
            Ok(Some(_)) => {
                log::warn!(
                    "trade fetch {ticker}: daily archive {} is incomplete",
                    day / DAY_MS
                );
                None
            }
            Ok(None) => None,
        }
    })
    .await
    .clone()
}

/// Keeps the trades of a past UTC day this PC lacks, from Binance's file of it: how many were
/// added, or None without a (whole) file.
pub(crate) async fn fill_day(info: TickerInfo, day: u64) -> Option<usize> {
    use crate::trade_recorder::agg;
    let source = exchange::adapter::aggtrades::source_info(info).ticker;
    let archive = archive_day(info, day).await?;
    tokio::task::spawn_blocking(move || {
        let held: rustc_hash::FxHashSet<u64> = agg::load(&source, day, day + DAY_MS)
            .iter()
            .map(|trade| trade.id)
            .collect();
        let new: Vec<_> = archive
            .iter()
            .filter(|trade| !held.contains(&trade.id))
            .copied()
            .collect();
        let count = new.len();
        agg::keep(&source, new);
        agg::flush();
        count
    })
    .await
    .ok()
}

/// Fill replay windows outside the recorder with the same trades used by live Footprint.
#[derive(Debug, Default)]
pub(crate) struct ReplayTrades {
    pub(crate) trades: Vec<Trade>,
    pub(crate) contiguous_spans: Vec<(u64, u64)>,
    pub(crate) over_budget: bool,
}

fn replay_trade_range_complete<'a>(
    mut trades: impl Iterator<Item = &'a exchange::adapter::aggtrades::AggTrade>,
    start: u64,
    end: u64,
) -> bool {
    let Some(first) = trades.next() else {
        return false;
    };
    let mut previous = first;
    first.time <= start
        && trades.all(|trade| {
            let adjacent =
                previous.id.checked_add(1) == Some(trade.id) && previous.time <= trade.time;
            previous = trade;
            adjacent
        })
        && previous.time >= end
}

pub(crate) async fn replay_footprint_trades(
    handles: AdapterHandles,
    info: TickerInfo,
    window: (u64, u64),
    focus: u64,
    full_bar: bool,
) -> ReplayTrades {
    use exchange::adapter::{aggtrades, convert};
    const MAX_TRADES: usize = 500_000;
    let source = aggtrades::source_info(info).ticker;
    let loaded = tokio::task::spawn_blocking(move || {
        let limit = if full_bar { MAX_TRADES } else { usize::MAX };
        crate::trade_recorder::agg::load_bounded(&source, window.0, window.1, limit)
    })
    .await;
    let mut raw = match loaded {
        Ok(Some(raw)) => raw,
        Ok(None) => {
            return ReplayTrades {
                over_budget: true,
                ..ReplayTrades::default()
            };
        }
        Err(_) => return ReplayTrades::default(),
    };
    let today = UnixMs::now().as_u64() / DAY_MS * DAY_MS;
    let mut day = window.0 / DAY_MS * DAY_MS;
    while is_trade_fetch_enabled() && day < window.1.min(today) {
        let end = (day + DAY_MS).min(window.1);
        let start = day.max(window.0);
        let local = raw
            .iter()
            .filter(|trade| (start..end).contains(&trade.time));
        // Adjacent days prove the midnight boundary together. For this day's slice,
        // look one minute inward only at the outer edges of the requested window.
        let required_start = window.0.saturating_add(60_000).max(start);
        let required_end = window.1.saturating_sub(60_000).min(end.saturating_sub(1));
        let locally_complete =
            replay_trade_range_complete(local.clone(), required_start, required_end);
        if (!convert::is_convert(&info.ticker) || end > convert::bars_from(&info.ticker))
            && !locally_complete
            && let Some(archive) = archive_day(info, day).await
        {
            let mut span = archive
                .iter()
                .filter(|trade| (start..end).contains(&trade.time))
                .copied();
            let fetched: Vec<_> = if full_bar {
                span.by_ref().take(MAX_TRADES + 1).collect()
            } else {
                span.collect()
            };
            if full_bar && fetched.len() > MAX_TRADES {
                return ReplayTrades {
                    over_budget: true,
                    ..ReplayTrades::default()
                };
            }
            if !fetched.is_empty() {
                let recorded_ids: rustc_hash::FxHashSet<_> = local.map(|trade| trade.id).collect();
                // Retain legitimate local prints if the venue file is itself partial.
                let missing: Vec<_> = fetched
                    .into_iter()
                    .filter(|trade| !recorded_ids.contains(&trade.id))
                    .collect();
                if full_bar && raw.len().saturating_add(missing.len()) > MAX_TRADES {
                    return ReplayTrades {
                        over_budget: true,
                        ..ReplayTrades::default()
                    };
                }
                raw.extend_from_slice(&missing);
                crate::trade_recorder::agg::keep(&source, missing);
            }
        }
        day += DAY_MS;
    }
    let mut recent_start = window.0.max(today);
    if convert::is_convert(&info.ticker) {
        recent_start = recent_start.max(convert::bars_from(&info.ticker));
    }
    let now = exchange::clock::now_ms();
    let recent_end = window.1.min(now);
    if is_trade_fetch_enabled()
        && recent_start < recent_end
        && !replay_trade_range_complete(
            raw.iter().filter(|trade| trade.time >= recent_start),
            window.0.saturating_add(60_000).max(recent_start),
            recent_end.saturating_sub(60_000),
        )
    {
        use exchange::adapter::aggtrades::AggFrom;
        let mut cursor = AggFrom::Time(recent_start);
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(6);
        let mut fetched = Vec::new();
        // Bound REST catch-up while a daily file is still being published. Verified
        // spans are calculated below from what was actually returned.
        for _ in 0..20 {
            let Ok(Ok(page)) =
                tokio::time::timeout_at(deadline, handles.fetch_agg_trades(info, cursor)).await
            else {
                break;
            };
            let Some(last) = page.last() else { break };
            if matches!(cursor, AggFrom::Id(id) if last.id < id) {
                break;
            }
            let finished = last.time >= recent_end || page.len() < aggtrades::PAGE_LIMIT;
            cursor = AggFrom::Id(last.id.saturating_add(1));
            fetched.extend(
                page.into_iter()
                    .filter(|trade| (recent_start..recent_end).contains(&trade.time)),
            );
            if finished {
                break;
            }
        }
        if !fetched.is_empty() {
            let recorded_ids: rustc_hash::FxHashSet<_> = raw.iter().map(|trade| trade.id).collect();
            fetched.retain(|trade| !recorded_ids.contains(&trade.id));
            log::info!(
                "Replay {} filled {} recent trades from Binance REST",
                source,
                fetched.len()
            );
            raw.extend_from_slice(&fetched);
            crate::trade_recorder::agg::keep(&source, fetched);
        }
    }
    tokio::task::spawn_blocking(move || {
        if full_bar && raw.len() > MAX_TRADES {
            return ReplayTrades {
                over_budget: true,
                ..ReplayTrades::default()
            };
        }
        raw.sort_by_key(|trade| (trade.time, trade.id));
        raw.dedup_by_key(|trade| trade.id);
        // Future trades must not crowd the replayed hour out of the render budget.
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
            over_budget: false,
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
    off_the_window().await;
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

/// IDs already applied by this chart request, compacted into inclusive spans.
#[derive(Clone, Debug, Default)]
pub(crate) struct TradeDelivery(
    std::sync::Arc<std::sync::Mutex<Vec<(u64, u64)>>>,
    std::sync::Arc<std::sync::Mutex<Option<OpeningTradeLimit>>>,
    std::sync::Arc<std::sync::Mutex<Option<OpeningProgress>>>,
);

/// The verified suffix of a candle's opening prefix, bounded by aggregate trade IDs.
#[derive(Clone, Copy, Debug)]
pub(crate) struct OpeningTradeLimit {
    pub(crate) candle_start: u64,
    pub(crate) covered_from: u64,
    first_id: u64,
    live_id: u64,
    pub(crate) count: usize,
}

impl PartialEq for TradeDelivery {
    fn eq(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0)
    }
}

impl TradeDelivery {
    fn opening_limit(&self) -> Option<OpeningTradeLimit> {
        *self
            .1
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn mark_opening_limited(&self, limit: OpeningTradeLimit) {
        *self
            .1
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(limit);
    }

    fn opening_checkpoint(&self) -> Option<OpeningProgress> {
        *self
            .2
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn save_opening_checkpoint(&self, progress: OpeningProgress) {
        *self
            .2
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(progress);
    }

    fn unseen(
        &self,
        raw: &[exchange::adapter::aggtrades::AggTrade],
    ) -> Vec<exchange::adapter::aggtrades::AggTrade> {
        let mut delivered = self.0.lock().unwrap_or_else(|err| err.into_inner());
        let mut fresh = Vec::with_capacity(raw.len());
        let mut spans = Vec::<(u64, u64)>::new();
        let mut previous_span = 0;
        for &trade in raw {
            let id = trade.id;
            while delivered
                .get(previous_span)
                .is_some_and(|&(_, end)| end < id)
            {
                previous_span += 1;
            }
            if delivered
                .get(previous_span)
                .is_some_and(|&(start, _)| start <= id)
            {
                continue;
            }
            fresh.push(trade);
            if let Some((_, end)) = spans.last_mut()
                && end.saturating_add(1) == id
            {
                *end = id;
            } else {
                spans.push((id, id));
            }
        }
        if !spans.is_empty() {
            spans.append(&mut delivered);
            spans.sort_unstable_by_key(|&(start, _)| start);
            for (start, end) in spans {
                if let Some((_, prev_end)) = delivered.last_mut()
                    && prev_end.saturating_add(1) >= start
                {
                    *prev_end = (*prev_end).max(end);
                } else {
                    delivered.push((start, end));
                }
            }
        }
        fresh
    }
}

struct BinanceTradeProgress<'a> {
    progress: &'a mut sipper::Sender<Vec<Trade>>,
    delivery: Option<&'a TradeDelivery>,
    oldest_seen_ms: Option<u64>,
}

impl BinanceTradeProgress<'_> {
    async fn send(
        &mut self,
        ticker: TickerInfo,
        raw: &[exchange::adapter::aggtrades::AggTrade],
    ) -> usize {
        use exchange::adapter::aggtrades;
        if let Some(first) = raw.first() {
            self.oldest_seen_ms = Some(
                self.oldest_seen_ms
                    .map_or(first.time, |time| time.min(first.time)),
            );
        }
        let trades = if let Some(delivery) = self.delivery {
            aggtrades::to_trades(ticker, &delivery.unseen(raw))
        } else {
            aggtrades::to_trades(ticker, raw)
        };
        let count = trades.len();
        if count > 0 {
            self.progress.send(trades).await;
        }
        count
    }
}

fn checked_trade_wave(
    spans: &[std::ops::Range<u64>],
    pages: Vec<Vec<exchange::adapter::aggtrades::AggTrade>>,
) -> Result<Vec<exchange::adapter::aggtrades::AggTrade>, AdapterError> {
    let expected = spans
        .iter()
        .map(|span| (span.end - span.start) as usize)
        .sum();
    let mut trades = Vec::with_capacity(expected);
    if pages.len() != spans.len() {
        return Err(AdapterError::ParseError(
            "Missing aggregate trade page".into(),
        ));
    }
    // Each page is ascending. Reverse the page order so the whole batch is ascending.
    for (span, page) in spans.iter().zip(pages).rev() {
        let required = (span.end - span.start) as usize;
        let page = &page[..page.len().min(required)];
        if page.len() != required || !span.clone().zip(page).all(|(id, trade)| id == trade.id) {
            return Err(AdapterError::ParseError(format!(
                "Incomplete aggregate trade page [{}, {})",
                span.start, span.end,
            )));
        }
        trades.extend_from_slice(page);
    }
    Ok(trades)
}

fn retry_trade_wave_after(err: &AdapterError, attempt: u32) -> Option<std::time::Duration> {
    let seconds = match err {
        AdapterError::ParseError(_) => 2 * attempt,
        AdapterError::FetchError(error) => match error.ui_message() {
            "Rate limited. Check logs for details." if attempt == 1 => 65,
            "Server error. Check logs for details."
            | "Request timed out. Check logs for details."
            | "Connection failed. Check logs for details." => 2 * attempt,
            _ => return None,
        },
        _ => return None,
    };
    Some(std::time::Duration::from_secs(seconds.into()))
}

/// Page starts are anchored to Binance IDs so overlapping chart windows reuse pages.
fn aligned_trade_page_start(exclusive_end: u64, lower_bound: u64) -> u64 {
    let size = exchange::adapter::aggtrades::PAGE_LIMIT as u64;
    ((exclusive_end.saturating_sub(1) / size) * size).max(lower_bound)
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
    progress: &mut BinanceTradeProgress<'_>,
    repair: bool,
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
        && (t > stop_time || (t == stop_time && stop_id.is_none()))
    {
        return Ok((cursor, 0, 0, false));
    }
    // A busy symbol can trade more than 1,000 times in five seconds. Resolve the
    // exclusive edge directly so busy ranges still start from the newest bars.
    let upper = match stop_id {
        Some(id) => Some(id),
        None => {
            let edge = handles
                .fetch_agg_trades(ticker_info, AggFrom::Time(stop_time))
                .await?;
            pages += 1;
            if let Some(first) = edge.first().filter(|t| t.time >= stop_time) {
                Some(first.id)
            } else {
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
        let mut wave_size = if repair { aggtrades::PAGE_WAVE } else { 1 };
        while hi > lo_id {
            let mut spans = Vec::with_capacity(wave_size);
            let mut edge = hi;
            while edge > lo_id && spans.len() < wave_size {
                let start = aligned_trade_page_start(edge, lo_id);
                spans.push(start..edge);
                edge = start;
            }
            let cursors: Vec<_> = spans.iter().map(|span| AggFrom::Id(span.start)).collect();
            let mut retries = 0;
            let new = loop {
                let result = if repair {
                    handles
                        .repair_agg_trade_pages(ticker_info, cursors.clone())
                        .await
                } else {
                    handles
                        .fetch_agg_trade_pages(ticker_info, cursors.clone())
                        .await
                }
                .and_then(|pages| checked_trade_wave(&spans, pages));
                match result {
                    Ok(trades) => break trades,
                    Err(err) => {
                        retries += 1;
                        let Some(delay) =
                            retry_trade_wave_after(&err, retries).filter(|_| retries <= 2)
                        else {
                            return Err(err);
                        };
                        log::warn!(
                            "trade fetch {}: retrying aggregate IDs [{edge}, {hi}) in {delay:?}: {err}",
                            ticker_info.ticker
                        );
                        tokio::time::sleep(delay).await;
                    }
                }
            };
            pages += spans.len();
            let new: Vec<_> = new
                .into_iter()
                // Use the cached boundary's ID so trades sharing a timestamp stay included.
                .filter(|t| (stop_id.is_some() || t.time < stop_time) && t.time >= lo_time)
                .collect();
            let shown: Vec<_> = new
                .iter()
                .filter(|t| t.time >= shown_from)
                .copied()
                .collect();
            fetched += new.len();
            agg::keep(source, new);
            had_data |= progress.send(ticker_info, &shown).await > 0;
            hi = edge;
            wave_size = aggtrades::PAGE_WAVE;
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
        had_data |= progress.send(ticker_info, &shown).await > 0;
        if done || !full {
            break;
        }
        cursor = AggFrom::Id(last_id + 1);
    }
    Ok((cursor, fetched, pages, had_data))
}

/// A sorted slice is only usable if it joins the already-known exclusive ID.
/// Local recordings also need a trade on the older side of the start time.
fn opening_trade_slice(
    trades: &[exchange::adapter::aggtrades::AggTrade],
    from: u64,
    until: u64,
    end_id: u64,
    local: bool,
) -> Option<&[exchange::adapter::aggtrades::AggTrade]> {
    let low = trades.partition_point(|trade| trade.time < from);
    let high = trades.partition_point(|trade| trade.id < end_id && trade.time < until);
    let slice = trades.get(low..high)?;
    let next_id = slice.first().map_or(end_id, |trade| trade.id);
    let older = high.checked_sub(1).and_then(|i| trades.get(i))?;
    if older.id.checked_add(1) != Some(end_id)
        || end_id.saturating_sub(next_id) != slice.len() as u64
        || !slice
            .windows(2)
            .all(|pair| pair[0].id.checked_add(1) == Some(pair[1].id))
    {
        return None;
    }
    if local && (low == 0 || trades[low - 1].id.checked_add(1) != Some(next_id)) {
        return None;
    }
    Some(slice)
}

/// The newest run of `rows` (sorted by id, all below `end_id`) whose IDs have no hole
/// and end right before `end_id`. Empty when the newest kept trade does not join it.
fn local_suffix(
    rows: &[exchange::adapter::aggtrades::AggTrade],
    end_id: u64,
) -> &[exchange::adapter::aggtrades::AggTrade] {
    let Some(last) = rows.last() else {
        return &[];
    };
    if last.id.checked_add(1) != Some(end_id) {
        return &[];
    }
    let mut start = rows.len() - 1;
    while start > 0 && rows[start - 1].id.checked_add(1) == Some(rows[start].id) {
        start -= 1;
    }
    &rows[start..]
}

#[derive(Clone, Copy, Debug)]
struct OpeningProgress {
    until: u64,
    end_id: u64,
    count: usize,
    sent: bool,
}

impl OpeningProgress {
    fn day(self) -> u64 {
        self.until.saturating_sub(1) / DAY_MS * DAY_MS
    }
}

/// How many aggregate trades one chart loads for its opening (still forming) candle's
/// Footprint. About 24 bytes each in memory; the on-disk recording is not limited by it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpeningLimit(pub usize);

pub const OPENING_LIMITS: [OpeningLimit; 5] = [
    OpeningLimit(1_000_000),
    OpeningLimit(2_000_000),
    OpeningLimit(4_000_000),
    OpeningLimit(8_000_000),
    OpeningLimit(16_000_000),
];

impl std::fmt::Display for OpeningLimit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let millions = self.0 / 1_000_000;
        let mb = self.0 * 24 / 1_000_000;
        write!(f, "{millions} million trades (~{mb} MB per chart)")?;
        if self.0 == 4_000_000 {
            write!(f, " · default")?;
        }
        Ok(())
    }
}

const OPENING_LIMIT_FILE: &str = "footprint-opening-limit.txt";
static OPENING_LIMIT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub fn opening_limit() -> OpeningLimit {
    use std::sync::atomic::Ordering;
    let mut value = OPENING_LIMIT.load(Ordering::Relaxed);
    if value == 0 {
        value = std::fs::read_to_string(data::data_path(Some(OPENING_LIMIT_FILE)))
            .ok()
            .and_then(|text| text.trim().parse::<usize>().ok())
            .filter(|n| OPENING_LIMITS.iter().any(|l| l.0 == *n))
            .unwrap_or(4_000_000);
        OPENING_LIMIT.store(value, Ordering::Relaxed);
    }
    OpeningLimit(value)
}

/// Applies to charts that load their opening candle from now on.
pub fn set_opening_limit(limit: OpeningLimit) {
    OPENING_LIMIT.store(limit.0, std::sync::atomic::Ordering::Relaxed);
    let _ = std::fs::write(
        data::data_path(Some(OPENING_LIMIT_FILE)),
        limit.0.to_string(),
    );
}

/// Record that the opening candle hit the trade budget and return the partial notice.
fn opening_limited(
    progress: &BinanceTradeProgress<'_>,
    ticker_info: TickerInfo,
    limit: OpeningTradeLimit,
) -> AdapterError {
    log::info!(
        "trade fetch {}: opening Footprint limit: candle {}, coverage starts {}, IDs [{}, {}), {} aggregate trades",
        ticker_info.ticker,
        limit.candle_start,
        limit.covered_from,
        limit.first_id,
        limit.live_id,
        limit.count,
    );
    if let Some(delivery) = progress.delivery {
        delivery.mark_opening_limited(limit);
    }
    AdapterError::InvalidRequest(
        "Opening Footprint partial: automatic trade memory limit reached.".into(),
    )
}

async fn fill_opening_footprint(
    handles: &AdapterHandles,
    ticker_info: TickerInfo,
    from: u64,
    initial_until: u64,
    first_live_id: u64,
    progress: &mut BinanceTradeProgress<'_>,
) -> Result<(usize, bool), AdapterError> {
    use crate::trade_recorder::agg;
    use exchange::adapter::aggtrades::{self, AggFrom};

    // Each retained trade takes 24 bytes before chart overlays, and several
    // charts can be open at once. Stop visibly if a very large candle hits the
    // per-pane startup budget. This does not change the on-disk cache budget.
    let opening_budget = opening_limit().0;
    let source = aggtrades::source_info(ticker_info).ticker;
    let mut cursor = progress
        .delivery
        .and_then(TradeDelivery::opening_checkpoint)
        .unwrap_or(OpeningProgress {
            until: initial_until,
            end_id: first_live_id,
            count: 0,
            sent: false,
        });
    let large = initial_until.saturating_sub(from) > 15 * 60_000;
    let today = exchange::clock::now_ms() / DAY_MS * DAY_MS;
    let (mut local_tries, mut local_day) = (0, None);
    while from < cursor.until {
        let day = cursor.day();
        if local_day != Some(day) {
            (local_tries, local_day) = (0, Some(day));
        }
        let until = cursor.until;
        let end_id = cursor.end_id;
        let start = day.max(from);
        let remaining = opening_budget.saturating_sub(cursor.count);
        let mut limited = false;
        let cached = if large {
            let cached_until = until;
            tokio::task::spawn_blocking(move || {
                agg::load_bounded(
                    &source,
                    start.saturating_sub(60_000),
                    cached_until,
                    opening_budget,
                )
            })
            .await
            .map_err(|err| AdapterError::ParseError(format!("opening Footprint cache: {err}")))?
        } else {
            None
        };
        let cached = cached
            .as_deref()
            .and_then(|rows| opening_trade_slice(rows, start, until, end_id, true));
        if large && cached.is_none() && local_tries < 16 {
            // A busy day (BTC trades millions of times a day) can hold more local trades
            // than the budget, and the recorder has holes where VAYNEX was closed. Use the
            // newest recorded trades that join the known edge ID without a hole; fetch only
            // the hole between them and older recorded trades, then use the recording again.
            local_tries += 1;
            let keep = remaining.saturating_add(1);
            let rows = tokio::task::spawn_blocking(move || {
                let mut rows = agg::load_newest(&source, start, until, keep);
                rows.retain(|trade| trade.id < end_id);
                rows
            })
            .await
            .map_err(|err| AdapterError::ParseError(format!("opening Footprint cache: {err}")))?;
            progress.oldest_seen_ms = None;
            let suffix = local_suffix(&rows, end_id);
            if let Some(&first) = suffix.first() {
                limited = suffix.len() > remaining;
                let suffix = &suffix[suffix.len().saturating_sub(remaining)..];
                for chunk in suffix.rchunks(8_192) {
                    cursor.sent |= progress.send(ticker_info, chunk).await > 0;
                    tokio::task::yield_now().await;
                }
                cursor.count += suffix.len();
                cursor.end_id = suffix[0].id;
                log::info!(
                    "trade fetch {}: opening Footprint used {} recorded trades, IDs [{}, {end_id})",
                    ticker_info.ticker,
                    suffix.len(),
                    cursor.end_id,
                );
                if limited {
                    return Err(opening_limited(
                        progress,
                        ticker_info,
                        OpeningTradeLimit {
                            candle_start: from,
                            covered_from: progress.oldest_seen_ms.unwrap_or(first.time),
                            first_id: cursor.end_id,
                            live_id: first_live_id,
                            count: cursor.count,
                        },
                    ));
                }
                // Older trades of the same millisecond still pass `id < end_id`.
                cursor.until = first.time.saturating_add(1).max(start);
                continue;
            }
            let rest_start = binance_usdm_rest_start(exchange::clock::now_ms());
            if let Some(&prev) = rows.last()
                && prev.time >= rest_start
            {
                let gap_from = prev.id + 1;
                let walk_from = gap_from.max(end_id.saturating_sub(remaining as u64));
                limited = end_id - gap_from > remaining as u64;
                let (edge, fetched, _, data) = page_walk(
                    handles,
                    ticker_info,
                    &source,
                    AggFrom::Id(walk_from),
                    Some(end_id),
                    prev.time,
                    until,
                    start,
                    progress,
                    false,
                )
                .await?;
                if edge != AggFrom::Id(end_id) || fetched as u64 != end_id - walk_from {
                    return Err(AdapterError::ParseError(
                        "Could not verify the opening Footprint boundary".into(),
                    ));
                }
                log::info!(
                    "trade fetch {}: opening Footprint fetched recorder hole IDs [{walk_from}, {end_id})",
                    ticker_info.ticker,
                );
                cursor.count += fetched;
                cursor.sent |= data;
                cursor.end_id = walk_from;
                if limited {
                    return Err(opening_limited(
                        progress,
                        ticker_info,
                        OpeningTradeLimit {
                            candle_start: from,
                            covered_from: progress.oldest_seen_ms.unwrap_or(prev.time),
                            first_id: cursor.end_id,
                            live_id: first_live_id,
                            count: cursor.count,
                        },
                    ));
                }
                // the recorded trade just below the hole is the new edge
                cursor.until = prev.time.saturating_add(1).max(start);
                continue;
            }
            local_tries = 16;
        }
        let archive = if large && cached.is_none() && day < today {
            archive_day(ticker_info, day).await
        } else {
            None
        };
        let archive = archive
            .as_deref()
            .and_then(|rows| opening_trade_slice(rows, start, until, end_id, false));
        let source_kind = if cached.is_some() {
            "local"
        } else if archive.is_some() {
            "archive"
        } else {
            "REST"
        };
        progress.oldest_seen_ms = None;
        if let Some(rows) = cached.or(archive) {
            limited = rows.len() > remaining;
            let rows = &rows[rows.len().saturating_sub(remaining)..];
            for chunk in rows.rchunks(8_192) {
                cursor.sent |= progress.send(ticker_info, chunk).await > 0;
                tokio::task::yield_now().await;
            }
            cursor.count += rows.len();
            cursor.end_id = rows.first().map_or(end_id, |trade| trade.id);
        } else {
            let rest_start = binance_usdm_rest_start(exchange::clock::now_ms());
            if start < rest_start {
                return Err(AdapterError::InvalidRequest(
                    "Opening Footprint partial: Binance trade archive unavailable for part of the candle.".into(),
                ));
            }
            let first = if large {
                handles
                    .fetch_agg_trades(ticker_info, AggFrom::Time(start))
                    .await?
            } else {
                handles
                    .repair_agg_trade_pages(ticker_info, vec![AggFrom::Time(start)])
                    .await?
                    .pop()
                    .unwrap_or_default()
            };
            let first_id = first
                .iter()
                .find(|trade| trade.time >= start)
                .map(|trade| trade.id)
                .filter(|id| *id <= end_id)
                .ok_or_else(|| {
                    AdapterError::ParseError(
                        "Could not verify the start of the opening Footprint slice".into(),
                    )
                })?;
            limited |= end_id - first_id > remaining as u64;
            let walk_from = first_id.max(end_id.saturating_sub(remaining as u64));
            let (edge, fetched, _, data) = page_walk(
                handles,
                ticker_info,
                &source,
                AggFrom::Id(walk_from),
                Some(end_id),
                start,
                until,
                start,
                progress,
                !large && end_id - walk_from <= aggtrades::PAGE_LIMIT as u64 * 4,
            )
            .await?;
            if edge != AggFrom::Id(end_id) || fetched as u64 != end_id - walk_from {
                return Err(AdapterError::ParseError(
                    "Could not verify the opening Footprint boundary".into(),
                ));
            }
            cursor.count += fetched;
            cursor.sent |= data;
            cursor.end_id = walk_from;
        }
        if limited {
            return Err(opening_limited(
                progress,
                ticker_info,
                OpeningTradeLimit {
                    candle_start: from,
                    covered_from: progress.oldest_seen_ms.unwrap_or(until),
                    first_id: cursor.end_id,
                    live_id: first_live_id,
                    count: cursor.count,
                },
            ));
        }
        if large {
            log::info!(
                "trade fetch {}: verified opening slice [{start}, {until}) IDs [{}, {end_id}) via {source_kind}",
                ticker_info.ticker,
                cursor.end_id,
            );
        }
        cursor.until = start;
        if let Some(delivery) = progress.delivery {
            // Completed days have already reached the chart. A failed older
            // archive can retry from this exact seam without replaying them.
            delivery.save_opening_checkpoint(cursor);
        }
    }
    Ok((cursor.count, cursor.sent))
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
    prefer_cached: bool,
    progress: &mut BinanceTradeProgress<'_>,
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
    let mut early_kept = 0;
    let mut ahead = None;
    let mut day = (hi - 1) - (hi - 1) % DAY_MS;
    loop {
        let read = |day: u64| {
            tokio::task::spawn_blocking(move || {
                data::background::in_turn(|| {
                    agg::load(&source, day.max(lo), (day + DAY_MS).min(hi))
                })
            })
        };
        let kept = ahead.take().unwrap_or_else(|| read(day));
        // the day before is read while this one is handed to the chart
        if day > lo {
            ahead = Some(read(day - DAY_MS));
        }
        let kept = kept
            .await
            .map_err(|err| AdapterError::ParseError(format!("trade history scan: {err}")))?;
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
        if prefer_cached {
            // Time bars accept disjoint historical spans. Paint every locally
            // available span before waiting for REST pages to bridge the holes.
            let from_index = kept.partition_point(|trade| trade.time < from);
            let to_index = kept.partition_point(|trade| trade.time < to);
            for chunk in kept[from_index..to_index].rchunks(8_192) {
                let count = progress.send(ticker_info, chunk).await;
                early_kept += count;
                if count > 0 {
                    breathe().await;
                }
            }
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
    if early_kept > 0 && !gaps.is_empty() {
        log::info!(
            "trade fetch {}: displayed {early_kept} cached trades before repairing {} gaps ({scan_ms} ms)",
            ticker_info.ticker,
            gaps.len()
        );
    }

    // 2. Everything in time order from the newest bar back: a kept stretch from disk, then the
    //    hole below it (its newest part first), then the next kept stretch, and so on, so the
    //    bars fill from the live one backwards without skipping any.
    let now = exchange::clock::now_ms();
    let today = now - now % DAY_MS;
    let rest_start = binance_usdm_rest_start(now);
    let (mut sent, mut pages, mut fetched, mut archived, mut day_files) =
        (early_kept, 0usize, 0usize, 0usize, 0usize);
    let mut had_data = early_kept > 0;
    let mut upper = to;
    let mut upper_min_id: Option<u64> = None;
    let mut unavailable = 0usize;
    let mut repair_spans = 0usize;
    for gap in &gaps {
        let g_start = gap.after.map_or(from, |(_, t)| t.max(from));
        let g_end = gap.before.map_or(to, |(_, t)| t.min(to));
        // the kept stretch above the hole
        if !prefer_cached && let Some(before) = gap.before {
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
        let (gap_after_id, gap_stop_id) = gap.page_ids(from, to);
        let spans = if prefer_cached && exchange::adapter::convert::is_convert(&ticker_info.ticker)
        {
            cfd_trade_repair_spans(g_start, g_end, gap_stop_id.is_some())
        } else {
            vec![(g_start, g_end)]
        };
        // Past slices outside Binance's REST window always need their daily archive.
        let missing = gap
            .after
            .zip(gap.before)
            .map(|((a, _), (b, _))| b.saturating_sub(a + 1));
        for (start, end) in spans.into_iter().rev() {
            repair_spans += 1;
            let include_end_ids = gap_stop_id.is_some()
                && end == g_end
                && (!prefer_cached
                    || !exchange::adapter::convert::is_convert(&ticker_info.ticker)
                    || !exchange::adapter::convert::cfd_closed(end));
            let last = end.saturating_sub(u64::from(end > start && !include_end_ids));
            let mut d = last - last % DAY_MS;
            loop {
                let day_start = d.max(start);
                let day_end = (d + DAY_MS).min(end);
                let after_id = gap_after_id.filter(|_| day_start == g_start);
                let stop_id =
                    gap_stop_id.filter(|_| include_end_ids && d == g_end - g_end % DAY_MS);
                let width = day_end - day_start;
                let busy = missing.is_some_and(|count| {
                    count as u128 * width as u128 / (g_end - g_start).max(1) as u128
                        >= ARCHIVE_TRADES
                });
                let file =
                    if d < today && use_binance_trade_archive(day_start, width, busy, rest_start) {
                        archive_day(ticker_info, d).await
                    } else {
                        None
                    };
                if let Some(rows) = file.as_deref().and_then(|file| {
                    archived_repair_rows(file, day_start, day_end, after_id, stop_id)
                }) {
                    day_files += 1;
                    archived += rows.len();
                    for chunk in rows.rchunks(8_192) {
                        had_data |= progress.send(ticker_info, chunk).await > 0;
                    }
                    if d >= agg::oldest_kept_day(now) {
                        agg::keep(&source, rows.to_vec());
                    }
                } else {
                    unavailable += usize::from(day_start < rest_start);
                    if day_end >= rest_start {
                        let cursor = if day_start < rest_start {
                            AggFrom::Time(rest_start)
                        } else {
                            after_id.map_or(AggFrom::Time(day_start), |id| AggFrom::Id(id + 1))
                        };
                        let (_, n, p, data) = page_walk(
                            handles,
                            ticker_info,
                            &source,
                            cursor,
                            stop_id,
                            day_start.max(rest_start),
                            day_end,
                            from,
                            progress,
                            false,
                        )
                        .await?;
                        fetched += n;
                        pages += p;
                        had_data |= data;
                    }
                }
                if d <= start {
                    break;
                }
                d -= DAY_MS;
            }
        }
        // the kept stretch below continues from the trade before the hole
        if let Some((id, t)) = gap.after {
            upper = t.saturating_add(1).max(from);
            upper_min_id = Some(id + 1);
        }
    }
    // the oldest kept stretch
    if !prefer_cached && upper > from {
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
        "trade fetch {} [{from}, {to}): {sent} kept trades from disk (scan {scan_ms} ms), {} gaps -> {repair_spans} repair spans, {day_files} day files ({archived} trades) + {pages} pages ({fetched} trades), {unavailable} unavailable, done in {} ms",
        ticker_info.ticker,
        gaps.len(),
        started.elapsed().as_millis()
    );
    if unavailable > 0 {
        return Err(AdapterError::InvalidRequest(format!(
            "Trade history partial: Binance archive unavailable for {unavailable} slices."
        )));
    }
    Ok(had_data)
}

/// iced runs a task up to its first wait on the window's thread. This waits at once, so that
/// what follows (files to read) runs in the background: with a busy disk it held up the frames
/// for up to 0.4 s each time a chart of another market was opened.
pub async fn off_the_window() {
    tokio::task::yield_now().await;
}

/// The window drew a frame: the loads may hand over some more (`breathe`).
pub fn frame_drawn() {
    HANDED.store(0, std::sync::atomic::Ordering::Relaxed);
    FRAME.notify_waiters();
}

static HANDED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static FRAME: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// Lets the window draw and take input while kept trades pour in: all loads together hand over a
/// few batches a frame. (A load by itself resting some ms was not enough: several at a time took
/// up whole frames.)
async fn breathe() {
    const A_FRAME: usize = 3;
    // when no frames are drawn (minimized)
    const ANYWAY: std::time::Duration = std::time::Duration::from_millis(16);
    if HANDED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1 >= A_FRAME {
        let _ = tokio::time::timeout(ANYWAY, FRAME.notified()).await;
    } else {
        tokio::task::yield_now().await;
    }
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
    progress: &mut BinanceTradeProgress<'_>,
) -> usize {
    use crate::trade_recorder::agg;
    if to <= from {
        return 0;
    }
    let mut sent = 0;
    let mut day = (to - 1) - (to - 1) % DAY_MS;
    let source = *source;
    loop {
        let kept: Vec<_> = tokio::task::spawn_blocking(move || {
            agg::load(&source, day.max(from), (day + DAY_MS).min(to))
                .into_iter()
                .filter(|t| {
                    min_id.is_none_or(|id| t.id >= id) && max_id.is_none_or(|id| t.id <= id)
                })
                .collect()
        })
        .await
        .unwrap_or_else(|err| {
            log::warn!("cached trade delivery failed: {err}");
            Vec::new()
        });
        let mut chunks = kept.rchunks(8_192).peekable();
        while let Some(chunk) = chunks.next() {
            sent += progress.send(ticker_info, chunk).await;
            if chunks.peek().is_some() || day > from {
                breathe().await;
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
    prefer_cached_trades: bool,
    trade_delivery: Option<TradeDelivery>,
    reconnect_ids: Option<(u64, u64)>,
) -> impl Straw<bool, Vec<Trade>, AdapterError> {
    sipper(async move |mut progress| {
        off_the_window().await;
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
                let mut delivery = BinanceTradeProgress {
                    progress: &mut progress,
                    delivery: trade_delivery.as_ref(),
                    oldest_seen_ms: None,
                };
                if let Some((first, end)) = reconnect_ids {
                    use exchange::adapter::aggtrades::{self, AggFrom};
                    let source = aggtrades::source_info(ticker_info).ticker;
                    let from = from_time.as_u64();
                    let until = to_time.as_u64();
                    if first == 0 {
                        let (count, sent) = fill_opening_footprint(
                            &handles,
                            ticker_info,
                            from,
                            until,
                            end,
                            &mut delivery,
                        )
                        .await?;
                        had_data = sent;
                        log::info!(
                            "trade fetch {}: filled opening Footprint with {count} aggregate trades before ID {end}",
                            ticker_info.ticker
                        );
                        break;
                    }
                    let kept = tokio::task::spawn_blocking(move || {
                        let mut kept = crate::trade_recorder::agg::load(&source, from, until);
                        kept.retain(|trade| (first..end).contains(&trade.id));
                        kept
                    })
                    .await
                    .map_err(|error| AdapterError::ParseError(error.to_string()))?;
                    if kept.len() as u64 == end - first {
                        for wave in kept.rchunks(4096) {
                            delivery.send(ticker_info, wave).await;
                        }
                        had_data = true;
                        log::info!(
                            "trade fetch {}: verified {} reconnect trades by aggregate ID",
                            ticker_info.ticker,
                            kept.len()
                        );
                    } else {
                        let (_, count, _, sent) = page_walk(
                            &handles,
                            ticker_info,
                            &source,
                            AggFrom::Id(first),
                            Some(end),
                            from,
                            until,
                            from,
                            &mut delivery,
                            end.saturating_sub(first) <= aggtrades::PAGE_LIMIT as u64 * 4,
                        )
                        .await?;
                        if count as u64 != end - first {
                            return Err(AdapterError::ParseError(
                                "Incomplete reconnect trade IDs".into(),
                            ));
                        }
                        had_data = sent;
                        log::info!(
                            "trade fetch {}: verified {count} reconnect trades by aggregate ID",
                            ticker_info.ticker
                        );
                    }
                    break;
                }
                had_data = fetch_binance_kept(
                    &handles,
                    ticker_info,
                    from_time.as_u64(),
                    to_time.as_u64(),
                    prefer_cached_trades,
                    &mut delivery,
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
    use exchange::adapter::aggtrades::{self, AggFrom, AggTrade, PAGE_LIMIT, PAGE_WAVE};

    fn raw_ids(ids: std::ops::Range<u64>) -> Vec<AggTrade> {
        ids.map(|id| AggTrade {
            id,
            time: 60_000,
            price: 1.0,
            qty: 1.0,
            is_sell: false,
        })
        .collect()
    }

    #[test]
    fn archive_repair_verifies_both_ids_even_when_timestamps_match() {
        let rows = raw_ids(100..108);
        assert_eq!(
            archived_repair_rows(&rows, 60_000, 60_000, Some(101), Some(107)),
            Some(&rows[2..7])
        );
        assert!(archived_repair_rows(&rows[4..], 60_000, 60_000, Some(101), Some(107)).is_none());
        assert!(archived_repair_rows(&rows[..6], 60_000, 60_000, Some(101), Some(107)).is_none());
        assert_eq!(
            archived_repair_rows(&rows, 60_000, 60_000, None, Some(103)),
            Some(&rows[..3])
        );
    }

    #[test]
    fn cfd_repair_keeps_open_sessions_across_weekend_and_ny_roll() {
        let time = |date: &str| {
            chrono::DateTime::parse_from_rfc3339(date)
                .unwrap()
                .timestamp_millis() as u64
        };
        let friday = time("2026-12-11T21:30:00Z");
        let sunday = time("2026-12-13T23:00:00Z");
        let monday = time("2026-12-14T23:30:00Z");
        assert_eq!(
            cfd_trade_repair_spans(friday, monday, false),
            [
                (friday, time("2026-12-11T22:00:00Z")),
                (sunday, time("2026-12-14T22:00:00Z")),
                (time("2026-12-14T23:00:00Z"), monday),
            ]
        );
        let saturday = time("2026-12-12T12:00:00Z");
        assert!(cfd_trade_repair_spans(saturday, saturday, true).is_empty());
        assert_eq!(
            cfd_trade_repair_spans(sunday, sunday, true),
            [(sunday, sunday)]
        );
        assert_eq!(
            cfd_trade_repair_spans(saturday, sunday, true),
            [(sunday, sunday)]
        );
        assert!(cfd_trade_repair_spans(saturday, sunday, false).is_empty());
    }

    #[test]
    fn cfd_trade_cache_source_is_independent_of_chart_timeframe() {
        use exchange::adapter::{Venue, convert};
        let info = TickerInfo::new(convert::ticker(), 0.01, 0.001, None);
        let source = convert::source_of(info).ticker;
        assert_eq!(source.to_full_symbol_and_type().0, "XAUUSDT");
        assert_eq!(source.exchange.venue(), Venue::Binance);
        let time = chrono::DateTime::parse_from_rfc3339("2026-12-14T02:00:00Z")
            .unwrap()
            .timestamp_millis() as u64;
        let raw = AggTrade {
            time,
            ..raw_ids(10..11)[0]
        };
        for timeframe in Timeframe::KLINE {
            let key = timeframe.bucket_start(time);
            assert!(key <= time, "{timeframe:?}");
            assert!(
                !cfd_trade_repair_spans(time, time + 1, false).is_empty(),
                "{timeframe:?}"
            );
            assert_eq!(aggtrades::source_info(info).ticker, source, "{timeframe:?}");
            let trades = aggtrades::to_trades(info, std::slice::from_ref(&raw));
            assert_eq!(
                trades.first().map(|trade| trade.aggregate_id),
                Some(raw.id),
                "{timeframe:?}"
            );
        }
    }

    #[test]
    #[ignore = "uses an isolated copy of the recorded XAUUSDT tape"]
    fn measure_cfd_repair_with_recorded_tape() {
        use exchange::adapter::convert;
        let dir = std::env::var("VAYNEX_DATA_PATH").expect("isolated QA cache");
        assert!(
            std::path::Path::new(&dir)
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("testdata-")
        );
        let info = TickerInfo::new(convert::ticker(), 0.01, 0.001, None);
        let source = aggtrades::source_info(info).ticker;
        let from = 1_796_980_200_000;
        let to = 1_797_216_000_000;
        let tape = crate::trade_recorder::agg::load(&source, from, to);
        assert!(tape.len() > 100_000, "missing test tape");
        assert!(tape.windows(2).all(|pair| pair[0].id + 1 == pair[1].id));
        let gaps = [
            (from + 7_200_000, from + 7_800_000),
            (1_797_008_400_000, 1_797_205_800_000),
            (to - 3_600_000, to - 3_000_000),
        ];
        let slice = |start, end| {
            let first = tape.partition_point(|row| row.time < start);
            let last = tape.partition_point(|row| row.time < end);
            &tape[first..last]
        };
        let old: Vec<_> = gaps
            .iter()
            .flat_map(|&(start, end)| slice(start, end))
            .copied()
            .collect();
        let new: Vec<_> = gaps
            .iter()
            .flat_map(|&(start, end)| cfd_trade_repair_spans(start, end, false))
            .flat_map(|(start, end)| slice(start, end))
            .copied()
            .collect();
        let old_display = aggtrades::to_trades(info, &old);
        let new_display = aggtrades::to_trades(info, &new);
        let key = |trade: &Trade| {
            (
                trade.aggregate_id,
                trade.time,
                trade.is_sell,
                trade.price,
                trade.qty,
            )
        };
        assert!(old_display.iter().map(key).eq(new_display.iter().map(key)));
        let median = |rows: &[AggTrade]| {
            let mut samples = Vec::new();
            for _ in 0..7 {
                let started = std::time::Instant::now();
                std::hint::black_box(aggtrades::to_trades(info, rows));
                samples.push(started.elapsed().as_secs_f64() * 1_000.0);
            }
            samples.sort_by(f64::total_cmp);
            samples[3]
        };
        println!(
            "XAUUSD CFD recorded tape: {} raw trades -> {}; {} identical displayed trades; offline conversion median {:.2} ms -> {:.2} ms",
            old.len(),
            new.len(),
            new_display.len(),
            median(&old),
            median(&new)
        );
    }

    #[test]
    fn opening_slices_prove_both_edges_and_exclude_first_live_id() {
        let mut rows = raw_ids(10..16);
        rows[0].time -= 1;
        let inside = opening_trade_slice(&rows, 60_000, 60_001, 15, true).unwrap();
        assert_eq!(
            inside.iter().map(|trade| trade.id).collect::<Vec<_>>(),
            [11, 12, 13, 14]
        );
        assert!(opening_trade_slice(&rows[1..], 60_000, 60_001, 15, true).is_none());
        assert!(opening_trade_slice(&rows[1..], 60_000, 60_001, 15, false).is_some());
        assert!(opening_trade_slice(&rows, 60_000, 60_001, 17, false).is_none());
        rows.remove(2);
        assert!(opening_trade_slice(&rows, 60_000, 60_001, 15, false).is_none());
    }

    #[test]
    fn local_suffix_keeps_only_the_gapless_run_joining_the_edge() {
        let mut rows = raw_ids(10..20);
        rows.remove(4); // recorder gap: ID 14 missing
        let ids = |s: &[AggTrade]| s.iter().map(|t| t.id).collect::<Vec<_>>();
        assert_eq!(ids(local_suffix(&rows, 20)), [15, 16, 17, 18, 19]);
        // the newest kept trade must join the edge ID
        assert!(local_suffix(&rows, 21).is_empty());
        assert!(local_suffix(&[], 20).is_empty());
        assert_eq!(ids(local_suffix(&raw_ids(10..13), 13)), [10, 11, 12]);
    }

    #[test]
    fn monthly_opening_checkpoint_keeps_midnight_and_next_live_id_exclusive() {
        let midnight = 21_880 * DAY_MS;
        let mut older = raw_ids(40..43);
        for (index, trade) in older.iter_mut().enumerate() {
            trade.time = midnight - 3 + index as u64;
        }
        let mut newer = raw_ids(43..47);
        for trade in &mut newer {
            trade.time = midnight; // the first live ID shares the same millisecond
        }
        let mut cursor = OpeningProgress {
            until: midnight + 1,
            end_id: 46,
            count: 0,
            sent: false,
        };
        let last_day =
            opening_trade_slice(&newer, midnight, cursor.until, cursor.end_id, false).unwrap();
        assert_eq!(cursor.day(), midnight);
        assert_eq!((last_day[0].id, last_day.len()), (43, 3));
        cursor = OpeningProgress {
            until: midnight,
            end_id: 43,
            count: 3,
            sent: true,
        };
        let delivery = TradeDelivery::default();
        delivery.save_opening_checkpoint(cursor);
        let resumed = delivery.clone().opening_checkpoint().unwrap();
        assert_eq!(resumed.day(), midnight - DAY_MS);
        assert_eq!((resumed.end_id, resumed.count, resumed.sent), (43, 3, true));
        let prior = opening_trade_slice(
            &older,
            midnight - DAY_MS,
            resumed.until,
            resumed.end_id,
            false,
        )
        .unwrap();
        assert_eq!((prior[0].id, prior.len()), (40, 3));
        assert!(
            opening_trade_slice(
                &older[..2],
                midnight - DAY_MS,
                resumed.until,
                resumed.end_id,
                false
            )
            .is_none()
        );
    }

    #[test]
    #[ignore = "downloads real BTCUSDT daily archives from Binance"]
    fn btc_month_cutoff_matches_archived_trade_ids() {
        use exchange::adapter::Venue;
        use iced::task::Sipper;

        assert!(
            std::env::var_os("VAYNEX_DATA_PATH").is_some(),
            "use isolated QA data"
        );
        let month = std::env::var("VAYNEX_QA_MONTH_START")
            .unwrap()
            .parse::<u64>()
            .unwrap();
        let last_day = std::env::var("VAYNEX_QA_ARCHIVE_DAY")
            .unwrap()
            .parse::<u64>()
            .unwrap();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let ticker = TickerInfo::new(
                exchange::Ticker::new("BTCUSDT", Exchange::BinanceLinear), 0.1, 0.001, None,
            );
            let client = reqwest::Client::new();
            let handles = AdapterHandles::spawn_venues(&client, [Venue::Binance], None);
            let archive = archive_day(ticker, last_day).await.expect("Binance BTCUSDT archive");
            let anchor = match std::env::var("VAYNEX_QA_ARCHIVE_ANCHOR_INDEX") {
                Ok(index) => archive[index.parse::<usize>().unwrap()],
                Err(_) => *archive.last().unwrap(),
            };
            drop(archive);
            let delivery = TradeDelivery::default();
            let recorded = delivery.clone();
            let mut job = sipper(async move |mut sender| {
                let mut progress = BinanceTradeProgress {
                    progress: &mut sender, delivery: Some(&recorded), oldest_seen_ms: None,
                };
                fill_opening_footprint(&handles, ticker, month, anchor.time + 1, anchor.id, &mut progress).await
            }).pin();
            let mut next = anchor.id;
            let mut earliest = anchor.time;
            let mut count = 0;
            while let Some(trades) = job.sip().await {
                for trade in trades.iter().rev() {
                    next -= 1;
                    assert_eq!(trade.aggregate_id, next);
                    assert!(trade.time.as_u64() <= earliest);
                    earliest = trade.time.as_u64();
                    count += 1;
                }
            }
            assert!(job.await.is_err());
            let limit = delivery.opening_limit().expect("opening cutoff must be surfaced");
            assert_eq!(count, 4_000_000);
            assert_eq!((limit.first_id, limit.live_id, limit.covered_from, limit.count), (next, anchor.id, earliest, count));
            assert!(limit.covered_from > month);
            if std::env::var_os("VAYNEX_QA_ARCHIVE_ANCHOR_INDEX").is_some() {
                assert!(limit.covered_from < last_day && anchor.time >= last_day);
            }
            println!("BTC_MONTH_ARCHIVE {{\"verified_aggregate_trades\":{count},\"candle_start_ms\":{month},\"covered_from_ms\":{earliest},\"first_id\":{next},\"exclusive_id\":{},\"exclusive_time_ms\":{},\"last_archive_day_ms\":{last_day}}}", anchor.id, anchor.time);
        });
    }

    #[test]
    fn trade_reconnect_can_run_beside_disjoint_history_without_repeating_an_overlap() {
        let mut requests = RequestHandler::default();
        let old_end = UnixMs::new(120_000);
        requests
            .add_request(FetchRange::Trades(60_000.into(), old_end))
            .unwrap()
            .unwrap();
        assert!(!requests.has_pending_trade_overlap(old_end, 121_000.into()));
        assert!(requests.has_pending_trade_overlap(119_999.into(), 121_000.into()));
    }

    #[test]
    fn overlapping_trade_windows_align_to_common_page_boundaries() {
        assert_eq!(aligned_trade_page_start(9_300, 4_100), 9_000);
        assert_eq!(aligned_trade_page_start(9_000, 4_100), 8_000);
        assert_eq!(aligned_trade_page_start(8_700, 3_000), 8_000);
        assert_eq!(aligned_trade_page_start(5_000, 4_100), 4_100);
    }

    #[test]
    fn page_edges_use_time_outside_the_requested_interval() {
        let exterior = TradeGap {
            after: Some((100, 599)),
            before: Some((200, 900)),
        };
        assert_eq!(exterior.page_ids(600, 900), (None, None));
        let same_millisecond = TradeGap {
            after: Some((100, 600)),
            before: Some((110, 600)),
        };
        assert_eq!(same_millisecond.page_ids(600, 900), (Some(100), Some(110)));
    }

    #[test]
    fn trade_wave_keeps_ids_in_order_and_rejects_the_missing_middle() {
        let spans = [3000..4000, 2000..3000, 1500..2000];
        let pages = vec![
            raw_ids(3000..4000),
            raw_ids(2000..3000),
            raw_ids(1500..2500),
        ];
        assert_eq!(
            checked_trade_wave(&spans, pages.clone()).unwrap(),
            raw_ids(1500..4000)
        );
        let mut incomplete = pages;
        incomplete[1].remove(210);
        assert!(checked_trade_wave(&spans, incomplete).is_err());
    }

    #[test]
    fn trade_retry_preserves_same_millisecond_trades_without_replaying_delivered_ids() {
        let trade_range = FetchRange::Trades(60_000.into(), 120_000.into());
        let mut requests = RequestHandler::default();
        let id = requests.add_request(trade_range).unwrap().unwrap();
        let delivery = requests.trade_delivery(id).unwrap();
        assert_eq!(delivery.unseen(&raw_ids(104..107)), raw_ids(104..107));
        assert_eq!(delivery.unseen(&raw_ids(100..102)), raw_ids(100..102));
        assert!(requests.mark_failed(id));
        assert_eq!(
            requests.failed_trade_range(60_000.into(), 120_000.into()),
            Some(trade_range)
        );
        requests.requests.get_mut(&id).unwrap().status = RequestStatus::Failed(0);
        assert_eq!(requests.add_request(trade_range).unwrap(), Some(id));
        let delivery = requests.trade_delivery(id).unwrap();
        let expected = [102, 103, 107]
            .into_iter()
            .flat_map(|id| raw_ids(id..id + 1))
            .collect::<Vec<_>>();
        assert_eq!(delivery.unseen(&raw_ids(100..108)), expected);
        assert!(delivery.unseen(&raw_ids(100..108)).is_empty());
        assert!(requests.mark_completed(id));
        assert_eq!(
            requests.failed_trade_range(60_000.into(), 120_000.into()),
            None
        );
    }

    #[test]
    #[ignore = "contacts the live Binance market data API"]
    fn live_btc_trade_waves_match_sequential_pages() {
        use exchange::adapter::Venue;

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let ticker = TickerInfo::new(
                exchange::Ticker::new("BTCUSDT", Exchange::BinanceLinear),
                0.1, 0.001, None,
            );
            let client = reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(10)).build().unwrap();
            let handles = AdapterHandles::spawn_venues(&client, [Venue::Binance], None);
            let end = exchange::clock::now_ms().saturating_sub(120_000);
            let upper = handles.fetch_agg_trades(ticker, AggFrom::Time(end))
                .await.unwrap().into_iter().find(|trade| trade.time >= end).unwrap().id;
            let spans: Vec<_> = (0..12).map(|index| {
                let edge = upper - index * PAGE_LIMIT as u64;
                edge - PAGE_LIMIT as u64..edge
            }).collect();
            let mut sequential = Vec::new();
            let started = std::time::Instant::now();
            for span in &spans {
                sequential.push(handles.fetch_agg_trades(ticker, AggFrom::Id(span.start)).await.unwrap());
            }
            let sequential_ms = started.elapsed().as_millis();
            let started = std::time::Instant::now();
            let mut parallel = Vec::new();
            for wave in spans.chunks(PAGE_WAVE) {
                parallel.extend(handles.fetch_agg_trade_pages(
                    ticker, wave.iter().map(|span| AggFrom::Id(span.start)).collect(),
                ).await.unwrap());
            }
            let parallel_ms = started.elapsed().as_millis();
            assert_eq!(parallel, sequential);
            let rows = checked_trade_wave(&spans, parallel).unwrap();
            assert_eq!(rows.len(), 12_000);
            println!("BTCUSDT: {} identical trades, sequential {sequential_ms} ms, waves {parallel_ms} ms, source {}..{}",
                rows.len(), rows[0].time, rows.last().unwrap().time);
        });
    }
    #[test]
    #[ignore = "contacts the live Binance market data API"]
    fn live_replay_fills_recent_window_before_daily_archive() {
        use exchange::adapter::Venue;
        assert!(
            std::env::var_os("VAYNEX_DATA_PATH").is_some(),
            "use isolated QA data"
        );
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let info = TickerInfo::new(
                exchange::Ticker::new("XAUUSDT", Exchange::BinanceLinear),
                0.01,
                0.001,
                None,
            );
            let client = reqwest::Client::new();
            let handles = AdapterHandles::spawn_venues(&client, [Venue::Binance], None);
            let minute = exchange::clock::now_ms() / 60_000 * 60_000;
            let start = minute - 4 * 60_000;
            let end = minute - 60_000;
            let focus = start + 60_000;
            let result = replay_footprint_trades(handles, info, (start, end), focus, false).await;
            assert!(!result.trades.is_empty());
            assert!(
                result
                    .contiguous_spans
                    .iter()
                    .any(|&(first, last)| first <= focus && last >= focus + 60_000)
            );
            println!(
                "Verified live XAUUSDT replay window with {} recorded trades",
                result.trades.len()
            );
        });
    }

    #[test]
    fn replay_trade_coverage_requires_both_boundaries_and_every_id() {
        use exchange::adapter::aggtrades::AggTrade;
        let print = |id, time| AggTrade {
            id,
            time,
            price: 100.0,
            qty: 1.0,
            is_sell: false,
        };
        let partial = [print(10, 90), print(12, 150), print(13, 210)];
        assert!(!super::replay_trade_range_complete(
            partial.iter(),
            100,
            200
        ));
        let complete = [partial[0], print(11, 125), partial[1], partial[2]];
        assert!(super::replay_trade_range_complete(
            complete.iter(),
            100,
            200
        ));
        assert!(!super::replay_trade_range_complete(
            complete[1..].iter(),
            100,
            200
        ));
        assert!(!super::replay_trade_range_complete(
            complete[..3].iter(),
            100,
            200
        ));
    }

    #[test]
    fn partial_candle_history_becomes_repairable_after_cooldown() {
        let mut handler = super::RequestHandler::default();
        let first = super::FetchRange::Kline(super::UnixMs::new(1000), super::UnixMs::new(2000));
        let second = super::FetchRange::Kline(super::UnixMs::new(3000), super::UnixMs::new(4000));
        let id = handler.add_request(first).unwrap().unwrap();
        assert!(!handler.can_repair_klines(second, 0));
        assert!(handler.mark_completed(id));
        let now = exchange::clock::now_ms();
        assert!(!handler.can_repair_klines(first, now));
        assert!(handler.can_repair_klines(second, now));
        assert!(
            handler.can_repair_klines(first, now + super::RequestHandler::PARTIAL_KLINE_RETRY_MS)
        );
        let id = handler.add_request(second).unwrap().unwrap();
        assert!(handler.mark_no_data(id));
        let now = exchange::clock::now_ms();
        assert!(
            !handler.can_repair_klines(second, now + super::RequestHandler::PARTIAL_KLINE_RETRY_MS)
        );
        assert!(
            handler.can_repair_klines(second, now + super::RequestHandler::EMPTY_KLINE_RETRY_MS)
        );
    }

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
