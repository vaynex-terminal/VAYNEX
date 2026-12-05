use crate::connector::fetcher::FetchSpec;
use data::chart::kline::{CandlestickConfig, FetchRange, TradeBarHistory};
use exchange::{Kline, TickerInfo, Timeframe, Trade, UnixMs, adapter::StreamKind, unit::Qty};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};
use uuid::Uuid;

pub(super) enum CloseRequest {
    Cached(Vec<Trade>),
    Fetch(FetchSpec),
}

#[derive(Default)]
pub(super) struct CloseHistory {
    pub pending: Option<PendingCloses>,
    loaded_until: Option<UnixMs>,
    retry_after: Option<Instant>,
    pub failed: bool,
    pub missing_closes: u64,
}

pub(super) struct PendingCloses {
    pub id: Uuid,
    pub handle: Option<iced::task::Handle>,
    timeframe: Timeframe,
    expected: Option<u64>,
    from: UnixMs,
    to: UnixMs,
    closes: BTreeMap<UnixMs, Trade>,
}

impl CloseHistory {
    pub fn request(
        &mut self,
        ticker_info: TickerInfo,
        timeframe: Timeframe,
        config: CandlestickConfig,
        now: UnixMs,
    ) -> Option<CloseRequest> {
        if self.pending.is_some() || self.retry_after.is_some_and(|at| at > Instant::now()) {
            return None;
        }
        let (start, end) = history_window(config, now);
        let to = end.floor_to(timeframe);
        let from = self
            .loaded_until
            .unwrap_or_else(|| start.floor_to(timeframe));
        if from >= to {
            return None;
        }
        if let Some(bars) = crate::kline_cache::load(&ticker_info, timeframe)
            && let Some(closes) = complete_cached_samples(&bars, timeframe, from, to)
        {
            self.loaded_until = Some(to);
            self.retry_after = None;
            self.failed = false;
            return Some(CloseRequest::Cached(closes));
        }
        let id = Uuid::new_v4();
        self.pending = Some(PendingCloses {
            id,
            handle: None,
            timeframe,
            expected: expected_closes(ticker_info, timeframe, from, to),
            from,
            to,
            closes: BTreeMap::new(),
        });
        Some(CloseRequest::Fetch(FetchSpec::from((
            id,
            FetchRange::ProfileKline {
                from,
                to,
                timeframe,
            },
            Some(StreamKind::Kline {
                ticker_info,
                timeframe,
            }),
        ))))
    }

    pub fn matches(&self, id: Uuid) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|request| request.id == id)
    }

    pub fn fail(&mut self) {
        self.pending = None;
        self.failed = true;
        self.retry_after = Some(Instant::now() + Duration::from_secs(20));
    }

    pub fn apply(&mut self, klines: &[Kline], done: bool) -> Option<Vec<Trade>> {
        let pending = self.pending.as_mut()?;
        for kline in klines {
            if let Some(sample) = close_sample(kline, pending.timeframe, pending.from, pending.to) {
                pending.closes.insert(sample.time, sample);
            }
        }
        if !done {
            return None;
        }
        let pending = self.pending.take()?;
        if pending.closes.is_empty() && pending.expected.is_some_and(|count| count > 0) {
            self.fail();
            return Some(Vec::new());
        }
        if let Some(expected) = pending.expected {
            self.missing_closes += expected.saturating_sub(pending.closes.len() as u64);
        }
        self.loaded_until = Some(pending.to);
        self.retry_after = None;
        self.failed = false;
        Some(pending.closes.into_values().collect())
    }
}

fn expected_closes(
    ticker_info: TickerInfo,
    timeframe: Timeframe,
    from: UnixMs,
    to: UnixMs,
) -> Option<u64> {
    use exchange::adapter::{Exchange, convert};

    let step = timeframe.to_milliseconds();
    let (from, to) = (from.as_u64(), to.as_u64());
    if convert::is_convert(&ticker_info.ticker) && timeframe <= Timeframe::H1 {
        const HOUR: u64 = 3_600_000;
        let mut count = 0;
        let mut cursor = from;
        while cursor < to {
            let end = (cursor / HOUR * HOUR + HOUR).min(to);
            if !convert::cfd_closed(cursor) {
                count += (end - cursor) / step;
            }
            cursor = end;
        }
        return Some(count);
    }
    if !matches!(
        ticker_info.exchange(),
        Exchange::BinanceLinear | Exchange::BinanceSpot
    ) {
        return None;
    }
    let (symbol, _) = ticker_info.ticker.to_full_symbol_and_type();
    matches!(symbol.as_str(), "BTCUSDT" | "PAXGUSDT").then_some((to - from) / step)
}

