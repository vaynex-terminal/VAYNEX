//! Higher-time-frame bars for indicators (Pine `request.security` / MT5 `iHigh(_Symbol, PERIOD_D1, i)`).
//! The host fetches M5 / M15 / H1 / H4 / D1 / W1 bars per instrument and stores them here; the
//! `htf.value(tf, field, ago)` intrinsic reads them by the evaluated bar's time, so a script on a
//! 1-minute chart gets 14 real daily ranges for its ADR instead of the few days the chart loaded.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, RwLock};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HtfBar {
    /// Open time, Unix ms.
    pub time: i64,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: f64,
}

type Store = RwLock<HashMap<(u64, u64), Arc<Vec<HtfBar>>>>;

fn store() -> &'static Store {
    static STORE: OnceLock<Store> = OnceLock::new();
    STORE.get_or_init(Default::default)
}

fn versions() -> &'static RwLock<HashMap<u64, u64>> {
    static VERSIONS: OnceLock<RwLock<HashMap<u64, u64>>> = OnceLock::new();
    VERSIONS.get_or_init(Default::default)
}

static NEXT_VERSION: AtomicU64 = AtomicU64::new(1);

/// Replace one instrument's bars of one time frame (ascending by time).
pub fn set_bars(instrument_key: u64, tf_ms: u64, bars: Vec<HtfBar>) {
    // calendar months are built once from the daily bars (not on every read)
    let months = (tf_ms == DAY_MS).then(|| Arc::new(months_of(&bars)));
    if let Ok(mut store) = store().write() {
        store.insert((instrument_key, tf_ms), Arc::new(bars));
        if let Some(months) = months {
            store.insert((instrument_key, MONTH_KEY), months);
        }
    }
    if let Ok(mut versions) = versions().write() {
        versions.insert(instrument_key, NEXT_VERSION.fetch_add(1, Ordering::Relaxed));
    }
}

/// Replace the bars without telling the charts (only the forming bar moved): indicators read the
/// new values on their next evaluation, nothing is rebuilt.
pub fn set_bars_quiet(instrument_key: u64, tf_ms: u64, bars: Vec<HtfBar>) {
    let months = (tf_ms == DAY_MS).then(|| Arc::new(months_of(&bars)));
    if let Ok(mut store) = store().write() {
        store.insert((instrument_key, tf_ms), Arc::new(bars));
        if let Some(months) = months {
            store.insert((instrument_key, MONTH_KEY), months);
        }
    }
}

pub fn bars(instrument_key: u64, tf_ms: u64) -> Option<Arc<Vec<HtfBar>>> {
    store().read().ok()?.get(&(instrument_key, tf_ms)).cloned()
}

/// Changes whenever any of the instrument's bars are replaced (0 = none stored yet).
pub fn version(instrument_key: u64) -> u64 {
    versions()
        .read()
        .ok()
        .and_then(|versions| versions.get(&instrument_key).copied())
        .unwrap_or(0)
}

/// Earliest bar time scripts asked for, per (instrument, time frame), and the
/// instruments whose fetch should run again because of a new request.
fn demands() -> &'static RwLock<(HashMap<(u64, u64), i64>, Vec<u64>)> {
    static DEMANDS: OnceLock<RwLock<(HashMap<(u64, u64), i64>, Vec<u64>)>> = OnceLock::new();
    DEMANDS.get_or_init(Default::default)
}

/// A script needs bars of `tf_ms` back to `from` (e.g. intrabars for the whole chart).
pub fn request_coverage(instrument_key: u64, tf_ms: u64, from: i64) {
    if let Ok(mut demands) = demands().write() {
        let entry = demands.0.entry((instrument_key, tf_ms)).or_insert(i64::MAX);
        if from < *entry {
            *entry = from;
            if !demands.1.contains(&instrument_key) {
                demands.1.push(instrument_key);
            }
        }
    }
}

/// Earliest time asked for, if any.
pub fn coverage_from(instrument_key: u64, tf_ms: u64) -> Option<i64> {
    demands()
        .read()
        .ok()?
        .0
        .get(&(instrument_key, tf_ms))
        .copied()
}

/// True once after a new coverage request for this instrument.
pub fn take_pending(instrument_key: u64) -> bool {
    let Ok(mut demands) = demands().write() else {
        return false;
    };
    let before = demands.1.len();
    demands.1.retain(|key| *key != instrument_key);
    demands.1.len() != before
}

/// Calendar-month code ("M" / "MN" / "1M"): built from the daily bars.
pub fn is_month(code: &str) -> bool {
    matches!(
        code.trim().to_ascii_uppercase().as_str(),
        "M" | "MN" | "MN1" | "1M"
    )
}

/// Bars of a time frame code for an instrument; "M" is aggregated from D1 by UTC month.
pub fn bars_for(instrument_key: u64, code: &str) -> Option<Arc<Vec<HtfBar>>> {
    if is_month(code) {
        return bars(instrument_key, MONTH_KEY);
    }
    bars(instrument_key, timeframe_ms(code)?)
}

