use crate::adapter::limiter::RateLimiter;
use crate::adapter::{AdapterError, KlinePage};
use crate::depth::DepthPayload;
use crate::{Kline, OpenInterest, Ticker, TickerInfo, TickerStats, Timeframe, Trade, UnixMs};

use futures::future::BoxFuture;
use reqwest::{Client, Method, Response, header};
use serde::de::DeserializeOwned;
use tokio::sync::{mpsc, oneshot};

use std::collections::HashMap;
use std::path::PathBuf;

type ResponseTx<T> = oneshot::Sender<Result<T, AdapterError>>;

pub(super) type TickerMetadataMap = HashMap<Ticker, Option<TickerInfo>>;
pub(super) type TickerStatsMap = HashMap<Ticker, TickerStats>;

pub(super) enum FetchCommand<M> {
    TickerMetadata {
        market_scope: M,
        reply: ResponseTx<TickerMetadataMap>,
    },
    TickerStats {
        market_scope: M,
        reply: ResponseTx<TickerStatsMap>,
    },
    Klines {
        ticker: TickerInfo,
        timeframe: Timeframe,
        range: Option<(UnixMs, UnixMs)>,
        reply: ResponseTx<Vec<Kline>>,
    },
    KlinePage {
        ticker: TickerInfo,
        timeframe: Timeframe,
        from: UnixMs,
        to: UnixMs,
        reply: ResponseTx<KlinePage>,
    },
    OpenInterest {
        ticker: TickerInfo,
        timeframe: Timeframe,
        range: Option<(UnixMs, UnixMs)>,
        reply: ResponseTx<Vec<OpenInterest>>,
    },
    DepthSnapshot {
        ticker: Ticker,
        reply: ResponseTx<DepthPayload>,
    },
    Trades {
        ticker: TickerInfo,
        from_time: UnixMs,
        data_path: Option<PathBuf>,
        reply: ResponseTx<Vec<Trade>>,
    },
    /// A bounded wave of independent pages, using the same venue limiter.
    AggTrades {
        ticker: TickerInfo,
        cursors: Vec<crate::adapter::aggtrades::AggFrom>,
        repair: bool,
        reply: ResponseTx<Vec<Vec<crate::adapter::aggtrades::AggTrade>>>,
    },
}

pub(super) struct HttpHub<L> {
    client: Client,
    limiter: L,
}

impl<L: RateLimiter> HttpHub<L> {
    pub(super) fn with_client(client: Client, limiter: L) -> Self {
        Self { client, limiter }
    }

    pub(super) fn client(&self) -> &Client {
        &self.client
    }

    pub(super) fn limiter_mut(&mut self) -> &mut L {
        &mut self.limiter
    }

    pub(super) fn limiter(&self) -> &L {
        &self.limiter
    }

    /// Lowest-level HTTP layer.
    ///
    /// Applies limiter pre-wait, performs the request, updates limiter state from
    /// the response, and returns the raw response for callers that need custom
    /// decoding/parsing logic.
    pub(super) async fn http_response_with_limiter(
        &mut self,
        url: &str,
        weight: usize,
        method: Method,
        json_body: Option<&serde_json::Value>,
    ) -> Result<Response, AdapterError> {
        let request_method = method.clone();

        {
            let limiter = self.limiter_mut();
            if let Some(wait_time) = limiter.prepare_request(weight) {
                log::warn!("Rate limit hit for: {url}. Waiting for {:?}", wait_time);
                tokio::time::sleep(wait_time).await;
            }
        }

        let response = Self::send_request_client(self.client(), method, url, json_body)
            .await
            .map_err(|error| AdapterError::request_failed(&request_method, url, error))?;

        {
            let limiter = self.limiter_mut();
            if limiter.should_exit_on_response(&response) {
                let status = response.status();
                let msg = format!(
                    "HTTP error {} for: {}. Handle limiter exit status reached.",
                    status, url
                );
                log::error!("{}", msg);
                return Err(AdapterError::http_status_failed(status, msg));
            }

            limiter.update_from_response(&response, weight);
        }

        Ok(response)
    }

