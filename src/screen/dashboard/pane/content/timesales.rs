use crate::gold_venues::Market;
use crate::style;
use data::config::theme::{darken, lighten};
use data::config::timezone::TimeLabelKind;
pub use data::panel::timesales::Config;
use data::panel::timesales::{
    HistAgg, HistAggValues, StackedBar, TapeTrade, TickerDisplay, TimeFormat, prune_trades,
};
use data::tickers_table::market_suffix;
use exchange::unit::Qty;
use exchange::{TickerInfo, Trade, UnixMs, unit::qty::volume_size_unit};

use iced::widget::canvas::{self, Canvas, Text};
use iced::{
    Alignment, Element, Event, Length, Point, Rectangle, Renderer, Size, Theme, mouse, padding,
    widget::{center, column, container, row, text},
};
use std::collections::VecDeque;
use std::time::Instant;

const TEXT_SIZE: iced::Pixels = iced::Pixels(style::text_size::SMALL);
const METRICS_HEIGHT_COMPACT: f32 = 8.0;
const METRICS_HEIGHT_FULL: f32 = 18.0;
const TRADE_ROW_HEIGHT: f32 = 17.0;
const TAPE_HEADER_HEIGHT: f32 = 24.0;
const COLUMN_PADDING: f32 = 8.0;
const COLUMN_GAP: f32 = 8.0;
const TICKER_LABEL_GAP: f32 = 4.0;

const CHAR_WIDTH: f32 = TEXT_SIZE.0 * 0.65;

const MINUTE_MS: u64 = 60_000;
/// Buy / sell volume windows above the tape, in minutes.
const FLOW_WINDOWS: [(u64, &str); 4] = [(1, "1m"), (5, "5m"), (15, "15m"), (60, "1h")];

#[derive(Debug, Clone, Copy)]
pub enum Message {
    Scrolled(f32),
    ResetScroll,
    Invalidate(Option<Instant>),
}

impl TimeAndSales {
    pub fn update(&mut self, message: Message) {
        match message {
            Message::Scrolled(delta) => self.scroll(delta),
            Message::ResetScroll => self.reset_scroll(),
            Message::Invalidate(now) => self.invalidate(now),
        }
    }

    fn scroll(&mut self, delta: f32) {
        self.scroll_offset -= delta;
        self.clamp_scroll_to_filter();
        self.sync_pause_with_scroll();
        self.invalidate(Some(Instant::now()));
    }

    fn sync_pause_with_scroll(&mut self) {
        if self.scroll_offset > self.stacked_bar_height() + TRADE_ROW_HEIGHT {
            self.is_paused = true;
        } else if self.is_paused {
            self.is_paused = false;

            self.resume_buffer();

            self.prune_by_time();
        }
    }

    fn reset_scroll(&mut self) {
        self.scroll_offset = 0.0;
        self.is_paused = false;

        self.resume_buffer();

        self.prune_by_time();

        self.invalidate(Some(Instant::now()));
    }

    fn is_empty(&self) -> bool {
        self.recent_trades.is_empty() && self.paused_trades_buffer.is_empty()
    }

