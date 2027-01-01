//! CME E-mini Nasdaq-100 options open interest from CME's Daily Bulletin (Section 40), the
//! Nasdaq twin of the gold Section 64 route (`cme.rs`): VAYNEX opens the file in its own browser
//! profile, the browser saves it into `cme\inbox` (or Downloads), and the file is read here.
//!
//! - every option row of the file is read by its delta column (the reader's text runs some
//!   columns together, but strike, delta and OI stay apart); OI is the third number after delta;
//! - the file also holds Russell 2000 options: only strikes within ±35 % of the NQ futures stay;
//! - the bulletin prints delta unsigned: below the futures a call has delta > 0.5 and a put
//!   < 0.5 (above it the other way round), so the side does not depend on the page headers;
//! - strikes are NQ futures prices: each option month's futures settlement (in the file) minus
//!   the US100 CFD at the 16:00 New York settlement moves them onto the cash index chart;
//! - OI is in index units like the QQQ zones (an E-mini is $20 x index, a Micro $2 x index).

use super::cme::{self, Status};
use super::smile::{Smile, delta_size, iv_of_delta, row_iv};
use super::{Snapshot, StrikeOi};
use chrono::Utc;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock, RwLock};
use std::time::{Duration, SystemTime};

pub const SOURCE: &str = "CME NQ";
pub const URL: &str = "https://www.cmegroup.com/daily_bulletin/current/Section40_Nasdaq_100_And_E_Mini_Nasdaq_100_Options.pdf";
const PREFIX: &str = "Section40_";
/// E-mini Nasdaq-100: $20 x index, so one contract is 20 index units.
const UNITS_PER_CONTRACT: f64 = 20.0;
/// Micro E-mini Nasdaq-100 options (MN1 .. MN5): a tenth of an E-mini.
const MICRO: f64 = 0.1;
const BAND: f64 = 0.35;
/// How long a request waits for the browser's download.
const WAIT: Duration = Duration::from_secs(15 * 60);
const PDF_LIMIT: u64 = 24 * 1024 * 1024;

fn latest() -> &'static RwLock<Option<Snapshot>> {
    static L: OnceLock<RwLock<Option<Snapshot>>> = OnceLock::new();
    L.get_or_init(|| RwLock::new(None))
}

fn status_store() -> &'static Mutex<Status> {
    static S: OnceLock<Mutex<Status>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(Status::default()))
}

pub fn status() -> Status {
    status_store().lock().map(|s| s.clone()).unwrap_or_default()
}

fn set_status(f: impl FnOnce(&mut Status)) {
    if let Ok(mut s) = status_store().lock() {
        f(&mut s);
    }
    super::publish_cme_nq();
}

pub fn snapshot() -> Option<Snapshot> {
    latest().read().ok()?.clone()
}

/// What the chart says while there are no CME Nasdaq zones yet.
pub fn note() -> Option<String> {
    let s = status();
    if s.waiting_since.is_some() {
        Some("CME: waiting for Section 40 (Nasdaq options) from the browser".into())
    } else {
        s.error.map(|e| format!("CME: {e}"))
    }
}

static ARMED: AtomicBool = AtomicBool::new(false);
static CACHE_CHECKED: AtomicBool = AtomicBool::new(false);
static IMPORT: Mutex<()> = Mutex::new(());

fn active() -> bool {
    ARMED.load(Ordering::Acquire) && super::enabled()
}

pub fn disarm() {
    ARMED.store(false, Ordering::Release);
    if let Ok(mut s) = status_store().lock() {
        s.waiting_since = None;
    }
}

fn loaded_trade_day() -> Option<i64> {
    latest()
        .read()
        .ok()?
        .as_ref()
        .and_then(|s| s.updated_epoch_s)
        .map(|s| (s / 86400.).floor() as i64)
}

fn data_dir() -> PathBuf {
    cme::data_dir()
}

// ---------------------------------------------------------------------------------------------
// Request / pick-up

/// A Nasdaq chart shows OI Zones: load the saved file, and ask the browser once per bulletin
/// day when it is older than the one CME has out now.
pub fn request_if_needed() {
    ARMED.store(true, Ordering::Release);
    wake_for(true);
}

static WAKE: OnceLock<std::sync::mpsc::SyncSender<bool>> = OnceLock::new();

fn wake_for(activation: bool) {
    let tx = WAKE.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("vaynex-nq-bulletin".into())
            .spawn(move || worker(rx))
            .expect("CME NQ worker");
        tx
    });
    let _ = tx.try_send(activation);
}

fn due_now(now: i64) -> Option<&'static str> {
    let (day, sec) = cme::clock(now);
    if matches!(day.rem_euclid(7), 2 | 3) {
        return None;
    }
    let want = cme::expected(day, sec);
    loaded_trade_day()
        .is_none_or(|d| d < want)
        .then_some("Update OI")
}

