use crate::connector::client::DataSources;
use crate::layout::{Layout, LayoutId, SharedChartResources};
use crate::screen::dashboard::{self, Dashboard};
use crate::style::icon_text;
use crate::widget::column_drag::DragEvent;
use crate::widget::{manager_icon_button, manager_list, manager_row};
use crate::{style, tooltip};
use data::chart::kline::indicators::manifest;
use data::layout::MAX_NAME_LENGTH;
use data::layout::presets::{self, Library as PresetLibrary};

use iced::widget::{
    button, center, column, container, row, scrollable, space, text, text_input,
    tooltip::Position as TooltipPosition,
};
use iced::{Element, padding, window};
use std::vec;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq)]
pub enum Editing {
    ConfirmingDelete(Uuid),
    Renaming(Uuid, String),
    Preview,
    None,
}

#[derive(Debug, Clone)]
pub enum Message {
    SelectActive(Uuid),
    SetLayoutName(Uuid, String),
    Renaming(String),
    AddLayout,
    RemoveLayout(Uuid),
    ToggleEditMode(Editing),
    CloneLayout(Uuid),
    Reorder(DragEvent),
    ApplyTemplate(dashboard::template::Template),
}

pub enum Action {
    Select(Uuid),
    Clone(Uuid),
    ApplyTemplate(dashboard::template::Template),
}

pub struct LayoutManager {
    pub layouts: Vec<Layout>,
    chart_resources: SharedChartResources,
    active_layout_id: Option<Uuid>,
    pub edit_mode: Editing,
}

impl LayoutManager {
    fn default_layout() -> (LayoutId, Layout) {
        let id = LayoutId {
            unique: Uuid::new_v4(),
            name: "Layout 1".into(),
        };
        let layout = Layout {
            id: id.clone(),
            dashboard: Dashboard::default(),
        };

        (id, layout)
    }

    pub fn new() -> Self {
        let (default_layout, layout) = Self::default_layout();

        Self {
            layouts: vec![layout],
            chart_resources: SharedChartResources::default(),
            active_layout_id: Some(default_layout.unique),
            edit_mode: Editing::None,
        }
    }

    pub fn from_config(
        layouts: Vec<Layout>,
        active_layout: Option<LayoutId>,
        chart_presets: Vec<data::chart::kline::ChartPreset>,
    ) -> Self {
        let mut manager = Self {
            layouts,
            chart_resources: SharedChartResources::from_config(chart_presets),
            active_layout_id: active_layout.map(|l| l.unique),
            edit_mode: Editing::None,
        };
        manager.ensure_layout();
        manager
    }

    pub fn chart_resources(&self) -> &SharedChartResources {
        &self.chart_resources
    }

    pub fn presets(&self) -> &PresetLibrary {
        self.chart_resources.presets()
    }

    pub fn ensure_layout(&mut self) {
        if !self.layouts.is_empty() {
            return;
        }

        let (default_layout, layout) = Self::default_layout();
        self.layouts.push(layout);
        self.active_layout_id = Some(default_layout.unique);
        self.edit_mode = Editing::None;
    }

    pub fn get(&self, unique: Uuid) -> Option<&Layout> {
        self.layouts
            .iter()
            .find(|layout| layout.id.unique == unique)
    }

    pub fn get_mut(&mut self, unique: Uuid) -> Option<&mut Layout> {
        self.layouts
            .iter_mut()
            .find(|layout| layout.id.unique == unique)
    }

    pub fn active_layout_id(&self) -> Option<&LayoutId> {
        self.get(self.active_layout_id?).map(|layout| &layout.id)
    }

    pub fn insert_layout(&mut self, id: LayoutId, dashboard: Dashboard) {
        self.layouts.push(Layout { id, dashboard });
    }

    pub fn generate_unique_layout_name(&self) -> String {
        let mut counter = 1;
        loop {
            let candidate = format!("Layout {counter}");
            if !self
                .layouts
                .iter()
                .any(|layout| layout.id.name == candidate)
            {
                return candidate;
            }
            counter += 1;
        }
    }

    pub fn ensure_unique_name(&self, proposed: &str, current_id: Uuid) -> String {
        data::util::unique_name(
            proposed,
            self.layouts
                .iter()
                .filter(|layout| layout.id.unique != current_id)
                .map(|layout| layout.id.name.as_str()),
            MAX_NAME_LENGTH,
        )
    }

    pub fn mut_dashboard(&mut self, id: Uuid) -> Option<&mut Dashboard> {
        self.get_mut(id).map(|e| &mut e.dashboard)
    }