    pub fn view<'a>(&'a self, timezone: data::UserTimezone) -> Element<'a, Message> {
        if self.is_empty() {
            return center(text("Waiting for data...").size(crate::style::text_size::TITLE)).into();
        }

        let tape = container(
            Canvas::new(TimeAndSalesView {
                timezone,
                panel: self,
            })
            .width(iced::Length::Fill)
            .height(iced::Length::Fill),
        )
        .padding(padding::left(1).right(1).bottom(1));
        column![self.flow_view(), tape].into()
    }

    /// Aggressive buy volume against sell volume over the last 1m / 5m / 15m / 1h, one row per
    /// window split in proportion ("12.4k  5m  9.8k"). Counted from the trades received since the
    /// pane opened; a window longer than that is dimmed until it has filled.
    fn flow_view<'a>(&'a self) -> Element<'a, Message> {
        let now = UnixMs::now().as_u64();
        let minute = now / MINUTE_MS;
        let covered = self.flow_since.map_or(0, |since| now.saturating_sub(since));
        let (prefix, divisor) = self
            .recent_trades
            .front()
            .map_or(("", 1.0), |entry| entry.size_view(self.multiple_tickers));
        use iced::widget::{responsive, stack};
        let caption = |label| text(label).size(10).style(style::text_color::muted);
        let mut rows = column![stack![
            row![
                caption("Market buys"),
                iced::widget::Space::new().width(Length::Fill),
                caption("Market sells")
            ]
            .align_y(Alignment::Center),
            center(text("Trade flow").size(12)),
        ],]
        .spacing(3);
        for (minutes, label) in FLOW_WINDOWS {
            let (buy, sell) = self
                .flow
                .iter()
                .filter(|(m, _, _)| *m + minutes > minute)
                .fold((0.0, 0.0), |(buy, sell), (_, b, s)| (buy + b, sell + s));
            let total = buy + sell;
            let buy_share = if total > 0.0 {
                (buy / total) as f32
            } else {
                0.5
            };
            let filled = covered >= minutes * MINUTE_MS;
            let quantity = |value, is_sell| {
                text(format!(
                    "{prefix}{}",
                    data::util::fmt_size_value(value / divisor)
                ))
                .size(TEXT_SIZE)
                .font(style::MONO)
                .style(move |theme: &Theme| {
                    let palette = theme.extended_palette();
                    let ink = if is_sell {
                        palette.danger.base.color
                    } else {
                        palette.success.base.color
                    };
                    iced::widget::text::Style {
                        color: Some(ink.scale_alpha(if filled { 1.0 } else { 0.68 })),
                    }
                })
            };
            let meter = container(responsive(move |size| {
                let buy_width = size.width * buy_share;
                let segment = |width, is_sell| {
                    container(iced::widget::Space::new())
                        .width(width)
                        .height(4)
                        .style(move |theme: &Theme| {
                            let palette = theme.extended_palette();
                            let ink = if is_sell {
                                palette.danger.base.color
                            } else {
                                palette.success.base.color
                            };
                            container::Style {
                                background: Some(
                                    ink.scale_alpha(if filled { 0.8 } else { 0.42 }).into(),
                                ),
                                border: iced::Border::default().rounded(2),
                                ..Default::default()
                            }
                        })
                };
                row![
                    segment(buy_width, false),
                    segment(size.width - buy_width, true)
                ]
                .into()
            }))
            .height(4)
            .width(Length::Fill);
            let values = stack![
                row![
                    quantity(buy, false),
                    iced::widget::Space::new().width(Length::Fill),
                    quantity(sell, true)
                ],
                center(caption(label))
            ];
            rows = rows.push(column![values, meter].spacing(2));
        }
        container(rows)
            .padding([6, 9])
            .style(|theme: &Theme| container::Style {
                background: Some(theme.extended_palette().background.weak.color.into()),
                ..Default::default()
            })
            .into()
    }
}

pub struct TimeAndSales {
    recent_trades: VecDeque<TapeTrade>,
    paused_trades_buffer: VecDeque<TapeTrade>,
    hist_agg: HistAgg,
    is_paused: bool,
    /// (minute, buy, sell) of the last hour, oldest first, for the flow windows.
    flow: VecDeque<(u64, f64, f64)>,
    /// When the flow windows started counting.
    flow_since: Option<u64>,
    max_filtered_notional: Qty,
    multiple_tickers: bool,
    /// The CFD whose other exchanges' trades join its own.
    merged: Option<TickerInfo>,
    pub config: Config,
    pub(in crate::screen::dashboard::pane) size_filter_input: String,
    cache: canvas::Cache,
    last_tick: Instant,
    scroll_offset: f32,
}

impl TimeAndSales {
    pub fn new(config: Option<Config>, ticker_count: usize) -> Self {
        let config = config.unwrap_or_default();
        Self {
            recent_trades: VecDeque::new(),
            paused_trades_buffer: VecDeque::new(),
            hist_agg: HistAgg::default(),
            is_paused: false,
            flow: VecDeque::new(),
            flow_since: None,
            size_filter_input: config.trade_size_filter.to_string(),
            config,
            max_filtered_notional: Qty::ZERO,
            multiple_tickers: ticker_count > 1,
            merged: None,
            cache: canvas::Cache::default(),
            last_tick: Instant::now(),
            scroll_offset: 0.0,
        }
    }

