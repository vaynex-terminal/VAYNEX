//! CME COMEX gold options open interest from CME's Daily Bulletin (Section 64, metals options).
//!
//! Use entitled DataMine access or import a locally saved bulletin. Scheduled browser access requires explicit CME permission.
//!
//! The strikes are GC futures prices. Each option expiry's futures price comes from put-call
//! parity on its own settlement prices, and the futures-minus-spot gap (the spot XAUUSD CFD at
//! CME's 13:30 New York settlement, from Binance XAUUSDT) is taken off every strike, so the
//! zones sit on the spot chart.

use super::smile::{Smile, delta_size, iv_of_delta, row_iv};
use super::{Snapshot, StrikeOi};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, RwLock};
use std::time::{Duration, SystemTime};

pub const SOURCE: &str = "CME COMEX";
pub const URL: &str =
    "https://www.cmegroup.com/daily_bulletin/current/Section64_Metals_Option_Products.pdf";
const DIR: &str = "cme";
/// Contract size of OG and the OG weeklies.
const OZ_PER_CONTRACT: f64 = 100.0;
/// How long a request waits for the browser's download.
const WAIT: Duration = Duration::from_secs(15 * 60);

// ---------------------------------------------------------------------------------------------
// State shared with the refresher and the settings panel

#[derive(Debug, Clone, Default)]
pub struct Status {
    /// Trade date of the loaded bulletin, "Fri 18 Dec 2026".
    pub loaded: Option<String>,
    pub checking: bool,
    pub final_issue: bool,
    pub checked: Option<String>,
    /// Waiting for the browser's download since (epoch s).
    pub waiting_since: Option<f64>,
    pub error: Option<String>,
    /// CME was asked and its file is not newer than the loaded one.
    pub(super) no_newer: Option<NoNewer>,
}

/// CME's answer "nothing newer": when, for which trade day and which button.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct NoNewer {
    pub at: f64,
    pub want: i64,
    pub label: &'static str,
}

impl NoNewer {
    /// How long the button says so, and how long it then stays away (CME can be late).
    const SAID_FOR: f64 = 10.;
    const HOLDS_FOR: f64 = 3600.;

    /// `None`: it does not answer today's question (any more). Else what the button shows.
    pub(super) fn prompt(
        self,
        now: f64,
        want: i64,
        label: &str,
    ) -> Option<Option<(&'static str, bool)>> {
        let age = now - self.at;
        (self.want == want && self.label == label && (0. ..Self::HOLDS_FOR).contains(&age))
            .then(|| (age < Self::SAID_FOR).then_some(("OI is the latest", false)))
    }
}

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

/// Changes the status and redraws the CME walls, so the chart's note follows it.
fn set_status(f: impl FnOnce(&mut Status)) {
    if let Ok(mut s) = status_store().lock() {
        f(&mut s);
    }
    super::publish_cme();
}

pub fn snapshot() -> Option<Snapshot> {
    latest().read().ok()?.clone()
}

/// What the chart says while there are no CME zones.
pub fn note() -> String {
    let s = status();
    if s.checking {
        "CME: checking DataMine…".into()
    } else if s.waiting_since.is_some() {
        "CME: waiting for Section 64. Check the browser if a prompt appears.".into()
    } else if let Some(err) = s.error {
        format!("CME: {err}")
    } else {
        "CME: turn OI Zones on with a gold chart to open today's CME file in your browser".into()
    }
}

pub(super) fn data_dir() -> PathBuf {
    data::data_path(Some(DIR))
}

// ---------------------------------------------------------------------------------------------
// Request / pick-up

use chrono::{Datelike, TimeZone, Timelike, Utc};
use std::hash::BuildHasher;
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
const PDF_LIMIT: u64 = 24 * 1024 * 1024;
const ARCHIVE_LIMIT: u64 = 128 * 1024 * 1024;
static ARMED: AtomicBool = AtomicBool::new(false);
static CACHE_CHECKED: AtomicBool = AtomicBool::new(false);
static IMPORT: Mutex<()> = Mutex::new(());

