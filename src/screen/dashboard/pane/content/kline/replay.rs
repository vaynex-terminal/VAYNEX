//! Bar Replay / backtest with a practice account (TradingView's Bar Replay, A-Backtest,
//! FX Replay): the chart is cut at a past bar and moves forward bar by bar (by hand, playing,
//! or dragging the timeline like a video). Market, limit and stop orders with a stop loss and a
//! take profit are simulated on the bars that follow, sized from a risk percent or in lots; the
//! trades are drawn on the chart (entry, TP / SL zones, exit), every closed trade goes to the
//! journal and the statistics, and a session can be saved and resumed. The bars are fed to the
//! chart as history, so every indicator sees only what was known then.

use chrono::{Datelike, Months, NaiveDate};
use exchange::{Kline, Timeframe, UnixMs};
use iced::widget::{
    button, canvas, checkbox, column, container, mouse_area, pick_list, row, scrollable, slider,
    text, text_input,
};
use iced::{Alignment, Element, Length};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

mod companion;
mod market;

#[derive(Debug, Clone)]
pub enum Message {
    /// A waiting order's line dragged on the chart to this price.
    MoveOrder {
        id: u32,
        price: f64,
    },
    /// An open position's stop (or target) dragged on the chart to this price.
    MoveLevel {
        id: u32,
        stop: bool,
        price: f64,
    },
    PlayPause,
    VerifiedTicksOnly(bool),
    TradeThroughLimits(bool),
    ToggleCompanion,
    FeeBps(String),
    SlippagePrice(String),
    Step,
    StepTen,
    Back,
    ToStart,
    Speed(&'static str),
    Random,
    Exit,
    /// The start date typed ("2025-03-14" or "2025-03-14 09:30", UTC).
    DateInput(String),
    /// Start the replay at the typed date.
    GoTo,
    ToggleCalendar,
    CalendarMonth(NaiveDate),
    CalendarDay(u64),
    /// The timeline is being dragged (bar index).
    Scrub(f32),
    /// The timeline was let go: the chart moves to it.
    ScrubDone,
    /// The side panel: order ticket, statistics, journal (None hides it).
    Panel(Option<Panel>),
    // the order ticket
    Side(bool),
    OrderKind(&'static str),
    PriceInput(String),
    SlInput(String),
    TpInput(String),
    RewardRisk(&'static str),
    SizeMode(&'static str),
    Risk(&'static str),
    LotsInput(String),
    PlaceOrder,
    /// Close every open position / move every stop to its entry / cancel every waiting order.
    ClosePosition,
    BreakEven,
    CancelOrder,
    /// One position or waiting order, by its number.
    CloseOne(u32),
    BreakEvenOne(u32),
    CancelOne(u32),
    AutoBreakEven(bool),
    /// The ticket's trailing stop ("1R" / "Off"), partial take profit ("50% at 1R") and tag.
    Trail(&'static str),
    Partial(&'static str),
    TagInput(String),
    /// Where Random picks its start.
    RandomRange(&'static str),
    /// What Next moves by: "Bar" or a smaller time frame ("5m").
    StepInterval(&'static str),
    /// Other charts follow this replay's time.
    SyncCharts(bool),
    /// History: show only one tag's trades ("All tags" = every trade).
    TagFilter(String),
    /// Statistics by group: every account's trades, not the active one's only.
    AllAccounts(bool),
    /// Close half of one position at the current price.
    CloseHalf(u32),
    Mode(&'static str),
    Spread(&'static str),
    BalanceInput(String),
    ResetAccount,
    /// Pick the long / short position tool on the chart.
    PositionTool(bool),
    // accounts
    AccountPick(String),
    NewAccountName(String),
    AddAccount,
    DeleteAccount,
    /// The active account's leverage ("1:100").
    Leverage(&'static str),
    /// The new account form: its leverage and market.
    NewLeverage(&'static str),
    NewMode(&'static str),
    // sessions
    SaveSession,
    LoadSession(String),
    /// One Click trade (the box at the chart's top right): shows the trade on this side on the
    /// chart first (its stop loss and take profit can be dragged), pressed again it is placed.
    QuickTrade(bool),
    /// The One Click preview placed (a market order now, sized by the box).
    QuickConfirm,
    /// The One Click preview dropped.
    QuickCancel,
    /// The risk % typed in the One Click box.
    QuickRiskInput(String),
    /// The replay bar folded (controls and timeline only) or unfolded.
    ToggleCompact,
    /// History: a closed trade clicked (selected, and the chart moves to it).
    ShowTrade(usize),
    /// A closed trade's box clicked on the chart (None: clicked elsewhere).
    SelectTrade(Option<usize>),
    /// History: the delete button pressed once (it asks to press again).
    AskDeleteTrade(usize),
    /// A closed trade removed from the account (a test trade): its result leaves the balance.
    DeleteTrade(usize),
    // kept for the tests and the older call sites
    Buy,
    Sell,
    Close,
    OrderType(&'static str),
    LimitInput(String),
    Cancel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Panel {
    /// The order ticket and the open position.
    Trade,
    /// The practice accounts: balance, margin, leverage, new accounts.
    Account,
    /// Every closed trade in detail, and the saved sessions.
    History,
    /// What the trades add up to.
    Stats,
}

/// A CFD (lots of 100 units, leverage 1:100) or a futures contract (units, 1:20).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    Cfd,
    Futures,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum OrderKind {
    Market,
    Limit,
    Stop,
}

impl OrderKind {
    fn label(self) -> &'static str {
        match self {
            Self::Market => "Market",
            Self::Limit => "Limit",
            Self::Stop => "Stop",
        }
    }
}

/// What an order carries to its position beyond the stop and the target: a trailing stop, a
/// partial take profit and the setup's tag.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Exits {
    /// Trailing stop distance in R (0: off): the stop follows the best price by this much,
    /// never back.
    #[serde(default)]
    pub trail_r: f64,
    /// Close `partial_frac` of the position at `partial_r` R in profit (0: off).
    #[serde(default)]
    pub partial_r: f64,
    #[serde(default)]
    pub partial_frac: f64,
    /// The setup's name, for the journal and the statistics ("" = none).
    #[serde(default)]
    pub tag: String,
    /// How it got in: "Market", "Limit" or "Stop" ("" = not known).
    #[serde(default)]
    pub order: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Position {
    /// Its number, shared with the order it came from (#3).
    id: u32,
    long: bool,
    entry: f64,
    stop: f64,
    /// The stop it was opened with (its 1R).
    first_stop: f64,
    target: f64,
    units: f64,
    risk: f64,
    opened_at: u64,
    #[serde(default)]
    entry_source: ExecutionSource,
    /// The spread paid for it.
    cost: f64,
    /// The furthest price went its way / against it since the fill (price distance).
    best: f64,
    worst: f64,
    /// Bars it has been open.
    bars: u32,
    #[serde(default)]
    exits: Exits,
    /// The best price reached since the fill (0 = the entry): the trailing stop follows it.
    #[serde(default)]
    extreme: f64,
    /// The partial take profit is done.
    #[serde(default)]
    partial_done: bool,
    /// Units at the fill (0 = `units`), money taken by partial closes so far, and the exit
    /// value (price x units) of those closes.
    #[serde(default)]
    initial_units: f64,
    #[serde(default)]
    realized: f64,
    #[serde(default)]
    closed_value: f64,
}

impl Position {
    fn one_r(&self) -> f64 {
        (self.entry - self.first_stop).abs()
    }

    /// The partial take profit's price while it is still to come.
    fn partial_price(&self) -> Option<f64> {
        (!self.partial_done && self.exits.partial_r > 0.0 && self.exits.partial_frac > 0.0).then(
            || {
                let d = self.exits.partial_r * self.one_r();
                if self.long {
                    self.entry + d
                } else {
                    self.entry - d
                }
            },
        )
    }

    /// The best price moved to `price` (if it is better): the trailing stop follows.
    fn reach(&mut self, price: f64) {
        if self.extreme == 0.0 {
            self.extreme = self.entry;
        }
        self.extreme = if self.long {
            self.extreme.max(price)
        } else {
            self.extreme.min(price)
        };
        let d = self.exits.trail_r * self.one_r();
        if d <= 0.0 {
            return;
        }
        if self.long {
            self.stop = self.stop.max(self.extreme - d);
        } else {
            self.stop = self.stop.min(self.extreme + d);
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
enum ExecutionSource {
    #[default]
    Unknown,
    Manual,
    Ohlc,
    Recorded,
}

impl ExecutionSource {
    fn label(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Manual => "manual",
            Self::Ohlc => "OHLC",
            Self::Recorded => "recorded ticks",
        }
    }
}

/// A limit or stop order waiting for price to come to it.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Pending {
    id: u32,
    long: bool,
    kind: OrderKind,
    price: f64,
    stop_dist: f64,
    target_dist: f64,
    #[serde(default)]
    exits: Exits,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ClosedTrade {
    #[serde(default)]
    entry_source: ExecutionSource,
    pub long: bool,
    pub pnl: f64,
    pub r: f64,
    /// Trade timestamp when verified ticks were available, otherwise the bar time.
    pub closed_at: u64,
    #[serde(default)]
    pub recorded_exit: bool,
    #[serde(default)]
    pub opened_at: u64,
    #[serde(default)]
    pub entry: f64,
    #[serde(default)]
    pub exit: f64,
    #[serde(default)]
    pub stop: f64,
    #[serde(default)]
    pub target: f64,
    #[serde(default)]
    pub reason: String,
    /// Units traded (lots x the lot size), the money at risk to the first stop, the spread paid.
    #[serde(default)]
    pub units: f64,
    #[serde(default)]
    pub risk: f64,
    #[serde(default)]
    pub cost: f64,
    /// The best and the worst the trade stood at while open, in R.
    #[serde(default)]
    pub best_r: f64,
    #[serde(default)]
    pub worst_r: f64,
    /// Bars it was open.
    #[serde(default)]
    pub bars: u32,
    /// The setup's tag ("" = none).
    #[serde(default)]
    pub tag: String,
    /// Part of it was closed before the end (partial take profit or by hand); `exit` is the
    /// average exit price.
    #[serde(default)]
    pub partial: bool,
    /// The chart it was made on ("XAUUSDT 5m"), the replay it belongs to (when that was started,
    /// ms) and its order ("Market", "Limit", "Stop"). Empty / 0 on trades from before 0.12.113.
    #[serde(default)]
    pub market: String,
    #[serde(default)]
    pub run: u64,
    #[serde(default)]
    pub order: String,
    /// What random entries with its side, stop and target made on the bars seen then.
    #[serde(default)]
    pub chance: Option<Chance>,
}

/// Random entries' results for one trade.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Chance {
    /// Mean and standard deviation, in R.
    pub r: f64,
    pub sd: f64,
    /// Share that ended in profit, %.
    pub win: f64,
}

/// A practice account kept across replays (data folder, `replay-accounts.json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredAccount {
    name: String,
    start_balance: f64,
    balance: f64,
    peak: f64,
    max_drawdown: f64,
    #[serde(default)]
    closed: Vec<ClosedTrade>,
    #[serde(default = "default_leverage")]
    leverage: f64,
    #[serde(default)]
    mode: Option<Mode>,
    #[serde(default)]
    spread: f64,
}

fn default_leverage() -> f64 {
    100.0
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct AccountsFile {
    active: String,
    accounts: Vec<StoredAccount>,
}

fn accounts_path() -> std::path::PathBuf {
    data::data_path(Some("replay-accounts.json"))
}

/// A saved replay session (data folder, `replay-sessions/*.json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Session {
    label: String,
    saved: String,
    /// The bar the replay stood on (open time, ms).
    pub(super) at: u64,
    start_balance: f64,
    balance: f64,
    peak: f64,
    max_drawdown: f64,
    risk_pct: f64,
    reward_risk: f64,
    mode: Mode,
    closed: Vec<ClosedTrade>,
    #[serde(default)]
    open: Option<OpenSessionState>,
    #[serde(default)]
    market: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct OpenSessionState {
    positions: Vec<Position>,
    pending: Vec<Pending>,
    next_id: u32,
    leverage: f64,
    spread: f64,
    auto_be: bool,
    #[serde(default)]
    account: Option<String>,
}

pub(super) struct HistoryRequest {
    /// Set when the request loads the finer candles Next steps through.
    pub interval: Option<Timeframe>,
    pub id: uuid::Uuid,
    pub target: UnixMs,
    pub end: UnixMs,
    pub bars: Vec<Kline>,
    pub handle: Option<iced::task::Handle>,
}

/// The bar the replay stands in when the time frame was raised mid-bar: what was known up to
/// the replay clock (built from the finer bars), and the part still to come.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Forming {
    /// The bar so far: the bar's open time, prices and volume up to `clock`.
    pub shown: Kline,
    /// The rest of the bar from `clock` to its close (open time = `clock`); `None` when nothing
    /// traded in it.
    pub rest: Option<Kline>,
    /// False when the finer bars do not reach the bar's close: the rest is then the whole
    /// bar's high and low (conservative).
    pub rest_exact: bool,
    /// The replay clock (ms, exclusive): nothing after it is shown.
    pub clock: u64,
}

/// What the trader chose in the replay bar and ticket, kept for the next replay.
#[derive(Debug, Clone)]
pub(super) struct Choices {
    speed: f32,
    interval: Option<Timeframe>,
    sync_charts: bool,
    random_range: &'static str,
    trail_choice: &'static str,
    partial_choice: &'static str,
    tag_text: String,
    verified_ticks_only: bool,
    trade_through_limits: bool,
    compact: bool,
    panel: Option<Panel>,
}

/// The replay other charts follow (TradingView's "All charts" replay): which chart leads,
/// which replay of it, and its clock. The leading chart refreshes it while it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Lead {
    pub chart: u64,
    pub generation: u64,
    pub clock: u64,
    pub at: Instant,
}

static LEAD: std::sync::Mutex<Option<Lead>> = std::sync::Mutex::new(None);
static GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
/// A lead not refreshed for this long is gone (its chart closed).
pub(super) const LEAD_TIMEOUT: Duration = Duration::from_secs(5);

pub(super) fn publish_lead(lead: Option<Lead>) {
    if let Ok(mut slot) = LEAD.lock() {
        *slot = lead;
    }
}

/// The running lead, unless it is stale.
pub(super) fn lead() -> Option<Lead> {
    LEAD.lock()
        .ok()
        .and_then(|slot| *slot)
        .filter(|lead| lead.at.elapsed() < LEAD_TIMEOUT)
}

/// Ends `chart`'s lead (other charts stop following).
pub(super) fn end_lead(chart: u64) {
    if let Ok(mut slot) = LEAD.lock()
        && slot.is_some_and(|lead| lead.chart == chart)
    {
        *slot = None;
    }
}

pub struct Replay {
    pub(super) history_request: Option<HistoryRequest>,
    /// This replay's number (followers tell one replay from the next by it).
    pub(super) generation: u64,
    /// This chart only follows another chart's replay: no orders, no controls.
    pub(super) follower: bool,
    /// The lead clock last followed.
    pub(super) followed_clock: u64,
    /// Other charts follow this replay's time.
    pub(super) sync_charts: bool,
    /// The time frame of `full`.
    pub(super) full_tf: Option<Timeframe>,
    /// Set while the bar the replay stands in is only partly known (time frame raised mid-bar).
    pub(super) forming: Option<Forming>,
    /// The finest bars this replay has seen (time frame, bars): they build a raised time frame's
    /// bar up to the replay clock.
    pub(super) fine: Option<(Timeframe, Vec<Kline>)>,
    /// The time frame changed and its candles are loading: the replay clock to resume at.
    pub(super) retime_clock: Option<u64>,
    /// Next moves by this much inside the bar (None: a whole bar), TradingView's replay
    /// interval.
    pub(super) interval: Option<Timeframe>,
    pub(super) warmup_bars: usize,
    pub(super) calendar_first_year: i32,
    /// Every bar loaded when the replay started, oldest first.
    pub full: Vec<Kline>,
    /// The last bar shown.
    pub pos: usize,
    /// While the timeline is dragged: the bar it points at.
    pub scrub: Option<usize>,
    playing: bool,
    /// Bars a second while playing.
    speed: f32,
    next_at: Instant,
    panel: Option<Panel>,
    // the practice account
    balance: f64,
    start_balance: f64,
    balance_text: String,
    risk_pct: f64,
    reward_risk: f64,
    stop_text: String,
    tp_text: String,
    mode: Mode,
    /// Every open position and every order waiting to fill (several at once, A-Backtest style).
    positions: Vec<Position>,
    pub closed: Vec<ClosedTrade>,
    peak: f64,
    max_drawdown: f64,
    pub(super) note: String,
    /// Units in one CFD lot of this market (gold 100 oz, silver 5000, forex 100 000, else 1).
    contract: f64,
    long_side: bool,
    kind: OrderKind,
    price_text: String,
    size_in_lots: bool,
    lots_text: String,
    /// The risk % being typed in the One Click box (None: it shows the ticket's risk).
    quick_risk_text: Option<String>,
    /// The closed trade selected (History list / its box on the chart).
    pub selected_trade: Option<usize>,
    /// One Click: the side shown on the chart, waiting for Confirm (Some(true) = buy).
    quick_draft: Option<bool>,
    /// The replay bar folded to its controls and the timeline.
    compact: bool,
    /// The side panel's page last open (the panel button opens it again).
    last_panel: Panel,
    /// History: the trade whose delete button was pressed once (a second press deletes).
    confirm_delete: Option<usize>,
    auto_be: bool,
    trail_choice: &'static str,
    partial_choice: &'static str,
    tag_text: String,
    /// Where Random picks its start: the loaded chart or the last N months.
    pub(super) random_range: &'static str,
    /// History: only trades with this tag ("" = all).
    tag_filter: String,
    all_accounts: bool,
    /// When this replay was started (ms): its trades' `run`.
    run: u64,
    /// The account's trades before this replay started (the baseline uses this replay's).
    pub(super) first_trade: usize,
    /// The random baseline, kept until a trade closes or the replay moves.
    baseline_cache: std::cell::RefCell<Option<((usize, usize, usize), Option<Baseline>)>>,
    spread: f64,
    pending: Vec<Pending>,
    /// The next order number.
    next_id: u32,
    pub date_text: String,
    calendar_month: Option<NaiveDate>,
    /// The chart's symbol and time frame (the journal's lines).
    pub label: String,
    /// The trades the chart held when the replay started, by time: fed bar by bar, so the
    /// footprint replays too.
    pub trades: Vec<exchange::Trade>,
    /// The next trade not shown yet.
    pub trade_next: usize,
    pub(super) archive_session: uuid::Uuid,
    pub(super) archive_window: Option<(u64, u64)>,
    pub(super) archive_pending: bool,
    pub(super) archive_over_budget: bool,
    pub(super) archive_managed: bool,
    pub(super) contiguous_trade_spans: Vec<(u64, u64)>,
    pub(super) queued_archive_step: i64,
    pub(super) depth_requested: bool,
    pub(super) depth_history: std::sync::Arc<crate::screen::dashboard::recorder::ReplayDepth>,
    execution_tick_count: usize,
    pub(super) verified_ticks_only: bool,
    trade_through_limits: bool,
    show_companion: bool,
    fee_bps: String,
    slippage_price: String,
    execution_ohlc_reason: Option<&'static str>,
    depth_summary: String,
    /// A session asked to be resumed: the bar time the chart should move to.
    pub(super) resume_session: Option<Session>,
    pub(super) market: Option<String>,
    /// The active practice account's name, and the others (kept with their trades).
    account_name: String,
    other_accounts: Vec<StoredAccount>,
    new_account_name: String,
    /// The active account's leverage (1:N), and the new account form's.
    leverage: f64,
    new_leverage: f64,
    new_mode: Mode,
}

/// Units in one standard CFD lot of `symbol`.
pub fn lot_units(symbol: &str) -> f64 {
    let s = symbol.to_ascii_uppercase();
    if s.contains("XAU") || s.contains("PAXG") || s.contains("GOLD") {
        100.0
    } else if s.contains("XAG") {
        5000.0
    } else if ["EUR", "GBP", "AUD", "NZD", "CAD", "CHF", "JPY"]
        .iter()
        .any(|c| s.contains(c))
    {
        100_000.0
    } else {
        1.0
    }
}

const SPEEDS: [&str; 7] = ["0.5x", "1x", "2x", "3x", "5x", "10x", "20x"];
pub(super) const WARMUP_BARS: usize = 20;
const RISKS: [&str; 7] = ["0.25%", "0.5%", "1%", "1.5%", "2%", "3%", "5%"];
const RRS: [&str; 8] = ["0.5R", "1R", "1.5R", "2R", "2.5R", "3R", "4R", "5R"];
const MODES: [&str; 2] = ["CFD (lots)", "Futures"];
const KINDS: [&str; 3] = ["Market", "Limit", "Stop"];
const INTERVALS: [&str; 6] = ["Bar", "1m", "5m", "15m", "1h", "4h"];

pub(super) fn interval_of(label: &str) -> Option<Timeframe> {
    match label {
        "1m" => Some(Timeframe::M1),
        "5m" => Some(Timeframe::M5),
        "15m" => Some(Timeframe::M15),
        "1h" => Some(Timeframe::H1),
        "4h" => Some(Timeframe::H4),
        _ => None,
    }
}

fn interval_label(interval: Option<Timeframe>) -> &'static str {
    INTERVALS
        .iter()
        .copied()
        .find(|label| interval_of(label) == interval)
        .unwrap_or("Bar")
}

pub(super) const RANDOM_RANGES: [&str; 6] = [
    "Loaded chart",
    "Last month",
    "Last 3 months",
    "Last 6 months",
    "Last year",
    "Last 2 years",
];

/// Days back the Random range reaches (None: the loaded chart).
pub(super) fn random_range_days(range: &str) -> Option<u64> {
    match range {
        "Last month" => Some(30),
        "Last 3 months" => Some(91),
        "Last 6 months" => Some(182),
        "Last year" => Some(365),
        "Last 2 years" => Some(730),
        _ => None,
    }
}

/// A random weekday time (UTC, 01:00-20:00) from 1 to `days` days before `now`, as ms and
/// "YYYY-MM-DD HH:MM". `seed` picks it.
pub(super) fn random_start(now_ms: u64, days: u64, seed: u64) -> (u64, String) {
    const DAY: u64 = 86_400_000;
    let mut x = seed | 1;
    let mut next = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    let today = now_ms / DAY * DAY;
    let mut day = today - (1 + next() % days.max(1)) * DAY;
    // 1970-01-01 was a Thursday: day 2 / 3 of the week are Saturday / Sunday
    while matches!((day / DAY) % 7, 2 | 3) {
        day -= DAY;
    }
    let at = day + (1 + next() % 20) * 3_600_000;
    (at, time_text(at))
}

const TRAILS: [&str; 6] = ["Off", "0.5R", "1R", "1.5R", "2R", "3R"];
const PARTIALS: [&str; 5] = ["Off", "50% at 1R", "50% at 1.5R", "50% at 2R", "33% at 1R"];

/// "50% at 1.5R" -> (1.5, 0.5); "Off" -> (0, 0).
fn partial_of(choice: &str) -> (f64, f64) {
    let Some((share, at)) = choice.split_once(" at ") else {
        return (0.0, 0.0);
    };
    (pct(at), pct(share) / 100.0)
}
const SIZE_MODES: [&str; 2] = ["Risk %", "Lots"];
const SPREADS: [&str; 7] = ["0", "0.01", "0.1", "0.2", "0.3", "0.5", "1"];
const LEVERAGES: [&str; 9] = [
    "1:1", "1:10", "1:20", "1:30", "1:50", "1:100", "1:200", "1:500", "1:1000",
];
// the chart's candle colours, so the panel's buy / sell match the bars
const GREEN: iced::Color = iced::Color::from_rgb(0.149, 0.651, 0.604);
const RED: iced::Color = iced::Color::from_rgb(0.937, 0.325, 0.314);
const DIM: iced::Color = iced::Color::from_rgb(0.59, 0.59, 0.63);

fn leverage_label(leverage: f64) -> Option<&'static str> {
    LEVERAGES
        .iter()
        .copied()
        .find(|l| parse_leverage(l) == leverage)
}

fn parse_leverage(label: &str) -> f64 {
    label
        .split(':')
        .nth(1)
        .and_then(|n| n.parse().ok())
        .unwrap_or(100.0)
}

/// 10310.5 -> "10,310.50"
/// A position's trailing stop, partial take profit, taken profit and tag, in one line.
fn position_extras(p: &Position) -> String {
    let mut parts = Vec::new();
    if p.exits.trail_r > 0.0 {
        parts.push(format!("Trailing {}R", p.exits.trail_r));
    }
    if let Some(price) = p.partial_price() {
        parts.push(format!(
            "TP1 {:.0}% at {price:.2}",
            p.exits.partial_frac * 100.0
        ));
    }
    if p.closed_value > 0.0 {
        parts.push(format!("taken {}", signed_money(p.realized)));
    }
    if !p.exits.tag.is_empty() {
        parts.push(format!("#{}", p.exits.tag));
    }
    parts.join("   ")
}

/// A price distance as typed in the ticket (no trailing zeros, at most 5 decimals).
fn price_text(v: f64) -> String {
    let t = format!("{v:.5}");
    t.trim_end_matches('0').trim_end_matches('.').to_owned()
}

fn money(v: f64) -> String {
    let s = format!("{:.2}", v.abs());
    let (int, frac) = s.split_once('.').unwrap_or((&s, "00"));
    let mut out = String::new();
    for (i, c) in int.chars().enumerate() {
        if i > 0 && (int.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    format!("{}{out}.{frac}", if v < 0.0 { "-" } else { "" })
}

fn signed_money(v: f64) -> String {
    if v >= 0.0 {
        format!("+{}", money(v))
    } else {
        money(v)
    }
}

fn pnl_color(v: f64) -> iced::Color {
    if v >= 0.0 { GREEN } else { RED }
}

/// Every closed practice trade is kept in `replay-journal.csv` (data folder), across sessions.
#[allow(clippy::too_many_arguments)]
fn journal(
    label: &str,
    long: bool,
    entry: f64,
    exit: f64,
    pnl: f64,
    r: f64,
    why: &str,
    opened: u64,
    closed: u64,
    entry_source: ExecutionSource,
    exit_source: ExecutionSource,
    spread_cost: f64,
    scenario_cost: f64,
) {
    if cfg!(test) {
        return;
    }
    use std::io::Write as _;
    let side = if long { "long" } else { "short" };
    let legacy = data::data_path(Some("replay-journal.csv"));
    let new_legacy = !legacy.exists();
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(legacy)
    {
        if new_legacy {
            let _ = writeln!(
                file,
                "market,side,opened_utc,closed_utc,entry,exit,pnl,r,exit_reason,recorded"
            );
        }
        let _ = writeln!(
            file,
            "{label},{side},{},{},{entry},{exit},{pnl:.2},{r:.2},{why},{}",
            time_text(opened),
            time_text(closed),
            chrono::Local::now().format("%Y-%m-%d %H:%M")
        );
    }
    let path = data::data_path(Some("replay-execution.csv"));
    let new = !path.exists();
    let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    else {
        return;
    };
    if new {
        let _ = writeln!(
            file,
            "market,side,opened_utc,closed_utc,entry,exit,pnl,r,exit_reason,entry_source,exit_source,spread_cost,scenario_cost,pnl_after_scenario"
        );
    }
    let _ = writeln!(
        file,
        "{label},{side},{},{},{entry},{exit},{pnl:.2},{r:.2},{why},{},{},{spread_cost:.2},{scenario_cost:.2},{:.2}",
        time_text(opened),
        time_text(closed),
        entry_source.label(),
        exit_source.label(),
        pnl - scenario_cost,
    );
}

fn time_text(ms: u64) -> String {
    chrono::DateTime::from_timestamp_millis(ms as i64)
        .map_or_else(String::new, |d| d.format("%Y-%m-%d %H:%M").to_string())
}

/// "2025-03-14" or "2025-03-14 09:30" (UTC) as Unix ms.
pub fn parse_date(text: &str) -> Option<u64> {
    let text = text.trim();
    let at = chrono::NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M")
        .ok()
        .or_else(|| {
            chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d")
                .ok()
                .and_then(|d| d.and_hms_opt(0, 0, 0))
        })?;
    u64::try_from(at.and_utc().timestamp_millis()).ok()
}

fn utc_day(ms: u64) -> Option<NaiveDate> {
    chrono::DateTime::from_timestamp_millis(i64::try_from(ms).ok()?).map(|time| time.date_naive())
}

fn month_start(day: NaiveDate) -> NaiveDate {
    day.with_day(1).expect("every month has a first day")
}

fn first_bar_on_day(playable: &[Kline], day: NaiveDate) -> Option<u64> {
    let midnight = day.and_hms_opt(0, 0, 0)?.and_utc().timestamp_millis();
    let start = u64::try_from(midnight).ok()?;
    let index = playable.partition_point(|bar| bar.time.as_u64() < start);
    let at = playable.get(index)?.time.as_u64();
    (utc_day(at) == Some(day)).then_some(at)
}

/// The target must be inside the selected day (or the selected weekly/monthly candle).
pub(super) fn history_target(at: UnixMs, timeframe: Timeframe) -> (UnixMs, UnixMs) {
    match timeframe {
        Timeframe::W1 | Timeframe::MN1 => {
            let bucket = at.floor_to(timeframe);
            (bucket, bucket.offset_by_timeframe(timeframe, 1))
        }
        _ => (
            at,
            at.floor_to(Timeframe::D1)
                .offset_by_timeframe(Timeframe::D1, 1),
        ),
    }
}

pub(super) fn history_position(bars: &[Kline], target: UnixMs, end: UnixMs) -> Option<usize> {
    let index = bars.partition_point(|bar| bar.time < target);
    bars.get(index).filter(|bar| bar.time < end).map(|_| index)
}

/// Where the bars of a new time frame stand at the replay clock.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum ClockPlace {
    /// The candles loaded do not reach the clock: load them first.
    NotLoaded,
    /// The bar index the replay stands on and, if that bar is not finished at the clock, what
    /// is known of it.
    At(usize, Option<Forming>),
    /// The finer bars do not line up with the new bar: the replay stands on the last whole bar
    /// before the clock (the clock moves back to its close).
    MovedBack(usize),
}

fn merged(bars: &[Kline], time: UnixMs) -> Option<Kline> {
    let (first, rest) = bars.split_first()?;
    let mut bar = rest.iter().fold(*first, |bar, next| bar.merged_with(next));
    bar.time = time;
    Some(bar)
}

/// Finds the replay clock (`clock`, ms, exclusive) in `bars`. `end_of` gives a bar's close
/// from its open time; `fine` is the finest bars seen with their own `fine_end_of`. A bar that
/// is still open at the clock is built from the finer bars up to the clock only, so the chart
/// never shows a price from after it.
pub(super) fn place_at_clock(
    bars: &[Kline],
    clock: u64,
    // a hole in the candles across the clock is accepted only from the exchange (a market
    // closure); from the local cache it means candles are missing: load them
    accept_hole: bool,
    end_of: impl Fn(u64) -> u64,
    fine: Option<&[Kline]>,
    fine_end_of: impl Fn(u64) -> u64,
) -> ClockPlace {
    let after = bars.partition_point(|bar| bar.time.as_u64() < clock);
    let Some(index) = after.checked_sub(1) else {
        return ClockPlace::NotLoaded;
    };
    let bar = bars[index];
    let close = end_of(bar.time.as_u64());
    if close <= clock {
        // a whole bar; the candles must go on past the clock (else the cache is stale)
        return if close == clock || (after < bars.len() && accept_hole) {
            ClockPlace::At(index, None)
        } else {
            ClockPlace::NotLoaded
        };
    }
    let back = || match index.checked_sub(1) {
        Some(previous) => ClockPlace::MovedBack(previous),
        None => ClockPlace::NotLoaded,
    };
    let Some(fine) = fine else {
        return back();
    };
    let open = bar.time.as_u64();
    if fine.first().is_none_or(|k| k.time.as_u64() > open) {
        return back();
    }
    let first = fine.partition_point(|k| k.time.as_u64() < open);
    let split = fine.partition_point(|k| k.time.as_u64() < clock);
    let stop = fine.partition_point(|k| k.time.as_u64() < close);
    let known = &fine[first..split.max(first)];
    if known.iter().any(|k| fine_end_of(k.time.as_u64()) > clock)
        || fine[split..stop.max(split)]
            .iter()
            .any(|k| fine_end_of(k.time.as_u64()) > close)
    {
        return back();
    }
    let Some(shown) = merged(known, bar.time) else {
        // nothing traded in this bar before the clock: the last bar is whole
        return match index.checked_sub(1) {
            Some(previous) => ClockPlace::At(previous, None),
            None => ClockPlace::NotLoaded,
        };
    };
    let rest_exact = fine
        .last()
        .is_some_and(|k| fine_end_of(k.time.as_u64()) >= close);
    let rest = if rest_exact {
        merged(&fine[split..stop.max(split)], UnixMs::new(clock))
    } else {
        Some(Kline {
            time: UnixMs::new(clock),
            ..bar
        })
    };
    ClockPlace::At(
        index,
        Some(Forming {
            shown,
            rest,
            rest_exact,
            clock,
        }),
    )
}

fn pct(s: &str) -> f64 {
    s.trim_end_matches(['%', 'x', 'R']).parse().unwrap_or(1.0)
}

fn sessions_dir() -> std::path::PathBuf {
    data::data_path(Some("replay-sessions"))
}

/// Saved sessions, newest first (file names).
pub fn saved_sessions() -> Vec<String> {
    let mut files: Vec<(std::time::SystemTime, String)> = std::fs::read_dir(sessions_dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            name.ends_with(".json").then(|| {
                (
                    e.metadata()
                        .and_then(|m| m.modified())
                        .unwrap_or(std::time::UNIX_EPOCH),
                    name,
                )
            })
        })
        .collect();
    files.sort_by(|a, b| b.0.cmp(&a.0));
    files.into_iter().map(|(_, n)| n).take(30).collect()
}

/// What the closed trades add up to.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Stats {
    pub trades: usize,
    pub wins: usize,
    pub losses: usize,
    pub net: f64,
    pub gross_profit: f64,
    pub gross_loss: f64,
    pub total_r: f64,
    pub best_r: f64,
    pub worst_r: f64,
    pub max_win_streak: usize,
    pub max_loss_streak: usize,
    pub longs: (usize, usize),
    pub shorts: (usize, usize),
    /// The balance after each trade (the start first).
    pub equity: Vec<f64>,
    pub max_drawdown_pct: f64,
}

impl Stats {
    pub fn of(closed: &[ClosedTrade], start_balance: f64) -> Self {
        let mut s = Stats {
            equity: vec![start_balance],
            best_r: f64::MIN,
            worst_r: f64::MAX,
            ..Default::default()
        };
        let (mut win_run, mut loss_run) = (0, 0);
        let (mut balance, mut peak) = (start_balance, start_balance);
        for t in closed {
            s.trades += 1;
            s.net += t.pnl;
            s.total_r += t.r;
            s.best_r = s.best_r.max(t.r);
            s.worst_r = s.worst_r.min(t.r);
            let won = t.pnl > 0.0;
            if won {
                s.wins += 1;
                s.gross_profit += t.pnl;
                win_run += 1;
                loss_run = 0;
            } else {
                s.losses += 1;
                s.gross_loss += -t.pnl;
                loss_run += 1;
                win_run = 0;
            }
            s.max_win_streak = s.max_win_streak.max(win_run);
            s.max_loss_streak = s.max_loss_streak.max(loss_run);
            let side = if t.long { &mut s.longs } else { &mut s.shorts };
            side.0 += 1;
            side.1 += usize::from(won);
            balance += t.pnl;
            peak = peak.max(balance);
            if peak > 0.0 {
                s.max_drawdown_pct = s.max_drawdown_pct.max((peak - balance) / peak * 100.0);
            }
            s.equity.push(balance);
        }
        if s.trades == 0 {
            s.best_r = 0.0;
            s.worst_r = 0.0;
        }
        s
    }

    pub fn win_rate(&self) -> f64 {
        if self.trades == 0 {
            0.0
        } else {
            self.wins as f64 / self.trades as f64 * 100.0
        }
    }

    pub fn profit_factor(&self) -> Option<f64> {
        (self.gross_loss > 0.0).then(|| self.gross_profit / self.gross_loss)
    }

    pub fn expectancy_r(&self) -> f64 {
        if self.trades == 0 {
            0.0
        } else {
            self.total_r / self.trades as f64
        }
    }
}

impl Replay {
    pub fn new(full: Vec<Kline>, pos: usize, contract: f64) -> Self {
        // a stop a little wider than the average bar
        let ranges: Vec<f64> = full
            .iter()
            .take(pos + 1)
            .rev()
            .take(50)
            .map(|k| k.high.to_f64() - k.low.to_f64())
            .collect();
        let avg = if ranges.is_empty() {
            1.0
        } else {
            ranges.iter().sum::<f64>() / ranges.len() as f64
        };
        let stop = avg * 1.5;
        Self {
            history_request: None,
            generation: GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            follower: false,
            followed_clock: 0,
            sync_charts: true,
            full_tf: None,
            forming: None,
            fine: None,
            retime_clock: None,
            interval: None,
            warmup_bars: WARMUP_BARS,
            calendar_first_year: 1970,
            full,
            pos,
            scrub: None,
            playing: false,
            speed: 1.0,
            next_at: Instant::now(),
            panel: Some(Panel::Trade),
            balance: 10_000.0,
            start_balance: 10_000.0,
            balance_text: "10000".to_owned(),
            risk_pct: 1.0,
            reward_risk: 2.0,
            stop_text: format!("{stop:.2}"),
            tp_text: format!("{:.2}", stop * 2.0),
            mode: Mode::Cfd,
            positions: Vec::new(),
            closed: Vec::new(),
            peak: 10_000.0,
            max_drawdown: 0.0,
            note: "Choose Long or Short, set the stop loss and take profit, then Place order. Play or step the bars: the order fills and closes by itself.".to_owned(),
            contract: contract.max(1e-9),
            long_side: true,
            kind: OrderKind::Market,
            price_text: String::new(),
            size_in_lots: false,
            lots_text: "0.10".to_owned(),
            quick_risk_text: None,
            selected_trade: None,
            confirm_delete: None,
            quick_draft: None,
            compact: false,
            last_panel: Panel::Trade,
            auto_be: false,
            trail_choice: "Off",
            partial_choice: "Off",
            tag_text: String::new(),
            tag_filter: String::new(),
            all_accounts: false,
            run: exchange::UnixMs::now().as_u64(),
            random_range: RANDOM_RANGES[0],
            first_trade: 0,
            baseline_cache: Default::default(),
            spread: 0.0,
            pending: Vec::new(),
            next_id: 1,
            date_text: String::new(),
            calendar_month: None,
            label: String::new(),
            trades: Vec::new(),
            trade_next: 0,
            archive_session: uuid::Uuid::new_v4(),
            archive_window: None,
            archive_pending: false,
            archive_over_budget: false,
            archive_managed: false,
            contiguous_trade_spans: Vec::new(),
            queued_archive_step: 0,
            depth_requested: false,
            depth_history: Default::default(),
            execution_tick_count: 0,
            verified_ticks_only: false,
            trade_through_limits: false,
            show_companion: std::env::var_os("VAYNEX_DEBUG_REPLAY_COMPANION").is_some()
                && data::data_path(None).file_name().and_then(|value| value.to_str())
                    .is_some_and(|name| name.starts_with("testdata-")),
            fee_bps: String::new(),
            slippage_price: String::new(),
            execution_ohlc_reason: None,
            depth_summary: String::new(),
            resume_session: None,
            market: None,
            account_name: "Practice".to_owned(),
            other_accounts: Vec::new(),
            new_account_name: String::new(),
            leverage: 100.0,
            new_leverage: 100.0,
            new_mode: Mode::Cfd,
        }
        .with_saved_accounts()
        .marking_first_trade()
    }

    fn marking_first_trade(mut self) -> Self {
        self.first_trade = self.closed.len();
        self
    }

    /// The accounts kept from earlier replays (the last one used is active).
    fn with_saved_accounts(mut self) -> Self {
        if cfg!(test) {
            return self;
        }
        let Some(file) = std::fs::read_to_string(accounts_path())
            .ok()
            .and_then(|json| serde_json::from_str::<AccountsFile>(&json).ok())
        else {
            return self;
        };
        let mut accounts = file.accounts;
        if let Some(i) = accounts
            .iter()
            .position(|a| a.name == file.active)
            .or((!accounts.is_empty()).then_some(0))
        {
            let a = accounts.remove(i);
            self.load_account(a);
        }
        self.other_accounts = accounts;
        self
    }

    fn load_account(&mut self, a: StoredAccount) {
        self.account_name = a.name;
        self.start_balance = a.start_balance;
        self.balance_text = format!("{:.0}", a.start_balance);
        self.balance = a.balance;
        self.peak = a.peak;
        self.max_drawdown = a.max_drawdown;
        self.closed = a.closed;
        self.first_trade = self.closed.len();
        self.leverage = a.leverage;
        self.mode = a.mode.unwrap_or(Mode::Cfd);
        self.spread = a.spread;
        self.positions.clear();
        self.pending.clear();
    }

    fn current_account(&self) -> StoredAccount {
        StoredAccount {
            name: self.account_name.clone(),
            start_balance: self.start_balance,
            balance: self.balance,
            peak: self.peak,
            max_drawdown: self.max_drawdown,
            closed: self.closed.clone(),
            leverage: self.leverage,
            mode: Some(self.mode),
            spread: self.spread,
        }
    }

    fn save_accounts(&self) {
        if cfg!(test) {
            return;
        }
        let mut accounts = vec![self.current_account()];
        accounts.extend(self.other_accounts.iter().cloned());
        let file = AccountsFile {
            active: self.account_name.clone(),
            accounts,
        };
        if let Ok(json) = serde_json::to_string_pretty(&file) {
            if let Err(error) = data::write_atomic(&accounts_path(), json.as_bytes()) {
                log::warn!("Replay account save failed: {error}");
            }
        }
    }

    fn switch_account(&mut self, name: &str) {
        if name == self.account_name {
            return;
        }
        let Some(i) = self.other_accounts.iter().position(|a| a.name == name) else {
            return;
        };
        let next = self.other_accounts.remove(i);
        let current = self.current_account();
        self.other_accounts.push(current);
        self.load_account(next);
        self.save_accounts();
        self.note = format!(
            "Account \"{}\": balance {:.2}, {} trades.",
            self.account_name,
            self.balance,
            self.closed.len()
        );
    }

    fn add_account(&mut self) {
        let name = self.new_account_name.trim().to_owned();
        let name = if name.is_empty() {
            format!("Account {}", self.other_accounts.len() + 2)
        } else {
            name
        };
        if name == self.account_name || self.other_accounts.iter().any(|a| a.name == name) {
            self.note = format!("There is already an account \"{name}\".");
            return;
        }
        let start = self
            .balance_text
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|b| *b > 0.0)
            .unwrap_or(10_000.0);
        let current = self.current_account();
        self.other_accounts.push(current);
        self.load_account(StoredAccount {
            name: name.clone(),
            start_balance: start,
            balance: start,
            peak: start,
            max_drawdown: 0.0,
            closed: Vec::new(),
            leverage: self.new_leverage,
            mode: Some(self.new_mode),
            spread: self.spread,
        });
        self.new_account_name.clear();
        self.save_accounts();
        self.note = format!(
            "New account \"{name}\": {}, leverage 1:{:.0}. It is the active one now.",
            money(start),
            self.leverage
        );
    }

    fn delete_account(&mut self) {
        let Some(next) = (!self.other_accounts.is_empty()).then(|| self.other_accounts.remove(0))
        else {
            self.note = "This is the only account: Reset it instead.".to_owned();
            return;
        };
        let gone = std::mem::take(&mut self.account_name);
        self.load_account(next);
        self.save_accounts();
        self.note = format!(
            "Account \"{gone}\" deleted; \"{}\" is active.",
            self.account_name
        );
    }

    /// The account the chart's position boxes size themselves from.
    pub fn account(&self) -> crate::widget::chart::kline::sync::ReplayAccount {
        crate::widget::chart::kline::sync::ReplayAccount {
            balance: self.balance,
            risk_pct: self.risk_pct,
            lots: self
                .size_in_lots
                .then(|| self.lots_text.trim().parse::<f64>().unwrap_or(0.0)),
            contract: self.contract,
        }
    }

    /// The stop a new position box starts with (price distance).
    pub fn default_stop(&self) -> f64 {
        self.stop_text
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|v| *v > 0.0)
            .unwrap_or(1.0)
    }

    /// A position box's Place order: market at the bar's close when the entry is there, else a
    /// limit (entry better than the price) or a stop (entry beyond it); SL / TP where the box
    /// has them.
    pub fn place_bracket(&mut self, long: bool, entry: f64, stop: f64, target: f64) {
        let Some(k) = self.current().copied() else {
            return;
        };
        let (stop_dist, target_dist) = ((entry - stop).abs(), (target - entry).abs());
        if stop_dist <= 0.0 {
            self.note = "The box has no stop distance.".to_owned();
            return;
        }
        self.stop_text = format!("{stop_dist:.2}");
        self.tp_text = format!("{target_dist:.2}");
        self.long_side = long;
        let close = k.close.to_f64();
        let near = (entry - close).abs() <= (k.high.to_f64() - k.low.to_f64()).max(1e-9) * 0.1;
        if near {
            self.kind = OrderKind::Market;
            let at = k.time.as_u64();
            self.fill(
                long,
                close,
                (close - stop).abs(),
                (target - close).abs(),
                at,
            );
            return;
        }
        let kind = if (entry < close) == long {
            OrderKind::Limit
        } else {
            OrderKind::Stop
        };
        self.kind = kind;
        self.price_text = format!("{entry:.2}");
        let id = self.take_id();
        let exits = self.exits();
        self.pending.push(Pending {
            id,
            long,
            kind,
            price: entry,
            stop_dist,
            target_dist,
            exits,
        });
        self.note = format!(
            "{} {} at {entry:.2} waiting (SL {stop:.2}, TP {target:.2})",
            if long { "Buy" } else { "Sell" },
            if kind == OrderKind::Limit {
                "limit"
            } else {
                "stop"
            }
        );
    }

    pub fn current(&self) -> Option<&Kline> {
        match &self.forming {
            Some(forming) => Some(&forming.shown),
            None => self.full.get(self.pos),
        }
    }

    /// The bars the chart shows: every bar up to the current one, the current one only as far
    /// as it is known.
    pub(super) fn shown_bars(&self) -> Vec<Kline> {
        let mut bars = self.full[..self.pos.min(self.full.len())].to_vec();
        bars.extend(self.current().copied());
        bars
    }

    /// The bars of another time frame take over at the same replay clock. The account, the
    /// open positions, the waiting orders, the journal and the drawings stay as they are.
    pub(super) fn rebase(
        &mut self,
        timeframe: Timeframe,
        full: Vec<Kline>,
        pos: usize,
        forming: Option<Forming>,
    ) {
        self.full = full;
        self.full_tf = Some(timeframe);
        self.pos = pos.min(self.full.len().saturating_sub(1));
        self.forming = forming;
        self.retime_clock = None;
        self.history_request = None;
        self.scrub = None;
        self.playing = false;
        self.warmup_bars = self.pos.min(WARMUP_BARS);
        self.calendar_month = None;
        self.archive_window = None;
        self.archive_pending = false;
        self.queued_archive_step = 0;
        self.contiguous_trade_spans.clear();
        if self.archive_managed {
            self.trades.clear();
        }
        self.trade_next = 0;
        self.clear_execution_status();
    }

    /// The note about a time frame change is dropped once the replay moves on.
    pub(super) fn clear_timeframe_note(&mut self) {
        if self.note.starts_with("Time frame changed") || self.note.starts_with("Bar finished") {
            self.note.clear();
        }
    }

    pub(super) fn choices(&self) -> Choices {
        Choices {
            speed: self.speed,
            interval: self.interval,
            sync_charts: self.sync_charts,
            random_range: self.random_range,
            trail_choice: self.trail_choice,
            partial_choice: self.partial_choice,
            tag_text: self.tag_text.clone(),
            verified_ticks_only: self.verified_ticks_only,
            trade_through_limits: self.trade_through_limits,
            compact: self.compact,
            panel: self.panel,
        }
    }

    pub(super) fn apply_choices(&mut self, c: Choices) {
        self.speed = c.speed;
        self.interval = c.interval;
        self.sync_charts = c.sync_charts;
        self.random_range = c.random_range;
        self.trail_choice = c.trail_choice;
        self.partial_choice = c.partial_choice;
        self.tag_text = c.tag_text;
        self.verified_ticks_only = c.verified_ticks_only;
        self.trade_through_limits = c.trade_through_limits;
        self.compact = c.compact;
        self.panel = c.panel;
    }

    /// Finer candles to step through (or to build a bar so far from): merged with those of the
    /// same time frame already loaded, else they replace them.
    pub(super) fn add_fine_bars(&mut self, timeframe: Timeframe, bars: Vec<Kline>) {
        if bars.is_empty() {
            return;
        }
        match &mut self.fine {
            Some((fine, kept)) if *fine == timeframe => {
                kept.extend(bars);
                kept.sort_by_key(|bar| bar.time);
                kept.dedup_by_key(|bar| bar.time);
            }
            _ => self.fine = Some((timeframe, bars)),
        }
    }

    /// Before the time frame changes: remembers the finest bars seen.
    pub(super) fn keep_fine_bars(&mut self) {
        let Some(timeframe) = self.full_tf else {
            return;
        };
        if self.retime_clock.is_some() {
            return;
        }
        let finer = self
            .fine
            .as_ref()
            .is_none_or(|(fine, _)| timeframe.to_milliseconds() < fine.to_milliseconds());
        if finer {
            self.fine = Some((timeframe, self.full.clone()));
        }
    }

    pub(super) fn first_playable_index(&self) -> usize {
        self.warmup_bars.min(self.full.len().saturating_sub(1))
    }

    pub fn at_end(&self) -> bool {
        self.pos + 1 >= self.full.len()
    }

    fn can_change_execution_mode(&self) -> bool {
        self.positions.is_empty() && self.pending.is_empty() && self.closed.is_empty()
    }

    pub(super) fn pause_unverified(&mut self, reason: &str) {
        self.playing = false;
        self.queued_archive_step = 0;
        self.note = format!("Replay paused · {reason}. No execution result.");
    }

    /// While playing: whether the next bar is due.
    pub fn due(&mut self, now: Instant) -> bool {
        if !self.playing || self.at_end() || self.scrub.is_some() {
            if self.at_end() {
                self.playing = false;
            }
            return false;
        }
        if now >= self.next_at {
            self.next_at = now + Duration::from_secs_f32(1.0 / self.speed.max(0.1));
            return true;
        }
        false
    }

    /// The bar that just appeared: a waiting order it reaches fills; the stop and the target
    /// inside it close the position (the stop first when both are inside one bar: the cautious
    /// reading); auto break-even moves the stop to the entry once price went 1R the right way.
    #[cfg(test)]
    pub fn on_bar(&mut self) {
        if let Some(k) = self.current().copied() {
            self.on_ohlc(k);
        }
    }

    /// The orders run through one bar's high and low (open time `k.time`).
    pub(super) fn on_ohlc(&mut self, k: Kline) {
        let (high, low) = (k.high.to_f64(), k.low.to_f64());
        let now = k.time.as_u64();
        // every waiting order this bar reaches fills (it is checked for its exits from the
        // next bar on, as before)
        let mut i = 0;
        while i < self.pending.len() {
            let order = &self.pending[i];
            let reached = match (order.kind, order.long) {
                (OrderKind::Limit, true) | (OrderKind::Stop, false) => low <= order.price,
                (OrderKind::Limit, false) | (OrderKind::Stop, true) => high >= order.price,
                (OrderKind::Market, _) => true,
            };
            if reached {
                let order = self.pending.remove(i);
                self.fill_as(
                    order.id,
                    order.long,
                    order.price,
                    order.stop_dist,
                    order.target_dist,
                    now,
                    ExecutionSource::Ohlc,
                    order.exits,
                );
            } else {
                i += 1;
            }
        }
        let mut exits: Vec<(u32, f64, &'static str)> = Vec::new();
        let mut partials: Vec<(u32, f64, f64)> = Vec::new();
        let mut moved_to_entry = 0;
        let auto_be = self.auto_be;
        for p in self.positions.iter_mut().filter(|p| now > p.opened_at) {
            p.bars += 1;
            let (fav, adv) = if p.long {
                (high - p.entry, p.entry - low)
            } else {
                (p.entry - low, high - p.entry)
            };
            p.best = p.best.max(fav.min((p.target - p.entry).abs()));
            p.worst = p.worst.max(adv.min((p.entry - p.first_stop).abs()));
            let stop_hit = if p.long {
                low <= p.stop
            } else {
                high >= p.stop
            };
            let target_hit = if p.long {
                high >= p.target
            } else {
                low <= p.target
            };
            let partial_hit = p
                .partial_price()
                .filter(|&price| if p.long { high >= price } else { low <= price });
            let trailed = p.exits.trail_r > 0.0
                && if p.long {
                    p.stop > p.first_stop
                } else {
                    p.stop < p.first_stop
                };
            if stop_hit {
                // the stop is taken first when the bar also reached a target (conservative)
                let unknown = target_hit || partial_hit.is_some();
                let why = match ((p.stop - p.entry).abs() < 1e-9, unknown, trailed) {
                    (true, true, _) => "break-even (OHLC: TP/SL order unknown)",
                    (false, true, _) => "stop loss (OHLC: TP/SL order unknown)",
                    (true, false, _) => "break-even",
                    (false, false, true) => "trailing stop",
                    (false, false, false) => "stop loss",
                };
                exits.push((p.id, p.stop, why));
                continue;
            }
            if let Some(price) = partial_hit {
                partials.push((p.id, p.exits.partial_frac, price));
                p.partial_done = true;
            }
            if target_hit {
                exits.push((p.id, p.target, "take profit"));
                continue;
            }
            if auto_be {
                let one_r = (p.entry - p.first_stop).abs();
                if one_r > 0.0 && fav >= one_r && (p.stop - p.entry).abs() > 1e-9 {
                    p.stop = p.entry;
                    moved_to_entry += 1;
                }
            }
            // the trailing stop follows this bar's best price from the next bar on: within
            // one OHLC bar the order of the high and the low is unknown
            p.reach(if p.long { high } else { low });
        }
        for (id, fraction, price) in partials {
            self.close_part(id, fraction, price, "partial take profit", now, false);
        }
        let ambiguous = exits
            .iter()
            .any(|(_, _, why)| why.contains("TP/SL order unknown"));
        for (id, price, why) in exits {
            self.close_position(id, price, why);
        }
        if ambiguous {
            self.note = "Both TP and SL were touched in one OHLC bar. The order is unknown; the simulation used SL first.".to_owned();
        } else if moved_to_entry > 0 {
            self.note = "Price went 1R: the stop moved to the entry (break-even).".to_owned();
        }
    }

    /// Drag a waiting order to another price: its stop and target keep their distances. A
    /// limit stays on its side of the price (past it, it would be a stop order) and so does a
    /// stop order.
    fn move_order(&mut self, id: u32, price: f64) {
        let Some(close) = self.current().map(|k| k.close.to_f64()) else {
            return;
        };
        if !price.is_finite() || price <= 0.0 {
            return;
        }
        let tick = (close.abs() * 1e-5).max(1e-9);
        let Some(o) = self.pending.iter_mut().find(|o| o.id == id) else {
            return;
        };
        let below = match (o.kind, o.long) {
            (OrderKind::Limit, true) | (OrderKind::Stop, false) => true,
            (OrderKind::Limit, false) | (OrderKind::Stop, true) => false,
            (OrderKind::Market, _) => return,
        };
        o.price = if below {
            price.min(close - tick)
        } else {
            price.max(close + tick)
        };
        self.note = format!("#{id} moved to {:.2}", o.price);
    }

    /// Drag an open position's stop / target. It stays on its side of the current price
    /// (a stop dragged past it would close the trade at once; use Close for that).
    fn move_level(&mut self, id: u32, stop: bool, price: f64) {
        if id == crate::widget::chart::kline::sync::REPLAY_DRAFT_ID {
            self.move_draft_level(stop, price);
            return;
        }
        let Some(close) = self.current().map(|k| k.close.to_f64()) else {
            return;
        };
        if !price.is_finite() {
            return;
        }
        let Some(p) = self.positions.iter_mut().find(|p| p.id == id) else {
            return;
        };
        let below = p.long == stop; // a long's stop / a short's target sit below the price
        let tick = (close.abs() * 1e-5).max(1e-9);
        let price = if below {
            price.min(close - tick)
        } else {
            price.max(close + tick)
        };
        if stop {
            p.stop = price;
            self.note = format!("#{id} stop moved to {price:.2}");
        } else {
            p.target = price;
            self.note = format!("#{id} target moved to {price:.2}");
        }
    }

    fn take_id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    /// A position's open profit or loss at the current bar's close.
    fn pnl_of(&self, p: &Position) -> f64 {
        self.current().map_or(0.0, |k| {
            (if p.long {
                k.close.to_f64() - p.entry
            } else {
                p.entry - k.close.to_f64()
            }) * p.units
        })
    }

    /// Close every open position at the current bar's close.
    fn close_all(&mut self, why: &str) {
        let Some(price) = self.current().map(|k| k.close.to_f64()) else {
            return;
        };
        let ids: Vec<u32> = self.positions.iter().map(|p| p.id).collect();
        for id in ids {
            self.close_position(id, price, why);
        }
    }

    fn close_position(&mut self, id: u32, price: f64, why: &str) {
        let closed_at = self.current().map_or(0, |k| k.time.as_u64());
        self.close_position_at(id, price, why, closed_at, false);
    }

    fn close_position_at(
        &mut self,
        id: u32,
        price: f64,
        why: &str,
        closed_at: u64,
        recorded_exit: bool,
    ) {
        let Some(at) = self.positions.iter().position(|p| p.id == id) else {
            return;
        };
        let p = self.positions.remove(at);
        let move_ = if p.long {
            price - p.entry
        } else {
            p.entry - price
        };
        let rest = move_ * p.units;
        self.book(rest);
        // a trade closed in parts is one trade: its result is every part together
        let partial = p.closed_value > 0.0;
        let pnl = p.realized + rest;
        let units = if p.initial_units > 0.0 {
            p.initial_units
        } else {
            p.units
        };
        let exit_price = if partial && units > 0.0 {
            (p.closed_value + price * p.units) / units
        } else {
            price
        };
        let r = if p.risk > 0.0 { pnl / p.risk } else { 0.0 };
        let price = exit_price;
        let p = Position { units, ..p };
        let chance = (p.risk > 0.0 && !cfg!(test))
            .then(|| {
                let seen = &self.full[..=self.pos.min(self.full.len().saturating_sub(1))];
                chance_of(
                    seen,
                    p.long,
                    (p.entry - p.first_stop).abs(),
                    (p.target - p.entry).abs(),
                    closed_at ^ u64::from(p.id),
                )
            })
            .flatten();
        self.closed.push(ClosedTrade {
            entry_source: p.entry_source,
            long: p.long,
            pnl,
            r,
            closed_at,
            recorded_exit,
            opened_at: p.opened_at,
            entry: p.entry,
            exit: price,
            stop: p.first_stop,
            target: p.target,
            reason: why.to_owned(),
            units: p.units,
            risk: p.risk,
            cost: p.cost,
            best_r: if p.risk > 0.0 {
                p.best * p.units / p.risk
            } else {
                0.0
            },
            worst_r: if p.risk > 0.0 {
                -p.worst * p.units / p.risk
            } else {
                0.0
            },
            bars: p.bars,
            tag: p.exits.tag.clone(),
            partial,
            market: self.label.clone(),
            run: self.run,
            order: p.exits.order.clone(),
            chance,
        });
        journal(
            &self.label,
            p.long,
            p.entry,
            price,
            pnl,
            r,
            why,
            p.opened_at,
            closed_at,
            p.entry_source,
            if recorded_exit {
                ExecutionSource::Recorded
            } else if why == "closed by hand" {
                ExecutionSource::Manual
            } else {
                ExecutionSource::Ohlc
            },
            p.cost,
            self.extra_cost(p.units, p.entry, price),
        );
        self.save_accounts();
        self.note = format!(
            "#{} {} closed at {price:.2} ({why}): {pnl:+.2} ({r:+.2}R)",
            p.id,
            if p.long { "Long" } else { "Short" }
        );
    }

    /// The One Click preview's entry: the ask for a buy, the bid for a sell.
    fn draft_entry(&self, long: bool) -> Option<f64> {
        let close = self.current()?.close.to_f64();
        Some(if long {
            close + self.spread / 2.0
        } else {
            close - self.spread / 2.0
        })
    }

    /// A line of the One Click preview dragged to `price`: the distance goes to the ticket's
    /// SL / TP. Dragged past the entry the trade turns round (a take profit below the entry is
    /// a sell), the other line keeps its distance on its new side.
    fn move_draft_level(&mut self, stop: bool, price: f64) {
        let Some(long) = self.quick_draft else {
            return;
        };
        let Some(entry) = self.draft_entry(long) else {
            return;
        };
        let dist = (price - entry).abs();
        if !price.is_finite() || dist <= 0.0 {
            return;
        }
        // a target above the entry (or a stop below it) is a buy
        let new_long = if stop { price < entry } else { price > entry };
        if new_long != long {
            self.quick_draft = Some(new_long);
            self.long_side = new_long;
        }
        let text = price_text(dist);
        if stop {
            self.stop_text = text;
        } else {
            self.tp_text = text;
        }
    }

    /// Removes closed trade `i` (a test): the balance gives back its result and the spread half
    /// paid at the entry, the peak and the drawdown are worked out again from what is left.
    /// The journal file keeps its line.
    fn delete_trade(&mut self, i: usize) {
        if i >= self.closed.len() {
            return;
        }
        let t = self.closed.remove(i);
        self.balance += t.cost / 2.0 - t.pnl;
        if i < self.first_trade {
            self.first_trade -= 1;
        }
        let stats = Stats::of(&self.closed, self.start_balance);
        self.max_drawdown = stats.max_drawdown_pct;
        self.peak = stats
            .equity
            .iter()
            .copied()
            .fold(self.start_balance, f64::max)
            .max(self.balance);
        self.selected_trade = None;
        self.confirm_delete = None;
        self.save_accounts();
        self.note = format!(
            "Deleted a {} trade ({}): balance now {}",
            if t.long { "long" } else { "short" },
            signed_money(t.pnl),
            money(self.balance)
        );
    }

    /// The balance takes a closed result; the peak and the drawdown follow.
    fn book(&mut self, pnl: f64) {
        self.balance += pnl;
        self.peak = self.peak.max(self.balance);
        if self.peak > 0.0 {
            self.max_drawdown = self
                .max_drawdown
                .max((self.peak - self.balance) / self.peak * 100.0);
        }
    }

    /// Closes `fraction` of position `id` at `price` (the rest stays open with its stop and
    /// target). The whole position closes when little would be left.
    fn close_part(
        &mut self,
        id: u32,
        fraction: f64,
        price: f64,
        why: &str,
        closed_at: u64,
        recorded_exit: bool,
    ) {
        if fraction >= 0.999 {
            self.close_position_at(id, price, why, closed_at, recorded_exit);
            return;
        }
        let Some(p) = self.positions.iter_mut().find(|p| p.id == id) else {
            return;
        };
        if p.initial_units <= 0.0 {
            p.initial_units = p.units;
        }
        let units = p.units * fraction.clamp(0.0, 1.0);
        let pnl = units
            * if p.long {
                price - p.entry
            } else {
                p.entry - price
            };
        p.units -= units;
        p.realized += pnl;
        p.closed_value += price * units;
        let (long, left) = (p.long, p.units);
        let _ = closed_at;
        self.book(pnl);
        self.note = format!(
            "#{id} {}: {:.0}% closed at {price:.2} ({why}): {pnl:+.2}; {} left open",
            if long { "Long" } else { "Short" },
            fraction * 100.0,
            self.size_text(left)
        );
        self.save_accounts();
    }

    fn distances(&self) -> Result<(f64, f64), &'static str> {
        let stop = self
            .stop_text
            .trim()
            .parse::<f64>()
            .map_err(|_| "Type the stop loss as a price distance.")?;
        if stop <= 0.0 {
            return Err("The stop loss distance must be above 0.");
        }
        let target = match self.tp_text.trim().parse::<f64>() {
            Ok(t) if t > 0.0 => t,
            _ => stop * self.reward_risk,
        };
        Ok((stop, target))
    }

    fn place(&mut self) {
        let Some(k) = self.current().copied() else {
            return;
        };
        let (stop_dist, target_dist) = match self.distances() {
            Ok(d) => d,
            Err(e) => {
                self.note = e.to_owned();
                return;
            }
        };
        let long = self.long_side;
        if self.kind == OrderKind::Market && self.verified_ticks_only {
            let id = self.take_id();
            self.pending.push(Pending {
                id,
                long,
                kind: OrderKind::Market,
                price: k.close.to_f64(),
                stop_dist,
                target_dist,
                exits: self.exits(),
            });
            self.note = format!("#{id} waiting for the next verified trade");
            return;
        }
        if self.kind != OrderKind::Market {
            let Ok(price) = self.price_text.trim().parse::<f64>() else {
                self.note = "Type the order's price.".to_owned();
                return;
            };
            let id = self.take_id();
            let exits = self.exits();
            self.pending.push(Pending {
                id,
                long,
                kind: self.kind,
                price,
                stop_dist,
                target_dist,
                exits,
            });
            self.note = format!(
                "#{id} {} {} at {price:.2} waiting",
                if long { "Buy" } else { "Sell" },
                if self.kind == OrderKind::Limit {
                    "limit"
                } else {
                    "stop"
                }
            );
            return;
        }
        // a market order pays half the spread on the way in (the bid / ask around the close)
        let entry = k.close.to_f64()
            + if long {
                self.spread / 2.0
            } else {
                -self.spread / 2.0
            };
        self.fill(long, entry, stop_dist, target_dist, k.time.as_u64());
    }

    fn units_for(&self, stop_dist: f64) -> f64 {
        if self.size_in_lots {
            self.lots_text.trim().parse::<f64>().unwrap_or(0.0).max(0.0) * self.contract
        } else {
            self.balance * self.risk_pct / 100.0 / stop_dist
        }
    }

    fn fill(&mut self, long: bool, entry: f64, stop_dist: f64, target_dist: f64, at: u64) {
        let id = self.take_id();
        let exits = self.exits();
        self.fill_as(
            id,
            long,
            entry,
            stop_dist,
            target_dist,
            at,
            ExecutionSource::Manual,
            exits,
        );
    }

    /// The ticket's trailing stop, partial take profit and tag.
    fn exits(&self) -> Exits {
        let (partial_r, partial_frac) = partial_of(self.partial_choice);
        Exits {
            trail_r: if self.trail_choice == "Off" {
                0.0
            } else {
                pct(self.trail_choice)
            },
            partial_r,
            partial_frac,
            tag: self.tag_text.trim().to_owned(),
            order: self.kind.label().to_owned(),
        }
    }

    fn fill_as(
        &mut self,
        id: u32,
        long: bool,
        entry: f64,
        stop_dist: f64,
        target_dist: f64,
        at: u64,
        entry_source: ExecutionSource,
        exits: Exits,
    ) {
        let units = self.units_for(stop_dist);
        let risk = units * stop_dist;
        // the broker's margin call before it happens: no order the account cannot carry
        let margin = entry * units / self.leverage.max(1.0);
        let free = self.balance + self.open_pnl() - self.margin_used();
        if units <= 0.0 || margin > free {
            self.note = format!(
                "#{id} not filled - not enough margin: {} needs {} at 1:{:.0}, free margin {}. Lower the size or raise the leverage (Account).",
                self.size_text(units),
                money(margin),
                self.leverage,
                money(free)
            );
            return;
        }
        let (stop, target) = if long {
            (entry - stop_dist, entry + target_dist)
        } else {
            (entry + stop_dist, entry - target_dist)
        };
        // the spread's other half on the way out, paid now
        let cost = self.spread * units;
        self.balance -= self.spread / 2.0 * units;
        self.positions.push(Position {
            id,
            long,
            entry,
            stop,
            first_stop: stop,
            target,
            units,
            risk,
            opened_at: at,
            entry_source,
            cost,
            best: 0.0,
            worst: 0.0,
            bars: 0,
            exits,
            extreme: entry,
            partial_done: false,
            initial_units: units,
            realized: 0.0,
            closed_value: 0.0,
        });
        self.note = format!(
            "#{id} {} {} at {entry:.2}, SL {stop:.2}, TP {target:.2}, risk {risk:.2}",
            if long { "Long" } else { "Short" },
            self.size_text(units)
        );
    }

    pub(super) fn begin_history_request(&mut self, request: HistoryRequest) {
        self.playing = false;
        self.history_request = Some(request);
        self.set_note("Loading historical candles for the selected date…");
    }

    pub fn set_note(&mut self, note: &str) {
        self.note = note.to_owned();
    }

    /// R distribution and the R of each month (newest last).
    fn breakdown(&self) -> String {
        if self.closed.is_empty() {
            return "R: no trades yet".to_owned();
        }
        const EDGES: [(f64, &str); 5] = [
            (-1.0, "<=-1R"),
            (0.0, "-1..0"),
            (1.0, "0..1"),
            (2.0, "1..2"),
            (f64::INFINITY, ">=2R"),
        ];
        let mut counts = [0usize; 5];
        for t in &self.closed {
            let bucket = EDGES
                .iter()
                .position(|(edge, _)| t.r < *edge || (*edge == -1.0 && t.r <= -1.0 + 1e-9))
                .unwrap_or(4);
            counts[bucket] += 1;
        }
        let max = counts.iter().copied().max().unwrap_or(1).max(1);
        const BLOCKS: [char; 8] = [
            '\u{2581}', '\u{2582}', '\u{2583}', '\u{2584}', '\u{2585}', '\u{2586}', '\u{2587}',
            '\u{2588}',
        ];
        let hist: Vec<String> = EDGES
            .iter()
            .zip(counts)
            .map(|((_, name), n)| {
                let bar = if n == 0 {
                    ' '
                } else {
                    BLOCKS[(n * 7).div_ceil(max).min(7)]
                };
                format!("{name} {bar}{n}")
            })
            .collect();
        let mut months: std::collections::BTreeMap<String, (f64, usize)> = Default::default();
        for t in &self.closed {
            let key = chrono::DateTime::from_timestamp_millis(t.closed_at as i64)
                .map_or_else(|| "?".to_owned(), |d| d.format("%Y-%m").to_string());
            let entry = months.entry(key).or_default();
            entry.0 += t.r;
            entry.1 += 1;
        }
        let recent: Vec<String> = months
            .iter()
            .rev()
            .take(6)
            .rev()
            .map(|(m, (r, n))| format!("{m} {r:+.1}R/{n}"))
            .collect();
        format!("R: {} | months: {}", hist.join("  "), recent.join("  "))
    }

    fn size_text(&self, units: f64) -> String {
        match self.mode {
            Mode::Cfd => format!("{:.2} lots", units / self.contract),
            Mode::Futures => format!("{units:.3} units"),
        }
    }

    fn leverage(&self) -> f64 {
        self.leverage.max(1.0)
    }

    /// Margin the open position holds.
    fn margin_used(&self) -> f64 {
        self.positions
            .iter()
            .map(|p| p.entry * p.units / self.leverage())
            .sum()
    }

    fn open_pnl(&self) -> f64 {
        self.positions.iter().map(|p| self.pnl_of(p)).sum()
    }

    /// The trades and the waiting order, for the chart to draw.
    pub fn marks(&self, symbol: &str) -> crate::widget::chart::kline::sync::ReplayMarks {
        use crate::widget::chart::kline::sync::{ReplayMarks, ReplayTradeMark};
        let mut trades: Vec<ReplayTradeMark> = self
            .closed
            .iter()
            .enumerate()
            .filter(|(_, t)| t.opened_at > 0)
            .map(|(i, t)| ReplayTradeMark {
                history: Some(i),
                id: 0,
                long: t.long,
                opened: t.opened_at,
                entry: t.entry,
                stop: t.stop,
                target: t.target,
                closed: Some((t.closed_at, t.exit, t.reason.clone())),
                pnl: t.pnl,
                r: t.r,
            })
            .collect();
        for p in &self.positions {
            let pnl = self.pnl_of(p);
            trades.push(ReplayTradeMark {
                id: p.id,
                long: p.long,
                opened: p.opened_at,
                entry: p.entry,
                stop: p.stop,
                target: p.target,
                closed: None,
                pnl,
                r: if p.risk > 0.0 { pnl / p.risk } else { 0.0 },
                history: None,
            });
        }
        if let Some(long) = self.quick_draft
            && let (Some(entry), Ok((stop, target)), Some(k)) =
                (self.draft_entry(long), self.distances(), self.current())
        {
            let sign = if long { 1.0 } else { -1.0 };
            trades.push(ReplayTradeMark {
                id: crate::widget::chart::kline::sync::REPLAY_DRAFT_ID,
                long,
                opened: k.time.as_u64(),
                entry,
                stop: entry - sign * stop,
                target: entry + sign * target,
                closed: None,
                pnl: 0.0,
                r: 0.0,
                history: None,
            });
        }
        ReplayMarks {
            symbol: symbol.to_owned(),
            trades,
            pending: self
                .pending
                .iter()
                .map(|o| {
                    (
                        o.id,
                        o.long,
                        o.price,
                        format!(
                            "#{} {} {} {:.2}",
                            o.id,
                            if o.long { "BUY" } else { "SELL" },
                            if o.kind == OrderKind::Limit {
                                "LIMIT"
                            } else {
                                "STOP"
                            },
                            o.price
                        ),
                    )
                })
                .collect(),
            now: self.current().map_or(0, |k| k.time.as_u64()),
            selected: self.selected_trade,
        }
    }

    /// The bar a closed trade ended in (History: the replay goes back there), when it is one
    /// of this replay's bars and nothing is open or waiting (those would see the bars again).
    pub fn trade_end_bar(&self, i: usize) -> Option<usize> {
        if !self.positions.is_empty() || !self.pending.is_empty() {
            return None;
        }
        let t = self.closed.get(i)?;
        let first = self.full.first()?.time.as_u64();
        if t.closed_at < first || t.opened_at < first {
            return None;
        }
        let at = self
            .full
            .partition_point(|k| k.time.as_u64() <= t.closed_at);
        (at > 0 && at <= self.full.len()).then(|| at - 1)
    }

    /// A timeline jump forward may skip the bars between (nothing would trade on them).
    pub fn scrub_jump_ok(&self) -> bool {
        !self.follower
    }

    /// Something open or waiting (History then only moves the chart, not the replay).
    pub fn has_open_orders(&self) -> bool {
        !self.positions.is_empty() || !self.pending.is_empty()
    }

    /// A closed trade's open time (History: the chart moves there).
    pub fn trade_time(&self, i: usize) -> Option<u64> {
        self.closed.get(i).map(|t| t.opened_at).filter(|&t| t > 0)
    }

    fn session_snapshot(&self) -> Session {
        Session {
            label: self.label.clone(),
            saved: chrono::Local::now().format("%Y-%m-%d %H:%M").to_string(),
            // a bar known only in part resumes at the last whole bar (nothing later is shown)
            at: if self.forming.is_some() {
                self.full
                    .get(self.pos.saturating_sub(1))
                    .map_or(0, |k| k.time.as_u64())
            } else {
                self.current().map_or(0, |k| k.time.as_u64())
            },
            start_balance: self.start_balance,
            balance: self.balance,
            peak: self.peak,
            max_drawdown: self.max_drawdown,
            risk_pct: self.risk_pct,
            reward_risk: self.reward_risk,
            mode: self.mode,
            closed: self.closed.clone(),
            open: Some(OpenSessionState {
                positions: self.positions.clone(),
                pending: self.pending.clone(),
                next_id: self.next_id,
                leverage: self.leverage,
                spread: self.spread,
                auto_be: self.auto_be,
                account: Some(self.account_name.clone()),
            }),
            market: self.market.clone(),
        }
    }

    fn save_session(&mut self) {
        let session = self.session_snapshot();
        let dir = sessions_dir();
        let _ = std::fs::create_dir_all(&dir);
        let safe: String = self
            .label
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        let name = format!(
            "{safe}_{}.json",
            chrono::Local::now().format("%Y%m%d_%H%M%S%3f")
        );
        self.note = match serde_json::to_string_pretty(&session)
            .map(|json| data::write_atomic(&dir.join(&name), json.as_bytes()))
        {
            Ok(Ok(())) => format!("Session saved: {name} (resume it from Journal > Sessions)."),
            _ => "The session could not be saved.".to_owned(),
        };
    }

    fn load_session(&mut self, name: &str) {
        self.resume_session = None;
        let Some(session) = std::fs::read_to_string(sessions_dir().join(name))
            .ok()
            .and_then(|json| serde_json::from_str::<Session>(&json).ok())
        else {
            self.note = "That session could not be read.".to_owned();
            return;
        };
        if session.label != self.label
            || session
                .market
                .as_ref()
                .is_some_and(|market| Some(market) != self.market.as_ref())
        {
            self.note = format!(
                "Open {} on its original feed before resuming this session.",
                session.label
            );
            return;
        }
        if let Some(account) = session
            .open
            .as_ref()
            .and_then(|open| open.account.as_deref())
            && account != self.account_name
        {
            self.note = format!("Select practice account {account} before resuming this session.");
            return;
        }
        self.playing = false;
        self.resume_session = Some(session);
    }

    pub(super) fn restore_session(&mut self, session: Session) {
        self.start_balance = session.start_balance;
        self.balance_text = format!("{:.0}", session.start_balance);
        self.balance = session.balance;
        self.peak = session.peak;
        self.max_drawdown = session.max_drawdown;
        self.risk_pct = session.risk_pct;
        self.reward_risk = session.reward_risk;
        self.mode = session.mode;
        self.closed = session.closed;
        self.first_trade = 0;
        if let Some(open) = session.open {
            self.positions = open.positions;
            self.pending = open.pending;
            self.next_id = open.next_id.max(1);
            self.leverage = open.leverage;
            self.spread = open.spread;
            self.auto_be = open.auto_be;
        } else {
            self.positions.clear();
            self.pending.clear();
        }
        self.note = format!(
            "Session resumed ({} closed, {} open, {} waiting, saved {}).",
            self.closed.len(),
            self.positions.len(),
            self.pending.len(),
            session.saved
        );
    }

    /// The chart handles the moves (step / back / seek / exit / random); this answers the
    /// account, the ticket and playback.
    pub fn update(&mut self, message: &Message) {
        match message {
            Message::MoveLevel { id, stop, price } => self.move_level(*id, *stop, *price),
            Message::MoveOrder { id, price } => self.move_order(*id, *price),
            Message::PlayPause => {
                self.playing = !self.playing && !self.at_end();
                self.next_at = Instant::now();
            }
            Message::Speed(s) => self.speed = pct(s) as f32,
            Message::VerifiedTicksOnly(value) => {
                if self.can_change_execution_mode() {
                    self.verified_ticks_only = *value;
                    self.trade_through_limits &= *value;
                    self.playing = false;
                    self.queued_archive_step = 0;
                    self.clear_execution_status();
                }
            }
            Message::TradeThroughLimits(value) => {
                if self.can_change_execution_mode() {
                    self.trade_through_limits = *value;
                    self.verified_ticks_only |= *value;
                    self.playing = false;
                    self.queued_archive_step = 0;
                    self.clear_execution_status();
                }
            }
            Message::ToggleCompanion => self.show_companion = !self.show_companion,
            Message::FeeBps(value) => self.fee_bps.clone_from(value),
            Message::SlippagePrice(value) => self.slippage_price.clone_from(value),
            Message::Scrub(v) => {
                self.scrub = Some((*v as usize).min(self.full.len().saturating_sub(1)))
            }
            Message::Panel(p) => {
                if let Some(open) = self.panel {
                    self.last_panel = open;
                }
                self.panel = if self.panel == *p { None } else { *p };
            }
            Message::ToggleCompact => self.compact = !self.compact,
            Message::Side(long) => self.long_side = *long,
            Message::OrderKind(k) | Message::OrderType(k) => {
                self.kind = match *k {
                    "Limit" => OrderKind::Limit,
                    "Stop" => OrderKind::Stop,
                    _ => OrderKind::Market,
                };
                if self.kind != OrderKind::Market
                    && self.price_text.is_empty()
                    && let Some(k) = self.current()
                {
                    self.price_text = format!("{:.2}", k.close.to_f64());
                }
            }
            Message::PriceInput(s) | Message::LimitInput(s) => self.price_text.clone_from(s),
            Message::SlInput(s) => self.stop_text.clone_from(s),
            Message::TpInput(s) => self.tp_text.clone_from(s),
            Message::RewardRisk(s) => {
                self.reward_risk = pct(s);
                if let Ok(stop) = self.stop_text.trim().parse::<f64>() {
                    self.tp_text = format!("{:.2}", stop * self.reward_risk);
                }
            }
            Message::SizeMode(s) => self.size_in_lots = *s == "Lots",
            Message::Risk(s) => {
                self.risk_pct = pct(s);
                self.quick_risk_text = None;
            }
            Message::QuickRiskInput(s) => {
                if let Ok(v) = s.trim().trim_end_matches('%').parse::<f64>()
                    && v > 0.0
                    && v <= 100.0
                {
                    self.risk_pct = v;
                }
                self.quick_risk_text = Some(s.clone());
            }
            Message::ShowTrade(i) | Message::SelectTrade(Some(i)) => {
                self.selected_trade = (*i < self.closed.len()).then_some(*i);
                self.confirm_delete = None;
            }
            Message::SelectTrade(None) => {
                self.selected_trade = None;
                self.confirm_delete = None;
            }
            Message::AskDeleteTrade(i) => self.confirm_delete = Some(*i),
            Message::DeleteTrade(i) => self.delete_trade(*i),
            Message::QuickTrade(long) if self.quick_draft != Some(*long) => {
                self.quick_draft = Some(*long);
                self.note = format!(
                    "{} preview on the chart: drag its SL / TP lines (or type them), then Confirm.",
                    if *long { "BUY" } else { "SELL" }
                );
            }
            Message::QuickCancel => self.quick_draft = None,
            Message::QuickTrade(_) | Message::QuickConfirm => {
                let Some(long) = self.quick_draft.take() else {
                    return;
                };
                let kind = self.kind;
                self.kind = OrderKind::Market;
                self.long_side = long;
                self.place();
                self.kind = kind;
            }
            Message::LotsInput(s) => self.lots_text.clone_from(s),
            Message::PlaceOrder => self.place(),
            Message::Buy => {
                self.long_side = true;
                if self.tp_text.is_empty() {
                    self.tp_text.clear();
                }
                self.place();
            }
            Message::Sell => {
                self.long_side = false;
                self.place();
            }
            Message::ClosePosition | Message::Close => self.close_all("closed by hand"),
            Message::CloseOne(id) => {
                if let Some(price) = self.current().map(|k| k.close.to_f64()) {
                    self.close_position(*id, price, "closed by hand");
                }
            }
            Message::BreakEven => {
                for p in &mut self.positions {
                    p.stop = p.entry;
                }
                self.note = "Every stop moved to its entry (break-even).".to_owned();
            }
            Message::BreakEvenOne(id) => {
                if let Some(p) = self.positions.iter_mut().find(|p| p.id == *id) {
                    p.stop = p.entry;
                    self.note = format!("#{id}: stop moved to the entry (break-even).");
                }
            }
            Message::CancelOrder | Message::Cancel => {
                let n = self.pending.len();
                self.pending.clear();
                if n > 0 {
                    self.note = format!("{n} waiting order(s) cancelled.");
                }
            }
            Message::CancelOne(id) => {
                let before = self.pending.len();
                self.pending.retain(|o| o.id != *id);
                if self.pending.len() < before {
                    self.note = format!("#{id} cancelled.");
                }
            }
            Message::AutoBreakEven(on) => self.auto_be = *on,
            Message::Trail(choice) => self.trail_choice = choice,
            Message::Partial(choice) => self.partial_choice = choice,
            Message::TagInput(tag) => self.tag_text.clone_from(tag),
            Message::RandomRange(range) => self.random_range = range,
            Message::StepInterval(label) => self.interval = interval_of(label),
            Message::SyncCharts(on) => self.sync_charts = *on,
            Message::AllAccounts(on) => self.all_accounts = *on,
            Message::TagFilter(tag) => {
                self.tag_filter = if tag == ALL_TAGS {
                    String::new()
                } else {
                    tag.clone()
                }
            }
            Message::CloseHalf(id) => {
                if let Some(k) = self.current().copied() {
                    self.close_part(
                        *id,
                        0.5,
                        k.close.to_f64(),
                        "half closed by hand",
                        k.time.as_u64(),
                        false,
                    );
                }
            }
            Message::Mode(s) => {
                self.mode = if s.starts_with("CFD") {
                    Mode::Cfd
                } else {
                    Mode::Futures
                };
                self.save_accounts();
            }
            Message::Spread(s) => {
                self.spread = s.parse().unwrap_or(0.0);
                self.save_accounts();
            }
            Message::BalanceInput(s) => self.balance_text.clone_from(s),
            Message::ResetAccount => {
                let start = self
                    .balance_text
                    .trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|b| *b > 0.0)
                    .unwrap_or(10_000.0);
                self.start_balance = start;
                self.balance = start;
                self.peak = start;
                self.max_drawdown = 0.0;
                self.closed.clear();
                self.first_trade = 0;
                self.positions.clear();
                self.pending.clear();
                self.note = format!("Account \"{}\" reset to {start:.0}.", self.account_name);
                self.save_accounts();
            }
            Message::DateInput(s) => self.date_text.clone_from(s),
            Message::ToggleCalendar => {
                self.calendar_month = if self.calendar_month.is_some() {
                    None
                } else {
                    self.current()
                        .and_then(|bar| utc_day(bar.time.as_u64()))
                        .map(month_start)
                };
            }
            Message::CalendarMonth(month) => self.calendar_month = Some(*month),
            Message::SaveSession => self.save_session(),
            Message::AccountPick(name) => self.switch_account(name),
            Message::NewAccountName(name) => self.new_account_name.clone_from(name),
            Message::AddAccount => self.add_account(),
            Message::Leverage(l) => {
                self.leverage = parse_leverage(l);
                self.save_accounts();
                self.note = format!(
                    "Account \"{}\": leverage 1:{:.0}.",
                    self.account_name, self.leverage
                );
            }
            Message::NewLeverage(l) => self.new_leverage = parse_leverage(l),
            Message::NewMode(m) => {
                self.new_mode = if m.starts_with("CFD") {
                    Mode::Cfd
                } else {
                    Mode::Futures
                }
            }
            Message::DeleteAccount => self.delete_account(),
            Message::LoadSession(name) => self.load_session(name),
            _ => {}
        }
    }

    fn calendar_view(
        &self,
        month: NaiveDate,
        timeframe: Timeframe,
        coverage: Option<&super::data_status::Coverage>,
    ) -> Option<Element<'_, Message>> {
        const MONTHS: [&str; 12] = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ];
        let playable = self.full.get(self.first_playable_index()..)?;
        let today = utc_day(UnixMs::now().as_u64())?;
        let earliest = NaiveDate::from_ymd_opt(self.calendar_first_year, 1, 1)?;
        let latest = month_start(today);
        let month = month.clamp(earliest, latest);
        let previous = month
            .checked_sub_months(Months::new(1))
            .filter(|day| *day >= earliest);
        let next = month
            .checked_add_months(Months::new(1))
            .filter(|day| *day <= latest);
        let first_month = if month.year() == earliest.year() {
            earliest.month()
        } else {
            1
        };
        let last_month = if month.year() == latest.year() {
            latest.month()
        } else {
            12
        };
        let month_choices = MONTHS[(first_month - 1) as usize..last_month as usize].to_vec();
        let year_choices: Vec<_> = (earliest.year()..=latest.year()).rev().collect();
        let header = row![
            button(text("<")).on_press_maybe(previous.map(Message::CalendarMonth)),
            pick_list(
                month_choices,
                Some(MONTHS[month.month0() as usize]),
                move |label| {
                    let index = MONTHS.iter().position(|name| *name == label).unwrap_or(0);
                    Message::CalendarMonth(month.with_month(index as u32 + 1).unwrap_or(month))
                }
            ),
            pick_list(year_choices, Some(month.year()), move |year| {
                let target = month
                    .with_year(year)
                    .unwrap_or(month)
                    .clamp(earliest, latest);
                Message::CalendarMonth(target)
            }),
            button(text(">")).on_press_maybe(next.map(Message::CalendarMonth)),
        ]
        .spacing(6)
        .align_y(Alignment::Center);

        let weekdays = row(
            ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"].map(|day| {
                text(day)
                    .size(11)
                    .color(DIM)
                    .width(34)
                    .align_x(Alignment::Center)
                    .into()
            }),
        )
        .spacing(3);
        const DAY: u64 = 86_400_000;
        let cached = coverage.map_or(&[][..], |data| data.candle_days(timeframe));
        let first_available = cached
            .first()
            .map(|day| day * DAY)
            .into_iter()
            .chain(playable.first().map(|bar| bar.time.as_u64()))
            .min();
        let mut grid = column![
            header,
            button("First local day").on_press_maybe(first_available.map(Message::CalendarDay)),
            weekdays,
        ]
        .spacing(4);
        let selected = self.current().and_then(|bar| utc_day(bar.time.as_u64()));
        let offset = i64::from(month.weekday().num_days_from_monday());
        for week in 0..6 {
            let mut cells = row![].spacing(3);
            for weekday in 0..7 {
                let days = week * 7 + weekday - offset;
                let day = month.checked_add_signed(chrono::Duration::days(days))?;
                if day.month() != month.month() {
                    cells = cells.push(iced::widget::space::horizontal().width(34));
                    continue;
                }
                let start =
                    u64::try_from(day.and_hms_opt(0, 0, 0)?.and_utc().timestamp_millis()).ok();
                let loaded = first_bar_on_day(playable, day);
                let action = if day <= today {
                    loaded.or(start).map(Message::CalendarDay)
                } else {
                    None
                };
                let mut marks = String::new();
                if loaded.is_some()
                    || start.is_some_and(|ms| cached.binary_search(&(ms / DAY)).is_ok())
                {
                    marks.push('C');
                }
                if coverage.is_some_and(|data| data.trade_days.binary_search(&day).is_ok()) {
                    marks.push('T');
                }
                if let Some(start) = start
                    && self
                        .depth_history
                        .has_quotes(UnixMs::new(start), UnixMs::new(start + DAY - 1))
                {
                    marks.push('B');
                }
                cells = cells.push(
                    button(column![
                        text(day.day())
                            .size(12)
                            .width(Length::Fill)
                            .align_x(Alignment::Center),
                        text(marks)
                            .size(9)
                            .width(Length::Fill)
                            .align_x(Alignment::Center),
                    ])
                    .width(34)
                    .padding([4, 0])
                    .style(if selected == Some(day) {
                        button::primary
                    } else {
                        button::secondary
                    })
                    .on_press_maybe(action),
                );
            }
            grid = grid.push(cells);
        }
        let calendar = container(
            grid.push(
                text("UTC · C Candles · T Tick file · B Order Book\nUnmarked date: check source on click")
                    .size(11)
                    .color(DIM),
            ),
        )
        .padding(8)
        .style(crate::style::chart_modal);

        Some(
            mouse_area(calendar)
                .on_scroll(move |delta| {
                    let y = match delta {
                        iced::mouse::ScrollDelta::Lines { y, .. }
                        | iced::mouse::ScrollDelta::Pixels { y, .. } => y,
                    };
                    Message::CalendarMonth(
                        if y > 0.0 {
                            previous
                        } else if y < 0.0 {
                            next
                        } else {
                            None
                        }
                        .unwrap_or(month),
                    )
                })
                .into(),
        )
    }

    /// The bar under the chart: playback, the timeline, the account, the panels.
    fn coverage_strip(
        &self,
        first: usize,
        timeframe: Timeframe,
        trading_day: exchange::TradingDay,
    ) -> Element<'_, Message> {
        use iced::widget::{space, tooltip};
        let count = self.full.len().saturating_sub(first);
        let cells = count.min(48);
        let mut ticks = row![].spacing(1).width(Length::Fill);
        let mut book = row![].spacing(1).width(Length::Fill);
        let cell = |color| {
            container(space().width(Length::Fill).height(5))
                .width(Length::Fill)
                .style(move |_| container::Style::default().background(color))
        };
        let off = iced::Color::from_rgb8(79, 83, 92);
        for segment in 0..cells {
            let start_index = first + count * segment / cells;
            let end_index = first + count * (segment + 1) / cells - 1;
            let from = self.full[start_index].time.as_u64();
            let to = timeframe
                .bucket_open_in(
                    timeframe.next_bucket_start(self.full[end_index].time.as_u64()),
                    trading_day,
                )
                .max(from.saturating_add(1));
            let (tick_color, tick_label) = if self
                .contiguous_trade_spans
                .iter()
                .any(|&(a, b)| a <= from && to <= b)
            {
                (
                    iced::Color::from_rgb8(37, 163, 140),
                    "Tick archive covers this range. Each bar is reconciled at playback.",
                )
            } else if self
                .contiguous_trade_spans
                .iter()
                .any(|&(a, b)| a < to && from < b)
            {
                (
                    iced::Color::from_rgb8(201, 154, 68),
                    "Mixed range. Only a portion has verified tick archive coverage.",
                )
            } else {
                (
                    off,
                    "OHLC available. Tick archive coverage has not been verified here.",
                )
            };
            let has_book = self
                .depth_history
                .has_quotes(UnixMs::new(from), UnixMs::new(to - 1));
            let (book_color, book_label) = if has_book {
                (
                    iced::Color::from_rgb8(78, 146, 199),
                    "This range contains recorded order-book samples. Snapshots can have gaps.",
                )
            } else {
                (
                    off,
                    "No recorded order-book snapshots loaded for this range.",
                )
            };
            let hover = |label| {
                container(
                    text(format!(
                        "{} – {} UTC\n{label}",
                        time_text(from),
                        time_text(to)
                    ))
                    .size(11),
                )
                .padding(6)
                .style(crate::style::chart_modal)
            };
            ticks = ticks.push(tooltip(
                cell(tick_color),
                hover(tick_label),
                tooltip::Position::Top,
            ));
            book = book.push(tooltip(
                cell(book_color),
                hover(book_label),
                tooltip::Position::Top,
            ));
        }
        column![
            row![text("Ticks / OHLC").size(10).color(DIM).width(66), ticks]
                .spacing(4)
                .align_y(Alignment::Center),
            row![text("Order book").size(10).color(DIM).width(66), book]
                .spacing(4)
                .align_y(Alignment::Center),
        ]
        .spacing(2)
        .into()
    }

    pub fn bottom_view<'a>(
        &'a self,
        timeframe: Timeframe,
        trading_day: exchange::TradingDay,
        coverage: Option<&super::data_status::Coverage>,
    ) -> Element<'a, Message> {
        let shown = self.scrub.unwrap_or(self.pos);
        let when = match self.forming {
            // a bar known up to the replay clock: the clock, not the bar's open
            Some(forming) if self.scrub.is_none() => {
                format!("{} UTC (bar so far)", time_text(forming.clock))
            }
            _ => self.full.get(shown).map_or_else(String::new, |k| {
                format!("{} UTC", time_text(k.time.as_u64()))
            }),
        };
        let speed_label = SPEEDS
            .iter()
            .copied()
            .find(|s| (pct(s) as f32 - self.speed).abs() < 0.01);
        let play = button(text(if self.playing { "\u{23F8}" } else { "\u{25B6}" }).size(14))
            .padding([3, 14])
            .style(iced::widget::button::success)
            .on_press(Message::PlayPause);
        let open = self.open_pnl();
        let equity = self.balance + open;
        // a group of related controls on one raised strip (transport, step, account)
        let group = |content: iced::widget::Row<'a, Message>| {
            container(content.spacing(1).align_y(Alignment::Center))
                .padding([1, 3])
                .style(crate::style::inspector_control)
        };
        let flat = |label: &'static str, msg: Message| {
            button(text(label).size(13))
                .padding([3, 8])
                .style(|theme, status| crate::style::button::transparent(theme, status, false))
                .on_press(msg)
        };
        let badge = container(
            row![
                text("\u{25CF}").size(9).color(RED),
                text("REPLAY").size(10).font(crate::style::UI_BOLD),
            ]
            .spacing(4)
            .align_y(Alignment::Center),
        )
        .padding([3, 7])
        .style(crate::style::inspector_section);
        let transport = group(row![
            flat("\u{23EE}", Message::ToStart),
            flat("\u{25C0}", Message::Back),
            play,
            flat("\u{25B6}|", Message::Step),
            flat("\u{00BB}10", Message::StepTen),
        ]);
        let pace = group(
            row![
                pick_list(SPEEDS, speed_label, Message::Speed)
                    .text_size(12)
                    .padding([2, 6])
                    .style(crate::style::pick_list_flat),
                text("step").size(10).color(DIM),
                pick_list(
                    INTERVALS
                        .iter()
                        .copied()
                        .filter(|label| interval_of(label)
                            .is_none_or(|i| i.to_milliseconds() < timeframe.to_milliseconds()))
                        .collect::<Vec<_>>(),
                    Some(interval_label(self.interval.filter(
                        |i| i.to_milliseconds() < timeframe.to_milliseconds()
                    ))),
                    Message::StepInterval
                )
                .text_size(12)
                .padding([2, 6])
                .style(crate::style::pick_list_flat),
            ]
            .spacing(4),
        );
        let open_count = self.positions.len() + self.pending.len();
        let account = container(
            row![
                text(self.account_name.clone())
                    .size(12)
                    .font(crate::style::UI_BOLD),
                text(format!("1:{:.0}", self.leverage()))
                    .size(10)
                    .color(DIM),
                text(money(equity))
                    .size(13)
                    .font(crate::style::UI_BOLD)
                    .color(pnl_color(equity - self.start_balance)),
                text(signed_money(open)).size(11).color(pnl_color(open)),
                text(if open_count == 0 {
                    format!("balance {}", money(self.balance))
                } else {
                    format!(
                        "{} open \u{00B7} {} waiting",
                        self.positions.len(),
                        self.pending.len()
                    )
                })
                .size(10)
                .color(DIM),
            ]
            .spacing(7)
            .height(18)
            .align_y(Alignment::Center),
        )
        .padding([3, 9])
        .style(crate::style::inspector_section);
        let panel_on = self.panel.is_some();
        let panel_toggle = button(
            text(if panel_on {
                "Panel \u{00BB}"
            } else {
                "\u{00AB} Panel"
            })
            .size(11),
        )
        .padding([3, 8])
        .style(move |theme, status| crate::style::button::top_bar(theme, status, panel_on))
        .on_press(Message::Panel(if panel_on {
            None
        } else {
            Some(self.last_panel)
        }));
        let fold = button(text(if self.compact { "\u{25B4}" } else { "\u{25BE}" }).size(13))
            .padding([2, 8])
            .style(|theme, status| crate::style::button::transparent(theme, status, false))
            .on_press(Message::ToggleCompact);
        // the replay on the left, the account and the folds on the right (a narrow chart wraps
        // the left part instead of squeezing the account)
        let controls = row![
            container(
                row![
                    badge,
                    text(when).size(12).font(crate::style::MONO),
                    transport,
                    pace
                ]
                .spacing(8)
                .align_y(Alignment::Center)
                .wrap()
                .vertical_spacing(4)
            )
            .width(Length::Fill),
            account,
            panel_toggle,
            fold,
        ]
        .spacing(6)
        .align_y(Alignment::Center);
        let first = self.first_playable_index();
        let last = self.full.len().saturating_sub(1).max(first + 1) as f32;
        let count = text(format!("{} / {}", shown + 1, self.full.len()))
            .size(11)
            .font(crate::style::MONO)
            .color(DIM);
        let scrub = slider(first as f32..=last, shown as f32, Message::Scrub)
            .on_release(Message::ScrubDone)
            .step(1.0)
            .width(Length::Fill);
        if self.compact {
            return container(
                column![
                    controls,
                    row![scrub, count].spacing(8).align_y(Alignment::Center)
                ]
                .spacing(4)
                .width(Length::Fill),
            )
            .padding([5, 10])
            .style(crate::style::chart_modal)
            .width(Length::Fill)
            .into();
        }
        let first_label = self.full.get(first).map_or_else(String::new, |bar| {
            format!("from {} UTC", time_text(bar.time.as_u64()))
        });
        let timeline = column![
            row![scrub, count].spacing(8).align_y(Alignment::Center),
            row![
                text(first_label).size(10).color(DIM).width(150),
                self.coverage_strip(first, timeframe, trading_day),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        ]
        .spacing(3);
        let check = |label: &'static str, on: bool, msg: Option<fn(bool) -> Message>| {
            iced::widget::checkbox(on)
                .label(label)
                .size(13)
                .text_size(11)
                .spacing(5)
                .on_toggle_maybe(msg)
        };
        let jump = group(
            row![
                flat(
                    if self.calendar_month.is_some() {
                        "Close calendar"
                    } else {
                        "Calendar"
                    },
                    Message::ToggleCalendar
                ),
                text_input("jump to YYYY-MM-DD hh:mm", &self.date_text)
                    .on_input(Message::DateInput)
                    .on_submit(Message::GoTo)
                    .size(12)
                    .width(150),
                flat("Go", Message::GoTo),
                text("\u{00B7}").size(12).color(DIM),
                flat("Random", Message::Random),
                pick_list(RANDOM_RANGES, Some(self.random_range), Message::RandomRange)
                    .text_size(12)
                    .padding([2, 6])
                    .style(crate::style::pick_list_flat),
            ]
            .spacing(3),
        );
        let tools_left = row![
            jump,
            group(
                row![
                    button(text("\u{2197} Long").size(12))
                        .padding([3, 10])
                        .style(|theme, status| crate::style::button::tint(
                            theme, status, GREEN, false
                        ))
                        .on_press(Message::PositionTool(true)),
                    button(text("\u{2198} Short").size(12))
                        .padding([3, 10])
                        .style(|theme, status| crate::style::button::tint(
                            theme, status, RED, false
                        ))
                        .on_press(Message::PositionTool(false)),
                ]
                .spacing(4)
            ),
            check(
                "Sync charts",
                self.sync_charts,
                Some(Message::SyncCharts as fn(bool) -> Message)
            ),
            check(
                "Verified ticks only",
                self.verified_ticks_only,
                self.can_change_execution_mode()
                    .then_some(Message::VerifiedTicksOnly as fn(bool) -> Message)
            ),
            check(
                "Limit: trade through",
                self.trade_through_limits,
                self.can_change_execution_mode()
                    .then_some(Message::TradeThroughLimits as fn(bool) -> Message)
            ),
        ]
        .spacing(8)
        .align_y(Alignment::Center)
        .wrap()
        .vertical_spacing(4);
        let tools = row![
            container(tools_left).width(Length::Fill),
            flat(
                if self.show_companion {
                    "Hide synced candles"
                } else {
                    "Synced candles"
                },
                Message::ToggleCompanion
            ),
            flat("Save", Message::SaveSession),
            button(text("Exit replay").size(12))
                .padding([3, 10])
                .style(iced::widget::button::danger)
                .on_press(Message::Exit),
        ]
        .spacing(6)
        .align_y(Alignment::Center);
        let mut replay_bar = column![];
        if let Some(calendar) = self
            .calendar_month
            .and_then(|month| self.calendar_view(month, timeframe, coverage))
        {
            replay_bar = replay_bar.push(calendar);
        }
        if self.show_companion
            && let Some(bar) = self.current()
        {
            let until = timeframe.next_bucket_start(bar.time.as_u64());
            let bars = &self.full[self.pos.saturating_sub(479)..=self.pos];
            let mut companions = row![].spacing(8);
            for target in [Timeframe::M5, Timeframe::M15, Timeframe::H1] {
                if target <= timeframe {
                    continue;
                }
                let candles =
                    companion::aggregate_closed(bars, timeframe, target, trading_day, until);
                let tile = if candles.is_empty() {
                    column![
                        text(target.to_string()).size(11),
                        text("Awaiting complete bars").size(10)
                    ]
                } else {
                    column![
                        text(target.to_string()).size(11),
                        iced::widget::canvas(companion::CandleStrip(candles))
                            .width(Length::Fill)
                            .height(48)
                    ]
                };
                companions = companions.push(tile.width(Length::Fill));
            }
            replay_bar = replay_bar.push(companions);
        }
        let mut status = column![].spacing(1);
        if !self.note.is_empty() {
            status = status.push(text(self.note.clone()).size(12));
        }
        status = status
            .push(text(self.market_status()).size(10).color(DIM))
            .push(text(self.book_status()).size(10).color(DIM))
            .push(
                text("Shift+\u{2192} next bar \u{00B7} Shift+\u{2190} back \u{00B7} Shift+\u{2193} play / pause \u{00B7} Shift+B buy \u{00B7} Shift+S sell \u{00B7} drag SL, TP and waiting orders on the chart")
                    .size(10)
                    .color(DIM),
            );
        container(
            replay_bar
                .push(controls)
                .push(timeline)
                .push(iced::widget::rule::horizontal(1))
                .push(tools)
                .push(status)
                .spacing(6)
                .width(Length::Fill),
        )
        .padding([6, 10])
        .style(crate::style::chart_modal)
        .width(Length::Fill)
        .into()
    }

    /// A chart that follows another chart's replay: one line and a way out.
    pub fn follower_view(&self) -> Element<'_, Message> {
        let when = match (self.forming, self.current()) {
            (Some(forming), _) => format!("{} UTC (bar so far)", time_text(forming.clock)),
            (None, Some(bar)) => format!("bar {} UTC", time_text(bar.time.as_u64())),
            (None, None) => "loading…".to_owned(),
        };
        container(
            row![
                container(text("REPLAY SYNC").size(10).font(crate::style::UI_BOLD))
                    .padding([2, 6])
                    .style(container::rounded_box),
                text(format!(
                    "Follows the Bar Replay in another chart \u{00B7} {when} \u{00B7} later bars hidden until the replay reaches them"
                ))
                .size(11)
                .color(DIM),
                iced::widget::space::horizontal(),
                button(text("Leave").size(11))
                    .padding([2, 8])
                    .style(iced::widget::button::secondary)
                    .on_press(Message::Exit),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .padding([4, 10])
        .style(crate::style::chart_modal)
        .width(Length::Fill)
        .into()
    }

    /// The panel beside the chart: its tabs, then the page.
    /// One Click trade: SELL at the bid, the size (lots or risk %, switched by the button under
    /// it), BUY at the ask. Shown at the chart's top right while the replay runs.
    pub fn quick_view(&self) -> Option<Element<'_, Message>> {
        if self.follower {
            return None;
        }
        let close = self.current()?.close.to_f64();
        let draft = self.quick_draft;
        let side = |long: bool, price: f64| {
            // the side being previewed stands out, the other dims
            let filled = draft.is_none_or(|d| d == long);
            button(
                column![
                    text(if long { "BUY" } else { "SELL" })
                        .size(9)
                        .font(crate::style::UI_BOLD),
                    text(format!("{price:.2}"))
                        .size(14)
                        .font(crate::style::MONO),
                ]
                .spacing(0)
                .width(Length::Fill)
                .align_x(Alignment::Center),
            )
            .width(86)
            .padding([3, 6])
            .style(move |theme, status| {
                crate::style::button::tint(theme, status, if long { GREEN } else { RED }, filled)
            })
            .on_press(Message::QuickTrade(long))
        };
        let lots = self.size_in_lots;
        let risk_text = self.quick_risk_text.clone().unwrap_or_else(|| {
            let v = format!("{:.2}", self.risk_pct);
            v.trim_end_matches('0').trim_end_matches('.').to_owned()
        });
        let size: Element<'_, Message> = if lots {
            text_input("lots", &self.lots_text)
                .on_input(Message::LotsInput)
                .size(12)
                .width(64)
                .align_x(Alignment::Center)
                .into()
        } else {
            text_input("risk %", &risk_text)
                .on_input(Message::QuickRiskInput)
                .size(12)
                .width(64)
                .align_x(Alignment::Center)
                .into()
        };
        // Lot | Risk %: which one the box above holds
        let seg = |label: &'static str, on: bool, mode: &'static str| {
            button(
                text(label)
                    .size(9)
                    .width(Length::Fill)
                    .align_x(Alignment::Center),
            )
            .width(Length::Fill)
            .padding([1, 0])
            .style(move |theme, status| crate::style::button::top_bar(theme, status, on))
            .on_press(Message::SizeMode(mode))
        };
        let mode =
            container(row![seg("Lot", lots, "Lots"), seg("Risk %", !lots, "Risk %")].spacing(1))
                .padding(1)
                .width(64)
                .style(crate::style::inspector_control);
        // what one click would trade: the lots (risk mode) or the money at risk (lot mode)
        let detail = match self.distances() {
            Ok((stop, target)) => {
                let units = self.units_for(stop);
                let size = if lots {
                    format!("risk {}", money(units * stop))
                } else {
                    format!("{:.2} lot", units / self.contract)
                };
                format!("{size} \u{b7} SL {stop:.2} TP {target:.2}")
            }
            Err(e) => e.to_owned(),
        };
        // the stop loss / take profit distances, set before the click (or dragged on the
        // chart while the preview shows)
        let levels = row![
            text("SL").size(10).color(RED),
            text_input("dist", &self.stop_text)
                .on_input(Message::SlInput)
                .size(11)
                .width(52),
            text("TP").size(10).color(GREEN),
            text_input(&format!("{}R", self.reward_risk), &self.tp_text)
                .on_input(Message::TpInput)
                .size(11)
                .width(52),
        ]
        .spacing(3)
        .align_y(Alignment::Center);
        let mut body = column![
            row![
                side(false, close - self.spread / 2.0),
                column![size, mode].spacing(2).align_x(Alignment::Center),
                side(true, close + self.spread / 2.0),
            ]
            .spacing(4)
            .align_y(Alignment::Center),
            levels,
            text(detail).size(9).color(DIM),
        ]
        .spacing(3)
        .align_x(Alignment::Center);
        if let Some(long) = self.quick_draft {
            body = body.push(
                row![
                    button(text("Cancel").size(11))
                        .padding([2, 10])
                        .style(crate::style::button::soft)
                        .on_press(Message::QuickCancel),
                    button(
                        text(if long { "Confirm BUY" } else { "Confirm SELL" })
                            .size(11)
                            .font(crate::style::UI_BOLD)
                            .width(Length::Fill)
                            .align_x(Alignment::Center)
                    )
                    .width(Length::Fill)
                    .padding([2, 10])
                    .style(move |theme, status| {
                        crate::style::button::tint(
                            theme,
                            status,
                            if long { GREEN } else { RED },
                            true,
                        )
                    })
                    .on_press(Message::QuickConfirm),
                ]
                .spacing(4),
            );
            body = body.push(
                text("drag SL / TP on the chart (past the entry turns it round)")
                    .size(9)
                    .color(DIM),
            );
        }
        Some(
            iced::widget::opaque(
                container(body)
                    .padding([6, 7])
                    .width(Length::Shrink)
                    .style(crate::style::chart_modal),
            )
            .into(),
        )
    }

    /// The side panel folded away: a slim strip at the chart's right edge, « opens it again
    /// (at the page last open), the letters open a page.
    pub fn side_rail(&self) -> Option<Element<'_, Message>> {
        if self.follower || self.panel.is_some() {
            return None;
        }
        let page = |label: &'static str, p: Panel| {
            button(
                text(label)
                    .size(10)
                    .width(Length::Fill)
                    .align_x(Alignment::Center),
            )
            .width(Length::Fill)
            .padding([5, 0])
            .style(|theme, status| crate::style::button::transparent(theme, status, false))
            .on_press(Message::Panel(Some(p)))
        };
        Some(
            container(
                column![
                    button(
                        text("\u{00AB}")
                            .size(15)
                            .width(Length::Fill)
                            .align_x(Alignment::Center)
                    )
                    .width(Length::Fill)
                    .padding([4, 0])
                    .style(crate::style::button::soft)
                    .on_press(Message::Panel(Some(self.last_panel))),
                    page("T", Panel::Trade),
                    page("A", Panel::Account),
                    page("H", Panel::History),
                    page("S", Panel::Stats),
                ]
                .spacing(2)
                .padding(3),
            )
            .width(30)
            .height(Length::Fill)
            .style(crate::style::chart_modal)
            .into(),
        )
    }

    pub fn side_view(&self) -> Option<Element<'_, Message>> {
        if self.follower {
            return None;
        }
        let panel = self.panel?;
        let tab = |label: &'static str, p: Panel| {
            let on = panel == p;
            button(
                text(label)
                    .size(12)
                    .width(Length::Fill)
                    .align_x(Alignment::Center),
            )
            .width(Length::Fill)
            .padding([4, 2])
            .style(move |theme, status| crate::style::button::top_bar(theme, status, on))
            .on_press(Message::Panel(Some(p)))
        };
        let tabs = row![
            container(
                row![
                    tab("Trade", Panel::Trade),
                    tab("Account", Panel::Account),
                    tab("History", Panel::History),
                    tab("Stats", Panel::Stats),
                ]
                .spacing(1)
            )
            .padding(2)
            .width(Length::Fill)
            .style(crate::style::inspector_control),
            // folds the panel away (the replay bar's Panel button brings it back)
            button(text("\u{00BB}").size(14))
                .padding([2, 7])
                .style(|theme, status| crate::style::button::transparent(theme, status, false))
                .on_press(Message::Panel(None)),
        ]
        .spacing(2)
        .align_y(Alignment::Center);
        let content: Element<'_, Message> = match panel {
            Panel::Trade => self.trade_view(),
            Panel::Account => self.account_view(),
            Panel::History => self.history_view(),
            Panel::Stats => self.stats_view(),
        };
        Some(
            container(
                column![
                    container(tabs).padding([8, 8]),
                    scrollable(container(content).padding([2, 10]).padding(iced::Padding {
                        top: 2.0,
                        right: 12.0,
                        bottom: 10.0,
                        left: 8.0,
                    }))
                    .height(Length::Fill)
                ]
                .spacing(0),
            )
            .width(340)
            .height(Length::Fill)
            .style(crate::style::chart_modal)
            .into(),
        )
    }

    /// A titled block.
    fn section<'a>(title: &'static str, body: Element<'a, Message>) -> Element<'a, Message> {
        container(
            column![
                text(title).size(10).font(crate::style::UI_BOLD).color(DIM),
                body
            ]
            .spacing(7),
        )
        .padding([8, 10])
        .width(Length::Fill)
        .style(crate::style::inspector_section)
        .into()
    }

    /// A figure with its name above (the History / Stats headline numbers).
    fn tile<'a>(
        name: &'static str,
        value: String,
        color: Option<iced::Color>,
    ) -> Element<'a, Message> {
        let v = text(value).size(15).font(crate::style::UI_BOLD);
        container(
            column![
                text(name).size(10).color(DIM),
                match color {
                    Some(c) => v.color(c),
                    None => v,
                }
            ]
            .spacing(1),
        )
        .padding([6, 8])
        .width(Length::Fill)
        .style(crate::style::inspector_control)
        .into()
    }

    /// A small coloured label (LONG, SHORT, TP, SL).
    fn chip<'a>(label: String, color: iced::Color) -> Element<'a, Message> {
        container(
            text(label)
                .size(10)
                .font(crate::style::UI_BOLD)
                .color(color),
        )
        .padding([1, 6])
        .style(move |_| container::Style {
            background: Some(color.scale_alpha(0.15).into()),
            border: iced::Border {
                radius: 3.0.into(),
                width: 1.0,
                color: color.scale_alpha(0.3),
            },
            ..Default::default()
        })
        .into()
    }

    /// "name ............ value" rows.
    fn kv<'a>(
        name: &'static str,
        value: String,
        color: Option<iced::Color>,
    ) -> Element<'a, Message> {
        let v = text(value).size(12);
        row![
            text(name).size(12).color(DIM).width(Length::Fill),
            match color {
                Some(c) => v.color(c),
                None => v,
            }
        ]
        .align_y(Alignment::Center)
        .into()
    }

    fn kv_owned<'a>(
        name: String,
        value: String,
        color: Option<iced::Color>,
    ) -> Element<'a, Message> {
        let v = text(value).size(12);
        row![
            text(name).size(12).color(DIM).width(Length::Fill),
            match color {
                Some(c) => v.color(c),
                None => v,
            }
        ]
        .align_y(Alignment::Center)
        .into()
    }

    fn trade_view(&self) -> Element<'_, Message> {
        let label = |s: &'static str| text(s).size(11).color(DIM).width(78);
        let side_button = |name: &'static str, long: bool| {
            let active = self.long_side == long;
            button(
                text(name)
                    .size(13)
                    .width(Length::Fill)
                    .align_x(Alignment::Center),
            )
            .width(Length::Fill)
            .padding([6, 8])
            .style(move |theme, status| {
                crate::style::button::tint(theme, status, if long { GREEN } else { RED }, active)
            })
            .on_press(Message::Side(long))
        };
        let kind_label = match self.kind {
            OrderKind::Market => "Market",
            OrderKind::Limit => "Limit",
            OrderKind::Stop => "Stop",
        };
        let close = self.current().map_or(0.0, |k| k.close.to_f64());
        let entry = if self.kind == OrderKind::Market {
            close
        } else {
            self.price_text.trim().parse().unwrap_or(close)
        };
        let rr_label = RRS
            .iter()
            .copied()
            .find(|s| (pct(s) - self.reward_risk).abs() < 1e-9);
        let risk_label = RISKS
            .iter()
            .copied()
            .find(|s| (pct(s) - self.risk_pct).abs() < 1e-9);

        // ---- the ticket
        let mut ticket = column![
            row![
                side_button("\u{2197} Long / Buy", true),
                side_button("\u{2198} Short / Sell", false)
            ]
            .spacing(6),
            row![
                label("Order type"),
                pick_list(KINDS, Some(kind_label), Message::OrderKind)
                    .text_size(12)
                    .padding([2, 6])
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        ]
        .spacing(8);
        if self.kind != OrderKind::Market {
            ticket = ticket.push(
                row![
                    label(if self.kind == OrderKind::Limit {
                        "Limit price"
                    } else {
                        "Stop price"
                    }),
                    text_input("order price", &self.price_text)
                        .on_input(Message::PriceInput)
                        .size(12)
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            );
        }
        let (sl_price, tp_price) = match self.distances() {
            Ok((s, t)) => {
                if self.long_side {
                    (entry - s, entry + t)
                } else {
                    (entry + s, entry - t)
                }
            }
            Err(_) => (f64::NAN, f64::NAN),
        };
        let at = |p: f64| {
            if p.is_finite() {
                format!("@ {p:.2}")
            } else {
                String::new()
            }
        };
        ticket = ticket
            .push(
                row![
                    label("Stop loss"),
                    text_input("distance", &self.stop_text)
                        .on_input(Message::SlInput)
                        .size(12)
                        .width(80),
                    text(at(sl_price)).size(12).color(RED)
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .push(
                row![
                    label("Take profit"),
                    text_input("distance", &self.tp_text)
                        .on_input(Message::TpInput)
                        .size(12)
                        .width(80),
                    text(at(tp_price)).size(12).color(GREEN)
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .push(
                row![
                    label("TP = stop x"),
                    pick_list(RRS, rr_label, Message::RewardRisk)
                        .text_size(12)
                        .padding([2, 6]),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .push(
                row![
                    label("Size by"),
                    pick_list(
                        SIZE_MODES,
                        Some(if self.size_in_lots { "Lots" } else { "Risk %" }),
                        Message::SizeMode
                    )
                    .text_size(12)
                    .padding([2, 6]),
                    if self.size_in_lots {
                        Element::from(
                            text_input("lots", &self.lots_text)
                                .on_input(Message::LotsInput)
                                .size(12)
                                .width(70),
                        )
                    } else {
                        Element::from(
                            pick_list(RISKS, risk_label, Message::Risk)
                                .text_size(12)
                                .padding([2, 6]),
                        )
                    },
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            );
        ticket = ticket
            .push(
                row![
                    label("Trailing stop"),
                    pick_list(TRAILS, Some(self.trail_choice), Message::Trail)
                        .text_size(12)
                        .padding([2, 6]),
                    text("behind the best price").size(11).color(DIM),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .push(
                row![
                    label("Partial TP"),
                    pick_list(PARTIALS, Some(self.partial_choice), Message::Partial)
                        .text_size(12)
                        .padding([2, 6]),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .push(
                row![
                    label("Setup tag"),
                    text_input("optional, e.g. sweep", &self.tag_text)
                        .on_input(Message::TagInput)
                        .size(12)
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            );
        // what the order would be
        match self.distances() {
            Ok((s, t)) => {
                let units = self.units_for(s);
                let margin = entry * units / self.leverage();
                ticket = ticket.push(
                    container(
                        column![
                            Self::kv("Size", self.size_text(units), None),
                            Self::kv("Risk (to SL)", format!("-{}", money(units * s)), Some(RED)),
                            Self::kv(
                                "Reward (to TP)",
                                format!("+{}  ({:.2}R)", money(units * t), t / s),
                                Some(GREEN)
                            ),
                            Self::kv(
                                "Margin",
                                format!("{}  (1:{:.0})", money(margin), self.leverage()),
                                Some(if margin > self.balance { RED } else { DIM })
                            ),
                        ]
                        .spacing(3),
                    )
                    .padding([6, 8])
                    .width(Length::Fill)
                    .style(crate::style::inspector_control),
                );
            }
            Err(e) => ticket = ticket.push(text(e).size(11).color(RED)),
        }
        ticket = ticket
            .push(
                button(
                    text(format!(
                        "{} {}",
                        if self.long_side { "Buy" } else { "Sell" },
                        kind_label
                    ))
                    .size(14)
                    .width(Length::Fill)
                    .align_x(Alignment::Center),
                )
                .width(Length::Fill)
                .padding([8, 8])
                .style({
                    let long = self.long_side;
                    move |theme, status| {
                        crate::style::button::tint(
                            theme,
                            status,
                            if long { GREEN } else { RED },
                            true,
                        )
                    }
                })
                .on_press(Message::PlaceOrder),
            )
            .push(
                checkbox(self.auto_be)
                    .label("Auto break-even at +1R")
                    .on_toggle(Message::AutoBreakEven)
                    .text_size(12),
            );

        // the ticket first: its button stays where it is as positions open and close
        let mut col = column![Self::section("NEW ORDER", ticket.into())].spacing(8);
        // ---- what is open and what is waiting, each with its own buttons
        if !self.positions.is_empty() {
            let total = self.open_pnl();
            let mut list = column![
                row![
                    text(format!("Open P/L {}", signed_money(total)))
                        .size(12)
                        .color(pnl_color(total)),
                    iced::widget::space::horizontal(),
                    button(text("All SL to entry").size(11))
                        .padding([3, 8])
                        .style(crate::style::button::soft)
                        .on_press(Message::BreakEven),
                    button(text("Close all").size(11))
                        .padding([3, 8])
                        .style(|t, st| crate::style::button::tint(t, st, RED, false))
                        .on_press(Message::ClosePosition),
                ]
                .spacing(4)
                .align_y(Alignment::Center)
            ]
            .spacing(6);
            for p in &self.positions {
                let open = self.pnl_of(p);
                let r_now = if p.risk > 0.0 { open / p.risk } else { 0.0 };
                list = list.push(
                    container(
                        column![
                            row![
                                text(format!("#{}", p.id)).size(12).color(DIM),
                                Self::chip(
                                    if p.long { "LONG" } else { "SHORT" }.to_owned(),
                                    if p.long { GREEN } else { RED }
                                ),
                                text(self.size_text(p.units)).size(12),
                                iced::widget::space::horizontal(),
                                text(format!("{}  {r_now:+.2}R", signed_money(open)))
                                    .size(12)
                                    .font(crate::style::UI_BOLD)
                                    .color(pnl_color(open)),
                            ]
                            .spacing(6)
                            .align_y(Alignment::Center),
                            text(format!(
                                "Entry {:.2}   SL {:.2}   TP {:.2}   {} bars",
                                p.entry, p.stop, p.target, p.bars
                            ))
                            .size(11)
                            .color(DIM),
                            text(position_extras(p)).size(11).color(DIM),
                            row![
                                iced::widget::space::horizontal(),
                                button(text("Close 50%").size(11))
                                    .padding([2, 8])
                                    .style(crate::style::button::soft)
                                    .on_press(Message::CloseHalf(p.id)),
                                button(text("SL to entry").size(11))
                                    .padding([2, 8])
                                    .style(crate::style::button::soft)
                                    .on_press(Message::BreakEvenOne(p.id)),
                                button(text("Close").size(11))
                                    .padding([2, 8])
                                    .style(|t, st| crate::style::button::tint(t, st, RED, false))
                                    .on_press(Message::CloseOne(p.id)),
                            ]
                            .spacing(4),
                        ]
                        .spacing(3),
                    )
                    .padding([6, 8])
                    .width(Length::Fill)
                    .style(crate::style::inspector_control),
                );
            }
            col = col.push(Self::section(
                if self.positions.len() == 1 {
                    "OPEN POSITION (1)"
                } else {
                    "OPEN POSITIONS"
                },
                list.into(),
            ));
        }
        if !self.pending.is_empty() {
            let mut list = column![
                row![
                    text(format!("{} waiting", self.pending.len())).size(12),
                    iced::widget::space::horizontal(),
                    button(text("Cancel all").size(11))
                        .padding([3, 8])
                        .style(crate::style::button::soft)
                        .on_press(Message::CancelOrder),
                ]
                .align_y(Alignment::Center)
            ]
            .spacing(4);
            let close = self.current().map_or(0.0, |k| k.close.to_f64());
            for o in &self.pending {
                let (sl, tp) = if o.long {
                    (o.price - o.stop_dist, o.price + o.target_dist)
                } else {
                    (o.price + o.stop_dist, o.price - o.target_dist)
                };
                list = list.push(
                    row![
                        column![
                            row![
                                text(format!("#{}", o.id)).size(12).color(DIM),
                                text(format!(
                                    "{} {}",
                                    if o.long { "Buy" } else { "Sell" },
                                    if o.kind == OrderKind::Limit {
                                        "limit"
                                    } else {
                                        "stop"
                                    }
                                ))
                                .size(12)
                                .font(crate::style::UI_BOLD)
                                .color(if o.long {
                                    GREEN
                                } else {
                                    RED
                                }),
                                text(format!("{:.2}", o.price)).size(12),
                                text(format!("({:+.2} away)", o.price - close))
                                    .size(11)
                                    .color(DIM),
                            ]
                            .spacing(6)
                            .align_y(Alignment::Center),
                            text(format!(
                                "SL {sl:.2}   TP {tp:.2}   ~{}",
                                self.size_text(self.units_for(o.stop_dist))
                            ))
                            .size(11)
                            .color(DIM),
                        ]
                        .spacing(1)
                        .width(Length::Fill),
                        button(text("Cancel").size(11))
                            .padding([2, 8])
                            .style(crate::style::button::soft)
                            .on_press(Message::CancelOne(o.id)),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                );
            }
            col = col.push(Self::section("WAITING ORDERS", list.into()));
        }
        col = col.push(
            text(format!(
                "{} \u{00B7} balance {} \u{00B7} 1:{:.0} \u{00B7} {} \u{00B7} spread {}",
                self.account_name,
                money(self.balance),
                self.leverage(),
                if self.mode == Mode::Cfd {
                    "CFD"
                } else {
                    "Futures"
                },
                self.spread
            ))
            .size(11)
            .color(DIM),
        );
        col.into()
    }

    fn account_view(&self) -> Element<'_, Message> {
        let open = self.open_pnl();
        let equity = self.balance + open;
        let net = equity - self.start_balance;
        let ret = if self.start_balance > 0.0 {
            net / self.start_balance * 100.0
        } else {
            0.0
        };
        let used = self.margin_used();
        let mode_label = Some(if self.mode == Mode::Cfd {
            MODES[0]
        } else {
            MODES[1]
        });
        let spread_label = SPREADS
            .iter()
            .copied()
            .find(|s| s.parse::<f64>().ok() == Some(self.spread));
        let pick =
            |name: &'static str, el: Element<'static, Message>| -> Element<'static, Message> {
                row![text(name).size(12).color(DIM).width(Length::Fill), el]
                    .align_y(Alignment::Center)
                    .into()
            };
        let active = Self::section(
            "ACTIVE ACCOUNT",
            column![
                row![
                    text(self.account_name.clone())
                        .size(16)
                        .font(crate::style::UI_BOLD),
                    iced::widget::space::horizontal(),
                    text(format!("{}  ({ret:+.2}%)", signed_money(net)))
                        .size(13)
                        .color(pnl_color(net)),
                ]
                .align_y(Alignment::Center),
                Self::kv("Starting balance", money(self.start_balance), None),
                Self::kv("Balance", money(self.balance), None),
                Self::kv("Equity", money(equity), Some(pnl_color(net))),
                Self::kv("Open P/L", signed_money(open), Some(pnl_color(open))),
                Self::kv("Margin used", money(used), None),
                Self::kv("Free margin", money(equity - used), None),
                Self::kv(
                    "Margin level",
                    if used > 0.0 {
                        format!("{:.0}%", equity / used * 100.0)
                    } else {
                        "-".to_owned()
                    },
                    None
                ),
                Self::kv("Max drawdown", format!("{:.2}%", self.max_drawdown), None),
                Self::kv("Closed trades", self.closed.len().to_string(), None),
            ]
            .spacing(3)
            .into(),
        );
        let settings = Self::section(
            "TRADING CONDITIONS",
            column![
                pick(
                    "Leverage",
                    pick_list(LEVERAGES, leverage_label(self.leverage), Message::Leverage)
                        .text_size(12)
                        .padding([2, 6])
                        .into()
                ),
                pick(
                    "Market",
                    pick_list(MODES, mode_label, Message::Mode)
                        .text_size(12)
                        .padding([2, 6])
                        .into()
                ),
                pick(
                    "Spread (price)",
                    pick_list(SPREADS, spread_label, Message::Spread)
                        .text_size(12)
                        .padding([2, 6])
                        .into()
                ),
                text(format!(
                    "1 lot = {:.0} units. Margin = price x units / leverage; an order the balance cannot carry is refused.",
                    self.contract
                ))
                .size(11)
                .color(DIM),
                row![
                    button(text("Reset account").size(12))
                        .padding([4, 10])
                        .style(crate::style::button::soft)
                        .on_press(Message::ResetAccount),
                    button(text("Delete account").size(12))
                        .padding([4, 10])
                        .style(|t, st| crate::style::button::tint(t, st, RED, false))
                        .on_press(Message::DeleteAccount),
                ]
                .spacing(6),
            ]
            .spacing(6)
            .into(),
        );
        // the other accounts, each a line with Use
        let mut others = column![].spacing(4);
        if self.other_accounts.is_empty() {
            others = others.push(text("No other accounts yet.").size(11).color(DIM));
        }
        for a in &self.other_accounts {
            let ret = if a.start_balance > 0.0 {
                (a.balance / a.start_balance - 1.0) * 100.0
            } else {
                0.0
            };
            others = others.push(
                row![
                    column![
                        text(a.name.clone()).size(12).font(crate::style::UI_BOLD),
                        text(format!(
                            "{}  1:{:.0}  {} trades",
                            money(a.balance),
                            a.leverage,
                            a.closed.len()
                        ))
                        .size(11)
                        .color(DIM),
                    ]
                    .spacing(1)
                    .width(Length::Fill),
                    text(format!("{ret:+.2}%")).size(12).color(pnl_color(ret)),
                    button(text("Use").size(12))
                        .padding([3, 10])
                        .style(crate::style::button::soft)
                        .on_press(Message::AccountPick(a.name.clone())),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            );
        }
        let new_mode = Some(if self.new_mode == Mode::Cfd {
            MODES[0]
        } else {
            MODES[1]
        });
        let create = Self::section(
            "NEW ACCOUNT",
            column![
                text_input("account name", &self.new_account_name)
                    .on_input(Message::NewAccountName)
                    .size(12),
                pick(
                    "Starting balance",
                    text_input("10000", &self.balance_text)
                        .on_input(Message::BalanceInput)
                        .size(12)
                        .width(110)
                        .into()
                ),
                pick(
                    "Leverage",
                    pick_list(
                        LEVERAGES,
                        leverage_label(self.new_leverage),
                        Message::NewLeverage
                    )
                    .text_size(12)
                    .padding([2, 6])
                    .into()
                ),
                pick(
                    "Market",
                    pick_list(MODES, new_mode, Message::NewMode)
                        .text_size(12)
                        .padding([2, 6])
                        .into()
                ),
                button(
                    text("+ Create account")
                        .size(13)
                        .width(Length::Fill)
                        .align_x(Alignment::Center)
                )
                .width(Length::Fill)
                .padding([6, 8])
                .style(|t, st| crate::style::button::tint(t, st, GREEN, true))
                .on_press(Message::AddAccount),
            ]
            .spacing(6)
            .into(),
        );
        column![
            active,
            settings,
            Self::section("OTHER ACCOUNTS", others.into()),
            create
        ]
        .spacing(8)
        .into()
    }

    fn extra_cost(&self, units: f64, entry: f64, exit: f64) -> f64 {
        let nonnegative = |value: &str| {
            value
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite() && *v >= 0.0)
                .unwrap_or(0.0)
        };
        let fee = nonnegative(&self.fee_bps) / 10_000.0;
        let slippage = nonnegative(&self.slippage_price);
        units * (fee * (entry.abs() + exit.abs()) + 2.0 * slippage)
    }

    fn history_view(&self) -> Element<'_, Message> {
        // the exits at a glance
        let count = |why: &str| {
            self.closed
                .iter()
                .filter(|t| {
                    t.reason
                        .split_once(" (OHLC:")
                        .map_or(t.reason.as_str(), |(reason, _)| reason)
                        == why
                })
                .count()
        };
        let net: f64 = self.closed.iter().map(|t| t.pnl).sum();
        let won = self.closed.iter().filter(|t| t.pnl > 0.0).count();
        let trades = self.closed.len();
        let mut col = column![
            row![
                Self::tile("Trades", trades.to_string(), None),
                Self::tile(
                    "Won",
                    if trades > 0 {
                        format!("{:.0}%", won as f64 / trades as f64 * 100.0)
                    } else {
                        "-".to_owned()
                    },
                    None
                ),
                Self::tile("Net", signed_money(net), Some(pnl_color(net))),
            ]
            .spacing(6),
            text(format!(
                "Exits  TP {} \u{00B7} SL {} \u{00B7} BE {} \u{00B7} hand {}    tick {} \u{00B7} unclear {}",
                count("take profit"),
                count("stop loss"),
                count("break-even"),
                count("closed by hand"),
                self.closed.iter().filter(|t| t.recorded_exit).count(),
                self.closed
                    .iter()
                    .filter(|t| t.reason.contains("TP/SL order unknown"))
                    .count(),
            ))
            .size(10)
            .color(DIM),
        ]
        .spacing(6);
        if self.closed.is_empty() {
            col = col.push(
                container(
                    text("No closed trades yet: every trade closed in this account shows here.")
                        .size(12)
                        .color(DIM),
                )
                .padding([14, 10])
                .width(Length::Fill)
                .style(crate::style::inspector_section),
            );
        }
        let tags = trade_tags(&self.closed);
        let mut head = row![
            text("TRADES")
                .size(10)
                .font(crate::style::UI_BOLD)
                .color(DIM),
            iced::widget::space::horizontal(),
        ]
        .spacing(6)
        .align_y(Alignment::Center);
        if !tags.is_empty() {
            let mut options = vec![ALL_TAGS.to_owned()];
            options.extend(tags);
            let chosen = if self.tag_filter.is_empty() {
                ALL_TAGS.to_owned()
            } else {
                self.tag_filter.clone()
            };
            head = head.push(
                pick_list(options, Some(chosen), Message::TagFilter)
                    .text_size(11)
                    .padding([1, 6]),
            );
        }
        if !self.closed.is_empty() {
            col = col.push(head).push(
                text("Click a trade: the chart goes there and it opens up. \u{2715} removes a test trade (its result leaves the balance); on the chart: click its box, then Delete.")
                    .size(10)
                    .color(DIM),
            );
        }
        for (i, t) in self
            .closed
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, t)| self.tag_filter.is_empty() || t.tag == self.tag_filter)
        {
            let selected = self.selected_trade == Some(i);
            let side_c = if t.long { GREEN } else { RED };
            let reason = t
                .reason
                .split_once(" (OHLC:")
                .map_or(t.reason.as_str(), |(reason, _)| reason);
            let (why, why_c) = match reason {
                "take profit" => ("TP".to_owned(), GREEN),
                "stop loss" => ("SL".to_owned(), RED),
                "break-even" => ("BE".to_owned(), DIM),
                "trailing stop" => ("TRAIL".to_owned(), DIM),
                "closed by hand" => ("HAND".to_owned(), DIM),
                other => (other.to_uppercase(), DIM),
            };
            let delete: Element<'_, Message> = if self.confirm_delete == Some(i) {
                row![
                    button(text("Delete").size(11))
                        .padding([1, 7])
                        .style(|t, st| crate::style::button::tint(t, st, RED, true))
                        .on_press(Message::DeleteTrade(i)),
                    button(text("Keep").size(11))
                        .padding([1, 7])
                        .style(crate::style::button::soft)
                        .on_press(Message::SelectTrade(Some(i))),
                ]
                .spacing(3)
                .into()
            } else {
                button(text("\u{2715}").size(10).color(DIM))
                    .padding([1, 5])
                    .style(|theme, status| crate::style::button::transparent(theme, status, false))
                    .on_press(Message::AskDeleteTrade(i))
                    .into()
            };
            let closed_text = if t.recorded_exit {
                chrono::DateTime::from_timestamp_millis(t.closed_at as i64)
                    .map_or_else(String::new, |dt| dt.format("%H:%M:%S").to_string())
            } else {
                time_text(t.closed_at)
                    .rsplit(' ')
                    .next()
                    .unwrap_or_default()
                    .to_owned()
            };
            let mut card = column![
                row![
                    text(format!("#{}", i + 1)).size(11).color(DIM),
                    Self::chip(if t.long { "LONG" } else { "SHORT" }.to_owned(), side_c),
                    text(if t.units > 0.0 {
                        self.size_text(t.units)
                    } else {
                        String::new()
                    })
                    .size(11),
                    Self::chip(why, why_c),
                    iced::widget::space::horizontal(),
                    column![
                        text(signed_money(t.pnl))
                            .size(13)
                            .font(crate::style::UI_BOLD)
                            .color(pnl_color(t.pnl)),
                        text(format!("{:+.2}R", t.r))
                            .size(10)
                            .color(pnl_color(t.pnl)),
                    ]
                    .align_x(Alignment::End),
                    delete,
                ]
                .spacing(6)
                .align_y(Alignment::Center),
                row![
                    text(format!(
                        "{} \u{2192} {}{}",
                        time_text(t.opened_at),
                        closed_text,
                        if t.bars > 0 {
                            format!("  \u{00B7}  {} bars", t.bars)
                        } else {
                            String::new()
                        }
                    ))
                    .size(10)
                    .color(DIM),
                    iced::widget::space::horizontal(),
                    text(if t.tag.is_empty() {
                        String::new()
                    } else {
                        format!("#{}", t.tag)
                    })
                    .size(10)
                    .color(DIM),
                ],
                text(format!(
                    "{:.2} \u{2192} {:.2}    SL {:.2}    TP {:.2}",
                    t.entry, t.exit, t.stop, t.target
                ))
                .size(11)
                .font(crate::style::MONO),
            ]
            .spacing(3);
            if selected {
                let mut details = column![
                    Self::kv_owned(
                        "Exit".to_owned(),
                        if t.recorded_exit {
                            format!("{} \u{00B7} recorded ticks", t.reason)
                        } else if t.reason == "closed by hand" || t.reason.contains("OHLC:") {
                            t.reason.clone()
                        } else {
                            format!("{} \u{00B7} OHLC", t.reason)
                        },
                        Some(why_c)
                    ),
                    Self::kv_owned(
                        "Entry data".to_owned(),
                        t.entry_source.label().to_owned(),
                        None
                    ),
                    Self::kv_owned(
                        "After extra costs".to_owned(),
                        signed_money(t.pnl - self.extra_cost(t.units, t.entry, t.exit)),
                        None
                    ),
                ]
                .spacing(2);
                if t.risk > 0.0 {
                    details = details
                        .push(Self::kv_owned("Risk".to_owned(), money(t.risk), None))
                        .push(Self::kv_owned(
                            "Best / worst".to_owned(),
                            format!(
                                "{:+.2}R / {:+.2}R",
                                t.best_r + 0.0,
                                if t.worst_r.abs() < 0.005 {
                                    0.0
                                } else {
                                    t.worst_r
                                }
                            ),
                            None,
                        ));
                }
                if t.cost > 0.0 {
                    details = details.push(Self::kv_owned(
                        "Spread paid".to_owned(),
                        money(t.cost),
                        None,
                    ));
                }
                if t.partial {
                    details =
                        details.push(text("closed in parts (exit = average)").size(10).color(DIM));
                }
                card = card.push(iced::widget::rule::horizontal(1)).push(details);
            }
            col = col.push(
                iced::widget::mouse_area(
                    container(card)
                        .padding([7, 9])
                        .width(Length::Fill)
                        .style(move |theme| {
                            let mut style = crate::style::inspector_section(theme);
                            if selected {
                                style.border = style
                                    .border
                                    .color(theme.extended_palette().primary.strong.color)
                                    .width(1.5);
                            }
                            style
                        }),
                )
                .on_press(Message::ShowTrade(i))
                .interaction(iced::mouse::Interaction::Pointer),
            );
        }
        col = col.push(Self::section(
            "COST SCENARIO PER SIDE",
            row![
                text_input("Fee (bps)", &self.fee_bps)
                    .on_input(Message::FeeBps)
                    .size(11),
                text_input("Slippage (price)", &self.slippage_price)
                    .on_input(Message::SlippagePrice)
                    .size(11),
            ]
            .spacing(5)
            .into(),
        ));
        // the saved sessions
        let mut sessions = column![].spacing(2);
        let saved = saved_sessions();
        if saved.is_empty() {
            sessions = sessions.push(
                text("Save (bottom bar) keeps this session - account, trades, the bar - to resume later.")
                    .size(11)
                    .color(DIM),
            );
        }
        for name in saved {
            sessions = sessions.push(
                button(text(name.trim_end_matches(".json").to_owned()).size(11))
                    .padding([2, 6])
                    .style(iced::widget::button::text)
                    .on_press(Message::LoadSession(name)),
            );
        }
        col = col.push(Self::section("SAVED SESSIONS", sessions.into()));
        col.into()
    }

    /// This replay's trades against random entries (cached until a trade closes or the
    /// replay moves).
    fn cached_baseline(&self) -> Option<Baseline> {
        let mine = &self.closed[self.first_trade.min(self.closed.len())..];
        let key = (self.closed.len(), self.pos, self.full.len());
        if let Some((k, b)) = *self.baseline_cache.borrow()
            && k == key
        {
            return b;
        }
        let seen = &self.full[..=self.pos.min(self.full.len().saturating_sub(1))];
        let b = baseline(seen, mine);
        *self.baseline_cache.borrow_mut() = Some((key, b));
        b
    }

    fn baseline_view(&self) -> Element<'_, Message> {
        let mine = self.closed.len().saturating_sub(self.first_trade);
        let body: Element<'_, Message> = match self.cached_baseline() {
            None => text(format!(
                "Needs {BASELINE_MIN_TRADES} closed trades in this replay ({mine} so far). Each trade is then compared with {BASELINE_SAMPLES} random entries on the same side with the same stop and target."
            ))
            .size(11)
            .color(DIM)
            .into(),
            Some(b) => {
                let verdict = if b.as_good <= 0.05 {
                    ("Better than random (5% level)", GREEN)
                } else if b.as_good >= 0.5 {
                    ("No better than random", RED)
                } else {
                    ("Not clearly better than random yet", DIM)
                };
                column![
                    Self::kv(
                        "Your trades",
                        format!("{:+.2}R a trade, {:.0}% won", b.yours_r, b.yours_win),
                        Some(pnl_color(b.yours_r))
                    ),
                    Self::kv(
                        "Random entries",
                        format!("{:+.2}R a trade, {:.0}% won", b.random_r, b.random_win),
                        None
                    ),
                    Self::kv(
                        "Random as good",
                        format!(
                            "{:.1}% of {BASELINE_RUNS} runs ({} trades)",
                            b.as_good * 100.0,
                            b.trades
                        ),
                        None
                    ),
                    text(verdict.0).size(12).color(verdict.1),
                    text("Random entries use your side, stop and target only (no trailing or partial), on the bars seen in this replay.")
                        .size(10)
                        .color(DIM),
                ]
                .spacing(3)
                .into()
            }
        };
        Self::section("VS RANDOM ENTRIES (THIS REPLAY)", body)
    }

    /// The trades the group statistics count: the active account's, or every account's.
    fn counted(&self) -> Vec<&ClosedTrade> {
        let others = self
            .other_accounts
            .iter()
            .filter(|_| self.all_accounts)
            .flat_map(|a| &a.closed);
        self.closed.iter().chain(others).collect()
    }

    fn groups_view(&self) -> Element<'_, Message> {
        let trades = self.counted();
        let line = |g: &Group| {
            let chance = g.chance().map_or_else(String::new, |(r, _)| {
                format!("  (random {r:+.2}R)")
            });
            column![
                row![
                    text(g.name.clone()).size(12).width(Length::Fill),
                    text(format!("{:+.2}R a trade", g.mean_r()))
                        .size(12)
                        .color(pnl_color(g.r)),
                ],
                text(format!(
                    "{} trade{}, {:.0}% won, {:+.1}R{chance}{}",
                    g.trades,
                    if g.trades == 1 { "" } else { "s" },
                    g.won as f64 / g.trades.max(1) as f64 * 100.0,
                    g.r,
                    g.verdict().map_or_else(String::new, |v| format!(" \u{00B7} {v}"))
                ))
                .size(10)
                .color(DIM),
            ]
            .spacing(0)
        };
        let block = |title: &'static str, groups: Vec<Group>| {
            let mut col = column![text(title).size(11).color(DIM)].spacing(4);
            for g in &groups {
                col = col.push(line(g));
            }
            col
        };
        let or = |value: &str, none: &str| {
            if value.is_empty() { none } else { value }.to_owned()
        };
        let mut sessions = grouped(&trades, |t| session_of(t.opened_at).to_owned());
        let order = ["Asia 00-07", "London 07-13", "New York 13-21", "Late 21-24"];
        sessions.sort_by_key(|g| order.iter().position(|o| *o == g.name));
        let mut days = grouped(&trades, |t| weekday_of(t.opened_at).to_owned());
        let week = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
        days.sort_by_key(|g| week.iter().position(|o| *o == g.name));
        let mut col = column![].spacing(8);
        if !self.other_accounts.is_empty() {
            col = col.push(
                iced::widget::checkbox(self.all_accounts)
                    .label("Count every account's trades")
                    .text_size(12)
                    .size(14)
                    .on_toggle(Message::AllAccounts),
            );
        }
        // a split with one unnamed part tells nothing
        let named = |groups: &[Group], none: &str| groups.iter().any(|g| g.name != none);
        let by_order = grouped(&trades, |t| or(&t.order, "(not noted)"));
        let by_market = grouped(&trades, |t| or(&t.market, "(not noted)"));
        let by_tag = grouped(&trades, |t| or(&t.tag, "(no tag)"));
        col = col
            .push(block("By session (UTC, when opened)", sessions))
            .push(block("By weekday", days))
            .push(block(
                "By side",
                grouped(&trades, |t| if t.long { "Long" } else { "Short" }.to_owned()),
            ));
        if named(&by_order, "(not noted)") {
            col = col.push(block("By order", by_order));
        }
        if named(&by_market, "(not noted)") {
            col = col.push(block("By chart", by_market));
        }
        if named(&by_tag, "(no tag)") {
            col = col.push(block("By setup tag", by_tag));
        }
        col = col.push(
            text(format!(
                "Random = random entries with each trade's side, stop and target, on the bars that replay had shown. Under {GROUP_MIN_TRADES} trades a group says little; with many groups one can look good by luck."
            ))
            .size(10)
            .color(DIM),
        );
        Self::section("WHEN AND WHAT WORKS", col.into())
    }

    /// Every replay with trades, the newest first.
    fn runs_view(&self) -> Element<'_, Message> {
        const SHOWN: usize = 12;
        let trades = self.counted();
        let mut runs = grouped(&trades, |t| t.run.to_string());
        runs.retain(|g| g.name != "0");
        runs.sort_by_key(|g| std::cmp::Reverse(g.name.parse::<u64>().unwrap_or(0)));
        let mut col = column![].spacing(5);
        if runs.is_empty() {
            col = col.push(
                text("Each replay you trade in gets a line here from now on.")
                    .size(11)
                    .color(DIM),
            );
        }
        for g in runs.iter().take(SHOWN) {
            let run = g.name.parse::<u64>().unwrap_or(0);
            let started = chrono::DateTime::from_timestamp_millis(run as i64)
                .map(|t| {
                    t.with_timezone(&chrono::Local)
                        .format("%d %b %H:%M")
                        .to_string()
                })
                .unwrap_or_default();
            let now = if run == self.run { " (now)" } else { "" };
            col = col.push(
                column![
                    row![
                        text(format!("{started}{now}")).size(12).width(Length::Fill),
                        text(format!("{:+.1}R", g.r)).size(12).color(pnl_color(g.r)),
                    ],
                    text(format!(
                        "{} \u{00B7} {} trade{}, {:.0}% won{}",
                        g.market,
                        g.trades,
                        if g.trades == 1 { "" } else { "s" },
                        g.won as f64 / g.trades.max(1) as f64 * 100.0,
                        g.chance().map_or_else(String::new, |(r, _)| format!(
                            ", random {:+.1}R",
                            r * g.trades as f64
                        ))
                    ))
                    .size(10)
                    .color(DIM),
                ]
                .spacing(0),
            );
        }
        if runs.len() > SHOWN {
            col = col.push(
                text(format!("and {} older", runs.len() - SHOWN))
                    .size(10)
                    .color(DIM),
            );
        }
        Self::section("YOUR REPLAYS", col.into())
    }

    fn stats_view(&self) -> Element<'_, Message> {
        // Test hook: only the lower part of the panel, for captures without scrolling
        if std::env::var_os("VAYNEX_DEBUG_REPLAY_GROUPS").is_some() {
            return column![self.baseline_view(), self.runs_view(), self.groups_view()]
                .spacing(8)
                .into();
        }
        let s = Stats::of(&self.closed, self.start_balance);
        let ret = if self.start_balance > 0.0 {
            s.net / self.start_balance * 100.0
        } else {
            0.0
        };
        let side = |(n, w): (usize, usize)| {
            if n == 0 {
                "-".to_owned()
            } else {
                format!("{n} trades, {:.0}% won", w as f64 / n as f64 * 100.0)
            }
        };
        let avg = |v: f64, n: usize| if n > 0 { v / n as f64 } else { 0.0 };
        let largest_win = self.closed.iter().map(|t| t.pnl).fold(0.0, f64::max);
        let largest_loss = self.closed.iter().map(|t| t.pnl).fold(0.0, f64::min);
        let with_bars: Vec<&ClosedTrade> = self.closed.iter().filter(|t| t.bars > 0).collect();
        let avg_bars = avg(
            with_bars.iter().map(|t| t.bars as f64).sum(),
            with_bars.len(),
        );
        let with_r: Vec<&ClosedTrade> = self.closed.iter().filter(|t| t.risk > 0.0).collect();
        let avg_best = avg(with_r.iter().map(|t| t.best_r).sum(), with_r.len());
        let avg_worst = avg(with_r.iter().map(|t| t.worst_r).sum(), with_r.len());
        let tp_rate = if s.trades > 0 {
            self.closed
                .iter()
                .filter(|t| t.reason == "take profit")
                .count() as f64
                / s.trades as f64
                * 100.0
        } else {
            0.0
        };
        column![
            row![
                Self::tile("Net", signed_money(s.net), Some(pnl_color(s.net))),
                Self::tile(
                    "Win rate",
                    if s.trades > 0 {
                        format!("{:.0}%", s.win_rate())
                    } else {
                        "-".to_owned()
                    },
                    None
                ),
                Self::tile(
                    "Profit factor",
                    s.profit_factor()
                        .map_or_else(|| "-".to_owned(), |pf| format!("{pf:.2}")),
                    None
                ),
            ]
            .spacing(6),
            Self::section(
                "EQUITY",
                column![
                    canvas(EquityCurve(s.equity.clone()))
                        .width(Length::Fill)
                        .height(100),
                    Self::kv(
                        "Net profit",
                        format!("{}  ({ret:+.2}%)", signed_money(s.net)),
                        Some(pnl_color(s.net))
                    ),
                    Self::kv("Max drawdown", format!("{:.2}%", s.max_drawdown_pct), None),
                ]
                .spacing(4)
                .into()
            ),
            Self::section(
                "RESULTS",
                column![
                    Self::kv("Trades", s.trades.to_string(), None),
                    Self::kv(
                        "Win rate",
                        format!("{:.1}%  ({}W / {}L)", s.win_rate(), s.wins, s.losses),
                        None
                    ),
                    Self::kv("Took profit", format!("{tp_rate:.1}% of trades"), None),
                    Self::kv(
                        "Profit factor",
                        s.profit_factor()
                            .map_or_else(|| "-".to_owned(), |pf| format!("{pf:.2}")),
                        None
                    ),
                    Self::kv(
                        "Gross profit",
                        format!("+{}", money(s.gross_profit)),
                        Some(GREEN)
                    ),
                    Self::kv("Gross loss", format!("-{}", money(s.gross_loss)), Some(RED)),
                    Self::kv(
                        "Average win / loss",
                        format!(
                            "+{} / -{}",
                            money(avg(s.gross_profit, s.wins)),
                            money(avg(s.gross_loss, s.losses))
                        ),
                        None
                    ),
                    Self::kv(
                        "Largest win / loss",
                        format!("{} / {}", signed_money(largest_win), money(largest_loss)),
                        None
                    ),
                ]
                .spacing(3)
                .into()
            ),
            Self::section(
                "IN R (MULTIPLES OF THE RISK)",
                column![
                    Self::kv(
                        "Expectancy",
                        format!("{:+.2}R a trade", s.expectancy_r()),
                        None
                    ),
                    Self::kv("Total", format!("{:+.2}R", s.total_r), None),
                    Self::kv(
                        "Best / worst trade",
                        format!("{:+.2}R / {:+.2}R", s.best_r, s.worst_r),
                        None
                    ),
                    Self::kv(
                        "Went for / against you",
                        format!("{avg_best:+.2}R / {avg_worst:+.2}R on average"),
                        None
                    ),
                    text(self.breakdown()).size(11).color(DIM),
                ]
                .spacing(3)
                .into()
            ),
            self.baseline_view(),
            self.runs_view(),
            self.groups_view(),
            Self::section(
                "HABITS",
                column![
                    Self::kv("Longs", side(s.longs), None),
                    Self::kv("Shorts", side(s.shorts), None),
                    Self::kv(
                        "Win / loss streak",
                        format!("{} / {}", s.max_win_streak, s.max_loss_streak),
                        None
                    ),
                    Self::kv(
                        "Average hold",
                        if with_bars.is_empty() {
                            "-".to_owned()
                        } else {
                            format!("{avg_bars:.1} bars")
                        },
                        None
                    ),
                ]
                .spacing(3)
                .into()
            ),
        ]
        .spacing(8)
        .into()
    }
}

const ALL_TAGS: &str = "All tags";

/// Every tag the trades carry, sorted.
fn trade_tags(closed: &[ClosedTrade]) -> Vec<String> {
    let mut tags: Vec<String> = closed
        .iter()
        .filter(|t| !t.tag.is_empty())
        .map(|t| t.tag.clone())
        .collect();
    tags.sort();
    tags.dedup();
    tags
}

/// The trading session a trade opened in (UTC hours, gold / FX convention).
fn session_of(ms: u64) -> &'static str {
    match (ms / 3_600_000) % 24 {
        0..=6 => "Asia 00-07",
        7..=12 => "London 07-13",
        13..=20 => "New York 13-21",
        _ => "Late 21-24",
    }
}

