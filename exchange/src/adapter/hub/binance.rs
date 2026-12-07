use crate::{
    Event, Kline, OpenInterest, PushFrequency, Ticker, TickerInfo, Timeframe, Trade, UnixMs,
    adapter::{Exchange, KlinePage, MarketKind, StreamTicksize, limiter::DynamicRateLimiterConfig},
    depth::DepthPayload,
    unit::{ContractSize, qty::RawQtyUnit},
};

use super::{AdapterError, HttpHub, RequestPort};
use crate::adapter::aggtrades::{AggFrom, AggTrade, PAGE_LIMIT};
use futures::{
    FutureExt,
    future::{BoxFuture, Shared},
};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

pub mod fetch;
pub mod stream;

const SPOT_DOMAIN: &str = "https://api.binance.com";
const LINEAR_PERP_DOMAIN: &str = "https://fapi.binance.com";
const INVERSE_PERP_DOMAIN: &str = "https://dapi.binance.com";

const SPOT_LIMIT: usize = 6000;
const PERPS_LIMIT: usize = 2400;
const REFILL_RATE: Duration = Duration::from_secs(60);
const LIMITER_BUFFER_PCT: f32 = 0.03;
const USED_WEIGHT_HEADER: &str = "x-mbx-used-weight-1m";
const THIRTY_DAYS_MS: u64 = 30 * 24 * 60 * 60 * 1000;

fn exchange_from_market_type(market: MarketKind) -> Exchange {
    match market {
        MarketKind::Spot => Exchange::BinanceSpot,
        MarketKind::LinearPerps => Exchange::BinanceLinear,
        MarketKind::InversePerps => Exchange::BinanceInverse,
    }
}

fn raw_qty_unit_from_market_type(market: MarketKind) -> RawQtyUnit {
    match market {
        MarketKind::Spot | MarketKind::LinearPerps => RawQtyUnit::Base,
        MarketKind::InversePerps => RawQtyUnit::Contracts,
    }
}

#[derive(Debug, Clone, Copy)]
pub struct BinanceConfig {
    pub spot_limit: usize,
    pub perps_limit: usize,
    pub refill_rate: Duration,
    pub limiter_buffer_pct: f32,
}

impl Default for BinanceConfig {
    fn default() -> Self {
        Self {
            spot_limit: SPOT_LIMIT,
            perps_limit: PERPS_LIMIT,
            refill_rate: REFILL_RATE,
            limiter_buffer_pct: LIMITER_BUFFER_PCT,
        }
    }
}

impl BinanceConfig {
    fn limiter_config_for_market(self, market: MarketKind) -> DynamicRateLimiterConfig {
        let max_weight = match market {
            MarketKind::Spot => self.spot_limit,
            MarketKind::LinearPerps | MarketKind::InversePerps => self.perps_limit,
        };

        DynamicRateLimiterConfig::new(
            max_weight,
            self.refill_rate,
            self.limiter_buffer_pct,
            USED_WEIGHT_HEADER,
            reqwest::StatusCode::TOO_MANY_REQUESTS,
            Some(reqwest::StatusCode::IM_A_TEAPOT),
        )
    }
}

pub type BinanceLimiter = crate::adapter::limiter::HeaderDynamicRateLimiter;

/// Trade history pages (footprint backfill, 20 weight each on futures) may use up to 92% of the
/// minute's weight (110 pages a minute, the most Binance allows is 120); the rest (about 190
/// weight) stays free for candles, books and market lists, which weigh 1-10 a request.
// Leave headroom for the heavier depth snapshots used to start or repair live books.
const BACKGROUND_SHARE: f32 = 0.78;
const TICKER_STATS_SHARE: f32 = 0.75;

#[derive(Debug, Clone)]
pub struct BinanceMarketScope {
    pub market: MarketKind,
    pub contract_sizes: Option<HashMap<Ticker, ContractSize>>,
}

impl BinanceMarketScope {
    pub fn metadata(market: MarketKind) -> Self {
        Self {
            market,
            contract_sizes: None,
        }
    }

    pub fn stats(
        market: MarketKind,
        contract_sizes: Option<HashMap<Ticker, ContractSize>>,
    ) -> Self {
        Self {
            market,
            contract_sizes,
        }
    }
}

