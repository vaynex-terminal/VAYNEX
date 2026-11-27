//! Bar Replay / backtest with a practice account (TradingView's Bar Replay, A-Backtest,
//! FX Replay): the chart is cut at a past bar and moves forward bar by bar (by hand, playing,
//! or dragging the timeline like a video). Market, limit and stop orders with a stop loss and a
//! take profit are simulated on the bars that follow, sized from a risk percent or in lots; the
//! trades are drawn on the chart (entry, TP / SL zones, exit), every closed trade goes to the
//! journal and the statistics, and a session can be saved and resumed. The bars are fed to the
//! chart as history, so every indicator sees only what was known then.

use exchange::Kline;
use iced::widget::{
    button, canvas, checkbox, column, container, pick_list, row, scrollable, slider, text,
    text_input,
};
use iced::{Alignment, Element, Length};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub enum Message {
    PlayPause,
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
    ClosePosition,
    BreakEven,
    CancelOrder,
    AutoBreakEven(bool),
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
    // sessions
    SaveSession,
    LoadSession(String),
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
    Order,
    Stats,
    Journal,
}

/// A CFD (lots of 100 units, leverage 1:100) or a futures contract (units, 1:20).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    Cfd,
    Futures,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OrderKind {
    Market,
    Limit,
    Stop,
}

#[derive(Debug, Clone, Copy)]
struct Position {
    long: bool,
    entry: f64,
    stop: f64,
    /// The stop it was opened with (its 1R).
    first_stop: f64,
    target: f64,
    units: f64,
    risk: f64,
    opened_at: u64,
}

