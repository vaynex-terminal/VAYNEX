use super::heatmap::venues::VenueBooks;
use crate::style;
use data::panel::ladder::{ChaseTracker, Config, GroupedDepth, Side, TradeStore};
use exchange::Trade;
use exchange::unit::qty::Qty;
use exchange::unit::{Price, PriceStep};
use exchange::{TickerInfo, UnixMs, depth::Depth};

use iced::widget::canvas::{self, Canvas, Path, Stroke, Text};
use iced::{
    Alignment, Element, Event, Point, Rectangle, Renderer, Size, Theme, mouse, padding,
    widget::{center, container, text},
};

use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

const TEXT_SIZE: f32 = style::text_size::SMALL;
const ROW_HEIGHT: f32 = 18.0;
const HEADER_HEIGHT: f32 = 42.0;

// Total width ratios must sum to 1.0
/// Uses half of the width for each side of the order quantity columns
const ORDER_QTY_COLS_WIDTH: f32 = 0.60;
/// Uses half of the width for each side of the trade quantity columns
const TRADE_QTY_COLS_WIDTH: f32 = 0.20;

const COL_PADDING: f32 = 4.0;
/// Used for calculating layout with texts inside the price column
const MONO_CHAR_ADVANCE: f32 = 0.62;
/// Minimum padding on each side of the price text inside the price column
const PRICE_TEXT_SIDE_PAD_MIN: f32 = 12.0;

const CHASE_CIRCLE_RADIUS: f32 = 4.0;
/// Maximum interval between chase updates to consider them part of the same chase
const CHASE_MIN_INTERVAL: Duration = Duration::from_millis(200);

/// Book imbalance: resting size on this many grouped levels each side of the spread.
const IMBALANCE_LEVELS: usize = 10;
/// Speed of tape: trades in the last 10 s against the 5-minute average rate.
const TAPE_NOW_MS: u64 = 10_000;
const TAPE_AVG_MS: u64 = 300_000;

#[derive(Debug, Clone, Copy)]
pub enum Message {
    Scrolled(f32),
    ResetScroll,
}

impl Ladder {
    pub fn update(&mut self, message: Message) {
        match message {
            Message::Scrolled(delta) => self.scroll(delta),
            Message::ResetScroll => self.reset_scroll(),
        }
    }

    fn scroll(&mut self, delta: f32) {
        self.scroll_px += delta;
        Ladder::invalidate(self, Some(Instant::now()));
    }

    fn reset_scroll(&mut self) {
        self.scroll_px = 0.0;
        Ladder::invalidate(self, Some(Instant::now()));
    }

    fn is_empty(&self) -> bool {
        if self.pending_tick_size.is_some() {
            return true;
        }
        self.grouped_asks().is_empty() && self.grouped_bids().is_empty() && self.trades.is_empty()
    }

    pub fn view<'a>(&'a self, _timezone: data::UserTimezone) -> Element<'a, Message> {
        if self.is_empty() {
            return center(text("Waiting for data...").size(crate::style::text_size::TITLE)).into();
        }

        container(iced::widget::stack![
            Canvas::new(self)
                .width(iced::Length::Fill)
                .height(iced::Length::Fill),
            // a layer of its own: the table's texts stay under the box
            Canvas::new(RowSplit(self))
                .width(iced::Length::Fill)
                .height(iced::Length::Fill),
        ])
        .padding(padding::left(1).right(1).bottom(1))
        .into()
    }
}

pub struct Ladder {
    ticker_info: TickerInfo,
    pub config: Config,
    cache: canvas::Cache,
    last_tick: Instant,
    step: PriceStep,
    scroll_px: f32,
    last_exchange_ts_ms: Option<UnixMs>,
    orderbook: [GroupedDepth; 2],
    trades: TradeStore,
    pending_tick_size: Option<PriceStep>,
    raw_price_spread: Option<Price>,
    /// (time, is_sell) of the trades seen in the last 5 minutes, for the speed of tape.
    tape: VecDeque<(u64, bool)>,
    venue_books: VenueBooks,
}

/// The speed of tape: trades per second now (last 10 s) and its 5-minute average.
struct TapeSpeed {
    now: f64,
    average: f64,
    buy_share: f64,
}

impl Ladder {
    pub fn new(config: Option<Config>, ticker_info: TickerInfo, step: PriceStep) -> Self {
        Self {
            trades: TradeStore::new(),
            config: config.unwrap_or_default(),
            ticker_info,
            cache: canvas::Cache::default(),
            last_tick: Instant::now(),
            step,
            scroll_px: 0.0,
            last_exchange_ts_ms: None,
            orderbook: [GroupedDepth::new(), GroupedDepth::new()],
            raw_price_spread: None,
            pending_tick_size: None,
            tape: VecDeque::new(),
            venue_books: VenueBooks::default(),
        }
    }

    /// The market whose other exchanges this book adds up: the XAUUSD or US100 CFD's.
    pub fn venue_market(&self) -> Option<crate::gold_venues::Market> {
        crate::gold_venues::Market::of(&self.ticker_info.ticker).filter(|_| self.config.venues)
    }

    pub fn venue_book_base(&self) -> Option<String> {
        self.venue_market()
            .and_then(|_| exchange::adapter::venue_books::base_of(self.ticker_info))
    }

