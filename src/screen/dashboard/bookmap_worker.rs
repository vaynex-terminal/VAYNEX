use super::recorder::DepthRecorder;
use data::chart::Basis;
use exchange::TickerInfo;
use exchange::adapter::{AdapterHandles, Event, StreamConfig, Venue};
use exchange::proxy::Proxy;
use exchange::unit::{PriceStep, qty::SizeUnit};
use iced::futures::StreamExt;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{
    Mutex, OnceLock,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::{Duration, UNIX_EPOCH};

const WORKER_ARG: &str = "--bookmap-recorder";
const STOP_ARG: &str = "--stop-bookmap-recorder";
const CONTROL: &str = "active.json";
const POLL: Duration = Duration::from_secs(2);
const AUTO_WARM_MARKET_LIMIT: usize = 3;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Control {
    generation: u128,
    #[serde(default)]
    owner_pid: u32,
    size_unit: SizeUnit,
    proxy: Option<Proxy>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct Profile {
    ticker: TickerInfo,
    basis: Basis,
    step_units: i64,
    #[serde(default)]
    automatic: bool,
}

impl Profile {
    fn same_stream(self, other: Self) -> bool {
        self.ticker == other.ticker
            && self.basis == other.basis
            && self.step_units == other.step_units
    }
}

static GUI_CONTROL: OnceLock<Control> = OnceLock::new();
static CHILD: Mutex<Option<Child>> = Mutex::new(None);
static CLOSING: AtomicBool = AtomicBool::new(false);

enum Launch {
    Restore,
    Register { profile: Profile, prewarm: bool },
}

fn enqueue_launch(request: Launch) {
    static QUEUE: OnceLock<Option<mpsc::Sender<Launch>>> = OnceLock::new();
    let queue = QUEUE.get_or_init(|| {
        let (send, receive) = mpsc::channel();
        std::thread::Builder::new()
            .name("vaynex-bookmap-launch".into())
            .spawn(move || {
                while let Ok(request) = receive.recv() {
                    if CLOSING.load(Ordering::Acquire) {
                        break;
                    }
                    let result = match request {
                        Launch::Restore if !profiles(&root()).is_empty() => start(),
                        Launch::Restore => Ok(()),
                        Launch::Register { profile, prewarm } => register_profile(profile, prewarm),
                    };
                    report(result);
                }
            })
            .map(|_| send)
            .map_err(|err| {
                log::warn!("Bookmap recorder launcher: {err}");
            })
            .ok()
    });
    if let Some(queue) = queue {
        let _ = queue.send(request);
    }
}

fn root() -> PathBuf {
    data::data_path(Some("bookmap-recorder"))
}

pub(super) fn history_folder(size_unit: SizeUnit) -> PathBuf {
    data::market_cache_path(match size_unit {
        SizeUnit::Base => "bookmap-recorder/base",
        SizeUnit::Quote => "bookmap-recorder/quote",
    })
}

fn read<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

fn write(path: &Path, value: &impl Serialize) -> io::Result<()> {
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    fs::write(&tmp, serde_json::to_vec(value)?)?;
    fs::rename(tmp, path)
}

fn generation(exe: &Path) -> io::Result<u128> {
    let meta = exe.metadata()?;
    let time = meta
        .modified()?
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    Ok((time.as_millis() << 32) | u128::from(meta.len()))
}

pub(crate) fn initialize(proxy: Option<&Proxy>, size_unit: SizeUnit) {
    let Ok(generation) = std::env::current_exe().and_then(|exe| generation(&exe)) else {
        return;
    };
    let control = Control {
        generation,
        owner_pid: std::process::id(),
        size_unit,
        proxy: proxy.cloned().map(Proxy::without_auth),
    };
    if GUI_CONTROL.set(control).is_ok() {
        enqueue_launch(Launch::Restore);
    }
}

pub(super) fn register(ticker: TickerInfo, basis: Basis, step: PriceStep) {
    queue_profile(ticker, basis, step, false);
}

pub(super) fn prewarm(ticker: TickerInfo, basis: Basis, step: PriceStep) {
    queue_profile(ticker, basis, step, true);
}

fn queue_profile(ticker: TickerInfo, basis: Basis, step: PriceStep, prewarm: bool) {
    let Basis::Time(interval) = basis else { return };
    if !ticker.exchange().supports_heatmap_timeframe(interval) || GUI_CONTROL.get().is_none() {
        return;
    }
    enqueue_launch(Launch::Register {
        profile: Profile {
            ticker,
            basis,
            step_units: step.units,
            automatic: prewarm,
        },
        prewarm,
    });
}

fn register_profile(profile: Profile, prewarm: bool) -> io::Result<()> {
    if store_profile(&root(), profile, prewarm)? || !prewarm {
        start()?;
    }
    Ok(())
}

fn store_profile(root: &Path, profile: Profile, prewarm: bool) -> io::Result<bool> {
    let dir = root.join("markets");
    let name = format!(
        "{:?}_{}.json",
        profile.ticker.exchange(),
        profile.ticker.ticker
    )
    .replace(
        |c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')),
        "_",
    );
    let path = dir.join(name);
    let saved = read::<Profile>(&path);
    // Profiles without the new field were already registered before rotation was introduced.
    if prewarm && saved.is_some_and(|old| !old.automatic) {
        return Ok(false);
    }
    fs::create_dir_all(dir)?;
    if saved == Some(profile) {
        if prewarm {
            OpenOptions::new()
                .write(true)
                .open(&path)?
                .set_modified(std::time::SystemTime::now())?;
        }
        return Ok(false);
    }
    write(&path, &profile)?;
    if prewarm {
        let mut automatic = Vec::new();
        let mut pinned = 0;
        for (entry, saved) in profiles(root) {
            if saved.automatic {
                if entry != path {
                    let touched = entry
                        .metadata()
                        .and_then(|meta| meta.modified())
                        .unwrap_or(UNIX_EPOCH);
                    automatic.push((touched, entry));
                }
            } else {
                pinned += 1;
            }
        }
        automatic.sort_unstable();
        // Retain one recent automatic market even if the user has pinned all normal slots.
        let other_slots = AUTO_WARM_MARKET_LIMIT
            .saturating_sub(pinned)
            .saturating_sub(1);
        let retire = automatic.len().saturating_sub(other_slots);
        for (_, entry) in automatic.into_iter().take(retire) {
            fs::remove_file(entry)?;
        }
        log::info!("Bookmap preparing history for {}", profile.ticker.ticker);
    }
    Ok(true)
}

fn report(result: io::Result<()>) {
    if let Err(error) = result {
        log::warn!("Bookmap recorder: {error}");
    }
}

fn profiles(root: &Path) -> BTreeMap<PathBuf, Profile> {
    let Ok(entries) = fs::read_dir(root.join("markets")) else {
        return BTreeMap::new();
    };
    entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let path = entry.path();
            (path.extension()?.to_str()? == "json")
                .then(|| read::<Profile>(&path))
                .flatten()
                .map(|profile| (path, profile))
        })
        .collect()
}