    pub fn insert_buffer(&mut self, ticker_info: TickerInfo, trades_buffer: &[Trade]) {
        if Market::of(&ticker_info.ticker).is_some() {
            self.merged = Some(ticker_info);
        }
        self.insert(ticker_info, trades_buffer, None);
    }

    /// The market whose other exchanges' trades this tape shows.
    pub fn venue_market(&self) -> Option<Market> {
        self.merged
            .filter(|_| self.config.venues)
            .and_then(|info| Market::of(&info.ticker))
    }

    /// Trades of exchange `venue` (`gold_venues::VENUES`), on Binance's level.
    pub fn insert_venue_trades(&mut self, venue: usize, trades: &[Trade]) {
        let Some(info) = self.merged.filter(|_| self.config.venues) else {
            return;
        };
        let trades = crate::gold_venues::on_cfd_level(&info, trades);
        self.insert(info, &trades, Some(venue));
    }

    fn insert(&mut self, ticker_info: TickerInfo, trades: &[Trade], venue: Option<usize>) {
        let incoming: Vec<_> = trades
            .iter()
            .map(|trade| {
                let mut entry = TapeTrade::new(ticker_info, *trade, volume_size_unit());
                entry.venue = venue;
                entry
            })
            .collect();
        self.flow_since
            .get_or_insert_with(|| UnixMs::now().as_u64());
        for entry in &incoming {
            let minute = entry.time.as_u64() / MINUTE_MS;
            let quantity = entry.quantity(self.multiple_tickers).to_f64();
            if self.flow.back().is_none_or(|(last, _, _)| *last < minute) {
                self.flow.push_back((minute, 0.0, 0.0));
            }
            // a late trade of an earlier minute counts in the newest bucket
            if let Some(bucket) = self.flow.back_mut() {
                if entry.is_sell {
                    bucket.2 += quantity;
                } else {
                    bucket.1 += quantity;
                }
            }
            while self.flow.len() > 61 {
                self.flow.pop_front();
            }
        }
        if self.is_paused {
            TapeTrade::merge_into(&mut self.paused_trades_buffer, incoming);
        } else {
            for entry in &incoming {
                let quantity = entry.quantity(self.multiple_tickers);
                self.hist_agg.add(entry.is_sell, quantity);
                if entry.passes_filter(self.config.trade_size_filter) {
                    self.max_filtered_notional = self.max_filtered_notional.max(entry.notional());
                }
            }
            TapeTrade::merge_into(&mut self.recent_trades, incoming);
            self.prune_by_time();
        }
        self.prune_paused_by_time();
    }

    fn resume_buffer(&mut self) {
        let incoming = self.paused_trades_buffer.drain(..).collect();
        TapeTrade::merge_into(&mut self.recent_trades, incoming);
        self.rebuild_metrics();
    }

    fn rebuild_metrics(&mut self) {
        self.hist_agg = HistAgg::default();
        self.max_filtered_notional = Qty::ZERO;
        let mut visible_trades = 0;
        for entry in &self.recent_trades {
            let quantity = entry.quantity(self.multiple_tickers);
            self.hist_agg.add(entry.is_sell, quantity);
            if entry.passes_filter(self.config.trade_size_filter) {
                visible_trades += 1;
                self.max_filtered_notional = self.max_filtered_notional.max(entry.notional());
            }
        }
        self.clamp_scroll(visible_trades);
        self.cache.clear();
    }

    fn clamp_scroll_to_filter(&mut self) {
        if self.scroll_offset <= 0.0 {
            self.scroll_offset = 0.0;
            return;
        }
        let rows_needed = ((self.scroll_offset - self.stacked_bar_height()).max(0.0)
            / TRADE_ROW_HEIGHT)
            .ceil() as usize;
        let visible_trades = self
            .recent_trades
            .iter()
            .rev()
            .filter(|entry| entry.passes_filter(self.config.trade_size_filter))
            .take(rows_needed.saturating_add(1))
            .count();
        self.clamp_scroll(visible_trades);
    }

    fn clamp_scroll(&mut self, visible_trades: usize) {
        let height = visible_trades as f32 * TRADE_ROW_HEIGHT + self.stacked_bar_height();
        self.scroll_offset = self
            .scroll_offset
            .clamp(0.0, (height - TRADE_ROW_HEIGHT).max(0.0));
    }

