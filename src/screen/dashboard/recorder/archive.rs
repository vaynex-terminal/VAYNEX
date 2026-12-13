use exchange::depth::Depth;
use exchange::unit::{price::Price, qty::Qty};
use exchange::{TickerInfo, UnixMs};
use std::collections::HashMap;
use std::fs;
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, mpsc};

pub(super) const PERIOD_MS: u64 = 15_000;
pub(super) const RETENTION_DAYS: u64 = 7;
const DAY_MS: u64 = 86_400_000;
const SIZE_CAP: u64 = 128 * 1024 * 1024;
const SAMPLE_BYTES: usize = 104;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Sample {
    pub(crate) time: UnixMs,
    pub(crate) bids: [(Price, Qty); 3],
    pub(crate) asks: [(Price, Qty); 3],
}

impl Sample {
    fn from_depth(time: UnixMs, depth: &Depth) -> Option<Self> {
        if depth.bids.is_empty() || depth.asks.is_empty() {
            return None;
        }
        let empty = (Price::from_f64(0.0), Qty::from_units(0));
        let (mut bids, mut asks) = ([empty; 3], [empty; 3]);
        for (level, (&price, &qty)) in bids.iter_mut().zip(depth.bids.iter().rev()) {
            *level = (price, qty);
        }
        for (level, (&price, &qty)) in asks.iter_mut().zip(depth.asks.iter()) {
            *level = (price, qty);
        }
        if bids[0].0 > asks[0].0 || bids[0].1.to_f64() <= 0.0 || asks[0].1.to_f64() <= 0.0 {
            return None;
        }
        Some(Self { time, bids, asks })
    }

    fn encode(self) -> [u8; SAMPLE_BYTES] {
        let mut bytes = [0; SAMPLE_BYTES];
        bytes[..8].copy_from_slice(&self.time.as_u64().to_le_bytes());
        for (slot, (price, qty)) in bytes[8..]
            .chunks_exact_mut(16)
            .zip(self.bids.into_iter().chain(self.asks))
        {
            slot[..8].copy_from_slice(&price.units.to_le_bytes());
            slot[8..].copy_from_slice(&qty.units_i64_saturating().to_le_bytes());
        }
        bytes
    }

    fn decode(bytes: &[u8]) -> Option<Self> {
        let time = UnixMs::new(u64::from_le_bytes(bytes.get(..8)?.try_into().ok()?));
        let empty = (Price { units: 0 }, Qty::from_units(0));
        let (mut bids, mut asks) = ([empty; 3], [empty; 3]);
        for (slot, level) in bytes[8..]
            .chunks_exact(16)
            .zip(bids.iter_mut().chain(&mut asks))
        {
            let units = i64::from_le_bytes(slot[..8].try_into().ok()?);
            let qty = i64::from_le_bytes(slot[8..].try_into().ok()?);
            *level = (Price { units }, Qty::from_units(qty.into()));
        }
        (time != UnixMs::ZERO
            && bids[0].0 <= asks[0].0
            && bids[0].1.to_f64() > 0.0
            && asks[0].1.to_f64() > 0.0)
            .then_some(Self { time, bids, asks })
    }
}

fn root() -> PathBuf {
    data::market_cache_path("replay_book")
}

fn market_path(root: &Path, ticker: TickerInfo) -> PathBuf {
    let unit = match exchange::unit::qty::volume_size_unit() {
        exchange::unit::qty::SizeUnit::Base => "base",
        exchange::unit::qty::SizeUnit::Quote => "quote",
    };
    let symbol = super::saved_book_symbol(&ticker);
    let name = format!("{:?}_{symbol}_{}", ticker.ticker.exchange, unit).replace(
        |c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-')),
        "_",
    );
    root.join(name)
}

pub(super) fn record(ticker: TickerInfo, worker: bool, time: UnixMs, depth: &Depth) -> bool {
    let Some(sample) = Sample::from_depth(time, depth) else {
        return false;
    };
    type Job = (TickerInfo, bool, Sample);
    static QUEUE: OnceLock<Option<mpsc::SyncSender<Job>>> = OnceLock::new();
    let queue = QUEUE.get_or_init(|| {
        let (sender, receiver) = mpsc::sync_channel::<Job>(128);
        std::thread::Builder::new()
            .name("vaynex-replay-book".into())
            .spawn(move || {
                let root = root();
                let mut last_prune = None;
                let mut buckets = HashMap::new();
                while let Ok((ticker, worker, sample)) = receiver.recv() {
                    let time = sample.time.as_u64();
                    let day = time / DAY_MS;
                    if last_prune.is_none_or(|previous| time >= previous + 3_600_000) {
                        prune(&root, day);
                        buckets.clear();
                        last_prune = Some(time);
                    }
                    let channel = if worker { "worker" } else { "chart" };
                    let path = market_path(&root, ticker).join(format!("{day}-{channel}.bin"));
                    let bucket = time / PERIOD_MS;
                    if buckets.get(&path).is_some_and(|&last| last >= bucket) {
                        continue;
                    }
                    if let Err(error) = append(&path, sample) {
                        log::warn!("Replay order book write failed: {error}");
                    } else {
                        buckets.insert(path, bucket);
                    }
                }
            })
            .ok()
            .map(|_| sender)
    });
    queue
        .as_ref()
        .is_some_and(|queue| queue.try_send((ticker, worker, sample)).is_ok())
}

