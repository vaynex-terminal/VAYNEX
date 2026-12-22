use crate::trade_recorder::agg;
use data::chart::kline::footprint::KlineTrades;
use exchange::adapter::{aggtrades, convert};
use exchange::{TickerInfo, UnixMs, adapter::aggtrades::AggTrade};
use rustc_hash::{FxHashMap, FxHashSet};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Instant, SystemTime};

const HOUR_MS: u64 = 3_600_000;
const DAY_MS: u64 = 24 * HOUR_MS;
// Read one ordinary UTC day once. A busier day is split only after it reaches
// the bound, so a weekly or monthly request still never retains the whole tape.
const RAW_CHUNK: usize = 2_000_000;
const HOT_DAYS: usize = 40;
const HOT_PRICES: usize = 350_000;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Market {
    ticker: TickerInfo,
    quote_size: bool,
}

impl Market {
    pub fn new(ticker: TickerInfo) -> Self {
        Self {
            ticker,
            quote_size: exchange::unit::qty::volume_size_unit() == exchange::SizeUnit::Quote,
        }
    }

    pub fn supported(ticker: TickerInfo) -> bool {
        // the US100 CFD's prices are scaled, not shifted: not in the calendar footprint yet
        !exchange::adapter::convert_us100::is_convert(&ticker.ticker)
            && agg::covers(aggtrades::source_info(ticker).exchange())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Coverage {
    Complete,
    Partial,
    Empty,
}

#[derive(Debug, Clone)]
pub struct Snapshot {
    pub bucket: UnixMs,
    pub footprint: KlineTrades,
    pub coverage: Coverage,
    /// Past days whose trades are not all held (start, ms).
    pub missing: Vec<u64>,
    #[cfg(test)]
    count: usize,
    #[cfg(test)]
    cached_days: usize,
}

#[derive(Default)]
pub struct State {
    pub pending: Option<(uuid::Uuid, UnixMs)>,
    pub coverage: FxHashMap<UnixMs, (Coverage, Instant)>,
    /// Past days each candle lacks.
    pub missing: FxHashMap<UnixMs, Vec<u64>>,
    pub fill: Option<Fill>,
    /// How many days Binance had no file for in the last fill.
    pub not_published: usize,
    /// Days asked for already: one that stays incomplete is not fetched over and over.
    pub tried: FxHashSet<u64>,
    /// Stop was pressed: nothing more is fetched on its own.
    pub stopped: bool,
}

/// Most days fetched on their own for a chart; the rest is for the button (a day of BTC is
/// tens of MB).
pub const AUTO_DAYS: usize = 14;

/// Days being fetched from Binance's archive, one at a time.
pub struct Fill {
    /// The one under way.
    pub id: uuid::Uuid,
    pub running: bool,
    /// Still to do, the newest first, with the candle each is in.
    pub days: std::collections::VecDeque<(UnixMs, u64)>,
    pub total: usize,
}

impl Fill {
    pub fn new(days: Vec<(UnixMs, u64)>) -> Option<Self> {
        (!days.is_empty()).then(|| Self {
            id: uuid::Uuid::new_v4(),
            running: false,
            total: days.len(),
            days: days.into(),
        })
    }
}

impl State {
    /// Of the days `missing`, those to fetch without being asked.
    pub fn fill_unasked(&self, mut missing: Vec<(UnixMs, u64)>) -> Option<Fill> {
        if self.stopped {
            return None;
        }
        missing.retain(|(_, day)| !self.tried.contains(day));
        missing.truncate(AUTO_DAYS.saturating_sub(self.tried.len()));
        Fill::new(missing)
    }

    /// The days the candles shown lack, the newest first.
    pub fn missing_in(&self, buckets: impl Iterator<Item = UnixMs>) -> Vec<(UnixMs, u64)> {
        let mut days: Vec<_> = buckets
            .filter_map(|bucket| Some((bucket, self.missing.get(&bucket)?)))
            .flat_map(|(bucket, days)| days.iter().map(move |day| (bucket, *day)))
            .collect();
        days.sort_unstable_by_key(|(_, day)| std::cmp::Reverse(*day));
        days.dedup_by_key(|(_, day)| *day);
        days
    }
}

#[derive(Default)]
struct Slice {
    footprint: KlineTrades,
    first: Option<(u64, u64)>,
    last: Option<(u64, u64)>,
    missing: bool,
    count: usize,
}

type CacheKey = (Market, u64, (u64, SystemTime));
type DailyCache = FxHashMap<CacheKey, (Arc<Slice>, Instant)>;
static DAYS: LazyLock<Mutex<DailyCache>> = LazyLock::new(Default::default);
pub static DISK_WORK: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);

fn trading_between(cfd: bool, start: u64, end: u64) -> bool {
    if start >= end {
        return false;
    }
    if !cfd || !convert::cfd_closed(start) {
        return true;
    }
    let next = start - start % HOUR_MS + HOUR_MS;
    (next..end)
        .step_by(HOUR_MS as usize)
        .any(|time| !convert::cfd_closed(time))
}

fn missing_between(cfd: bool, left: (u64, u64), right: (u64, u64)) -> bool {
    // held from the open on: the first trade comes some seconds after it
    let end = if cfd && convert::cfd_closed(left.0) {
        right.0.saturating_sub(60_000)
    } else {
        right.0.saturating_add(1)
    };
    right.1 > left.1.saturating_add(1) && trading_between(cfd, left.0, end)
}

impl Slice {
    fn add(&mut self, market: Market, rows: &[AggTrade]) {
        let cfd = convert::is_convert(&market.ticker.ticker);
        for row in rows {
            let point = (row.time, row.id);
            if let Some(last) = self.last {
                self.missing |= missing_between(cfd, last, point);
            }
            self.first.get_or_insert(point);
            self.last = Some(point);
        }
        // Every trade on the CFD's level of its own time, as in the candles: one level for the
        // whole bar (today's) moved every cell each time the bar was read again.
        let source = aggtrades::source_info(market.ticker);
        for hour in rows.chunk_by(|a, b| a.time / HOUR_MS == b.time / HOUR_MS) {
            if cfd && convert::cfd_closed(hour[0].time) {
                continue;
            }
            let trades = aggtrades::to_source_trades(source, hour, market.quote_size);
            let trades = if cfd {
                convert::shift_trades(&market.ticker, trades)
            } else {
                trades.collect()
            };
            for trade in trades {
                self.footprint.add_exact_trade_in(&trade, market.quote_size);
                self.count += 1;
            }
        }
    }

