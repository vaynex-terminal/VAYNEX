//! VAYNEX: records order book depth and trades of the symbol on the active candle chart in
//! the background, so a heatmap opened for it starts with minutes of history (as Bookmap
//! does) instead of an empty map that fills from the right edge.

use super::pane::content::heatmap::venues::VenueBooks;
use data::aggr::time::TimeSeries;
use data::chart::Basis;
use data::chart::heatmap::{DepthSnapshotUpdate, HeatmapDataPoint, HistoricalDepth};
use data::layout::pane::{ContentKind, PaneSetup};
use exchange::adapter::{StreamConfig, StreamKind, StreamTicksize};
use exchange::depth::Depth;
use exchange::unit::PriceStep;
use exchange::{TickMultiplier, TickerInfo, Trade, UnixMs};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

mod archive;
mod checkpoints;
pub(crate) use archive::Sample as ReplayBookSample;

/// Buckets kept: what the heatmap's texture ring can show (8 minutes at 100 ms).
const KEEP_BUCKETS: u64 = 4800;

fn shared_recorder_root() -> Option<PathBuf> {
    let path = std::env::var_os("VAYNEX_BOOKMAP_ARCHIVE_PATH")
        .map(PathBuf::from)
        .or_else(|| {
            let setting =
                std::fs::read_to_string(data::data_path(Some("bookmap-source-path.txt"))).ok()?;
            Some(PathBuf::from(setting.trim()))
        })?;
    path.is_absolute().then_some(path)
}

fn shared_history_folder(root: &std::path::Path) -> PathBuf {
    let unit = match exchange::unit::qty::volume_size_unit() {
        exchange::SizeUnit::Base => "base",
        exchange::SizeUnit::Quote => "quote",
    };
    root.join("bookmap-recorder").join(unit)
}

fn shared_read<T: Send + 'static>(
    read: impl FnOnce() -> T + Send + 'static,
) -> Option<std::sync::mpsc::Receiver<T>> {
    // A stalled network share must not consume unbounded threads across charts.
    use std::sync::atomic::{AtomicUsize, Ordering};
    static ACTIVE: AtomicUsize = AtomicUsize::new(0);
    struct ReadSlot;
    impl Drop for ReadSlot {
        fn drop(&mut self) {
            ACTIVE.fetch_sub(1, Ordering::Relaxed);
        }
    }
    ACTIVE
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |active| {
            (active < 2).then_some(active + 1)
        })
        .ok()?;
    let slot = ReadSlot;
    let (send, receive) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("vaynex-shared-bookmap".into())
        .spawn(move || {
            let _slot = slot;
            let _ = send.send(read());
        })
        .ok()?;
    Some(receive)
}

fn saved_book_symbol(ticker: &TickerInfo) -> String {
    if exchange::adapter::convert_us100::is_convert(&ticker.ticker) {
        "US100_CFD_ref".to_owned()
    } else if exchange::adapter::convert::is_convert(&ticker.ticker) {
        "XAUUSD_CFD_ref".to_owned()
    } else {
        ticker.ticker.to_string()
    }
}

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
    last_archive_bucket: Option<u64>,
    pending_history: Option<std::sync::mpsc::Receiver<Option<RecordedHistory>>>,
    venues: Option<VenueRecord>,
}

/// The book with the other exchanges' levels laid over (gold, US100), kept in a file of its own
/// next to the market's: a Bookmap that adds them opens with both, one that does not without.
struct VenueRecord {
    base: String,
    books: VenueBooks,
    depth: HistoricalDepth,
    cache: HistoryCache,
}

/// What a heatmap needs to start with history.
pub struct RecordedHistory {
    pub depth: HistoricalDepth,
    pub trades: TimeSeries<HeatmapDataPoint>,
}

