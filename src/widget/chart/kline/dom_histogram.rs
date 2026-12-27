//! VAYNEX DOM (order book): the live book as an ATAS-style histogram hugging the price axis.
//! One bar per price row, asks (red) above the price and bids (green) below it, longer for more
//! resting size. The chart streams the full book while the indicator is on (the same depth
//! stream the heatmap uses; the gold CFD gets Binance XAUUSDT shifted to its price).
//!
//! [`DomBook`] lives in the chart pane: it keeps the latest book and follows the big walls
//! against the trades, so it can tell
//! - PULLED (spoof): a big wall that left as the price came near without being traded;
//! - ICEBERG: more traded at a wall than it ever showed while it still stands.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use exchange::adapter::venue_books::{OrderCounts, OrderExit, Venue, VenueBook};
use exchange::depth::Depth;
use exchange::{Trade, UnixMs};
use iced::widget::canvas;
use iced::{Point, Size};
use rustc_hash::FxHashMap;

use super::{KlineWidget, Scene, painting};
use crate::style;

pub const ID: &str = "core.vaynex-dom-book";

/// A level is followed as a wall from this many times the average level near the price.
const WALL_MULT: f64 = 4.0;
/// Levels within this fraction of the price are looked at for walls.
const WALL_BAND: f64 = 0.015;
/// Most levels per side used for the average (the nearest ones).
const AVERAGE_LEVELS: usize = 300;
const MAX_WALLS: usize = 400;
/// A wall that shrank below this share of its largest size is gone.
const GONE_SHARE: f64 = 0.4;
/// A wall must have stood this long before its leaving counts as pulled.
const MIN_PULLED_AGE_MS: u64 = 10_000;
/// ... and been this many times the average level (market makers requote smaller ones all day).
const PULLED_MULT: f64 = 8.0;
/// Pulled walls drawn at once (the most recent).
const MAX_PULLED_SHOWN: usize = 6;
const MIN_ICEBERG_AGE_MS: u64 = 5_000;
/// Events are kept (and faded out) for this long.
const EVENT_KEEP_MS: u64 = 120_000;
const MAX_EVENTS: usize = 60;
/// A redraw for a new book is asked for no more often than this (~8 per second).
pub const REDRAW_EVERY_MS: u64 = 125;
/// Auto row size: rows are grouped until at least this tall.
const MIN_ROW_PX: f64 = 5.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventKind {
    Pulled,
    Iceberg,
    /// One big order cancelled as price came near, seen order by order (Bitstamp, Bitfinex).
    OrderPulled,
    /// One big order traded away, seen order by order.
    OrderFilled,
}

#[derive(Debug, Clone, Copy)]
pub struct BookEvent {
    pub kind: EventKind,
    pub price: f64,
    pub is_bid: bool,
    pub at: u64,
    /// the largest size the wall showed
    pub shown: f64,
    /// traded at its price while it stood
    pub traded: f64,
    /// Order-by-order events: the exchange, what was cancelled, how long it rested, and
    /// whether the exchange said so (Bitstamp) or it was told from the trades (Bitfinex).
    pub venue: Option<Venue>,
    pub cancelled: f64,
    pub rested_ms: u64,
    pub exact: bool,
}

#[derive(Debug, Clone, Copy)]
struct Wall {
    price: f64,
    is_bid: bool,
    first_seen: u64,
    last_seen: u64,
    max_qty: f64,
    traded: f64,
    /// a trade happened at its price
    touched: bool,
    iceberg: bool,
    /// how far the price was when it appeared
    first_distance: f64,
}

/// The live book of one chart and what its big walls did.
pub struct DomBook {
    depth: Arc<Depth>,
    updated: u64,
    last_redraw: u64,
    last_price: Option<f64>,
    walls: FxHashMap<i64, Wall>,
    events: VecDeque<BookEvent>,
    /// The same market's books on other exchanges.
    venues: BTreeMap<Venue, VenueBook>,
    /// Smoothed price gap to each of them, and when it was last updated.
    venue_shift: BTreeMap<Venue, (f64, u64)>,
    /// The bar scale last painted: (size of a full bar, when, row-size key).
    scale: std::cell::Cell<(f64, u64, u64)>,
}

/// Time constant of the smoothed price gap to another exchange's book.
const VENUE_SHIFT_TAU_MS: f64 = 30_000.0;
/// A gap this far from the smoothed one is taken at once.
const VENUE_SHIFT_RESET: f64 = 5.0;
/// Time constant of the bar scale coming down.
const SCALE_TAU_MS: f64 = 10_000.0;

impl Default for DomBook {
    fn default() -> Self {
        Self {
            depth: Arc::new(Depth::default()),
            updated: 0,
            last_redraw: 0,
            last_price: None,
            walls: FxHashMap::default(),
            events: VecDeque::new(),
            venues: BTreeMap::new(),
            venue_shift: BTreeMap::new(),
            scale: std::cell::Cell::new((0.0, 0, 0)),
        }
    }
}

impl DomBook {
    /// Another exchange's book of the same market.
    pub fn on_venue(&mut self, book: VenueBook) {
        // the gap between this book's mid and the other exchange's, smoothed over
        // ~VENUE_SHIFT_TAU_MS: the raw gap moves a few cents every update (two spreads and
        // OKX's book a few seconds old), which moved its levels between rows; the sizes
        // themselves stay live
        let mid = |d: &Depth| {
            Some((d.bids.last_key_value()?.0.to_f64() + d.asks.first_key_value()?.0.to_f64()) / 2.0)
        };
        if let (Some(own), Some(theirs)) = (mid(&self.depth), mid(&book.depth)) {
            let raw = own - theirs;
            let shift = match self.venue_shift.get(&book.venue) {
                Some(&(prev, at)) if (raw - prev).abs() < VENUE_SHIFT_RESET => {
                    let dt = book.at.saturating_sub(at) as f64;
                    let k = 1.0 - (-dt / VENUE_SHIFT_TAU_MS).exp();
                    prev + (raw - prev) * k
                }
                // first, or a jump (a new CFD offset): take it as it is
                _ => raw,
            };
            self.venue_shift.insert(book.venue, (shift, book.at));
        }
        let shift = self.venue_shift(book.venue).unwrap_or(0.0);
        let mid = mid(&book.depth).unwrap_or(0.0);
        for exit in &book.exits {
            if let Some(event) = order_event(book.venue, exit, shift, mid) {
                log::info!(
                    "dom: marked {:?} {} {} @{:.2} shown {:.2}, rested {} s",
                    event.kind,
                    book.venue.name(),
                    side(event.is_bid),
                    event.price,
                    event.shown,
                    event.rested_ms / 1000
                );
                self.push_event(event);
            }
        }
        self.venues.insert(book.venue, book);
    }

    /// How far the other exchange's prices are moved to line up with this book.
    fn venue_shift(&self, venue: Venue) -> Option<f64> {
        self.venue_shift.get(&venue).map(|(shift, _)| *shift)
    }

    /// The size a full-length bar stands for: the biggest row on screen, let down slowly
    /// (SCALE_TAU_MS) when that row shrinks or leaves, so the bars do not all jump at once.
    fn bar_scale(&self, biggest: f64, key: u64, now: u64) -> f64 {
        let (prev, at, prev_key) = self.scale.get();
        let scale = if prev_key == key && prev > 0.0 {
            let dt = now.saturating_sub(at) as f64;
            biggest.max(prev * (-dt / SCALE_TAU_MS).exp())
        } else {
            biggest
        };
        self.scale.set((scale, now, key));
        scale
    }

