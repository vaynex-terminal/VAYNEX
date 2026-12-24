pub mod aggr;
pub mod audio;
pub mod background;
pub mod calendar;
pub mod chart;
pub mod config;
pub mod layout;
pub mod log;
pub mod market_hours;
pub mod metadata;
pub mod panel;
pub mod stream;
pub mod tickers_table;
pub mod util;

use std::io::Write;
use std::path::PathBuf;

pub use audio::AudioStream;
pub use chart::kline::indicators::{
    IndicatorCatalogPaths, initialize_indicator_catalog, initialize_indicator_catalog_with_paths,
};
pub use config::ScaleFactor;
pub use config::network::{Network, TradeFetchMode};
pub use config::sidebar::{self, Sidebar};
pub use config::state::{BootSettings, Layouts, State};
pub use config::theme::Theme;
pub use config::timezone::UserTimezone;

#[doc(hidden)]
pub use ::exchange;
use ::log::{error, info, warn};
#[doc(hidden)]
pub use ::serde;
pub use layout::{Dashboard, Layout, Pane};
pub use metadata::{MarketMetadata, MetadataSource};

use crate::layout::pane::VisualConfig;

pub const SAVED_STATE_PATH: &str = "saved-state.json";

#[derive(Debug, Clone)]
pub enum PaneSettingsSnapshot {
    Heatmap(chart::heatmap::SettingsSnapshot),
    Kline(chart::kline::SettingsSnapshot),
    TimeAndSales(Option<panel::timesales::Config>),
    Ladder(Option<panel::ladder::Config>),
}

impl PaneSettingsSnapshot {
    pub fn visual_config(&self) -> Option<VisualConfig> {
        match self {
            Self::Heatmap(snapshot) => snapshot.config.map(VisualConfig::Heatmap),
            Self::TimeAndSales(config) => config.map(VisualConfig::TimeAndSales),
            Self::Ladder(config) => config.map(VisualConfig::Ladder),
            Self::Kline(_) => None,
        }
    }
}

#[derive(Debug, Clone)]
pub enum PaneSettingsTransfer {
    Visual(Option<VisualConfig>),
    Kline,
}

#[derive(thiserror::Error, Debug, Clone)]
pub enum InternalError {
    #[error("Fetch error: {0}")]
    Fetch(String),
    #[error("Layout error: {0}")]
    Layout(String),
}

/// Replace a file only after its complete replacement has been written.
pub fn write_atomic(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!(
        "{}.{}.tmp",
        std::process::id(),
        SEQUENCE.fetch_add(1, Ordering::Relaxed)
    ));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)?;
    let result = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    let result = result.and_then(|()| std::fs::rename(&tmp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(tmp);
    }
    result
}

pub fn write_json_to_file(json: &str, file_name: &str) -> std::io::Result<()> {
    save_state_document(&data_path(Some(file_name)), json.as_bytes())
}

fn save_state_document(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    static WRITE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = WRITE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let backup = path.with_extension("previous.json");
    let previous = std::fs::read(path)
        .ok()
        .filter(|previous| serde_json::from_slice::<State>(previous).is_ok());
    if let Some(previous) = previous.as_deref().filter(|previous| *previous != bytes) {
        write_atomic(&backup, previous)?;
    } else if !backup.exists() {
        write_atomic(&backup, previous.as_deref().unwrap_or(bytes))?;
    }
    write_atomic(path, bytes)
}

pub fn read_from_file(file_name: &str) -> Result<State, Box<dyn std::error::Error>> {
    read_state_document(&data_path(Some(file_name)))
}

fn read_state_document(path: &std::path::Path) -> Result<State, Box<dyn std::error::Error>> {
    let read = |path: &std::path::Path| -> Result<State, Box<dyn std::error::Error>> {
        Ok(serde_json::from_slice(&std::fs::read(path)?)?)
    };
    match read(path) {
        Ok(state) => Ok(state),
        Err(error) => {
            let backup = path.with_extension("previous.json");
            if let Ok(state) = read(&backup) {
                warn!("Recovered workspace from '{}': {error}", backup.display());
                Ok(state)
            } else {
                Err(error)
            }
        }
    }
}

#[cfg(test)]
mod recovery_tests {
    use super::*;

    #[test]
    fn corrupt_workspace_recovers_the_last_valid_predecessor() {
        let path = std::env::temp_dir().join(format!("vaynex-state-{}.json", uuid::Uuid::new_v4()));
        let mut state = State {
            cache_market_metadata: true,
            ..State::default()
        };
        save_state_document(&path, &serde_json::to_vec(&state).unwrap()).unwrap();
        state.cache_market_metadata = false;
        save_state_document(&path, &serde_json::to_vec(&state).unwrap()).unwrap();
        assert!(!read_state_document(&path).unwrap().cache_market_metadata);
        std::fs::write(&path, b"{").unwrap();
        assert!(read_state_document(&path).unwrap().cache_market_metadata);
        save_state_document(&path, &serde_json::to_vec(&state).unwrap()).unwrap();
        assert!(!read_state_document(&path).unwrap().cache_market_metadata);
        std::fs::remove_file(path.with_extension("previous.json")).unwrap();
        std::fs::remove_file(path).unwrap();
    }
}