type BinanceCommand = super::FetchCommand<BinanceMarketScope>;

type TradePages = Vec<Vec<AggTrade>>;
type TradePageFuture = Shared<BoxFuture<'static, Result<TradePage, AdapterError>>>;

#[derive(Clone)]
struct TradePage {
    received: Instant,
    reusable: bool,
    trades: Arc<Vec<AggTrade>>,
}

#[derive(Default)]
struct TradeWaves {
    pages: Mutex<HashMap<(Ticker, AggFrom), (Instant, TradePageFuture)>>,
}

impl TradeWaves {
    fn register(
        &self,
        ticker: Ticker,
        cursors: &[AggFrom],
        fetch: impl FnOnce(Vec<AggFrom>) -> BoxFuture<'static, Result<TradePages, AdapterError>>,
    ) -> (Vec<TradePageFuture>, usize) {
        const MAX_CACHED_PAGES: usize = 96;
        let now = Instant::now();
        let mut entries = self.pages.lock().unwrap_or_else(|err| err.into_inner());
        entries.retain(|_, (created, page)| match page.peek() {
            None => now.saturating_duration_since(*created) < Duration::from_secs(90),
            Some(Ok(page)) => {
                page.reusable
                    && now.saturating_duration_since(page.received) < Duration::from_secs(20)
            }
            Some(Err(_)) => false,
        });
        let missing: Vec<_> = cursors
            .iter()
            .copied()
            .filter(|cursor| !entries.contains_key(&(ticker, *cursor)))
            .collect();
        if !missing.is_empty() {
            let expired: Vec<_> = entries
                .iter()
                .filter_map(|(key, (_, future))| {
                    let page = future.peek()?.as_ref().ok()?;
                    (!cursors.contains(&key.1) || key.0 != ticker).then_some((*key, page.received))
                })
                .collect();
            let free = entries
                .len()
                .saturating_add(missing.len())
                .saturating_sub(MAX_CACHED_PAGES);
            let mut expired = expired;
            expired.sort_unstable_by_key(|(_, received)| *received);
            for (key, _) in expired.into_iter().take(free) {
                entries.remove(&key);
            }
            let batch = fetch(missing.clone())
                .map(move |result| {
                    let pages = result?;
                    Ok::<_, AdapterError>(pages.into_iter().map(Arc::new).collect::<Vec<_>>())
                })
                .shared();
            for (index, &cursor) in missing.iter().enumerate() {
                let batch = batch.clone();
                let page = async move {
                    let trades = batch.await?.get(index).cloned().ok_or_else(|| {
                        AdapterError::ParseError("Missing aggregate trade page".into())
                    })?;
                    let reusable = matches!(cursor, AggFrom::Id(id) if trades.len() == PAGE_LIMIT
                        && trades.iter().enumerate().all(|(offset, trade)|
                            id.checked_add(offset as u64) == Some(trade.id)));
                    Ok(TradePage {
                        received: Instant::now(),
                        reusable,
                        trades,
                    })
                }
                .boxed()
                .shared();
                entries.insert((ticker, cursor), (now, page));
            }
        }
        let futures = cursors
            .iter()
            .map(|cursor| entries[&(ticker, *cursor)].1.clone())
            .collect();
        (futures, cursors.len() - missing.len())
    }
}

#[derive(Clone)]
pub struct BinanceHandle {
    spot: RequestPort<BinanceCommand>,
    linear: RequestPort<BinanceCommand>,
    inverse: RequestPort<BinanceCommand>,
    trade_waves: Arc<TradeWaves>,
    proxy_cfg: Option<crate::proxy::Proxy>,
}

impl BinanceHandle {
    pub fn new(
        client: reqwest::Client,
        proxy_cfg: Option<&crate::proxy::Proxy>,
    ) -> Result<Self, AdapterError> {
        // Binance reports weight per market API. A rate-limit wait or slow
        // response in one market cannot hold the other markets' HTTP queues.
        let make_port = |market| super::spawn_fetch_worker(Worker::new(client.clone(), market));
        Ok(Self {
            spot: make_port(MarketKind::Spot),
            linear: make_port(MarketKind::LinearPerps),
            inverse: make_port(MarketKind::InversePerps),
            trade_waves: Arc::default(),
            proxy_cfg: proxy_cfg.cloned(),
        })
    }

