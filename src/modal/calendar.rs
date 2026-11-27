//! Economic calendar panel (sidebar): this week's events from Forex Factory, grouped by day in
//! the chart time zone, with impact / currency filters, a live countdown to the next release,
//! the actual figures (green better / red worse than forecast for the currency), a click-to-open
//! detail per event and the switch for the event markers on the charts.

use crate::style;
use data::calendar::{self, Event, Filters, Impact, info};
use iced::widget::{button, column, container, row, rule, scrollable, space, text};
use iced::{Alignment, Color, Element, Length, Theme, padding};
use std::sync::Mutex;

const LIST_ID: &str = "economic-calendar-list";
/// Events starting within this are highlighted.
const SOON_MS: i64 = 15 * 60_000;
/// "12m ago" is shown this long after an event.
const AGO_MS: i64 = 6 * 3_600_000;
/// A released event shows "…" in the Actual column this long while the figure is awaited.
const AWAIT_MS: i64 = 30 * 60_000;

/// The event whose detail is open (its key).
static EXPANDED: Mutex<Option<String>> = Mutex::new(None);

fn key(event: &Event) -> String {
    format!("{}|{}|{}", event.time_ms, event.country, event.title)
}

/// Scroll the list to the current time (on opening the panel).
pub fn scroll_to_now<T>() -> iced::Task<T> {
    let filters = calendar::filters();
    let now = chrono::Utc::now().timestamp_millis();
    let shown: Vec<i64> = calendar::events()
        .iter()
        .filter(|e| filters.shows(e))
        .map(|e| e.time_ms)
        .collect();
    if shown.is_empty() {
        return iced::Task::none();
    }
    let before = shown.iter().filter(|t| **t <= now).count();
    // a few rows of the past stay in view
    let y = (before.saturating_sub(4) as f32 / shown.len() as f32).clamp(0.0, 1.0);
    iced::widget::operation::snap_to(
        LIST_ID,
        iced::widget::scrollable::RelativeOffset { x: 0.0, y },
    )
}

pub const CURRENCIES: [&str; 9] = [
    "USD", "EUR", "GBP", "JPY", "CNY", "AUD", "CAD", "CHF", "NZD",
];