fn lock(root: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join("worker.lock"))
}

fn start() -> io::Result<()> {
    let Some(control) = GUI_CONTROL.get() else {
        return Ok(());
    };
    {
        let mut child = CHILD
            .lock()
            .map_err(|_| io::Error::other("worker state lock poisoned"))?;
        if let Some(running) = child.as_mut()
            && running.try_wait()?.is_none()
        {
            return Ok(());
        }
    }
    let started = std::time::Instant::now();
    let root = root();
    fs::create_dir_all(&root)?;
    let control_path = root.join(CONTROL);
    let changed = read::<Control>(&control_path).as_ref() != Some(control);
    let lock = lock(&root)?;
    if !changed && lock.try_lock().is_err() {
        return Ok(());
    }

    // A separate executable leaves the installed vaynex.exe available for a normal update.
    let bin = data::data_path(Some("bookmap-worker-bin"));
    fs::create_dir_all(&bin)?;
    let current = std::env::current_exe()?;
    let worker = bin.join(format!("vaynex-bookmap-{:x}.exe", control.generation));
    if !worker.exists() {
        let tmp = worker.with_extension(format!("{}.tmp", std::process::id()));
        fs::copy(current, &tmp)?;
        fs::rename(tmp, &worker)?;
    }
    if changed {
        write(&control_path, control)?;
    }
    remove_old_workers(&bin, &worker);
    // where versions of early December 2026 kept them
    remove_old_workers(&data::market_cache_path("bookmap-recorder/bin"), &worker);
    drop(lock);

    let mut command = Command::new(worker);
    command
        .arg(WORKER_ARG)
        .arg(control.generation.to_string())
        .env("VAYNEX_WORKER_CACHE_ROOT", data::market_cache_root());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = CHILD
        .lock()
        .map_err(|_| io::Error::other("worker state lock poisoned"))?;
    if !CLOSING.load(Ordering::Acquire) {
        *child = Some(command.stdin(Stdio::piped()).spawn()?);
        if std::env::var_os("VAYNEX_PROFILE_CHARTS").is_some() {
            log::info!(
                "perf: Bookmap recorder launched in {} ms on its worker thread",
                started.elapsed().as_millis()
            );
        }
    }
    Ok(())
}

