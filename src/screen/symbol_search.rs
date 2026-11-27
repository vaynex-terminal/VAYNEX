//! TradingView-style symbol search: a centred dialog with a search box, category chips and
//! one row per market showing symbol, full name, contract type, price, change and exchange.

use crate::screen::sidebar::tickers_table::{SearchHit, TickersTable};
use crate::screen::symbols::Category;
use crate::style::{self, Icon, icon_text};
use exchange::Ticker;
use iced::widget::{
    button, center, column, container, mouse_area, opaque, row, scrollable, space, text, text_input,
};
use iced::{Alignment, Element, Length, Theme};

const MAX_RESULTS: usize = 120;

#[derive(Debug, Clone)]
pub enum Message {
    Query(String),
    Category(Option<Category>),
    Select(Ticker),
    /// Enter in the search box: open the top result.
    Submit,
    ToggleFavorite(Ticker),
    Close,
}

#[derive(Debug, Clone)]
pub struct State {
    pub query: String,
    pub category: Option<Category>,
    pub input_id: iced::widget::Id,
}

impl State {
    pub fn new() -> Self {
        Self {
            query: String::new(),
            category: None,
            input_id: iced::widget::Id::unique(),
        }
    }
}

pub fn view<'a>(state: &'a State, table: &'a TickersTable) -> Element<'a, Message> {
    let search = row![
        icon_text(Icon::Search, 16).style(style::text_color::muted),
        text_input(
            "Symbol, name or exchange (e.g. XAU, gold, BTC)",
            &state.query
        )
        .id(state.input_id.clone())
        .on_input(Message::Query)
        .on_submit(Message::Submit)
        .size(16)
        .padding(8)
        .style(|theme, status| style::validated_text_input(theme, status, true)),
        button(icon_text(Icon::Close, 12))
            .padding([6, 8])
            .style(|theme, status| style::button::transparent(theme, status, false))
            .on_press(Message::Close),
    ]
    .spacing(10)
    .align_y(Alignment::Center);

    let chip = |label: &'static str, value: Option<Category>| {
        let active = state.category == value;
        button(text(label).size(12.5))
            .padding([5, 12])
            .style(move |theme, status| style::button::top_bar(theme, status, active))
            .on_press(Message::Category(value))
    };
    let mut chips = row![chip("All", None)].spacing(6);
    for category in Category::ALL {
        chips = chips.push(chip(category.short(), Some(category)));
    }

    let hits = table.search_hits(&state.query, state.category, MAX_RESULTS);
    let mut list = column![].spacing(1);
    if hits.is_empty() {
        list = list.push(
            container(
                text("No symbols match. Try another name or category.")
                    .style(style::text_color::muted),
            )
            .padding(20),
        );
    }
    for hit in hits {
        list = list.push(hit_row(hit));
    }

    let body = column![
        search,
        chips,
        scrollable::Scrollable::with_direction(
            list,
            scrollable::Direction::Vertical(
                scrollable::Scrollbar::new().width(6).scroller_width(4)
            ),
        )
        .style(style::scroll_bar)
        .height(Length::Fill),
    ]
    .spacing(12);

    let dialog = container(body)
        .width(760)
        .height(640)
        .padding(16)
        .style(style::context_menu);

    mouse_area(
        center(opaque(dialog)).style(|_theme: &Theme| container::Style {
            background: Some(iced::Color::BLACK.scale_alpha(0.45).into()),
            ..Default::default()
        }),
    )
    .on_press(Message::Close)
    .into()
}

fn hit_row<'a>(hit: SearchHit) -> Element<'a, Message> {
    let negative = hit.change_pct < 0.0;
    let star = if hit.favorited {
        Icon::StarFilled
    } else {
        Icon::Star
    };
    let ticker = hit.ticker;

    let left = column![
        row![
            text(hit.info.symbol.clone())
                .size(14)
                .font(style::UI_SEMIBOLD),
            container(text(hit.info.contract.to_uppercase()).size(9.5))
                .padding([1, 5])
                .style(style::venue_badge),
            container(text(hit.info.category.short().to_uppercase()).size(9.5))
                .padding([1, 5])
                .style(style::venue_badge),
        ]
        .spacing(6)
        .align_y(Alignment::Center),
        text(hit.info.description.clone())
            .size(12)
            .style(style::text_color::muted),
    ]
    .spacing(2)
    .width(Length::Fill);

    let price = column![
        text(format_price(hit.price)).size(13).font(style::MONO),
        text(format!("{:+.2}%", hit.change_pct))
            .size(11.5)
            .style(move |theme: &Theme| {
                let palette = theme.extended_palette();
                iced::widget::text::Style {
                    color: Some(if negative {
                        palette.danger.base.color
                    } else {
                        palette.success.base.color
                    }),
                }
            }),
    ]
    .align_x(Alignment::End)
    .width(110);

    let venue = row![
        text(hit.info.venue).size(12.5),
        icon_text(style::venue_icon(ticker.exchange.venue()), 14),
    ]
    .spacing(6)
    .align_y(Alignment::Center)
    .width(120);

    let fav = button(icon_text(star, 13))
        .padding([4, 6])
        .style(|theme, status| style::button::transparent(theme, status, false))
        .on_press(Message::ToggleFavorite(ticker));

    button(
        row![left, price, space::horizontal().width(16), venue, fav]
            .spacing(8)
            .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .padding([7, 10])
    .style(|theme, status| style::button::top_bar(theme, status, false))
    .on_press(Message::Select(ticker))
    .into()
}

fn format_price(price: f64) -> String {
    if price >= 1000.0 {
        format!("{price:.2}")
    } else if price >= 1.0 {
        format!("{price:.4}")
    } else {
        format!("{price:.6}")
    }
}
