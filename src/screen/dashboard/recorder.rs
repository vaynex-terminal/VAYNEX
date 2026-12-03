//! VAYNEX: records order book depth and trades of the symbol on the active candle chart in
//! the background, so a heatmap opened for it starts with minutes of history (as Bookmap
//! does) instead of an empty map that fills from the right edge.

use data::aggr::time::TimeSeries;
use data::chart::Basis;
use data::chart::heatmap::{DepthSnapshotUpdate, HeatmapDataPoint, HistoricalDepth};
use data::layout::pane::{ContentKind, PaneSetup};
use exchange::adapter::{StreamConfig, StreamKind, StreamTicksize};
use exchange::depth::Depth;
use exchange::unit::PriceStep;
use exchange::{TickMultiplier, TickerInfo, Trade, UnixMs};
use std::io::Read;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Buckets kept: what the heatmap's texture ring can show (8 minutes at 100 ms).
const KEEP_BUCKETS: u64 = 4800;

pub struct DepthRecorder {
    pub ticker_info: TickerInfo,
    pub basis: Basis,
    pub step: PriceStep,
    depth_stream: StreamKind,
    trades_stream: StreamKind,
    depth: HistoricalDepth,
    trades: TimeSeries<HeatmapDataPoint>,
    updates: u64,
    first_update: Option<UnixMs>,
    keep_ms: u64,
    cache: HistoryCache,
}

/// What a heatmap needs to start with history.
pub struct RecordedHistory {
    pub depth: HistoricalDepth,
    pub trades: TimeSeries<HeatmapDataPoint>,
}

/// The live heatmap and the background recorder share one rolling file per market and resolution.
pub(super) struct HistoryCache {
    path: PathBuf,
    last_save: Option<Instant>,
    worker: bool,
}

impl HistoryCache {
    pub(super) fn new(ticker: TickerInfo, basis: Basis, step: PriceStep) -> Self {
        let interval = match basis {
            Basis::Time(interval) => interval.to_milliseconds(),
            Basis::Tick(_) | Basis::Event(_) => unreachable!("heatmap requires time buckets"),
        };
        let name = format!(
            "{:?}_{}_{}ms_{}.bin",
            ticker.ticker.exchange, ticker.ticker, interval, step.units,
        )
        .replace(
            |c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-')),
            "_",
        );
        Self {
            path: data::data_path(Some("heatmap")).join(name),
            last_save: None,
            worker: false,
        }
    }

    fn for_worker(ticker: TickerInfo, basis: Basis, step: PriceStep) -> Self {
        let mut cache = Self::new(ticker, basis, step);
        cache.path = cache.worker_path();
        cache.worker = true;
        cache
    }

    fn worker_path(&self) -> PathBuf {
        super::bookmap_worker::history_folder(exchange::unit::qty::volume_size_unit())
            .join(self.path.file_name().expect("history cache file name"))
    }

    fn last_snapshot(path: &std::path::Path) -> Option<UnixMs> {
        let mut header = [0; 30];
        std::fs::File::open(path)
            .ok()?
            .read_exact(&mut header)
            .ok()?;
        data::chart::heatmap::saved::last_snapshot(&header)
    }

    pub(super) fn load(
        &self,
        ticker: TickerInfo,
        basis: Basis,
        step: PriceStep,
    ) -> Option<RecordedHistory> {
        if self.worker {
            return Self::load_path(&self.path, ticker, basis, step);
        }

        let worker_path = self.worker_path();
        let local_stamp = Self::last_snapshot(&self.path);
        let worker_stamp = Self::last_snapshot(&worker_path);
        let (newer, older) = if worker_stamp > local_stamp {
            (&worker_path, &self.path)
        } else {
            (&self.path, &worker_path)
        };
        let Some(mut history) = Self::load_path(newer, ticker, basis, step) else {
            return Self::load_path(older, ticker, basis, step);
        };
        let boundary = history
            .depth
            .best_quotes(UnixMs::ZERO, UnixMs::new(u64::MAX))
            .next()
            .map(|(time, _, _)| time);
        if let Some(boundary) = boundary
            && let Some(mut previous) = Self::load_path(older, ticker, basis, step)
        {
            history.depth.prepend_before(previous.depth, boundary);
            drop(previous.trades.datapoints.split_off(&boundary));
            previous
                .trades
                .datapoints
                .append(&mut history.trades.datapoints);
            history.trades = previous.trades;
        }
        if worker_stamp.is_some() {
            log::info!(
                "Bookmap checked background recorder history for {}",
                ticker.ticker
            );
        }
        Some(history)
    }

    pub(super) fn load_worker_until(
        &self,
        ticker: TickerInfo,
        basis: Basis,
        step: PriceStep,
        until: UnixMs,
    ) -> Option<RecordedHistory> {
        let path = self.worker_path();
        Self::last_snapshot(&path).filter(|snapshot| *snapshot >= until)?;
        Self::load_path(&path, ticker, basis, step)
    }