fn weekday_of(ms: u64) -> &'static str {
    // 1970-01-01 was a Thursday
    ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"][((ms / 86_400_000) % 7) as usize]
}

/// Trades that share something, and what random entries made of them.
#[derive(Debug, Clone, Default, PartialEq)]
struct Group {
    name: String,
    trades: usize,
    won: usize,
    r: f64,
    /// The chart of its first trade.
    market: String,
    /// Trades with a `chance`: how many, their R, the random entries' mean R and variance.
    known: usize,
    known_r: f64,
    chance_r: f64,
    chance_var: f64,
}

/// Fewer trades than this get no verdict.
const GROUP_MIN_TRADES: usize = 20;

impl Group {
    fn mean_r(&self) -> f64 {
        self.r / self.trades.max(1) as f64
    }

    /// Random entries' mean R a trade, and how many standard deviations the trades are above
    /// it. Only when every trade of the group has one.
    fn chance(&self) -> Option<(f64, f64)> {
        (self.known > 0 && self.known == self.trades).then(|| {
            let z = if self.chance_var > 0.0 {
                (self.known_r - self.chance_r) / self.chance_var.sqrt()
            } else {
                0.0
            };
            (self.chance_r / self.known as f64, z)
        })
    }

    fn verdict(&self) -> Option<&'static str> {
        if self.trades < GROUP_MIN_TRADES {
            return Some("too few to tell");
        }
        let (_, z) = self.chance()?;
        Some(if z >= 2.0 {
            "better than random"
        } else if z <= -2.0 {
            "worse than random"
        } else {
            "like random"
        })
    }
}