fn active() -> bool {
    ARMED.load(Ordering::Acquire)
        && super::enabled()
        && super::view().gold_source == super::GoldSource::Cme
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
pub(super) fn clock(now: i64) -> (i64, i64) {
    let utc = Utc.timestamp_opt(now, 0).unwrap();
    let day = now.div_euclid(86400);
    let dst = us_dst(utc.year() as i64, utc.month() as i64, day);
    let lt = utc - chrono::Duration::hours(if dst { 4 } else { 5 });
    (
        lt.timestamp().div_euclid(86400),
        lt.num_seconds_from_midnight() as i64,
    )
}
// CME's publication clock is Chicago time (one hour behind New York).
// Effective Jan 1 2027 the preliminary moves from 00:00 to 07:00 CT.
// Five minutes of grace. A publication date refers to the prior business day.
fn prelim_at(day: i64) -> i64 {
    if day >= super::days_from_civil(2027, 1, 1) {
        8 * 3600 + 300
    } else {
        3600 + 300
    }
}
fn previous_weekday(day: i64) -> i64 {
    let mut d = day - 1;
    while matches!(d.rem_euclid(7), 2 | 3) {
        d -= 1;
    }
    d
}
/// Weekdays without trading, so without a bulletin of their own: New Year, Christmas (Monday
/// when they fall on a Sunday) and Good Friday.
fn holiday(day: i64) -> bool {
    let Some(date) = chrono::DateTime::from_timestamp(day * 86400, 0) else {
        return false;
    };
    let (year, month, dom) = (date.year(), date.month(), date.day());
    let monday = date.weekday() == chrono::Weekday::Mon;
    if matches!((month, dom), (1, 1) | (12, 25))
        || (monday && matches!((month, dom), (1, 2) | (12, 26)))
    {
        return true;
    }
    // Easter Sunday (Gregorian computus)
    let (a, b, c) = (year % 19, year / 100, year % 100);
    let h = (19 * a + b - b / 4 - (b - (b + 8) / 25 + 1) / 3 + 15) % 30;
    let l = (32 + 2 * (b % 4) + 2 * (c / 4) - h - c % 4) % 7;
    let m = (a + 11 * h + 22 * l) / 451;
    let n = h + l - 7 * m + 114;
    let easter = super::days_from_civil(year as i64, (n / 31) as i64, (n % 31 + 1) as i64);
    day == easter - 2
}
fn previous_trade_day(day: i64) -> i64 {
    let mut d = previous_weekday(day);
    while holiday(d) {
        d = previous_weekday(d);
    }
    d
}
pub(super) fn expected(day: i64, second: i64) -> i64 {
    let release = if second < prelim_at(day) || matches!(day.rem_euclid(7), 2 | 3) {
        previous_weekday(day)
    } else {
        day
    };
    previous_trade_day(release)
}
/// Whether the bulletin settled at `updated` still counts at `now` (epoch s): 100 h (Friday's
/// until Tuesday's is out), and over holidays as long as CME has at most one newer one, so the
/// zones stay until the user has loaded it.
pub(super) fn still_counts(updated: f64, now: f64) -> bool {
    let (day, second) = clock(now as i64);
    now - updated <= 100. * 3600.
        || (updated / 86400.).floor() as i64 >= previous_trade_day(expected(day, second))
}
fn open_due(day: i64, second: i64, delay: i64) -> bool {
    !matches!(day.rem_euclid(7), 2 | 3) && second >= 34200 + delay
}
// A local reminder, independent of the optional unattended browser schedule.
const FINAL_AT: i64 = 11 * 3600 + 300;
fn reminder_due(now: i64, loaded: Option<i64>, final_issue: bool) -> Option<&'static str> {
    let (day, sec) = clock(now);
    if matches!(day.rem_euclid(7), 2 | 3) {
        return None;
    }
    let want = expected(day, sec);
    if sec < prelim_at(day) {
        // Do not prompt for yesterday's report on an empty profile before first release.
        return (loaded == Some(want) && !final_issue).then_some("Update OI · Final");
    }
    if loaded.is_some_and(|d| d > want || (d == want && (final_issue || sec < FINAL_AT))) {
        return None;
    }
    Some(if sec >= FINAL_AT {
        "Update OI · Final"
    } else {
        "Update OI"
    })
}
fn due_now(now: i64) -> Option<&'static str> {
    let loaded = loaded_trade_day();
    let final_issue = status_store().lock().ok()?.final_issue;
    reminder_due(now, loaded, final_issue)
}
fn busy(s: &Status, now: f64) -> bool {
    s.checking || (s.error.is_none() && s.waiting_since.is_some_and(|t| now - t < 60.))
}
pub fn chart_prompt(ticker: &exchange::Ticker) -> Option<(&'static str, bool)> {
    if !super::enabled()
        || super::view().gold_source != super::GoldSource::Cme
        || super::Asset::for_symbol(&ticker.to_string()) != Some(super::Asset::Gold)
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
        let (day, sec) = clock(now as i64);
        if let Some(shown) = answer.prompt(now, expected(day, sec), label) {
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
    let now = super::now_ms() / 1000.;
    // Reserve before starting the thread. All panels share the same request.
    if let Ok(mut s) = status_store().lock() {
        if busy(&s, now) {
            return;
        }
        s.waiting_since = Some(now);
        s.error = None;
    } else {
        return;
    }
    ARMED.store(true, Ordering::Release);
    if let Err(e) = std::thread::Builder::new()
        .name("gold-oi-click".into())
        .spawn(move || {
            if active() && due_now((super::now_ms() / 1000.) as i64).is_some() {
                open_in_browser();
            } else {
                set_status(|s| s.waiting_since = None);
            }
        })
    {
        set_status(|s| {
            s.waiting_since = None;
            s.error = Some(e.to_string());
        });
    }
}
pub fn configured() -> bool {
    ["VAYNEX_CME_API_ID", "VAYNEX_CME_API_PASSWORD"]
        .iter()
        .all(|k| std::env::var_os(k).is_some_and(|v| !v.is_empty()))
}
pub fn request_if_needed() {
    ARMED.store(true, Ordering::Release);
    wake_for(true);
}
static WAKE: OnceLock<std::sync::mpsc::SyncSender<bool>> = OnceLock::new();
fn wake() {
    wake_for(false)
}
fn wake_for(activation: bool) {
    let tx = WAKE.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("vaynex-gold-bulletin".into())
            .spawn(move || worker(rx))
            .expect("CME worker");
        tx
    });
    let _ = tx.try_send(activation);
}
fn browser_slot(day: i64, second: i64, delay: i64, armed: bool, authorized: bool) -> bool {
    armed && authorized && second < 34800 && open_due(day, second, delay)
}
// One claim per NY day, across tabs, workers and restarts.
fn claim_slot(dir: &Path, day: i64) -> std::io::Result<bool> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join(format!("ny-{day}.once"));
    match std::fs::File::create_new(path) {
        Ok(_) => {
            for age in 7..=14 {
                let _ = std::fs::remove_file(dir.join(format!("ny-{}.once", day - age)));
            }
            Ok(true)
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(e),
    }
}
fn worker(rx: std::sync::mpsc::Receiver<bool>) {
    let mut seen = HashMap::new();
    let mut checked = 0;
    let mut refreshed = None;
    let mut last_click = 0;
    let mut last_scan = 0;
    // A fresh slot each weekday, with 20s for the worker timer.
    let random = std::collections::hash_map::RandomState::new();
    loop {
        let wait = if status().waiting_since.is_some() {
            3
        } else {
            20
        };
        let click = rx.recv_timeout(Duration::from_secs(wait)).unwrap_or(false);
        if !active() && status().waiting_since.is_none() {
            continue;
        }
        while !CACHE_CHECKED.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(200));
        }
        let now = (super::now_ms() / 1000.) as i64;
        let (day, sec) = clock(now);
        let want = expected(day, sec);
        let delay = (random.hash_one(day) % 580) as i64;
        let open = open_due(day, sec, delay) && refreshed != Some(day);
        let pending = status().waiting_since;
        if pending.is_some_and(|t| now as f64 - t > WAIT.as_secs_f64()) {
            set_status(|s| {
                s.waiting_since = None;
                s.error = Some("No new bulletin yet. Save Section 64 or choose a file.".into());
            });
        }
        if click || open || pending.is_some() || now - last_scan >= 60 {
            last_scan = now;
            // Newest first. For a given day, ignore earlier copies after the first success.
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
                let result = load_local(&file, Some(stamp));
                // the bulletin is now kept in the data folder (or an equal / newer one is): the
                // browser's download goes, so the next one is not saved as "… (1).pdf"
                if result.is_ok() || result.as_ref().is_err_and(|e| superseded(e)) {
                    match std::fs::remove_file(&file) {
                        Ok(()) => {
                            log::info!("CME bulletin: removed the download {}", file.display())
                        }
                        Err(e) => {
                            log::warn!("CME bulletin: could not remove {}: {e}", file.display())
                        }
                    }
                }
                // the file this request brought, and the loaded one is still not the awaited one
                let kept = result.is_ok() || result.as_ref().is_err_and(|e| superseded(e));
                if kept
                    && pending.is_some_and(|t| brought_by_request(stamp, t))
                    && let Some(label) = due_now(now)
                {
                    log::info!("CME bulletin: CME has nothing newer than the loaded one");
                    set_status(|s| {
                        s.waiting_since = None;
                        s.error = None;
                        s.no_newer = Some(NoNewer {
                            at: super::now_ms() / 1000.,
                            want,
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
                    Err(e) if pending.is_some() => set_status(|s| s.error = Some(e)),
                    Err(_) => {}
                }
            }
        }
        if !active() {
            continue;
        }
        if open {
            refreshed = Some(day);
        }
        let stale = loaded_trade_day().is_none_or(|d| d < want);
        if configured() {
            if (click && now - checked >= 60)
                || open
                || (stale && now - checked >= 1800)
                || (checked > 0 && now - checked >= 4 * 3600)
            {
                checked = now;

                set_status(|s| {
                    s.checking = true;
                    s.error = None;
                    s.waiting_since = None;
                });
                let result = fetch_latest(want).and_then(|bytes| keep_bytes(&bytes));
                set_status(|s| {
                    s.checking = false;
                    s.error = result.err();
                    s.checked = Some(Utc::now().format("%H:%M UTC").to_string());
                });
            }
        } else {
            let (today, second) = clock((super::now_ms() / 1000.) as i64);
            let due = open
                && today == day
                && browser_slot(day, second, delay, active(), super::view().cme_browser_ny);
            let scheduled = due
                && claim_slot(&data_dir().join("schedule"), day).unwrap_or_else(|e| {
                    set_status(|s| s.error = Some(format!("Cannot save NY refresh state: {e}")));
                    false
                });
            if (scheduled || (click && stale))
                && now - last_click > 60
                && status().waiting_since.is_none()
                && active()
            {
                last_click = now;
                open_in_browser();
            }
        }
    }
}
// Open a normal browser window for manual or authorized daily access. Seed PDF preferences
// once in an app-owned profile; never modify the user's existing browser.
#[cfg(windows)]
pub(super) fn launch_pdf_browser(url: &str) -> std::io::Result<()> {
    use std::{fs, process::Command};
    let _lock = BROWSER_INIT
        .lock()
        .map_err(|_| std::io::Error::other("browser busy"))?;
    let inbox = data_dir().join("inbox");
    fs::create_dir_all(&inbox)?;
    for (name, rel) in [
        ("chrome", r"Google\Chrome\Application\chrome.exe"),
        ("edge", r"Microsoft\Edge\Application\msedge.exe"),
    ] {
        let Some(exe) = ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
            .iter()
            .filter_map(std::env::var_os)
            .map(|root| PathBuf::from(root).join(rel))
            .find(|p| p.is_file())
        else {
            continue;
        };
        let profile = data_dir().join(format!("pdf-{name}"));
        let default = profile.join("Default");
        fs::create_dir_all(&default)?;
        let prefs = default.join("Preferences");
        if !prefs.exists() {
            let initial = serde_json::json!({
                "plugins":{"always_open_pdf_externally":true},
                "download":{"default_directory":inbox,"prompt_for_download":false,"directory_upgrade":true},
                "browser":{"check_default_browser":false}
            });
            let temp = default.join("Preferences.tmp");
            fs::write(&temp, initial.to_string())?;
            fs::rename(temp, prefs)?;
        }
        let mut arg = std::ffi::OsString::from("--user-data-dir=");
        arg.push(&profile);
        let mut browser = Command::new(exe);
        let launch = if name == "edge" {
            // Edge ignores the external PDF preference when it is the system PDF reader.
            // Only the dedicated profile loads this local helper; it saves the file a loading
            // page asks for. Where Edge does not run the helper, the page opens the PDF itself.
            let helper = data_dir().join("edge-cme");
            fs::create_dir_all(&helper)?;
            for (file, content) in EDGE_HELPER {
                fs::write(helper.join(file), content)?;
            }
            let page = loading_page(&helper.join(EDGE_PAGE), url)?;
            let mut ext = std::ffi::OsString::from("--load-extension=");
            ext.push(&helper);
            browser.arg(ext);
            page
        } else {
            url.to_owned()
        };
        let mut child = browser
            .arg(arg)
            .args([
                "--no-first-run",
                "--no-default-browser-check",
                "--disk-cache-size=16777216",
            ])
            .arg(launch)
            .spawn()?;
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        return Ok(());
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::NotFound,
        "No PDF browser",
    ))
}
#[cfg(windows)]
const EDGE_PAGE: &str = "vaynex-cme.html";
#[cfg(windows)]
const EDGE_HELPER: [(&str, &str); 3] = [
    ("manifest.json", include_str!("edge/manifest.json")),
    ("helper.js", include_str!("edge/helper.js")),
    (EDGE_PAGE, include_str!("edge/vaynex-cme.html")),
];
/// The address of the loading page for `url`: the file to fetch follows the "#".
#[cfg(windows)]
fn loading_page(page: &Path, url: &str) -> std::io::Result<String> {
    let mut address = url::Url::from_file_path(page)
        .map_err(|()| std::io::Error::other("loading page path"))?;
    let file: String = url::form_urlencoded::byte_serialize(url.as_bytes()).collect();
    address.set_fragment(Some(&file));
    Ok(address.into())
}
#[cfg(windows)]
static BROWSER_INIT: Mutex<()> = Mutex::new(());
fn open_pdf_link() -> Result<(), String> {
    #[cfg(windows)]
    if launch_pdf_browser(URL).is_ok() {
        return Ok(());
    }
    data::open_url(URL).map_err(|e| e.to_string())
}
pub fn open_in_browser() {
    request(open_pdf_link);
}
/// The same request in the browser the user set as default (any brand, their own profile).
pub fn open_in_own_browser() {
    request(|| data::open_url(URL).map_err(|e| e.to_string()));
}
/// The link was copied: wait for the file the user saves.
pub fn wait_for_saved() {
    request(|| Ok(()));
}
fn request(open: impl FnOnce() -> Result<(), String>) {
    let now = super::now_ms() / 1000.;
    if let Err(e) = open() {
        set_status(|s| {
            s.waiting_since = None;
            s.error = Some(format!("Could not open browser: {e}"));
        });
    } else {
        set_status(|s| {
            s.waiting_since = Some(now);
            s.error = None;
        });
        wake();
    }
}
pub fn import_file(path: &Path) {
    let r = load_and_keep(path);
    set_status(|s| {
        s.waiting_since = None;
        s.error = r.err();
    });
}
fn file_id(doc: &serde_json::Value) -> Option<String> {
    doc.get("data")?
        .as_array()?
        .iter()
        .filter_map(|v| v["files"].as_array())
        .flatten()
        .filter_map(|v| {
            let n = v["file_name"].as_str()?.to_ascii_lowercase();
            let id = v["file_id"].as_str()?;
            ((n.starts_with("dailybulletin_pdf_") && n.ends_with(".zip") || is_section(&n))
                && !id.is_empty())
            .then(|| (n, id.to_owned()))
        })
        .max()
        .map(|(_, id)| id)
}
fn fetch_latest(want: i64) -> Result<Vec<u8>, String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    runtime.block_on(async {
        let id = std::env::var("VAYNEX_CME_API_ID").map_err(|_| "DataMine ID missing")?;
        let password =
            std::env::var("VAYNEX_CME_API_PASSWORD").map_err(|_| "DataMine password missing")?;
        let client = reqwest::Client::builder()
            .user_agent("VAYNEX/Gold-OI")
            .timeout(Duration::from_secs(60))
            .redirect(reqwest::redirect::Policy::limited(3))
            .https_only(true)
            .build()
            .map_err(|_| "DataMine initialization failed")?;
        let get = |url| client.get(url).basic_auth(&id, Some(&password));
        for day in (want - 6..=want).rev() {
            if !active() {
                return Err("CME refresh cancelled".into());
            }
            if matches!(day.rem_euclid(7), 2 | 3) {
                continue;
            }
            if loaded_trade_day().is_some_and(|d| day < d) {
                break;
            }
            let date = Utc
                .timestamp_opt(day * 86400, 0)
                .unwrap()
                .format("%Y%m%d")
                .to_string();
            let mut offset = 0;
            loop {
                let req = get("https://datamine.new.cmegroup.com/api/list_entitlements_files")
                    .query(&[
                        ("period_date", date.as_str()),
                        ("offset", &offset.to_string()),
                        ("limit", "1000"),
                    ]);
                let bytes = read_response(req, 12 * 1024 * 1024).await?;
                let doc: serde_json::Value =
                    serde_json::from_slice(&bytes).map_err(|_| "Invalid DataMine file list")?;
                if let Some(fid) = file_id(&doc) {
                    let req = get("https://datamine.new.cmegroup.com/cme/api/v2/download")
                        .query(&[("fid", fid)]);
                    return extract_pdf(read_response(req, ARCHIVE_LIMIT).await?);
                }
                if !doc["data"].as_array().is_some_and(|v| v.len() >= 1000) || offset >= 4000 {
                    break;
                }
                offset += 1000;
            }
        }
        Err("No recent Daily Bulletin in DataMine. Check entitlement or choose a file.".into())
    })
}
async fn read_response(req: reqwest::RequestBuilder, limit: u64) -> Result<Vec<u8>, String> {
    let mut r = req.send().await.map_err(|_| "DataMine connection failed")?;
    if !r.status().is_success() {
        return Err(format!(
            "DataMine HTTP {}. Last valid bulletin retained.",
            r.status().as_u16()
        ));
    }
    let mut buf = Vec::new();
    while let Some(chunk) = r
        .chunk()
        .await
        .map_err(|_| "DataMine transfer interrupted")?
    {
        if buf.len() + chunk.len() > limit as usize {
            return Err("Oversized DataMine response".into());
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}
fn is_section(name: &str) -> bool {
    let s = name.to_ascii_lowercase();
    s.starts_with("section64") && s.ends_with(".pdf")
}
fn extract_pdf(raw: Vec<u8>) -> Result<Vec<u8>, String> {
    if raw.starts_with(b"%PDF-") && raw.len() <= PDF_LIMIT as usize {
        return Ok(raw);
    }
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(raw))
        .map_err(|_| "Expected a Daily Bulletin ZIP or PDF")?;
    for i in 0..zip.len().min(2000) {
        let member = zip.by_index(i).map_err(|_| "Invalid ZIP entry")?;
        if is_section(member.name().rsplit(['/', '\\']).next().unwrap_or(""))
            && member.size() <= PDF_LIMIT
        {
            let mut bytes = Vec::new();
            member
                .take(PDF_LIMIT + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| "Corrupt Section 64 in ZIP")?;
            if bytes.len() <= PDF_LIMIT as usize && bytes.starts_with(b"%PDF-") {
                return Ok(bytes);
            }
        }
    }
    Err("Section 64 PDF missing from Daily Bulletin".into())
}

/// Folders a browser saves into: Downloads, Edge's and Chrome's chosen folders, the Desktop.
pub(super) fn download_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![data_dir().join("inbox")];
    if cfg!(test) {
        return dirs;
    }
    if let Ok(home) = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")) {
        let home = PathBuf::from(home);
        dirs.push(home.join("Downloads"));
        dirs.push(home.join("Desktop"));
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        for browser in [
            "Microsoft/Edge/User Data",
            "Google/Chrome/User Data",
            "BraveSoftware/Brave-Browser/User Data",
        ] {
            let root = PathBuf::from(&local).join(browser);
            let Ok(profiles) = std::fs::read_dir(&root) else {
                continue;
            };
            for profile in profiles.flatten() {
                let prefs = profile.path().join("Preferences");
                let Ok(bytes) = std::fs::read(&prefs) else {
                    continue;
                };
                let Ok(json) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
                    continue;
                };
                if let Some(dir) = json
                    .pointer("/download/default_directory")
                    .and_then(|v| v.as_str())
                {
                    dirs.push(PathBuf::from(dir));
                }
            }
        }
    }
    let mut seen = Vec::new();
    dirs.retain(|d| {
        let key = d.to_string_lossy().to_lowercase();
        let new = !seen.contains(&key) && d.is_dir();
        seen.push(key);
        new
    });
    dirs
}

