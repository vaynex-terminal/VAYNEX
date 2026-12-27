use std::borrow::Cow;

use crate::{Deferred, screen::sidebar, style, theme::ThemeState, version, widget::tooltip};

use data::{
    config::theme::default_theme,
    sidebar::{Menu, Position as SidebarPosition},
};
use iced::{
    Alignment, Element,
    widget::tooltip::Position,
    widget::{button, checkbox, column, container, pick_list, row, scrollable, space, text},
};

#[derive(Debug, Clone)]
pub enum Message {
    ThemeSelected(iced::Theme),
    TimezoneChanged(data::UserTimezone),
    SetMetadataCaching(bool),
    SetTradeRecording(bool),
    /// A gold venue of the merged XAUUSD CFD footprint on / off (`crate::gold_venues`).
    SetGoldVenue(usize, bool),
    /// Volume, Relative Volume and CVD count the other gold venues' trades.
    SetGoldVenueVolume(bool),
    SetBrokerDay(crate::htf_feed::BrokerPreset),
    SetOpeningLimit(crate::connector::fetcher::OpeningLimit),
    SetSizeDisplay(data::util::SizeDisplay),
    SetBookSizeDisplay(data::util::SizeDisplay),
    SetSizeShort(bool),
    RefreshMetadata,
    SetVolumeSizeUnit(exchange::SizeUnit),
    SetAntialiasing(bool),
    ScaleFactorChanged(data::ScaleFactor),
    OpenDataFolder,
    OpenUrl(Cow<'static, str>),
    Sidebar(sidebar::Message),
    /// The settings' tabs.
    Tab(SettingsTab),
    Updater(crate::updater::Message),
    /// The focused chart's settings (grid, candles, footprint, templates).
    OpenChartSettings,
    Backup(Backup),
}

/// Settings > Data > Backup: what the app does with a file dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backup {
    Now,
    Restore,
    ChooseAutoFolder,
    AutoOff,
}

/// The app settings' pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsTab {
    #[default]
    General,
    Appearance,
    Data,
    Updates,
    Chart,
}

/// Work the settings cannot do themselves, because it acts on state owned
/// elsewhere. Mirrors `tickers_table::Action`.
pub enum Action {
    /// A restart-gated setting changed, so what is on disk is now stale.
    Persist,
    ThemeSelected(iced::Theme),
    SetMetadataCaching(bool),
    RefreshMetadata,
    OpenDataFolder,
    OpenUrl(Cow<'static, str>),
    Sidebar(sidebar::Message),
    Updater(crate::updater::Message),
    OpenChartSettings,
    Backup(Backup),
    /// Chart numbers changed their unit: redraw every pane.
    RedrawCharts,
}

/// The settings the app owns and edits from the settings modal.
pub struct Settings {
    pub timezone: data::UserTimezone,
    pub scale_factor: data::ScaleFactor,
    pub volume_size_unit: Deferred<exchange::SizeUnit>,
    pub boot: Deferred<data::BootSettings>,
    pub tab: SettingsTab,
}

impl Settings {
    pub fn new(
        timezone: data::UserTimezone,
        scale_factor: data::ScaleFactor,
        volume_size_unit: exchange::SizeUnit,
        boot: data::BootSettings,
    ) -> Self {
        Self {
            timezone,
            scale_factor,
            volume_size_unit: Deferred::new(volume_size_unit),
            boot: Deferred::new(boot),
            tab: if std::env::var("VAYNEX_DEBUG_OPEN").is_ok_and(|v| v == "settingsdata") {
                SettingsTab::Data
            } else {
                SettingsTab::default()
            },
        }
    }