    pub fn insert_venue_book(&mut self, book: &exchange::adapter::venue_books::VenueBook) {
        use exchange::adapter::venue_books::Venue;
        if matches!(book.venue, Venue::Okx | Venue::Bybit | Venue::Hyperliquid)
            && self.venue_book_base().as_ref() == Some(&book.base)
        {
            self.venue_books.on_book(book, self.step);
        }
    }

    /// Other exchanges' trades, on Binance's level.
    pub fn insert_venue_trades(&mut self, trades: &[Trade]) {
        if self.venue_market().is_some() {
            let trades = crate::gold_venues::on_cfd_level(&self.ticker_info, trades);
            self.insert_trades(&trades);
        }
    }

    /// Exchanges in the book now.
    fn venues(&self) -> usize {
        if self.config.venues {
            1 + self.venue_books.live(exchange::clock::now_ms())
        } else {
            1
        }
    }

    pub fn insert_trades(&mut self, buffer: &[Trade]) {
        self.trades.insert_trades(buffer, self.step);
        for trade in buffer {
            // the exchanges' trades come in a few tenths of a second apart
            let time = trade.time.as_u64();
            let at = self.tape.len()
                - self
                    .tape
                    .iter()
                    .rev()
                    .take_while(|(t, _)| *t > time)
                    .count();
            self.tape.insert(at, (time, trade.is_sell));
        }
        if let Some(&(newest, _)) = self.tape.back() {
            while self
                .tape
                .front()
                .is_some_and(|&(t, _)| t + TAPE_AVG_MS < newest)
            {
                self.tape.pop_front();
            }
        }
    }

    /// Trades per second over the last 10 s, the 5-minute average, and the buyers' share now.
    fn tape_speed(&self) -> Option<TapeSpeed> {
        let &(newest, _) = self.tape.back()?;
        let oldest = self.tape.front()?.0;
        let span_ms = (newest - oldest).clamp(TAPE_NOW_MS, TAPE_AVG_MS);
        let recent = self
            .tape
            .iter()
            .rev()
            .take_while(|&&(t, _)| t + TAPE_NOW_MS > newest);
        let (mut count, mut buys) = (0usize, 0usize);
        for &(_, is_sell) in recent {
            count += 1;
            buys += usize::from(!is_sell);
        }
        Some(TapeSpeed {
            now: count as f64 / (TAPE_NOW_MS as f64 / 1000.0),
            average: self.tape.len() as f64 / (span_ms as f64 / 1000.0),
            buy_share: if count > 0 {
                buys as f64 / count as f64
            } else {
                0.5
            },
        })
    }

    /// The bids' share of the resting size on the nearest levels each side (0.5 = balanced).
    fn book_imbalance(&self) -> Option<f64> {
        let bids: f64 = self
            .grouped_bids()
            .values()
            .rev()
            .take(IMBALANCE_LEVELS)
            .map(|q| q.to_f64())
            .sum();
        let asks: f64 = self
            .grouped_asks()
            .values()
            .take(IMBALANCE_LEVELS)
            .map(|q| q.to_f64())
            .sum();
        (bids + asks > 0.0).then(|| bids / (bids + asks))
    }

    pub fn insert_depth(&mut self, depth: &Depth, update_t: UnixMs) {
        if let Some(next) = self.pending_tick_size.take() {
            self.step = next;
            self.trades.rebuild_grouped(self.step);
        }

        let raw_best_bid = depth.bids.last_key_value().map(|(p, _)| *p);
        let raw_best_ask = depth.asks.first_key_value().map(|(p, _)| *p);
        self.raw_price_spread = match (raw_best_bid, raw_best_ask) {
            (Some(bid), Some(ask)) => Some(ask - bid),
            _ => None,
        };

        if self.config.show_chase_tracker {
            let max_int = CHASE_MIN_INTERVAL;
            self.chase_tracker_mut(Side::Bid)
                .update(raw_best_bid, true, update_t, max_int);
            self.chase_tracker_mut(Side::Ask)
                .update(raw_best_ask, false, update_t, max_int);
        } else {
            self.chase_tracker_mut(Side::Bid).reset();
            self.chase_tracker_mut(Side::Ask).reset();
        }

        if self
            .trades
            .maybe_cleanup(update_t, self.config.trade_retention, self.step)
        {
            self.invalidate(Some(Instant::now()));
        }

        let merged = if self.venue_market().is_some() {
            self.venue_books.follow_level(depth);
            self.venue_books
                .lay_over(depth, self.step, exchange::clock::now_ms())
        } else {
            self.venue_books.clear();
            None
        };
        self.regroup_from_depth(merged.as_ref().unwrap_or(depth));
        self.last_exchange_ts_ms = Some(update_t);
    }

    fn trade_qty_at(&self, price: Price) -> (Qty, Qty) {
        self.trades.trade_qty_at(price)
    }

    pub fn last_update(&self) -> Instant {
        self.last_tick
    }

    fn grouped_asks(&self) -> &BTreeMap<Price, Qty> {
        &self.orderbook[Side::Ask.idx()].orders
    }

    fn grouped_bids(&self) -> &BTreeMap<Price, Qty> {
        &self.orderbook[Side::Bid.idx()].orders
    }

    fn chase_tracker(&self, side: Side) -> &ChaseTracker {
        &self.orderbook[side.idx()].chase
    }

