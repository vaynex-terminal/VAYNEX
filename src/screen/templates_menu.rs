//! The top bar's Templates menu (TradingView "Indicator templates" style): save the chart as a
//! named template, click a template to apply it, rename / export / delete each, import a file.
//! The work itself is done by the chart pane's template editor (`settings::kline::presets`);
//! this menu only asks for names and confirmations.

use crate::screen::dashboard::pane::settings::presets::Message as Editor;
use crate::screen::templates_gallery::{BUILTINS, Category};
use crate::style::{self, Icon, icon_text};
use data::layout::MAX_NAME_LENGTH;
use data::layout::presets::Library;
use iced::widget::{
    button, column, container, mouse_area, opaque, row, rule, space, stack, text, text_input,
};
use iced::{Alignment, Element, Length, Rectangle, padding};
use std::sync::Mutex;
use uuid::Uuid;

const WIDTH: f32 = 320.0;

/// Where the top bar's Templates button was last drawn (the menu opens under it), and the
/// width of the window it was drawn in.
static ANCHOR: Mutex<Option<(Rectangle, f32)>> = Mutex::new(None);

pub fn set_anchor(bounds: Rectangle, window_width: f32) {
    if let Ok(mut anchor) = ANCHOR.lock() {
        *anchor = Some((bounds, window_width));
    }
}

#[derive(Debug, Clone)]
pub enum Message {
    Close,
    StartNew,
    StartRename(Uuid),
    StartDelete(Uuid),
    Input(String),
    Submit,
    Cancel,
    ConfirmDelete(Uuid),
    Apply(Uuid),
    /// My templates (false) or the built-in Explore gallery (true).
    ShowExplore(bool),
    /// Explore filter: None = all categories.
    Category(Option<Category>),
    ApplyBuiltin(usize),
    /// Explore: open a built-in's details (None = back to the list).
    ShowBuiltin(Option<usize>),
    SaveChanges,
    Export(Uuid),
    Import,
}

enum Editing {
    None,
    New(String),
    Rename(Uuid, String),
    Delete(Uuid),
}

pub struct State {
    editing: Editing,
    input: iced::widget::Id,
    explore: bool,
    category: Option<Category>,
    /// The built-in whose details are open in Explore.
    builtin: Option<usize>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            editing: Editing::None,
            input: iced::widget::Id::unique(),
            explore: std::env::var("VAYNEX_DEBUG_OPEN").is_ok_and(|v| v == "explore"),
            category: None,
            builtin: None,
        }
    }
}

/// What the app does after a menu message.
pub enum Outcome {
    None,
    Close,
    Focus(iced::widget::Id),
    /// Hand this to the chart's template editor (and close the menu when `true`).
    Editor(Editor, bool),
}

impl State {
    /// Esc: leaves a name / delete prompt first; `true` when the menu should close.
    pub fn escape(&mut self) -> bool {
        if matches!(self.editing, Editing::None) {
            true
        } else {
            self.editing = Editing::None;
            false
        }
    }