/// Trades grouped by `key`, in the order the groups first appear.
fn grouped(closed: &[&ClosedTrade], key: impl Fn(&ClosedTrade) -> String) -> Vec<Group> {
    let mut groups: Vec<Group> = Vec::new();
    for t in closed.iter().filter(|t| t.opened_at > 0) {
        let name = key(t);
        let at = groups.iter().position(|g| g.name == name).unwrap_or_else(|| {
            groups.push(Group {
                name,
                market: t.market.clone(),
                ..Default::default()
            });
            groups.len() - 1
        });
        let g = &mut groups[at];
        g.trades += 1;
        g.won += usize::from(t.pnl > 0.0);
        g.r += t.r;
        if let Some(chance) = t.chance {
            g.known += 1;
            g.known_r += t.r;
            g.chance_r += chance.r;
            g.chance_var += chance.sd * chance.sd;
        }
    }
    groups
}

/// Random entries on `bars` with one trade's side, stop and target.
fn chance_of(bars: &[Kline], long: bool, stop: f64, target: f64, seed: u64) -> Option<Chance> {
    if bars.len() < 30 || stop <= 0.0 {
        return None;
    }
    let mut seed = seed ^ 0x9E37_79B9_7F4A_7C15;
    if seed == 0 {
        seed = 1;
    }
    let last = bars.len() - 1;
    let results: Vec<f64> = (0..BASELINE_SAMPLES)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let at = (seed % last as u64) as usize;
            random_trade(bars, at, long, stop, target.max(f64::MIN_POSITIVE))
        })
        .collect();
    let n = results.len() as f64;
    let r = results.iter().sum::<f64>() / n;
    let var = results.iter().map(|x| (x - r) * (x - r)).sum::<f64>() / n;
    Some(Chance {
        r,
        sd: var.sqrt(),
        win: results.iter().filter(|x| **x > 0.0).count() as f64 / n * 100.0,
    })
}

