//! The tools of one drawing group, listed by name beside the sidebar (over the chart).

use super::{DrawingMessage, DrawingTools, SidebarPage, favorites};
use crate::style;
use crate::widget::chart::kline::tool_key;
use crate::widget::tool_icon::{self, ToolIcon};
use data::chart::kline::drawing::ToolGroup;

use iced::widget::{button, column, container, mouse_area, opaque, row, scrollable, space, text};
use iced::{Alignment, Element, Length};

const WIDTH: f32 = 340.0;
const ROW: f32 = 30.0;
const HEAD: f32 = 28.0;
/// A group's button in the sidebar, with the space under it.
const BUTTON: f32 = 33.0;

/// Where the list starts: beside its group's button, moved up when it would leave the pane.
fn top_of(slot: usize, height: f32, pane: f32) -> f32 {
    (slot as f32 * BUTTON + 4.0).min(pane - height - 4.0).max(0.0)
}

/// A tool's label without what is in its brackets, and that part unless it is the key (shown at
/// the right of the row) or too long for a row.
fn name_and_hint(label: &'static str) -> (&'static str, &'static str) {
    let Some((name, rest)) = label.split_once(" (") else {
        return (label, "");
    };
    let hint = rest.trim_end_matches(')');
    if hint.starts_with("Alt+") || name.len() + hint.len() > 38 {
        (name, "")
    } else {
        (name, hint)
    }
}

impl DrawingTools {
    /// The open group's list; a click anywhere beside it closes it.
    pub(in super::super) fn group_list_view<'a, Message>(
        &'a self,
        on_message: fn(DrawingMessage) -> Message,
    ) -> Option<Element<'a, Message>>
    where
        Message: Clone + 'a,
    {
        let group = self
            .open_group
            .filter(|_| self.sidebar_page == SidebarPage::Tools)?;
        let slot = ToolGroup::ALL.iter().position(|g| *g == group)?;
        let height = HEAD + group.tools().len() as f32 * ROW + 10.0;
        Some(
            iced::widget::responsive(move |size| {
                let top = top_of(slot, height, size.height);
                let list = container(self.rows(group, on_message))
                    .width(WIDTH)
                    .max_height((size.height - top).max(0.0))
                    .padding(4)
                    .style(style::chart_toolbar);
                iced::widget::stack![
                    opaque(
                        mouse_area(space().width(Length::Fill).height(Length::Fill))
                            .on_press(on_message(DrawingMessage::CloseGroup))
                            .on_right_press(on_message(DrawingMessage::CloseGroup)),
                    ),
                    column![space().height(top), row![space().width(4), opaque(list)]],
                ]
                .into()
            })
            .into(),
        )
    }

    fn rows<'a, Message>(
        &self,
        group: ToolGroup,
        on_message: fn(DrawingMessage) -> Message,
    ) -> Element<'a, Message>
    where
        Message: Clone + 'a,
    {
        let starred = favorites::all();
        let mut rows = iced::widget::Column::new();
        for tool in group.tools().iter().copied() {
            let selected = self.active_tool == tool;
            let is_starred = starred.contains(&tool);
            let (name, how) = name_and_hint(tool.label());
            let pick = button(
                row![
                    tool_icon::view(ToolIcon::of(tool), selected, 20.0),
                    text(name)
                        .size(13)
                        .wrapping(iced::widget::text::Wrapping::None),
                    container(
                        text(how)
                            .size(11)
                            .style(style::text_color::muted)
                            .wrapping(iced::widget::text::Wrapping::None),
                    )
                    .width(Length::Fill)
                    .clip(true),
                    text(tool_key(tool).map_or_else(String::new, |key| format!("Alt+{key}")))
                        .size(11)
                        .style(style::text_color::muted),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            )
            .width(Length::Fill)
            .height(ROW)
            .padding([4, 8])
            .style(move |theme, status| style::button::transparent(theme, status, selected))
            .on_press(on_message(DrawingMessage::SelectTool(tool)));
            let star = button(
                container(style::icon_text(
                    if is_starred {
                        style::Icon::StarFilled
                    } else {
                        style::Icon::Star
                    },
                    14,
                ))
                .center(Length::Fill),
            )
            .width(34)
            .height(ROW)
            .padding(0)
            .style(move |theme, status| {
                let mut look = style::button::transparent(theme, status, false);
                if is_starred {
                    look.text_color = super::STAR;
                }
                look
            })
            .on_press(on_message(DrawingMessage::ToggleFavorite(tool)));
            rows = rows.push(row![pick, star].align_y(Alignment::Center));
        }
        let head = container(
            row![
                text(group.label())
                    .size(12)
                    .style(style::text_color::muted),
                space::horizontal(),
                text("Star = favorite")
                    .size(11)
                    .style(style::text_color::muted),
            ]
            .align_y(Alignment::Center),
        )
        .center_y(HEAD)
        .padding([0, 8]);
        column![head, scrollable(rows)].into()
    }
}

#[cfg(test)]
mod tests {
    use super::{name_and_hint, top_of};

    #[test]
    fn the_key_is_not_written_twice() {
        assert_eq!(name_and_hint("Trend line (Alt+T)"), ("Trend line", ""));
        assert_eq!(name_and_hint("Pitchfork (3 clicks)"), ("Pitchfork", "3 clicks"));
        assert_eq!(name_and_hint("Ray"), ("Ray", ""));
    }

    #[test]
    fn the_list_stays_inside_the_pane() {
        assert_eq!(top_of(1, 300.0, 1000.0), 37.0);
        // no room under the button: moved up; a pane shorter than the list: from its top
        assert_eq!(top_of(11, 300.0, 500.0), 196.0);
        assert_eq!(top_of(5, 300.0, 200.0), 0.0);
    }
}