    fn chase_tracker_mut(&mut self, side: Side) -> &mut ChaseTracker {
        &mut self.orderbook[side.idx()].chase
    }

    fn best_price(&self, side: Side) -> Option<Price> {
        self.orderbook[side.idx()].best_price(side)
    }

    pub fn min_tick_size(&self) -> f32 {
        self.ticker_info.min_ticksize.into()
    }

    pub fn tick_size(&self) -> PriceStep {
        self.pending_tick_size.unwrap_or(self.step)
    }

    pub fn set_tick_size(&mut self, step: PriceStep) {
        self.pending_tick_size = Some(step);
        self.invalidate(Some(Instant::now()));
    }

    pub fn set_show_chase_tracker(&mut self, enabled: bool) {
        if self.config.show_chase_tracker != enabled {
            self.config.show_chase_tracker = enabled;
            if !enabled {
                self.chase_tracker_mut(Side::Bid).reset();
                self.chase_tracker_mut(Side::Ask).reset();
            }

            self.invalidate(Some(Instant::now()));
        }
    }

    fn regroup_from_depth(&mut self, depth: &Depth) {
        let step = self.step;

        self.orderbook[Side::Ask.idx()].regroup_from_raw(&depth.asks, Side::Ask, step);
        self.orderbook[Side::Bid.idx()].regroup_from_raw(&depth.bids, Side::Bid, step);
    }

    pub fn invalidate(&mut self, now: Option<Instant>) {
        self.cache.clear();
        if let Some(now) = now {
            self.last_tick = now;
        }
    }

    fn format_price(&self, price: Price) -> String {
        let precision = self.ticker_info.min_ticksize;
        price.to_string(precision)
    }

    fn format_quantity(&self, qty: Qty, price: Price) -> String {
        // three significant digits at most (103k, 1.65k, 26.5k): five columns share the pane,
        // in the order book's size mode (Settings > Data > Order book and tape sizes)
        let q = qty.to_f64()
            / data::util::book_size_divisor(
                price.to_f64(),
                data::util::size_lot(&self.ticker_info.ticker),
            );
        data::util::fmt_size_value(q)
    }
}

impl canvas::Program<Message> for Ladder {
    type State = ();