/// Saved bulletins ("Section64_Metals_Option_Products.pdf", "… (1).pdf") newer than `since`.
fn candidates(since: SystemTime) -> Vec<PathBuf> {
    let mut out: Vec<(SystemTime, PathBuf)> = Vec::new();
    for dir in download_dirs() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_lowercase();
            if !(is_section(&name)
                || (name.starts_with("dailybulletin_pdf_") && name.ends_with(".zip")))
            {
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

/// Saved after the request at `since` (epoch s; the two clocks may differ a little).
pub(super) fn brought_by_request(saved: SystemTime, since: f64) -> bool {
    saved
        .duration_since(SystemTime::UNIX_EPOCH)
        .is_ok_and(|t| t.as_secs_f64() >= since - 5.)
}

/// A copy turned away because the loaded bulletin is the same day or newer (not a bad file).
fn superseded(error: &str) -> bool {
    matches!(
        error,
        "Older bulletin ignored"
            | "Earlier preliminary ignored. Final already loaded."
            | "Earlier local copy ignored"
    )
}

/// Reads a bulletin; if it is good, copies it into the data folder and makes it the source.
fn load_and_keep(path: &Path) -> Result<(), String> {
    load_local(path, None)
}
fn load_local(path: &Path, stamp: Option<SystemTime>) -> Result<(), String> {
    if path.metadata().map_err(|e| e.to_string())?.len() > ARCHIVE_LIMIT {
        return Err("Bulletin too large".into());
    }
    let bytes = std::fs::read(path).map_err(|e| format!("could not read the file: {e}"))?;
    store_pdf(&extract_pdf(bytes)?, stamp)
}
fn keep_bytes(bytes: &[u8]) -> Result<(), String> {
    store_pdf(bytes, None)
}
fn store_pdf(bytes: &[u8], stamp: Option<SystemTime>) -> Result<(), String> {
    let _guard = IMPORT.lock().map_err(|_| "CME import lock failed")?;
    let bulletin = parse_bulletin(bytes)?;
    if loaded_trade_day().is_some_and(|d| d > bulletin.trade_day()) {
        return Err("Older bulletin ignored".into());
    }
    if bulletin.trade_day() > Utc::now().timestamp().div_euclid(86400)
        || bulletin.snapshot(None).strikes.is_empty()
    {
        return Err("Invalid bulletin date or empty gold data".into());
    }
    let dir = data_dir();
    let _ = std::fs::create_dir_all(&dir);
    let name = format!("Section64_{}.pdf", bulletin.trade_date_iso());
    let target = dir.join(&name);
    let same_day = loaded_trade_day() == Some(bulletin.trade_day());
    let have_final = status().final_issue;
    if same_day && have_final && !bulletin.final_issue {
        return Err("Earlier preliminary ignored. Final already loaded.".into());
    }
    if loaded_trade_day() == Some(bulletin.trade_day())
        && !(bulletin.final_issue && !have_final)
        && stamp.is_some_and(|t| {
            target
                .metadata()
                .and_then(|m| m.modified())
                .is_ok_and(|saved| t < saved)
        })
    {
        return Err("Earlier local copy ignored".into());
    }
    if loaded_trade_day() == Some(bulletin.trade_day())
        && std::fs::read(&target).is_ok_and(|v| v == bytes)
    {
        return Ok(());
    }
    let stage = target.with_extension("pdf.part");
    std::fs::write(&stage, bytes)
        .and_then(|_| std::fs::rename(&stage, &target))
        .map_err(|e| format!("could not copy the file into the data folder: {e}"))?;
    prune(&dir, 30);
    install(bulletin);
    Ok(())
}

fn managed_pdf(p: &Path) -> bool {
    p.file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_prefix("Section64_"))
        .and_then(|n| n.strip_suffix(".pdf"))
        .is_some_and(|n| n.len() == 8 && n.bytes().all(|b| b.is_ascii_digit()))
}
/// Keeps the newest `keep` bulletins.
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

/// At start: the newest bulletin already in the data folder.
pub fn load_cached() {
    let _ = std::fs::create_dir_all(data_dir().join("inbox"));
    if let Ok(_guard) = IMPORT.lock() {
        load_newest_saved();
    }
    CACHE_CHECKED.store(true, std::sync::atomic::Ordering::Release);
}

fn load_newest_saved() {
    let Ok(entries) = std::fs::read_dir(data_dir()) else {
        return;
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| managed_pdf(p))
        .collect();
    files.sort();
    for file in files.iter().rev() {
        if let Ok(bytes) = std::fs::read(file)
            && let Ok(bulletin) = parse_bulletin(&bytes)
            && bulletin.trade_day() <= Utc::now().timestamp().div_euclid(86400)
            && !bulletin.snapshot(None).strikes.is_empty()
        {
            install(bulletin);
            return;
        }
    }
}

fn install(bulletin: Bulletin) {
    // the spot price at settlement, kept next to the copy so a restart offline still has it
    let sidecar = data_dir().join(format!("Section64_{}.spot", bulletin.trade_date_iso()));
    let spot = std::fs::read_to_string(&sidecar)
        .ok()
        .and_then(|t| t.trim().parse::<f64>().ok())
        .or_else(|| {
            let spot = settlement_spot(bulletin.settle_epoch_s())?;
            let _ = std::fs::write(&sidecar, format!("{spot}"));
            Some(spot)
        });
    let snap = bulletin.snapshot(spot);
    log::info!(
        "CME bulletin {} loaded: {} strikes, spot {:?}",
        bulletin.trade_date_label(),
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
    start_insight(bulletin, spot);
}

/// The spot XAUUSD CFD at CME's settlement minute: Binance XAUUSDT then plus the CFD offset.
fn settlement_spot(settle_s: f64) -> Option<f64> {
    let start = (settle_s * 1000.0) as u64;
    let url = format!(
        "https://fapi.binance.com/fapi/v1/klines?symbol=XAUUSDT&interval=1m&startTime={start}&limit=1"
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
    let close = rows.get(0)?.get(4)?.as_str()?.parse::<f64>().ok()?;
    // the offset of that minute, not the one when the file was loaded
    Some(close + exchange::adapter::convert::offset_at(start + 59_999))
}

// ---------------------------------------------------------------------------------------------
// Bulletin: rows read from the PDF

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    /// "OG", "OG2" …
    pub product: String,
    pub is_put: bool,
    /// Contract month, days since 1970 of its first day.
    pub month: (i64, i64),
    pub strike: f64,
    pub settle: Option<f64>,
    pub oi: f64,
    /// Contracts opened (+) or closed (-) on the day.
    pub change: f64,
}

/// A row of the Monday to Thursday weeklies (GMW, GWT, GWW, GWR). CME lists the weeks of a month
/// and both sides together, by strike: neither the expiry nor put / call is printed.
#[derive(Debug, Clone, PartialEq)]
pub struct WeeklyRow {
    /// 0 Thursday, 4 Monday, 5 Tuesday, 6 Wednesday (days since 1970, modulo 7).
    weekday: i64,
    month: (i64, i64),
    strike: f64,
    settle: Option<f64>,
    delta: Option<f64>,
    oi: f64,
    change: f64,
}

#[derive(Debug, Clone)]
pub struct Bulletin {
    /// (year, month, day)
    pub trade_date: (i64, i64, i64),
    pub final_issue: bool,
    pub rows: Vec<Row>,
    pub weeklies: Vec<WeeklyRow>,
}

const MONTHS: [&str; 12] = [
    "JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC",
];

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
        let dow = DOW[self.trade_day().rem_euclid(7) as usize];
        format!("{dow} {d} {} {y}", MON[(m - 1) as usize])
    }

    /// CME's 13:30 New York gold settlement on the trade date (epoch s).
    pub fn settle_epoch_s(&self) -> f64 {
        let (y, m, _) = self.trade_date;
        let day = self.trade_day();
        let utc_hour = if us_dst(y, m, day) { 17.5 } else { 18.5 };
        day as f64 * 86_400.0 + utc_hour * 3600.0
    }

    /// The futures prices and the IV of every expiry, from the settlements.
    fn prices(&self) -> Prices<'_> {
        let trade_day = self.trade_day();
        let settled = self.settle_epoch_s();
        // one futures price per underlying GC month, from the monthly options on it; weeklies on
        // the same futures use it too, so a CME strike is one line
        let mut listed: HashMap<(i64, i64), Vec<&Row>> = HashMap::new();
        for r in self.rows.iter().filter(|r| r.product == "OG") {
            if expiry_day("OG", r.month).is_some_and(|d| d >= trade_day) {
                listed.entry(r.month).or_default().push(r);
            }
        }
        let forwards = futures_prices(listed.into_iter().filter_map(|(month, rows)| {
            let years = (expiry_epoch_s(expiry_day("OG", month)?) - settled) / (365.0 * 86_400.0);
            Some((underlying_month(month), years.max(0.0), parity_pairs(&rows)))
        }));
        // the front futures price where a month has no parity of its own
        let front = forwards.iter().min_by_key(|(m, _)| **m).map(|(_, f)| *f);
        // the IV of every expiry, from its settlements (the gamma and delta exposure need it)
        let mut quotes: HashMap<(&str, (i64, i64)), Vec<(f64, f64, bool)>> = HashMap::new();
        for r in &self.rows {
            if let Some(settle) = r.settle {
                quotes
                    .entry((r.product.as_str(), r.month))
                    .or_default()
                    .push((r.strike, settle, r.is_put));
            }
        }
        let smiles: HashMap<(&str, (i64, i64)), Smile> = quotes
            .into_iter()
            .filter_map(|((product, month), quotes)| {
                let future = *forwards.get(&futures_month(product, month)).or(front.as_ref())?;
                let years = (expiry_epoch_s(expiry_day(product, month)?) - settled)
                    / (365.0 * 86_400.0);
                let smile = Smile::new(quotes.into_iter(), future, years, MIN_SETTLE);
                Some(((product, month), smile))
            })
            .collect();
        Prices { forwards, front, settled, smiles }
    }

    /// The rows as one source: strikes moved from futures to spot, OI in ounces.
    pub fn snapshot(&self, spot: Option<f64>) -> Snapshot {
        let trade_day = self.trade_day();
        let Prices { forwards, front, settled, smiles } = self.prices();
        let mut strikes = Vec::new();
        for r in &self.rows {
            if r.oi <= 0.0 {
                continue;
            }
            let Some(expiry_day) = expiry_day(&r.product, r.month) else {
                continue;
            };
            if expiry_day < trade_day {
                continue;
            }
            let basis = match (
                spot,
                forwards.get(&futures_month(&r.product, r.month)).or(front.as_ref()),
            ) {
                (Some(s), Some(f)) => f - s,
                _ => 0.0,
            };
            strikes.push(StrikeOi {
                price: r.strike - basis,
                oi: r.oi * OZ_PER_CONTRACT,
                is_put: r.is_put,
                expiry_s: expiry_epoch_s(expiry_day),
                gex: 0.0,
                iv: smiles
                    .get(&(r.product.as_str(), r.month))
                    .map_or(0.0, |s| s.at(r.strike)),
            });
        }
        let known: Vec<(i64, &Smile)> = smiles
            .iter()
            .filter_map(|((product, month), smile)| Some((expiry_day(product, *month)?, smile)))
            .filter(|(day, smile)| *day > trade_day && !smile.is_empty())
            .collect();
        let future_of = |day: i64| forwards.get(&weekly_underlying(day)).or(front.as_ref()).copied();
        for (r, found) in resolve_weeklies(&self.weeklies, future_of, &known, trade_day, settled) {
            strikes.push(StrikeOi {
                price: r.strike - spot.map_or(0.0, |s| found.future - s),
                oi: r.oi * OZ_PER_CONTRACT,
                is_put: found.is_put,
                expiry_s: expiry_epoch_s(found.day),
                gex: 0.0,
                iv: found.iv,
            });
        }
        Snapshot {
            name: SOURCE,
            proxy: false,
            updated_epoch_s: Some(self.settle_epoch_s()),
            reference: spot.or(front),
            em_day: None,
            vrp: None,
            gamma_flip: None,
            strikes,
        }
    }
}

/// What the settlements of a bulletin say about its expiries.
struct Prices<'a> {
    /// The futures price of each GC month options are written on.
    forwards: HashMap<(i64, i64), f64>,
    front: Option<f64>,
    /// When the bulletin settled (epoch s).
    settled: f64,
    /// By product and contract month.
    smiles: HashMap<(&'a str, (i64, i64)), Smile>,
}

impl Bulletin {
    /// The figures of every expiry, from its smile.
    fn expiries(&self) -> Vec<super::insight::Expiry> {
        let p = self.prices();
        let figures = |smile: &Smile, future: f64, day: i64| {
            let years = (expiry_epoch_s(day) - p.settled) / (365.0 * 86_400.0);
            super::insight::expiry(smile, future, years)
        };
        let mut out: Vec<super::insight::Expiry> = p
            .smiles
            .iter()
            .filter_map(|((product, month), smile)| {
                let future = *p.forwards.get(&futures_month(product, *month)).or(p.front.as_ref())?;
                figures(smile, future, expiry_day(product, *month)?)
            })
            .collect();
        // the Monday to Thursday weeklies, for the days before the next Friday option
        let mut weeks: HashMap<i64, (f64, Vec<(f64, f64)>)> = HashMap::new();
        for (r, found) in self.weekly_strikes(&p, &self.weeklies) {
            let outside = found.is_put == (r.strike < found.future);
            if outside && found.iv > 0.0 && r.settle.is_some_and(|s| s >= MIN_SETTLE) {
                weeks
                    .entry(found.day)
                    .or_insert((found.future, Vec::new()))
                    .1
                    .push((r.strike, found.iv));
            }
        }
        out.extend(
            weeks
                .into_iter()
                .filter_map(|(day, (future, points))| figures(&Smile::from_points(points), future, day)),
        );
        out
    }

    /// The Monday to Thursday weeklies with their expiry, side and IV.
    fn weekly_strikes<'a>(
        &self,
        p: &Prices<'_>,
        rows: &'a [WeeklyRow],
    ) -> Vec<(&'a WeeklyRow, Resolved)> {
        let trade_day = self.trade_day();
        let known: Vec<(i64, &Smile)> = p
            .smiles
            .iter()
            .filter_map(|((product, month), smile)| Some((expiry_day(product, *month)?, smile)))
            .filter(|(day, smile)| *day > trade_day && !smile.is_empty())
            .collect();
        let future_of =
            |day: i64| p.forwards.get(&weekly_underlying(day)).or(p.front.as_ref()).copied();
        resolve_weeklies(rows, future_of, &known, trade_day, p.settled)
    }

    /// The day's changes of the open interest: like the strikes of `snapshot`, with the change
    /// in place of the OI. What expired on the day is left out.
    fn changes(&self, spot: Option<f64>) -> Vec<StrikeOi> {
        let trade_day = self.trade_day();
        // a strike closed to the last contract is still one of the day's changes
        let weeklies: Vec<WeeklyRow> = self
            .weeklies
            .iter()
            .filter(|r| r.oi > 0.0 || r.change != 0.0)
            .map(|r| WeeklyRow { oi: r.oi.max(1.0), ..r.clone() })
            .collect();
        let p = self.prices();
        let basis = |future: f64| spot.map_or(0.0, |s| future - s);
        let strike = |price: f64, change: f64, is_put: bool, day: i64| StrikeOi {
            price,
            oi: change * OZ_PER_CONTRACT,
            is_put,
            expiry_s: expiry_epoch_s(day),
            gex: 0.0,
            iv: 0.0,
        };
        let mut out: Vec<StrikeOi> = self
            .rows
            .iter()
            .filter(|r| r.change != 0.0)
            .filter_map(|r| {
                let day = expiry_day(&r.product, r.month).filter(|d| *d > trade_day)?;
                let future = *p.forwards.get(&futures_month(&r.product, r.month)).or(p.front.as_ref())?;
                Some(strike(r.strike - basis(future), r.change, r.is_put, day))
            })
            .collect();
        out.extend(
            self.weekly_strikes(&p, &weeklies)
                .into_iter()
                .filter(|(r, _)| r.change != 0.0)
                .map(|(r, found)| {
                    strike(r.strike - basis(found.future), r.change, found.is_put, found.day)
                }),
        );
        out
    }

    fn insight(&self, spot: Option<f64>, before: Option<&Self>) -> super::insight::Insight {
        let mut out = super::insight::Insight {
            day: self.trade_date_label(),
            trade_day: self.trade_day(),
            now: super::insight::Smiles::new(self.expiries()),
            before: before.map(|b| super::insight::Smiles::new(b.expiries())),
            ..Default::default()
        };
        out.set_moves(
            &self.changes(spot),
            self.settle_epoch_s(),
            super::Asset::Gold.min_days(),
        );
        out
    }
}