/// A limit or stop order waiting for price to come to it.
#[derive(Debug, Clone, Copy)]
struct Pending {
    long: bool,
    kind: OrderKind,
    price: f64,
    stop_dist: f64,
    target_dist: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClosedTrade {
    pub long: bool,
    pub pnl: f64,
    pub r: f64,
    /// Bar time (ms) the trade closed on.
    pub closed_at: u64,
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
struct Session {
    label: String,
    saved: String,
    /// The bar the replay stood on (open time, ms).
    at: u64,
    start_balance: f64,
    balance: f64,
    peak: f64,
    max_drawdown: f64,
    risk_pct: f64,
    reward_risk: f64,
    mode: Mode,
    closed: Vec<ClosedTrade>,
}

pub struct Replay {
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
    position: Option<Position>,
    pub closed: Vec<ClosedTrade>,
    peak: f64,
    max_drawdown: f64,
    note: String,
    /// Units in one CFD lot of this market (gold 100 oz, silver 5000, forex 100 000, else 1).
    contract: f64,
    long_side: bool,
    kind: OrderKind,
    price_text: String,
    size_in_lots: bool,
    lots_text: String,
    auto_be: bool,
    spread: f64,
    pending: Option<Pending>,
    pub date_text: String,
    /// The chart's symbol and time frame (the journal's lines).
    pub label: String,
    /// The trades the chart held when the replay started, by time: fed bar by bar, so the
    /// footprint replays too.
    pub trades: Vec<exchange::Trade>,
    /// The next trade not shown yet.
    pub trade_next: usize,
    /// A session asked to be resumed: the bar time the chart should move to.
    pub resume_at: Option<u64>,
    /// The active practice account's name, and the others (kept with their trades).
    account_name: String,
    other_accounts: Vec<StoredAccount>,
    new_account_name: String,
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
const RISKS: [&str; 7] = ["0.25%", "0.5%", "1%", "1.5%", "2%", "3%", "5%"];
const RRS: [&str; 8] = ["0.5R", "1R", "1.5R", "2R", "2.5R", "3R", "4R", "5R"];
const MODES: [&str; 2] = ["CFD (lots)", "Futures"];
const KINDS: [&str; 3] = ["Market", "Limit", "Stop"];
const SIZE_MODES: [&str; 2] = ["Risk %", "Lots"];
const SPREADS: [&str; 7] = ["0", "0.01", "0.1", "0.2", "0.3", "0.5", "1"];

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
) {
    if cfg!(test) {
        return;
    }
    use std::io::Write as _;
    let path = data::data_path(Some("replay-journal.csv"));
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
            "market,side,opened_utc,closed_utc,entry,exit,pnl,r,exit_reason,recorded"
        );
    }
    let _ = writeln!(
        file,
        "{label},{},{},{},{entry},{exit},{pnl:.2},{r:.2},{why},{}",
        if long { "long" } else { "short" },
        time_text(opened),
        time_text(closed),
        chrono::Local::now().format("%Y-%m-%d %H:%M"),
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
            full,
            pos,
            scrub: None,
            playing: false,
            speed: 1.0,
            next_at: Instant::now(),
            panel: Some(Panel::Order),
            balance: 10_000.0,
            start_balance: 10_000.0,
            balance_text: "10000".to_owned(),
            risk_pct: 1.0,
            reward_risk: 2.0,
            stop_text: format!("{stop:.2}"),
            tp_text: format!("{:.2}", stop * 2.0),
            mode: Mode::Cfd,
            position: None,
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
            auto_be: false,
            spread: 0.0,
            pending: None,
            date_text: String::new(),
            label: String::new(),
            trades: Vec::new(),
            trade_next: 0,
            resume_at: None,
            account_name: "Practice".to_owned(),
            other_accounts: Vec::new(),
            new_account_name: String::new(),
        }
        .with_saved_accounts()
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
        self.position = None;
        self.pending = None;
    }

    fn current_account(&self) -> StoredAccount {
        StoredAccount {
            name: self.account_name.clone(),
            start_balance: self.start_balance,
            balance: self.balance,
            peak: self.peak,
            max_drawdown: self.max_drawdown,
            closed: self.closed.clone(),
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
            let _ = std::fs::write(accounts_path(), json);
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
        });
        self.new_account_name.clear();
        self.save_accounts();
        self.note = format!("New account \"{name}\" with {start:.0}: it is the active one now.");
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
        if self.position.is_some() || self.pending.is_some() {
            self.note = "A position or order is open: close / cancel it first.".to_owned();
            return;
        }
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
        self.pending = Some(Pending {
            long,
            kind,
            price: entry,
            stop_dist,
            target_dist,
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
        self.full.get(self.pos)
    }

    pub fn at_end(&self) -> bool {
        self.pos + 1 >= self.full.len()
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
    pub fn on_bar(&mut self) {
        let Some(k) = self.current().copied() else {
            return;
        };
        let (high, low) = (k.high.to_f64(), k.low.to_f64());
        if let Some(order) = self.pending
            && self.position.is_none()
        {
            let reached = match (order.kind, order.long) {
                (OrderKind::Limit, true) | (OrderKind::Stop, false) => low <= order.price,
                (OrderKind::Limit, false) | (OrderKind::Stop, true) => high >= order.price,
                (OrderKind::Market, _) => true,
            };
            if reached {
                self.pending = None;
                self.fill(
                    order.long,
                    order.price,
                    order.stop_dist,
                    order.target_dist,
                    k.time.as_u64(),
                );
                return;
            }
        }
        if let Some(p) = self.position {
            if k.time.as_u64() <= p.opened_at {
                return;
            }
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
            if stop_hit {
                let why = if (p.stop - p.entry).abs() < 1e-9 {
                    "break-even"
                } else {
                    "stop loss"
                };
                self.close_at(p.stop, why);
            } else if target_hit {
                self.close_at(p.target, "take profit");
            } else if self.auto_be {
                let one_r = (p.entry - p.first_stop).abs();
                let ran = if p.long {
                    high - p.entry
                } else {
                    p.entry - low
                };
                if one_r > 0.0 && ran >= one_r && (p.stop - p.entry).abs() > 1e-9 {
                    if let Some(pos) = self.position.as_mut() {
                        pos.stop = pos.entry;
                    }
                    self.note =
                        "Price went 1R: the stop moved to the entry (break-even).".to_owned();
                }
            }
        }
    }

    fn close_at(&mut self, price: f64, why: &str) {
        let Some(p) = self.position.take() else {
            return;
        };
        let move_ = if p.long {
            price - p.entry
        } else {
            p.entry - price
        };
        let pnl = move_ * p.units;
        let r = if p.risk > 0.0 { pnl / p.risk } else { 0.0 };
        self.balance += pnl;
        self.peak = self.peak.max(self.balance);
        if self.peak > 0.0 {
            self.max_drawdown = self
                .max_drawdown
                .max((self.peak - self.balance) / self.peak * 100.0);
        }
        let closed_at = self.current().map_or(0, |k| k.time.as_u64());
        self.closed.push(ClosedTrade {
            long: p.long,
            pnl,
            r,
            closed_at,
            opened_at: p.opened_at,
            entry: p.entry,
            exit: price,
            stop: p.first_stop,
            target: p.target,
            reason: why.to_owned(),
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
        );
        self.save_accounts();
        self.note = format!(
            "{} closed at {price:.2} ({why}): {pnl:+.2} ({r:+.2}R)",
            if p.long { "Long" } else { "Short" }
        );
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
        if self.position.is_some() || self.pending.is_some() {
            self.note = "A position or order is open: close / cancel it first.".to_owned();
            return;
        }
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
        if self.kind != OrderKind::Market {
            let Ok(price) = self.price_text.trim().parse::<f64>() else {
                self.note = "Type the order's price.".to_owned();
                return;
            };
            self.pending = Some(Pending {
                long,
                kind: self.kind,
                price,
                stop_dist,
                target_dist,
            });
            self.note = format!(
                "{} {} at {price:.2} waiting",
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
        let units = self.units_for(stop_dist);
        let risk = units * stop_dist;
        let (stop, target) = if long {
            (entry - stop_dist, entry + target_dist)
        } else {
            (entry + stop_dist, entry - target_dist)
        };
        // the spread's other half on the way out, paid now
        self.balance -= self.spread / 2.0 * units;
        self.position = Some(Position {
            long,
            entry,
            stop,
            first_stop: stop,
            target,
            units,
            risk,
            opened_at: at,
        });
        self.note = format!(
            "{} {} at {entry:.2}, SL {stop:.2}, TP {target:.2}, risk {risk:.2}",
            if long { "Long" } else { "Short" },
            self.size_text(units)
        );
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
        match self.mode {
            Mode::Cfd => 100.0,
            Mode::Futures => 20.0,
        }
    }

    fn open_pnl(&self) -> f64 {
        match (self.position, self.current()) {
            (Some(p), Some(k)) => {
                (if p.long {
                    k.close.to_f64() - p.entry
                } else {
                    p.entry - k.close.to_f64()
                }) * p.units
            }
            _ => 0.0,
        }
    }

    /// The trades and the waiting order, for the chart to draw.
    pub fn marks(&self, symbol: &str) -> crate::widget::chart::kline::sync::ReplayMarks {
        use crate::widget::chart::kline::sync::{ReplayMarks, ReplayTradeMark};
        let mut trades: Vec<ReplayTradeMark> = self
            .closed
            .iter()
            .filter(|t| t.opened_at > 0)
            .map(|t| ReplayTradeMark {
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
        if let Some(p) = self.position {
            trades.push(ReplayTradeMark {
                long: p.long,
                opened: p.opened_at,
                entry: p.entry,
                stop: p.stop,
                target: p.target,
                closed: None,
                pnl: self.open_pnl(),
                r: if p.risk > 0.0 {
                    self.open_pnl() / p.risk
                } else {
                    0.0
                },
            });
        }
        ReplayMarks {
            symbol: symbol.to_owned(),
            trades,
            pending: self.pending.map(|o| {
                (
                    o.long,
                    o.price,
                    format!(
                        "{} {} {:.2}",
                        if o.long { "BUY" } else { "SELL" },
                        if o.kind == OrderKind::Limit {
                            "LIMIT"
                        } else {
                            "STOP"
                        },
                        o.price
                    ),
                )
            }),
            now: self.current().map_or(0, |k| k.time.as_u64()),
        }
    }

    fn save_session(&mut self) {
        let at = self.current().map_or(0, |k| k.time.as_u64());
        let session = Session {
            label: self.label.clone(),
            saved: chrono::Local::now().format("%Y-%m-%d %H:%M").to_string(),
            at,
            start_balance: self.start_balance,
            balance: self.balance,
            peak: self.peak,
            max_drawdown: self.max_drawdown,
            risk_pct: self.risk_pct,
            reward_risk: self.reward_risk,
            mode: self.mode,
            closed: self.closed.clone(),
        };
        let dir = sessions_dir();
        let _ = std::fs::create_dir_all(&dir);
        let safe: String = self
            .label
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        let name = format!(
            "{safe}_{}.json",
            chrono::Local::now().format("%Y%m%d_%H%M%S")
        );
        self.note = match serde_json::to_string_pretty(&session)
            .map(|json| std::fs::write(dir.join(&name), json))
        {
            Ok(Ok(())) => format!("Session saved: {name} (resume it from Journal > Sessions)."),
            _ => "The session could not be saved.".to_owned(),
        };
    }

    fn load_session(&mut self, name: &str) {
        let Some(session) = std::fs::read_to_string(sessions_dir().join(name))
            .ok()
            .and_then(|json| serde_json::from_str::<Session>(&json).ok())
        else {
            self.note = "That session could not be read.".to_owned();
            return;
        };
        self.start_balance = session.start_balance;
        self.balance_text = format!("{:.0}", session.start_balance);
        self.balance = session.balance;
        self.peak = session.peak;
        self.max_drawdown = session.max_drawdown;
        self.risk_pct = session.risk_pct;
        self.reward_risk = session.reward_risk;
        self.mode = session.mode;
        self.closed = session.closed;
        self.position = None;
        self.pending = None;
        self.resume_at = Some(session.at);
        self.note = format!(
            "Session resumed ({} trades, saved {}).",
            self.closed.len(),
            session.saved
        );
        if session.label != self.label {
            self.note.push_str(&format!(
                " It was saved on {}: open that chart for its bars.",
                session.label
            ));
        }
    }

    /// The chart handles the moves (step / back / seek / exit / random); this answers the
    /// account, the ticket and playback.
    pub fn update(&mut self, message: &Message) {
        match message {
            Message::PlayPause => {
                self.playing = !self.playing && !self.at_end();
                self.next_at = Instant::now();
            }
            Message::Speed(s) => self.speed = pct(s) as f32,
            Message::Scrub(v) => {
                self.scrub = Some((*v as usize).min(self.full.len().saturating_sub(1)))
            }
            Message::Panel(p) => self.panel = if self.panel == *p { None } else { *p },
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
            Message::Risk(s) => self.risk_pct = pct(s),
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
            Message::ClosePosition | Message::Close => {
                if let Some(k) = self.current().copied() {
                    self.close_at(k.close.to_f64(), "closed by hand");
                }
            }
            Message::BreakEven => {
                if let Some(p) = self.position.as_mut() {
                    p.stop = p.entry;
                    self.note = "Stop moved to the entry (break-even).".to_owned();
                }
            }
            Message::CancelOrder | Message::Cancel => {
                if self.pending.take().is_some() {
                    self.note = "Order cancelled.".to_owned();
                }
            }
            Message::AutoBreakEven(on) => self.auto_be = *on,
            Message::Mode(s) => {
                self.mode = if s.starts_with("CFD") {
                    Mode::Cfd
                } else {
                    Mode::Futures
                }
            }
            Message::Spread(s) => self.spread = s.parse().unwrap_or(0.0),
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
                self.position = None;
                self.pending = None;
                self.note = format!("Account \"{}\" reset to {start:.0}.", self.account_name);
                self.save_accounts();
            }
            Message::DateInput(s) => self.date_text.clone_from(s),
            Message::SaveSession => self.save_session(),
            Message::AccountPick(name) => self.switch_account(name),
            Message::NewAccountName(name) => self.new_account_name.clone_from(name),
            Message::AddAccount => self.add_account(),
            Message::DeleteAccount => self.delete_account(),
            Message::LoadSession(name) => self.load_session(name),
            _ => {}
        }
    }

    /// The bar under the chart: playback, the timeline, the account, the panels.
    pub fn bottom_view(&self) -> Element<'_, Message> {
        let k = self.current();
        let shown = self.scrub.unwrap_or(self.pos);
        let when = self.full.get(shown).map_or_else(String::new, |k| {
            format!("{} UTC", time_text(k.time.as_u64()))
        });
        let small = |s: String| text(s).size(12);
        let icon = |label: &'static str, msg: Message| {
            button(text(label).size(13))
                .padding([3, 9])
                .style(iced::widget::button::secondary)
                .on_press(msg)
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
        let tab = |label: &'static str, panel: Panel| {
            let active = self.panel == Some(panel);
            button(text(label).size(12))
                .padding([3, 10])
                .style(if active {
                    iced::widget::button::primary
                } else {
                    iced::widget::button::secondary
                })
                .on_press(Message::Panel(Some(panel)))
        };
        let eq_color = if equity >= self.start_balance {
            iced::Color::from_rgb8(40, 200, 120)
        } else {
            iced::Color::from_rgb8(240, 80, 80)
        };
        let controls = row![
            container(text("TRAINING").size(10).font(crate::style::UI_BOLD))
                .padding([2, 6])
                .style(container::rounded_box),
            small(when),
            icon("\u{23EE}", Message::ToStart),
            icon("\u{25C0}", Message::Back),
            play,
            icon("\u{25B6}|", Message::Step),
            icon("\u{00BB}10", Message::StepTen),
            pick_list(SPEEDS, speed_label, Message::Speed)
                .text_size(12)
                .padding([2, 6]),
            button(text("\u{2197} Long").size(12))
                .padding([3, 10])
                .style(iced::widget::button::success)
                .on_press(Message::PositionTool(true)),
            button(text("\u{2198} Short").size(12))
                .padding([3, 10])
                .style(iced::widget::button::danger)
                .on_press(Message::PositionTool(false)),
            iced::widget::space::horizontal(),
            small(self.account_name.clone()),
            small(format!("Bal {:.2}", self.balance)),
            text(format!("Eq {equity:.2}")).size(12).color(eq_color),
            text(format!("{open:+.2}")).size(12).color(eq_color),
        ]
        .spacing(6)
        .align_y(Alignment::Center);
        let tools = row![
            text_input("start at YYYY-MM-DD hh:mm", &self.date_text)
                .on_input(Message::DateInput)
                .on_submit(Message::GoTo)
                .size(12)
                .width(170),
            icon("Go", Message::GoTo),
            icon("Random", Message::Random),
            iced::widget::space::horizontal(),
            tab("Order", Panel::Order),
            tab("Stats", Panel::Stats),
            tab("Journal", Panel::Journal),
            icon("Save", Message::SaveSession),
            button(text("Exit").size(12))
                .padding([3, 10])
                .style(iced::widget::button::danger)
                .on_press(Message::Exit),
        ]
        .spacing(6)
        .align_y(Alignment::Center);
        let last = self.full.len().saturating_sub(1).max(1) as f32;
        let timeline = row![
            slider(0.0..=last, shown as f32, Message::Scrub)
                .on_release(Message::ScrubDone)
                .step(1.0)
                .width(Length::Fill),
            small(format!("{} / {}", shown + 1, self.full.len())),
        ]
        .spacing(8)
        .align_y(Alignment::Center);
        let _ = k;
        container(
            column![controls, timeline, tools, small(self.note.clone())]
                .spacing(4)
                .width(Length::Fill),
        )
        .padding([6, 10])
        .style(crate::style::chart_modal)
        .width(Length::Fill)
        .into()
    }

    /// The panel beside the chart: order ticket, statistics or journal.
    pub fn side_view(&self) -> Option<Element<'_, Message>> {
        let panel = self.panel?;
        let content: Element<'_, Message> = match panel {
            Panel::Order => self.order_view(),
            Panel::Stats => self.stats_view(),
            Panel::Journal => self.journal_view(),
        };
        Some(
            container(scrollable(container(content).padding([8, 10])).height(Length::Fill))
                .width(300)
                .height(Length::Fill)
                .style(crate::style::chart_modal)
                .into(),
        )
    }

    fn order_view(&self) -> Element<'_, Message> {
        let small = |s: String| text(s).size(12);
        let label = |s: &'static str| {
            text(s)
                .size(11)
                .color(iced::Color::from_rgb8(150, 150, 160))
        };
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
                if active {
                    if long {
                        iced::widget::button::success(theme, status)
                    } else {
                        iced::widget::button::danger(theme, status)
                    }
                } else {
                    iced::widget::button::secondary(theme, status)
                }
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
        let (sl_price, tp_price, preview) = match self.distances() {
            Ok((s, t)) => {
                let units = self.units_for(s);
                let (sl, tp) = if self.long_side {
                    (entry - s, entry + t)
                } else {
                    (entry + s, entry - t)
                };
                (
                    format!("{sl:.2}"),
                    format!("{tp:.2}"),
                    format!(
                        "Size {}  |  risk {:.2}  reward {:.2}  ({:.2}R)  |  margin {:.0}",
                        self.size_text(units),
                        units * s,
                        units * t,
                        t / s,
                        entry * units / self.leverage()
                    ),
                )
            }
            Err(e) => (String::new(), String::new(), e.to_owned()),
        };
        let mut col = column![
            text("Place order").size(14).font(crate::style::UI_BOLD),
            row![
                side_button("Long / Buy", true),
                side_button("Short / Sell", false)
            ]
            .spacing(6),
            row![
                label("Type"),
                pick_list(KINDS, Some(kind_label), Message::OrderKind)
                    .text_size(12)
                    .padding([2, 6])
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        ]
        .spacing(8);
        if self.kind != OrderKind::Market {
            col = col.push(
                row![
                    label("Price"),
                    text_input("order price", &self.price_text)
                        .on_input(Message::PriceInput)
                        .size(12)
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            );
        }
        let rr_label = RRS
            .iter()
            .copied()
            .find(|s| (pct(s) - self.reward_risk).abs() < 1e-9);
        let risk_label = RISKS
            .iter()
            .copied()
            .find(|s| (pct(s) - self.risk_pct).abs() < 1e-9);
        col = col
            .push(
                row![
                    label("Stop loss"),
                    text_input("distance", &self.stop_text)
                        .on_input(Message::SlInput)
                        .size(12)
                        .width(80),
                    small(format!("@ {sl_price}"))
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
                    small(format!("@ {tp_price}"))
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .push(
                row![
                    label("TP from"),
                    pick_list(RRS, rr_label, Message::RewardRisk)
                        .text_size(12)
                        .padding([2, 6]),
                    label("x the stop")
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .push(
                row![
                    label("Size"),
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
            )
            .push(text(preview).size(11))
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
                .style(if self.long_side {
                    iced::widget::button::success
                } else {
                    iced::widget::button::danger
                })
                .on_press(Message::PlaceOrder),
            )
            .push(
                checkbox(self.auto_be)
                    .label("Auto break-even at +1R")
                    .on_toggle(Message::AutoBreakEven)
                    .text_size(12),
            );

        // the open position and the waiting order
        if let (Some(p), Some(k)) = (self.position, self.current()) {
            let open = self.open_pnl();
            col = col.push(
                container(
                    column![
                        text(format!(
                            "{} {}",
                            if p.long { "LONG" } else { "SHORT" },
                            self.size_text(p.units)
                        ))
                        .size(13)
                        .font(crate::style::UI_BOLD),
                        small(format!(
                            "Entry {:.2}  SL {:.2}  TP {:.2}",
                            p.entry, p.stop, p.target
                        )),
                        text(format!(
                            "Open {open:+.2}  ({:+.2}R)  at {:.2}",
                            if p.risk > 0.0 { open / p.risk } else { 0.0 },
                            k.close.to_f64()
                        ))
                        .size(12)
                        .color(if open >= 0.0 {
                            iced::Color::from_rgb8(40, 200, 120)
                        } else {
                            iced::Color::from_rgb8(240, 80, 80)
                        }),
                        row![
                            button(text("Close").size(12))
                                .padding([3, 10])
                                .style(iced::widget::button::danger)
                                .on_press(Message::ClosePosition),
                            button(text("SL to entry").size(12))
                                .padding([3, 10])
                                .on_press(Message::BreakEven),
                        ]
                        .spacing(6),
                    ]
                    .spacing(4),
                )
                .padding(8)
                .style(container::rounded_box),
            );
        }
        if let Some(o) = self.pending {
            col = col.push(
                row![
                    small(format!(
                        "{} {} {:.2} waiting",
                        if o.long { "Buy" } else { "Sell" },
                        if o.kind == OrderKind::Limit {
                            "limit"
                        } else {
                            "stop"
                        },
                        o.price
                    )),
                    button(text("Cancel").size(12))
                        .padding([3, 10])
                        .on_press(Message::CancelOrder),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            );
        }
        let mode_label = Some(if self.mode == Mode::Cfd {
            MODES[0]
        } else {
            MODES[1]
        });
        let spread_label = SPREADS
            .iter()
            .copied()
            .find(|s| s.parse::<f64>().ok() == Some(self.spread));
        col = col
            .push(text("Account").size(13).font(crate::style::UI_BOLD))
            .push(
                row![
                    label("Market"),
                    pick_list(MODES, mode_label, Message::Mode)
                        .text_size(12)
                        .padding([2, 6]),
                    label("Spread"),
                    pick_list(SPREADS, spread_label, Message::Spread)
                        .text_size(12)
                        .padding([2, 6])
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .push({
                let mut names: Vec<String> = vec![self.account_name.clone()];
                names.extend(self.other_accounts.iter().map(|a| a.name.clone()));
                row![
                    label("Account"),
                    pick_list(names, Some(self.account_name.clone()), Message::AccountPick)
                        .text_size(12)
                        .padding([2, 6]),
                    button(text("Reset").size(12))
                        .padding([3, 8])
                        .on_press(Message::ResetAccount),
                    button(text("Delete").size(12))
                        .padding([3, 8])
                        .on_press(Message::DeleteAccount),
                ]
                .spacing(6)
                .align_y(Alignment::Center)
            })
            .push(
                row![
                    text_input("new account name", &self.new_account_name)
                        .on_input(Message::NewAccountName)
                        .size(12)
                        .width(120),
                    text_input("balance", &self.balance_text)
                        .on_input(Message::BalanceInput)
                        .size(12)
                        .width(70),
                    button(text("+ Add account").size(12))
                        .padding([3, 8])
                        .style(iced::widget::button::primary)
                        .on_press(Message::AddAccount),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .push(
                column(
                    std::iter::once((
                        self.account_name.clone(),
                        self.start_balance,
                        self.balance + self.open_pnl(),
                        self.closed.len(),
                        true,
                    ))
                    .chain(self.other_accounts.iter().map(|a| {
                        (
                            a.name.clone(),
                            a.start_balance,
                            a.balance,
                            a.closed.len(),
                            false,
                        )
                    }))
                    .map(|(name, start, bal, n, active)| {
                        let ret = if start > 0.0 {
                            (bal / start - 1.0) * 100.0
                        } else {
                            0.0
                        };
                        text(format!(
                            "{}{name}: {bal:.2} ({ret:+.2}%), {n} trades",
                            if active { "\u{25CF} " } else { "   " }
                        ))
                        .size(11)
                        .color(if ret >= 0.0 {
                            iced::Color::from_rgb8(40, 200, 120)
                        } else {
                            iced::Color::from_rgb8(240, 80, 80)
                        })
                        .into()
                    }),
                )
                .spacing(2),
            )
            .push(small(format!(
                "Leverage 1:{:.0}  |  1 lot = {:.0} units",
                self.leverage(),
                self.contract
            )));
        col.into()
    }

    fn stats_view(&self) -> Element<'_, Message> {
        let s = Stats::of(&self.closed, self.start_balance);
        let line = |name: &'static str, value: String| {
            row![
                text(name).size(12).width(Length::FillPortion(3)),
                text(value)
                    .size(12)
                    .width(Length::FillPortion(2))
                    .align_x(Alignment::End)
            ]
        };
        let ret = if self.start_balance > 0.0 {
            s.net / self.start_balance * 100.0
        } else {
            0.0
        };
        let side = |(n, w): (usize, usize)| {
            if n == 0 {
                "-".to_owned()
            } else {
                format!("{n} ({:.0}% win)", w as f64 / n as f64 * 100.0)
            }
        };
        column![
            text("Performance").size(14).font(crate::style::UI_BOLD),
            canvas(EquityCurve(s.equity.clone()))
                .width(Length::Fill)
                .height(90),
            line("Net profit", format!("{:+.2} ({ret:+.2}%)", s.net)),
            line("Trades", s.trades.to_string()),
            line(
                "Win rate",
                format!("{:.1}%  ({}W / {}L)", s.win_rate(), s.wins, s.losses)
            ),
            line(
                "Profit factor",
                s.profit_factor()
                    .map_or_else(|| "-".to_owned(), |pf| format!("{pf:.2}"))
            ),
            line("Expectancy", format!("{:+.2}R a trade", s.expectancy_r())),
            line("Total R", format!("{:+.2}R", s.total_r)),
            line(
                "Best / worst",
                format!("{:+.2}R / {:+.2}R", s.best_r, s.worst_r)
            ),
            line(
                "Avg win / loss",
                format!(
                    "{:.2} / {:.2}",
                    if s.wins > 0 {
                        s.gross_profit / s.wins as f64
                    } else {
                        0.0
                    },
                    if s.losses > 0 {
                        s.gross_loss / s.losses as f64
                    } else {
                        0.0
                    }
                )
            ),
            line("Max drawdown", format!("{:.2}%", s.max_drawdown_pct)),
            line(
                "Win / loss streak",
                format!("{} / {}", s.max_win_streak, s.max_loss_streak)
            ),
            line("Longs", side(s.longs)),
            line("Shorts", side(s.shorts)),
            text(self.breakdown()).size(11),
        ]
        .spacing(5)
        .into()
    }

    fn journal_view(&self) -> Element<'_, Message> {
        let mut col = column![text("Journal").size(14).font(crate::style::UI_BOLD)].spacing(4);
        if self.closed.is_empty() {
            col = col.push(text("No trades yet.").size(12));
        }
        for (i, t) in self.closed.iter().enumerate().rev() {
            let color = if t.pnl >= 0.0 {
                iced::Color::from_rgb8(40, 200, 120)
            } else {
                iced::Color::from_rgb8(240, 80, 80)
            };
            col = col.push(
                column![
                    row![
                        text(format!(
                            "#{} {}",
                            i + 1,
                            if t.long { "LONG" } else { "SHORT" }
                        ))
                        .size(12)
                        .font(crate::style::UI_BOLD),
                        iced::widget::space::horizontal(),
                        text(format!("{:+.2}  {:+.2}R", t.pnl, t.r))
                            .size(12)
                            .color(color),
                    ],
                    text(format!(
                        "{}  {:.2} \u{2192} {:.2}  ({})",
                        time_text(t.opened_at),
                        t.entry,
                        t.exit,
                        t.reason
                    ))
                    .size(11),
                ]
                .spacing(1),
            );
        }
        col = col.push(text("Sessions").size(14).font(crate::style::UI_BOLD));
        let sessions = saved_sessions();
        if sessions.is_empty() {
            col = col.push(
                text("Save keeps this session (account, trades, the bar) to resume later.")
                    .size(11),
            );
        }
        for name in sessions {
            col = col.push(
                button(text(name.trim_end_matches(".json").to_owned()).size(11))
                    .padding([2, 6])
                    .style(iced::widget::button::text)
                    .on_press(Message::LoadSession(name)),
            );
        }
        col.into()
    }
}

/// The account's balance after each trade, as a line.
struct EquityCurve(Vec<f64>);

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
        }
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
        assert!(r.pending.is_some());
        r.pos = 1;
        r.on_bar(); // reaches 98: filled, stop 97, target 100
        assert!(r.pending.is_none() && r.position.is_some());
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
        assert!(s.position.is_some_and(|p| (p.entry - 101.0).abs() < 1e-9));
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
        assert!(r.position.is_some_and(|p| (p.stop - 100.0).abs() < 1e-9));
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
        let p = r.position.expect("filled");
        assert!((p.stop - 98.0).abs() < 1e-9 && (p.target - 104.0).abs() < 1e-9);
        // a long entry under the price: a buy limit, filled when the bar reaches it
        let mut r = Replay::new(full.clone(), 0, 1.0);
        r.place_bracket(true, 97.0, 95.0, 101.0);
        assert!(r.pending.is_some_and(|o| o.kind == OrderKind::Limit));
        r.pos = 1;
        r.on_bar();
        assert!(
            r.position
                .is_some_and(|p| (p.entry - 97.0).abs() < 1e-9 && (p.stop - 95.0).abs() < 1e-9)
        );
        // a short entry under the price: a sell stop
        let mut r = Replay::new(full, 0, 1.0);
        r.place_bracket(false, 97.0, 99.0, 93.0);
        assert!(
            r.pending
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