/// Every version leaves its own copy of the program here (60 MB each): only `keep` is needed.
/// One that still runs cannot be deleted; it goes at a later start.
fn remove_old_workers(bin: &Path, keep: &Path) {
    let Ok(entries) = fs::read_dir(bin) else {
        return;
    };
    let (mut removed, mut bytes) = (0_u32, 0_u64);
    for entry in entries.flatten() {
        let path = entry.path();
        let ours = path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| {
                name.starts_with("vaynex-bookmap-")
                    && (name.ends_with(".exe") || name.ends_with(".tmp"))
            });
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if ours && path != keep && meta.is_file() && fs::remove_file(&path).is_ok() {
            removed += 1;
            bytes += meta.len();
        }
    }
    if removed > 0 {
        log::info!(
            "Bookmap recorder: {removed} old program copies removed ({} MB)",
            bytes >> 20
        );
    }
}

pub(crate) fn handle_cli() -> bool {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some(WORKER_ARG) => {
            let root = root();
            if let Some(generation) = args.next().and_then(|arg| arg.parse::<u128>().ok())
                && let Err(error) = run(&root, generation)
            {
                let _ = fs::write(root.join("last-error.txt"), error.to_string());
            }
            true
        }
        Some(STOP_ARG) => {
            let _ = fs::remove_file(root().join(CONTROL));
            true
        }
        _ => false,
    }
}