    fn update(
        &self,
        _state: &mut Self::State,
        event: &iced::Event,
        bounds: iced::Rectangle,
        cursor: iced_core::mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        let _cursor_position = cursor.position_in(bounds)?;

        match event {
            Event::Mouse(mouse::Event::ButtonPressed(
                mouse::Button::Middle | mouse::Button::Left | mouse::Button::Right,
            )) => Some(canvas::Action::publish(Message::ResetScroll).and_capture()),
            Event::Mouse(mouse::Event::WheelScrolled { delta }) => {
                let scroll_amount = match delta {
                    mouse::ScrollDelta::Lines { y, .. } => -(*y) * ROW_HEIGHT,
                    mouse::ScrollDelta::Pixels { y, .. } => -*y,
                };

                Some(canvas::Action::publish(Message::Scrolled(scroll_amount)).and_capture())
            }
            _ => None,
        }
    }

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        theme: &Theme,
        bounds: Rectangle,
        _cursor: iced_core::mouse::Cursor,
    ) -> Vec<iced::widget::canvas::Geometry<Renderer>> {
        let palette = theme.extended_palette();

        let text_color = palette.background.base.text;
        let bid_color = palette.success.base.color;
        let ask_color = palette.danger.base.color;

        let divider_color = style::split_ruler(theme).color;

        let orderbook_visual = self.cache.draw(renderer, bounds.size(), |frame| {
            frame.fill_rectangle(Point::ORIGIN, bounds.size(), palette.background.base.color);
            if let Some(grid) = self.build_price_grid() {
                let layout = self.price_layout_for(bounds.width, &grid);
                let cols = self.column_ranges(bounds.width, layout.price_px);

                let (visible_rows, maxima) = self.visible_rows(bounds, &grid);

                let mut spread_row: Option<(f32, f32)> = None;
                let mut best_bid_y: Option<f32> = None;
                let mut best_ask_y: Option<f32> = None;

                frame.fill_rectangle(
                    Point::new(cols.price.0, HEADER_HEIGHT),
                    Size::new(
                        cols.price.1 - cols.price.0,
                        (bounds.height - HEADER_HEIGHT).max(0.0),
                    ),
                    palette.background.weak.color.scale_alpha(0.45),
                );

                for (index, visible_row) in visible_rows
                    .iter()
                    .enumerate()
                    .filter(|(_, row)| row.y >= HEADER_HEIGHT)
                {
                    if index % 2 == 0 {
                        frame.fill_rectangle(
                            Point::new(0.0, visible_row.y),
                            Size::new(bounds.width, ROW_HEIGHT),
                            palette.background.weak.color.scale_alpha(0.24),
                        );
                    }

                    match visible_row.row {
                        DomRow::Ask { price, .. }
                            if Some(price)
                                == self.grouped_asks().first_key_value().map(|(p, _)| *p) =>
                        {
                            best_ask_y = Some(visible_row.y);
                            frame.fill_rectangle(
                                Point::new(0.0, visible_row.y),
                                Size::new(bounds.width, ROW_HEIGHT),
                                ask_color.scale_alpha(0.13),
                            );
                            frame.fill_rectangle(
                                Point::new(cols.price.0 - 3.0, visible_row.y + 2.0),
                                Size::new(2.0, ROW_HEIGHT - 4.0),
                                ask_color,
                            );
                        }
                        DomRow::Bid { price, .. }
                            if Some(price)
                                == self.grouped_bids().last_key_value().map(|(p, _)| *p) =>
                        {
                            best_bid_y = Some(visible_row.y);
                            frame.fill_rectangle(
                                Point::new(0.0, visible_row.y),
                                Size::new(bounds.width, ROW_HEIGHT),
                                bid_color.scale_alpha(0.13),
                            );
                            frame.fill_rectangle(
                                Point::new(cols.price.0 - 3.0, visible_row.y + 2.0),
                                Size::new(2.0, ROW_HEIGHT - 4.0),
                                bid_color,
                            );
                        }
                        _ => {}
                    }

                    match visible_row.row {
                        DomRow::Ask { price, qty } => {
                            self.draw_row(
                                frame,
                                visible_row.y,
                                price,
                                qty,
                                false,
                                ask_color,
                                text_color,
                                maxima.vis_max_order_qty,
                                visible_row.buy_t,
                                visible_row.sell_t,
                                maxima.vis_max_trade_qty,
                                bid_color,
                                ask_color,
                                &cols,
                            );
                        }
                        DomRow::Bid { price, qty } => {
                            self.draw_row(
                                frame,
                                visible_row.y,
                                price,
                                qty,
                                true,
                                bid_color,
                                text_color,
                                maxima.vis_max_order_qty,
                                visible_row.buy_t,
                                visible_row.sell_t,
                                maxima.vis_max_trade_qty,
                                bid_color,
                                ask_color,
                                &cols,
                            );
                        }
                        DomRow::Spread => {
                            if let Some(spread) = self.raw_price_spread {
                                let min_ticksize = self.ticker_info.min_ticksize;
                                spread_row = Some((visible_row.y, visible_row.y + ROW_HEIGHT));

                                let spread = spread.round_to_min_tick(min_ticksize);
                                let content = format!("Spread {}", spread.to_string(min_ticksize));
                                frame.fill_rectangle(
                                    Point::new(0.0, visible_row.y),
                                    Size::new(bounds.width, ROW_HEIGHT),
                                    palette.background.strong.color,
                                );
                                frame.fill_text(Text {
                                    content,
                                    position: Point::new(
                                        bounds.width / 2.0,
                                        visible_row.y + ROW_HEIGHT / 2.0,
                                    ),
                                    color: palette.background.strong.text,
                                    size: style::text_size::TINY.into(),
                                    font: style::MONO,
                                    align_x: Alignment::Center.into(),
                                    align_y: Alignment::Center.into(),
                                    ..Default::default()
                                });
                            }
                        }
                        DomRow::CenterDivider => {
                            let y_mid = visible_row.y + ROW_HEIGHT / 2.0 - 0.5;

                            frame.fill_rectangle(
                                Point::new(0.0, y_mid),
                                Size::new(bounds.width, 1.0),
                                divider_color,
                            );
                        }
                    }
                }

                let header_h = HEADER_HEIGHT;
                frame.fill_rectangle(
                    Point::new(0.0, 0.0),
                    Size::new(bounds.width, header_h),
                    palette.background.weak.color,
                );
                frame.fill_text(Text {
                    content: match self.venues() {
                        venues @ 2.. if bounds.width >= 220.0 => format!("DOM · {venues} venues"),
                        _ if bounds.width >= 220.0 => "Depth of market".to_owned(),
                        _ => "Order book".to_owned(),
                    },
                    position: Point::new(8.0, 10.0),
                    color: palette.background.weak.text,
                    size: 12.0.into(),
                    align_y: Alignment::Center.into(),
                    ..Default::default()
                });
                frame.fill_rectangle(
                    Point::new(0.0, header_h - 1.0),
                    Size::new(bounds.width, 1.0),
                    divider_color,
                );
                // right of the title: book imbalance (nearest levels) and speed of tape
                {
                    let mut x = bounds.width - 6.0;
                    let mut readout = |content: String, color: iced::Color, x: &mut f32| {
                        let w = content.chars().count() as f32 * 10.0 * MONO_CHAR_ADVANCE;
                        if *x - w < 110.0 {
                            return;
                        }
                        frame.fill_text(Text {
                            content,
                            position: Point::new(*x, 10.0),
                            color,
                            size: 10.0.into(),
                            font: style::MONO,
                            align_x: Alignment::End.into(),
                            align_y: Alignment::Center.into(),
                            ..Default::default()
                        });
                        *x -= w + 10.0;
                    };
                    if let Some(share) = self.book_imbalance() {
                        let bid_pct = (share * 100.0).round();
                        let color = if share >= 0.6 {
                            bid_color
                        } else if share <= 0.4 {
                            ask_color
                        } else {
                            palette.background.weak.text
                        };
                        readout(
                            format!("Book B{bid_pct:.0}/A{:.0}", 100.0 - bid_pct),
                            color,
                            &mut x,
                        );
                    }
                    if let Some(tape) = self.tape_speed() {
                        let fast = tape.average > 0.0 && tape.now >= 2.0 * tape.average;
                        let color = if !fast {
                            palette.background.weak.text
                        } else if tape.buy_share >= 0.5 {
                            bid_color
                        } else {
                            ask_color
                        };
                        readout(
                            format!(
                                "Tape {:.1}/s x{:.1}",
                                tape.now,
                                if tape.average > 0.0 {
                                    tape.now / tape.average
                                } else {
                                    0.0
                                }
                            ),
                            color,
                            &mut x,
                        );
                    }
                }
                for ((x0, x1), name, color) in [
                    (cols.bid_order, "Bids", bid_color),
                    (cols.sell, "Sold", ask_color),
                    (cols.price, "Price", text_color),
                    (cols.buy, "Bought", bid_color),
                    (cols.ask_order, "Asks", ask_color),
                ] {
                    if x1 - x0 < name.len() as f32 * TEXT_SIZE * MONO_CHAR_ADVANCE * 0.8 {
                        continue;
                    }
                    frame.fill_text(Text {
                        content: name.to_string(),
                        position: Point::new((x0 + x1) * 0.5, 30.0),
                        color: color.scale_alpha(0.95),
                        size: style::text_size::TINY.into(),
                        font: style::MONO,
                        align_x: Alignment::Center.into(),
                        align_y: Alignment::Center.into(),
                        ..Default::default()
                    });
                }

                if self.config.show_chase_tracker {
                    let left_gap_mid_x = cols.sell.1 + (layout.inside_pad_px + COL_PADDING) * 0.5;
                    let right_gap_mid_x = cols.buy.0 - (layout.inside_pad_px + COL_PADDING) * 0.5;

                    self.draw_chase_trail(
                        frame,
                        &grid,
                        bounds,
                        self.chase_tracker(Side::Bid),
                        right_gap_mid_x,
                        best_ask_y.map(|y| y + ROW_HEIGHT / 2.0),
                        palette.success.weak.color,
                        true, // is_bid
                    );
                    self.draw_chase_trail(
                        frame,
                        &grid,
                        bounds,
                        self.chase_tracker(Side::Ask),
                        left_gap_mid_x,
                        best_bid_y.map(|y| y + ROW_HEIGHT / 2.0),
                        palette.danger.weak.color,
                        false,
                    );
                }

                // Price column vertical dividers with a gap over the spread row (if visible)
                let mut draw_vsplit = |x: f32, gap: Option<(f32, f32)>| {
                    let x = x.floor() + 0.5;
                    match gap {
                        Some((top, bottom)) => {
                            if top > HEADER_HEIGHT {
                                frame.fill_rectangle(
                                    Point::new(x, HEADER_HEIGHT),
                                    Size::new(1.0, (top - HEADER_HEIGHT).max(0.0)),
                                    divider_color,
                                );
                            }
                            if bottom < bounds.height {
                                frame.fill_rectangle(
                                    Point::new(x, bottom),
                                    Size::new(1.0, (bounds.height - bottom).max(0.0)),
                                    divider_color,
                                );
                            }
                        }
                        None => {
                            frame.fill_rectangle(
                                Point::new(x, HEADER_HEIGHT),
                                Size::new(1.0, (bounds.height - HEADER_HEIGHT).max(0.0)),
                                divider_color,
                            );
                        }
                    }
                };
                draw_vsplit(cols.sell.1, spread_row);
                draw_vsplit(cols.buy.0, spread_row);

                if let Some((top, bottom)) = spread_row {
                    let y_top: f32 = top.floor() + 0.5;
                    let y_bot = bottom.floor() + 0.5;

                    frame.fill_rectangle(
                        Point::new(0.0, y_top),
                        Size::new(cols.sell.1, 1.0),
                        divider_color,
                    );
                    frame.fill_rectangle(
                        Point::new(0.0, y_bot),
                        Size::new(cols.sell.1, 1.0),
                        divider_color,
                    );

                    frame.fill_rectangle(
                        Point::new(cols.buy.0, y_top),
                        Size::new(bounds.width - cols.buy.0, 1.0),
                        divider_color,
                    );
                    frame.fill_rectangle(
                        Point::new(cols.buy.0, y_bot),
                        Size::new(bounds.width - cols.buy.0, 1.0),
                        divider_color,
                    );
                }
            }
        });

        vec![orderbook_visual]
    }
}

