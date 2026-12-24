//! Alert settings: the alerts that are set (alert lines on the charts, older price alerts) and
//! where fired alerts go (Windows notification, Telegram, ntfy, Discord, e-mail), each with an
//! on / off switch, a "Send test" button and a short how-to. Alerts themselves are made on the
//! chart: right click → "Add alert at …", then drag the line to move it.

use crate::alert_channels::{self, Channel};
use crate::alert_sound;
use crate::alerts::Alert;
use crate::style::{self, Icon, icon_text};
use crate::telegram;
use iced::widget::{
    button, center, checkbox, column, container, mouse_area, opaque, pane_grid, pick_list, row,
    scrollable, slider, space, text, text_input,
};
use iced::{Alignment, Element, Length, Theme};

#[derive(Debug, Clone)]
pub enum Message {
    Close,
    /// An older price alert (alerts.json).
    Remove(u64),
    LineEnable(uuid::Uuid, pane_grid::Pane, u64, bool),
    LineRemove(uuid::Uuid, pane_grid::Pane, u64),
    ToggleGuide(Channel),
    Test(Channel),
    Desktop(bool),
    News(bool),
    SoundAlert(alert_sound::Choice),
    SoundNews(alert_sound::Choice),
    SoundVolume(u8),
    /// ▶: the alert sound (false) or the news sound (true).
    SoundTest(bool),
    /// "Import sound…" (the file dialog runs as a task).
    SoundImport,
    /// The import's result; None when the dialog was cancelled.
    SoundImported(Option<Result<alert_sound::Imported, String>>),
    SoundRemove(String),
    NtfyOn(bool),
    NtfyTopic(String),
    NtfyRandomTopic,
    NtfyOpenApp,
    DiscordOn(bool),
    DiscordWebhook(String),
    EmailOn(bool),
    EmailHost(String),
    EmailPort(String),
    EmailUser(String),
    EmailPassword(String),
    EmailTo(String),
    EmailProvider(alert_channels::Provider),
    OpenGmailAppPasswords,
    TgTokenInput(String),
    TgSaveToken,
    TgOpenBotFather,
    TgOpenBot,
    TgConnect,
    TgTest,
    TgAlerts(bool),
    TgNews(bool),
    TgDisconnect,
}

/// An alert line on a chart of the main window.
#[derive(Debug, Clone)]
pub struct LineRow {
    /// The tab it is in, and that tab's number unless it is the open one.
    pub tab: uuid::Uuid,
    pub number: Option<usize>,
    pub pane: pane_grid::Pane,
    pub id: u64,
    pub symbol: String,
    pub price: f64,
    pub on: bool,
}

#[derive(Debug, Clone)]
pub struct State {
    /// The how-tos that are open.
    pub guides: Vec<Channel>,
    /// The bot token being pasted (hidden in the box, kept only until saved).
    pub tg_token: String,
    /// The port box while it is being typed.
    pub port_input: String,
    /// The channel settings as saved (refreshed after every change).
    pub config: alert_channels::Config,
    /// How the last sound import went (message, is an error).
    pub sound_status: Option<(String, bool)>,
}

impl State {
    pub fn new() -> Self {
        let config = alert_channels::config();
        Self {
            guides: Vec::new(),
            tg_token: String::new(),
            port_input: config.email.port.to_string(),
            config,
            sound_status: None,
        }
    }

    pub fn toggle_guide(&mut self, channel: Channel) {
        if let Some(i) = self.guides.iter().position(|c| *c == channel) {
            self.guides.remove(i);
        } else {
            self.guides.push(channel);
        }
    }

    fn guide_open(&self, channel: Channel) -> bool {
        self.guides.contains(&channel)
    }
}

