//! Keeps the indicator engine's higher-time-frame store (`data::htf`) filled for every symbol on
//! a chart: M5 / M15 / H1 / H4 / D1 / W1, 600 bars each (1500 daily) (what the MT5 indicator scans), fetched
//! from the symbol's own exchange and refreshed every five minutes.

use exchange::adapter::AdapterHandles;
use exchange::{TickerInfo, Timeframe, UnixMs};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const BARS: u64 = 600;
/// Daily bars reach about four years back: monthly levels (built from them) and untouched older
/// highs / lows need the history; one request of 1500 bars.
const DAILY_BARS: u64 = 1500;
const REFRESH: Duration = Duration::from_secs(300);
/// At most this many bars of one time frame for a script's request (two weeks of M1).
const MAX_DEMANDED_BARS: u64 = 20_000;
/// Bars per request when fetching a long range.
const WINDOW_BARS: u64 = 900;
const TIMEFRAMES: [Timeframe; 7] = [
    Timeframe::M1,
    Timeframe::M5,
    Timeframe::M15,
    Timeframe::H1,
    Timeframe::H4,
    Timeframe::D1,
    Timeframe::W1,
];

fn last_fetch() -> &'static Mutex<HashMap<u64, Instant>> {
    static LAST: OnceLock<Mutex<HashMap<u64, Instant>>> = OnceLock::new();
    LAST.get_or_init(Default::default)
}

/// True (and marks it as started) when this symbol's bars are missing or older than REFRESH.
pub fn claim_due(info: &TickerInfo, now: Instant) -> bool {
    let key = data::htf_key(info);
    let Ok(mut last) = last_fetch().lock() else {
        return false;
    };
    // a script asked for more history of a time frame: fetch again now
    let asked = data::htf::take_pending(key);
    match last.get(&key) {
        Some(at) if !asked && now.duration_since(*at) < REFRESH => false,
        _ => {
            last.insert(key, now);
            true
        }
    }
}

/// Fetch every time frame and store it; failures leave the previous bars in place.
pub async fn fetch(handles: AdapterHandles, info: TickerInfo) {
    let key = data::htf_key(&info);
    let now = UnixMs::now().as_u64();
    for timeframe in TIMEFRAMES {
        let tf_ms = timeframe.to_milliseconds();
        let bars = if timeframe == Timeframe::D1 {
            DAILY_BARS
        } else {
            BARS
        };
        let mut from = now.saturating_sub(bars * tf_ms);
        // Pine scripts may need more (request.security_lower_tf over the whole chart)
        if let Some(asked) = data::htf::coverage_from(key, tf_ms) {
            let asked = (asked.max(0) as u64).max(now.saturating_sub(MAX_DEMANDED_BARS * tf_ms));
            from = from.min(asked);
        }
        let fetched = if (now - from) / tf_ms > BARS + 300 {
            // long ranges in windows the exchanges accept
            let mut all = Vec::new();
            let mut start = from;
            let mut failed = None;
            while start < now {
                let end = (start + WINDOW_BARS * tf_ms).min(now + tf_ms);
                match handles
                    .fetch_klines(
                        info,
                        timeframe,
                        Some((UnixMs::new(start), UnixMs::new(end))),
                    )
                    .await
                {
                    Ok(klines) => all.extend(klines),
                    Err(error) => {
                        failed = Some(error);
                        break;
                    }
                }
                start = end;
            }
            match failed {
                Some(error) if all.is_empty() => Err(error),
                _ => Ok(all),
            }
        } else {
            handles
                .fetch_klines(
                    info,
                    timeframe,
                    Some((UnixMs::new(from), UnixMs::new(now + tf_ms))),
                )
                .await
        };
        match fetched {
            Ok(klines) if !klines.is_empty() => {
                let mut bars: Vec<data::htf::HtfBar> = klines
                    .iter()
                    .map(|k| data::htf::HtfBar {
                        time: k.time.as_u64() as i64,
                        open: k.open.to_f64(),
                        high: k.high.to_f64(),
                        low: k.low.to_f64(),
                        close: k.close.to_f64(),
                        volume: k.volume.total().to_f64(),
                    })
                    .collect();
                bars.sort_by_key(|bar| bar.time);
                bars.dedup_by_key(|bar| bar.time);
                log::debug!("htf {timeframe}: {} bars for {:?}", bars.len(), info.ticker);
                let previous = data::htf::bars(key, tf_ms);
                let (merged, closed_changed) =
                    merge_htf(previous.as_deref().map(Vec::as_slice), bars, tf_ms, now);
                if closed_changed {
                    data::htf::set_bars(key, tf_ms, merged);
                } else {
                    data::htf::set_bars_quiet(key, tf_ms, merged);
                }
            }
            Ok(_) => log::debug!("htf {timeframe}: no bars for {:?}", info.ticker),
            Err(error) => log::warn!(
                "htf {timeframe} fetch failed for {:?}: {error}",
                info.ticker
            ),
        }
    }
}

