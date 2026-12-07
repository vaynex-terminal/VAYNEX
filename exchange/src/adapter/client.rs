use super::{
    AdapterError, Event, Exchange, KlinePage, MarketKind, StreamConfig, StreamKind, StreamTicksize,
    Venue, dukascopy,
    hub::{binance, bybit, hyperliquid, mexc, okex},
};
use crate::{
    Kline, OpenInterest, TickMultiplier, Ticker, TickerInfo, TickerStats, Timeframe, Trade, UnixMs,
};

use futures::{StreamExt, stream, stream::BoxStream};
use std::{collections::HashMap, path::PathBuf, sync::Arc};

// Keep topics per websocket conservative across venues
// allow up to 100 tickers per websocket stream
pub const MAX_TRADE_TICKERS_PER_STREAM: usize = 100;
pub const MAX_KLINE_STREAMS_PER_STREAM: usize = 100;

#[derive(Clone)]
pub struct AdapterHandles {
    binance: Option<binance::BinanceHandle>,
    bybit: Option<bybit::BybitHandle>,
    hyperliquid: Option<hyperliquid::HyperliquidHandle>,
    okex: Option<okex::OkexHandle>,
    mexc: Option<mexc::MexcHandle>,
}

impl AdapterHandles {
    pub fn spawn_venue(
        &mut self,
        client: &reqwest::Client,
        venue: Venue,
        proxy: Option<&super::proxy::Proxy>,
    ) -> Result<(), AdapterError> {
        match venue {
            Venue::Binance => {
                self.binance = Some(binance::BinanceHandle::new(client.clone(), proxy)?);
            }
            Venue::Bybit => {
                self.bybit = Some(bybit::BybitHandle::new(client.clone(), proxy)?);
            }
            Venue::Hyperliquid => {
                self.hyperliquid =
                    Some(hyperliquid::HyperliquidHandle::new(client.clone(), proxy)?);
            }
            Venue::Okex => {
                self.okex = Some(okex::OkexHandle::new(client.clone(), proxy)?);
            }
            Venue::Mexc => {
                self.mexc = Some(mexc::MexcHandle::new(client.clone(), proxy)?);
            }
            // broker feeds through MetaTrader are not part of VAYNEX
            Venue::Mt5 => {}
            // module-wide feeds, no handle
            Venue::Dukascopy => dukascopy::start_quotes(),
        }

        Ok(())
    }

    pub fn spawn_venues(
        client: &reqwest::Client,
        venues: impl IntoIterator<Item = Venue>,
        proxy: Option<&super::proxy::Proxy>,
    ) -> Self {
        let mut out = Self {
            binance: None,
            bybit: None,
            hyperliquid: None,
            okex: None,
            mexc: None,
        };

        for venue in venues {
            if let Err(err) = out.spawn_venue(client, venue, proxy) {
                log::error!("Failed to spawn {venue} adapter: {err}");
            }
        }

        out
    }

