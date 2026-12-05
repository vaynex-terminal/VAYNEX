use crate::{
    Event, Kline, PushFrequency, Ticker, TickerInfo, Timeframe, UnixMs,
    adapter::{
        Exchange, KlinePage, MarketKind, StreamTicksize, limiter::FixedWindowRateLimiterConfig,
    },
    depth::DepthPayload,
    unit::{ContractSize, qty::RawQtyUnit},
};

use super::{AdapterError, HttpHub, RequestPort};
use std::{collections::HashMap, time::Duration};

pub mod fetch;
pub mod stream;

const FETCH_DOMAIN: &str = "https://api.mexc.com/api";
const MEXC_FUTURES_WS_DOMAIN: &str = "contract.mexc.com";
const MEXC_FUTURES_WS_PATH: &str = "/edge";
const LIMIT: usize = 10;
const REFILL_RATE: Duration = Duration::from_secs(2);
const LIMITER_BUFFER_PCT: f32 = 0.0;

fn exchange_from_market_type(market: MarketKind) -> Exchange {
    match market {
        MarketKind::Spot => Exchange::MexcSpot,
        MarketKind::LinearPerps => Exchange::MexcLinear,
        MarketKind::InversePerps => Exchange::MexcInverse,
    }
}

fn raw_qty_unit_from_market_type(market: MarketKind) -> RawQtyUnit {
    match market {
        MarketKind::Spot => RawQtyUnit::Base,
        MarketKind::LinearPerps | MarketKind::InversePerps => RawQtyUnit::Contracts,
    }
}

fn contract_size_for_market(
    ticker_info: TickerInfo,
    market: MarketKind,
    context: &str,
) -> Result<ContractSize, AdapterError> {
    match market {
        MarketKind::Spot => Ok(ContractSize::new(0)), // 10^0 = 1.0
        MarketKind::LinearPerps | MarketKind::InversePerps => {
            ticker_info.contract_size.ok_or_else(|| {
                AdapterError::ParseError(format!(
                    "Missing contract size for {} in {context}",
                    ticker_info.ticker
                ))
            })
        }
    }
}

fn mexc_perps_market_from_symbol(
    symbol: &str,
    contract_sizes: Option<&HashMap<Ticker, ContractSize>>,
) -> Option<MarketKind> {
    if symbol.ends_with("USDT") {
        return Some(MarketKind::LinearPerps);
    }
    if symbol.ends_with("USD") {
        return Some(MarketKind::InversePerps);
    }

    let contract_sizes = contract_sizes?;

    let has_linear = contract_sizes.contains_key(&Ticker::new(symbol, Exchange::MexcLinear));
    let has_inverse = contract_sizes.contains_key(&Ticker::new(symbol, Exchange::MexcInverse));

    match (has_linear, has_inverse) {
        (true, false) => Some(MarketKind::LinearPerps),
        (false, true) => Some(MarketKind::InversePerps),
        _ => None,
    }
}

fn convert_to_mexc_timeframe(timeframe: Timeframe, market: MarketKind) -> Option<&'static str> {
    if market == MarketKind::Spot {
        match timeframe {
            Timeframe::M1 => Some("1m"),
            Timeframe::M5 => Some("5m"),
            Timeframe::M15 => Some("15m"),
            Timeframe::M30 => Some("30m"),
            Timeframe::H1 => Some("60m"),
            Timeframe::H4 => Some("4h"),
            Timeframe::D1 => Some("1d"),
            Timeframe::W1 => Some("1W"),
            Timeframe::MN1 => Some("1M"),
            _ => None,
        }
    } else {
        match timeframe {
            Timeframe::M1 => Some("Min1"),
            Timeframe::M5 => Some("Min5"),
            Timeframe::M15 => Some("Min15"),
            Timeframe::M30 => Some("Min30"),
            Timeframe::H1 => Some("Min60"),
            Timeframe::H4 => Some("Hour4"),
            Timeframe::D1 => Some("Day1"),
            Timeframe::W1 => Some("Week1"),
            Timeframe::MN1 => Some("Month1"),
            _ => None,
        }
    }
}

