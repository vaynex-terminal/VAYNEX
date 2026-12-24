//! Price alerts (TradingView "Crossing"): fire once when the live price crosses the level.
//! Kept in `alerts.json` of the data folder, so they outlive a restart.
//!
//! Drawing alerts: lines, rays, rectangles and channels whose bell is on fire when the price
//! crosses the line (where it is now), enters the rectangle or leaves the channel.

use exchange::Ticker;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::time::{Duration, Instant};

const ALERTS_FILE: &str = "alerts.json";
/// A drawing alert stays quiet this long after firing the same way (price chopping around a
/// line): a cross up and a cross down each fire once, then wait this long before again.
const DRAWING_COOLDOWN: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Alert {
    pub id: u64,
    pub ticker: Ticker,
    pub symbol: String,
    pub price: f64,
    /// Which side of the level the last seen price was on; `None` until the first price.
    #[serde(skip)]
    last_above: Option<bool>,
}

#[derive(Debug, Default)]
pub struct Alerts {
    pub active: Vec<Alert>,
    /// Older price alerts are no longer made (alert lines are); kept for the tests.
    #[cfg_attr(not(test), allow(dead_code))]
    next_id: u64,
    /// Drawing alerts: (chart, symbol, drawing, edge) -> where the price was and when it last
    /// fired. Every chart numbers its drawings from 1.
    drawing_state: HashMap<(u64, Ticker, u64, u8), EdgeState>,
    /// What each chart's drawings said last: the same line on another chart (a copied tab)
    /// says it once.
    said: HashMap<String, (u64, Instant)>,
    /// Pine script alerts: sources already seen (their alerts at first sight don't fire)
    /// and the (source, alert, bar) events already fired.
    script_sources: std::collections::HashSet<u64>,
    script_fired: std::collections::HashSet<u64>,
}

/// One alert a Pine script raised on a recent bar.
#[derive(Debug, Clone)]
pub struct ScriptEvent {
    /// The script instance on its chart.
    pub source: u64,
    /// The alert call site and bar: fires once.
    pub key: u64,
    pub text: String,
}

#[derive(Debug, Clone, Copy, Default)]
struct EdgeState {
    /// Side of the edge the last price was on (+1 / -1; 0 = not armed yet).
    side: i8,
    /// The drawing's revision when armed: moved by the trader, it re-arms instead of firing.
    revision: u64,
    /// Last fired going up (side +1) / down (side -1).
    fired_up: Option<Instant>,
    fired_down: Option<Instant>,
}

/// Where a drawing with its bell on is, at the current time.
#[derive(Debug, Clone)]
pub struct DrawingTarget {
    pub id: u64,
    pub name: &'static str,
    pub shape: Shape,
    /// Changes whenever the drawing is moved or edited (a dragged alert line).
    pub revision: u64,
}

#[derive(Debug, Clone, Copy)]
pub enum Shape {
    /// Trend line / ray / horizontal line: its price now.
    Line(f64),
    /// Rectangle: fires on entering.
    Zone { low: f64, high: f64 },
    /// Channel: fires on leaving through either edge.
    Channel { low: f64, high: f64 },
}

#[derive(Debug, Clone)]
pub struct FiredDrawing {
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct Fired {
    pub symbol: String,
    pub price: f64,
    pub last: f64,
}

/// The lowest and highest price traded since the last check, in the order they came.
#[derive(Debug, Clone, Copy, Default)]
pub struct Range {
    low: Option<(f64, u64)>,
    high: Option<(f64, u64)>,
    count: u64,
}

impl Range {
    pub fn add(&mut self, trades: &[exchange::Trade]) {
        for trade in trades {
            let price = trade.price.to_f64();
            self.count += 1;
            if self.low.is_none_or(|(low, _)| price < low) {
                self.low = Some((price, self.count));
            }
            if self.high.is_none_or(|(high, _)| price > high) {
                self.high = Some((price, self.count));
            }
        }
    }