    fn missing_venue_stream(
        exchange: Exchange,
        streams: Arc<[StreamKind]>,
    ) -> BoxStream<'static, Event> {
        let err = format!("Adapter unavailable for {}", exchange.venue());
        stream::once(async move { Event::Disconnected(streams, err) }).boxed()
    }

    fn missing_venue_error(venue: Venue) -> AdapterError {
        let err = format!("Adapter unavailable for venue {venue}");
        AdapterError::unavailable(venue, err)
    }

    fn depth_scope(config: &StreamConfig<TickerInfo>) -> Arc<[StreamKind]> {
        let ticker_info = config.id;
        let depth_aggr = if config.exchange.is_depth_client_aggr() {
            StreamTicksize::Client
        } else {
            StreamTicksize::ServerSide(config.tick_mltp.unwrap_or(TickMultiplier(1)))
        };

        Arc::from(
            vec![StreamKind::Depth {
                ticker_info,
                depth_aggr,
                push_freq: config.push_freq,
            }]
            .into_boxed_slice(),
        )
    }

    fn trade_scope(config: &StreamConfig<Vec<TickerInfo>>) -> Arc<[StreamKind]> {
        Arc::from(
            config
                .id
                .iter()
                .map(|ticker_info| StreamKind::Trades {
                    ticker_info: *ticker_info,
                })
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        )
    }

    fn kline_scope(config: &StreamConfig<Vec<(TickerInfo, Timeframe)>>) -> Arc<[StreamKind]> {
        Arc::from(
            config
                .id
                .iter()
                .map(|(ticker_info, timeframe)| StreamKind::Kline {
                    ticker_info: *ticker_info,
                    timeframe: *timeframe,
                })
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        )
    }

    pub(super) fn kline_stream_inner(
        &self,
        config: &StreamConfig<Vec<(TickerInfo, Timeframe)>>,
    ) -> BoxStream<'static, Event> {
        let stream_scope = Self::kline_scope(config);
        let streams = config.id.clone();
        let market_kind = config.exchange.market_type();

        let missing_venue_stream =
            || Self::missing_venue_stream(config.exchange, stream_scope.clone());

        match config.exchange.venue() {
            Venue::Binance => self
                .binance
                .clone()
                .map_or_else(missing_venue_stream, |handle| {
                    handle.connect_kline_stream(streams, market_kind).boxed()
                }),
            Venue::Bybit => self
                .bybit
                .clone()
                .map_or_else(missing_venue_stream, |handle| {
                    handle.connect_kline_stream(streams, market_kind).boxed()
                }),
            Venue::Hyperliquid => self
                .hyperliquid
                .clone()
                .map_or_else(missing_venue_stream, |handle| {
                    handle.connect_kline_stream(streams, market_kind).boxed()
                }),
            Venue::Okex => self
                .okex
                .clone()
                .map_or_else(missing_venue_stream, |handle| {
                    handle.connect_kline_stream(streams, market_kind).boxed()
                }),
            Venue::Mexc => self
                .mexc
                .clone()
                .map_or_else(missing_venue_stream, |handle| {
                    handle.connect_kline_stream(streams, market_kind).boxed()
                }),
            Venue::Mt5 => missing_venue_stream(),
            Venue::Dukascopy => dukascopy::connect_kline_stream(streams),
        }
    }

    pub(super) fn trade_stream_inner(
        &self,
        config: &StreamConfig<Vec<TickerInfo>>,
    ) -> BoxStream<'static, Event> {
        let stream_scope = Self::trade_scope(config);
        let streams = config.id.clone();
        let market_kind = config.exchange.market_type();

        let missing_venue_stream =
            || Self::missing_venue_stream(config.exchange, stream_scope.clone());

        match config.exchange.venue() {
            Venue::Binance => self
                .binance
                .clone()
                .map_or_else(missing_venue_stream, |handle| {
                    handle.connect_trade_stream(streams, market_kind).boxed()
                }),
            Venue::Bybit => self
                .bybit
                .clone()
                .map_or_else(missing_venue_stream, |handle| {
                    handle.connect_trade_stream(streams, market_kind).boxed()
                }),
            Venue::Hyperliquid => self
                .hyperliquid
                .clone()
                .map_or_else(missing_venue_stream, |handle| {
                    handle.connect_trade_stream(streams, market_kind).boxed()
                }),
            Venue::Okex => self
                .okex
                .clone()
                .map_or_else(missing_venue_stream, |handle| {
                    handle.connect_trade_stream(streams, market_kind).boxed()
                }),
            Venue::Mexc => self
                .mexc
                .clone()
                .map_or_else(missing_venue_stream, |handle| {
                    handle.connect_trade_stream(streams, market_kind).boxed()
                }),
            Venue::Mt5 => missing_venue_stream(),
            // bid quotes: no trade prints
            Venue::Dukascopy => dukascopy::idle_stream(stream_scope.clone()),
        }
    }

    pub(super) fn depth_stream_inner(
        &self,
        config: &StreamConfig<TickerInfo>,
    ) -> BoxStream<'static, Event> {
        let stream_scope = Self::depth_scope(config);
        let ticker_info = config.id;
        let push_freq = config.push_freq;
        let depth_aggr = if config.exchange.is_depth_client_aggr() {
            StreamTicksize::Client
        } else {
            StreamTicksize::ServerSide(config.tick_mltp.unwrap_or(TickMultiplier(1)))
        };

        let missing_venue_stream =
            || Self::missing_venue_stream(config.exchange, stream_scope.clone());

        match config.exchange.venue() {
            Venue::Binance => self
                .binance
                .clone()
                .map_or_else(missing_venue_stream, |handle| {
                    handle
                        .connect_depth_stream(ticker_info, depth_aggr, push_freq)
                        .boxed()
                }),
            Venue::Bybit => self
                .bybit
                .clone()
                .map_or_else(missing_venue_stream, |handle| {
                    handle
                        .connect_depth_stream(ticker_info, depth_aggr, push_freq)
                        .boxed()
                }),
            Venue::Hyperliquid => {
                self.hyperliquid
                    .clone()
                    .map_or_else(missing_venue_stream, |handle| {
                        handle
                            .connect_depth_stream(ticker_info, depth_aggr, push_freq)
                            .boxed()
                    })
            }
            Venue::Okex => self
                .okex
                .clone()
                .map_or_else(missing_venue_stream, |handle| {
                    handle
                        .connect_depth_stream(ticker_info, depth_aggr, push_freq)
                        .boxed()
                }),
            Venue::Mexc => self
                .mexc
                .clone()
                .map_or_else(missing_venue_stream, |handle| {
                    handle
                        .connect_depth_stream(ticker_info, depth_aggr, push_freq)
                        .boxed()
                }),
            Venue::Mt5 => missing_venue_stream(),
            // bid quotes: no order book
            Venue::Dukascopy => dukascopy::idle_stream(stream_scope.clone()),
        }
    }

    /// Returns a map of tickers to their [`TickerInfo`].
    /// If metadata for a ticker can't be fetched/parsed expectedly, it will still be included in the map as `None`.
    ///
    /// `Binance`, `Bybit`, and `Hyperliquid` are fetched per market, while
    /// `Okex` and `Mexc` handle market branching internally due to combined perps endpoints.
    pub(super) async fn fetch_ticker_metadata_inner(
        &self,
        venue: Venue,
        markets: &[MarketKind],
    ) -> Result<HashMap<Ticker, Option<TickerInfo>>, AdapterError> {
        match venue {
            Venue::Binance => {
                let Some(handle) = self.binance.as_ref() else {
                    return Err(Self::missing_venue_error(venue));
                };

                let mut out = HashMap::default();
                for market in markets {
                    out.extend(
                        handle
                            .fetch_ticker_metadata(binance::BinanceMarketScope::metadata(*market))
                            .await?,
                    );
                }
                Ok(out)
            }
            Venue::Bybit => {
                let Some(handle) = self.bybit.as_ref() else {
                    return Err(Self::missing_venue_error(venue));
                };

                let mut out = HashMap::default();
                for market in markets {
                    out.extend(handle.fetch_ticker_metadata(*market).await?);
                }
                Ok(out)
            }
            Venue::Hyperliquid => {
                let Some(handle) = self.hyperliquid.as_ref() else {
                    return Err(Self::missing_venue_error(venue));
                };

                let mut out = HashMap::default();
                for market in markets {
                    out.extend(handle.fetch_ticker_metadata(*market).await?);
                }
                Ok(out)
            }
            Venue::Okex => {
                let Some(handle) = self.okex.as_ref() else {
                    return Err(Self::missing_venue_error(venue));
                };
                handle.fetch_ticker_metadata(markets.to_vec()).await
            }
            Venue::Mexc => {
                let Some(handle) = self.mexc.as_ref() else {
                    return Err(Self::missing_venue_error(venue));
                };
                handle
                    .fetch_ticker_metadata(mexc::MexcMarketScope::metadata(markets))
                    .await
            }
            Venue::Mt5 => Err(Self::missing_venue_error(venue)),
            Venue::Dukascopy => Ok(dukascopy::ticker_metadata()),
        }
    }

    /// Returns a map of tickers to their [`TickerStats`].
    ///
    /// `Binance`, `Bybit`, and `Hyperliquid` are fetched per market, while
    /// `Okex` and `Mexc` handle market branching internally due to combined perps endpoints.
    pub(super) async fn fetch_ticker_stats_inner(
        &self,
        venue: Venue,
        markets: &[MarketKind],
        contract_sizes: Option<HashMap<Ticker, crate::unit::ContractSize>>,
    ) -> Result<HashMap<Ticker, TickerStats>, AdapterError> {
        match venue {
            Venue::Binance => {
                let Some(handle) = self.binance.as_ref() else {
                    return Err(Self::missing_venue_error(venue));
                };

                let mut out = HashMap::default();
                for market in markets {
                    out.extend(
                        handle
                            .fetch_ticker_stats(binance::BinanceMarketScope::stats(
                                *market,
                                contract_sizes.clone(),
                            ))
                            .await?,
                    );
                }
                Ok(out)
            }
            Venue::Bybit => {
                let Some(handle) = self.bybit.as_ref() else {
                    return Err(Self::missing_venue_error(venue));
                };

                let mut out = HashMap::default();
                for market in markets {
                    out.extend(handle.fetch_ticker_stats(*market).await?);
                }
                Ok(out)
            }
            Venue::Hyperliquid => {
                let Some(handle) = self.hyperliquid.as_ref() else {
                    return Err(Self::missing_venue_error(venue));
                };

                let mut out = HashMap::default();
                for market in markets {
                    out.extend(handle.fetch_ticker_stats(*market).await?);
                }
                Ok(out)
            }
            Venue::Okex => {
                let Some(handle) = self.okex.as_ref() else {
                    return Err(Self::missing_venue_error(venue));
                };
                handle.fetch_ticker_stats(markets.to_vec()).await
            }
            Venue::Mexc => {
                let Some(handle) = self.mexc.as_ref() else {
                    return Err(Self::missing_venue_error(venue));
                };
                handle
                    .fetch_ticker_stats(mexc::MexcMarketScope::stats(markets, contract_sizes))
                    .await
            }
            Venue::Mt5 => Err(Self::missing_venue_error(venue)),
            Venue::Dukascopy => dukascopy::ticker_stats().await,
        }
    }

    /// XAUUSD (spot) bars of `[from, to)`: Dukascopy's day files up to the start of yesterday,
    /// then the CFD feed (Binance XAUUSDT on the Swissquote price level) for yesterday and
    /// today. Dukascopy serves those two days only hour by hour, ~40 throttled downloads, which
    /// left the chart waiting with one odd bar; the CFD feed has them at once.
    async fn spot_klines(
        &self,
        timeframe: Timeframe,
        from: u64,
        to: u64,
    ) -> Result<Vec<Kline>, AdapterError> {
        let split = spot_split(timeframe);
        let mut out = if from < split {
            dukascopy::fetch_klines(
                timeframe,
                Some((
                    UnixMs::new(from),
                    UnixMs::new(to.min(split).saturating_sub(1)),
                )),
            )
            .await?
        } else {
            Vec::new()
        };
        if to > split {
            let mut info = dukascopy::ticker_info();
            info.ticker = super::convert::ticker();
            let recent = Box::pin(self.fetch_klines(
                info,
                timeframe,
                Some((
                    UnixMs::new(from.max(split)),
                    UnixMs::new(to.saturating_sub(1)),
                )),
            ))
            .await;
            match recent {
                // prices only: Binance's volume would tower over Dukascopy's tick counts
                Ok(bars) => out.extend(bars.into_iter().filter(|k| k.time.as_u64() >= split).map(
                    |mut k| {
                        k.volume = crate::Volume::TotalOnly(crate::unit::Qty::ZERO);
                        k
                    },
                )),
                // without Binance, the two days come from Dukascopy after all
                Err(_) => out.extend(
                    dukascopy::fetch_klines(
                        timeframe,
                        Some((
                            UnixMs::new(from.max(split)),
                            UnixMs::new(to.saturating_sub(1)),
                        )),
                    )
                    .await?,
                ),
            }
        }
        out.sort_unstable_by_key(|k| k.time);
        out.dedup_by_key(|k| k.time);
        Ok(out)
    }

    pub(super) async fn fetch_klines_inner(
        &self,
        ticker_info: TickerInfo,
        timeframe: Timeframe,
        range: Option<(UnixMs, UnixMs)>,
    ) -> Result<Vec<Kline>, AdapterError> {
        let venue = ticker_info.ticker.exchange.venue();

        match venue {
            Venue::Binance => {
                let Some(handle) = self.binance.as_ref() else {
                    return Err(Self::missing_venue_error(venue));
                };
                handle.fetch_klines(ticker_info, timeframe, range).await
            }
            Venue::Bybit => {
                let Some(handle) = self.bybit.as_ref() else {
                    return Err(Self::missing_venue_error(venue));
                };
                handle.fetch_klines(ticker_info, timeframe, range).await
            }
            Venue::Hyperliquid => {
                let Some(handle) = self.hyperliquid.as_ref() else {
                    return Err(Self::missing_venue_error(venue));
                };
                handle.fetch_klines(ticker_info, timeframe, range).await
            }
            Venue::Okex => {
                let Some(handle) = self.okex.as_ref() else {
                    return Err(Self::missing_venue_error(venue));
                };
                handle.fetch_klines(ticker_info, timeframe, range).await
            }
            Venue::Mexc => {
                let Some(handle) = self.mexc.as_ref() else {
                    return Err(Self::missing_venue_error(venue));
                };
                handle.fetch_klines(ticker_info, timeframe, range).await
            }
            Venue::Mt5 => Err(Self::missing_venue_error(venue)),
            Venue::Dukascopy => {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_millis() as u64);
                let (from, to) = match range {
                    Some((from, to)) => (from.as_u64(), to.as_u64().saturating_add(1)),
                    None => (
                        now.saturating_sub(500 * timeframe.to_milliseconds()),
                        timeframe.next_bucket_start(now),
                    ),
                };
                Box::pin(self.spot_klines(timeframe, from, to)).await
            }
        }
    }

    pub(super) async fn fetch_klines_page_inner(
        &self,
        ticker_info: TickerInfo,
        timeframe: Timeframe,
        from: UnixMs,
        to: UnixMs,
    ) -> Result<KlinePage, AdapterError> {
        let venue = ticker_info.ticker.exchange.venue();

        match venue {
            Venue::Binance => {
                let Some(handle) = self.binance.as_ref() else {
                    return Err(Self::missing_venue_error(venue));
                };
                handle
                    .fetch_klines_page(ticker_info, timeframe, from, to)
                    .await
            }
            Venue::Bybit => {
                let Some(handle) = self.bybit.as_ref() else {
                    return Err(Self::missing_venue_error(venue));
                };
                handle
                    .fetch_klines_page(ticker_info, timeframe, from, to)
                    .await
            }
            Venue::Hyperliquid => {
                let Some(handle) = self.hyperliquid.as_ref() else {
                    return Err(Self::missing_venue_error(venue));
                };
                handle
                    .fetch_klines_page(ticker_info, timeframe, from, to)
                    .await
            }
            Venue::Okex => {
                let Some(handle) = self.okex.as_ref() else {
                    return Err(Self::missing_venue_error(venue));
                };
                handle
                    .fetch_klines_page(ticker_info, timeframe, from, to)
                    .await
            }
            Venue::Mexc => {
                let Some(handle) = self.mexc.as_ref() else {
                    return Err(Self::missing_venue_error(venue));
                };
                handle
                    .fetch_klines_page(ticker_info, timeframe, from, to)
                    .await
            }
            Venue::Mt5 => Err(Self::missing_venue_error(venue)),
            Venue::Dukascopy => {
                let split = spot_split(timeframe);
                if to.as_u64() <= split {
                    dukascopy::fetch_klines_page(timeframe, from, to).await
                } else {
                    let data =
                        Box::pin(self.spot_klines(timeframe, from.as_u64(), to.as_u64())).await?;
                    Ok(KlinePage::new(data, from, to))
                }
            }
        }
    }

    pub(super) async fn fetch_open_interest_inner(
        &self,
        ticker_info: TickerInfo,
        timeframe: Timeframe,
        range: Option<(UnixMs, UnixMs)>,
    ) -> Result<Vec<OpenInterest>, AdapterError> {
        let exchange = ticker_info.ticker.exchange;
        // the exchanges publish 5m / 15m / 30m / 1h / 4h / 1d samples only
        let timeframe = match timeframe {
            Timeframe::M1 | Timeframe::M3 | Timeframe::M5 => Timeframe::M5,
            Timeframe::H2 => Timeframe::H1,
            Timeframe::H12 | Timeframe::D1 | Timeframe::W1 | Timeframe::MN1 => Timeframe::D1,
            other if other < Timeframe::M1 => Timeframe::M5,
            other => other,
        };

        match exchange {
            Exchange::BinanceLinear | Exchange::BinanceInverse => {
                let Some(handle) = self.binance.as_ref() else {
                    return Err(Self::missing_venue_error(exchange.venue()));
                };
                handle
                    .fetch_open_interest(ticker_info, timeframe, range)
                    .await
            }
            Exchange::BybitLinear | Exchange::BybitInverse => {
                let Some(handle) = self.bybit.as_ref() else {
                    return Err(Self::missing_venue_error(exchange.venue()));
                };
                handle
                    .fetch_open_interest(ticker_info, timeframe, range)
                    .await
            }
            Exchange::OkexLinear | Exchange::OkexInverse => {
                let Some(handle) = self.okex.as_ref() else {
                    return Err(Self::missing_venue_error(exchange.venue()));
                };
                handle
                    .fetch_open_interest(ticker_info, timeframe, range)
                    .await
            }
            _ => Err(AdapterError::InvalidRequest(format!(
                "Open interest data not available for {exchange}"
            ))),
        }
    }

    /// One page of raw Binance aggregate trades of `ticker_info`'s own market.
    pub async fn fetch_agg_trades(
        &self,
        ticker_info: TickerInfo,
        from: crate::adapter::aggtrades::AggFrom,
    ) -> Result<Vec<crate::adapter::aggtrades::AggTrade>, AdapterError> {
        self.fetch_agg_trade_pages(ticker_info, vec![from])
            .await?
            .pop()
            .ok_or_else(|| AdapterError::ParseError("Missing aggregate trade page".into()))
    }

    pub async fn fetch_agg_trade_pages(
        &self,
        ticker_info: TickerInfo,
        cursors: Vec<crate::adapter::aggtrades::AggFrom>,
    ) -> Result<Vec<Vec<crate::adapter::aggtrades::AggTrade>>, AdapterError> {
        self.fetch_binance_trade_pages(ticker_info, cursors, false)
            .await
    }

    /// A bounded wave to close a gap in a chart that is already receiving live trades.
    pub async fn repair_agg_trade_pages(
        &self,
        ticker_info: TickerInfo,
        cursors: Vec<crate::adapter::aggtrades::AggFrom>,
    ) -> Result<Vec<Vec<crate::adapter::aggtrades::AggTrade>>, AdapterError> {
        self.fetch_binance_trade_pages(ticker_info, cursors, true)
            .await
    }

    async fn fetch_binance_trade_pages(
        &self,
        ticker_info: TickerInfo,
        cursors: Vec<crate::adapter::aggtrades::AggFrom>,
        repair: bool,
    ) -> Result<Vec<Vec<crate::adapter::aggtrades::AggTrade>>, AdapterError> {
        if !(1..=crate::adapter::aggtrades::PAGE_WAVE).contains(&cursors.len()) {
            return Err(AdapterError::InvalidRequest(
                "Invalid aggregate trade wave size".into(),
            ));
        }
        let ticker_info = crate::adapter::convert::source_of(ticker_info);
        let exchange = ticker_info.ticker.exchange;
        match exchange.venue() {
            Venue::Binance => {
                let Some(handle) = self.binance.as_ref() else {
                    return Err(Self::missing_venue_error(exchange.venue()));
                };
                handle.fetch_agg_trades(ticker_info, cursors, repair).await
            }
            _ => Err(AdapterError::InvalidRequest(format!(
                "Aggregate trades not available for {exchange}"
            ))),
        }
    }

    pub(super) async fn fetch_trades_inner(
        &self,
        ticker_info: TickerInfo,
        from_time: UnixMs,
        data_path: Option<PathBuf>,
    ) -> Result<Vec<Trade>, AdapterError> {
        let exchange = ticker_info.ticker.exchange;

        match exchange.venue() {
            Venue::Binance => {
                let Some(handle) = self.binance.as_ref() else {
                    return Err(Self::missing_venue_error(exchange.venue()));
                };
                handle.fetch_trades(ticker_info, from_time, data_path).await
            }
            Venue::Mt5 => Err(Self::missing_venue_error(exchange.venue())),
            _ => Err(AdapterError::InvalidRequest(format!(
                "Trade fetch not available for {exchange}"
            ))),
        }
    }
}

impl std::hash::Hash for AdapterHandles {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        std::any::TypeId::of::<Self>().hash(state);
    }
}

/// Where XAUUSD (spot) switches from Dukascopy's day files to the CFD feed: the start of
/// yesterday (UTC), on the bar grid of `timeframe`.
fn spot_split(timeframe: Timeframe) -> u64 {
    const DAY_MS: u64 = 86_400_000;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    timeframe.bucket_start(now - now % DAY_MS - DAY_MS)
}