    fn request_port(&self, market: MarketKind) -> &RequestPort<BinanceCommand> {
        match market {
            MarketKind::Spot => &self.spot,
            MarketKind::LinearPerps => &self.linear,
            MarketKind::InversePerps => &self.inverse,
        }
    }

    pub async fn fetch_ticker_metadata(
        &self,
        market_scope: BinanceMarketScope,
    ) -> Result<super::TickerMetadataMap, AdapterError> {
        self.request_port(market_scope.market)
            .request(move |reply| BinanceCommand::TickerMetadata {
                market_scope,
                reply,
            })
            .await
    }

    pub async fn fetch_ticker_stats(
        &self,
        market_scope: BinanceMarketScope,
    ) -> Result<super::TickerStatsMap, AdapterError> {
        self.request_port(market_scope.market)
            .request(move |reply| BinanceCommand::TickerStats {
                market_scope,
                reply,
            })
            .await
    }

    pub async fn fetch_klines(
        &self,
        ticker: TickerInfo,
        timeframe: Timeframe,
        range: Option<(UnixMs, UnixMs)>,
    ) -> Result<Vec<Kline>, AdapterError> {
        self.request_port(ticker.market_type())
            .request(move |reply| BinanceCommand::Klines {
                ticker,
                timeframe,
                range,
                reply,
            })
            .await
    }

    pub async fn fetch_klines_page(
        &self,
        ticker: TickerInfo,
        timeframe: Timeframe,
        from: UnixMs,
        to: UnixMs,
    ) -> Result<KlinePage, AdapterError> {
        self.request_port(ticker.market_type())
            .request(move |reply| BinanceCommand::KlinePage {
                ticker,
                timeframe,
                from,
                to,
                reply,
            })
            .await
    }

    pub async fn fetch_open_interest(
        &self,
        ticker: TickerInfo,
        timeframe: Timeframe,
        range: Option<(UnixMs, UnixMs)>,
    ) -> Result<Vec<OpenInterest>, AdapterError> {
        self.request_port(ticker.market_type())
            .request(move |reply| BinanceCommand::OpenInterest {
                ticker,
                timeframe,
                range,
                reply,
            })
            .await
    }

    pub async fn fetch_trades(
        &self,
        ticker: TickerInfo,
        from_time: UnixMs,
        data_path: Option<PathBuf>,
    ) -> Result<Vec<Trade>, AdapterError> {
        self.request_port(ticker.market_type())
            .request(move |reply| BinanceCommand::Trades {
                ticker,
                from_time,
                data_path,
                reply,
            })
            .await
    }

    pub async fn fetch_agg_trades(
        &self,
        ticker: TickerInfo,
        cursors: Vec<AggFrom>,
        repair: bool,
    ) -> Result<TradePages, AdapterError> {
        let request_port = self.request_port(ticker.market_type()).clone();
        if repair {
            // A small live repair must never join a page already waiting in the
            // background queue. It still uses the same worker and venue limiter.
            return request_port
                .request(move |reply| BinanceCommand::AggTrades {
                    ticker,
                    cursors,
                    repair,
                    reply,
                })
                .await;
        }
        let (pages, reused) = self
            .trade_waves
            .register(ticker.ticker, &cursors, |missing| {
                async move {
                    request_port
                        .request(move |reply| BinanceCommand::AggTrades {
                            ticker,
                            cursors: missing,
                            repair: false,
                            reply,
                        })
                        .await
                }
                .boxed()
            });
        // Poll every requested page even if one fails. This settles the shared
        // futures so a retry can replace failures while keeping successful pages.
        let pages = futures::future::join_all(pages).await;
        if reused > 0 && std::env::var_os("VAYNEX_PROFILE_CHARTS").is_some() {
            log::info!(
                "perf: {} shared {reused} aggregate trade pages",
                ticker.ticker
            );
        }
        pages
            .into_iter()
            .map(|page| page.map(|page| (*page.trades).clone()))
            .collect()
    }