/// Apply a settings change that belongs to the alert channels (not Telegram / the alert list).
pub fn update_channels(state: &mut State, message: &Message) {
    match message {
        Message::Desktop(on) => alert_channels::update(|c| c.desktop = *on),
        Message::News(on) => alert_channels::update(|c| c.news = *on),
        Message::NtfyOn(on) => alert_channels::update(|c| {
            c.ntfy.on = *on;
            if *on && c.ntfy.topic.trim().is_empty() {
                c.ntfy.topic = alert_channels::random_topic();
            }
        }),
        Message::NtfyTopic(topic) => {
            alert_channels::update(|c| c.ntfy.topic = topic.trim().to_owned())
        }
        Message::NtfyRandomTopic => {
            alert_channels::update(|c| c.ntfy.topic = alert_channels::random_topic())
        }
        Message::DiscordOn(on) => alert_channels::update(|c| c.discord.on = *on),
        Message::DiscordWebhook(url) => {
            alert_channels::update(|c| c.discord.webhook = url.trim().to_owned())
        }
        Message::EmailOn(on) => alert_channels::update(|c| c.email.on = *on),
        Message::EmailHost(host) => {
            alert_channels::update(|c| c.email.host = host.trim().to_owned())
        }
        Message::EmailPort(port) => {
            state.port_input = port.chars().filter(char::is_ascii_digit).take(5).collect();
            if let Ok(port) = state.port_input.parse::<u16>() {
                alert_channels::update(|c| c.email.port = port);
            }
        }
        Message::EmailUser(user) => {
            alert_channels::update(|c| c.email.user = user.trim().to_owned())
        }
        Message::EmailPassword(password) => {
            alert_channels::update(|c| c.email.password = password.replace(' ', ""))
        }
        Message::EmailTo(to) => alert_channels::update(|c| c.email.to = to.trim().to_owned()),
        Message::EmailProvider(provider) => {
            alert_channels::update(|c| {
                c.email.provider = *provider;
                if let Some((host, port)) = provider.server() {
                    c.email.host = host.to_owned();
                    c.email.port = port;
                }
            });
            state.port_input = alert_channels::config().email.port.to_string();
        }
        Message::Test(channel) => alert_channels::send_test(*channel),
        Message::SoundAlert(choice) => {
            alert_channels::update(|c| c.sound.alert = choice.id.clone());
            alert_sound::play(&choice.id, state.config.sound.volume);
        }
        Message::SoundNews(choice) => {
            alert_channels::update(|c| c.sound.news = choice.id.clone());
            alert_sound::play(&choice.id, state.config.sound.volume);
        }
        Message::SoundVolume(volume) => {
            alert_channels::update(|c| c.sound.volume = (*volume).min(100))
        }
        Message::SoundTest(news) => {
            let sound = &state.config.sound;
            alert_sound::play(if *news { &sound.news } else { &sound.alert }, sound.volume);
        }
        Message::SoundImported(Some(Ok(imported))) => {
            let id = imported.id();
            alert_channels::update(|c| {
                c.sound.imported.retain(|i| i.file != imported.file);
                c.sound.imported.push(imported.clone());
                c.sound.alert = id.clone();
            });
            state.sound_status = Some((
                format!(
                    "Imported \"{}\" and chosen as the alert sound.",
                    imported.name
                ),
                false,
            ));
            alert_sound::play(&id, state.config.sound.volume);
        }
        Message::SoundImported(Some(Err(err))) => {
            state.sound_status = Some((format!("Not imported: {err}."), true))
        }
        Message::SoundRemove(file) => {
            alert_sound::remove_file(file);
            alert_sound::clear_error();
            let id = format!("file:{file}");
            alert_channels::update(|c| {
                c.sound.imported.retain(|i| i.file != *file);
                if c.sound.alert == id {
                    c.sound.alert = alert_sound::DEFAULT_ALERT.to_owned();
                }
                if c.sound.news == id {
                    c.sound.news = alert_sound::DEFAULT_NEWS.to_owned();
                }
            });
            state.sound_status = None;
        }
        _ => {}
    }
    state.config = alert_channels::config();
}