/// The saved bulletin of the trade day before, to compare with.
fn saved_before(trade_day: i64) -> Option<Bulletin> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(data_dir())
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| managed_pdf(p))
        .collect();
    files.sort();
    let want = previous_trade_day(trade_day);
    files
        .iter()
        .rev()
        .take(4)
        .filter_map(|file| parse_bulletin(&std::fs::read(file).ok()?).ok())
        .find(|b| b.trade_day() == want)
}

/// Works out the Options Insight panel beside the chart's own work: the day before is another
/// PDF to read, and GVZ comes over the network.
fn start_insight(bulletin: Bulletin, spot: Option<f64>) {
    let _ = std::thread::Builder::new()
        .name("vaynex-insight".into())
        .spawn(move || {
            let day = bulletin.trade_day();
            let before = saved_before(day);
            if loaded_trade_day() != Some(day) {
                return;
            }
            super::insight::publish(bulletin.insight(spot, before.as_ref()));
            for wait in [0, 30, 120, 600] {
                std::thread::sleep(Duration::from_secs(wait));
                if loaded_trade_day() != Some(day) {
                    return;
                }
                match super::insight::outside(day) {
                    Ok((gvz, moved)) => {
                        super::insight::complete(day, |i| {
                            i.gvz = Some(gvz);
                            i.realised = Some(moved);
                        });
                        return;
                    }
                    Err(e) => log::warn!("options insight: {e}"),
                }
            }
        });
}

/// What a weekly row turned out to be.
#[derive(Debug, Clone, Copy)]
struct Resolved {
    day: i64,
    future: f64,
    is_put: bool,
    iv: f64,
}

impl WeeklyRow {
    /// The expiry and the side whose IV gives the printed delta and lies nearest to the IV of
    /// the Friday options around it (`known`). Two weeks apart in time differ by 20 % and more
    /// in IV, a wrong side by its delta. `expiries`: (day, futures price), soonest first.
    fn resolve(
        &self,
        expiries: &[(i64, f64)],
        known: &[(i64, &Smile)],
        settled: f64,
    ) -> Option<Resolved> {
        let mut best: Option<(f64, Resolved)> = None;
        for &(day, future) in expiries {
            let years = (expiry_epoch_s(day) - settled) / (365.0 * 86_400.0);
            let usual = known
                .iter()
                .min_by_key(|(d, _)| (d - day).abs())
                .map_or(0.0, |(_, smile)| smile.at(self.strike));
            let far = |iv: f64| if usual > 0.0 { (iv / usual).ln().abs() } else { 0.0 };
            let mut take = |score: f64, is_put: bool, iv: f64| {
                if best.as_ref().is_none_or(|b| score < b.0) {
                    best = Some((score, Resolved { day, future, is_put, iv }));
                }
            };
            let mut priced = false;
            for is_put in [false, true] {
                let iv = self
                    .settle
                    .and_then(|s| row_iv(future, self.strike, years, s, is_put, MIN_SETTLE));
                if let Some(iv) = iv {
                    priced = true;
                    let miss = self.delta.map_or(0.0, |d| {
                        (delta_size(future, self.strike, iv, years, is_put) - d).abs()
                    });
                    take(8.0 * miss + far(iv), is_put, iv);
                }
            }
            if !priced {
                // a price of a few ticks: far from the money, the delta tells the side
                let delta = self.delta.unwrap_or(0.0);
                let is_put = (self.strike < future) != (delta > 0.5);
                match iv_of_delta(future, self.strike, years, delta, is_put)
                    .filter(|_| self.delta.is_some())
                {
                    Some(iv) => take(far(iv), is_put, iv),
                    None => take(1.0, is_put, usual),
                }
            }
        }
        best.map(|b| b.1)
    }
}

/// Every weekly row with open interest, with its expiry and side. First against the Friday
/// options, then against each week's own IV, taken from its rows away from the money (their side
/// is certain): beside the money only a close IV tells a call from a put.
fn resolve_weeklies<'a>(
    rows: &'a [WeeklyRow],
    future_of: impl Fn(i64) -> Option<f64>,
    known: &[(i64, &Smile)],
    trade_day: i64,
    settled: f64,
) -> Vec<(&'a WeeklyRow, Resolved)> {
    let mut tables: std::collections::BTreeMap<(i64, (i64, i64)), Vec<&WeeklyRow>> =
        Default::default();
    for r in rows.iter().filter(|r| r.oi > 0.0) {
        tables.entry((r.weekday, r.month)).or_default().push(r);
    }
    let mut out = Vec::new();
    for ((weekday, month), rows) in tables {
        let mut expiries: Vec<(i64, f64)> = weekdays_of(month, weekday)
            .filter(|day| *day > trade_day)
            .filter_map(|day| Some((day, future_of(day)?)))
            .collect();
        let mut weeks: HashMap<i64, Vec<(f64, f64)>> = HashMap::new();
        let mut count: HashMap<i64, usize> = HashMap::new();
        for r in &rows {
            let Some(found) = r.resolve(&expiries, known, settled) else {
                continue;
            };
            *count.entry(found.day).or_default() += 1;
            if (r.strike / found.future - 1.0).abs() >= 0.005 && found.iv > 0.0 {
                weeks.entry(found.day).or_default().push((r.strike, found.iv));
            }
        }
        // a week with a row or two among many is not listed: those rows belong to its neighbours
        expiries.retain(|(day, _)| count.get(day).is_some_and(|n| n * 10 >= rows.len()));
        let own: Vec<(i64, Smile)> = weeks
            .into_iter()
            .filter(|(_, points)| points.len() >= 4)
            .map(|(day, points)| (day, Smile::from_points(points)))
            .collect();
        let nearer: Vec<(i64, &Smile)> = own
            .iter()
            .map(|(day, smile)| (*day, smile))
            .chain(known.iter().copied().filter(|(d, _)| own.iter().all(|(o, _)| o != d)))
            .collect();
        out.extend(
            rows.into_iter()
                .filter_map(|r| Some((r, r.resolve(&expiries, &nearer, settled)?))),
        );
    }
    out
}

/// The days of a month on a weekday (0 Thursday … 6 Wednesday), as days since 1970.
fn weekdays_of((year, month): (i64, i64), weekday: i64) -> impl Iterator<Item = i64> {
    let first = super::days_from_civil(year, month, 1);
    let next = if month == 12 {
        super::days_from_civil(year + 1, 1, 1)
    } else {
        super::days_from_civil(year, month + 1, 1)
    };
    (first..next).filter(move |day| day.rem_euclid(7) == weekday)
}

/// The GC futures month of a weekly expiring on `day`: that of the next monthly option.
fn weekly_underlying(day: i64) -> (i64, i64) {
    let mut month = (1970 + day * 400 / 146_097, 1);
    while expiry_day("OG", month).is_some_and(|d| d < day) {
        month = if month.1 == 12 { (month.0 + 1, 1) } else { (month.0, month.1 + 1) };
    }
    underlying_month(month)
}

/// The GC futures month a row of the OG sections is written on. A Friday weekly after its month's
/// last monthly expiry is on the next futures: OG5 of 29 January 2027 on April, not February.
fn futures_month(product: &str, month: (i64, i64)) -> (i64, i64) {
    match expiry_day(product, month) {
        Some(day) if product != "OG" => weekly_underlying(day),
        _ => underlying_month(month),
    }
}

/// "GMW MON GOLD WEEKLY MONDAY OPTION WEEK2" -> Monday. The week in it is that of one row of the
/// page only.
fn weekly_product(words: &[&str], line: &str) -> Option<i64> {
    let weekday = match *words.first()? {
        "GMW" => 4,
        "GWT" => 5,
        "GWW" => 6,
        "GWR" => 0,
        _ => return None,
    };
    line.contains("GOLD WEEKLY").then_some(weekday)
}

/// 13:30 New York (winter time) on the expiry day.
fn expiry_epoch_s(day: i64) -> f64 {
    day as f64 * 86_400.0 + 18.5 * 3600.0
}

/// Gold options trade in $0.10 ticks: a settlement of a few ticks gives no usable IV.
const MIN_SETTLE: f64 = 0.5;

/// The GC futures month an option month is written on: the next of Feb, Apr, Jun, Aug, Oct,
/// Dec (January and February options are on February futures).
fn underlying_month((year, month): (i64, i64)) -> (i64, i64) {
    let even = month + month % 2;
    if even > 12 {
        (year + 1, 2)
    } else {
        (year, even)
    }
}

/// US daylight saving time (second Sunday of March to first Sunday of November).
pub(super) fn us_dst(year: i64, month: i64, day: i64) -> bool {
    let nth_sunday = |m: i64, n: i64| {
        let first = super::days_from_civil(year, m, 1);
        // 1970-01-01 was a Thursday: Sunday is rem_euclid(7) == 3
        let to_sunday = (3 - first.rem_euclid(7)).rem_euclid(7);
        first + to_sunday + 7 * (n - 1)
    };
    let _ = month;
    day >= nth_sunday(3, 2) && day < nth_sunday(11, 1)
}

/// (strike, call - put) of every strike that has both settlements.
fn parity_pairs(rows: &[&Row]) -> Vec<(f64, f64)> {
    let key = |r: &Row| (r.strike * 100.0).round() as i64;
    let puts: HashMap<i64, f64> = rows
        .iter()
        .filter(|r| r.is_put)
        .filter_map(|r| Some((key(r), r.settle?)))
        .collect();
    rows.iter()
        .filter(|r| !r.is_put)
        .filter_map(|r| Some((r.strike, r.settle?, *puts.get(&key(r))?)))
        .filter(|(_, call, put)| *call >= 1.0 && *put >= 1.0)
        .map(|(strike, call, put)| (strike, call - put))
        .collect()
}

/// Strikes a futures price is taken from: the nearest to the money, where neither interest nor
/// an early exercise matters. A median of them, so that one stale settlement does not count.
const PARITY_STRIKES: usize = 7;

/// The futures price of each GC month, from put-call parity: strike + (call - put) with interest
/// to the expiry. `options`: futures month, years to the expiry, (strike, call - put) pairs.
/// Months with hardly a pair stand on the line through the others: gold's futures rise by nearly
/// the same dollars from month to month (within 0.3 % of CME's settlements two years out, where
/// the front price instead would be 9 % off).
fn futures_prices(
    options: impl Iterator<Item = ((i64, i64), f64, Vec<(f64, f64)>)>,
) -> HashMap<(i64, i64), f64> {
    let options: Vec<_> = options.collect();
    // call - put falls by the discount factor per dollar of strike
    let mut rates: Vec<f64> = options
        .iter()
        .filter(|(_, years, pairs)| *years > 0.1 && pairs.len() >= 20)
        .filter_map(|(_, years, pairs)| {
            let n = pairs.len() as f64;
            let (x, y) = pairs.iter().fold((0.0, 0.0), |t, p| (t.0 + p.0 / n, t.1 + p.1 / n));
            let (xy, xx) = pairs.iter().fold((0.0, 0.0), |t, p| {
                (t.0 + (p.0 - x) * (p.1 - y), t.1 + (p.0 - x).powi(2))
            });
            let slope = -xy / xx;
            (slope > 0.0).then(|| (-slope.ln() / years).clamp(0.0, 0.1))
        })
        .collect();
    rates.sort_by(f64::total_cmp);
    let rate = rates.get(rates.len() / 2).copied().unwrap_or(0.02);

    let mut months: HashMap<(i64, i64), Vec<(f64, f64)>> = HashMap::new();
    for (month, years, pairs) in options {
        let grown = (rate * years).exp();
        months.entry(month).or_default().extend(
            pairs.into_iter().map(|(strike, diff)| (diff.abs(), strike + diff * grown)),
        );
    }
    let found = |pairs: &mut Vec<(f64, f64)>| {
        pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut near: Vec<f64> = pairs.iter().take(PARITY_STRIKES).map(|p| p.1).collect();
        near.sort_by(f64::total_cmp);
        near.get(near.len() / 2).copied()
    };
    let at = |month: (i64, i64)| (month.0 * 12 + month.1) as f64;
    let mut out: HashMap<(i64, i64), f64> = HashMap::new();
    let mut thin = Vec::new();
    for (month, mut pairs) in months {
        match found(&mut pairs) {
            Some(price) if pairs.len() >= 5 => {
                out.insert(month, price);
            }
            price => thin.push((month, price)),
        }
    }
    let mut known: Vec<(f64, f64)> = out.iter().map(|(m, p)| (at(*m), *p)).collect();
    known.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (month, own) in thin {
        let x = at(month);
        let line = |a: (f64, f64), b: (f64, f64)| a.1 + (b.1 - a.1) * (x - a.0) / (b.0 - a.0);
        let next = known.partition_point(|k| k.0 < x);
        let price = match known.len() {
            0 | 1 => own,
            n if next == 0 || next == n => Some(line(known[0], known[n - 1])),
            _ => Some(line(known[next - 1], known[next])),
        };
        if let Some(price) = price {
            out.insert(month, price);
        }
    }
    out
}

/// When an option expires (days since 1970): OG months on the 4th last business day of the
/// month before; OG1-OG5 weeklies on that Friday of the month.
fn expiry_day(product: &str, (year, month): (i64, i64)) -> Option<i64> {
    let weekday = |d: i64| d.rem_euclid(7); // 0 Thu, 1 Fri, 2 Sat, 3 Sun
    if product == "OG" {
        let mut day = super::days_from_civil(year, month, 1) - 1; // last day of the month before
        let mut business = 0;
        loop {
            if !matches!(weekday(day), 2 | 3) {
                business += 1;
                if business == 4 {
                    return Some(day);
                }
            }
            day -= 1;
        }
    }
    let n: i64 = product.strip_prefix("OG")?.parse().ok()?;
    let first = super::days_from_civil(year, month, 1);
    let to_friday = (1 - weekday(first)).rem_euclid(7);
    Some(first + to_friday + 7 * (n - 1))
}

/// The table the reader is in.
enum Section {
    /// OG, OG1 … OG5, and whether it is the puts.
    Monthly(String, bool),
    /// The weekday of a Monday to Thursday weekly.
    Weekly(i64),
}

