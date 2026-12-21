use super::layout::IndicatorState;
use super::studies::StudyState;
use super::{ChartCommand, IndicatorInputCommand, IndicatorStyleCommand, Message as ChartMessage};
use crate::widget::chart::kline::{IndicatorPresentationContext, ResolvedIndicatorStyleSlot};
use crate::{
    split_column, style,
    theme::ThemeAccents,
    tooltip,
    widget::{
        classic_slider_row,
        inspector::{self, InspectorSection},
        series_editor::{self, SeriesStyleEntry},
        study_configurator as study, theme_color_control,
    },
};
use data::aggr::EventBars;
use data::chart::kline::footprint::{ClusterKind, ClusterScaling};
use data::chart::kline::indicators::{AvailabilityContext, all_indicators, unsupported_reason};
use data::chart::kline::{
    BaseSeriesSource, CandlestickColorSlot, CandlestickConfig, ChartOptions, FootprintConfig,
    FootprintImbalanceConfig, FootprintPocColorConfig, FootprintPocColorSlot, FootprintPocConfig,
    FootprintReadsConfig, FootprintStatsConfig, IndicatorAuthor, IndicatorConfig, IndicatorId,
    IndicatorOutputRef, IndicatorSetting, IndicatorSettingControl, IndicatorSettingValue,
    IndicatorSettingsContext, IndicatorStyleOverrides, KlineStudy, KlineStudyId, LegendVisibility,
    LineStrokeStyle, MAX_CANDLESTICK_OPACITY_PERCENT, MAX_LINE_WIDTH,
    MIN_CANDLESTICK_OPACITY_PERCENT, MIN_LINE_WIDTH, MarkKind, ThemeAccent,
};
use data::chart::kline::{FootprintCandleBody, FootprintColors, FootprintDisplay, FootprintMode};
use data::chart::kline::{PointFigureDisplay, PointFigureSource, TradeBarHistory};
use data::chart::{
    Basis,
    kline::{KlineData, PriceChartType},
};
use data::config::theme::{ThemeColor, ThemeColorShade};
use exchange::TickerInfo;
use iced::{
    Alignment, Element, Length,
    widget::{
        button, checkbox, column, pick_list, radio, row, space, text, text_input,
        tooltip::Position as TooltipPosition,
    },
};
use std::fmt::{Display, Formatter};

pub(super) struct SettingsContext<'a> {
    pub(super) basis: data::chart::Basis,
    pub(super) options: &'a ChartOptions,
    pub(super) data: &'a KlineData,
    pub(super) indicators: &'a IndicatorState,
    pub(super) studies: &'a StudyState,
    pub(super) trade_data_enabled: bool,
}

impl<'a> SettingsContext<'a> {
    pub(super) fn new(
        basis: data::chart::Basis,
        options: &'a ChartOptions,
        data: &'a KlineData,
        indicators: &'a IndicatorState,
        studies: &'a StudyState,
        trade_data_enabled: bool,
    ) -> Self {
        Self {
            basis,
            options,
            data,
            indicators,
            studies,
            trade_data_enabled,
        }
    }

    fn presentation(&self) -> IndicatorPresentationContext {
        self.indicators.presentation_context()
    }

    fn series_style_entry(&self, ticker: TickerInfo) -> Option<SeriesStyleEntry> {
        self.data
            .series()
            .iter()
            .find(|series| series.ticker_info == ticker)
            .map(|series| SeriesStyleEntry {
                ticker: series.ticker_info,
                color: series.color(),
                line_width: series.line_width(),
                stroke_style: series.stroke_style(),
            })
    }

    fn indicator_composition_settings(
        &self,
        id: data::chart::kline::IndicatorInstanceId,
    ) -> IndicatorCompositionSettings {
        IndicatorCompositionSettings {
            source_settings: self.indicator_source_settings(id),
        }
    }

    fn indicator_source_settings(
        &self,
        id: data::chart::kline::IndicatorInstanceId,
    ) -> Vec<IndicatorSourceSetting> {
        let Some(instance) = self.indicators.indicator(id) else {
            return Vec::new();
        };

        instance
            .kind
            .definition()
            .source_inputs
            .iter()
            .map(|input| {
                let (selected, choices) = if let Some(source) =
                    instance.source_bindings.get(&input.id)
                {
                    let Some(source_instance) = self.indicators.indicator(source.instance_id)
                    else {
                        return IndicatorSourceSetting {
                            input_id: input.id.clone(),
                            label: input.label.clone(),
                            selected: None,
                            choices: Vec::new(),
                        };
                    };
                    let choices = source_instance
                        .kind
                        .output_channels()
                        .iter()
                        .filter(|output| {
                            source_instance
                                .kind
                                .definition()
                                .sourceable_numeric_output(&output.id)
                                .is_some()
                        })
                        .map(|output| IndicatorSourceChoice {
                            label: format!(
                                "{} · {}",
                                source_instance.kind.definition().display_name,
                                output.label
                            ),
                            selection: IndicatorSourceSelection::Indicator(
                                IndicatorOutputRef::new(source.instance_id, output.id.clone()),
                            ),
                        })
                        .collect::<Vec<_>>();
                    let selected = choices
                        .iter()
                        .find(|choice| {
                            choice.selection == IndicatorSourceSelection::Indicator(source.clone())
                        })
                        .cloned();
                    (selected, choices)
                } else {
                    let mut choices = vec![IndicatorSourceChoice {
                        label: format!("{} (default)", input.default_label),
                        selection: IndicatorSourceSelection::Declared,
                    }];
                    choices.extend(
                        BaseSeriesSource::ALL
                            .into_iter()
                            .filter(|source| source.label() != input.default_label.as_str())
                            .map(|source| IndicatorSourceChoice {
                                label: source.label().to_owned(),
                                selection: IndicatorSourceSelection::Base(source),
                            }),
                    );
                    let selected = choices
                        .iter()
                        .find(
                            |choice| match instance.base_source_selections.get(&input.id) {
                                Some(source) => {
                                    choice.selection == IndicatorSourceSelection::Base(*source)
                                }
                                None => choice.selection == IndicatorSourceSelection::Declared,
                            },
                        )
                        .cloned();
                    (selected, choices)
                };

                IndicatorSourceSetting {
                    input_id: input.id.clone(),
                    label: input.label.clone(),
                    selected,
                    choices,
                }
            })
            .collect()
    }

    fn indicator_attachment_choices(
        &self,
        source_id: data::chart::kline::IndicatorInstanceId,
    ) -> Vec<IndicatorAttachmentChoice> {
        let Some(source_instance) = self.indicators.indicator(source_id) else {
            return Vec::new();
        };
        let Some(source_panel_id) = self.indicators.composition.indicator_panel_id(source_id)
        else {
            return Vec::new();
        };
        if self
            .indicators
            .composition
            .panel(source_panel_id)
            .is_none_or(|panel| {
                panel.presentation != data::chart::kline::composition::PanelPresentation::Plot
            })
        {
            return Vec::new();
        }
        let source_output = source_instance
            .kind
            .output_channels()
            .iter()
            .filter(|output| {
                source_instance
                    .kind
                    .definition()
                    .sourceable_numeric_output(&output.id)
                    .is_some()
            })
            .find(|output| output.id == "value")
            .or_else(|| {
                source_instance
                    .kind
                    .output_channels()
                    .iter()
                    .find(|output| {
                        source_instance
                            .kind
                            .definition()
                            .sourceable_numeric_output(&output.id)
                            .is_some()
                    })
            });
        let Some(source_output) = source_output else {
            return Vec::new();
        };

        all_indicators()
            .into_iter()
            .filter(|kind| {
                unsupported_reason(
                    kind,
                    AvailabilityContext {
                        basis: self.basis,
                        base_ticker: self.data.base_ticker(),
                    },
                )
                .is_none()
                    && kind
                        .definition()
                        .source_inputs
                        .iter()
                        .filter(|input| input.allow_indicator)
                        .count()
                        == 1
                    && matches!(
                        kind.default_view(),
                        data::chart::kline::IndicatorPanelRecipe::Plot { .. }
                    )
                    && kind.definition().has_numeric_plot_layers()
            })
            .filter_map(|kind| {
                let input_id = kind
                    .definition()
                    .source_inputs
                    .iter()
                    .find(|input| input.allow_indicator)?
                    .id
                    .clone();
                Some(IndicatorAttachmentChoice {
                    label: kind.definition().display_name.clone(),
                    kind,
                    input_id,
                    source: IndicatorOutputRef::new(source_id, source_output.id.clone()),
                })
            })
            .collect()
    }
}

pub(super) enum InspectorEffect {
    None,
    Command(ChartCommand),
    StudyConfigurator(KlineStudy),
    OpenUrl(String),
}

impl InspectorState {
    pub(super) fn has_contextual_target(&self) -> bool {
        !matches!(self.target, SettingsTarget::Main)
    }

    pub(super) fn close_contextual_settings(&mut self) {
        self.set_target(SettingsTarget::Main);
    }

    pub(super) fn is_confirming_reset(&self) -> bool {
        self.reset_confirmation.is_some()
    }

    pub(super) fn dismiss_reset_confirmation(&mut self) -> bool {
        if self.reset_confirmation.is_none() {
            return false;
        }

        self.cancel_reset_confirmation();
        true
    }

    /// The chart settings tab this page belongs to (Candles / Footprint pages).
    pub(super) fn settings_tab(&self) -> Option<super::SettingsTab> {
        match self.target {
            SettingsTarget::Candlestick => Some(super::SettingsTab::Candles),
            SettingsTarget::Footprint => Some(super::SettingsTab::Footprint),
            _ => None,
        }
    }

    pub(super) fn open_candlestick(&mut self) {
        self.set_target(SettingsTarget::Candlestick);
    }

    pub(super) fn open_series(&mut self, ticker: TickerInfo) {
        self.set_target(SettingsTarget::Series(ticker));
    }

    pub(super) fn open_footprint(&mut self) {
        self.set_target(SettingsTarget::Footprint);
    }

    pub(super) fn open_indicator(
        &mut self,
        instance_id: data::chart::kline::IndicatorInstanceId,
        indicator: IndicatorId,
    ) {
        let mut modal: IndicatorSettingsState = IndicatorSettingsState::new(instance_id, indicator);
        modal.select_tab(self.target.selected_tab());
        self.set_target(SettingsTarget::Indicator(modal));
    }

    /// The indicator whose settings are open, if any.
    pub(super) fn indicator_target(&self) -> Option<data::chart::kline::IndicatorInstanceId> {
        match &self.target {
            SettingsTarget::Indicator(modal) => Some(modal.instance_id()),
            _ => None,
        }
    }

    pub(super) fn open_study(&mut self, study_id: KlineStudyId) {
        let mut modal = StudySettingsState::new(study_id);
        modal.select_tab(self.target.selected_tab());
        self.set_target(SettingsTarget::Study(modal));
    }
}

#[derive(Debug, Clone)]
pub enum Message {
    ResetRequested(ResetScope),
    ResetConfirmed,
    ResetCancelled,
    ClusterKindSelected(ClusterKind),
    /// The whole footprint configuration (mode, display, colours).
    FootprintConfigChanged(FootprintConfig),
    /// Footprint presets: the name typed, save the current settings under it, apply / rename
    /// to the typed name / delete one.
    FootprintPresetName(String),
    FootprintPresetSave(FootprintConfig),
    FootprintPresetApply(String),
    FootprintPresetRename(String),
    FootprintPresetDelete(String),
    ClusterScalingSelected(ClusterScaling),
    FootprintImbalanceConfigChanged(FootprintImbalanceConfig),
    FootprintPocConfigChanged(FootprintPocConfig),
    FootprintReadsConfigChanged(FootprintReadsConfig),
    FootprintStatsConfigChanged(FootprintStatsConfig),
    TradeDataEnabledChanged(bool),
    LegendVisibilityChanged(LegendVisibility),
    ResetFootprintSettings,
    ResetSeriesSettings(TickerInfo),
    StudyTabSelected(inspector::InspectorTab),
    Study(KlineStudy),
    Indicator {
        instance_id: data::chart::kline::IndicatorInstanceId,
        message: IndicatorIdSettingsMessage,
    },
    CandlestickSettings(CandlestickSettingsMessage),
    SeriesEditor(series_editor::Message),
}

fn settings_row<'a, M>(label: &'a str, control: impl Into<Element<'a, M>>) -> Element<'a, M>
where
    M: 'a,
{
    inspector::setting_section(label, control)
        .with_modal_container()
        .into_element()
}