fn history_window(config: CandlestickConfig, now: UnixMs) -> (UnixMs, UnixMs) {
    let end = config
        .trade_bar_end_utc
        .map(UnixMs::new)
        .unwrap_or(now)
        .min(now);
    let start = config
        .trade_bar_start_utc
        .map(UnixMs::new)
        .unwrap_or_else(|| {
            let days = if config.trade_bar_history == TradeBarHistory::Auto {
                7
            } else {
                config.trade_bar_history.days()
            };
            end.saturating_sub(days * 86_400_000)
        });
    (
        start.max(end.saturating_sub(TradeBarHistory::MAX_WINDOW_MS)),
        end,
    )
}

fn complete_cached_samples(
    bars: &[Kline],
    timeframe: Timeframe,
    from: UnixMs,
    to: UnixMs,
) -> Option<Vec<Trade>> {
    let skip = bars.partition_point(|bar| bar.time < from);
    let mut next = from;
    let mut samples = Vec::new();
    for kline in bars[skip..].iter().take_while(|bar| bar.time < to) {
        if kline.time != next {
            return None;
        }
        let sample = close_sample(kline, timeframe, from, to)?;
        next = sample.time;
        samples.push(sample);
    }
    (next == to).then_some(samples)
}

fn close_sample(kline: &Kline, timeframe: Timeframe, from: UnixMs, to: UnixMs) -> Option<Trade> {
    let time = kline.time.offset_by_timeframe(timeframe, 1);
    if kline.time < from || time > to || kline.close.units <= 0 {
        return None;
    }
    Some(Trade {
        aggregate_id: 0,
        time,
        price: kline.close,
        qty: Qty::ZERO,
        is_sell: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use exchange::{Volume, unit::price::Price};

    #[test]
    fn auto_window_is_seven_days_with_historical_end_supported() {
        let now = UnixMs::new(2_000_000_000_000);
        let end = now.saturating_sub(86_400_000);
        let config = CandlestickConfig {
            trade_bar_end_utc: Some(end.as_u64()),
            ..Default::default()
        };
        assert_eq!(
            history_window(config, now),
            (end.saturating_sub(7 * 86_400_000), end)
        );
    }

    #[test]
    fn commits_closed_candle_prices_in_time_order_without_volume_or_duplicates() {
        let open = UnixMs::new(2_000_000_000_000).floor_to(Timeframe::M1);
        let to = open.saturating_add(120_000);
        let price = Price::from_f64(60_000.0);
        let candle = Kline {
            time: open,
            open: price,
            high: price,
            low: price,
            close: price,
            volume: Volume::empty_buy_sell(),
        };
        let next = Kline {
            time: open.saturating_add(60_000),
            ..candle
        };
        let forming = Kline { time: to, ..candle };
        assert!(complete_cached_samples(&[candle], Timeframe::M1, open, to).is_none());
        assert_eq!(
            complete_cached_samples(&[candle, next, forming], Timeframe::M1, open, to)
                .unwrap()
                .len(),
            2
        );
        let mut history = CloseHistory {
            pending: Some(PendingCloses {
                id: Uuid::new_v4(),
                handle: None,
                timeframe: Timeframe::M1,
                expected: Some(2),
                from: open,
                to,
                closes: BTreeMap::new(),
            }),
            ..Default::default()
        };
        assert!(history.apply(&[next, candle], false).is_none());
        let samples = history.apply(&[candle, forming], true).unwrap();
        assert_eq!(samples.len(), 2);
        assert_eq!(samples[0].time, next.time);
        assert_eq!(samples[1].time, to);
        assert!(
            samples
                .iter()
                .all(|sample| sample.price == price && sample.qty == Qty::ZERO)
        );
        assert_eq!(history.loaded_until, Some(to));
        assert_eq!(history.missing_closes, 0);

        history.pending = Some(PendingCloses {
            id: Uuid::new_v4(),
            handle: None,
            timeframe: Timeframe::M1,
            expected: Some(3),
            from: open,
            to: to.saturating_add(60_000),
            closes: BTreeMap::new(),
        });
        assert!(history.apply(&[], true).unwrap().is_empty());
        assert!(history.failed);
        assert_eq!(history.loaded_until, Some(to));

        history.pending = Some(PendingCloses {
            id: Uuid::new_v4(),
            handle: None,
            timeframe: Timeframe::M1,
            expected: Some(3),
            from: open,
            to: to.saturating_add(60_000),
            closes: BTreeMap::new(),
        });
        assert_eq!(history.apply(&[candle, next], true).unwrap().len(), 2);
        assert_eq!(history.missing_closes, 1);
        assert!(!history.failed);
    }
}
