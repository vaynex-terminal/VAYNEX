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
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, UNIX_EPOCH};

const WORKER_ARG: &str = "--bookmap-recorder";
const STOP_ARG: &str = "--stop-bookmap-recorder";
const CONTROL: &str = "active.json";
const POLL: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Control {
    generation: u128,
    size_unit: SizeUnit,
    proxy: Option<Proxy>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct Profile {
    ticker: TickerInfo,
    basis: Basis,
    step_units: i64,
}

static GUI_CONTROL: OnceLock<Control> = OnceLock::new();

fn root() -> PathBuf {
    data::data_path(Some("bookmap-recorder"))
}

pub(super) fn history_folder(size_unit: SizeUnit) -> PathBuf {
    root().join(match size_unit {
        SizeUnit::Base => "base",
        SizeUnit::Quote => "quote",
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
        size_unit,
        proxy: proxy.cloned().map(Proxy::without_auth),
    };
    if GUI_CONTROL.set(control).is_ok() && !profiles(&root()).is_empty() {
        report(start());
    }
}

pub(super) fn register(ticker: TickerInfo, basis: Basis, step: PriceStep) {
    let Basis::Time(interval) = basis else { return };
    if !ticker.exchange().supports_heatmap_timeframe(interval) || GUI_CONTROL.get().is_none() {
        return;
    }
    let profile = Profile {
        ticker,
        basis,
        step_units: step.units,
    };
    let dir = root().join("markets");
    let name = format!("{:?}_{}.json", ticker.exchange(), ticker.ticker).replace(
        |c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')),
        "_",
    );
    let path = dir.join(name);
    report((|| {
        fs::create_dir_all(dir)?;
        if read::<Profile>(&path) != Some(profile) {
            write(&path, &profile)?;
        }
        start()
    })());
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
    let root = root();
    fs::create_dir_all(&root)?;
    let control_path = root.join(CONTROL);
    let changed = read::<Control>(&control_path).as_ref() != Some(control);
    let lock = lock(&root)?;
    if !changed && lock.try_lock().is_err() {
        return Ok(());
    }

    // A separate executable leaves the installed vaynex.exe available for a normal update.
    let bin = root.join("bin");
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
    drop(lock);

    let mut command = Command::new(worker);
    command.arg(WORKER_ARG).arg(control.generation.to_string());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    command.spawn()?;
    Ok(())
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

fn run(root: &Path, generation: u128) -> io::Result<()> {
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
    exchange::adapter::set_data_dir(data::data_path(None));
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
        let mut active: BTreeMap<PathBuf, (Profile, tokio::task::JoinHandle<()>)> = BTreeMap::new();
        while read::<Control>(&control_path).as_ref() == Some(&control) {
            let wanted = profiles(root);
            active.retain(|path, (profile, job)| {
                let keep = !job.is_finished() && wanted.get(path) == Some(profile);
                if !keep {
                    job.abort();
                }
                keep
            });
            for (index, (path, profile)) in wanted.into_iter().enumerate() {
                if active.contains_key(&path) {
                    continue;
                }
                if exchange::adapter::convert::is_convert(&profile.ticker.ticker) {
                    exchange::adapter::convert::start();
                }
                let handles = handles.clone();
                let job = tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(index as u64 * 250)).await;
                    watch(handles, profile).await;
                    tokio::time::sleep(Duration::from_secs(5)).await;
                });
                active.insert(path, (profile, job));
            }
            tokio::time::sleep(POLL).await;
        }
        for (_, job) in active.values() {
            job.abort();
        }
        Ok(())
    })
}

async fn watch(handles: AdapterHandles, profile: Profile) {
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
    let mut depth_open = true;
    let mut trades_open = true;
    while depth_open || trades_open {
        tokio::select! {
            event = depth.next(), if depth_open => match event {
                Some(Event::DepthReceived(_, time, depth)) => recorder.record_depth(&depth, time),
                None => depth_open = false,
                _ => {}
            },
            event = trades.next(), if trades_open => match event {
                Some(Event::TradesReceived(_, time, trades)) => recorder.record_trades(&trades, time),
                None => trades_open = false,
                _ => {}
            }
        };
        // Any finished feed is recreated through the same supervisor.
        if !depth_open || !trades_open {
            break;
        }
    }
    recorder.flush();
}

#[cfg(test)]
mod tests {
    use super::*;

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
        };
        assert_eq!(
            serde_json::from_slice::<Profile>(&serde_json::to_vec(&profile).unwrap()).unwrap(),
            profile
        );
    }
}