    fn load_path(
        path: &std::path::Path,
        ticker: TickerInfo,
        basis: Basis,
        step: PriceStep,
    ) -> Option<RecordedHistory> {
        let bytes = std::fs::read(path).ok()?;
        let (depth, columns) =
            data::chart::heatmap::saved::decode(&bytes, ticker.min_qty, step, basis)?;
        let mut trades = TimeSeries::<HeatmapDataPoint>::new(basis, step);
        for (time, column) in columns {
            trades.ingest_trades_bucket(time, &column, step);
        }
        Some(RecordedHistory { depth, trades })
    }

    pub(super) fn save(
        &mut self,
        depth: &HistoricalDepth,
        trades: &TimeSeries<HeatmapDataPoint>,
        force: bool,
    ) {
        self.save_with_policy(depth, trades, force, false);
    }

    fn save_with_policy(
        &mut self,
        depth: &HistoricalDepth,
        trades: &TimeSeries<HeatmapDataPoint>,
        force: bool,
        synchronous: bool,
    ) {
        use data::chart::heatmap::saved;
        if depth.is_empty()
            || (!force
                && self
                    .last_save
                    .is_some_and(|at| at.elapsed() < Duration::from_secs(15)))
        {
            return;
        }
        self.last_save = Some(Instant::now());
        let bytes = saved::encode(depth, trades);
        let path = self.path.clone();
        let write = move || {
            // Recorder-to-chart handoff can queue writes in either order. Keep the newer book.
            static WRITE_LOCK: Mutex<()> = Mutex::new(());
            let Ok(_guard) = WRITE_LOCK.lock() else {
                return;
            };
            let mut header = [0; 30];
            if let Ok(mut existing) = std::fs::File::open(&path)
                && existing.read_exact(&mut header).is_ok()
                && saved::last_snapshot(&header) > saved::last_snapshot(&bytes)
            {
                return;
            }
            let result = (|| {
                if let Some(dir) = path.parent() {
                    std::fs::create_dir_all(dir)?;
                }
                let tmp = path.with_extension("tmp");
                std::fs::write(&tmp, bytes)?;
                std::fs::rename(tmp, &path)
            })();
            if let Err(error) = result {
                log::warn!("Bookmap history write failed: {error}");
            }
        };
        if synchronous {
            write();
        } else {
            std::thread::spawn(write);
        }
    }
}

/// The setup a Bookmap heatmap pane of this symbol opens with.
fn heatmap_setup(ticker_info: TickerInfo) -> PaneSetup {
    // the Bookmap workspace opens its heatmap on 1-second columns (template.rs): record
    // with that, so the history can be handed over when the Bookmap button is pressed
    let bookmap_basis = ticker_info
        .exchange()
        .supports_heatmap_timeframe(exchange::Timeframe::MS1000)
        .then_some(Basis::Time(exchange::Timeframe::MS1000));
    PaneSetup::new(
        ContentKind::ShaderHeatmap,
        ticker_info,
        None,
        bookmap_basis,
        None,
    )
}

/// The full-book depth stream of a symbol, exactly the one the heatmap and this recorder use,
/// so a candle chart that shows the book (VAYNEX DOM) shares their subscription.
pub fn book_stream(ticker_info: TickerInfo) -> StreamKind {
    let setup = heatmap_setup(ticker_info);
    StreamKind::Depth {
        ticker_info,
        depth_aggr: setup.depth_aggr,
        push_freq: setup.push_freq,
    }
}

pub(crate) fn replay_depth(ticker: TickerInfo) -> Option<HistoricalDepth> {
    let setup = heatmap_setup(ticker);
    let basis = setup.basis?;
    if !matches!(basis, Basis::Time(_)) {
        return None;
    }
    HistoryCache::new(ticker, basis, setup.price_step)
        .load(ticker, basis, setup.price_step)
        .map(|recording| recording.depth)
}

impl DepthRecorder {
    /// Records with exactly the stream, aggregation and price step a heatmap pane would
    /// open with, so its history can be handed over as-is.
    pub fn new(ticker_info: TickerInfo) -> Option<Self> {
        let setup = heatmap_setup(ticker_info);
        let basis = setup.basis?;
        let Basis::Time(interval) = basis else {
            return None;
        };
        let cache = HistoryCache::new(ticker_info, basis, setup.price_step);
        Some(Self::from_setup(
            setup,
            basis,
            cache,
            KEEP_BUCKETS * interval.to_milliseconds(),
        ))
    }