#[derive(Debug, Clone)]
pub enum IndicatorIdSettingsMessage {
    TabSelected(inspector::InspectorTab),
    OpenExternalUrl(String),
    InputChanged {
        id: String,
        value: String,
        config: Option<IndicatorConfig>,
    },
    DataConfig(IndicatorConfig),
    AddOnSource(IndicatorAttachmentChoice),
    SourceSelected {
        input_id: String,
        selection: IndicatorSourceSelection,
    },
    Mark(MarkKind),
    Color {
        slot: String,
        accent: Option<ThemeAccent>,
        shade: ThemeColorShade,
    },
    FillVisible(bool),
    /// Alert on the indicator's live levels and zones.
    LevelAlerts(bool),
    /// The indicator's own opacity, 0..=100 %.
    Opacity(u8),
    LineWidth {
        slot: String,
        width: u8,
    },
    StrokeStyle {
        slot: String,
        stroke_style: LineStrokeStyle,
    },
    ResetInputs,
    ResetStyle,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndicatorAttachmentChoice {
    pub(super) label: String,
    pub(super) kind: IndicatorId,
    pub(super) input_id: String,
    pub(super) source: IndicatorOutputRef,
}

impl Display for IndicatorAttachmentChoice {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.label)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct IndicatorSourceChoice {
    label: String,
    selection: IndicatorSourceSelection,
}

impl Display for IndicatorSourceChoice {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.label)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IndicatorSourceSelection {
    Declared,
    Base(BaseSeriesSource),
    Indicator(IndicatorOutputRef),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct IndicatorSourceSetting {
    input_id: String,
    label: String,
    selected: Option<IndicatorSourceChoice>,
    choices: Vec<IndicatorSourceChoice>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct IndicatorCompositionSettings {
    source_settings: Vec<IndicatorSourceSetting>,
}

#[derive(Debug, Clone, PartialEq)]
struct IndicatorSettingsState {
    instance_id: data::chart::kline::IndicatorInstanceId,
    indicator: data::chart::kline::IndicatorId,
    tab: inspector::InspectorTab,
    input_drafts: Vec<(String, String)>,
}

impl IndicatorSettingsState {
    fn new(
        instance_id: data::chart::kline::IndicatorInstanceId,
        indicator: data::chart::kline::IndicatorId,
    ) -> Self {
        Self {
            instance_id,
            indicator,
            tab: inspector::InspectorTab::Inputs,
            input_drafts: Vec::new(),
        }
    }

    fn instance_id(&self) -> data::chart::kline::IndicatorInstanceId {
        self.instance_id
    }

    fn indicator(&self) -> data::chart::kline::IndicatorId {
        self.indicator.clone()
    }

    fn tab(&self) -> inspector::InspectorTab {
        self.tab
    }

    fn select_tab(&mut self, tab: inspector::InspectorTab) {
        self.tab = tab;
    }

    fn input_draft(&self, setting_id: &str) -> Option<&str> {
        self.input_drafts
            .iter()
            .find_map(|(id, value)| (id == setting_id).then_some(value.as_str()))
    }

    fn set_input_draft(&mut self, setting_id: impl Into<String>, value: String) {
        let setting_id = setting_id.into();
        if let Some((_, draft)) = self
            .input_drafts
            .iter_mut()
            .find(|(id, _)| *id == setting_id)
        {
            *draft = value;
        } else {
            self.input_drafts.push((setting_id, value));
        }
    }

    fn clear_input_drafts(&mut self) {
        self.input_drafts.clear();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct StudySettingsState {
    study_id: KlineStudyId,
    tab: inspector::InspectorTab,
}

impl StudySettingsState {
    fn new(study_id: KlineStudyId) -> Self {
        Self {
            study_id,
            tab: inspector::InspectorTab::Inputs,
        }
    }

    fn study_id(&self) -> KlineStudyId {
        self.study_id
    }

    fn tab(&self) -> inspector::InspectorTab {
        self.tab
    }

    fn select_tab(&mut self, tab: inspector::InspectorTab) {
        self.tab = tab;
    }
}

fn kline_indicator_cfg_view<'a>(
    modal: &'a IndicatorSettingsState,
    data_config: Option<IndicatorConfig>,
    composition: IndicatorCompositionSettings,
    basis: data::chart::Basis,
    input_coverage: data::chart::kline::IndicatorInputCoverage,
    style_config: IndicatorStyleOverrides,
    mark: Option<MarkKind>,
    active_style_slots: Vec<ResolvedIndicatorStyleSlot>,
    unavailable_marks: Vec<MarkKind>,
    theme_accents: ThemeAccents,
    report: Option<Element<'a, Message>>,
) -> (inspector::InspectorTab, Element<'a, Message>) {
    let indicator = modal.indicator();
    let instance_id = modal.instance_id();
    let definition = indicator.definition();
    let author = definition.author.clone();
    let description = definition.description.clone();
    let source = definition.source.clone();

    let mark_section =
        indicator_mark_section(instance_id, indicator.clone(), mark, &unavailable_marks);
    let opacity_section = settings_row(
        "Opacity",
        classic_slider_row(
            None,
            0u8..=100u8,
            style_config.opacity.min(100),
            move |percent| Message::Indicator {
                instance_id,
                message: IndicatorIdSettingsMessage::Opacity(percent),
            },
            |value| format!("{value}%"),
            Some(5),
        ),
    );
    let channel_style_section = indicator_channel_style_section(
        instance_id,
        indicator.clone(),
        style_config,
        active_style_slots,
        theme_accents,
    );

    let input_content = data_config.and_then(|config| {
        let settings = config
            .clone()
            .settings_for(
                &indicator,
                IndicatorSettingsContext {
                    basis,
                    input_coverage: input_coverage.clone(),
                },
            )
            .unwrap_or_default();
        indicator_settings_content(settings, &composition, config, &indicator, modal)
    });
    // every indicator has a Style tab: at least its opacity
    let mut style_sections = vec![opacity_section];
    if let Some(mark_section) = mark_section {
        style_sections.push(mark_section.into_element());
    }
    style_sections.extend(channel_style_section);
    let style_content = Some(
        column(style_sections)
            .spacing(inspector::MODAL_SECTION_SPACING)
            .into(),
    );

    inspector::tabbed_content(
        modal.tab(),
        move |tab| Message::Indicator {
            instance_id,
            message: IndicatorIdSettingsMessage::TabSelected(tab),
        },
        [
            (inspector::InspectorTab::Inputs, input_content),
            (inspector::InspectorTab::Style, style_content),
            (
                inspector::InspectorTab::Source,
                indicator_source_section(instance_id, author, description, source),
            ),
            (inspector::InspectorTab::Report, report),
        ],
    )
}

fn indicator_source_section<'a>(
    instance_id: data::chart::kline::IndicatorInstanceId,
    author: Option<IndicatorAuthor>,
    description: Option<String>,
    source: Option<String>,
) -> Option<Element<'a, Message>> {
    if author.is_none() && description.is_none() && source.is_none() {
        return None;
    }

    let author = author
        .map(|author| indicator_external_link(instance_id, author.name, author.url))
        .unwrap_or_else(|| {
            text("Not provided")
                .style(style::text_color::secondary)
                .into()
        });

    let description = text(description.unwrap_or_else(|| "Not provided".to_owned()))
        .style(style::text_color::secondary);

    let source = source
        .map(|source| indicator_external_link(instance_id, source.clone(), source))
        .unwrap_or_else(|| {
            text("Closed-source or not provided")
                .style(style::text_color::secondary)
                .into()
        });

    Some(
        column![
            inspector::setting_section("Author", author)
                .with_modal_container()
                .into_element(),
            inspector::setting_section("Description", description)
                .with_modal_container()
                .into_element(),
            inspector::setting_section("Source", source)
                .with_modal_container()
                .into_element(),
        ]
        .spacing(inspector::MODAL_SECTION_SPACING)
        .into(),
    )
}

fn indicator_external_link<'a>(
    instance_id: data::chart::kline::IndicatorInstanceId,
    label: String,
    url: String,
) -> Element<'a, Message> {
    button(
        row![
            text(label).style(style::text_color::secondary),
            style::icon_text(style::Icon::ExternalLink, 12).style(style::text_color::secondary),
        ]
        .spacing(4)
        .align_y(Alignment::Center),
    )
    .padding(0)
    .style(style::button::text_link)
    .on_press(Message::Indicator {
        instance_id,
        message: IndicatorIdSettingsMessage::OpenExternalUrl(url),
    })
    .into()
}

fn indicator_settings_content<'a>(
    settings: Vec<IndicatorSetting>,
    composition: &IndicatorCompositionSettings,
    config: IndicatorConfig,
    indicator: &IndicatorId,
    modal: &'a IndicatorSettingsState,
) -> Option<Element<'a, Message>> {
    let mut inputs = Vec::new();
    for source_setting in &composition.source_settings {
        let section = if source_setting.choices.is_empty() {
            inspector::setting_section(source_setting.label.clone(), text("Unavailable"))
        } else {
            let instance_id = modal.instance_id();
            let input_id = source_setting.input_id.clone();
            let picker = pick_list(
                source_setting.choices.clone(),
                source_setting.selected.clone(),
                move |choice| Message::Indicator {
                    instance_id,
                    message: IndicatorIdSettingsMessage::SourceSelected {
                        input_id: input_id.clone(),
                        selection: choice.selection.clone(),
                    },
                },
            )
            .width(Length::Fill);
            inspector::setting_section(source_setting.label.clone(), picker)
        };
        inputs.push(inspector::modal_container(section.into_element()));
    }
    let mut grouped_settings: Option<(String, Vec<Element<'a, Message>>)> = None;

    for setting in settings {
        let group = setting.group.clone();
        let section = indicator_setting_view(config.clone(), indicator.clone(), setting, modal)
            .into_element();

        match group {
            Some(group) => {
                if let Some((active_group, sections)) = grouped_settings.as_mut()
                    && *active_group == group
                {
                    sections.push(section);
                    continue;
                }

                if let Some((_, sections)) = grouped_settings.take() {
                    inputs.push(inspector::modal_container(column(sections).spacing(12)));
                }
                // a group named like a title ("Style", "Bands") gets it as a heading
                let heading = group
                    .chars()
                    .next()
                    .is_some_and(char::is_uppercase)
                    .then(|| {
                        text(group.clone())
                            .size(12)
                            .style(style::text_color::muted)
                            .into()
                    });
                grouped_settings = Some((group, heading.into_iter().chain([section]).collect()));
            }
            None => {
                if let Some((_, sections)) = grouped_settings.take() {
                    inputs.push(inspector::modal_container(column(sections).spacing(12)));
                }
                inputs.push(inspector::modal_container(section));
            }
        }
    }

    if let Some((_, sections)) = grouped_settings {
        inputs.push(inspector::modal_container(column(sections).spacing(12)));
    }

    if inputs.is_empty() {
        None
    } else {
        Some(
            column(inputs)
                .spacing(inspector::MODAL_SECTION_SPACING)
                .into(),
        )
    }
}

fn indicator_setting_view<'a>(
    config: IndicatorConfig,
    indicator: IndicatorId,
    setting: IndicatorSetting,
    modal: &'a IndicatorSettingsState,
) -> InspectorSection<'a, Message> {
    let IndicatorSetting {
        id,
        label,
        tooltip,
        value,
        control,
        ..
    } = setting;
    let id = id.to_owned();
    let instance_id = modal.instance_id();
    match (control, value) {
        (IndicatorSettingControl::SliderI64 { min, max }, IndicatorSettingValue::I64(value)) => {
            let placeholder = input_limits_placeholder(min, max);
            let min = min.unwrap_or(i64::MIN);
            let max = max.unwrap_or(i64::MAX);
            let input_value = modal
                .input_draft(&id)
                .map(str::to_owned)
                .unwrap_or_else(|| value.to_string());
            let is_valid = input_value
                .parse::<i64>()
                .is_ok_and(|value| (min..=max).contains(&value));
            let setting_indicator = indicator.clone();
            let input = text_input(&placeholder, &input_value)
                .on_input(move |value| {
                    indicator_input_message(
                        instance_id,
                        setting_indicator.clone(),
                        config.clone(),
                        id.clone(),
                        value,
                        move |value| {
                            value
                                .parse::<i64>()
                                .ok()
                                .filter(|value| (min..=max).contains(value))
                                .map(IndicatorSettingValue::I64)
                        },
                    )
                })
                .style(move |theme, status| style::validated_text_input(theme, status, is_valid))
                .width(Length::Fill);

            indicator_setting_section(label, tooltip, input)
        }
        (
            IndicatorSettingControl::SliderF64 { min, max, step },
            IndicatorSettingValue::F64(value),
        ) => {
            let placeholder = input_limits_placeholder(min, max);
            let min = min.unwrap_or(value - 1.0);
            let max = max.unwrap_or(value + 1.0);
            let input_value = modal
                .input_draft(&id)
                .map(str::to_owned)
                .unwrap_or_else(|| format_indicator_value(value, step));
            let is_valid = input_value
                .parse::<f64>()
                .is_ok_and(|value| value.is_finite() && (min..=max).contains(&value));
            let setting_indicator = indicator.clone();
            let input = text_input(&placeholder, &input_value)
                .on_input(move |value| {
                    indicator_input_message(
                        instance_id,
                        setting_indicator.clone(),
                        config.clone(),
                        id.clone(),
                        value,
                        move |value| {
                            value
                                .parse::<f64>()
                                .ok()
                                .filter(|value| value.is_finite() && (min..=max).contains(value))
                                .map(IndicatorSettingValue::F64)
                        },
                    )
                })
                .style(move |theme, status| style::validated_text_input(theme, status, is_valid))
                .width(Length::Fill);

            indicator_setting_section(label, tooltip, input)
        }
        (IndicatorSettingControl::Toggle, IndicatorSettingValue::Bool(value)) => {
            let setting_indicator = indicator.clone();
            let toggle = checkbox(value).on_toggle(move |value| {
                indicator_setting_message(
                    instance_id,
                    setting_indicator.clone(),
                    config.clone(),
                    id.clone(),
                    IndicatorSettingValue::Bool(value),
                )
            });

            indicator_setting_section(label, tooltip, toggle)
        }
        (IndicatorSettingControl::Color, IndicatorSettingValue::Color(value)) => {
            let input_value = modal
                .input_draft(&id)
                .map(str::to_owned)
                .unwrap_or_else(|| format_indicator_color(value));
            let is_valid = parse_indicator_color(&input_value).is_some();
            let setting_indicator = indicator.clone();
            // TradingView-like: a row of ready colours (the current opacity kept) and the hex box
            let swatch_config = config.clone();
            let swatch_indicator = indicator.clone();
            let swatch_id = id.clone();
            let swatch = |&(red, green, blue): &(u8, u8, u8)| {
                let rgb = (u32::from(red) << 16) | (u32::from(green) << 8) | u32::from(blue);
                let picked = (value & 0xFF00_0000) | rgb;
                // through the hex box's draft, so the box shows the picked colour
                let message = indicator_input_message(
                    instance_id,
                    swatch_indicator.clone(),
                    swatch_config.clone(),
                    swatch_id.clone(),
                    format_indicator_color(picked),
                    |value| parse_indicator_color(value).map(IndicatorSettingValue::Color),
                );
                crate::widget::color_swatch_button(
                    move |_theme: &iced::Theme| iced::Color::from_rgb8(red, green, blue),
                    value & 0x00FF_FFFF == rgb,
                    message,
                )
            };
            // two rows of six: fits the narrow settings panel
            let (first, second) = INDICATOR_COLOR_PALETTE.split_at(6);
            let swatches = column![
                row(first.iter().map(swatch)).spacing(3),
                row(second.iter().map(swatch)).spacing(3),
            ]
            .spacing(3);
            let input = text_input("#RRGGBB or #RRGGBBAA", &input_value)
                .on_input(move |value| {
                    indicator_input_message(
                        instance_id,
                        setting_indicator.clone(),
                        config.clone(),
                        id.clone(),
                        value,
                        |value| parse_indicator_color(value).map(IndicatorSettingValue::Color),
                    )
                })
                .style(move |theme, status| style::validated_text_input(theme, status, is_valid))
                .width(Length::Fill);

            indicator_setting_section(label, tooltip, column![swatches, input].spacing(4))
        }
        (IndicatorSettingControl::Text, IndicatorSettingValue::Text(value)) => {
            let input_value = modal.input_draft(&id).map(str::to_owned).unwrap_or(value);
            let setting_indicator = indicator.clone();
            let input = text_input("", &input_value)
                .on_input(move |value| {
                    indicator_input_message(
                        instance_id,
                        setting_indicator.clone(),
                        config.clone(),
                        id.clone(),
                        value,
                        |value| Some(IndicatorSettingValue::Text(value.to_owned())),
                    )
                })
                .width(Length::Fill);

            indicator_setting_section(label, tooltip, input)
        }
        (IndicatorSettingControl::Choices(choices), value @ IndicatorSettingValue::Choice(_)) => {
            let selected = value.as_text().unwrap_or_default().to_owned();
            if choices.len() > 3 {
                let selected_choice = choices.iter().find(|choice| choice.id == selected).cloned();
                let picker = pick_list(choices, selected_choice, move |choice| {
                    let value = setting_choice_value(&choice);
                    indicator_setting_message(
                        instance_id,
                        indicator.clone(),
                        config.clone(),
                        id.clone(),
                        value,
                    )
                })
                .width(Length::Fill);

                return indicator_setting_section(label, tooltip, picker);
            }

            let mut controls = column![].spacing(4);
            let selected_choice = choices.iter().position(|choice| choice.id == selected);
            for (choice_index, choice) in choices.into_iter().enumerate() {
                let setting_config = config.clone();
                let setting_indicator = indicator.clone();
                let value = setting_choice_value(&choice);
                let label_text = choice.label.clone();
                let setting_id = id.clone();
                controls = controls.push(radio(
                    label_text,
                    choice_index,
                    selected_choice,
                    move |_| {
                        indicator_setting_message(
                            instance_id,
                            setting_indicator.clone(),
                            setting_config.clone(),
                            setting_id.clone(),
                            value.clone(),
                        )
                    },
                ));
            }

            indicator_setting_section(label, tooltip, controls)
        }
        _ => indicator_setting_section(label, tooltip, text("")),
    }
}

