//! Fetches Forex Factory's weekly economic calendar into `data::calendar`: at launch when the
//! cache is older than an hour, then hourly, and on demand (the panel's refresh button).
//! The feed allows only a few requests in a few minutes, so fetches are at least two minutes apart.
//!
//! Actual figures: the weekly feed has none, so they are read from Forex Factory's own web
//! calendar page (`calendar?week=this`), which embeds the week's events as JSON with the actual,
//! the revised previous and Forex Factory's better / worse verdict. Sources checked in Nov 2026:
//! - forexfactory.com web calendar: answers plain HTTP with an honest app user agent (no key, no
//!   login, no browser), fills the actual within seconds of the release, and its events match the
//!   weekly feed one to one (same title, currency and time), so the figures land on the right rows.
//! - myfxbook, investing.com, TradingView's calendar API: blocked by Cloudflare / 403 for plain
//!   HTTP. tradingeconomics: HTML only, needs a key for its API. BLS / BEA / FRED: US only, and
//!   FRED and BEA need a key.
//!
//! The web page is ~0.6 MB and sits behind Cloudflare, so it is read sparingly: once after launch
//! when released events lack figures, then only while a high or medium impact release with
//! figures is awaiting its actual (from 20 s after the release, at most every 90 s, for 30
//! minutes), and hourly while anything from the past day is still missing. A refusal (Cloudflare
//! challenge, rate limit) backs off for ten minutes and the panel says the actuals are unavailable.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::time::{Duration, Instant};

const REFRESH: Duration = Duration::from_secs(3600);
const MIN_GAP: Duration = Duration::from_secs(120);
const POLL: Duration = Duration::from_secs(2);

/// The first look for an actual this long after the release.
const ACTUAL_DELAY_MS: i64 = 20_000;
/// Releases are watched for their actual this long.
const ACTUAL_WINDOW_MS: i64 = 30 * 60_000;
const ACTUAL_GAP: Duration = Duration::from_secs(90);
const ACTUAL_BACKOFF: Duration = Duration::from_secs(600);

static REQUESTED: AtomicBool = AtomicBool::new(false);
static ACTUALS_REQUESTED: AtomicBool = AtomicBool::new(false);
static FETCHING: AtomicBool = AtomicBool::new(false);
static LAST_ERROR: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
static ACTUALS_ERROR: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
/// Unix ms of the last successful read of the actual figures; 0 = none yet.
static ACTUALS_OK_MS: AtomicI64 = AtomicI64::new(0);

/// Ask for a fetch now (still at least MIN_GAP after the previous one).
pub fn request_refresh() {
    REQUESTED.store(true, Ordering::Relaxed);
    ACTUALS_REQUESTED.store(true, Ordering::Relaxed);
}

pub fn is_fetching() -> bool {
    FETCHING.load(Ordering::Relaxed)
}

pub fn last_error() -> Option<String> {
    LAST_ERROR.lock().ok().and_then(|e| e.clone())
}

/// Why the actual figures could not be read the last time, if they could not.
pub fn actuals_error() -> Option<String> {
    ACTUALS_ERROR.lock().ok().and_then(|e| e.clone())
}

/// Unix ms of the last successful read of the actual figures; 0 = none yet this session.
pub fn actuals_checked_ms() -> i64 {
    ACTUALS_OK_MS.load(Ordering::Relaxed)
}