fn busy(s: &Status, now: f64) -> bool {
    s.checking || (s.error.is_none() && s.waiting_since.is_some_and(|t| now - t < 60.))
}

/// The chart's "Update OI" button on a Nasdaq chart while the loaded file is old.
pub fn chart_prompt(ticker: &exchange::Ticker) -> Option<(&'static str, bool)> {
    if !super::enabled()
        || super::Asset::for_symbol(&ticker.to_string()) != Some(super::Asset::Nasdaq)
        || !CACHE_CHECKED.load(Ordering::Acquire)
    {
        return None;
    }
    let now = super::now_ms() / 1000.;
    let label = due_now(now as i64)?;
    let s = status_store().lock().ok()?;
    if !busy(&s, now)
        && let Some(answer) = s.no_newer
    {
        let (day, sec) = cme::clock(now as i64);
        if let Some(shown) = answer.prompt(now, cme::expected(day, sec), label) {
            return shown;
        }
    }
    Some(if busy(&s, now) {
        ("Updating OI…", false)
    } else if s.error.is_some() || s.waiting_since.is_some() {
        ("Retry OI", true)
    } else {
        (label, true)
    })
}

pub fn update_from_chart(ticker: &exchange::Ticker) {
    if !matches!(chart_prompt(ticker), Some((_, true))) {
        return;
    }
    ARMED.store(true, Ordering::Release);
    open_in_browser();
}

fn open_in_browser() {
    request(|| {
        #[cfg(windows)]
        if cme::launch_pdf_browser(URL).is_ok() {
            return Ok(());
        }
        data::open_url(URL).map_err(|e| e.to_string())
    });
}

/// The same request in the browser the user set as default (any brand, their own profile).
pub fn open_in_own_browser() {
    request(|| data::open_url(URL).map_err(|e| e.to_string()));
    wake_for(false);
}

/// The link was copied: wait for the file the user saves.
pub fn wait_for_saved() {
    request(|| Ok(()));
    wake_for(false);
}

fn request(open: impl FnOnce() -> Result<(), String>) {
    let now = super::now_ms() / 1000.;
    match open() {
        Ok(()) => set_status(|s| {
            s.waiting_since = Some(now);
            s.error = None;
        }),
        Err(e) => set_status(|s| {
            s.waiting_since = None;
            s.error = Some(format!("Could not open browser: {e}"));
        }),
    }
}

/// One automatic browser request per bulletin day, across restarts.
fn claim_day(want: i64) -> bool {
    let dir = data_dir().join("schedule");
    if std::fs::create_dir_all(&dir).is_err() {
        return false;
    }
    let path = dir.join(format!("nq-{want}.once"));
    match std::fs::File::create_new(path) {
        Ok(_) => {
            for age in 7..=14 {
                let _ = std::fs::remove_file(dir.join(format!("nq-{}.once", want - age)));
            }
            true
        }
        Err(_) => false,
    }
}

fn worker(rx: std::sync::mpsc::Receiver<bool>) {
    let mut seen = std::collections::HashMap::new();
    let mut last_scan = 0;
    let mut last_open = 0;
    loop {
        let wait = if status().waiting_since.is_some() {
            3
        } else {
            20
        };
        let click = rx.recv_timeout(Duration::from_secs(wait)).unwrap_or(false);
        if !CACHE_CHECKED.load(Ordering::Acquire) {
            load_cached();
        }
        if !active() && status().waiting_since.is_none() {
            continue;
        }
        let now = (super::now_ms() / 1000.) as i64;
        let pending = status().waiting_since;
        if pending.is_some_and(|t| now as f64 - t > WAIT.as_secs_f64()) {
            set_status(|s| {
                s.waiting_since = None;
                s.error = Some("No new bulletin yet. Save Section 40 or try again later.".into());
            });
        }
        if click || pending.is_some() || now - last_scan >= 60 {
            last_scan = now;
            for file in candidates(SystemTime::now() - Duration::from_secs(10 * 86400)) {
                let Ok(meta) = file.metadata() else { continue };
                let Ok(stamp) = meta.modified() else { continue };
                if seen.get(&file) == Some(&(stamp, meta.len())) || meta.len() == 0 {
                    continue;
                }
                std::thread::sleep(Duration::from_millis(450));
                if !file
                    .metadata()
                    .is_ok_and(|m| m.len() == meta.len() && m.modified().ok() == Some(stamp))
                {
                    continue;
                }
                seen.insert(file.clone(), (stamp, meta.len()));
                let result = load_local(&file);
                // kept in the data folder now (or a same-day / newer one is): the download goes,
                // so the next one is not saved as "… (1).pdf"
                if result.is_ok() || result.as_ref().is_err_and(|e| superseded(e)) {
                    match std::fs::remove_file(&file) {
                        Ok(()) => log::info!("CME NQ: removed the download {}", file.display()),
                        Err(e) => log::warn!("CME NQ: could not remove {}: {e}", file.display()),
                    }
                }
                let kept = result.is_ok() || result.as_ref().is_err_and(|e| superseded(e));
                if kept
                    && pending.is_some_and(|t| cme::brought_by_request(stamp, t))
                    && let Some(label) = due_now(now)
                {
                    log::info!("CME NQ: CME has nothing newer than the loaded one");
                    let (day, sec) = cme::clock(now);
                    set_status(|s| {
                        s.waiting_since = None;
                        s.error = None;
                        s.no_newer = Some(cme::NoNewer {
                            at: super::now_ms() / 1000.,
                            want: cme::expected(day, sec),
                            label,
                        });
                    });
                    continue;
                }
                match result {
                    Ok(()) => set_status(|s| {
                        s.waiting_since = None;
                        s.error = None;
                    }),
                    Err(e) if pending.is_some() && !superseded(&e) => {
                        set_status(|s| s.error = Some(e))
                    }
                    Err(_) => {}
                }
            }
        }
        if !active() || status().waiting_since.is_some() || now - last_open < 60 {
            continue;
        }
        let (day, sec) = cme::clock(now);
        if matches!(day.rem_euclid(7), 2 | 3) {
            continue;
        }
        let want = cme::expected(day, sec);
        let stale = loaded_trade_day().is_none_or(|d| d < want);
        if stale && click && claim_day(want) {
            last_open = now;
            open_in_browser();
        }
    }
}