fn indicator_tooltip<'a, Message: 'a>(
    content: impl Into<Element<'a, Message>>,
    tooltip: String,
    position: iced::widget::tooltip::Position,
) -> Element<'a, Message> {
    iced::widget::tooltip(
        content,
        iced::widget::container(iced::widget::text(tooltip))
            .style(style::tooltip)
            .padding(8),
        position,
    )
    .into()
}

fn indicator_setting_section<'a>(
    label: String,
    tooltip_text: Option<String>,
    control: impl Into<Element<'a, Message>>,
) -> InspectorSection<'a, Message> {
    let title: Element<'a, Message> = match tooltip_text {
        Some(tooltip_text) => row![
            crate::widget::text::body(label),
            indicator_tooltip(
                button(text("i").size(crate::style::text_size::SMALL).center())
                    .style(style::button::tooltip_indicator)
                    .padding(0)
                    .width(16)
                    .height(16),
                tooltip_text,
                TooltipPosition::Right,
            ),
        ]
        .spacing(4)
        .align_y(Alignment::Center)
        .into(),
        None => crate::widget::text::body(label).into(),
    };

    InspectorSection::new(title, iced::widget::container(control).width(Length::Fill))
}

fn format_indicator_value(value: f64, step: f64) -> String {
    let precision = step
        .to_string()
        .split_once('.')
        .map_or(0, |(_, decimals)| decimals.len());
    format!("{value:.precision$}")
}

fn input_limits_placeholder<T: Display>(min: Option<T>, max: Option<T>) -> String {
    match (min, max) {
        (Some(min), Some(max)) => format!("{min}-{max}"),
        (Some(min), None) => format!("{min}-"),
        (None, Some(max)) => format!("-{max}"),
        (None, None) => String::new(),
    }
}

/// The ready colours of an indicator colour input.
const INDICATOR_COLOR_PALETTE: [(u8, u8, u8); 12] = [
    (255, 255, 255),
    (150, 156, 172),
    (245, 90, 90),
    (255, 150, 50),
    (255, 205, 90),
    (240, 230, 120),
    (70, 225, 130),
    (20, 190, 160),
    (80, 200, 255),
    (90, 140, 255),
    (170, 120, 255),
    (255, 110, 200),
];

/// Colour inputs are stored as 0xAARRGGBB; written as web hex, #RRGGBB (opaque) or #RRGGBBAA.
fn format_indicator_color(value: u32) -> String {
    let (alpha, rgb) = (value >> 24, value & 0x00FF_FFFF);
    if alpha == 0xFF {
        format!("#{rgb:06X}")
    } else {
        format!("#{rgb:06X}{alpha:02X}")
    }
}

fn parse_indicator_color(value: &str) -> Option<u32> {
    let value = value.trim();
    let value = value.strip_prefix('#').unwrap_or(value);
    if !value.is_ascii() {
        return None;
    }
    match value.len() {
        6 => u32::from_str_radix(value, 16)
            .ok()
            .map(|rgb| 0xFF00_0000 | rgb),
        8 => u32::from_str_radix(value, 16)
            .ok()
            .map(|rgba| ((rgba & 0xFF) << 24) | (rgba >> 8)),
        _ => None,
    }
}

fn setting_choice_value(
    choice: &data::chart::kline::IndicatorSettingChoice,
) -> IndicatorSettingValue {
    IndicatorSettingValue::Choice(choice.id.clone())
}

fn indicator_input_message(
    instance_id: data::chart::kline::IndicatorInstanceId,
    indicator: IndicatorId,
    config: IndicatorConfig,
    id: String,
    value: String,
    parse_value: impl Fn(&str) -> Option<IndicatorSettingValue>,
) -> Message {
    let config =
        parse_value(&value).and_then(|value| config.with_setting_for(&indicator, &id, value));
    Message::Indicator {
        instance_id,
        message: IndicatorIdSettingsMessage::InputChanged { id, value, config },
    }
}

fn indicator_setting_message(
    instance_id: data::chart::kline::IndicatorInstanceId,
    indicator: IndicatorId,
    config: IndicatorConfig,
    id: String,
    value: IndicatorSettingValue,
) -> Message {
    let config = config
        .with_setting_for(&indicator, &id, value)
        .expect("indicator setting schema must match its configuration");
    Message::Indicator {
        instance_id,
        message: IndicatorIdSettingsMessage::DataConfig(config),
    }
}

fn indicator_channel_style_section<'a>(
    instance_id: data::chart::kline::IndicatorInstanceId,
    indicator: IndicatorId,
    style_config: IndicatorStyleOverrides,
    active_style_slots: Vec<ResolvedIndicatorStyleSlot>,
    theme_accents: ThemeAccents,
) -> Option<Element<'a, Message>> {
    let fill_style_slots = indicator
        .fill_specs()
        .iter()
        .flat_map(|fill| {
            std::iter::once(fill.color_slot.as_str())
                .chain(fill.true_color_slot.as_deref())
                .chain(fill.false_color_slot.as_deref())
        })
        .collect::<Vec<_>>();
    let mut sections = Vec::new();
    let mut fill_sections = Vec::new();
    let mut fill_section_index = None;

    for spec in indicator
        .color_specs()
        .iter()
        .filter(|spec| active_style_slots.iter().any(|slot| slot.id == spec.id))
    {
        let controls = indicator_style_controls(
            instance_id,
            spec,
            &style_config,
            &active_style_slots,
            theme_accents,
        );
        if fill_style_slots.iter().any(|slot| *slot == spec.id) {
            fill_section_index.get_or_insert(sections.len());
            fill_sections.push((spec.label.clone(), controls));
        } else {
            sections.push(settings_row(&spec.label, controls));
        }
    }

    if !fill_style_slots.is_empty() {
        let fill_title = checkbox(style_config.fill_visible)
            .label("Background fill")
            .spacing(8)
            .text_size(crate::style::text_size::SECTION)
            .on_toggle(move |visible| Message::Indicator {
                instance_id,
                message: IndicatorIdSettingsMessage::FillVisible(visible),
            })
            .width(Length::Fill);
        let fill_section = if style_config.fill_visible && !fill_sections.is_empty() {
            let setting = if fill_sections.len() == 1 {
                fill_sections
                    .into_iter()
                    .next()
                    .expect("fill section must contain its style controls")
                    .1
            } else {
                column(fill_sections.into_iter().map(|(label, controls)| {
                    InspectorSection::new(crate::widget::text::body(label), controls).into_element()
                }))
                .spacing(inspector::MODAL_SECTION_SPACING)
                .into()
            };
            InspectorSection::new(fill_title, setting)
                .with_modal_container()
                .into_element()
        } else {
            inspector::modal_container(fill_title)
        };
        sections.insert(fill_section_index.unwrap_or(sections.len()), fill_section);
    }

    sections.push(inspector::modal_container(
        checkbox(style_config.level_alerts)
            .label("Alerts: price crosses its live levels or enters its zones, and Pine alertcondition() / alert()")
            .spacing(8)
            .text_size(crate::style::text_size::SECTION)
            .on_toggle(move |on| Message::Indicator {
                instance_id,
                message: IndicatorIdSettingsMessage::LevelAlerts(on),
            })
            .width(Length::Fill),
    ));

    if sections.is_empty() {
        None
    } else {
        Some(
            column(sections)
                .spacing(inspector::MODAL_SECTION_SPACING)
                .into(),
        )
    }
}

fn indicator_style_controls<'a>(
    instance_id: data::chart::kline::IndicatorInstanceId,
    spec: &data::chart::kline::IndicatorColorSpec,
    style_config: &IndicatorStyleOverrides,
    active_style_slots: &[ResolvedIndicatorStyleSlot],
    theme_accents: ThemeAccents,
) -> Element<'a, Message> {
    let selected = style_config
        .color(&spec.id)
        .unwrap_or_else(|| spec.default_color());
    let color_slot = spec.id.to_owned();
    let shade_slot = color_slot.clone();
    let send_color = move |accent| Message::Indicator {
        instance_id,
        message: IndicatorIdSettingsMessage::Color {
            slot: color_slot.clone(),
            accent,
            shade: selected.shade,
        },
    };
    let color_choices = theme_color_control(selected, theme_accents, send_color);
    let shade_picklist = pick_list(ThemeColorShade::ALL, Some(selected.shade), move |shade| {
        Message::Indicator {
            instance_id,
            message: IndicatorIdSettingsMessage::Color {
                slot: shade_slot.clone(),
                accent: selected.accent,
                shade,
            },
        }
    })
    .width(Length::Fill);

    let mut controls = column![color_choices].width(Length::Fill).spacing(4);

    let has_line_style = active_style_slots
        .iter()
        .find(|slot| slot.id == spec.id)
        .is_some_and(|slot| slot.supports_line_styling);
    if has_line_style {
        let slot = spec.id.to_owned();
        let width_slot = slot.clone();
        let stroke_slot = slot.clone();
        let width_slider = classic_slider_row(
            Some(text("Width")),
            MIN_LINE_WIDTH..=MAX_LINE_WIDTH,
            style_config
                .line_width(&width_slot)
                .unwrap_or(MIN_LINE_WIDTH),
            move |width| Message::Indicator {
                instance_id,
                message: IndicatorIdSettingsMessage::LineWidth {
                    slot: width_slot.clone(),
                    width,
                },
            },
            |value| value.to_string(),
            Some(1),
        );
        let stroke_picker = pick_list(
            LineStrokeStyle::ALL,
            Some(style_config.stroke_style(&stroke_slot).unwrap_or_default()),
            move |stroke_style| Message::Indicator {
                instance_id,
                message: IndicatorIdSettingsMessage::StrokeStyle {
                    slot: stroke_slot.clone(),
                    stroke_style,
                },
            },
        )
        .width(Length::Fill);

        controls = controls
            .push(
                row![shade_picklist, stroke_picker]
                    .width(Length::Fill)
                    .spacing(4),
            )
            .push(width_slider);
    } else {
        controls = controls.push(shade_picklist);
    }

    controls.into()
}

fn indicator_mark_section<'a>(
    instance_id: data::chart::kline::IndicatorInstanceId,
    indicator: IndicatorId,
    mark: Option<MarkKind>,
    unavailable_marks: &[MarkKind],
) -> Option<InspectorSection<'a, Message>> {
    let mut selectable_mark_specs: Vec<&data::chart::kline::IndicatorMarkSpec> = Vec::new();
    for spec in indicator.mark_specs() {
        if unavailable_marks.contains(&spec.mark)
            || selectable_mark_specs
                .iter()
                .any(|candidate| candidate.mark == spec.mark)
        {
            continue;
        }
        selectable_mark_specs.push(spec);
    }
    if selectable_mark_specs.len() < 2 {
        return None;
    }

    let selected = mark
        .filter(|mark| selectable_mark_specs.iter().any(|spec| spec.mark == *mark))
        .or_else(|| selectable_mark_specs.first().map(|spec| spec.mark));
    let send_mark = move |value| Message::Indicator {
        instance_id,
        message: IndicatorIdSettingsMessage::Mark(value),
    };
    let controls = selectable_mark_specs
        .into_iter()
        .map(|spec| radio(spec.label.clone(), spec.mark, selected, send_mark).into());

    Some(
        InspectorSection::titled("Display mark", column(controls).spacing(4))
            .with_modal_container(),
    )
}

#[derive(Debug, Clone)]
pub enum CandlestickSettingsMessage {
    Type(PriceChartType),
    PeriodInput(String),
    ReversalInput(String),
    ApplyPeriod(PriceChartType, EventBars),
    ToggleHistoryRange,
    HistoryStartInput(String),
    HistoryEndInput(String),
    HistoryOlder(u64),
    HistoryNewer,
    Config(CandlestickConfig),
    Mark(MarkKind),
    Reset,
}

fn footprint_section(config: FootprintConfig) -> Element<'static, Message> {
    let cluster_picklist = pick_list(ClusterKind::ALL, Some(config.cluster_kind), move |kind| {
        Message::ClusterKindSelected(kind)
    });

    let scaling_picklist = pick_list(
        ClusterScaling::ALL,
        Some(config.cluster_scaling),
        Message::ClusterScalingSelected,
    );
    let scaling = if let ClusterScaling::Hybrid { weight } = config.cluster_scaling {
        column![
            scaling_picklist,
            classic_slider_row(
                Some(text("Visible-range weight")),
                0.0..=1.0,
                weight,
                move |weight| Message::ClusterScalingSelected(ClusterScaling::Hybrid { weight }),
                |weight| format!("{:.0}%", weight * 100.0),
                Some(0.05),
            ),
            text("Blend visible-range and per-candle scaling"),
        ]
        .spacing(8)
    } else {
        column![scaling_picklist].spacing(8)
    };

    column![
        InspectorSection::titled("Cluster type", cluster_picklist)
            .with_modal_container()
            .into_element(),
        InspectorSection::titled("Cluster scaling", scaling)
            .with_modal_container()
            .into_element(),
    ]
    .spacing(inspector::MODAL_SECTION_SPACING)
    .into()
}

/// Footprint presets kept as JSON files in the data folder (`footprint-presets/<name>.json`):
/// copy one to another computer or share it, it shows up here.
mod footprint_presets {
    use data::chart::kline::FootprintConfig;
    use std::cell::RefCell;

    thread_local! {
        static NAME: RefCell<String> = const { RefCell::new(String::new()) };
        static NOTE: RefCell<String> = const { RefCell::new(String::new()) };
        /// The preset names, read again after a change (not on every frame).
        static LIST: RefCell<Option<Vec<String>>> = const { RefCell::new(None) };
    }

    fn refresh() {
        LIST.with(|l| *l.borrow_mut() = None);
    }

    fn dir() -> std::path::PathBuf {
        data::data_path(Some("footprint-presets"))
    }

    fn clean(name: &str) -> String {
        name.trim()
            .chars()
            .filter(|c| c.is_alphanumeric() || " -_".contains(*c))
            .collect::<String>()
            .trim()
            .to_owned()
    }

    pub fn name() -> String {
        NAME.with(|n| n.borrow().clone())
    }

    pub fn note() -> String {
        NOTE.with(|n| n.borrow().clone())
    }

    fn set_note(text: String) {
        NOTE.with(|n| *n.borrow_mut() = text);
    }