impl RecordedHistory {
    /// `self`, the newer one, with what `older` has from before it and in its gaps.
    fn joined(mut self, mut older: Self, market: &str) -> Self {
        let boundary = self
            .depth
            .best_quotes(UnixMs::ZERO, UnixMs::new(u64::MAX))
            .next()
            .map(|(time, _, _)| time);
        let Some(boundary) = boundary else {
            return older;
        };
        if let Some(latest) = self.depth.latest_time() {
            // Prioritize the currently visible history and bound the merge for large files.
            let from = boundary.max(latest.saturating_sub(5 * 60_000));
            let restored = self.depth.merge_missing_book(&older.depth, from);
            if restored > 0 {
                log::info!("Bookmap restored {restored} cached depth buckets for {market}");
            }
        }
        self.depth.prepend_before(older.depth, boundary);
        drop(older.trades.datapoints.split_off(&boundary));
        older.trades.datapoints.append(&mut self.trades.datapoints);
        self.trades = older.trades;
        self
    }

    /// `newer`'s book from its first quote inside the stretch on.
    fn fill_from(&mut self, newer: &Self, from: UnixMs, until: UnixMs) {
        if let Some((first, _, _)) = newer.depth.best_quotes(from, until).next()
            && first < until
        {
            self.depth.bridge_book(&newer.depth, first, until);
        }
    }

    /// The book of `fuller` where it has one, `self` elsewhere.
    fn overlaid(mut self, fuller: Self) -> Self {
        self.depth
            .overlay_book(&fuller.depth, UnixMs::ZERO, UnixMs::new(u64::MAX));
        for (time, column) in fuller.trades.datapoints {
            self.trades.datapoints.entry(time).or_insert(column);
        }
        self
    }
}

/// The live heatmap and the background recorder share one rolling file per market and resolution.
pub(super) struct HistoryCache {
    path: PathBuf,
    last_save: Option<Instant>,
    worker: bool,
    /// The file with the other exchanges' books laid over.
    pub(super) venues: bool,
}

pub(super) enum LoadFrom {
    /// The background recorder's file alone, once it reaches this time.
    Worker(UnixMs),
    /// What the recorders wrote since for the hole between the saved history and the live view.
    Bridge(UnixMs, UnixMs),
    /// All files, with what the candle chart's recorder held.
    Saved(Option<Box<RecordedHistory>>),
}

impl HistoryCache {
    pub(super) fn new(ticker: TickerInfo, basis: Basis, step: PriceStep) -> Self {
        let interval = match basis {
            Basis::Time(interval) => interval.to_milliseconds(),
            Basis::Tick(_) | Basis::Event(_) => unreachable!("heatmap requires time buckets"),
        };
        let symbol = saved_book_symbol(&ticker);
        let name = format!(
            "{:?}_{}_{}ms_{}.bin",
            ticker.ticker.exchange, symbol, interval, step.units,
        )
        .replace(
            |c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-')),
            "_",
        );
        Self {
            path: data::market_cache_path("heatmap").join(name),
            last_save: None,
            worker: false,
            venues: false,
        }
    }

    pub(super) fn with_venues(mut self, venues: bool) -> Self {
        if venues && !self.venues {
            let name = self.path.file_stem().unwrap_or_default().to_string_lossy();
            self.path = self.path.with_file_name(format!("{name}_venues.bin"));
            self.venues = true;
        }
        self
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
        use data::chart::heatmap::saved;
        let (base, _) = file_base(path)?;
        let mut last = UnixMs::new(base.snapshot);
        // the heads of the pieces appended since
        if let Ok(mut log) = std::fs::File::open(log_path(path)) {
            let len = log.metadata().map_or(0, |meta| meta.len());
            let mut head = [0; saved::piece_head_len()];
            let mut at = 0;
            while log.read_exact(&mut head).is_ok()
                && let Some((of, snapshot, body)) = saved::piece_head(&head)
                && of == base
            {
                at += head.len() as u64 + body;
                if at > len || log.seek(SeekFrom::Start(at)).is_err() {
                    break;
                }
                last = snapshot;
            }
        }
        Some(last)
    }

