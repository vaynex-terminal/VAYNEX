//! The Strategy Tester: a Pine strategy's full results in its settings (Report tab).
//!
//! Next to the strategy, the same trades are replayed from random bars (same sides,
//! sizes and holding times, entry at the bar's open, exit at the close of the bar it
//! closed on): a strategy is only worth something if it clearly beats that.

use super::replay::EquityCurve;
use iced::widget::{canvas, column, container, row, scrollable, text};
use iced::{Element, Length};
use indicator_engine::{StrategyReport, StrategyTrade};
use std::sync::Arc;

/// Chart bars the report needs: (open time ms, open, close), by chart index.
pub(super) struct ReportBars {
    pub bars: Vec<(u64, f64, f64)>,
    /// Chart index = script bar + shift.
    pub shift: i64,
}

impl ReportBars {
    fn at(&self, script_bar: i64) -> Option<(u64, f64, f64)> {
        let index = usize::try_from(script_bar + self.shift).ok()?;
        self.bars.get(index).copied()
    }

    fn time(&self, script_bar: i64) -> String {
        self.at(script_bar)
            .and_then(|(time, _, _)| chrono::DateTime::from_timestamp_millis(time as i64))
            .map_or_else(
                || format!("bar {script_bar}"),
                |t| t.format("%Y-%m-%d %H:%M").to_string(),
            )
    }
}

#[derive(Default, Clone, Copy)]
struct Stats {
    trades: usize,
    wins: usize,
    net: f64,
    gross_win: f64,
    gross_loss: f64,
    largest_win: f64,
    largest_loss: f64,
    max_losing_streak: usize,
    bars_held: i64,
}

impl Stats {
    fn of<'a>(trades: impl Iterator<Item = &'a StrategyTrade>) -> Self {
        let mut s = Self::default();
        let mut streak = 0;
        for t in trades {
            s.trades += 1;
            s.net += t.profit;
            s.bars_held += (t.exit_bar - t.entry_bar).max(0);
            if t.profit > 0.0 {
                s.wins += 1;
                s.gross_win += t.profit;
                s.largest_win = s.largest_win.max(t.profit);
                streak = 0;
            } else {
                s.gross_loss -= t.profit;
                s.largest_loss = s.largest_loss.min(t.profit);
                streak += 1;
                s.max_losing_streak = s.max_losing_streak.max(streak);
            }
        }
        s
    }

    fn win_rate(&self) -> Option<f64> {
        (self.trades > 0).then(|| self.wins as f64 / self.trades as f64 * 100.0)
    }

    fn profit_factor(&self) -> Option<f64> {
        (self.gross_loss > 0.0).then(|| self.gross_win / self.gross_loss)
    }

    fn avg(total: f64, n: usize) -> Option<f64> {
        (n > 0).then(|| total / n as f64)
    }
}

/// The same trades from random bars: (average win rate %, average net), over many draws.
fn random_baseline(report: &StrategyReport, bars: &ReportBars) -> Option<(f64, f64, usize)> {
    let count = bars.bars.len();
    if report.trades.is_empty() || count < 10 {
        return None;
    }
    let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut next = move |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    const DRAWS: usize = 200;
    let (mut win_rate, mut net, mut used) = (0.0, 0.0, 0);
    for _ in 0..DRAWS {
        let (mut wins, mut n, mut total) = (0usize, 0usize, 0.0);
        for t in &report.trades {
            let held = (t.exit_bar - t.entry_bar).max(0) as usize;
            if held + 1 >= count {
                continue;
            }
            let start = next(count - held);
            let (_, open, _) = bars.bars[start];
            let (_, _, close) = bars.bars[start + held];
            let profit = t.side * t.qty * (close - open);
            n += 1;
            wins += usize::from(profit > 0.0);
            total += profit;
        }
        if n > 0 {
            win_rate += wins as f64 / n as f64 * 100.0;
            net += total;
            used += 1;
        }
    }
    (used > 0).then(|| (win_rate / used as f64, net / used as f64, DRAWS))
}

fn money(v: f64) -> String {
    if v >= 0.0 {
        format!("+{v:.2}")
    } else {
        format!("{v:.2}")
    }
}

fn opt(v: Option<f64>, f: impl Fn(f64) -> String) -> String {
    v.map_or_else(|| "—".to_owned(), f)
}

fn kv<'a, M: 'a>(label: &str, value: String) -> Element<'a, M> {
    row![
        text(label.to_owned()).size(11).width(Length::Fill),
        text(value).size(11).font(iced::Font::MONOSPACE),
    ]
    .spacing(8)
    .into()
}