/// How this replay's trades compare with random entries that use the same side, stop and
/// target, on the bars seen so far.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Baseline {
    pub trades: usize,
    pub yours_r: f64,
    pub yours_win: f64,
    pub random_r: f64,
    pub random_win: f64,
    /// Share of 1000 random runs (one random entry per trade) that did as well or better.
    pub as_good: f64,
}

const BASELINE_SAMPLES: usize = 200;
const BASELINE_RUNS: usize = 1000;
pub(super) const BASELINE_MIN_TRADES: usize = 5;

/// One random-entry trade: in at bar `i`'s close, out at the stop (first when one bar
/// reaches both) or the target, else at the last bar's close. Its result in R.
fn random_trade(bars: &[Kline], i: usize, long: bool, stop: f64, target: f64) -> f64 {
    let entry = bars[i].close.to_f64();
    let dir = if long { 1.0 } else { -1.0 };
    for k in &bars[i + 1..] {
        let (high, low) = (k.high.to_f64(), k.low.to_f64());
        let (worst, best) = if long {
            (entry - low, high - entry)
        } else {
            (high - entry, entry - low)
        };
        if worst >= stop {
            return -1.0;
        }
        if best >= target {
            return target / stop;
        }
    }
    (bars[bars.len() - 1].close.to_f64() - entry) * dir / stop
}