    pub(super) fn load(
        &self,
        ticker: TickerInfo,
        basis: Basis,
        step: PriceStep,
    ) -> Option<RecordedHistory> {
        self.load_with(ticker, basis, step, None)
    }

    /// The saved history, joined with what the candle chart's recorder held (`recorded`).
    fn load_with(
        &self,
        ticker: TickerInfo,
        basis: Basis,
        step: PriceStep,
        recorded: Option<RecordedHistory>,
    ) -> Option<RecordedHistory> {
        if self.worker {
            return Self::load_path(&self.path, ticker, basis, step);
        }
        let own = Self::new(ticker, basis, step).load_files(ticker, basis, step);
        let own = match (recorded, own) {
            (Some(a), Some(b)) => {
                let (newer, older) = if a.depth.latest_time() >= b.depth.latest_time() {
                    (a, b)
                } else {
                    (b, a)
                };
                Some(newer.joined(older, &ticker.ticker.to_string()))
            }
            (a, b) => a.or(b),
        };
        if !self.venues {
            return own;
        }
        match (own, self.load_files(ticker, basis, step)) {
            (Some(own), Some(fuller)) => Some(own.overlaid(fuller)),
            (own, fuller) => own.or(fuller),
        }
    }

    /// The newer of the chart's and the background recorder's file, joined with the other.
    fn load_files(
        &self,
        ticker: TickerInfo,
        basis: Basis,
        step: PriceStep,
    ) -> Option<RecordedHistory> {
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
        if let Some(previous) = Self::load_path(older, ticker, basis, step) {
            history = history.joined(previous, &ticker.ticker.to_string());
        }
        if worker_stamp.is_some() {
            log::info!(
                "Bookmap checked background recorder history for {}",
                ticker.ticker
            );
        }
        Some(history)
    }

    pub(super) fn load_background(
        ticker: TickerInfo,
        basis: Basis,
        step: PriceStep,
        venues: bool,
        source: LoadFrom,
    ) -> Option<std::sync::mpsc::Receiver<Option<RecordedHistory>>> {
        let (send, receive) = std::sync::mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("vaynex-bookmap-load".into())
            .spawn(move || {
                let cache = Self::new(ticker, basis, step).with_venues(venues);
                let history = match source {
                    LoadFrom::Worker(until) => {
                        let path = cache.worker_path();
                        Self::last_snapshot(&path)
                            .filter(|snapshot| *snapshot >= until)
                            .and_then(|_| Self::load_path(&path, ticker, basis, step))
                    }
                    LoadFrom::Bridge(from, until) => {
                        cache.load_bridge(ticker, basis, step, from, until)
                    }
                    LoadFrom::Saved(recorded) => {
                        cache.load_with(ticker, basis, step, recorded.map(|r| *r))
                    }
                };
                let _ = send.send(history);
            })
            .ok()?;
        Some(receive)
    }

    /// The background recorder starts with the app, so the first seconds of the hole are only in
    /// the independent recorder's file (when there is one); its next write is waited for.
    fn load_bridge(
        &self,
        ticker: TickerInfo,
        basis: Basis,
        step: PriceStep,
        from: UnixMs,
        until: UnixMs,
    ) -> Option<RecordedHistory> {
        let worker = |until: UnixMs| {
            let path = self.worker_path();
            Self::last_snapshot(&path)
                .filter(|snapshot| *snapshot >= until)
                .and_then(|_| Self::load_path(&path, ticker, basis, step))
        };
        let shared = shared_recorder_root().and_then(|root| {
            let own = Self::new(ticker, basis, step);
            let path = shared_history_folder(&root).join(own.path.file_name()?);
            let snapshot = Self::last_snapshot(&path)?;
            // one that stopped long ago is not waited for
            (snapshot >= from.saturating_sub(60_000)).then_some((path, snapshot))
        });
        let Some((path, snapshot)) = shared else {
            return worker(until);
        };
        if snapshot < until {
            return None;
        }
        let Some(mut history) = Self::load_shared_path(&path, ticker, basis, step) else {
            return worker(until);
        };
        if let Some(worker) = worker(from) {
            history.fill_from(&worker, from, until);
        }
        Some(history)
    }

