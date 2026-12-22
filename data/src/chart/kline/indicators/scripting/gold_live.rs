//! What the Gold Plans saw and said when each bar closed, kept on disk.
//!
//! A signal is worth recording as it happened: later loads (a late trade, a repaired hole, other
//! venues turned on) would otherwise move it. While a chart is live and all its data is in, the
//! flow and setups of each M1 and M5 bar are written down as the bar closes
//! (`gold-plans/live/<day>.bin`; without a chart `gold_watch` in the app does it); every later run over that bar takes them from here.
//!
//! The replay of the stored history (`gold_history` in the app) also leaves its setups here, for
//! the first days of a chart, which lack the days before them.

use super::IndicatorFrame;
use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock, RwLock};

const DAY_MS: i64 = 86_400_000;
const KEEP_DAYS: i64 = 60;
/// A bar computed later than this after its close was not live.
const LIVE_MS: i64 = 10_000;
/// time, interval, 10 flow values, buy, sell, buy count, sell count, 6 setups.
const FIELDS: usize = 22;
const RECORD: usize = 8 + 4 + 8 * FIELDS;

type Row = [f64; FIELDS];
type Key = (u32, i64);

fn folder() -> PathBuf {
    crate::market_cache_path("gold-plans/live")
}

fn encode((interval, time): Key, row: &Row) -> Vec<u8> {
    let mut out = Vec::with_capacity(RECORD);
    out.extend_from_slice(&time.to_le_bytes());
    out.extend_from_slice(&interval.to_le_bytes());
    for value in row {
        out.extend_from_slice(&value.to_le_bytes());
    }
    out
}

fn decode(bytes: &[u8]) -> Option<(Key, Row)> {
    let time = i64::from_le_bytes(bytes.get(..8)?.try_into().ok()?);
    let interval = u32::from_le_bytes(bytes.get(8..12)?.try_into().ok()?);
    let mut row = [0.0; FIELDS];
    for (value, raw) in row.iter_mut().zip(bytes[12..].chunks_exact(8)) {
        *value = f64::from_le_bytes(raw.try_into().ok()?);
    }
    Some(((interval, time), row))
}

fn kept() -> &'static RwLock<HashMap<Key, Row>> {
    static KEPT: OnceLock<RwLock<HashMap<Key, Row>>> = OnceLock::new();
    KEPT.get_or_init(|| {
        let oldest = exchange::clock::now_ms() as i64 / DAY_MS - KEEP_DAYS;
        let mut rows = HashMap::new();
        for item in std::fs::read_dir(folder()).into_iter().flatten().flatten() {
            let path = item.path();
            let day = path
                .file_stem()
                .and_then(|s| s.to_str()?.parse::<i64>().ok());
            match day {
                Some(day) if day < oldest => {
                    let _ = std::fs::remove_file(&path);
                }
                Some(_) => {
                    for raw in std::fs::read(&path)
                        .unwrap_or_default()
                        .chunks_exact(RECORD)
                    {
                        if let Some((key, row)) = decode(raw) {
                            rows.entry(key).or_insert(row);
                        }
                    }
                }
                None => {}
            }
        }
        RwLock::new(rows)
    })
}

fn row_of(frame: &IndicatorFrame) -> Option<Row> {
    let trade = frame.chart.trade?;
    let mut row = [f64::NAN; FIELDS];
    for (value, from) in row.iter_mut().zip(&trade.wick[..10]) {
        *value = from.unwrap_or(f64::NAN);
    }
    row[10] = trade.buy_qty;
    row[11] = trade.sell_qty;
    row[12] = trade.buy_count as f64;
    row[13] = trade.sell_count as f64;
    row[16..].copy_from_slice(&frame.gold_setup);
    Some(row)
}

fn apply(row: &Row, frame: &mut IndicatorFrame) {
    // a bar written down without a chart is in ounces, a chart may count dollars: the bar's own
    // quantities stay where it has any
    let mut trade = frame
        .chart
        .trade
        .unwrap_or(indicator_engine::TradeAggregate {
            buy_qty: row[10],
            sell_qty: row[11],
            ..Default::default()
        });
    // the numbers that show an unbroken run stay this run's own
    for (value, from) in trade.wick[..10].iter_mut().zip(row) {
        *value = from.is_finite().then_some(*from);
    }
    trade.buy_count = row[12] as u64;
    trade.sell_count = row[13] as u64;
    frame.chart.trade = Some(trade);
    frame.gold_setup.copy_from_slice(&row[16..]);
}

/// Puts what was seen live into a closed bar's frame; whether there was any.
pub fn recall(frame: &mut IndicatorFrame, interval: u64) -> bool {
    let key = (interval as u32, frame.time);
    let Ok(rows) = kept().read() else {
        return false;
    };
    rows.get(&key).map(|row| apply(row, frame)).is_some()
}

/// Whether the bar was seen live.
pub fn is_live(interval: u64, time: i64) -> bool {
    kept()
        .read()
        .is_ok_and(|rows| rows.contains_key(&(interval as u32, time)))
}

/// The first bar seen live.
pub fn since() -> Option<i64> {
    kept().read().ok()?.keys().map(|key| key.1).min()
}

/// Whether a bar closing now is one to write down.
fn closes_live(time: i64, interval: i64, settled_since: Option<i64>, now: i64) -> bool {
    settled_since.is_some_and(|since| since <= time)
        && (0..LIVE_MS).contains(&(now - time - interval))
}