pub(super) fn baseline(bars: &[Kline], trades: &[ClosedTrade]) -> Option<Baseline> {
    let trades: Vec<&ClosedTrade> = trades
        .iter()
        .filter(|t| t.risk > 0.0 && (t.entry - t.stop).abs() > 0.0)
        .collect();
    if trades.len() < BASELINE_MIN_TRADES || bars.len() < 30 {
        return None;
    }
    let mut seed: u64 = 0x9E37_79B9_7F4A_7C15 ^ (trades.len() as u64).wrapping_mul(0x2545_F491);
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let last = bars.len() - 1;
    let samples: Vec<Vec<f64>> = trades
        .iter()
        .map(|t| {
            let stop = (t.entry - t.stop).abs();
            let target = (t.target - t.entry).abs().max(f64::MIN_POSITIVE);
            (0..BASELINE_SAMPLES)
                .map(|_| {
                    let i = (next() % last as u64) as usize;
                    random_trade(bars, i, t.long, stop, target)
                })
                .collect()
        })
        .collect();
    let all: Vec<f64> = samples.iter().flatten().copied().collect();
    let random_r = all.iter().sum::<f64>() / all.len() as f64;
    let random_win = all.iter().filter(|r| **r > 0.0).count() as f64 / all.len() as f64 * 100.0;
    let yours_total: f64 = trades.iter().map(|t| t.r).sum();
    let as_good = (0..BASELINE_RUNS)
        .filter(|_| {
            let total: f64 = samples
                .iter()
                .map(|s| s[(next() % s.len() as u64) as usize])
                .sum();
            total >= yours_total - 1e-9
        })
        .count() as f64
        / BASELINE_RUNS as f64;
    Some(Baseline {
        trades: trades.len(),
        yours_r: yours_total / trades.len() as f64,
        yours_win: trades.iter().filter(|t| t.pnl > 0.0).count() as f64 / trades.len() as f64
            * 100.0,
        random_r,
        random_win,
        as_good,
    })
}