/// Closing the pipe also stops the recorder if the GUI crashes or is terminated.
pub(crate) fn shutdown() {
    CLOSING.store(true, Ordering::Release);
    if let Ok(mut child) = CHILD.lock()
        && let Some(mut child) = child.take()
    {
        drop(child.stdin.take());
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while matches!(child.try_wait(), Ok(None)) && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(25));
        }
        if matches!(child.try_wait(), Ok(None)) {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn run(root: &Path, generation: u128) -> io::Result<()> {
    let (owner_closed, owner_pipe) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let _ = io::copy(&mut io::stdin().lock(), &mut io::sink());
        let _ = owner_closed.send(());
    });
    let mut owner_pipe = owner_pipe;
    let lock = lock(root)?;
    let control_path = root.join(CONTROL);
    let mut wait = 0;
    let control = loop {
        let Some(control) = read::<Control>(&control_path) else {
            return Ok(());
        };
        if control.generation != generation {
            return Ok(());
        }
        if lock.try_lock().is_ok() {
            break control;
        }
        if wait == 12 {
            return Ok(());
        }
        wait += 1;
        std::thread::sleep(Duration::from_millis(250));
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let _ = fs::remove_file(root.join("last-error.txt"));
    exchange::adapter::set_data_dir(data::market_cache_root());
    exchange::unit::qty::set_preferred_currency(control.size_unit);

    runtime.block_on(async {
        let client = exchange::adapter::proxy::try_apply_proxy(
            reqwest::Client::builder().timeout(Duration::from_secs(20)),
            control.proxy.as_ref(),
        )
        .build()
        .map_err(io::Error::other)?;
        let handles = AdapterHandles::spawn_venues(
            &client,
            [
                Venue::Binance,
                Venue::Bybit,
                Venue::Hyperliquid,
                Venue::Okex,
                Venue::Mexc,
            ],
            control.proxy.as_ref(),
        );
        type Recording = (
            Profile,
            tokio::sync::watch::Sender<bool>,
            tokio::task::JoinHandle<()>,
        );
        let mut active: BTreeMap<PathBuf, Recording> = BTreeMap::new();
        while matches!(
            owner_pipe.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        ) && read::<Control>(&control_path).as_ref() == Some(&control)
        {
            let wanted = profiles(root);
            let retired: Vec<_> = active
                .iter()
                .filter_map(|(path, (profile, _, job))| {
                    (job.is_finished()
                        || wanted
                            .get(path)
                            .is_none_or(|next| !profile.same_stream(*next)))
                    .then(|| path.clone())
                })
                .collect();
            for path in retired {
                if let Some((_, stop, job)) = active.remove(&path) {
                    let _ = stop.send(true);
                    let _ = job.await;
                }
            }
            for (index, (path, profile)) in wanted.into_iter().enumerate() {
                if active.contains_key(&path) {
                    continue;
                }
                if exchange::adapter::convert::is_convert(&profile.ticker.ticker) {
                    exchange::adapter::convert::start();
                }
                let handles = handles.clone();
                let (stop, mut stopping) = tokio::sync::watch::channel(false);
                let job = tokio::spawn(async move {
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_millis(index as u64 * 250)) => {},
                        _ = stopping.changed() => return,
                    }
                    watch(handles, profile, &mut stopping).await;
                    if !*stopping.borrow() {
                        tokio::select! {
                            _ = tokio::time::sleep(Duration::from_secs(5)) => {},
                            _ = stopping.changed() => {},
                        }
                    }
                });
                active.insert(path, (profile, stop, job));
            }
            tokio::select! {
                _ = tokio::time::sleep(POLL) => {},
                _ = &mut owner_pipe => break,
            }
        }
        for (_, stop, _) in active.values() {
            let _ = stop.send(true);
        }
        for (_, _, job) in active.into_values() {
            let _ = job.await;
        }
        Ok(())
    })
}