    pub fn set_name(name: String) {
        NAME.with(|n| *n.borrow_mut() = name);
    }

    pub fn list() -> Vec<String> {
        if let Some(names) = LIST.with(|l| l.borrow().clone()) {
            return names;
        }
        let mut names: Vec<String> = std::fs::read_dir(dir())
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                e.file_name()
                    .to_string_lossy()
                    .strip_suffix(".json")
                    .map(str::to_owned)
            })
            .collect();
        names.sort_by_key(|n| n.to_lowercase());
        LIST.with(|l| *l.borrow_mut() = Some(names.clone()));
        names
    }

    pub fn save(config: &FootprintConfig) {
        refresh();
        let name = clean(&name());
        if name.is_empty() {
            set_note("Type a name for the preset first.".to_owned());
            return;
        }
        let _ = std::fs::create_dir_all(dir());
        let config = FootprintConfig {
            visible: true,
            ..*config
        };
        set_note(
            match serde_json::to_string_pretty(&config)
                .map(|json| std::fs::write(dir().join(format!("{name}.json")), json))
            {
                Ok(Ok(())) => format!("Saved \"{name}\"."),
                _ => "The preset could not be saved.".to_owned(),
            },
        );
    }

    pub fn load(name: &str) -> Option<FootprintConfig> {
        let config = std::fs::read_to_string(dir().join(format!("{name}.json")))
            .ok()
            .and_then(|json| serde_json::from_str::<FootprintConfig>(&json).ok());
        set_note(match config {
            Some(_) => format!("Applied \"{name}\"."),
            None => format!("\"{name}\" could not be read."),
        });
        config
    }

    pub fn rename(from: &str) {
        refresh();
        let to = clean(&name());
        if to.is_empty() || to == from {
            set_note("Type the new name above, then Rename.".to_owned());
            return;
        }
        set_note(
            match std::fs::rename(
                dir().join(format!("{from}.json")),
                dir().join(format!("{to}.json")),
            ) {
                Ok(()) => format!("\"{from}\" is now \"{to}\"."),
                Err(_) => "The preset could not be renamed.".to_owned(),
            },
        );
    }

    pub fn delete(name: &str) {
        refresh();
        set_note(
            match std::fs::remove_file(dir().join(format!("{name}.json"))) {
                Ok(()) => format!("Deleted \"{name}\"."),
                Err(_) => "The preset could not be deleted.".to_owned(),
            },
        );
    }

    pub fn folder() -> String {
        dir().display().to_string()
    }
}

/// Save the footprint's settings under a name and bring them back on any chart.
fn footprint_presets_section(config: FootprintConfig) -> Element<'static, Message> {
    let small = |label: &'static str, msg: Message| {
        button(text(label).size(11.5)).padding([2, 8]).on_press(msg)
    };
    let mut col = column![
        row![
            text_input("preset name", &footprint_presets::name())
                .on_input(Message::FootprintPresetName)
                .size(12),
            button(text("Save").size(12))
                .padding([3, 10])
                .on_press(Message::FootprintPresetSave(config)),
        ]
        .spacing(6)
        .align_y(Alignment::Center),
    ]
    .spacing(6);
    let presets = footprint_presets::list();
    if presets.is_empty() {
        col = col.push(text("No presets yet: name the current settings and Save (a copy of a preset: Save it under another name).").size(11.5));
    }
    for name in presets {
        col = col.push(
            row![
                text(name.clone()).size(12).width(Length::Fill),
                small("Apply", Message::FootprintPresetApply(name.clone())),
                small("Rename", Message::FootprintPresetRename(name.clone())),
                small("Delete", Message::FootprintPresetDelete(name)),
            ]
            .spacing(4)
            .align_y(Alignment::Center),
        );
    }
    let note = footprint_presets::note();
    if !note.is_empty() {
        col = col.push(text(note).size(11.5));
    }
    col = col.push(
        text(format!(
            "Files: {} (share or import by copying them there)",
            footprint_presets::folder()
        ))
        .size(10.5),
    );
    InspectorSection::titled("Footprint presets", col)
        .with_modal_container()
        .into_element()
}

/// Clean / Pro / Institutional / Custom: what the footprint shows, switched at once.
fn footprint_mode_section(config: FootprintConfig) -> Element<'static, Message> {
    let picker = pick_list(FootprintMode::ALL, Some(config.mode), move |mode| {
        Message::FootprintConfigChanged(config.with_mode(mode))
    });
    let about = match config.mode {
        FootprintMode::Clean => {
            "Bid x Ask, POC, imbalances, bar delta and volume: little to read, for fast scalping."
        }
        FootprintMode::Pro => {
            "Plus each row's delta, stacked imbalances, the bar's value area, absorption, exhaustion, unfinished auctions, delta divergence and the strongest cells."
        }
        FootprintMode::Institutional => {
            "Everything: session POC / value area, naked POCs, stop runs, big clusters and high-volume cells, POC migration, delta flips, CVD and the whole statistics table."
        }
        FootprintMode::Custom => {
            "Your own switches below. Changing anything in another mode lands here; your Custom layout comes back when you pick it again."
        }
    };
    InspectorSection::titled(
        "Footprint mode",
        column![picker, text(about).size(11.5)].spacing(6),
    )
    .with_modal_container()
    .into_element()
}

/// What each bar shows besides its cells, how its numbers read, and the footprint's colours.
fn footprint_display_section(
    config: FootprintConfig,
    theme_accents: ThemeAccents,
) -> Element<'static, Message> {
    let set_display = move |display: FootprintDisplay| {
        Message::FootprintConfigChanged(FootprintConfig { display, ..config }.settle_mode())
    };
    let set_colors = move |colors: FootprintColors| {
        Message::FootprintConfigChanged(FootprintConfig { colors, ..config })
    };
    let d = config.display;
    let c = config.colors;
    let check = |label: &'static str,
                 hint: &'static str,
                 value: bool,
                 apply: fn(FootprintDisplay, bool) -> FootprintDisplay| {
        tooltip(
            checkbox(value)
                .label(label)
                .spacing(8)
                .on_toggle(move |on| set_display(apply(d, on)))
                .width(Length::Fill),
            Some(hint),
            TooltipPosition::Right,
        )
    };
    let mut marks = column![
        row![
            text("Candle body").size(12),
            pick_list(FootprintCandleBody::ALL, Some(d.candle_body), move |candle_body| {
                set_display(FootprintDisplay { candle_body, ..d })
            })
            .text_size(12),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
        check(
            "Numbers as % of the bar",
            "Each cell's volume as a share of its bar's volume instead of the quantity.",
            d.percent,
            |d, percent| FootprintDisplay { percent, ..d },
        ),
        check(
            "Value area of each bar",
            "A bracket beside the cells from the bar's VAL to its VAH: the rows holding the set share of its volume, grown from its POC.",
            d.value_area,
            |d, value_area| FootprintDisplay { value_area, ..d },
        ),
    ]
    .spacing(6);
    if d.value_area {
        marks = marks.push(classic_slider_row(
            Some(text("Value area")),
            50u8..=95u8,
            d.value_area_pct,
            move |pct| {
                set_display(FootprintDisplay {
                    value_area_pct: pct,
                    ..d
                })
            },
            |pct| format!("{pct}%"),
            Some(5),
        ));
    }
    marks = marks.push(check(
        "High-volume cells",
        "Cells (rows) of at least N times the bar's average row framed in orange: where size traded.",
        d.large_cells,
        |d, large_cells| FootprintDisplay { large_cells, ..d },
    ));
    if d.large_cells {
        marks = marks.push(classic_slider_row(
            Some(text("High volume at")),
            12u8..=50u8,
            d.large_x10.clamp(12, 50) as u8,
            move |x| {
                set_display(FootprintDisplay {
                    large_x10: u16::from(x),
                    ..d
                })
            },
            |x| format!("{:.1}x average", f32::from(*x) / 10.0),
            Some(1),
        ));
    }
    marks = marks
        .push(check(
            "Strongest buy / sell cell",
            "The bar's biggest ask (buy) cell outlined in the buy colour and its biggest bid (sell) cell in the sell colour.",
            d.strongest,
            |d, strongest| FootprintDisplay { strongest, ..d },
        ))
        .push(check(
            "Data source under the title",
            "Says whether the footprint is built from the exchange's real trades (aggressor side known) or from estimates.",
            d.source_note,
            |d, source_note| FootprintDisplay { source_note, ..d },
        ));

    let mut colors = column![
        checkbox(c.colorblind)
            .label("Colour-blind palette (blue buy / orange sell)")
            .spacing(8)
            .on_toggle(move |colorblind| set_colors(FootprintColors { colorblind, ..c })),
    ]
    .spacing(6);
    if !c.colorblind {
        let (buy, sell) = (c.buy, c.sell);
        colors = colors
            .push(text("Buy (ask)").size(12))
            .push(theme_color_control(buy, theme_accents, move |accent| {
                set_colors(FootprintColors {
                    buy: ThemeColor::with_accent(buy.role, accent, buy.shade),
                    ..c
                })
            }))
            .push(text("Sell (bid)").size(12))
            .push(theme_color_control(sell, theme_accents, move |accent| {
                set_colors(FootprintColors {
                    sell: ThemeColor::with_accent(sell.role, accent, sell.shade),
                    ..c
                })
            }));
    }
    colors = colors
        .push(classic_slider_row(
            Some(text("Cell opacity")),
            30u8..=100u8,
            c.opacity_pct.clamp(30, 100),
            move |opacity_pct| set_colors(FootprintColors { opacity_pct, ..c }),
            |v| format!("{v}%"),
            Some(5),
        ))
        .push(classic_slider_row(
            Some(text("Size contrast")),
            50u8..=250u8,
            c.contrast_pct.clamp(50, 250),
            move |contrast_pct| set_colors(FootprintColors { contrast_pct, ..c }),
            |v| format!("{v}%"),
            Some(10),
        ));

    column![
        InspectorSection::titled("Bar marks and numbers", marks)
            .with_modal_container()
            .into_element(),
        InspectorSection::titled("Footprint colours", colors)
            .with_modal_container()
            .into_element(),
    ]
    .spacing(inspector::MODAL_SECTION_SPACING)
    .into()
}

fn footprint_poc_section(
    config: FootprintPocConfig,
    trade_data_enabled: bool,
    theme_accents: ThemeAccents,
) -> Element<'static, Message> {
    let visibility = tooltip(
        study::poc_line_controls(
            config.show_poc,
            config.show_npoc,
            trade_data_enabled,
            move |all, show| {
                Message::FootprintPocConfigChanged(config.with_show_poc(all).with_show_npoc(show))
            },
        ),
        (!trade_data_enabled).then_some("Enable trade data in pane settings to use."),
        TooltipPosition::Right,
    );
    let mut sections =
        column![inspector::modal_container(visibility)].spacing(inspector::MODAL_SECTION_SPACING);
    if !config.show_poc && !config.show_npoc {
        return sections.into();
    }
    let controls = FootprintPocColorConfig::color_specs()
        .iter()
        .filter_map(|spec| {
            let slot = spec.slot;
            if slot == FootprintPocColorSlot::Poc && !config.show_poc {
                return None;
            }
            let selected = config.colors.color_for(slot);
            let color_choices = theme_color_control(selected, theme_accents, move |accent| {
                Message::FootprintPocConfigChanged(config.with_colors(config.colors.with_color(
                    slot,
                    ThemeColor::with_accent(selected.role, accent, selected.shade),
                )))
            });
            let shade_picklist =
                pick_list(ThemeColorShade::ALL, Some(selected.shade), move |shade| {
                    Message::FootprintPocConfigChanged(config.with_colors(
                        config.colors.with_color(
                            slot,
                            ThemeColor::with_accent(selected.role, selected.accent, shade),
                        ),
                    ))
                })
                .width(Length::Fill);

            let setting = column![color_choices, shade_picklist]
                .width(Length::Fill)
                .spacing(4);

            Some(
                InspectorSection::titled(spec.label, setting)
                    .with_modal_container()
                    .into_element(),
            )
        });

    sections = sections.extend(controls);
    sections.into()
}

fn footprint_imbalance_section(
    config: FootprintImbalanceConfig,
    trade_data_enabled: bool,
    theme_accents: ThemeAccents,
) -> Element<'static, Message> {
    let toggle = checkbox(config.show)
        .label("Imbalance")
        .spacing(8)
        .text_size(crate::style::text_size::SECTION)
        .on_toggle_maybe(trade_data_enabled.then_some(move |show| {
            Message::FootprintImbalanceConfigChanged(config.with_show(show))
        }))
        .width(Length::Fill);
    let toggle = tooltip(
        toggle,
        (!trade_data_enabled).then_some("Enable trade data in pane settings to use."),
        TooltipPosition::Right,
    );

    if !config.show {
        return inspector::modal_container(toggle);
    }

    let threshold = classic_slider_row(
        Some(text("Ask:Bid threshold")),
        100.0..=800.0,
        config.threshold_percent as f32,
        move |threshold_percent| {
            Message::FootprintImbalanceConfigChanged(
                config.with_threshold_percent(threshold_percent.round() as usize),
            )
        },
        |value| format!("{value:.0}%"),
        Some(25.0),
    );
    let imbalance = InspectorSection::new(toggle, threshold).into_element();
    let ignore_zeros = checkbox(config.ignore_zeros)
        .label("Ignore zeros")
        .on_toggle(move |ignore_zeros| {
            Message::FootprintImbalanceConfigChanged(config.with_ignore_zeros(ignore_zeros))
        });
    let color_choices = theme_color_control(config.color, theme_accents, move |accent| {
        Message::FootprintImbalanceConfigChanged(config.with_color(ThemeColor::with_accent(
            config.color.role,
            accent,
            config.color.shade,
        )))
    });
    let shade_picklist =
        pick_list(
            ThemeColorShade::ALL,
            Some(config.color.shade),
            move |shade| {
                Message::FootprintImbalanceConfigChanged(config.with_color(
                    ThemeColor::with_accent(config.color.role, config.color.accent, shade),
                ))
            },
        )
        .width(Length::Fill);

    let marker_color = InspectorSection::titled(
        "Marker color",
        column![color_choices, shade_picklist].spacing(8),
    )
    .into_element();

    inspector::modal_container(
        split_column![
            imbalance,
            ignore_zeros,
            marker_color;
            spacing = inspector::MODAL_SECTION_SPACING
        ]
        .width(Length::Fill),
    )
}