pub fn start() {
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        let _ = std::thread::Builder::new()
            .name("vaynex-calendar".into())
            .spawn(|| {
                let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    log::error!("economic calendar: could not start the network runtime");
                    return;
                };
                let Ok(client) = reqwest::Client::builder()
                    .timeout(Duration::from_secs(15))
                    .user_agent(concat!("VAYNEX/", env!("CARGO_PKG_VERSION")))
                    .build()
                else {
                    return;
                };
                let age_ms = data::calendar::fetched_ms();
                let now_ms = chrono::Utc::now().timestamp_millis();
                // the cache counts as a fetch: no request at launch when it is fresh
                let mut last: Option<Instant> = None;
                let mut due_in = if now_ms - age_ms < REFRESH.as_millis() as i64 {
                    REFRESH.saturating_sub(Duration::from_millis((now_ms - age_ms).max(0) as u64))
                } else {
                    Duration::ZERO
                };
                let mut waited = Duration::ZERO;
                let mut last_actuals: Option<Instant> = None;
                let mut actuals_paused_until: Option<Instant> = None;
                loop {
                    let requested = REQUESTED.load(Ordering::Relaxed);
                    let gap_ok = last.is_none_or(|at| at.elapsed() >= MIN_GAP);
                    if (waited >= due_in || requested) && gap_ok {
                        REQUESTED.store(false, Ordering::Relaxed);
                        FETCHING.store(true, Ordering::Relaxed);
                        let result = runtime.block_on(fetch(&client));
                        FETCHING.store(false, Ordering::Relaxed);
                        // a failed fetch is retried in five minutes
                        due_in = if result.is_ok() {
                            REFRESH
                        } else {
                            Duration::from_secs(300)
                        };
                        if let Ok(mut error) = LAST_ERROR.lock() {
                            *error = result.err();
                            if let Some(err) = error.as_ref() {
                                log::warn!("economic calendar: {err}");
                            }
                        }
                        last = Some(Instant::now());
                        waited = Duration::ZERO;
                    }

                    let paused = actuals_paused_until.is_some_and(|until| Instant::now() < until);
                    if !paused
                        && last_actuals.is_none_or(|at| at.elapsed() >= ACTUAL_GAP)
                        && actuals_due(last_actuals)
                    {
                        ACTUALS_REQUESTED.store(false, Ordering::Relaxed);
                        FETCHING.store(true, Ordering::Relaxed);
                        let result = runtime.block_on(fetch_actuals(&client));
                        FETCHING.store(false, Ordering::Relaxed);
                        last_actuals = Some(Instant::now());
                        match result {
                            Ok(changed) => {
                                ACTUALS_OK_MS.store(
                                    chrono::Utc::now().timestamp_millis(),
                                    Ordering::Relaxed,
                                );
                                actuals_paused_until = None;
                                if changed > 0 {
                                    log::info!(
                                        "economic calendar: {changed} actual figures updated"
                                    );
                                }
                                if let Ok(mut error) = ACTUALS_ERROR.lock() {
                                    *error = None;
                                }
                            }
                            Err(err) => {
                                log::warn!("economic calendar actuals: {err}");
                                actuals_paused_until = Some(Instant::now() + ACTUAL_BACKOFF);
                                if let Ok(mut error) = ACTUALS_ERROR.lock() {
                                    *error = Some(err);
                                }
                            }
                        }
                    }
                    std::thread::sleep(POLL);
                    waited += POLL;
                }
            });
    });
}

/// Whether the web calendar should be read now for actual figures (see the module notes).
fn actuals_due(last: Option<Instant>) -> bool {
    if ACTUALS_REQUESTED.load(Ordering::Relaxed) {
        return true;
    }
    let now = chrono::Utc::now().timestamp_millis();
    let events = data::calendar::events();
    let just_released = events.iter().any(|e| {
        matches!(
            e.impact,
            data::calendar::Impact::High | data::calendar::Impact::Medium
        ) && e.awaits_actual(now - ACTUAL_DELAY_MS)
            && e.time_ms >= now - ACTUAL_WINDOW_MS
    });
    if just_released {
        return true;
    }
    let missing = events
        .iter()
        .any(|e| e.awaits_actual(now) && e.time_ms >= now - 86_400_000);
    missing && last.is_none_or(|at| at.elapsed() >= REFRESH)
}

async fn fetch_actuals(client: &reqwest::Client) -> Result<usize, String> {
    let html = get(client, data::calendar::WEB_THIS_WEEK).await?;
    let released = data::calendar::parse_web(&html).map_err(|_| {
        "forexfactory.com did not return the calendar (blocked or changed)".to_owned()
    })?;
    Ok(data::calendar::merge_actuals(&released))
}

async fn fetch(client: &reqwest::Client) -> Result<(), String> {
    let now_ms = chrono::Utc::now().timestamp_millis();
    let this_week = get(client, data::calendar::FEED_THIS_WEEK).await?;
    data::calendar::merge_week(data::calendar::parse_feed(&this_week)?, now_ms);
    // next week is published late in the week; a 404 before that is normal
    if let Ok(next_week) = get(client, data::calendar::FEED_NEXT_WEEK).await
        && let Ok(events) = data::calendar::parse_feed(&next_week)
        && !events.is_empty()
    {
        data::calendar::merge_week(events, now_ms);
    }
    log::info!(
        "economic calendar updated ({} events)",
        data::calendar::events().len()
    );
    Ok(())
}

async fn get(client: &reqwest::Client, url: &str) -> Result<String, String> {
    let response = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("network error: {e}"))?;
    let status = response.status();
    if !status.is_success() {
        return Err(if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
            "Forex Factory rate limit, retrying later".to_owned()
        } else {
            format!("HTTP {status}")
        });
    }
    response.text().await.map_err(|e| e.to_string())
}
