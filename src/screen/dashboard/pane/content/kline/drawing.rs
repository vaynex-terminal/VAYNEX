use data::chart::kline::drawing::ShownOn;
use super::history::DrawingHistory;
use super::toolbar::{self, FloatingToolbarEvent, FloatingToolbarState};
use crate::style;
use crate::theme::ThemeAccents;
use crate::widget::chart::kline::drawing::{
    DrawingAnchor, DrawingColor, DrawingDraft, DrawingDragOperation, DrawingDragTarget,
    DrawingEntity, DrawingId, DrawingMeasure, DrawingObject, DrawingSnapshot, DrawingStyle,
    DrawingTool, DrawingX, KlineWidgetDrawingEvent, MAX_DRAWING_STROKE_WIDTH,
    MIN_DRAWING_STROKE_WIDTH, MeasureState,
};
use crate::widget::column_drag::{self, DragEvent};
use crate::widget::{color_swatch_button, tooltip};
use data::chart::kline::DrawingSettings;
use data::chart::kline::composition::{ChartComposition, PanelId};
use data::chart::kline::drawing::{
    FIB_LEVEL_SLOTS, FibOptions, LineStyle, PointsKind, ProfileOptions, ProfileVolume, RowLayout,
    ToolGroup,
};
use data::chart::value::YUnit;
use data::config::theme::{ThemeAccent, ThemeColor, ThemeColorRole, ThemeColorShade};

use iced::widget::{checkbox, pick_list, row, text, tooltip::Position as TooltipPosition};
use iced::{Element, Length};

mod favorites;
mod group_list;
mod styles;

/// A favorite's star.
const STAR: iced::Color = iced::Color::from_rgb8(230, 180, 60);

const SIDEBAR_WIDTH: f32 = 36.0;
/// The favorites bar beside it, open and folded.
const FAVORITES_WIDTH: f32 = 36.0;
const FAVORITES_FOLDED_WIDTH: f32 = 17.0;
const OBJECT_LIST_SIDEBAR_WIDTH: f32 = 240.0;
const DRAWING_SIDEBAR_PADDING: f32 = 4.0;
const DRAWING_STROKE_WIDTH_STEP: f32 = 0.5;
const DRAWING_FILL_ALPHA: f32 = 0.16;
const DRAWING_TOOLBAR_SHADE_WIDTH: f32 = 76.0;
const DRAWING_TOOLBAR_STYLE_TARGET_WIDTH: f32 = 72.0;
const DRAWING_TOOLBAR_WIDTH_CONTROL_WIDTH: f32 = 64.0;
const DRAWING_TOOLBAR_DIVIDER_HEIGHT: f32 = 24.0;

fn ensure_box_fill_color(style: &mut DrawingStyle) {
    if style.fill_color.is_none() {
        style.fill_color = Some(style.stroke_color.scale_alpha(DRAWING_FILL_ALPHA));
    }
}

fn drawing_color_picker<'a, Message, SelectColor>(
    theme_accents: ThemeAccents,
    selected: SharedValue<Option<DrawingColor>>,
    shade: SharedValue<ThemeColorShade>,
    alpha: f32,
    select_color: SelectColor,
    on_sidebar_message: fn(DrawingMessage) -> Message,
) -> Element<'a, Message>
where
    Message: Clone + 'a + 'static,
    SelectColor: Fn(ThemeAccent) -> DrawingMessage + Copy + 'a,
{
    let selected_accent = selected.uniform().flatten().map(|color| color.accent);
    let shade = shade.representative().unwrap_or_default();
    let colors = ThemeAccent::ALL.into_iter().map(|accent| {
        color_swatch_button(
            move |theme: &iced::Theme| {
                let palette = theme.extended_palette();
                crate::widget::resolve_theme_color(
                    ThemeColor::with_accent(ThemeColorRole::Primary, Some(accent), shade),
                    palette,
                    theme_accents.as_array(),
                )
                .scale_alpha(alpha)
            },
            selected_accent == Some(accent),
            on_sidebar_message(select_color(accent)),
        )
    });

    row(colors).spacing(3).into()
}

fn drawing_shade_picker<'a, Message>(
    selected: SharedValue<ThemeColorShade>,
    on_select: impl Fn(ThemeColorShade) -> DrawingMessage + Copy + 'a,
    on_sidebar_message: fn(DrawingMessage) -> Message,
) -> Element<'a, Message>
where
    Message: Clone + 'a + 'static,
{
    let mut picker = pick_list(ThemeColorShade::ALL, selected.uniform(), move |shade| {
        on_sidebar_message(on_select(shade))
    })
    .padding(4)
    .width(Length::Fill);

    if selected.is_mixed() {
        picker = picker.placeholder("Mixed");
    }

    picker.into()
}

fn drawing_width_control<'a, Message>(
    current: SharedValue<f32>,
    on_sidebar_message: fn(DrawingMessage) -> Message,
) -> Element<'a, Message>
where
    Message: Clone + 'a + 'static,
{
    let current_value = current.representative().unwrap_or(MIN_DRAWING_STROKE_WIDTH);
    let is_mixed = current.is_mixed();

    let tooltip = if is_mixed {
        "Width: Mixed".to_string()
    } else {
        format!("Width: {current_value}")
    };
    let slider = iced::widget::slider(
        MIN_DRAWING_STROKE_WIDTH..=MAX_DRAWING_STROKE_WIDTH,
        current_value,
        move |width| on_sidebar_message(DrawingMessage::SetSelectedDrawingStrokeWidth(width)),
    )
    .step(DRAWING_STROKE_WIDTH_STEP)
    .width(Length::Fill);

    iced::widget::tooltip(
        slider,
        iced::widget::container(text(tooltip))
            .style(style::tooltip)
            .padding(8),
        TooltipPosition::Top,
    )
    .into()
}

fn drawing_extend_checkbox<'a, Message>(
    checked: SharedValue<bool>,
    label: &'static str,
    on_toggle: impl Fn(bool) -> DrawingMessage + Copy + 'a,
    on_sidebar_message: fn(DrawingMessage) -> Message,
) -> Element<'a, Message>
where
    Message: Clone + 'a + 'static,
{
    let label = if checked.is_mixed() {
        format!("{label} (Mixed)")
    } else {
        label.to_string()
    };

    checkbox(checked.representative().unwrap_or(false))
        .label(label)
        .spacing(8)
        .on_toggle(move |value| on_sidebar_message(on_toggle(value)))
        .into()
}

fn drawing_stroke_controls<'a, Message>(
    theme_accents: ThemeAccents,
    stroke_color: SharedValue<DrawingColor>,
    stroke_shade: SharedValue<ThemeColorShade>,
    stroke_width: SharedValue<f32>,
    on_sidebar_message: fn(DrawingMessage) -> Message,
) -> Element<'a, Message>
where
    Message: Clone + 'a + 'static,
{
    row![
        iced::widget::container(drawing_color_picker(
            theme_accents,
            stroke_color.map(Some),
            stroke_shade,
            1.0,
            DrawingMessage::SetSelectedDrawingStrokeColor,
            on_sidebar_message,
        ))
        .width(Length::Shrink),
        iced::widget::container(drawing_shade_picker(
            stroke_shade,
            DrawingMessage::SetSelectedDrawingStrokeShade,
            on_sidebar_message,
        ))
        .width(DRAWING_TOOLBAR_SHADE_WIDTH),
        iced::widget::container(drawing_width_control(stroke_width, on_sidebar_message,))
            .width(DRAWING_TOOLBAR_WIDTH_CONTROL_WIDTH),
    ]
    .spacing(8)
    .align_y(iced::Alignment::Center)
    .into()
}

fn drawing_box_style_target<'a, Message>(
    selected: BoxStyleTarget,
    on_sidebar_message: fn(DrawingMessage) -> Message,
) -> Element<'a, Message>
where
    Message: Clone + 'a + 'static,
{
    pick_list(BoxStyleTarget::ALL, Some(selected), move |target| {
        on_sidebar_message(target.selection_message())
    })
    .padding(4)
    .width(DRAWING_TOOLBAR_STYLE_TARGET_WIDTH)
    .into()
}

fn drawing_toolbar_divider<'a, Message>() -> Element<'a, Message>
where
    Message: 'a,
{
    iced::widget::container(iced::widget::rule::vertical(1.0).style(style::split_ruler))
        .height(DRAWING_TOOLBAR_DIVIDER_HEIGHT)
        .into()
}

#[derive(Debug, Clone)]
struct DraggedDrawing {
    id: DrawingId,
    origin_object: DrawingObject,
}

#[derive(Debug, Clone)]
struct DrawingDragState {
    controller_id: DrawingId,
    target: DrawingDragTarget,
    origin_anchor: DrawingAnchor,
    dragged: Vec<DraggedDrawing>,
    /// Ctrl / Cmd press (a copy drag): the selection before it. Released without moving, the
    /// copies go again and the press adds the drawing to the selection or takes it out.
    selection_before_copy: Option<Vec<DrawingId>>,
}

#[derive(Debug, Clone)]
enum DrawingInteraction {
    Idle,
    Drafting(DrawingDraft),
    Dragging(DrawingDragState),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrawingUpdate {
    None,
    StateOnly,
    Visual,
    AtomicEdit,
    GestureStarted { visual_changed: bool },
    GestureUpdated,
    GestureFinished { visual_changed: bool },
}

impl DrawingUpdate {
    pub(super) fn should_bump(self) -> bool {
        matches!(
            self,
            Self::Visual
                | Self::AtomicEdit
                | Self::GestureStarted {
                    visual_changed: true
                }
                | Self::GestureUpdated
                | Self::GestureFinished {
                    visual_changed: true
                }
        )
    }
}

#[derive(Default)]
pub(super) struct DrawingState {
    history: DrawingHistory,
    pub(super) tools: DrawingTools,
    pub(super) floating_toolbar: FloatingToolbarState,
}

#[derive(Debug, Clone)]
pub enum Event {
    Tools(DrawingMessage),
    FloatingToolbar(FloatingToolbarEvent),
}

impl DrawingState {
    pub(super) fn update(&mut self, event: Event, settings: &mut DrawingSettings) -> DrawingUpdate {
        let update = match event {
            // handled by the chart (it owns the indicators)
            Event::Tools(DrawingMessage::ToggleAllIndicators) => return DrawingUpdate::None,
            Event::Tools(
                message @ (DrawingMessage::SetSelectedDrawingStrokeColor(_)
                | DrawingMessage::SetSelectedDrawingStrokeShade(_)
                | DrawingMessage::SetSelectedDrawingFillColor(_)
                | DrawingMessage::SetSelectedDrawingFillShade(_)
                | DrawingMessage::SetSelectedDrawingStrokeWidth(_)
                | DrawingMessage::SetHorizontalLineRay(_)
                | DrawingMessage::SetBoxExtendRight(_)
                | DrawingMessage::DeleteSelectedDrawing
                | DrawingMessage::DeleteDrawing(_)
                | DrawingMessage::DeleteAllDrawings
                | DrawingMessage::CopySelected(_)
                | DrawingMessage::Paste(_)
                | DrawingMessage::DuplicateSelected
                | DrawingMessage::SetLineStyle(_)
                | DrawingMessage::SetExtendLeft(_)
                | DrawingMessage::SetExtendRight(_)
                | DrawingMessage::SetFib(_)
                | DrawingMessage::SetProfile(_)
                | DrawingMessage::FibLevelInput(..)
                | DrawingMessage::ResetFibLevels
                | DrawingMessage::SetText(_)
                | DrawingMessage::SetTextSize(_)
                | DrawingMessage::SetOpacity(_)
                | DrawingMessage::SetShownOn(_)
                | DrawingMessage::ApplyStyle(_)
                | DrawingMessage::ToggleSelectedLock
                | DrawingMessage::ToggleSelectedVisible
                | DrawingMessage::ToggleSelectedAlert
                | DrawingMessage::ToggleDrawingLock(_)
                | DrawingMessage::ToggleDrawingVisible(_)
                | DrawingMessage::ToggleLockAll
                | DrawingMessage::ToggleHideAll),
            ) => {
                let before = self.tools.edit_state();
                let update = self.tools.update(message, settings);
                return self.record_update(update, before);
            }
            Event::Tools(
                message @ (DrawingMessage::SelectTool(_)
                | DrawingMessage::ToggleFavorite(_)
                | DrawingMessage::ToggleFavoritesBar
                | DrawingMessage::SelectFavorite(_)
                | DrawingMessage::MoveFavorite(_)
                | DrawingMessage::CloseGroup
                | DrawingMessage::StyleNameInput(_)
                | DrawingMessage::SaveStyle
                | DrawingMessage::DeleteStyle(_)
                | DrawingMessage::ToggleMagnet
                | DrawingMessage::ShowToolsPage
                | DrawingMessage::ShowObjectListPage
                | DrawingMessage::ClearSelection
                | DrawingMessage::OpenDrawingToolbar(_)
                | DrawingMessage::SelectBoxBorderStyle
                | DrawingMessage::SelectBoxFillStyle
                | DrawingMessage::SelectGroup(_)
                | DrawingMessage::GroupPress(_)
                | DrawingMessage::GroupRelease(_)
                | DrawingMessage::GroupMenu(_)
                | DrawingMessage::ToggleStayInDrawingMode
                | DrawingMessage::ToggleSettings
                | DrawingMessage::OpenSettings),
            ) => self.tools.update(message, settings),
            Event::FloatingToolbar(event) => {
                self.floating_toolbar.update(event);
                DrawingUpdate::None
            }
        };
        self.history.finish_if_idle(&self.tools);
        update
    }

    /// An alert line added / switched / removed, as one undoable edit.
    pub(super) fn alert_edit(
        &mut self,
        change: impl FnOnce(&mut DrawingTools) -> bool,
    ) -> DrawingUpdate {
        let before = self.tools.edit_state();
        let update = if change(&mut self.tools) {
            DrawingUpdate::AtomicEdit
        } else {
            DrawingUpdate::None
        };
        self.record_update(update, before)
    }

    fn record_update(&mut self, update: DrawingUpdate, before: DrawingEditState) -> DrawingUpdate {
        self.history.apply_update(update, before, &self.tools);
        update
    }

    pub(super) fn handle_widget_drawing_event(
        &mut self,
        event: KlineWidgetDrawingEvent,
        settings: &DrawingSettings,
    ) -> DrawingUpdate {
        let update = match event {
            KlineWidgetDrawingEvent::AnchorPressed(_)
            | KlineWidgetDrawingEvent::DragStarted { .. } => {
                let before = self.tools.edit_state();
                let update = self.tools.handle_widget_drawing_event(event, settings);
                return self.record_update(update, before);
            }
            KlineWidgetDrawingEvent::MagnetModifierChanged(_)
            | KlineWidgetDrawingEvent::Selected(_)
            | KlineWidgetDrawingEvent::MarqueeSelected(_)
            | KlineWidgetDrawingEvent::AnchorMoved(_)
            | KlineWidgetDrawingEvent::DragMoved { .. }
            | KlineWidgetDrawingEvent::DragFinished { .. }
            | KlineWidgetDrawingEvent::MeasureClick(_)
            | KlineWidgetDrawingEvent::MeasureMove(_)
            | KlineWidgetDrawingEvent::MeasureCanceled
            | KlineWidgetDrawingEvent::DraftCanceled => {
                self.tools.handle_widget_drawing_event(event, settings)
            }
        };
        self.history.finish_if_idle(&self.tools);
        update
    }

    pub(super) fn handle_escape(&mut self) -> DrawingUpdate {
        let update = self.tools.handle_escape();
        self.history.finish_if_idle(&self.tools);
        update
    }

    pub(super) fn finish_pending_edit(&mut self) {
        self.history.finish_drawing(|| self.tools.edit_state());
    }

    pub(super) fn clear_history(&mut self) {
        self.history.clear();
    }

    pub(super) fn undo(&mut self) -> bool {
        self.finish_pending_edit();
        let Some(entry) = self.history.pop_undo() else {
            return false;
        };
        self.tools.restore_edit_state(entry.before.clone());
        self.history.push_redo(entry);
        true
    }

    pub(super) fn redo(&mut self) -> bool {
        self.finish_pending_edit();
        let Some(entry) = self.history.pop_redo() else {
            return false;
        };
        self.tools.restore_edit_state(entry.after.clone());
        self.history.push_undo(entry);
        true
    }

    pub(super) fn view<'a>(&'a self, theme_accents: ThemeAccents) -> iced::Element<'a, Event> {
        let floating_toolbar = iced::widget::responsive(move |overlay_size| {
            self.tools
                .selected_toolbar_view(theme_accents, Event::Tools)
                .map(|controls| {
                    self.floating_toolbar.content(
                        controls,
                        self.tools.settings_panel_view(theme_accents, Event::Tools),
                        overlay_size,
                        Event::FloatingToolbar,
                    )
                })
                .unwrap_or_else(|| self.empty_floating_toolbar_content())
        });

        let mut overlay = iced::widget::Stack::new()
            .width(Length::Fill)
            .height(Length::Fill)
            .push(floating_toolbar);

