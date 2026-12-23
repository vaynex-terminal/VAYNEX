use crate::screen::dashboard::pane::content::kline::{Message, SettingsMessage};
use crate::tooltip;
use crate::widget::inspector::{InspectorContent, InspectorSection};
use data::chart::kline::{ChartReadability, LegendVisibility, PriceChartType, TextReadability};
use iced::{
    Length,
    widget::{
        button, checkbox, column, container, pick_list, text, tooltip::Position as TooltipPosition,
    },
};

pub fn kline_cfg_view(
    trade_data_enabled: bool,
    legend_visibility: LegendVisibility,
    trade_data_lock_reason: Option<&'static str>,
    chart_type: PriceChartType,
    readability: ChartReadability,
) -> InspectorContent<'static, Message> {
    let trade_data_enabled_checkbox = {
        let cb = checkbox(trade_data_enabled)
            .label("Trade data")
            .on_toggle_maybe(trade_data_lock_reason.is_none().then_some(|enabled| {
                Message::Settings(SettingsMessage::TradeDataEnabledChanged(enabled))
            }));

        tooltip(
            cb,
            Some(
                trade_data_lock_reason
                    .unwrap_or("Allow plots that need trade data to subscribe and fetch it"),
            ),
            TooltipPosition::Left,
        )
    };
    let mut trade_data_setting = column![trade_data_enabled_checkbox].spacing(4);
    if trade_data_enabled {
        trade_data_setting = trade_data_setting
            .push(
                text("Live trade data is enabled.\n\nHistorical trade data depends on your network settings.")
                    .size(crate::style::text_size::SMALL),
            )
            .push(button("Open Network settings").on_press(Message::OpenNetworkSettings));
    }

    let legend_picklist = tooltip(
        pick_list(
            LegendVisibility::ALL,
            Some(legend_visibility),
            |visibility| Message::Settings(SettingsMessage::LegendVisibilityChanged(visibility)),
        )
        .width(Length::Fill),
        None,
        TooltipPosition::Left,
    );

    InspectorContent::new(vec![
        InspectorSection::new(
            crate::screen::dashboard::pane::content::kline::settings_tabs(
                crate::screen::dashboard::pane::content::kline::SettingsTab::Chart,
                chart_type,
            ),
            iced::widget::Space::new(),
        ),
        InspectorSection::titled(
            "Data",
            container(trade_data_setting)
                .width(Length::Fill)
                .padding(8)
                .style(crate::style::inspector_control),
        )
        .with_modal_container(),
        InspectorSection::titled("Legend visibility", legend_picklist).with_modal_container(),
        InspectorSection::titled(
            "Text size and contrast",
            column![
                reading_control(
                    "Footprint numbers",
                    readability.footprint,
                    move |footprint| {
                        ChartReadability {
                            footprint,
                            ..readability
                        }
                    }
                ),
                reading_control("Price axis and badges", readability.price, move |price| {
                    ChartReadability {
                        price,
                        ..readability
                    }
                }),
                reading_control("Time axis", readability.time, move |time| {
                    ChartReadability {
                        time,
                        ..readability
                    }
                }),
                button("Reset text settings")
                    .on_press(Message::ReadabilityChanged(ChartReadability::default())),
            ]
            .spacing(10),
        )
        .with_modal_container(),
        InspectorSection::titled(
            "Indicators",
            column![
                text(format!(
                    "Opacity {}% (against the candles)",
                    crate::widget::chart::kline::sync::indicator_opacity()
                ))
                .size(crate::style::text_size::SMALL),
                iced::widget::slider(
                    20.0..=100.0,
                    f32::from(crate::widget::chart::kline::sync::indicator_opacity()),
                    |v| Message::IndicatorOpacity(v.round() as u8),
                )
                .step(5.0),
            ]
            .spacing(6),
        )
        .with_modal_container(),
        InspectorSection::titled(
            "Chart",
            column![
                checkbox(crate::widget::chart::kline::sync::grid_visible())
                    .label("Grid lines")
                    .on_toggle(Message::GridVisible),
                checkbox(crate::widget::chart::kline::sync::events_visible())
                    .label("Economic events on the chart")
                    .on_toggle(Message::EventsVisible),
                checkbox(crate::widget::chart::kline::sync::short_labels())
                    .label("Short names on the candles (Bullish Engulfing -> BE)")
                    .on_toggle(Message::ShortLabels),
                text("For every chart.").size(crate::style::text_size::SMALL),
            ]
            .spacing(6),
        )
        .with_modal_container(),
    ])
}

