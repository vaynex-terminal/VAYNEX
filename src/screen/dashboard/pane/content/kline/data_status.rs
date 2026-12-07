use data::chart::kline::viewport::AxisSessions;
use exchange::{TickerInfo, Timeframe, UnixMs};
use iced::Element;
use iced::widget::{button, column, container, row, scrollable, space, text};

use super::Message;

#[derive(Default)]
pub(super) struct LiveState {
    pub candle_received: Option<UnixMs>,
    pub trade_received: Option<UnixMs>,
    pub trade_at: Option<UnixMs>,
    pub trade_id: u64,
    pub trade_price: Option<exchange::unit::price::Price>,
    pub trade_applied_at: Option<std::time::Instant>,
    pub trade_latency_logged: Option<std::time::Instant>,
    pub candle_disconnected: bool,
    pub trades_disconnected: bool,
}

impl LiveState {
    pub fn description(&self, replay: bool) -> String {
        if replay {
            return "Replay · reading recorded data".into();
        }
        let line = |label, received: Option<UnixMs>, disconnected| {
            if disconnected {
                format!("{label}: reconnecting · waiting for live updates")
            } else if let Some(received) = received {
                format!("{label}: last received {} UTC", utc(received.as_u64()))
            } else {
                format!("{label}: awaiting first live update")
            }
        };
        let mut status = format!(
            "{}\n{}",
            line("Candles", self.candle_received, self.candle_disconnected),
            line("Trades", self.trade_received, self.trades_disconnected),
        );
        if let Some(at) = self.trade_at {
            let age = UnixMs::now().as_u64().saturating_sub(at.as_u64());
            status.push_str(&format!(
                "\nLast exchange trade: {} UTC · age {:.1} s",
                utc(at.as_u64()),
                age as f64 / 1000.0
            ));
        }
        status
    }
}

#[derive(Debug, Clone)]
pub struct Coverage {
    pub ticker: TickerInfo,
    candles: Vec<CandleCoverage>,
    pub(super) trade_days: Vec<chrono::NaiveDate>,
    book: Option<(u64, u64)>,
    archive_bytes: u64,
}

#[derive(Debug, Clone, Copy)]
pub struct Gap {
    pub from: u64,
    pub to: u64,
    pub(super) count: u64,
}

#[derive(Debug, Clone)]
pub(super) struct Repair {
    pub id: uuid::Uuid,
    pub timeframe: Timeframe,
    pub from: UnixMs,
    pub to: UnixMs,
    pub result: Option<String>,
}

#[derive(Debug, Clone)]
struct CandleCoverage {
    timeframe: Timeframe,
    range: Option<(u64, u64, usize)>,
    gaps: Vec<Gap>,
    closed: u64,
    days: Vec<u64>,
}

impl Coverage {
    pub(super) fn candle_days(&self, timeframe: Timeframe) -> &[u64] {
        self.candles
            .iter()
            .find(|entry| entry.timeframe == timeframe)
            .map_or(&[], |entry| entry.days.as_slice())
    }
}

fn candle_coverage(ticker: TickerInfo, timeframe: Timeframe) -> CandleCoverage {
    let bars = crate::kline_cache::load_saved(&ticker, timeframe);
    let range = bars
        .first()
        .zip(bars.last())
        .map(|(first, last)| (first.time.as_u64(), last.time.as_u64(), bars.len()));
    let sessions = AxisSessions::for_ticker(&ticker.ticker);
    let (gaps, closed) = scan_gaps(
        timeframe,
        sessions,
        bars.iter().map(|bar| bar.time.as_u64()),
    );
    let mut days: Vec<_> = bars
        .iter()
        .map(|bar| bar.time.as_u64() / 86_400_000)
        .collect();
    days.dedup();
    CandleCoverage {
        timeframe,
        range,
        gaps,
        closed,
        days,
    }
}

fn scan_gaps(
    timeframe: Timeframe,
    sessions: AxisSessions,
    times: impl Iterator<Item = u64>,
) -> (Vec<Gap>, u64) {
    let mut times = times.map(|time| timeframe.bucket_index(time)).peekable();
    let mut gaps = Vec::new();
    let mut closed = 0;
    while let Some(before) = times.next() {
        let Some(&after) = times.peek() else { break };
        let first = before + 1;
        if first >= after {
            continue;
        }
        let gap = |start, end| Gap {
            from: timeframe.bucket_start_at(start),
            to: timeframe.bucket_start_at(end),
            count: (end - start) as u64,
        };
        if sessions == AxisSessions::Continuous
            || matches!(timeframe, Timeframe::W1 | Timeframe::MN1)
        {
            gaps.push(gap(first, after));
            continue;
        }
        let mut open_start = None;
        for index in first..after {
            let timestamp = timeframe.bucket_start_at(index);
            let is_closed = sessions.scheduled_closed(timeframe, UnixMs::new(timestamp));
            if is_closed {
                closed += 1;
                if let Some(start) = open_start.take() {
                    gaps.push(gap(start, index));
                }
            } else {
                open_start.get_or_insert(index);
            }
        }
        if let Some(start) = open_start {
            gaps.push(gap(start, after));
        }
    }
    (gaps, closed)
}