        if self.floating_toolbar.is_dragging {
            overlay = overlay.push(iced::widget::responsive(move |overlay_size| {
                toolbar::drag_capture(overlay_size).map(Event::FloatingToolbar)
            }));
        }

        overlay.into()
    }

    pub(super) fn sidebar_view<'a>(
        &'a self,
        composition: &'a ChartComposition,
    ) -> iced::Element<'a, Event> {
        self.tools
            .sidebar_view(composition, Event::Tools)
            .padding(DRAWING_SIDEBAR_PADDING)
            .into()
    }

    pub(super) fn group_list_view(&self) -> Option<iced::Element<'_, Event>> {
        self.tools.group_list_view(Event::Tools)
    }

    fn empty_floating_toolbar_content<'a>(&self) -> iced::Element<'a, Event> {
        iced::widget::container(iced::widget::space::horizontal())
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct DrawingEditState {
    drawings: Vec<DrawingEntity>,
    inactive_drawings: Vec<DrawingEntity>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum SharedValue<T> {
    Unavailable,
    Uniform(T),
    Mixed(T),
}

impl<T: Copy> SharedValue<T> {
    fn representative(self) -> Option<T> {
        match self {
            Self::Unavailable => None,
            Self::Uniform(value) | Self::Mixed(value) => Some(value),
        }
    }

    fn uniform(self) -> Option<T> {
        match self {
            Self::Uniform(value) => Some(value),
            Self::Unavailable | Self::Mixed(_) => None,
        }
    }

    fn is_mixed(self) -> bool {
        matches!(self, Self::Mixed(_))
    }

    fn map<U: Copy>(self, map: impl FnOnce(T) -> U) -> SharedValue<U> {
        match self {
            Self::Unavailable => SharedValue::Unavailable,
            Self::Uniform(value) => SharedValue::Uniform(map(value)),
            Self::Mixed(value) => SharedValue::Mixed(map(value)),
        }
    }
}

fn shared_value<T, Values>(mut values: Values) -> SharedValue<T>
where
    T: Copy + PartialEq,
    Values: Iterator<Item = T>,
{
    let Some(representative) = values.next() else {
        return SharedValue::Unavailable;
    };

    if values.all(|value| value == representative) {
        SharedValue::Uniform(representative)
    } else {
        SharedValue::Mixed(representative)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SelectionCapabilities {
    editable_count: usize,
    editable_box_count: usize,
    editable_horizontal_line_count: usize,
}

impl SelectionCapabilities {
    fn has_editable(self) -> bool {
        self.editable_count > 0
    }

    fn has_boxes(self) -> bool {
        self.editable_box_count > 0
    }

    fn has_horizontal_lines(self) -> bool {
        self.editable_horizontal_line_count > 0
    }
}

#[derive(Debug, Clone)]
struct DrawingSelectionSummary<'a> {
    selected: Vec<&'a DrawingEntity>,
    capabilities: SelectionCapabilities,
    stroke_color: SharedValue<DrawingColor>,
    stroke_shade: SharedValue<ThemeColorShade>,
    stroke_width: SharedValue<f32>,
    fill_color: SharedValue<Option<DrawingColor>>,
    fill_shade: SharedValue<ThemeColorShade>,
    box_extend_right: SharedValue<bool>,
    horizontal_line_ray: SharedValue<bool>,
    line_style: SharedValue<LineStyle>,
    extend_left: SharedValue<bool>,
    extend_right: SharedValue<bool>,
    /// fib settings of the first selected fib retracement / extension
    fib: Option<FibOptions>,
    /// volume profile settings of the first selected fixed range volume profile
    profile: Option<ProfileOptions>,
    /// text of a single selected text drawing
    text: Option<&'a str>,
    text_size: SharedValue<f32>,
    opacity: SharedValue<u8>,
    shown_on: Option<ShownOn>,
    all_locked: bool,
    any_hidden: bool,
    /// Some selected drawing can alert, and whether all of those have the bell on.
    alertable: bool,
    all_alert: bool,
}

/// Drawings that can alert: the price crossing a line, entering a rectangle, leaving a channel.
pub fn alertable(object: &DrawingObject) -> bool {
    matches!(
        object,
        DrawingObject::Trendline { .. }
            | DrawingObject::HorizontalLine { .. }
            | DrawingObject::Box { .. }
            | DrawingObject::Points {
                kind: PointsKind::ParallelChannel,
                ..
            }
    )
}

/// Drawings whose lines can be extended to the left / right edge.
fn extendable(object: &DrawingObject) -> bool {
    match object {
        DrawingObject::Trendline { .. } => true,
        DrawingObject::Levels { kind, .. } => *kind == data::chart::kline::drawing::LevelsKind::Fib,
        DrawingObject::Points { kind, .. } => matches!(
            kind,
            PointsKind::ParallelChannel
                | PointsKind::FibExtension
                | PointsKind::WyckoffAccumulation
                | PointsKind::WyckoffDistribution
        ),
        _ => false,
    }
}

fn has_fib(object: &DrawingObject) -> bool {
    matches!(
        object,
        DrawingObject::Levels {
            kind: data::chart::kline::drawing::LevelsKind::Fib,
            ..
        } | DrawingObject::Points {
            kind: PointsKind::FibExtension,
            ..
        }
    )
}

fn is_volume_profile(object: &DrawingObject) -> bool {
    matches!(
        object,
        DrawingObject::Points {
            kind: PointsKind::VolumeProfile,
            ..
        }
    )
}

/// One volume profile input changed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ProfileChange {
    Layout(RowLayout),
    RowSize(u32),
    Volume(ProfileVolume),
    ValueArea(u8),
    Width(u8),
    RightSide(bool),
    ShowPoc(bool),
    ShowValueArea(bool),
    ExtendLines(bool),
}

impl ProfileChange {
    fn apply(self, p: &mut ProfileOptions) {
        match self {
            Self::Layout(v) => {
                if p.layout != v {
                    p.layout = v;
                    // a sensible size for the new layout (TradingView: 24 rows / 100 ticks)
                    p.row_size = if v == RowLayout::NumberOfRows {
                        24
                    } else {
                        100
                    };
                }
            }
            Self::RowSize(v) => p.row_size = v,
            Self::Volume(v) => p.volume = v,
            Self::ValueArea(v) => p.value_area = v.clamp(1, 100),
            Self::Width(v) => p.width = v.clamp(5, 100),
            Self::RightSide(v) => p.right_side = v,
            Self::ShowPoc(v) => p.show_poc = v,
            Self::ShowValueArea(v) => p.show_value_area = v,
            Self::ExtendLines(v) => p.extend_lines = v,
        }
    }
}

fn has_labels(object: &DrawingObject) -> bool {
    if matches!(
        object,
        DrawingObject::Points {
            kind: PointsKind::VolumeProfile | PointsKind::Tpo,
            ..
        }
    ) {
        return true;
    }
    matches!(object, DrawingObject::Points { kind, .. } if !kind.labels().is_empty() || kind.has_text())
}

impl DrawingSelectionSummary<'_> {
    fn title(&self) -> String {
        if self.selected.len() == 1 {
            self.selected[0].object.title().to_string()
        } else {
            format!("{} drawings", self.selected.len())
        }
    }
}

/// One setting of a fib drawing (TradingView's fib dialog).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FibChange {
    LabelsRight(bool),
    ShowPrices(bool),
    ShowValues(bool),
    Percent(bool),
    Reverse(bool),
    Background(bool),
    LevelOn(usize, bool),
    LevelValue(usize, f64),
}

impl FibChange {
    fn apply(self, fib: &mut FibOptions) {
        match self {
            Self::LabelsRight(v) => fib.labels_right = v,
            Self::ShowPrices(v) => fib.show_prices = v,
            Self::ShowValues(v) => fib.show_values = v,
            Self::Percent(v) => fib.percent = v,
            Self::Reverse(v) => fib.reverse = v,
            Self::Background(v) => fib.background = v,
            Self::LevelOn(i, v) => {
                if let Some(level) = fib.levels.get_mut(i) {
                    level.on = v;
                }
            }
            Self::LevelValue(i, v) => {
                if let Some(level) = fib.levels.get_mut(i)
                    && v.is_finite()
                {
                    level.value = v;
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum DrawingStyleChange {
    StrokeColor(ThemeAccent),
    StrokeShade(ThemeColorShade),
    FillColor(ThemeAccent),
    FillShade(ThemeColorShade),
    StrokeWidth(f32),
    LineStyle(LineStyle),
    ExtendLeft(bool),
    ExtendRight(bool),
    Fib(FibChange),
    /// The levels back to the tool's defaults.
    FibReset,
    TextSize(f32),
    Opacity(u8),
    Profile(ProfileChange),
    ShownOn(ShownOn),
}

/// The toolbar's "Styles" menu.
#[derive(Debug, Clone, PartialEq)]
enum StyleChoice {
    Saved(String),
    SaveThis,
}

impl std::fmt::Display for StyleChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Saved(name) => f.write_str(name),
            Self::SaveThis => f.write_str("+ Save..."),
        }
    }
}

impl DrawingStyleChange {
    fn applies_to(self, object: &DrawingObject) -> bool {
        match self {
            Self::FillColor(_) | Self::FillShade(_) => {
                matches!(object, DrawingObject::Box { .. })
            }
            Self::StrokeColor(_)
            | Self::StrokeShade(_)
            | Self::StrokeWidth(_)
            | Self::LineStyle(_)
            | Self::ShownOn(_)
            | Self::Opacity(_) => true,
            Self::ExtendLeft(_) | Self::ExtendRight(_) => extendable(object),
            Self::Fib(_) | Self::FibReset => has_fib(object),
            Self::TextSize(_) => has_labels(object),
            Self::Profile(_) => is_volume_profile(object),
        }
    }

    /// Fib resets need the drawing's own kind (retracement or extension defaults).
    fn apply_to(self, style: &mut DrawingStyle, object: &DrawingObject) -> bool {
        if let Self::FibReset = self {
            let defaults = if matches!(object, DrawingObject::Points { .. }) {
                FibOptions::extension()
            } else {
                FibOptions::retracement()
            };
            let before = style.fib.levels;
            style.fib.levels = defaults.levels;
            return before != style.fib.levels;
        }
        // a circle's or triangle's tint follows its line
        if matches!(self, Self::StrokeColor(_) | Self::StrokeShade(_))
            && matches!(object, DrawingObject::Points { kind, .. } if kind.is_filled_shape())
        {
            let changed = self.apply(style);
            if let Some(fill) = &mut style.fill_color {
                fill.accent = style.stroke_color.accent;
                fill.shade = style.stroke_color.shade;
            }
            return changed;
        }
        self.apply(style)
    }

    fn apply(self, style: &mut DrawingStyle) -> bool {
        let before = *style;

        match self {
            Self::StrokeColor(color) => {
                style.stroke_color = style.stroke_color.with_accent(color, 1.0);
            }
            Self::StrokeShade(shade) => {
                style.stroke_color.shade = shade;
            }
            Self::FillColor(color) => {
                let shade = style
                    .fill_color
                    .map(|color| color.shade)
                    .unwrap_or_default();
                style.fill_color = Some(DrawingColor::themed(color, shade, DRAWING_FILL_ALPHA));
            }
            Self::FillShade(shade) => {
                if let Some(color) = &mut style.fill_color {
                    color.shade = shade;
                }
            }
            Self::StrokeWidth(width) => {
                style.set_stroke_width(width);
            }
            Self::LineStyle(line_style) => style.line_style = line_style,
            Self::ExtendLeft(v) => style.extend_left = v,
            Self::ExtendRight(v) => style.extend_right = v,
            Self::Fib(change) => change.apply(&mut style.fib),
            Self::FibReset => {}
            Self::TextSize(size) => style.text_size = size.clamp(8.0, 40.0),
            Self::Opacity(percent) => style.opacity = percent.min(100),
            Self::Profile(change) => change.apply(&mut style.profile),
            Self::ShownOn(shown_on) => style.shown_on = shown_on,
        }

        *style != before
    }
}

/// A time frame to pick as the first or last one a drawing shows on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ShownLimit(u64);

impl ShownLimit {
    const FIRST: u64 = 60_000;
    const LAST: u64 = 2_592_000_000;
    const ALL: [Self; 9] = [
        Self(Self::FIRST),
        Self(300_000),
        Self(900_000),
        Self(1_800_000),
        Self(3_600_000),
        Self(14_400_000),
        Self(86_400_000),
        Self(604_800_000),
        Self(Self::LAST),
    ];

    fn of(ms: u64) -> Self {
        Self::ALL
            .into_iter()
            .rev()
            .find(|limit| limit.0 <= ms)
            .unwrap_or(Self::ALL[0])
    }
}

impl std::fmt::Display for ShownLimit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self.0 {
            Self::FIRST => "1m",
            300_000 => "5m",
            900_000 => "15m",
            1_800_000 => "30m",
            3_600_000 => "1h",
            14_400_000 => "4h",
            86_400_000 => "D",
            604_800_000 => "W",
            _ => "M",
        })
    }
}

