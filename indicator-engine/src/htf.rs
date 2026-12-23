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

/// Volume another venue adds to an instrument's bars (gold: the perpetuals the footprint merges),
/// in steps of `VENUE_STEP_MS` from `from` on; NaN where it is not known.
#[derive(Debug, Clone, PartialEq)]
pub struct VenueVolume {
    pub from: i64,
    pub volume: Vec<f64>,
}

pub const VENUE_STEP_MS: i64 = 300_000;
/// A venue counts once this many hours of it are known: its usual share is taken from them.
const VENUE_MIN_HOURS: usize = 20;

impl VenueVolume {
    /// The volume in `[from, to)`, and the share of that time it is known for.
    fn sum(&self, from: i64, to: i64) -> (f64, f64) {
        let (mut volume, mut known, mut steps) = (0.0, 0u32, 0u32);
        let mut t = from.div_euclid(VENUE_STEP_MS) * VENUE_STEP_MS;
        while t < to {
            steps += 1;
            let value = usize::try_from((t - self.from).div_euclid(VENUE_STEP_MS))
                .ok()
                .and_then(|i| self.volume.get(i))
                .filter(|v| v.is_finite());
            if let Some(value) = value {
                volume += value;
                known += 1;
            }
            t += VENUE_STEP_MS;
        }
        (volume, f64::from(known) / f64::from(steps.max(1)))
    }

    /// Its volume against the instrument's own, over the hours known in full of days that are
    /// over (so it moves once a day, and zones with it).
    fn share(&self, hours: &[HtfBar]) -> Option<f64> {
        let end = self.from + self.volume.len() as i64 * VENUE_STEP_MS;
        let today = now_ms().div_euclid(DAY_MS as i64) * DAY_MS as i64;
        let (mut theirs, mut own, mut count) = (0.0, 0.0, 0);
        for bar in hours
            .iter()
            .filter(|b| b.time >= self.from && b.time < end.min(today))
        {
            let (volume, known) = self.sum(bar.time, bar.time + H1_MS);
            if known >= 1.0 {
                theirs += volume;
                own += bar.volume;
                count += 1;
            }
        }
        (count >= VENUE_MIN_HOURS && own > 0.0).then(|| theirs / own)
    }
}

fn now_ms() -> i64 {
    crate::now_ms()
}

type Venues = HashMap<u64, (u64, Arc<Vec<VenueVolume>>)>;

fn venues() -> &'static RwLock<Venues> {
    static VENUES: OnceLock<RwLock<Venues>> = OnceLock::new();
    VENUES.get_or_init(Default::default)
}

/// Replaces what other venues add to the instrument's volume (`bars_for`). `history`: closed bars
/// change, so charts compute again.
pub fn set_venue_volume(instrument_key: u64, volumes: Vec<VenueVolume>, history: bool) {
    if let Ok(mut venues) = venues().write() {
        let version = NEXT_VERSION.fetch_add(1, Ordering::Relaxed);
        venues.insert(instrument_key, (version, Arc::new(volumes)));
    }
    if history && let Ok(mut versions) = versions().write() {
        versions.insert(instrument_key, NEXT_VERSION.fetch_add(1, Ordering::Relaxed));
    }
}

/// `bars` with the venues' volume added. Where a venue's is not known, the bar's own volume
/// times the venue's usual share stands in: without it, bars would look quiet before the first
/// day held and in every gap.
fn add_venues(bars: &[HtfBar], span: i64, venues: &[(&VenueVolume, f64)], now: i64) -> Vec<HtfBar> {
    let mut out = bars.to_vec();
    for (i, bar) in out.iter_mut().enumerate() {
        let next = bars.get(i + 1).map_or(i64::MAX, |b| b.time);
        let end = (bar.time + span).min(next).min(now.max(bar.time + 1));
        let own = bar.volume;
        for (venue, share) in venues {
            let (volume, known) = venue.sum(bar.time, end);
            bar.volume += volume + own * share * (1.0 - known);
        }
    }
    out
}

/// The instrument's bars with the other venues' volume, where it has any.
fn merged_bars(instrument_key: u64, tf_ms: u64) -> Option<Arc<Vec<HtfBar>>> {
    let raw = bars(instrument_key, tf_ms)?;
    let Some((version, venues)) = venues()
        .read()
        .ok()
        .and_then(|v| v.get(&instrument_key).cloned())
        .filter(|(_, v)| !v.is_empty())
    else {
        return Some(raw);
    };
    type Merged = HashMap<(u64, u64), (Arc<Vec<HtfBar>>, u64, Arc<Vec<HtfBar>>)>;
    static MERGED: OnceLock<RwLock<Merged>> = OnceLock::new();
    let store = MERGED.get_or_init(Default::default);
    if let Some((of, at, merged)) = store.read().ok()?.get(&(instrument_key, tf_ms))
        && *at == version
        && Arc::ptr_eq(of, &raw)
    {
        return Some(Arc::clone(merged));
    }
    let merged = if tf_ms == MONTH_KEY {
        Arc::new(months_of(&*merged_bars(instrument_key, DAY_MS)?))
    } else {
        let hours = bars(instrument_key, H1_MS as u64)?;
        let shares: Vec<_> = venues
            .iter()
            .filter_map(|venue| Some((venue, venue.share(&hours)?)))
            .collect();
        // the parallel daily calendars' keys are no durations
        let span = if tf_ms <= 7 * DAY_MS { tf_ms } else { DAY_MS };
        Arc::new(add_venues(&raw, span as i64, &shares, now_ms()))
    };
    if let Ok(mut store) = store.write() {
        store.insert((instrument_key, tf_ms), (raw, version, Arc::clone(&merged)));
    }
    Some(merged)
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
    // HVN asks for several fields of the same already-covered period on every
    // preview. Only a genuinely earlier request needs the global write lock.
    if coverage_from(instrument_key, tf_ms).is_some_and(|known| known <= from) {
        return;
    }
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

/// Bars of a time frame code for an instrument; "M" is aggregated from D1 by UTC month. Volume
/// counts the other venues' (`set_venue_volume`).
pub fn bars_for(instrument_key: u64, code: &str) -> Option<Arc<Vec<HtfBar>>> {
    if is_month(code) {
        return merged_bars(instrument_key, MONTH_KEY);
    }
    merged_bars(instrument_key, timeframe_ms(code)?)
}

const DAY_MS: u64 = 86_400_000;
/// Store key of the month bars aggregated from D1.
const MONTH_KEY: u64 = u64::MAX;
/// Keys for parallel gold CFD calendars. These identify daily series, rather than durations.
pub const GOLD_DAILY_NY: u64 = MONTH_KEY - 1;
pub const GOLD_DAILY_LONDON: u64 = MONTH_KEY - 2;
pub const GOLD_DAILY_GMT0: u64 = MONTH_KEY - 3;
pub const GOLD_DAILY_WEEKDAYS: u64 = MONTH_KEY - 4;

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
        "30" | "M30" | "30M" => 1_800_000,
        "60" | "H1" | "1H" => 3_600_000,
        "240" | "H4" | "4H" => 14_400_000,
        "D" | "D1" | "1D" => 86_400_000,
        "W" | "W1" | "1W" => 604_800_000,
        "GOLD-D-NY" => GOLD_DAILY_NY,
        "GOLD-D-LONDON" => GOLD_DAILY_LONDON,
        "GOLD-D-GMT0" => GOLD_DAILY_GMT0,
        "GOLD-D-WEEKDAYS" => GOLD_DAILY_WEEKDAYS,
        _ => return None,
    })
}