    fn venues(&self) -> impl Iterator<Item = &VenueBook> {
        self.venues.values()
    }

    /// Takes a new book; `true` when the chart should redraw for it (throttled).
    pub fn on_depth(&mut self, depth: &Arc<Depth>, update_t: UnixMs) -> bool {
        let t = update_t.as_u64();
        self.depth = Arc::clone(depth);
        self.updated = t;
        self.follow_walls(t);
        while self
            .events
            .front()
            .is_some_and(|e| e.at + EVENT_KEEP_MS < t)
        {
            self.events.pop_front();
        }
        if t.saturating_sub(self.last_redraw) >= REDRAW_EVERY_MS {
            self.last_redraw = t;
            return true;
        }
        false
    }

    pub fn on_trades(&mut self, trades: &[Trade]) {
        for trade in trades {
            let price = trade.price.to_f64();
            let qty = trade.qty.to_f64();
            self.last_price = Some(price);
            let Some(wall) = self.walls.get_mut(&trade.price.units) else {
                continue;
            };
            wall.traded += qty;
            wall.touched = true;
            let t = trade.time.as_u64();
            let standing = book_qty(&self.depth, wall.price, wall.is_bid) >= wall.max_qty * 0.5;
            if !wall.iceberg
                && standing
                && wall.traded >= 1.5 * wall.max_qty
                && t.saturating_sub(wall.first_seen) >= MIN_ICEBERG_AGE_MS
            {
                wall.iceberg = true;
                let event = BookEvent {
                    kind: EventKind::Iceberg,
                    price: wall.price,
                    is_bid: wall.is_bid,
                    at: t,
                    shown: wall.max_qty,
                    traded: wall.traded,
                    venue: None,
                    cancelled: 0.0,
                    rested_ms: t.saturating_sub(wall.first_seen),
                    exact: false,
                };
                log::info!(
                    "dom: iceberg {} @{} traded {:.2} vs {:.2} shown",
                    side(wall.is_bid),
                    wall.price,
                    wall.traded,
                    wall.max_qty
                );
                self.push_event(event);
            }
        }
    }

    fn push_event(&mut self, event: BookEvent) {
        self.events.push_back(event);
        while self.events.len() > MAX_EVENTS {
            self.events.pop_front();
        }
    }

    pub fn updated(&self) -> u64 {
        self.updated
    }

    pub fn depth(&self) -> &Depth {
        &self.depth
    }

    pub fn events(&self) -> impl DoubleEndedIterator<Item = &BookEvent> {
        self.events.iter()
    }

    /// Standing walls flagged as icebergs: (price, is_bid, traded, shown).
    fn icebergs(&self) -> impl Iterator<Item = &Wall> {
        self.walls.values().filter(|w| w.iceberg)
    }

    fn follow_walls(&mut self, t: u64) {
        let depth = Arc::clone(&self.depth);
        let (Some((best_bid, _)), Some((best_ask, _))) =
            (depth.bids.last_key_value(), depth.asks.first_key_value())
        else {
            return;
        };
        let (best_bid, best_ask) = (best_bid.to_f64(), best_ask.to_f64());
        let mid = (best_bid + best_ask) / 2.0;
        let band = mid * WALL_BAND;
        let near_bids = depth.bids.iter().rev().take(AVERAGE_LEVELS);
        let near_asks = depth.asks.iter().take(AVERAGE_LEVELS);
        let (sum, n) = near_bids
            .chain(near_asks)
            .filter(|(p, _)| (p.to_f64() - mid).abs() <= band)
            .fold((0.0, 0usize), |(s, n), (_, q)| (s + q.to_f64(), n + 1));
        if n < 10 {
            return;
        }
        let threshold = WALL_MULT * sum / n as f64;
        let distance_of = |price: f64, is_bid: bool| {
            if is_bid {
                best_bid - price
            } else {
                price - best_ask
            }
        };
        let mut seen = |is_bid: bool,
                        levels: &mut dyn Iterator<
            Item = (&exchange::unit::Price, &exchange::unit::qty::Qty),
        >| {
            for (price, qty) in levels {
                let p = price.to_f64();
                if (p - mid).abs() > band {
                    break;
                }
                let q = qty.to_f64();
                if q < threshold {
                    continue;
                }
                if self.walls.len() >= MAX_WALLS && !self.walls.contains_key(&price.units) {
                    continue;
                }
                let wall = self.walls.entry(price.units).or_insert(Wall {
                    price: p,
                    is_bid,
                    first_seen: t,
                    last_seen: t,
                    max_qty: q,
                    traded: 0.0,
                    touched: false,
                    iceberg: false,
                    first_distance: distance_of(p, is_bid),
                });
                wall.last_seen = t;
                wall.max_qty = wall.max_qty.max(q);
            }
        };
        seen(true, &mut depth.bids.iter().rev());
        seen(false, &mut depth.asks.iter());

        // walls not big this time: still there (smaller), or gone
        let near = (mid * 0.001).max((best_ask - best_bid) * 5.0);
        let mut gone = Vec::new();
        for (key, wall) in &mut self.walls {
            if wall.last_seen == t {
                continue;
            }
            let now_qty = book_qty(&depth, wall.price, wall.is_bid);
            let crossed = if wall.is_bid {
                best_ask <= wall.price
            } else {
                best_bid >= wall.price
            };
            if now_qty >= wall.max_qty * GONE_SHARE && !crossed {
                wall.last_seen = t;
                continue;
            }
            gone.push(*key);
        }
        for key in gone {
            let Some(wall) = self.walls.remove(&key) else {
                continue;
            };
            let crossed = if wall.is_bid {
                best_ask <= wall.price
            } else {
                best_bid >= wall.price
            };
            let distance = distance_of(wall.price, wall.is_bid);
            // re-placed a few ticks away with about the same size: moved, not pulled
            let levels = if wall.is_bid {
                &depth.bids
            } else {
                &depth.asks
            };
            let lo = exchange::unit::Price::from_f64(wall.price - near / 4.0);
            let hi = exchange::unit::Price::from_f64(wall.price + near / 4.0);
            let moved = levels
                .range(lo..=hi)
                .any(|(_, q)| q.to_f64() >= wall.max_qty * 0.5);
            let pulled = !crossed
                && !moved
                && !wall.touched
                && wall.traded < wall.max_qty / 3.0
                && wall.max_qty >= threshold * PULLED_MULT / WALL_MULT
                && wall.last_seen.saturating_sub(wall.first_seen) >= MIN_PULLED_AGE_MS
                && distance <= near
                && distance < wall.first_distance
                && (wall.price - mid).abs() <= band;
            if pulled {
                log::info!(
                    "dom: pulled {} @{} {:.2} shown, {:.2} away",
                    side(wall.is_bid),
                    wall.price,
                    wall.max_qty,
                    distance
                );
                self.push_event(BookEvent {
                    kind: EventKind::Pulled,
                    price: wall.price,
                    is_bid: wall.is_bid,
                    at: t,
                    shown: wall.max_qty,
                    traded: wall.traded,
                    venue: None,
                    cancelled: wall.max_qty,
                    rested_ms: wall.last_seen.saturating_sub(wall.first_seen),
                    exact: false,
                });
            }
        }
    }
}