    /// The prices to check one after the other, ending with the last one.
    pub fn path(&self, last: f64) -> Vec<f64> {
        let (Some(low), Some(high)) = (self.low, self.high) else {
            return vec![last];
        };
        let mut path = if low.1 <= high.1 {
            vec![low.0, high.0, last]
        } else {
            vec![high.0, low.0, last]
        };
        path.dedup();
        path
    }
}

impl Alerts {
    pub fn load() -> Self {
        let active: Vec<Alert> = std::fs::read_to_string(data::data_path(Some(ALERTS_FILE)))
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        let next_id = active.iter().map(|a| a.id).max().unwrap_or(0);
        Self {
            active,
            next_id,
            drawing_state: HashMap::new(),
            said: HashMap::new(),
            script_sources: Default::default(),
            script_fired: Default::default(),
        }
    }

    /// Script alerts to show now. A script seen for the first time (just added or the app
    /// just started) only records what it already reports, so old bars never fire.
    /// `sources`: every script with alerts on, also those reporting nothing now.
    pub fn on_script(&mut self, sources: &[u64], events: &[ScriptEvent]) -> Vec<String> {
        let mut fired = Vec::new();
        let new_sources: std::collections::HashSet<u64> = sources
            .iter()
            .copied()
            .filter(|source| !self.script_sources.contains(source))
            .collect();
        for event in events {
            if self.script_fired.insert(event.key) && !new_sources.contains(&event.source) {
                fired.push(event.text.clone());
            }
        }
        self.script_sources.extend(new_sources);
        if self.script_fired.len() > 4_096 {
            // bars move on; keep the set small (recent events stay reported and re-enter)
            self.script_fired
                .retain(|key| events.iter().any(|e| e.key == *key));
        }
        fired
    }

    /// Whether the script reported before (`on_script`).
    pub fn knows_script(&self, source: u64) -> bool {
        self.script_sources.contains(&source)
    }

    fn save(&self) {
        if cfg!(test) {
            return;
        }
        if let Ok(text) = serde_json::to_string_pretty(&self.active)
            && let Err(err) = std::fs::write(data::data_path(Some(ALERTS_FILE)), text)
        {
            log::warn!("alerts: could not save: {err}");
        }
    }

    /// Only these charts are open: the others' drawings start fresh when they come back.
    pub fn keep_charts(&mut self, charts: &[u64]) {
        self.drawing_state.retain(|key, _| charts.contains(&key.0));
        self.said
            .retain(|_, (_, at)| at.elapsed() < DRAWING_COOLDOWN);
    }

    /// Feed a chart's latest price and its drawings with their bell on; returns what fired.
    pub fn on_drawings(
        &mut self,
        chart: u64,
        ticker: &Ticker,
        last: f64,
        targets: &[DrawingTarget],
    ) -> Vec<FiredDrawing> {
        self.on_drawings_at(chart, ticker, last, targets, Instant::now())
    }