/// The high-volume nodes of the bars opening in `[from, to)`: each bar's volume spread evenly over the
/// `bin`-wide price bins it covers, smoothed over 3 bins; peaks at least 1.5 x the median of the occupied
/// bins, fullest first (as tools/parity/reaction_study.py measured them). Prices are bin middles.
pub fn hvn_peaks(bars: &[HtfBar], from: i64, to: i64, bin: f64) -> Vec<f64> {
    hvn_nodes(bars, from, to, bin)
        .into_iter()
        .map(|node| node.price)
        .collect()
}

/// A high-volume node (hvn_nodes): its peak price, its strength (the peak's smoothed volume / the
/// median occupied bin's) and the prices around it still at least half the peak's volume.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VolumeNode {
    pub price: f64,
    pub strength: f64,
    pub volume_share: f64,
    pub low: f64,
    pub high: f64,
}

/// hvn_peaks with each node's strength and extent, fullest first.
pub fn hvn_nodes(bars: &[HtfBar], from: i64, to: i64, bin: f64) -> Vec<VolumeNode> {
    if !(bin > 0.0) {
        return Vec::new();
    }
    let day: Vec<&HtfBar> = bars
        .iter()
        .filter(|b| b.time >= from && b.time < to && b.high >= b.low)
        .collect();
    if day.len() < 3 {
        return Vec::new();
    }
    let lo = day
        .iter()
        .map(|b| (b.low / bin).floor() as i64)
        .min()
        .unwrap_or(0);
    let hi = day
        .iter()
        .map(|b| (b.high / bin).floor() as i64)
        .max()
        .unwrap_or(0);
    let size = (hi - lo + 1) as usize;
    if size <= 2 || size > 20_000 {
        return Vec::new();
    }
    let mut hist = vec![0.0f64; size];
    for b in &day {
        let l = ((b.low / bin).floor() as i64 - lo) as usize;
        let h = ((b.high / bin).floor() as i64 - lo) as usize;
        let share = b.volume / (h - l + 1) as f64;
        for cell in &mut hist[l..=h] {
            *cell += share;
        }
    }
    let total_volume: f64 = hist.iter().sum();
    // numpy convolve(.., ones(3) / 3, "same"): the edges see a zero beyond
    let sm: Vec<f64> = (0..size)
        .map(|i| {
            let left = if i > 0 { hist[i - 1] } else { 0.0 };
            let right = if i + 1 < size { hist[i + 1] } else { 0.0 };
            (left + hist[i] + right) / 3.0
        })
        .collect();
    let mut occupied: Vec<f64> = sm.iter().copied().filter(|v| *v > 0.0).collect();
    if occupied.is_empty() {
        return Vec::new();
    }
    occupied.sort_by(f64::total_cmp);
    let m = occupied.len();
    let median = if m % 2 == 1 {
        occupied[m / 2]
    } else {
        (occupied[m / 2 - 1] + occupied[m / 2]) / 2.0
    };
    let mut peaks: Vec<usize> = (1..size - 1)
        .filter(|&i| sm[i] >= sm[i - 1] && sm[i] > sm[i + 1] && sm[i] >= 1.5 * median)
        .collect();
    peaks.sort_by(|a, b| sm[*b].total_cmp(&sm[*a]));
    let price = |i: usize| (i as i64 + lo) as f64 * bin + bin / 2.0;
    peaks
        .into_iter()
        .map(|i| {
            let half = sm[i] / 2.0;
            let mut a = i;
            while a > 0 && sm[a - 1] >= half {
                a -= 1;
            }
            let mut b = i;
            while b + 1 < size && sm[b + 1] >= half {
                b += 1;
            }
            VolumeNode {
                price: price(i),
                strength: sm[i] / median,
                volume_share: hist[a..=b].iter().sum::<f64>() / total_volume,
                low: price(a) - bin / 2.0,
                high: price(b) + bin / 2.0,
            }
        })
        .collect()
}

/// Value-area edges for an already completed profile range.
fn value_area(bars: &[HtfBar], bin: f64) -> Option<(f64, f64, f64)> {
    let low = bars.iter().map(|b| b.low).reduce(f64::min)?;
    let high = bars.iter().map(|b| b.high).reduce(f64::max)?;
    if !bin.is_finite() || bin <= 0.0 || !(high > low) {
        return None;
    }
    let base = (low / bin).floor() as i64;
    let size = ((high / bin).floor() as i64).checked_sub(base)? + 1;
    if !(3..=1024).contains(&size) {
        return None;
    }
    let mut volume = vec![0.0; size as usize];
    for bar in bars {
        if bar.high < bar.low || !bar.volume.is_finite() || bar.volume <= 0.0 {
            continue;
        }
        let first = ((bar.low / bin).floor() as i64 - base) as usize;
        let last = ((bar.high / bin).floor() as i64 - base) as usize;
        let per_row = bar.volume / (last - first + 1) as f64;
        for row in volume.get_mut(first..=last)? {
            *row += per_row;
        }
    }
    let peak = (0..volume.len())
        .rev()
        .max_by(|a, b| volume[*a].total_cmp(&volume[*b]))?;
    let target = volume.iter().sum::<f64>() * 0.7;
    if target <= 0.0 {
        return None;
    }
    let mut lower = peak;
    let mut upper = peak;
    let mut included = volume[peak];
    while included < target && (lower > 0 || upper + 1 < volume.len()) {
        let below = lower.checked_sub(1).map_or(-1.0, |i| volume[i]);
        let above = volume.get(upper + 1).copied().unwrap_or(-1.0);
        if above >= below {
            upper += 1;
            included += above;
        } else {
            lower -= 1;
            included += below;
        }
    }
    let price = |i: usize| (base as f64 + i as f64 + 0.5) * bin;
    Some((price(lower), price(upper), price(peak)))
}

fn complete_profile_bars(bars: &[HtfBar], from: i64, to: i64, step: i64) -> Option<&[HtfBar]> {
    let first = bars.partition_point(|bar| bar.time < from);
    let last = bars.partition_point(|bar| bar.time < to);
    let slice = &bars[first..last];
    let count = usize::try_from((to - from) / step).ok()?;
    (to > from
        && to - from == count as i64 * step
        && slice.len() == count
        && slice
            .iter()
            .enumerate()
            .all(|(i, bar)| bar.time == from + i as i64 * step))
    .then_some(slice)
}

#[derive(Clone, Copy)]
pub(crate) struct ProfileReaction {
    pub price: f64,
    pub origin: i64,
    pub touched: bool,
}