pub(super) fn load(ticker: TickerInfo) -> Coverage {
    let candles = Timeframe::KLINE
        .into_iter()
        .map(|tf| candle_coverage(ticker, tf))
        .collect();
    let source = exchange::adapter::aggtrades::source_info(ticker).ticker;
    let trade_days = crate::trade_recorder::agg::cached_days(&source);
    let depth = crate::screen::dashboard::recorder::replay_depth(ticker);
    let archive = depth
        .archive
        .first()
        .zip(depth.archive.last())
        .map(|(first, last)| (first.time.as_u64(), last.time.as_u64()));
    let book = depth
        .recent
        .iter()
        .filter_map(|depth| {
            let mut quotes =
                depth.best_quotes(exchange::UnixMs::ZERO, exchange::UnixMs::new(u64::MAX));
            let first = quotes.next()?.0;
            let last = quotes.next_back().map_or(first, |quote| quote.0);
            Some((first.as_u64(), last.as_u64()))
        })
        .chain(archive)
        .reduce(|(first, last), (from, to)| (first.min(from), last.max(to)));
    Coverage {
        ticker,
        candles,
        trade_days,
        book,
        archive_bytes: crate::trade_recorder::agg::disk_usage(),
    }
}

pub(super) fn utc(ms: u64) -> String {
    chrono::DateTime::from_timestamp_millis(ms as i64)
        .map_or_else(|| "—".into(), |dt| dt.format("%Y-%m-%d %H:%M").to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts(value: &str) -> u64 {
        chrono::DateTime::parse_from_rfc3339(value)
            .unwrap()
            .timestamp_millis() as u64
    }

    #[test]
    fn converted_gold_separates_scheduled_pause_from_missing_bars() {
        let from = ts("2026-12-03T21:59:00Z");
        let to = ts("2026-12-03T23:01:00Z");
        let (gaps, closed) = scan_gaps(
            Timeframe::M1,
            AxisSessions::ConvertedGold,
            [from, to].into_iter(),
        );
        assert_eq!(closed, 60);
        assert_eq!(gaps.len(), 1);
        assert_eq!(
            (gaps[0].from, gaps[0].to, gaps[0].count),
            (to - 60_000, to, 1)
        );
        let (gaps, closed) = scan_gaps(
            Timeframe::M1,
            AxisSessions::Continuous,
            [from, to].into_iter(),
        );
        assert_eq!((gaps[0].count, closed), (61, 0));
    }

    #[test]
    fn scans_a_missing_bucket_at_every_candle_timeframe() {
        for timeframe in Timeframe::KLINE {
            let before = timeframe.bucket_start(ts("2026-12-03T00:00:00Z"));
            let missing = timeframe.next_bucket_start(before);
            let after = timeframe.next_bucket_start(missing);
            let (gaps, closed) = scan_gaps(
                timeframe,
                AxisSessions::Continuous,
                [before, after].into_iter(),
            );
            assert_eq!(closed, 0);
            assert_eq!(
                (gaps[0].from, gaps[0].to, gaps[0].count),
                (missing, after, 1),
                "{timeframe}"
            );
        }
    }
}

pub(super) fn view(
    ticker: TickerInfo,
    basis: String,
    loaded: Option<(u64, u64)>,
    loading: bool,
    coverage: Option<&Coverage>,
    active_timeframe: Option<Timeframe>,
    pending: &[(UnixMs, UnixMs, &'static str)],
    export_status: Option<&str>,
    repair: Option<&Repair>,
    replay: bool,
    expanded: Option<Timeframe>,
    diagnostics: Option<String>,
) -> Element<'static, Message> {
    let heading = row![
        text("Data status").size(15),
        space::horizontal(),
        button("Bar values").on_press(Message::ToggleBarValues),
        button("Export CSV").on_press(Message::ExportVisibleCsv),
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
    if exchange::adapter::convert::is_convert(&ticker.ticker) && !replay {
        use exchange::adapter::convert;
        let now = UnixMs::now();
        let closed = convert::cfd_closed(now.as_u64());
        let status = if closed {
            "Market closed"
        } else if convert::bookmap_reference_live_at(now) {
            "Live reference"
        } else {
            "Awaiting a fresh reference pair"
        };
        let mut reference = column![
            text(format!("CFD conversion · {status}")).size(12),
            text(format!(
                "Current price adjustment {:+.2} USD",
                convert::offset()
            ))
            .size(11),
        ]
        .spacing(3);
        if let Some(pair) = convert::last_reference_pair() {
            reference = reference
                .push(
                    text(format!(
                        "Swissquote bid {:.2} · {} UTC",
                        pair.cfd_bid,
                        utc(pair.cfd_time_ms)
                    ))
                    .size(11),
                )
                .push(
                    text(format!(
                        "Binance perpetual mid {:.2} · {} UTC",
                        pair.perpetual_mid,
                        utc(pair.perpetual_time_ms)
                    ))
                    .size(11),
                )
                .push(
                    text(format!(
                        "Last measured gap {:+.2} · projected mid vs reference {:+.2} USD",
                        pair.cfd_bid - pair.perpetual_mid,
                        pair.perpetual_mid + pair.applied_gap - pair.cfd_bid
                    ))
                    .size(11),
                );
        }
        body = body.push(reference);
    }
    let diagnostics_open = diagnostics.is_some();
    body = body.push(
        button(if diagnostics_open {
            "Hide diagnostics"
        } else {
            "Diagnostics"
        })
        .on_press(Message::ToggleDataDiagnostics),
    );
    if let Some(diagnostics) = diagnostics {
        body = body.push(text(diagnostics).size(11));
    }
    if let Some(status) = export_status {
        body = body.push(text(status.to_owned()).size(12));
    }
    if let Some(repair) = repair {
        body = body.push(
            text(format!(
                "{} · {} to {} UTC\n{}",
                repair.timeframe,
                utc(repair.from.as_u64()),
                utc(repair.to.as_u64()),
                repair.result.as_deref().unwrap_or("Repairing this range…")
            ))
            .size(12),
        );
    }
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
                    || "No recorded order book on this machine".into(),
                    |(first, last)| {
                        format!(
                            "Recorded order book: {} to {} UTC · may contain gaps",
                            utc(first),
                            utc(last)
                        )
                    },
                ))
                .size(12),
            )
            .push(
                text(format!(
                    "Tick archive (all markets): {:.1} MiB / {:.0} GiB",
                    coverage.archive_bytes as f64 / 1_048_576.0,
                    crate::trade_recorder::agg::SIZE_CAP as f64 / 1_073_741_824.0,
                ))
                .size(12),
            )
            .push(text("Local candle cache · UTC").size(13));
        let mut rows = column![].spacing(5);
        for entry in &coverage.candles {
            let tf = entry.timeframe;
            let missing: u64 = entry.gaps.iter().map(|gap| gap.count).sum();
            rows = rows.push(
                row![
                    text(tf.to_string()).size(12).width(40),
                    text(entry.range.map_or_else(
                        || "No saved candles".into(),
                        |(first, last, count)| {
                            format!("{} → {} ({count})", utc(first), utc(last))
                        }
                    ))
                    .size(12),
                ]
                .spacing(5),
            );
            if entry.range.is_some() {
                let mut summary = row![
                    text(if missing == 0 {
                        format!(
                            "      Cached range complete · {} scheduled closed",
                            entry.closed
                        )
                    } else {
                        format!(
                            "      {missing} missing in {} gaps · {} scheduled closed",
                            entry.gaps.len(),
                            entry.closed
                        )
                    })
                    .size(11)
                ]
                .spacing(5);
                if missing > 0 && !replay && expanded.or(active_timeframe) != Some(tf) {
                    summary = summary
                        .push(button("View gaps").on_press(Message::SelectDataGapTimeframe(tf)));
                }
                rows = rows.push(summary);
            }
            if !replay && expanded.or(active_timeframe) == Some(tf) {
                for gap in entry.gaps.iter().rev().take(50) {
                    let status = (Some(tf) == active_timeframe)
                        .then(|| {
                            pending
                                .iter()
                                .filter(|&&(from, to, _)| {
                                    from.as_u64() < gap.to && gap.from <= to.as_u64()
                                })
                                .max_by_key(|&&(_, _, status)| status == "Repairing")
                                .map(|&(_, _, status)| status)
                        })
                        .flatten();
                    rows = rows.push(
                        row![
                            column![
                                text(format!(
                                    "{} → {} UTC ({} missing)",
                                    utc(gap.from),
                                    utc(tf.bucket_start_at(tf.bucket_index(gap.to) - 1)),
                                    gap.count
                                ))
                                .size(11),
                                text(status.unwrap_or("Awaiting source check")).size(10),
                            ],
                            space::horizontal(),
                            button(if status == Some("Repairing") {
                                "Go"
                            } else {
                                "Go & check"
                            })
                            .on_press(Message::JumpDataGap(tf, *gap)),
                        ]
                        .spacing(4),
                    );
                }
                if entry.gaps.len() > 50 {
                    rows = rows.push(text("Showing the 50 most recent gaps").size(11));
                }
            }
        }
        body = body
            .push(
                scrollable(container(rows).padding(iced::Padding {
                    right: 14.0,
                    ..iced::Padding::ZERO
                }))
                .width(iced::Length::Fill)
                .height(240),
            )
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