/// The numbers of a data line.
struct Printed {
    settle: Option<f64>,
    delta: Option<f64>,
    oi: f64,
    change: f64,
}

/// The delta of a data line: ".3787", "1.0000" (no sign on puts).
fn parse_delta(words: &[&str]) -> Option<f64> {
    words
        .iter()
        .find(|w| {
            w.split_once('.').is_some_and(|(whole, part)| {
                matches!(whole, "" | "0" | "1")
                    && part.len() == 4
                    && part.bytes().all(|c| c.is_ascii_digit())
            })
        })
        .and_then(|w| w.parse().ok())
}

/// Reads the gold option rows of a Section 64 bulletin.
pub fn parse_bulletin(bytes: &[u8]) -> Result<Bulletin, String> {
    let pages = pdf::pages_text(bytes).map_err(|e| format!("not a readable PDF ({e})"))?;
    let mut trade_date = None;
    let mut rows = Vec::new();
    let mut weeklies = Vec::new();
    let mut product: Option<Section> = None;
    let mut month: Option<(i64, i64)> = None;
    let mut pending: Option<Printed> = None;
    let mut keep = |section: &Section, month: (i64, i64), strike: f64, p: Printed| match section {
        Section::Monthly(product, is_put) => rows.push(Row {
            product: product.clone(),
            is_put: *is_put,
            month,
            strike,
            settle: p.settle,
            oi: p.oi,
            change: p.change,
        }),
        Section::Weekly(weekday) => weeklies.push(WeeklyRow {
            weekday: *weekday,
            month,
            strike,
            settle: p.settle,
            delta: p.delta,
            oi: p.oi,
            change: p.change,
        }),
    };
    for line in pages.iter().flatten() {
        let line = line.trim();
        if trade_date.is_none()
            && line.contains("METALS OPTION PRODUCTS")
            && let Some(d) = parse_header_date(line)
        {
            trade_date = Some(d);
        }
        let words: Vec<&str> = line.split_whitespace().collect();
        // "OG PUT COMEX GOLD OPTIONS", "OG2 CALL GOLD OPTIONS"; any other product header
        // ("WMG WED MICRO GOLD WEEKLY … OPTION", "SO CALL COMEX SILVER OPTIONS") ends it
        if words.len() >= 3 && line.contains("OPTION") && !line.contains("----") {
            let is_og = words[0] == "OG"
                || (words[0].starts_with("OG") && words[0][2..].parse::<u8>().is_ok());
            product = (is_og && line.contains("GOLD") && matches!(words[1], "PUT" | "CALL"))
                .then(|| Section::Monthly(words[0].to_string(), words[1] == "PUT"))
                .or_else(|| weekly_product(&words, line).map(Section::Weekly));
            pending = None;
            continue;
        }
        let Some(section) = &product else {
            continue;
        };
        if words.len() == 1
            && let Some(m) = parse_month(words[0])
        {
            month = Some(m);
            pending = None;
            continue;
        }
        let Some(m) = month else { continue };
        // a strike on its own line belongs to the data line just above it
        if words.len() == 1
            && let Ok(strike) = words[0].parse::<f64>()
        {
            if let Some(printed) = pending.take() {
                keep(section, m, strike, printed);
            }
            continue;
        }
        let Some((settle, oi)) = parse_data(&words) else {
            continue;
        };
        let printed = Printed {
            settle,
            delta: parse_delta(&words),
            oi,
            change: parse_change(&words),
        };
        // or at the start of the data line
        if let Some(strike) = words
            .first()
            .filter(|w| w.bytes().all(|c| c.is_ascii_digit()))
            .and_then(|w| w.parse::<f64>().ok())
        {
            keep(section, m, strike, printed);
            pending = None;
        } else {
            pending = Some(printed);
        }
    }
    let trade_date = trade_date.ok_or("this is not CME's metals options bulletin (Section 64)")?;
    if rows.is_empty() {
        return Err("no gold option rows found in the file".into());
    }
    let final_issue = pages.first().is_some_and(|page| {
        page.iter()
            .take(30)
            .any(|line| line.split_whitespace().any(|w| w == "FINAL"))
    });
    Ok(Bulletin {
        trade_date,
        rows,
        weeklies,
        final_issue,
    })
}

/// "… Fri, Dec 18, 2026 PG64" -> (2026, 12, 18)
pub(super) fn parse_header_date(line: &str) -> Option<(i64, i64, i64)> {
    let words: Vec<&str> = line.split_whitespace().collect();
    words.windows(3).find_map(|w| {
        let m = MONTHS
            .iter()
            .position(|m| w[0].len() == 3 && m.eq_ignore_ascii_case(w[0]))? as i64
            + 1;
        let d: i64 = w[1].trim_end_matches(',').parse().ok()?;
        let y: i64 = w[2].parse().ok()?;
        (1..=31).contains(&d).then_some((y, m, d))
    })
}

/// "MAR27" -> (2027, 3)
pub(super) fn parse_month(word: &str) -> Option<(i64, i64)> {
    if word.len() != 5 {
        return None;
    }
    let m = MONTHS.iter().position(|m| *m == &word[..3])? as i64 + 1;
    let y: i64 = word[3..].parse().ok()?;
    Some((2000 + y, m))
}

/// The day's change of the open interest, the last figure of a data line: "UNCH", "+ 12", "-5".
fn parse_change(words: &[&str]) -> f64 {
    let Some((last, before)) = words.split_last() else {
        return 0.0;
    };
    let size = last.trim_start_matches(['+', '-']).parse::<f64>().unwrap_or(0.0);
    if last.starts_with('-') || before.last() == Some(&"-") {
        -size
    } else {
        size
    }
}

/// A data line: "… 556.60 + 49.70 .8809 ---- ---- ---- ---- 1 UNCH" -> (settle, open interest).
fn parse_data(words: &[&str]) -> Option<(Option<f64>, f64)> {
    let n = words.len();
    if n < 3 || !words.contains(&"----") && !words.iter().any(|w| w.contains('/')) {
        return None;
    }
    let last = words[n - 1];
    let (oi_at, change_ok) = if last == "UNCH" {
        (n - 2, true)
    } else if last.parse::<i64>().is_ok() && matches!(words[n - 2], "+" | "-") {
        (n - 3, true)
    } else if (last.starts_with('+') || last.starts_with('-')) && last[1..].parse::<i64>().is_ok() {
        (n - 2, true)
    } else {
        (0, false)
    };
    if !change_ok {
        return None;
    }
    let oi: f64 = words.get(oi_at)?.parse::<i64>().ok()? as f64;
    // settlement: the price followed by its change ("556.60 + 49.70" or "556.60 UNCH")
    let settle = (0..n.saturating_sub(1)).find_map(|i| {
        let price = words[i]
            .parse::<f64>()
            .ok()
            .filter(|_| words[i].contains('.'))?;
        match words[i + 1] {
            "+" | "-" | "UNCH" | "NEW" => Some(price),
            w if (w.starts_with('+') || w.starts_with('-')) && w.len() > 1 => Some(price),
            _ => None,
        }
    });
    Some((settle, oi))
}

// ---------------------------------------------------------------------------------------------
// Minimal PDF text reader: enough for CME's bulletins (classic xref, Flate streams, TrueType
// fonts with ToUnicode maps). Returns each page's text as lines, top to bottom.

pub mod pdf {
    use std::collections::HashMap;
    use std::io::Read;