fn reading_control(
    name: &'static str,
    current: TextReadability,
    update: impl Fn(TextReadability) -> ChartReadability + Copy + 'static,
) -> iced::Element<'static, Message> {
    column![
        text(format!(
            "{name} · {}%",
            current
                .percent
                .clamp(TextReadability::MIN, TextReadability::MAX)
        ))
        .size(crate::style::text_size::SMALL),
        iced::widget::slider(
            f32::from(TextReadability::MIN)..=f32::from(TextReadability::MAX),
            f32::from(
                current
                    .percent
                    .clamp(TextReadability::MIN, TextReadability::MAX)
            ),
            move |percent| Message::ReadabilityChanged(update(TextReadability {
                percent: percent.round() as u8,
                ..current
            })),
        )
        .step(5.0),
        checkbox(current.high_contrast)
            .label("High contrast")
            .on_toggle(move |high_contrast| {
                Message::ReadabilityChanged(update(TextReadability {
                    high_contrast,
                    ..current
                }))
            }),
    ]
    .spacing(4)
    .into()
}

pub mod presets {
    use crate::{
        screen::dashboard::pane::KlineChart,
        style::{self, Icon, icon_text},
        widget::{column_drag::DragEvent, manager_icon_button, manager_list, manager_row},
    };
    use data::layout::MAX_NAME_LENGTH;
    use data::layout::presets::{
        Command, ImportedTemplate, Library, TEMPLATE_EXTENSION, parse_template, template_file_name,
        template_json, templates_dir,
    };
    use iced::{
        Element, Length,
        widget::{button, center, column, container, row, space, text, text_input},
    };
    use std::path::PathBuf;
    use uuid::Uuid;

    const SHARE_TIP: &str = "Templates are files you can share: Export… saves the selected \
        template (indicators, their settings, candle colours) as a .vaynex-template file; send it \
        to another PC and use Import… there to add it to the list.";

    /// A file dialog to run off the UI thread.
    #[derive(Debug, Clone)]
    pub enum FileRequest {
        Export { file_name: String, json: String },
        Import,
    }

    #[derive(Debug, Clone)]
    pub enum FileOutcome {
        Exported(String),
        Imported(Box<ImportedTemplate>),
        Cancelled,
    }