    pub fn update(&mut self, message: Message) -> Option<Action> {
        match message {
            Message::Tab(tab) => {
                self.tab = tab;
                if tab == SettingsTab::Chart {
                    return Some(Action::OpenChartSettings);
                }
            }
            Message::Updater(message) => return Some(Action::Updater(message)),
            Message::OpenChartSettings => return Some(Action::OpenChartSettings),
            Message::TimezoneChanged(timezone) => {
                self.timezone = timezone;
            }
            Message::SetVolumeSizeUnit(unit) => {
                self.volume_size_unit.set_wanted(unit);
                return Some(Action::Persist);
            }
            Message::SetAntialiasing(enabled) => {
                self.boot.set_wanted(data::BootSettings {
                    antialiasing: enabled,
                });
                return Some(Action::Persist);
            }
            Message::ScaleFactorChanged(value) => {
                self.scale_factor = value;
            }
            Message::ThemeSelected(theme) => return Some(Action::ThemeSelected(theme)),
            Message::SetMetadataCaching(enabled) => {
                return Some(Action::SetMetadataCaching(enabled));
            }
            Message::SetTradeRecording(enabled) => {
                crate::trade_recorder::set_enabled(enabled);
            }
            Message::SetGoldVenue(index, on) => crate::gold_venues::set_on(index, on),
            Message::SetGoldVenueVolume(on) => crate::gold_venues::set_in_volume(on),
            Message::SetBrokerDay(preset) => crate::htf_feed::set_broker_preset(preset),
            Message::SetOpeningLimit(limit) => crate::connector::fetcher::set_opening_limit(limit),
            Message::SetSizeDisplay(mode) => {
                data::util::set_size_display(mode);
                return Some(Action::RedrawCharts);
            }
            Message::SetBookSizeDisplay(mode) => {
                data::util::set_book_size_display(mode);
                return Some(Action::RedrawCharts);
            }
            Message::SetSizeShort(short) => {
                data::util::set_size_short_numbers(short);
                return Some(Action::RedrawCharts);
            }
            Message::RefreshMetadata => return Some(Action::RefreshMetadata),
            Message::OpenDataFolder => return Some(Action::OpenDataFolder),
            Message::Backup(what) => return Some(Action::Backup(what)),
            Message::OpenUrl(url) => return Some(Action::OpenUrl(url)),
            Message::Sidebar(message) => return Some(Action::Sidebar(message)),
        }
        None
    }

    pub fn view<'a>(
        &'a self,
        theme: &'a ThemeState,
        custom_theme: Option<&'a iced::Theme>,
        sidebar: &'a sidebar::Sidebar,
        sidebar_position: SidebarPosition,
        updater: &'a crate::updater::State,
    ) -> Element<'a, Message> {
        let theme_picklist = {
            let mut themes: Vec<iced::Theme> = iced_core::Theme::ALL.to_vec();

            let default_theme = iced_core::Theme::Custom(default_theme().into());
            themes.push(default_theme);
            themes.push(iced_core::Theme::Custom(
                data::config::theme::light_theme().into(),
            ));

            if let Some(custom_theme) = custom_theme {
                themes.push(custom_theme.clone());
            }

            pick_list(
                themes,
                Some(theme.current().clone()),
                Message::ThemeSelected,
            )
        };

        let toggle_theme_editor = button(text("Theme editor")).on_press(Message::Sidebar(
            sidebar::Message::ToggleSidebarMenu(Some(Menu::ThemeEditor)),
        ));

        let toggle_network_editor = button(text("Network")).on_press(Message::Sidebar(
            sidebar::Message::ToggleSidebarMenu(Some(Menu::Network)),
        ));

        let timezone_picklist = pick_list(
            [data::UserTimezone::Utc, data::UserTimezone::Local],
            Some(self.timezone),
            Message::TimezoneChanged,
        );

        let restart_required_marker = || {
            let btn = button(
                text("!").style(|theme: &iced::Theme| iced::widget::text::Style {
                    color: Some(theme.extended_palette().warning.base.color),
                }),
            )
            .style(move |theme, status| style::button::modifier(theme, status, true));
            tooltip(btn, Some("Restart required"), Position::Top)
        };