fn section<'a, M: 'a>(title: &str, body: Element<'a, M>) -> Element<'a, M> {
    crate::widget::inspector::modal_container(
        column![
            text(title.to_owned())
                .size(11)
                .style(crate::style::text_color::muted),
            body
        ]
        .spacing(6),
    )
}

pub(super) fn view<'a, M: 'a>(report: Arc<StrategyReport>, bars: ReportBars) -> Element<'a, M> {
    let all = Stats::of(report.trades.iter());
    let long = Stats::of(report.trades.iter().filter(|t| t.side > 0.0));
    let short = Stats::of(report.trades.iter().filter(|t| t.side < 0.0));
    let capital = report.initial_capital.max(1e-9);

    let mut equity = vec![report.initial_capital];
    for t in &report.trades {
        equity.push(equity.last().copied().unwrap_or(0.0) + t.profit);
    }
    let buy_hold = (report.first_close.is_finite() && report.first_close > 0.0)
        .then(|| (report.last_close / report.first_close - 1.0) * 100.0);

    let overview = column![
        canvas(EquityCurve(equity)).width(Length::Fill).height(110),
        kv(
            "Net profit",
            format!("{}  ({:+.2}%)", money(all.net), all.net / capital * 100.0)
        ),
        kv(
            "Max drawdown",
            format!(
                "{:.2}  ({:.2}%)",
                report.max_drawdown,
                report.max_drawdown / capital * 100.0
            )
        ),
        kv("Buy & hold", opt(buy_hold, |v| format!("{v:+.2}%"))),
        kv("Open P&L", money(report.open_profit)),
        kv("Position", format!("{:+}", report.position)),
    ]
    .spacing(4);

    let side_rows = |label: &str, s: Stats| -> Element<'a, M> {
        column![
            text(label.to_owned()).size(11),
            kv(
                "Trades / win rate",
                format!(
                    "{}  /  {}",
                    s.trades,
                    opt(s.win_rate(), |v| format!("{v:.1}%"))
                )
            ),
            kv("Net profit", money(s.net)),
            kv(
                "Profit factor",
                opt(s.profit_factor(), |v| format!("{v:.2}"))
            ),
            kv("Avg trade", opt(Stats::avg(s.net, s.trades), money)),
            kv(
                "Avg win / avg loss",
                format!(
                    "{} / {}",
                    opt(Stats::avg(s.gross_win, s.wins), money),
                    opt(Stats::avg(-s.gross_loss, s.trades - s.wins), money)
                )
            ),
            kv(
                "Largest win / loss",
                format!("{} / {}", money(s.largest_win), money(s.largest_loss))
            ),
            kv("Max losing streak", s.max_losing_streak.to_string()),
            kv(
                "Avg bars held",
                opt(Stats::avg(s.bars_held as f64, s.trades), |v| format!(
                    "{v:.1}"
                ))
            ),
        ]
        .spacing(3)
        .into()
    };

    let baseline: Element<'a, M> = match random_baseline(&report, &bars) {
        Some((win, net, draws)) => column![
            kv(
                "Strategy win rate",
                opt(all.win_rate(), |v| format!("{v:.1}%"))
            ),
            kv("Random bars win rate", format!("{win:.1}%")),
            kv("Strategy net", money(all.net)),
            kv("Random bars net (avg)", money(net)),
            text(format!(
                "The same trades (side, size, bars held) from random bars, {draws} draws, no costs. Past results; not a signal."
            ))
            .size(10)
            .style(crate::style::text_color::muted),
        ]
        .spacing(3)
        .into(),
        None => text("Not enough trades or bars to compare.")
            .size(11)
            .into(),
    };

    let mut list = column![].spacing(2);
    for (n, t) in report.trades.iter().enumerate().rev().take(300) {
        let side = if t.side > 0.0 { "Long " } else { "Short" };
        let color = if t.profit > 0.0 {
            iced::Color::from_rgb8(38, 166, 154)
        } else {
            iced::Color::from_rgb8(239, 83, 80)
        };
        list = list.push(
            column![
                row![
                    text(format!("#{} {side} {}", n + 1, t.entry_id))
                        .size(11)
                        .width(Length::Fill),
                    text(money(t.profit))
                        .size(11)
                        .font(iced::Font::MONOSPACE)
                        .color(color),
                ],
                text(format!(
                    "{} @ {}  →  {} @ {}{}",
                    bars.time(t.entry_bar),
                    t.entry_price,
                    bars.time(t.exit_bar),
                    t.exit_price,
                    if t.exit_comment.is_empty() {
                        String::new()
                    } else {
                        format!("  ({})", t.exit_comment)
                    }
                ))
                .size(10)
                .style(crate::style::text_color::muted),
                text(format!(
                    "qty {}  run-up {}  drawdown {}",
                    t.qty,
                    money(t.run_up),
                    money(t.drawdown)
                ))
                .size(10)
                .style(crate::style::text_color::muted),
            ]
            .spacing(1),
        );
    }
    if report.trades.len() > 300 {
        list = list.push(
            text(format!("… {} older trades", report.trades.len() - 300))
                .size(10)
                .style(crate::style::text_color::muted),
        );
    }
    if report.trades.is_empty() {
        list = list.push(text("No closed trades yet.").size(11));
    }

    column![
        section("OVERVIEW", overview.into()),
        section(
            "PERFORMANCE",
            column![
                side_rows("All", all),
                side_rows("Long", long),
                side_rows("Short", short)
            ]
            .spacing(10)
            .into()
        ),
        section("VS RANDOM ENTRIES", baseline),
        section(
            "TRADES (newest first)",
            container(scrollable(list).height(Length::Fixed(260.0)))
                .width(Length::Fill)
                .into()
        ),
    ]
    .spacing(crate::widget::inspector::MODAL_SECTION_SPACING)
    .into()
}