/// What a big single order's leaving means for the DOM, if anything: a pull (cancelled as
/// price came near, after resting a while, and not re-placed nearby: a market maker moving its
/// quote is not a pull) or a fill.
fn order_event(venue: Venue, exit: &OrderExit, shift: f64, mid: f64) -> Option<BookEvent> {
    let near = mid * 0.001;
    let kind = if exit.filled >= exit.shown * 0.5 && exit.filled >= exit.cancelled {
        EventKind::OrderFilled
    } else if exit.cancelled > exit.filled
        && !exit.replaced
        && exit.rested_ms >= MIN_PULLED_AGE_MS
        && exit.distance <= near
        && exit.distance < exit.start_distance
    {
        EventKind::OrderPulled
    } else {
        return None;
    };
    Some(BookEvent {
        kind,
        price: exit.price + shift,
        is_bid: exit.is_bid,
        at: exit.at,
        shown: exit.shown,
        traded: exit.filled,
        venue: Some(venue),
        cancelled: exit.cancelled,
        rested_ms: exit.rested_ms,
        exact: exit.exact,
    })
}

fn side(is_bid: bool) -> &'static str {
    if is_bid { "bid" } else { "ask" }
}

fn book_qty(depth: &Depth, price: f64, is_bid: bool) -> f64 {
    let key = exchange::unit::Price::from_f64(price);
    let levels = if is_bid { &depth.bids } else { &depth.asks };
    levels.get(&key).map_or(0.0, |q| q.to_f64())
}

/// One painted row: its price span, size and what it is.
struct Row {
    lo: f64,
    hi: f64,
    qty: f64,
    is_bid: bool,
    top: f32,
    height: f32,
    big: bool,
    iceberg: Option<(f64, f64)>,
    /// Away from the part of the book the exchange sends in full: only the orders that changed
    /// while connected are known here.
    partial: bool,
    /// Size by source: this chart's own book (Binance), OKX, Bybit.
    parts: [f64; SOURCES],
    /// Order-by-order books (Bitstamp, Bitfinex): orders in the row and the biggest one.
    orders: [(u32, f64); L3_SOURCES],
}

/// The chart's own book plus the other exchanges' (see `venue_slot`).
const SOURCES: usize = 8;
const SOURCE_NAMES: [&str; SOURCES] = [
    "Binance futures",
    "OKX",
    "Bybit",
    "Coinbase spot",
    "Binance spot",
    "Hyperliquid",
    "Bitstamp",
    "Bitfinex",
];
/// The order-by-order sources are the last slots.
const L3_SOURCES: usize = 2;
const FIRST_L3: usize = SOURCES - L3_SOURCES;
/// Another exchange's book older than this is left out.
const VENUE_STALE_MS: u64 = 20_000;

fn venue_slot(venue: Venue) -> usize {
    match venue {
        Venue::Okx => 1,
        Venue::Bybit => 2,
        Venue::Coinbase => 3,
        Venue::BinanceSpot => 4,
        Venue::Hyperliquid => 5,
        Venue::Bitstamp => 6,
        Venue::Bitfinex => 7,
    }
}

pub(super) struct DomHover {
    rows: Vec<Row>,
    pulled: Vec<BookEvent>,
    edges: [Option<f64>; 2],
    colors: [iced::Color; 2],
    full: f32,
    row_px: f32,
    grouped: bool,
    average: f64,
    updated: u64,
    stale: bool,
    event_refresh_at: Option<u64>,
    /// Rows show the biggest single order, not the sum.
    biggest_order: bool,
}

impl DomHover {
    pub(super) fn needs_refresh(&self, now: u64) -> bool {
        (!self.stale && now.saturating_sub(self.updated) > 10_000)
            || self.event_refresh_at.is_some_and(|at| now >= at)
    }
}

/// Row steps tried by "auto": 1, 2, 5, 10, 20, 25, 50 ... book steps.
fn auto_multipliers() -> impl Iterator<Item = u64> {
    [1u64, 2, 5].into_iter().chain((0..6).flat_map(|e| {
        [10u64, 20, 25, 50]
            .into_iter()
            .map(move |m| m * 10u64.pow(e))
    }))
}

