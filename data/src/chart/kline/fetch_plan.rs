use super::IndicatorHistoryRequirement;
use super::series::KlineSeries;
use super::viewport::XAxis;
use crate::chart::Basis;
use exchange::adapter::Exchange;
use exchange::{TickerInfo, Timeframe, UnixMs};

const DEFAULT_FETCH_BARS: u64 = 500;
/// Retain roughly 5.7 days at one minute so repaired gaps survive a restart.
pub const CACHED_KLINE_BARS: usize = 8192;
const REPAIRS_PER_PLAN: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FetchRange {
    Kline(UnixMs, UnixMs),
    ProfileKline {
        timeframe: Timeframe,
        from: UnixMs,
        to: UnixMs,
    },
    OpenInterest {
        from: UnixMs,
        to: UnixMs,
    },
    Trades(UnixMs, UnixMs),
}

impl FetchRange {
    pub const fn open_interest(from: UnixMs, to: UnixMs) -> Self {
        Self::OpenInterest { from, to }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchBatch {
    pub range: FetchRange,
    pub tickers: Vec<TickerInfo>,
}

#[derive(Clone, Copy)]
pub struct FetchPlanInput<'a> {
    pub basis: Basis,
    pub horizontal_offset: f32,
    pub base_ticker: TickerInfo,
    pub series: &'a [KlineSeries],
    pub open_interest_required: bool,
    pub trade_data_required: bool,
    /// An indicator reads every bar's trades (Gold Plans): once the screen and the next scroll
    /// are filled, the trades of all the loaded bars follow, newest first.
    pub full_history_trades: bool,
    pub trade_fetch_enabled: bool,
    pub visible_points: u64,
    pub history_requirement: IndicatorHistoryRequirement,
    pub now: UnixMs,
}

impl FetchPlanInput<'_> {
    pub fn desired_fetch_batches(
        self,
        can_repair: impl Fn(TickerInfo, FetchRange) -> bool,
    ) -> Vec<FetchBatch> {
        let Basis::Time(timeframe) = self.basis else {
            return Vec::new();
        };

        let dt = timeframe.to_milliseconds().max(1);
        let visible_points = self.visible_points.max(2);

        let indicator_warmup_bars = self.history_requirement.warmup_bars();

        let required_history_bars =
            indicator_warmup_bars.max(self.history_requirement.history_bars());
        let base_fetch_bars = DEFAULT_FETCH_BARS.max(visible_points + required_history_bars);
        let comparison_fetch_bars = DEFAULT_FETCH_BARS.max(visible_points);
        let base_span = base_fetch_bars.saturating_mul(dt);
        let comparison_span = comparison_fetch_bars.saturating_mul(dt);
        let initial_end = self.now;

        let mut batches = Vec::new();
        let mut empty_base = false;
        let mut empty_comparisons = Vec::new();

        for series in self.series {
            if series.is_empty() {
                if series.ticker_info == self.base_ticker {
                    empty_base = true;
                } else {
                    empty_comparisons.push(series.ticker_info);
                }
            }
        }

        if empty_base {
            let end = initial_end;
            let start = end.saturating_sub(comparison_span);
            batches.push(FetchBatch {
                range: FetchRange::Kline(start, end),
                tickers: vec![self.base_ticker],
            });
        }

        if !empty_comparisons.is_empty() {
            let end = initial_end;
            batches.push(FetchBatch {
                range: FetchRange::Kline(end.saturating_sub(comparison_span), end),
                tickers: empty_comparisons,
            });
        }

        if let Some((window_min, window_max)) = visible_window(
            self.series,
            self.horizontal_offset,
            timeframe,
            self.visible_points,
        ) {
            let indicator_warmup_start = if indicator_warmup_bars > 0 {
                window_min
                    .saturating_sub(indicator_warmup_bars.saturating_mul(dt))
                    .floor_to(timeframe)
            } else {
                window_min
            };
            let warmup_start = self
                .history_requirement
                .history_start()
                .map(|start| start.min(indicator_warmup_start))
                .unwrap_or(indicator_warmup_start);

            let mut older_history = Vec::new();
            for series in self.series {
                let (target_min, fetch_span) = if series.ticker_info == self.base_ticker {
                    if window_min
                        < series
                            .first_point()
                            .map(|point| point.kline.time)
                            .unwrap_or(window_min)
                    {
                        (window_min, comparison_span)
                    } else {
                        (warmup_start, base_span)
                    }
                } else {
                    (window_min, comparison_span)
                };

                if let Some(series_min) = series.first_point().map(|point| point.kline.time)
                    && target_min < series_min
                {
                    let end = series_min.floor_to(timeframe);
                    older_history.push(FetchBatch {
                        range: FetchRange::Kline(end.saturating_sub(fetch_span), end),
                        tickers: vec![series.ticker_info],
                    });
                }
            }

            let visible_span = window_max.as_u64().saturating_sub(window_min.as_u64());
            let prefetch_earliest = window_min.saturating_sub(visible_span);
            let mut repairs_remaining = REPAIRS_PER_PLAN;
            for series in self.series {
                let is_base = series.ticker_info == self.base_ticker;
                if repairs_remaining == 0 {
                    break;
                }
                let Some(first) = series.first_point().map(|point| point.kline.time) else {
                    continue;
                };
                let Some(last) = series.latest_point().map(|point| point.kline.time) else {
                    continue;
                };
                let check_latest = window_max.saturating_add(dt).min(last);
                let mut check_earliest = if is_base {
                    warmup_start.min(prefetch_earliest)
                } else {
                    prefetch_earliest
                };
                if check_latest == last {
                    // The gap scanner already bounds the work and pages each repair.
                    // A fixed lookback here could hide gaps in the loaded backfill.
                    check_earliest = first;
                }
                // Leave capacity for other comparison series and avoid a burst
                // of repair requests for the same symbol.
                let gaps = series.newest_kline_gaps(
                    check_earliest.max(first),
                    check_latest,
                    |from, to| can_repair(series.ticker_info, FetchRange::Kline(from, to)),
                    1,
                );
                repairs_remaining -= gaps.len();
                batches.extend(gaps.into_iter().map(|(from, to)| FetchBatch {
                    range: FetchRange::Kline(from, to),
                    tickers: vec![series.ticker_info],
                }));
            }

            // Repair holes in the displayed candles before requesting older warm-up data.
            batches.extend(older_history);
            if self.open_interest_required {
                let Some(base_series) = self
                    .series
                    .iter()
                    .find(|series| series.ticker_info == self.base_ticker)
                else {
                    return batches;
                };
                let Some(kline_latest) = base_series.latest_point().map(|point| point.kline.time)
                else {
                    return batches;
                };
                let visible_window = visible_window(
                    self.series,
                    self.horizontal_offset,
                    timeframe,
                    self.visible_points,
                );
                let visible_earliest = visible_window.map(|(start, _)| start).unwrap_or(window_min);
                let visible_span = visible_window
                    .map(|(start, end)| end.as_u64().saturating_sub(start.as_u64()))
                    .unwrap_or(base_span);
                let prefetch_earliest = visible_earliest.saturating_sub(visible_span);

                match base_series.open_interest_range() {
                    Some((oi_earliest, oi_latest)) => {
                        if visible_earliest < oi_earliest {
                            batches.push(FetchBatch {
                                range: FetchRange::open_interest(prefetch_earliest, oi_earliest),
                                tickers: vec![self.base_ticker],
                            });
                        }

                        // samples come every OI period (5m on a 1m chart): newer ones only
                        // once a whole period has passed since the last one
                        let oi_step = open_interest_period(timeframe).to_milliseconds();
                        if oi_latest.saturating_add(oi_step) <= kline_latest {
                            let start = oi_latest.max(prefetch_earliest);
                            if start < kline_latest {
                                batches.push(FetchBatch {
                                    range: FetchRange::open_interest(start, kline_latest),
                                    tickers: vec![self.base_ticker],
                                });
                            }
                        }
                    }
                    None => {
                        if prefetch_earliest < kline_latest {
                            batches.push(FetchBatch {
                                range: FetchRange::open_interest(prefetch_earliest, kline_latest),
                                tickers: vec![self.base_ticker],
                            });
                        }
                    }
                }
            }
        }

        batches
    }