pub fn view<'a>(state: &'a State, lines: Vec<LineRow>, alerts: Vec<Alert>) -> Element<'a, Message> {
    let header = column![
        row![
            text("Alert settings").size(16).font(style::UI_BOLD),
            space::horizontal(),
            button(icon_text(Icon::Close, 12))
                .padding([6, 8])
                .style(|theme, status| style::button::transparent(theme, status, false))
                .on_press(Message::Close),
        ]
        .align_y(Alignment::Center),
        muted("To add an alert, right-click the chart at the price → \"Add alert at …\". Drag the line to move it; right-click it to disable or remove it.".to_owned()),
    ]
    .spacing(6);

    let mut list = column![section_title("Active alerts")].spacing(6);
    if lines.is_empty() && alerts.is_empty() {
        list = list.push(muted("No alerts yet.".to_owned()));
    }
    for line in lines {
        let (tab, pane, id, on) = (line.tab, line.pane, line.id, line.on);
        list = list.push(
            row![
                checkbox(on)
                    .on_toggle(move |on| Message::LineEnable(tab, pane, id, on))
                    .size(14),
                text(format!(
                    "{}  crossing  {}",
                    line.symbol,
                    trim_price(line.price)
                ))
                .size(12.5)
                .style(move |theme: &Theme| text::Style {
                    color: (!on).then(|| theme.extended_palette().background.weak.text),
                }),
                text(match line.number {
                    Some(number) if on => format!("tab {number}"),
                    Some(number) => format!("tab {number}  ·  off"),
                    None if on => String::new(),
                    None => "off".to_owned(),
                })
                    .size(11)
                    .style(style::text_color::muted),
                space::horizontal(),
                trash(Message::LineRemove(tab, pane, id)),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        );
    }
    for alert in alerts {
        list = list.push(
            row![
                icon_text(Icon::SpeakerHigh, 12),
                text(format!(
                    "{}  crossing  {:.2}  (fires once)",
                    alert.symbol, alert.price
                ))
                .size(12.5),
                space::horizontal(),
                trash(Message::Remove(alert.id)),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        );
    }

    let config = &state.config;
    let channels = column![
        section_title("Where alerts go"),
        muted("Each channel is your own: messages go from this computer straight to the service. No VAYNEX server, no account with us. Alerts are sent while VAYNEX is running.".to_owned()),
        desktop_view(state, config),
        telegram_view(state),
        ntfy_view(state, config),
        discord_view(state, config),
        email_view(state, config),
        checkbox(config.news)
            .label(format!(
                "Also send a reminder {} min before high-impact news (desktop, ntfy, Discord, e-mail)",
                telegram::NEWS_LEAD_MIN
            ))
            .on_toggle(Message::News)
            .size(14)
            .text_size(12.5),
        muted("LINE: LINE Notify was shut down by LINE in March 2025, so there is no LINE channel. Use Telegram or ntfy for phone alerts.".to_owned()),
    ]
    .spacing(10);

    let dialog = container(scrollable(
        column![header, divider(), list, divider(), channels]
            .spacing(16)
            .padding(iced::padding::right(12)),
    ))
    .width(540)
    .max_height(780)
    .padding(18)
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

fn trim_price(price: f64) -> String {
    let text = format!("{price:.5}");
    let text = text.trim_end_matches('0');
    let text = text.strip_suffix('.').unwrap_or(text);
    // at least two decimals, like the price axis of gold
    match text.split_once('.') {
        Some((_, decimals)) if decimals.len() >= 2 => text.to_owned(),
        _ => format!("{price:.2}"),
    }
}

fn divider<'a>() -> Element<'a, Message> {
    container(space::horizontal())
        .height(1)
        .width(Length::Fill)
        .style(style::top_bar_divider)
        .into()
}

fn section_title<'a>(title: &'a str) -> Element<'a, Message> {
    text(title).size(13).style(style::text_color::title).into()
}

fn muted<'a>(content: String) -> Element<'a, Message> {
    text(content)
        .size(11.5)
        .style(style::text_color::muted)
        .into()
}