    /// Fetch independent GETs under one reservation. Keeping the reservation in the
    /// venue worker lets candles and depth requests retain priority between waves.
    pub(super) async fn http_json_get_batch<V>(
        &mut self,
        urls: &[String],
        weight: usize,
    ) -> Result<Vec<V>, AdapterError>
    where
        V: DeserializeOwned,
    {
        let total_weight = weight * urls.len();
        while let Some(wait) = self.limiter.prepare_request(total_weight) {
            log::debug!("Waiting {wait:?} for a trade-history wave");
            tokio::time::sleep(wait).await;
        }

        let client = &self.client;
        let replies = futures::future::join_all(urls.iter().map(|url| async move {
            let response = client.get(url).send().await;
            response.map_err(|err| AdapterError::request_failed(&Method::GET, url, err))
        }))
        .await;
        // Responses can arrive out of order. Record every usage header, including
        // successful siblings of a failed request, before propagating a failure.
        for response in replies.iter().filter_map(|reply| reply.as_ref().ok()) {
            self.limiter.update_from_response(response, weight);
        }
        futures::future::try_join_all(urls.iter().zip(replies).map(|(url, reply)| async move {
            let response = reply?;
            let body = Self::read_response_body(&Method::GET, url, response).await?;
            Self::parse_json_body(url, &body)
        }))
        .await
    }

    /// Text-response layer.
    ///
    /// Builds on `http_response_with_limiter`, decodes the response body into UTF-8
    /// text, and emits enriched HTTP/status diagnostics on failure.
    pub(super) async fn http_text_with_limiter(
        &mut self,
        url: &str,
        weight: usize,
        method: Option<Method>,
        json_body: Option<&serde_json::Value>,
    ) -> Result<String, AdapterError> {
        let method = method.unwrap_or(Method::GET);

        let response = self
            .http_response_with_limiter(url, weight, method.clone(), json_body)
            .await?;

        Self::read_response_body(&method, url, response).await
    }

    /// JSON layer.
    ///
    /// Builds on `http_text_with_limiter`, validates response shape, and
    /// deserializes JSON into the target type with parse diagnostics.
    pub(super) async fn http_json_with_limiter<V>(
        &mut self,
        url: &str,
        weight: usize,
        method: Option<Method>,
        json_body: Option<&serde_json::Value>,
    ) -> Result<V, AdapterError>
    where
        V: DeserializeOwned,
    {
        let body = self
            .http_text_with_limiter(url, weight, method, json_body)
            .await?;
        Self::parse_json_body(url, &body)
    }

    async fn send_request_client(
        client: &Client,
        method: Method,
        url: &str,
        json_body: Option<&serde_json::Value>,
    ) -> Result<Response, reqwest::Error> {
        let mut request_builder = client.request(method, url);

        if let Some(body) = json_body {
            request_builder = request_builder.json(body);
        }

        request_builder.send().await
    }

    fn body_preview(body: &str, limit: usize) -> String {
        let trimmed = body.trim();
        let mut preview = trimmed.chars().take(limit).collect::<String>();

        if trimmed.chars().count() > limit {
            preview.push_str("...");
        }

        preview
    }

    fn parse_json_body<V>(url: &str, body: &str) -> Result<V, AdapterError>
    where
        V: DeserializeOwned,
    {
        let trimmed = body.trim();

        if trimmed.is_empty() {
            let msg = format!("Empty response body | url={url}");
            log::error!("{}", msg);
            return Err(AdapterError::ParseError(msg));
        }

        if trimmed.starts_with('<') {
            let msg = format!(
                "Non-JSON (HTML?) response | url={} | len={} | preview={:?}",
                url,
                body.len(),
                Self::body_preview(body, 200)
            );
            log::error!("{}", msg);
            return Err(AdapterError::ParseError(msg));
        }

        serde_json::from_str(body).map_err(|error| {
            let msg = format!(
                "JSON parse failed: {} | url={} | response_len={} | preview={:?}",
                error,
                url,
                body.len(),
                Self::body_preview(body, 200)
            );
            log::error!("{}", msg);
            AdapterError::ParseError(msg)
        })
    }