    fn on_drawings_at(
        &mut self,
        chart: u64,
        ticker: &Ticker,
        last: f64,
        targets: &[DrawingTarget],
        now: Instant,
    ) -> Vec<FiredDrawing> {
        if !last.is_finite() {
            return Vec::new();
        }
        let (symbol, _) = ticker.display_symbol_and_type();
        let mut fired = Vec::new();
        let mut seen = Vec::new();
        for target in targets {
            // (edge, side now, fires when the side becomes, text)
            let checks: Vec<(u8, i8, i8, String)> = match target.shape {
                Shape::Line(price) => {
                    // reaching the level counts as crossing it, from either side
                    let was = self
                        .drawing_state
                        .get(&(chart, *ticker, target.id, 0))
                        .map_or(0, |s| s.side);
                    let side = match was {
                        1 if last <= price => -1,
                        -1 if last >= price => 1,
                        0 => {
                            if last >= price {
                                1
                            } else {
                                -1
                            }
                        }
                        same => same,
                    };
                    let way = if side > 0 {
                        "up through"
                    } else {
                        "down through"
                    };
                    vec![(
                        0,
                        side,
                        side,
                        format!("{} crossed {way} {} at {price:.2}", symbol, target.name),
                    )]
                }
                Shape::Zone { low, high } => {
                    let inside = if last >= low && last <= high { 1 } else { -1 };
                    vec![(
                        0,
                        inside,
                        1,
                        format!("{} entered {} {low:.2} - {high:.2}", symbol, target.name),
                    )]
                }
                Shape::Channel { low, high } => vec![
                    (
                        0,
                        if last > high { 1 } else { -1 },
                        1,
                        format!("{symbol} broke above {} top {high:.2}", target.name),
                    ),
                    (
                        1,
                        if last < low { 1 } else { -1 },
                        1,
                        format!("{symbol} broke below {} bottom {low:.2}", target.name),
                    ),
                ],
            };
            for (edge, side, fires_on, text) in checks {
                let key = (chart, *ticker, target.id, edge);
                seen.push(key);
                let entry = self.drawing_state.entry(key).or_default();
                let moved = entry.side != 0 && entry.revision != target.revision;
                let changed = entry.side != 0 && entry.side != side && !moved;
                entry.side = side;
                entry.revision = target.revision;
                let last_fired = if side > 0 {
                    &mut entry.fired_up
                } else {
                    &mut entry.fired_down
                };
                let cooled = last_fired.is_none_or(|at| now.duration_since(at) >= DRAWING_COOLDOWN);
                if changed && side == fires_on && cooled {
                    *last_fired = Some(now);
                    let said_elsewhere = self.said.get(&text).is_some_and(|(by, at)| {
                        *by != chart && now.duration_since(*at) < DRAWING_COOLDOWN
                    });
                    if said_elsewhere {
                        continue;
                    }
                    self.said.insert(text.clone(), (chart, now));
                    fired.push(FiredDrawing {
                        text: format!("{text} (last {last:.2})"),
                    });
                }
            }
        }
        // a bell turned off (or the drawing deleted) starts fresh when turned on again
        self.drawing_state
            .retain(|key, _| key.0 != chart || seen.contains(key));
        fired
    }

    #[cfg(test)]
    pub fn add(&mut self, ticker: Ticker, price: f64) {
        let (symbol, _) = ticker.display_symbol_and_type();
        self.next_id += 1;
        self.active.push(Alert {
            id: self.next_id,
            ticker,
            symbol,
            price,
            last_above: None,
        });
        self.save();
    }

    pub fn remove(&mut self, id: u64) {
        self.active.retain(|a| a.id != id);
        self.save();
    }

    pub fn levels_for(&self, ticker: &Ticker) -> Vec<f64> {
        self.active
            .iter()
            .filter(|a| a.ticker == *ticker)
            .map(|a| a.price)
            .collect()
    }