impl KlineWidget<'_> {
    /// Paints the histogram and retains the rows that the pointer can inspect.
    #[allow(clippy::too_many_lines)]
    pub(super) fn paint_dom_book(
        &self,
        frame: &mut painting::PaintInputs,
        scene: &Scene,
        palette: &iced::theme::palette::Extended,
    ) -> Option<DomHover> {
        if !self.instances_shown().any(|i| i.kind.as_str() == ID) {
            return None;
        }
        let _alpha = self.indicator_alpha(ID);
        let plot = *scene.primary_plot();
        // beside the GEX and DEX columns it stays inside the DOM's own room
        let (note_x, note_y) = if self.columns_at_right() { (6.0, 32.0) } else { (72.0, 14.0) };
        let note = |frame: &mut painting::PaintInputs, text: &str| {
            frame.fill_text(canvas::Text {
                content: text.to_string(),
                // left of the corner arrow button and the level-size labels
                position: Point::new(plot.x + plot.width - self.dom_inset() - note_x, plot.y + note_y),
                color: iced::Color::from_rgb8(200, 200, 210).scale_alpha(0.8),
                size: 10.0.into(),
                align_x: iced::Alignment::End.into(),
                align_y: iced::Alignment::Center.into(),
                font: style::MONO,
                ..Default::default()
            });
        };
        // the CFD book passes only while its Swissquote reference pair is fresh (convert.rs)
        let cfd_paused = self.base_ticker_info().is_some_and(|info| {
            exchange::adapter::convert::is_convert(&info.ticker)
                && !exchange::adapter::convert::reference_live_for(
                    &info.ticker,
                    exchange::UnixMs::now(),
                )
        });
        const CFD_PAUSED: &str = "DOM: paused, CFD reference not fresh";
        let Some(book) = self.dom_book.filter(|b| b.updated() > 0) else {
            note(
                frame,
                if cfd_paused {
                    CFD_PAUSED
                } else {
                    "DOM: waiting for the order book…"
                },
            );
            return None;
        };
        let depth = book.depth();
        let (Some((best_bid, _)), Some((best_ask, _))) =
            (depth.bids.last_key_value(), depth.asks.first_key_value())
        else {
            note(frame, "DOM: the order book is empty");
            return None;
        };
        let (best_bid, best_ask) = (best_bid.to_f64(), best_ask.to_f64());
        let now = exchange::clock::now_ms();
        let stale = now.saturating_sub(book.updated()) > 10_000;

        let width_pct = self.input_f64(ID, "width_pct", 18.0).clamp(5.0, 60.0) as f32 / 100.0;
        let grouping = self.input_f64(ID, "grouping", 0.0).clamp(0.0, 1000.0) as u64;
        // 0 = the whole book (an older "max_levels" setting is not used any more)
        let max_levels = match self.input_f64(ID, "max_rows", 0.0).clamp(0.0, 5000.0) as usize {
            0 => usize::MAX,
            rows => rows,
        };
        let show_sizes = self.input_bool(ID, "show_sizes", true);
        let big_mult = self.input_f64(ID, "big_mult", 0.0).clamp(0.0, 50.0);
        let show_events = self.input_bool(ID, "show_events", false);
        let show_far = self.input_str(ID, "far_book", "Show (faint)") != "Hide";
        let biggest_order = self.input_str(ID, "row_value", "Sum of orders") == "Biggest order";
        let (bid_color, ask_color) = if self.input_str(ID, "color_mode", "Theme") == "Custom" {
            (
                self.input_color(ID, "bid_color", iced::Color::from_rgb8(38, 166, 154)),
                self.input_color(ID, "ask_color", iced::Color::from_rgb8(239, 83, 80)),
            )
        } else {
            (palette.success.base.color, palette.danger.base.color)
        };
        let opacity = (self.input_f64(ID, "opacity", 75.0).clamp(10.0, 100.0) / 100.0) as f32
            * if stale { 0.4 } else { 1.0 };

        let anchor = scene
            .primary
            .series_percent_anchors
            .first()
            .copied()
            .flatten();
        let y_of = |price: f64| scene.map_primary_plot_with_anchor_f32(price as f32, anchor);

        // the book's own price step: the smallest gap between levels near the price
        let gaps = |levels: &mut dyn Iterator<Item = f64>| {
            let mut prev: Option<f64> = None;
            let mut min = f64::MAX;
            for p in levels.take(40) {
                if let Some(q) = prev {
                    let d = (p - q).abs();
                    if d > 0.0 {
                        min = min.min(d);
                    }
                }
                prev = Some(p);
            }
            min
        };
        let book_step = gaps(&mut depth.bids.keys().rev().map(|p| p.to_f64()))
            .min(gaps(&mut depth.asks.keys().map(|p| p.to_f64())));
        let book_step = if book_step == f64::MAX {
            (best_ask - best_bid).max(1e-9)
        } else {
            book_step
        };
        let px_per_price = (y_of(best_bid) - y_of(best_bid + book_step * 100.0)).abs() as f64
            / (book_step * 100.0);
        if !px_per_price.is_finite() || px_per_price <= 0.0 {
            return None;
        }
        // auto: the chart's own row size (tick size x the multiplier in the chart header, or
        // the footprint's grouped rows while it is on), so the ladder lines up with the price
        // rows; grouped further only to keep rows at least MIN_ROW_PX tall
        // "Every price": one row per book level, whatever the zoom
        let every_price = self.input_str(ID, "row_mode", "Grouped") == "Every price";
        let multiplier = if every_price {
            1
        } else if grouping > 0 {
            grouping
        } else {
            let chart_tick = self.series.first().map(|series| series.tick_size());
            let chart_rows = chart_tick
                .map(|tick| exchange::unit::Price::from_units(tick.units).to_f64())
                .filter(|step| *step > 0.0)
                .map_or(1, |step| ((step / book_step).round() as u64).max(1));
            let footprint_rows = match chart_tick {
                Some(tick) if self.trade_data_enabled && self.footprint.visible => {
                    super::footprint::footprint_row_group(scene, tick, anchor).max(1) as u64
                }
                _ => 1,
            };
            let base = chart_rows.saturating_mul(footprint_rows);
            auto_multipliers()
                .map(|m| m.saturating_mul(base))
                .find(|m| book_step * *m as f64 * px_per_price >= MIN_ROW_PX)
                .unwrap_or(1_000_000)
        };
        let step = book_step * multiplier as f64;
        let row_px = (step * px_per_price) as f32;
        let gap = if row_px >= 5.0 { 1.0 } else { 0.0 };

        // rows: asks grouped upwards from the best ask, bids downwards from the best bid
        let bucket = |p: f64, is_bid: bool| -> i64 {
            let k = p / step;
            // a hair of tolerance so a price on a row edge stays in its own row
            if is_bid {
                (k + 1e-6).floor() as i64
            } else {
                (k - 1e-6).ceil() as i64
            }
        };
        // where the book is known in full: the snapshot range around the price (Binance sends
        // its nearest 1000 levels per side); past it only the levels that changed while
        // connected (or nothing, for an exchange that does not keep them)
        let around = |price: exchange::unit::Price| {
            depth
                .complete
                .iter()
                .find(|(low, high)| price >= *low && price <= *high)
                .copied()
        };
        let best_bid_price = depth.bids.last_key_value().map(|(p, _)| *p);
        let best_ask_price = depth.asks.first_key_value().map(|(p, _)| *p);
        let (full_low, full_high) = if depth.complete.is_empty() {
            (
                depth.bids.first_key_value().map(|(p, _)| p.to_f64()),
                depth.asks.last_key_value().map(|(p, _)| p.to_f64()),
            )
        } else {
            (
                best_bid_price.and_then(around).map(|(low, _)| low.to_f64()),
                best_ask_price
                    .and_then(around)
                    .map(|(_, high)| high.to_f64()),
            )
        };
        // the same market's books on other exchanges (OKX, Bybit), moved by the gap between
        // their mid price and this book's, so they line up with the chart's price
        let chart_mid = (best_bid + best_ask) / 2.0;
        let venues: Vec<(usize, &Depth, f64, (f64, f64), Option<&OrderCounts>)> = book
            .venues()
            .filter(|v| now.saturating_sub(v.at) < VENUE_STALE_MS)
            .filter(|v| match v.venue {
                Venue::Okx => self.input_bool(ID, "src_okx", true),
                Venue::Bybit => self.input_bool(ID, "src_bybit", true),
                Venue::Coinbase => self.input_bool(ID, "src_coinbase", true),
                Venue::BinanceSpot => self.input_bool(ID, "src_binance_spot", true),
                Venue::Bitstamp => self.input_bool(ID, "src_bitstamp", true),
                Venue::Bitfinex => self.input_bool(ID, "src_bitfinex", true),
                Venue::Hyperliquid => self.input_bool(ID, "src_hyperliquid", true),
            })
            .filter_map(|v| {
                let depth = v.depth.as_ref();
                let bid = depth.bids.last_key_value()?.0.to_f64();
                let ask = depth.asks.first_key_value()?.0.to_f64();
                let shift = book
                    .venue_shift(v.venue)
                    .unwrap_or(chart_mid - (bid + ask) / 2.0);
                let low = depth.bids.first_key_value()?.0.to_f64() + shift;
                let high = depth.asks.last_key_value()?.0.to_f64() + shift;
                Some((
                    venue_slot(v.venue),
                    depth,
                    shift,
                    (low, high),
                    v.orders.as_deref(),
                ))
            })
            .collect();
        let in_full = |p: f64| {
            (full_low.is_none_or(|low| p >= low - 1e-9)
                && full_high.is_none_or(|high| p <= high + 1e-9))
                || venues
                    .iter()
                    .any(|(_, _, _, (low, high), _)| p >= low - 1e-9 && p <= high + 1e-9)
        };
        // per row: size by source, and the order-by-order books' orders and biggest order
        type RowParts = ([f64; SOURCES], [(u32, f64); L3_SOURCES]);
        let add = |rows: &mut BTreeMap<i64, RowParts>,
                   k: i64,
                   slot: usize,
                   q: f64,
                   level: Option<exchange::adapter::venue_books::L3Level>| {
            let (parts, orders) = rows.entry(k).or_default();
            // an order-by-order book knows the biggest single order, not just the level
            let single = level.map_or(q, |l| l.biggest);
            let part = &mut parts[slot];
            if biggest_order {
                *part = part.max(single);
            } else {
                *part += q;
            }
            if let Some(level) = level
                && slot >= FIRST_L3
            {
                let (n, biggest) = &mut orders[slot - FIRST_L3];
                *n += level.orders;
                *biggest = biggest.max(level.biggest);
            }
        };
        let mut ask_rows: BTreeMap<i64, RowParts> = BTreeMap::new();
        let mut bid_rows: BTreeMap<i64, RowParts> = BTreeMap::new();
        let sources = std::iter::once((0, depth, 0.0, None)).chain(
            venues
                .iter()
                .map(|&(slot, depth, shift, _, orders)| (slot, depth, shift, orders)),
        );
        for (slot, source, shift, orders) in sources {
            for (price, q) in &source.asks {
                let p = price.to_f64() + shift;
                if !show_far && !in_full(p) {
                    break;
                }
                let k = bucket(p, false);
                if !ask_rows.contains_key(&k) && ask_rows.len() >= max_levels {
                    break;
                }
                let level = orders.and_then(|o| o.asks.get(price).copied());
                add(&mut ask_rows, k, slot, q.to_f64(), level);
            }
            for (price, q) in source.bids.iter().rev() {
                let p = price.to_f64() + shift;
                if !show_far && !in_full(p) {
                    break;
                }
                let k = bucket(p, true);
                if !bid_rows.contains_key(&k) && bid_rows.len() >= max_levels {
                    break;
                }
                let level = orders.and_then(|o| o.bids.get(price).copied());
                add(&mut bid_rows, k, slot, q.to_f64(), level);
            }
        }
        // the edges of the full books are marked, so the thinner area past them reads as
        // "partly known", not as "few orders"
        let ask_edge = venues
            .iter()
            .map(|(_, _, _, (_, high), _)| *high)
            .chain(full_high)
            .reduce(f64::max);
        let bid_edge = venues
            .iter()
            .map(|(_, _, _, (low, _), _)| *low)
            .chain(full_low)
            .reduce(f64::min);
        let icebergs: Vec<&Wall> = if show_events {
            book.icebergs().collect()
        } else {
            Vec::new()
        };
        let mut rows: Vec<Row> = Vec::with_capacity(ask_rows.len() + bid_rows.len());
        for (is_bid, map) in [(false, &ask_rows), (true, &bid_rows)] {
            for (&k, (parts, orders)) in map {
                let qty = if biggest_order {
                    parts.iter().copied().fold(0.0, f64::max)
                } else {
                    parts.iter().sum()
                };
                // an ask row k holds (k-1, k] steps, a bid row [k, k+1)
                let (lo, hi) = if is_bid {
                    (k as f64 * step, (k + 1) as f64 * step)
                } else {
                    ((k - 1) as f64 * step, k as f64 * step)
                };
                // centred on the row's own price, like the price axis labels
                let centre = if is_bid { lo } else { hi };
                let y = y_of(centre);
                // a fine row is at least a hairline
                let height = row_px.max(1.0);
                let top = y - height / 2.0;
                if top + height < plot.y || top > plot.y + plot.height {
                    continue;
                }
                let iceberg = icebergs
                    .iter()
                    .find(|w| w.is_bid == is_bid && w.price >= lo - 1e-9 && w.price <= hi + 1e-9)
                    .map(|w| (w.traded, w.max_qty));
                rows.push(Row {
                    lo,
                    hi,
                    qty,
                    is_bid,
                    top,
                    height,
                    big: false,
                    iceberg,
                    partial: !in_full(if is_bid { hi } else { lo }),
                    parts: *parts,
                    orders: *orders,
                });
            }
        }
        if rows.is_empty() {
            note(frame, "DOM: no book levels in view");
            return None;
        }
        // every price with levels thinner than a pixel: many would be painted over each other
        // into a solid block; each pixel line shows its biggest level instead
        if every_price && row_px < 2.0 {
            let mut by_line: BTreeMap<(bool, i32), Row> = BTreeMap::new();
            for row in rows.drain(..) {
                let key = (row.is_bid, row.top.round() as i32);
                match by_line.get_mut(&key) {
                    Some(kept) if kept.qty >= row.qty => {}
                    Some(kept) => *kept = row,
                    None => {
                        by_line.insert(key, row);
                    }
                }
            }
            rows = by_line.into_values().collect();
        }
        // the biggest level on screen is the one full-length bar; every other is in proportion
        // to it (on a square-root scale, so small levels stay visible next to a giant wall
        // while the order of sizes is kept exactly: a bigger level is always longer)
        let biggest = rows.iter().map(|r| r.qty).fold(0.0_f64, f64::max);
        // a new row size or sum / biggest starts a new scale
        let scale_key = multiplier.wrapping_mul(2) | u64::from(biggest_order);
        let max_qty = book.bar_scale(biggest, scale_key, now);
        let average = rows.iter().map(|r| r.qty).sum::<f64>() / rows.len() as f64;
        if big_mult > 0.0 {
            for row in &mut rows {
                row.big = row.qty >= big_mult * average;
            }
        }
        if max_qty <= 0.0 {
            return None;
        }
        let right = plot.x + plot.width - self.dom_inset();
        let full = plot.width * width_pct;
        let len_of = |q: f64| (full * (q / max_qty).clamp(0.0, 1.0).sqrt() as f32).max(1.0);
        let pulled: Vec<_> = if show_events {
            book.events()
                .filter(|event| {
                    matches!(
                        event.kind,
                        EventKind::Pulled | EventKind::OrderPulled | EventKind::OrderFilled
                    ) && now.saturating_sub(event.at) < EVENT_KEEP_MS
                })
                .rev()
                .take(MAX_PULLED_SHOWN)
                .copied()
                .collect()
        } else {
            Vec::new()
        };

        frame.with_clip(plot, |frame| {
            for row in &rows {
                let color = if row.is_bid { bid_color } else { ask_color };
                let length = len_of(row.qty);
                let h = (row.height - gap).max(1.0);
                // every price: faint small levels, bright walls (Bookmap-like contrast)
                let alpha = if row.big {
                    1.0
                } else if every_price {
                    (0.3 + 0.7 * (row.qty / max_qty).min(1.0).sqrt().sqrt()) as f32
                } else {
                    0.78
                } * if row.partial { 0.55 } else { 1.0 };
                frame.fill_rectangle(
                    Point::new(right - length, row.top),
                    Size::new(length, h),
                    color.scale_alpha(opacity * alpha),
                );
                if row.big {
                    // a big wall: full strength with a light edge on its open side
                    frame.fill_rectangle(
                        Point::new(right - length, row.top),
                        Size::new(2.0, h),
                        lighten(color).scale_alpha(opacity),
                    );
                }
                if row.iceberg.is_some() {
                    let cyan = iced::Color::from_rgb8(90, 200, 255);
                    frame.stroke_rectangle(
                        Point::new(right - length - 1.0, row.top - 1.0),
                        Size::new(length + 1.0, h + 2.0),
                        canvas::Stroke::default()
                            .with_color(cyan.scale_alpha(0.6))
                            .with_width(1.0),
                    );
                }
            }
            for (edge, color) in [(ask_edge, ask_color), (bid_edge, bid_color)] {
                let Some(edge) = edge else { continue };
                let y = y_of(edge);
                if y <= plot.y + 2.0 || y >= plot.y + plot.height - 2.0 {
                    continue;
                }
                frame.stroke(
                    &canvas::Path::line(Point::new(right - full, y), Point::new(right, y)),
                    canvas::Stroke {
                        line_dash: canvas::LineDash {
                            segments: &[2.0, 4.0],
                            offset: 0,
                        },
                        ..canvas::Stroke::default()
                            .with_color(color.scale_alpha(0.45))
                            .with_width(1.0)
                    },
                );
            }
            if show_sizes {
                let lot = self
                    .series
                    .first()
                    .map_or(1.0, |s| data::util::size_lot(&s.ticker_info.ticker));
                paint_sizes(frame, &rows, right, bid_color, ask_color, lot);
            }
            if show_events {
                // walls pulled in the last two minutes: a faint dashed ghost of the size they
                // showed, no text (the hover explains it)
                let amber = iced::Color::from_rgb8(255, 200, 80);
                let violet = iced::Color::from_rgb8(200, 140, 255);
                for event in &pulled {
                    let age = now.saturating_sub(event.at);
                    let fade = 1.0 - (age as f32 / EVENT_KEEP_MS as f32).clamp(0.0, 1.0);
                    let y = y_of(event.price);
                    if y < plot.y || y > plot.y + plot.height {
                        continue;
                    }
                    let length = len_of(event.shown).min(full);
                    let h = row_px.max(3.0);
                    // pulled: dashed amber (one order seen leaving: violet); filled: a solid
                    // outline in its side's colour
                    let (color, dashed) = match event.kind {
                        EventKind::OrderPulled => (violet, true),
                        EventKind::OrderFilled => (
                            lighten(if event.is_bid { bid_color } else { ask_color }),
                            false,
                        ),
                        _ => (amber, true),
                    };
                    frame.stroke(
                        &canvas::Path::rectangle(
                            Point::new(right - length, y - h / 2.0),
                            Size::new(length, h),
                        ),
                        canvas::Stroke {
                            line_dash: canvas::LineDash {
                                segments: if dashed { &[3.0, 3.0] } else { &[] },
                                offset: 0,
                            },
                            ..canvas::Stroke::default()
                                .with_color(color.scale_alpha(0.15 + 0.4 * fade))
                                .with_width(1.0)
                        },
                    );
                }
            }
            if stale {
                note(
                    frame,
                    if cfd_paused {
                        CFD_PAUSED
                    } else {
                        "DOM: book not updating"
                    },
                );
            }
        });

        let event_refresh_at = (!pulled.is_empty()).then(|| now.saturating_add(1_000));
        Some(DomHover {
            rows,
            pulled,
            edges: [ask_edge, bid_edge],
            colors: [bid_color, ask_color],
            full,
            row_px,
            grouped: multiplier > 1,
            average,
            updated: book.updated(),
            stale,
            event_refresh_at,
            biggest_order,
        })
    }

    pub(super) fn paint_dom_hover(
        &self,
        frame: &mut painting::PaintInputs,
        scene: &Scene,
        dom: &DomHover,
    ) {
        // the explanation box under the mouse is off unless asked for
        if !self.input_bool(ID, "show_hover", false) {
            return;
        }
        let Some(cursor) = scene.interaction.cursor else {
            return;
        };
        let plot = *scene.primary_plot();
        let right = plot.x + plot.width - self.dom_inset();
        let at = Point::new(cursor.x_plot, cursor.y_plot);
        if at.x < right - dom.full - 40.0
            || at.x > right
            || at.y < plot.y
            || at.y > plot.y + plot.height
        {
            return;
        }
        let anchor = scene
            .primary
            .series_percent_anchors
            .first()
            .copied()
            .flatten();
        let y_of = |price: f64| scene.map_primary_plot_with_anchor_f32(price as f32, anchor);
        let now = exchange::clock::now_ms();
        let pulled = dom.pulled.iter().find(|event| {
            now.saturating_sub(event.at) < EVENT_KEEP_MS
                && (y_of(event.price) - at.y).abs() <= (dom.row_px / 2.0).max(3.0)
        });
        let row = dom
            .rows
            .iter()
            .find(|r| at.y >= r.top && at.y < r.top + r.height);
        let ticker = self.series.first().map(|s| s.ticker_info.min_ticksize);
        let price_text = |p: f64| match ticker {
            Some(ts) => exchange::unit::Price::from_f64(p)
                .round_to_min_tick(ts)
                .to_string(ts),
            None => format!("{p:.2}"),
        };
        let lot = self
            .series
            .first()
            .map_or(1.0, |s| data::util::size_lot(&s.ticker_info.ticker));
        let near = pulled
            .map(|event| event.price)
            .or(row.map(|r| (r.lo + r.hi) / 2.0))
            .unwrap_or(f64::NAN);
        let abbr = |q: f64| data::util::size_text(q, near, lot);
        let [ask_edge, bid_edge] = dom.edges;
        let [bid_color, ask_color] = dom.colors;
        let text_color = iced::Color::from_rgb8(235, 235, 240);
        let lines: Vec<(String, iced::Color, f32)> =
            if let Some(event) = pulled.filter(|e| e.venue.is_some()) {
                let ago = now.saturating_sub(event.at) / 1000;
                let venue = event.venue.map_or("", Venue::name);
                let side_name = if event.is_bid { "bid" } else { "ask" };
                let how = if event.exact {
                    format!("{venue} reports each order and why it left.")
                } else {
                    format!("{venue} reports each order; fill told from its trades.")
                };
                let rested = event.rested_ms / 1000;
                if event.kind == EventKind::OrderFilled {
                    vec![
                        (
                            format!(
                                "One {side_name} order filled at {}",
                                price_text(event.price)
                            ),
                            if event.is_bid { bid_color } else { ask_color },
                            11.0,
                        ),
                        (
                            format!(
                                "A single {} order on {venue} was traded {ago} s ago",
                                abbr(event.shown)
                            ),
                            text_color,
                            10.0,
                        ),
                        (
                            format!("({} filled) after resting {rested} s.", abbr(event.traded)),
                            text_color,
                            10.0,
                        ),
                        (how, iced::Color::from_rgb8(180, 180, 190), 10.0),
                        (
                            "Means: a real order: someone traded into it.".to_string(),
                            iced::Color::from_rgb8(180, 180, 190),
                            10.0,
                        ),
                    ]
                } else {
                    vec![
                        (
                            format!(
                                "One {side_name} order pulled at {}",
                                price_text(event.price)
                            ),
                            iced::Color::from_rgb8(200, 140, 255),
                            11.0,
                        ),
                        (
                            format!(
                                "A single {} order on {venue} was cancelled {ago} s ago",
                                abbr(event.shown)
                            ),
                            text_color,
                            10.0,
                        ),
                        (
                            format!(
                                "as price came near, after resting {rested} s ({} filled).",
                                abbr(event.traded)
                            ),
                            text_color,
                            10.0,
                        ),
                        (how, iced::Color::from_rgb8(180, 180, 190), 10.0),
                        (
                            "Means: it was not meant to be filled (spoof).".to_string(),
                            iced::Color::from_rgb8(180, 180, 190),
                            10.0,
                        ),
                    ]
                }
            } else if let Some(event) = pulled {
                let ago = now.saturating_sub(event.at) / 1000;
                let (name, means) = if event.is_bid {
                    (
                        "Bid pulled (spoof)",
                        "Fake support: it was not meant to be filled.",
                    )
                } else {
                    (
                        "Ask pulled (spoof)",
                        "Fake resistance: it was not meant to be filled.",
                    )
                };
                vec![
                    (
                        format!("{name} at {}", price_text(event.price)),
                        iced::Color::from_rgb8(255, 200, 80),
                        11.0,
                    ),
                    (
                        format!(
                            "A {} wall was removed {ago} s ago as price came near,",
                            abbr(event.shown)
                        ),
                        text_color,
                        10.0,
                    ),
                    ("without being traded.".to_string(), text_color, 10.0),
                    (
                        format!("Means: {means}"),
                        iced::Color::from_rgb8(180, 180, 190),
                        10.0,
                    ),
                ]
            } else if let Some(row) = row {
                let color = if row.is_bid { bid_color } else { ask_color };
                let range = if dom.grouped {
                    format!("{} – {}", price_text(row.lo), price_text(row.hi))
                } else {
                    price_text(if row.is_bid { row.lo } else { row.hi })
                };
                let (name, what) = if row.is_bid {
                    ("Bids", "Buy orders waiting here (resting, not yet traded).")
                } else {
                    (
                        "Asks",
                        "Sell orders waiting here (resting, not yet traded).",
                    )
                };
                let mut lines = vec![
                    (format!("{name} {range}: {}", abbr(row.qty)), color, 11.0),
                    (what.to_string(), text_color, 10.0),
                    (
                        match row.qty / dom.average.max(f64::MIN_POSITIVE) {
                            r if r < 0.1 => "Under 0.1x the average row on screen.".to_string(),
                            r => format!("{r:.1}x the average row on screen."),
                        },
                        text_color,
                        10.0,
                    ),
                ];
                let sources: Vec<String> = row
                    .parts
                    .iter()
                    .zip(SOURCE_NAMES)
                    .filter(|(q, _)| **q > 0.0)
                    .map(|(q, name)| format!("{name} {}", abbr(*q)))
                    .collect();
                if sources.len() > 1 || row.parts[0] <= 0.0 {
                    lines.push((
                        format!(
                            "{}: {}",
                            if dom.biggest_order {
                                "Biggest order"
                            } else {
                                "By exchange"
                            },
                            sources.join(" · ")
                        ),
                        text_color,
                        10.0,
                    ));
                }
                let orders: Vec<String> = row
                    .orders
                    .iter()
                    .zip(&SOURCE_NAMES[FIRST_L3..])
                    .filter(|((n, _), _)| *n > 0)
                    .map(|((n, biggest), name)| {
                        format!(
                            "{name} {n} order{}, biggest {}",
                            if *n == 1 { "" } else { "s" },
                            abbr(*biggest)
                        )
                    })
                    .collect();
                if !orders.is_empty() {
                    lines.push((format!("Orders: {}", orders.join(" · ")), text_color, 10.0));
                }
                if row.partial {
                    lines.push((
                        "Past the full book: only orders that changed while VAYNEX".to_string(),
                        iced::Color::from_rgb8(255, 200, 80),
                        10.0,
                    ));
                    lines.push((
                        "was connected; older untouched orders here are not known.".to_string(),
                        iced::Color::from_rgb8(255, 200, 80),
                        10.0,
                    ));
                }
                if let Some((traded, shown)) = row.iceberg {
                    lines.push((
                        format!(
                            "ICEBERG: {} traded here vs {} ever shown, still there.",
                            abbr(traded),
                            abbr(shown)
                        ),
                        iced::Color::from_rgb8(90, 200, 255),
                        10.0,
                    ));
                    lines.push((
                        format!(
                            "Means: hidden size keeps refilling: real {}.",
                            if row.is_bid { "support" } else { "resistance" }
                        ),
                        iced::Color::from_rgb8(180, 180, 190),
                        10.0,
                    ));
                } else if row.big {
                    lines.push((
                        format!(
                            "Means: a big wall. Price often {} here; if it is pulled",
                            if row.is_bid {
                                "stops falling"
                            } else {
                                "stops rising"
                            }
                        ),
                        iced::Color::from_rgb8(180, 180, 190),
                        10.0,
                    ));
                    lines.push((
                        "as price comes near, it was not real.".to_string(),
                        iced::Color::from_rgb8(180, 180, 190),
                        10.0,
                    ));
                } else {
                    lines.push((
                        "Means: longer bar = more size price has to get through.".to_string(),
                        iced::Color::from_rgb8(180, 180, 190),
                        10.0,
                    ));
                }
                lines
            } else if let Some(edge) = ask_edge
                .filter(|edge| at.y < y_of(*edge))
                .or(bid_edge.filter(|edge| at.y > y_of(*edge)))
            {
                vec![
                    (
                        format!("Full book ends at {}", price_text(edge)),
                        iced::Color::from_rgb8(200, 200, 210),
                        11.0,
                    ),
                    (
                        "The exchange sends its nearest 1000 levels per side;".to_string(),
                        text_color,
                        10.0,
                    ),
                    (
                        "beyond this line: only orders that changed while connected.".to_string(),
                        text_color,
                        10.0,
                    ),
                ]
            } else {
                return;
            };
        let width =
            lines.iter().map(|l| l.0.chars().count()).max().unwrap_or(0) as f32 * 6.2 + 20.0;
        let height = 16.0 * lines.len() as f32 + 10.0;
        // left of the mouse (the histogram is at the right edge), kept inside the chart
        let x = (at.x - width - 14.0).max(plot.x + 4.0);
        let y = (at.y - height / 2.0).clamp(
            plot.y + 4.0,
            (plot.y + plot.height - height - 4.0).max(plot.y + 4.0),
        );
        let border = lines[0].1;
        // the box at full strength (the indicator opacity would let the chart show through)
        painting::set_dim(false);
        let _full = painting::AlphaScope::new(1.0);
        frame.fill(
            &canvas::Path::rounded_rectangle(
                Point::new(x, y),
                Size::new(width, height),
                5.0.into(),
            ),
            iced::Color::from_rgba8(20, 22, 30, 0.97),
        );
        frame.stroke(
            &canvas::Path::rounded_rectangle(
                Point::new(x, y),
                Size::new(width, height),
                5.0.into(),
            ),
            canvas::Stroke::default()
                .with_color(border.scale_alpha(0.7))
                .with_width(1.0),
        );
        for (i, (content, c, size)) in lines.into_iter().enumerate() {
            frame.fill_text(canvas::Text {
                content,
                position: Point::new(x + 10.0, y + 13.0 + 16.0 * i as f32),
                color: c,
                size: size.into(),
                align_y: iced::Alignment::Center.into(),
                font: style::MONO,
                ..Default::default()
            });
        }
        painting::set_dim(true);
    }
}