fn is_section(name: &str) -> bool {
    let s = name.to_ascii_lowercase();
    s.starts_with("section40") && s.ends_with(".pdf")
}

/// Saved Section 40 files ("Section40_Nasdaq_….pdf", "… (1).pdf") newer than `since`.
fn candidates(since: SystemTime) -> Vec<PathBuf> {
    let mut out: Vec<(SystemTime, PathBuf)> = Vec::new();
    for dir in cme::download_dirs() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if !is_section(&name) {
                continue;
            }
            if let Ok(modified) = entry.metadata().and_then(|m| m.modified())
                && modified >= since
            {
                out.push((modified, entry.path()));
            }
        }
    }
    out.sort_by(|a, b| b.0.cmp(&a.0));
    out.into_iter().map(|(_, p)| p).collect()
}

fn superseded(error: &str) -> bool {
    matches!(
        error,
        "Older bulletin ignored" | "Earlier preliminary ignored. Final already loaded."
    )
}

fn load_local(path: &Path) -> Result<(), String> {
    if path.metadata().map_err(|e| e.to_string())?.len() > PDF_LIMIT {
        return Err("Bulletin too large".into());
    }
    let bytes = std::fs::read(path).map_err(|e| format!("could not read the file: {e}"))?;
    if !bytes.starts_with(b"%PDF-") {
        return Err("not a PDF".into());
    }
    store_pdf(&bytes)
}

fn store_pdf(bytes: &[u8]) -> Result<(), String> {
    let _guard = IMPORT.lock().map_err(|_| "CME import lock failed")?;
    let bulletin = parse_bulletin(bytes)?;
    if loaded_trade_day().is_some_and(|d| d > bulletin.trade_day()) {
        return Err("Older bulletin ignored".into());
    }
    if bulletin.trade_day() > Utc::now().timestamp().div_euclid(86400)
        || bulletin.snapshot(None).strikes.is_empty()
    {
        return Err("Invalid bulletin date or no Nasdaq option data".into());
    }
    let same_day = loaded_trade_day() == Some(bulletin.trade_day());
    if same_day && status().final_issue && !bulletin.final_issue {
        return Err("Earlier preliminary ignored. Final already loaded.".into());
    }
    let dir = data_dir();
    let _ = std::fs::create_dir_all(&dir);
    let target = dir.join(format!("{PREFIX}{}.pdf", bulletin.trade_date_iso()));
    if !(same_day && std::fs::read(&target).is_ok_and(|v| v == bytes)) {
        let stage = target.with_extension("pdf.part");
        std::fs::write(&stage, bytes)
            .and_then(|_| std::fs::rename(&stage, &target))
            .map_err(|e| format!("could not copy the file into the data folder: {e}"))?;
        prune(&dir, 30);
    }
    install(bulletin);
    Ok(())
}

fn managed_pdf(p: &Path) -> bool {
    p.file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_prefix(PREFIX))
        .and_then(|n| n.strip_suffix(".pdf"))
        .is_some_and(|n| n.len() == 8 && n.bytes().all(|b| b.is_ascii_digit()))
}