const DAY_MS: u64 = 86_400_000;
/// Store key of the month bars aggregated from D1.
const MONTH_KEY: u64 = u64::MAX;

fn months_of(days: &[HtfBar]) -> Vec<HtfBar> {
    let mut months: Vec<HtfBar> = Vec::new();
    let mut current: Option<(i64, i64)> = None;
    for day in days {
        let ym = year_month(day.time);
        match (current, months.last_mut()) {
            (Some(key), Some(month)) if key == ym => {
                month.high = month.high.max(day.high);
                month.low = month.low.min(day.low);
                month.close = day.close;
                month.volume += day.volume;
            }
            _ => {
                months.push(*day);
                current = Some(ym);
            }
        }
    }
    months
}

pub fn field(bar: &HtfBar, name: &str) -> Option<f64> {
    Some(match name {
        "open" => bar.open,
        "high" => bar.high,
        "low" => bar.low,
        "close" => bar.close,
        "volume" => bar.volume,
        "hl2" => (bar.high + bar.low) / 2.0,
        "range" => bar.high - bar.low,
        _ => return None,
    })
}

/// Values of `field` for bars `from_ago..=to_ago` before the bar containing `time`; None when
/// any bar in the range is missing.
pub fn range_values(
    bars: &[HtfBar],
    time: i64,
    from_ago: usize,
    to_ago: usize,
    name: &str,
) -> Option<Vec<f64>> {
    let containing = bars
        .partition_point(|bar| bar.time <= time)
        .checked_sub(1)?;
    if to_ago < from_ago || to_ago > containing {
        return None;
    }
    (from_ago..=to_ago)
        .map(|ago| field(&bars[containing - ago], name))
        .collect()
}

/// (year, month) of a Unix-ms time, UTC (civil-from-days).
pub fn year_month(ms: i64) -> (i64, i64) {
    let days = ms.div_euclid(86_400_000) + 719_468;
    let era = days.div_euclid(146_097);
    let doe = days - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month)
}

/// "5" / "M5", "15" / "M15", "60" / "H1", "240" / "H4", "D" / "D1", "W" / "W1".
pub fn timeframe_ms(code: &str) -> Option<u64> {
    Some(match code.trim().to_ascii_uppercase().as_str() {
        "1" | "M1" | "1M_" => 60_000,
        "5" | "M5" | "5M" => 300_000,
        "15" | "M15" | "15M" => 900_000,
        "60" | "H1" | "1H" => 3_600_000,
        "240" | "H4" | "4H" => 14_400_000,
        "D" | "D1" | "1D" => 86_400_000,
        "W" | "W1" | "1W" => 604_800_000,
        _ => return None,
    })
}

/// The bar `ago` bars before the one containing `time` (0 = that bar itself).
pub fn bar_at(bars: &[HtfBar], time: i64, ago: usize) -> Option<HtfBar> {
    let containing = bars
        .partition_point(|bar| bar.time <= time)
        .checked_sub(1)?;
    bars.get(containing.checked_sub(ago)?).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar(time: i64, high: f64) -> HtfBar {
        HtfBar {
            time,
            open: 0.0,
            high,
            low: 0.0,
            close: 0.0,
            volume: 0.0,
        }
    }

    #[test]
    fn bar_at_counts_back_from_the_bar_containing_the_time() {
        let bars = [bar(0, 1.0), bar(100, 2.0), bar(200, 3.0)];
        assert_eq!(bar_at(&bars, 150, 0).map(|b| b.high), Some(2.0));
        assert_eq!(bar_at(&bars, 150, 1).map(|b| b.high), Some(1.0));
        assert_eq!(bar_at(&bars, 200, 0).map(|b| b.high), Some(3.0));
        assert_eq!(bar_at(&bars, 150, 2), None);
        assert_eq!(bar_at(&bars, -1, 0), None);
    }

    #[test]
    fn months_and_ranges() {
        // 2026-01-30, 01-31, 02-01, 02-02 (UTC days)
        let day = 86_400_000i64;
        let jan30 = 20_483 * day;
        assert_eq!(year_month(jan30), (2026, 1));
        assert_eq!(year_month(jan30 + 2 * day), (2026, 2));
        let bars: Vec<HtfBar> = (0..4)
            .map(|i| HtfBar {
                time: jan30 + i * day,
                open: i as f64,
                high: 10.0 + i as f64,
                low: 5.0 - i as f64,
                close: 0.0,
                volume: 1.0,
            })
            .collect();
        assert_eq!(
            range_values(&bars, jan30 + 3 * day, 1, 2, "high"),
            Some(vec![12.0, 11.0])
        );
        assert_eq!(range_values(&bars, jan30 + 3 * day, 1, 5, "high"), None);
    }

    #[test]
    fn timeframe_codes() {
        assert_eq!(timeframe_ms("D"), Some(86_400_000));
        assert_eq!(timeframe_ms("h4"), Some(14_400_000));
        assert_eq!(timeframe_ms("x"), None);
    }
}