fn trash<'a>(message: Message) -> Element<'a, Message> {
    button(icon_text(Icon::TrashBin, 12))
        .padding([4, 6])
        .style(|theme, status| style::button::transparent(theme, status, false))
        .on_press(message)
        .into()
}

fn small_button<'a>(
    label: &'a str,
    message: Option<Message>,
    accent: bool,
) -> Element<'a, Message> {
    button(text(label).size(12.5))
        .padding([5, 12])
        .style(move |theme, status| {
            if accent {
                style::button::accent_toggle(theme, status, true)
            } else {
                style::button::bordered_toggle(theme, status, false)
            }
        })
        .on_press_maybe(message)
        .into()
}

fn input<'a>(
    placeholder: &'a str,
    value: &'a str,
    on_input: fn(String) -> Message,
    valid: bool,
) -> Element<'a, Message> {
    text_input(placeholder, value)
        .on_input(on_input)
        .padding(6)
        .size(12.5)
        .style(move |theme, status| style::validated_text_input(theme, status, valid))
        .into()
}

fn labelled<'a>(label: &'a str, field: Element<'a, Message>) -> Element<'a, Message> {
    row![text(label).size(12.5).width(92), field]
        .spacing(8)
        .align_y(Alignment::Center)
        .into()
}

/// The status line under a channel ("Test sent", or why it failed).
fn status_line<'a>(status: alert_channels::Status) -> Option<Element<'a, Message>> {
    let (message, error) = match status {
        alert_channels::Status::Idle => return None,
        alert_channels::Status::Sending => ("Sending…".to_owned(), false),
        alert_channels::Status::Done(message) => (message, false),
        alert_channels::Status::Error(message) => (message, true),
    };
    Some(
        text(message)
            .size(11.5)
            .style(move |theme: &Theme| text::Style {
                color: Some(if error {
                    theme.extended_palette().danger.base.color
                } else {
                    theme.extended_palette().success.base.color
                }),
            })
            .into(),
    )
}

/// A channel's card: switch + name + state, "Send test", "How to", then its body.
fn card<'a>(
    state: &State,
    channel: Channel,
    name: &'a str,
    on: bool,
    on_toggle: fn(bool) -> Message,
    ready: bool,
    summary: &'a str,
    body: Vec<Element<'a, Message>>,
    guide: Element<'a, Message>,
) -> Element<'a, Message> {
    let open = state.guide_open(channel);
    let state_text = match (on, ready) {
        (true, true) => "● on",
        (true, false) => "● on – needs setup",
        (false, _) => "○ off",
    };
    let mut content = column![
        row![
            checkbox(on).on_toggle(on_toggle).size(15),
            text(name).size(13.5).font(style::UI_BOLD),
            text(state_text)
                .size(11)
                .style(move |theme: &Theme| text::Style {
                    color: Some(match (on, ready) {
                        (true, true) => theme.extended_palette().success.base.color,
                        (true, false) => theme.extended_palette().warning.base.color,
                        _ => theme.extended_palette().background.weak.text,
                    }),
                }),
            space::horizontal(),
            small_button("Send test", ready.then_some(Message::Test(channel)), false),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
        muted(summary.to_owned()),
        button(
            text(if open {
                "▾ Hide how-to"
            } else {
                "▸ How to set it up"
            })
            .size(12)
        )
        .padding([1, 0])
        .style(|theme, status| style::button::text_link(theme, status))
        .on_press(Message::ToggleGuide(channel)),
    ]
    .spacing(6);
    if open {
        content = content.push(guide);
    }
    for element in body {
        content = content.push(element);
    }
    if let Some(line) = status_line(alert_channels::status(channel)) {
        content = content.push(line);
    }
    container(content)
        .padding(12)
        .width(Length::Fill)
        .style(style::modal_container)
        .into()
}