/// Order-flow reads drawn on the footprint cells and the summary band.
fn footprint_reads_section(config: FootprintReadsConfig) -> Element<'static, Message> {
    let toggle = |label: &'static str,
                  hint: &'static str,
                  value: bool,
                  set: fn(FootprintReadsConfig, bool) -> FootprintReadsConfig| {
        tooltip(
            checkbox(value)
                .label(label)
                .spacing(8)
                .on_toggle(move |on| Message::FootprintReadsConfigChanged(set(config, on)))
                .width(Length::Fill),
            Some(hint),
            TooltipPosition::Right,
        )
    };
    InspectorSection::titled(
        "Order-flow reads",
        column![
            toggle(
                "Stacked imbalances",
                "3 or more diagonal imbalances in a row on one side: shaded green (buyers) or red (sellers). Uses the imbalance threshold above.",
                config.stacked,
                |config, stacked| FootprintReadsConfig { stacked, ..config },
            ),
            column![toggle(
                "Unfinished auctions",
                "A closed bar's high or low where both bid and ask traded at the extreme row (unfinished business). The dotted line stays until price comes back to it.",
                config.unfinished,
                |config, unfinished| FootprintReadsConfig { unfinished, ..config },
            )]
            .push(if config.unfinished { unfinished_auction_controls(config) } else { iced::widget::Space::new().into() })
            .spacing(if config.unfinished { 8 } else { 0 }),
            column![toggle(
                "Absorption",
                "ABS line: heavy selling into a bar's lower third (or buying into its upper third) that did not push price on: passive orders took it (ATAS). Seen on the bar still trading: ABS? (faint) while price holds there, ABS (solid) once price moved away, ABS x (dotted) when price traded through it. The label gives the aggressor against the bar's average row.",
                config.absorption,
                |config, absorption| FootprintReadsConfig { absorption, ..config },
            )]
            .push(if config.absorption { absorption_controls(config) } else { iced::widget::Space::new().into() })
            .spacing(if config.absorption { 8 } else { 0 }),
            toggle(
                "Delta divergence",
                "Amber outline on the delta cell of a bar that closed against its own delta (up on net selling, or down on net buying).",
                config.divergence,
                |config, divergence| FootprintReadsConfig { divergence, ..config },
            ),
            toggle(
                "Exhaustion prints",
                "EX at a bar's high or low: almost nothing traded at the extreme after one side drove price there, so the push ran out (the opposite of an unfinished auction).",
                config.exhaustion,
                |config, exhaustion| FootprintReadsConfig { exhaustion, ..config },
            ),
            toggle(
                "Stop runs",
                "BUY STOPS / SELL STOPS: a bar traded beyond the high (low) of the 20 bars before it, where stops rest, on 1.5x their volume or more, then closed back inside. The dashed line marks the level that was run.",
                config.stop_runs,
                |config, stop_runs| FootprintReadsConfig { stop_runs, ..config },
            ),
            toggle(
                "POC migration",
                "A thin gold path through every bar's POC (where most traded): rising POCs = value accepted higher, falling = lower. POC \u{2191} / POC \u{2193} marks the third bar in a row moving the same way.",
                config.poc_migration,
                |config, poc_migration| FootprintReadsConfig { poc_migration, ..config },
            ),
            toggle(
                "Delta flip",
                "\u{394} flip under (over) a bar whose delta turned to net buying (selling) right after a bar of the other side, both at least 15 % one-sided: the aggressor changed.",
                config.delta_flip,
                |config, delta_flip| FootprintReadsConfig { delta_flip, ..config },
            ),
            toggle(
                "Big clusters (Cluster Search)",
                "Yellow frame on the price cells with the most volume on screen (the top 1 %): where the size traded.",
                config.cluster_search,
                |config, cluster_search| FootprintReadsConfig { cluster_search, ..config },
            ),
            toggle(
                "Dynamic levels (developing POC / VA)",
                "The day's (UTC) volume POC in yellow and value area high / low (70 %) as they developed, bar by bar, as stepped lines.",
                config.dynamic_levels,
                |config, dynamic_levels| FootprintReadsConfig { dynamic_levels, ..config },
            ),
        ]
        .spacing(8),
    )
    .with_modal_container()
    .into_element()
}

/// Which unfinished auctions are shown, and the custom limits.
fn unfinished_auction_controls(config: FootprintReadsConfig) -> Element<'static, Message> {
    use data::chart::kline::UaMode;
    let mode = pick_list(UaMode::ALL, Some(config.ua_mode), move |ua_mode| {
        Message::FootprintReadsConfigChanged(FootprintReadsConfig { ua_mode, ..config })
    })
    .width(Length::Fill);
    let hint = match config.ua_mode {
        UaMode::Standard => {
            "Every bar extreme where both bid and ask traded, as ATAS and NinjaTrader show it with no filter."
        }
        UaMode::Important => {
            "Both sides real (the smaller at least 20% of the larger), the row at least 20% of the bar's average row, the 3 nearest above and below the price."
        }
        UaMode::Custom => "Your own limits below.",
    };
    let mut controls = column![
        text("Unfinished auctions show").size(crate::style::text_size::SECTION),
        mode,
        text(hint)
            .size(11)
            .style(|theme: &iced::Theme| iced::widget::text::Style {
                color: Some(theme.extended_palette().background.weak.text),
            }),
    ]
    .spacing(6);
    if config.ua_mode == UaMode::Custom {
        let balance = classic_slider_row(
            Some(text("Smaller side vs larger")),
            0.0..=100.0,
            f32::from(config.ua_balance_pct),
            move |v: f32| {
                Message::FootprintReadsConfigChanged(FootprintReadsConfig {
                    ua_balance_pct: v.round() as u16,
                    ..config
                })
            },
            |v| {
                if *v < 0.5 {
                    "Off".to_string()
                } else {
                    format!("{v:.0}%")
                }
            },
            Some(5.0),
        );
        let row = classic_slider_row(
            Some(text("Row vs bar's average row")),
            0.0..=200.0,
            f32::from(config.ua_row_pct),
            move |v: f32| {
                Message::FootprintReadsConfigChanged(FootprintReadsConfig {
                    ua_row_pct: v.round() as u16,
                    ..config
                })
            },
            |v| {
                if *v < 0.5 {
                    "Off".to_string()
                } else {
                    format!("{v:.0}%")
                }
            },
            Some(5.0),
        );
        // the ATAS volume filter, on a log scale (BTC and gold rows differ by 100x)
        let exponent = if config.ua_min_volume == 0 {
            0.0
        } else {
            (config.ua_min_volume as f32).log10().clamp(0.0, 9.0)
        };
        let volume = classic_slider_row(
            Some(text("Min volume each side")),
            0.0..=9.0,
            exponent,
            move |e: f32| {
                let ua_min_volume = if e < 0.05 {
                    0
                } else {
                    10f64.powf(f64::from(e)).round() as u64
                };
                Message::FootprintReadsConfigChanged(FootprintReadsConfig {
                    ua_min_volume,
                    ..config
                })
            },
            |e| {
                if *e < 0.05 {
                    "Off".to_string()
                } else {
                    let v = 10f64.powf(f64::from(*e));
                    if v >= 1e6 {
                        format!("{:.1}M", v / 1e6)
                    } else if v >= 1e3 {
                        format!("{:.1}K", v / 1e3)
                    } else {
                        format!("{v:.0}")
                    }
                }
            },
            Some(0.1),
        );
        let lines = classic_slider_row(
            Some(text("Nearest lines per side")),
            0.0..=20.0,
            f32::from(config.ua_lines),
            move |v: f32| {
                Message::FootprintReadsConfigChanged(FootprintReadsConfig {
                    ua_lines: v.round() as u8,
                    ..config
                })
            },
            |v| {
                if *v < 0.5 {
                    "All".to_string()
                } else {
                    format!("{v:.0}")
                }
            },
            Some(1.0),
        );
        controls = controls.push(balance).push(row).push(volume).push(lines);
    }
    iced::widget::container(controls)
        .padding(iced::Padding {
            left: 26.0,
            ..iced::Padding::ZERO
        })
        .into()
}

/// The absorption limits.
fn absorption_controls(config: FootprintReadsConfig) -> Element<'static, Message> {
    let set = move |c: FootprintReadsConfig| Message::FootprintReadsConfigChanged(c);
    let pct = |v: &f32| format!("{v:.0}%");
    let ratio = classic_slider_row(
        Some(text("Aggressor vs other side")),
        150.0..=1000.0,
        f32::from(config.abs_ratio_pct),
        move |v: f32| {
            set(FootprintReadsConfig {
                abs_ratio_pct: v.round() as u16,
                ..config
            })
        },
        |v| format!("{:.1}x", v / 100.0),
        Some(50.0),
    );
    let heavy = classic_slider_row(
        Some(text("Heavy vs bar's average row")),
        100.0..=2000.0,
        f32::from(config.abs_heavy_pct),
        move |v: f32| {
            set(FootprintReadsConfig {
                abs_heavy_pct: v.round() as u16,
                ..config
            })
        },
        |v| format!("{:.1}x", v / 100.0),
        Some(50.0),
    );
    let stack = classic_slider_row(
        Some(text("Heavy rows in a row")),
        1.0..=5.0,
        f32::from(config.abs_stack),
        move |v: f32| {
            set(FootprintReadsConfig {
                abs_stack: v.round() as u8,
                ..config
            })
        },
        |v| format!("{v:.0}"),
        Some(1.0),
    );
    let bounce = classic_slider_row(
        Some(text("Move away to confirm (of avg bar)")),
        5.0..=100.0,
        f32::from(config.abs_bounce_pct),
        move |v: f32| {
            set(FootprintReadsConfig {
                abs_bounce_pct: v.round() as u16,
                ..config
            })
        },
        pct,
        Some(5.0),
    );
    let lines = classic_slider_row(
        Some(text("Nearest lines per side")),
        0.0..=10.0,
        f32::from(config.abs_lines),
        move |v: f32| {
            set(FootprintReadsConfig {
                abs_lines: v.round() as u8,
                ..config
            })
        },
        |v| {
            if *v < 0.5 {
                "All".to_string()
            } else {
                format!("{v:.0}")
            }
        },
        Some(1.0),
    );
    let controls = column![ratio, heavy, stack, bounce, lines].spacing(6);
    iced::widget::container(controls)
        .padding(iced::Padding {
            left: 26.0,
            ..iced::Padding::ZERO
        })
        .into()
}

/// Rows of the statistics table under the footprint.
fn footprint_stats_section(config: FootprintStatsConfig) -> Element<'static, Message> {
    let toggle = |label: &'static str,
                  hint: &'static str,
                  value: bool,
                  set: fn(FootprintStatsConfig, bool) -> FootprintStatsConfig| {
        tooltip(
            checkbox(value)
                .label(label)
                .spacing(8)
                .on_toggle(move |on| Message::FootprintStatsConfigChanged(set(config, on)))
                .width(Length::Fill),
            Some(hint),
            TooltipPosition::Right,
        )
    };
    InspectorSection::titled(
        "Statistics table",
        column![
            toggle(
                "Delta",
                "Buy minus sell volume of each bar. Green = buyers were the aggressors, red = sellers; deeper for larger values.",
                config.delta,
                |config, delta| FootprintStatsConfig { delta, ..config },
            ),
            toggle(
                "Delta %",
                "Delta as a share of the bar's volume: (buy - sell) / (buy + sell). +100 % = only buying, -100 % = only selling.",
                config.delta_pct,
                |config, delta_pct| FootprintStatsConfig { delta_pct, ..config },
            ),
            toggle(
                "Session delta",
                "Cumulative delta since 00:00 UTC, restarting each day.",
                config.session_delta,
                |config, session_delta| FootprintStatsConfig { session_delta, ..config },
            ),
            toggle(
                "Delta change",
                "The bar's delta minus the previous bar's delta.",
                config.delta_change,
                |config, delta_change| FootprintStatsConfig { delta_change, ..config },
            ),
            toggle(
                "CVD",
                "Cumulative volume delta over every loaded bar (no daily reset).",
                config.cvd,
                |config, cvd| FootprintStatsConfig { cvd, ..config },
            ),
            toggle(
                "Volume",
                "Traded volume of each bar.",
                config.volume,
                |config, volume| FootprintStatsConfig { volume, ..config },
            ),
            toggle(
                "LIQ (liquidations)",
                "Forced liquidations in each bar, in quote currency, from Binance, Bybit and OKX USDT perpetuals added together (public streams, gold = XAUUSDT; Bybit and OKX count for the bars they were connected). Red = mostly longs liquidated, green = mostly shorts. Exchanges may not send every liquidation (Binance: at most one per symbol per second), so the totals are a floor. Recorded while VAYNEX runs (kept 7 days); bars from before show -.",
                config.liquidations,
                |config, liquidations| FootprintStatsConfig { liquidations, ..config },
            ),
        ]
        .spacing(8),
    )
    .with_modal_container()
    .into_element()
}

fn footprint_cfg_view(
    footprint: FootprintConfig,
    trade_data_enabled: bool,
    theme_accents: ThemeAccents,
) -> Element<'static, Message> {
    column![
        footprint_mode_section(footprint),
        footprint_section(footprint),
        footprint_display_section(footprint, theme_accents),
        footprint_presets_section(footprint),
        footprint_imbalance_section(footprint.imbalance, trade_data_enabled, theme_accents),
        footprint_reads_section(footprint.reads),
        footprint_stats_section(footprint.stats),
        footprint_poc_section(footprint.poc, trade_data_enabled, theme_accents),
    ]
    .spacing(inspector::MODAL_SECTION_SPACING)
    .align_x(Alignment::Start)
    .into()
}

fn study_cfg_view(
    modal: StudySettingsState,
    study: KlineStudy,
    basis: data::chart::Basis,
    theme_accents: ThemeAccents,
) -> (inspector::InspectorTab, Element<'static, Message>) {
    let content_for_tab = |tab| {
        study::view(study, basis, theme_accents, tab).map(|content| content.map(Message::Study))
    };

    inspector::tabbed_content(
        modal.tab(),
        Message::StudyTabSelected,
        [
            (
                inspector::InspectorTab::Inputs,
                content_for_tab(inspector::InspectorTab::Inputs),
            ),
            (
                inspector::InspectorTab::Style,
                content_for_tab(inspector::InspectorTab::Style),
            ),
            (
                inspector::InspectorTab::Source,
                content_for_tab(inspector::InspectorTab::Source),
            ),
        ],
    )
}