    /// Optional independent recorder. Keep this read off the local-cache worker so
    /// an unavailable network share cannot delay the chart's own saved history.
    pub(super) fn load_shared_background(
        ticker: TickerInfo,
        basis: Basis,
        step: PriceStep,
    ) -> Option<std::sync::mpsc::Receiver<Option<RecordedHistory>>> {
        let configured = shared_recorder_root()?;
        let cache = Self::new(ticker, basis, step);
        let name = cache.path.file_name()?;
        let path = shared_history_folder(&configured).join(name);
        shared_read(move || Self::load_shared_history(&path, ticker, basis, step))
    }

    pub(super) fn load_shared_at(
        ticker: TickerInfo,
        basis: Basis,
        step: PriceStep,
        at: UnixMs,
    ) -> Option<std::sync::mpsc::Receiver<Option<RecordedHistory>>> {
        let root = shared_recorder_root()?;
        let cache = Self::new(ticker, basis, step);
        let rolling = shared_history_folder(&root).join(cache.path.file_name()?);
        shared_read(move || {
            let from = at.saturating_sub(15_000);
            let to = UnixMs::new(at.as_u64().saturating_add(15_000));
            checkpoints::near(&rolling, at)
                .into_iter()
                .chain([rolling])
                .find_map(|path| {
                    let latest = Self::last_snapshot(&path)?;
                    if latest < from
                        || latest > UnixMs::new(at.as_u64().saturating_add(16 * 60_000))
                    {
                        return None;
                    }
                    let history = Self::load_shared_path(&path, ticker, basis, step)?;
                    let covered = history.depth.best_quotes(from, to).next().is_some();
                    covered.then_some(history)
                })
        })
    }

    fn load_shared_history(
        path: &std::path::Path,
        ticker: TickerInfo,
        basis: Basis,
        step: PriceStep,
    ) -> Option<RecordedHistory> {
        let mut history = Self::load_shared_path(path, ticker, basis, step);
        for checkpoint in checkpoints::recent(path) {
            let Some(mut older) = Self::load_shared_path(&checkpoint, ticker, basis, step) else {
                continue;
            };
            let Some(current) = history.as_mut() else {
                history = Some(older);
                continue;
            };
            let first = current
                .depth
                .best_quotes(UnixMs::ZERO, UnixMs::new(u64::MAX))
                .next();
            if let Some((boundary, _, _)) = first {
                current.depth.prepend_before(older.depth, boundary);
                drop(older.trades.datapoints.split_off(&boundary));
                older
                    .trades
                    .datapoints
                    .append(&mut current.trades.datapoints);
                current.trades = older.trades;
            }
        }
        history
    }

    fn load_shared_path(
        path: &std::path::Path,
        ticker: TickerInfo,
        basis: Basis,
        step: PriceStep,
    ) -> Option<RecordedHistory> {
        std::fs::metadata(path)
            .ok()
            .filter(|metadata| metadata.is_file() && metadata.len() <= 256 * 1024 * 1024)
            .and_then(|_| Self::load_path(path, ticker, basis, step))
    }