fn append(path: &Path, sample: Sample) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut file = fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(path)?;
    let len = file.metadata()?.len();
    let incomplete = len % SAMPLE_BYTES as u64;
    if incomplete != 0 {
        file.set_len(len - incomplete)?;
    }
    file.seek(SeekFrom::End(0))?;
    file.write_all(&sample.encode())
}

fn dated_files(dir: &Path) -> impl Iterator<Item = (u64, PathBuf, u64)> + use<> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let (day, channel) = name.to_str()?.split_once('-')?;
            if !matches!(channel, "worker.bin" | "chart.bin") {
                return None;
            }
            let metadata = entry.metadata().ok()?;
            metadata
                .is_file()
                .then_some((day.parse().ok()?, entry.path(), metadata.len()))
        })
}

fn prune(root: &Path, today: u64) {
    let mut files: Vec<_> = fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .flat_map(|entry| dated_files(&entry.path()))
        .collect();
    files.sort_unstable();
    let mut size: u64 = files.iter().map(|file| file.2).sum();
    for (day, path, bytes) in files {
        if day < today
            && (day < today.saturating_sub(RETENTION_DAYS - 1) || size > SIZE_CAP)
            && fs::remove_file(path).is_ok()
        {
            size = size.saturating_sub(bytes);
        }
    }
}

pub(super) fn load(ticker: TickerInfo) -> Vec<Sample> {
    let today = exchange::clock::now_ms() / DAY_MS;
    load_market(&market_path(&root(), ticker), today)
}

pub(super) fn load_from_data_root(root: &Path, ticker: TickerInfo) -> Vec<Sample> {
    let today = exchange::clock::now_ms() / DAY_MS;
    load_market(&market_path(&root.join("replay_book"), ticker), today)
}

fn load_market(dir: &Path, today: u64) -> Vec<Sample> {
    let mut samples = Vec::new();
    for (day, path, size) in dated_files(dir) {
        if !(today.saturating_sub(RETENTION_DAYS - 1)..=today).contains(&day)
            || size > (DAY_MS / PERIOD_MS + 1024) * SAMPLE_BYTES as u64
        {
            continue;
        }
        if let Ok(bytes) = fs::read(path) {
            samples.extend(
                bytes
                    .chunks_exact(SAMPLE_BYTES)
                    .filter_map(Sample::decode)
                    .filter(|sample| sample.time.as_u64() / DAY_MS == day),
            );
        }
    }
    samples.sort_unstable_by_key(|sample| sample.time);
    samples.dedup_by_key(|sample| sample.time);
    samples
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(time: u64) -> Sample {
        let mut depth = Depth::default();
        for price in [98.0, 99.0, 100.0, 101.0] {
            depth
                .bids
                .insert(Price::from_f64(price), Qty::from_f64(1.0));
        }
        for price in [102.0, 103.0, 104.0, 105.0] {
            depth
                .asks
                .insert(Price::from_f64(price), Qty::from_f64(2.0));
        }
        Sample::from_depth(UnixMs::new(time), &depth).unwrap()
    }

    #[test]
    fn archived_book_keeps_real_top_levels_and_repairs_an_interrupted_append() {
        let folder =
            std::env::temp_dir().join(format!("vaynex-replay-book-{}", uuid::Uuid::new_v4()));
        let path = folder.join("99-chart.bin");
        let first = 99 * DAY_MS + 40_000;
        append(&path, snapshot(first)).unwrap();
        fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(&[1; 17])
            .unwrap();
        append(&path, snapshot(first + PERIOD_MS)).unwrap();
        append(&folder.join("92-chart.bin"), snapshot(92 * DAY_MS + 10_000)).unwrap();
        append(&folder.join("99-worker.bin"), snapshot(first)).unwrap();
        let rows = load_market(&folder, 99);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].time.as_u64(), first);
        assert_eq!(
            rows[0].bids.map(|(price, _)| price.to_f64()),
            [101.0, 100.0, 99.0]
        );
        assert_eq!(
            rows[0].asks.map(|(price, _)| price.to_f64()),
            [102.0, 103.0, 104.0]
        );
        assert_eq!(rows[1].time.as_u64(), first + PERIOD_MS);
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn archive_reloads_samples_from_both_sides_of_utc_midnight() {
        let folder =
            std::env::temp_dir().join(format!("vaynex-replay-book-{}", uuid::Uuid::new_v4()));
        let midnight = 100 * DAY_MS;
        let before = midnight - PERIOD_MS;
        let after = midnight + PERIOD_MS;
        append(&folder.join("99-worker.bin"), snapshot(before)).unwrap();
        append(&folder.join("100-chart.bin"), snapshot(after)).unwrap();
        let rows = load_market(&folder, 100);
        assert_eq!(
            rows.iter().map(|row| row.time.as_u64()).collect::<Vec<_>>(),
            [before, after]
        );
        fs::remove_dir_all(folder).unwrap();
    }
}