/// The size per exchange at the row under the pointer.
struct RowSplit<'a>(&'a Ladder);

impl canvas::Program<Message> for RowSplit<'_> {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        theme: &Theme,
        bounds: Rectangle,
        cursor: iced_core::mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let ladder = self.0;
        let Some(at) = cursor
            .position_in(bounds)
            .filter(|at| at.y >= HEADER_HEIGHT && ladder.venue_market().is_some())
        else {
            return Vec::new();
        };
        let Some(grid) = ladder.build_price_grid() else {
            return Vec::new();
        };
        let (rows, _) = ladder.visible_rows(bounds, &grid);
        let Some(price) = rows
            .iter()
            .find(|row| (row.y..row.y + ROW_HEIGHT).contains(&at.y))
            .and_then(|row| match row.row {
                DomRow::Ask { price, .. } | DomRow::Bid { price, .. } => Some(price),
                _ => None,
            })
        else {
            return Vec::new();
        };
        let own = super::heatmap::own_name(ladder.ticker_info);
        let now = exchange::clock::now_ms();
        let split = ladder.venue_books.at_row(own, price, 1, ladder.step, now);
        if !split.iter().any(|(_, bid, ask)| bid + ask > 0.0) {
            return Vec::new();
        }
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        crate::widget::chart::heatmap::ui::overlay::draw_book_split(
            &mut frame,
            theme,
            bounds,
            at,
            ladder.format_price(price),
            &split,
            |size| ladder.format_quantity(Qty::from_f64(size), price),
        );
        vec![frame.into_geometry()]
    }
}