/// The account's balance after each trade, as a line.
pub(super) struct EquityCurve(pub(super) Vec<f64>);

impl<M> canvas::Program<M> for EquityCurve {
    type State = ();

    fn draw(
        &self,
        _state: &(),
        renderer: &iced::Renderer,
        theme: &iced::Theme,
        bounds: iced::Rectangle,
        _cursor: iced::mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        let palette = theme.extended_palette();
        frame.fill_rectangle(
            iced::Point::ORIGIN,
            bounds.size(),
            palette.background.weak.color.scale_alpha(0.4),
        );
        let values = &self.0;
        if values.len() >= 2 {
            let (lo, hi) = values
                .iter()
                .fold((f64::MAX, f64::MIN), |(lo, hi), v| (lo.min(*v), hi.max(*v)));
            let span = (hi - lo).max(1e-9);
            let (w, h) = (bounds.width, bounds.height);
            let point = |i: usize, v: f64| {
                iced::Point::new(
                    i as f32 / (values.len() - 1) as f32 * (w - 8.0) + 4.0,
                    h - 6.0 - ((v - lo) / span) as f32 * (h - 12.0),
                )
            };
            let start = values[0];
            let y0 = point(0, start).y;
            frame.stroke(
                &canvas::Path::line(iced::Point::new(0.0, y0), iced::Point::new(w, y0)),
                canvas::Stroke::default()
                    .with_color(palette.background.strong.color)
                    .with_width(1.0),
            );
            let mut path = canvas::path::Builder::new();
            for (i, v) in values.iter().enumerate() {
                if i == 0 {
                    path.move_to(point(i, *v))
                } else {
                    path.line_to(point(i, *v))
                }
            }
            let up = values.last().copied().unwrap_or(start) >= start;
            frame.stroke(
                &path.build(),
                canvas::Stroke::default()
                    .with_color(if up {
                        iced::Color::from_rgb8(40, 200, 120)
                    } else {
                        iced::Color::from_rgb8(240, 80, 80)
                    })
                    .with_width(2.0),
            );
        } else {
            frame.fill_text(canvas::Text {
                content: "Equity curve: the balance after each trade".to_owned(),
                position: iced::Point::new(8.0, bounds.height / 2.0),
                color: palette.background.strong.text,
                size: 11.0.into(),
                align_y: iced::Alignment::Center.into(),
                ..Default::default()
            });
        }
        vec![frame.into_geometry()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar(t: u64, o: f64, h: f64, l: f64, c: f64) -> Kline {
        Kline::new(
            t,
            o,
            h,
            l,
            c,
            exchange::Volume::TotalOnly(exchange::unit::Qty::from_f64(1.0)),
            exchange::unit::MinTicksize::from(0.01_f32),
        )
    }

    const MIN5: u64 = 300_000;
    const HOUR: u64 = 3_600_000;

    /// Five-minute bars from 09:00 to 12:00, the price rising 1 a bar.
    fn five_minute_bars() -> Vec<Kline> {
        (0..36)
            .map(|i| {
                let p = 100.0 + i as f64;
                bar(9 * HOUR + i * MIN5, p, p + 0.5, p - 0.5, p + 0.25)
            })
            .collect()
    }

    fn hourly(fine: &[Kline]) -> Vec<Kline> {
        fine.chunks(12)
            .map(|c| merged(c, c[0].time).unwrap())
            .collect()
    }

    #[test]
    fn raising_the_time_frame_mid_bar_shows_only_what_traded_before_the_clock() {
        let fine = five_minute_bars();
        let hours = hourly(&fine);
        // the replay stood on the 10:30 five-minute bar: the clock is 10:35
        let clock = 10 * HOUR + 35 * 60_000;
        let place = place_at_clock(
            &hours,
            clock,
            false,
            |t| t / HOUR * HOUR + HOUR,
            Some(&fine),
            |t| t + MIN5,
        );
        let ClockPlace::At(1, Some(forming)) = place else {
            panic!("{place:?}");
        };
        assert_eq!(forming.shown.time.as_u64(), 10 * HOUR);
        assert_eq!(forming.shown.open.to_f64(), 112.0);
        // seven bars known (10:00 .. 10:30): the high is the 10:30 bar's, nothing later
        assert_eq!(forming.shown.high.to_f64(), 118.5);
        assert_eq!(forming.shown.close.to_f64(), 118.25);
        let rest = forming.rest.unwrap();
        assert!(forming.rest_exact);
        assert_eq!(rest.time.as_u64(), clock);
        assert_eq!((rest.open.to_f64(), rest.low.to_f64()), (119.0, 118.5));
        assert_eq!(rest.high.to_f64(), hours[1].high.to_f64());
    }

    #[test]
    fn a_whole_bar_at_the_clock_needs_no_forming_bar() {
        let fine = five_minute_bars();
        let hours = hourly(&fine);
        let end = |t: u64| t / HOUR * HOUR + HOUR;
        // lowering the time frame from the 10:00 hour bar: the clock is 11:00
        assert_eq!(
            place_at_clock(&fine, 11 * HOUR, false, |t| t + MIN5, None, |t| t),
            ClockPlace::At(23, None)
        );
        assert_eq!(
            place_at_clock(&hours, 11 * HOUR, false, end, Some(&fine), |t| t + MIN5),
            ClockPlace::At(1, None)
        );
        // candles that stop before the clock are not used (a stale cache)
        assert_eq!(
            place_at_clock(&hours[..1], 11 * HOUR, false, end, Some(&fine), |t| t
                + MIN5),
            ClockPlace::NotLoaded
        );
    }

    #[test]
    fn a_hole_in_the_cached_candles_across_the_clock_loads_them() {
        let fine = five_minute_bars();
        // the cache misses 10:30 .. 10:55; the clock is 10:45
        let holed: Vec<Kline> = fine
            .iter()
            .cloned()
            .filter(|k| !(10 * HOUR + 30 * 60_000..11 * HOUR).contains(&k.time.as_u64()))
            .collect();
        let clock = 10 * HOUR + 45 * 60_000;
        assert_eq!(
            place_at_clock(&holed, clock, false, |t| t + MIN5, None, |t| t),
            ClockPlace::NotLoaded
        );
        // the exchange has no candles there either: the market was closed
        assert_eq!(
            place_at_clock(&holed, clock, true, |t| t + MIN5, None, |t| t),
            ClockPlace::At(17, None)
        );
    }

    #[test]
    fn without_finer_bars_the_replay_stays_on_the_last_whole_bar() {
        let fine = five_minute_bars();
        let hours = hourly(&fine);
        let clock = 10 * HOUR + 35 * 60_000;
        assert_eq!(
            place_at_clock(
                &hours,
                clock,
                false,
                |t| t / HOUR * HOUR + HOUR,
                None,
                |t| t
            ),
            ClockPlace::MovedBack(0)
        );
    }

    #[test]
    fn finishing_a_forming_bar_runs_only_its_rest_through_the_orders() {
        let fine = five_minute_bars();
        let hours = hourly(&fine);
        let clock = 10 * HOUR + 35 * 60_000;
        let ClockPlace::At(pos, Some(forming)) = place_at_clock(
            &hours,
            clock,
            false,
            |t| t / HOUR * HOUR + HOUR,
            Some(&fine),
            |t| t + MIN5,
        ) else {
            panic!()
        };
        let mut r = Replay::new(fine.clone(), 18, 1.0);
        r.full_tf = Some(Timeframe::M5);
        r.rebase(Timeframe::H1, hours.clone(), pos, Some(forming));
        // the chart shows the 09:00 hour and the 10:00 hour as known at 10:35
        let shown = r.shown_bars();
        assert_eq!(shown.len(), 2);
        assert_eq!(shown[1].high.to_f64(), 118.5);
        assert_eq!(r.current().unwrap().close.to_f64(), 118.25);
        // a buy limit at 112 was hit before the clock (10:00 low 111.5), not after it: it must
        // not fill on the rest of the bar
        r.update(&Message::Side(true));
        r.update(&Message::OrderKind("Limit"));
        r.update(&Message::PriceInput("112".into()));
        r.update(&Message::SlInput("2".into()));
        r.update(&Message::TpInput("50".into()));
        r.update(&Message::PlaceOrder);
        assert_eq!(r.pending.len(), 1);
        r.forming = None;
        let whole = r.full[pos];
        r.full[pos] = forming.rest.unwrap();
        r.on_bar();
        r.full[pos] = whole;
        assert_eq!((r.pending.len(), r.positions.len()), (1, 0));
    }

    fn closed(long: bool, pnl: f64, r: f64, at: u64) -> ClosedTrade {
        ClosedTrade {
            long,
            pnl,
            r,
            closed_at: at,
            opened_at: at,
            entry: 0.0,
            exit: 0.0,
            stop: 0.0,
            target: 0.0,
            reason: String::new(),
            ..Default::default()
        }
    }

    #[test]
    fn several_orders_wait_fill_and_close_on_their_own() {
        let full = vec![
            bar(0, 100.0, 101.0, 99.0, 100.0),
            bar(1, 100.0, 100.5, 97.5, 98.0),
            bar(2, 98.0, 103.5, 97.8, 103.0),
        ];
        let mut r = Replay::new(full, 0, 100.0);
        r.stop_text = "1".to_owned();
        r.update(&Message::RewardRisk("2R"));
        // a buy limit at 98, a buy stop at 103, a sell limit at 104: three waiting
        for (kind, long, price) in [
            ("Limit", true, "98"),
            ("Stop", true, "103"),
            ("Limit", false, "104"),
        ] {
            r.update(&Message::Side(long));
            r.update(&Message::OrderKind(kind));
            r.update(&Message::PriceInput(price.to_owned()));
            r.update(&Message::PlaceOrder);
        }
        assert_eq!(r.pending.len(), 3);
        // one cancelled by its number
        let sell = r.pending[2].id;
        r.update(&Message::CancelOne(sell));
        assert_eq!(r.pending.len(), 2);
        r.pos = 1;
        r.on_bar(); // the limit at 98 fills
        assert_eq!((r.positions.len(), r.pending.len()), (1, 1));
        r.pos = 2;
        r.on_bar(); // the stop at 103 fills; the first long reaches its target 100
        assert_eq!(r.closed.len(), 1);
        assert_eq!(r.closed[0].reason, "take profit");
        assert_eq!((r.positions.len(), r.pending.len()), (1, 0));
        r.update(&Message::ClosePosition);
        assert!(r.positions.is_empty());
        assert_eq!(r.closed.len(), 2);
    }

    #[test]
    fn replay_cost_scenario_applies_both_sides_without_debiting_the_account() {
        let mut replay = Replay::new(vec![bar(0, 100.0, 101.0, 99.0, 100.0)], 0, 100.0);
        let balance = replay.balance;
        replay.update(&Message::FeeBps("10".to_owned()));
        replay.update(&Message::SlippagePrice("0.25".to_owned()));
        assert!((replay.extra_cost(2.0, 100.0, 110.0) - 1.42).abs() < 1e-9);
        assert_eq!(replay.balance, balance);
    }

    #[test]
    fn money_has_thousands_separators() {
        assert_eq!(money(10_310.5), "10,310.50");
        assert_eq!(money(-1_234_567.891), "-1,234,567.89");
        assert_eq!(signed_money(147.46), "+147.46");
        assert_eq!(money(0.0), "0.00");
    }

    #[test]
    fn leverage_limits_the_size_and_the_trade_keeps_its_details() {
        let full = vec![
            bar(0, 100.0, 101.0, 99.0, 100.0),
            bar(1, 100.0, 101.5, 98.5, 101.0),
            bar(2, 101.0, 104.5, 100.5, 104.0),
        ];
        let mut r = Replay::new(full, 0, 100.0);
        // 10 lots of 100 units at 100 = 100 000 of exposure: 1:1 needs 100 000 of margin
        r.size_in_lots = true;
        r.lots_text = "10".to_owned();
        r.stop_text = "2".to_owned();
        r.update(&Message::RewardRisk("2R"));
        r.update(&Message::Leverage("1:1"));
        r.update(&Message::Buy);
        assert!(
            r.positions.first().cloned().is_none(),
            "1:1 cannot carry 100 000 on 10 000"
        );
        r.update(&Message::Leverage("1:100"));
        r.update(&Message::Buy); // entry 100, stop 98, target 104, 1000 units
        assert!(r.positions.first().cloned().is_some());
        r.pos = 1;
        r.on_bar(); // went 1.0 its way and 1.5 against
        r.pos = 2;
        r.on_bar(); // target
        let t = &r.closed[0];
        assert_eq!(t.reason, "take profit");
        assert!((t.units - 1000.0).abs() < 1e-9);
        assert!((t.risk - 2000.0).abs() < 1e-9);
        assert_eq!(t.bars, 2);
        assert!((t.worst_r + 0.75).abs() < 1e-9, "{}", t.worst_r);
        assert!((t.best_r - 2.0).abs() < 1e-9, "{}", t.best_r);
    }

    #[test]
    fn replay_session_round_trips_live_positions_and_pending_orders() {
        let full = vec![bar(0, 100.0, 101.0, 99.0, 100.0)];
        let mut replay = Replay::new(full.clone(), 0, 1.0);
        replay.update(&Message::Buy);
        replay.pending.push(Pending {
            id: 2,
            long: false,
            kind: OrderKind::Limit,
            price: 103.0,
            stop_dist: 4.0,
            target_dist: 8.0,
            exits: Exits::default(),
        });
        replay.next_id = 3;
        let snapshot = serde_json::to_vec(&replay.session_snapshot()).unwrap();
        let mut restored = Replay::new(full, 0, 1.0);
        restored.restore_session(serde_json::from_slice(&snapshot).unwrap());
        assert_eq!(restored.positions.len(), 1);
        assert_eq!(restored.positions[0].stop, replay.positions[0].stop);
        assert_eq!(restored.positions[0].target, replay.positions[0].target);
        assert_eq!(restored.pending[0].price, 103.0);
        assert_eq!(restored.take_id(), 3);
    }

    #[test]
    fn same_bar_stop_and_target_reports_unknown_order() {
        let full = vec![
            bar(0, 100.0, 101.0, 99.0, 100.0),
            bar(1, 100.0, 105.0, 97.0, 101.0),
        ];
        let mut replay = Replay::new(full, 0, 100.0);
        replay.stop_text = "2".to_owned();
        replay.update(&Message::RewardRisk("2R"));
        replay.update(&Message::Buy);
        replay.pos = 1;
        replay.on_bar();
        assert_eq!(replay.closed[0].exit, 98.0);
        assert!(!replay.closed[0].recorded_exit);
        assert!(replay.closed[0].reason.contains("order unknown"));
        assert!(replay.note.contains("SL first"));
    }

    #[test]
    fn a_long_hits_its_target_and_a_short_its_stop() {
        let full = vec![
            bar(0, 100.0, 101.0, 99.0, 100.0),
            bar(1, 100.0, 104.5, 99.5, 104.0),
            bar(2, 104.0, 106.0, 103.0, 105.0),
        ];
        let mut r = Replay::new(full, 0, 100.0);
        r.stop_text = "2".to_owned();
        r.update(&Message::RewardRisk("2R")); // TP distance 4
        r.update(&Message::Buy); // entry 100, stop 98, target 104, risk 100
        r.pos = 1;
        r.on_bar();
        assert_eq!(r.closed.len(), 1);
        assert!((r.closed[0].r - 2.0).abs() < 1e-9);
        assert_eq!(r.closed[0].reason, "take profit");
        assert!((r.balance - 10_200.0).abs() < 1e-6);
        r.update(&Message::Sell); // entry 104, stop 106
        r.pos = 2;
        r.on_bar();
        assert!((r.closed[1].r + 1.0).abs() < 1e-9);
    }

    #[test]
    fn one_click_shows_the_trade_first_and_a_dragged_target_turns_it_round() {
        let full = vec![
            bar(0, 100.0, 101.0, 99.0, 100.0),
            bar(1, 100.0, 101.0, 99.0, 100.0),
        ];
        let mut r = Replay::new(full, 0, 100.0);
        r.stop_text = "2".to_owned();
        r.tp_text = "4".to_owned();
        r.update(&Message::QuickTrade(true));
        assert!(r.positions.is_empty(), "the first click only shows it");
        let id = crate::widget::chart::kline::sync::REPLAY_DRAFT_ID;
        let draft = r
            .marks("X")
            .trades
            .into_iter()
            .find(|t| t.id == id)
            .unwrap();
        assert!(
            draft.long && (draft.stop - 98.0).abs() < 1e-9 && (draft.target - 104.0).abs() < 1e-9
        );
        // the take profit dragged below the entry: a sell, the stop keeps its distance above
        r.update(&Message::MoveLevel {
            id,
            stop: false,
            price: 95.0,
        });
        let draft = r
            .marks("X")
            .trades
            .into_iter()
            .find(|t| t.id == id)
            .unwrap();
        assert!(
            !draft.long && (draft.target - 95.0).abs() < 1e-9 && (draft.stop - 102.0).abs() < 1e-9
        );
        r.update(&Message::QuickConfirm);
        assert_eq!(r.positions.len(), 1);
        assert!(!r.positions[0].long);
        assert!((r.positions[0].target - 95.0).abs() < 1e-9);
    }

    #[test]
    fn a_deleted_test_trade_gives_its_result_back() {
        let full = vec![
            bar(0, 100.0, 101.0, 99.0, 100.0),
            bar(1, 100.0, 105.0, 99.5, 104.0),
        ];
        let mut r = Replay::new(full, 0, 100.0);
        let before = r.balance;
        r.stop_text = "2".to_owned();
        r.update(&Message::RewardRisk("2R"));
        r.update(&Message::Buy);
        r.pos = 1;
        r.on_bar();
        assert_eq!(r.closed.len(), 1);
        assert!(r.balance > before);
        r.update(&Message::AskDeleteTrade(0));
        assert_eq!(r.closed.len(), 1, "the first press only asks");
        r.update(&Message::DeleteTrade(0));
        assert!(r.closed.is_empty());
        assert!((r.balance - before).abs() < 1e-6);
    }

    #[test]
    fn a_trailing_stop_follows_the_best_price_from_the_next_bar() {
        let full = vec![
            bar(0, 100.0, 101.0, 99.0, 100.0),
            bar(1, 100.0, 105.0, 99.5, 104.0),
            bar(2, 104.0, 104.5, 102.0, 103.0),
            bar(3, 103.0, 103.5, 100.0, 101.0),
        ];
        let mut r = Replay::new(full, 0, 100.0);
        r.stop_text = "2".to_owned();
        r.tp_text = "20".to_owned();
        r.update(&Message::Trail("1R"));
        r.update(&Message::Buy); // entry 100, stop 98, 1R = 2
        r.pos = 1;
        r.on_bar(); // high 105: the stop trails to 103 for the next bar
        assert!((r.positions[0].stop - 103.0).abs() < 1e-9);
        r.pos = 2;
        r.on_bar(); // low 102 takes the trailed stop
        assert_eq!(r.closed.len(), 1);
        assert_eq!(r.closed[0].reason, "trailing stop");
        assert!((r.closed[0].r - 1.5).abs() < 1e-9);
    }

    #[test]
    fn a_partial_take_profit_is_one_trade_with_both_parts() {
        let full = vec![
            bar(0, 100.0, 101.0, 99.0, 100.0),
            bar(1, 100.0, 102.5, 99.5, 102.0),
            bar(2, 102.0, 104.5, 101.0, 104.0),
        ];
        let mut r = Replay::new(full, 0, 100.0);
        r.stop_text = "2".to_owned();
        r.update(&Message::RewardRisk("2R")); // target 104
        r.update(&Message::Partial("50% at 1R")); // half at 102
        r.update(&Message::TagInput("sweep".into()));
        r.update(&Message::Buy);
        r.pos = 1;
        r.on_bar();
        assert!(r.closed.is_empty());
        assert!(r.positions[0].partial_done);
        assert!((r.balance - 10_050.0).abs() < 1e-6, "{}", r.balance);
        r.pos = 2;
        r.on_bar();
        assert_eq!(r.closed.len(), 1);
        let t = &r.closed[0];
        // half at +1R and half at +2R: +1.5R, exit averaged to 103
        assert!((t.r - 1.5).abs() < 1e-9, "{}", t.r);
        assert!((t.exit - 103.0).abs() < 1e-9);
        assert!(t.partial);
        assert_eq!(t.tag, "sweep");
        assert!((r.balance - 10_150.0).abs() < 1e-6);
    }

    #[test]
    fn the_stop_is_taken_first_when_one_bar_reaches_it_and_the_partial() {
        let full = vec![
            bar(0, 100.0, 101.0, 99.0, 100.0),
            bar(1, 100.0, 102.5, 97.0, 98.0),
        ];
        let mut r = Replay::new(full, 0, 100.0);
        r.stop_text = "2".to_owned();
        r.update(&Message::Partial("50% at 1R"));
        r.update(&Message::Buy);
        r.pos = 1;
        r.on_bar();
        assert_eq!(r.closed.len(), 1);
        assert!((r.closed[0].r + 1.0).abs() < 1e-9);
        assert!(!r.closed[0].partial);
    }

    /// A random walk of 2000 bars (deterministic).
    fn walk() -> Vec<Kline> {
        let mut seed: u64 = 42;
        let mut price = 1000.0;
        (0..2000u64)
            .map(|i| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                let step = (seed % 2001) as f64 / 1000.0 - 1.0;
                let open = price;
                price += step * 3.0;
                let (high, low) = (open.max(price) + 1.0, open.min(price) - 1.0);
                bar(i * 60_000, open, high, low, price)
            })
            .collect()
    }

    fn trade_with(r: f64, long: bool) -> ClosedTrade {
        ClosedTrade {
            long,
            pnl: r * 100.0,
            r,
            entry: 1000.0,
            stop: if long { 995.0 } else { 1005.0 },
            target: if long { 1010.0 } else { 990.0 },
            risk: 100.0,
            opened_at: 1,
            ..Default::default()
        }
    }

    #[test]
    fn a_random_trade_takes_the_stop_first_when_a_bar_reaches_both() {
        let bars = vec![
            bar(0, 100.0, 100.0, 100.0, 100.0),
            bar(1, 100.0, 103.0, 97.0, 100.0),
        ];
        assert_eq!(random_trade(&bars, 0, true, 2.0, 2.0), -1.0);
        let up = vec![
            bar(0, 100.0, 100.0, 100.0, 100.0),
            bar(1, 100.0, 104.5, 99.5, 104.0),
        ];
        assert_eq!(random_trade(&up, 0, true, 2.0, 4.0), 2.0);
    }

    #[test]
    fn the_baseline_tells_a_lucky_streak_from_random_entries() {
        let bars = walk();
        // ten trades that all reached their 2R target: random entries rarely do that
        let great: Vec<ClosedTrade> = (0..10).map(|i| trade_with(2.0, i % 2 == 0)).collect();
        let b = baseline(&bars, &great).unwrap();
        assert!(b.as_good < 0.05, "{b:?}");
        assert!(b.random_r.abs() < 0.3, "{b:?}");
        // half stopped, half at target: what random entries do with a 1:2 bracket
        let plain: Vec<ClosedTrade> = (0..10)
            .map(|i| trade_with(if i % 3 == 0 { 2.0 } else { -1.0 }, i % 2 == 0))
            .collect();
        let b = baseline(&bars, &plain).unwrap();
        assert!(b.as_good > 0.2, "{b:?}");
        // stable: the same trades give the same answer
        assert_eq!(baseline(&bars, &plain), Some(b));
        // too few trades: no verdict
        assert!(baseline(&bars, &plain[..3]).is_none());
    }

    #[test]
    fn groups_compare_their_trades_with_random_entries() {
        let bars = walk();
        let chance = chance_of(&bars, true, 5.0, 10.0, 7).unwrap();
        assert!(chance.r.abs() < 0.4 && chance.sd > 1.0, "{chance:?}");
        assert_eq!(chance_of(&bars, true, 5.0, 10.0, 7), Some(chance));
        assert!(chance_of(&bars[..10], true, 5.0, 10.0, 7).is_none());

        let trades = |n: usize, r: f64, order: &str| -> Vec<ClosedTrade> {
            (0..n)
                .map(|_| ClosedTrade {
                    order: order.to_owned(),
                    chance: Some(chance),
                    ..trade_with(r, true)
                })
                .collect()
        };
        let mut all = trades(25, 2.0, "Limit");
        all.extend(trades(5, 2.0, "Market"));
        // trades from before random entries were noted
        all.push(trade_with(-1.0, true));
        let groups = grouped(&all.iter().collect::<Vec<_>>(), |t| t.order.clone());
        let names: Vec<_> = groups.iter().map(|g| (g.name.as_str(), g.trades)).collect();
        assert_eq!(names, [("Limit", 25), ("Market", 5), ("", 1)]);
        assert_eq!(groups[0].verdict(), Some("better than random"));
        assert_eq!(groups[1].verdict(), Some("too few to tell"));
        assert_eq!(groups[2].chance(), None);

        // trades saved by an older version still load
        let old: ClosedTrade =
            serde_json::from_str(r#"{"long":true,"pnl":1.0,"r":0.1,"closed_at":5}"#).unwrap();
        assert_eq!((old.run, old.chance), (0, None));
    }

    #[test]
    fn a_random_start_is_a_past_weekday_inside_the_range() {
        let now = 1_797_409_800_000; // Wed 2026-12-16 08:30 UTC
        for seed in 1..300u64 {
            let (at, typed) = random_start(now, 91, seed * 7919);
            assert!(
                at < now - 3_600_000 && at > now - 95 * 86_400_000,
                "{typed}"
            );
            assert!(!matches!(weekday_of(at), "Sat" | "Sun"), "{typed}");
            let hour = (at / 3_600_000) % 24;
            assert!((1..=20).contains(&hour));
        }
    }

    #[test]
    fn sessions_and_weekdays_are_utc() {
        // 2026-12-16 (a Wednesday) 08:30 UTC
        let ms = 1_797_409_800_000;
        assert_eq!(weekday_of(ms), "Wed");
        assert_eq!(session_of(ms), "London 07-13");
        assert_eq!(session_of(ms - 3 * 3_600_000), "Asia 00-07");
    }

    #[test]
    fn dragged_target_and_stop_move_and_stay_on_their_side() {
        let full = vec![
            bar(0, 100.0, 101.0, 99.0, 100.0),
            bar(1, 100.0, 102.5, 99.5, 102.0),
        ];
        let mut r = Replay::new(full, 0, 100.0);
        r.stop_text = "2".to_owned();
        r.update(&Message::RewardRisk("2R"));
        r.update(&Message::Buy); // entry 100, stop 98, target 104
        let id = r.positions[0].id;
        r.update(&Message::MoveLevel {
            id,
            stop: false,
            price: 102.0,
        });
        assert_eq!(r.positions[0].target, 102.0);
        // a stop dragged above the price stays just under it
        r.update(&Message::MoveLevel {
            id,
            stop: true,
            price: 150.0,
        });
        assert!(r.positions[0].stop < 100.0 && r.positions[0].stop > 99.9);
        r.update(&Message::MoveLevel {
            id,
            stop: true,
            price: 99.0,
        });
        r.pos = 1;
        r.on_bar(); // high 102.5 reaches the dragged target
        assert_eq!(r.closed[0].reason, "take profit");
        assert!((r.closed[0].exit - 102.0).abs() < 1e-9);
    }

    #[test]
    fn history_jump_does_not_pick_a_candle_from_the_next_day() {
        let at = |value| UnixMs::new(parse_date(value).unwrap());
        let friday = at("2024-02-23 09:00");
        let monday = at("2024-02-26 09:00");
        let bars = [friday, monday].map(|time| bar(time.as_u64(), 100.0, 101.0, 99.0, 100.0));
        let (target, end) = history_target(at("2024-02-24"), Timeframe::M5);
        assert_eq!(history_position(&bars, target, end), None);
        let (target, end) = history_target(at("2024-02-26"), Timeframe::M5);
        assert_eq!(history_position(&bars, target, end), Some(1));
        let (target, end) = history_target(at("2024-02-26 10:00"), Timeframe::M5);
        assert_eq!(history_position(&bars, target, end), None);
    }

    #[test]
    fn replay_history_replaces_the_window_only_when_the_selected_date_arrives() {
        use super::super::{DataUpdate, KlineChart};
        use data::chart::Basis;
        use exchange::TickerInfo;

        let ticker = TickerInfo::new(exchange::adapter::convert::ticker(), 0.01, 0.001, None);
        let timeframe = Timeframe::M5;
        let mut chart = KlineChart::new(Basis::Time(timeframe), &[ticker]);
        let today = parse_date("2026-01-15").unwrap();
        chart.replay = Some(Replay::new(
            vec![bar(today, 101.0, 102.0, 100.0, 101.0)],
            0,
            100.0,
        ));
        let date = "2024-02-26";
        let start = parse_date(date).unwrap();
        let abandoned = chart
            .replay_go_to(UnixMs::new(start), date.to_owned())
            .unwrap()
            .req_id;
        let active = chart
            .replay_go_to(UnixMs::new(start), date.to_owned())
            .unwrap()
            .req_id;
        let prior = bar(start - 300_000, 97.0, 99.0, 96.0, 98.0);
        let selected = bar(start + 300_000, 98.0, 100.0, 97.0, 99.0);
        let update = |id, klines, done| DataUpdate::HistoricalKlines {
            req_id: Some(id),
            timeframe,
            ticker_info: ticker,
            klines,
            is_batches_done: done,
            has_data: true,
        };
        let old_batch = [selected];
        chart.apply_data(update(abandoned, &old_batch, true));
        assert_eq!(
            chart
                .replay
                .as_ref()
                .unwrap()
                .current()
                .unwrap()
                .time
                .as_u64(),
            today
        );
        let incoming = [selected, prior];
        chart.apply_data(update(active, &incoming, false));
        assert_eq!(
            chart
                .replay
                .as_ref()
                .unwrap()
                .current()
                .unwrap()
                .time
                .as_u64(),
            today
        );
        chart.apply_data(update(active, &[], true));
        let replay = chart.replay.as_ref().unwrap();
        assert_eq!(replay.current().unwrap().time, selected.time);
        assert_eq!(replay.full.len(), 2);
        assert_eq!(replay.first_playable_index(), 1);
    }

    #[test]
    fn history_jump_resolves_the_selected_month_to_its_open() {
        let selected = UnixMs::new(parse_date("2024-02-29").unwrap());
        let (target, end) = history_target(selected, Timeframe::MN1);
        assert_eq!(target.as_u64(), parse_date("2024-02-01").unwrap());
        assert_eq!(end.as_u64(), parse_date("2024-03-01").unwrap());
    }

    #[test]
    fn calendar_selects_first_loaded_bar_and_skips_missing_days() {
        let friday = parse_date("2024-02-23 17:00").unwrap();
        let monday = parse_date("2024-02-26 01:30").unwrap();
        let leap_day = parse_date("2024-02-29").unwrap();
        let bars = [friday, monday, monday + 60_000, leap_day]
            .map(|time| bar(time, 10.0, 11.0, 9.0, 10.0));

        assert_eq!(
            first_bar_on_day(&bars, utc_day(friday).unwrap()),
            Some(friday)
        );
        assert_eq!(first_bar_on_day(&bars[1..], utc_day(friday).unwrap()), None,);
        assert_eq!(
            first_bar_on_day(&bars, NaiveDate::from_ymd_opt(2024, 2, 24).unwrap()),
            None,
        );
        assert_eq!(
            first_bar_on_day(&bars, utc_day(monday).unwrap()),
            Some(monday)
        );
        assert_eq!(
            first_bar_on_day(&bars, utc_day(leap_day).unwrap()),
            Some(leap_day)
        );
    }

    #[test]
    fn dates_and_the_breakdown() {
        assert_eq!(parse_date("2025-03-14"), Some(1_741_910_400_000));
        assert_eq!(
            parse_date("2025-03-14 09:30"),
            Some(1_741_910_400_000 + 34_200_000)
        );
        assert_eq!(parse_date("14/03/2025"), None);
        let mut r = Replay::new(vec![bar(0, 100.0, 101.0, 99.0, 100.0)], 0, 1.0);
        r.closed.push(closed(true, 2.0, 2.0, 1_741_910_400_000));
        r.closed.push(closed(false, -1.0, -1.0, 1_741_910_400_000));
        let text = r.breakdown();
        assert!(text.contains("2025-03 +1.0R/2"), "{text}");
    }

    #[test]
    fn a_limit_and_a_stop_order_fill_when_reached() {
        let full = vec![
            bar(0, 100.0, 101.0, 99.5, 100.0),
            bar(1, 100.0, 100.5, 97.5, 98.0),
            bar(2, 98.0, 103.0, 97.9, 102.0),
        ];
        let mut r = Replay::new(full.clone(), 0, 1.0);
        r.stop_text = "1".to_owned();
        r.update(&Message::RewardRisk("2R"));
        r.update(&Message::OrderType("Limit"));
        r.update(&Message::LimitInput("98".to_owned()));
        r.update(&Message::Buy);
        assert!(r.pending.first().cloned().is_some());
        r.pos = 1;
        r.on_bar(); // reaches 98: filled, stop 97, target 100
        assert!(r.pending.first().cloned().is_none() && r.positions.first().cloned().is_some());
        r.pos = 2;
        r.on_bar();
        assert!((r.closed[0].r - 2.0).abs() < 1e-9);

        // a buy stop above the price fills when price trades up to it
        let mut s = Replay::new(full, 1, 1.0);
        s.stop_text = "1".to_owned();
        s.update(&Message::OrderKind("Stop"));
        s.update(&Message::PriceInput("101".to_owned()));
        s.update(&Message::PlaceOrder);
        s.pos = 2;
        s.on_bar();
        assert!(
            s.positions
                .first()
                .cloned()
                .is_some_and(|p| (p.entry - 101.0).abs() < 1e-9)
        );
    }

    #[test]
    fn auto_break_even_moves_the_stop_after_one_r() {
        let full = vec![
            bar(0, 100.0, 100.5, 99.5, 100.0),
            bar(1, 100.0, 101.2, 99.8, 101.0),
            bar(2, 101.0, 101.0, 99.9, 100.0),
        ];
        let mut r = Replay::new(full, 0, 1.0);
        r.stop_text = "1".to_owned();
        r.tp_text = "5".to_owned();
        r.update(&Message::AutoBreakEven(true));
        r.update(&Message::PlaceOrder); // long 100, stop 99
        r.pos = 1;
        r.on_bar(); // high 101.2 = +1.2R: stop to 100
        assert!(
            r.positions
                .first()
                .cloned()
                .is_some_and(|p| (p.stop - 100.0).abs() < 1e-9)
        );
        r.pos = 2;
        r.on_bar(); // back to 99.9: out at break-even
        assert_eq!(r.closed[0].reason, "break-even");
        assert!(r.closed[0].pnl.abs() < 1e-9);
    }

    #[test]
    fn a_box_places_market_limit_or_stop_orders() {
        let full = vec![
            bar(0, 100.0, 101.0, 99.0, 100.0),
            bar(1, 100.0, 100.5, 96.0, 97.0),
        ];
        // the entry at the close: a market order with the box's SL / TP
        let mut r = Replay::new(full.clone(), 0, 1.0);
        r.place_bracket(true, 100.0, 98.0, 104.0);
        let p = r.positions.first().cloned().expect("filled");
        assert!((p.stop - 98.0).abs() < 1e-9 && (p.target - 104.0).abs() < 1e-9);
        // a long entry under the price: a buy limit, filled when the bar reaches it
        let mut r = Replay::new(full.clone(), 0, 1.0);
        r.place_bracket(true, 97.0, 95.0, 101.0);
        assert!(
            r.pending
                .first()
                .cloned()
                .is_some_and(|o| o.kind == OrderKind::Limit)
        );
        r.pos = 1;
        r.on_bar();
        assert!(
            r.positions
                .first()
                .cloned()
                .is_some_and(|p| (p.entry - 97.0).abs() < 1e-9 && (p.stop - 95.0).abs() < 1e-9)
        );
        // a short entry under the price: a sell stop
        let mut r = Replay::new(full, 0, 1.0);
        r.place_bracket(false, 97.0, 99.0, 93.0);
        assert!(
            r.pending
                .first()
                .cloned()
                .is_some_and(|o| o.kind == OrderKind::Stop && !o.long)
        );
    }

    #[test]
    fn statistics_add_up() {
        let trades = vec![
            closed(true, 200.0, 2.0, 1),
            closed(true, -100.0, -1.0, 2),
            closed(false, -100.0, -1.0, 3),
            closed(false, 300.0, 3.0, 4),
        ];
        let s = Stats::of(&trades, 10_000.0);
        assert_eq!((s.trades, s.wins, s.losses), (4, 2, 2));
        assert!((s.net - 300.0).abs() < 1e-9);
        assert!((s.profit_factor().unwrap() - 2.5).abs() < 1e-9);
        assert!((s.expectancy_r() - 0.75).abs() < 1e-9);
        assert_eq!(s.max_loss_streak, 2);
        assert_eq!(s.longs, (2, 1));
        assert_eq!(s.equity.len(), 5);
        assert!((s.max_drawdown_pct - (200.0 / 10_200.0 * 100.0)).abs() < 1e-9);
    }
}