    pub async fn fetch_depth_snapshot(&self, ticker: Ticker) -> Result<DepthPayload, AdapterError> {
        self.request_port(ticker.market_type())
            .request(move |reply| BinanceCommand::DepthSnapshot { ticker, reply })
            .await
    }

    pub fn connect_depth_stream(
        self,
        ticker_info: TickerInfo,
        depth_aggr: StreamTicksize,
        push_freq: PushFrequency,
    ) -> impl futures::Stream<Item = Event> {
        let proxy_cfg = self.proxy_cfg.clone();
        stream::connect_depth_stream(self, ticker_info, depth_aggr, push_freq, proxy_cfg)
    }

    pub fn connect_trade_stream(
        self,
        tickers: Vec<TickerInfo>,
        market_type: MarketKind,
    ) -> impl futures::Stream<Item = Event> {
        stream::connect_trade_stream(tickers, market_type, self.proxy_cfg)
    }

    pub fn connect_kline_stream(
        self,
        streams: Vec<(TickerInfo, Timeframe)>,
        market_type: MarketKind,
    ) -> impl futures::Stream<Item = Event> {
        stream::connect_kline_stream(streams, market_type, self.proxy_cfg)
    }
}

struct Worker {
    hub: HttpHub<BinanceLimiter>,
}

impl Worker {
    fn new(client: reqwest::Client, market: MarketKind) -> Self {
        let config = BinanceConfig::default().limiter_config_for_market(market);
        Self {
            hub: HttpHub::with_client(client, BinanceLimiter::new(config)),
        }
    }
}

impl super::FetchCommandHandler<BinanceMarketScope> for Worker {
    fn fetch_ticker_metadata(
        &mut self,
        market_scope: BinanceMarketScope,
    ) -> futures::future::BoxFuture<'_, Result<super::TickerMetadataMap, AdapterError>> {
        let market = market_scope.market;
        Box::pin(async move { fetch::fetch_ticker_metadata(&mut self.hub, market).await })
    }

    fn fetch_ticker_stats(
        &mut self,
        market_scope: BinanceMarketScope,
    ) -> futures::future::BoxFuture<'_, Result<super::TickerStatsMap, AdapterError>> {
        let market = market_scope.market;
        Box::pin(async move {
            // The watchlist already applies live trades over the last 24h snapshot.
            // Skip this refresh when low on weight so it cannot sleep in front of
            // chart backfill, candle and order book snapshot requests.
            if crate::adapter::limiter::RateLimiter::background_wait(
                self.hub.limiter(),
                TICKER_STATS_SHARE,
            )
            .is_some()
            {
                log::info!(
                    "Deferred Binance {market:?} 24h statistics to preserve chart request weight"
                );
                return Ok(HashMap::new());
            }
            fetch::fetch_ticker_stats(&mut self.hub, market, market_scope.contract_sizes.as_ref())
                .await
        })
    }

    fn fetch_klines(
        &mut self,
        ticker_info: TickerInfo,
        timeframe: Timeframe,
        range: Option<(UnixMs, UnixMs)>,
    ) -> futures::future::BoxFuture<'_, Result<Vec<Kline>, AdapterError>> {
        Box::pin(
            async move { fetch::fetch_klines(&mut self.hub, ticker_info, timeframe, range).await },
        )
    }

    fn fetch_klines_page(
        &mut self,
        ticker_info: TickerInfo,
        timeframe: Timeframe,
        from: UnixMs,
        to: UnixMs,
    ) -> futures::future::BoxFuture<'_, Result<KlinePage, AdapterError>> {
        Box::pin(async move {
            fetch::fetch_klines_page(&mut self.hub, ticker_info, timeframe, from, to).await
        })
    }

    fn fetch_open_interest(
        &mut self,
        ticker_info: TickerInfo,
        timeframe: Timeframe,
        range: Option<(UnixMs, UnixMs)>,
    ) -> futures::future::BoxFuture<'_, Result<Vec<OpenInterest>, AdapterError>> {
        Box::pin(async move {
            fetch::fetch_historical_oi(&mut self.hub, ticker_info, range, timeframe).await
        })
    }

    fn fetch_depth_snapshot(
        &mut self,
        ticker: Ticker,
    ) -> futures::future::BoxFuture<'_, Result<DepthPayload, AdapterError>> {
        Box::pin(async move { fetch::fetch_depth_snapshot(&mut self.hub, ticker).await })
    }

    fn background_wait(&self, _: MarketKind) -> Option<std::time::Duration> {
        crate::adapter::limiter::RateLimiter::background_wait(self.hub.limiter(), BACKGROUND_SHARE)
    }

    fn fetch_trades(
        &mut self,
        ticker_info: TickerInfo,
        from_time: UnixMs,
        data_path: Option<PathBuf>,
    ) -> futures::future::BoxFuture<'_, Result<Vec<Trade>, AdapterError>> {
        Box::pin(async move {
            fetch::fetch_trades(&mut self.hub, ticker_info, from_time, data_path).await
        })
    }

    fn fetch_agg_trades(
        &mut self,
        ticker_info: TickerInfo,
        cursors: Vec<crate::adapter::aggtrades::AggFrom>,
    ) -> futures::future::BoxFuture<
        '_,
        Result<Vec<Vec<crate::adapter::aggtrades::AggTrade>>, AdapterError>,
    > {
        Box::pin(async move { fetch::fetch_agg_trades(&mut self.hub, ticker_info, &cursors).await })
    }
}