fn guide<'a>(steps: &[&'a str], notes: &[&'a str]) -> Element<'a, Message> {
    let mut list = column![].spacing(4);
    for (i, step) in steps.iter().enumerate() {
        list = list.push(
            row![
                text(format!("{}.", i + 1))
                    .size(12)
                    .width(18)
                    .font(style::UI_BOLD),
                text(*step).size(12),
            ]
            .spacing(4),
        );
    }
    for note in notes {
        list = list.push(
            text(format!("• {note}"))
                .size(11.5)
                .style(style::text_color::muted),
        );
    }
    container(list).padding([6, 8]).into()
}

/// Sound list + ▶ for one kind of alert.
fn sound_row<'a>(
    label: &'a str,
    choices: &[alert_sound::Choice],
    selected: &str,
    on_select: fn(alert_sound::Choice) -> Message,
    news: bool,
) -> Element<'a, Message> {
    let current = choices.iter().find(|c| c.id == selected).cloned();
    labelled(
        label,
        row![
            pick_list(choices.to_vec(), current, on_select)
                .text_size(12.5)
                .padding(6)
                .width(Length::Fill),
            button(text("▶ Test").size(12.5))
                .padding([5, 12])
                .style(|theme, status| style::button::bordered_toggle(theme, status, false))
                .on_press(Message::SoundTest(news)),
        ]
        .spacing(8)
        .align_y(Alignment::Center)
        .into(),
    )
}

fn sound_settings<'a>(
    state: &'a State,
    config: &'a alert_channels::Config,
) -> Vec<Element<'a, Message>> {
    let sound = &config.sound;
    let choices = alert_sound::choices(&sound.imported);
    let mut body = vec![
        sound_row(
            "Alert sound",
            &choices,
            &sound.alert,
            Message::SoundAlert,
            false,
        ),
        sound_row(
            "News sound",
            &choices,
            &sound.news,
            Message::SoundNews,
            true,
        ),
        labelled(
            "Volume",
            row![
                slider(0..=100u8, sound.volume, Message::SoundVolume)
                    .step(1u8)
                    .width(Length::Fill),
                text(format!("{}%", sound.volume)).size(12.5).width(40),
            ]
            .spacing(10)
            .align_y(Alignment::Center)
            .into(),
        ),
        row![
            text("").width(92),
            small_button("Import sound…", Some(Message::SoundImport), false),
            text("mp3, wav, ogg or flac; copied into the data folder")
                .size(11)
                .style(style::text_color::muted),
        ]
        .spacing(8)
        .align_y(Alignment::Center)
        .into(),
    ];
    for imported in &sound.imported {
        body.push(
            row![
                text("").width(92),
                text(format!("♪ {}", imported.name)).size(12.5),
                space::horizontal(),
                trash(Message::SoundRemove(imported.file.clone())),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into(),
        );
    }
    let problem = alert_sound::error().map(|e| (e, true));
    if let Some((message, error)) = state.sound_status.clone().or(problem) {
        body.push(
            text(message)
                .size(11.5)
                .style(move |theme: &Theme| text::Style {
                    color: Some(if error {
                        theme.extended_palette().danger.base.color
                    } else {
                        theme.extended_palette().success.base.color
                    }),
                })
                .into(),
        );
    }
    body
}

fn desktop_view<'a>(state: &'a State, config: &'a alert_channels::Config) -> Element<'a, Message> {
    card(
        state,
        Channel::Desktop,
        "Desktop notification",
        config.desktop,
        Message::Desktop,
        true,
        "A Windows notification with a sound, even when VAYNEX is behind other windows.",
        sound_settings(state, config),
        guide(
            &[
                "Keep this switch on (it is on by default) and press Send test.",
                "Pick a sound for alerts and one for news reminders; ▶ Test plays it. \"Import sound…\" adds your own mp3 / wav / ogg / flac (a copy is kept in the data folder, so moving the original is fine).",
                "Nothing shows? Windows Settings → System → Notifications: notifications on, and Do not disturb / Focus assist off.",
            ],
            &[
                "Shown by Windows as VAYNEX (registered for your user the first time an alert pops up).",
            ],
        ),
    )
}