fn candlestick_color_section<'a>(
    config: CandlestickConfig,
    theme_accents: ThemeAccents,
) -> Element<'a, Message> {
    let colors = config.colors;
    let controls = [
        (CandlestickColorSlot::Bullish, "Bullish"),
        (CandlestickColorSlot::Bearish, "Bearish"),
    ]
    .into_iter()
    .map(|(slot, label)| {
        let selected = colors.color_for(slot);
        let color_choices = theme_color_control(selected, theme_accents, move |accent| {
            Message::CandlestickSettings(CandlestickSettingsMessage::Config(config.with_color(
                slot,
                ThemeColor::with_accent(selected.role, accent, selected.shade),
            )))
        });
        let shade_picklist = pick_list(ThemeColorShade::ALL, Some(selected.shade), move |shade| {
            Message::CandlestickSettings(CandlestickSettingsMessage::Config(config.with_color(
                slot,
                ThemeColor::with_accent(selected.role, selected.accent, shade),
            )))
        })
        .width(Length::Fill);

        // exact colours, the TradingView palette
        const PALETTE: [[u8; 3]; 14] = [
            [8, 153, 129],
            [38, 166, 154],
            [76, 175, 80],
            [0, 188, 212],
            [41, 98, 255],
            [156, 39, 176],
            [242, 54, 69],
            [239, 83, 80],
            [233, 30, 99],
            [255, 152, 0],
            [255, 235, 59],
            [255, 255, 255],
            [120, 123, 134],
            [19, 23, 34],
        ];
        let current = config.colors.rgb_for(slot);
        let swatches = PALETTE
            .iter()
            .fold(iced::widget::row![].spacing(3), |r, &rgb| {
                let picked = current == Some(rgb);
                r.push(
                    iced::widget::button(iced::widget::space().width(14).height(14))
                        .padding(0)
                        .style(move |_theme, _status| iced::widget::button::Style {
                            background: Some(iced::Color::from_rgb8(rgb[0], rgb[1], rgb[2]).into()),
                            border: iced::Border {
                                color: if picked {
                                    iced::Color::WHITE
                                } else {
                                    iced::Color::from_rgba8(128, 128, 128, 0.6)
                                },
                                width: if picked { 2.0 } else { 1.0 },
                                radius: 3.0.into(),
                            },
                            ..Default::default()
                        })
                        .on_press(Message::CandlestickSettings(
                            CandlestickSettingsMessage::Config(
                                config.with_color(slot, selected).with_rgb(slot, Some(rgb)),
                            ),
                        )),
                )
            });

        let controls = column![swatches, color_choices, shade_picklist]
            .width(Length::Fill)
            .spacing(4);

        settings_row(label, controls)
    });

    column(controls).spacing(8).into()
}

fn parse_trade_history_bound(input: &str, end: bool) -> Option<u64> {
    let input = input.trim();
    let time = chrono::NaiveDateTime::parse_from_str(input, "%Y-%m-%d %H:%M:%S%.f")
        .or_else(|_| chrono::NaiveDateTime::parse_from_str(input, "%Y-%m-%d %H:%M"))
        .ok()
        .or_else(|| {
            let day = chrono::NaiveDate::parse_from_str(input, "%Y-%m-%d").ok()?;
            let day = if end { day.succ_opt()? } else { day };
            day.and_hms_opt(0, 0, 0)
        })?;
    u64::try_from(time.and_utc().timestamp_millis()).ok()
}

fn trade_history_selection(
    start: &str,
    end: &str,
    now: u64,
) -> Result<(Option<u64>, u64), &'static str> {
    let end = parse_trade_history_bound(end, true).ok_or("Enter a valid end date or time.")?;
    if end > now {
        return Err("End time must be in the past.");
    }
    if start.trim().is_empty() {
        return Ok((None, end));
    }
    let start =
        parse_trade_history_bound(start, false).ok_or("Enter a valid start date or time.")?;
    let span = end
        .checked_sub(start)
        .filter(|&span| span > 0)
        .ok_or("Start time must be before end time.")?;
    if span > TradeBarHistory::MAX_WINDOW_MS {
        return Err("Choose a range of 180 days or less.");
    }
    Ok((Some(start), end))
}

fn trade_history_input_stamp(ms: u64) -> String {
    chrono::DateTime::from_timestamp_millis(ms as i64).map_or_else(String::new, |t| {
        t.format("%Y-%m-%d %H:%M:%S%.3f").to_string()
    })
}

pub(super) fn trade_history_stamp(ms: u64) -> String {
    chrono::DateTime::from_timestamp_millis(ms as i64)
        .map_or_else(String::new, |t| t.format("%Y-%m-%d %H:%M").to_string())
}

#[derive(Clone, Copy)]
struct TradeBarDraft<'a> {
    amount: Option<&'a str>,
    reversal: Option<&'a str>,
    range_start: Option<&'a str>,
    range_end: Option<&'a str>,
    show_range: bool,
}

fn point_figure_box_ticks(price: &str, tick: f64) -> Option<u64> {
    let value = price.trim().parse::<f64>().ok()?;
    let ticks = value / tick;
    let rounded = ticks.round();
    let tolerance = ticks.abs().max(1.0) * 8.0 * f64::EPSILON;
    (ticks.is_finite()
        && rounded >= 1.0
        && rounded <= f64::from(u32::MAX)
        && (ticks - rounded).abs() <= tolerance)
        .then_some(rounded as u64)
}

fn point_figure_controls<'a>(
    ticker: TickerInfo,
    config: CandlestickConfig,
    period: EventBars,
    ticks: u32,
    reversal: u8,
    draft: TradeBarDraft<'_>,
) -> iced::widget::Column<'a, Message> {
    use CandlestickSettingsMessage as Action;
    let message = Message::CandlestickSettings;
    let tick = ticker.min_ticksize.as_f64();
    let precision = (-ticker.min_ticksize.power).max(0) as usize;
    let saved_price = format!("{:.*}", precision, tick * f64::from(ticks));
    let saved_reversal = reversal.to_string();
    let price = draft.amount.unwrap_or(&saved_price);
    let reversal = draft.reversal.unwrap_or(&saved_reversal);
    let parsed_ticks = point_figure_box_ticks(price, tick);
    let parsed_reversal = reversal
        .trim()
        .parse::<u8>()
        .ok()
        .filter(|r| (2..=20).contains(r));
    let candidate = parsed_ticks
        .zip(parsed_reversal)
        .and_then(|(ticks, reversal)| PriceChartType::PointAndFigure.event(ticks, reversal));
    let apply = candidate
        .filter(|&candidate| candidate != period)
        .map(|candidate| {
            message(Action::ApplyPeriod(
                PriceChartType::PointAndFigure,
                candidate,
            ))
        });
    let explanation = match (parsed_ticks, parsed_reversal) {
        (Some(ticks), Some(reversal)) => format!(
            "{ticks} ticks per box. New X/O column after a {:.*} price reversal.",
            precision,
            tick * ticks as f64 * f64::from(reversal)
        ),
        (None, _) => format!("Enter a box size in steps of {tick:.precision$}."),
        (_, None) => "Enter a reversal from 2 to 20 boxes.".to_owned(),
    };
    let source_tip = if config.point_figure_source.timeframe().is_some() {
        "Uses closed candles. Intrabar moves and trade volume are unavailable."
    } else {
        "Trades show price moves in detail. Use candle closes to see more days at once."
    };

    column![
        text("Data source").size(12),
        pick_list(
            PointFigureSource::ALL.as_slice(),
            Some(config.point_figure_source),
            move |point_figure_source| message(Action::Config(CandlestickConfig {
                point_figure_source,
                ..config
            })),
        )
        .width(Length::Fill),
        text(source_tip).size(11),
        row![
            column![
                text("Box size (price)").size(12),
                text_input("Price", price)
                    .on_input(move |value| message(Action::PeriodInput(value)))
                    .on_submit_maybe(apply.clone()),
            ]
            .width(Length::Fill)
            .spacing(3),
            column![
                text("Reversal (boxes)").size(12),
                text_input("2 to 20", reversal)
                    .on_input(move |value| message(Action::ReversalInput(value)))
                    .on_submit_maybe(apply.clone()),
            ]
            .width(Length::Fill)
            .spacing(3),
        ]
        .spacing(6),
        text(explanation).size(11),
        button("Apply box settings").on_press_maybe(apply),
        text("Display").size(12),
        pick_list(
            PointFigureDisplay::ALL.as_slice(),
            Some(config.point_figure_display),
            move |point_figure_display| {
                message(Action::Config(CandlestickConfig {
                    point_figure_display,
                    ..config
                }))
            }
        )
        .width(Length::Fill),
        text(match config.point_figure_display {
            PointFigureDisplay::Columns => "Shows the price range of each column.",
            _ => "Zoom in to see each box. Hover a column for its exact box count.",
        })
        .size(11),
    ]
    .spacing(6)
}

fn candlestick_cfg_view<'a>(
    ticker: TickerInfo,
    config: CandlestickConfig,
    mark: MarkKind,
    basis: Basis,
    draft: TradeBarDraft<'_>,
    can_go_newer: bool,
    loaded_trades: Option<(exchange::UnixMs, exchange::UnixMs, usize)>,
    base_series: Option<SeriesStyleEntry>,
    theme_accents: ThemeAccents,
) -> Element<'a, Message> {
    let opacity = config.opacity_percent.clamp(
        MIN_CANDLESTICK_OPACITY_PERCENT,
        MAX_CANDLESTICK_OPACITY_PERCENT,
    );
    let opacity_section = || {
        classic_slider_row(
            Some(text("Opacity")),
            f32::from(MIN_CANDLESTICK_OPACITY_PERCENT)..=f32::from(MAX_CANDLESTICK_OPACITY_PERCENT),
            f32::from(opacity),
            move |value| {
                Message::CandlestickSettings(CandlestickSettingsMessage::Config(
                    config.with_opacity_percent(value.round() as u8),
                ))
            },
            |value| format!("{value:.0}%"),
            Some(5.0),
        )
    };

    let chart_type = PriceChartType::for_display(config.price_chart_type, mark, basis);
    let picker = pick_list(
        if chart_type.is_event() {
            PriceChartType::trade_types()
        } else {
            PriceChartType::candle_types()
        },
        Some(chart_type),
        |kind| Message::CandlestickSettings(CandlestickSettingsMessage::Type(kind)),
    )
    .width(Length::Fill);
    let ticker_label = crate::widget::text::body(ticker.ticker.symbol_and_exchange_string());
    let mut display = column![picker].spacing(8);
    let point_figure = chart_type == PriceChartType::PointAndFigure;
    if !chart_type.is_event() && !chart_type.is_line() {
        display = display.push(opacity_section());
    }
    if let Basis::Event(period) = basis {
        if let EventBars::PointAndFigure { ticks, reversal } = period {
            display = display.push(point_figure_controls(
                ticker, config, period, ticks, reversal, draft,
            ));
        } else {
            let (amount, label, tip) = match period {
                EventBars::Volume { amount } => (
                    amount,
                    match (
                        ticker.market_type(),
                        exchange::unit::qty::volume_size_unit(),
                    ) {
                        (exchange::adapter::MarketKind::InversePerps, _) => "Volume per bar (USD)",
                        (_, exchange::SizeUnit::Quote) => "Volume per bar (quote value)",
                        (_, exchange::SizeUnit::Base) => "Volume per bar (base quantity)",
                    },
                    "A trade that reaches the threshold stays whole in that bar.",
                ),
                EventBars::Range { ticks } => (
                    u64::from(ticks),
                    "High–low range (ticks)",
                    "The bar closes when trades reach or exceed the range.",
                ),
                EventBars::Renko { ticks } => (
                    u64::from(ticks),
                    "Brick size (ticks)",
                    "Fixed-size bricks follow price. A reversal needs two bricks.",
                ),
                EventBars::PointAndFigure { .. } => unreachable!(),
            };
            let saved_amount = amount.to_string();
            let amount_value = draft.amount.unwrap_or(&saved_amount);
            let parsed = amount_value
                .trim()
                .parse::<u64>()
                .ok()
                .and_then(|amount| chart_type.event(amount, 3));
            let apply = parsed.filter(|&next| next != period).map(|next| {
                Message::CandlestickSettings(CandlestickSettingsMessage::ApplyPeriod(
                    chart_type, next,
                ))
            });
            let mut bar_size = column![
                text(label).size(12),
                text_input("", amount_value)
                    .on_input(|value| {
                        Message::CandlestickSettings(CandlestickSettingsMessage::PeriodInput(value))
                    })
                    .on_submit_maybe(apply.clone()),
            ]
            .spacing(6);
            if let Some(EventBars::Range { ticks } | EventBars::Renko { ticks }) = parsed {
                let precision = (-ticker.min_ticksize.power).max(0) as usize;
                let distance = ticker.min_ticksize.as_f64() * f64::from(ticks);
                let distance_label = match chart_type {
                    PriceChartType::Renko => format!(
                        "Brick {distance:.precision$} · Reversal {:.precision$}",
                        distance * 2.0,
                    ),
                    _ => format!("Price range {distance:.precision$}"),
                };
                bar_size = bar_size.push(text(distance_label).size(11));
            }
            let hint = if parsed.is_none() {
                "Enter a positive whole number within the supported range."
            } else {
                tip
            };
            bar_size = bar_size
                .push(text(hint).size(11))
                .push(button("Apply size").on_press_maybe(apply));
            display = display.push(InspectorSection::titled("Bar size", bar_size).into_element());
        }
    }
    if matches!(basis, Basis::Event(_)) {
        let loaded_label = loaded_trades.map(|(first, last, count)| {
            format!(
                "Loaded {} to {} UTC | {} {}",
                trade_history_stamp(first.as_u64()),
                trade_history_stamp(last.as_u64()),
                count,
                if chart_type == PriceChartType::PointAndFigure
                    && config.point_figure_source.timeframe().is_some()
                {
                    "closes"
                } else {
                    "trades"
                }
            )
        });
        let saved_start = config
            .trade_bar_start_utc
            .map(trade_history_input_stamp)
            .unwrap_or_default();
        let saved_end = config
            .trade_bar_end_utc
            .map(trade_history_input_stamp)
            .unwrap_or_default();
        let start = draft.range_start.unwrap_or(&saved_start);
        let end = draft.range_end.unwrap_or(&saved_end);
        let older = loaded_trades
            .map(|(first, _, _)| first.as_u64())
            .filter(|&first| config.older_history_end(basis, first).is_some())
            .map(|first| {
                Message::CandlestickSettings(CandlestickSettingsMessage::HistoryOlder(first))
            });
        let requested = trade_history_selection(start, end, exchange::UnixMs::now().as_u64());
        let load = requested
            .ok()
            .filter(|&(from, to)| {
                config.trade_bar_start_utc != from || config.trade_bar_end_utc != Some(to)
            })
            .map(|(from, to)| {
                Message::CandlestickSettings(CandlestickSettingsMessage::Config(
                    CandlestickConfig {
                        trade_bar_start_utc: from,
                        trade_bar_end_utc: Some(to),
                        ..config
                    },
                ))
            });
        let latest = config
            .trade_bar_end_utc
            .is_some()
            .then_some(Message::CandlestickSettings(
                CandlestickSettingsMessage::Config(CandlestickConfig {
                    trade_bar_start_utc: None,
                    trade_bar_end_utc: None,
                    ..config
                }),
            ));
        let show_range = draft.show_range;
        let using_closes = point_figure && config.point_figure_source.timeframe().is_some();
        let config_message = Message::CandlestickSettings;
        let mut history = column![
            text(if config.trade_bar_start_utc.is_some() {
                "Lookback for latest view"
            } else {
                "Lookback"
            })
            .size(12),
            pick_list(
                TradeBarHistory::ALL.as_slice(),
                Some(config.trade_bar_history),
                move |history| {
                    config_message(CandlestickSettingsMessage::Config(CandlestickConfig {
                        trade_bar_history: history,
                        ..config
                    }))
                }
            )
            .width(Length::Fill),
        ]
        .spacing(6);
        history = history.push(
            row![
                button(if show_range {
                    "Hide date range"
                } else {
                    "Custom date range"
                })
                .style(button::secondary)
                .on_press(config_message(
                    CandlestickSettingsMessage::ToggleHistoryRange
                )),
                button("Latest")
                    .style(button::secondary)
                    .on_press_maybe(latest.clone()),
            ]
            .spacing(6),
        );
        if !show_range && let Some(end) = config.trade_bar_end_utc {
            let label = if let Some(start) = config.trade_bar_start_utc {
                format!(
                    "Selected {} to {} UTC",
                    trade_history_stamp(start),
                    trade_history_stamp(end)
                )
            } else {
                format!("History ends {} UTC", trade_history_stamp(end))
            };
            history = history.push(text(label).size(11));
        }
        if show_range {
            let actions = row![button("Load range").on_press_maybe(load.clone())].spacing(6);
            history = history
                .push(text("UTC | YYYY-MM-DD or YYYY-MM-DD HH:MM").size(11))
                .push(text_input("Start (optional)", start).on_input(|value| {
                    Message::CandlestickSettings(CandlestickSettingsMessage::HistoryStartInput(
                        value,
                    ))
                }))
                .push(
                    text_input("End date or time", end)
                        .on_input(|value| {
                            Message::CandlestickSettings(
                                CandlestickSettingsMessage::HistoryEndInput(value),
                            )
                        })
                        .on_submit_maybe(load),
                )
                .push(actions);
            if (draft.range_start.is_some() || draft.range_end.is_some())
                && let Err(reason) = requested
            {
                history = history.push(text(reason).size(11));
            }
        }
        history = history.push(
            row![
                button("Older")
                    .style(button::secondary)
                    .on_press_maybe(older),
                button("Newer").style(button::secondary).on_press_maybe(
                    can_go_newer
                        .then_some(config_message(CandlestickSettingsMessage::HistoryNewer),)
                ),
            ]
            .spacing(6),
        );
        let requested_label = match (
            config.trade_bar_start_utc,
            config.trade_bar_history,
            using_closes,
        ) {
            (Some(_), _, _) => "Requested: custom date range.".to_owned(),
            (None, TradeBarHistory::Auto, true) => "Auto requests 7 days of closes.".to_owned(),
            (None, TradeBarHistory::Auto, false) => format!(
                "Auto targets {} bars within {} days.",
                TradeBarHistory::AUTO_TARGET_BARS,
                TradeBarHistory::Auto.days(),
            ),
            (None, history, _) => format!("Requested lookback: {}.", history),
        };
        history = history.push(text(requested_label).size(11));
        if !using_closes {
            history = history
                .push(text("Up to 500,000 trades per view. Use Older to browse more.").size(11));
        }
        if let Some(label) = loaded_label {
            history = history.push(text(label).size(11));
        }
        display = display.push(InspectorSection::titled("History", history).into_element());
    }
    if chart_type.is_event() {
        display = display.push(
            InspectorSection::titled("Appearance", column![opacity_section()]).into_element(),
        );
    }
    let display_section = InspectorSection::titled("Chart type", display)
        .with_modal_container()
        .into_element();

    let content = if matches!(mark, MarkKind::Candle) {
        column![
            ticker_label,
            display_section,
            candlestick_color_section(config, theme_accents),
        ]
        .spacing(inspector::MODAL_SECTION_SPACING)
        .align_x(Alignment::Start)
    } else {
        let mut content =
            column![ticker_label, display_section].spacing(inspector::MODAL_SECTION_SPACING);
        if let Some(series) = base_series {
            content = content.push(
                InspectorSection::titled(
                    "Line style",
                    series.view(theme_accents).map(Message::SeriesEditor),
                )
                .with_modal_container()
                .into_element(),
            );
        }
        content
    };

    content.into()
}