    pub fn update_dashboard(
        &mut self,
        message: dashboard::Message,
        main_window: &crate::window::Window,
        layout_id: &Uuid,
        data_sources: &DataSources,
    ) -> Option<(iced::Task<dashboard::Message>, Option<dashboard::Event>)> {
        let layout_index = self
            .layouts
            .iter()
            .position(|layout| layout.id.unique == *layout_id)?;
        let dashboard = &mut self.layouts[layout_index].dashboard;

        Some(dashboard.update(message, main_window, data_sources, &self.chart_resources))
    }

    pub fn update_chart_resources(
        &mut self,
        message: manifest::Message,
        catalog_http: &reqwest::Client,
    ) -> iced::Task<manifest::Message> {
        self.chart_resources.update(message, catalog_http)
    }

    pub fn apply_preset_command(
        &mut self,
        main_window: window::Id,
        layout_id: Uuid,
        source_window: window::Id,
        source_pane: iced::widget::pane_grid::Pane,
        command: presets::Command,
    ) {
        let response = self.chart_resources.update_presets(command);

        for layout in &mut self.layouts {
            layout
                .dashboard
                .reconcile_selected_presets(main_window, self.chart_resources.presets());
        }

        if let Some(layout) = self
            .layouts
            .iter_mut()
            .find(|layout| layout.id.unique == layout_id)
        {
            layout.dashboard.preset_command_completed(
                main_window,
                source_window,
                source_pane,
                response,
            );
        }
    }

    pub fn park_inactive_layouts(&mut self, active_layout_id: Uuid, main_window: window::Id) {
        self.layouts
            .iter_mut()
            .filter(|layout| layout.id.unique != active_layout_id)
            .for_each(|layout| layout.dashboard.park_for_inactive_layout(main_window));
    }

    pub fn set_active_layout(&mut self, layout_id: Uuid) -> Result<&mut Layout, String> {
        self.active_layout_id = Some(layout_id);

        self.get_mut(layout_id)
            .ok_or_else(|| "Layout not found".into())
    }

    pub fn update(&mut self, message: Message) -> Option<Action> {
        match message {
            Message::SelectActive(id) => {
                self.active_layout_id = Some(id);
                return Some(Action::Select(id));
            }
            Message::ToggleEditMode(new_mode) => match (&new_mode, &self.edit_mode) {
                (Editing::Preview, Editing::Preview) => {
                    self.edit_mode = Editing::None;
                }
                (Editing::Renaming(id, _), Editing::Renaming(renaming_id, _))
                    if id == renaming_id =>
                {
                    self.edit_mode = Editing::None;
                }
                _ => {
                    self.edit_mode = new_mode;
                }
            },
            Message::AddLayout => {
                let new_layout = LayoutId {
                    unique: Uuid::new_v4(),
                    name: self.generate_unique_layout_name(),
                };

                self.insert_layout(new_layout.clone(), Dashboard::default());

                return Some(Action::Select(new_layout.unique));
            }
            Message::RemoveLayout(id) => {
                if Some(id) == self.active_layout_id {
                    return None;
                }
                self.layouts.retain(|layout| layout.id.unique != id);
                self.edit_mode = Editing::Preview;
            }
            Message::SetLayoutName(id, new_name) => {
                let unique_name = self.ensure_unique_name(&new_name, id);

                if let Some(layout) = self.get_mut(id) {
                    layout.id.name = unique_name;
                }

                self.edit_mode = Editing::Preview;
            }
            Message::Renaming(name) => {
                self.edit_mode = match self.edit_mode {
                    Editing::Renaming(id, _) => {
                        let truncated = name.chars().take(MAX_NAME_LENGTH).collect();
                        Editing::Renaming(id, truncated)
                    }
                    _ => Editing::None,
                };
            }
            Message::CloneLayout(id) => {
                return Some(Action::Clone(id));
            }
            Message::Reorder(DragEvent::Dropped {
                index,
                target_index,
            }) => {
                let _ = data::util::reorder_vec(&mut self.layouts, index, target_index);
            }
            Message::Reorder(_) => {}
            Message::ApplyTemplate(template) => return Some(Action::ApplyTemplate(template)),
        }

        None
    }

    pub fn view(&self) -> Element<'_, Message> {
        let mut content = column![].spacing(8);

        content = content.push(
            text("Split the window")
                .size(13)
                .style(style::text_color::title),
        );
        content = content.push(template_grid());
        content = content.push(
            container(space::horizontal())
                .height(1)
                .width(iced::Length::Fill)
                .style(style::top_bar_divider),
        );
        content = content.push(
            text("Saved layouts")
                .size(13)
                .style(style::text_color::title),
        );