    struct Obj<'a> {
        dict: &'a [u8],
        stream: Option<&'a [u8]>,
    }

    fn find(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
        hay.get(from..)?
            .windows(needle.len())
            .position(|w| w == needle)
            .map(|p| p + from)
    }

    /// Every "N G obj … endobj" in the file.
    fn objects(bytes: &[u8]) -> HashMap<u32, Obj<'_>> {
        let mut out = HashMap::new();
        let mut at = 0;
        while let Some(p) = find(bytes, b" obj", at) {
            at = p + 4;
            // object number: the digits before " G obj"
            let head = &bytes[p.saturating_sub(24)..p];
            let text = String::from_utf8_lossy(head);
            let mut parts = text.split_whitespace().rev();
            let (Some(_gen), Some(num)) = (parts.next(), parts.next()) else {
                continue;
            };
            let Ok(num) = num
                .trim_start_matches(|c: char| !c.is_ascii_digit())
                .parse::<u32>()
            else {
                continue;
            };
            let Some(end) = find(bytes, b"endobj", at) else {
                break;
            };
            let body = &bytes[at..end];
            let (dict, stream) = match find(body, b"stream", 0) {
                Some(s) if !body[..s].ends_with(b"end") => {
                    let mut start = s + 6;
                    if body.get(start) == Some(&b'\r') {
                        start += 1;
                    }
                    if body.get(start) == Some(&b'\n') {
                        start += 1;
                    }
                    let dict = &body[..s];
                    let len = dict_int(dict, b"/Length");
                    let stop = match len {
                        Some(l) if start + l <= body.len() => start + l,
                        _ => find(body, b"endstream", start).unwrap_or(body.len()),
                    };
                    (dict, Some(&body[start..stop]))
                }
                _ => (body, None),
            };
            out.insert(num, Obj { dict, stream });
            at = end + 6;
        }
        out
    }

    fn dict_int(dict: &[u8], key: &[u8]) -> Option<usize> {
        let p = find(dict, key, 0)? + key.len();
        let rest = std::str::from_utf8(&dict[p..dict.len().min(p + 24)]).ok()?;
        let tok = rest.split_whitespace().next()?;
        // an indirect length ("12 0 R") is not used by CME's files
        if rest.split_whitespace().nth(2) == Some("R") {
            return None;
        }
        tok.parse().ok()
    }

    /// "/Key 12 0 R" -> 12
    fn dict_ref(dict: &[u8], key: &[u8]) -> Option<u32> {
        let p = find(dict, key, 0)? + key.len();
        let rest = String::from_utf8_lossy(&dict[p..dict.len().min(p + 40)]).to_string();
        let mut it = rest.split_whitespace();
        let n = it.next()?.parse().ok()?;
        let _g = it.next()?;
        (it.next()?.starts_with('R')).then_some(n)
    }

    /// All "N 0 R" references inside `[ … ]` after `key`.
    fn dict_refs(dict: &[u8], key: &[u8]) -> Vec<u32> {
        let Some(p) = find(dict, key, 0) else {
            return Vec::new();
        };
        let rest = String::from_utf8_lossy(&dict[p + key.len()..]).to_string();
        let rest = rest.trim_start();
        let body = if let Some(r) = rest.strip_prefix('[') {
            r.split(']').next().unwrap_or("")
        } else {
            rest.split('/').next().unwrap_or("")
        };
        let toks: Vec<&str> = body.split_whitespace().collect();
        toks.windows(3)
            .filter(|w| w[2].starts_with('R'))
            .filter_map(|w| w[0].parse().ok())
            .collect()
    }

    /// The `<< … >>` that follows `key` (balanced), or the dictionary of the object it points to.
    fn sub_dict<'a>(
        objs: &'a HashMap<u32, Obj<'a>>,
        dict: &'a [u8],
        key: &[u8],
    ) -> Option<&'a [u8]> {
        let p = find(dict, key, 0)? + key.len();
        let rest = &dict[p..];
        let start = rest.iter().position(|c| !c.is_ascii_whitespace())?;
        if rest[start..].starts_with(b"<<") {
            let mut depth = 0i32;
            let mut i = start;
            while i + 1 < rest.len() {
                if &rest[i..i + 2] == b"<<" {
                    depth += 1;
                    i += 2;
                    continue;
                }
                if &rest[i..i + 2] == b">>" {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        return Some(&rest[start..i]);
                    }
                    continue;
                }
                i += 1;
            }
            None
        } else {
            let n = dict_ref(dict, key)?;
            Some(objs.get(&n)?.dict)
        }
    }

    fn inflate(obj: &Obj) -> Option<Vec<u8>> {
        let data = obj.stream?;
        if find(obj.dict, b"/FlateDecode", 0).is_some() {
            let mut out = Vec::new();
            flate2::read::ZlibDecoder::new(data)
                .read_to_end(&mut out)
                .ok()?;
            Some(out)
        } else {
            Some(data.to_vec())
        }
    }

    /// One byte code -> text, from a ToUnicode CMap (bfchar and bfrange).
    fn cmap(text: &str) -> HashMap<u8, String> {
        let mut out = HashMap::new();
        let hex = |s: &str| -> Option<u32> {
            u32::from_str_radix(s.trim_matches(|c| c == '<' || c == '>'), 16).ok()
        };
        let uni = |s: &str| -> String {
            let h = s.trim_matches(|c| c == '<' || c == '>');
            (0..h.len() / 4)
                .filter_map(|i| u32::from_str_radix(&h[i * 4..i * 4 + 4], 16).ok())
                .filter_map(char::from_u32)
                .collect()
        };
        for section in text.split("beginbfrange").skip(1) {
            let body = section.split("endbfrange").next().unwrap_or("");
            for line in body.lines() {
                let t: Vec<&str> = line.split_whitespace().collect();
                if t.len() >= 3 && !t[2].starts_with('[') {
                    let (Some(a), Some(b), Some(u)) = (hex(t[0]), hex(t[1]), hex(t[2])) else {
                        continue;
                    };
                    for (i, code) in (a..=b).enumerate() {
                        if let (Ok(c), Some(ch)) =
                            (u8::try_from(code), char::from_u32(u + i as u32))
                        {
                            out.insert(c, ch.to_string());
                        }
                    }
                }
            }
        }
        for section in text.split("beginbfchar").skip(1) {
            let body = section.split("endbfchar").next().unwrap_or("");
            for line in body.lines() {
                let t: Vec<&str> = line.split_whitespace().collect();
                if t.len() >= 2
                    && let Some(a) = hex(t[0])
                    && let Ok(c) = u8::try_from(a)
                {
                    out.insert(c, uni(t[1]));
                }
            }
        }
        out
    }

    #[derive(Debug)]
    enum Tok {
        Num(f64),
        Name(String),
        Str(Vec<u8>),
        Arr(Vec<Tok>),
        Op(String),
    }

    fn lex(data: &[u8]) -> Vec<Tok> {
        let mut out = Vec::new();
        let mut stack: Vec<Vec<Tok>> = Vec::new();
        let mut i = 0;
        let push = |t: Tok, out: &mut Vec<Tok>, stack: &mut Vec<Vec<Tok>>| match stack.last_mut() {
            Some(a) => a.push(t),
            None => out.push(t),
        };
        while i < data.len() {
            let c = data[i];
            match c {
                b' ' | b'\n' | b'\r' | b'\t' | b'\x0c' | 0 => i += 1,
                b'%' => {
                    while i < data.len() && data[i] != b'\n' && data[i] != b'\r' {
                        i += 1;
                    }
                }
                b'[' => {
                    stack.push(Vec::new());
                    i += 1;
                }
                b']' => {
                    if let Some(a) = stack.pop() {
                        push(Tok::Arr(a), &mut out, &mut stack);
                    }
                    i += 1;
                }
                b'(' => {
                    let mut depth = 1;
                    let mut s = Vec::new();
                    i += 1;
                    while i < data.len() {
                        let b = data[i];
                        if b == b'\\' {
                            i += 1;
                            let Some(&e) = data.get(i) else { break };
                            match e {
                                b'n' => s.push(b'\n'),
                                b'r' => s.push(b'\r'),
                                b't' => s.push(b'\t'),
                                b'b' => s.push(8),
                                b'f' => s.push(12),
                                b'0'..=b'7' => {
                                    let mut v = 0u32;
                                    let mut k = 0;
                                    while k < 3
                                        && i < data.len()
                                        && (b'0'..=b'7').contains(&data[i])
                                    {
                                        v = v * 8 + u32::from(data[i] - b'0');
                                        i += 1;
                                        k += 1;
                                    }
                                    s.push(v as u8);
                                    continue;
                                }
                                b'\r' | b'\n' => {}
                                other => s.push(other),
                            }
                            i += 1;
                            continue;
                        }
                        if b == b'(' {
                            depth += 1;
                        } else if b == b')' {
                            depth -= 1;
                            if depth == 0 {
                                i += 1;
                                break;
                            }
                        }
                        s.push(b);
                        i += 1;
                    }
                    push(Tok::Str(s), &mut out, &mut stack);
                }
                b'<' if data.get(i + 1) == Some(&b'<') => {
                    // inline dictionaries (BDC properties, images) carry no text: skip them
                    let mut depth = 0;
                    while i + 1 < data.len() {
                        if &data[i..i + 2] == b"<<" {
                            depth += 1;
                            i += 2;
                        } else if &data[i..i + 2] == b">>" {
                            depth -= 1;
                            i += 2;
                            if depth == 0 {
                                break;
                            }
                        } else {
                            i += 1;
                        }
                    }
                }
                b'<' => {
                    let start = i + 1;
                    while i < data.len() && data[i] != b'>' {
                        i += 1;
                    }
                    let hex: Vec<u8> = data[start..i]
                        .iter()
                        .copied()
                        .filter(u8::is_ascii_hexdigit)
                        .collect();
                    let bytes = hex
                        .chunks(2)
                        .filter_map(|p| {
                            let s = std::str::from_utf8(p).ok()?;
                            let s = if s.len() == 1 {
                                format!("{s}0")
                            } else {
                                s.to_string()
                            };
                            u8::from_str_radix(&s, 16).ok()
                        })
                        .collect();
                    i += 1;
                    push(Tok::Str(bytes), &mut out, &mut stack);
                }
                b'/' => {
                    let start = i + 1;
                    i += 1;
                    while i < data.len() && !b" \n\r\t\x0c/[]()<>{}%".contains(&data[i]) {
                        i += 1;
                    }
                    push(
                        Tok::Name(String::from_utf8_lossy(&data[start..i]).into_owned()),
                        &mut out,
                        &mut stack,
                    );
                }
                _ => {
                    let start = i;
                    while i < data.len() && !b" \n\r\t\x0c/[]()<>{}%".contains(&data[i]) {
                        i += 1;
                    }
                    if i == start {
                        i += 1;
                        continue;
                    }
                    let word = String::from_utf8_lossy(&data[start..i]).into_owned();
                    let tok = match word.parse::<f64>() {
                        Ok(n) => Tok::Num(n),
                        Err(_) => Tok::Op(word),
                    };
                    push(tok, &mut out, &mut stack);
                    // binary inline image data
                    if matches!(stack.is_empty(), true)
                        && matches!(out.last(), Some(Tok::Op(op)) if op == "ID")
                    {
                        match find(data, b"EI", i) {
                            Some(p) => i = p + 2,
                            None => break,
                        }
                    }
                }
            }
        }
        out
    }

    type M = [f64; 6];
    fn mul(a: &M, b: &M) -> M {
        [
            a[0] * b[0] + a[1] * b[2],
            a[0] * b[1] + a[1] * b[3],
            a[2] * b[0] + a[3] * b[2],
            a[2] * b[1] + a[3] * b[3],
            a[4] * b[0] + a[5] * b[2] + b[4],
            a[4] * b[1] + a[5] * b[3] + b[5],
        ]
    }
    const ID: M = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

    /// Text pieces of one content stream: (x, y, text).
    fn page_items(
        content: &[u8],
        fonts: &HashMap<String, HashMap<u8, String>>,
    ) -> Vec<(f64, f64, String)> {
        let mut items = Vec::new();
        let mut ctm = ID;
        let mut ctm_stack: Vec<M> = Vec::new();
        let mut tm = ID;
        let mut tlm = ID;
        let mut leading = 0.0;
        let mut font: Option<&HashMap<u8, String>> = None;
        let mut args: Vec<Tok> = Vec::new();
        let decode = |s: &[u8], font: Option<&HashMap<u8, String>>| -> String {
            s.iter()
                .map(|b| match font.and_then(|f| f.get(b)) {
                    Some(t) => t.clone(),
                    None => char::from(*b).to_string(),
                })
                .collect()
        };
        for tok in lex(content) {
            let Tok::Op(op) = tok else {
                args.push(tok);
                continue;
            };
            let nums: Vec<f64> = args
                .iter()
                .filter_map(|a| if let Tok::Num(n) = a { Some(*n) } else { None })
                .collect();
            let mut show = |text: String, tm: &M| {
                let at = mul(tm, &ctm);
                if !text.trim().is_empty() {
                    items.push((at[4], at[5], text));
                }
            };
            match op.as_str() {
                "q" => ctm_stack.push(ctm),
                "Q" => ctm = ctm_stack.pop().unwrap_or(ID),
                "cm" if nums.len() == 6 => {
                    ctm = mul(
                        &[nums[0], nums[1], nums[2], nums[3], nums[4], nums[5]],
                        &ctm,
                    );
                }
                "BT" => {
                    tm = ID;
                    tlm = ID;
                }
                "Tm" if nums.len() == 6 => {
                    tm = [nums[0], nums[1], nums[2], nums[3], nums[4], nums[5]];
                    tlm = tm;
                }
                "Td" | "TD" if nums.len() == 2 => {
                    if op == "TD" {
                        leading = -nums[1];
                    }
                    tlm = mul(&[1.0, 0.0, 0.0, 1.0, nums[0], nums[1]], &tlm);
                    tm = tlm;
                }
                "TL" if nums.len() == 1 => leading = nums[0],
                "T*" => {
                    tlm = mul(&[1.0, 0.0, 0.0, 1.0, 0.0, -leading], &tlm);
                    tm = tlm;
                }
                "Tf" => {
                    if let Some(Tok::Name(n)) = args.first() {
                        font = fonts.get(n);
                    }
                }
                "Tj" => {
                    if let Some(Tok::Str(s)) = args.last() {
                        show(decode(s, font), &tm);
                    }
                }
                "'" | "\"" => {
                    tlm = mul(&[1.0, 0.0, 0.0, 1.0, 0.0, -leading], &tlm);
                    tm = tlm;
                    if let Some(Tok::Str(s)) = args.last() {
                        show(decode(s, font), &tm);
                    }
                }
                "TJ" => {
                    if let Some(Tok::Arr(parts)) = args.last() {
                        let mut text = String::new();
                        for p in parts {
                            match p {
                                Tok::Str(s) => text.push_str(&decode(s, font)),
                                // a wide gap inside a TJ is a word space
                                Tok::Num(n) if *n < -200.0 => text.push(' '),
                                _ => {}
                            }
                        }
                        show(text, &tm);
                    }
                }
                _ => {}
            }
            args.clear();
        }
        items
    }

    /// Each page's text as lines, top to bottom; pieces on one line joined by spaces.
    pub fn pages_text(bytes: &[u8]) -> Result<Vec<Vec<String>>, String> {
        if !bytes.starts_with(b"%PDF") {
            return Err("missing %PDF header".into());
        }
        let objs = objects(bytes);
        let root = objs
            .values()
            .find(|o| {
                find(o.dict, b"/Type /Catalog", 0).is_some()
                    || find(o.dict, b"/Type/Catalog", 0).is_some()
            })
            .ok_or("no catalog")?;
        let pages_root = dict_ref(root.dict, b"/Pages").ok_or("no page tree")?;
        let mut order = Vec::new();
        let mut todo = vec![pages_root];
        while let Some(n) = todo.pop() {
            let Some(o) = objs.get(&n) else { continue };
            let kids = dict_refs(o.dict, b"/Kids");
            if kids.is_empty() {
                order.push(n);
            } else {
                todo.extend(kids.into_iter().rev());
            }
        }
        let mut cmaps: HashMap<u32, HashMap<u8, String>> = HashMap::new();
        let mut out = Vec::new();
        for page in order {
            let Some(p) = objs.get(&page) else { continue };
            let mut fonts: HashMap<String, HashMap<u8, String>> = HashMap::new();
            if let Some(res) = sub_dict(&objs, p.dict, b"/Resources")
                && let Some(font_dict) = sub_dict(&objs, res, b"/Font")
            {
                let text = String::from_utf8_lossy(font_dict).into_owned();
                let toks: Vec<&str> = text
                    .trim_start_matches("<<")
                    .trim_end_matches(">>")
                    .split_whitespace()
                    .collect();
                for w in toks.windows(4) {
                    if let (Some(name), Ok(num), "R") =
                        (w[0].strip_prefix('/'), w[1].parse::<u32>(), w[3])
                    {
                        let Some(font) = objs.get(&num) else { continue };
                        let Some(tu) = dict_ref(font.dict, b"/ToUnicode") else {
                            continue;
                        };
                        let map = cmaps.entry(tu).or_insert_with(|| {
                            objs.get(&tu)
                                .and_then(inflate)
                                .map(|b| cmap(&String::from_utf8_lossy(&b)))
                                .unwrap_or_default()
                        });
                        fonts.insert(name.to_string(), map.clone());
                    }
                }
            }
            let mut content = Vec::new();
            for c in dict_refs(p.dict, b"/Contents")
                .into_iter()
                .chain(dict_ref(p.dict, b"/Contents").into_iter())
            {
                if let Some(data) = objs.get(&c).and_then(inflate) {
                    content.extend_from_slice(&data);
                    content.push(b'\n');
                }
                // a single reference is listed by both lookups
                if dict_refs(p.dict, b"/Contents").len() <= 1 {
                    break;
                }
            }
            let mut items = page_items(&content, &fonts);
            // lines by rounded height (top first), pieces left to right
            items.sort_by(|a, b| {
                b.1.round()
                    .total_cmp(&a.1.round())
                    .then(a.0.total_cmp(&b.0))
            });
            let mut lines: Vec<String> = Vec::new();
            let mut last_y = f64::NAN;
            for (_, y, text) in items {
                let y = y.round();
                if y == last_y {
                    if let Some(l) = lines.last_mut() {
                        l.push(' ');
                        l.push_str(&text);
                    }
                } else {
                    lines.push(text);
                    last_y = y;
                }
            }
            out.push(
                lines
                    .into_iter()
                    .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
                    .filter(|l| !l.is_empty())
                    .collect(),
            );
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_reminder_release_clock() {
        // UTC hours of preliminary, final and corresponding Bangkok hours.
        for (year, month, date, pre, fin, thai_pre, thai_fin) in [
            (2026, 7, 1, 5, 15, 12, 22),
            (2026, 12, 21, 6, 16, 13, 23),
            (2027, 1, 6, 13, 16, 20, 23),
            (2027, 7, 7, 12, 15, 19, 22),
            (2027, 3, 15, 12, 15, 19, 22),
            (2027, 11, 8, 13, 16, 20, 23),
        ] {
            let utc = |hour| {
                Utc.with_ymd_and_hms(year, month, date, hour, 5, 0)
                    .unwrap()
                    .timestamp()
            };
            let t = utc(pre);
            let day = clock(t).0;
            let want = previous_weekday(day);
            assert_eq!(pre + 7, thai_pre);
            assert_eq!(fin + 7, thai_fin);
            assert_eq!(expected(day, clock(t - 1).1), previous_weekday(want));
            assert_eq!(expected(day, clock(t).1), want);
            assert_eq!(
                reminder_due(t - 1, Some(previous_weekday(want)), true),
                None
            );
            assert_eq!(
                reminder_due(t, Some(previous_weekday(want)), true),
                Some("Update OI")
            );
            assert_eq!(reminder_due(t, Some(want), false), None);
            assert_eq!(reminder_due(utc(fin) - 1, Some(want), false), None);
            assert_eq!(
                reminder_due(utc(fin), Some(want), false),
                Some("Update OI · Final")
            );
            assert_eq!(reminder_due(utc(fin), Some(want), true), None);
            assert_eq!(
                reminder_due(utc(fin), Some(want - 1), true),
                Some("Update OI · Final")
            );
        }
        let mon = Utc
            .with_ymd_and_hms(2026, 12, 21, 14, 30, 0)
            .unwrap()
            .timestamp();
        assert_eq!(reminder_due(mon - 86400, None, false), None);
        assert_eq!(reminder_due(mon - 2 * 86400, None, false), None);
        assert_eq!(reminder_due(mon, Some(clock(mon).0 - 3), false), None);
        let mut s = Status {
            waiting_since: Some(100.),
            ..Status::default()
        };
        assert!(busy(&s, 159.));
        assert!(!busy(&s, 160.));
        s.error = Some("failed".into());
        assert!(!busy(&s, 101.));
    }
    #[test]
    fn a_holiday_has_no_bulletin_to_wait_for() {
        let d = super::super::days_from_civil;
        let noon = 12 * 3600;
        // Christmas 2026 is a Friday: on Monday the newest one is still Thursday's
        assert_eq!(expected(d(2026, 12, 25), noon), d(2026, 12, 24));
        assert_eq!(expected(d(2026, 12, 27), noon), d(2026, 12, 24));
        assert_eq!(expected(d(2026, 12, 28), noon), d(2026, 12, 24));
        assert_eq!(expected(d(2026, 12, 29), noon), d(2026, 12, 28));
        assert_eq!(expected(d(2027, 1, 4), noon), d(2026, 12, 31));
        for good_friday in [d(2026, 4, 3), d(2027, 3, 26), d(2028, 4, 14)] {
            assert!(holiday(good_friday));
            assert!(!holiday(good_friday - 7) && !holiday(good_friday + 7));
        }
        assert!(holiday(d(2022, 12, 26)) && holiday(d(2023, 1, 2)));
        assert!(!holiday(d(2025, 12, 26)));
        // the user's case: Thursday's final is loaded, Monday 28 Dec 11:46 UTC
        let t = Utc.with_ymd_and_hms(2026, 12, 28, 11, 46, 0).unwrap();
        assert_eq!(
            reminder_due(t.timestamp(), Some(d(2026, 12, 24)), true),
            None
        );
    }
    #[test]
    fn nothing_newer_is_said_then_the_button_goes() {
        let answer = NoNewer {
            at: 1000.,
            want: 7,
            label: "Update OI",
        };
        assert_eq!(
            answer.prompt(1005., 7, "Update OI"),
            Some(Some(("OI is the latest", false)))
        );
        assert_eq!(answer.prompt(1100., 7, "Update OI"), Some(None));
        // CME was late, the next bulletin or the final is out: ask again
        assert_eq!(answer.prompt(1000. + 3600., 7, "Update OI"), None);
        assert_eq!(answer.prompt(1100., 8, "Update OI"), None);
        assert_eq!(answer.prompt(1100., 7, "Update OI · Final"), None);
        let at = SystemTime::UNIX_EPOCH + Duration::from_secs(1000);
        assert!(brought_by_request(at, 1000.) && !brought_by_request(at, 2000.));
    }
    #[test]
    fn ny_browser_window() {
        let fri = super::super::days_from_civil(2026, 12, 18);
        for shift in 0..580 {
            assert!(!browser_slot(fri, 34199 + shift, shift, true, true));
            assert!(browser_slot(fri, 34200 + shift, shift, true, true));
            assert!(browser_slot(fri, 34220 + shift, shift, true, true));
            assert!(!browser_slot(fri, 34800, shift, true, true));
            assert!(!browser_slot(fri, 34799, shift, false, true));
            assert!(!browser_slot(fri, 34799, shift, true, false));
            assert!(!browser_slot(fri + 1, 34799, shift, true, true));
            assert!(!browser_slot(fri + 2, 34799, shift, true, true));
        }
        let dir = std::env::temp_dir().join(format!(
            "vaynex-ny-{}-{}",
            std::process::id(),
            Utc::now().timestamp_micros()
        ));
        assert!(claim_slot(&dir, fri).unwrap());
        assert!(!claim_slot(&dir, fri).unwrap());
        assert!(claim_slot(&dir, fri + 3).unwrap());
    }
    #[cfg(windows)]
    #[test]
    #[ignore = "Requires isolated local PDF test server and Chrome"]
    fn ny_local_browser_import() {
        let dir = data_dir();
        assert!(
            dir.parent()
                .unwrap()
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("qa-ny-")
        );
        assert!(!dir.exists());
        load_cached();
        std::fs::write(dir.join("Section64_20261218.spot"), "3657").unwrap();
        let day = super::super::days_from_civil(2026, 12, 18);
        let mut launches = 0;
        for second in [34200, 34420, 34440, 34799] {
            if browser_slot(day, second, 220, true, true)
                && claim_slot(&dir.join("schedule"), day).unwrap()
            {
                launch_pdf_browser("http://127.0.0.1:48762/Section64_Metals_Option_Products.pdf")
                    .unwrap();
                launches += 1;
                set_status(|s| s.waiting_since = Some(super::super::now_ms() / 1000.));
                wake();
            }
        }
        assert_eq!(launches, 1);
        for _ in 0..120 {
            if status().loaded.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        assert_eq!(status().loaded.as_deref(), Some("Fri 18 Dec 2026"));
        assert!(!snapshot().unwrap().strikes.is_empty());
    }
    #[cfg(windows)]
    #[test]
    fn edge_loading_page_address() {
        let page = Path::new(r"C:\Users\ผู้ใช้ A&B #1\cme\edge-cme").join(EDGE_PAGE);
        for url in [URL, super::super::cme_nq::URL] {
            let address = loading_page(&page, url).unwrap();
            assert!(address.starts_with("file:///C:/Users/"), "{address}");
            // one "#" and no "&" after it: the page and the helper split the address there
            let (path, file) = address.split_once('#').unwrap();
            assert!(path.ends_with("/vaynex-cme.html"), "{path}");
            assert!(!file.contains(['#', '&', '+']), "{file}");
            assert_eq!(file.replace("%3A", ":").replace("%2F", "/"), url);
        }
    }
    #[test]
    fn bulletin_counts_over_holidays() {
        let at = |y, m, d, h, min| {
            Utc.with_ymd_and_hms(y, m, d, h, min, 0).unwrap().timestamp() as f64
        };
        // Thu 24 Dec 2026 settles 18:30 UTC, Christmas is a Friday: the next one is out on
        // Tue 29 Dec at 06:05 UTC, 107 h later
        let thursday = at(2026, 12, 24, 18, 30);
        assert!(still_counts(thursday, at(2026, 12, 29, 3, 22)));
        // Mon 28 Dec's is out, not loaded yet
        assert!(still_counts(thursday, at(2026, 12, 29, 12, 0)));
        // two newer ones are out
        assert!(!still_counts(thursday, at(2026, 12, 30, 12, 0)));
        // New Year's Day is a Friday too, and the bulletin comes later from then on
        let eve = at(2026, 12, 31, 18, 30);
        assert!(still_counts(eve, at(2027, 1, 5, 12, 50)));
        assert!(!still_counts(eve, at(2027, 1, 6, 14, 0)));
        // an ordinary weekend, and a file left for a week
        let friday = at(2026, 12, 11, 19, 0);
        assert!(still_counts(friday, at(2026, 12, 15, 5, 0)));
        assert!(!still_counts(friday, at(2026, 12, 18, 12, 0)));
    }
    #[test]
    fn schedule_and_archive() {
        for (month, hour) in [(7, 13), (12, 14)] {
            let t = Utc
                .with_ymd_and_hms(2026, month, 1, hour, 30, 0)
                .unwrap()
                .timestamp();
            let (d, s) = clock(t);
            assert_eq!(s, 34200);
            assert!(!open_due(d, s - 1, 0));
            assert!(open_due(d, s, 0));
            assert!(!open_due(d, s, 579));
            assert!(open_due(d, s + 579, 579));
        }
        let friday = super::super::days_from_civil(2026, 12, 18);
        assert!(!open_due(friday + 1, 36000, 0));
        assert_eq!(expected(friday + 3, 34500), friday);
        assert_eq!(expected(friday + 4, 34500), friday + 3);
        let doc = serde_json::json!({"data":[{"files":[{"file_name":"other.zip","file_id":"x"},{"file_name":"DailyBulletin_pdf_20261218.zip","file_id":"ok"}]}]});
        assert_eq!(file_id(&doc).as_deref(), Some("ok"));
        assert!(extract_pdf(b"<html>Error</html>".to_vec()).is_err());
    }
    #[test]
    fn reads_data_lines() {
        let w: Vec<&str> = "---- ---- 584.20B/---- 584.20B/513.90A ---- 556.60 + 49.70 .8809 ---- ---- ---- ---- 127 UNCH"
            .split_whitespace()
            .collect();
        assert_eq!(parse_data(&w), Some((Some(556.60), 127.0)));
        let w: Vec<&str> = "609.90 609.90 635.50B/609.90 635.50B/563.90A ---- 607.60 + 51.10 .8998 ---- ---- 1 ---- 203 + 12"
            .split_whitespace()
            .collect();
        assert_eq!(parse_data(&w), Some((Some(607.60), 203.0)));
        assert_eq!(parse_change(&w), 12.0);
        for (end, change) in [("3 UNCH", 0.0), ("3 - 7", -7.0), ("3 -7", -7.0), ("3 +7", 7.0)] {
            let w: Vec<&str> = end.split_whitespace().collect();
            assert_eq!(parse_change(&w), change);
        }
        assert_eq!(parse_month("JAN27"), Some((2027, 1)));
        assert_eq!(
            parse_header_date("PG64 BULLETIN # 244@ METALS OPTION PRODUCTS Fri, Dec 18, 2026 PG64"),
            Some((2026, 12, 18))
        );
    }

    #[test]
    fn expiry_dates() {
        // OG JAN27 expires 28 Dec 2026, FEB27 on 26 Jan 2027 (CME's calendar on page 1)
        assert_eq!(
            expiry_day("OG", (2027, 1)),
            Some(super::super::days_from_civil(2026, 12, 28))
        );
        assert_eq!(
            expiry_day("OG", (2027, 2)),
            Some(super::super::days_from_civil(2027, 1, 26))
        );
        // OG3 DEC26: third Friday, 18 Dec 2026
        assert_eq!(
            expiry_day("OG3", (2026, 12)),
            Some(super::super::days_from_civil(2026, 12, 18))
        );
        assert!(!us_dst(
            2026,
            12,
            super::super::days_from_civil(2026, 12, 18)
        ));
        assert!(us_dst(2026, 7, super::super::days_from_civil(2026, 7, 1)));
    }

    #[test]
    fn options_sit_on_the_even_month_futures() {
        assert_eq!(underlying_month((2027, 1)), (2027, 2));
        assert_eq!(underlying_month((2027, 2)), (2027, 2));
        assert_eq!(underlying_month((2027, 3)), (2027, 4));
        assert_eq!(underlying_month((2027, 11)), (2027, 12));
        assert_eq!(underlying_month((2027, 12)), (2027, 12));
        assert_eq!(futures_month("OG", (2027, 2)), (2027, 2));
        assert_eq!(futures_month("OG4", (2027, 1)), (2027, 2));
        // CME's own settlements of 29 December 2026: 3593 for OG5, 3564 for OG4
        assert_eq!(futures_month("OG5", (2027, 1)), (2027, 4));
    }

    #[test]
    fn parity_gives_the_futures_price() {
        let row = |put: bool, k: f64, s: f64| Row {
            product: "OG".into(),
            is_put: put,
            month: (2027, 1),
            strike: k,
            settle: Some(s),
            oi: 1.0,
            change: 0.0,
        };
        // two pairs at 3677.9 and one stale far strike
        let rows = [
            row(false, 3675.0, 60.0),
            row(true, 3675.0, 57.1),
            row(false, 3700.0, 48.0),
            row(true, 3700.0, 70.1),
            row(false, 5100.0, 1.2),
            row(true, 5100.0, 1.1),
        ];
        let pairs = parity_pairs(&rows.iter().collect::<Vec<_>>());
        assert_eq!(pairs.len(), 3);
        let f = parity_median(&pairs);
        assert!((f - 3677.9).abs() < 1e-9);
    }

    /// Plain strike + call - put, without the interest.
    fn parity_median(pairs: &[(f64, f64)]) -> f64 {
        let mut f: Vec<f64> = pairs.iter().map(|(k, d)| k + d).collect();
        f.sort_by(f64::total_cmp);
        f.get(f.len() / 2).copied().unwrap_or(0.0)
    }

    #[test]
    fn futures_come_from_strikes_near_the_money_and_the_line_past_them() {
        // CME's settlements of 29 December 2026
        let real = [
            ((2027, 2), 3564.2),
            ((2027, 4), 3593.4),
            ((2027, 6), 3624.9),
            ((2027, 8), 3657.3),
            ((2027, 10), 3689.0),
            ((2027, 12), 3721.6),
            ((2028, 2), 3753.7),
            ((2028, 12), 3904.5),
        ];
        let options = real.iter().map(|&((y, m), price)| {
            let years = ((y - 2027) * 12 + m - 1) as f64 / 12.0;
            // far strikes only in February 2028, none in December 2028
            let strikes: Vec<f64> = match (y, m) {
                (2028, 2) => vec![4500.0],
                (2028, _) => vec![],
                _ => (0..40).map(|i| 3400.0 + 25.0 * i as f64).collect(),
            };
            let pairs = strikes
                .into_iter()
                .map(|k| (k, (price - k) * (-0.04 * years).exp()))
                .collect();
            ((y, m), years, pairs)
        });
        let found = futures_prices(options);
        for (month, price) in real {
            let off = (found[&month] - price).abs();
            let most = if month.0 == 2027 { 0.01 } else { 8.0 };
            assert!(off < most, "{month:?} off by {off}");
        }
    }

    /// VAYNEX_CME_PDF=<pdf>: the futures prices read from it, to hold against the settlements.
    #[test]
    #[ignore]
    fn print_futures() {
        let Ok(path) = std::env::var("VAYNEX_CME_PDF") else {
            return;
        };
        let b = parse_bulletin(&std::fs::read(path).unwrap()).unwrap();
        let p = b.prices();
        let mut months: Vec<_> = p.forwards.iter().collect();
        months.sort_by_key(|m| *m.0);
        for (m, f) in months {
            eprintln!("FUT {} {} {f:.2}", m.0, m.1);
        }
        for r in b.rows.iter().filter(|r| r.oi > 0.0) {
            let m = futures_month(&r.product, r.month);
            assert!(p.forwards.contains_key(&m), "{} {:?} without a futures price", r.product, r.month);
        }
    }

    #[test]
    fn picks_up_inbox_and_keeps_valid_cache() {
        let Ok(path) = std::env::var("VAYNEX_CME_TEST_PDF") else {
            return;
        };
        if std::env::var("VAYNEX_CME_QA").as_deref() != Ok("inbox") {
            return;
        }
        let dir = data_dir();
        assert!(
            dir.parent()
                .unwrap()
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("qa-inbox-")
        );
        assert!(!dir.exists());
        load_cached();
        let input = dir.join("inbox/Section64_Metals_Option_Products.pdf");
        let saved = dir.join("Section64_20261218.pdf");
        std::fs::write(saved.with_extension("spot"), "3657").unwrap();
        set_status(|s| s.waiting_since = Some(super::super::now_ms() / 1000.));
        wake();
        std::thread::sleep(Duration::from_millis(300));
        let bytes = std::fs::read(path).unwrap();
        std::fs::write(&input, &bytes).unwrap();
        for _ in 0..100 {
            if status().loaded.is_some() && status().waiting_since.is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        assert_eq!(status().loaded.as_deref(), Some("Fri 18 Dec 2026"));
        assert_eq!(std::fs::read(&input).unwrap(), bytes);
        assert!(keep_bytes(b"%PDF-broken").is_err());
        assert_eq!(std::fs::read(&saved).unwrap(), bytes);
        assert!(!snapshot().unwrap().strikes.is_empty());
        assert!(!managed_pdf(&input));
    }

    /// A saved bulletin, if one is at VAYNEX_CME_TEST_PDF.
    #[test]
    fn reads_a_saved_bulletin() {
        let Ok(path) = std::env::var("VAYNEX_CME_TEST_PDF") else {
            return;
        };
        let bytes = std::fs::read(path).unwrap();
        use std::io::Write;
        let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        z.start_file(
            "daily/Section64_Metals_Option_Products.pdf",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        z.write_all(&bytes).unwrap();
        assert_eq!(
            extract_pdf(z.finish().unwrap().into_inner()).unwrap(),
            bytes
        );
        let b = parse_bulletin(&bytes).unwrap();
        let total: f64 = b.rows.iter().map(|r| r.oi).sum();
        let near: f64 = b
            .rows
            .iter()
            .filter(|r| r.product == "OG" && r.month == (2027, 1))
            .map(|r| r.oi)
            .sum();
        let p3800 = b
            .rows
            .iter()
            .filter(|r| r.is_put && r.strike == 3800.0 && r.product == "OG")
            .map(|r| r.oi)
            .sum::<f64>();
        let pages = pdf::pages_text(&bytes).unwrap();
        eprintln!("pages {}", pages.len());
        let sum = |put: bool| -> f64 {
            b.rows
                .iter()
                .filter(|r| r.product == "OG" && r.month == (2027, 1) && r.is_put == put)
                .map(|r| r.oi)
                .sum()
        };
        // CME's own TOTAL lines for OG JAN27 in this bulletin
        assert_eq!(sum(true), 64_811.0);
        assert_eq!(sum(false), 111_154.0);
        assert!(b.rows.iter().all(|r| r.product.starts_with("OG")));
        let snap = b.snapshot(Some(3657.0));
        eprintln!(
            "{} rows, {} strikes, total OI {total}, OG JAN27 {near}, OG puts 3800 {p3800}, trade date {}",
            b.rows.len(),
            snap.strikes.len(),
            b.trade_date_label()
        );
        assert_eq!(b.trade_date, (2026, 12, 18));
        assert!(!b.final_issue);
        let snap = b.snapshot(Some(3660.52));
        // 3800 on GC Feb (3677.90) sits 17.38 lower on spot 3660.52
        assert!(
            snap.strikes
                .iter()
                .any(|k| (k.price - 3782.62).abs() < 0.01)
        );
        if let Ok(out) = std::env::var("VAYNEX_CME_DUMP") {
            let csv: String = b
                .rows
                .iter()
                .map(|r| {
                    format!(
                        "{},{},{}-{:02},{},{}\n",
                        r.product,
                        if r.is_put { "P" } else { "C" },
                        r.month.0,
                        r.month.1,
                        r.strike,
                        r.oi
                    )
                })
                .collect();
            std::fs::write(out, csv).unwrap();
        }
    }

    #[test]
    fn weekday_weeklies_find_their_expiry_and_side() {
        let day = |m, d| super::super::days_from_civil(2027, m, d);
        assert_eq!(
            weekdays_of((2027, 1), 4).collect::<Vec<_>>(),
            [day(1, 4), day(1, 11), day(1, 18), day(1, 25)]
        );
        // FEB27 options expire on 26 January: from the 27th the weeklies are on April futures
        assert_eq!(weekly_underlying(day(1, 25)), (2027, 2));
        assert_eq!(weekly_underlying(day(1, 27)), (2027, 4));
        assert_eq!(weekly_underlying(super::super::days_from_civil(2026, 12, 29)), (2027, 2));
        let words = |l: &'static str| (l.split_whitespace().collect::<Vec<_>>(), l);
        let (w, l) = words("GMW MON GOLD WEEKLY MONDAY OPTION WEEK2");
        assert_eq!(weekly_product(&w, l), Some(4));
        let (w, l) = words("WMG WED MICRO GOLD WEEKLY WED OPTION WEEK4");
        assert_eq!(weekly_product(&w, l), None);
        assert_eq!(parse_delta(&words("---- 22.80 + 3.50 .3787 ---- 83 + 22").0), Some(0.3787));

        // every Monday, both sides, at several strikes: back from the price and the delta alone
        let settled = super::super::days_from_civil(2026, 12, 24) as f64 * 86_400.0 + 18.5 * 3600.0;
        let smile = Smile::from_points(vec![(3400.0, 0.24), (3650.0, 0.20), (3900.0, 0.22)]);
        let known = [(day(1, 8), &smile), (day(1, 22), &smile)];
        let expiries: Vec<(i64, f64)> =
            weekdays_of((2027, 1), 4).map(|d| (d, 3647.0)).collect();
        let mut rows = Vec::new();
        let mut truth = Vec::new();
        for &(expiry, future) in &expiries {
            let years = (expiry_epoch_s(expiry) - settled) / (365.0 * 86_400.0);
            for strike in [3500.0, 3550.0, 3600.0, 3645.0, 3650.0, 3700.0, 3750.0, 3850.0] {
                for is_put in [false, true] {
                    // 5 % off the Friday options' IV
                    let iv = smile.at(strike) * 1.05;
                    let delta = delta_size(future, strike, iv, years, is_put);
                    let settle = super::super::smile::price(future, strike, iv, years, is_put);
                    rows.push(WeeklyRow {
                        weekday: 4,
                        month: (2027, 1),
                        strike,
                        settle: Some((settle * 10.0).round() / 10.0),
                        delta: Some((delta * 1e4).round() / 1e4),
                        oi: 1.0,
                        change: 0.0,
                    });
                    truth.push((expiry, is_put, iv));
                }
            }
        }
        let trade_day = super::super::days_from_civil(2026, 12, 24);
        let found = resolve_weeklies(&rows, |_| Some(3647.0), &known, trade_day, settled);
        assert_eq!(found.len(), rows.len());
        for ((row, found), (expiry, is_put, iv)) in found.iter().zip(truth) {
            assert_eq!((found.day, found.is_put), (expiry, is_put), "{row:?}");
            assert!((found.iv / iv - 1.0).abs() < 0.03, "{row:?}");
        }
    }

    /// VAYNEX_CME_PDF=<Section64 pdf>: what the Monday to Thursday weeklies change.
    #[test]
    #[ignore]
    fn print_weeklies() {
        let Ok(inp) = std::env::var("VAYNEX_CME_PDF") else {
            return;
        };
        let b = parse_bulletin(&std::fs::read(inp).unwrap()).unwrap();
        let mut without = b.clone();
        without.weeklies.clear();
        let spot = std::env::var("VAYNEX_CME_SPOT").unwrap().parse().unwrap();
        let (all, old) = (b.snapshot(Some(spot)), without.snapshot(Some(spot)));
        let printed: f64 = b.weeklies.iter().map(|r| r.oi).sum();
        println!("weekly OI printed {printed}");
        let mut by_day: std::collections::BTreeMap<i64, [f64; 4]> = Default::default();
        for k in &all.strikes[old.strikes.len()..] {
            let e = by_day.entry((k.expiry_s / 86_400.0) as i64).or_default();
            e[usize::from(k.is_put)] += k.oi / OZ_PER_CONTRACT;
            if (k.price - spot).abs() < 60.0 {
                e[2] += k.iv;
                e[3] += 1.0;
            }
        }
        for (day, e) in by_day {
            println!("day {day}: calls {} puts {} mean IV near {:.3}", e[0], e[1], e[2] / e[3]);
        }
        for r in b.weeklies.iter().filter(|r| r.oi > 0.0 && r.strike == 3650.0) {
            println!("{r:?}");
        }
        for k in all.strikes[old.strikes.len()..].iter().filter(|k| (k.price - spot).abs() < 14.0) {
            println!("{:.1} put {} day {} iv {:.3} oi {}", k.price, k.is_put, (k.expiry_s / 86_400.0) as i64, k.iv, k.oi);
        }
        for month in [(2026, 12), (2027, 1), (2027, 2), (2027, 3)] {
            for p in ["OG", "OG1", "OG2", "OG3", "OG4", "OG5"] {
                let rows: Vec<&Row> =
                    b.rows.iter().filter(|r| r.product == p && r.month == month).collect();
                let f = parity_median(&parity_pairs(&rows));
                println!("{p} {month:?} future {f:?}");
            }
        }
        let now = b.settle_epoch_s() + 3600.0;
        for (name, snap) in [("without", &old), ("with", &all)] {
            let mut feed = super::super::Feed::new("CME", true);
            feed.update(Ok(snap.clone()));
            let w = super::super::merge(
                super::super::Asset::Gold,
                &[&feed],
                now,
                super::super::ExpiryPick::All,
            );
            println!("{name}: net {:?} flip {:?}", w.net_gex, w.gamma_flip);
        }
    }

    /// VAYNEX_CME_PDF=<Section64 pdf> VAYNEX_IV_OUT=<csv>: every row's IV, to compare with the
    /// delta CME prints (product, side, years, futures price, strike, IV, month).
    #[test]
    #[ignore]
    fn dump_ivs() {
        let (Ok(inp), Ok(out)) = (
            std::env::var("VAYNEX_CME_PDF"),
            std::env::var("VAYNEX_IV_OUT"),
        ) else {
            return;
        };
        let b = parse_bulletin(&std::fs::read(inp).unwrap()).unwrap();
        // without a spot price the strikes stay on the futures
        let snap = b.snapshot(None);
        let kept = b.rows.iter().filter(|r| {
            r.oi > 0.0 && expiry_day(&r.product, r.month).is_some_and(|d| d >= b.trade_day())
        });
        let prices = b.prices();
        let mut csv = String::new();
        for (r, k) in kept.zip(&snap.strikes) {
            assert_eq!((r.strike, r.is_put), (k.price, k.is_put));
            csv.push_str(&format!(
                "{},{},{},{},{},{},{}-{:02}\n",
                r.product,
                if r.is_put { "P" } else { "C" },
                (k.expiry_s - b.settle_epoch_s()) / (365.0 * 86_400.0),
                prices.forwards[&futures_month(&r.product, r.month)],
                r.strike,
                k.iv,
                r.month.0,
                r.month.1
            ));
        }
        std::fs::write(out, csv).unwrap();
    }

    /// VAYNEX_CME_PDF=<pdf>, VAYNEX_CME_BEFORE=<pdf>: what the Options Insight panel shows.
    #[test]
    #[ignore]
    fn print_insight() {
        let Ok(path) = std::env::var("VAYNEX_CME_PDF") else {
            return;
        };
        let read = |p: String| parse_bulletin(&std::fs::read(p).unwrap()).unwrap();
        let b = read(path);
        let before = std::env::var("VAYNEX_CME_BEFORE").ok().map(read);
        let mut expiries = b.expiries();
        expiries.sort_by(|a, b| a.days.total_cmp(&b.days));
        for e in expiries.iter().filter(|e| e.days < 200.0) {
            eprintln!("{e:?}");
        }
        // as printed: every change of a product and side, to hold against CME's TOTAL lines
        let mut totals: std::collections::BTreeMap<(String, bool, (i64, i64)), (f64, f64)> =
            Default::default();
        for r in &b.rows {
            let t = totals.entry((r.product.clone(), r.is_put, r.month)).or_default();
            t.0 += r.oi;
            t.1 += r.change;
        }
        for t in totals {
            eprintln!("{t:?}");
        }
        let i = b.insight(None, before.as_ref());
        eprintln!("{} now {:?}\nbefore {:?}", i.day, i.now, i.before);
        for pick in super::super::ExpiryPick::ALL {
            let m = i.moves(pick);
            eprintln!("{pick:?} calls {} puts {} {:?}", m.calls, m.puts, &m.strikes[..m.strikes.len().min(6)]);
        }
        eprintln!("outside {:?}", super::super::insight::outside(b.trade_day()));
    }

    /// VAYNEX_PDF_TEXT=<pdf> VAYNEX_PDF_OUT=<txt>: the reader's lines, page by page.
    #[test]
    #[ignore]
    fn dump_pdf_text() {
        let (Ok(inp), Ok(out)) = (
            std::env::var("VAYNEX_PDF_TEXT"),
            std::env::var("VAYNEX_PDF_OUT"),
        ) else {
            return;
        };
        let pages = pdf::pages_text(&std::fs::read(inp).unwrap()).unwrap();
        let text: String = pages
            .iter()
            .enumerate()
            .map(|(i, p)| format!("=== page {}\n{}\n", i + 1, p.join("\n")))
            .collect();
        std::fs::write(out, text).unwrap();
    }
}