fn series_cfg_view<'a>(
    ticker: TickerInfo,
    series: Option<SeriesStyleEntry>,
    theme_accents: ThemeAccents,
) -> Element<'a, Message> {
    let mut content = column![crate::widget::text::body(
        ticker.ticker.symbol_and_exchange_string()
    ),]
    .spacing(inspector::MODAL_SECTION_SPACING);

    if let Some(series) = series {
        content = content.push(
            InspectorSection::titled(
                "Line",
                series.view(theme_accents).map(Message::SeriesEditor),
            )
            .with_modal_container()
            .into_element(),
        );
    }

    content.into()
}
#[derive(Debug, Clone, PartialEq)]
enum SettingsTarget {
    Main,
    Indicator(IndicatorSettingsState),
    Candlestick,
    Series(TickerInfo),
    Footprint,
    Study(StudySettingsState),
}

impl SettingsTarget {
    fn reset_message(&self, context: &SettingsContext<'_>, scope: ResetScope) -> Option<Message> {
        match self {
            SettingsTarget::Main | SettingsTarget::Footprint => {
                Some(Message::ResetFootprintSettings)
            }
            SettingsTarget::Indicator(modal) => Some(Message::Indicator {
                instance_id: modal.instance_id(),
                message: match scope {
                    ResetScope::Inputs => IndicatorIdSettingsMessage::ResetInputs,
                    ResetScope::Style => IndicatorIdSettingsMessage::ResetStyle,
                    ResetScope::All => return None,
                },
            }),
            SettingsTarget::Candlestick => Some(Message::CandlestickSettings(
                CandlestickSettingsMessage::Reset,
            )),
            SettingsTarget::Series(ticker) => Some(Message::ResetSeriesSettings(*ticker)),
            SettingsTarget::Study(modal) => {
                let study = context.studies.study(modal.study_id())?;
                let defaults = match scope {
                    ResetScope::Inputs => study.with_default_inputs(context.basis),
                    ResetScope::Style => study.with_default_style(),
                    ResetScope::All => return None,
                };
                Some(Message::Study(defaults))
            }
        }
    }

    fn selected_tab(&self) -> inspector::InspectorTab {
        match self {
            SettingsTarget::Indicator(modal) => modal.tab(),
            SettingsTarget::Study(modal) => modal.tab(),
            SettingsTarget::Main
            | SettingsTarget::Candlestick
            | SettingsTarget::Series(_)
            | SettingsTarget::Footprint => inspector::InspectorTab::Inputs,
        }
    }

    fn contextual_title(&self, context: SettingsContext<'_>) -> Option<String> {
        Some(match self {
            SettingsTarget::Main => return None,
            SettingsTarget::Indicator(modal) => modal.indicator().to_string(),
            SettingsTarget::Candlestick => {
                if matches!(
                    context.basis,
                    Basis::Event(EventBars::PointAndFigure { .. })
                ) {
                    "Point & Figure settings".to_owned()
                } else {
                    "Chart settings".to_owned()
                }
            }
            SettingsTarget::Series(_) => "Comparison ticker".to_owned(),
            SettingsTarget::Footprint => "Footprint".to_owned(),
            SettingsTarget::Study(modal) => context
                .studies
                .study(modal.study_id())
                .map_or_else(|| "Study".to_owned(), |study| study.to_string()),
        })
    }