    pub(super) fn for_worker(ticker: TickerInfo, basis: Basis, step: PriceStep) -> Option<Self> {
        let Basis::Time(interval) = basis else {
            return None;
        };
        if !ticker.exchange().supports_heatmap_timeframe(interval) || step.units <= 0 {
            return None;
        }
        let min_step: PriceStep = ticker.min_ticksize.into();
        let multiplier = u16::try_from(step.units.checked_div(min_step.units)?).ok()?;
        if multiplier == 0 || min_step.units.checked_mul(multiplier as i64)? != step.units {
            return None;
        }
        let setup = PaneSetup::new(
            ContentKind::ShaderHeatmap,
            ticker,
            None,
            Some(basis),
            Some(TickMultiplier(multiplier)),
        );
        let cache = HistoryCache::for_worker(ticker, basis, step);
        Some(Self::from_setup(setup, basis, cache, 15 * 60_000))
    }

    fn from_setup(setup: PaneSetup, basis: Basis, cache: HistoryCache, keep_ms: u64) -> Self {
        let ticker_info = setup.ticker_info;
        let step = setup.price_step;
        let history = cache
            .load(ticker_info, basis, step)
            .unwrap_or_else(|| RecordedHistory {
                depth: HistoricalDepth::new(ticker_info.min_qty, step, basis),
                trades: TimeSeries::<HeatmapDataPoint>::new(basis, step),
            });
        Self {
            ticker_info,
            basis,
            step,
            depth_stream: StreamKind::Depth {
                ticker_info,
                depth_aggr: setup.depth_aggr,
                push_freq: setup.push_freq,
            },
            trades_stream: StreamKind::Trades { ticker_info },
            depth: history.depth,
            trades: history.trades,
            updates: 0,
            first_update: None,
            keep_ms,
            cache,
        }
    }

    pub(super) fn depth_config(&self) -> Option<StreamConfig<TickerInfo>> {
        let StreamKind::Depth {
            ticker_info,
            depth_aggr,
            push_freq,
        } = self.depth_stream
        else {
            return None;
        };
        let multiplier = match depth_aggr {
            StreamTicksize::Client => None,
            StreamTicksize::ServerSide(multiplier) => Some(multiplier),
        };
        Some(StreamConfig::new(
            ticker_info,
            ticker_info.exchange(),
            multiplier,
            push_freq,
        ))
    }

    pub fn streams(&self) -> [&StreamKind; 2] {
        [&self.depth_stream, &self.trades_stream]
    }

    pub fn insert_depth(&mut self, stream: &StreamKind, depth: &Depth, update_t: UnixMs) -> bool {
        if *stream != self.depth_stream {
            return false;
        }
        self.record_depth(depth, update_t);
        true
    }

    pub(super) fn record_depth(&mut self, depth: &Depth, update_t: UnixMs) {
        if matches!(
            self.depth.insert_latest_depth(depth, update_t),
            DepthSnapshotUpdate::Stale
        ) {
            return;
        }
        self.first_update.get_or_insert(update_t);
        self.updates = self.updates.wrapping_add(1);
        if self.updates == 1 || self.updates % 64 == 0 {
            self.prune();
        }
        self.cache.save(&self.depth, &self.trades, false);
    }

    pub fn insert_trades(
        &mut self,
        stream: &StreamKind,
        trades: &[Trade],
        update_t: UnixMs,
    ) -> bool {
        if *stream != self.trades_stream {
            return false;
        }
        self.record_trades(trades, update_t);
        true
    }

    pub(super) fn record_trades(&mut self, trades: &[Trade], update_t: UnixMs) {
        if !trades.is_empty() {
            let rounded = update_t.floor_to(self.depth.aggr_time);
            self.trades.ingest_trades_bucket(rounded, trades, self.step);
        }
    }

    fn prune(&mut self) {
        let Some(latest) = self.depth.latest_time() else {
            return;
        };
        let cutoff = UnixMs::new(latest.as_u64().saturating_sub(self.keep_ms))
            .floor_to(self.depth.aggr_time);
        self.trades.datapoints = self.trades.datapoints.split_off(&cutoff);
        self.depth.cleanup_old_price_levels(cutoff);
    }

    /// Seconds of book history held.
    pub fn recorded_secs(&self) -> u64 {
        match (self.first_update, self.depth.latest_time()) {
            (Some(earliest), Some(latest)) => {
                latest
                    .as_u64()
                    .saturating_sub(earliest.as_u64())
                    .min(self.keep_ms)
                    / 1000
            }
            _ => 0,
        }
    }

    pub fn flush(&mut self) {
        if self.updates > 0 {
            self.cache.save(&self.depth, &self.trades, true);
        }
    }

    pub(super) fn flush_for_worker(&mut self) {
        if self.updates > 0 {
            self.cache
                .save_with_policy(&self.depth, &self.trades, true, true);
        }
    }

    pub fn into_history(mut self) -> RecordedHistory {
        self.flush();
        RecordedHistory {
            depth: self.depth,
            trades: self.trades,
        }
    }
}