fn prune(dir: &Path, keep: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| managed_pdf(p))
        .collect();
    files.sort();
    let n = files.len();
    for old in files.into_iter().take(n.saturating_sub(keep)) {
        let _ = std::fs::remove_file(old.with_extension("spot"));
        let _ = std::fs::remove_file(old);
    }
}

/// The newest file already in the data folder.
pub fn load_cached() {
    if CACHE_CHECKED.load(Ordering::Acquire) {
        return;
    }
    if let Ok(_guard) = IMPORT.lock() {
        let mut files: Vec<PathBuf> = std::fs::read_dir(data_dir())
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| managed_pdf(p))
            .collect();
        files.sort();
        for file in files.iter().rev() {
            if let Ok(bytes) = std::fs::read(file)
                && let Ok(bulletin) = parse_bulletin(&bytes)
                && !bulletin.snapshot(None).strikes.is_empty()
            {
                install(bulletin);
                break;
            }
        }
    }
    CACHE_CHECKED.store(true, Ordering::Release);
}

fn install(bulletin: Bulletin) {
    let sidecar = data_dir().join(format!("{PREFIX}{}.spot", bulletin.trade_date_iso()));
    let spot = std::fs::read_to_string(&sidecar)
        .ok()
        .and_then(|t| t.trim().parse::<f64>().ok())
        .or_else(|| {
            let spot = settlement_cash(bulletin.settle_epoch_s())?;
            let _ = std::fs::write(&sidecar, format!("{spot}"));
            Some(spot)
        });
    let snap = bulletin.snapshot(spot);
    log::info!(
        "CME NQ bulletin {} loaded: {} rows, {} strikes, US100 at settlement {:?}",
        bulletin.trade_date_label(),
        bulletin.rows.len(),
        snap.strikes.len(),
        spot
    );
    if let Ok(mut l) = latest().write() {
        *l = Some(snap);
    }
    set_status(|s| {
        s.loaded = Some(bulletin.trade_date_label());
        s.final_issue = bulletin.final_issue;
        s.error = None;
    });
}

/// The US100 CFD at the 16:00 New York settlement: Binance QQQUSDT's close that minute times
/// the QQQ ratio of that time.
fn settlement_cash(settle_s: f64) -> Option<f64> {
    let start = (settle_s * 1000.0) as u64 - 60_000;
    let url = format!(
        "https://fapi.binance.com/fapi/v1/klines?symbol=QQQUSDT&interval=1m&startTime={start}&limit=1"
    );
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()?;
    let rows: serde_json::Value = runtime.block_on(async {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .ok()?
            .get(&url)
            .send()
            .await
            .ok()?
            .json()
            .await
            .ok()
    })?;
    let row = rows.get(0)?;
    let open_ms = row.get(0)?.as_u64()?;
    // a minute far from the settlement (QQQUSDT not listed yet): no level
    if open_ms.abs_diff(start) > 120_000 {
        return None;
    }
    let close = row.get(4)?.as_str()?.parse::<f64>().ok()?;
    Some(close * exchange::adapter::convert_us100::ratio_at(start + 60_000))
}

// ---------------------------------------------------------------------------------------------
// Bulletin

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    /// The product header above it ("EMINI NASD CALL", "QTW TUE", "MN5 FRI" …).
    pub product: String,
    /// The side the page headers give (the row's delta decides away from the money).
    pub header_put: bool,
    pub month: (i64, i64),
    pub strike: f64,
    pub delta: f64,
    pub settle: Option<f64>,
    pub oi: f64,
}

#[derive(Debug, Clone)]
pub struct Bulletin {
    pub trade_date: (i64, i64, i64),
    pub final_issue: bool,
    pub rows: Vec<Row>,
    /// NQ futures settlement per contract month.
    pub futures: Vec<((i64, i64), f64)>,
}

impl Row {
    /// Put or call, and the IV of its settlement. Away from the money the delta tells the side;
    /// near it, the side whose price gives the printed delta (the headers name the wrong one on
    /// some pages), the header's where both fit. An IV of 0: expired, no exposure left.
    fn side_and_iv(&self, future: f64, years: f64) -> (bool, Option<f64>) {
        let iv = |is_put: bool| {
            row_iv(
                future,
                self.strike,
                years,
                self.settle?,
                is_put,
                MIN_SETTLE,
            )
        };
        if (self.strike - future).abs() / future >= 0.005 {
            let is_put = (self.strike < future) != (self.delta > 0.5);
            let from_delta = || iv_of_delta(future, self.strike, years, self.delta, is_put);
            return (is_put, iv(is_put).or_else(from_delta));
        }
        // a delta of exactly 0 or 1 beside the money: it expired on the trade date
        if self.delta <= 0.001 || self.delta >= 0.999 {
            let is_put = (self.strike < future) != (self.delta > 0.5);
            return (is_put, Some(0.0));
        }
        let miss = |is_put: bool| {
            iv(is_put).map_or(1.0, |iv| {
                (delta_size(future, self.strike, iv, years, is_put) - self.delta).abs()
            })
        };
        let (call, put) = (miss(false), miss(true));
        let is_put = if (call - put).abs() > 0.01 {
            put < call
        } else {
            self.header_put
        };
        (is_put, iv(is_put))
    }
}