/// Wait for separation before the first touch. A breakout retest first has to trade
/// at the level from below, then close far enough above it, then touch again.
fn reaction_at(
    bars: &[HtfBar],
    level: f64,
    away: f64,
    breakout: bool,
    origin: i64,
) -> Option<ProfileReaction> {
    let mut side = 0;
    let mut first_touch = false;
    let mut broken_at = None;
    for bar in bars {
        if side == 0 {
            if (bar.close - level).abs() >= away {
                side = if bar.close > level { 1 } else { -1 };
            }
            continue;
        }
        let touches = bar.low <= level && level <= bar.high;
        if !first_touch {
            if touches {
                if (breakout && side > 0) || (!breakout && side < 0) {
                    return None;
                }
                if !breakout {
                    return Some(ProfileReaction {
                        price: level,
                        origin,
                        touched: true,
                    });
                }
                first_touch = true;
            } else if (bar.close - level) * f64::from(side) < 0.0 {
                side = 0;
            }
            continue;
        }
        if let Some(broken) = broken_at {
            if touches {
                return Some(ProfileReaction {
                    price: level,
                    origin: broken,
                    touched: true,
                });
            }
            if bar.close < level {
                broken_at = None;
            }
        } else if bar.close - level >= away {
            broken_at = Some(bar.time);
        }
    }
    let origin = if breakout { broken_at? } else { origin };
    Some(ProfileReaction {
        price: level,
        origin,
        touched: false,
    })
}

pub(crate) fn profile_reaction(key: u64, time: i64, kind: &str) -> Option<ProfileReaction> {
    let profile = match kind {
        "gold" => 0,
        "btc_val" => 1,
        "btc_vah" => 2,
        _ => return None,
    };
    // The three output fields share a result and only use closed input bars.
    // Same-bar preview ticks can reuse it until closed HTF data changes.
    type CacheKey = (u64, u64, i64, u8);
    std::thread_local! {
        static CACHE: std::cell::RefCell<Vec<(CacheKey, Option<ProfileReaction>)>> =
            const { std::cell::RefCell::new(Vec::new()) };
    }
    let revision = version(key);
    let cache_key = (key, revision, time, profile);
    if let Some(result) = CACHE.with(|cache| {
        cache
            .borrow()
            .iter()
            .rev()
            .find_map(|(key, value)| (*key == cache_key).then_some(*value))
    }) {
        return result;
    }
    let result = calculate_profile_reaction(key, time, profile == 0, profile == 2);
    if version(key) == revision {
        CACHE.with(|cache| {
            let mut cache = cache.borrow_mut();
            if cache.len() >= 16 {
                cache.remove(0);
            }
            cache.push((cache_key, result));
        });
    }
    result
}

fn calculate_profile_reaction(
    key: u64,
    time: i64,
    gold: bool,
    breakout: bool,
) -> Option<ProfileReaction> {
    let (profile_span, step, floor) = if gold {
        (3_600_000, 60_000, 0.1)
    } else {
        (21_600_000, 300_000, 5.0)
    };
    let origin = time.div_euclid(profile_span) * profile_span;
    let fine = merged_bars(key, step as u64)?;
    let prior = complete_profile_bars(&fine, origin.checked_sub(profile_span)?, origin, step)?;
    let bin_for = |samples: &[HtfBar]| {
        let high = samples.iter().map(|b| b.high).reduce(f64::max)?;
        let low = samples.iter().map(|b| b.low).reduce(f64::min)?;
        Some(((high - low) / 60.0).max(floor))
    };
    let bin = bin_for(prior)?;
    let (val, vah, _) = value_area(prior, bin)?;
    if gold {
        let source = merged_bars(key, 300_000)?;
        let end = source.partition_point(|bar| bar.time < origin);
        const RADIUS: usize = 10;
        let latest = end.checked_sub(RADIUS + 1)?;
        let earliest = RADIUS.max(end.saturating_sub(400));
        let find = |high: bool| {
            (earliest..=latest).rev().find(|&i| {
                source[i - RADIUS..=i + RADIUS].iter().all(|b| {
                    if high {
                        source[i].high >= b.high
                    } else {
                        source[i].low <= b.low
                    }
                })
            })
        };
        let (a, b) = (find(false)?, find(true)?);
        if a == b {
            return None;
        }
        let swing = complete_profile_bars(
            &fine,
            source[a.min(b)].time,
            source[a.max(b)].time + 300_000,
            step,
        )?;
        let swing_bin = bin_for(swing)?;
        let (swing_low, swing_high, poc) = value_area(swing, swing_bin)?;
        let mean = |bars: &[HtfBar]| bars.iter().map(|b| b.high - b.low).sum::<f64>() / 24.0;
        let tol = bin.max(0.2 * mean(source.get(end.checked_sub(24)?..end)?));
        if ![swing_low, swing_high, poc]
            .iter()
            .any(|price| (vah - price).abs() <= tol)
            && !hvn_nodes(swing, i64::MIN, i64::MAX, swing_bin)
                .first()
                .is_some_and(|n| (vah - n.price).abs() <= tol)
        {
            return None;
        }
    }
    let hourly = bars(key, 3_600_000)?;
    let end = hourly.partition_point(|bar| bar.time < origin);
    let recent_hours = hourly.get(end.checked_sub(24)?..end)?;
    let away = 0.6
        * recent_hours
            .iter()
            .map(|bar| bar.high - bar.low)
            .sum::<f64>()
        / 24.0;
    if away <= 0.0 {
        return None;
    }
    let from = fine.partition_point(|bar| bar.time < origin);
    let closed = time.div_euclid(step) * step;
    let to = fine.partition_point(|bar| bar.time < closed);
    let observed = fine.get(from..to)?;
    if observed
        .iter()
        .enumerate()
        .any(|(i, bar)| bar.time != origin + i as i64 * step)
    {
        return None;
    }
    let level = if gold || breakout { vah } else { val };
    reaction_at(observed, level, away, breakout, origin)
}

/// Absorption bars (much traded, price held), newest first: closed bars before the one containing
/// `time`, opening at or after `oldest`, with volume >= 1.5 x the mean of the 20 bars before and a range
/// <= 0.8 x the mean range of the 14 bars ending with it. (open time, middle of the bar).
pub fn absorption_bars(bars: &[HtfBar], time: i64, oldest: i64) -> Vec<(i64, f64)> {
    let Some(containing) = bars.partition_point(|bar| bar.time <= time).checked_sub(1) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for j in (20..containing).rev() {
        let bar = &bars[j];
        if bar.time < oldest {
            break;
        }
        let v20 = bars[j - 20..j].iter().map(|b| b.volume).sum::<f64>() / 20.0;
        let a14 = bars[j - 13..=j].iter().map(|b| b.high - b.low).sum::<f64>() / 14.0;
        if v20 > 0.0 && a14 > 0.0 && bar.volume >= 1.5 * v20 && bar.high - bar.low <= 0.8 * a14 {
            out.push((bar.time, (bar.high + bar.low) / 2.0));
        }
    }
    out
}