    fn load_path(
        path: &std::path::Path,
        ticker: TickerInfo,
        basis: Basis,
        step: PriceStep,
    ) -> Option<RecordedHistory> {
        // the recorder may replace both files in between: then once more
        let mut read = None;
        for _ in 0..2 {
            let bytes = std::fs::read(path).ok()?;
            let log = std::fs::read(log_path(path)).unwrap_or_default();
            let stale = data::chart::heatmap::saved::piece_head(&log)
                .is_some_and(|(of, _, _)| Some(of) != base_of(&bytes, bytes.len() as u64));
            read = Some((bytes, log));
            if !stale {
                break;
            }
        }
        let (bytes, log) = read?;
        let (depth, columns) =
            data::chart::heatmap::saved::decode(&bytes, &log, ticker.min_qty, step, basis)?;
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
        if depth.is_empty()
            || (!force
                && self
                    .last_save
                    .is_some_and(|at| at.elapsed() < Duration::from_secs(15)))
        {
            return;
        }
        self.last_save = Some(Instant::now());
        if synchronous {
            write_history(&self.path, depth, trades);
        } else {
            let started = Instant::now();
            let snapshot = RecordedHistory {
                depth: depth.clone(),
                trades: trades.clone(),
            };
            queue_history(self.path.clone(), snapshot);
            if std::env::var_os("VAYNEX_PROFILE_CHARTS").is_some() {
                log::info!(
                    "perf: Bookmap save snapshot {} us",
                    started.elapsed().as_micros()
                );
            }
        }
    }
}

type HistoryQueue = std::sync::Arc<(
    Mutex<std::collections::HashMap<PathBuf, RecordedHistory>>,
    std::sync::Condvar,
)>;

fn queue_history(path: PathBuf, snapshot: RecordedHistory) {
    static QUEUE: std::sync::OnceLock<HistoryQueue> = std::sync::OnceLock::new();
    let queue = QUEUE.get_or_init(|| {
        let queue: HistoryQueue = Default::default();
        let worker = queue.clone();
        std::thread::Builder::new()
            .name("vaynex-bookmap-cache".into())
            .spawn(move || {
                loop {
                    let (lock, wake) = &*worker;
                    let Ok(mut pending) =
                        wake.wait_while(lock.lock().unwrap(), |pending| pending.is_empty())
                    else {
                        break;
                    };
                    let Some(path) = pending.keys().next().cloned() else {
                        continue;
                    };
                    let snapshot = pending.remove(&path).unwrap();
                    drop(pending);
                    write_history(&path, &snapshot.depth, &snapshot.trades);
                }
            })
            .expect("start Bookmap history writer");
        queue
    });
    if let Ok(mut pending) = queue.0.lock() {
        if pending
            .get(&path)
            .is_none_or(|old| old.depth.latest_time() <= snapshot.depth.latest_time())
        {
            pending.insert(path, snapshot);
        }
        queue.1.notify_one();
    }
}

/// The pieces appended to a history file since it was last written whole.
fn log_path(path: &std::path::Path) -> PathBuf {
    path.with_extension("log")
}

fn base_of(header: &[u8], bytes: u64) -> Option<data::chart::heatmap::saved::Base> {
    let snapshot = data::chart::heatmap::saved::last_snapshot(header)?.as_u64();
    Some(data::chart::heatmap::saved::Base { bytes, snapshot })
}

/// The whole file at `path` and the length of its log.
fn file_base(path: &std::path::Path) -> Option<(data::chart::heatmap::saved::Base, u64)> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut header = [0; 30];
    file.read_exact(&mut header).ok()?;
    let base = base_of(&header, file.metadata().ok()?.len())?;
    let log = std::fs::metadata(log_path(path)).map_or(0, |meta| meta.len());
    Some((base, log))
}