    async fn read_response_body(
        method: &Method,
        url: &str,
        response: Response,
    ) -> Result<String, AdapterError> {
        let status = response.status();
        let content_type = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("unknown")
            .to_string();

        let body = response.bytes().await.map_err(|error| {
            AdapterError::response_body_failed(method, url, status, &content_type, error)
        })?;

        let body_text = String::from_utf8_lossy(&body).into_owned();

        if !status.is_success() {
            let msg = format!(
                "{} {}: HTTP {} | content-type={} | response_len={} | preview={:?}",
                method,
                url,
                status,
                content_type,
                body.len(),
                Self::body_preview(&body_text, 200)
            );
            log::error!("{}", msg);
            return Err(AdapterError::http_status_failed(status, msg));
        }

        Ok(body_text)
    }
}

pub(super) trait FetchCommandHandler<M> {
    /// How long a trade-history page should wait so the venue's weight keeps room for the
    /// chart's own requests (None: go ahead).
    fn background_wait(&self, market: crate::adapter::MarketKind) -> Option<std::time::Duration> {
        let _ = market;
        None
    }

    fn fetch_ticker_metadata(
        &mut self,
        market_scope: M,
    ) -> BoxFuture<'_, Result<TickerMetadataMap, AdapterError>>;

    fn fetch_ticker_stats(
        &mut self,
        market_scope: M,
    ) -> BoxFuture<'_, Result<TickerStatsMap, AdapterError>>;

    fn fetch_klines(
        &mut self,
        ticker_info: TickerInfo,
        timeframe: Timeframe,
        range: Option<(UnixMs, UnixMs)>,
    ) -> BoxFuture<'_, Result<Vec<Kline>, AdapterError>> {
        let _ = (ticker_info, timeframe, range);
        Box::pin(async { Err(unsupported_fetch("Kline fetch")) })
    }

    fn fetch_klines_page(
        &mut self,
        ticker_info: TickerInfo,
        timeframe: Timeframe,
        from: UnixMs,
        to: UnixMs,
    ) -> BoxFuture<'_, Result<KlinePage, AdapterError>> {
        let _ = (ticker_info, timeframe, from, to);
        Box::pin(async { Err(unsupported_fetch("Kline page fetch")) })
    }

    fn fetch_open_interest(
        &mut self,
        ticker_info: TickerInfo,
        timeframe: Timeframe,
        range: Option<(UnixMs, UnixMs)>,
    ) -> BoxFuture<'_, Result<Vec<OpenInterest>, AdapterError>> {
        let _ = (ticker_info, timeframe, range);
        Box::pin(async { Err(unsupported_fetch("Open interest fetch")) })
    }

    fn fetch_depth_snapshot(
        &mut self,
        ticker: Ticker,
    ) -> BoxFuture<'_, Result<DepthPayload, AdapterError>> {
        let _ = ticker;
        Box::pin(async { Err(unsupported_fetch("Depth snapshot fetch")) })
    }

    fn fetch_trades(
        &mut self,
        ticker_info: TickerInfo,
        from_time: UnixMs,
        data_path: Option<PathBuf>,
    ) -> BoxFuture<'_, Result<Vec<Trade>, AdapterError>> {
        let _ = (ticker_info, from_time, data_path);
        Box::pin(async { Err(unsupported_fetch("Trades fetch")) })
    }

    fn fetch_agg_trades(
        &mut self,
        ticker_info: TickerInfo,
        cursors: Vec<crate::adapter::aggtrades::AggFrom>,
    ) -> BoxFuture<'_, Result<Vec<Vec<crate::adapter::aggtrades::AggTrade>>, AdapterError>> {
        let _ = (ticker_info, cursors);
        Box::pin(async { Err(unsupported_fetch("Aggregate trades fetch")) })
    }
}