#[cfg(test)]
mod trade_wave_tests {
    use super::*;

    #[tokio::test]
    async fn depth_passes_deferred_history_near_futures_weight_limit() {
        use crate::adapter::http::FetchCommandHandler;
        use std::sync::atomic::{AtomicBool, Ordering};
        use tokio::sync::Notify;

        #[derive(Default)]
        struct Fixture {
            deferred: Notify,
            snapshot_sent: AtomicBool,
        }

        impl FetchCommandHandler<BinanceMarketScope> for Arc<Fixture> {
            fn background_wait(&self, _: MarketKind) -> Option<Duration> {
                const USED_WEIGHT: usize = 2_120;
                let capacity = (PERPS_LIMIT as f32 * (1.0 - LIMITER_BUFFER_PCT)) as usize;
                if !self.snapshot_sent.load(Ordering::Acquire)
                    && USED_WEIGHT as f32 >= capacity as f32 * BACKGROUND_SHARE
                {
                    self.deferred.notify_one();
                    return Some(Duration::from_secs(20));
                }
                None
            }

            fn fetch_ticker_metadata(
                &mut self,
                _: BinanceMarketScope,
            ) -> BoxFuture<'_, Result<super::super::TickerMetadataMap, AdapterError>> {
                unreachable!("fixture only sends depth and trade history")
            }

            fn fetch_ticker_stats(
                &mut self,
                _: BinanceMarketScope,
            ) -> BoxFuture<'_, Result<super::super::TickerStatsMap, AdapterError>> {
                unreachable!("fixture only sends depth and trade history")
            }