/// A level's first genuine touch on the bars since `since` (those ending after it, at most 126,
/// through the one containing `time`): price first closes `away` from it, then a later bar reaches
/// it; from the bar after that, `back` the other way = bounced, `brk` past it = broken (checked
/// first). Returns (status 0 = not touched, 1 = touched, 2 = bounced, 3 = broken; side the price came
/// from: -1 below, 1 above, 0 not yet away).
pub fn first_touch(
    bars: &[HtfBar],
    time: i64,
    level: f64,
    since: i64,
    bar_ms: i64,
    away: f64,
    back: f64,
    brk: f64,
) -> (u8, i8) {
    let Some(containing) = bars.partition_point(|bar| bar.time <= time).checked_sub(1) else {
        return (0, 0);
    };
    let first = bars[..=containing].partition_point(|bar| bar.time + bar_ms <= since);
    let first = first.max((containing + 1).saturating_sub(126));
    let (mut status, mut side, mut is_away, mut touched) = (0u8, 0i8, false, false);
    for bar in &bars[first..=containing] {
        if status >= 2 {
            break;
        }
        if !is_away {
            if (bar.close - level).abs() >= away {
                is_away = true;
                side = if bar.close < level { -1 } else { 1 };
            }
            continue;
        }
        if touched {
            let (past, bounce) = if side < 0 {
                (bar.high - level, level - bar.low)
            } else {
                (level - bar.low, bar.high - level)
            };
            if past >= brk {
                status = 3;
            } else if bounce >= back {
                status = 2;
            }
        }
        if !touched && bar.low <= level && level <= bar.high {
            touched = true;
            status = 1;
        }
    }
    (status, side)
}

/// One absorption zone (Absorption Zones): an absorption bar's middle that sat on one of the previous
/// day's three fullest volume nodes when it was first touched (or sits on yesterday's now, untouched).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AbsorptionZone {
    pub price: f64,
    /// Open time of the absorption bar.
    pub time: i64,
    /// Open time of the H1 bar of the first genuine touch.
    pub touch: Option<i64>,
    /// 0 = not touched yet, 1 = touched (no result yet, or none within 48 H1 bars), 2 = bounced,
    /// 3 = broken.
    pub status: u8,
    /// The side price came from: -1 below, 1 above, 0 not yet away.
    pub side: i8,
    /// Still waiting for its retest, or retested with no result yet within 48 H1 bars.
    pub live: bool,
}

const H1_MS: i64 = 3_600_000;

/// Absorption zones as tools/parity/absorb_tf_study.py measured them, newest first: absorption bars
/// of `abs_bars` (bar length `abs_ms`) since `oldest`, each alive `life_h1` H1 bars from its close;
/// its first genuine touch on the H1 bars (price first closes 0.6 x the 24-bar H1 ATR away, then a
/// bar reaches it); kept when one of the three fullest nodes of the previous day's profile
/// (`hvn_bars`, `bin`, day bounds from `days`) lies within 0.25 ATR of it at that touch (untouched:
/// yesterday's nodes now). From the bar after the touch, within 48 H1 bars: `brk` past it = broken
/// (checked first), `back` the other way = bounced; `back` / `brk` <= 0 mean 0.5 / 1.5 ATR.
#[allow(clippy::too_many_arguments)]
pub fn absorption_zones(
    abs_bars: &[HtfBar],
    abs_ms: i64,
    h1: &[HtfBar],
    days: &[HtfBar],
    hvn_bars: &[HtfBar],
    time: i64,
    oldest: i64,
    bin: f64,
    life_h1: usize,
    back: f64,
    brk: f64,
) -> Vec<AbsorptionZone> {
    let Some(hc) = h1.partition_point(|bar| bar.time <= time).checked_sub(1) else {
        return Vec::new();
    };
    let atr = |i: usize| -> Option<f64> {
        (i >= 23).then(|| h1[i - 23..=i].iter().map(|b| b.high - b.low).sum::<f64>() / 24.0)
    };
    // the previous day's nodes for the day containing `t`
    let nodes_before_day_of = |t: i64| -> Vec<f64> {
        let Some(k) = days.partition_point(|d| d.time <= t).checked_sub(1) else {
            return Vec::new();
        };
        if k == 0 {
            return Vec::new();
        }
        let mut peaks = hvn_peaks(hvn_bars, days[k - 1].time, days[k].time, bin);
        peaks.truncate(3);
        peaks
    };
    let mut out = Vec::new();
    for (t0, px) in absorption_bars(abs_bars, time, oldest) {
        let close = t0 + abs_ms;
        let a = h1.partition_point(|bar| bar.time + H1_MS <= close);
        if a > hc {
            continue;
        }
        let Some(a0) = atr(a) else { continue };
        let life_end = a + life_h1;
        let end = life_end.min(hc + 1);
        let Some(away) = (a..end).find(|&j| (h1[j].close - px).abs() >= 0.6 * a0) else {
            if life_end > hc {
                // still alive, price not yet away
                let nodes = nodes_before_day_of(h1[hc].time);
                let at = atr(hc).unwrap_or(a0);
                if nodes.iter().any(|n| (px - n).abs() <= 0.25 * at) {
                    out.push(AbsorptionZone {
                        price: px,
                        time: t0,
                        touch: None,
                        status: 0,
                        side: 0,
                        live: true,
                    });
                }
            }
            continue;
        };
        let side: i8 = if h1[away].close < px { -1 } else { 1 };
        let touch = (away + 1..end).find(|&j| h1[j].low <= px && px <= h1[j].high);
        let Some(t) = touch else {
            if life_end > hc {
                let nodes = nodes_before_day_of(h1[hc].time);
                let at = atr(hc).unwrap_or(a0);
                if nodes.iter().any(|n| (px - n).abs() <= 0.25 * at) {
                    out.push(AbsorptionZone {
                        price: px,
                        time: t0,
                        touch: None,
                        status: 0,
                        side,
                        live: true,
                    });
                }
            }
            continue;
        };
        let at = atr(t).unwrap_or(a0);
        let nodes = nodes_before_day_of(h1[t].time);
        if !nodes.iter().any(|n| (px - n).abs() <= 0.25 * at) {
            continue;
        }
        let back = if back > 0.0 { back } else { 0.5 * at };
        let brk = if brk > 0.0 { brk } else { 1.5 * at };
        let mut status = 1u8;
        for bar in &h1[t + 1..=(t + 47).min(hc)] {
            let (past, bounce) = if side < 0 {
                (bar.high - px, px - bar.low)
            } else {
                (px - bar.low, bar.high - px)
            };
            if past >= brk {
                status = 3;
                break;
            }
            if bounce >= back {
                status = 2;
                break;
            }
        }
        out.push(AbsorptionZone {
            price: px,
            time: t0,
            touch: Some(h1[t].time),
            status,
            side,
            live: status == 1 && t + 48 > hc,
        });
    }
    // live zones first (newest first), then the past ones (newest first)
    out.sort_by_key(|zone| !zone.live);
    out
}

/// What price did at a level on the bars opening at or after `since`: how often it came to it (within
/// `tol`; a stay counts once, and not the one it formed in), and whether a closed bar broke it -
/// 0 not yet, 1 broken, 2 broken and closed back since. `up`: a high, broken upwards. Closes within
/// `buf` of the level decide nothing.
#[allow(clippy::too_many_arguments)]
pub fn level_state(
    bars: &[HtfBar],
    time: i64,
    level: f64,
    up: bool,
    tol: f64,
    buf: f64,
    since: i64,
) -> (u32, u8) {
    let end = bars.partition_point(|bar| bar.time <= time);
    let first = bars[..end].partition_point(|bar| bar.time < since);
    let (mut touches, mut state, mut inside) = (0, 0u8, true);
    for (index, bar) in bars[first..end].iter().enumerate() {
        let touch = bar.low <= level + tol && bar.high >= level - tol;
        touches += u32::from(touch && !inside);
        inside = touch;
        // the newest bar is still forming: its close is not one yet
        if first + index + 1 < end {
            let past = if up { bar.close - level } else { level - bar.close };
            if past > buf {
                state = 1;
            } else if past < -buf && state == 1 {
                state = 2;
            }
        }
    }
    (touches, state)
}