pub(super) fn spawn_fetch_worker<H, M>(mut worker: H) -> RequestPort<FetchCommand<M>>
where
    H: FetchCommandHandler<M> + Send + 'static,
    M: Send + 'static,
{
    const COMMAND_BUFFER_CAPACITY: usize = 128;
    // Two queues: what a chart shows first (candles, open interest, the book, market lists)
    // is always served before trade history pages. A footprint asks for dozens of trade
    // pages (each up to 1000 trades, older days as whole zip files); in one FIFO queue the
    // candles of the chart being opened waited behind all of them ("Fetching Klines...").
    let (sender, mut receiver) = tokio::sync::mpsc::channel(COMMAND_BUFFER_CAPACITY);
    let (low_sender, mut low_receiver) = tokio::sync::mpsc::channel(COMMAND_BUFFER_CAPACITY);
    // Order book snapshots start (or repair) a live book: they jump the candle queue, which
    // holds dozens of history pages while a layout of several charts opens.
    let (urgent_sender, mut urgent_receiver) = tokio::sync::mpsc::channel(32);
    tokio::spawn(async move {
        // a trade page held back while the venue's weight is half used: the candles and
        // books asked for meanwhile go first, so a footprint backfill never stalls a chart
        let mut held: Option<FetchCommand<M>> = None;
        loop {
            if let Ok(urgent) = urgent_receiver.try_recv() {
                handle_fetch_command(&mut worker, urgent).await;
                continue;
            }
            if let Some(command) = held.take() {
                if command.receiver_closed() {
                    continue;
                }
                if let Ok(urgent) = receiver.try_recv() {
                    held = Some(command);
                    handle_fetch_command(&mut worker, urgent).await;
                    continue;
                }
                let market = match &command {
                    FetchCommand::Trades { ticker, .. }
                    | FetchCommand::AggTrades { ticker, .. } => Some(ticker.market_type()),
                    _ => None,
                };
                if let Some(wait) = market.and_then(|market| worker.background_wait(market)) {
                    held = Some(command);
                    tokio::select! {
                        biased;
                        Some(urgent) = urgent_receiver.recv() => handle_fetch_command(&mut worker, urgent).await,
                        Some(urgent) = receiver.recv() => handle_fetch_command(&mut worker, urgent).await,
                        _ = tokio::time::sleep(wait.min(std::time::Duration::from_secs(2))) => {}
                    }
                    continue;
                }
                handle_fetch_command(&mut worker, command).await;
                continue;
            }
            let command = tokio::select! {
                biased;
                Some(command) = urgent_receiver.recv() => command,
                Some(command) = receiver.recv() => command,
                Some(command) = low_receiver.recv() => {
                    held = Some(command);
                    continue;
                }
                else => break,
            };
            handle_fetch_command(&mut worker, command).await;
        }
    });
    RequestPort::with_low_priority(sender, low_sender, |command: &FetchCommand<M>| {
        matches!(
            command,
            FetchCommand::Trades { .. } | FetchCommand::AggTrades { repair: false, .. }
        )
    })
    .with_urgent(urgent_sender, |command: &FetchCommand<M>| {
        matches!(command, FetchCommand::DepthSnapshot { .. })
    })
}

fn unsupported_fetch(feature: &'static str) -> AdapterError {
    AdapterError::InvalidRequest(format!("{feature} is not supported by this worker"))
}

