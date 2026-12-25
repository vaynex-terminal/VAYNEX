//! Keep periodic copies of the worker's rolling archive using filesystem links.
//! Atomic replacement of the rolling file leaves completed links immutable.
use exchange::UnixMs;
use std::{
    fs,
    path::{Path, PathBuf},
};

pub(super) const CHECKPOINT_MS: u64 = 12 * 60_000;
const RETAIN_MS: u64 = 24 * 60 * 60_000;
const DISK_BYTES: u64 = 384 * 1024 * 1024;
const OPEN_BYTES: u64 = 96 * 1024 * 1024;

pub(super) fn near(rolling: &Path, at: UnixMs) -> Vec<PathBuf> {
    let bucket = at.as_u64() / CHECKPOINT_MS;
    let mut candidates: Vec<_> = files(&rolling.with_extension("history"))
        .into_iter()
        .filter(|(key, _, size)| key.abs_diff(bucket) <= 1 && *size <= OPEN_BYTES)
        .collect();
    candidates.sort_by_key(|(key, _, _)| (u8::from(*key < bucket), key.abs_diff(bucket)));
    candidates
        .into_iter()
        .take(2)
        .map(|(_, path, _)| path)
        .collect()
}

fn files(dir: &Path) -> Vec<(u64, PathBuf, u64)> {
    let mut files: Vec<_> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let bucket = path.file_stem()?.to_str()?.parse::<u64>().ok()?;
            let meta = entry.metadata().ok()?;
            (meta.is_file() && path.extension()?.to_str()? == "bin").then_some((
                bucket,
                path,
                meta.len(),
            ))
        })
        .collect();
    files.sort_unstable_by_key(|(bucket, ..)| std::cmp::Reverse(*bucket));
    files
}

pub(super) fn record(rolling: &Path, snapshot: UnixMs) {
    let dir = rolling.with_extension("history");
    let bucket = snapshot.as_u64() / CHECKPOINT_MS;
    let target = dir.join(format!("{bucket}.bin"));
    if target.is_file() || fs::create_dir_all(&dir).is_err() {
        return;
    }
    if let Err(error) = fs::hard_link(rolling, target) {
        log::warn!("Bookmap could not keep a depth checkpoint: {error}");
        return;
    }
    let mut kept: u64 = 0;
    for (time, path, size) in files(&dir) {
        if bucket.saturating_sub(time).saturating_mul(CHECKPOINT_MS) >= RETAIN_MS
            || kept.saturating_add(size) > DISK_BYTES
        {
            let _ = fs::remove_file(path);
        } else {
            kept += size;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotation_keeps_an_immutable_checkpoint() {
        let dir = std::env::temp_dir().join(format!("vaynex-depth-{}", uuid::Uuid::new_v4()));
        let rolling = dir.join("market.bin");
        data::write_atomic(&rolling, b"first").unwrap();
        record(&rolling, UnixMs::new(CHECKPOINT_MS));
        data::write_atomic(&rolling, b"second").unwrap();
        record(&rolling, UnixMs::new(CHECKPOINT_MS + 1000));
        let first = recent(&rolling).next().unwrap();
        assert_eq!(fs::read(first).unwrap(), b"first");
        record(&rolling, UnixMs::new(2 * CHECKPOINT_MS));
        let samples: Vec<_> = recent(&rolling)
            .map(|path| fs::read(path).unwrap())
            .collect();
        assert_eq!(samples, [b"second".to_vec(), b"first".to_vec()]);
        fs::remove_dir_all(dir).unwrap();
    }
}

pub(super) fn recent(rolling: &Path) -> impl Iterator<Item = PathBuf> {
    let mut budget = OPEN_BYTES;
    files(&rolling.with_extension("history"))
        .into_iter()
        .take(4)
        .map_while(move |(_, path, size)| {
            budget = budget.checked_sub(size)?;
            Some(path)
        })
}
