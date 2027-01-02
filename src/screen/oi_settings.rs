//! OI Zones settings: a small panel at the top right of the window, opened with the OI Zones
//! button (or its ⚙), that picks which strikes, zones and lines the gold walls show.

use crate::oi_zones::{ExpiryPick, GoldSource, OiView, Place, ZoneFilter};
use crate::style;
use iced::widget::{button, checkbox, column, container, opaque, row, slider, space, text};
use iced::{Alignment, Element, Length, padding};

#[derive(Debug, Clone)]
pub enum Message {
    Set(OiView),
    Reset,
    Close,
    /// Open CME's bulletin in the browser and wait for the saved PDF.
    CmeOpen,
    /// Open the bulletin in the user's own default browser instead.
    OwnBrowser(Bulletin),
    /// Put the bulletin's address on the clipboard.
    CopyLink(Bulletin),
    /// Pick a saved CME bulletin from disk.
    CmeChoose,
}

/// The two CME files VAYNEX reads.
#[derive(Debug, Clone, Copy)]
pub enum Bulletin {
    Gold,
    Us100,
}

impl Bulletin {
    pub fn url(self) -> &'static str {
        match self {
            Bulletin::Gold => crate::oi_zones::cme::URL,
            Bulletin::Us100 => crate::oi_zones::cme_nq::URL,
        }
    }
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

    // one row per thing on the chart: off, or where it is
    let place_row = |label: &'static str, now: Place, set: fn(&mut OiView, Place)| {
        let mut line = row![text(label).size(12.5).font(style::UI_BOLD).width(44)]
            .spacing(4)
            .align_y(Alignment::Center);
        for (name, place) in [
            ("Off", Place::Off),
            ("Left", Place::Left),
            ("Center", Place::Center),
            ("Right", Place::Right),
        ] {
            let active = now == place;
            line = line.push(
                button(text(name).size(12))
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
                        set(&mut next, place);
                        Message::Set(next)
                    }),
            );
        }
        line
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

    let source_button = |label: &'static str, source: GoldSource| {
        let active = v.gold_source == source;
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
                next.gold_source = source;
                Message::Set(next)
            })
    };
    let small_button = |label: &'static str, message: Message| {
        button(text(label).size(12))
            .padding([4, 10])
            .style(|theme, status| style::button::bordered_toggle(theme, status, false))
            .on_press(message)
    };
    let gold_details: Element<'a, Message> = match v.gold_source {
        GoldSource::Cme => {
            let cme = crate::oi_zones::cme::status();
            let state = if cme.checking {"Checking CME DataMine…".to_string()} else if cme.waiting_since.is_some() {
                "Waiting for Section 64… check the browser if a prompt appears.".to_string()
            } else if let Some(err) = &cme.error {
                format!("Problem: {err}")
            } else if let Some(day) = &cme.loaded {
                format!("CME {day} · {}{}",if cme.final_issue {"Final"} else {"Preliminary"},cme.checked.map(|t|format!(" · checked {t}")).unwrap_or_default())
            } else {
                "No CME file yet".to_string()
            };
            column![
                text(state).size(12),
                row![
                    small_button("Download CME PDF", Message::CmeOpen),
                    small_button("Choose file…", Message::CmeChoose),
                ]
                .spacing(6),
                row![
                    small_button("Open in my browser", Message::OwnBrowser(Bulletin::Gold)),
                    small_button("Copy link", Message::CopyLink(Bulletin::Gold)),
                ]
                .spacing(6),
                muted("Download not starting? Use one of these two and save the PDF to Downloads. VAYNEX picks it up by itself."),
                toggle("NY browser refresh (I have CME permission)", v.cme_browser_ny, |v,b| v.cme_browser_ny=b),
                muted(if crate::oi_zones::cme::configured() {
                    "DataMine enabled · Gold checks on OI activation and again at 09:30–09:40 New York. Last valid data stays on screen during refresh."
                } else {
                    "Browser mode · With permission for automated access, refresh once on weekdays at 09:30–09:40 New York while gold CME OI is on. Chrome or Edge opens and the PDF is imported automatically."
                }),
                muted("Daily OI · Section 64 PDF or DailyBulletin PDF ZIP. Files in Downloads and cme/inbox are imported automatically while gold CME is enabled. Originals are kept."),
            ]
            .spacing(6)
            .into()
        }
        GoldSource::Etf => muted("GLD and IAU ETF options with strikes scaled to gold. An estimate only: their heavy strikes do not match CME's.").into(),
        GoldSource::Binance => muted("Binance XAU options at their own strikes (K) on XAUUSDT and the XAUUSD CFD. A very small market, far from CME's.").into(),
    };

    let level_text = |pct: f64| {
        if pct <= 0.0 {
            "all strikes".to_string()
        } else {
            format!("≥ {pct:.0}% of the heaviest strike on screen")
        }
    };
    let level_slider = |label: &'static str, pct: f64, set: fn(&mut OiView, f64)| {
        column![
            row![
                text(label).size(12).width(70),
                slider(0.0..=60.0, pct, move |p| {
                    let mut next = crate::oi_zones::view();
                    set(&mut next, p);
                    Message::Set(next)
                })
                .step(5.0)
                .width(Length::Fill),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
            text(level_text(pct)).size(11.5),
        ]
        .spacing(2)
    };

    let body = column![
        row![
            text("OI · GEX · DEX settings").size(14).font(style::UI_BOLD),
            space::horizontal(),
            button(text("✕").size(12))
                .padding([2, 8])
                .style(|theme, status| style::button::transparent(theme, status, false))
                .on_press(Message::Close),
        ]
        .align_y(Alignment::Center),
        text("Show on the chart").size(12.5).style(style::text_color::title),
        place_row("OI", v.oi, |v, p| v.oi = p),
        place_row("Bars", v.oi_bars, |v, p| v.oi_bars = p),
        place_row("GEX", v.gex, |v, p| v.gex = p),
        place_row("DEX", v.dex, |v, p| v.dex = p),
        toggle("GEX / DEX folded into the CALM / FAST bar (point at it for the numbers)", v.folded, |v, b| v.folded = b),
        toggle("CALM / FAST bar at the price axis", v.gamma_strip, |v, b| v.gamma_strip = b),
        toggle("CALM / FAST zones behind the chart", v.gamma_zones, |v, b| v.gamma_zones = b),
        muted("OI = lines, Bars = the same open contracts as bars. In the bars red = calls, green = puts. Beside the GEX bars: SUPPORT / RESIST = price tends to slow there, BREAK = it tends to run through, MIXED = no lean. GEX: how hard hedging pushes at a strike; CALM = moves tend to slow, FAST = to speed up. DEX: where the biggest bets are. GEX and DEX are estimates; point at a bar for its numbers."),
        toggle("Options Insight panel (gold on CME)", v.insight, |v, b| v.insight = b),
        toggle("Options Insight folded to its heading (click the heading to open it)", v.insight_folded, |v, b| v.insight_folded = b),
        toggle("Opened / closed contracts as bars at the chart's left edge (within 2% of the price)", v.insight_marks, |v, b| v.insight_marks = b),
        muted("What was opened and closed on the day, which side costs more, and how dear options are."),
        text("Gold options source").size(12.5).style(style::text_color::title),
        row![
            source_button("CME (COMEX)", GoldSource::Cme),
            source_button("GLD / IAU", GoldSource::Etf),
            source_button("Binance", GoldSource::Binance),
        ]
        .spacing(4),
        gold_details,
        text("US100 options file (CME NQ)").size(12.5).style(style::text_color::title),
        row![
            small_button("Open in my browser", Message::OwnBrowser(Bulletin::Us100)),
            small_button("Copy link", Message::CopyLink(Bulletin::Us100)),
        ]
        .spacing(6),
        muted("US100 loads by itself with a US100 chart open. These two are for when it does not: save the PDF to Downloads."),
        toggle("BTC options from chart exchange", v.btc_same_venue, |v, b| v.btc_same_venue = b),
        muted("Binance, Bybit and OKX use their own option strikes. Turn off to see the combined market."),
        text("Expiry (which options count)").size(12.5).style(style::text_color::title),
        row![
            expiry_button("Nearest", ExpiryPick::Nearest),
            expiry_button("Within 1 week", ExpiryPick::Week),
            expiry_button("All ≤ 35 days", ExpiryPick::All),
        ]
        .spacing(4),
        muted("Nearest uses the first expiry. The 35-day view sums open interest across expiries."),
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
        level_slider("BTC", v.strike_min_pct, |v, p| v.strike_min_pct = p),
        level_slider("Gold CME", v.cme_strike_min_pct, |v, p| v.cme_strike_min_pct = p),
        level_slider("US100", v.us100_strike_min_pct, |v, p| v.us100_strike_min_pct = p),
        muted("Small strikes hidden below the level; heavier = thicker and brighter. Gold on GLD / Binance uses the BTC level."),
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
        toggle("Gamma Flip (estimated)", v.gamma_flip, |v, b| v.gamma_flip = b),
        muted("Estimated sign change using a model for dealer positioning."),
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
        Message::CmeOpen => {
            std::thread::spawn(crate::oi_zones::cme::open_in_browser);
            true
        }
        Message::OwnBrowser(which) => {
            std::thread::spawn(move || match which {
                Bulletin::Gold => crate::oi_zones::cme::open_in_own_browser(),
                Bulletin::Us100 => crate::oi_zones::cme_nq::open_in_own_browser(),
            });
            true
        }
        // the caller fills the clipboard
        Message::CopyLink(which) => {
            match which {
                Bulletin::Gold => crate::oi_zones::cme::wait_for_saved(),
                Bulletin::Us100 => crate::oi_zones::cme_nq::wait_for_saved(),
            }
            true
        }
        Message::CmeChoose => {
            std::thread::spawn(|| {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("CME bulletin (PDF or ZIP)", &["pdf", "zip"])
                    .pick_file()
                {
                    crate::oi_zones::cme::import_file(&path);
                }
            });
            true
        }
    }
}