        let size_in_quote_ccy_checkbox = {
            let is_active = *self.volume_size_unit.wanted() == exchange::SizeUnit::Quote;
            let restart_required = self.volume_size_unit.restart_required();

            let checkbox = checkbox(is_active)
                .label("Size in quote currency")
                .on_toggle(|checked| {
                    Message::SetVolumeSizeUnit(if checked {
                        exchange::SizeUnit::Quote
                    } else {
                        exchange::SizeUnit::Base
                    })
                });

            let checkbox = tooltip(
                checkbox,
                Some(
                    "Display sizes/volumes in quote currency (USD).\n- Has no effect on inverse perps or open interest\n- Restart required to apply.",
                ),
                Position::Top,
            );

            let mut row = row![checkbox]
                .align_y(Alignment::Center)
                .spacing(8)
                .height(24);
            if restart_required {
                row = row.push(restart_required_marker());
            }
            row
        };

        let cache_metadata_checkbox = {
            let cache_enabled = sidebar.cache_enabled();

            let checkbox = tooltip(
                checkbox(cache_enabled)
                    .label("Cache ticker metadata")
                    .on_toggle(Message::SetMetadataCaching),
                Some("Cache ticker metadata for faster startup."),
                Position::Top,
            );

            if !cache_enabled {
                column![row![checkbox].height(24).align_y(Alignment::Center)]
            } else {
                let loading = sidebar.is_metadata_loading();

                let refresh_btn = {
                    let btn = button(crate::style::icon_text(crate::style::Icon::Refresh, 12))
                        .style(move |theme, status| {
                            style::button::modifier(theme, status, loading)
                        });
                    let btn = if loading {
                        btn
                    } else {
                        btn.on_press(Message::RefreshMetadata)
                    };

                    tooltip(
                        btn,
                        if loading { None } else { Some("Refresh now") },
                        Position::Top,
                    )
                };

                let last_updated = {
                    let last_update = sidebar.last_metadata_update();

                    let label = if loading {
                        "Refreshing metadata…".to_string()
                    } else {
                        match last_update {
                            Some(at) => {
                                format!(
                                    "Metadata last update: {}",
                                    data::util::relative_time_label(at)
                                )
                            }
                            None => "Metadata not fetched yet".to_string(),
                        }
                    };

                    text(label)
                        .size(crate::style::text_size::SMALL)
                        .style(style::secondary_text)
                };

                column![
                    row![checkbox, refresh_btn]
                        .align_y(Alignment::Center)
                        .spacing(8),
                    last_updated,
                ]
                .spacing(4)
            }
        };

        let sidebar_pos_picklist = pick_list(
            [SidebarPosition::Left, SidebarPosition::Right],
            Some(sidebar_position),
            |pos| Message::Sidebar(sidebar::Message::SetSidebarPosition(pos)),
        );

        let scale_factor = {
            let current_value: f32 = self.scale_factor.into();

            let decrease_btn = if current_value > data::config::MIN_SCALE {
                button(text("-"))
                    .on_press(Message::ScaleFactorChanged((current_value - 0.1).into()))
            } else {
                button(text("-"))
            };

            let increase_btn = if current_value < data::config::MAX_SCALE {
                button(text("+"))
                    .on_press(Message::ScaleFactorChanged((current_value + 0.1).into()))
            } else {
                button(text("+"))
            };

            container(
                row![
                    decrease_btn,
                    text(format!("{:.0}%", current_value * 100.0))
                        .size(crate::style::text_size::SECTION),
                    increase_btn,
                ]
                .align_y(Alignment::Center)
                .spacing(8)
                .padding(4),
            )
            .style(style::modal_container)
        };

        let antialiasing_checkbox = {
            let restart_required = self.boot.differs(|boot| &boot.antialiasing);
            let checkbox = checkbox(self.boot.wanted().antialiasing)
                .label("Antialiasing")
                .on_toggle(Message::SetAntialiasing);

            let checkbox = tooltip(
                checkbox,
                Some(
                    "Disabling may increase performance, but expect rough edges\n- Restart required to apply.",
                ),
                Position::Top,
            );

            let mut row = row![checkbox]
                .align_y(Alignment::Center)
                .spacing(8)
                .height(24);
            if restart_required {
                row = row.push(restart_required_marker());
            }
            row
        };