fn kline_source(target: Timeframe) -> Timeframe {
    match target {
        Timeframe::M3 => Timeframe::M1,
        Timeframe::H2 => Timeframe::H1,
        Timeframe::H12 => Timeframe::H4,
        _ => target,
    }
}

/// Build a bucket only if every expected source bar is present. The forming
/// bucket may contain fewer bars, through the current source interval.
fn complete_kline_bucket(
    bars: &[crate::Kline],
    target: Timeframe,
    source: Timeframe,
    through: crate::UnixMs,
) -> Option<crate::Kline> {
    let first = *bars.first()?;
    let start = first.time.floor_to(target);
    let step = source.to_milliseconds();
    let last = start
        .next_bucket(target)
        .saturating_sub(step)
        .min(through.floor_to(source));
    if first.time != start
        || last < start
        || bars.last()?.time != last
        || bars.len() as u64 != last.saturating_diff(start) / step + 1
        || bars
            .windows(2)
            .any(|pair| pair[0].time.next_bucket(source) != pair[1].time)
    {
        return None;
    }
    Some(
        bars[1..]
            .iter()
            .fold(first, |merged, bar| merged.merged_with(bar)),
    )
}

#[derive(Debug, Clone, Copy)]
pub struct MexcConfig {
    pub limit: usize,
    pub refill_rate: Duration,
    pub limiter_buffer_pct: f32,
}

impl Default for MexcConfig {
    fn default() -> Self {
        Self {
            limit: LIMIT,
            refill_rate: REFILL_RATE,
            limiter_buffer_pct: LIMITER_BUFFER_PCT,
        }
    }
}

impl MexcConfig {
    fn limiter_config(self) -> FixedWindowRateLimiterConfig {
        FixedWindowRateLimiterConfig::new(
            self.limit,
            self.refill_rate,
            self.limiter_buffer_pct,
            reqwest::StatusCode::TOO_MANY_REQUESTS,
        )
    }
}

pub type MexcLimiter = crate::adapter::limiter::FixedWindowRateLimiter;

#[derive(Debug, Clone, Default)]
pub struct MexcMarketScope {
    pub markets: Vec<MarketKind>,
    pub contract_sizes: Option<HashMap<Ticker, ContractSize>>,
}

impl MexcMarketScope {
    pub fn metadata(markets: &[MarketKind]) -> Self {
        Self {
            markets: markets.to_vec(),
            contract_sizes: None,
        }
    }

    pub fn stats(
        markets: &[MarketKind],
        contract_sizes: Option<HashMap<Ticker, ContractSize>>,
    ) -> Self {
        Self {
            markets: markets.to_vec(),
            contract_sizes,
        }
    }
}

type MexcCommand = super::FetchCommand<MexcMarketScope>;

#[derive(Clone)]
pub struct MexcHandle {
    request_port: RequestPort<MexcCommand>,
    proxy_cfg: Option<crate::proxy::Proxy>,
}

impl MexcHandle {
    pub fn new(
        client: reqwest::Client,
        proxy: Option<&crate::proxy::Proxy>,
    ) -> Result<Self, AdapterError> {
        let worker = Worker::new(client)?;
        let request_port = super::spawn_fetch_worker(worker);

        Ok(Self {
            request_port,
            proxy_cfg: proxy.cloned(),
        })
    }

    pub async fn fetch_ticker_metadata(
        &self,
        market_scope: MexcMarketScope,
    ) -> Result<super::TickerMetadataMap, AdapterError> {
        self.request_port
            .request(move |reply| MexcCommand::TickerMetadata {
                market_scope,
                reply,
            })
            .await
    }