/// What price did after coming to a kind of level, against other prices on the same days.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct LevelOdds {
    /// First touches with a result, and those where the level held.
    pub touches: u32,
    pub held: u32,
    /// The same for prices near the level (0.7 to 1.3 of the way to it).
    pub other_touches: u32,
    pub other_held: u32,
}

impl LevelOdds {
    pub fn held_pct(&self) -> f64 {
        f64::from(self.held) / f64::from(self.touches.max(1)) * 100.0
    }

    pub fn chance_pct(&self) -> f64 {
        f64::from(self.other_held) / f64::from(self.other_touches.max(1)) * 100.0
    }
}

/// A level to be measured: known from bar `from` on, looked for until bar `to`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OddsLevel {
    pub level: f64,
    pub from: usize,
    pub to: usize,
}

/// Bars a touch has to be decided within.
const ODDS_BARS: usize = 48;

/// How often levels held. Price starts at bar `from`'s open; the first bar in `from..to` that
/// reaches the level is the touch. From the bar AFTER it (the touch bar's own wick would count as a
/// turn), one average bar range x `reach` back = held, as far past the level = broken (checked
/// first). Only closed bars may be passed. The same is done for prices near the level, so what the
/// market did anyway on those days is known too.
pub fn level_odds(bars: &[HtfBar], levels: &[OddsLevel], reach: f64) -> LevelOdds {
    let mut sums = Vec::with_capacity(bars.len() + 1);
    sums.push(0.0);
    for bar in bars {
        sums.push(sums[sums.len() - 1] + bar.high - bar.low);
    }
    let result = |level: f64, start: f64, from: usize, to: usize| -> Option<bool> {
        let up = level > start;
        let touch = (from..to).find(|&i| {
            if up {
                bars[i].high >= level
            } else {
                bars[i].low <= level
            }
        })?;
        let step = (sums[touch] - sums[touch.checked_sub(24)?]) / 24.0 * reach;
        if step <= 0.0 {
            return None;
        }
        let end = (touch + 1 + ODDS_BARS).min(bars.len());
        bars[touch + 1..end].iter().find_map(|bar| {
            let (past, back) = if up {
                (bar.high - level, level - bar.low)
            } else {
                (level - bar.low, bar.high - level)
            };
            if past >= step {
                Some(false)
            } else {
                (back >= step).then_some(true)
            }
        })
    };
    let mut odds = LevelOdds::default();
    for &OddsLevel { level, from, to } in levels {
        let to = to.min(bars.len());
        if from >= to || from < 24 {
            continue;
        }
        let start = bars[from].open;
        let range = (sums[from] - sums[from - 24]) / 24.0;
        // already there: no coming to it
        if (level - start).abs() < range * 0.5 {
            continue;
        }
        if let Some(held) = result(level, start, from, to) {
            odds.touches += 1;
            odds.held += u32::from(held);
        }
        for part in [0.7, 0.8, 0.9, 1.1, 1.2, 1.3] {
            if let Some(held) = result(start + part * (level - start), start, from, to) {
                odds.other_touches += 1;
                odds.other_held += u32::from(held);
            }
        }
    }
    odds
}

/// The highest high (`up`) or lowest low of the `back` periods before each one, as levels for
/// `level_odds` on `bars` (closed ones, at most `time` old). The period containing `time` counts.
pub fn period_levels(bars: &[HtfBar], periods: &[HtfBar], back: usize, up: bool) -> Vec<OddsLevel> {
    let index = |time: i64| bars.partition_point(|bar| bar.time < time);
    (back.max(1)..periods.len())
        .filter(|&i| bars.first().is_some_and(|bar| bar.time <= periods[i].time))
        .filter_map(|i| {
            let before = &periods[i - back.max(1)..i];
            let level = if up {
                before.iter().map(|p| p.high).fold(f64::MIN, f64::max)
            } else {
                before.iter().map(|p| p.low).fold(f64::MAX, f64::min)
            };
            let from = index(periods[i].time);
            let to = periods.get(i + 1).map_or(bars.len(), |next| index(next.time));
            // a high below the open (or a low above it) was left behind over the break
            let ahead = from < to && (level > bars[from].open) == up;
            ahead.then_some(OddsLevel { level, from, to })
        })
        .collect()
}

/// Bars after a swing within which price's return to it is looked for.
const SWING_LIFE: usize = 400;

/// Swing highs and lows (not exceeded `side` bars either side) as levels for `level_odds`, known
/// from the bar after the last one that confirms them.
pub fn swing_levels(bars: &[HtfBar], side: usize) -> Vec<OddsLevel> {
    let side = side.max(1);
    (side..bars.len().saturating_sub(side + 1))
        .flat_map(|i| {
            let near = &bars[i - side..=i + side];
            let from = i + side + 1;
            let open = bars[from].open;
            let level = |level: f64, swing: bool| {
                swing.then_some(OddsLevel {
                    level,
                    from,
                    to: from + SWING_LIFE,
                })
            };
            let (high, low) = (bars[i].high, bars[i].low);
            [
                level(high, open < high && near.iter().all(|b| b.high <= high)),
                level(low, open > low && near.iter().all(|b| b.low >= low)),
            ]
        })
        .flatten()
        .collect()
}

/// `odds` for this name until `stamp` changes.
fn kept_odds(
    name: String,
    stamp: (i64, u64),
    odds: impl FnOnce() -> LevelOdds,
) -> Option<LevelOdds> {
    type Kept = HashMap<String, ((i64, u64), LevelOdds)>;
    static KEPT: OnceLock<std::sync::Mutex<Kept>> = OnceLock::new();
    let kept = KEPT.get_or_init(Default::default);
    if let Some((at, odds)) = kept.lock().ok()?.get(&name)
        && *at == stamp
    {
        return Some(*odds);
    }
    let odds = odds();
    kept.lock().ok()?.insert(name, (stamp, odds));
    Some(odds)
}

/// The fullest `count` nodes at least `need` strong of each period's profile, as levels for the next
/// period. `spans`: a profile's start and end, and the end of the period its nodes are looked at in.
/// `relative`: `bin` is a fraction of the profile's last close.
pub fn node_levels(
    profile: &[HtfBar],
    bars: &[HtfBar],
    spans: &[(i64, i64, i64)],
    bin: f64,
    relative: bool,
    count: usize,
    need: f64,
) -> Vec<OddsLevel> {
    let index = |bars: &[HtfBar], time: i64| bars.partition_point(|bar| bar.time < time);
    let mut out = Vec::new();
    for &(start, end, until) in spans {
        // (a period before the bars known is cut short: no profile of it)
        if profile.first().is_none_or(|bar| bar.time > start) {
            continue;
        }
        let part = &profile[index(profile, start)..index(profile, end)];
        let Some(last) = part.last() else { continue };
        let bin = if relative { bin * last.close } else { bin };
        let (from, to) = (index(bars, end), index(bars, until));
        out.extend(
            hvn_nodes(part, start, end, bin)
                .into_iter()
                .take(count)
                .filter(|node| node.strength >= need)
                .map(|node| OddsLevel {
                    level: node.price,
                    from,
                    to,
                }),
        );
    }
    out
}