/// 16:00 New York (winter time) on the expiry day.
fn expiry_epoch_s(day: i64) -> f64 {
    day as f64 * 86_400.0 + 21.0 * 3600.0
}

/// A settlement of a few ticks gives no usable IV.
const MIN_SETTLE: f64 = 1.0;

fn weekday(day: i64) -> i64 {
    day.rem_euclid(7) // 0 Thu, 1 Fri, 2 Sat, 3 Sun, 4 Mon, 5 Tue, 6 Wed
}

fn nth_weekday((year, month): (i64, i64), wd: i64, n: i64) -> i64 {
    let first = super::days_from_civil(year, month, 1);
    first + (wd - weekday(first)).rem_euclid(7) + 7 * (n - 1)
}

fn month_days((year, month): (i64, i64)) -> (i64, i64) {
    let first = super::days_from_civil(year, month, 1);
    let next = if month == 12 {
        super::days_from_civil(year + 1, 1, 1)
    } else {
        super::days_from_civil(year, month + 1, 1)
    };
    (first, next - 1)
}

/// Quarterly NQ futures and options: the third Friday.
fn quarterly_expiry(month: (i64, i64)) -> i64 {
    nth_weekday(month, 1, 3)
}

/// When a row's option expires (days since 1970), from its product header and month. Weeklies
/// print only the month: the first such weekday of the month still ahead of the trade date.
fn expiry_day(product: &str, month: (i64, i64), trade_day: i64) -> i64 {
    let (first, last) = month_days(month);
    let words: Vec<&str> = product.split_whitespace().collect();
    if words.iter().any(|w| *w == "EOM") {
        let mut d = last;
        while matches!(weekday(d), 2 | 3) {
            d -= 1;
        }
        return d;
    }
    if product.starts_with("EMINI NASD") || words.first() == Some(&"RTO") {
        return quarterly_expiry(month);
    }
    let code = words.first().copied().unwrap_or("");
    // QN1 .. QN5: that Friday of the month
    if let Some(n) = code
        .strip_prefix("QN")
        .and_then(|n| n.parse::<i64>().ok())
        .filter(|n| (1..=5).contains(n))
    {
        return nth_weekday(month, 1, n);
    }
    let wd = if words.iter().any(|w| *w == "MON") {
        4
    } else if words.iter().any(|w| *w == "TUE") {
        5
    } else if words.iter().any(|w| *w == "WED") {
        6
    } else if words.iter().any(|w| matches!(*w, "THU" | "THUR")) {
        0
    } else if code.len() == 3 && code.ends_with('W') {
        // QMW Monday, QTW Tuesday, QWW Wednesday, QRW Thursday
        match code.as_bytes()[1] {
            b'M' => 4,
            b'T' => 5,
            b'W' => 6,
            b'R' => 0,
            _ => 1,
        }
    } else {
        1
    };
    let mut d = first + (wd - weekday(first)).rem_euclid(7);
    while d <= trade_day && d + 7 <= last {
        d += 7;
    }
    d
}

impl Bulletin {
    fn trade_day(&self) -> i64 {
        let (y, m, d) = self.trade_date;
        super::days_from_civil(y, m, d)
    }

    pub fn trade_date_iso(&self) -> String {
        let (y, m, d) = self.trade_date;
        format!("{y:04}{m:02}{d:02}")
    }