pub fn open_data_folder() -> Result<(), InternalError> {
    let pathbuf = data_path(None);

    if pathbuf.exists() {
        if let Err(err) = open::that(&pathbuf) {
            Err(InternalError::Layout(format!(
                "Failed to open data folder: {:?}, error: {}",
                pathbuf, err
            )))
        } else {
            info!("Opened data folder: {:?}", pathbuf);
            Ok(())
        }
    } else {
        Err(InternalError::Layout(format!(
            "Data folder does not exist: {:?}",
            pathbuf
        )))
    }
}

pub fn open_url(url: &str) -> Result<(), InternalError> {
    if let Err(err) = open::that(url) {
        Err(InternalError::Layout(format!(
            "Failed to open URL '{}': {}",
            url, err
        )))
    } else {
        info!("Opened URL: {url}");
        Ok(())
    }
}

pub fn data_path(path_name: Option<&str>) -> PathBuf {
    if let Ok(path) = std::env::var("VAYNEX_DATA_PATH") {
        let root = PathBuf::from(path);
        match path_name {
            Some(name) => root.join(name),
            None => root,
        }
    } else {
        let data_dir = dirs_next::data_dir().unwrap_or_else(|| PathBuf::from("."));
        if let Some(path_name) = path_name {
            data_dir.join("vaynex").join(path_name)
        } else {
            data_dir.join("vaynex")
        }
    }
}

// The installer creates this directory next to the executable. The profile is
// still used for settings and for explicit QA/portable data-root overrides.
pub fn market_cache_root() -> PathBuf {
    static ROOT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    ROOT.get_or_init(|| {
        let profile = data_path(None);
        if std::env::var_os("VAYNEX_DATA_PATH").is_some() {
            return profile;
        }
        let candidate = std::env::var_os("VAYNEX_WORKER_CACHE_ROOT")
            .map(PathBuf::from)
            .or_else(|| Some(std::env::current_exe().ok()?.parent()?.join("cache")));
        let Some(cache) = candidate.filter(|path| path.is_absolute() && path.is_dir()) else {
            return profile;
        };
        if let Err(error) = seed_market_cache(&profile, &cache) {
            warn!("Could not initialize install-local market cache at {cache:?}: {error}");
            return profile;
        }
        cache
    })
    .clone()
}

pub fn market_cache_path(relative: &str) -> PathBuf {
    market_cache_root().join(relative)
}