/// Rows told apart in labels: at most this many get the bright, bold number.
const BIGGEST_LABELLED: usize = 5;

/// Each row's resting size by the price axis (as the ATAS ladder writes them), in its side's
/// colour. Biggest first: a number that would touch one already written is left out, so dense
/// rows show their largest sizes and never overlap. The biggest walls' numbers are bright, bold.
fn paint_sizes(
    frame: &mut painting::PaintInputs,
    rows: &[Row],
    right: f32,
    bid_color: iced::Color,
    ask_color: iced::Color,
    lot: f64,
) {
    let mut order: Vec<&Row> = rows.iter().collect();
    order.sort_by(|a, b| b.qty.total_cmp(&a.qty));
    let mut taken: Vec<(f32, f32)> = Vec::new();
    for (rank, row) in order.into_iter().enumerate() {
        let centre = row.top + row.height / 2.0;
        let biggest = rank < BIGGEST_LABELLED;
        let size = if biggest { 10.5 } else { 9.5 };
        let (top, bottom) = (centre - size / 2.0 - 1.0, centre + size / 2.0 + 1.0);
        if taken.iter().any(|(t, b)| top < *b && bottom > *t) {
            continue;
        }
        taken.push((top, bottom));
        let side = if row.is_bid { bid_color } else { ask_color };
        let color = if biggest {
            iced::Color {
                r: 0.92 + 0.08 * side.r,
                g: 0.92 + 0.08 * side.g,
                b: 0.92 + 0.08 * side.b,
                a: 1.0,
            }
        } else {
            lighten(side)
        };
        frame.fill_text(canvas::Text {
            content: data::util::size_text(row.qty, (row.lo + row.hi) / 2.0, lot),
            position: Point::new(right - 3.0, centre),
            color,
            size: size.into(),
            align_x: iced::Alignment::End.into(),
            align_y: iced::Alignment::Center.into(),
            font: if biggest {
                iced::Font {
                    weight: iced::font::Weight::Bold,
                    ..style::MONO
                }
            } else {
                style::MONO
            },
            ..Default::default()
        });
    }
}