#[derive(Debug, Clone)]
enum DrawingObjectChange {
    HorizontalLineRay(bool),
    BoxExtendRight(bool),
    Text(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum DrawingMessage {
    /// Pick a sidebar group's tool (the last one used in it), its list closed.
    SelectGroup(ToolGroup),
    /// A group's button pressed / released: a click picks its tool, a press held (as in
    /// Photoshop) opens the list of its tools.
    GroupPress(ToolGroup),
    GroupRelease(ToolGroup),
    /// Right click on a group's button: its list of tools.
    GroupMenu(ToolGroup),
    ToggleStayInDrawingMode,
    ToggleLockAll,
    ToggleHideAll,
    /// Hide every indicator on the chart, or show them all again.
    ToggleAllIndicators,
    ToggleSelectedLock,
    ToggleSelectedVisible,
    /// The bell of the selected lines / rectangles / channels.
    ToggleSelectedAlert,
    ToggleDrawingLock(DrawingId),
    ToggleDrawingVisible(DrawingId),
    /// The selected drawing's settings panel (under its toolbar).
    ToggleSettings,
    /// Right-click "Settings…": the selected drawing's settings panel, opened.
    OpenSettings,
    SetLineStyle(LineStyle),
    SetExtendLeft(bool),
    SetExtendRight(bool),
    SetFib(FibChange),
    /// A fixed range volume profile input.
    SetProfile(ProfileChange),
    /// Typing in a fib level's value box.
    FibLevelInput(usize, String),
    ResetFibLevels,
    SetText(String),
    SetTextSize(f32),
    /// Opacity of the selected drawings, 0..=100 %.
    SetOpacity(u8),
    /// The time frames the selected drawings show on.
    SetShownOn(ShownOn),
    SelectTool(DrawingTool),
    /// Star / unstar a tool (the favorites bar beside the tools, on every chart).
    ToggleFavorite(DrawingTool),
    /// The Nth favorite (Alt + 1..9).
    SelectFavorite(usize),
    /// A favorite dragged to another place in the bar.
    MoveFavorite(DragEvent),
    /// Close the open group's list.
    CloseGroup,
    /// Typing a saved style's name; save the selected drawing's style under it.
    StyleNameInput(String),
    SaveStyle,
    ApplyStyle(String),
    DeleteStyle(String),
    /// Fold the favorites bar to a strip / open it again.
    ToggleFavoritesBar,
    ToggleMagnet,
    ShowToolsPage,
    ShowObjectListPage,
    ClearSelection,
    OpenDrawingToolbar(DrawingId),
    SetSelectedDrawingStrokeColor(ThemeAccent),
    SetSelectedDrawingStrokeShade(ThemeColorShade),
    SetSelectedDrawingFillColor(ThemeAccent),
    SetSelectedDrawingFillShade(ThemeColorShade),
    SetSelectedDrawingStrokeWidth(f32),
    SelectBoxBorderStyle,
    SelectBoxFillStyle,
    SetHorizontalLineRay(bool),
    SetBoxExtendRight(bool),
    DeleteSelectedDrawing,
    DeleteDrawing(DrawingId),
    DeleteAllDrawings,
    /// Ctrl+C: the selected drawings to the app's drawing clipboard (with the chart's price
    /// panel, so they can be pasted into another chart).
    CopySelected(PanelId),
    /// Ctrl+V: the clipboard's drawings into this chart (onto its price panel).
    Paste(PanelId),
    /// Ctrl+D / Clone: copies of the selected drawings, in place, selected.
    DuplicateSelected,
}

/// Drawings copied with Ctrl+C: (the price panel they were on, the drawings).
fn drawing_clipboard() -> &'static std::sync::Mutex<Option<(PanelId, Vec<DrawingEntity>)>> {
    static CLIPBOARD: std::sync::OnceLock<std::sync::Mutex<Option<(PanelId, Vec<DrawingEntity>)>>> =
        std::sync::OnceLock::new();
    CLIPBOARD.get_or_init(Default::default)
}

/// Move every anchor of `object` on panel `from` to panel `to` (pasting into another chart).
fn move_to_panel(object: &mut DrawingObject, from: PanelId, to: PanelId) {
    let fix = |id: &mut PanelId| {
        if *id == from {
            *id = to;
        }
    };
    match object {
        DrawingObject::Trendline { start, end }
        | DrawingObject::Box { start, end, .. }
        | DrawingObject::Levels { start, end, .. } => {
            fix(&mut start.panel_id);
            fix(&mut end.panel_id);
        }
        DrawingObject::HorizontalLine { panel_id, .. } => fix(panel_id),
        DrawingObject::VerticalLine { .. } => {}
        DrawingObject::Points { points, .. } => {
            for point in points {
                fix(&mut point.panel_id);
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SidebarPage {
    Tools,
    ObjectList,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum BoxStyleTarget {
    #[default]
    Border,
    Fill,
}

impl BoxStyleTarget {
    const ALL: &'static [Self] = &[Self::Border, Self::Fill];

    fn selection_message(self) -> DrawingMessage {
        match self {
            Self::Border => DrawingMessage::SelectBoxBorderStyle,
            Self::Fill => DrawingMessage::SelectBoxFillStyle,
        }
    }
}

impl std::fmt::Display for BoxStyleTarget {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Border => formatter.write_str("Border"),
            Self::Fill => formatter.write_str("Fill"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct DrawingTools {
    active_tool: DrawingTool,
    sidebar_page: SidebarPage,
    drawings: Vec<DrawingEntity>,
    inactive_drawings: Vec<DrawingEntity>,
    tick_mode: bool,
    tick_sequence_id: Option<uuid::Uuid>,
    selected_drawings: Vec<DrawingId>,
    interaction: DrawingInteraction,
    next_drawing_id: u64,
    magnet_enabled: bool,
    magnet_modifier_active: bool,
    box_style_target: BoxStyleTarget,
    measure: Option<DrawingMeasure>,
    /// The sidebar group whose tools are listed.
    open_group: Option<ToolGroup>,
    /// A group's button held down since (a long press opens its list), and whether the hold
    /// has opened it already.
    group_press: Option<(ToolGroup, std::time::Instant, bool)>,
    /// The tool each group's button shows (the last one used), by ToolGroup::ALL order.
    group_choice: [DrawingTool; ToolGroup::ALL.len()],
    settings_open: bool,
    /// A fib level value being typed: (slot, text).
    fib_input: Option<(usize, String)>,
    /// The name being typed for a new saved style.
    style_name: String,
    /// Mirror of the chart setting, for the sidebar button.
    stay_in_drawing_mode: bool,
}

/// How long a group's button is held before its list opens (Photoshop opens on a short hold).
const GROUP_HOLD: std::time::Duration = std::time::Duration::from_millis(250);

impl DrawingTools {
    /// Called on the app's clock: a group's button held long enough opens its list while it is
    /// still down. True when the list opened now.
    pub(super) fn poll_group_hold(&mut self) -> bool {
        match self.group_press {
            Some((group, at, false)) if at.elapsed() >= GROUP_HOLD && group.tools().len() > 1 => {
                self.group_press = Some((group, at, true));
                self.open_group = Some(group);
                true
            }
            _ => false,
        }
    }
}

fn default_group_choice() -> [DrawingTool; ToolGroup::ALL.len()] {
    ToolGroup::ALL.map(|group| group.tools()[0])
}

impl Default for DrawingTools {
    fn default() -> Self {
        Self {
            active_tool: DrawingTool::Cursor,
            sidebar_page: SidebarPage::Tools,
            drawings: Vec::new(),
            inactive_drawings: Vec::new(),
            tick_mode: false,
            tick_sequence_id: None,
            selected_drawings: Vec::new(),
            interaction: DrawingInteraction::Idle,
            next_drawing_id: 1,
            magnet_enabled: false,
            magnet_modifier_active: false,
            box_style_target: BoxStyleTarget::default(),
            measure: None,
            open_group: None,
            style_name: String::new(),
            group_press: None,
            group_choice: default_group_choice(),
            settings_open: false,
            fib_input: None,
            stay_in_drawing_mode: false,
        }
    }
}

impl DrawingTools {
    pub(super) fn edit_state(&self) -> DrawingEditState {
        DrawingEditState {
            drawings: self.drawings.clone(),
            inactive_drawings: self.inactive_drawings.clone(),
        }
    }

    pub(super) fn restore_edit_state(&mut self, state: DrawingEditState) {
        self.drawings = state.drawings;
        self.inactive_drawings = state.inactive_drawings;
        self.next_drawing_id = self
            .drawings
            .iter()
            .chain(&self.inactive_drawings)
            .map(|drawing| drawing.id.0)
            .max()
            .unwrap_or(0)
            .saturating_add(1)
            .max(1);
        self.selected_drawings.clear();
        self.interaction = DrawingInteraction::Idle;
        self.measure = None;
    }

    pub(super) fn is_dragging(&self) -> bool {
        matches!(self.interaction, DrawingInteraction::Dragging(_))
    }

    pub(super) fn can_handle_escape(&self) -> bool {
        self.active_drag_any().is_some()
            || self.measure.is_some()
            || self.drawing_draft().is_some()
            || !self.selected_drawings.is_empty()
            || self.active_tool != DrawingTool::Cursor
            || self.sidebar_page == SidebarPage::ObjectList
    }

    pub fn from_parts(active_tool: DrawingTool, mut drawings: Vec<DrawingEntity>) -> Self {
        drawings.retain(|drawing| drawing.object.coordinates_match(DrawingX::default()));
        for drawing in &mut drawings {
            if matches!(&drawing.object, DrawingObject::Box { .. }) {
                ensure_box_fill_color(&mut drawing.style);
            }
        }
        let next_drawing_id = drawings
            .iter()
            .map(|drawing| drawing.id.0)
            .max()
            .unwrap_or(0)
            .saturating_add(1)
            .max(1);

        Self {
            active_tool,
            sidebar_page: SidebarPage::Tools,
            drawings,
            inactive_drawings: Vec::new(),
            tick_mode: false,
            tick_sequence_id: None,
            selected_drawings: Vec::new(),
            interaction: DrawingInteraction::Idle,
            next_drawing_id,
            magnet_enabled: false,
            magnet_modifier_active: false,
            box_style_target: BoxStyleTarget::default(),
            measure: None,
            open_group: None,
            style_name: String::new(),
            group_press: None,
            group_choice: default_group_choice(),
            settings_open: false,
            fib_input: None,
            stay_in_drawing_mode: false,
        }
    }

    pub fn active_tool(&self) -> DrawingTool {
        self.active_tool
    }

    fn magnet_active(&self) -> bool {
        // Ctrl / Cmd flips the magnet while held: on when it is off, off when it is on
        self.active_tool.supports_magnet() && (self.magnet_enabled != self.magnet_modifier_active)
    }

    pub(super) fn time_drawings(&self) -> &[DrawingEntity] {
        if self.tick_mode {
            &self.inactive_drawings
        } else {
            &self.drawings
        }
    }

    pub(super) fn set_basis(&mut self, basis: data::chart::Basis) {
        let tick_mode = !basis.is_time();
        if tick_mode != self.tick_mode {
            std::mem::swap(&mut self.drawings, &mut self.inactive_drawings);
            self.tick_mode = tick_mode;
            self.clear_tick_drawings();
        }
        self.clear_interaction();
    }

    pub(super) fn sync_tick_sequence(&mut self, sequence_id: Option<uuid::Uuid>) -> bool {
        if self.tick_sequence_id == sequence_id {
            return false;
        }
        self.clear_tick_drawings();
        self.tick_sequence_id = sequence_id;
        true
    }

    fn clear_tick_drawings(&mut self) {
        if self.tick_mode {
            self.drawings.clear();
            self.clear_interaction();
        } else {
            self.inactive_drawings.clear();
        }
    }

    fn clear_interaction(&mut self) {
        self.selected_drawings.clear();
        self.interaction = DrawingInteraction::Idle;
        self.measure = None;
        self.magnet_modifier_active = false;
    }

    fn accepts_anchor(&self, anchor: DrawingAnchor) -> bool {
        anchor.x.is_valid() && anchor.x.is_time() != self.tick_mode
    }

    fn selected_editable_indices(&self) -> Vec<usize> {
        self.selected_drawings
            .iter()
            .filter_map(|id| self.drawing_index(*id))
            .filter(|index| !self.drawings[*index].locked)
            .collect()
    }

    fn selection_capabilities(&self) -> SelectionCapabilities {
        let editable_indices = self.selected_editable_indices();
        let editable_box_count = editable_indices
            .iter()
            .filter(|index| matches!(self.drawings[**index].object, DrawingObject::Box { .. }))
            .count();
        let editable_horizontal_line_count = editable_indices
            .iter()
            .filter(|index| {
                matches!(
                    self.drawings[**index].object,
                    DrawingObject::HorizontalLine { .. }
                )
            })
            .count();

        SelectionCapabilities {
            editable_count: editable_indices.len(),
            editable_box_count,
            editable_horizontal_line_count,
        }
    }

    fn selection_summary(&self) -> Option<DrawingSelectionSummary<'_>> {
        let selected = self
            .selected_drawings
            .iter()
            .filter_map(|id| self.drawings.iter().find(|drawing| drawing.id == *id))
            .collect::<Vec<_>>();

        if selected.is_empty() {
            return None;
        }

        let capabilities = self.selection_capabilities();
        let editable = selected
            .iter()
            .copied()
            .filter(|drawing| !drawing.locked)
            .collect::<Vec<_>>();
        let boxes = editable
            .iter()
            .copied()
            .filter(|drawing| matches!(drawing.object, DrawingObject::Box { .. }))
            .collect::<Vec<_>>();
        let horizontal_lines = editable
            .iter()
            .copied()
            .filter(|drawing| matches!(drawing.object, DrawingObject::HorizontalLine { .. }))
            .collect::<Vec<_>>();

        let stroke_color = shared_value(editable.iter().map(|drawing| drawing.style.stroke_color));
        let stroke_shade = shared_value(
            editable
                .iter()
                .map(|drawing| drawing.style.stroke_color.shade),
        );
        let stroke_width = shared_value(
            editable
                .iter()
                .map(|drawing| drawing.style.normalized_stroke_width()),
        );
        let fill_color = shared_value(boxes.iter().map(|drawing| drawing.style.fill_color));
        let fill_shade = shared_value(boxes.iter().map(|drawing| {
            drawing
                .style
                .fill_color
                .map(|color| color.shade)
                .unwrap_or_default()
        }));
        let box_extend_right =
            shared_value(boxes.iter().filter_map(|drawing| match drawing.object {
                DrawingObject::Box { extend_right, .. } => Some(extend_right),
                _ => None,
            }));
        let horizontal_line_ray =
            shared_value(
                horizontal_lines
                    .iter()
                    .filter_map(|drawing| match drawing.object {
                        DrawingObject::HorizontalLine { ray, .. } => Some(ray),
                        _ => None,
                    }),
            );

        let extendables = editable
            .iter()
            .copied()
            .filter(|drawing| extendable(&drawing.object))
            .collect::<Vec<_>>();
        let labelled = editable
            .iter()
            .copied()
            .filter(|drawing| has_labels(&drawing.object))
            .collect::<Vec<_>>();
        let line_style = shared_value(editable.iter().map(|drawing| drawing.style.line_style));
        let extend_left = shared_value(extendables.iter().map(|drawing| drawing.style.extend_left));
        let extend_right =
            shared_value(extendables.iter().map(|drawing| drawing.style.extend_right));
        let fib = editable
            .iter()
            .find(|drawing| has_fib(&drawing.object))
            .map(|drawing| drawing.style.fib);
        let profile = editable
            .iter()
            .find(|drawing| is_volume_profile(&drawing.object))
            .map(|drawing| drawing.style.profile);
        let text = match editable.as_slice() {
            [drawing] => match &drawing.object {
                DrawingObject::Points { kind, text, .. } if kind.has_text() => {
                    Some(text.as_str())
                }
                _ => None,
            },
            _ => None,
        };
        let text_size = shared_value(labelled.iter().map(|drawing| drawing.style.text_size));
        let opacity = shared_value(editable.iter().map(|drawing| drawing.style.opacity));
        let all_locked = selected.iter().all(|drawing| drawing.locked);
        let any_hidden = selected.iter().any(|drawing| !drawing.visible);
        let alertables: Vec<_> = selected
            .iter()
            .filter(|drawing| alertable(&drawing.object))
            .collect();
        let alertable = !alertables.is_empty();
        let all_alert = alertable && alertables.iter().all(|drawing| drawing.alert);

        Some(DrawingSelectionSummary {
            selected,
            capabilities,
            stroke_color,
            stroke_shade,
            stroke_width,
            fill_color,
            fill_shade,
            box_extend_right,
            horizontal_line_ray,
            line_style,
            extend_left,
            extend_right,
            fib,
            profile,
            text,
            text_size,
            opacity,
            shown_on: editable.first().map(|drawing| drawing.style.shown_on),
            all_locked,
            any_hidden,
            alertable,
            all_alert,
        })
    }

    pub fn update(
        &mut self,
        message: DrawingMessage,
        settings: &mut DrawingSettings,
    ) -> DrawingUpdate {
        self.stay_in_drawing_mode = settings.stay_in_drawing_mode;
        let style_edit =
            |tools: &mut Self, change: DrawingStyleChange, settings: &mut DrawingSettings| {
                if tools.update_selected_style(change, settings) {
                    DrawingUpdate::AtomicEdit
                } else {
                    DrawingUpdate::None
                }
            };
        match message {
            DrawingMessage::SelectTool(tool) => {
                let group = ToolGroup::of(tool);
                if let Some(slot) = ToolGroup::ALL.iter().position(|g| *g == group) {
                    self.group_choice[slot] = tool;
                }
                self.open_group = None;
                self.select_tool(tool);
                DrawingUpdate::Visual
            }
            DrawingMessage::SelectFavorite(index) => match favorites::all().get(index) {
                Some(tool) => self.update(DrawingMessage::SelectTool(*tool), settings),
                None => DrawingUpdate::None,
            },
            DrawingMessage::MoveFavorite(event) => {
                if let DragEvent::Dropped {
                    index,
                    target_index,
                } = event
                {
                    favorites::reorder(index, target_index);
                }
                DrawingUpdate::StateOnly
            }
            DrawingMessage::CloseGroup => {
                self.open_group = None;
                DrawingUpdate::Visual
            }
            DrawingMessage::StyleNameInput(name) => {
                self.style_name = name.chars().take(styles::NAME_LENGTH).collect();
                DrawingUpdate::StateOnly
            }
            DrawingMessage::SaveStyle => {
                let first = self.selected_editable_indices().into_iter().next();
                if let Some(drawing) = first.map(|index| &self.drawings[index])
                    && styles::save(&self.style_name, drawing.object.tool(), drawing.style)
                {
                    self.style_name.clear();
                }
                DrawingUpdate::StateOnly
            }
            DrawingMessage::ApplyStyle(name) => {
                if self.apply_saved_style(&name, settings) {
                    DrawingUpdate::AtomicEdit
                } else {
                    DrawingUpdate::None
                }
            }
            DrawingMessage::DeleteStyle(name) => {
                styles::delete(&name);
                DrawingUpdate::StateOnly
            }
            DrawingMessage::ToggleFavoritesBar => {
                favorites::toggle_open();
                DrawingUpdate::Visual
            }
            DrawingMessage::ToggleFavorite(tool) => {
                favorites::toggle(tool);
                DrawingUpdate::StateOnly
            }
            DrawingMessage::SelectGroup(group) => {
                let slot = ToolGroup::ALL.iter().position(|g| *g == group).unwrap_or(0);
                let tool = self.group_choice[slot];
                self.open_group = None;
                self.select_tool(tool);
                DrawingUpdate::Visual
            }
            DrawingMessage::GroupPress(group) => {
                self.group_press = Some((group, std::time::Instant::now(), false));
                DrawingUpdate::None
            }
            DrawingMessage::GroupRelease(group) => {
                let press = self.group_press.take().filter(|(g, _, _)| *g == group);
                let opened = press.is_some_and(|(_, _, opened)| opened);
                let held = press.is_some_and(|(_, at, _)| at.elapsed() >= GROUP_HOLD);
                if opened || (held && group.tools().len() > 1) {
                    // held: the list stays open for a pick (it opened while the button was down)
                    self.open_group = Some(group);
                } else {
                    // a click: straight to the group's tool
                    let slot = ToolGroup::ALL.iter().position(|g| *g == group).unwrap_or(0);
                    self.open_group = None;
                    self.select_tool(self.group_choice[slot]);
                }
                DrawingUpdate::Visual
            }
            DrawingMessage::GroupMenu(group) => {
                self.group_press = None;
                self.open_group = if self.open_group == Some(group) || group.tools().len() < 2 {
                    None
                } else {
                    Some(group)
                };
                DrawingUpdate::Visual
            }
            DrawingMessage::ToggleStayInDrawingMode => {
                settings.stay_in_drawing_mode = !settings.stay_in_drawing_mode;
                self.stay_in_drawing_mode = settings.stay_in_drawing_mode;
                DrawingUpdate::Visual
            }
            DrawingMessage::ToggleLockAll => {
                let lock = !self.drawings.iter().all(|drawing| drawing.locked);
                let mut changed = false;
                for drawing in &mut self.drawings {
                    changed |= drawing.locked != lock;
                    drawing.locked = lock;
                }
                if changed {
                    DrawingUpdate::AtomicEdit
                } else {
                    DrawingUpdate::None
                }
            }
            DrawingMessage::ToggleAllIndicators => DrawingUpdate::None,
            DrawingMessage::ToggleHideAll => {
                let show = !self.drawings.iter().any(|drawing| drawing.visible);
                let mut changed = false;
                for drawing in &mut self.drawings {
                    changed |= drawing.visible != show;
                    drawing.visible = show;
                }
                if !show {
                    self.selected_drawings.clear();
                }
                if changed {
                    DrawingUpdate::AtomicEdit
                } else {
                    DrawingUpdate::None
                }
            }
            DrawingMessage::ToggleSelectedLock => {
                let ids = self.selected_drawings.clone();
                let lock = !ids
                    .iter()
                    .filter_map(|id| self.drawing_index(*id))
                    .all(|index| self.drawings[index].locked);
                let mut changed = false;
                for id in ids {
                    if let Some(index) = self.drawing_index(id) {
                        changed |= self.drawings[index].locked != lock;
                        self.drawings[index].locked = lock;
                    }
                }
                if changed {
                    DrawingUpdate::AtomicEdit
                } else {
                    DrawingUpdate::None
                }
            }
            DrawingMessage::ToggleSelectedAlert => {
                let ids: Vec<usize> = self
                    .selected_drawings
                    .iter()
                    .filter_map(|id| self.drawing_index(*id))
                    .filter(|index| alertable(&self.drawings[*index].object))
                    .collect();
                let on = !ids.iter().all(|index| self.drawings[*index].alert);
                let mut changed = false;
                for index in ids {
                    changed |= self.drawings[index].alert != on;
                    self.drawings[index].alert = on;
                }
                if changed {
                    DrawingUpdate::AtomicEdit
                } else {
                    DrawingUpdate::None
                }
            }
            DrawingMessage::ToggleSelectedVisible => {
                let ids = self.selected_drawings.clone();
                let show = ids
                    .iter()
                    .filter_map(|id| self.drawing_index(*id))
                    .any(|index| !self.drawings[index].visible);
                let mut changed = false;
                for id in ids {
                    if let Some(index) = self.drawing_index(id) {
                        changed |= self.drawings[index].visible != show;
                        self.drawings[index].visible = show;
                    }
                }
                if changed {
                    DrawingUpdate::AtomicEdit
                } else {
                    DrawingUpdate::None
                }
            }
            DrawingMessage::ToggleDrawingLock(id) => match self.drawing_index(id) {
                Some(index) => {
                    self.drawings[index].locked = !self.drawings[index].locked;
                    DrawingUpdate::AtomicEdit
                }
                None => DrawingUpdate::None,
            },
            DrawingMessage::ToggleDrawingVisible(id) => match self.drawing_index(id) {
                Some(index) => {
                    self.drawings[index].visible = !self.drawings[index].visible;
                    if !self.drawings[index].visible {
                        self.selected_drawings.retain(|selected| *selected != id);
                    }
                    DrawingUpdate::AtomicEdit
                }
                None => DrawingUpdate::None,
            },
            DrawingMessage::OpenSettings => {
                self.settings_open = !self.selected_drawings.is_empty();
                self.fib_input = None;
                DrawingUpdate::Visual
            }
            DrawingMessage::ToggleSettings => {
                self.settings_open = !self.settings_open;
                self.fib_input = None;
                DrawingUpdate::StateOnly
            }
            DrawingMessage::SetLineStyle(line_style) => {
                style_edit(self, DrawingStyleChange::LineStyle(line_style), settings)
            }
            DrawingMessage::SetExtendLeft(v) => {
                style_edit(self, DrawingStyleChange::ExtendLeft(v), settings)
            }
            DrawingMessage::SetExtendRight(v) => {
                style_edit(self, DrawingStyleChange::ExtendRight(v), settings)
            }
            DrawingMessage::SetFib(change) => {
                style_edit(self, DrawingStyleChange::Fib(change), settings)
            }
            DrawingMessage::SetProfile(change) => {
                style_edit(self, DrawingStyleChange::Profile(change), settings)
            }
            DrawingMessage::ResetFibLevels => {
                self.fib_input = None;
                style_edit(self, DrawingStyleChange::FibReset, settings)
            }
            DrawingMessage::FibLevelInput(slot, input) => {
                let parsed = input.trim().replace(',', ".").parse::<f64>().ok();
                self.fib_input = Some((slot, input));
                match parsed {
                    Some(value) if value.is_finite() && value.abs() < 100.0 => {
                        style_edit(
                            self,
                            DrawingStyleChange::Fib(FibChange::LevelValue(slot, value)),
                            settings,
                        );
                        DrawingUpdate::AtomicEdit
                    }
                    _ => DrawingUpdate::StateOnly,
                }
            }
            DrawingMessage::SetTextSize(size) => {
                style_edit(self, DrawingStyleChange::TextSize(size), settings)
            }
            DrawingMessage::SetShownOn(shown_on) => {
                style_edit(self, DrawingStyleChange::ShownOn(shown_on), settings)
            }
            DrawingMessage::SetOpacity(percent) => {
                style_edit(self, DrawingStyleChange::Opacity(percent), settings)
            }
            DrawingMessage::SetText(text) => {
                if self.update_selected_object(DrawingObjectChange::Text(text), settings) {
                    DrawingUpdate::AtomicEdit
                } else {
                    DrawingUpdate::None
                }
            }
            DrawingMessage::ToggleMagnet => {
                self.magnet_enabled = !self.magnet_enabled;
                DrawingUpdate::Visual
            }
            DrawingMessage::ShowToolsPage => {
                self.selected_drawings.clear();

                if self.set_sidebar_page(SidebarPage::Tools) {
                    DrawingUpdate::Visual
                } else {
                    DrawingUpdate::None
                }
            }
            DrawingMessage::ShowObjectListPage => {
                if self.set_sidebar_page(SidebarPage::ObjectList) {
                    DrawingUpdate::Visual
                } else {
                    DrawingUpdate::None
                }
            }
            DrawingMessage::ClearSelection => {
                if self.select_drawing(None) {
                    DrawingUpdate::Visual
                } else {
                    DrawingUpdate::None
                }
            }
            DrawingMessage::OpenDrawingToolbar(id) => {
                if self.open_drawing_toolbar(id) {
                    DrawingUpdate::Visual
                } else {
                    DrawingUpdate::None
                }
            }
            DrawingMessage::SetSelectedDrawingStrokeColor(color) => {
                if self.update_selected_style(DrawingStyleChange::StrokeColor(color), settings) {
                    DrawingUpdate::AtomicEdit
                } else {
                    DrawingUpdate::None
                }
            }
            DrawingMessage::SetSelectedDrawingStrokeShade(shade) => {
                if self.update_selected_style(DrawingStyleChange::StrokeShade(shade), settings) {
                    DrawingUpdate::AtomicEdit
                } else {
                    DrawingUpdate::None
                }
            }
            DrawingMessage::SetSelectedDrawingFillColor(color) => {
                if self.update_selected_style(DrawingStyleChange::FillColor(color), settings) {
                    DrawingUpdate::AtomicEdit
                } else {
                    DrawingUpdate::None
                }
            }
            DrawingMessage::SetSelectedDrawingFillShade(shade) => {
                if self.update_selected_style(DrawingStyleChange::FillShade(shade), settings) {
                    DrawingUpdate::AtomicEdit
                } else {
                    DrawingUpdate::None
                }
            }
            DrawingMessage::SetSelectedDrawingStrokeWidth(width) => {
                if self.update_selected_style(DrawingStyleChange::StrokeWidth(width), settings) {
                    DrawingUpdate::AtomicEdit
                } else {
                    DrawingUpdate::None
                }
            }
            DrawingMessage::SelectBoxBorderStyle => {
                if self.box_style_target != BoxStyleTarget::Border {
                    self.box_style_target = BoxStyleTarget::Border;
                    DrawingUpdate::StateOnly
                } else {
                    DrawingUpdate::None
                }
            }
            DrawingMessage::SelectBoxFillStyle => {
                if self.box_style_target != BoxStyleTarget::Fill {
                    self.box_style_target = BoxStyleTarget::Fill;
                    DrawingUpdate::StateOnly
                } else {
                    DrawingUpdate::None
                }
            }
            DrawingMessage::SetHorizontalLineRay(ray) => {
                if self
                    .update_selected_object(DrawingObjectChange::HorizontalLineRay(ray), settings)
                {
                    DrawingUpdate::AtomicEdit
                } else {
                    DrawingUpdate::None
                }
            }
            DrawingMessage::SetBoxExtendRight(extend) => {
                if self
                    .update_selected_object(DrawingObjectChange::BoxExtendRight(extend), settings)
                {
                    DrawingUpdate::AtomicEdit
                } else {
                    DrawingUpdate::None
                }
            }
            DrawingMessage::DeleteSelectedDrawing => {
                if self.remove_selected_drawing() {
                    DrawingUpdate::AtomicEdit
                } else {
                    DrawingUpdate::None
                }
            }
            DrawingMessage::DeleteDrawing(id) => {
                if self.remove_drawing(id) {
                    DrawingUpdate::AtomicEdit
                } else {
                    DrawingUpdate::None
                }
            }
            DrawingMessage::DeleteAllDrawings => {
                if self.remove_all_drawings() {
                    DrawingUpdate::AtomicEdit
                } else {
                    DrawingUpdate::None
                }
            }
            DrawingMessage::CopySelected(panel) => {
                let copied: Vec<DrawingEntity> = self
                    .drawings
                    .iter()
                    .filter(|d| self.selected_drawings.contains(&d.id))
                    .cloned()
                    .collect();
                if !copied.is_empty()
                    && let Ok(mut clipboard) = drawing_clipboard().lock()
                {
                    *clipboard = Some((panel, copied));
                }
                DrawingUpdate::None
            }
            DrawingMessage::Paste(panel) => {
                let Some((from, copied)) = drawing_clipboard().lock().ok().and_then(|c| c.clone())
                else {
                    return DrawingUpdate::None;
                };
                self.insert_copies(copied, Some((from, panel)))
            }
            DrawingMessage::DuplicateSelected => {
                let copied: Vec<DrawingEntity> = self
                    .drawings
                    .iter()
                    .filter(|d| self.selected_drawings.contains(&d.id))
                    .cloned()
                    .collect();
                self.insert_copies(copied, None)
            }
        }
    }

    /// New drawings from copies (fresh ids, unlocked, visible), selected; anchors moved from
    /// one price panel to another when pasting into a different chart.
    fn insert_copies(
        &mut self,
        copies: Vec<DrawingEntity>,
        panels: Option<(PanelId, PanelId)>,
    ) -> DrawingUpdate {
        if copies.is_empty() {
            return DrawingUpdate::None;
        }
        let mut ids = Vec::new();
        for mut copy in copies {
            if let Some((from, to)) = panels {
                move_to_panel(&mut copy.object, from, to);
            }
            copy.id = self.allocate_drawing_id();
            copy.locked = false;
            copy.visible = true;
            ids.push(copy.id);
            self.drawings.push(copy);
        }
        self.selected_drawings = ids;
        self.interaction = DrawingInteraction::Idle;
        DrawingUpdate::AtomicEdit
    }

    pub fn sidebar_view<'a, Message>(
        &'a self,
        composition: &'a ChartComposition,
        on_sidebar_message: fn(DrawingMessage) -> Message,
    ) -> iced::widget::Container<'a, Message>
    where
        Message: Clone + 'a + 'static,
    {
        match self.sidebar_page {
            SidebarPage::Tools => self.view_tools_sidebar(composition, on_sidebar_message),
            SidebarPage::ObjectList => {
                self.view_object_list_sidebar(composition, on_sidebar_message)
            }
        }
    }

    fn selected_toolbar_view<'a, Message>(
        &'a self,
        theme_accents: ThemeAccents,
        on_sidebar_message: fn(DrawingMessage) -> Message,
    ) -> Option<Element<'a, Message>>
    where
        Message: Clone + 'a + 'static,
    {
        self.selection_summary().map(|selection| {
            self.view_selected_toolbar(theme_accents, selection, on_sidebar_message)
                .into()
        })
    }

    fn view_selected_toolbar<'a, Message>(
        &'a self,
        theme_accents: ThemeAccents,
        selection: DrawingSelectionSummary<'a>,
        on_sidebar_message: fn(DrawingMessage) -> Message,
    ) -> iced::widget::Container<'a, Message>
    where
        Message: Clone + 'a + 'static,
    {
        let mut controls = iced::widget::row![
            iced::widget::text(selection.title()).size(13),
            drawing_toolbar_divider(),
        ]
        .padding([2, 0])
        .spacing(8)
        .align_y(iced::Alignment::Center);

        // settings / lock / hide / delete first: always reachable on a narrow pane
        let toggle = |icon: style::Icon, on: bool, tip: &'static str, message: DrawingMessage| {
            tooltip(
                iced::widget::button(style::icon_text(icon, 12))
                    .style(move |theme, status| style::button::transparent(theme, status, on))
                    .padding([4, 6])
                    .on_press(on_sidebar_message(message)),
                Some(tip),
                TooltipPosition::Bottom,
            )
        };
        controls = controls
            .push(toggle(
                style::Icon::Cog,
                self.settings_open,
                "Settings: line extension, fib levels and labels, text size",
                DrawingMessage::ToggleSettings,
            ))
            .push(toggle(
                if selection.all_locked {
                    style::Icon::Locked
                } else {
                    style::Icon::Unlocked
                },
                selection.all_locked,
                if selection.all_locked {
                    "Unlock"
                } else {
                    "Lock: no moving, editing or deleting"
                },
                DrawingMessage::ToggleSelectedLock,
            ))
            .push(toggle(
                style::Icon::visibility(!selection.any_hidden),
                selection.any_hidden,
                if selection.any_hidden { "Show" } else { "Hide" },
                DrawingMessage::ToggleSelectedVisible,
            ));
        if selection.alertable {
            let on = selection.all_alert;
            controls = controls.push(tooltip(
                iced::widget::button(crate::widget::tool_icon::view(crate::widget::tool_icon::ToolIcon::Bell, on, 16.0))
                    .style(move |theme, status| style::button::transparent(theme, status, on))
                    .padding([2, 4])
                    .on_press(on_sidebar_message(DrawingMessage::ToggleSelectedAlert)),
                Some(if on {
                    "Alert on: click to stop alerting"
                } else {
                    "Alert when the price crosses this line / enters this rectangle / leaves this channel (also to Telegram when it is set up)"
                }),
                TooltipPosition::Bottom,
            ));
        }

        controls = controls.push(tooltip(
            iced::widget::button(style::icon_text(style::Icon::Clone, 12))
                .style(|theme, status| style::button::transparent(theme, status, false))
                .padding([4, 6])
                .on_press(on_sidebar_message(DrawingMessage::DuplicateSelected)),
            Some("Clone (Ctrl+D). Ctrl+C / Ctrl+V copy drawings, also into another chart"),
            TooltipPosition::Bottom,
        ));
        if selection.capabilities.has_editable() {
            controls = controls.push(
                iced::widget::button(style::icon_text(style::Icon::TrashBin, 12))
                    .style(|theme, status| style::button::cancel(theme, status, false))
                    .padding([4, 6])
                    .on_press(on_sidebar_message(DrawingMessage::DeleteSelectedDrawing)),
            );
        }
        if selection.capabilities.has_editable() {
            let choices: Vec<StyleChoice> = styles::all()
                .into_iter()
                .map(|style| StyleChoice::Saved(style.name))
                .chain([StyleChoice::SaveThis])
                .collect();
            controls = controls.push(
                pick_list(choices, None::<StyleChoice>, move |choice| {
                    on_sidebar_message(match choice {
                        StyleChoice::Saved(name) => DrawingMessage::ApplyStyle(name),
                        StyleChoice::SaveThis => DrawingMessage::OpenSettings,
                    })
                })
                .placeholder("Styles")
                .text_size(12)
                .padding(4)
                .menu_height(260)
                .width(78),
            );
        }
        controls = controls.push(drawing_toolbar_divider());

        if selection.capabilities.has_editable() {
            if selection.capabilities.has_boxes() {
                let style_controls = match self.box_style_target {
                    BoxStyleTarget::Border => drawing_stroke_controls(
                        theme_accents,
                        selection.stroke_color,
                        selection.stroke_shade,
                        selection.stroke_width,
                        on_sidebar_message,
                    ),
                    BoxStyleTarget::Fill => iced::widget::row![
                        iced::widget::container(drawing_color_picker(
                            theme_accents,
                            selection.fill_color,
                            selection.fill_shade,
                            DRAWING_FILL_ALPHA,
                            DrawingMessage::SetSelectedDrawingFillColor,
                            on_sidebar_message,
                        ))
                        .width(Length::Shrink),
                        iced::widget::container(drawing_shade_picker(
                            selection.fill_shade,
                            DrawingMessage::SetSelectedDrawingFillShade,
                            on_sidebar_message,
                        ))
                        .width(DRAWING_TOOLBAR_SHADE_WIDTH),
                    ]
                    .spacing(8)
                    .align_y(iced::Alignment::Center)
                    .into(),
                };

                let style_section = iced::widget::row![
                    drawing_box_style_target(self.box_style_target, on_sidebar_message),
                    style_controls,
                ]
                .spacing(16)
                .align_y(iced::Alignment::Center);

                controls = controls
                    .push(style_section)
                    .push(drawing_toolbar_divider())
                    .push(drawing_extend_checkbox(
                        selection.box_extend_right,
                        "Extend right",
                        DrawingMessage::SetBoxExtendRight,
                        on_sidebar_message,
                    ));
            } else {
                controls = controls.push(drawing_stroke_controls(
                    theme_accents,
                    selection.stroke_color,
                    selection.stroke_shade,
                    selection.stroke_width,
                    on_sidebar_message,
                ));
            }

            if selection.capabilities.has_horizontal_lines() {
                controls = controls
                    .push(drawing_toolbar_divider())
                    .push(drawing_extend_checkbox(
                        selection.horizontal_line_ray,
                        "Ray",
                        DrawingMessage::SetHorizontalLineRay,
                        on_sidebar_message,
                    ));
            }
        }

        if selection.capabilities.has_editable() {
            let mut line_style = pick_list(
                LineStyle::ALL,
                selection.line_style.uniform(),
                move |line_style| on_sidebar_message(DrawingMessage::SetLineStyle(line_style)),
            )
            .padding(4)
            .width(78);
            if selection.line_style.is_mixed() {
                line_style = line_style.placeholder("Mixed");
            }
            controls = controls.push(drawing_toolbar_divider()).push(line_style);
            if let Some(current) = selection.text {
                controls = controls.push(drawing_toolbar_divider()).push(
                    iced::widget::text_input("Text", current)
                        .on_input(move |text| on_sidebar_message(DrawingMessage::SetText(text)))
                        .size(12)
                        .padding(4)
                        .width(170),
                );
            }
        }

        controls = controls.push(
            iced::widget::button(style::icon_text(style::Icon::Close, 12))
                .style(|theme, status| style::button::transparent(theme, status, false))
                .padding([4, 6])
                .on_press(on_sidebar_message(DrawingMessage::ClearSelection)),
        );

        iced::widget::container(controls)
            .height(Length::Fill)
            .padding([0, 4])
            .align_y(iced::alignment::Vertical::Center)
    }

    /// The selected drawing's settings (TradingView's settings dialog, as a panel under the
    /// toolbar): line extension, fib levels / labels, text size.
    fn settings_panel_view<'a, Message>(
        &'a self,
        theme_accents: ThemeAccents,
        on_sidebar_message: fn(DrawingMessage) -> Message,
    ) -> Option<Element<'a, Message>>
    where
        Message: Clone + 'a + 'static,
    {
        if !self.settings_open {
            return None;
        }
        let selection = self.selection_summary()?;
        let mut panel = iced::widget::Column::new().spacing(8).padding([8, 10]);
        let check =
            |label: &'static str, value: SharedValue<bool>, on: fn(bool) -> DrawingMessage| {
                drawing_extend_checkbox(value, label, on, on_sidebar_message)
            };
        let heading = |label: &'static str| {
            text(label)
                .size(11)
                .style(|theme: &iced::Theme| iced::widget::text::Style {
                    color: Some(theme.extended_palette().background.weak.text),
                })
        };

        if !selection.capabilities.has_editable() {
            panel = panel.push(text("Locked: unlock it to change its settings").size(12));
            return Some(self.settings_frame(panel));
        }

        // the style first, as in TradingView's settings dialog: on a narrow pane the floating
        // toolbar cuts these off, and "Settings..." on a plain line opened an empty panel
        let stroke = || {
            drawing_stroke_controls(
                theme_accents,
                selection.stroke_color,
                selection.stroke_shade,
                selection.stroke_width,
                on_sidebar_message,
            )
        };
        let mut line_style = pick_list(
            LineStyle::ALL,
            selection.line_style.uniform(),
            move |line_style| on_sidebar_message(DrawingMessage::SetLineStyle(line_style)),
        )
        .padding(4)
        .text_size(12)
        .width(90);
        if selection.line_style.is_mixed() {
            line_style = line_style.placeholder("Mixed");
        }
        panel = panel.push(heading("Style"));
        if selection.capabilities.has_boxes() {
            panel = panel
                .push(
                    row![text("Border").size(12).width(48), stroke()]
                        .spacing(8)
                        .align_y(iced::Alignment::Center),
                )
                .push(
                    row![
                        text("Fill").size(12).width(48),
                        drawing_color_picker(
                            theme_accents,
                            selection.fill_color,
                            selection.fill_shade,
                            DRAWING_FILL_ALPHA,
                            DrawingMessage::SetSelectedDrawingFillColor,
                            on_sidebar_message,
                        ),
                        iced::widget::container(drawing_shade_picker(
                            selection.fill_shade,
                            DrawingMessage::SetSelectedDrawingFillShade,
                            on_sidebar_message,
                        ))
                        .width(DRAWING_TOOLBAR_SHADE_WIDTH),
                    ]
                    .spacing(8)
                    .align_y(iced::Alignment::Center),
                );
        } else {
            panel = panel.push(stroke());
        }
        let mut style_row = row![text("Line").size(12), line_style]
            .spacing(10)
            .align_y(iced::Alignment::Center);
        if selection.capabilities.has_horizontal_lines() {
            style_row = style_row.push(drawing_extend_checkbox(
                selection.horizontal_line_ray,
                "Ray",
                DrawingMessage::SetHorizontalLineRay,
                on_sidebar_message,
            ));
        }
        if selection.capabilities.has_boxes() {
            style_row = style_row.push(drawing_extend_checkbox(
                selection.box_extend_right,
                "Extend right",
                DrawingMessage::SetBoxExtendRight,
                on_sidebar_message,
            ));
        }
        panel = panel.push(style_row);
        panel = panel
            .push(heading("Saved styles"))
            .push(self.saved_styles_view(theme_accents, on_sidebar_message));
        if let Some(current) = selection.text {
            panel = panel.push(
                iced::widget::text_input("Text", current)
                    .on_input(move |text| on_sidebar_message(DrawingMessage::SetText(text)))
                    .size(12)
                    .padding(4)
                    .width(220),
            );
        }

        if !matches!(selection.extend_left, SharedValue::Unavailable) {
            panel = panel.push(heading("Lines")).push(
                row![
                    check(
                        "Extend left",
                        selection.extend_left,
                        DrawingMessage::SetExtendLeft
                    ),
                    check(
                        "Extend right",
                        selection.extend_right,
                        DrawingMessage::SetExtendRight
                    ),
                ]
                .spacing(16),
            );
        }

        if let Some(p) = selection.profile {
            let send =
                move |change: ProfileChange| on_sidebar_message(DrawingMessage::SetProfile(change));
            let check = |label: &'static str, value: bool, make: fn(bool) -> ProfileChange| {
                checkbox(value)
                    .label(label)
                    .spacing(6)
                    .text_size(12)
                    .on_toggle(move |v| send(make(v)))
            };
            let layout_label = |l: RowLayout| {
                if l == RowLayout::NumberOfRows {
                    "Number of rows"
                } else {
                    "Ticks per row"
                }
            };
            let volume_label = |v: ProfileVolume| match v {
                ProfileVolume::UpDown => "Up / Down",
                ProfileVolume::Total => "Total",
                ProfileVolume::Delta => "Delta",
            };
            let (size_max, size_label) = if p.layout == RowLayout::NumberOfRows {
                (
                    500.0,
                    if p.row_size == 0 {
                        "Rows: auto".to_owned()
                    } else {
                        format!("Rows: {}", p.row_size)
                    },
                )
            } else {
                (1000.0, format!("Ticks per row: {}", p.row_size.max(1)))
            };
            panel = panel
                .push(heading("Volume profile"))
                .push(
                    row![
                        text("Row layout").size(12).width(90),
                        pick_list(
                            ["Number of rows", "Ticks per row"],
                            Some(layout_label(p.layout)),
                            move |l| send(ProfileChange::Layout(if l == "Number of rows" {
                                RowLayout::NumberOfRows
                            } else {
                                RowLayout::TicksPerRow
                            })),
                        )
                        .text_size(12),
                    ]
                    .spacing(8)
                    .align_y(iced::Alignment::Center),
                )
                .push(text(size_label).size(12))
                .push(
                    iced::widget::slider(0.0..=size_max, p.row_size as f32, move |v| {
                        send(ProfileChange::RowSize(v.round() as u32))
                    })
                    .step(1.0)
                    .width(220),
                )
                .push(
                    row![
                        text("Volume").size(12).width(90),
                        pick_list(
                            ["Up / Down", "Total", "Delta"],
                            Some(volume_label(p.volume)),
                            move |v| {
                                send(ProfileChange::Volume(match v {
                                    "Total" => ProfileVolume::Total,
                                    "Delta" => ProfileVolume::Delta,
                                    _ => ProfileVolume::UpDown,
                                }))
                            }
                        )
                        .text_size(12),
                    ]
                    .spacing(8)
                    .align_y(iced::Alignment::Center),
                )
                .push(text(format!("Value area: {}%", p.value_area)).size(12))
                .push(
                    iced::widget::slider(30.0..=95.0, f32::from(p.value_area), move |v| {
                        send(ProfileChange::ValueArea(v.round() as u8))
                    })
                    .step(1.0)
                    .width(220),
                )
                .push(text(format!("Width: {}% of the range", p.width)).size(12))
                .push(
                    iced::widget::slider(5.0..=100.0, f32::from(p.width), move |v| {
                        send(ProfileChange::Width(v.round() as u8))
                    })
                    .step(5.0)
                    .width(220),
                )
                .push(
                    row![
                        text("Placement").size(12).width(90),
                        pick_list(
                            ["Left", "Right"],
                            Some(if p.right_side { "Right" } else { "Left" }),
                            move |s| { send(ProfileChange::RightSide(s == "Right")) }
                        )
                        .text_size(12),
                    ]
                    .spacing(8)
                    .align_y(iced::Alignment::Center),
                )
                .push(
                    row![
                        check("POC", p.show_poc, ProfileChange::ShowPoc),
                        check(
                            "Value area",
                            p.show_value_area,
                            ProfileChange::ShowValueArea
                        )
                    ]
                    .spacing(16),
                )
                .push(check(
                    "Extend POC / VA lines right",
                    p.extend_lines,
                    ProfileChange::ExtendLines,
                ));
        }

