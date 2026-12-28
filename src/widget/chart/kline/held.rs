//! Findings that read the whole history (patterns, order blocks, divergences): every new trade
//! and every change of the order book paints the chart again, up to 30 times a second, and the
//! findings hardly ever change. They are kept for a moment instead of worked out per frame.

use std::any::Any;
use std::cell::RefCell;
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// How old a finding may be on screen while its bars stay the same.
pub(super) const KEPT_FOR: Duration = Duration::from_millis(400);

type Known = rustc_hash::FxHashMap<u64, (Instant, Rc<dyn Any>)>;

thread_local! {
    static USED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static KNOWN: RefCell<Known> = RefCell::new(Known::default());
}

/// A kept finding went into the frame: it is painted once more when the chart falls quiet.
pub(super) fn note_used() {
    USED.set(true);
}

pub(super) fn take_used() -> bool {
    USED.take()
}

/// `find()`, or what it found for the same `key` a moment ago. The key names the finding, its
/// settings and its bars (`bars_key`): a new bar or another setting is worked out at once.
pub(super) fn held<T: 'static>(key: impl Hash, find: impl FnOnce() -> T) -> Rc<T> {
    let mut hash = rustc_hash::FxHasher::default();
    std::any::TypeId::of::<T>().hash(&mut hash);
    key.hash(&mut hash);
    let key = hash.finish();
    let kept = KNOWN.with(|known| {
        known
            .borrow()
            .get(&key)
            .filter(|(at, _)| at.elapsed() < KEPT_FOR)
            .and_then(|(_, found)| Rc::clone(found).downcast::<T>().ok())
    });
    if let Some(found) = kept {
        note_used();
        return found;
    }
    let found = Rc::new(find());
    KNOWN.with(|known| {
        let mut known = known.borrow_mut();
        if known.len() >= 64 {
            known.retain(|_, (at, _)| at.elapsed() < KEPT_FOR);
        }
        known.insert(key, (Instant::now(), Rc::clone(&found) as Rc<dyn Any>));
    });
    found
}

/// Which bars a series holds: its symbol, how many, the first and the last.
pub(super) fn bars_key(series: &data::chart::kline::series::KlineSeries) -> impl Hash + use<> {
    let ends = match series.points() {
        data::chart::kline::series::KlineSeriesPoints::Time(mut points) => {
            let first = points.next().map(|(_, p)| p.kline.time.as_u64());
            (first, points.next_back().map(|(_, p)| p.kline.time.as_u64()))
        }
        _ => (None, None),
    };
    (series.ticker_info.ticker, series.point_count(), ends)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_finding_is_worked_out_again_for_other_bars_or_when_it_is_old() {
        let runs = std::cell::Cell::new(0);
        let find = || {
            runs.set(runs.get() + 1);
            runs.get()
        };
        assert_eq!(*held(("test", 1), find), 1);
        assert_eq!(*held(("test", 1), find), 1);
        assert_eq!(*held(("test", 2), find), 2);
        std::thread::sleep(KEPT_FOR + Duration::from_millis(20));
        assert_eq!(*held(("test", 1), find), 3);
    }
}