    pub async fn fetch_ticker_stats(
        &self,
        market_scope: MexcMarketScope,
    ) -> Result<super::TickerStatsMap, AdapterError> {
        self.request_port
            .request(move |reply| MexcCommand::TickerStats {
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
        self.request_port
            .request(move |reply| MexcCommand::Klines {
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
        self.request_port
            .request(move |reply| MexcCommand::KlinePage {
                ticker,
                timeframe,
                from,
                to,
                reply,
            })
            .await
    }

    pub async fn fetch_depth_snapshot(&self, ticker: Ticker) -> Result<DepthPayload, AdapterError> {
        self.request_port
            .request(move |reply| MexcCommand::DepthSnapshot { ticker, reply })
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
    hub: HttpHub<MexcLimiter>,
}

impl Worker {
    fn new(client: reqwest::Client) -> Result<Self, AdapterError> {
        let config = MexcConfig::default();

        let limiter = MexcLimiter::new(config.limiter_config());
        let hub = HttpHub::with_client(client, limiter);

        Ok(Self { hub })
    }
}

impl super::FetchCommandHandler<MexcMarketScope> for Worker {
    fn fetch_ticker_metadata(
        &mut self,
        market_scope: MexcMarketScope,
    ) -> futures::future::BoxFuture<'_, Result<super::TickerMetadataMap, AdapterError>> {
        Box::pin(
            async move { fetch::fetch_ticker_metadata(&mut self.hub, &market_scope.markets).await },
        )
    }

    fn fetch_ticker_stats(
        &mut self,
        market_scope: MexcMarketScope,
    ) -> futures::future::BoxFuture<'_, Result<super::TickerStatsMap, AdapterError>> {
        Box::pin(async move {
            fetch::fetch_ticker_stats(
                &mut self.hub,
                &market_scope.markets,
                market_scope.contract_sizes.as_ref(),
            )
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

    fn fetch_depth_snapshot(
        &mut self,
        ticker: Ticker,
    ) -> futures::future::BoxFuture<'_, Result<DepthPayload, AdapterError>> {
        Box::pin(async move { fetch::fetch_depth_snapshot(&mut self.hub, ticker).await })
    }
}

#[cfg(test)]
mod candle_aggregation_tests {
    use super::{complete_kline_bucket, kline_source};
    use crate::{Kline, Qty, Timeframe, UnixMs, Volume, unit::MinTicksize};

    #[test]
    fn unsupported_intervals_build_only_from_contiguous_native_candles() {
        for (target, source) in [
            (Timeframe::M3, Timeframe::M1),
            (Timeframe::H2, Timeframe::H1),
            (Timeframe::H12, Timeframe::H4),
        ] {
            assert_eq!(kline_source(target), source);
            let step = source.to_milliseconds();
            let width = target.to_milliseconds();
            let start = 1_796_256_000_000u64.div_euclid(width) * width;
            let bars: Vec<_> = (0..width / step)
                .map(|i| {
                    let price = 100.0 + i as f64;
                    Kline::new(
                        start + i * step,
                        price,
                        price + 1.5,
                        price - 1.5,
                        price + 0.5,
                        Volume::TotalOnly(Qty::from_f64(7.0)),
                        MinTicksize::new(-2),
                    )
                })
                .collect();
            let last = *bars.last().unwrap();
            let merged = complete_kline_bucket(&bars, target, source, last.time).unwrap();
            assert_eq!(merged.time, UnixMs::new(start));
            assert_eq!(merged.open, bars[0].open);
            assert_eq!(merged.low, bars[0].low);
            assert_eq!(merged.high, last.high);
            assert_eq!(merged.close, last.close);
            assert!(
                matches!(merged.volume, Volume::TotalOnly(qty) if qty == Qty::from_f64(7.0 * bars.len() as f64))
            );
            assert!(complete_kline_bucket(&bars[1..], target, source, last.time).is_none());
            assert!(complete_kline_bucket(&bars[..1], target, source, last.time).is_none());
            assert_eq!(
                complete_kline_bucket(&bars[..1], target, source, bars[0].time)
                    .unwrap()
                    .time,
                bars[0].time
            );
        }
    }
}
