use exchange::{TickerInfo, Timeframe};
use iced::Element;
use iced::widget::{button, column, container, row, scrollable, space, text};

use super::Message;

#[derive(Debug, Clone)]
pub struct Coverage {
    pub ticker: TickerInfo,
    candles: Vec<(Timeframe, Option<(u64, u64, usize)>)>,
    trade_days: Vec<chrono::NaiveDate>,
    book: Option<(u64, u64)>,
}

pub(super) fn load(ticker: TickerInfo) -> Coverage {
    let candles = Timeframe::KLINE
        .into_iter()
        .map(|tf| (tf, crate::kline_cache::saved_coverage(&ticker, tf)))
        .collect();
    let source = exchange::adapter::aggtrades::source_info(ticker).ticker;
    let trade_days = crate::trade_recorder::agg::cached_days(&source);
    let book = crate::screen::dashboard::recorder::replay_depth(ticker).and_then(|depth| {
        let mut quotes = depth.best_quotes(exchange::UnixMs::ZERO, exchange::UnixMs::new(u64::MAX));
        let first = quotes.next()?.0;
        Some((
            first.as_u64(),
            quotes.next_back().map_or(first, |quote| quote.0).as_u64(),
        ))
    });
    Coverage {
        ticker,
        candles,
        trade_days,
        book,
    }
}

fn utc(ms: u64) -> String {
    chrono::DateTime::from_timestamp_millis(ms as i64)
        .map_or_else(|| "—".into(), |dt| dt.format("%Y-%m-%d %H:%M").to_string())
}

pub(super) fn view(
    ticker: TickerInfo,
    basis: String,
    loaded: Option<(u64, u64)>,
    loading: bool,
    coverage: Option<&Coverage>,
) -> Element<'static, Message> {
    let heading = row![
        text("Data status").size(15),
        space::horizontal(),
        button("Bar values").on_press(Message::ToggleBarValues),
        button("×").on_press(Message::ToggleDataStatus)
    ]
    .spacing(6);
    let mut body = column![
        heading,
        text(format!(
            "{} · {} · {basis}",
            ticker.ticker,
            ticker.exchange()
        ))
        .size(12),
        text(if loading {
            "Chart history is loading"
        } else {
            "Chart history request idle"
        })
        .size(12),
        text(loaded.map_or_else(
            || "No candles loaded on this chart".into(),
            |(first, last)| { format!("Chart loaded: {} to {} UTC", utc(first), utc(last)) }
        ))
        .size(12),
    ]
    .spacing(7);
    if let Some(coverage) = coverage {
        let trades = coverage.trade_days.first().zip(coverage.trade_days.last());
        body = body
            .push(
                text(trades.map_or_else(
                    || "No Binance tick archive on disk".into(),
                    |(first, last)| {
                        format!(
                            "Tick files: {first} to {last} UTC · {} recorded days (may be partial)",
                            coverage.trade_days.len()
                        )
                    },
                ))
                .size(12),
            )
            .push(
                text(coverage.book.map_or_else(
                    || "No recorded order book for the default depth resolution".into(),
                    |(first, last)| {
                        format!("Recorded order book: {} to {} UTC", utc(first), utc(last))
                    },
                ))
                .size(12),
            )
            .push(text("Local candle cache · UTC · dates can include gaps").size(13));
        let mut rows = column![].spacing(5);
        for &(tf, range) in &coverage.candles {
            rows = rows.push(
                row![
                    text(tf.to_string()).size(12).width(40),
                    text(range.map_or_else(
                        || "No saved candles".into(),
                        |(first, last, count)| {
                            format!("{}  →  {}    ({count})", utc(first), utc(last))
                        }
                    ))
                    .size(12),
                ]
                .spacing(5),
            );
        }
        body = body
            .push(scrollable(rows).height(240))
            .push(button("Recheck local data").on_press(Message::RefreshDataStatus));
    } else {
        body = body.push(text("Checking local data…").size(12));
    }
    container(body)
        .padding(12)
        .width(430)
        .style(crate::style::chart_modal)
        .into()
}
