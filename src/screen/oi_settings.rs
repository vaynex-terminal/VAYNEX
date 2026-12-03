//! OI Zones settings: a small panel at the top right of the window, opened with the OI Zones
//! button (or its ⚙), that picks which strikes, zones and lines the gold walls show.

use crate::oi_zones::{ExpiryPick, OiView, ZoneFilter};
use crate::style;
use iced::widget::{button, checkbox, column, container, opaque, row, slider, space, text};
use iced::{Alignment, Element, Length, padding};

#[derive(Debug, Clone)]
pub enum Message {
    Set(OiView),
    Reset,
    Close,
}

pub fn view<'a>() -> Element<'a, Message> {
    let v = crate::oi_zones::view();
    let muted = |s: &'static str| text(s).size(11.5).style(style::text_color::muted);
    let toggle = |label: &'static str, on: bool, set: fn(&mut OiView, bool)| {
        checkbox(on)
            .label(label)
            .size(14)
            .text_size(12.5)
            .on_toggle(move |b| {
                let mut next = crate::oi_zones::view();
                set(&mut next, b);
                Message::Set(next)
            })
    };

    let filter_button = |label: &'static str, filter: ZoneFilter| {
        let active = v.zones == filter;
        button(text(label).size(12))
            .padding([4, 8])
            .style(move |theme, status| {
                if active {
                    style::button::accent_toggle(theme, status, true)
                } else {
                    style::button::bordered_toggle(theme, status, false)
                }
            })
            .on_press({
                let mut next = v;
                next.zones = filter;
                Message::Set(next)
            })
    };

    let expiry_button = |label: &'static str, pick: ExpiryPick| {
        let active = v.expiry == pick;
        button(text(label).size(12))
            .padding([4, 8])
            .style(move |theme, status| {
                if active {
                    style::button::accent_toggle(theme, status, true)
                } else {
                    style::button::bordered_toggle(theme, status, false)
                }
            })
            .on_press({
                let mut next = v;
                next.expiry = pick;
                Message::Set(next)
            })
    };

    let strike_level = if v.strike_min_pct <= 0.0 {
        "all strikes".to_string()
    } else {
        format!(
            "≥ {:.0}% of the heaviest strike on screen",
            v.strike_min_pct
        )
    };

    let body = column![
        row![
            text("OI Zones settings").size(14).font(style::UI_BOLD),
            space::horizontal(),
            button(text("✕").size(12))
                .padding([2, 8])
                .style(|theme, status| style::button::transparent(theme, status, false))
                .on_press(Message::Close),
        ]
        .align_y(Alignment::Center),
        text("Gold options source").size(12.5).style(style::text_color::title),
        toggle("Binance XAU options", v.binance_gold && !v.goldflow_prices, |v, b| {
            v.binance_gold = b;
            v.goldflow_prices = false;
        }),
        toggle("GoldFlow / MT5 export", v.goldflow_prices, |v, b| {
            v.goldflow_prices = b;
            if !b {
                v.binance_gold = true;
            }
        }),
        muted("Turn both off for GLD / IAU ETF estimates. The Binance source covers XAUUSDT and XAUUSD CFD."),
        toggle("BTC options from chart exchange", v.btc_same_venue, |v, b| v.btc_same_venue = b),
        muted("Binance, Bybit and OKX use their own option strikes. Turn off to see the combined market."),
        text("Expiry (which options count)").size(12.5).style(style::text_color::title),
        row![
            expiry_button("Nearest", ExpiryPick::Nearest),
            expiry_button("Within 1 week", ExpiryPick::Week),
            expiry_button("All ≤ 35 days", ExpiryPick::All),
        ]
        .spacing(4),
        muted("Nearest: what pins price today (as on MT5 GoldFlow). 35 days: the big structural walls."),
        text("Zones (the merged walls)").size(12.5).style(style::text_color::title),
        row![
            filter_button("All", ZoneFilter::All),
            filter_button("Heavy", ZoneFilter::Heavy),
            filter_button("◆◆ only", ZoneFilter::Confluence),
            filter_button("Off", ZoneFilter::Off),
        ]
        .spacing(4),
        muted("Heavy: the big walls. ◆◆: where GLD and IAU agree."),
        toggle("Hide broken zones (else drawn faded)", v.hide_broken, |v, b| v.hide_broken = b),
        muted("Zones say what price did there today: tested ×N, broken (faded, dashed), retest held."),
        text("Strikes (every option strike)").size(12.5).style(style::text_color::title),
        toggle("Show strike lines", v.strikes, |v, b| v.strikes = b),
        toggle("Strike prices + OI", v.strike_labels, |v, b| v.strike_labels = b),
        row![
            text("Show").size(12),
            slider(0.0..=60.0, v.strike_min_pct, |pct| {
                let mut next = crate::oi_zones::view();
                next.strike_min_pct = pct;
                Message::Set(next)
            })
            .step(5.0)
            .width(Length::Fill),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
        muted("Small strikes hidden below the level; heavier = thicker and brighter."),
        text(strike_level).size(11.5),
        text("Look").size(12.5).style(style::text_color::title),
        row![
            text(format!("Opacity {}%", v.opacity.min(100))).size(12).width(90),
            slider(0.0..=100.0, f64::from(v.opacity.min(100)), |pct| {
                let mut next = crate::oi_zones::view();
                next.opacity = pct.round() as u8;
                Message::Set(next)
            })
            .step(5.0)
            .width(Length::Fill),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
        text("Lines").size(12.5).style(style::text_color::title),
        toggle("Expected move 1SD / 2SD", v.expected_move, |v, b| v.expected_move = b),
        toggle("Expected-move cone (day / week ±1σ)", v.em_cone, |v, b| v.em_cone = b),
        muted("From the live bar forward: 1σ = daily move × √days, from the options' IV."),
        toggle("Dealer-flow flip (zero gamma)", v.gamma_flip, |v, b| v.gamma_flip = b),
        muted("Where dealers' net gamma changes sign: above it they damp moves, below it they chase them."),
        toggle("Max pain", v.max_pain, |v, b| v.max_pain = b),
        toggle("Call wall / Put wall", v.call_put_walls, |v, b| v.call_put_walls = b),
        toggle("Net GEX in the status line", v.net_gex, |v, b| v.net_gex = b),
        toggle("Walls beyond the screen (▲ / ▼)", v.offscreen, |v, b| v.offscreen = b),
        toggle("Price-axis tags", v.axis_tags, |v, b| v.axis_tags = b),
        toggle("Status line (sources, age)", v.status, |v, b| v.status = b),
        row![
            space::horizontal(),
            button(text("Reset to default").size(12))
                .padding([4, 10])
                .style(|theme, status| style::button::bordered_toggle(theme, status, false))
                .on_press(Message::Reset),
        ],
    ]
    .spacing(8)
    .width(300);

    let panel = container(iced::widget::scrollable(
        container(body).padding(iced::Padding::ZERO.right(10)),
    ))
    .padding(14)
    .max_height(680)
    .style(style::context_menu);
    // top right, under the top bar and the tab strip
    container(opaque(panel))
        .width(Length::Fill)
        .align_x(Alignment::End)
        .padding(padding::top(84).right(70))
        .into()
}

pub fn update(message: Message) -> bool {
    match message {
        Message::Set(next) => {
            crate::oi_zones::set_view(next);
            true
        }
        Message::Reset => {
            crate::oi_zones::set_view(OiView::default());
            true
        }
        Message::Close => false,
    }
}
