//! Writes down what the Gold Plans see (`gold_live`) while no chart shows them.
//!
//! A chart does that for itself while it is open; the record is meant to be judged as a whole
//! later, and hours without a chart left holes in it. Once the plans have been used on this PC,
//! one quiet thread follows XAUUSDT's recorded trades and the other venues', reads each closed
//! minute exactly as the replay of the stored history does (`gold_history::Follower`) and keeps
//! it where no chart has.

use crate::{
    gold_history::{self, Follower},
    gold_venues,
    trade_recorder::agg,
};
use exchange::adapter::{
    AdapterHandles,
    aggtrades::{AggFrom, AggTrade},
    convert,
};
use exchange::{TickerInfo, clock};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const MIN: u64 = 60_000;
const DAY: u64 = 86_400_000;
/// The start of the app belongs to the charts.
const START_DELAY: Duration = Duration::from_secs(40);
/// Calendar days read before the first live minute: five trading days and a weekend.
const WARM_UP_DAYS: u64 = 8;
/// After a minute closes its last trades are on their way (the venues' files: every 2 s).
const SETTLE_MS: u64 = 3_200;
/// Later than this after its close a minute is no longer live (`gold_live`): just read.
const LATE_MS: u64 = 9_000;
/// Further behind (the PC slept): from the start again, holes first.
const LOST_MS: u64 = 10 * MIN;
/// Pages of 1000 trades asked for at most to close holes, and the pause between two.
const MAX_PAGES: usize = 900;
const PAGE_PAUSE: Duration = Duration::from_millis(350);

static ACTIVE: AtomicBool = AtomicBool::new(false);

/// Whether it runs: the trades of XAUUSDT and of the other venues are then needed without a
/// chart too.
pub fn active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

/// Starts it once the plans have been used here (called every 2 s; cheap).
pub fn keep_running(handles: &AdapterHandles) {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if STARTED.load(Ordering::Relaxed)
        || !crate::trade_recorder::enabled()
        || !gold_history::is_used()
    {
        return;
    }
    STARTED.store(true, Ordering::Relaxed);
    ACTIVE.store(true, Ordering::Relaxed);
    let handles = handles.clone();
    let _ = std::thread::Builder::new()
        .name("gold-watch".into())
        .spawn(move || {
            std::thread::sleep(START_DELAY);
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            loop {
                if let Err(why) = runtime.block_on(follow(&handles)) {
                    log::info!("gold watch: {why}");
                }
                std::thread::sleep(Duration::from_secs(30));
            }
        });
}

fn source() -> TickerInfo {
    TickerInfo::new(convert::source_ticker(), 0.01, 0.001, None)
}

/// The holes in trades sorted by ID: (first missing, first held after it).
fn holes(trades: &[AggTrade]) -> Vec<(u64, u64)> {
    trades
        .windows(2)
        .filter(|pair| pair[1].id > pair[0].id + 1)
        .map(|pair| (pair[0].id + 1, pair[1].id))
        .collect()
}

/// Fetches what the recorder missed since yesterday; older days come as Binance's day files.
async fn close_holes(handles: &AdapterHandles) {
    let info = source();
    let now = clock::now_ms();
    let from = (now / DAY).saturating_sub(1) * DAY;
    let held = agg::load(&info.ticker, from, now + MIN);
    let mut pages = 0;
    // (the hole up to the first trade held since yesterday is a chart's or a day file's to fill)
    for (first, end) in holes(&held).into_iter().rev() {
        let mut next = first;
        while next < end && pages < MAX_PAGES {
            pages += 1;
            let Ok(page) = handles.fetch_agg_trades(info, AggFrom::Id(next)).await else {
                return;
            };
            let Some(last) = page.last().map(|t| t.id).filter(|id| *id >= next) else {
                break;
            };
            agg::keep(
                &info.ticker,
                page.into_iter().filter(|t| t.id < end).collect(),
            );
            next = last + 1;
            tokio::time::sleep(PAGE_PAUSE).await;
        }
    }
    if pages > 0 {
        log::info!("gold watch: {pages} pages of missed XAUUSDT trades fetched");
        agg::flush();
    }
}

async fn follow(handles: &AdapterHandles) -> Result<(), String> {
    let ticker = convert::source_ticker();
    if convert::cfd_closed(clock::now_ms()) {
        tokio::time::sleep(Duration::from_secs(30)).await;
        return Ok(());
    }
    close_holes(handles).await;
    let started = std::time::Instant::now();
    let mut follower = Follower::default();
    let today = clock::now_ms() / DAY;
    for day in today - WARM_UP_DAYS..today {
        follower.read_day(day)?;
    }
    // the day so far, up to the last closed minute
    let mut next = clock::now_ms() / MIN * MIN;
    let trades = agg::load(&ticker, today * DAY, next);
    follower.read(&trades, &gold_history::other_venues(today * DAY, next));
    drop(trades);
    log::info!(
        "gold watch: follows the plans from {next} on ({} minutes read in {} ms, ready: {})",
        follower.minutes(),
        started.elapsed().as_millis(),
        !follower.is_cold()
    );
    let mut kept = 0u32;
    loop {
        let now = clock::now_ms();
        let due = next + MIN + SETTLE_MS;
        if now < due {
            tokio::time::sleep(Duration::from_millis(due - now)).await;
            continue;
        }
        if now > next + LOST_MS {
            return Err("fell behind, starting over".into());
        }
        if convert::cfd_closed(next) {
            return Ok(());
        }
        let end = next + MIN;
        let mut trades = agg::load(&ticker, next, now + MIN);
        // a trade of the next minute shows that all of this one are in
        let whole = trades.last().is_some_and(|t| t.time >= end);
        if !whole && now < end + LATE_MS {
            tokio::time::sleep(Duration::from_millis(700)).await;
            continue;
        }
        trades.retain(|t| t.time < end);
        let others = gold_history::other_venues(next, end);
        if whole && !follower.is_cold() {
            kept += follower.note(&trades, &others);
        } else {
            follower.read(&trades, &others);
        }
        next = end;
        if next % (60 * MIN) == 0 {
            log::info!("gold watch: {kept} closed bars written down that no chart had");
            kept = 0;
        }
    }
}

/// The venues it needs: as a gold chart.
pub fn wanted_venues() -> Vec<usize> {
    if active() {
        gold_venues::wanted(gold_venues::Market::Gold)
    } else {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn holes_between_trade_ids() {
        let trades: Vec<_> = [1u64, 2, 5, 6, 9]
            .into_iter()
            .map(|id| AggTrade {
                id,
                time: id,
                price: 1.0,
                qty: 1.0,
                is_sell: false,
            })
            .collect();
        assert_eq!(holes(&trades), [(3, 5), (7, 9)]);
        assert!(holes(&trades[..2]).is_empty());
    }
}