    /// Feed the latest price of a symbol; returns the alerts it crossed (and removes them).
    pub fn on_price(&mut self, ticker: &Ticker, last: f64) -> Vec<Fired> {
        if !last.is_finite() {
            return Vec::new();
        }
        let mut fired = Vec::new();
        self.active.retain_mut(|alert| {
            if alert.ticker != *ticker {
                return true;
            }
            let above = last >= alert.price;
            let crossed = alert.last_above.is_some_and(|was| was != above);
            alert.last_above = Some(above);
            if crossed {
                fired.push(Fired {
                    symbol: alert.symbol.clone(),
                    price: alert.price,
                    last,
                });
            }
            !crossed
        });
        if !fired.is_empty() {
            self.save();
        }
        fired
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn script_alerts_fire_once_and_not_for_bars_seen_at_start() {
        let mut store = Alerts::default();
        let event = |key, text: &str| ScriptEvent {
            source: 7,
            key,
            text: text.to_owned(),
        };
        // first sight: the alert already on the chart does not fire
        assert!(store.on_script(&[7], &[event(1, "old")]).is_empty());
        assert!(store.on_script(&[7], &[]).is_empty());
        assert_eq!(store.on_script(&[7], &[event(2, "new")]), ["new"]);
        assert!(store.on_script(&[7], &[event(2, "new")]).is_empty());
    }

    use super::*;
    use exchange::adapter::Exchange;

    #[test]
    fn fires_once_on_cross_not_on_first_price() {
        let t = Ticker::new("XAUUSDT", Exchange::BinanceLinear);
        let mut alerts = Alerts::default();
        alerts.add(t, 3880.0);
        assert!(
            alerts.on_price(&t, 3885.0).is_empty(),
            "first price only arms it"
        );
        assert!(alerts.on_price(&t, 3881.0).is_empty());
        let fired = alerts.on_price(&t, 3879.5);
        assert_eq!(fired.len(), 1);
        assert!(alerts.active.is_empty(), "a fired alert is removed");
    }

    fn line(id: u64, price: f64, revision: u64) -> [DrawingTarget; 1] {
        [DrawingTarget {
            id,
            name: "alert",
            shape: Shape::Line(price),
            revision,
        }]
    }

    #[test]
    fn alert_line_fires_once_per_cross_both_directions() {
        let t = Ticker::new("XAUUSDT", Exchange::BinanceLinear);
        let mut alerts = Alerts::default();
        let start = Instant::now();
        let at = |s: u64| start + Duration::from_secs(s);
        let level = line(7, 3546.95, 1);
        assert!(
            alerts.on_drawings_at(1, &t, 3540.0, &level, at(0)).is_empty(),
            "first price only arms it"
        );
        assert!(
            alerts.on_drawings_at(1, &t, 3546.0, &level, at(1)).is_empty(),
            "below: quiet"
        );
        let up = alerts.on_drawings_at(1, &t, 3546.95, &level, at(2));
        assert_eq!(up.len(), 1, "reaching the level from below fires");
        assert!(up[0].text.contains("up through"));
        assert!(
            alerts.on_drawings_at(1, &t, 3550.0, &level, at(3)).is_empty(),
            "staying above: once only"
        );
        assert!(alerts.on_drawings_at(1, &t, 3560.0, &level, at(4)).is_empty());
        let down = alerts.on_drawings_at(1, &t, 3545.0, &level, at(5));
        assert_eq!(down.len(), 1, "crossing back down fires too");
        assert!(down[0].text.contains("down through"));
        // chopping right after: the same direction waits for the cooldown
        assert!(alerts.on_drawings_at(1, &t, 3548.0, &level, at(6)).is_empty());
        assert!(alerts.on_drawings_at(1, &t, 3545.0, &level, at(7)).is_empty());
        assert_eq!(
            alerts.on_drawings_at(1, &t, 3547.0, &level, at(200)).len(),
            1,
            "after the cooldown it fires again"
        );
    }

    #[test]
    fn dragging_an_alert_line_rearms_instead_of_firing() {
        let t = Ticker::new("XAUUSDT", Exchange::BinanceLinear);
        let mut alerts = Alerts::default();
        let now = Instant::now();
        assert!(
            alerts
                .on_drawings_at(1, &t, 3550.0, &line(1, 3540.0, 1), now)
                .is_empty()
        );
        // dragged above the price: the side changed, but nothing crossed
        assert!(
            alerts
                .on_drawings_at(1, &t, 3550.0, &line(1, 3560.0, 2), now)
                .is_empty()
        );
        assert!(
            alerts
                .on_drawings_at(1, &t, 3555.0, &line(1, 3560.0, 2), now)
                .is_empty()
        );
        assert_eq!(
            alerts
                .on_drawings_at(1, &t, 3561.0, &line(1, 3560.0, 2), now)
                .len(),
            1,
            "then a real cross fires"
        );
    }

    #[test]
    fn a_spike_through_a_line_and_back_between_two_checks_fires() {
        use exchange::unit::{Price, Qty};
        let t = Ticker::new("XAUUSDT", Exchange::BinanceLinear);
        let mut alerts = Alerts::default();
        let level = line(1, 3550.0, 1);
        let now = Instant::now();
        assert!(alerts.on_drawings_at(1, &t, 3549.0, &level, now).is_empty());
        let mut range = Range::default();
        range.add(&[3549.2, 3550.4, 3549.5].map(|price| exchange::Trade {
            aggregate_id: 0,
            time: exchange::UnixMs::new(0),
            is_sell: false,
            price: Price::from_f64(price),
            qty: Qty::from_f64(1.0),
        }));
        assert_eq!(range.path(3549.5), [3549.2, 3550.4, 3549.5]);
        let fired: usize = range
            .path(3549.5)
            .into_iter()
            .map(|price| alerts.on_drawings_at(1, &t, price, &level, now).len())
            .sum();
        assert_eq!(fired, 2, "up through it and back down");
        assert_eq!(Range::default().path(1.0), [1.0]);
    }

    #[test]
    fn charts_of_one_symbol_keep_their_own_alerts() {
        let t = Ticker::new("XAUUSDT", Exchange::BinanceLinear);
        let mut alerts = Alerts::default();
        let now = Instant::now();
        // the first line of each chart has the same number
        let (one, two) = (line(1, 3550.0, 1), line(1, 3560.0, 9));
        for (last, first, second) in [
            (3540.0, 0, 0),
            (3551.0, 1, 0),
            (3552.0, 0, 0),
            (3561.0, 0, 1),
        ] {
            assert_eq!(alerts.on_drawings_at(1, &t, last, &one, now).len(), first);
            assert_eq!(alerts.on_drawings_at(2, &t, last, &two, now).len(), second);
        }
        // the same line in a copied tab says it once
        let mut alerts = Alerts::default();
        for (last, fired) in [(3540.0, 0), (3551.0, 1)] {
            let of = |alerts: &mut Alerts, chart| {
                alerts.on_drawings_at(chart, &t, last, &one, now).len()
            };
            assert_eq!(of(&mut alerts, 1) + of(&mut alerts, 2), fired);
        }
        // a closed chart starts fresh
        alerts.keep_charts(&[2]);
        assert!(alerts.on_drawings_at(1, &t, 3540.0, &one, now).is_empty());
    }

    #[test]
    fn drawing_alerts() {
        let t = Ticker::new("XAUUSDT", Exchange::BinanceLinear);
        let mut alerts = Alerts::default();
        let line = [DrawingTarget {
            id: 1,
            name: "trend line",
            shape: Shape::Line(3880.0),
            revision: 0,
        }];
        assert!(
            alerts.on_drawings(1, &t, 3870.0, &line).is_empty(),
            "first price only arms it"
        );
        assert_eq!(alerts.on_drawings(1, &t, 3881.0, &line).len(), 1, "crossed up");
        assert!(
            alerts.on_drawings(1, &t, 3882.0, &line).is_empty(),
            "still above: quiet"
        );
        let zone = [DrawingTarget {
            id: 2,
            name: "rectangle",
            shape: Shape::Zone {
                low: 3800.0,
                high: 3810.0,
            },
            revision: 0,
        }];
        assert!(alerts.on_drawings(1, &t, 3790.0, &zone).is_empty());
        assert_eq!(alerts.on_drawings(1, &t, 3805.0, &zone).len(), 1, "entered");
        let channel = [DrawingTarget {
            id: 3,
            name: "channel",
            shape: Shape::Channel {
                low: 3700.0,
                high: 3750.0,
            },
            revision: 0,
        }];
        assert!(alerts.on_drawings(1, &t, 3720.0, &channel).is_empty());
        assert!(
            alerts.on_drawings(1, &t, 3740.0, &channel).is_empty(),
            "inside: quiet"
        );
        assert_eq!(
            alerts.on_drawings(1, &t, 3699.0, &channel).len(),
            1,
            "broke below"
        );
    }

    #[test]
    fn other_symbols_do_not_trigger() {
        let gold = Ticker::new("XAUUSDT", Exchange::BinanceLinear);
        let btc = Ticker::new("BTCUSDT", Exchange::BinanceLinear);
        let mut alerts = Alerts::default();
        alerts.add(gold, 3880.0);
        alerts.on_price(&btc, 1.0);
        alerts.on_price(&btc, 100_000.0);
        assert_eq!(alerts.active.len(), 1);
    }
}