/// A closed bar: as it was seen live, or written down now when this is that moment.
pub(super) fn keep(frame: &mut IndicatorFrame, interval: u64) {
    if recall(frame, interval) {
        return;
    }
    let settled = frame.context.as_ref().and_then(|c| c.settled_since);
    write_down(frame, interval, settled);
}

/// A bar that closed just now, read on complete data without a chart: written down unless a
/// chart has done so. Whether it was.
pub fn note(frame: &IndicatorFrame, interval: u64) -> bool {
    write_down(frame, interval, Some(frame.time))
}

fn write_down(frame: &IndicatorFrame, interval: u64, settled: Option<i64>) -> bool {
    let now = exchange::clock::now_ms() as i64;
    if !closes_live(frame.time, interval as i64, settled, now) {
        return false;
    }
    let (Some(row), Ok(mut rows)) = (row_of(frame), kept().write()) else {
        return false;
    };
    let key = (interval as u32, frame.time);
    if rows.contains_key(&key) {
        return false;
    }
    let write = || -> std::io::Result<()> {
        std::fs::create_dir_all(folder())?;
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(folder().join(format!("{}.bin", frame.time / DAY_MS)))?
            .write_all(&encode(key, &row))
    };
    if let Err(e) = write() {
        log::warn!("Gold Plans live record: {e}");
    }
    rows.insert(key, row);
    true
}

// ---- the replay's setups ------------------------------------------------------------------------

/// Setups of the stored history: the minutes it covers, and those that have any.
#[derive(Default)]
struct Replay {
    span: (i64, i64),
    setups: BTreeMap<i64, [f64; 6]>,
}

impl Replay {
    /// Whether it says the same as `old` over all that `old` covers, and starts no earlier.
    fn extends(&self, old: &Replay) -> bool {
        self.span.0 == old.span.0
            && self.span.1 >= old.span.1
            && self
                .setups
                .range(old.span.0..=old.span.1)
                .eq(old.setups.range(old.span.0..=old.span.1))
    }
}

static REPLAY: Mutex<Option<Replay>> = Mutex::new(None);
static VERSION: AtomicU64 = AtomicU64::new(0);

/// Counts the replays taken.
pub fn replay_version() -> u64 {
    VERSION.load(Ordering::Relaxed)
}

pub fn set_replay(span: (i64, i64), setups: BTreeMap<i64, [f64; 6]>) {
    if let Ok(mut replay) = REPLAY.lock() {
        let new = Replay { span, setups };
        // minutes added at the end change nothing for the charts' first days
        let same = replay.as_ref().is_some_and(|old| new.extends(old));
        *replay = Some(new);
        if !same {
            VERSION.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// The setups of the bar in the replay (none = zeros), if it covers the bar.
pub(super) fn replayed(time: i64) -> Option<[f64; 6]> {
    let replay = REPLAY.lock().ok()?;
    let replay = replay.as_ref()?;
    (replay.span.0..=replay.span.1)
        .contains(&time)
        .then(|| replay.setups.get(&time).copied().unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bar_comes_back_as_it_was_seen() {
        let mut frame = super::super::test_frame(120_000);
        let mut trade = indicator_engine::TradeAggregate {
            buy_qty: 5.5,
            sell_qty: 2.0,
            buy_count: 7,
            sell_count: 3,
            ..Default::default()
        };
        trade.wick[8] = Some(0.4);
        trade.wick[10] = Some(11.0);
        frame.chart.trade = Some(trade);
        frame.gold_setup[3] = -2.5;
        let row = row_of(&frame).unwrap();
        let bytes = encode((60_000, 120_000), &row);
        assert_eq!(bytes.len(), RECORD);
        let (key, back) = decode(&bytes).unwrap();
        assert_eq!(key, (60_000, 120_000));
        let mut later = super::super::test_frame(120_000);
        let mut other = trade;
        (other.buy_qty, other.wick[8], other.wick[10]) = (9.0, None, Some(40.0));
        later.chart.trade = Some(other);
        apply(&back, &mut later);
        let got = later.chart.trade.unwrap();
        assert_eq!((got.buy_qty, got.wick[8]), (9.0, Some(0.4)));
        assert_eq!((got.wick[0], got.wick[10]), (None, Some(40.0)));
        assert_eq!(later.gold_setup, frame.gold_setup);
        later.chart.trade = None;
        apply(&back, &mut later);
        assert_eq!(later.chart.trade.unwrap().buy_qty, 5.5);
    }

    #[test]
    fn a_replay_that_only_grew_changes_no_chart() {
        let replay = |span, rows: &[(i64, f64)]| Replay {
            span,
            setups: rows.iter().map(|(t, v)| (*t, [*v; 6])).collect(),
        };
        let old = replay((10, 20), &[(5, 9.0), (12, 1.0)]);
        assert!(replay((10, 30), &[(12, 1.0), (25, 2.0)]).extends(&old));
        assert!(!replay((10, 30), &[(12, -1.0)]).extends(&old));
        assert!(!replay((8, 30), &[(12, 1.0)]).extends(&old));
    }

    #[test]
    fn only_bars_closing_now_on_complete_data_are_kept() {
        let live = |settled, now| closes_live(600_000, 60_000, settled, now);
        assert!(live(Some(600_000), 660_500));
        assert!(!live(Some(600_001), 660_500)); // data came in during the bar
        assert!(!live(None, 660_500));
        assert!(!live(Some(0), 659_999));
        assert!(!live(Some(0), 675_000));
    }
}