    pub fn set_sources(&mut self, tickers: &[TickerInfo]) {
        self.multiple_tickers = tickers.len() > 1;
        self.merged = tickers
            .iter()
            .find(|info| Market::of(&info.ticker).is_some())
            .copied();
        self.flow.clear();
        self.flow_since = None;
        self.recent_trades.retain(|entry| {
            tickers
                .iter()
                .any(|info| info.ticker == entry.ticker_info().ticker)
        });
        self.paused_trades_buffer.retain(|entry| {
            tickers
                .iter()
                .any(|info| info.ticker == entry.ticker_info().ticker)
        });
        self.rebuild_metrics();
        self.sync_pause_with_scroll();
    }

    pub fn set_config(&mut self, config: Config) {
        let filter_changed = self.config.trade_size_filter != config.trade_size_filter;
        if self.config.venues && !config.venues {
            self.recent_trades.retain(|entry| entry.venue.is_none());
            self.paused_trades_buffer
                .retain(|entry| entry.venue.is_none());
            self.flow.clear();
            self.flow_since = None;
            self.rebuild_metrics();
        }
        let previous_height = self.stacked_bar_height();
        self.config = config;
        let height_changed = self.stacked_bar_height() != previous_height;
        if filter_changed {
            self.size_filter_input = config.trade_size_filter.to_string();
            self.rebuild_metrics();
        } else if height_changed {
            self.clamp_scroll_to_filter();
        }
        if filter_changed || height_changed {
            self.sync_pause_with_scroll();
        }
        self.invalidate(None);
    }

    pub fn last_update(&self) -> Instant {
        self.last_tick
    }

    pub fn invalidate(&mut self, now: Option<Instant>) {
        if !self.is_paused {
            self.prune_by_time();
        }
        self.prune_paused_by_time();

        self.cache.clear();
        if let Some(now) = now {
            self.last_tick = now;
        }
    }

    fn stacked_bar_height(&self) -> f32 {
        match &self.config.stacked_bar {
            Some(StackedBar::Compact(_)) => METRICS_HEIGHT_COMPACT,
            Some(StackedBar::Full(_)) => METRICS_HEIGHT_FULL,
            None => 0.0,
        }
    }

    fn pause_overlay_height(&self) -> f32 {
        self.stacked_bar_height().max(METRICS_HEIGHT_COMPACT) + TRADE_ROW_HEIGHT
    }

    fn prune_by_time(&mut self) {
        if prune_trades(
            &mut self.recent_trades,
            self.config.trade_retention,
            UnixMs::now(),
        ) {
            self.rebuild_metrics();
        }
    }

    fn prune_paused_by_time(&mut self) {
        prune_trades(
            &mut self.paused_trades_buffer,
            self.config.trade_retention,
            UnixMs::now(),
        );
    }
}

struct TimeAndSalesView<'a> {
    timezone: data::UserTimezone,
    panel: &'a TimeAndSales,
}

