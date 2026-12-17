//! Pine strategies: TradingView's broker emulator, simplified to what scripts
//! observe — orders fill on the next bar (or this bar's close with
//! `process_orders_on_close`), limit / stop prices along the bar's assumed path
//! (open, the nearer extreme, the other extreme, close).

use super::value::V;
use crate::frame::{DrawAlign, DrawCell, DrawTable, MarkerOutput, StrategyReport, StrategyTrade};
use crate::scene::Color;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum QtyType {
    Fixed,
    Cash,
    Percent,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CommissionType {
    Percent,
    CashPerContract,
    CashPerOrder,
}

#[derive(Debug, Clone)]
pub struct StrategySpec {
    pub initial_capital: f64,
    pub qty_type: QtyType,
    pub qty_value: f64,
    pub pyramiding: usize,
    pub commission_type: CommissionType,
    pub commission_value: f64,
    pub process_on_close: bool,
    pub slippage_ticks: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Op {
    Entry,
    Order,
    Exit,
    Close,
    CloseAll,
    Cancel,
    CancelAll,
}

pub fn signature(name: &str) -> Option<(Op, &'static [&'static str])> {
    Some(match name {
        "strategy.entry" => (
            Op::Entry,
            &[
                "id",
                "direction",
                "qty",
                "limit",
                "stop",
                "oca_name",
                "oca_type",
                "comment",
                "alert_message",
                "disable_alert",
            ],
        ),
        "strategy.order" => (
            Op::Order,
            &[
                "id",
                "direction",
                "qty",
                "limit",
                "stop",
                "oca_name",
                "oca_type",
                "comment",
                "alert_message",
                "disable_alert",
            ],
        ),
        "strategy.exit" => (
            Op::Exit,
            &[
                "id",
                "from_entry",
                "qty",
                "qty_percent",
                "profit",
                "limit",
                "loss",
                "stop",
                "trail_price",
                "trail_points",
                "trail_offset",
                "oca_name",
                "comment",
                "comment_profit",
                "comment_loss",
                "comment_trailing",
                "alert_message",
                "alert_profit",
                "alert_loss",
                "alert_trailing",
                "disable_alert",
            ],
        ),
        "strategy.close" => (
            Op::Close,
            &[
                "id",
                "comment",
                "qty",
                "qty_percent",
                "alert_message",
                "immediately",
                "disable_alert",
            ],
        ),
        "strategy.close_all" => (
            Op::CloseAll,
            &["comment", "alert_message", "immediately", "disable_alert"],
        ),
        "strategy.cancel" => (Op::Cancel, &["id"]),
        "strategy.cancel_all" => (Op::CancelAll, &[]),
        _ => return None,
    })
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Var {
    PositionSize,
    PositionAvgPrice,
    Equity,
    NetProfit,
    OpenProfit,
    ClosedTrades,
    OpenTrades,
    WinTrades,
    LossTrades,
    EvenTrades,
    InitialCapital,
    GrossProfit,
    GrossLoss,
    MaxDrawdown,
    PositionEntryName,
}

pub fn variable(name: &str) -> Option<Var> {
    Some(match name {
        "strategy.position_size" => Var::PositionSize,
        "strategy.position_avg_price" => Var::PositionAvgPrice,
        "strategy.equity" => Var::Equity,
        "strategy.netprofit" => Var::NetProfit,
        "strategy.openprofit" => Var::OpenProfit,
        "strategy.closedtrades" => Var::ClosedTrades,
        "strategy.opentrades" => Var::OpenTrades,
        "strategy.wintrades" => Var::WinTrades,
        "strategy.losstrades" => Var::LossTrades,
        "strategy.eventrades" => Var::EvenTrades,
        "strategy.initial_capital" => Var::InitialCapital,
        "strategy.grossprofit" => Var::GrossProfit,
        "strategy.grossloss" => Var::GrossLoss,
        "strategy.max_drawdown" => Var::MaxDrawdown,
        "strategy.position_entry_name" => Var::PositionEntryName,
        _ => return None,
    })
}

#[derive(Debug, Clone)]
struct Order {
    id: String,
    kind: OrderKind,
    /// +1 long / -1 short (entries and orders).
    side: f64,
    qty: Option<f64>,
    limit: Option<f64>,
    stop: Option<f64>,
    comment: String,
}

#[derive(Debug, Clone)]
enum OrderKind {
    Entry,
    Order,
    /// Exit of the entries named `from` ("" = all), with absolute limit / stop prices or
    /// profit / loss distances in ticks from each entry.
    Exit {
        from: String,
        profit: Option<f64>,
        loss: Option<f64>,
        qty_percent: f64,
    },
    /// Market close of entries named `from` ("" = all).
    Close {
        from: String,
        qty_percent: f64,
    },
}

#[derive(Debug, Clone)]
struct Lot {
    id: String,
    side: f64,
    qty: f64,
    price: f64,
    bar: i64,
    /// Entry commission not yet charged to a closed trade.
    commission: f64,
    /// Most favourable / adverse price seen while open.
    best: f64,
    worst: f64,
}

type Trade = StrategyTrade;

#[derive(Debug, Clone)]
pub struct StrategyState {
    spec: StrategySpec,
    orders: Vec<Order>,
    lots: Vec<Lot>,
    trades: Vec<Trade>,
    net: f64,
    gross_profit: f64,
    gross_loss: f64,
    peak: f64,
    max_drawdown: f64,
    last_close: f64,
    first_close: f64,
    pub fills: Vec<MarkerOutput>,
}

impl StrategyState {
    pub fn new(spec: StrategySpec) -> Self {
        Self {
            peak: spec.initial_capital,
            spec,
            orders: Vec::new(),
            lots: Vec::new(),
            trades: Vec::new(),
            net: 0.0,
            gross_profit: 0.0,
            gross_loss: 0.0,
            max_drawdown: 0.0,
            last_close: f64::NAN,
            first_close: f64::NAN,
            fills: Vec::new(),
        }
    }

    fn position(&self) -> f64 {
        self.lots.iter().map(|l| l.side * l.qty).sum()
    }

    fn avg_price(&self) -> f64 {
        let qty: f64 = self.lots.iter().map(|l| l.qty).sum();
        if qty == 0.0 {
            return f64::NAN;
        }
        self.lots.iter().map(|l| l.qty * l.price).sum::<f64>() / qty
    }

    fn open_profit(&self) -> f64 {
        if !self.last_close.is_finite() {
            return 0.0;
        }
        self.lots
            .iter()
            .map(|l| l.side * l.qty * (self.last_close - l.price))
            .sum()
    }

    fn equity(&self) -> f64 {
        self.spec.initial_capital + self.net + self.open_profit()
    }

    pub fn get(&self, var: Var) -> V {
        match var {
            Var::PositionSize => V::float(self.position()),
            Var::PositionAvgPrice => V::float(self.avg_price()),
            Var::Equity => V::float(self.equity()),
            Var::NetProfit => V::float(self.net),
            Var::OpenProfit => V::float(self.open_profit()),
            Var::ClosedTrades => V::Int(self.trades.len() as i64),
            Var::OpenTrades => V::Int(self.lots.len() as i64),
            Var::WinTrades => V::Int(self.trades.iter().filter(|t| t.profit > 0.0).count() as i64),
            Var::LossTrades => V::Int(self.trades.iter().filter(|t| t.profit < 0.0).count() as i64),
            Var::EvenTrades => {
                V::Int(self.trades.iter().filter(|t| t.profit == 0.0).count() as i64)
            }
            Var::InitialCapital => V::float(self.spec.initial_capital),
            Var::GrossProfit => V::float(self.gross_profit),
            Var::GrossLoss => V::float(self.gross_loss),
            Var::MaxDrawdown => V::float(self.max_drawdown),
            Var::PositionEntryName => V::str(self.lots.first().map_or("", |l| l.id.as_str())),
        }
    }

    fn default_qty(&self, price: f64) -> f64 {
        match self.spec.qty_type {
            QtyType::Fixed => self.spec.qty_value,
            QtyType::Cash => self.spec.qty_value / price,
            QtyType::Percent => self.equity() * self.spec.qty_value / 100.0 / price,
        }
    }

    fn commission(&self, qty: f64, price: f64) -> f64 {
        match self.spec.commission_type {
            CommissionType::Percent => qty * price * self.spec.commission_value / 100.0,
            CommissionType::CashPerContract => qty * self.spec.commission_value,
            CommissionType::CashPerOrder => self.spec.commission_value,
        }
    }

    /// A strategy.* call of the script.
    pub fn call(&mut self, op: Op, args: &[V]) {
        let text = |i: usize| args.get(i).and_then(V::as_str).unwrap_or("").to_owned();
        let num = |i: usize| args.get(i).map(V::f).filter(|v| v.is_finite());
        let side = |i: usize| {
            if args.get(i).and_then(V::as_str) == Some("strategy.short") {
                -1.0
            } else {
                1.0
            }
        };
        match op {
            Op::Entry | Op::Order => {
                let id = text(0);
                self.orders.retain(|o| {
                    !(o.id == id && matches!(o.kind, OrderKind::Entry | OrderKind::Order))
                });
                self.orders.push(Order {
                    id,
                    kind: if op == Op::Entry {
                        OrderKind::Entry
                    } else {
                        OrderKind::Order
                    },
                    side: side(1),
                    qty: num(2),
                    limit: num(3),
                    stop: num(4),
                    comment: text(7),
                });
            }
            Op::Exit => {
                let id = text(0);
                self.orders
                    .retain(|o| !(o.id == id && matches!(o.kind, OrderKind::Exit { .. })));
                self.orders.push(Order {
                    id,
                    kind: OrderKind::Exit {
                        from: text(1),
                        profit: num(4),
                        loss: num(6),
                        qty_percent: num(3).unwrap_or(100.0),
                    },
                    side: 0.0,
                    qty: num(2),
                    limit: num(5),
                    stop: num(7),
                    comment: text(12),
                });
            }
            Op::Close => self.orders.push(Order {
                id: text(0),
                kind: OrderKind::Close {
                    from: text(0),
                    qty_percent: num(3).unwrap_or(100.0),
                },
                side: 0.0,
                qty: num(2),
                limit: None,
                stop: None,
                comment: text(1),
            }),
            Op::CloseAll => self.orders.push(Order {
                id: "Close all".to_owned(),
                kind: OrderKind::Close {
                    from: String::new(),
                    qty_percent: 100.0,
                },
                side: 0.0,
                qty: None,
                limit: None,
                stop: None,
                comment: text(0),
            }),
            Op::Cancel => {
                let id = text(0);
                self.orders.retain(|o| o.id != id);
            }
            Op::CancelAll => self.orders.clear(),
        }
    }

    fn close_lots(
        &mut self,
        from: &str,
        fraction: f64,
        price: f64,
        bar: i64,
        time_index: usize,
        comment: &str,
    ) -> bool {
        let mut closed_any = false;
        let mut kept = Vec::new();
        for mut lot in std::mem::take(&mut self.lots) {
            if !from.is_empty() && lot.id != from {
                kept.push(lot);
                continue;
            }
            let qty = lot.qty * fraction.clamp(0.0, 1.0);
            if qty <= 0.0 {
                kept.push(lot);
                continue;
            }
            let profit = lot.side * qty * (price - lot.price) - self.commission(qty, price);
            self.net += profit;
            // the trade carries its share of the entry commission (already in net)
            let share = lot.commission * (qty / lot.qty);
            lot.commission -= share;
            let trade_profit = profit - share;
            if trade_profit >= 0.0 {
                self.gross_profit += trade_profit;
            } else {
                self.gross_loss -= trade_profit;
            }
            let (best, worst) = if lot.side > 0.0 {
                (lot.best.max(price), lot.worst.min(price))
            } else {
                (lot.best.min(price), lot.worst.max(price))
            };
            self.trades.push(Trade {
                entry_id: lot.id.clone(),
                exit_comment: comment.to_owned(),
                side: lot.side,
                qty,
                entry_bar: lot.bar,
                entry_price: lot.price,
                exit_bar: bar,
                exit_price: price,
                profit: trade_profit,
                run_up: (lot.side * qty * (best - lot.price)).max(0.0),
                drawdown: (lot.side * qty * (worst - lot.price)).min(0.0),
            });
            closed_any = true;
            lot.qty -= qty;
            if lot.qty > 1e-12 {
                kept.push(lot);
            }
        }
        self.lots = kept;
        if closed_any {
            self.fills.push(MarkerOutput {
                id: "strategy".to_owned(),
                value: Some(price),
                color: Some(Color(0xffb0_b0b0)),
                text: Some(if comment.is_empty() {
                    "Close".to_owned()
                } else {
                    comment.to_owned()
                }),
            });
        }
        let _ = time_index;
        closed_any
    }

    fn open(&mut self, order: &Order, price: f64, bar: i64) {
        let position = self.position();
        if position != 0.0
            && position.signum() != order.side
            && matches!(order.kind, OrderKind::Entry)
        {
            // an entry against the position reverses it
            self.close_lots("", 1.0, price, bar, 0, "Reverse");
        }
        // pyramiding: entries allowed in one direction (0 = one)
        let same = self.lots.iter().filter(|l| l.side == order.side).count();
        if matches!(order.kind, OrderKind::Entry) && same >= self.spec.pyramiding.max(1) {
            return;
        }
        let qty = order.qty.unwrap_or_else(|| self.default_qty(price));
        if !(qty > 0.0) {
            return;
        }
        let commission = self.commission(qty, price);
        self.net -= commission;
        self.lots.push(Lot {
            id: order.id.clone(),
            side: order.side,
            qty,
            price,
            bar,
            commission,
            best: price,
            worst: price,
        });
        self.fills.push(MarkerOutput {
            id: "strategy".to_owned(),
            value: Some(price),
            color: Some(Color(if order.side > 0.0 {
                0xff26_a69a
            } else {
                0xffef_5350
            })),
            text: Some(if order.comment.is_empty() {
                order.id.clone()
            } else {
                order.comment.clone()
            }),
        });
    }

    /// Fill what can fill on this bar. `only_market` = at the close (process_orders_on_close).
    pub fn fill(
        &mut self,
        open: f64,
        high: f64,
        low: f64,
        close: f64,
        bar: i64,
        tick: f64,
        at_close: bool,
    ) {
        if !open.is_finite() || !close.is_finite() {
            return;
        }
        if !at_close && high.is_finite() && low.is_finite() {
            // lots open at this bar's open saw its whole range
            for lot in &mut self.lots {
                if lot.side > 0.0 {
                    lot.best = lot.best.max(high);
                    lot.worst = lot.worst.min(low);
                } else {
                    lot.best = lot.best.min(low);
                    lot.worst = lot.worst.max(high);
                }
            }
        }
        let path: Vec<f64> = if at_close {
            vec![close]
        } else if (high - open).abs() < (open - low).abs() {
            vec![open, high, low, close]
        } else {
            vec![open, low, high, close]
        };
        let slip = self.spec.slippage_ticks * tick;
        let orders = std::mem::take(&mut self.orders);
        let mut remaining = Vec::new();
        for order in orders {
            let filled = match &order.kind {
                OrderKind::Close { from, qty_percent } => {
                    let price = path[0];
                    let any = self.lots.iter().any(|l| from.is_empty() || &l.id == from);
                    if any {
                        self.close_lots(from, qty_percent / 100.0, price, bar, 0, &order.comment);
                    }
                    true
                }
                OrderKind::Exit {
                    from,
                    profit,
                    loss,
                    qty_percent,
                } => {
                    let lots: Vec<Lot> = self
                        .lots
                        .iter()
                        .filter(|l| from.is_empty() || &l.id == from)
                        .cloned()
                        .collect();
                    if lots.is_empty() {
                        // waits for its entry (Pine keeps exit orders until they can apply)
                        false
                    } else {
                        let side = lots[0].side;
                        let entry = lots[0].price;
                        let target = order.limit.or(profit.map(|p| entry + side * p * tick));
                        let protect = order.stop.or(loss.map(|l| entry - side * l * tick));
                        let mut hit = None;
                        for pair in path
                            .windows(2)
                            .chain(std::iter::once(&[path[0], path[0]][..]))
                        {
                            let (a, b) = (pair[0], pair[1]);
                            let (lo, hi) = (a.min(b), a.max(b));
                            for level in [target, protect].into_iter().flatten() {
                                if level >= lo && level <= hi {
                                    hit = Some(level);
                                    break;
                                }
                            }
                            if hit.is_some() {
                                break;
                            }
                        }
                        // gaps through the level fill at the open
                        if hit.is_none() {
                            let o = path[0];
                            if target.is_some_and(|t| if side > 0.0 { o >= t } else { o <= t })
                                || protect.is_some_and(|s| if side > 0.0 { o <= s } else { o >= s })
                            {
                                hit = Some(o);
                            }
                        }
                        match hit {
                            Some(price) => {
                                self.close_lots(
                                    from,
                                    qty_percent / 100.0,
                                    price - side * slip,
                                    bar,
                                    0,
                                    &order.comment,
                                );
                                true
                            }
                            None => false,
                        }
                    }
                }
                OrderKind::Entry | OrderKind::Order => {
                    let price = match (order.limit, order.stop) {
                        (None, None) => Some(path[0] + order.side * slip),
                        (limit, stop) => {
                            let mut hit = None;
                            for pair in path.windows(2) {
                                let (lo, hi) = (pair[0].min(pair[1]), pair[0].max(pair[1]));
                                for level in [limit, stop].into_iter().flatten() {
                                    if level >= lo && level <= hi {
                                        hit = Some(level);
                                        break;
                                    }
                                }
                                if hit.is_some() {
                                    break;
                                }
                            }
                            hit
                        }
                    };
                    match price {
                        Some(price) => {
                            if matches!(order.kind, OrderKind::Order) {
                                let position = self.position();
                                if position != 0.0 && position.signum() != order.side {
                                    self.close_lots("", 1.0, price, bar, 0, &order.comment);
                                    true
                                } else {
                                    self.open(&order, price, bar);
                                    true
                                }
                            } else {
                                self.open(&order, price, bar);
                                true
                            }
                        }
                        None => false,
                    }
                }
            };
            if !filled {
                remaining.push(order);
            }
        }
        self.orders = remaining;
        self.last_close = close;
        let equity = self.equity();
        self.peak = self.peak.max(equity);
        self.max_drawdown = self.max_drawdown.max(self.peak - equity);
    }

    pub fn mark(&mut self, close: f64) {
        if close.is_finite() {
            if !self.first_close.is_finite() {
                self.first_close = close;
            }
            self.last_close = close;
        }
    }

    /// Everything the Strategy Tester shows.
    pub fn report(&self) -> StrategyReport {
        StrategyReport {
            initial_capital: self.spec.initial_capital,
            trades: self.trades.clone(),
            open_profit: self.open_profit(),
            position: self.position(),
            max_drawdown: self.max_drawdown,
            first_close: self.first_close,
            last_close: self.last_close,
        }
    }

    /// The results panel (TradingView's Strategy Tester summary).
    pub fn table(&self) -> DrawTable {
        let wins = self.trades.iter().filter(|t| t.profit > 0.0).count();
        let total = self.trades.len();
        let rows = [
            (
                "Net profit",
                format!(
                    "{:+.2} ({:+.2}%)",
                    self.net,
                    self.net / self.spec.initial_capital * 100.0
                ),
            ),
            ("Closed trades", total.to_string()),
            (
                "Percent profitable",
                if total > 0 {
                    format!("{:.1}%", wins as f64 / total as f64 * 100.0)
                } else {
                    "—".to_owned()
                },
            ),
            (
                "Profit factor",
                if self.gross_loss > 0.0 {
                    format!("{:.3}", self.gross_profit / self.gross_loss)
                } else {
                    "—".to_owned()
                },
            ),
            ("Max drawdown", format!("{:.2}", self.max_drawdown)),
            ("Open P&L", format!("{:+.2}", self.open_profit() + 0.0)),
            ("Position", {
                let position = self.position();
                if position == 0.0 {
                    "0".to_owned()
                } else {
                    format!("{position:+}")
                }
            }),
        ];
        let cell = |column: usize, row: usize, text: String, color: u32| DrawCell {
            column,
            row,
            columns: 1,
            rows: 1,
            text,
            text_color: Some(Color(color)),
            bg: None,
            size: 11.0,
            halign: if column == 0 {
                DrawAlign::Left
            } else {
                DrawAlign::Right
            },
            valign: DrawAlign::Center,
            mono: true,
            width: 0.0,
            height: 0.0,
            link: None,
        };
        let mut cells = Vec::new();
        for (row, (name, value)) in rows.iter().enumerate() {
            cells.push(cell(0, row, (*name).to_owned(), 0xffb2_b5be));
            let color = if row == 0 {
                if self.net >= 0.0 {
                    0xff26_a69a
                } else {
                    0xffef_5350
                }
            } else {
                0xffe0_e3eb
            };
            cells.push(cell(1, row, value.clone(), color));
        }
        DrawTable {
            position: 8,
            columns: 2,
            rows: rows.len(),
            bg: Some(Color(0xcc13_1722)),
            frame_color: Some(Color(0xff36_3a45)),
            frame_width: 1.0,
            border_color: None,
            border_width: 0.0,
            cells,
            scroll: None,
            collapse: Vec::new(),
        }
    }
}