            fn fetch_depth_snapshot(
                &mut self,
                _: Ticker,
            ) -> BoxFuture<'_, Result<DepthPayload, AdapterError>> {
                self.snapshot_sent.store(true, Ordering::Release);
                Box::pin(async {
                    Ok(DepthPayload {
                        last_update_id: 1,
                        time: UnixMs::new(1),
                        bids: vec![],
                        asks: vec![],
                    })
                })
            }

            fn fetch_trades(
                &mut self,
                _: TickerInfo,
                _: UnixMs,
                _: Option<PathBuf>,
            ) -> BoxFuture<'_, Result<Vec<Trade>, AdapterError>> {
                assert!(self.snapshot_sent.load(Ordering::Acquire));
                Box::pin(async { Ok(vec![]) })
            }

            fn fetch_agg_trades(
                &mut self,
                _: TickerInfo,
                cursors: Vec<AggFrom>,
            ) -> BoxFuture<'_, Result<TradePages, AdapterError>> {
                Box::pin(async move { Ok(vec![vec![]; cursors.len()]) })
            }
        }

        let fixture = Arc::new(Fixture::default());
        let port = super::super::spawn_fetch_worker(fixture.clone());
        let ticker = Ticker::new("BTCUSDT", Exchange::BinanceLinear);
        let history_port = port.clone();
        let history = tokio::spawn(async move {
            history_port
                .request(|reply| BinanceCommand::Trades {
                    ticker: TickerInfo::new(ticker, 0.1, 0.001, None),
                    from_time: UnixMs::new(1),
                    data_path: None,
                    reply,
                })
                .await
        });
        tokio::time::timeout(Duration::from_secs(1), fixture.deferred.notified())
            .await
            .unwrap();
        assert!(!history.is_finished());
        let repaired = tokio::time::timeout(
            Duration::from_secs(1),
            port.request(|reply| BinanceCommand::AggTrades {
                ticker: TickerInfo::new(ticker, 0.1, 0.001, None),
                cursors: vec![AggFrom::Id(1), AggFrom::Id(1_001)],
                repair: true,
                reply,
            }),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(repaired.len(), 2);
        assert!(!history.is_finished());
        let depth = tokio::time::timeout(
            Duration::from_secs(1),
            port.request(|reply| BinanceCommand::DepthSnapshot { ticker, reply }),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(depth.last_update_id, 1);
        assert!(
            tokio::time::timeout(Duration::from_secs(3), history)
                .await
                .unwrap()
                .unwrap()
                .is_ok()
        );
    }

    #[tokio::test]
    async fn spot_reply_does_not_wait_for_pending_futures_request() {
        use tokio::sync::mpsc;
        let make_port = || {
            let (tx, rx) = mpsc::channel(2);
            let (low, _) = mpsc::channel(2);
            (RequestPort::with_low_priority(tx, low, |_| false), rx)
        };
        let (spot, mut spot_requests) = make_port();
        let (linear, mut linear_requests) = make_port();
        let (inverse, _inverse_requests) = make_port();
        let handle = BinanceHandle {
            spot,
            linear,
            inverse,
            trade_waves: Arc::default(),
            proxy_cfg: None,
        };
        let run = handle.clone();
        let slow = tokio::spawn(async move {
            run.fetch_depth_snapshot(Ticker::new("BTCUSDT", Exchange::BinanceLinear))
                .await
        });
        let pending = linear_requests.recv().await.unwrap();
        let serve_spot = async {
            let BinanceCommand::DepthSnapshot { ticker, reply } =
                spot_requests.recv().await.unwrap()
            else {
                panic!("wrong market command")
            };
            assert_eq!(ticker.exchange, Exchange::BinanceSpot);
            assert!(
                reply
                    .send(Err(AdapterError::InvalidRequest("fixture".into())))
                    .is_ok()
            );
        };
        let (spot, ()) = tokio::join!(
            handle.fetch_depth_snapshot(Ticker::new("BTCUSDT", Exchange::BinanceSpot)),
            serve_spot,
        );
        assert!(matches!(spot, Err(AdapterError::InvalidRequest(_))));
        assert!(!slow.is_finished());
        drop(pending);
        assert!(slow.await.unwrap().is_err());
    }

    #[test]
    fn overlapping_waves_only_request_new_pages_and_short_pages_are_rechecked() {
        let waves = TradeWaves::default();
        let ticker = Ticker::new("BTCUSDT", Exchange::BinanceLinear);
        let first = [AggFrom::Id(1000), AggFrom::Id(2000)];
        let second = [AggFrom::Id(2000), AggFrom::Id(3000)];
        let (a, reused) = waves.register(ticker, &first, |missing| {
            assert_eq!(missing, first);
            async { Ok(vec![vec![]; 2]) }.boxed()
        });
        assert_eq!(reused, 0);
        let (b, reused) = waves.register(ticker, &second, |missing| {
            assert_eq!(missing, second[1..]);
            async { Ok(vec![vec![]]) }.boxed()
        });
        assert_eq!(reused, 1);
        futures::executor::block_on(async {
            assert!(
                futures::future::join_all(a.into_iter().chain(b))
                    .await
                    .iter()
                    .all(Result::is_ok)
            );
        });
        let (_, reused) = waves.register(ticker, &first, |missing| {
            assert_eq!(missing, first);
            async { Ok(vec![vec![]; 2]) }.boxed()
        });
        assert_eq!(reused, 0);
    }
}