async fn handle_fetch_command<H, M>(handler: &mut H, command: FetchCommand<M>)
where
    H: FetchCommandHandler<M>,
{
    if command.receiver_closed() {
        return;
    }
    match command {
        FetchCommand::TickerMetadata {
            market_scope,
            reply,
        } => {
            let result = handler.fetch_ticker_metadata(market_scope).await;
            let _ = reply.send(result);
        }
        FetchCommand::TickerStats {
            market_scope,
            reply,
        } => {
            let result = handler.fetch_ticker_stats(market_scope).await;
            let _ = reply.send(result);
        }
        FetchCommand::Klines {
            ticker,
            timeframe,
            range,
            reply,
        } => {
            let result = handler.fetch_klines(ticker, timeframe, range).await;
            let _ = reply.send(result);
        }
        FetchCommand::KlinePage {
            ticker,
            timeframe,
            from,
            to,
            reply,
        } => {
            let result = handler.fetch_klines_page(ticker, timeframe, from, to).await;
            let _ = reply.send(result);
        }
        FetchCommand::OpenInterest {
            ticker,
            timeframe,
            range,
            reply,
        } => {
            let result = handler.fetch_open_interest(ticker, timeframe, range).await;
            let _ = reply.send(result);
        }
        FetchCommand::DepthSnapshot { ticker, reply } => {
            let result = handler.fetch_depth_snapshot(ticker).await;
            let _ = reply.send(result);
        }
        FetchCommand::Trades {
            ticker,
            from_time,
            data_path,
            reply,
        } => {
            let result = handler.fetch_trades(ticker, from_time, data_path).await;
            let _ = reply.send(result);
        }
        FetchCommand::AggTrades {
            ticker,
            cursors,
            reply,
            ..
        } => {
            let result = handler.fetch_agg_trades(ticker, cursors).await;
            let _ = reply.send(result);
        }
    }
}

impl<M> FetchCommand<M> {
    fn receiver_closed(&self) -> bool {
        match self {
            Self::TickerMetadata { reply, .. } => reply.is_closed(),
            Self::TickerStats { reply, .. } => reply.is_closed(),
            Self::Klines { reply, .. } => reply.is_closed(),
            Self::KlinePage { reply, .. } => reply.is_closed(),
            Self::OpenInterest { reply, .. } => reply.is_closed(),
            Self::DepthSnapshot { reply, .. } => reply.is_closed(),
            Self::Trades { reply, .. } => reply.is_closed(),
            Self::AggTrades { reply, .. } => reply.is_closed(),
        }
    }
}

pub(super) struct RequestPort<C> {
    sender: mpsc::Sender<C>,
    /// Commands the classifier marks go to this queue, served after the main one.
    low: Option<(mpsc::Sender<C>, fn(&C) -> bool)>,
    /// Commands this classifier marks go to a queue served before the main one.
    urgent: Option<(mpsc::Sender<C>, fn(&C) -> bool)>,
}

impl<C> Clone for RequestPort<C> {
    fn clone(&self) -> Self {
        Self {
            sender: self.sender.clone(),
            low: self.low.clone(),
            urgent: self.urgent.clone(),
        }
    }
}

impl<C> RequestPort<C> {
    pub(super) fn with_low_priority(
        sender: mpsc::Sender<C>,
        low: mpsc::Sender<C>,
        is_low: fn(&C) -> bool,
    ) -> Self {
        Self {
            sender,
            low: Some((low, is_low)),
            urgent: None,
        }
    }

    pub(super) fn with_urgent(
        mut self,
        urgent: mpsc::Sender<C>,
        is_urgent: fn(&C) -> bool,
    ) -> Self {
        self.urgent = Some((urgent, is_urgent));
        self
    }

    pub(super) async fn request<T>(
        &self,
        build: impl FnOnce(ResponseTx<T>) -> C,
    ) -> Result<T, AdapterError> {
        let (reply_tx, reply_rx) = oneshot::channel();

        let command = build(reply_tx);
        let sender = match (&self.urgent, &self.low) {
            (Some((urgent, is_urgent)), _) if is_urgent(&command) => urgent,
            (_, Some((low, is_low))) if is_low(&command) => low,
            _ => &self.sender,
        };
        sender
            .send(command)
            .await
            .map_err(|_| AdapterError::WebsocketError("Request port is closed".to_string()))?;

        reply_rx
            .await
            .map_err(|_| AdapterError::WebsocketError("Response channel dropped".to_string()))?
    }
}