/// Adds what is new since the last save to the file's log, and writes the whole file only every
/// `CHECKPOINT_MS` (before 0.12.121 every save wrote all of it: 30 MB each 15 s for BTC).
fn write_history(
    path: &std::path::Path,
    depth: &HistoricalDepth,
    trades: &TimeSeries<HeatmapDataPoint>,
) {
    use data::chart::heatmap::saved;
    type Files = std::collections::HashMap<PathBuf, (saved::Written, u64)>;
    static WRITTEN: Mutex<Option<Files>> = Mutex::new(None);
    let Some(snapshot) = depth.snapshot_time() else {
        return;
    };
    let Ok(mut written) = WRITTEN.lock() else {
        return;
    };
    let written = written.get_or_insert_default();
    // gone from here until the write is done: after a failed one the file is written whole
    if let Some((before, log)) = written.remove(path)
        && before.continued_by(depth)
        && file_base(path) == Some((before.base(), log))
        && log < before.base().bytes.max(8 << 20)
        && snapshot.as_u64() / checkpoints::CHECKPOINT_MS
            == before.base().snapshot / checkpoints::CHECKPOINT_MS
    {
        let Some((piece, now)) = before.piece(depth, trades) else {
            written.insert(path.to_owned(), (before, log));
            return;
        };
        let appended = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log_path(path))
            .and_then(|mut file| file.write_all(&piece).and_then(|()| file.sync_data()));
        match appended {
            Ok(()) => {
                written.insert(path.to_owned(), (now, log + piece.len() as u64));
                return;
            }
            Err(error) => log::warn!("Bookmap history append failed: {error}"),
        }
    }
    if HistoryCache::last_snapshot(path).is_some_and(|existing| existing > snapshot) {
        return;
    }
    let started = Instant::now();
    let bytes = saved::encode(depth, trades);
    if std::env::var_os("VAYNEX_PROFILE_CHARTS").is_some() {
        log::info!(
            "perf: Bookmap encode {} bytes in {} us",
            bytes.len(),
            started.elapsed().as_micros()
        );
    }
    if let Err(error) = data::write_atomic(path, &bytes) {
        log::warn!("Bookmap history write failed: {error}");
        return;
    }
    // the new file has it all; a log left behind names the old one and is not read
    let _ = std::fs::remove_file(log_path(path));
    if !log_path(path).exists()
        && let Some(now) = saved::Written::whole(depth, trades, &bytes)
    {
        written.insert(path.to_owned(), (now, 0));
    }
    if std::env::var_os("VAYNEX_BOOKMAP_CHECKPOINTS").is_some() {
        checkpoints::record(path, snapshot);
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

#[derive(Debug, Default)]
pub(crate) struct ReplayDepth {
    pub(crate) recent: Vec<HistoricalDepth>,
    pub(crate) archive: Vec<ReplayBookSample>,
}

impl ReplayDepth {
    pub(crate) fn has_quotes(&self, from: UnixMs, to: UnixMs) -> bool {
        self.latest_sample(from, to).is_some()
            || self
                .recent
                .iter()
                .any(|depth| depth.best_quotes(from, to).next().is_some())
    }

    pub(crate) fn latest_sample(&self, from: UnixMs, to: UnixMs) -> Option<ReplayBookSample> {
        let end = self.archive.partition_point(|sample| sample.time <= to);
        end.checked_sub(1)
            .map(|index| self.archive[index])
            .filter(|sample| sample.time >= from)
    }
}

pub(crate) fn replay_depth(ticker: TickerInfo) -> ReplayDepth {
    let setup = heatmap_setup(ticker);
    let mut archive = archive::load(ticker);
    let Some(basis @ Basis::Time(_)) = setup.basis else {
        return ReplayDepth {
            recent: Vec::new(),
            archive,
        };
    };
    let default = HistoryCache::new(ticker, basis, setup.price_step);
    let step = setup.price_step;
    let external = shared_recorder_root().and_then(|root| {
        let path = shared_history_folder(&root).join(default.path.file_name()?);
        shared_read(move || {
            let samples = archive::load_from_data_root(&root, ticker);
            let history = HistoryCache::load_shared_history(&path, ticker, basis, step);
            (samples, history.map(|history| history.depth))
        })
    });
    let worker = default.worker_path();
    let mut candidates = std::collections::BTreeMap::new();
    for folder in [default.path.parent(), worker.parent()]
        .into_iter()
        .flatten()
    {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let filename = entry.file_name();
            let Some((timeframe, step)) = replay_book_config(
                default
                    .path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or_default(),
                filename.to_str().unwrap_or_default(),
            ) else {
                continue;
            };
            let Some(stamp) = HistoryCache::last_snapshot(&entry.path()) else {
                continue;
            };
            candidates
                .entry((timeframe, step))
                .and_modify(|previous: &mut UnixMs| *previous = (*previous).max(stamp))
                .or_insert(stamp);
        }
    }
    let mut candidates: Vec<_> = candidates.into_iter().collect();
    candidates.sort_unstable_by_key(|&((timeframe, step), stamp)| {
        let preferred = basis == Basis::Time(timeframe) && step == setup.price_step.units;
        (std::cmp::Reverse(preferred), std::cmp::Reverse(stamp))
    });
    let mut recent: Vec<_> = candidates
        .into_iter()
        .filter_map(|((timeframe, units), _)| {
            let basis = Basis::Time(timeframe);
            let step = PriceStep { units };
            HistoryCache::new(ticker, basis, step)
                .load(ticker, basis, step)
                .map(|history| history.depth)
        })
        .take(3)
        .collect();
    if let Some((samples, depth)) =
        external.and_then(|read| read.recv_timeout(Duration::from_secs(2)).ok())
    {
        if (!samples.is_empty() || depth.is_some())
            && std::env::var_os("VAYNEX_PROFILE_CHARTS").is_some()
        {
            log::info!(
                "Replay read independent recorder for {}: {} snapshots, rolling depth {}",
                ticker.ticker,
                samples.len(),
                depth.is_some()
            );
        }
        archive.extend(samples);
        archive.sort_by_key(|sample| sample.time);
        archive.dedup_by_key(|sample| sample.time);
        recent.extend(depth);
    }
    ReplayDepth { recent, archive }
}