    /// Runs the Save / Open dialog and the file work. `VAYNEX_TEMPLATE_FILE` (tests) names the
    /// file instead of asking.
    pub async fn run_file_request(request: FileRequest) -> Result<FileOutcome, String> {
        let test_file = std::env::var_os("VAYNEX_TEMPLATE_FILE").map(PathBuf::from);
        let dialog = || {
            let dialog =
                rfd::AsyncFileDialog::new().add_filter("VAYNEX template", &[TEMPLATE_EXTENSION]);
            match templates_dir() {
                Some(dir) => dialog.set_directory(dir),
                None => dialog,
            }
        };
        match request {
            FileRequest::Export { file_name, json } => {
                let path = match test_file {
                    Some(path) => path,
                    None => match dialog()
                        .set_title("Export template")
                        .set_file_name(file_name)
                        .save_file()
                        .await
                    {
                        Some(handle) => handle.path().to_path_buf(),
                        None => return Ok(FileOutcome::Cancelled),
                    },
                };
                let path = if path.extension().is_some_and(|e| e == TEMPLATE_EXTENSION) {
                    path
                } else {
                    let mut name = path.clone().into_os_string();
                    name.push(format!(".{TEMPLATE_EXTENSION}"));
                    PathBuf::from(name)
                };
                std::fs::write(&path, json)
                    .map_err(|e| format!("Could not save {}: {e}", path.display()))?;
                Ok(FileOutcome::Exported(path.display().to_string()))
            }
            FileRequest::Import => {
                let path = match test_file {
                    Some(path) => path,
                    None => match dialog().set_title("Import template").pick_file().await {
                        Some(handle) => handle.path().to_path_buf(),
                        None => return Ok(FileOutcome::Cancelled),
                    },
                };
                let text = std::fs::read_to_string(&path)
                    .map_err(|e| format!("Could not read {}: {e}", path.display()))?;
                let stem = path
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "Imported".into());
                parse_template(&text, &stem).map(|t| FileOutcome::Imported(Box::new(t)))
            }
        }
    }

    #[derive(Debug, Clone)]
    pub enum Message {
        ToggleEdit,
        Apply(Uuid),
        Save,
        SaveAs,
        Rename(Uuid),
        Duplicate(Uuid),
        Delete(Uuid),
        ConfirmDelete(Uuid),
        Reorder(DragEvent),
        NameChanged(String),
        SubmitName,
        Cancel,
        Export,
        Import,
        FileDone(Result<FileOutcome, String>),
        /// From the top-bar Templates menu (which asks for names itself): save the chart as a
        /// new template with this name.
        CreateNamed(String),
        RenameTo(Uuid, String),
        ExportTemplate(Uuid),
        /// Apply a built-in template from the Explore gallery (index into `BUILTINS`).
        ApplyBuiltin(usize),
    }

    enum Naming {
        Create,
        Rename(Uuid),
    }

    #[derive(Default)]
    enum Dialog {
        #[default]
        None,
        Naming {
            purpose: Naming,
            name: String,
        },
        Delete(Uuid),
    }

    impl Dialog {
        fn target(&self) -> Option<Uuid> {
            match self {
                Self::Naming {
                    purpose: Naming::Rename(id),
                    ..
                }
                | Self::Delete(id) => Some(*id),
                Self::Naming {
                    purpose: Naming::Create,
                    ..
                }
                | Self::None => None,
            }
        }
    }

    pub struct State {
        managing: bool,
        dialog: Dialog,
        name_input: iced::widget::Id,
    }

    impl Default for State {
        fn default() -> Self {
            Self {
                managing: false,
                dialog: Dialog::None,
                name_input: iced::widget::Id::unique(),
            }
        }
    }

    pub enum Action {
        FocusWidget(iced::widget::Id),
        Command(Command),
        Apply(Uuid),
        ApplyBuiltin(usize),
        File(FileRequest),
        /// A message for the user: Ok = information, Err = error.
        Notice(Result<String, String>),
        /// Add an imported template and tell the user what came in.
        Imported {
            command: Command,
            notice: String,
        },
    }

    impl State {
        pub fn cancel(&mut self) -> bool {
            if !matches!(self.dialog, Dialog::None) {
                self.dialog = Dialog::None;
                true
            } else if self.managing {
                self.managing = false;
                true
            } else {
                false
            }
        }

        fn start_name(&mut self, library: &Library, purpose: Naming) -> Action {
            let name = match &purpose {
                Naming::Rename(id) => library
                    .get(Some(*id))
                    .map(|preset| preset.name.clone())
                    .unwrap_or_default(),
                Naming::Create => library.unique_name("Preset 1", None),
            };
            self.dialog = Dialog::Naming { purpose, name };
            Action::FocusWidget(self.name_input.clone())
        }

        pub fn command_completed(&mut self) {
            self.dialog = Dialog::None;
        }

        pub fn update(
            &mut self,
            message: Message,
            library: &Library,
            chart: &KlineChart,
        ) -> Option<Action> {
            let command = match message {
                Message::ToggleEdit => {
                    self.managing = !self.managing;
                    return None;
                }
                Message::Cancel => {
                    self.dialog = Dialog::None;
                    return None;
                }
                Message::Apply(id) => return Some(Action::Apply(id)),
                Message::ApplyBuiltin(index) => return Some(Action::ApplyBuiltin(index)),
                Message::Save => {
                    let id = chart.selected_preset?;
                    Command::Save {
                        id,
                        settings: Box::new(chart.preset_settings()),
                    }
                }
                Message::SaveAs => {
                    return Some(self.start_name(library, Naming::Create));
                }
                Message::Rename(id) => return Some(self.start_name(library, Naming::Rename(id))),
                Message::NameChanged(value) => {
                    if let Dialog::Naming { name, .. } = &mut self.dialog {
                        *name = value.chars().take(MAX_NAME_LENGTH).collect();
                    }
                    return None;
                }
                Message::SubmitName => {
                    let Dialog::Naming { purpose, name } = &self.dialog else {
                        return None;
                    };
                    if name.trim().is_empty() {
                        return None;
                    }
                    match purpose {
                        Naming::Rename(id) => Command::Rename {
                            id: *id,
                            name: name.clone(),
                        },
                        Naming::Create => Command::Create {
                            name: name.clone(),
                            settings: Box::new(chart.preset_settings()),
                        },
                    }
                }
                Message::CreateNamed(name) => {
                    if name.trim().is_empty() {
                        return None;
                    }
                    Command::Create {
                        name,
                        settings: Box::new(chart.preset_settings()),
                    }
                }
                Message::RenameTo(id, name) => {
                    if name.trim().is_empty() {
                        return None;
                    }
                    Command::Rename { id, name }
                }
                Message::ExportTemplate(id) => {
                    let preset = library.get(Some(id))?;
                    return Some(match template_json(preset) {
                        Ok(json) => Action::File(FileRequest::Export {
                            file_name: template_file_name(&preset.name),
                            json,
                        }),
                        Err(error) => Action::Notice(Err(error)),
                    });
                }
                Message::Duplicate(id) => Command::Duplicate(id),
                Message::Delete(id) => {
                    self.dialog = Dialog::Delete(id);
                    return None;
                }
                Message::ConfirmDelete(id) => Command::Remove(id),
                Message::Reorder(DragEvent::Dropped {
                    index,
                    target_index,
                }) => Command::Reorder {
                    index,
                    target: target_index,
                },
                Message::Reorder(_) => return None,
                Message::Export => {
                    let preset = library.get(chart.selected_preset)?;
                    return Some(match template_json(preset) {
                        Ok(json) => Action::File(FileRequest::Export {
                            file_name: template_file_name(&preset.name),
                            json,
                        }),
                        Err(error) => Action::Notice(Err(error)),
                    });
                }
                Message::Import => return Some(Action::File(FileRequest::Import)),
                Message::FileDone(Ok(FileOutcome::Cancelled)) => return None,
                Message::FileDone(Ok(FileOutcome::Exported(path))) => {
                    return Some(Action::Notice(Ok(format!("Template exported to {path}"))));
                }
                Message::FileDone(Ok(FileOutcome::Imported(template))) => {
                    let template = *template;
                    let name = library.unique_name(&template.name, None);
                    let mut notice =
                        format!("Imported template \"{name}\". Click it in Templates to apply.");
                    if !template.missing_indicators.is_empty() {
                        notice.push_str(&format!(
                            " Not installed on this PC (skipped on the chart): {}.",
                            template.missing_indicators.join(", ")
                        ));
                    }
                    if !template.skipped.is_empty() || template.newer {
                        notice.push_str(" Some settings from a different VAYNEX version were left at their defaults.");
                    }
                    return Some(Action::Imported {
                        command: Command::Import {
                            name,
                            settings: Box::new(template.settings),
                        },
                        notice,
                    });
                }
                Message::FileDone(Err(error)) => return Some(Action::Notice(Err(error))),
            };
            Some(Action::Command(command))
        }

        fn dialog_view(&self) -> Option<iced::widget::Row<'_, Message>> {
            let cancel_button = || {
                manager_icon_button(Icon::Close, Some(Message::Cancel))
                    .style(|theme, status| style::button::cancel(theme, status, true))
            };

            match &self.dialog {
                Dialog::Naming { name, .. } => Some(row![
                    center(
                        text_input("Preset name", name)
                            .id(self.name_input.clone())
                            .on_input(Message::NameChanged)
                            .on_submit(Message::SubmitName),
                    )
                    .padding(iced::padding::left(4)),
                    cancel_button(),
                ]),
                Dialog::Delete(id) => Some(row![
                    center(
                        text("Delete this preset?")
                            .size(style::text_size::BODY)
                            .wrapping(iced::widget::text::Wrapping::None),
                    )
                    .clip(true),
                    manager_icon_button(Icon::Checkmark, Some(Message::ConfirmDelete(*id)))
                        .style(|theme, status| style::button::confirm(theme, status, true)),
                    cancel_button(),
                ]),
                Dialog::None => None,
            }
        }

        pub fn view<'a>(
            &'a self,
            library: &'a Library,
            chart: &'a KlineChart,
        ) -> Element<'a, Message> {
            let idle = matches!(self.dialog, Dialog::None);
            let show_actions = idle && self.managing;
            let editing = self.managing && idle;
            let selected = library.get(chart.selected_preset);
            let modified = selected.is_some_and(|preset| chart.preset_modified(&preset.settings));
            let target = self
                .dialog
                .target()
                .filter(|id| library.get(Some(*id)).is_some());
            let mut dialog = self.dialog_view();
            let edit_button: Element<_> = if self.managing {
                crate::tooltip(
                    button(icon_text(Icon::Return, 12))
                        .on_press_maybe(idle.then_some(Message::ToggleEdit)),
                    Some("Finish editing"),
                    iced::widget::tooltip::Position::Top,
                )
            } else {
                button("Edit")
                    .on_press_maybe(idle.then_some(Message::ToggleEdit))
                    .into()
            };
            let content = column![
                row![
                    button("Save").on_press_maybe((idle && modified).then_some(Message::Save)),
                    button("Save as").on_press_maybe(idle.then_some(Message::SaveAs)),
                    space::horizontal(),
                    edit_button,
                ]
                .spacing(4),
                row![
                    crate::tooltip(
                        button("Export…").on_press_maybe(
                            (idle && selected.is_some()).then_some(Message::Export)
                        ),
                        Some(if selected.is_some() {
                            SHARE_TIP
                        } else {
                            "Pick a template first, then export it as a .vaynex-template file to share."
                        }),
                        iced::widget::tooltip::Position::Top,
                    ),
                    crate::tooltip(
                        button("Import…").on_press_maybe(idle.then_some(Message::Import)),
                        Some(SHARE_TIP),
                        iced::widget::tooltip::Position::Top,
                    ),
                ]
                .spacing(4),
            ]
            .spacing(8);

            let mut rows = Vec::new();
            for preset in library.entries() {
                let is_selected = chart.selected_preset == Some(preset.id);
                let name = if is_selected && modified {
                    format!("{}*", preset.name)
                } else {
                    preset.name.clone()
                };
                let label = button(
                    text(name)
                        .size(style::text_size::BODY)
                        .align_y(iced::Alignment::Center)
                        .wrapping(iced::widget::text::Wrapping::None),
                )
                .width(Length::Fill)
                .clip(true)
                .on_press_maybe(
                    (idle && !self.managing && (!is_selected || modified))
                        .then_some(Message::Apply(preset.id)),
                )
                .style(style::button::manager_entry);
                let mut entry = row![label];
                if show_actions {
                    entry = entry
                        .push(crate::tooltip(
                            manager_icon_button(Icon::Clone, Some(Message::Duplicate(preset.id))),
                            Some("Duplicate preset"),
                            iced::widget::tooltip::Position::Top,
                        ))
                        .push(manager_icon_button(
                            Icon::Edit,
                            Some(Message::Rename(preset.id)),
                        ));
                    if !is_selected {
                        entry = entry.push(manager_icon_button(
                            Icon::TrashBin,
                            Some(Message::Delete(preset.id)),
                        ));
                    }
                } else if idle && is_selected && !modified {
                    entry = entry.push(
                        container(icon_text(Icon::Checkmark, 12)).padding(iced::padding::right(16)),
                    );
                }

                if target == Some(preset.id)
                    && let Some(row) = dialog.take()
                {
                    entry = row;
                }
                rows.push(manager_row(entry, is_selected, editing));
            }

            let mut list =
                column![manager_list(rows, editing.then_some(Message::Reorder),)].spacing(4);
            if target.is_none()
                && let Some(row) = dialog.take()
            {
                list = list.push(manager_row(row, false, false));
            }

            content.push(list).into()
        }
    }
}