        if let Some(fib) = selection.fib {
            let fib_check = |label: &'static str, value: bool, make: fn(bool) -> FibChange| {
                checkbox(value)
                    .label(label)
                    .spacing(6)
                    .text_size(12)
                    .on_toggle(move |v| on_sidebar_message(DrawingMessage::SetFib(make(v))))
            };
            panel = panel
                .push(heading("Fibonacci labels"))
                .push(
                    row![
                        text("Labels").size(12),
                        pick_list(
                            ["Left", "Right"],
                            Some(if fib.labels_right { "Right" } else { "Left" }),
                            move |side| on_sidebar_message(DrawingMessage::SetFib(
                                FibChange::LabelsRight(side == "Right")
                            )),
                        )
                        .padding(3)
                        .text_size(12),
                        fib_check("Prices", fib.show_prices, FibChange::ShowPrices),
                        fib_check("Levels", fib.show_values, FibChange::ShowValues),
                        fib_check("Percent", fib.percent, FibChange::Percent),
                    ]
                    .spacing(12)
                    .align_y(iced::Alignment::Center),
                )
                .push(
                    row![
                        fib_check("Reverse", fib.reverse, FibChange::Reverse),
                        fib_check("Background", fib.background, FibChange::Background),
                        iced::widget::space::horizontal(),
                        iced::widget::button(text("Reset levels").size(11))
                            .style(|theme, status| style::button::transparent(theme, status, false))
                            .padding([2, 6])
                            .on_press(on_sidebar_message(DrawingMessage::ResetFibLevels)),
                    ]
                    .spacing(12)
                    .align_y(iced::Alignment::Center),
                )
                .push(heading("Levels"));
            // the level slots in three columns: on / off and the value, typed in
            let mut grid = iced::widget::Row::new().spacing(14);
            for column in 0..3 {
                let mut col = iced::widget::Column::new().spacing(4);
                for slot in (column * 4)..((column + 1) * 4).min(FIB_LEVEL_SLOTS) {
                    let level = fib.levels[slot];
                    let value = match &self.fib_input {
                        Some((editing, input)) if *editing == slot => input.clone(),
                        _ => data::chart::kline::drawing::trim_number(level.value),
                    };
                    col = col.push(
                        row![
                            checkbox(level.on).on_toggle(move |on| on_sidebar_message(
                                DrawingMessage::SetFib(FibChange::LevelOn(slot, on))
                            )),
                            iced::widget::text_input("0.618", &value)
                                .on_input(move |input| on_sidebar_message(
                                    DrawingMessage::FibLevelInput(slot, input)
                                ))
                                .size(12)
                                .padding(3)
                                .width(62),
                        ]
                        .spacing(4)
                        .align_y(iced::Alignment::Center),
                    );
                }
                grid = grid.push(col);
            }
            panel = panel.push(grid);
        }

        if let Some(size) = selection.text_size.representative() {
            panel = panel.push(heading("Text")).push(
                row![
                    text(format!("Size {size:.0}")).size(12),
                    iced::widget::slider(8.0..=32.0, size, move |size| {
                        on_sidebar_message(DrawingMessage::SetTextSize(size))
                    })
                    .step(1.0)
                    .width(140),
                ]
                .spacing(10)
                .align_y(iced::Alignment::Center),
            );
        }

        if let Some(opacity) = selection.opacity.representative() {
            let label = if selection.opacity.is_mixed() {
                "Opacity (Mixed)".to_string()
            } else {
                format!("Opacity {}%", opacity.min(100))
            };
            panel = panel.push(heading("Look")).push(
                row![
                    text(label).size(12).width(110),
                    iced::widget::slider(
                        0.0..=100.0,
                        f32::from(opacity.min(100)),
                        move |percent| {
                            on_sidebar_message(DrawingMessage::SetOpacity(percent.round() as u8))
                        }
                    )
                    .step(5.0)
                    .width(140),
                ]
                .spacing(10)
                .align_y(iced::Alignment::Center),
            );
        }

        if let Some(shown) = selection.shown_on {
            let pick = |chosen: u64, make: fn(ShownOn, u64) -> ShownOn| {
                iced::widget::pick_list(
                    ShownLimit::ALL,
                    Some(ShownLimit::of(chosen)),
                    move |limit: ShownLimit| {
                        on_sidebar_message(DrawingMessage::SetShownOn(make(shown, limit.0)))
                    },
                )
                .text_size(12)
                .padding(4)
                .width(74)
            };
            let from = pick(shown.from_ms.max(ShownLimit::FIRST), |shown, ms| ShownOn {
                from_ms: if ms <= ShownLimit::FIRST { 0 } else { ms },
                to_ms: shown.to_ms.max(ms),
            });
            let to = pick(shown.to_ms.min(ShownLimit::LAST), |shown, ms| ShownOn {
                from_ms: shown.from_ms.min(ms),
                to_ms: if ms >= ShownLimit::LAST { u64::MAX } else { ms },
            });
            panel = panel.push(heading("Show on time frames")).push(
                row![text("From").size(12), from, text("to").size(12), to]
                    .spacing(8)
                    .align_y(iced::Alignment::Center),
            );
        }

        panel = panel.push(
            text("Changes become the default for new drawings of the same tool")
                .size(10)
                .style(|theme: &iced::Theme| iced::widget::text::Style {
                    color: Some(theme.extended_palette().background.weak.text),
                }),
        );
        Some(self.settings_frame(panel))
    }

    /// The styles saved under a name: a click puts one on the selected drawings.
    fn saved_styles_view<'a, Message>(
        &self,
        theme_accents: ThemeAccents,
        on_sidebar_message: fn(DrawingMessage) -> Message,
    ) -> Element<'a, Message>
    where
        Message: Clone + 'a + 'static,
    {
        let saved = styles::all();
        let mut list = iced::widget::Column::new().spacing(2);
        let any = !saved.is_empty();
        for style in saved {
            let look = style.style;
            let dash: &'static [f32] = match look.line_style {
                LineStyle::Solid => &[26.0],
                LineStyle::Dashed => &[7.0, 7.0, 7.0],
                LineStyle::Dotted => &[2.0, 2.0, 2.0, 2.0, 2.0, 2.0],
            };
            let sample = iced::widget::Row::with_children(dash.iter().map(|width| {
                iced::widget::container(iced::widget::space())
                    .width(*width)
                    .height(look.normalized_stroke_width().clamp(1.0, 6.0))
                    .style(move |theme: &iced::Theme| {
                        let color = crate::widget::resolve_theme_color(
                            ThemeColor::with_accent(
                                ThemeColorRole::Primary,
                                Some(look.stroke_color.accent),
                                look.stroke_color.shade,
                            ),
                            theme.extended_palette(),
                            theme_accents.as_array(),
                        );
                        iced::widget::container::Style::default().background(color)
                    })
                    .into()
            }))
            .spacing(2.8)
            .width(28);
            list = list.push(
                row![
                    iced::widget::button(
                        row![sample, text(style.name.clone()).size(12)]
                            .spacing(10)
                            .align_y(iced::Alignment::Center),
                    )
                    .width(Length::Fill)
                    .padding([4, 6])
                    .style(|theme, status| style::button::transparent(theme, status, false))
                    .on_press(on_sidebar_message(DrawingMessage::ApplyStyle(
                        style.name.clone()
                    ))),
                    tooltip(
                        iced::widget::button(style::icon_text(style::Icon::Close, 10))
                            .padding([5, 6])
                            .style(|theme, status| style::button::transparent(theme, status, false))
                            .on_press(on_sidebar_message(DrawingMessage::DeleteStyle(style.name))),
                        Some("Delete this saved style (drawings keep their look)"),
                        TooltipPosition::Right,
                    ),
                ]
                .align_y(iced::Alignment::Center),
            );
        }
        let can_save = !self.style_name.trim().is_empty();
        let new = row![
            iced::widget::text_input("Name, e.g. Support", &self.style_name)
                .on_input(move |name| on_sidebar_message(DrawingMessage::StyleNameInput(name)))
                .on_submit_maybe(can_save.then(|| on_sidebar_message(DrawingMessage::SaveStyle)))
                .size(12)
                .padding(4)
                .width(Length::Fill),
            iced::widget::button(text("Save").size(12))
                .padding([4, 10])
                .style(|theme, status| style::button::transparent(theme, status, true))
                .on_press_maybe(can_save.then(|| on_sidebar_message(DrawingMessage::SaveStyle))),
        ]
        .spacing(6)
        .align_y(iced::Alignment::Center);
        let mut view = iced::widget::Column::new().spacing(6).width(250);
        if any {
            view = view.push(
                iced::widget::container(iced::widget::scrollable(list)).max_height(132),
            );
        }
        view.push(new).into()
    }

    fn settings_frame<'a, Message: 'a>(
        &self,
        panel: iced::widget::Column<'a, Message>,
    ) -> Element<'a, Message> {
        iced::widget::opaque(
            iced::widget::container(panel)
                .style(style::chart_toolbar)
                .width(Length::Shrink),
        )
    }

    fn view_object_row<'a, Message>(
        &'a self,
        drawing: &DrawingEntity,
        on_sidebar_message: fn(DrawingMessage) -> Message,
    ) -> iced::widget::Row<'a, Message>
    where
        Message: Clone + 'a + 'static,
    {
        let selected = self.selected_drawings.contains(&drawing.id);
        let object_label = format!("{} #{}", drawing.object.title(), drawing.id.0);

        let toolbar_button = iced::widget::button(
            iced::widget::row![
                iced::widget::text(object_label).size(12),
                iced::widget::space::horizontal(),
                style::icon_text(style::Icon::Cog, 12),
            ]
            .align_y(iced::Alignment::Center),
        )
        .style(move |theme, status| style::button::transparent(theme, status, selected))
        .width(iced::Length::Fill)
        .padding([2, 6])
        .on_press(on_sidebar_message(DrawingMessage::OpenDrawingToolbar(
            drawing.id,
        )));

        let remove_button = iced::widget::button(style::icon_text(style::Icon::TrashBin, 12))
            .style(|theme, status| style::button::cancel(theme, status, false))
            .padding([2, 6]);

        let remove_button = if drawing.locked {
            remove_button
        } else {
            remove_button.on_press(on_sidebar_message(DrawingMessage::DeleteDrawing(
                drawing.id,
            )))
        };
        let lock_button = iced::widget::button(style::icon_text(
            if drawing.locked {
                style::Icon::Locked
            } else {
                style::Icon::Unlocked
            },
            12,
        ))
        .style(move |theme, status| style::button::transparent(theme, status, false))
        .padding([2, 4])
        .on_press(on_sidebar_message(DrawingMessage::ToggleDrawingLock(
            drawing.id,
        )));
        let eye_button = iced::widget::button(style::icon_text(
            style::Icon::visibility(drawing.visible),
            12,
        ))
        .style(move |theme, status| style::button::transparent(theme, status, false))
        .padding([2, 4])
        .on_press(on_sidebar_message(DrawingMessage::ToggleDrawingVisible(
            drawing.id,
        )));

        let bell: Element<'a, Message> = if drawing.alert {
            crate::widget::tool_icon::view(crate::widget::tool_icon::ToolIcon::Bell, true, 14.0)
        } else {
            iced::widget::space::horizontal().width(0).into()
        };
        iced::widget::row![toolbar_button, bell, eye_button, lock_button, remove_button]
            .spacing(4)
            .align_y(iced::Alignment::Center)
            .width(iced::Length::Fill)
    }

    fn view_object_list_sidebar<'a, Message>(
        &'a self,
        composition: &'a ChartComposition,
        on_sidebar_message: fn(DrawingMessage) -> Message,
    ) -> iced::widget::Container<'a, Message>
    where
        Message: Clone + 'a + 'static,
    {
        let header_nav = row![
            iced::widget::space::horizontal(),
            iced::widget::button(style::icon_text(style::Icon::Return, 12))
                .style(|theme, status| style::button::transparent(theme, status, false))
                .on_press(on_sidebar_message(DrawingMessage::ShowToolsPage))
        ];

        let mut content = iced::widget::Column::new()
            .padding(4)
            .spacing(4)
            .push(header_nav)
            .push(iced::widget::rule::horizontal(1.0));

        if self.tick_mode {
            content = content.push(
                iced::widget::text(
                    "Tick drawings last until you leave tick mode or reset its data.",
                )
                .size(style::text_size::SMALL),
            );
        }
        if self.drawings.is_empty() {
            content =
                content.push(iced::widget::text("No drawings").size(style::text_size::SECTION));
        } else {
            let mut grouped: Vec<(Option<PanelId>, Vec<&DrawingEntity>)> = Vec::new();

            for drawing in &self.drawings {
                let panel_id = drawing.object.panel_id();

                if let Some((_, entries)) = grouped
                    .iter_mut()
                    .find(|(group_panel_id, _)| *group_panel_id == panel_id)
                {
                    entries.push(drawing);
                } else {
                    grouped.push((panel_id, vec![drawing]));
                }
            }

            grouped.sort_by_key(|(panel_id, _)| Self::panel_order(composition, *panel_id));

            for (panel_id, drawings) in grouped {
                content = content.push(
                    iced::widget::text(Self::panel_group_title(composition, panel_id))
                        .size(style::text_size::SECTION),
                );

                for drawing in drawings {
                    content = content.push(self.view_object_row(drawing, on_sidebar_message));
                }

                content = content.push(iced::widget::rule::horizontal(1.0));
            }
        }

        let remove_all_button =
            iced::widget::button(iced::widget::text("Remove All").align_x(iced::Alignment::Center))
                .style(|theme, status| style::button::cancel(theme, status, false))
                .width(iced::Length::Fill);

        if !self.drawings.is_empty() {
            content = content.push(row![
                iced::widget::space::horizontal(),
                remove_all_button.on_press(on_sidebar_message(DrawingMessage::DeleteAllDrawings))
            ])
        };

        iced::widget::container(iced::widget::scrollable(content).height(iced::Length::Fill))
            .style(style::chart_sidebar_container)
            .width(OBJECT_LIST_SIDEBAR_WIDTH)
            .height(iced::Length::Fill)
            .padding([4, 6])
    }

    fn view_tools_sidebar<'a, Message>(
        &'a self,
        composition: &'a ChartComposition,
        on_sidebar_message: fn(DrawingMessage) -> Message,
    ) -> iced::widget::Container<'a, Message>
    where
        Message: Clone + 'a,
    {
        use crate::widget::tool_icon::{self, ToolIcon};
        let mut tools = iced::widget::Column::new().spacing(3);

        let icon_button = |icon: Element<'a, Message>, selected: bool, message: Option<Message>| {
            iced::widget::button(iced::widget::container(icon).center_x(iced::Length::Fill))
                .padding([4, 0])
                .style(move |theme, status| style::button::transparent(theme, status, selected))
                .width(iced::Length::Fill)
                .on_press_maybe(message)
        };

        let starred = favorites::all();
        for (slot, group) in ToolGroup::ALL.into_iter().enumerate() {
            let shown = self.group_choice[slot];
            let in_group =
                group.tools().contains(&self.active_tool) || self.open_group == Some(group);
            let many = group.tools().len() > 1;
            let icon = if many {
                tool_icon::view_group(ToolIcon::of(shown), in_group, 22.0)
            } else {
                tool_icon::view(ToolIcon::of(shown), in_group, 22.0)
            };
            // a click picks the group's tool; held (or right click) lists the others
            let look = style::button::transparent(
                &iced::Theme::Dark,
                iced::widget::button::Status::Active,
                in_group,
            );
            let face = iced::widget::container(icon)
                .center_x(iced::Length::Fill)
                .padding([4, 0])
                .width(iced::Length::Fill)
                .style(move |theme: &iced::Theme| {
                    let b = style::button::transparent(
                        theme,
                        iced::widget::button::Status::Active,
                        in_group,
                    );
                    iced::widget::container::Style {
                        background: b.background,
                        border: b.border,
                        text_color: Some(b.text_color),
                        ..Default::default()
                    }
                });
            let _ = look;
            let button = iced::widget::mouse_area(face)
                .on_press(on_sidebar_message(DrawingMessage::GroupPress(group)))
                .on_release(on_sidebar_message(DrawingMessage::GroupRelease(group)))
                .on_right_press(on_sidebar_message(DrawingMessage::GroupMenu(group)))
                .interaction(iced::mouse::Interaction::Pointer);
            let tip = if many {
                group_hint(group)
            } else {
                group.label()
            };
            tools = tools.push(tooltip(button, Some(tip), TooltipPosition::Right));

        }

        let mut bottom = iced::widget::Column::new().spacing(3);
        let magnet_enabled = self.magnet_enabled;
        let magnet_active = self.magnet_active();
        let magnet_button = iced::widget::button(
            iced::widget::container(tool_icon::view(ToolIcon::Magnet, magnet_enabled, 22.0))
                .center_x(iced::Length::Fill),
        )
        .padding([4, 0])
        .style(move |theme, status| {
            style::button::magnet(theme, status, magnet_enabled, magnet_active)
        })
        .width(iced::Length::Fill)
        .on_press(on_sidebar_message(DrawingMessage::ToggleMagnet));
        bottom = bottom.push(tooltip(
            magnet_button,
            Some("Magnet: snap to open / high / low / close"),
            TooltipPosition::Right,
        ));

        let stay = self.stay_in_drawing_mode;
        bottom = bottom.push(tooltip(
            icon_button(
                tool_icon::view(ToolIcon::StayInDrawingMode, stay, 22.0),
                stay,
                Some(on_sidebar_message(DrawingMessage::ToggleStayInDrawingMode)),
            ),
            Some(if stay {
                "Stay in drawing mode: on"
            } else {
                "Stay in drawing mode: off"
            }),
            TooltipPosition::Right,
        ));

        let has = !self.drawings.is_empty();
        let all_locked = has && self.drawings.iter().all(|drawing| drawing.locked);
        bottom = bottom.push(tooltip(
            icon_button(
                style::icon_text(
                    if all_locked {
                        style::Icon::Locked
                    } else {
                        style::Icon::Unlocked
                    },
                    15,
                )
                .into(),
                all_locked,
                has.then(|| on_sidebar_message(DrawingMessage::ToggleLockAll)),
            ),
            Some(if all_locked {
                "Unlock all drawings"
            } else {
                "Lock all drawings"
            }),
            TooltipPosition::Right,
        ));
        let all_hidden = has && self.drawings.iter().all(|drawing| !drawing.visible);
        bottom = bottom.push(tooltip(
            icon_button(
                style::icon_text(style::Icon::visibility(!all_hidden), 15).into(),
                all_hidden,
                has.then(|| on_sidebar_message(DrawingMessage::ToggleHideAll)),
            ),
            Some(if all_hidden {
                "Show all drawings"
            } else {
                "Hide all drawings"
            }),
            TooltipPosition::Right,
        ));
        let indicators = composition.selected_indicators();
        let indicators_hidden = !indicators.is_empty()
            && indicators
                .iter()
                .all(|id| !composition.indicator_shown(*id));
        bottom = bottom.push(tooltip(
            icon_button(
                iced::widget::text(if indicators_hidden { "ƒx̶" } else { "ƒx" })
                    .size(14)
                    .font(style::UI_BOLD)
                    .width(22)
                    .align_x(iced::Alignment::Center)
                    .into(),
                indicators_hidden,
                (!indicators.is_empty())
                    .then(|| on_sidebar_message(DrawingMessage::ToggleAllIndicators)),
            ),
            Some(if indicators_hidden {
                "Show all indicators"
            } else {
                "Hide all indicators"
            }),
            TooltipPosition::Right,
        ));
        bottom = bottom.push(tooltip(
            icon_button(
                tool_icon::view(ToolIcon::Drawings, false, 22.0),
                false,
                Some(on_sidebar_message(DrawingMessage::ShowObjectListPage)),
            ),
            Some("Object tree: every drawing, lock / hide / delete"),
            TooltipPosition::Right,
        ));
        bottom = bottom.push(tooltip(
            icon_button(
                tool_icon::view(ToolIcon::Trash, false, 22.0),
                false,
                has.then(|| on_sidebar_message(DrawingMessage::DeleteAllDrawings)),
            ),
            Some("Remove drawings (locked ones stay)"),
            TooltipPosition::Right,
        ));

        let column = iced::widget::column![
            iced::widget::scrollable(tools)
                .direction(iced::widget::scrollable::Direction::Vertical(
                    iced::widget::scrollable::Scrollbar::new()
                        .width(0)
                        .scroller_width(0),
                ))
                .height(iced::Length::Fill),
            bottom,
        ]
        .spacing(6)
        .height(iced::Length::Fill);

        // the starred tools in a bar of their own beside the groups, one click each: nothing in
        // the first bar moves when one is added. It folds to a slim strip.
        let open = favorites::open();
        let fold = |face: Element<'a, Message>, tip: &'static str| {
            tooltip(
                iced::widget::button(face)
                    .padding(0)
                    .style(|theme, status| style::button::transparent(theme, status, false))
                    .on_press(on_sidebar_message(DrawingMessage::ToggleFavoritesBar)),
                Some(tip),
                TooltipPosition::Right,
            )
        };
        let (bar, width): (Element<'a, Message>, f32) = if open {
            let star = if starred.is_empty() {
                style::icon_text(style::Icon::Star, 11)
            } else {
                style::icon_text(style::Icon::StarFilled, 11).color(STAR)
            };
            let head = fold(
                iced::widget::container(
                    iced::widget::row![star, iced::widget::text("\u{2039}").size(15)]
                        .spacing(4)
                        .align_y(iced::Alignment::Center),
                )
                .center_x(iced::Length::Fill)
                .center_y(30)
                .into(),
                if starred.is_empty() {
                    "Favorites: hold a group's button, then click the star beside a tool  (click here: fold)"
                } else {
                    "Favorites  (click: fold)"
                },
            );
            let tools = starred.into_iter().enumerate().map(|(index, tool)| {
                let selected = self.active_tool == tool;
                let button = iced::widget::mouse_area(icon_button(
                    tool_icon::view(ToolIcon::of(tool), selected, 22.0),
                    selected,
                    Some(on_sidebar_message(DrawingMessage::SelectTool(tool))),
                ))
                .on_right_press(on_sidebar_message(DrawingMessage::ToggleFavorite(tool)));
                let key = if index < 9 {
                    format!("  Alt+{}", index + 1)
                } else {
                    String::new()
                };
                crate::widget::tooltip_text(
                    button,
                    format!(
                        "{}{key}  (drag: move, right-click: remove from favorites)",
                        tool.label()
                    ),
                    TooltipPosition::Right,
                )
            });
            let list = column_drag::Column::with_children(tools)
                .width(iced::Length::Fill)
                .spacing(3)
                .drag_anywhere()
                .on_drag(move |event| on_sidebar_message(DrawingMessage::MoveFavorite(event)));
            // more tools than fit: the wheel scrolls them, the star stays
            let list = iced::widget::scrollable(list)
                .direction(iced::widget::scrollable::Direction::Vertical(
                    iced::widget::scrollable::Scrollbar::new()
                        .width(2)
                        .scroller_width(2),
                ))
                .height(iced::Length::Fill);
            (
                iced::widget::column![head, list].spacing(3).into(),
                FAVORITES_WIDTH,
            )
        } else {
            let strip = fold(
                iced::widget::container(iced::widget::text("\u{203a}").size(15))
                    .center_x(iced::Length::Fill)
                    .center_y(iced::Length::Fill)
                    .into(),
                "Show the favorite tools",
            );
            (strip, FAVORITES_FOLDED_WIDTH)
        };

        // the caller's padding goes around both bars
        let inner = SIDEBAR_WIDTH - 2.0 * DRAWING_SIDEBAR_PADDING;
        iced::widget::container(
            iced::widget::row![
                iced::widget::container(column).width(inner),
                iced::widget::rule::vertical(1.0).style(style::split_ruler),
                iced::widget::container(bar)
                    .width(iced::Length::Fill)
                    .height(iced::Length::Fill),
            ]
            .spacing(3),
        )
        .style(style::chart_sidebar_container)
        .width(SIDEBAR_WIDTH + width)
        .height(iced::Length::Fill)
    }

    pub fn snapshot(&self) -> DrawingSnapshot<'_> {
        DrawingSnapshot::new(
            self.active_tool,
            self.magnet_enabled,
            &self.drawings,
            &self.selected_drawings,
            self.drawing_draft(),
            self.measure,
        )
    }

    pub(super) fn handle_widget_drawing_event(
        &mut self,
        event: KlineWidgetDrawingEvent,
        settings: &DrawingSettings,
    ) -> DrawingUpdate {
        self.stay_in_drawing_mode = settings.stay_in_drawing_mode;
        match event {
            KlineWidgetDrawingEvent::MagnetModifierChanged(active) => {
                if self.magnet_modifier_active != active {
                    self.magnet_modifier_active = active;
                    DrawingUpdate::StateOnly
                } else {
                    DrawingUpdate::None
                }
            }
            KlineWidgetDrawingEvent::Selected(selected) => {
                if self.select_drawing(selected) {
                    DrawingUpdate::Visual
                } else {
                    DrawingUpdate::None
                }
            }
            KlineWidgetDrawingEvent::MarqueeSelected(selected) => {
                if self.select_drawings(selected) {
                    DrawingUpdate::Visual
                } else {
                    DrawingUpdate::None
                }
            }
            KlineWidgetDrawingEvent::AnchorPressed(anchor) => {
                let finish_tool = |tools: &mut Self| {
                    if !settings.stay_in_drawing_mode {
                        tools.active_tool = DrawingTool::Cursor;
                    }
                };
                if let DrawingInteraction::Drafting(draft @ DrawingDraft::Points { .. }) =
                    &mut self.interaction
                {
                    if !(anchor.x.is_valid() && anchor.x.is_time() != self.tick_mode) {
                        return DrawingUpdate::None;
                    }
                    return match draft.push_point(anchor) {
                        Some(true) => {
                            let draft = self.take_draft();
                            match draft.and_then(DrawingDraft::finish_points) {
                                Some((object, style)) => {
                                    self.push_drawing(object, style);
                                    finish_tool(self);
                                    DrawingUpdate::AtomicEdit
                                }
                                None => DrawingUpdate::Visual,
                            }
                        }
                        _ => DrawingUpdate::Visual,
                    };
                }
                if self.drawing_draft().is_some() {
                    if self.commit_drawing_draft(anchor).is_some() {
                        finish_tool(self);
                        DrawingUpdate::AtomicEdit
                    } else {
                        DrawingUpdate::None
                    }
                } else {
                    let started = self.start_drawing_from_anchor(anchor, settings);
                    let committed = started && self.drawing_draft().is_none();
                    if committed {
                        finish_tool(self);
                    }

                    if committed {
                        DrawingUpdate::AtomicEdit
                    } else if started {
                        DrawingUpdate::Visual
                    } else {
                        DrawingUpdate::None
                    }
                }
            }
            KlineWidgetDrawingEvent::AnchorMoved(anchor) => {
                if self.update_drawing_draft_anchor(anchor) {
                    DrawingUpdate::Visual
                } else {
                    DrawingUpdate::None
                }
            }
            KlineWidgetDrawingEvent::DragStarted {
                id,
                target,
                operation,
                anchor,
            } => {
                if self.start_drawing_drag(id, target, operation, anchor) {
                    DrawingUpdate::GestureStarted {
                        visual_changed: matches!(operation, DrawingDragOperation::Copy),
                    }
                } else {
                    DrawingUpdate::None
                }
            }
            KlineWidgetDrawingEvent::DragMoved { id, target, anchor } => {
                if self.update_drawing_drag(id, target, anchor) {
                    DrawingUpdate::GestureUpdated
                } else {
                    DrawingUpdate::None
                }
            }
            KlineWidgetDrawingEvent::DragFinished { id } => {
                if self.finish_drawing_drag(id) {
                    DrawingUpdate::GestureFinished {
                        visual_changed: true,
                    }
                } else {
                    DrawingUpdate::None
                }
            }
            KlineWidgetDrawingEvent::MeasureClick(anchor) => {
                if self.measure_click(anchor) {
                    DrawingUpdate::Visual
                } else {
                    DrawingUpdate::None
                }
            }
            KlineWidgetDrawingEvent::MeasureMove(anchor) => {
                if self.measure_move(anchor) {
                    DrawingUpdate::Visual
                } else {
                    DrawingUpdate::None
                }
            }
            KlineWidgetDrawingEvent::MeasureCanceled => {
                if self.measure.take().is_some() {
                    DrawingUpdate::Visual
                } else {
                    DrawingUpdate::None
                }
            }
            KlineWidgetDrawingEvent::DraftCanceled => {
                // a free-length tool (path, Wyckoff) with enough points: the right click finishes it
                if self.finish_draft_early(settings) {
                    return DrawingUpdate::AtomicEdit;
                }
                if self.cancel_drawing_draft() {
                    DrawingUpdate::Visual
                } else if self.active_tool != DrawingTool::Cursor {
                    // a right click with a tool picked and nothing being drawn: put the tool
                    // down (back to the cursor), as Photoshop's Escape
                    self.open_group = None;
                    self.select_tool(DrawingTool::Cursor);
                    DrawingUpdate::Visual
                } else {
                    DrawingUpdate::None
                }
            }
        }
    }

    pub fn handle_escape(&mut self) -> DrawingUpdate {
        if self.set_sidebar_page(SidebarPage::Tools) {
            return DrawingUpdate::Visual;
        }

        if self.active_drag_any().is_some() {
            self.selected_drawings.clear();
            self.interaction = DrawingInteraction::Idle;
            return DrawingUpdate::GestureFinished {
                visual_changed: true,
            };
        }

        if self.measure.take().is_some() {
            return DrawingUpdate::Visual;
        }

        if self
            .drawing_draft()
            .is_some_and(DrawingDraft::can_finish_early)
        {
            if let Some((object, style)) = self.take_draft().and_then(DrawingDraft::finish_points) {
                self.push_drawing(object, style);
                self.active_tool = DrawingTool::Cursor;
                return DrawingUpdate::AtomicEdit;
            }
        }

        if self.settings_open {
            self.settings_open = false;
            return DrawingUpdate::Visual;
        }

        if self.cancel_drawing_draft() {
            return DrawingUpdate::Visual;
        }

        if self.select_drawing(None) {
            return DrawingUpdate::Visual;
        }

        if self.select_tool(DrawingTool::Cursor) {
            return DrawingUpdate::Visual;
        }

        DrawingUpdate::None
    }

    pub fn drawing_draft(&self) -> Option<&DrawingDraft> {
        match &self.interaction {
            DrawingInteraction::Drafting(draft) => Some(draft),
            DrawingInteraction::Idle | DrawingInteraction::Dragging(_) => None,
        }
    }

    fn select_drawing(&mut self, selected: Option<DrawingId>) -> bool {
        self.fib_input = None;
        let ids = selected.into_iter().collect::<Vec<_>>();
        self.select_drawings(ids)
    }

    fn select_drawings(&mut self, selected: Vec<DrawingId>) -> bool {
        if selected
            .iter()
            .any(|id| !self.drawings.iter().any(|drawing| drawing.id == *id))
        {
            return false;
        }

        if self.selected_drawings == selected {
            return false;
        }

        self.selected_drawings = selected;
        self.clear_drag();
        true
    }

    fn remove_selected_drawing(&mut self) -> bool {
        let ids = self.selected_drawings.clone();
        if ids.is_empty() {
            return false;
        }

        let mut changed = false;
        let mut retained = Vec::new();
        for id in ids {
            if self.remove_drawing(id) {
                changed = true;
            } else if self.drawing_index(id).is_some() {
                retained.push(id);
            }
        }

        self.selected_drawings = retained;
        changed
    }

    fn update_selected_style(
        &mut self,
        change: DrawingStyleChange,
        settings: &mut DrawingSettings,
    ) -> bool {
        let capabilities = self.selection_capabilities();
        if !capabilities.has_editable() {
            return false;
        }

        let mut changed_tools = Vec::new();
        let mut changed = false;

        for index in self.selected_editable_indices() {
            if !change.applies_to(&self.drawings[index].object) {
                continue;
            }

            let tool = self.drawings[index].object.tool();
            let drawing = &mut self.drawings[index];
            if change.apply_to(&mut drawing.style, &drawing.object) {
                changed = true;
                if !changed_tools.contains(&tool) {
                    changed_tools.push(tool);
                }
            }
        }

        for tool in changed_tools {
            let mut default_style = settings.style_defaults.style_for(tool);
            let reset = match change {
                DrawingStyleChange::FibReset => {
                    default_style.fib.levels = tool.default_style().fib.levels;
                    true
                }
                _ => false,
            };
            if reset || change.apply(&mut default_style) {
                settings.style_defaults.set_style(tool, default_style);
            }
        }

        changed
    }

    /// A saved style on the selected drawings, and on the next ones of the same tools.
    fn apply_saved_style(&mut self, name: &str, settings: &mut DrawingSettings) -> bool {
        let Some(saved) = styles::find(name) else {
            return false;
        };
        let indices: Vec<usize> = self.selected_editable_indices().into_iter().collect();
        let mut changed = false;
        for index in indices {
            let drawing = &mut self.drawings[index];
            let (tool, before) = (drawing.object.tool(), drawing.style);
            saved.apply(tool, &mut drawing.style);
            changed |= drawing.style != before;
            settings.style_defaults.set_style(tool, drawing.style);
        }
        changed
    }

    fn update_selected_object(
        &mut self,
        change: DrawingObjectChange,
        settings: &mut DrawingSettings,
    ) -> bool {
        let mut has_compatible_drawing = false;
        let mut object_changed = false;

        for index in self.selected_editable_indices() {
            let current_changed = match change.clone() {
                DrawingObjectChange::Text(new_text) => {
                    if let DrawingObject::Points { kind, text, .. } =
                        &mut self.drawings[index].object
                        && kind.has_text()
                    {
                        has_compatible_drawing = true;
                        let changed = *text != new_text;
                        *text = new_text;
                        changed
                    } else {
                        false
                    }
                }
                DrawingObjectChange::HorizontalLineRay(ray) => {
                    if let DrawingObject::HorizontalLine { ray: current, .. } =
                        &mut self.drawings[index].object
                    {
                        has_compatible_drawing = true;
                        let changed = *current != ray;
                        *current = ray;
                        changed
                    } else {
                        false
                    }
                }
                DrawingObjectChange::BoxExtendRight(extend_right) => {
                    if let DrawingObject::Box {
                        extend_right: current,
                        ..
                    } = &mut self.drawings[index].object
                    {
                        has_compatible_drawing = true;
                        let changed = *current != extend_right;
                        *current = extend_right;
                        changed
                    } else {
                        false
                    }
                }
            };

            object_changed |= current_changed;
        }

        if !has_compatible_drawing {
            return false;
        }

        let default_changed = match change {
            DrawingObjectChange::Text(_) => false,
            DrawingObjectChange::HorizontalLineRay(ray) => {
                let changed = settings.horizontal_line_ray != ray;
                settings.horizontal_line_ray = ray;
                changed
            }
            DrawingObjectChange::BoxExtendRight(extend_right) => {
                let changed = settings.box_extend_right != extend_right;
                settings.box_extend_right = extend_right;
                changed
            }
        };

        object_changed || default_changed
    }

    pub fn remove_drawing(&mut self, id: DrawingId) -> bool {
        let Some(index) = self.drawings.iter().position(|drawing| drawing.id == id) else {
            return false;
        };

        if self.drawings[index].locked {
            return false;
        }

        self.drawings.remove(index);

        self.selected_drawings.retain(|selected| *selected != id);

        if matches!(self.interaction, DrawingInteraction::Dragging(ref drag) if drag.dragged.iter().any(|d| d.id == id))
        {
            self.interaction = DrawingInteraction::Idle;
        }

        true
    }

    fn remove_all_drawings(&mut self) -> bool {
        if self.drawings.is_empty()
            && matches!(self.interaction, DrawingInteraction::Idle)
            && self.selected_drawings.is_empty()
        {
            return false;
        }

        // locked drawings stay, as on TradingView
        self.drawings.retain(|drawing| drawing.locked);
        self.selected_drawings.clear();
        self.interaction = DrawingInteraction::Idle;
        true
    }

    fn start_drawing_from_anchor(
        &mut self,
        anchor: DrawingAnchor,
        settings: &DrawingSettings,
    ) -> bool {
        if !self.accepts_anchor(anchor) {
            return false;
        }
        if let Some(kind) = self.active_tool.points_kind() {
            let style = settings.style_defaults.style_for(self.active_tool);
            let draft = DrawingDraft::Points {
                kind,
                points: vec![anchor],
                current: anchor,
                style,
            };
            if kind.required() == Some(1) {
                // text: placed on the click, then edited in its toolbar
                if let Some((object, style)) = draft.finish_points() {
                    self.push_drawing(object, style);
                    self.settings_open = false;
                }
            } else {
                self.interaction = DrawingInteraction::Drafting(draft);
                self.selected_drawings.clear();
            }
            return true;
        }
        match self.active_tool {
            DrawingTool::Cursor | DrawingTool::Measure => false,
            DrawingTool::Trendline | DrawingTool::Ray | DrawingTool::ExtendedLine => {
                self.interaction = DrawingInteraction::Drafting(DrawingDraft::Trendline {
                    start: anchor,
                    current: anchor,
                    style: settings.style_defaults.style_for(self.active_tool),
                });
                self.selected_drawings.clear();
                true
            }
            DrawingTool::LongPosition | DrawingTool::ShortPosition
                if data::chart::kline::drawing::has_position_defaults() =>
            {
                // A-Backtest / TradingView: one click places the whole box (default stop and
                // width); its handles adjust TP / SL / width after
                let Some(kind) = self.active_tool.levels_kind() else {
                    return false;
                };
                let draft = DrawingDraft::Levels {
                    start: anchor,
                    current: anchor,
                    style: settings.style_defaults.style_for(self.active_tool),
                    kind,
                };
                let Some((object, style)) = draft.try_commit(anchor) else {
                    return false;
                };
                let id = self.push_drawing(object, style);
                self.selected_drawings = vec![id];
                if !settings.stay_in_drawing_mode {
                    self.active_tool = DrawingTool::Cursor;
                }
                true
            }
            DrawingTool::FibRetracement
            | DrawingTool::LongPosition
            | DrawingTool::ShortPosition => {
                let Some(kind) = self.active_tool.levels_kind() else {
                    return false;
                };
                self.interaction = DrawingInteraction::Drafting(DrawingDraft::Levels {
                    start: anchor,
                    current: anchor,
                    style: settings.style_defaults.style_for(self.active_tool),
                    kind,
                });
                self.selected_drawings.clear();
                true
            }
            DrawingTool::Box => {
                self.interaction = DrawingInteraction::Drafting(DrawingDraft::Box {
                    start: anchor,
                    current: anchor,
                    style: settings.style_defaults.style_for(DrawingTool::Box),
                    extend_right: settings.box_extend_right,
                });
                self.selected_drawings.clear();
                true
            }
            DrawingTool::HorizontalLine => {
                let object = DrawingObject::HorizontalLine {
                    panel_id: anchor.panel_id,
                    y_unit: anchor.y_unit,
                    x: anchor.x,
                    ray: settings.horizontal_line_ray,
                };
                self.push_drawing(
                    object,
                    settings
                        .style_defaults
                        .style_for(DrawingTool::HorizontalLine),
                );
                true
            }
            DrawingTool::VerticalLine => {
                let object = DrawingObject::VerticalLine { x: anchor.x };
                self.push_drawing(
                    object,
                    settings.style_defaults.style_for(DrawingTool::VerticalLine),
                );
                true
            }
            DrawingTool::HorizontalRay => {
                let object = DrawingObject::HorizontalLine {
                    panel_id: anchor.panel_id,
                    y_unit: anchor.y_unit,
                    x: anchor.x,
                    ray: true,
                };
                self.push_drawing(
                    object,
                    settings
                        .style_defaults
                        .style_for(DrawingTool::HorizontalLine),
                );
                true
            }
            // multi-point tools start above
            _ => false,
        }
    }

    fn update_drawing_draft_anchor(&mut self, anchor: DrawingAnchor) -> bool {
        if !self.accepts_anchor(anchor) {
            return false;
        }
        let DrawingInteraction::Drafting(draft) = &mut self.interaction else {
            return false;
        };

        draft.update_anchor(anchor)
    }

    fn commit_drawing_draft(&mut self, end: DrawingAnchor) -> Option<DrawingId> {
        if !self.accepts_anchor(end) {
            return None;
        }
        let draft = self.take_draft()?;
        let (object, style) = draft.try_commit(end)?;

        Some(self.push_drawing(object, style))
    }

    fn finish_draft_early(&mut self, settings: &DrawingSettings) -> bool {
        if !self
            .drawing_draft()
            .is_some_and(DrawingDraft::can_finish_early)
        {
            return false;
        }
        let Some((object, style)) = self.take_draft().and_then(DrawingDraft::finish_points) else {
            return false;
        };
        self.push_drawing(object, style);
        if !settings.stay_in_drawing_mode {
            self.active_tool = DrawingTool::Cursor;
        }
        true
    }

    fn cancel_drawing_draft(&mut self) -> bool {
        if !matches!(self.interaction, DrawingInteraction::Drafting(_)) {
            return false;
        }

        self.interaction = DrawingInteraction::Idle;
        true
    }

    pub(super) fn prune_panel_drawings(&mut self, panel_id: PanelId) -> bool {
        let before = self.drawings.len() + self.inactive_drawings.len();
        self.drawings
            .retain(|drawing| !drawing.belongs_to_panel(panel_id));
        self.inactive_drawings
            .retain(|drawing| !drawing.belongs_to_panel(panel_id));
        let drawings_pruned = before != self.drawings.len() + self.inactive_drawings.len();

        let mut changed = drawings_pruned;

        let selection_pruned = !self.selected_drawings.is_empty()
            && self
                .selected_drawings
                .iter()
                .any(|id| self.drawing_index(*id).is_none());
        if selection_pruned {
            let kept = self
                .selected_drawings
                .iter()
                .filter(|id| self.drawing_index(**id).is_some())
                .copied()
                .collect();
            self.selected_drawings = kept;
            changed = true;
        }

        if self
            .active_drag_any()
            .map(|drag| {
                drag.dragged
                    .iter()
                    .any(|d| self.drawing_index(d.id).is_none())
            })
            .unwrap_or(false)
        {
            self.interaction = DrawingInteraction::Idle;
            changed = true;
        }

        if self
            .drawing_draft()
            .map(|draft| draft.belongs_to_panel(panel_id))
            .unwrap_or(false)
        {
            self.interaction = DrawingInteraction::Idle;
            changed = true;
        }

        if self
            .measure
            .map(|measure| measure.state().panel_id == panel_id)
            .unwrap_or(false)
        {
            self.measure = None;
            changed = true;
        }

        changed
    }

    fn measure_click(&mut self, anchor: DrawingAnchor) -> bool {
        if !self.accepts_anchor(anchor) {
            return false;
        }
        match self.measure {
            None => {
                self.measure = Some(DrawingMeasure::Pending(MeasureState {
                    panel_id: anchor.panel_id,
                    start: anchor,
                    end: anchor,
                }));
                true
            }
            Some(DrawingMeasure::Pending(state)) => {
                self.measure = Some(DrawingMeasure::Committed(MeasureState {
                    panel_id: state.panel_id,
                    start: state.start,
                    end: anchor,
                }));
                if self.active_tool == DrawingTool::Measure {
                    self.active_tool = DrawingTool::Cursor;
                }
                true
            }
            Some(DrawingMeasure::Committed(_)) => {
                self.measure = None;
                true
            }
        }
    }

    fn measure_move(&mut self, anchor: DrawingAnchor) -> bool {
        if !self.accepts_anchor(anchor) {
            return false;
        }
        let Some(DrawingMeasure::Pending(state)) = self.measure else {
            return false;
        };

        self.measure = Some(DrawingMeasure::Pending(MeasureState {
            panel_id: state.panel_id,
            start: state.start,
            end: anchor,
        }));
        true
    }

    fn open_drawing_toolbar(&mut self, id: DrawingId) -> bool {
        self.select_drawing(Some(id))
    }

    fn set_sidebar_page(&mut self, page: SidebarPage) -> bool {
        if self.sidebar_page == page {
            return false;
        }

        self.sidebar_page = page;
        true
    }

    fn panel_order(composition: &ChartComposition, panel_id: Option<PanelId>) -> usize {
        panel_id
            .and_then(|panel_id| {
                composition
                    .panels
                    .iter()
                    .position(|panel| panel.id == panel_id)
            })
            .unwrap_or(usize::MAX)
    }

    fn panel_group_title(composition: &ChartComposition, panel_id: Option<PanelId>) -> String {
        let Some(panel_id) = panel_id else {
            return "All Panels".to_string();
        };
        if panel_id.is_main() {
            return "Main".to_string();
        }

        composition
            .panel(panel_id)
            .and_then(|panel| panel.title.as_deref())
            .filter(|title| !title.is_empty())
            .unwrap_or("Unavailable panel")
            .to_string()
    }

    fn start_drawing_drag(
        &mut self,
        id: DrawingId,
        target: DrawingDragTarget,
        operation: DrawingDragOperation,
        anchor: DrawingAnchor,
    ) -> bool {
        if !self.accepts_anchor(anchor) {
            return false;
        }
        let Some(index) = self.drawing_index(id) else {
            self.clear_drag();
            return false;
        };

        let drawing = &self.drawings[index];
        if drawing.locked || !drawing.visible {
            self.clear_drag();
            return false;
        }

        let copy = matches!(operation, DrawingDragOperation::Copy);
        let selection_before_copy = copy.then(|| self.selected_drawings.clone());
        // a copy drag of a drawing outside the selection copies that drawing only
        let dragged = if matches!(target, DrawingDragTarget::Translate)
            && (!copy || self.selected_drawings.contains(&id))
        {
            let mut ids = vec![id];
            for selected in &self.selected_drawings {
                if *selected == id {
                    continue;
                }
                if let Some(index) = self.drawing_index(*selected)
                    && self.drawings[index].object.panel_id() == Some(anchor.panel_id)
                {
                    ids.push(*selected);
                }
            }
            ids
        } else {
            vec![id]
        };

        let mut dragged = dragged
            .into_iter()
            .filter_map(|dragged_id| {
                self.drawing_index(dragged_id).and_then(|index| {
                    let drawing = &self.drawings[index];
                    (!drawing.locked && drawing.visible).then(|| DraggedDrawing {
                        id: dragged_id,
                        origin_object: drawing.object.clone(),
                    })
                })
            })
            .collect::<Vec<_>>();

        if dragged.is_empty() {
            self.clear_drag();
            return false;
        }

        if matches!(operation, DrawingDragOperation::Copy) {
            for dragged in &mut dragged {
                let Some(index) = self.drawing_index(dragged.id) else {
                    self.clear_drag();
                    return false;
                };
                let mut copy = self.drawings[index].clone();
                let copy_id = self.allocate_drawing_id();
                copy.id = copy_id;
                self.drawings.push(copy);
                dragged.id = copy_id;
            }
        }

        self.selected_drawings = dragged.iter().map(|d| d.id).collect();
        self.interaction = DrawingInteraction::Dragging(DrawingDragState {
            controller_id: id,
            target,
            origin_anchor: anchor,
            dragged,
            selection_before_copy,
        });
        true
    }

    fn update_drawing_drag(
        &mut self,
        id: DrawingId,
        target: DrawingDragTarget,
        anchor: DrawingAnchor,
    ) -> bool {
        if !self.accepts_anchor(anchor) {
            return false;
        }
        let Some(drag_state) = self.active_drag(id).cloned() else {
            return false;
        };

        if drag_state.target != target {
            return false;
        }

        if matches!(
            target,
            DrawingDragTarget::Translate | DrawingDragTarget::Handle(_)
        ) && anchor.panel_id != drag_state.origin_anchor.panel_id
        {
            return false;
        }

        let mut changed = false;

        match target {
            DrawingDragTarget::Translate => {
                for dragged in &drag_state.dragged {
                    let Some(index) = self.drawing_index(dragged.id) else {
                        self.clear_drag();
                        return false;
                    };
                    if self.drawings[index].locked {
                        self.clear_drag();
                        return false;
                    }
                    let Some(moved) = dragged
                        .origin_object
                        .translated(drag_state.origin_anchor, anchor)
                    else {
                        return false;
                    };
                    if self.drawings[index].object != moved {
                        self.drawings[index].object = moved;
                        changed = true;
                    }
                }
            }
            DrawingDragTarget::Handle(handle) => {
                let Some(primary) = drag_state.dragged.iter().find(|d| d.id == id) else {
                    self.clear_drag();
                    return false;
                };
                let Some(index) = self.drawing_index(id) else {
                    self.clear_drag();
                    return false;
                };
                if self.drawings[index].locked {
                    self.clear_drag();
                    return false;
                }
                let Some(edited) =
                    primary
                        .origin_object
                        .handle_dragged(handle, drag_state.origin_anchor, anchor)
                else {
                    return false;
                };
                if self.drawings[index].object != edited {
                    self.drawings[index].object = edited;
                    changed = true;
                }
            }
        }

        if changed {
            self.selected_drawings = drag_state.dragged.iter().map(|d| d.id).collect();
        }
        changed
    }

    fn finish_drawing_drag(&mut self, id: DrawingId) -> bool {
        let DrawingInteraction::Dragging(drag) = &self.interaction else {
            return false;
        };
        if drag.controller_id != id {
            return false;
        }
        let drag = drag.clone();
        self.interaction = DrawingInteraction::Idle;
        // Ctrl + click (no move): select / deselect instead of leaving a copy on top
        if let Some(mut selection) = drag.selection_before_copy {
            let moved = drag.dragged.iter().any(|dragged| {
                self.drawing_index(dragged.id)
                    .is_some_and(|index| self.drawings[index].object != dragged.origin_object)
            });
            if !moved {
                let copies: Vec<DrawingId> = drag.dragged.iter().map(|d| d.id).collect();
                self.drawings
                    .retain(|drawing| !copies.contains(&drawing.id));
                if let Some(at) = selection.iter().position(|selected| *selected == id) {
                    selection.remove(at);
                } else {
                    selection.push(id);
                }
                self.selected_drawings = selection;
            }
        }
        true
    }

    fn select_tool(&mut self, tool: DrawingTool) -> bool {
        if self.active_tool == tool {
            return false;
        }

        self.active_tool = tool;
        self.interaction = DrawingInteraction::Idle;
        self.measure = None;
        true
    }

    fn drawing_index(&self, id: DrawingId) -> Option<usize> {
        self.drawings.iter().position(|drawing| drawing.id == id)
    }

    fn active_drag(&self, id: DrawingId) -> Option<&DrawingDragState> {
        match &self.interaction {
            DrawingInteraction::Dragging(drag) if drag.controller_id == id => Some(drag),
            DrawingInteraction::Idle
            | DrawingInteraction::Drafting(_)
            | DrawingInteraction::Dragging(_) => None,
        }
    }

    fn active_drag_any(&self) -> Option<&DrawingDragState> {
        match &self.interaction {
            DrawingInteraction::Dragging(drag) => Some(drag),
            DrawingInteraction::Idle | DrawingInteraction::Drafting(_) => None,
        }
    }

    fn clear_drag(&mut self) -> bool {
        if !matches!(self.interaction, DrawingInteraction::Dragging(_)) {
            return false;
        }

        self.interaction = DrawingInteraction::Idle;
        true
    }

    fn take_draft(&mut self) -> Option<DrawingDraft> {
        match std::mem::replace(&mut self.interaction, DrawingInteraction::Idle) {
            DrawingInteraction::Drafting(draft) => Some(draft),
            interaction => {
                self.interaction = interaction;
                None
            }
        }
    }

    /// The visible drawings whose bell is on.
    pub fn alert_drawings(&self) -> impl Iterator<Item = &DrawingEntity> {
        self.drawings
            .iter()
            .filter(|drawing| drawing.alert && drawing.visible && alertable(&drawing.object))
    }

    fn push_drawing(&mut self, object: DrawingObject, style: DrawingStyle) -> DrawingId {
        let id = self.allocate_drawing_id();

        self.drawings.push(DrawingEntity {
            id,
            object,
            style,
            locked: false,
            visible: true,
            alert: false,
            alert_line: false,
        });

        self.selected_drawings = vec![id];
        self.interaction = DrawingInteraction::Idle;
        id
    }

    /// Right click → "Add alert at …": a horizontal alert line at the anchor's price, bell on.
    pub fn add_alert_line(&mut self, panel_id: PanelId, y_unit: YUnit, x: DrawingX) -> DrawingId {
        let mut style = DrawingTool::HorizontalLine.default_style();
        style.line_style = LineStyle::Dashed;
        let id = self.push_drawing(
            DrawingObject::HorizontalLine {
                panel_id,
                y_unit,
                x,
                ray: false,
            },
            style,
        );
        if let Some(drawing) = self.drawings.last_mut() {
            drawing.alert = true;
            drawing.alert_line = true;
        }
        self.selected_drawings.clear();
        id
    }

    /// A plain horizontal line (right click > Horizontal line at …).
    pub fn add_horizontal_line(
        &mut self,
        panel_id: PanelId,
        y_unit: YUnit,
        x: DrawingX,
    ) -> DrawingId {
        let style = DrawingTool::HorizontalLine.default_style();
        let id = self.push_drawing(
            DrawingObject::HorizontalLine {
                panel_id,
                y_unit,
                x,
                ray: false,
            },
            style,
        );
        self.selected_drawings.clear();
        id
    }

    /// Every alert line of this chart (on or off).
    pub fn alert_lines(&self) -> impl Iterator<Item = &DrawingEntity> {
        self.drawings.iter().filter(|drawing| drawing.alert_line)
    }

    /// Turn an alert line on / off; false when nothing changed.
    pub fn set_alert(&mut self, id: DrawingId, on: bool) -> bool {
        match self.drawing_index(id) {
            Some(index) if self.drawings[index].alert != on => {
                self.drawings[index].alert = on;
                true
            }
            _ => false,
        }
    }

    /// Remove an alert line (its menu, Alert settings), locked or not; false when it was not there.
    pub fn remove_alert_line(&mut self, id: DrawingId) -> bool {
        let before = self.drawings.len();
        self.drawings
            .retain(|drawing| !(drawing.id == id && drawing.alert_line));
        if self.drawings.len() == before {
            return false;
        }
        self.selected_drawings.retain(|selected| *selected != id);
        if matches!(self.interaction, DrawingInteraction::Dragging(ref drag) if drag.dragged.iter().any(|d| d.id == id))
        {
            self.interaction = DrawingInteraction::Idle;
        }
        true
    }

    /// The selected drawings are all alert lines: (any, all on).
    pub fn selected_alert_lines(&self) -> Option<bool> {
        let selected: Vec<_> = self
            .selected_drawings
            .iter()
            .filter_map(|id| self.drawing_index(*id))
            .map(|index| &self.drawings[index])
            .collect();
        (!selected.is_empty() && selected.iter().all(|drawing| drawing.alert_line))
            .then(|| selected.iter().all(|drawing| drawing.alert))
    }

    /// Test hook: add a drawing without selecting it.
    pub(super) fn debug_push(&mut self, object: DrawingObject, style: DrawingStyle) {
        self.push_drawing(object, style);
        self.selected_drawings.clear();
    }

    /// Test hook: a finished measurement between two points.
    pub(super) fn debug_measure(&mut self, start: DrawingAnchor, end: DrawingAnchor) {
        self.measure = Some(DrawingMeasure::Committed(MeasureState {
            panel_id: start.panel_id,
            start,
            end,
        }));
    }

    /// Test hook: bells on for every drawing that can alert, the first one selected.
    pub(super) fn debug_bells(&mut self) {
        for drawing in &mut self.drawings {
            drawing.alert = alertable(&drawing.object);
        }
        if let Some(first) = self.drawings.first() {
            self.selected_drawings = vec![first.id];
        }
    }

    pub(super) fn debug_select_first_with_settings(&mut self) {
        if let Some(first) = self.drawings.first() {
            self.selected_drawings = vec![first.id];
            self.settings_open = true;
        }
    }

    fn allocate_drawing_id(&mut self) -> DrawingId {
        let id = DrawingId(self.next_drawing_id.max(1));
        self.next_drawing_id = self.next_drawing_id.wrapping_add(1).max(1);
        id
    }
}