#[derive(Default)]
struct Maxima {
    vis_max_order_qty: f32,
    vis_max_trade_qty: f32,
}

struct VisibleRow {
    row: DomRow,
    y: f32,
    buy_t: Qty,
    sell_t: Qty,
}

struct ColumnRanges {
    bid_order: (f32, f32),
    sell: (f32, f32),
    price: (f32, f32),
    buy: (f32, f32),
    ask_order: (f32, f32),
}

struct PriceLayout {
    price_px: f32,
    inside_pad_px: f32,
}

impl Ladder {
    // [BidOrderQty][SellQty][ Price ][BuyQty][AskOrderQty]
    const NUMBER_OF_COLUMN_GAPS: f32 = 4.0;

    fn price_sample_text(&self, grid: &PriceGrid) -> String {
        let a = self.format_price(grid.best_ask);
        let b = self.format_price(grid.best_bid);
        if a.len() >= b.len() { a } else { b }
    }

    fn mono_text_width_px(text_len: usize) -> f32 {
        (text_len as f32) * TEXT_SIZE * MONO_CHAR_ADVANCE
    }

    fn price_layout_for(&self, total_width: f32, grid: &PriceGrid) -> PriceLayout {
        let sample = self.price_sample_text(grid);
        let text_px = Self::mono_text_width_px(sample.len());

        let desired_total_gap = CHASE_CIRCLE_RADIUS * 2.0 + 4.0;
        let inside_pad_px = PRICE_TEXT_SIDE_PAD_MIN
            .max(desired_total_gap - COL_PADDING)
            .max(0.0);

        let price_px = (text_px + 2.0 * inside_pad_px).min(total_width.max(0.0));

        PriceLayout {
            price_px,
            inside_pad_px,
        }
    }

    fn column_ranges(&self, width: f32, price_px: f32) -> ColumnRanges {
        let total_gutter_width = COL_PADDING * Self::NUMBER_OF_COLUMN_GAPS;
        let usable_width = (width - total_gutter_width).max(0.0);

        let price_width = price_px.min(usable_width);

        let rest = (usable_width - price_width).max(0.0);
        let rest_ratio = ORDER_QTY_COLS_WIDTH + TRADE_QTY_COLS_WIDTH; // 0.80

        let trade_share = if rest_ratio > 0.0 {
            (TRADE_QTY_COLS_WIDTH / rest_ratio) * rest
        } else {
            0.0
        };

        // a narrow ladder still needs room for a traded size like "74.1k": take it from the
        // order columns, which keep at least a 6-character size ("361.5k")
        let trade_min = Self::mono_text_width_px(5) + 2.0;
        let order_min = Self::mono_text_width_px(6) + 2.0;
        let trade_each = (trade_share * 0.5)
            .max(trade_min.min(((rest - 2.0 * order_min) * 0.5).max(trade_share * 0.5)));
        let order_each = ((rest - 2.0 * trade_each) * 0.5).max(0.0);

        let bid_order_width = order_each;
        let sell_trades_width = trade_each;
        let buy_trades_width = trade_each;
        let ask_order_width = order_each;

        let mut cursor_x = 0.0;

        let bid_order_end = cursor_x + bid_order_width;
        let bid_order_range = (cursor_x, bid_order_end);
        cursor_x = bid_order_end + COL_PADDING;

        let sell_trades_end = cursor_x + sell_trades_width;
        let sell_trades_range = (cursor_x, sell_trades_end);
        cursor_x = sell_trades_end + COL_PADDING;

        let price_end = cursor_x + price_width;
        let price_range = (cursor_x, price_end);
        cursor_x = price_end + COL_PADDING;

        let buy_trades_end = cursor_x + buy_trades_width;
        let buy_trades_range = (cursor_x, buy_trades_end);
        cursor_x = buy_trades_end + COL_PADDING;

        let ask_order_end = cursor_x + ask_order_width;
        let ask_order_range = (cursor_x, ask_order_end);

        ColumnRanges {
            bid_order: bid_order_range,
            sell: sell_trades_range,
            price: price_range,
            buy: buy_trades_range,
            ask_order: ask_order_range,
        }
    }