async fn watch(
    handles: AdapterHandles,
    profile: Profile,
    stopping: &mut tokio::sync::watch::Receiver<bool>,
) {
    let ticker = profile.ticker;
    let step = PriceStep {
        units: profile.step_units,
    };
    let Some(mut recorder) = DepthRecorder::for_worker(ticker, profile.basis, step) else {
        return;
    };
    let Some(depth_config) = recorder.depth_config() else {
        return;
    };
    let trades_config = StreamConfig::new(
        vec![ticker],
        ticker.exchange(),
        None,
        exchange::PushFrequency::ServerDefault,
    );
    let mut depth = handles.depth_stream(&depth_config);
    let mut trades = handles.trade_stream(&trades_config);
    // the other exchanges' books, recorded laid over the market's own
    let mut books = recorder
        .venue_base()
        .map(exchange::adapter::venue_books::stream);
    let mut depth_open = true;
    let mut trades_open = true;
    let is_cfd = exchange::adapter::convert::is_convert(&ticker.ticker);
    let can_record =
        |time| !is_cfd || exchange::adapter::convert::reference_live_for(&ticker.ticker, time);
    while depth_open || trades_open {
        tokio::select! {
            biased;
            _ = stopping.changed() => break,
            event = depth.next(), if depth_open => match event {
                Some(Event::DepthReceived(_, time, depth)) => recorder.record_depth(&depth, time),
                None => depth_open = false,
                _ => {}
            },
            event = trades.next(), if trades_open => match event {
                Some(Event::TradesReceived(_, time, trades)) if can_record(time) => {
                    recorder.record_trades(&trades)
                }
                None => trades_open = false,
                _ => {}
            },
            book = async { books.as_mut().expect("checked").next().await }, if books.is_some() => match book {
                Some(book) => recorder.record_venue_book(&book),
                None => books = None,
            }
        };
        // Any finished feed is recreated through the same supervisor.
        if !depth_open || !trades_open {
            break;
        }
    }
    recorder.flush_for_worker();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_copy_in_use_stays() {
        let bin = std::env::temp_dir().join(format!("vaynex-workers-{}", std::process::id()));
        fs::create_dir_all(&bin).unwrap();
        let keep = bin.join("vaynex-bookmap-3.exe");
        for name in [
            "vaynex-bookmap-1.exe",
            "vaynex-bookmap-2.77.tmp",
            "vaynex-bookmap-3.exe",
            "notes.txt",
        ] {
            fs::write(bin.join(name), b"x").unwrap();
        }
        remove_old_workers(&bin, &keep);
        let mut left: Vec<_> = fs::read_dir(&bin)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left, ["notes.txt", "vaynex-bookmap-3.exe"]);
        fs::remove_dir_all(bin).unwrap();
    }

    #[test]
    fn profile_preserves_market_and_bookmap_resolution() {
        let ticker = TickerInfo::new(
            exchange::Ticker::new("BTCUSDT", exchange::adapter::Exchange::BinanceLinear),
            0.1,
            0.001,
            None,
        );
        let profile = Profile {
            ticker,
            basis: Basis::Time(exchange::Timeframe::MS1000),
            step_units: 50_000_000_000,
            automatic: false,
        };
        assert_eq!(
            serde_json::from_slice::<Profile>(&serde_json::to_vec(&profile).unwrap()).unwrap(),
            profile
        );
    }

    #[test]
    fn prewarming_is_bounded_and_keeps_an_explicit_bookmap_resolution() {
        let root = std::env::temp_dir().join(format!("vaynex-bookmap-{}", uuid::Uuid::new_v4()));
        let profile = |symbol, step_units, automatic| Profile {
            ticker: TickerInfo::new(
                exchange::Ticker::new(symbol, exchange::adapter::Exchange::BinanceLinear),
                0.1,
                0.001,
                None,
            ),
            basis: Basis::Time(exchange::Timeframe::MS1000),
            step_units,
            automatic,
        };
        assert!(store_profile(&root, profile("BTCUSDT", 50_000_000_000, false), false).unwrap());
        assert!(!store_profile(&root, profile("BTCUSDT", 5_000_000_000, true), true).unwrap());
        assert!(store_profile(&root, profile("ETHUSDT", 5_000_000_000, true), true).unwrap());
        let first = profiles(&root)
            .into_iter()
            .find(|(_, p)| p.automatic)
            .unwrap()
            .0;
        OpenOptions::new()
            .write(true)
            .open(first)
            .unwrap()
            .set_modified(UNIX_EPOCH + Duration::from_secs(1_000_000_000))
            .unwrap();
        assert!(store_profile(&root, profile("SOLUSDT", 5_000_000_000, true), true).unwrap());
        assert!(store_profile(&root, profile("XRPUSDT", 5_000_000_000, true), true).unwrap());
        assert_eq!(profiles(&root).len(), AUTO_WARM_MARKET_LIMIT);
        assert!(
            !profiles(&root)
                .values()
                .any(|p| *p == profile("ETHUSDT", 5_000_000_000, true))
        );
        assert!(store_profile(&root, profile("XRPUSDT", 5_000_000_000, false), false).unwrap());
        assert!(
            profiles(&root)
                .values()
                .any(|p| *p == profile("BTCUSDT", 50_000_000_000, false))
        );
        fs::remove_dir_all(root).unwrap();
    }
}