fn lighten(color: iced::Color) -> iced::Color {
    iced::Color {
        r: color.r + (1.0 - color.r) * 0.5,
        g: color.g + (1.0 - color.g) * 0.5,
        b: color.b + (1.0 - color.b) * 0.5,
        a: color.a,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use exchange::unit::Price;
    use exchange::unit::qty::Qty;

    fn book(bids: &[(f64, f64)], asks: &[(f64, f64)]) -> Arc<Depth> {
        Arc::new(Depth {
            bids: bids
                .iter()
                .map(|(p, q)| (Price::from_f64(*p), Qty::from_f64(*q)))
                .collect(),
            asks: asks
                .iter()
                .map(|(p, q)| (Price::from_f64(*p), Qty::from_f64(*q)))
                .collect(),
            complete: Vec::new(),
            shift: 0,
            ratio: 0.0,
        })
    }

    #[test]
    fn bar_scale_comes_down_slowly_and_goes_up_at_once() {
        let book = DomBook::default();
        assert_eq!(book.bar_scale(100.0, 1, 0), 100.0);
        // the biggest row halves: the scale only eases down
        let eased = book.bar_scale(50.0, 1, 1_000);
        assert!(eased > 85.0 && eased < 100.0, "{eased}");
        // a bigger row: at once
        assert_eq!(book.bar_scale(300.0, 1, 2_000), 300.0);
        // another row size: a new scale
        assert_eq!(book.bar_scale(10.0, 2, 3_000), 10.0);
    }

    #[test]
    fn venue_shift_is_smoothed() {
        let mut book = DomBook::default();
        book.on_depth(
            &book_of(&[(99.9, 1.0)], &[(100.1, 1.0)]),
            UnixMs::from(1_000u64),
        );
        let venue = |bid: f64, ask: f64, at: u64| VenueBook {
            base: "XAU".into(),
            venue: Venue::Okx,
            depth: book_of(&[(bid, 1.0)], &[(ask, 1.0)]),
            at,
            orders: None,
            exits: Vec::new(),
        };
        book.on_venue(venue(98.9, 99.1, 1_000));
        assert!((book.venue_shift(Venue::Okx).unwrap() - 1.0).abs() < 1e-9);
        // the gap jumps to 1.4 for one update: the shift barely moves
        book.on_venue(venue(98.5, 98.7, 4_000));
        let shift = book.venue_shift(Venue::Okx).unwrap();
        assert!(shift > 1.0 && shift < 1.06, "{shift}");
    }

    #[test]
    fn single_orders_pulled_or_filled() {
        let exit = |filled: f64, cancelled: f64, rested_ms: u64, replaced: bool| OrderExit {
            price: 100.0,
            is_bid: true,
            shown: 10.0,
            filled,
            cancelled,
            rested_ms,
            at: 1,
            exact: true,
            start_distance: 0.5,
            distance: 0.05,
            replaced,
        };
        let kind = |e: OrderExit| order_event(Venue::Bitstamp, &e, 0.0, 100.1).map(|e| e.kind);
        assert_eq!(
            kind(exit(0.0, 10.0, 30_000, false)),
            Some(EventKind::OrderPulled)
        );
        // a market maker moving its quote, or an order that came and went at once
        assert_eq!(kind(exit(0.0, 10.0, 30_000, true)), None);
        assert_eq!(kind(exit(0.0, 10.0, 200, false)), None);
        assert_eq!(
            kind(exit(10.0, 0.0, 200, false)),
            Some(EventKind::OrderFilled)
        );
    }

    fn book_of(bids: &[(f64, f64)], asks: &[(f64, f64)]) -> Arc<Depth> {
        book(bids, asks)
    }

    fn ladder(mid: f64, wall_bid: Option<(f64, f64)>, wall_ask: Option<(f64, f64)>) -> Arc<Depth> {
        let mut bids: Vec<(f64, f64)> = (1..=40).map(|i| (mid - i as f64 * 0.1, 1.0)).collect();
        let mut asks: Vec<(f64, f64)> = (1..=40).map(|i| (mid + i as f64 * 0.1, 1.0)).collect();
        if let Some(w) = wall_bid {
            bids.retain(|b| (b.0 - w.0).abs() > 1e-6);
            bids.push(w);
        }
        if let Some(w) = wall_ask {
            asks.retain(|a| (a.0 - w.0).abs() > 1e-6);
            asks.push(w);
        }
        book(&bids, &asks)
    }

    #[test]
    fn a_wall_pulled_near_the_price_is_a_spoof() {
        let mut dom = DomBook::default();
        let wall = (100.0 - 1.5, 100.0);
        for t in 0..30u64 {
            // the price comes down towards the bid wall
            let mid = 99.9 - t as f64 * 0.025;
            dom.on_depth(&ladder(mid, Some(wall), None), UnixMs::new(1_000 + t * 500));
        }
        assert!(dom.events().next().is_none());
        dom.on_depth(&ladder(99.15, None, None), UnixMs::new(16_000));
        let event = dom.events().next().expect("pulled event");
        assert_eq!(event.kind, EventKind::Pulled);
        assert!(event.is_bid);
    }

    #[test]
    fn a_wall_moved_a_tick_is_not_a_spoof() {
        let mut dom = DomBook::default();
        for t in 0..30u64 {
            let mid = 99.9 - t as f64 * 0.025;
            dom.on_depth(
                &ladder(mid, Some((98.5, 100.0)), None),
                UnixMs::new(1_000 + t * 500),
            );
        }
        dom.on_depth(
            &ladder(99.15, Some((98.6, 100.0)), None),
            UnixMs::new(16_000),
        );
        assert!(dom.events().next().is_none());
    }

    #[test]
    fn a_wall_traded_through_is_not_a_spoof() {
        let mut dom = DomBook::default();
        let wall = (100.0 + 0.5, 50.0);
        for t in 0..10u64 {
            dom.on_depth(
                &ladder(100.0, None, Some(wall)),
                UnixMs::new(1_000 + t * 500),
            );
        }
        dom.on_trades(&[Trade {
            aggregate_id: 0,
            time: UnixMs::new(6_000),
            is_sell: false,
            price: Price::from_f64(wall.0),
            qty: Qty::from_f64(40.0),
        }]);
        dom.on_depth(&ladder(100.0, None, None), UnixMs::new(7_000));
        assert!(dom.events().next().is_none());
    }

    #[test]
    fn a_wall_that_keeps_refilling_is_an_iceberg() {
        let mut dom = DomBook::default();
        let wall = (100.0 - 0.3, 20.0);
        for t in 0..14u64 {
            dom.on_depth(
                &ladder(100.0, Some(wall), None),
                UnixMs::new(1_000 + t * 500),
            );
        }
        dom.on_trades(&[Trade {
            aggregate_id: 0,
            time: UnixMs::new(8_000),
            is_sell: true,
            price: Price::from_f64(wall.0),
            qty: Qty::from_f64(35.0),
        }]);
        let event = dom.events().next().expect("iceberg event");
        assert_eq!(event.kind, EventKind::Iceberg);
        assert_eq!(dom.icebergs().count(), 1);
    }

    #[test]
    fn redraws_are_throttled() {
        let mut dom = DomBook::default();
        let depth = ladder(100.0, None, None);
        let asks: Vec<bool> = (0..10u64)
            .map(|i| dom.on_depth(&depth, UnixMs::new(10_000 + i * 50)))
            .collect();
        assert_eq!(asks.iter().filter(|r| **r).count(), 4);
    }
}