/// The fetched bars merged into the stored ones: closed bars already stored stay as they are (a
/// CFD's history does not move with today's offset), older stored bars before the fetch stay, the
/// forming bar is the fetched one. Also whether any closed bar is new.
fn merge_htf(
    previous: Option<&[data::htf::HtfBar]>,
    fetched: Vec<data::htf::HtfBar>,
    tf_ms: u64,
    now: u64,
) -> (Vec<data::htf::HtfBar>, bool) {
    let Some(previous) = previous.filter(|p| !p.is_empty()) else {
        return (fetched, true);
    };
    let closed = |bar: &data::htf::HtfBar| bar.time.max(0) as u64 + tf_ms <= now;
    let first_fetched = fetched.first().map_or(i64::MAX, |b| b.time);
    let mut out: Vec<data::htf::HtfBar> = previous
        .iter()
        .copied()
        .filter(|b| b.time < first_fetched)
        .collect();
    let mut changed = false;
    for bar in fetched {
        match previous.binary_search_by_key(&bar.time, |b| b.time) {
            // the newest stored bar was stored while it was forming: its final values replace it
            Ok(i) if i + 1 < previous.len() && closed(&previous[i]) && closed(&bar) => {
                out.push(previous[i])
            }
            Ok(_) => {
                // the forming bar, or one that just closed: closing is news
                changed |= closed(&bar);
                out.push(bar);
            }
            Err(_) => {
                changed |= closed(&bar);
                out.push(bar);
            }
        }
    }
    (out, changed)
}

#[cfg(test)]
mod tests {
    use super::merge_htf;
    use data::htf::HtfBar;

    fn bar(time: i64, close: f64) -> HtfBar {
        HtfBar {
            time,
            open: close,
            high: close,
            low: close,
            close,
            volume: 1.0,
        }
    }

    #[test]
    fn closed_bars_stay_and_only_a_new_closed_bar_is_news() {
        let stored = vec![bar(0, 10.0), bar(10, 11.0), bar(20, 12.0)];
        // refetched 25 ms in: bar 20 still forming, bars 0 / 10 shifted by an offset drift
        let (merged, changed) = merge_htf(
            Some(&stored),
            vec![bar(0, 10.5), bar(10, 11.5), bar(20, 12.7)],
            10,
            25,
        );
        assert!(!changed);
        assert_eq!(merged[0].close, 10.0);
        assert_eq!(merged[1].close, 11.0);
        assert_eq!(merged[2].close, 12.7);
        // 35 ms in: bar 20 closed and bar 30 started
        let (merged, changed) = merge_htf(
            Some(&merged),
            vec![bar(10, 11.5), bar(20, 12.8), bar(30, 13.0)],
            10,
            35,
        );
        assert!(changed);
        assert_eq!(merged.len(), 4);
        assert_eq!(merged[1].close, 11.0);
    }
}
