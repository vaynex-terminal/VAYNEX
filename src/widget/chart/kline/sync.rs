//! What the charts of a window share: the crosshair time (the chart under the mouse publishes
//! it, the others draw a line at that time, TradingView's "sync crosshair") and the Data Window
//! switch (a panel with every value of the bar under the mouse).

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

static CROSSHAIR: Mutex<Option<u64>> = Mutex::new(None);
static VERSION: AtomicU64 = AtomicU64::new(0);
static DATA_WINDOW: AtomicBool = AtomicBool::new(false);
const DATA_WINDOW_MARKER: &str = "data-window-on";

/// The time (ms) the hovered chart points at; None when the mouse left the charts.
pub fn publish(time: Option<u64>) {
    if let Ok(mut current) = CROSSHAIR.lock()
        && *current != time
    {
        *current = time;
        VERSION.fetch_add(1, Ordering::Relaxed);
    }
}

pub fn crosshair() -> Option<u64> {
    CROSSHAIR.lock().ok().and_then(|c| *c)
}

/// Bumped on every crosshair change: a chart redraws when it differs from what it saw.
pub fn version() -> u64 {
    VERSION.load(Ordering::Relaxed)
}

/// Asks every chart to redraw (a shared display setting changed).
pub fn bump() {
    VERSION.fetch_add(1, Ordering::Relaxed);
}

static INDICATOR_OPACITY: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(u8::MAX);
const INDICATOR_OPACITY_FILE: &str = "indicator-opacity";

/// How strongly the indicators are drawn against the candles (percent, 20 - 100; 80 by default),
/// kept in the data folder.
pub fn indicator_opacity() -> u8 {
    let mut v = INDICATOR_OPACITY.load(Ordering::Relaxed);
    if v == u8::MAX {
        v = std::fs::read_to_string(data::data_path(Some(INDICATOR_OPACITY_FILE)))
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(80)
            .clamp(20, 100);
        INDICATOR_OPACITY.store(v, Ordering::Relaxed);
    }
    v
}

pub fn set_indicator_opacity(percent: u8) {
    let percent = percent.clamp(20, 100);
    INDICATOR_OPACITY.store(percent, Ordering::Relaxed);
    let _ = std::fs::write(
        data::data_path(Some(INDICATOR_OPACITY_FILE)),
        percent.to_string(),
    );
    VERSION.fetch_add(1, Ordering::Relaxed);
}

/// Chart-wide switches kept in the data folder as marker files (present = switched off), so
/// the default is on: the background grid, and the economic calendar's marks on the charts.
fn switch(file: &str) -> bool {
    !data::data_path(Some(file)).exists()
}

fn set_switch(file: &str, on: bool) {
    let path = data::data_path(Some(file));
    if on {
        let _ = std::fs::remove_file(path);
    } else {
        let _ = std::fs::write(path, "off");
    }
    VERSION.fetch_add(1, Ordering::Relaxed);
}

static GRID: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(2);
static EVENTS: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(2);

fn cached(slot: &std::sync::atomic::AtomicU8, file: &str) -> bool {
    match slot.load(Ordering::Relaxed) {
        2 => {
            let on = switch(file);
            slot.store(u8::from(on), Ordering::Relaxed);
            on
        }
        v => v == 1,
    }
}

static SHORT_LABELS: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(2);

/// Short names on the candles (pattern and order-flow names as initials: "Bullish Engulfing" ->
/// "BE"); off by default: full names are placed beside the candles (`labels`).
pub fn short_labels() -> bool {
    !cached(&SHORT_LABELS, "chart-short-labels")
}

pub fn set_short_labels(on: bool) {
    SHORT_LABELS.store(u8::from(!on), Ordering::Relaxed);
    set_switch("chart-short-labels", !on);
}

/// `text` as it goes on a candle: as it is, or its initials with the numbers kept when short
/// labels are on ("Big buy vs selling 2.27m" -> "BBVS 2.27m", "Hammer" stays).
pub fn candle_label(text: &str) -> String {
    if !short_labels() || text.chars().count() <= 7 {
        return text.to_owned();
    }
    let mut initials = String::new();
    let mut rest: Vec<&str> = Vec::new();
    for word in text.split_whitespace() {
        if word.chars().any(|c| c.is_ascii_digit()) {
            rest.push(word);
        } else if let Some(c) = word.chars().find(|c| c.is_alphabetic()) {
            initials.extend(c.to_uppercase());
        } else if !word
            .chars()
            .all(|c| c.is_ascii_punctuation() || c == '\u{b7}')
        {
            // an arrow or a symbol: kept as it is
            rest.insert(0, word);
        }
    }
    let mut parts: Vec<String> = Vec::new();
    let (symbols, numbers): (Vec<&str>, Vec<&str>) = rest
        .into_iter()
        .partition(|w| !w.chars().any(|c| c.is_ascii_digit()));
    parts.extend(symbols.into_iter().map(str::to_owned));
    if !initials.is_empty() {
        parts.push(initials);
    }
    parts.extend(numbers.into_iter().map(str::to_owned));
    parts.join(" ")
}

/// The background grid lines (TradingView's "Grid lines").
pub fn grid_visible() -> bool {
    cached(&GRID, "chart-grid-off")
}

/// The chart a right-click menu was opened on (window coordinates), for Save chart image.
static MENU_CHART_BOUNDS: Mutex<Option<iced::Rectangle>> = Mutex::new(None);