        let open_data_folder = {
            let button = button(text("Open data folder")).on_press(Message::OpenDataFolder);

            tooltip(
                button,
                Some("Open the folder where the data & config is stored"),
                Position::Top,
            )
        };

        let backup_section = {
            let auto = crate::backup::auto_settings().folder;
            let auto_line = match &auto {
                Some(folder) => format!("Daily backup on: {} (the last 7 kept)", folder.display()),
                None => "Daily backup off".to_string(),
            };
            let mut auto_buttons = row![
                button(text(if auto.is_some() {
                    "Change folder"
                } else {
                    "Turn on daily backup"
                }))
                .on_press(Message::Backup(Backup::ChooseAutoFolder)),
            ]
            .spacing(8);
            if auto.is_some() {
                auto_buttons = auto_buttons
                    .push(button(text("Turn off")).on_press(Message::Backup(Backup::AutoOff)));
            }
            column![
                row![
                    button(text("Back up now")).on_press(Message::Backup(Backup::Now)),
                    button(text("Restore from backup")).on_press(Message::Backup(Backup::Restore)),
                ]
                .spacing(8),
                text("A .zip of your layouts, drawings, alerts and alert channels (Telegram / e-mail settings included: keep the file private), your indicator scripts, footprint presets and replay accounts / journal. Market data and caches are left out; they download again. A restore takes effect the next time VAYNEX starts, and what it replaces is kept in the data folder's backups.")
                    .size(11.5)
                    .style(style::secondary_text),
                text(auto_line).size(12),
                auto_buttons,
                text("Pick a OneDrive / Google Drive / Dropbox folder and the daily copy is kept off this PC too.")
                    .size(11.5)
                    .style(style::secondary_text),
            ]
            .spacing(8)
        };

        let version_info = {
            let (version_label, commit_label) = version::app_build_version_parts();

            let github_link_button =
                button(text(version_label).size(crate::style::text_size::EMPHASIS))
                    .padding(0)
                    .style(style::button::text_link)
                    .on_press(Message::OpenUrl(Cow::Borrowed(
                        version::GITHUB_REPOSITORY_URL,
                    )));

            let github_button: Element<'_, Message> = iced::widget::tooltip(
                github_link_button,
                container(
                    row![
                        text("GitHub"),
                        style::icon_text(style::Icon::ExternalLink, 12),
                    ]
                    .spacing(4)
                    .align_y(Alignment::Center),
                )
                .style(style::tooltip)
                .padding(8),
                Position::Top,
            )
            .into();

