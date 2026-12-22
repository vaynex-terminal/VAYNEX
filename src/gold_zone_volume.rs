//! The other gold venues' volume (`gold_venues`) for the zones of XAUUSD CFD charts: absorption
//! bars, volume nodes and profile levels then come from the volume the footprint shows.
//!
//! Summed per venue and five minutes from the store, over the last `HISTORY_DAYS`; the engine
//! (`data::htf::set_venue_volume`) adds it to the higher-time-frame bars and stands in for what
//! is not held. Read again after each five minutes and as past trades come in.

use crate::gold_venues::{self, DAY_MS};
use data::chart::venue_span::HISTORY_DAYS;
use data::htf::{VENUE_STEP_MS, VenueVolume};
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const STEP: u64 = VENUE_STEP_MS as u64;
const STEPS_A_DAY: usize = (DAY_MS / STEP) as usize;
/// The recordings are written every 2 s.
const RECORDING_DELAY_MS: u64 = 4_000;
/// While past trades come in, the zones are not computed again more often.
const PAUSE: Duration = Duration::from_secs(30);

/// Indicators that read volume from the higher-time-frame bars.
pub const ZONES: [&str; 3] = [
    "core.vaynex-absorption-zones",
    "core.vaynex-hvn-zones",
    "core.vaynex-confluence-zones",
];

#[derive(Default)]
struct State {
    /// Charts' keys (`data::htf_key`) that want it.
    keys: HashSet<u64>,
    busy: bool,
    /// What the last reading was of: (step, arrivals, venue choice, charts).
    seen: Option<(u64, u64, u64, usize)>,
    at: Option<Instant>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

/// Whole past days read already: (venue, day) -> volume per step.
type Days = HashMap<(usize, u64), Vec<f64>>;
static DAYS: Mutex<Option<Days>> = Mutex::new(None);

/// A gold chart shows such zones (called every 2 s; cheap).
pub fn want(key: u64) {
    let now = exchange::clock::now_ms();
    gold_venue_want(now);
    let Ok(mut state) = STATE.lock() else {
        return;
    };
    let state = state.get_or_insert_with(State::default);
    state.keys.insert(key);
    let step = now.saturating_sub(RECORDING_DELAY_MS) / STEP;
    let is_due = |old: (u64, u64, u64, usize), new: (u64, u64, u64, usize)| {
        old.0 != new.0
            || old.2 != new.2
            || old.3 != new.3
            || (old.1 != new.1 && state.at.is_none_or(|at| at.elapsed() >= PAUSE))
    };
    let new = (
        step,
        gold_venues::arrivals(gold_venues::Market::Gold, u64::MAX).1,
        gold_venues::generation(),
        state.keys.len(),
    );
    if state.busy || state.seen.is_some_and(|old| !is_due(old, new)) {
        return;
    }
    // bars closed on other data than before: the charts compute their zones again
    let history = state
        .seen
        .is_none_or(|old| (old.1, old.2, old.3) != (new.1, new.2, new.3));
    let keys: Vec<u64> = state.keys.iter().copied().collect();
    state.busy = true;
    state.seen = Some(new);
    state.at = Some(Instant::now());
    let spawned = std::thread::Builder::new()
        .name("gold-zone-volume".into())
        .spawn(move || {
            let volumes = std::panic::catch_unwind(|| read(now)).unwrap_or_default();
            for key in keys {
                data::htf::set_venue_volume(key, volumes.clone(), history);
            }
            if let Ok(mut state) = STATE.lock()
                && let Some(state) = state.as_mut()
            {
                state.busy = false;
            }
        });
    if spawned.is_err() {
        state.busy = false;
    }
}

fn gold_venue_want(now: u64) {
    if gold_venues::in_volume() {
        crate::gold_venue_archive::want(
            gold_venues::Market::Gold,
            now.saturating_sub(HISTORY_DAYS * DAY_MS),
        );
    }
}

fn read(now: u64) -> Vec<VenueVolume> {
    if !gold_venues::in_volume() {
        return Vec::new();
    }
    let started = Instant::now();
    let root = gold_venues::root();
    let today = now / DAY_MS;
    let first = today - HISTORY_DAYS;
    let Ok(mut days) = DAYS.lock() else {
        return Vec::new();
    };
    let days = days.get_or_insert_with(Days::default);
    days.retain(|(_, day), _| *day >= first);
    let mut out = Vec::new();
    for index in gold_venues::wanted(gold_venues::Market::Gold) {
        let live_since = crate::gold_venue_archive::live_since(index);
        let mut volume = Vec::with_capacity(STEPS_A_DAY * (HISTORY_DAYS as usize + 1));
        for day in first..=today {
            if let Some(steps) = days.get(&(index, day)) {
                volume.extend_from_slice(steps);
                continue;
            }
            let start = day * DAY_MS;
            let spans = crate::gold_venue_archive::held(&root, index, day);
            let held = |i: usize| {
                let (a, b) = (start + i as u64 * STEP, start + (i as u64 + 1) * STEP - 1);
                spans.iter().any(|(from, to)| *from <= a && b <= *to)
                    || (live_since != 0
                        && a >= live_since
                        && b < now.saturating_sub(RECORDING_DELAY_MS))
            };
            let mut steps: Vec<f64> = (0..STEPS_A_DAY)
                .map(|i| if held(i) { 0.0 } else { f64::NAN })
                .collect();
            if steps.iter().any(|v| v.is_finite()) {
                for trade in
                    gold_venues::load_in(&root, &[index], start, start + DAY_MS - 1, u64::MAX)
                {
                    // (NaN stays NaN)
                    steps[((trade.time.as_u64() - start) / STEP) as usize] += trade.qty.to_f64();
                }
            }
            volume.extend_from_slice(&steps);
            if day < today && steps.iter().all(|v| v.is_finite()) {
                days.insert((index, day), steps);
            }
        }
        out.push(VenueVolume {
            from: (first * DAY_MS) as i64,
            volume,
        });
    }
    if std::env::var_os("VAYNEX_DEBUG_GOLD_VENUES").is_some() {
        let held: Vec<usize> = out
            .iter()
            .map(|v| v.volume.iter().filter(|x| x.is_finite()).count())
            .collect();
        log::info!(
            "gold zones: 5 min steps held per venue {held:?}, {:?}",
            started.elapsed()
        );
    }
    out
}