    fn contextual_content<'a>(
        &'a self,
        context: SettingsContext<'a>,
        theme_accents: ThemeAccents,
        draft: TradeBarDraft<'_>,
        can_go_newer: bool,
    ) -> Option<(Option<inspector::InspectorTab>, Element<'a, ChartMessage>)> {
        let presentation = context.presentation();

        let content = match self {
            SettingsTarget::Main => return None,
            SettingsTarget::Indicator(modal) => {
                let (tab, content) = kline_indicator_cfg_view(
                    modal,
                    context
                        .indicators
                        .indicator_data_config(modal.instance_id()),
                    context.indicator_composition_settings(modal.instance_id()),
                    context.basis,
                    presentation.input_coverage.clone(),
                    context
                        .indicators
                        .indicator_style_config(modal.instance_id())
                        .unwrap_or_default(),
                    presentation
                        .presentation(modal.instance_id())
                        .and_then(|presentation| presentation.effective_mark),
                    presentation.style_slots_for(modal.instance_id(), &modal.indicator()),
                    modal
                        .indicator()
                        .mark_specs()
                        .iter()
                        .filter(|spec| {
                            !context
                                .indicators
                                .indicator_mark_selectable(modal.instance_id(), spec.mark)
                        })
                        .map(|spec| spec.mark)
                        .collect(),
                    theme_accents,
                    strategy_report_view(context.data, modal.instance_id()),
                );
                return Some((Some(tab), content.map(ChartMessage::Settings)));
            }
            SettingsTarget::Candlestick => candlestick_cfg_view(
                context.data.base_ticker(),
                context.options.candlestick,
                context
                    .indicators
                    .primary_mark()
                    .unwrap_or(MarkKind::Candle),
                context.basis,
                draft,
                can_go_newer,
                context.data.base_series().and_then(|series| {
                    let (first, last) = series.trade_time_range()?;
                    Some((first, last, series.raw_trades().len()))
                }),
                context.series_style_entry(context.data.base_ticker()),
                theme_accents,
            ),
            SettingsTarget::Series(ticker) => {
                series_cfg_view(*ticker, context.series_style_entry(*ticker), theme_accents)
            }
            SettingsTarget::Footprint => footprint_cfg_view(
                context.options.footprint,
                context.trade_data_enabled,
                theme_accents,
            ),
            SettingsTarget::Study(modal) => {
                let study = context.studies.study(modal.study_id())?;
                let (tab, content) = study_cfg_view(*modal, study, context.basis, theme_accents);
                return Some((Some(tab), content.map(ChartMessage::Settings)));
            }
        };

        Some((None, content.map(ChartMessage::Settings)))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetScope {
    Inputs,
    Style,
    All,
}

impl ResetScope {
    fn label(self) -> &'static str {
        match self {
            Self::Inputs => "Reset inputs",
            Self::Style => "Reset style",
            Self::All => "Reset settings",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct InspectorState {
    target: SettingsTarget,
    reset_confirmation: Option<ResetScope>,
    chart_period_input: Option<String>,
    chart_reversal_input: Option<String>,
    show_history_range: bool,
    history_start_input: Option<String>,
    history_end_input: Option<String>,
    newer_history: Vec<Option<u64>>,
}

impl Default for InspectorState {
    fn default() -> Self {
        Self {
            target: SettingsTarget::Main,
            reset_confirmation: None,
            chart_period_input: None,
            chart_reversal_input: None,
            show_history_range: false,
            history_start_input: None,
            history_end_input: None,
            newer_history: Vec::new(),
        }
    }
}

impl InspectorState {
    pub(super) fn can_go_newer(&self) -> bool {
        !self.newer_history.is_empty()
    }

    pub(super) fn contextual_title(&self, context: SettingsContext<'_>) -> Option<String> {
        self.target.contextual_title(context)
    }

    pub(super) fn contextual_content<'a>(
        &'a self,
        context: SettingsContext<'a>,
        theme_accents: ThemeAccents,
    ) -> Option<(Option<inspector::InspectorTab>, Element<'a, ChartMessage>)> {
        self.target.contextual_content(
            context,
            theme_accents,
            TradeBarDraft {
                amount: self.chart_period_input.as_deref(),
                reversal: self.chart_reversal_input.as_deref(),
                range_start: self.history_start_input.as_deref(),
                range_end: self.history_end_input.as_deref(),
                show_range: self.show_history_range,
            },
            self.can_go_newer(),
        )
    }

    fn cancel_reset_confirmation(&mut self) {
        self.reset_confirmation = None;
    }

    fn confirmed_reset_message(&mut self, context: &SettingsContext<'_>) -> Option<Message> {
        let scope = self.reset_confirmation.take()?;
        self.target.reset_message(context, scope)
    }

    fn set_target(&mut self, target: SettingsTarget) {
        self.target = target;
        self.cancel_reset_confirmation();
    }

    pub(super) fn reconcile_missing_target(&mut self, context: &SettingsContext<'_>) {
        let missing = match &self.target {
            SettingsTarget::Indicator(modal) => context
                .indicators
                .indicator_kind(modal.instance_id())
                .is_none(),
            SettingsTarget::Study(modal) => context.studies.study(modal.study_id()).is_none(),
            SettingsTarget::Series(ticker) => context.series_style_entry(*ticker).is_none(),
            SettingsTarget::Main | SettingsTarget::Candlestick | SettingsTarget::Footprint => false,
        };
        if missing {
            self.target = SettingsTarget::Main;
            self.cancel_reset_confirmation();
        }
    }

    pub(super) fn footer_view<'a>(
        &'a self,
        context: SettingsContext<'a>,
        tab: Option<inspector::InspectorTab>,
    ) -> Option<(f32, Element<'a, ChartMessage>)> {
        if matches!(self.target, SettingsTarget::Main) {
            return None;
        }

        let scope = match tab {
            Some(inspector::InspectorTab::Inputs) => ResetScope::Inputs,
            Some(inspector::InspectorTab::Style) => ResetScope::Style,
            Some(inspector::InspectorTab::Source | inspector::InspectorTab::Report) => return None,
            None => ResetScope::All,
        };
        self.target.reset_message(&context, scope)?;
        let confirming_reset = self.reset_confirmation == Some(scope);

        let reset: Element<'_, ChartMessage> = if confirming_reset {
            row![
                text(format!("{}?", scope.label()))
                    .size(style::text_size::EMPHASIS)
                    .align_y(Alignment::Center),
                row![
                    button(style::icon_text(style::Icon::Checkmark, 12))
                        .style(|theme, status| style::button::confirm(theme, status, true))
                        .on_press(ChartMessage::Settings(Message::ResetConfirmed)),
                    button(style::icon_text(style::Icon::Close, 12))
                        .style(|theme, status| style::button::cancel(theme, status, true))
                        .on_press(ChartMessage::Settings(Message::ResetCancelled)),
                ]
                .spacing(8)
            ]
            .align_y(Alignment::Center)
            .spacing(24)
            .padding([0, 12])
            .into()
        } else {
            button(text("Reset"))
                .on_press(ChartMessage::Settings(Message::ResetRequested(scope)))
                .into()
        };

        if confirming_reset {
            return Some((
                inspector::InspectorFooter::HEIGHT,
                iced::widget::container(reset)
                    .align_x(Alignment::End)
                    .width(Length::Fill)
                    .padding(0)
                    .style(crate::style::inspector_section)
                    .into(),
            ));
        }
        if tab == Some(inspector::InspectorTab::Inputs)
            && let SettingsTarget::Indicator(modal) = &self.target
        {
            let choices = context.indicator_attachment_choices(modal.instance_id());
            if !choices.is_empty() {
                let instance_id = modal.instance_id();
                let attach = pick_list(choices, None::<IndicatorAttachmentChoice>, move |choice| {
                    ChartMessage::Settings(Message::Indicator {
                        instance_id,
                        message: IndicatorIdSettingsMessage::AddOnSource(choice),
                    })
                })
                .placeholder("Attach an indicator")
                .width(Length::Fill);
                return Some((
                    inspector::InspectorFooter::HEIGHT,
                    row![attach, reset]
                        .align_y(Alignment::Center)
                        .spacing(8)
                        .into(),
                ));
            }
        }

        Some((
            inspector::InspectorFooter::HEIGHT,
            row![space::horizontal(), reset]
                .align_y(Alignment::Center)
                .into(),
        ))
    }

    pub(super) fn update(
        &mut self,
        message: Message,
        context: &SettingsContext<'_>,
    ) -> InspectorEffect {
        if let Message::SeriesEditor(message) = message {
            let ticker = match self.target {
                SettingsTarget::Candlestick => context.data.base_ticker(),
                SettingsTarget::Series(ticker) => ticker,
                _ => return InspectorEffect::None,
            };
            let Some(entry) = context.series_style_entry(ticker) else {
                return InspectorEffect::None;
            };
            return InspectorEffect::Command(match entry.change(message) {
                series_editor::Change::ColorChanged(ticker_info, color) => {
                    ChartCommand::SetSeriesColor { ticker_info, color }
                }
                series_editor::Change::LineWidthChanged(ticker_info, width) => {
                    ChartCommand::SetSeriesLineWidth { ticker_info, width }
                }
                series_editor::Change::StrokeStyleChanged(ticker_info, stroke_style) => {
                    ChartCommand::SetSeriesStrokeStyle {
                        ticker_info,
                        stroke_style,
                    }
                }
            });
        }

        if !matches!(
            &message,
            Message::ResetRequested(_) | Message::ResetConfirmed | Message::ResetCancelled
        ) {
            self.cancel_reset_confirmation();
        }

        match message {
            Message::ResetRequested(scope) => {
                self.reset_confirmation = self.target.reset_message(context, scope).map(|_| scope);
            }
            Message::ResetConfirmed => {
                let Some(message) = self.confirmed_reset_message(context) else {
                    return InspectorEffect::None;
                };
                return self.update(message, context);
            }
            Message::ResetCancelled => self.cancel_reset_confirmation(),
            Message::Indicator {
                instance_id,
                message,
            } => {
                let command = match message {
                    IndicatorIdSettingsMessage::TabSelected(tab) => {
                        if let SettingsTarget::Indicator(modal) = &mut self.target
                            && modal.instance_id() == instance_id
                        {
                            modal.select_tab(tab);
                        }
                        None
                    }
                    IndicatorIdSettingsMessage::OpenExternalUrl(url) => {
                        return InspectorEffect::OpenUrl(url);
                    }
                    IndicatorIdSettingsMessage::InputChanged { id, value, config } => {
                        if let SettingsTarget::Indicator(modal) = &mut self.target
                            && modal.instance_id() == instance_id
                        {
                            modal.set_input_draft(id, value);
                        }
                        config.map(|config| {
                            ChartCommand::indicator_input(IndicatorInputCommand::DataConfig {
                                id: instance_id,
                                config,
                            })
                        })
                    }
                    IndicatorIdSettingsMessage::DataConfig(config) => Some(
                        ChartCommand::indicator_input(IndicatorInputCommand::DataConfig {
                            id: instance_id,
                            config,
                        }),
                    ),
                    IndicatorIdSettingsMessage::AddOnSource(choice) => {
                        Some(ChartCommand::AddIndicatorOnSource {
                            kind: choice.kind,
                            input_id: choice.input_id,
                            source: choice.source,
                        })
                    }
                    IndicatorIdSettingsMessage::SourceSelected {
                        input_id,
                        selection,
                    } => match selection {
                        IndicatorSourceSelection::Declared => Some(ChartCommand::indicator_input(
                            IndicatorInputCommand::BaseSource {
                                id: instance_id,
                                input_id,
                                source: None,
                            },
                        )),
                        IndicatorSourceSelection::Base(source) => Some(
                            ChartCommand::indicator_input(IndicatorInputCommand::BaseSource {
                                id: instance_id,
                                input_id,
                                source: Some(source),
                            }),
                        ),
                        IndicatorSourceSelection::Indicator(source) => Some(
                            ChartCommand::indicator_input(IndicatorInputCommand::SourceBinding {
                                id: instance_id,
                                input_id,
                                source,
                            }),
                        ),
                    },
                    IndicatorIdSettingsMessage::Mark(mark) => context
                        .indicators
                        .indicator_mark_selectable(instance_id, mark)
                        .then_some(ChartCommand::indicator_style(IndicatorStyleCommand::Mark {
                            id: instance_id,
                            mark,
                        })),
                    IndicatorIdSettingsMessage::Color {
                        slot,
                        accent,
                        shade,
                    } => Some(ChartCommand::indicator_style(
                        IndicatorStyleCommand::Color {
                            id: instance_id,
                            slot,
                            accent,
                            shade,
                        },
                    )),
                    IndicatorIdSettingsMessage::FillVisible(visible) => Some(
                        ChartCommand::indicator_style(IndicatorStyleCommand::FillVisibility {
                            id: instance_id,
                            visible,
                        }),
                    ),
                    IndicatorIdSettingsMessage::LevelAlerts(on) => Some(
                        ChartCommand::indicator_style(IndicatorStyleCommand::LevelAlerts {
                            id: instance_id,
                            on,
                        }),
                    ),
                    IndicatorIdSettingsMessage::Opacity(percent) => Some(
                        ChartCommand::indicator_style(IndicatorStyleCommand::Opacity {
                            id: instance_id,
                            percent,
                        }),
                    ),
                    IndicatorIdSettingsMessage::LineWidth { slot, width } => Some(
                        ChartCommand::indicator_style(IndicatorStyleCommand::LineWidth {
                            id: instance_id,
                            slot,
                            width,
                        }),
                    ),
                    IndicatorIdSettingsMessage::StrokeStyle { slot, stroke_style } => Some(
                        ChartCommand::indicator_style(IndicatorStyleCommand::StrokeStyle {
                            id: instance_id,
                            slot,
                            stroke_style,
                        }),
                    ),
                    IndicatorIdSettingsMessage::ResetInputs => {
                        if let SettingsTarget::Indicator(modal) = &mut self.target
                            && modal.instance_id() == instance_id
                        {
                            modal.clear_input_drafts();
                        }
                        Some(ChartCommand::indicator_input(IndicatorInputCommand::Reset(
                            instance_id,
                        )))
                    }
                    IndicatorIdSettingsMessage::ResetStyle => Some(ChartCommand::indicator_style(
                        IndicatorStyleCommand::Reset(instance_id),
                    )),
                };

                if let Some(command) = command {
                    return InspectorEffect::Command(command);
                }
            }
            Message::StudyTabSelected(tab) => {
                if let SettingsTarget::Study(modal) = &mut self.target {
                    modal.select_tab(tab);
                }
            }
            Message::CandlestickSettings(message) => {
                let command = match message {
                    CandlestickSettingsMessage::Type(kind) => {
                        self.chart_period_input = None;
                        self.chart_reversal_input = None;
                        ChartCommand::SetPriceChartType { kind, period: None }
                    }
                    CandlestickSettingsMessage::PeriodInput(value) => {
                        self.chart_period_input = Some(value);
                        return InspectorEffect::None;
                    }
                    CandlestickSettingsMessage::ReversalInput(value) => {
                        self.chart_reversal_input = Some(value);
                        return InspectorEffect::None;
                    }
                    CandlestickSettingsMessage::ApplyPeriod(kind, period) => {
                        self.chart_period_input = None;
                        self.chart_reversal_input = None;
                        ChartCommand::SetPriceChartType {
                            kind,
                            period: Some(period),
                        }
                    }
                    CandlestickSettingsMessage::ToggleHistoryRange => {
                        self.show_history_range = !self.show_history_range;
                        return InspectorEffect::None;
                    }
                    CandlestickSettingsMessage::HistoryStartInput(date) => {
                        self.history_start_input = Some(date);
                        return InspectorEffect::None;
                    }
                    CandlestickSettingsMessage::HistoryEndInput(date) => {
                        self.history_end_input = Some(date);
                        return InspectorEffect::None;
                    }
                    CandlestickSettingsMessage::HistoryOlder(first) => {
                        let config = context.options.candlestick;
                        let Some(end) = config.older_history_end(context.basis, first) else {
                            return InspectorEffect::None;
                        };
                        self.history_start_input = None;
                        self.history_end_input = None;
                        self.newer_history.push(config.trade_bar_end_utc);
                        ChartCommand::SetCandlestickConfig {
                            config: CandlestickConfig {
                                trade_bar_end_utc: Some(end),
                                ..config
                            },
                        }
                    }
                    CandlestickSettingsMessage::HistoryNewer => {
                        let Some(end) = self.newer_history.pop() else {
                            return InspectorEffect::None;
                        };
                        self.history_start_input = None;
                        self.history_end_input = None;
                        ChartCommand::SetCandlestickConfig {
                            config: CandlestickConfig {
                                trade_bar_end_utc: end,
                                ..context.options.candlestick
                            },
                        }
                    }
                    CandlestickSettingsMessage::Config(config) => {
                        if context.options.candlestick.trade_bar_end_utc != config.trade_bar_end_utc
                            || context.options.candlestick.trade_bar_start_utc
                                != config.trade_bar_start_utc
                        {
                            self.history_start_input = None;
                            self.history_end_input = None;
                            self.newer_history.clear();
                        }
                        ChartCommand::SetCandlestickConfig { config }
                    }
                    CandlestickSettingsMessage::Mark(mark) => {
                        ChartCommand::SetCandlestickMark { mark }
                    }
                    CandlestickSettingsMessage::Reset => ChartCommand::ResetCandlestickSettings,
                };
                return InspectorEffect::Command(command);
            }
            Message::FootprintConfigChanged(config) => {
                return InspectorEffect::Command(ChartCommand::SetFootprintConfig { config });
            }
            Message::FootprintPresetName(name) => footprint_presets::set_name(name),
            Message::FootprintPresetSave(config) => footprint_presets::save(&config),
            Message::FootprintPresetRename(from) => footprint_presets::rename(&from),
            Message::FootprintPresetDelete(name) => footprint_presets::delete(&name),
            Message::FootprintPresetApply(name) => {
                if let Some(config) = footprint_presets::load(&name) {
                    return InspectorEffect::Command(ChartCommand::SetFootprintConfig { config });
                }
            }
            Message::ClusterKindSelected(kind) => {
                return InspectorEffect::Command(ChartCommand::SetFootprintClusterKind { kind });
            }
            Message::ClusterScalingSelected(scaling) => {
                return InspectorEffect::Command(ChartCommand::SetFootprintClusterScaling {
                    scaling,
                });
            }
            Message::FootprintImbalanceConfigChanged(config) => {
                return InspectorEffect::Command(ChartCommand::SetFootprintImbalanceConfig {
                    config,
                });
            }
            Message::FootprintStatsConfigChanged(config) => {
                return InspectorEffect::Command(ChartCommand::SetFootprintStatsConfig { config });
            }
            Message::FootprintReadsConfigChanged(config) => {
                return InspectorEffect::Command(ChartCommand::SetFootprintReadsConfig { config });
            }
            Message::FootprintPocConfigChanged(config) => {
                return InspectorEffect::Command(ChartCommand::SetFootprintPocConfig { config });
            }
            Message::TradeDataEnabledChanged(enabled) => {
                return InspectorEffect::Command(ChartCommand::SetTradeDataEnabled(enabled));
            }
            Message::LegendVisibilityChanged(visibility) => {
                return InspectorEffect::Command(ChartCommand::SetLegendVisibility(visibility));
            }
            Message::ResetFootprintSettings => {
                return InspectorEffect::Command(ChartCommand::ResetFootprintSettings);
            }
            Message::ResetSeriesSettings(ticker_info) => {
                return InspectorEffect::Command(ChartCommand::ResetSeriesSettings { ticker_info });
            }
            Message::Study(message) => return InspectorEffect::StudyConfigurator(message),
            Message::SeriesEditor(_) => return InspectorEffect::None,
        }

        InspectorEffect::None
    }
}

#[cfg(test)]
mod trade_history_tests {
    use super::*;

    #[test]
    fn point_figure_box_accepts_price_units_aligned_to_symbol_tick() {
        assert_eq!(point_figure_box_ticks("50", 0.1), Some(500));
        assert_eq!(point_figure_box_ticks(" 0.30 ", 0.1), Some(3));
        assert_eq!(point_figure_box_ticks("1.25", 0.01), Some(125));
        assert_eq!(point_figure_box_ticks("1.25", 0.1), None);
        assert_eq!(point_figure_box_ticks("", 0.1), None);
        assert_eq!(point_figure_box_ticks("NaN", 0.1), None);
        assert_eq!(point_figure_box_ticks("1000000000", 0.1), None);
    }

    #[test]
    fn close_history_does_not_offer_an_empty_older_page_at_the_requested_start() {
        let start = 1_798_416_000_000;
        let hour = 3_600_000;
        let config = CandlestickConfig {
            point_figure_source: PointFigureSource::Close1h,
            trade_bar_start_utc: Some(start),
            trade_bar_end_utc: Some(start + 8 * hour),
            ..Default::default()
        };
        let basis = Basis::Event(EventBars::PointAndFigure {
            ticks: 100,
            reversal: 3,
        });
        assert_eq!(config.older_history_end(basis, start + hour), None);
        assert_eq!(
            config.older_history_end(basis, start + 2 * hour),
            Some(start + 2 * hour - 1)
        );
        assert_eq!(
            config.older_history_end(basis, start + 8 * hour),
            Some(start + 8 * hour - 1)
        );
    }

    #[test]
    fn history_inputs_accept_whole_days_and_exact_utc_minutes() {
        let day = 1_798_416_000_000;
        let following_day = day + 86_400_000;
        let same_date = trade_history_selection("2026-12-28", "2026-12-28", following_day);
        assert_eq!(same_date, Ok((Some(day), following_day)));
        let range = trade_history_selection("2026-12-28 07:10", "2026-12-28 07:45", following_day);
        assert_eq!(range, Ok((Some(day + 430 * 60_000), day + 465 * 60_000)));
        assert_eq!(
            parse_trade_history_bound(&trade_history_input_stamp(day + 1234), true),
            Some(day + 1234)
        );
    }

    #[test]
    fn history_inputs_reject_backwards_future_or_oversized_ranges() {
        let now = parse_trade_history_bound("2026-12-28 12:00", true).unwrap();
        assert!(trade_history_selection("", "2026-12-28 12:01", now).is_err());
        assert!(trade_history_selection("2026-12-28 11:00", "2026-12-28 10:00", now).is_err());
        assert!(trade_history_selection("2026-01-01", "2026-12-28 11:00", now).is_err());
    }
}

/// The Strategy Tester tab of a Pine strategy (None for indicators).
fn strategy_report_view<'a>(
    data: &KlineData,
    id: data::chart::kline::IndicatorInstanceId,
) -> Option<Element<'a, Message>> {
    let (set, shift) = data.indicator_host().drawings_for(id)?;
    let report = set.strategy.clone()?;
    let bars = data
        .base_series()
        .map(|series| {
            series
                .points()
                .map(|point| {
                    (
                        point.kline.time.as_u64(),
                        point.kline.open.to_f64(),
                        point.kline.close.to_f64(),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    Some(super::strategy_report::view(
        report,
        super::strategy_report::ReportBars { bars, shift },
    ))
}