            if let (Some(commit_label), Some(commit_url)) =
                (commit_label, version::build_commit_url())
            {
                let commit_button = button(text(commit_label).size(crate::style::text_size::SMALL))
                    .padding(0)
                    .style(style::button::text_link_secondary)
                    .on_press(Message::OpenUrl(Cow::Owned(commit_url)));

                column![github_button, commit_button]
                    .spacing(2)
                    .align_x(Alignment::End)
                    .into()
            } else {
                github_button
            }
        };

        let footer = column![
            container(version_info)
                .width(iced::Length::Fill)
                .align_x(Alignment::End),
        ]
        .spacing(8);

        let section = |title: &'static str, body: Element<'a, Message>| -> Element<'a, Message> {
            column![text(title).size(crate::style::text_size::SECTION), body]
                .spacing(10)
                .into()
        };
        let page: Element<'a, Message> = match self.tab {
            SettingsTab::General => column![
                section("Time zone", timezone_picklist.into()),
                section("Interface scale", scale_factor.into()),
                section("Sidebar position", sidebar_pos_picklist.into()),
                footer,
            ]
            .spacing(18)
            .into(),
            SettingsTab::Appearance => column![
                section("Theme", column![theme_picklist, toggle_theme_editor].spacing(8).into()),
                section("Rendering", antialiasing_checkbox.into()),
            ]
            .spacing(18)
            .into(),
            SettingsTab::Data => column![
                section(
                    "Market data",
                    column![
                        size_in_quote_ccy_checkbox,
                        cache_metadata_checkbox,
                        tooltip(
                            row![checkbox(crate::trade_recorder::enabled())
                                .label("Record footprint history (indices, forex, non-Binance markets)")
                                .on_toggle(Message::SetTradeRecording)]
                            .height(24)
                            .align_y(Alignment::Center),
                            Some("Those exchanges keep no trade history: VAYNEX records the trades of your watchlist's markets while it runs (7 days kept), so their footprints have history"),
                            Position::Top,
                        ),
                    ]
                    .spacing(4)
                    .into(),
                ),
                section(
                    "Show sizes as",
                    column![
                        pick_list(
                            &data::util::SIZE_DISPLAYS[..],
                            Some(data::util::size_display()),
                            Message::SetSizeDisplay,
                        )
                        .width(iced::Length::Fill),
                        checkbox(data::util::size_short_numbers())
                            .label("Short numbers (12.4k, 1.25m from 10,000 up)")
                            .on_toggle(Message::SetSizeShort),
                        text("Footprint, DOM, heatmap, order flow, tape, legend, volume tools and option OI (GEX and DEX are always USD). Coins / ounces is what the exchange counts, as ATAS, Bookmap and Sierra Chart show it: 12.04m USD of gold at 3,700 = 3254 oz = 32.5 lots; of BTC at 100,000 = 120 BTC. USD value is the way VAYNEX showed sizes before. Untick Short numbers to see every size in full (12,040,000). Only how numbers are written changes: signals and calculations stay the same. Applies at once. The order book and tape of the Bookmap page (DOM ladder, order depth, Time & Sales) are not changed here: they have their own setting, Order book and tape sizes, just below.")
                            .size(11.5)
                            .style(style::secondary_text),
                    ]
                    .spacing(6)
                    .into(),
                ),
                section(
                    "Order book and tape sizes",
                    column![
                        pick_list(
                            &data::util::SIZE_DISPLAYS[..],
                            Some(data::util::book_size_display()),
                            Message::SetBookSizeDisplay,
                        )
                        .width(iced::Length::Fill),
                        text("The DOM ladder, Bookmap's order depth and the Time & Sales tape (trade flow and trade list), set apart from the sizes above. USD value by default: orders and trades read as money at a glance (BTC 1.2m = 1.2 million USD).")
                            .size(11.5)
                            .style(style::secondary_text),
                    ]
                    .spacing(6)
                    .into(),
                ),
                section(
                    "Gold CFD days",
                    column![
                        pick_list(
                            &crate::htf_feed::BROKER_PRESETS[..],
                            Some(crate::htf_feed::broker_preset()),
                            Message::SetBrokerDay,
                        )
                        .width(iced::Length::Fill),
                        text("Your MT5 broker: XAUUSD CFD's daily and weekly levels (ADR, previous day / week, swings) are counted on its server's days, so they match its terminal. Not listed? Check the server time in MT5's Market Watch: GMT+2 / +3 = 17:00 New York (most brokers), GMT+0 / +1 = London time, GMT+0 all year = GMT+0. 17:00 New York described the day best on four broker feeds 2023-2025.")
                            .size(11.5)
                            .style(style::secondary_text),
                    ]
                    .spacing(6)
                    .into(),
                ),
                section(
                    "Gold and US100 footprint and Bookmap: other exchanges",
                    {
                        let mut venues = column![].spacing(2);
                        for (index, def) in crate::gold_venues::VENUES.iter().enumerate() {
                            venues = venues.push(
                                row![
                                    checkbox(crate::gold_venues::is_on(index))
                                        .label(def.name)
                                        .on_toggle(move |on| Message::SetGoldVenue(index, on)),
                                    space::horizontal(),
                                    text(crate::gold_venues::status(index))
                                        .size(11)
                                        .style(style::secondary_text),
                                ]
                                .height(22)
                                .align_y(Alignment::Center),
                            );
                        }
                        column![
                            venues,
                            checkbox(crate::gold_venues::in_volume())
                                .label("Count them in Volume, RVOL, CVD (candles up to 1h, Bookmap) and the zones too")
                                .on_toggle(Message::SetGoldVenueVolume),
                            text("XAUUSD CFD's footprint and Bookmap (trade bubbles, volume) add the trades of these gold perpetuals to Binance's. Gold Plans read the merged flow too: where one exchange has a gap, the others stand in. Absorption, HVN and Confluence zones count the merged volume; for what is not held (more than 14 days back), Binance's volume times the venue's usual share stands in. Candles, the order book and every other indicator stay Binance's. Each price is put on Binance's level by the gap between the two. Past trades of Gate, Bitget, OKX and Bybit load from the exchanges, up to 14 days back (Bybit's appear the day after); Hyperliquid and PAXG count from when a gold chart is open. Volume per day (Dec 2026): Binance 1.95 bn USD, Gate 0.33, Bitget 0.27, OKX 0.25, Bybit 0.18 (the four: +53%), Hyperliquid 0.04, Binance PAXG 0.05. CME gold futures trade some 46 bn a day: all of crypto is about 7% of it, so the footprint shows crypto traders' flow, not CME's. US100 CFD adds Hyperliquid's XYZ100 to Binance QQQUSDT in the same way (Dec 2026: 0.44 bn USD a day each); its past trades are those this PC recorded with XYZ100 on the watchlist.")
                                .size(11.5)
                                .style(style::secondary_text),
                        ]
                        .spacing(6)
                        .into()
                    },
                ),
                section(
                    "Footprint: opening candle",
                    column![
                        pick_list(
                            &crate::connector::fetcher::OPENING_LIMITS[..],
                            Some(crate::connector::fetcher::opening_limit()),
                            Message::SetOpeningLimit,
                        )
                        .width(iced::Length::Fill),
                        text("Trades loaded for a still-forming candle (e.g. this month on a monthly Footprint). A busy month holds more: the Footprint then covers the newest part and says so. VAYNEX's own recording (while it runs) loads in seconds; the rest comes from Binance at about 100,000 trades a minute.")
                            .size(11.5)
                            .style(style::secondary_text),
                    ]
                    .spacing(6)
                    .into(),
                ),
                section("Network", toggle_network_editor.into()),
                section("Backup", backup_section.into()),
                section("Files", open_data_folder.into()),
            ]
            .spacing(18)
            .into(),
            SettingsTab::Updates => section("Updates", updater.settings_section().map(Message::Updater)),
            SettingsTab::Chart => column![
                text("Chart settings belong to each chart: grid, economic events, short labels, indicator opacity, trade data, candle colours, footprint mode and colours, templates.").size(12),
                button(text("Open chart settings")).on_press(Message::OpenChartSettings),
                text("Also: the gear on a chart's header, or right click > Chart settings…").size(11.5).style(style::secondary_text),
            ]
            .spacing(10)
            .into(),
        };

        let tab = |label: &'static str, tab: SettingsTab| {
            let on = self.tab == tab;
            button(text(label).size(13))
                .width(iced::Length::Fill)
                .padding([6, 10])
                .style(move |theme, status| style::button::top_bar(theme, status, on))
                .on_press(Message::Tab(tab))
        };
        let tabs = column![
            text("Settings").size(15),
            tab("General", SettingsTab::General),
            tab("Appearance", SettingsTab::Appearance),
            tab("Data & network", SettingsTab::Data),
            tab("Updates", SettingsTab::Updates),
            tab("Chart \u{2192}", SettingsTab::Chart),
        ]
        .spacing(4)
        .width(130);

        let content = scrollable::Scrollable::with_direction(
            container(page).padding(iced::Padding {
                right: 12.0,
                ..iced::Padding::ZERO
            }),
            scrollable::Direction::Vertical(
                scrollable::Scrollbar::new().width(8).scroller_width(6),
            ),
        )
        .width(320);

        container(row![tabs, iced::widget::rule::vertical(1.0), content].spacing(16))
            .align_x(Alignment::Start)
            .max_width(520)
            .max_height(560)
            .padding(20)
            .style(style::dashboard_modal)
            .into()
    }
}
