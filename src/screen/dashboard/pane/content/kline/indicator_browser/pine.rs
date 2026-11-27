//! Pine Editor (TradingView's Pine Editor): write or paste a Pine Script indicator, open a saved
//! one, save it into the program (a user indicator under "My Pine scripts") and add it to the
//! chart. Anything not supported yet is reported with its line, and nothing is changed.

use super::Message;
use crate::style;
use data::chart::kline::IndicatorId;
use iced::{
    Alignment, Element, Length,
    widget::{button, column, container, pick_list, row, text, text_editor},
};

const HINT: &str = "Paste or write a TradingView Pine Script indicator (//@version=5 or //@version=6). \
Save keeps it in VAYNEX under My Pine scripts; Add to chart saves and puts it on this chart. \
Inputs appear in the indicator's settings. Anything not supported yet is reported with its line.";

pub(super) struct Draft {
    content: text_editor::Content,
    error: Option<String>,
    info: Option<String>,
    /// The saved script being edited (Save writes a new version of it).
    editing: Option<(IndicatorId, String)>,
}

impl Default for Draft {
    fn default() -> Self {
        Self {
            content: text_editor::Content::new(),
            error: None,
            info: None,
            editing: None,
        }
    }
}

impl Clone for Draft {
    fn clone(&self) -> Self {
        Self {
            content: text_editor::Content::with_text(&self.content.text()),
            error: self.error.clone(),
            info: self.info.clone(),
            editing: self.editing.clone(),
        }
    }
}

impl PartialEq for Draft {
    fn eq(&self, other: &Self) -> bool {
        self.error == other.error && self.content.text() == other.content.text()
    }
}

impl std::fmt::Debug for Draft {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Draft")
            .field("error", &self.error)
            .finish_non_exhaustive()
    }
}

/// A saved script in the Open list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedScript {
    pub id: IndicatorId,
    pub title: String,
}

impl std::fmt::Display for SavedScript {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.title)
    }
}

impl Draft {
    pub(super) fn perform(&mut self, action: text_editor::Action) {
        if action.is_edit() {
            self.error = None;
            self.info = None;
        }
        self.content.perform(action);
    }

    pub(super) fn new_script(&mut self) {
        *self = Self::default();
        self.content = text_editor::Content::with_text(
            "//@version=6\nindicator(\"My script\", overlay = true)\nlength = input.int(20, \"Length\")\nplot(ta.sma(close, length), \"SMA\", color.orange)\n",
        );
        self.info = Some("New script: write it, then Save or Add to chart.".to_owned());
    }

    pub(super) fn open(&mut self, script: &SavedScript) {
        match data::chart::kline::indicators::pine_source(&script.id) {
            Some(source) => {
                self.content = text_editor::Content::with_text(&source);
                self.editing = Some((script.id.clone(), script.title.clone()));
                self.error = None;
                self.info = Some(format!(
                    "Opened \"{}\": Save writes a new version of it.",
                    script.title
                ));
            }
            None => self.error = Some(format!("\"{}\" could not be read.", script.title)),
        }
    }

    /// Save into the program: a new version of the opened script, else a new script. Returns
    /// its id and whether it was an existing one (its charts then pick the new version up).
    pub(super) fn save(&mut self) -> Option<(IndicatorId, bool)> {
        let source = self.content.text();
        if source.trim().is_empty() {
            self.error = Some("Paste or write a Pine Script first.".to_owned());
            return None;
        }
        if let Some((id, title)) = self.editing.clone() {
            return match data::chart::kline::indicators::update_pine_script(&id, &source) {
                Ok(()) => {
                    self.error = None;
                    self.info = Some(format!("Saved \"{title}\"."));
                    Some((id, true))
                }
                Err(error) => {
                    self.error = Some(error);
                    None
                }
            };
        }
        match data::chart::kline::indicators::import_pine_script(&source) {
            Ok(id) => {
                let title = data::chart::kline::indicators::display_name(&id).to_owned();
                self.error = None;
                self.info = Some(format!("Saved as \"{title}\" (My Pine scripts)."));
                self.editing = Some((id.clone(), title));
                Some((id, false))
            }
            Err(error) => {
                self.error = Some(error);
                None
            }
        }
    }

    pub(super) fn view(&self) -> Element<'_, Message> {
        let editor = text_editor(&self.content)
            .placeholder("//@version=6\nindicator(\"My indicator\", overlay = true)\nplot(ta.sma(close, 20))")
            .on_action(Message::PineEdit)
            .font(style::MONO)
            .size(12)
            .height(Length::Fill)
            .padding(8);

        let tool = |label: &'static str, msg: Message| {
            button(text(label).size(12))
                .padding([4, 10])
                .style(|theme, status| style::button::transparent(theme, status, false))
                .on_press(msg)
        };
        let scripts: Vec<SavedScript> = data::chart::kline::indicators::pine_scripts()
            .into_iter()
            .map(|(id, title)| SavedScript { id, title })
            .collect();
        let current = self.editing.as_ref().map(|(id, title)| SavedScript {
            id: id.clone(),
            title: title.clone(),
        });
        let open = pick_list(scripts, current, Message::PineOpen)
            .placeholder("Open saved…")
            .text_size(12)
            .padding([3, 8]);
        let save = button(
            text("Save")
                .size(12.5)
                .width(Length::Fill)
                .align_x(Alignment::Center),
        )
        .padding([4, 12])
        .style(|theme, status| style::button::confirm(theme, status, false))
        .on_press(Message::PineSave);
        let add = button(
            text("Add to chart")
                .size(12.5)
                .width(Length::Fill)
                .align_x(Alignment::Center),
        )
        .padding([4, 12])
        .style(|theme, status| style::button::confirm(theme, status, false))
        .on_press(Message::ImportPine);
        let title = text(match &self.editing {
            Some((_, title)) => format!("Editing: {title}"),
            None => "New script (not saved)".to_owned(),
        })
        .size(12)
        .font(style::UI_BOLD);

        let mut body = column![
            row![tool("New", Message::PineNew), open]
                .spacing(6)
                .align_y(Alignment::Center),
            row![save.width(Length::Fill), add.width(Length::Fill)].spacing(6),
            title,
            editor,
            crate::widget::text::muted(HINT).size(crate::style::text_size::SMALL),
        ]
        .spacing(8)
        .width(Length::Fill)
        .height(Length::Fill);

        if let Some(info) = &self.info {
            body = body.push(text(info.clone()).size(12));
        }
        if let Some(error) = &self.error {
            let message = container(
                column![
                    text("Not saved").size(12.5).font(style::UI_BOLD),
                    text(error.clone()).size(12).font(style::MONO)
                ]
                .spacing(4),
            )
            .padding(8)
            .width(Length::Fill)
            .style(|theme: &iced::Theme| {
                let palette = theme.extended_palette();
                container::Style {
                    text_color: Some(palette.danger.base.color),
                    background: Some(palette.danger.weak.color.scale_alpha(0.12).into()),
                    border: iced::Border {
                        radius: 4.0.into(),
                        width: 1.0,
                        color: palette.danger.base.color.scale_alpha(0.5),
                    },
                    ..container::Style::default()
                }
            });
            body = body.push(message);
        }
        body.into()
    }
}
