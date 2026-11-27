//! Chart history downloaded once on a new PC (the public build carries none of it: Yahoo's and
//! Dukascopy's data may be used, not handed on). The same markets the private build packs
//! (tools/bundle_history.py): each market's daily history from Yahoo and gold's day files from
//! Dukascopy, one request at a time, kept in the data folder's caches; after that every chart
//! opens its old bars at once, as the packed build does.

use crate::Timeframe;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

/// This build carries the history in the program (no download needed).
pub const BUNDLED: bool = cfg!(feature = "bundled-history");

/// The markets whose old days come from Yahoo (as the packed bundle).
pub const YAHOO: [&str; 29] = [
    "SI=F", "TSLA", "AMZN", "NVDA", "META", "GOOGL", "AAPL", "MSFT", "^NDX", "^GSPC", "^N225",
    "^DJI", "CL=F", "BZ=F", "NG=F", "EURUSD=X", "GBPUSD=X", "JPY=X", "AUDUSD=X", "BRLUSD=X",
    "CADUSD=X", "CHFUSD=X", "JPYUSD=X", "TRYUSD=X", "USDBRL=X", "BTC-USD", "ETH-USD", "XRP-USD",
    "SOL-USD",
];

/// The download's progress, for the progress card.
pub struct Progress {
    pub running: AtomicBool,
    pub done: AtomicUsize,
    pub total: AtomicUsize,
    pub failed: AtomicUsize,
    pub label: Mutex<String>,
}

pub static PROGRESS: Progress = Progress {
    running: AtomicBool::new(false),
    done: AtomicUsize::new(0),
    total: AtomicUsize::new(0),
    failed: AtomicUsize::new(0),
    label: Mutex::new(String::new()),
};

fn set_label(text: &str) {
    if let Ok(mut l) = PROGRESS.label.lock() {
        text.clone_into(&mut l);
    }
}

/// (done, total, current market) while the download runs.
pub fn progress() -> Option<(usize, usize, String)> {
    PROGRESS.running.load(Ordering::Relaxed).then(|| {
        (
            PROGRESS.done.load(Ordering::Relaxed),
            PROGRESS.total.load(Ordering::Relaxed),
            PROGRESS.label.lock().map(|l| l.clone()).unwrap_or_default(),
        )
    })
}

/// Download everything; returns (markets loaded, failed). Gentle: one request at a time with a
/// pause, so neither source sees a burst.
pub async fn run() -> (usize, usize) {
    let now = crate::clock::now_ms();
    let year_now = chrono::DateTime::from_timestamp_millis(now as i64)
        .map_or(2026, |d| chrono::Datelike::year(&d));
    // finished years only (one day file each); the running year loads with the chart itself
    let gold_years: Vec<i32> = (super::dukascopy::GOLD.first_year as i32..year_now).collect();
    PROGRESS
        .total
        .store(YAHOO.len() + gold_years.len(), Ordering::Relaxed);
    PROGRESS.done.store(0, Ordering::Relaxed);
    PROGRESS.failed.store(0, Ordering::Relaxed);
    PROGRESS.running.store(true, Ordering::Relaxed);

    for symbol in YAHOO {
        set_label(symbol);
        if super::yahoo::klines(symbol, Timeframe::D1, 0, now, 0.01)
            .await
            .is_err()
        {
            PROGRESS.failed.fetch_add(1, Ordering::Relaxed);
        }
        PROGRESS.done.fetch_add(1, Ordering::Relaxed);
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
    for year in gold_years {
        set_label(&format!("Gold {year}"));
        let from = chrono::NaiveDate::from_ymd_opt(year, 1, 1)
            .and_then(|d| d.and_hms_opt(0, 0, 0))
            .map_or(0, |d| d.and_utc().timestamp_millis() as u64);
        let to = chrono::NaiveDate::from_ymd_opt(year + 1, 1, 1)
            .and_then(|d| d.and_hms_opt(0, 0, 0))
            .map_or(now, |d| (d.and_utc().timestamp_millis() as u64).min(now));
        if super::dukascopy::klines_of(
            super::dukascopy::GOLD,
            Timeframe::D1,
            from,
            to,
            crate::TradingDay::Utc,
        )
        .await
        .is_err()
        {
            PROGRESS.failed.fetch_add(1, Ordering::Relaxed);
        }
        PROGRESS.done.fetch_add(1, Ordering::Relaxed);
        tokio::time::sleep(Duration::from_millis(700)).await;
    }
    PROGRESS.running.store(false, Ordering::Relaxed);
    let failed = PROGRESS.failed.load(Ordering::Relaxed);
    (PROGRESS.total.load(Ordering::Relaxed) - failed, failed)
}