impl canvas::Program<Message> for TimeAndSalesView<'_> {
    type State = ();

    fn update(
        &self,
        _state: &mut Self::State,
        event: &iced::Event,
        bounds: iced::Rectangle,
        cursor: iced_core::mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        let cursor_position = cursor.position_in(bounds)?;

        match event {
            Event::Mouse(mouse_event) => match mouse_event {
                mouse::Event::ButtonPressed(button) => match button {
                    mouse::Button::Middle => {
                        Some(canvas::Action::publish(Message::ResetScroll).and_capture())
                    }
                    mouse::Button::Left => {
                        let paused_box_height = self.panel.pause_overlay_height();
                        let paused_box = Rectangle {
                            x: 0.0,
                            y: 0.0,
                            width: bounds.width,
                            height: paused_box_height,
                        };

                        if self.panel.is_paused && paused_box.contains(cursor_position) {
                            Some(canvas::Action::publish(Message::ResetScroll).and_capture())
                        } else {
                            None
                        }
                    }
                    _ => None,
                },
                mouse::Event::WheelScrolled { delta } => {
                    let scroll_amount = match delta {
                        mouse::ScrollDelta::Lines { y, .. } => *y * TRADE_ROW_HEIGHT * 3.0,
                        mouse::ScrollDelta::Pixels { y, .. } => *y,
                    };

                    Some(canvas::Action::publish(Message::Scrolled(scroll_amount)).and_capture())
                }
                mouse::Event::CursorMoved { .. } => {
                    if self.panel.is_paused {
                        let now = Some(Instant::now());
                        Some(canvas::Action::publish(Message::Invalidate(now)).and_capture())
                    } else {
                        None
                    }
                }
                _ => None,
            },
            _ => None,
        }
    }

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        theme: &Theme,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let palette = theme.extended_palette();
        let is_scroll_paused = self.panel.is_paused;
        let stacked_bar_h = self.panel.stacked_bar_height();
        let (quantity_prefix, size_divisor) =
            self.panel.recent_trades.front().map_or(("", 1.0), |entry| {
                entry.size_view(self.panel.multiple_tickers)
            });

        let content = self.panel.cache.draw(renderer, bounds.size(), |frame| {
            frame.fill_rectangle(Point::ORIGIN, bounds.size(), palette.background.base.color);
            let content_top_y = TAPE_HEADER_HEIGHT - self.panel.scroll_offset;

            if let Some(hist) = &self.panel.config.stacked_bar {
                let ratio_kind = match hist {
                    StackedBar::Compact(r) | StackedBar::Full(r) => *r,
                };

                if let Some(values) = self.panel.hist_agg.values_for(ratio_kind) {
                    let draw_stacked_bar =
                        |frame: &mut canvas::Frame, buy_bar_width: f32, sell_bar_width: f32| {
                            frame.fill_rectangle(
                                Point {
                                    x: 0.0,
                                    y: content_top_y,
                                },
                                Size {
                                    width: buy_bar_width,
                                    height: stacked_bar_h,
                                },
                                palette.success.weak.color,
                            );

                            frame.fill_rectangle(
                                Point {
                                    x: buy_bar_width,
                                    y: content_top_y,
                                },
                                Size {
                                    width: sell_bar_width,
                                    height: stacked_bar_h,
                                },
                                palette.danger.weak.color,
                            );
                        };

                    let (buy_ratio, buy_text_content, sell_text_content) = match values {
                        HistAggValues::Count { buy, sell } => {
                            let total = buy.saturating_add(sell) as f32;
                            let buy_ratio = if total > 0.0 { buy as f32 / total } else { 0.5 };
                            (buy_ratio, buy.to_string(), sell.to_string())
                        }
                        HistAggValues::Qty { buy, sell } => {
                            let buy_val = buy.to_f32_lossy();
                            let sell_val = sell.to_f32_lossy();
                            let total = buy_val + sell_val;
                            let buy_ratio = if total > 0.0 { buy_val / total } else { 0.5 };

                            let prefix = quantity_prefix;
                            (
                                buy_ratio,
                                format!(
                                    "{prefix}{}",
                                    data::util::fmt_size_value(buy_val as f64 / size_divisor)
                                ),
                                format!(
                                    "{prefix}{}",
                                    data::util::fmt_size_value(sell_val as f64 / size_divisor)
                                ),
                            )
                        }
                    };

                    let buy_bar_width = (bounds.width * buy_ratio).round();
                    let sell_bar_width = bounds.width - buy_bar_width;

                    draw_stacked_bar(frame, buy_bar_width, sell_bar_width);

                    if matches!(hist, StackedBar::Full(_)) {
                        let center_y = content_top_y + (stacked_bar_h / 2.0);

                        let buy_text = Text {
                            content: buy_text_content,
                            position: Point {
                                x: 8.0,
                                y: center_y,
                            },
                            size: TEXT_SIZE,
                            font: style::MONO,
                            color: palette.success.weak.text,
                            align_x: Alignment::Start.into(),
                            align_y: Alignment::Center.into(),
                            ..Default::default()
                        };
                        frame.fill_text(buy_text);

                        let sell_text = Text {
                            content: sell_text_content,
                            position: Point {
                                x: bounds.width - 8.0,
                                y: center_y,
                            },
                            size: TEXT_SIZE,
                            font: style::MONO,
                            color: palette.danger.weak.text,
                            align_x: Alignment::End.into(),
                            align_y: Alignment::Center.into(),
                            ..Default::default()
                        };
                        frame.fill_text(sell_text);
                    }
                }
            }

            // Feed
            let row_height = TRADE_ROW_HEIGHT;
            let row_width = bounds.width;
            let [source_column, price_column, size_column, time_column] = trade_column_bounds(
                row_width,
                self.panel.config.ticker_display,
                self.panel.config.time_format,
            );
            let show_ticker = self.panel.config.ticker_display == TickerDisplay::IconAndTicker;
            let icon_column = (
                source_column.0,
                (source_column.0 + TEXT_SIZE.0).min(source_column.1),
            );
            let ticker_column = (
                (icon_column.1 + TICKER_LABEL_GAP).min(source_column.1),
                source_column.1,
            );
            let draw_cell = |frame: &mut canvas::Frame, value: Text, (left, right): (f32, f32)| {
                if right > left {
                    frame.with_clip(
                        Rectangle {
                            x: left,
                            y: 0.0,
                            width: right - left,
                            height: bounds.height,
                        },
                        |frame| frame.fill_text(value),
                    );
                }
            };

            let row_scroll_offset = (self.panel.scroll_offset - stacked_bar_h).max(0.0);
            let start_index = (row_scroll_offset / row_height).floor() as usize;
            let visible_rows = (bounds.height / row_height).ceil() as usize;

            let max_filtered_notional_f32 = self.panel.max_filtered_notional.to_f32_lossy();

            let trades_to_draw = self
                .panel
                .recent_trades
                .iter()
                .filter(|entry| entry.passes_filter(self.panel.config.trade_size_filter))
                .rev()
                .skip(start_index)
                .take(visible_rows + 2);

            let create_text =
                |content: String, position: Point, align_x: Alignment, color: iced::Color| Text {
                    content,
                    position,
                    size: TEXT_SIZE,
                    font: style::MONO,
                    color,
                    align_x: align_x.into(),
                    ..Default::default()
                };

            for (i, entry) in trades_to_draw.enumerate() {
                let y_position =
                    content_top_y + stacked_bar_h + ((start_index + i) as f32 * row_height);

                if y_position + row_height < TAPE_HEADER_HEIGHT || y_position > bounds.height {
                    continue;
                }

                let side = if entry.is_sell {
                    palette.danger.base.color
                } else {
                    palette.success.base.color
                };
                let strength = self
                    .panel
                    .config
                    .big_trade_highlight
                    .strength(entry.notional().to_f32_lossy(), max_filtered_notional_f32);
                let text_color = palette.background.base.text;
                if (start_index + i) % 2 == 0 {
                    frame.fill_rectangle(
                        Point::new(0.0, y_position),
                        Size::new(row_width, row_height),
                        palette.background.weak.color.scale_alpha(0.44),
                    );
                }
                let highlight_ink = if palette.is_dark {
                    lighten(side, 0.34)
                } else {
                    darken(side, 0.33)
                };
                if strength > 0.0 {
                    let tint = if palette.is_dark {
                        lighten(side, strength * 0.25)
                    } else {
                        side
                    };
                    frame.fill_rectangle(
                        Point::new(0.0, y_position),
                        Size::new(row_width, row_height),
                        tint.scale_alpha(strength * 0.64),
                    );
                    frame.fill_rectangle(
                        Point::new(0.0, y_position + 1.0),
                        Size::new(2.0, row_height - 2.0),
                        tint.scale_alpha(strength),
                    );
                }
                let def = entry
                    .venue
                    .and_then(|index| crate::gold_venues::VENUES.get(index));
                let own = entry.ticker_info().exchange().venue();
                // on a strongly shaded row the side's own colour would vanish
                let mark_ink = if strength >= 0.34 {
                    highlight_ink
                } else {
                    side
                };
                let logo = def.map_or(Some(own), |def| def.logo);
                let mark_at = Point::new(
                    (icon_column.0 + icon_column.1) / 2.0,
                    y_position + row_height / 2.0,
                );
                if let Some(venue) = logo {
                    draw_cell(
                        frame,
                        Text {
                            content: char::from(style::venue_icon(venue)).to_string(),
                            position: mark_at,
                            size: TEXT_SIZE,
                            font: style::ICONS_FONT,
                            color: mark_ink,
                            align_x: Alignment::Center.into(),
                            align_y: Alignment::Center.into(),
                            ..Default::default()
                        },
                        icon_column,
                    );
                } else if let Some(def) = def {
                    draw_venue_mark(frame, def.venue, mark_at, mark_ink);
                }
                if show_ticker {
                    let (mut label, market) = entry.ticker_info().ticker.display_symbol_and_type();
                    label.push_str(market_suffix(market));
                    draw_cell(
                        frame,
                        create_text(
                            label,
                            Point {
                                x: ticker_column.0,
                                y: y_position,
                            },
                            Alignment::Start,
                            text_color,
                        ),
                        ticker_column,
                    );
                } else {
                    draw_cell(
                        frame,
                        Text {
                            content: match (
                                entry.is_sell,
                                ticker_column.1 - ticker_column.0 >= 23.0,
                            ) {
                                (true, true) => "SELL",
                                (false, true) => "BUY",
                                (true, false) => "S",
                                (false, false) => "B",
                            }
                            .to_owned(),
                            position: Point::new(ticker_column.0, y_position + row_height / 2.0),
                            size: 9.0.into(),
                            font: style::MONO,
                            color: mark_ink,
                            align_y: Alignment::Center.into(),
                            ..Default::default()
                        },
                        ticker_column,
                    );
                }
                let trade_price = create_text(
                    entry.price.to_string(entry.ticker_info().min_ticksize),
                    Point {
                        x: price_column.0,
                        y: y_position,
                    },
                    Alignment::Start,
                    text_color,
                );
                draw_cell(frame, trade_price, price_column);

                let trade_qty = create_text(
                    entry.quantity_text(self.panel.multiple_tickers),
                    Point {
                        x: size_column.0,
                        y: y_position,
                    },
                    Alignment::Start,
                    if strength >= 0.34 {
                        highlight_ink
                    } else {
                        text_color
                    },
                );
                draw_cell(frame, trade_qty, size_column);

                let trade_time = create_text(
                    self.timezone
                        .format_with_kind(
                            entry.time.as_u64() as i64,
                            TimeLabelKind::Custom(self.panel.config.time_format.pattern()),
                        )
                        .unwrap_or_default(),
                    Point {
                        x: time_column.1,
                        y: y_position,
                    },
                    Alignment::End,
                    text_color.scale_alpha(0.68),
                );
                draw_cell(frame, trade_time, time_column);
            }

            frame.fill_rectangle(
                Point::ORIGIN,
                Size::new(row_width, TAPE_HEADER_HEIGHT),
                palette.background.weak.color,
            );
            frame.fill_rectangle(
                Point::new(0.0, TAPE_HEADER_HEIGHT - 1.0),
                Size::new(row_width, 1.0),
                style::split_ruler(theme).color,
            );
            for (index, label) in [
                if show_ticker { "Market" } else { "Side" },
                "Price",
                "Size",
                "Time",
            ]
            .into_iter()
            .enumerate()
            {
                let column = [source_column, price_column, size_column, time_column][index];
                let (x, align) = if index == 3 {
                    (column.1, Alignment::End)
                } else {
                    (column.0, Alignment::Start)
                };
                draw_cell(
                    frame,
                    Text {
                        content: label.to_owned(),
                        position: Point::new(x, TAPE_HEADER_HEIGHT / 2.0),
                        size: 10.0.into(),
                        color: palette.background.weak.text.scale_alpha(0.85),
                        align_x: align.into(),
                        align_y: Alignment::Center.into(),
                        ..Default::default()
                    },
                    column,
                );
            }

            if is_scroll_paused {
                let pause_overlay_height = self.panel.pause_overlay_height();
                let pause_overlay_y = 0.0;

                let cursor_position = cursor.position_in(bounds);

                let paused_box = Rectangle {
                    x: 0.0,
                    y: pause_overlay_y,
                    width: frame.width(),
                    height: pause_overlay_height,
                };

                let bg_color = if let Some(cursor) = cursor_position {
                    if paused_box.contains(cursor) {
                        palette.background.strong.color
                    } else {
                        palette.background.weak.color
                    }
                } else {
                    palette.background.weak.color
                };

                frame.fill_rectangle(
                    Point {
                        x: 0.0,
                        y: pause_overlay_y,
                    },
                    Size {
                        width: frame.width(),
                        height: pause_overlay_height,
                    },
                    bg_color,
                );

                frame.fill_text(Text {
                    content: "Paused".to_string(),
                    position: Point {
                        x: frame.width() * 0.5,
                        y: pause_overlay_y + (pause_overlay_height / 2.0),
                    },
                    size: 12.0.into(),
                    font: style::MONO,
                    color: palette.background.strong.text,
                    align_x: Alignment::Center.into(),
                    align_y: Alignment::Center.into(),
                    ..Default::default()
                });
            }
        });

        vec![content]
    }

    fn mouse_interaction(
        &self,
        _state: &Self::State,
        bounds: iced::Rectangle,
        cursor: iced_core::mouse::Cursor,
    ) -> iced_core::mouse::Interaction {
        if self.panel.is_paused {
            let stacked_bar_h = self.panel.stacked_bar_height();
            let paused_box = Rectangle {
                x: bounds.x,
                y: bounds.y,
                width: bounds.width,
                height: stacked_bar_h.max(METRICS_HEIGHT_COMPACT) + TRADE_ROW_HEIGHT,
            };

            if cursor.is_over(paused_box) {
                return mouse::Interaction::Pointer;
            }
        }

        mouse::Interaction::default()
    }
}