impl DrawingTools {
    pub(super) const fn compact_sidebar_width() -> f32 {
        SIDEBAR_WIDTH + FAVORITES_FOLDED_WIDTH
    }

    pub(super) fn sidebar_width(&self) -> f32 {
        match self.sidebar_page {
            SidebarPage::Tools if favorites::open() => SIDEBAR_WIDTH + FAVORITES_WIDTH,
            SidebarPage::Tools => SIDEBAR_WIDTH + FAVORITES_FOLDED_WIDTH,
            SidebarPage::ObjectList => OBJECT_LIST_SIDEBAR_WIDTH,
        }
    }
}

/// "Lines  (hold or right-click: more tools)", made once per group.
fn group_hint(group: ToolGroup) -> &'static str {
    static HINTS: std::sync::OnceLock<Vec<(ToolGroup, &'static str)>> = std::sync::OnceLock::new();
    HINTS
        .get_or_init(|| {
            ToolGroup::ALL
                .into_iter()
                .map(|g| {
                    let text: &'static str = Box::leak(
                        format!("{}  (hold or right-click: more tools)", g.label())
                            .into_boxed_str(),
                    );
                    (g, text)
                })
                .collect()
        })
        .iter()
        .find(|(g, _)| *g == group)
        .map_or(group.label(), |(_, t)| *t)
}