#[derive(Debug, Clone)]
pub enum Message {
    ToggleImpact(usize),
    ToggleCurrency(&'static str),
    AllCurrencies,
    ToggleChartMarkers,
    ToggleChartMedium,
    Refresh,
    OpenWeb,
    ToggleDetail(String),
}

pub enum Action {
    OpenUrl(&'static str),
}

pub fn update(message: Message) -> Option<Action> {
    let mut filters = calendar::filters();
    match message {
        Message::ToggleImpact(i) => {
            filters.impacts[i] = !filters.impacts[i];
        }
        Message::ToggleCurrency(code) => {
            if let Some(pos) = filters.currencies.iter().position(|c| c == code) {
                filters.currencies.remove(pos);
            } else {
                filters.currencies.push(code.to_owned());
            }
        }
        Message::AllCurrencies => filters.currencies.clear(),
        Message::ToggleChartMarkers => filters.chart_markers = !filters.chart_markers,
        Message::ToggleChartMedium => filters.chart_medium = !filters.chart_medium,
        Message::Refresh => {
            crate::calendar_feed::request_refresh();
            return None;
        }
        Message::OpenWeb => return Some(Action::OpenUrl(calendar::WEB_CALENDAR)),
        Message::ToggleDetail(k) => {
            if let Ok(mut open) = EXPANDED.lock() {
                *open = if open.as_deref() == Some(k.as_str()) {
                    None
                } else {
                    Some(k)
                };
            }
            return None;
        }
    }
    calendar::set_filters(filters);
    None
}

pub fn impact_color(impact: Impact) -> Color {
    match impact {
        Impact::High => Color::from_rgb8(232, 72, 72),
        Impact::Medium => Color::from_rgb8(240, 150, 50),
        Impact::Low => Color::from_rgb8(225, 205, 80),
        Impact::Holiday => Color::from_rgb8(140, 140, 150),
    }
}

fn chip<'a>(label: String, on: bool, message: Message) -> Element<'a, Message> {
    button(text(label).size(style::text_size::SMALL))
        .padding([2, 7])
        .style(move |theme: &Theme, status| style::button::bordered_toggle(theme, status, on))
        .on_press(message)
        .into()
}

fn impact_box<'a>(impact: Impact) -> Element<'a, Message> {
    let color = impact_color(impact);
    container(space::horizontal().width(Length::Fixed(10.0)))
        .height(Length::Fixed(12.0))
        .width(Length::Fixed(10.0))
        .style(move |_theme: &Theme| container::Style {
            background: Some(color.into()),
            border: iced::border::rounded(2),
            ..Default::default()
        })
        .into()
}

fn ago(ms: i64) -> String {
    let m = ms / 60_000;
    if m < 60 {
        format!("{m}m")
    } else if m < 48 * 60 {
        format!("{}h {:02}m", m / 60, m % 60)
    } else {
        format!("{}d {}h", m / 1440, m % 1440 / 60)
    }
}

/// "00:06:12", "1d 03:12:05".
fn clock(ms: i64) -> String {
    let s = ms.max(0) / 1000;
    let (d, h, m, s) = (s / 86_400, s % 86_400 / 3600, s % 3600 / 60, s % 60);
    if d > 0 {
        format!("{d}d {h:02}:{m:02}:{s:02}")
    } else {
        format!("{h:02}:{m:02}:{s:02}")
    }
}

/// "in 2h 15m", "in 40s", "12m ago", "just now"; empty for events long past.
fn relative(time_ms: i64, now: i64) -> String {
    let diff = time_ms - now;
    if diff > 0 {
        if diff < 60_000 {
            format!("in {}s", diff / 1000 + 1)
        } else {
            format!("in {}", ago(diff))
        }
    } else if -diff < 60_000 {
        "just now".to_owned()
    } else if -diff < AGO_MS {
        format!("{} ago", ago(-diff))
    } else {
        String::new()
    }
}

fn surprise_color(theme: &Theme, surprise: i8) -> Option<Color> {
    let palette = theme.extended_palette();
    match surprise {
        1 => Some(palette.success.base.color),
        -1 => Some(palette.danger.base.color),
        _ => None,
    }
}

/// The open detail of one event: what it is, why it matters for gold, the usual volatility,
/// the figures and (once released) a plain reading.
fn detail<'a>(event: &Event) -> Element<'a, Message> {
    let label = |s: &'static str| {
        text(s)
            .size(style::text_size::TINY)
            .style(style::secondary_text)
    };
    let body = |s: String| text(s).size(style::text_size::SMALL);
    let mut col = column![].spacing(3);
    match info::about(&event.title, &event.country) {
        Some(about) => {
            col = col
                .push(label("What it is"))
                .push(body(about.what.to_owned()))
                .push(label("Why it matters for gold"))
                .push(body(about.gold.to_owned()))
                .push(label("Typical volatility"))
                .push(body(about.volatility.to_owned()));
        }
        None => {
            col = col.push(
                text("No built-in note for this release.")
                    .size(style::text_size::SMALL)
                    .style(style::secondary_text),
            );
        }
    }
    if event.has_figures() || !event.actual.is_empty() {
        let dash = |s: &str| {
            if s.is_empty() {
                "—".to_owned()
            } else {
                s.to_owned()
            }
        };
        let previous = if event.revised.is_empty() {
            dash(&event.previous)
        } else {
            format!("{} (revised from {})", event.revised, dash(&event.previous))
        };
        let surprise = event.surprise;
        col = col.push(label("Figures")).push(
            row![
                body(format!("Forecast {}", dash(&event.forecast))),
                body(format!("Previous {previous}")),
                text(format!(
                    "Actual {}",
                    if event.actual.is_empty() {
                        "not out yet".to_owned()
                    } else {
                        event.actual.clone()
                    }
                ))
                .size(style::text_size::SMALL)
                .font(style::UI_SEMIBOLD)
                .style(move |theme: &Theme| text::Style {
                    color: surprise_color(theme, surprise)
                }),
            ]
            .spacing(14),
        );
    }
    if let Some(reading) = info::reading(event) {
        let surprise = event.surprise;
        col = col.push(label("What it usually means")).push(
            text(reading)
                .size(style::text_size::SMALL)
                .style(move |theme: &Theme| text::Style {
                    color: surprise_color(theme, surprise),
                }),
        );
    }
    container(col)
        .padding([6, 10])
        .width(Length::Fill)
        .style(|theme: &Theme| container::Style {
            background: Some(
                theme
                    .extended_palette()
                    .background
                    .weak
                    .color
                    .scale_alpha(0.5)
                    .into(),
            ),
            border: iced::border::rounded(4),
            ..Default::default()
        })
        .into()
}

pub fn view<'a>(timezone: data::UserTimezone) -> Element<'a, Message> {
    let filters: Filters = calendar::filters();
    let events: Vec<Event> = calendar::events();
    let now = chrono::Utc::now().timestamp_millis();
    let expanded = EXPANDED.lock().ok().and_then(|e| e.clone());
    let fmt = |ms: i64, spec: &str| {
        timezone
            .format_with_kind(ms, data::config::timezone::TimeLabelKind::Custom(spec))
            .unwrap_or_default()
    };

    // header: source, last update, refresh, link
    let fetched = calendar::fetched_ms();
    let status = if crate::calendar_feed::is_fetching() {
        "updating…".to_owned()
    } else if let Some(err) = crate::calendar_feed::last_error() {
        err
    } else if fetched > 0 {
        format!("updated {} ago", ago(now - fetched))
    } else {
        "loading…".to_owned()
    };
    let header = row![
        column![
            text("Economic Calendar").size(style::text_size::TITLE),
            text(format!("Forex Factory · {status}"))
                .size(style::text_size::SMALL)
                .style(style::secondary_text),
        ]
        .spacing(2),
        space::horizontal(),
        button(text("Refresh").size(style::text_size::SMALL))
            .padding([3, 8])
            .style(|theme: &Theme, status| style::button::transparent(theme, status, false))
            .on_press(Message::Refresh),
        button(text("forexfactory.com ↗").size(style::text_size::SMALL))
            .padding([3, 8])
            .style(|theme: &Theme, status| style::button::bordered_toggle(theme, status, false))
            .on_press(Message::OpenWeb),
    ]
    .spacing(6)
    .align_y(Alignment::Center);

    // filters
    let mut impacts = row![
        text("Impact")
            .size(style::text_size::SMALL)
            .style(style::secondary_text)
    ]
    .spacing(5)
    .align_y(Alignment::Center);
    for (i, impact) in Impact::FILTERABLE.iter().enumerate() {
        impacts = impacts.push(
            button(
                row![
                    impact_box(*impact),
                    text(impact.label()).size(style::text_size::SMALL)
                ]
                .spacing(4)
                .align_y(Alignment::Center),
            )
            .padding([2, 7])
            .style({
                let on = filters.impacts[i];
                move |theme: &Theme, status| style::button::bordered_toggle(theme, status, on)
            })
            .on_press(Message::ToggleImpact(i)),
        );
    }
    let mut currencies = row![chip(
        "All".to_owned(),
        filters.currencies.is_empty(),
        Message::AllCurrencies
    )]
    .spacing(4)
    .align_y(Alignment::Center);
    for code in CURRENCIES {
        let on = filters.currencies.iter().any(|c| c == code);
        currencies = currencies.push(chip(code.to_owned(), on, Message::ToggleCurrency(code)));
    }
    let chart_row = row![
        text("Chart markers")
            .size(style::text_size::SMALL)
            .style(style::secondary_text),
        chip(
            format!("{} high impact", filters.chart_currencies.join("/")),
            filters.chart_markers,
            Message::ToggleChartMarkers
        ),
        chip(
            "+ medium".to_owned(),
            filters.chart_markers && filters.chart_medium,
            Message::ToggleChartMedium
        ),
    ]
    .spacing(5)
    .align_y(Alignment::Center);

    // live countdown to the next timed release of the shown events (the most important one when
    // several come out together)
    let upcoming: Vec<&Event> = events
        .iter()
        .filter(|e| {
            e.time_ms > now && !e.all_day && e.impact != Impact::Holiday && filters.shows(e)
        })
        .collect();
    let next_row: Element<'_, Message> = match upcoming.first() {
        Some(first) => {
            let together: Vec<&&Event> = upcoming
                .iter()
                .filter(|e| e.time_ms == first.time_ms)
                .collect();
            let e = together
                .iter()
                .min_by_key(|e| e.impact)
                .copied()
                .copied()
                .unwrap_or(first);
            let color = impact_color(e.impact);
            let soon = e.time_ms - now <= SOON_MS;
            let more = together.len() - 1;
            let title = if more > 0 {
                format!("{} {}  +{more} more", e.country, e.title)
            } else {
                format!("{} {}", e.country, e.title)
            };
            container(
                row![
                    impact_box(e.impact),
                    text("Next:")
                        .size(style::text_size::BODY)
                        .style(style::secondary_text),
                    text(title)
                        .size(style::text_size::BODY)
                        .font(style::UI_SEMIBOLD)
                        .style(move |_theme: &Theme| text::Style { color: Some(color) }),
                    space::horizontal(),
                    text(format!("{} ·", fmt(e.time_ms, "%a %H:%M")))
                        .size(style::text_size::SMALL)
                        .style(style::secondary_text),
                    text(format!("in {}", clock(e.time_ms - now)))
                        .size(style::text_size::TITLE)
                        .font(style::MONO)
                        .style(move |theme: &Theme| text::Style {
                            color: Some(if soon {
                                color
                            } else {
                                theme.extended_palette().background.base.text
                            }),
                        }),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .padding([6, 8])
            .style(move |theme: &Theme| {
                let mut s = style::modal_container(theme);
                if soon {
                    s.border = iced::Border {
                        color,
                        width: 1.0,
                        radius: 4.0.into(),
                    };
                }
                s
            })
            .into()
        }
        None => space::vertical().height(0).into(),
    };

    // the list, by day
    let col_time = Length::Fixed(42.0);
    let col_cur = Length::Fixed(32.0);
    let col_val = Length::Fixed(60.0);
    let col_rel = Length::Fixed(66.0);
    let heading = row![
        text("Time").size(style::text_size::TINY).width(col_time),
        text("Cur.").size(style::text_size::TINY).width(col_cur),
        space::horizontal().width(Length::Fixed(10.0)),
        text("Event")
            .size(style::text_size::TINY)
            .width(Length::Fill),
        text("").size(style::text_size::TINY).width(col_rel),
        text("Actual")
            .size(style::text_size::TINY)
            .width(col_val)
            .align_x(Alignment::End),
        text("Forecast")
            .size(style::text_size::TINY)
            .width(col_val)
            .align_x(Alignment::End),
        text("Previous")
            .size(style::text_size::TINY)
            .width(col_val)
            .align_x(Alignment::End),
    ]
    .spacing(6)
    .padding(padding::right(18).left(4));

    let now_line = || {
        row![
            rule::horizontal(1.0).style(|theme: &Theme| rule::Style {
                color: theme.extended_palette().primary.base.color,
                ..rule::default(theme)
            }),
            text(format!("now {}", fmt(now, "%H:%M:%S"))).size(style::text_size::TINY),
        ]
        .padding(padding::right(14))
        .spacing(4)
        .align_y(Alignment::Center)
    };

    let mut list = column![].spacing(1);
    let mut current_day = String::new();
    let mut shown = 0;
    let mut now_marked = false;
    for event in events.iter().filter(|e| filters.shows(e)) {
        let day = fmt(event.time_ms, "%A %b %-d");
        let new_day = day != current_day;
        if !now_marked && event.time_ms > now && new_day {
            now_marked = true;
            list = list.push(now_line());
        }
        if new_day {
            list = list.push(
                container(
                    text(day.clone())
                        .size(style::text_size::BODY)
                        .style(style::text_color::title),
                )
                .padding(padding::top(if shown == 0 { 0 } else { 8 }).bottom(3)),
            );
            current_day = day;
        }
        if !now_marked && event.time_ms > now {
            now_marked = true;
            list = list.push(now_line());
        }
        let past = event.time_ms <= now;
        let dim = move |theme: &Theme| {
            let c = theme.extended_palette().background.base.text;
            text::Style {
                color: Some(if past { c.scale_alpha(0.5) } else { c }),
            }
        };
        let time = if event.all_day {
            "All day".to_owned()
        } else {
            fmt(event.time_ms, "%H:%M")
        };
        let rel = if event.all_day {
            String::new()
        } else {
            relative(event.time_ms, now)
        };
        let soon = !past && !event.all_day && event.time_ms - now <= SOON_MS;
        let color = impact_color(event.impact);
        let surprise = event.surprise;
        let actual: Element<'_, Message> = if !event.actual.is_empty() {
            text(event.actual.clone())
                .size(style::text_size::SMALL)
                .font(style::UI_SEMIBOLD)
                .width(col_val)
                .align_x(Alignment::End)
                .style(move |theme: &Theme| text::Style {
                    color: Some(
                        surprise_color(theme, surprise)
                            .unwrap_or(theme.extended_palette().background.base.text),
                    ),
                })
                .into()
        } else if event.awaits_actual(now) && now - event.time_ms < AWAIT_MS {
            text("…")
                .size(style::text_size::SMALL)
                .width(col_val)
                .align_x(Alignment::End)
                .style(dim)
                .into()
        } else {
            space::horizontal().width(col_val).into()
        };
        let previous = if event.revised.is_empty() {
            event.previous.clone()
        } else {
            format!("{}*", event.revised)
        };
        let k = key(event);
        let open = expanded.as_deref() == Some(k.as_str());
        let line = row![
            text(time)
                .size(style::text_size::SMALL)
                .width(col_time)
                .style(dim),
            text(event.country.clone())
                .size(style::text_size::SMALL)
                .width(col_cur)
                .style(dim),
            impact_box(event.impact),
            text(event.title.clone())
                .size(style::text_size::SMALL)
                .width(Length::Fill)
                .style(dim),
            text(rel)
                .size(style::text_size::TINY)
                .width(col_rel)
                .align_x(Alignment::End)
                .style(move |theme: &Theme| {
                    let c = theme.extended_palette().background.base.text;
                    text::Style {
                        color: Some(if soon { color } else { c.scale_alpha(0.55) }),
                    }
                }),
            actual,
            text(event.forecast.clone())
                .size(style::text_size::SMALL)
                .width(col_val)
                .align_x(Alignment::End)
                .style(dim),
            text(previous)
                .size(style::text_size::SMALL)
                .width(col_val)
                .align_x(Alignment::End)
                .style(dim),
        ]
        .spacing(6)
        .align_y(Alignment::Center);
        let cell =
            container(line)
                .padding([1, 4])
                .width(Length::Fill)
                .style(move |_theme: &Theme| {
                    if soon {
                        container::Style {
                            background: Some(color.scale_alpha(0.14).into()),
                            border: iced::Border {
                                color: color.scale_alpha(0.7),
                                width: 1.0,
                                radius: 3.0.into(),
                            },
                            ..Default::default()
                        }
                    } else {
                        container::Style::default()
                    }
                });
        list = list.push(
            container(
                button(cell)
                    .padding(0)
                    .width(Length::Fill)
                    .style(move |theme: &Theme, status| {
                        style::button::transparent(theme, status, open)
                    })
                    .on_press(Message::ToggleDetail(k)),
            )
            .padding(padding::right(12)),
        );
        if open {
            list =
                list.push(container(detail(event)).padding(padding::right(12).left(4).bottom(4)));
        }
        shown += 1;
    }
    if shown == 0 {
        list = list.push(
            text(if events.is_empty() {
                "No events yet: the calendar loads from Forex Factory."
            } else {
                "No events match the filters."
            })
            .size(style::text_size::BODY)
            .style(style::secondary_text),
        );
    }

    let checked = crate::calendar_feed::actuals_checked_ms();
    let actuals_note = if let Some(err) = crate::calendar_feed::actuals_error() {
        format!("Actual figures unavailable right now ({err}): open the web calendar for them.")
    } else if checked > 0 {
        format!(
            "Actuals from forexfactory.com, checked {} ago; green / red = better / worse than forecast for the currency.",
            ago(now - checked)
        )
    } else {
        "Actuals from forexfactory.com shortly after each release; green / red = better / worse than forecast for the currency."
            .to_owned()
    };

    let body = column![
        header,
        impacts,
        currencies,
        chart_row,
        next_row,
        rule::horizontal(1.0).style(style::split_ruler),
        heading,
        scrollable(list).id(LIST_ID).height(Length::Fill).style(style::scroll_bar),
        column![
            text(actuals_note).size(style::text_size::TINY).style(style::secondary_text),
            text("Times in the chart time zone. * = revised previous. Click an event for details; readings describe the usual first reaction, not a trade signal.")
                .size(style::text_size::TINY)
                .style(style::secondary_text),
        ]
        .spacing(2),
    ]
    .spacing(8);

    container(body)
        .width(760)
        .height(Length::Fixed(660.0))
        .padding(16)
        .style(style::dashboard_modal)
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn countdown_text() {
        assert_eq!(clock(372_000), "00:06:12");
        assert_eq!(clock(86_400_000 + 3_725_000), "1d 01:02:05");
        assert_eq!(relative(8_100_000, 0), "in 2h 15m");
        assert_eq!(relative(0, 720_000), "12m ago");
        assert_eq!(relative(0, 30_000), "just now");
        assert_eq!(relative(0, AGO_MS + 1), "");
    }
}