/// The marks of the exchanges that the icon font lacks: Gate's open ring with its square,
/// Bitget's two arrows.
fn draw_venue_mark(
    frame: &mut canvas::Frame,
    venue: exchange::adapter::extra_venues::ExtraVenue,
    at: Point,
    ink: iced::Color,
) {
    use exchange::adapter::extra_venues::ExtraVenue;
    let stroke = canvas::Stroke::default().with_width(1.8).with_color(ink);
    if venue == ExtraVenue::GatePerp {
        let ring = canvas::Path::new(|path| {
            path.arc(canvas::path::Arc {
                center: at,
                radius: 4.2,
                start_angle: iced::Radians(0.0),
                end_angle: iced::Radians(std::f32::consts::PI * 1.5),
            });
        });
        frame.stroke(&ring, stroke);
        frame.fill_rectangle(Point::new(at.x, at.y - 3.6), Size::new(3.6, 3.6), ink);
    } else {
        // up and to the right, then down and to the left
        for (x, y, turn) in [(-2.0, -1.6, 1.0), (2.0, 1.6, -1.0)] {
            let arrow = canvas::Path::new(|path| {
                path.move_to(Point::new(at.x + x - 1.6 * turn, at.y + y - 3.2 * turn));
                path.line_to(Point::new(at.x + x + 1.6 * turn, at.y + y));
                path.line_to(Point::new(at.x + x - 1.6 * turn, at.y + y + 3.2 * turn));
            });
            frame.stroke(&arrow, stroke.with_width(1.5));
        }
    }
}