fn ntfy_view<'a>(state: &'a State, config: &'a alert_channels::Config) -> Element<'a, Message> {
    let topic = &config.ntfy.topic;
    let valid = topic.is_empty() || alert_channels::valid_topic(topic);
    let body = vec![
        labelled(
            "Topic",
            row![
                text_input("vaynex-…", topic)
                    .on_input(Message::NtfyTopic)
                    .padding(6)
                    .size(12.5)
                    .style(move |theme, status| style::validated_text_input(theme, status, valid)),
                small_button("New random", Some(Message::NtfyRandomTopic), false),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into(),
        ),
        muted(if valid {
            "Anyone who knows the topic can read your alerts: keep the random name, it is hard to guess.".to_owned()
        } else {
            "Only letters, digits, - and _ (up to 64).".to_owned()
        }),
    ];
    card(
        state,
        Channel::Ntfy,
        "ntfy (phone app, no account)",
        config.ntfy.on,
        Message::NtfyOn,
        config.ntfy.ready(),
        "Push alerts to your phone through the free ntfy app. No sign-up.",
        body,
        column![
            guide(
                &[
                    "Install the free \"ntfy\" app (App Store / Google Play).",
                    "Turn ntfy on here: VAYNEX suggests a random topic name.",
                    "In the app tap +, \"Subscribe to topic\", type the topic exactly as shown here, then Subscribe.",
                    "Press Send test: the phone shows \"VAYNEX test alert\".",
                ],
                &[
                    "VAYNEX posts to https://ntfy.sh/<your topic>. A topic is like a password: do not share it.",
                    "Own ntfy server? Set \"server\" in alert_channels.json of the data folder.",
                ],
            ),
            small_button("Open ntfy.sh", Some(Message::NtfyOpenApp), false),
        ]
        .spacing(4)
        .into(),
    )
}

fn discord_view<'a>(state: &'a State, config: &'a alert_channels::Config) -> Element<'a, Message> {
    let webhook = &config.discord.webhook;
    let valid = webhook.is_empty() || alert_channels::valid_webhook(webhook);
    let body = vec![
        labelled(
            "Webhook URL",
            text_input("https://discord.com/api/webhooks/…", webhook)
                .on_input(Message::DiscordWebhook)
                .secure(true)
                .padding(6)
                .size(12.5)
                .style(move |theme, status| style::validated_text_input(theme, status, valid))
                .into(),
        ),
        muted(if valid {
            "Hidden after pasting: anyone with this URL can post into the channel.".to_owned()
        } else {
            "That is not a Discord webhook URL (it starts with https://discord.com/api/webhooks/)."
                .to_owned()
        }),
    ];
    card(
        state,
        Channel::Discord,
        "Discord",
        config.discord.on,
        Message::DiscordOn,
        config.discord.ready(),
        "Alerts as messages in a channel of your own Discord server.",
        body,
        guide(
            &[
                "In Discord open your server → Server Settings → Integrations → Webhooks → New Webhook.",
                "Pick the channel (for example #alerts), then Copy Webhook URL.",
                "Paste it here, turn Discord on and press Send test.",
            ],
            &["Webhook leaked? Delete it in Integrations → Webhooks and paste a new one."],
        ),
    )
}

fn email_view<'a>(state: &'a State, config: &'a alert_channels::Config) -> Element<'a, Message> {
    let email = &config.email;
    let user_ok = email.user.is_empty() || email.user.contains('@');
    let works = email.provider.works();
    let body = vec![
        labelled(
            "Mail service",
            pick_list(
                alert_channels::Provider::ALL,
                Some(email.provider),
                Message::EmailProvider,
            )
            .text_size(12.5)
            .padding(6)
            .width(Length::Fill)
            .into(),
        ),
        text(email.provider.password_note())
            .size(11.5)
            .style(move |theme: &Theme| text::Style {
                color: Some(if works {
                    theme.extended_palette().background.weak.text
                } else {
                    theme.extended_palette().warning.base.color
                }),
            })
            .into(),
        labelled(
            "SMTP server",
            row![
                text_input("smtp.gmail.com", &email.host)
                    .on_input(Message::EmailHost)
                    .padding(6)
                    .size(12.5),
                text("Port").size(12.5),
                text_input("587", &state.port_input)
                    .on_input(Message::EmailPort)
                    .padding(6)
                    .size(12.5)
                    .width(64)
                    .style(|theme, status| style::validated_text_input(theme, status, true)),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into(),
        ),
        labelled(
            "Your e-mail",
            input("you@gmail.com", &email.user, Message::EmailUser, user_ok),
        ),
        labelled(
            "App password",
            text_input("16-letter app password", &email.password)
                .on_input(Message::EmailPassword)
                .secure(true)
                .padding(6)
                .size(12.5)
                .into(),
        ),
        labelled(
            "Send to",
            input("(empty = your e-mail)", &email.to, Message::EmailTo, true),
        ),
    ];
    card(
        state,
        Channel::Email,
        "E-mail (your own mail account)",
        email.on,
        Message::EmailOn,
        email.ready(),
        "Sent through your own mail account with an app password. VAYNEX has no mail server.",
        body,
        column![
            guide(
                &[
                    "Pick your mail service: VAYNEX fills in the server and port.",
                    "Gmail: Google Account → Security → turn on 2-Step Verification; then App passwords (button below), name it VAYNEX, Create, copy the 16 letters.",
                    "Yahoo: Account security → Generate app password.  iCloud: account.apple.com → Sign-In and Security → App-Specific Passwords.  Zoho: your password, or an application-specific password with two-factor on.",
                    "Type your full e-mail address, paste the password, turn e-mail on and press Send test.",
                ],
                &[
                    "Outlook.com / Hotmail: Microsoft allows only OAuth sign-in for mail apps since 16 Sep 2024, which VAYNEX cannot use. Use ntfy or Telegram instead.",
                    "Company mail or another host: pick Custom and type the SMTP server and port your provider gives (587 = STARTTLS, 465 = SSL).",
                    "Use an app password, never your normal password; you can remove it any time on your account's security page.",
                    "Stored only on this computer (alert_channels.json in the VAYNEX data folder), never in the log.",
                ],
            ),
            small_button("Open Gmail App passwords", Some(Message::OpenGmailAppPasswords), false),
        ]
        .spacing(4)
        .into(),
    )
}

/// Telegram: the trader's own bot, set up in three steps; the long guide is folded.
fn telegram_view(state: &State) -> Element<'_, Message> {
    let config = telegram::config();
    let status = telegram::status();
    let busy = matches!(
        status,
        telegram::Status::Checking | telegram::Status::WaitingForStart | telegram::Status::Sending
    );

    let mut body: Vec<Element<'_, Message>> = Vec::new();
    if !config.has_token() {
        let can_save = !state.tg_token.trim().is_empty() && !busy;
        body.push(
            row![
                small_button("Open @BotFather", Some(Message::TgOpenBotFather), false),
                text_input("Paste the bot token 123456789:AA...", &state.tg_token)
                    .secure(true)
                    .on_input(Message::TgTokenInput)
                    .on_submit(Message::TgSaveToken)
                    .padding(6)
                    .size(12.5),
                small_button("Save", can_save.then_some(Message::TgSaveToken), can_save),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into(),
        );
    } else if !config.connected() {
        body.push(
            text(format!(
                "Open your bot @{} and press Start, then click Connect.",
                config.bot_username
            ))
            .size(12.5)
            .into(),
        );
        body.push(
            row![
                small_button("Open my bot", Some(Message::TgOpenBot), false),
                small_button(
                    if matches!(status, telegram::Status::WaitingForStart) {
                        "Waiting for Start…"
                    } else {
                        "Connect"
                    },
                    (!busy).then_some(Message::TgConnect),
                    true,
                ),
                space::horizontal(),
                small_button("Use another bot", Some(Message::TgDisconnect), false),
            ]
            .spacing(8)
            .into(),
        );
    } else {
        body.push(muted(format!(
            "Sending to {} through @{}.",
            config.chat_name, config.bot_username
        )));
        body.push(
            row![
                checkbox(config.news)
                    .label(format!(
                        "News reminders ({} min before)",
                        telegram::NEWS_LEAD_MIN
                    ))
                    .on_toggle(Message::TgNews)
                    .size(14)
                    .text_size(12.5),
                space::horizontal(),
                small_button("Disconnect", Some(Message::TgDisconnect), false),
            ]
            .align_y(Alignment::Center)
            .into(),
        );
    }
    let line = match status {
        telegram::Status::Idle => None,
        telegram::Status::Checking => Some(("Checking the token…".to_owned(), false)),
        telegram::Status::WaitingForStart => Some((
            "Waiting for you to press Start in the bot (up to 3 minutes)…".to_owned(),
            false,
        )),
        telegram::Status::Sending => Some(("Sending…".to_owned(), false)),
        telegram::Status::Done(message) => Some((message, false)),
        telegram::Status::Error(message) => Some((message, true)),
    };
    if let Some((message, error)) = line {
        body.push(
            text(message)
                .size(11.5)
                .style(move |theme: &Theme| text::Style {
                    color: Some(if error {
                        theme.extended_palette().danger.base.color
                    } else {
                        theme.extended_palette().success.base.color
                    }),
                })
                .into(),
        );
    }

    let connected = config.connected();
    let on = connected && config.alerts;
    let open = state.guide_open(Channel::Telegram);
    let mut content = column![
        row![
            checkbox(on).on_toggle_maybe(connected.then_some(Message::TgAlerts as fn(bool) -> Message)).size(15),
            text("Telegram").size(13.5).font(style::UI_BOLD),
            text(match (connected, on) {
                (true, true) => "● on",
                (true, false) => "○ off",
                _ => "○ not set up",
            })
            .size(11)
            .style(move |theme: &Theme| text::Style {
                color: Some(if on {
                    theme.extended_palette().success.base.color
                } else {
                    theme.extended_palette().background.weak.text
                }),
            }),
            space::horizontal(),
            small_button("Send test", (connected && !busy).then_some(Message::TgTest), false),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
        muted("Alerts on your phone through your own Telegram bot: private to you. Two minutes, once.".to_owned()),
        button(text(if open { "▾ Hide the step-by-step guide" } else { "▸ Step-by-step guide: how to get a token and connect" }).size(12))
            .padding([1, 0])
            .style(|theme, status| style::button::text_link(theme, status))
            .on_press(Message::ToggleGuide(Channel::Telegram)),
    ]
    .spacing(6);
    if open {
        content = content.push(telegram_guide());
    }
    for element in body {
        content = content.push(element);
    }
    container(content)
        .padding(12)
        .width(Length::Fill)
        .style(style::modal_container)
        .into()
}

/// The full English walk-through of the Telegram setup.
fn telegram_guide<'a>() -> Element<'a, Message> {
    guide(
        &[
            "Install Telegram on your phone (App Store / Google Play) or computer (telegram.org) and sign in.",
            "Click \"Open @BotFather\", or search BotFather in Telegram: the account @BotFather with the blue verified tick.",
            "Press Start, then send:  /newbot",
            "Give it any name, for example:  My VAYNEX Alerts",
            "Give it a username ending in \"bot\", for example:  john_vaynex_bot  (taken? try another).",
            "BotFather answers \"Done! Congratulations…\" with a token like  123456789:AAHk3x…  Tap it to copy the whole line.",
            "Paste the token into the box below and press Save. VAYNEX checks it and shows your bot's name.",
            "Click \"Open my bot\", press Start there, then Connect in VAYNEX. You get \"Hi …, VAYNEX alerts will come to this chat\".",
            "Press Send test. From now on alerts and news reminders arrive in that chat.",
        ],
        &[
            "The token is stored only on this computer (telegram.json in the data folder). Keep it secret like a password.",
            "Token leaked or lost? Send /revoke to @BotFather and paste the new token here (Use another bot).",
        ],
    )
}