        let is_edit_mode = self.edit_mode != Editing::None;

        let edit_btn = if is_edit_mode {
            button(icon_text(style::Icon::Return, 12))
                .on_press(Message::ToggleEditMode(Editing::Preview))
        } else {
            button(text("Edit")).on_press(Message::ToggleEditMode(Editing::Preview))
        };

        content = content.push(row![
            space::horizontal(),
            if is_edit_mode {
                row![edit_btn]
            } else {
                row![
                    tooltip(
                        button("i").style(style::button::info),
                        Some("Layouts won't be saved if app exits abruptly"),
                        TooltipPosition::Top,
                    ),
                    edit_btn,
                ]
                .spacing(4)
            }
        ]);

        let mut layout_widgets: Vec<Element<'_, Message>> = vec![];

        for layout in &self.layouts {
            let layout_id = &layout.id;

            let mut layout_row = row![];

            let is_active = self.active_layout_id == Some(layout_id.unique);
            match &self.edit_mode {
                Editing::ConfirmingDelete(delete_id) => {
                    if *delete_id == layout_id.unique {
                        let (confirm_btn, cancel_btn) = create_confirm_delete_buttons(layout_id);

                        layout_row = layout_row
                            .push(center(
                                text(format!("Delete {}?", layout.id.name))
                                    .size(crate::style::text_size::BODY),
                            ))
                            .push(confirm_btn)
                            .push(cancel_btn);
                    } else {
                        layout_row = layout_row.push(create_layout_button(layout_id, None));
                    }
                }
                Editing::Renaming(renaming_id, name) => {
                    if *renaming_id == layout_id.unique {
                        let input_box = text_input("New layout name", name)
                            .on_input(|new_name| Message::Renaming(new_name.clone()))
                            .on_submit(Message::SetLayoutName(*renaming_id, name.clone()));

                        let (_, cancel_btn) = create_confirm_delete_buttons(layout_id);

                        layout_row = layout_row
                            .push(center(input_box).padding(padding::left(4)))
                            .push(cancel_btn);
                    } else {
                        layout_row = layout_row.push(create_layout_button(layout_id, None));
                    }
                }
                Editing::Preview => {
                    layout_row = layout_row
                        .push(create_layout_button(layout_id, None))
                        .push(create_clone_button(layout_id))
                        .push(create_rename_button(layout_id));

                    if !is_active {
                        layout_row = layout_row.push(create_delete_button(layout_id));
                    }
                }
                Editing::None => {
                    layout_row = layout_row.push(create_layout_button(
                        layout_id,
                        if is_active {
                            None
                        } else {
                            Some(Message::SelectActive(layout_id.unique))
                        },
                    ));
                }
            }

            if is_active && !is_edit_mode {
                layout_row = layout_row.push(
                    container(icon_text(style::Icon::Checkmark, 12)).padding(padding::right(16)),
                );
            }

            layout_widgets.push(manager_row(layout_row, is_active, is_edit_mode));
        }

        content = content.push(manager_list(
            layout_widgets,
            is_edit_mode.then_some(Message::Reorder),
        ));

        if self.edit_mode != Editing::None {
            content = content.push(
                button(text("Add layout"))
                    .style(move |t, s| style::button::transparent(t, s, true))
                    .width(iced::Length::Fill)
                    .on_press(Message::AddLayout),
            );
        };

        scrollable::Scrollable::with_direction(
            content,
            scrollable::Direction::Vertical(
                scrollable::Scrollbar::new().width(8).scroller_width(6),
            ),
        )
        .into()
    }
}

fn create_delete_button<'a>(layout: &LayoutId) -> Element<'a, Message> {
    manager_icon_button(
        style::Icon::TrashBin,
        Some(Message::ToggleEditMode(Editing::ConfirmingDelete(
            layout.unique,
        ))),
    )
    .into()
}

fn create_rename_button<'a>(layout: &LayoutId) -> button::Button<'a, Message> {
    manager_icon_button(
        style::Icon::Edit,
        Some(Message::ToggleEditMode(Editing::Renaming(
            layout.unique,
            layout.name.clone(),
        ))),
    )
}

fn create_clone_button<'a>(layout: &LayoutId) -> Element<'a, Message> {
    tooltip(
        manager_icon_button(
            style::Icon::Clone,
            Some(Message::CloneLayout(layout.unique)),
        ),
        Some("Duplicate layout"),
        TooltipPosition::Top,
    )
}

