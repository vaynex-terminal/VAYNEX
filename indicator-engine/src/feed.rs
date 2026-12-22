//! Series from outside the chart (US dollar index, yields, CFTC positions, funding, long / short
//! ratios ...) for `feed.value(name, ago)`. The host fetches a series once a script has asked for
//! it and stores its points here, each with the time it became known, so an old bar never sees a
//! figure that was published after it closed.
//!
//! A name may hold `{cot}` or `{perp}`: the host says per instrument what they stand for.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, OnceLock, RwLock};

/// (known from, Unix ms; value), ascending by time.
pub type Points = Vec<(i64, f64)>;

#[derive(Default)]
struct Store {
    points: HashMap<String, Arc<Points>>,
    /// Instruments whose scripts asked for a series.
    asked: HashMap<String, BTreeSet<u64>>,
    aliases: HashMap<u64, Vec<(String, String)>>,
    versions: HashMap<u64, u64>,
}

fn store() -> &'static RwLock<Store> {
    static STORE: OnceLock<RwLock<Store>> = OnceLock::new();
    STORE.get_or_init(Default::default)
}

/// What the placeholders of a name stand for on this instrument (`cot` -> `088691`).
pub fn set_aliases(instrument_key: u64, aliases: &[(&str, &str)]) {
    let same = store().read().is_ok_and(|store| {
        store.aliases.get(&instrument_key).is_some_and(|known| {
            known.len() == aliases.len()
                && known
                    .iter()
                    .zip(aliases)
                    .all(|(a, b)| a.0 == b.0 && a.1 == b.1)
        })
    });
    if same {
        return;
    }
    if let Ok(mut store) = store().write() {
        store.aliases.insert(
            instrument_key,
            aliases
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect(),
        );
    }
}

/// The full name of a series on this instrument; None when the instrument has no such series.
fn resolve(store: &Store, instrument_key: u64, name: &str) -> Option<String> {
    if !name.contains('{') {
        return Some(name.to_owned());
    }
    let mut full = name.to_owned();
    for (alias, value) in store.aliases.get(&instrument_key)? {
        full = full.replace(&format!("{{{alias}}}"), value);
    }
    (!full.contains('{')).then_some(full)
}

/// Every series a script has asked for in this run.
pub fn asked() -> Vec<String> {
    store()
        .read()
        .map(|store| store.asked.keys().cloned().collect())
        .unwrap_or_default()
}

/// Replace a series. With `redraw`, the charts that use it are rebuilt; without, only the open
/// bar reads the new points.
pub fn set_points(name: &str, points: Points, redraw: bool) {
    if let Ok(mut store) = store().write() {
        store.points.insert(name.to_owned(), Arc::new(points));
        if redraw {
            let keys = store.asked.get(name).cloned().unwrap_or_default();
            for key in keys {
                *store.versions.entry(key).or_default() += 1;
            }
        }
    }
}

/// Changes when a series this instrument's scripts read was redrawn.
pub fn version(instrument_key: u64) -> u64 {
    store()
        .read()
        .ok()
        .and_then(|store| store.versions.get(&instrument_key).copied())
        .unwrap_or(0)
}

/// The value known at `at`, `ago` points back.
pub fn value(instrument_key: u64, name: &str, at: i64, ago: usize) -> Option<f64> {
    let full = {
        let store = store().read().ok()?;
        let full = resolve(&store, instrument_key, name)?;
        if store
            .asked
            .get(&full)
            .is_some_and(|keys| keys.contains(&instrument_key))
        {
            return at_time(store.points.get(&full)?, at, ago);
        }
        full
    };
    let mut store = store().write().ok()?;
    store
        .asked
        .entry(full.clone())
        .or_default()
        .insert(instrument_key);
    at_time(store.points.get(&full)?, at, ago)
}

fn at_time(points: &Points, at: i64, ago: usize) -> Option<f64> {
    let known = points.partition_point(|(time, _)| *time <= at);
    points
        .get(known.checked_sub(ago + 1)?)
        .map(|(_, value)| *value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bar_reads_only_what_was_known_at_its_close() {
        set_points("t:a", vec![(10, 1.0), (20, 2.0), (30, 3.0)], true);
        assert_eq!(value(901, "t:a", 9, 0), None);
        assert_eq!(value(901, "t:a", 20, 0), Some(2.0));
        assert_eq!(value(901, "t:a", 29, 1), Some(1.0));
        assert_eq!(value(901, "t:a", 29, 2), None);
    }

    #[test]
    fn names_follow_the_instrument_and_only_its_charts_redraw() {
        assert_eq!(value(902, "t:{cot}", 50, 0), None);
        assert!(!asked().iter().any(|name| name.contains('{')));
        set_aliases(902, &[("cot", "gold")]);
        assert_eq!(value(902, "t:{cot}", 50, 0), None);
        assert!(asked().contains(&"t:gold".to_owned()));
        let (used, other) = (version(902), version(903));
        set_points("t:gold", vec![(10, 5.0)], true);
        assert_eq!(value(902, "t:{cot}", 50, 0), Some(5.0));
        assert_eq!((version(902), version(903)), (used + 1, other));
        set_points("t:gold", vec![(10, 6.0)], false);
        assert_eq!(version(902), used + 1);
    }
}