/// Each UTC session (Asia 00-07, London 07-13, New York 13-21) from `first` to `last` with the end of
/// the next one.
fn session_spans(first: i64, last: i64) -> Vec<(i64, i64, i64)> {
    let day = DAY_MS as i64;
    (first / day..=last / day)
        .flat_map(|d| {
            let at = |hour: i64| d * day + hour * H1_MS;
            [
                (at(0), at(7), at(13)),
                (at(7), at(13), at(21)),
                (at(13), at(21), at(31)),
            ]
        })
        .collect()
}

/// How often the previous period's volume nodes held in the next one, up to `time`. `period`: D / W /
/// M / H4 / H1, or S for the UTC sessions; the profiles are of `tf` bars.
#[allow(clippy::too_many_arguments)]
pub fn node_odds(
    instrument_key: u64,
    period: &str,
    tf: &str,
    bin: f64,
    relative: bool,
    count: usize,
    need: f64,
    time: i64,
) -> Option<LevelOdds> {
    let profile = bars_for(instrument_key, tf)?;
    // days and longer are judged on hours, shorter ones on the profile's own bars
    let long = matches!(period, "D" | "W" | "M");
    let (bars, bar_ms) = if long {
        (bars(instrument_key, H1_MS as u64)?, H1_MS)
    } else {
        (Arc::clone(&profile), timeframe_ms(tf)? as i64)
    };
    let end = bars.partition_point(|bar| bar.time + bar_ms <= time);
    let newest = bars.get(end.checked_sub(1)?)?.time;
    let spans: Vec<(i64, i64, i64)> = if period == "S" {
        session_spans(profile.first()?.time, time)
    } else {
        bars_for(instrument_key, period)?
            .windows(3)
            .map(|p| (p[0].time, p[1].time, p[2].time))
            .collect()
    };
    let name = format!("node {instrument_key} {period} {tf} {bin} {relative} {count} {need}");
    kept_odds(name, (newest, version(instrument_key)), || {
        let levels = node_levels(&profile, &bars[..end], &spans, bin, relative, count, need);
        level_odds(&bars[..end], &levels, 1.0)
    })
}

/// The absorption zones that got their retest, as levels for `level_odds` on `h1`: looked for once
/// price had left them, for as long as they are kept.
pub fn absorption_levels(
    zones: &[AbsorptionZone],
    abs_ms: i64,
    h1: &[HtfBar],
    life_h1: usize,
) -> Vec<OddsLevel> {
    zones
        .iter()
        .filter(|zone| zone.touch.is_some())
        .filter_map(|zone| {
            let known = h1.partition_point(|bar| bar.time + H1_MS <= zone.time + abs_ms);
            let atr = h1[known.checked_sub(23)?..=known]
                .iter()
                .map(|b| b.high - b.low)
                .sum::<f64>()
                / 24.0;
            let to = (known + life_h1).min(h1.len());
            let away =
                (known..to).find(|&i| (h1[i].close - zone.price).abs() >= 0.6 * atr)?;
            Some(OddsLevel {
                level: zone.price,
                from: away + 1,
                to,
            })
        })
        .collect()
}

/// How long an absorption level waits for its first touch, in H1 bars (as measured).
pub fn absorption_life(abs_ms: i64) -> usize {
    match abs_ms {
        60_000 | 300_000 => 24,
        14_400_000 => 240,
        _ => 120,
    }
}

/// How often absorption zones held at their first retest since `oldest`, up to `time`: `tf` zones
/// for M1 and M5, all of M15 to H4 together for the others (few each).
pub fn absorption_odds(
    instrument_key: u64,
    tf: &str,
    bin: f64,
    oldest: i64,
    time: i64,
) -> Option<LevelOdds> {
    let tfs: &[&str] = match tf {
        "M1" => &["M1"],
        "M5" => &["M5"],
        _ => &["M15", "M30", "H1", "H4"],
    };
    let hours = bars_for(instrument_key, "H1")?;
    let nodes = bars_for(instrument_key, "M15")?;
    let days = bars_for(instrument_key, "D")?;
    let end = hours.partition_point(|bar| bar.time + H1_MS <= time);
    let hours = &hours[..end];
    let newest = hours.last()?.time;
    let name = format!("absorb {instrument_key} {} {bin} {oldest}", tfs[0]);
    kept_odds(name, (newest, version(instrument_key)), || {
        let mut levels: Vec<OddsLevel> = Vec::new();
        for tf in tfs {
            let (Some(bars), Some(ms)) = (bars_for(instrument_key, tf), timeframe_ms(tf)) else {
                continue;
            };
            let life = absorption_life(ms as i64);
            let zones = absorption_zones(
                &bars, ms as i64, hours, &days, &nodes, newest, oldest, bin, life, 0.0, 0.0,
            );
            for level in absorption_levels(&zones, ms as i64, hours, life) {
                // the same stop of price seen on two time frames counts once
                let near = 0.25 * (hours[level.from - 1].high - hours[level.from - 1].low);
                let seen = levels.iter().any(|l| {
                    l.from.abs_diff(level.from) <= 4 && (l.level - level.level).abs() <= near
                });
                if !seen {
                    levels.push(level);
                }
            }
        }
        level_odds(hours, &levels, 1.0)
    })
}

/// `level_odds` of an instrument's swings on its closed `tf_ms` bars up to `time`, kept until a bar
/// closes.
pub fn swing_odds(instrument_key: u64, tf_ms: u64, side: usize, time: i64) -> Option<LevelOdds> {
    type Kept = HashMap<(u64, u64, usize), ((i64, usize), LevelOdds)>;
    static KEPT: OnceLock<std::sync::Mutex<Kept>> = OnceLock::new();
    let bars = bars(instrument_key, tf_ms)?;
    let end = bars.partition_point(|bar| bar.time + tf_ms as i64 <= time);
    let stamp = (bars.get(end.checked_sub(1)?)?.time, end);
    let kept = KEPT.get_or_init(Default::default);
    if let Some((at, odds)) = kept.lock().ok()?.get(&(instrument_key, tf_ms, side))
        && *at == stamp
    {
        return Some(*odds);
    }
    let odds = level_odds(&bars[..end], &swing_levels(&bars[..end], side), 1.0);
    kept.lock()
        .ok()?
        .insert((instrument_key, tf_ms, side), (stamp, odds));
    Some(odds)
}