fn trade_column_bounds(
    width: f32,
    display: TickerDisplay,
    time_format: TimeFormat,
) -> [(f32, f32); 4] {
    let time_chars = match time_format {
        TimeFormat::MinutesSecondsMillis => 9,
        TimeFormat::HoursMinutesSecondsMillis => 12,
        TimeFormat::HoursMinutesSeconds => 8,
    };

    let source_width = if display == TickerDisplay::IconAndTicker {
        TEXT_SIZE.0 + TICKER_LABEL_GAP + (16.0 * CHAR_WIDTH).ceil()
    } else {
        TEXT_SIZE.0 + TICKER_LABEL_GAP + 25.0
    };
    let widths = [
        source_width,
        (12.0 * CHAR_WIDTH).ceil(),
        (9.0 * CHAR_WIDTH).ceil(),
    ];

    let time_width = (time_chars as f32 * CHAR_WIDTH).ceil();
    let left = COLUMN_PADDING.min(width / 2.0);
    let right = (width - COLUMN_PADDING).max(left);
    let time_left = (right - time_width).max(left);
    let content_width: f32 = widths.iter().sum();

    let gap = ((right - left - time_width - content_width) / 3.0).max(COLUMN_GAP);
    let available = (time_left - left - gap * 3.0).max(0.0);
    let scale = (available / content_width).min(1.0);
    let content_right = (time_left - gap).max(left);

    let mut x = left;
    let mut columns = [(left, left); 4];
    for (column, natural_width) in columns.iter_mut().zip(widths) {
        let end = (x + natural_width * scale).min(content_right);
        *column = (x, end);
        x = (end + gap).min(content_right);
    }
    columns[3] = (time_left, right);
    columns
}