    pub fn trade_date_label(&self) -> String {
        let (y, m, d) = self.trade_date;
        const DOW: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
        const MON: [&str; 12] = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ];
        format!(
            "{} {d} {} {y}",
            DOW[weekday(self.trade_day()) as usize],
            MON[(m - 1) as usize]
        )
    }

    /// 16:00 New York on the trade date (epoch s): equity index options settle on the close.
    pub fn settle_epoch_s(&self) -> f64 {
        let (y, m, _) = self.trade_date;
        let day = self.trade_day();
        let utc_hour = if cme::us_dst(y, m, day) { 20.0 } else { 21.0 };
        day as f64 * 86_400.0 + utc_hour * 3600.0
    }

    /// The futures an option expiring on `expiry` is written on: the next quarterly NQ that still
    /// trades then. A weekly of March after the third Friday is on June already.
    fn underlying(&self, expiry: i64) -> Option<f64> {
        let day = self.trade_day();
        let mut listed: Vec<(i64, f64)> = self
            .futures
            .iter()
            .map(|(q, price)| (quarterly_expiry(*q), *price))
            .filter(|(last, _)| *last > day)
            .collect();
        listed.sort_by_key(|f| f.0);
        listed
            .iter()
            .find(|(last, _)| *last >= expiry)
            .or(listed.last())
            .map(|(_, price)| *price)
    }

    /// The rows as one source on the US100 CFD: strikes moved from futures to cash, OI in
    /// index units.
    pub fn snapshot(&self, cash: Option<f64>) -> Snapshot {
        let trade_day = self.trade_day();
        let front = self.underlying(0);
        let settled = self.settle_epoch_s();
        let years = |expiry: i64| (expiry_epoch_s(expiry) - settled) / (365.0 * 86_400.0);
        // every row's own IV; the smile of its expiry fills in the rows too cheap to have one
        let mut points: HashMap<(i64, (i64, i64)), Vec<(f64, f64)>> = HashMap::new();
        for r in &self.rows {
            let expiry = expiry_day(&r.product, r.month, trade_day);
            if let Some(fut) = self.underlying(expiry)
                && let (_, Some(iv)) = r.side_and_iv(fut, years(expiry))
                && iv > 0.0
            {
                let list = points.entry((expiry, r.month)).or_default();
                list.push((r.strike, iv));
            }
        }
        let smiles: HashMap<(i64, (i64, i64)), Smile> = points
            .into_iter()
            .map(|(key, points)| (key, Smile::from_points(points)))
            .collect();
        let mut strikes = Vec::new();
        for r in &self.rows {
            if r.oi <= 0.0 {
                continue;
            }
            let expiry = expiry_day(&r.product, r.month, trade_day);
            let Some(fut) = self.underlying(expiry) else {
                continue;
            };
            // Russell 2000 rows (and stale far strikes) are outside the band
            if r.strike < fut * (1.0 - BAND) || r.strike > fut * (1.0 + BAND) {
                continue;
            }
            if expiry <= trade_day {
                continue;
            }
            let (is_put, own_iv) = r.side_and_iv(fut, years(expiry));
            let micro = r.product.starts_with("MN")
                && r.product.as_bytes().get(2).is_some_and(u8::is_ascii_digit);
            let basis = cash.map_or(0.0, |c| fut - c);
            strikes.push(StrikeOi {
                price: r.strike - basis,
                oi: r.oi * UNITS_PER_CONTRACT * if micro { MICRO } else { 1.0 },
                is_put,
                expiry_s: expiry_epoch_s(expiry),
                gex: 0.0,
                iv: own_iv.unwrap_or_else(|| {
                    smiles
                        .get(&(expiry, r.month))
                        .map_or(0.0, |s| s.at(r.strike))
                }),
            });
        }
        Snapshot {
            name: SOURCE,
            proxy: false,
            updated_epoch_s: Some(self.settle_epoch_s()),
            reference: cash.or(front),
            em_day: None,
            vrp: None,
            gamma_flip: None,
            strikes,
        }
    }
}

/// "1,608.00+" -> 1608.0
fn settle_price(word: &str) -> Option<f64> {
    let price = word.strip_suffix(['+', '-']).unwrap_or(word);
    price
        .contains('.')
        .then(|| price.replace(',', "").parse().ok())
        .flatten()
}

/// "1.000", ".841": the delta column.
fn is_delta(word: &str) -> bool {
    let (int, frac) = match word.split_once('.') {
        Some(p) => p,
        None => return false,
    };
    int.len() <= 1
        && int.bytes().all(|b| b.is_ascii_digit())
        && frac.len() == 3
        && frac.bytes().all(|b| b.is_ascii_digit())
}

const NOT_PRODUCT: [&str; 12] = [
    "TOTAL",
    "STRIKE",
    "VOLUME",
    "SETT.PRICE",
    "TRADES",
    "CISES",
    "EXER",
    "CLOSING",
    "CLEARED",
    "EXPIRATION:",
    "OPEN",
    "&",
];