/// `level_odds` of an instrument's period highs / lows on its H1 bars up to `time`, kept until an
/// hour closes.
pub fn period_odds(
    instrument_key: u64,
    code: &str,
    back: usize,
    up: bool,
    time: i64,
) -> Option<LevelOdds> {
    type Kept = HashMap<(u64, String, usize, bool), ((i64, usize, usize), LevelOdds)>;
    static KEPT: OnceLock<std::sync::Mutex<Kept>> = OnceLock::new();
    let hours = bars(instrument_key, H1_MS as u64)?;
    let periods = bars_for(instrument_key, code)?;
    let end = hours.partition_point(|bar| bar.time + H1_MS <= time);
    let last = periods.partition_point(|bar| bar.time <= time);
    let stamp = (hours.get(end.checked_sub(1)?)?.time, end, last);
    let name = (instrument_key, code.to_owned(), back, up);
    let kept = KEPT.get_or_init(Default::default);
    if let Some((at, odds)) = kept.lock().ok()?.get(&name)
        && *at == stamp
    {
        return Some(*odds);
    }
    let levels = period_levels(&hours[..end], &periods[..last], back, up);
    let odds = level_odds(&hours[..end], &levels, 1.0);
    kept.lock().ok()?.insert(name, (stamp, odds));
    Some(odds)
}

/// Heavy bars' points of control, newest first: closed bars of `bars` (length `bar_ms`) before the
/// one containing `time`, opening at or after `oldest`, with volume >= 2 x the mean of the 20 bars
/// before; the POC is the middle of the fullest `sub` bar inside it. (open time, POC).
pub fn heavy_bar_pocs(
    bars: &[HtfBar],
    bar_ms: i64,
    sub: &[HtfBar],
    time: i64,
    oldest: i64,
) -> Vec<(i64, f64)> {
    let Some(containing) = bars.partition_point(|bar| bar.time <= time).checked_sub(1) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for j in (20..containing).rev() {
        let bar = &bars[j];
        if bar.time < oldest {
            break;
        }
        let v20 = bars[j - 20..j].iter().map(|b| b.volume).sum::<f64>() / 20.0;
        if !(v20 > 0.0 && bar.volume >= 2.0 * v20) {
            continue;
        }
        let a = sub.partition_point(|s| s.time < bar.time);
        let b = sub.partition_point(|s| s.time < bar.time + bar_ms);
        // the fullest; the earliest of equals
        if let Some(full) = sub[a..b]
            .iter()
            .fold(None::<&HtfBar>, |best, s| match best {
                Some(b) if b.volume >= s.volume => Some(b),
                _ => Some(s),
            })
        {
            out.push((bar.time, (full.high + full.low) / 2.0));
        }
    }
    out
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

    fn vbar(time: i64, low: f64, high: f64, volume: f64) -> HtfBar {
        HtfBar {
            time,
            open: low,
            high,
            low,
            close: high,
            volume,
        }
    }

    #[test]
    fn profile_reaction_reuses_results_until_closed_data_changes() {
        const INSTRUMENT: u64 = 71_922;
        const HOUR: i64 = 3_600_000;
        const STEP: i64 = 300_000;
        let origin = 30 * HOUR;
        set_bars(
            INSTRUMENT,
            HOUR as u64,
            (0..30)
                .map(|hour| vbar(hour * HOUR, 100.0, 105.0, 5.0))
                .collect(),
        );
        let fine = |low| {
            (0..72)
                .map(|index| vbar(origin - 6 * HOUR + index * STEP, low, low + 15.0, 5.0))
                .collect::<Vec<_>>()
        };
        set_bars(INSTRUMENT, STEP as u64, fine(100.0));
        let initial = profile_reaction(INSTRUMENT, origin, "btc_val").unwrap();
        let mut forming = fine(100.0);
        forming.push(vbar(origin, 150.0, 180.0, 5.0));
        set_bars_quiet(INSTRUMENT, STEP as u64, forming);
        let same = profile_reaction(INSTRUMENT, origin, "btc_val").unwrap();
        assert_eq!(
            (same.price, same.origin, same.touched),
            (initial.price, initial.origin, initial.touched)
        );
        set_bars(INSTRUMENT, STEP as u64, fine(150.0));
        let updated = profile_reaction(INSTRUMENT, origin, "btc_val").unwrap();
        assert_eq!(updated.price, initial.price + 50.0);
    }

    #[test]
    fn hvn_peaks_are_the_fullest_bins_first() {
        // most volume around 100.5, a smaller node around 105.5, thin elsewhere
        let mut bars = Vec::new();
        for i in 0..20 {
            bars.push(vbar(i, 100.0, 101.0, 50.0));
        }
        for i in 20..30 {
            bars.push(vbar(i, 105.0, 106.0, 30.0));
        }
        for i in 30..40 {
            bars.push(vbar(i, 98.0, 108.0, 2.0));
        }
        let peaks = hvn_peaks(&bars, 0, 40, 0.5);
        assert!(peaks.len() >= 2, "{peaks:?}");
        assert!((peaks[0] - 100.5).abs() <= 0.5, "{peaks:?}");
        assert!((peaks[1] - 105.5).abs() <= 0.5, "{peaks:?}");
        assert!(hvn_peaks(&bars, 40, 50, 0.5).is_empty());
    }

    #[test]
    fn first_touch_away_then_touch_then_bounce_or_break() {
        let bar = |t: i64, l: f64, h: f64, c: f64| HtfBar {
            time: t,
            open: c,
            high: h,
            low: l,
            close: c,
            volume: 1.0,
        };
        // from below: away (closes 10 under 100), touch, then 6 back down = bounced
        let bars = vec![
            bar(0, 89.0, 91.0, 90.0),
            bar(10, 95.0, 100.5, 99.0),
            bar(20, 93.0, 99.0, 94.0),
        ];
        assert_eq!(
            first_touch(&bars, 25, 100.0, 0, 10, 6.0, 5.0, 15.0),
            (2, -1)
        );
        // the touch bar's own far end is not the bounce
        assert_eq!(
            first_touch(&bars[..2], 15, 100.0, 0, 10, 6.0, 5.0, 15.0),
            (1, -1)
        );
        // never away first: not a genuine touch
        let near = vec![bar(0, 98.0, 101.0, 99.0), bar(10, 98.0, 101.0, 99.0)];
        assert_eq!(first_touch(&near, 15, 100.0, 0, 10, 6.0, 5.0, 15.0), (0, 0));
        // through it by 15 = broken, checked before the bounce
        let brk = vec![
            bar(0, 89.0, 91.0, 90.0),
            bar(10, 95.0, 100.5, 99.0),
            bar(20, 90.0, 116.0, 110.0),
        ];
        assert_eq!(first_touch(&brk, 25, 100.0, 0, 10, 6.0, 5.0, 15.0), (3, -1));
    }

    #[test]
    fn venue_volume_adds_what_is_known_and_the_usual_share_elsewhere() {
        const HOUR: i64 = 3_600_000;
        let bars: Vec<HtfBar> = (0..48).map(|i| vbar(i * HOUR, 1.0, 2.0, 120.0)).collect();
        // known from hour 24 on: half the instrument's own volume, but hour 30 has ten times it
        let mut volume = vec![f64::NAN; 24 * 12];
        volume.extend(vec![5.0; 24 * 12]);
        for v in &mut volume[30 * 12..31 * 12] {
            *v = 100.0;
        }
        let venue = VenueVolume { from: 0, volume };
        let share = venue.share(&bars).unwrap();
        assert!((share - (23.0 * 60.0 + 1200.0) / (24.0 * 120.0)).abs() < 1e-9);
        let out = add_venues(&bars, HOUR, &[(&venue, 0.5)], 48 * HOUR);
        assert_eq!(out[3].volume, 180.0); // not known: the share
        assert_eq!(out[25].volume, 180.0);
        assert_eq!(out[30].volume, 1320.0);
        assert_eq!((out[30].high, out[30].time), (bars[30].high, bars[30].time));
        // the forming bar: only the time gone by
        let out = add_venues(&bars, HOUR, &[(&venue, 0.5)], 47 * HOUR + HOUR / 2);
        assert_eq!(out[47].volume, 150.0);
        // too little known to tell its share
        let short = VenueVolume {
            from: 0,
            volume: vec![5.0; 19 * 12],
        };
        assert!(short.share(&bars).is_none());
    }

    #[test]
    fn absorption_is_heavy_volume_in_a_small_bar() {
        let mut bars: Vec<HtfBar> = (0..40).map(|i| vbar(i * 10, 100.0, 102.0, 10.0)).collect();
        bars[30] = vbar(300, 100.5, 101.5, 30.0); // 3 x the volume, half the range
        bars[32] = vbar(320, 99.0, 104.0, 30.0); // heavy but wide: not absorption
        let found = absorption_bars(&bars, 395, 0);
        assert_eq!(found, vec![(300, 101.0)]);
        // the bar containing the time is still forming: not counted
        assert!(absorption_bars(&bars, 305, 0).is_empty());
    }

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

    #[test]
    fn a_broken_level_stays_broken_until_a_close_back() {
        let bar = |i: i64, low: f64, high: f64, close: f64| HtfBar {
            time: i,
            open: close,
            high,
            low,
            close,
            volume: 1.0,
        };
        let mut bars = vec![
            bar(0, 99.0, 100.0, 99.5),   // formed here: not a touch
            bar(1, 95.0, 97.0, 96.0),    // left
            bar(2, 97.0, 99.9, 98.0),    // first touch
            bar(3, 98.0, 103.0, 102.5),  // still there, closes above
            bar(4, 101.5, 104.0, 103.0), // left upwards
            bar(5, 99.8, 103.0, 100.2),  // second touch, close decides nothing
            bar(6, 99.0, 100.5, 100.1),
        ];
        let read = |bars: &[HtfBar]| level_state(bars, 99, 100.0, true, 0.5, 1.0, 0);
        assert_eq!(read(&bars), (2, 1));
        bars.push(bar(7, 96.0, 100.0, 97.0));
        assert_eq!(read(&bars), (2, 1), "the forming bar's close does not count");
        bars.push(bar(8, 96.0, 97.0, 96.5));
        assert_eq!(read(&bars), (2, 2));
        assert_eq!(level_state(&bars, 99, 100.0, true, 0.5, 1.0, 8), (0, 0));
    }
}