    fn draw_row(
        &self,
        frame: &mut iced::widget::canvas::Frame,
        y: f32,
        price: Price,
        order_qty: Qty,
        is_bid: bool,
        side_color: iced::Color,
        text_color: iced::Color,
        max_order_qty: f32,
        trade_buy_qty: Qty,
        trade_sell_qty: Qty,
        max_trade_qty: f32,
        trade_buy_color: iced::Color,
        trade_sell_color: iced::Color,
        cols: &ColumnRanges,
    ) {
        let order_qty_f32 = order_qty.to_f32_lossy();
        let order_text = if order_qty_f32 > 0.0 {
            self.format_quantity(order_qty, price)
        } else {
            String::new()
        };
        let trade_buy_qty_f32 = trade_buy_qty.to_f32_lossy();
        let trade_sell_qty_f32 = trade_sell_qty.to_f32_lossy();

        if is_bid {
            Self::fill_bar(
                frame,
                cols.bid_order,
                y,
                ROW_HEIGHT,
                order_qty_f32,
                max_order_qty,
                side_color,
                true,
                0.20,
            );
            let qty_txt = order_text;
            let x_text = cols.bid_order.0 + 6.0;
            Self::draw_cell_text(frame, &qty_txt, x_text, y, text_color, Alignment::Start);
        } else {
            Self::fill_bar(
                frame,
                cols.ask_order,
                y,
                ROW_HEIGHT,
                order_qty_f32,
                max_order_qty,
                side_color,
                false,
                0.20,
            );
            let qty_txt = order_text;
            let x_text = cols.ask_order.1 - 6.0;
            Self::draw_cell_text(frame, &qty_txt, x_text, y, text_color, Alignment::End);
        }

        // Sell trades (right-to-left)
        Self::fill_bar(
            frame,
            cols.sell,
            y,
            ROW_HEIGHT,
            trade_sell_qty_f32,
            max_trade_qty,
            trade_sell_color,
            false,
            0.30,
        );
        let sell_txt = if trade_sell_qty_f32 > 0.0 {
            self.format_quantity(trade_sell_qty, price)
        } else {
            "".into()
        };
        Self::draw_cell_text(
            frame,
            &sell_txt,
            cols.sell.1 - 6.0,
            y,
            text_color,
            Alignment::End,
        );

        // Buy trades (left-to-right)
        Self::fill_bar(
            frame,
            cols.buy,
            y,
            ROW_HEIGHT,
            trade_buy_qty_f32,
            max_trade_qty,
            trade_buy_color,
            true,
            0.30,
        );
        let buy_txt = if trade_buy_qty_f32 > 0.0 {
            self.format_quantity(trade_buy_qty, price)
        } else {
            "".into()
        };
        Self::draw_cell_text(
            frame,
            &buy_txt,
            cols.buy.0 + 6.0,
            y,
            text_color,
            Alignment::Start,
        );

        // Price
        let price_text = self.format_price(price);
        let price_x_center = (cols.price.0 + cols.price.1) * 0.5;
        Self::draw_cell_text(
            frame,
            &price_text,
            price_x_center,
            y,
            side_color,
            Alignment::Center,
        );
    }

    fn fill_bar(
        frame: &mut iced::widget::canvas::Frame,
        (x_start, x_end): (f32, f32),
        y: f32,
        height: f32,
        value: f32,
        scale_value_max: f32,
        color: iced::Color,
        from_left: bool,
        alpha: f32,
    ) {
        if scale_value_max <= 0.0 || value <= 0.0 {
            return;
        }
        let col_width = x_end - x_start;

        let mut bar_width = (value / scale_value_max) * col_width.max(1.0);
        bar_width = bar_width.min(col_width);
        let bar_x = if from_left {
            x_start
        } else {
            x_end - bar_width
        };

        frame.fill_rectangle(
            Point::new(bar_x, y + 2.0),
            Size::new(bar_width, (height - 4.0).max(0.0)),
            iced::Color { a: alpha, ..color },
        );
    }

    fn draw_cell_text(
        frame: &mut iced::widget::canvas::Frame,
        text: &str,
        x_anchor: f32,
        y: f32,
        color: iced::Color,
        align: Alignment,
    ) {
        frame.fill_text(Text {
            content: text.to_string(),
            position: Point::new(x_anchor, y + ROW_HEIGHT / 2.0),
            color,
            size: TEXT_SIZE.into(),
            font: style::MONO,
            align_x: align.into(),
            align_y: Alignment::Center.into(),
            ..Default::default()
        });
    }

    fn draw_chase_trail(
        &self,
        frame: &mut iced::widget::canvas::Frame,
        grid: &PriceGrid,
        bounds: Rectangle,
        tracker: &ChaseTracker,
        pos_x: f32,
        best_offer_y: Option<f32>,
        color: iced::Color,
        is_bid: bool,
    ) {
        let radius = CHASE_CIRCLE_RADIUS;
        if let Some((start_p_raw, end_p_raw, alpha)) = tracker.segment() {
            let start_p = start_p_raw.round_to_side_step(is_bid, grid.tick);
            let end_p = end_p_raw.round_to_side_step(is_bid, grid.tick);

            let color = color.scale_alpha(alpha);
            let stroke_w = 2.0;
            let pad_to_circle = radius + stroke_w * 0.5;

            let start_y = self.price_to_screen_y(start_p, grid, bounds.height);
            let end_y = self
                .price_to_screen_y(end_p, grid, bounds.height)
                .or(best_offer_y);

            if let Some(end_y) = end_y {
                if let Some(start_y) = start_y {
                    let dy = end_y - start_y;
                    if dy.abs() > pad_to_circle {
                        let line_end_y = end_y - dy.signum() * pad_to_circle;
                        let line_path =
                            Path::line(Point::new(pos_x, start_y), Point::new(pos_x, line_end_y));
                        frame.stroke(
                            &line_path,
                            Stroke::default().with_color(color).with_width(stroke_w),
                        );
                    }
                }

                let circle = &Path::circle(Point::new(pos_x, end_y), radius);
                frame.fill(circle, color);
            }
        }
    }