    pub fn update(&mut self, message: Message, library: &Library) -> Outcome {
        match message {
            Message::Close => Outcome::Close,
            Message::StartNew => {
                self.editing = Editing::New(library.unique_name("My template", None));
                Outcome::Focus(self.input.clone())
            }
            Message::StartRename(id) => {
                let name = library
                    .get(Some(id))
                    .map(|p| p.name.clone())
                    .unwrap_or_default();
                self.editing = Editing::Rename(id, name);
                Outcome::Focus(self.input.clone())
            }
            Message::StartDelete(id) => {
                self.editing = Editing::Delete(id);
                Outcome::None
            }
            Message::Input(value) => {
                let value: String = value.chars().take(MAX_NAME_LENGTH).collect();
                match &mut self.editing {
                    Editing::New(name) | Editing::Rename(_, name) => *name = value,
                    _ => {}
                }
                Outcome::None
            }
            Message::Submit => match std::mem::replace(&mut self.editing, Editing::None) {
                Editing::New(name) if !name.trim().is_empty() => {
                    Outcome::Editor(Editor::CreateNamed(name), false)
                }
                Editing::Rename(id, name) if !name.trim().is_empty() => {
                    Outcome::Editor(Editor::RenameTo(id, name), false)
                }
                editing => {
                    self.editing = editing;
                    Outcome::None
                }
            },
            Message::Cancel => {
                self.editing = Editing::None;
                Outcome::None
            }
            Message::ConfirmDelete(id) => {
                self.editing = Editing::None;
                Outcome::Editor(Editor::ConfirmDelete(id), false)
            }
            Message::Apply(id) => Outcome::Editor(Editor::Apply(id), true),
            Message::ShowExplore(explore) => {
                self.explore = explore;
                self.editing = Editing::None;
                Outcome::None
            }
            Message::Category(category) => {
                self.category = category;
                self.builtin = None;
                Outcome::None
            }
            Message::ShowBuiltin(index) => {
                self.builtin = index;
                Outcome::None
            }
            Message::ApplyBuiltin(index) => {
                self.builtin = None;
                Outcome::Editor(Editor::ApplyBuiltin(index), true)
            }
            Message::SaveChanges => Outcome::Editor(Editor::Save, false),
            Message::Export(id) => Outcome::Editor(Editor::ExportTemplate(id), false),
            Message::Import => Outcome::Editor(Editor::Import, false),
        }
    }