    /// Whether some of the trades in `[from, to)` are not held.
    fn lacks(&self, cfd: bool, from: u64, to: u64) -> bool {
        self.missing
            || match (self.first, self.last) {
                (Some((first, _)), Some((last, _))) => {
                    trading_between(cfd, from, first.saturating_sub(60_000))
                        || trading_between(cfd, last.saturating_add(60_000), to)
                }
                _ => trading_between(cfd, from, to),
            }
    }

    fn merge(&mut self, day: &Self, cfd: bool) {
        if let Some(first) = day.first {
            if let Some(last) = self.last {
                self.missing |= missing_between(cfd, last, first);
            }
            self.first.get_or_insert(first);
            self.last = day.last;
        }
        self.missing |= day.missing;
        self.count += day.count;
        self.footprint.merge_exact_trades(&day.footprint);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use exchange::{
        TickMultiplier, Timeframe,
        unit::{Price, PriceStep, Qty},
    };
    use std::collections::BTreeMap;

    fn gold() -> TickerInfo {
        TickerInfo::new(convert::ticker(), 0.01, 0.001, None)
    }

    fn timestamp(value: &str) -> u64 {
        chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d")
            .unwrap()
            .and_hms_opt(0, 0, 0)
            .unwrap()
            .and_utc()
            .timestamp_millis() as u64
    }

    type Bin = (Qty, Qty, usize, usize, UnixMs, UnixMs);

    fn bins(footprint: &KlineTrades) -> BTreeMap<Price, Bin> {
        footprint
            .trades
            .iter()
            .map(|(&price, group)| {
                (
                    price,
                    (
                        group.buy_qty,
                        group.sell_qty,
                        group.buy_count,
                        group.sell_count,
                        group.first_time,
                        group.last_time,
                    ),
                )
            })
            .collect()
    }

    fn raw_reference(info: TickerInfo, from: u64, to: u64, step: PriceStep) -> KlineTrades {
        let ticker = aggtrades::source_info(info).ticker;
        let mut output = KlineTrades::new();
        for start in (from..to).step_by(DAY_MS as usize) {
            let rows = agg::load(&ticker, start, (start + DAY_MS).min(to));
            for trade in aggtrades::to_trades(info, &rows) {
                output.add_trade_to_nearest_bin(&trade, step);
            }
        }
        output.calculate_poc();
        output
    }

    #[test]
    fn combines_days_at_exact_prices_then_rebins_without_losing_counts() {
        let info = gold();
        let market = Market::new(info);
        let open = timestamp("2026-12-14") + 3 * HOUR_MS;
        let rows = [
            AggTrade {
                id: 7,
                time: open,
                price: 3700.11,
                qty: 1.0,
                is_sell: false,
            },
            AggTrade {
                id: 8,
                time: open + DAY_MS,
                price: 3700.09,
                qty: 2.0,
                is_sell: true,
            },
            AggTrade {
                id: 9,
                time: open + DAY_MS + 1,
                price: 3700.11,
                qty: 3.0,
                is_sell: false,
            },
        ];
        let mut first = Slice::default();
        let mut second = Slice::default();
        first.add(market, &rows[..1]);
        second.add(market, &rows[1..]);
        first.merge(&second, true);
        for tick in [10, 25] {
            let step = TickMultiplier(tick).multiply_with_min_tick_step(info);
            first.footprint.regroup(step);
            let mut reference = KlineTrades::new();
            for trade in aggtrades::to_trades(info, &rows) {
                reference.add_trade_to_nearest_bin(&trade, step);
            }
            assert_eq!(bins(&first.footprint), bins(&reference));
        }
        assert_eq!(first.count, 3);
        // a day with trades from 03:00 on lacks its first hours; from then on nothing
        let day = open - open % DAY_MS;
        assert!(first.lacks(true, day, day + DAY_MS));
        assert!(!first.lacks(true, open, open + DAY_MS + 60_000));
        assert!(Slice::default().lacks(true, day, day + DAY_MS));
        let state = State {
            missing: [(UnixMs::new(day), vec![day, day + DAY_MS])]
                .into_iter()
                .collect(),
            ..Default::default()
        };
        assert_eq!(
            state.missing_in([UnixMs::new(day)].into_iter()),
            [(UnixMs::new(day), day + DAY_MS), (UnixMs::new(day), day)]
        );
        let days: Vec<_> = (0..20)
            .map(|n| (UnixMs::new(day), day + n * DAY_MS))
            .collect();
        let mut state = State::default();
        assert_eq!(state.fill_unasked(days.clone()).unwrap().total, AUTO_DAYS);
        state.tried.extend([day, day + DAY_MS]);
        let fill = state.fill_unasked(days.clone()).unwrap();
        assert_eq!((fill.total, fill.days[0].1), (12, day + 2 * DAY_MS));
        state.tried.extend(fill.days.iter().map(|(_, day)| *day));
        assert!(state.fill_unasked(days.clone()).is_none());
        state = State {
            stopped: true,
            ..Default::default()
        };
        assert!(state.fill_unasked(days).is_none());
        assert!(!first.missing);
        assert!(missing_between(true, (open, 7), (open + 1, 10)));
        // Friday after the close to Sunday's open, with the weekend's trades not held
        let hours = |from: u64, closed: bool| {
            (from..)
                .step_by(HOUR_MS as usize)
                .find(|t| convert::cfd_closed(*t) == closed)
                .unwrap()
        };
        let friday = 1_794_614_400_000; // 2026-11-14 00:00 UTC, closed
        assert!(convert::cfd_closed(friday));
        let sunday = hours(friday, false);
        assert!(!missing_between(true, (friday, 7), (sunday + 5_000, 90)));
        assert!(missing_between(true, (friday, 7), (sunday + 120_000, 90)));
    }

    #[test]
    #[ignore = "uses a copy of the existing XAUUSDT recorder"]
    fn benchmark_recorded_week_and_month() {
        let path = std::env::var("VAYNEX_DATA_PATH").expect("isolated QA recorder");
        assert!(
            std::path::Path::new(&path)
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("testdata-")
        );
        let info = gold();
        let market = Market::new(info);
        let step = TickMultiplier(25).multiply_with_min_tick_step(info);
        for (label, timeframe, date) in [
            ("W1", Timeframe::W1, "2026-11-23"),
            ("MN1", Timeframe::MN1, "2026-11-01"),
        ] {
            let from = timestamp(date);
            let to = timeframe.next_bucket_start(from);
            let started = Instant::now();
            let reference = raw_reference(info, from, to, step);
            let baseline = started.elapsed().as_secs_f64() * 1000.0;
            assert!(reference.trade_summary().is_some());
            // Reset summaries to measure a cold read, then repeat with the same files.
            DAYS.lock().unwrap().clear();
            let started = Instant::now();
            let mut cold = load(market, from.into(), from, to);
            cold.footprint.regroup(step);
            let cold_ms = started.elapsed().as_secs_f64() * 1000.0;
            let mut samples = Vec::new();
            let mut warm_days = 0;
            for _ in 0..5 {
                let started = Instant::now();
                let mut warm = load(market, from.into(), from, to);
                warm.footprint.regroup(step);
                samples.push(started.elapsed().as_secs_f64() * 1000.0);
                assert_eq!(bins(&warm.footprint), bins(&reference));
                warm_days = warm.cached_days;
            }
            samples.sort_by(f64::total_cmp);
            assert_eq!(bins(&cold.footprint), bins(&reference));
            assert_eq!(cold.footprint.poc_price(), reference.poc_price());
            assert!(cold.count > 10_000 && warm_days > 0);
            println!(
                "{label} calendar Footprint: {} trades, {:?}; direct per-trade {:.1} ms · cold {:.1} ms · warm median {:.1} ms ({warm_days} shared days)",
                cold.count, cold.coverage, baseline, cold_ms, samples[2]
            );
        }
    }
}

fn collect(market: Market, start: u64, end: u64, output: &mut Slice) {
    let ticker = aggtrades::source_info(market.ticker).ticker;
    if let Some(rows) = agg::load_bounded(&ticker, start, end, RAW_CHUNK) {
        output.add(market, &rows);
    } else if end - start > 1 {
        let mid = start + (end - start) / 2;
        collect(market, start, mid, output);
        collect(market, mid, end, output);
    } else {
        output.missing = true;
    }
}

fn day_slice(market: Market, start: u64, end: u64) -> (Arc<Slice>, bool) {
    let ticker = aggtrades::source_info(market.ticker).ticker;
    let key = (start % DAY_MS == 0 && end - start == DAY_MS)
        .then(|| agg::cached_day_revision(&ticker, start))
        .flatten()
        .map(|stamp| (market, start, stamp));
    if let Some(key) = key
        && let Some((slice, used)) = DAYS
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .get_mut(&key)
    {
        *used = Instant::now();
        return (Arc::clone(slice), true);
    }
    let mut slice = Slice::default();
    collect(market, start, end, &mut slice);
    let slice = Arc::new(slice);
    if let Some(key) = key
        && agg::cached_day_revision(&ticker, start) == Some(key.2)
        && slice.footprint.exact_price_count() < HOT_PRICES
    {
        let mut cache = DAYS.lock().unwrap_or_else(|err| err.into_inner());
        cache.retain(|&(saved, day, _), _| saved != market || day != start);
        cache.insert(key, (Arc::clone(&slice), Instant::now()));
        while cache.len() > HOT_DAYS
            || cache
                .values()
                .map(|(item, _)| item.footprint.exact_price_count())
                .sum::<usize>()
                > HOT_PRICES
        {
            let Some((&oldest, _)) = cache.iter().min_by_key(|(_, (_, used))| *used) else {
                break;
            };
            cache.remove(&oldest);
        }
    }
    (slice, false)
}

pub fn load(market: Market, bucket: UnixMs, from: u64, to: u64) -> Snapshot {
    let started = Instant::now();
    let cfd = convert::is_convert(&market.ticker.ticker);
    let mut cursor = from;
    let mut total = Slice::default();
    let mut cached_days = 0;
    let mut missing = Vec::new();
    while cursor < to {
        let next = (cursor - cursor % DAY_MS + DAY_MS).min(to);
        let (day, cached) = day_slice(market, cursor, next);
        if day.lacks(cfd, cursor, next) {
            missing.push(cursor - cursor % DAY_MS);
        }
        total.merge(&day, cfd);
        cached_days += usize::from(cached);
        cursor = next;
    }
    // A candle with no proof of the first or last minute is visibly partial.
    // A quiet market within a recorded, contiguous span is still valid.
    let coverage = if total.count == 0 {
        Coverage::Empty
    } else if total.missing
        || total
            .first
            .is_none_or(|(time, _)| trading_between(cfd, from, time.saturating_sub(60_000)))
        || total
            .last
            .is_none_or(|(time, _)| trading_between(cfd, time.saturating_add(60_000), to))
    {
        Coverage::Partial
    } else {
        Coverage::Complete
    };
    log::info!(
        "perf: calendar Footprint {} [{from}, {to}) read {} cached trades, {cached_days} shared days, {coverage:?}, {} ms",
        market.ticker.ticker,
        total.count,
        started.elapsed().as_millis()
    );
    Snapshot {
        bucket,
        footprint: total.footprint,
        coverage,
        missing: if coverage == Coverage::Complete {
            Vec::new()
        } else {
            missing
        },
        #[cfg(test)]
        count: total.count,
        #[cfg(test)]
        cached_days,
    }
}