    fn build_price_grid(&self) -> Option<PriceGrid> {
        let best_bid = match (self.best_price(Side::Bid), self.best_price(Side::Ask)) {
            (Some(bb), _) => bb,
            (None, Some(ba)) => ba.checked_add_steps(-1, self.step)?,
            (None, None) => {
                let (min_t, max_t) = self.trades.price_range()?;
                let steps = Price::steps_between_inclusive(min_t, max_t, self.step).unwrap_or(1);
                max_t.checked_add_steps(-(steps as i64 / 2), self.step)?
            }
        };
        let best_ask = best_bid.checked_add_steps(1, self.step)?;

        Some(PriceGrid {
            best_bid,
            best_ask,
            tick: self.step,
        })
    }

    fn visible_rows(&self, bounds: Rectangle, grid: &PriceGrid) -> (Vec<VisibleRow>, Maxima) {
        let asks_grouped = self.grouped_asks();
        let bids_grouped = self.grouped_bids();

        let mut visible: Vec<VisibleRow> = Vec::new();
        let mut maxima = Maxima::default();

        let mid_screen_y = bounds.height * 0.5;
        let scroll = self.scroll_px;

        let y0 = mid_screen_y + PriceGrid::top_y(0) - scroll;
        let idx_top = ((0.0 - y0) / ROW_HEIGHT).floor() as i32;

        let rows_needed = (bounds.height / ROW_HEIGHT).ceil() as i32 + 1;
        let idx_bottom = idx_top + rows_needed;

        for idx in idx_top..=idx_bottom {
            if idx == 0 {
                let top_y_screen = mid_screen_y + PriceGrid::top_y(0) - scroll;
                if top_y_screen < bounds.height && top_y_screen + ROW_HEIGHT > 0.0 {
                    let row = if self.config.show_spread
                        && self.ticker_info.exchange().is_depth_client_aggr()
                    {
                        DomRow::Spread
                    } else {
                        DomRow::CenterDivider
                    };

                    visible.push(VisibleRow {
                        row,
                        y: top_y_screen,
                        buy_t: Qty::default(),
                        sell_t: Qty::default(),
                    });
                }
                continue;
            }

            let Some(price) = grid.index_to_price(idx) else {
                continue;
            };

            let is_bid = idx > 0;
            let order_qty = if is_bid {
                bids_grouped.get(&price).copied().unwrap_or_default()
            } else {
                asks_grouped.get(&price).copied().unwrap_or_default()
            };

            let top_y_screen = mid_screen_y + PriceGrid::top_y(idx) - scroll;
            if top_y_screen >= bounds.height || top_y_screen + ROW_HEIGHT <= 0.0 {
                continue;
            }

            maxima.vis_max_order_qty = maxima.vis_max_order_qty.max(order_qty.to_f32_lossy());
            let (buy_t, sell_t) = self.trade_qty_at(price);
            maxima.vis_max_trade_qty = maxima
                .vis_max_trade_qty
                .max(buy_t.to_f32_lossy().max(sell_t.to_f32_lossy()));

            let row = if is_bid {
                DomRow::Bid {
                    price,
                    qty: order_qty,
                }
            } else {
                DomRow::Ask {
                    price,
                    qty: order_qty,
                }
            };

            visible.push(VisibleRow {
                row,
                y: top_y_screen,
                buy_t,
                sell_t,
            });
        }

        visible.sort_by(|a, b| a.y.total_cmp(&b.y));
        (visible, maxima)
    }

    fn price_to_screen_y(&self, price: Price, grid: &PriceGrid, bounds_height: f32) -> Option<f32> {
        let mid_screen_y = bounds_height * 0.5;
        let scroll = self.scroll_px;

        let idx = if price >= grid.best_ask {
            let steps = Price::steps_between_inclusive(grid.best_ask, price, grid.tick)?;
            -(steps as i32)
        } else if price <= grid.best_bid {
            let steps = Price::steps_between_inclusive(price, grid.best_bid, grid.tick)?;
            steps as i32
        } else {
            return Some(mid_screen_y - scroll);
        };

        let y = mid_screen_y + PriceGrid::top_y(idx) - scroll + ROW_HEIGHT / 2.0;
        Some(y)
    }
}

enum DomRow {
    Ask { price: Price, qty: Qty },
    Spread,
    CenterDivider,
    Bid { price: Price, qty: Qty },
}

struct PriceGrid {
    best_bid: Price,
    best_ask: Price,
    tick: PriceStep,
}

impl PriceGrid {
    /// Returns None for index 0 (spread row)
    fn index_to_price(&self, idx: i32) -> Option<Price> {
        if idx == 0 {
            return None;
        }
        if idx > 0 {
            let off = (idx - 1) as i64; // 1 => best_bid, 2 => best_bid - 1 tick
            self.best_bid.checked_add_steps(-off, self.tick)
        } else {
            let off = (-1 - idx) as i64; // -1 => best_ask, -2 => best_ask + 1 tick
            self.best_ask.checked_add_steps(off, self.tick)
        }
    }

    fn top_y(idx: i32) -> f32 {
        (idx as f32) * ROW_HEIGHT - ROW_HEIGHT * 0.5
    }
}