/// Reads the Nasdaq-100 option rows of a Section 40 bulletin.
pub fn parse_bulletin(bytes: &[u8]) -> Result<Bulletin, String> {
    let pages = cme::pdf::pages_text(bytes).map_err(|e| format!("not a readable PDF ({e})"))?;
    let mut trade_date = None;
    let mut rows = Vec::new();
    let mut futures: Vec<((i64, i64), f64)> = Vec::new();
    let mut product = String::new();
    let mut header_put = false;
    let mut month: Option<(i64, i64)> = None;
    let mut pending: Option<(f64, Option<f64>, f64)> = None;
    for line in pages.iter().flatten() {
        let line = line.trim();
        if trade_date.is_none()
            && line.contains("NASDAQ 100 AND E-MINI NASDAQ 100 OPTIONS")
            && let Some(d) = cme::parse_header_date(line)
        {
            trade_date = Some(d);
        }
        let words: Vec<&str> = line.split_whitespace().collect();
        let Some(&first) = words.first() else {
            continue;
        };
        // "MAR27 EMINI NASD CALL (FUTURES SETT. 28118.25 + 45025.0 )"
        if let Some(at) = words.iter().position(|w| *w == "(FUTURES")
            && let Some(m) = cme::parse_month(first)
        {
            month = Some(m);
            product = words[1..at].join(" ");
            header_put = product.ends_with("PUT");
            if let Some(f) = words
                .get(at + 2)
                .and_then(|w| w.parse::<f64>().ok())
                .filter(|f| *f > 1000.0)
                && !futures.iter().any(|(q, _)| *q == m)
            {
                futures.push((m, f));
            }
            pending = None;
            continue;
        }
        let has_data = line.contains("----") || words.iter().any(|w| is_delta(w));
        if !has_data {
            if words.iter().any(|w| matches!(*w, "CALL" | "CALLS")) {
                header_put = false;
            }
            if words.iter().any(|w| matches!(*w, "PUT" | "PUTS")) {
                header_put = true;
            }
            if let Some(m) = cme::parse_month(first) {
                month = Some(m);
                if words.len() > 1 {
                    product = words[1..].join(" ");
                }
                pending = None;
                continue;
            }
            if words.len() == 1
                && let Ok(strike) = first.parse::<f64>()
                && first.bytes().all(|b| b.is_ascii_digit())
            {
                // a strike on its own line belongs to the data line just above it
                if let (Some((delta, settle, oi)), Some(m)) = (pending.take(), month) {
                    rows.push(Row {
                        product: product.clone(),
                        header_put,
                        month: m,
                        strike,
                        delta,
                        settle,
                        oi,
                    });
                }
                continue;
            }
            if (2..=4).contains(&words.len())
                && first.len() >= 2
                && first
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
                && !NOT_PRODUCT.contains(&first)
                && line.bytes().all(|b| !b.is_ascii_lowercase())
            {
                product = line.to_string();
            }
            continue;
        }
        if first == "TOTAL" {
            pending = None;
            continue;
        }
        let Some(at) = words.iter().position(|w| is_delta(w)) else {
            continue;
        };
        let Ok(delta) = words[at].parse::<f64>() else {
            continue;
        };
        // "1,608.00+ 21550 .691": the settlement and its sign, the change, then the delta
        let settle = at
            .checked_sub(2)
            .and_then(|i| settle_price(words[i]));
        let oi = words
            .get(at + 3)
            .and_then(|w| w.parse::<u64>().ok())
            .unwrap_or(0) as f64;
        if first.bytes().all(|b| b.is_ascii_digit())
            && let Ok(strike) = first.parse::<f64>()
        {
            if let Some(m) = month {
                rows.push(Row {
                    product: product.clone(),
                    header_put,
                    month: m,
                    strike,
                    delta,
                    settle,
                    oi,
                });
            }
            pending = None;
        } else {
            pending = Some((delta, settle, oi));
        }
    }
    let trade_date =
        trade_date.ok_or("this is not CME's Nasdaq-100 options bulletin (Section 40)")?;
    if rows.is_empty() || futures.is_empty() {
        return Err("no Nasdaq option rows found in the file".into());
    }
    let final_issue = pages.first().is_some_and(|page| {
        page.iter()
            .take(30)
            .any(|line| line.split_whitespace().any(|w| w == "FINAL"))
    });
    Ok(Bulletin {
        trade_date,
        final_issue,
        rows,
        futures,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delta_words() {
        assert!(is_delta("1.000"));
        assert!(is_delta(".841"));
        assert!(!is_delta("27370.68"));
        assert!(!is_delta("1.00349.00B"));
        assert!(!is_delta("----"));
    }

    #[test]
    fn a_weekly_after_the_quarterly_expiry_is_on_the_next_futures() {
        let b = Bulletin {
            trade_date: (2027, 3, 3),
            final_issue: true,
            rows: Vec::new(),
            futures: vec![((2027, 6), 27_300.0), ((2027, 3), 27_000.0)],
        };
        let of = |product: &str| b.underlying(expiry_day(product, (2027, 3), b.trade_day()));
        assert_eq!(of("QN2"), Some(27_000.0));
        assert_eq!(of("EMINI NASD"), Some(27_000.0)); // Friday 19 March, its own expiry
        assert_eq!(of("QN4"), Some(27_300.0));
        assert_eq!(of("EOM"), Some(27_300.0));
    }

    #[test]
    fn settlements() {
        assert_eq!(settle_price("1,608.00+"), Some(1608.0));
        assert_eq!(settle_price("26.50-"), Some(26.5));
        assert_eq!(settle_price("----"), None);
        assert_eq!(settle_price("1.00349.00B"), None);
    }

    #[test]
    fn the_printed_delta_corrects_the_side() {
        // a put 60 points over a 28,000 future, 5 days out, listed under a CALL header
        let row = |settle: f64, delta: f64| Row {
            product: "QWW MID".into(),
            header_put: false,
            month: (2026, 12),
            strike: 28_060.0,
            delta,
            settle: Some(settle),
            oi: 10.0,
        };
        let years = 5.0 / 365.0;
        let (is_put, iv) = row(290.0, 0.55).side_and_iv(28_000.0, years);
        assert!(is_put);
        assert!((0.10..0.30).contains(&iv.unwrap()));
        assert!(!row(230.0, 0.47).side_and_iv(28_000.0, years).0);
        // delta 1 right beside the money: expired
        assert_eq!(
            row(60.0, 1.0).side_and_iv(28_000.0, years),
            (true, Some(0.0))
        );
    }

    #[test]
    fn expiries() {
        let d = super::super::days_from_civil;
        let trade = d(2026, 12, 18);
        assert_eq!(
            expiry_day("EMINI NASD CALL", (2027, 3), trade),
            d(2027, 3, 19)
        );
        assert_eq!(expiry_day("QN2 PUT", (2027, 1), trade), d(2027, 1, 8));
        assert_eq!(expiry_day("QTW TUE", (2026, 12), trade), d(2026, 12, 22));
        assert_eq!(expiry_day("QMW MID", (2026, 12), trade), d(2026, 12, 21));
        assert_eq!(
            expiry_day("MINI NSDQ EOM C", (2026, 12), trade),
            d(2026, 12, 31)
        );
        assert_eq!(expiry_day("MN5 FRI", (2027, 1), trade), d(2027, 1, 1));
    }

    /// VAYNEX_CME_NQ_PDF=<Section40 pdf>: reads a real bulletin.
    #[test]
    #[ignore]
    fn reads_a_saved_bulletin() {
        let Ok(path) = std::env::var("VAYNEX_CME_NQ_PDF") else {
            return;
        };
        let b = parse_bulletin(&std::fs::read(path).unwrap()).unwrap();
        let snap = b.snapshot(Some(27900.0));
        let calls: f64 = snap
            .strikes
            .iter()
            .filter(|s| !s.is_put)
            .map(|s| s.oi)
            .sum();
        let puts: f64 = snap.strikes.iter().filter(|s| s.is_put).map(|s| s.oi).sum();
        let agree = b
            .rows
            .iter()
            .filter(|r| {
                let Some(f) = b.underlying(expiry_day(&r.product, r.month, b.trade_day())) else {
                    return false;
                };
                (r.strike - f).abs() / f >= 0.005
                    && r.strike > f * 0.65
                    && r.strike < f * 1.35
                    && ((r.strike < f) != (r.delta > 0.5)) == r.header_put
            })
            .count();
        println!(
            "{} rows, {} strikes, futures {:?}, calls {calls}, puts {puts}, header agrees {agree}, {}",
            b.rows.len(),
            snap.strikes.len(),
            b.futures,
            b.trade_date_label()
        );
        assert!(snap.strikes.len() > 1000);
    }

    /// VAYNEX_CME_NQ_PDF=<Section40 pdf> VAYNEX_IV_OUT=<csv>: every row's IV beside the delta
    /// CME prints (product, side, years, futures price, strike, IV, delta).
    #[test]
    #[ignore]
    fn dump_ivs() {
        let (Ok(inp), Ok(out)) = (
            std::env::var("VAYNEX_CME_NQ_PDF"),
            std::env::var("VAYNEX_IV_OUT"),
        ) else {
            return;
        };
        let b = parse_bulletin(&std::fs::read(inp).unwrap()).unwrap();
        let snap = b.snapshot(None);
        let front = snap.reference.unwrap();
        let mut csv = String::new();
        for r in &b.rows {
            let Some(fut) = b.underlying(expiry_day(&r.product, r.month, b.trade_day())) else {
                continue;
            };
            let expiry = expiry_epoch_s(expiry_day(&r.product, r.month, b.trade_day()));
            let years = (expiry - b.settle_epoch_s()) / (365.0 * 86_400.0);
            let (is_put, Some(iv)) = r.side_and_iv(fut, years) else {
                continue;
            };
            if years <= 0.0 || (r.strike - fut).abs() > BAND * fut {
                continue;
            }
            csv.push_str(&format!(
                "{},{},{},{},{},{},{}\n",
                r.product,
                if is_put { "P" } else { "C" },
                years,
                fut,
                r.strike,
                iv,
                r.delta
            ));
        }
        std::fs::write(out, csv).unwrap();
        println!("front futures {front}, {} strikes", snap.strikes.len());
    }
}