fn replay_book_config(
    default_filename: &str,
    filename: &str,
) -> Option<(exchange::Timeframe, i64)> {
    let (market_and_interval, _) = default_filename.rsplit_once('_')?;
    let (market, _) = market_and_interval.rsplit_once('_')?;
    let rest = filename
        .strip_suffix(".bin")?
        .strip_prefix(market)?
        .strip_prefix('_')?;
    let (interval, step) = rest.rsplit_once('_')?;
    let timeframe =
        exchange::Timeframe::try_from(interval.strip_suffix("ms")?.parse::<u64>().ok()?).ok()?;
    let step = step.parse::<i64>().ok()?;
    (step > 0).then_some((timeframe, step))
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
        let mut recorder = Self::from_setup(
            setup,
            basis,
            cache,
            KEEP_BUCKETS * interval.to_milliseconds(),
        );
        recorder.pending_history = HistoryCache::load_background(
            ticker_info,
            basis,
            recorder.step,
            false,
            LoadFrom::Saved(None),
        );
        Some(recorder)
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
        let mut recorder = Self::from_setup(setup, basis, cache, 15 * 60_000);
        recorder.venues = crate::gold_venues::Market::of(&ticker.ticker)
            .and_then(|_| exchange::adapter::venue_books::base_of(ticker))
            .map(|base| {
                let cache = HistoryCache::for_worker(ticker, basis, step).with_venues(true);
                let depth = cache.load(ticker, basis, step).map_or_else(
                    || HistoricalDepth::new(ticker.min_qty, step, basis),
                    |history| history.depth,
                );
                VenueRecord {
                    base,
                    books: VenueBooks::default(),
                    depth,
                    cache,
                }
            });
        Some(recorder)
    }

    fn from_setup(setup: PaneSetup, basis: Basis, cache: HistoryCache, keep_ms: u64) -> Self {
        let ticker_info = setup.ticker_info;
        let step = setup.price_step;
        let history = cache
            .worker
            .then(|| cache.load(ticker_info, basis, step))
            .flatten()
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
            last_archive_bucket: None,
            pending_history: None,
            venues: None,
        }
    }

    /// The asset whose books on other exchanges are recorded too.
    pub(super) fn venue_base(&self) -> Option<String> {
        self.venues.as_ref().map(|venues| venues.base.clone())
    }

    pub(super) fn record_venue_book(&mut self, book: &exchange::adapter::venue_books::VenueBook) {
        if let Some(venues) = self.venues.as_mut() {
            venues.books.on_book(book, self.step);
        }
    }

    pub(super) fn poll_saved_history(&mut self) {
        let Some(pending) = &self.pending_history else {
            return;
        };
        let saved = match pending.try_recv() {
            Ok(saved) => saved,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => None,
        };
        self.pending_history = None;
        let Some(mut saved) = saved else { return };
        if let Some(boundary) = self.first_update {
            self.depth.prepend_before(saved.depth, boundary);
        } else {
            self.depth = saved.depth;
        }
        if let Some((&boundary, _)) = self.trades.datapoints.first_key_value() {
            drop(saved.trades.datapoints.split_off(&boundary));
        }
        saved.trades.datapoints.append(&mut self.trades.datapoints);
        self.trades = saved.trades;
        self.prune();
    }

    pub(super) fn sample_for_replay(
        ticker: TickerInfo,
        worker: bool,
        last_bucket: &mut Option<u64>,
        time: UnixMs,
        depth: &Depth,
    ) {
        let bucket = time.as_u64() / archive::PERIOD_MS;
        if last_bucket.is_none_or(|last| bucket > last)
            && archive::record(ticker, worker, time, depth)
        {
            *last_bucket = Some(bucket);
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
        self.poll_saved_history();
        if matches!(
            self.depth.insert_latest_depth(depth, update_t),
            DepthSnapshotUpdate::Stale
        ) {
            return;
        }
        // only while another book is in: the market's own file has the rest
        if let Some(venues) = self.venues.as_mut()
            && let Some(merged) = venues
                .books
                .lay_over(depth, self.step, exchange::clock::now_ms())
        {
            venues.depth.insert_latest_depth(&merged, update_t);
        }
        self.first_update.get_or_insert(update_t);
        self.updates = self.updates.wrapping_add(1);
        if self.updates == 1 || self.updates % 64 == 0 {
            self.prune();
        }
        Self::sample_for_replay(
            self.ticker_info,
            self.cache.worker,
            &mut self.last_archive_bucket,
            update_t,
            depth,
        );
        if self.pending_history.is_none() {
            self.cache.save(&self.depth, &self.trades, false);
            if let Some(venues) = self.venues.as_mut() {
                venues.cache.save(&venues.depth, &self.trades, false);
            }
        }
    }

    pub fn insert_trades(
        &mut self,
        stream: &StreamKind,
        trades: &[Trade],
        _update_t: UnixMs,
    ) -> bool {
        if *stream != self.trades_stream {
            return false;
        }
        self.record_trades(trades);
        true
    }

    pub(super) fn record_trades(&mut self, trades: &[Trade]) {
        self.trades.ingest_timed_trades(trades);
    }

    fn prune(&mut self) {
        let Some(latest) = self.depth.latest_time() else {
            return;
        };
        let cutoff = UnixMs::new(latest.as_u64().saturating_sub(self.keep_ms))
            .floor_to(self.depth.aggr_time);
        self.trades.datapoints = self.trades.datapoints.split_off(&cutoff);
        self.depth.cleanup_old_price_levels(cutoff);
        if let Some(venues) = self.venues.as_mut() {
            venues.depth.cleanup_old_price_levels(cutoff);
        }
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
        self.poll_saved_history();
        if self.updates > 0 && self.pending_history.is_none() {
            self.cache.save(&self.depth, &self.trades, true);
        }
    }

    pub(super) fn flush_for_worker(&mut self) {
        if self.updates > 0 {
            self.cache
                .save_with_policy(&self.depth, &self.trades, true, true);
            if let Some(venues) = self.venues.as_mut() {
                venues
                    .cache
                    .save_with_policy(&venues.depth, &self.trades, true, true);
            }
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