    pub fn desired_trade_fetch_range(
        self,
        target_ticker: TickerInfo,
        checked: impl Fn(UnixMs, UnixMs) -> bool,
    ) -> Option<FetchRange> {
        if target_ticker != self.base_ticker {
            return None;
        }
        let Basis::Time(timeframe) = self.basis else {
            return None;
        };

        if !self.trade_data_required || !self.trade_fetch_enabled {
            return None;
        }

        let target_series = self
            .series
            .iter()
            .find(|series| series.ticker_info == target_ticker)?;
        if target_series.is_empty() {
            return None;
        }

        // No trade backfill on week / month bars: one W / M bar of a major pair is tens of
        // millions of trades. Their footprint fills from live trades only.
        if timeframe.is_calendar() {
            return None;
        }

        let dt = timeframe.to_milliseconds().max(1);
        let visible_points = self.visible_points.max(2);
        let (earliest, latest) = visible_window(
            std::slice::from_ref(target_series),
            self.horizontal_offset,
            timeframe,
            visible_points,
        )?;
        let left = earliest.saturating_sub(dt / 2);
        let right = latest.saturating_add(dt / 2);
        let prefetch_left = left.saturating_sub(latest.saturating_diff(earliest));

        // Paint the current viewport before looking farther left for the next scroll.
        target_series
            .suggest_trade_fetch_range(left, right, &checked)
            .or_else(|| {
                target_series.suggest_trade_fetch_range(
                    prefetch_left,
                    left.saturating_sub(1),
                    &checked,
                )
            })
            .or_else(|| {
                let first = target_series.first_point()?.kline.time;
                (self.full_history_trades && first < prefetch_left)
                    .then(|| {
                        target_series.suggest_trade_fetch_range(
                            first,
                            prefetch_left.saturating_sub(1),
                            &checked,
                        )
                    })
                    .flatten()
            })
            .map(|(from, to)| FetchRange::Trades(from, to))
    }
}