pub fn set_menu_chart_bounds(bounds: iced::Rectangle) {
    if let Ok(mut b) = MENU_CHART_BOUNDS.lock() {
        *b = Some(bounds);
    }
}

pub fn menu_chart_bounds() -> Option<iced::Rectangle> {
    MENU_CHART_BOUNDS.lock().ok().and_then(|b| *b)
}

/// Right click > Zoom to area: the next left drag on a chart draws the box to zoom into.
static ZOOM_BOX_ARMED: AtomicBool = AtomicBool::new(false);

pub fn set_zoom_box_armed(on: bool) {
    ZOOM_BOX_ARMED.store(on, Ordering::Relaxed);
}

pub fn zoom_box_armed() -> bool {
    ZOOM_BOX_ARMED.load(Ordering::Relaxed)
}

pub fn set_grid_visible(on: bool) {
    GRID.store(u8::from(on), Ordering::Relaxed);
    set_switch("chart-grid-off", on);
}

/// The economic calendar's event marks along the bottom of the charts.
pub fn events_visible() -> bool {
    cached(&EVENTS, "chart-events-off")
}

pub fn set_events_visible(on: bool) {
    EVENTS.store(u8::from(on), Ordering::Relaxed);
    set_switch("chart-events-off", on);
}

pub fn init() {
    DATA_WINDOW.store(
        data::data_path(Some(DATA_WINDOW_MARKER)).exists(),
        Ordering::Relaxed,
    );
    // the others are otherwise read while a chart draws
    grid_visible();
    events_visible();
    short_labels();
    indicator_opacity();
}

pub fn data_window() -> bool {
    DATA_WINDOW.load(Ordering::Relaxed)
}

pub fn toggle_data_window() {
    let on = !data_window();
    DATA_WINDOW.store(on, Ordering::Relaxed);
    VERSION.fetch_add(1, Ordering::Relaxed);
    let marker = data::data_path(Some(DATA_WINDOW_MARKER));
    if on {
        let _ = std::fs::write(marker, b"1");
    } else {
        let _ = std::fs::remove_file(marker);
    }
}

/// The id of the One Click preview (a trade not placed yet: its stop and target are dragged,
/// then it is confirmed).
pub const REPLAY_DRAFT_ID: u32 = u32::MAX;

/// A Bar Replay trade drawn on the chart: its entry, stop / target zones and exit.
#[derive(Debug, Clone)]
pub struct ReplayTradeMark {
    /// The position's number (#3); open positions' stop and target can be dragged.
    pub id: u32,
    pub long: bool,
    pub opened: u64,
    pub entry: f64,
    pub stop: f64,
    pub target: f64,
    /// (bar time, price, why) once closed.
    pub closed: Option<(u64, f64, String)>,
    pub pnl: f64,
    pub r: f64,
    /// A closed trade's place in the account's history (it can be selected and deleted).
    pub history: Option<usize>,
}

/// What the running Bar Replay shows on its chart.
#[derive(Debug, Clone, Default)]
pub struct ReplayMarks {
    pub symbol: String,
    pub trades: Vec<ReplayTradeMark>,
    /// Every waiting order: its number, buy?, price, label (its line can be dragged).
    pub pending: Vec<(u32, bool, f64, String)>,
    /// The replay's current bar (open time, ms).
    pub now: u64,
    /// The closed trade selected on the chart or in the History list.
    pub selected: Option<usize>,
}

static REPLAY_MARKS: Mutex<Option<ReplayMarks>> = Mutex::new(None);

pub fn set_replay_marks(marks: Option<ReplayMarks>) {
    if let Ok(mut m) = REPLAY_MARKS.lock() {
        *m = marks;
    }
}

pub fn replay_marks() -> Option<ReplayMarks> {
    REPLAY_MARKS.lock().ok().and_then(|m| m.clone())
}

/// The running Bar Replay's account: position boxes show their size and money from it.
#[derive(Debug, Clone, Copy)]
pub struct ReplayAccount {
    pub balance: f64,
    pub risk_pct: f64,
    /// Fixed lots instead of a risk percent.
    pub lots: Option<f64>,
    /// Units in one lot.
    pub contract: f64,
}

static REPLAY_ACCOUNT: Mutex<Option<ReplayAccount>> = Mutex::new(None);

pub fn set_replay_account(account: Option<ReplayAccount>) {
    if let Ok(mut a) = REPLAY_ACCOUNT.lock() {
        *a = account;
    }
}

pub fn replay_account() -> Option<ReplayAccount> {
    REPLAY_ACCOUNT.lock().ok().and_then(|a| *a)
}

/// A position box's "Place order" button as last painted: (rect, long, entry, stop, target).
static PLACE_CHIPS: Mutex<Vec<(iced::Rectangle, bool, f64, f64, f64)>> = Mutex::new(Vec::new());

pub fn clear_place_chips() {
    if let Ok(mut c) = PLACE_CHIPS.lock() {
        c.clear();
    }
}

pub fn push_place_chip(rect: iced::Rectangle, long: bool, entry: f64, stop: f64, target: f64) {
    if let Ok(mut c) = PLACE_CHIPS.lock() {
        c.push((rect, long, entry, stop, target));
    }
}

pub fn place_chip_at(p: iced::Point) -> Option<(bool, f64, f64, f64)> {
    PLACE_CHIPS
        .lock()
        .ok()?
        .iter()
        .find(|c| c.0.contains(p))
        .map(|c| (c.1, c.2, c.3, c.4))
}