#[cfg(test)]
mod odds_tests {
    use super::*;

    /// A random walk in hours: no level can matter on it.
    fn walk(hours: usize, mut seed: u64) -> Vec<HtfBar> {
        let mut price = 4000.0;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % 20_001) as f64 / 10_000.0 - 1.0
        };
        (0..hours)
            .map(|i| {
                let open = price;
                let (mut high, mut low) = (open, open);
                for _ in 0..30 {
                    price += next();
                    high = high.max(price);
                    low = low.min(price);
                }
                HtfBar {
                    time: i as i64 * H1_MS,
                    open,
                    high,
                    low,
                    close: price,
                    volume: 1.0,
                }
            })
            .collect()
    }

    fn days(hours: &[HtfBar]) -> Vec<HtfBar> {
        hours
            .chunks(24)
            .map(|day| HtfBar {
                time: day[0].time,
                open: day[0].open,
                high: day.iter().map(|b| b.high).fold(f64::MIN, f64::max),
                low: day.iter().map(|b| b.low).fold(f64::MAX, f64::min),
                close: day[day.len() - 1].close,
                volume: 1.0,
            })
            .collect()
    }

    #[test]
    fn on_a_random_walk_levels_hold_as_often_as_other_prices() {
        let hours = walk(24 * 4000, 42);
        let days = days(&hours);
        for up in [true, false] {
            let odds = level_odds(&hours, &period_levels(&hours, &days, 1, up), 1.0);
            assert!(odds.touches > 1000, "{odds:?}");
            assert!(
                (odds.held_pct() - odds.chance_pct()).abs() < 5.0,
                "{odds:?} {} {}",
                odds.held_pct(),
                odds.chance_pct()
            );
        }
    }

    #[test]
    fn a_periods_nodes_are_looked_at_in_the_next_one() {
        let hours = walk(24 * 1500, 9);
        let days = days(&hours);
        let spans: Vec<_> = days
            .windows(3)
            .map(|d| (d[0].time, d[1].time, d[2].time))
            .collect();
        let levels = node_levels(&hours, &hours, &spans, 1.0, false, 3, 0.0);
        assert!(levels.iter().all(|l| l.from % 24 == 0 && l.to == l.from + 24));
        // the profile of the day before, nothing newer
        let l = levels[10];
        let before = &hours[l.from - 24..l.from];
        assert!(before.iter().any(|b| b.low <= l.level && l.level <= b.high));
        let odds = level_odds(&hours, &levels, 1.0);
        assert!(odds.touches > 500, "{odds:?}");
        assert!(
            (odds.held_pct() - odds.chance_pct()).abs() < 6.0,
            "{} {}",
            odds.held_pct(),
            odds.chance_pct()
        );
        let sessions = session_spans(0, DAY_MS as i64 * 2);
        assert!(sessions.windows(2).all(|s| s[0].2 >= s[1].1 || s[1].0 > s[0].1));
        assert_eq!(sessions[2].2, sessions[3].1, "New York's nodes last through Asia");
    }

    #[test]
    fn swings_are_known_only_after_the_bars_that_confirm_them() {
        let hours = walk(24 * 2000, 7);
        let swings = swing_levels(&hours, 5);
        assert!(swings.iter().all(|s| {
            let i = s.from - 6;
            hours[i].high == s.level || hours[i].low == s.level
        }));
        let odds = level_odds(&hours, &swings, 1.0);
        assert!(odds.touches > 1000, "{odds:?}");
        assert!(
            (odds.held_pct() - odds.chance_pct()).abs() < 5.0,
            "{} {}",
            odds.held_pct(),
            odds.chance_pct()
        );
    }

    #[test]
    fn the_touch_bar_itself_decides_nothing() {
        let bar = |i: i64, open: f64, high: f64, low: f64| HtfBar {
            time: i * H1_MS,
            open,
            high,
            low,
            close: open,
            volume: 1.0,
        };
        let mut bars: Vec<HtfBar> = (0..24).map(|i| bar(i, 100.0, 101.0, 99.0)).collect();
        // comes to 105 and falls far back within one bar, then goes through
        bars.push(bar(24, 100.0, 105.0, 90.0));
        bars.push(bar(25, 104.0, 104.5, 103.5));
        bars.push(bar(26, 104.0, 108.0, 103.8));
        let level = OddsLevel {
            level: 105.0,
            from: 24,
            to: 27,
        };
        let odds = level_odds(&bars, &[level], 1.0);
        assert_eq!((odds.touches, odds.held), (1, 0));
        // back by one average range (2) from the next bar on: held
        bars[25].low = 103.0;
        let odds = level_odds(&bars, &[level], 1.0);
        assert_eq!((odds.touches, odds.held), (1, 1));
    }
}