pub fn visible_window(
    series: &[KlineSeries],
    horizontal_offset: f32,
    timeframe: Timeframe,
    visible_points: u64,
) -> Option<(UnixMs, UnixMs)> {
    let axis = XAxis::for_series(Basis::Time(timeframe), series)?;
    let span = visible_points.saturating_sub(1);
    if timeframe.is_calendar() {
        let right = f64::from(horizontal_offset).round() as i64;
        let left = right.saturating_sub(i64::try_from(span).unwrap_or(i64::MAX));
        return axis.time_from_unit(left).zip(axis.time_from_unit(right));
    }

    axis.time_from_unit_f32(horizontal_offset - span as f32)
        .zip(axis.time_from_unit_f32(horizontal_offset))
}

/// Provider capability predicates shared by fetch planning and indicators.
pub fn supports_open_interest(ticker_info: TickerInfo, timeframe: Timeframe) -> bool {
    supports_open_interest_exchange(ticker_info.exchange())
        && supports_open_interest_timeframe(timeframe)
}

pub fn supports_open_interest_exchange(exchange: Exchange) -> bool {
    matches!(
        exchange,
        Exchange::BinanceLinear
            | Exchange::BinanceInverse
            | Exchange::BybitLinear
            | Exchange::BybitInverse
            | Exchange::OkexLinear
            | Exchange::OkexInverse
    )
}

pub fn supports_open_interest_timeframe(timeframe: Timeframe) -> bool {
    timeframe >= Timeframe::M1
}

/// The open-interest period fetched for a chart time frame: the exchanges publish 5m, 15m,
/// 30m, 1h, 4h and 1d samples, so 1m / 3m charts use 5m, 2h uses 1h, 12h and longer use 1d
/// (each bar takes the latest sample at or before it).
pub fn open_interest_period(timeframe: Timeframe) -> Timeframe {
    match timeframe {
        Timeframe::M1 | Timeframe::M3 | Timeframe::M5 => Timeframe::M5,
        Timeframe::H2 => Timeframe::H1,
        Timeframe::H12 | Timeframe::D1 | Timeframe::W1 | Timeframe::MN1 => Timeframe::D1,
        other if other < Timeframe::M1 => Timeframe::M5,
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chart::kline::series::SeriesColor;
    use exchange::unit::{PriceStep, Qty};
    use exchange::{Kline, Ticker, Volume};

    #[test]
    fn visible_candle_holes_are_repaired_before_indicator_warmup_on_all_timeframes() {
        let ticker = TickerInfo::new(
            Ticker::new("BTCUSDT", Exchange::BinanceLinear),
            0.1,
            0.001,
            None,
        );
        let now = UnixMs::now();
        for timeframe in [
            Timeframe::M1,
            Timeframe::M3,
            Timeframe::M5,
            Timeframe::M15,
            Timeframe::M30,
            Timeframe::H1,
            Timeframe::H2,
            Timeframe::H4,
            Timeframe::H12,
            Timeframe::D1,
            Timeframe::W1,
            Timeframe::MN1,
        ] {
            let end = now.floor_to(timeframe);
            let basis = Basis::Time(timeframe);
            let mut series = KlineSeries::new_with_basis(
                ticker,
                SeriesColor::default(),
                basis,
                PriceStep::from(ticker.min_ticksize),
            );
            let candles = [-4, -3, -1].map(|offset| {
                Kline::new(
                    end.offset_by_timeframe(timeframe, offset),
                    100.0,
                    102.0,
                    99.0,
                    101.0,
                    Volume::TotalOnly(Qty::from_f64(5.0)),
                    ticker.min_ticksize,
                )
            });
            series.insert_klines(&candles, basis);
            let batches = FetchPlanInput {
                basis,
                horizontal_offset: 0.0,
                base_ticker: ticker,
                series: &[series],
                open_interest_required: false,
                trade_data_required: false,
                full_history_trades: false,
                trade_fetch_enabled: false,
                visible_points: 3,
                history_requirement: IndicatorHistoryRequirement::new(None, 500, 500),
                now,
            }
            .desired_fetch_batches(|_, _| true);
            let hole = end.offset_by_timeframe(timeframe, -2);
            assert_eq!(
                batches.first().map(|batch| batch.range),
                Some(FetchRange::Kline(hole, hole)),
                "{timeframe}"
            );
            assert!(batches.iter().skip(1).any(
                |batch| matches!(batch.range, FetchRange::Kline(from, _) if from < candles[0].time)
            ));
        }
    }
}