fn create_confirm_delete_buttons<'a>(
    layout: &LayoutId,
) -> (button::Button<'a, Message>, button::Button<'a, Message>) {
    let confirm = manager_icon_button(
        style::Icon::Checkmark,
        Some(Message::RemoveLayout(layout.unique)),
    )
    .style(|theme, status| style::button::confirm(theme, status, true));

    let cancel = manager_icon_button(
        style::Icon::Close,
        Some(Message::ToggleEditMode(Editing::Preview)),
    )
    .style(|theme, status| style::button::cancel(theme, status, true));

    (confirm, cancel)
}

fn create_layout_button<'a>(
    layout: &'a LayoutId,
    on_press: Option<Message>,
) -> Element<'a, Message> {
    button(
        text(&layout.name)
            .align_y(iced::Alignment::Center)
            .wrapping(iced::widget::text::Wrapping::None),
    )
    .width(iced::Length::Fill)
    .clip(true)
    .style(style::button::manager_entry)
    .on_press_maybe(on_press)
    .into()
}

/// TradingView-style picker: a thumbnail per template, applied to the active layout on click.
fn template_grid<'a>() -> Element<'a, Message> {
    use dashboard::template::Template;

    let tile = |template: Template| -> Element<'a, Message> {
        button(
            column![
                iced::widget::canvas(TemplateThumb(template))
                    .width(86)
                    .height(54),
                text(template.label()).size(12),
                text(template.hint())
                    .size(10)
                    .style(style::text_color::muted),
            ]
            .spacing(4)
            .width(92),
        )
        .padding(6)
        .style(|theme, status| style::button::top_bar(theme, status, false))
        .on_press(Message::ApplyTemplate(template))
        .into()
    };

    let tiles: Vec<Element<'a, Message>> = Template::ALL.into_iter().map(tile).collect();
    let mut rows = column![].spacing(6);
    let mut iter = tiles.into_iter();
    loop {
        let mut r = row![].spacing(6);
        let mut any = false;
        for _ in 0..2 {
            if let Some(t) = iter.next() {
                r = r.push(t);
                any = true;
            }
        }
        if !any {
            break;
        }
        rows = rows.push(r);
    }
    rows.into()
}

struct TemplateThumb(dashboard::template::Template);

impl<M> iced::widget::canvas::Program<M> for TemplateThumb {
    type State = ();

    fn draw(
        &self,
        _state: &(),
        renderer: &iced::Renderer,
        theme: &iced::Theme,
        bounds: iced::Rectangle,
        _cursor: iced::mouse::Cursor,
    ) -> Vec<iced::widget::canvas::Geometry> {
        use dashboard::template::View;
        use iced::widget::canvas::{Frame, Path, Stroke};
        use iced::{Point, Size};

        let palette = theme.extended_palette();
        let mut frame = Frame::new(renderer, bounds.size());
        let gap = 2.0;
        for (x, y, w, h, view) in self.0.cells(exchange::Timeframe::M5) {
            let rect_pos = Point::new(x * bounds.width + gap / 2.0, y * bounds.height + gap / 2.0);
            let size = Size::new(w * bounds.width - gap, h * bounds.height - gap);
            let fill = match view {
                View::Heatmap => iced::Color::from_rgb8(0x1d, 0x4e, 0x89),
                View::Dom | View::Trades => palette.background.strong.color,
                View::Footprint(_) => iced::Color::from_rgb8(0x3a, 0x1d, 0x24),
                View::Chart(_) => palette.background.weak.color,
            };
            let path = Path::rounded_rectangle(rect_pos, size, 2.0.into());
            frame.fill(&path, fill);
            frame.stroke(
                &path,
                Stroke::default()
                    .with_color(palette.background.strongest.color)
                    .with_width(1.0),
            );
            if matches!(view, View::Chart(_) | View::Footprint(_)) {
                // a tiny price line so a chart reads as a chart
                let line = Path::new(|b| {
                    let n = 6;
                    for i in 0..=n {
                        let fx = rect_pos.x + 3.0 + (size.width - 6.0) * i as f32 / n as f32;
                        let wave = if i % 2 == 0 { 0.35 } else { 0.6 };
                        let fy = rect_pos.y + size.height * (wave - 0.1 * i as f32 / n as f32);
                        if i == 0 {
                            b.move_to(Point::new(fx, fy))
                        } else {
                            b.line_to(Point::new(fx, fy))
                        }
                    }
                });
                frame.stroke(
                    &line,
                    Stroke::default()
                        .with_color(palette.primary.base.color)
                        .with_width(1.2),
                );
            }
        }
        vec![frame.into_geometry()]
    }
}