    /// `status`: the chart's applied template and whether the chart changed since.
    pub fn view<'a>(
        &'a self,
        library: &'a Library,
        status: (Option<Uuid>, bool),
    ) -> Element<'a, Message> {
        let (selected, modified) = status;
        let hint = |s: &'static str| text(s).size(11).style(style::text_color::muted);
        let icon_button = |icon: Icon, tip: &'static str, message: Message| {
            crate::tooltip(
                button(icon_text(icon, 12).align_y(Alignment::Center))
                    .padding([3, 6])
                    .style(style::button::manager_entry)
                    .on_press(message),
                Some(tip),
                iced::widget::tooltip::Position::Top,
            )
        };
        let name_input = |placeholder: &'static str, value: &'a str| {
            text_input(placeholder, value)
                .id(self.input.clone())
                .size(12.5)
                .padding([4, 6])
                .on_input(Message::Input)
                .on_submit(Message::Submit)
        };
        let confirm = |message: Message| {
            button(icon_text(Icon::Checkmark, 12))
                .padding([4, 7])
                .style(|theme, status| style::button::confirm(theme, status, true))
                .on_press(message)
        };
        let cancel = || {
            button(icon_text(Icon::Close, 12))
                .padding([4, 7])
                .style(|theme, status| style::button::cancel(theme, status, true))
                .on_press(Message::Cancel)
        };
        let menu_item = |label: String, message: Option<Message>| {
            button(text(label).size(12.5))
                .width(Length::Fill)
                .padding([6, 8])
                .style(style::button::manager_entry)
                .on_press_maybe(message)
        };

        let mut body = column![
            row![
                text("Templates").size(13.5).font(style::UI_SEMIBOLD),
                space::horizontal(),
                button(icon_text(Icon::Close, 11))
                    .padding([2, 6])
                    .style(style::button::manager_entry)
                    .on_press(Message::Close),
            ]
            .align_y(Alignment::Center),
            hint("Indicators, their settings and candle colours, saved together."),
        ]
        .spacing(6);

        let tab = |label: &'static str, active: bool, message: Message| {
            button(text(label).size(12.5))
                .padding([4, 10])
                .style(move |theme, status| {
                    if active {
                        style::button::accent_toggle(theme, status, true)
                    } else {
                        style::button::bordered_toggle(theme, status, false)
                    }
                })
                .on_press(message)
        };
        body = body.push(
            row![
                tab("My templates", !self.explore, Message::ShowExplore(false)),
                tab("Explore", self.explore, Message::ShowExplore(true)),
            ]
            .spacing(4),
        );
        if self.explore {
            return self.place(body.push(self.explore_view()));
        }

        body = body.push(match &self.editing {
            Editing::New(name) => Element::from(
                column![
                    hint("Name the template (Enter to save):"),
                    row![
                        name_input("Template name", name),
                        confirm(Message::Submit),
                        cancel()
                    ]
                    .spacing(4)
                    .align_y(Alignment::Center),
                ]
                .spacing(4),
            ),
            _ => menu_item("+  Save current as…".to_string(), Some(Message::StartNew)).into(),
        });
        if let Some(current) = library.get(selected).filter(|_| modified) {
            body = body.push(menu_item(
                format!("Save changes to \"{}\"", current.name),
                Some(Message::SaveChanges),
            ));
        }
        body = body.push(rule::horizontal(1));

        if library.entries().is_empty() {
            body = body.push(hint(
                "No templates yet. Set the chart up, then \"Save current as…\".",
            ));
        } else {
            body = body.push(hint("Click a template to apply it to this chart."));
        }
        let mut list = column![].spacing(1);
        for preset in library.entries() {
            let is_selected = selected == Some(preset.id);
            let entry: Element<'_, Message> = match &self.editing {
                Editing::Rename(id, name) if *id == preset.id => row![
                    name_input("New name", name),
                    confirm(Message::Submit),
                    cancel()
                ]
                .spacing(4)
                .align_y(Alignment::Center)
                .into(),
                Editing::Delete(id) if *id == preset.id => row![
                    container(text(format!("Delete \"{}\"?", preset.name)).size(12.5))
                        .width(Length::Fill)
                        .padding([4, 8])
                        .clip(true),
                    confirm(Message::ConfirmDelete(preset.id)),
                    cancel()
                ]
                .spacing(4)
                .align_y(Alignment::Center)
                .into(),
                _ => {
                    let mut label = row![
                        text(if is_selected && modified {
                            format!("{}*", preset.name)
                        } else {
                            preset.name.clone()
                        })
                        .size(12.5)
                        .wrapping(iced::widget::text::Wrapping::None),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center);
                    if is_selected {
                        label = label
                            .push(icon_text(Icon::Checkmark, 11).style(style::text_color::muted));
                    }
                    row![
                        button(label)
                            .width(Length::Fill)
                            .padding([6, 8])
                            .clip(true)
                            .style(style::button::manager_entry)
                            .on_press(Message::Apply(preset.id)),
                        icon_button(Icon::Edit, "Rename", Message::StartRename(preset.id)),
                        icon_button(
                            Icon::ExternalLink,
                            "Export as a .vaynex-template file (to share)",
                            Message::Export(preset.id)
                        ),
                        icon_button(Icon::TrashBin, "Delete", Message::StartDelete(preset.id)),
                    ]
                    .align_y(Alignment::Center)
                    .into()
                }
            };
            list = list.push(entry);
        }
        body = body.push(iced::widget::scrollable(list).height(Length::Shrink));
        body = body.push(rule::horizontal(1));
        body = body.push(crate::tooltip(
            button(
                row![icon_text(Icon::Folder, 12), text("Import…").size(12.5)]
                    .spacing(8)
                    .align_y(Alignment::Center),
            )
            .width(Length::Fill)
            .padding([6, 8])
            .style(style::button::manager_entry)
            .on_press(Message::Import),
            Some("Add a .vaynex-template file exported on this or another PC."),
            iced::widget::tooltip::Position::Bottom,
        ));

        self.place(body)
    }

    /// The built-in gallery: category chips, then one card per template (click to apply).
    fn explore_view(&self) -> Element<'_, Message> {
        let chip = |label: &'static str, active: bool, message: Message| {
            button(text(label).size(11.5))
                .padding([3, 8])
                .style(move |theme, status| {
                    if active {
                        style::button::accent_toggle(theme, status, true)
                    } else {
                        style::button::transparent(theme, status, false)
                    }
                })
                .on_press(message)
        };
        let mut chips = row![chip(
            "All",
            self.category.is_none(),
            Message::Category(None)
        )]
        .spacing(2);
        let mut chips2 = row![].spacing(2);
        for (i, category) in Category::ALL.into_iter().enumerate() {
            let c = chip(
                category.label(),
                self.category == Some(category),
                Message::Category(Some(category)),
            );
            if i < 3 {
                chips = chips.push(c);
            } else {
                chips2 = chips2.push(c);
            }
        }
        // one template open: its details and the Apply button
        if let Some(template) = self.builtin.and_then(|i| BUILTINS.get(i).map(|t| (i, t))) {
            let (index, template) = template;
            let mut inside = column![].spacing(0);
            let mut parts: Vec<String> = Vec::new();
            if template.footprint {
                parts.push("Footprint".to_string());
            }
            parts.extend(template.indicator_names().split(" · ").map(str::to_owned));
            for (i, part) in parts.iter().enumerate() {
                if i > 0 {
                    inside = inside.push(rule::horizontal(1));
                }
                inside = inside.push(
                    row![
                        text(part.clone()).size(12),
                        space::horizontal(),
                        text("On the chart")
                            .size(11)
                            .style(style::text_color::muted),
                    ]
                    .padding([6, 2]),
                );
            }
            return column![
                button(text("← All templates").size(11.5))
                    .padding([2, 4])
                    .style(|theme, status| style::button::transparent(theme, status, false))
                    .on_press(Message::ShowBuiltin(None)),
                text(template.name).size(16).font(style::UI_SEMIBOLD),
                text(template.category.label())
                    .size(11)
                    .style(style::text_color::muted),
                text(template.description).size(12),
                text("What's inside").size(12).font(style::UI_SEMIBOLD),
                inside,
                button(
                    text("Use template")
                        .size(12.5)
                        .font(style::UI_SEMIBOLD)
                        .width(Length::Fill)
                        .align_x(Alignment::Center)
                )
                .width(Length::Fill)
                .padding([8, 10])
                .style(|theme, status| style::button::accent_toggle(theme, status, true))
                .on_press(Message::ApplyBuiltin(index)),
                text("Replaces this chart's indicators. Drawings and the symbol stay.")
                    .size(10.5)
                    .style(style::text_color::muted),
            ]
            .spacing(8)
            .into();
        }
        // the list: names only, grouped
        let mut cards = column![].spacing(2);
        let mut current: Option<Category> = None;
        for (index, template) in BUILTINS.iter().enumerate() {
            if self.category.is_some_and(|c| c != template.category) {
                continue;
            }
            if self.category.is_none() && current != Some(template.category) {
                current = Some(template.category);
                cards = cards.push(
                    container(
                        text(template.category.label().to_uppercase())
                            .size(10.5)
                            .font(style::UI_SEMIBOLD)
                            .style(style::text_color::muted),
                    )
                    .padding(padding::top(if index == 0 { 0 } else { 8 }).bottom(2)),
                );
            }
            let tag = if template.footprint { "Footprint" } else { "" };
            cards = cards.push(
                button(
                    row![
                        text(template.name).size(12.5),
                        space::horizontal(),
                        text(tag).size(10).style(style::text_color::muted),
                        icon_text(Icon::ChevronRight, 10),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                )
                .width(Length::Fill)
                .padding([6, 9])
                .style(style::button::manager_entry)
                .on_press(Message::ShowBuiltin(Some(index))),
            );
        }
        column![
            text("Ready-made templates. Click one to see what it shows.")
                .size(11)
                .style(style::text_color::muted),
            chips,
            chips2,
            rule::horizontal(1),
            iced::widget::scrollable(cards).height(Length::Shrink),
        ]
        .spacing(6)
        .into()
    }

    fn place<'a>(&self, body: iced::widget::Column<'a, Message>) -> Element<'a, Message> {
        let panel = container(body.width(WIDTH))
            .padding(12)
            .style(style::context_menu)
            .max_height(560);
        let anchor = ANCHOR.lock().ok().and_then(|a| *a);
        // under the button, kept inside the window (a narrow window hides the button itself)
        let (x, y) = anchor.map_or((360.0, 44.0), |(a, window_width)| {
            (a.x.min(window_width - WIDTH - 40.0), a.y + a.height + 4.0)
        });
        stack![
            // a click anywhere else closes the menu
            mouse_area(container(text("")).width(Length::Fill).height(Length::Fill))
                .on_press(Message::Close),
            container(opaque(panel)).padding(padding::top(y).left(x.max(4.0))),
        ]
        .into()
    }
}