fn seed_market_cache(profile: &std::path::Path, cache: &std::path::Path) -> std::io::Result<()> {
    use std::fs;
    fn copy_tree(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
        fs::create_dir(to)?;
        for item in fs::read_dir(from)? {
            let item = item?;
            let kind = item.file_type()?;
            let output = to.join(item.file_name());
            if kind.is_dir() {
                copy_tree(&item.path(), &output)?;
            } else if kind.is_file() {
                fs::copy(item.path(), output)?;
            }
        }
        Ok(())
    }
    // Test actual access, including Program Files ACLs, before selecting this root.
    let stage = cache.join(format!(".cache-init-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&stage)?;
    let result = (|| {
        for relative in [
            "kline_cache",
            "footprint_record",
            "market_data",
            "dom_record",
            "heatmap",
            "liquidations",
            "replay_book",
            "bookmap-recorder/base",
            "bookmap-recorder/quote",
        ] {
            let source = profile.join(relative);
            let target = cache.join(relative);
            if target.exists() || !source.is_dir() {
                continue;
            }
            let staged = stage.join(relative);
            fs::create_dir_all(staged.parent().expect("staged path has parent"))?;
            copy_tree(&source, &staged)?;
            fs::create_dir_all(target.parent().expect("cache path has parent"))?;
            if let Err(error) = fs::rename(&staged, &target)
                && !target.is_dir()
            {
                return Err(error);
            }
        }
        Ok(())
    })();
    let cleanup = fs::remove_dir_all(&stage);
    result.and(cleanup)
}

#[test]
fn installer_cache_seeds_legacy_market_data_without_overwriting_newer_files() {
    let root = std::env::temp_dir().join(format!(
        "vaynex-install-cache-test-{}",
        uuid::Uuid::new_v4()
    ));
    let profile = root.join("old profile");
    let cache = root.join("new install").join("cache");
    let old_bars = profile.join("kline_cache");
    let old_book = profile.join("bookmap-recorder/quote");
    std::fs::create_dir_all(&old_bars).unwrap();
    std::fs::create_dir_all(&old_book).unwrap();
    std::fs::create_dir_all(&cache).unwrap();
    std::fs::write(old_bars.join("bars.bin"), b"old bars").unwrap();
    std::fs::write(old_book.join("snapshot.bin"), b"book").unwrap();
    std::fs::write(profile.join("saved-state.json"), b"layout").unwrap();

    seed_market_cache(&profile, &cache).unwrap();
    assert_eq!(
        std::fs::read(cache.join("kline_cache/bars.bin")).unwrap(),
        b"old bars"
    );
    assert_eq!(
        std::fs::read(cache.join("bookmap-recorder/quote/snapshot.bin")).unwrap(),
        b"book"
    );
    assert!(!cache.join("saved-state.json").exists());
    std::fs::write(cache.join("kline_cache/bars.bin"), b"new bars").unwrap();
    seed_market_cache(&profile, &cache).unwrap();
    assert_eq!(
        std::fs::read(cache.join("kline_cache/bars.bin")).unwrap(),
        b"new bars"
    );
    assert_eq!(
        std::fs::read(old_bars.join("bars.bin")).unwrap(),
        b"old bars"
    );
    std::fs::remove_dir_all(root).unwrap();
}
fn cleanup_directory(data_path: &PathBuf) -> usize {
    if !data_path.exists() {
        warn!("Data path {:?} does not exist, skipping cleanup", data_path);
        return 0;
    }

    let re =
        regex::Regex::new(r".*-(\d{4}-\d{2}-\d{2})\.zip$").expect("Cleanup regex pattern is valid");
    let today = chrono::Local::now().date_naive();
    let mut deleted_files = Vec::new();

    let entries = match std::fs::read_dir(data_path) {
        Ok(entries) => entries,
        Err(e) => {
            error!("Failed to read data directory {:?}: {}", data_path, e);
            return 0;
        }
    };

    for entry in entries.filter_map(Result::ok) {
        let symbol_dir = match std::fs::read_dir(entry.path()) {
            Ok(dir) => dir,
            Err(e) => {
                error!("Failed to read symbol directory {:?}: {}", entry.path(), e);
                continue;
            }
        };

        for file in symbol_dir.filter_map(Result::ok) {
            let path = file.path();
            let Some(filename) = path.to_str() else {
                continue;
            };

            if let Some(cap) = re.captures(filename)
                && let Ok(file_date) = chrono::NaiveDate::parse_from_str(&cap[1], "%Y-%m-%d")
            {
                let days_old = today.signed_duration_since(file_date).num_days();
                if days_old > 4 {
                    if let Err(e) = std::fs::remove_file(&path) {
                        error!("Failed to remove old file {}: {}", filename, e);
                    } else {
                        deleted_files.push(filename.to_string());
                        info!("Removed old file: {}", filename);
                    }
                }
            }
        }
    }

    deleted_files.len()
}

pub fn load_boot_settings() -> BootSettings {
    read_from_file(SAVED_STATE_PATH)
        .map(|state| state.boot)
        .unwrap_or_default()
}

pub fn cleanup_old_market_data() -> usize {
    let paths = ["um", "cm"].map(|market_type| {
        market_cache_path(&format!(
            "market_data/binance/data/futures/{market_type}/daily/aggTrades"
        ))
    });

    let total_deleted: usize = paths.iter().map(cleanup_directory).sum();

    info!("File cleanup completed. Deleted {} files", total_deleted);
    total_deleted
}

/// Higher-time-frame bar store shared with the indicator engine (`htf.value`).
pub use indicator_engine::htf;
/// Outside series (US dollar, yields, CFTC positions ...) shared with the engine (`feed.value`).
pub use indicator_engine::feed;

/// Key of an instrument's bars in [`htf`]: stable for a ticker within one run.
pub fn htf_key(ticker_info: &exchange::TickerInfo) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    format!("{:?}", ticker_info.ticker).hash(&mut hasher);
    hasher.finish().max(1)
}

/// 1 = gold (XAU / PAXG / XAUT / GOLD), 2 = bitcoin, 0 = other (InstrumentContext::asset).
pub fn asset_code(ticker_info: &exchange::TickerInfo) -> u8 {
    let symbol = ticker_info
        .ticker
        .display_symbol_and_type()
        .0
        .to_ascii_uppercase();
    let symbol = symbol.rsplit(':').next().unwrap_or(&symbol);
    if ["XAU", "PAXG", "GOLD"]
        .iter()
        .any(|g| symbol.starts_with(g))
    {
        1
    } else if symbol.starts_with("BTC") || symbol.starts_with("XBT") {
        2
    } else {
        0
    }
}
