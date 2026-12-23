use super::Message as BrowserMessage;
use crate::screen::dashboard::pane::content::kline::{
    KlineChart, presentation::IndicatorPresentationResolver, studies::StudyAvailability,
};
use crate::style::{self, Icon, icon_text};
use crate::widget::inspector::{InspectorContent, InspectorSection};
use data::chart::kline::IndicatorId;
use data::chart::kline::{
    IndicatorUnsupportedReason, KlineStudy, StudyDataSource, indicators::all_indicators,
};
use iced::{
    Alignment, Element, Length,
    widget::{button, column, container, row, scrollable, space, text_input, tooltip::Position},
};

#[derive(Debug, Clone, PartialEq)]
pub(super) struct ViewState {
    search_query: String,
    search_box_id: iced::widget::Id,
    scroll_id: iced::widget::Id,
    /// Opened categories (by label): all folded at first.
    expanded: std::collections::BTreeSet<&'static str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ActiveIndicator {
    kind: IndicatorId,
    count: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AvailableStudy {
    study: KlineStudy,
    availability: StudyAvailability,
    active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AvailableIndicator {
    indicator: IndicatorId,
    unavailable_reason: Option<IndicatorUnsupportedReason>,
    active_count: usize,
}

impl Default for ViewState {
    fn default() -> Self {
        Self {
            search_query: String::new(),
            search_box_id: iced::widget::Id::unique(),
            scroll_id: iced::widget::Id::unique(),
            expanded: std::collections::BTreeSet::new(),
        }
    }
}

impl ViewState {
    pub(super) fn toggle_category(&mut self, category: &'static str) {
        if !self.expanded.remove(category) {
            self.expanded.insert(category);
        }
    }

    pub(super) fn set_search(&mut self, query: String) {
        self.search_query = query;
    }

    pub(super) fn search_box_id(&self) -> iced::widget::Id {
        self.search_box_id.clone()
    }

    pub(super) fn view<'a>(&'a self, chart: &'a KlineChart) -> Element<'a, BrowserMessage> {
        let active_indicators = chart
            .selected_indicators()
            .into_iter()
            .filter_map(|id| chart.indicator_kind(id))
            .collect::<Vec<_>>();

        let active_indicator_counts = group_active_indicators(&active_indicators);
        let available_indicators: Vec<_> = all_indicators()
            .into_iter()
            .map(|indicator| {
                let unavailable_reason = IndicatorPresentationResolver::new(
                    &chart.indicators,
                    &chart.data,
                    chart.basis,
                    chart.trade_data_enabled(),
                )
                .unavailable_reason(&indicator);

                let active_count = active_indicator_counts
                    .iter()
                    .find(|active| active.kind == indicator)
                    .map_or(0, |active| active.count);

                AvailableIndicator {
                    indicator,
                    unavailable_reason,
                    active_count,
                }
            })
            .filter(|available| self.matches_query(&available.indicator.to_string()))
            .collect();

        let available_studies = KlineStudy::ALL
            .into_iter()
            .map(|study| study.with_auto_recurring_interval(chart.basis()))
            .map(|study| study.normalized_for_basis(chart.basis()).unwrap_or(study))
            .map(|study| {
                let availability =
                    chart
                        .studies
                        .availability(study, chart.basis, chart.trade_data_enabled());

                let active = chart.studies().any(|active| active.is_same_type(study));

                AvailableStudy {
                    study,
                    availability,
                    active,
                }
            })
            .filter(|available| self.matches_query(&available.study.to_string()))
            .collect();

        // a search shows every match: folded categories open while searching
        let searching = !self.search_query.trim().is_empty();
        let available_column = available_column(
            available_indicators,
            available_studies,
            &self.expanded,
            searching,
        );

        let search = text_input("Search indicators and studies...", self.search_query())
            .style(|theme, status| style::validated_text_input(theme, status, true))
            .on_input(BrowserMessage::SearchChanged)
            .id(self.search_box_id())
            .padding(6)
            .width(Length::Fill);

        let scrollable = scrollable::Scrollable::with_direction(
            available_column,
            scrollable::Direction::Vertical(
                scrollable::Scrollbar::new().width(4).scroller_width(4),
            ),
        )
        .id(self.scroll_id())
        .height(Length::Fill)
        .style(style::scroll_bar);

        container(column![search, scrollable].spacing(12))
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    fn scroll_id(&self) -> iced::widget::Id {
        self.scroll_id.clone()
    }

    fn search_query(&self) -> &str {
        &self.search_query
    }

    fn matches_query(&self, label: &str) -> bool {
        let query = self.search_query.trim();
        query.is_empty() || label.to_lowercase().contains(&query.to_lowercase())
    }
}

/// What a trader looks for, not which data feed an indicator reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Category {
    /// Gold's alone: measured to work on gold only.
    Gold,
    /// Bitcoin's alone (none yet: every VAYNEX tool that works on bitcoin works elsewhere too).
    Bitcoin,
    Vaynex,
    Trend,
    Oscillators,
    BillWilliams,
    Volatility,
    VolumeFlow,
    Levels,
    /// Positions, yields and other figures from outside the chart.
    MarketData,
    Other,
    Pine,
}

impl Category {
    const ALL: [Self; 12] = [
        Self::Pine,
        Self::Gold,
        Self::Bitcoin,
        Self::Vaynex,
        Self::Trend,
        Self::Oscillators,
        Self::BillWilliams,
        Self::Volatility,
        Self::VolumeFlow,
        Self::Levels,
        Self::MarketData,
        Self::Other,
    ];

    /// The market an indicator belongs to when it is that market's alone (measured to work there
    /// only); one that works on any market - or on gold and bitcoin alike - stays in VAYNEX tools.
    fn markets_of(indicator: &IndicatorId) -> &'static [Self] {
        let id = indicator.id();
        let name = id.rsplit('.').next().unwrap_or(id);
        match name {
            // Both markets have zones; the displayed volume comparison is market-specific.
            "vaynex-absorption-zones" => &[Self::Gold, Self::Bitcoin],
            "vaynex-gold-signals" => &[Self::Gold],
            "gold-plans-flow" if id == "core.gold-plans-flow" => &[Self::Gold],
            _ => &[],
        }
    }

    fn of(indicator: &IndicatorId) -> Self {
        let id = indicator.id();
        let name = id.rsplit('.').next().unwrap_or(id);
        if id.starts_with("pine.") {
            return Self::Pine;
        }
        if name.starts_with("vaynex-") || id == "core.gold-plans-flow" {
            // a market's own tools are listed under that market, the rest under VAYNEX tools
            return Self::markets_of(indicator)
                .first()
                .copied()
                .unwrap_or(Self::Vaynex);
        }
        match name {
            "moving-average-any"
            | "mtf-moving-average"
            | "chandelier-exit"
            | "ut-bot"
            | "ssl-channel"
            | "half-trend"
            | "range-filter"
            | "chande-kroll-stop"
            | "volatility-stop"
            | "nadaraya-watson"
            | "zigzag"
            | "linear-regression-channel"
            | "hull-ma"
            | "weighted-ma"
            | "double-ema"
            | "triple-ema" => Self::Trend,
            "know-sure-thing"
            | "detrended-price-oscillator"
            | "connors-rsi"
            | "schaff-trend-cycle"
            | "qqe"
            | "laguerre-rsi"
            | "waddah-attar"
            | "z-score"
            | "fisher-transform"
            | "coppock-curve"
            | "stochastic-momentum"
            | "chande-momentum"
            | "vortex"
            | "stochastic-rsi"
            | "momentum"
            | "rate-of-change"
            | "aroon"
            | "demarker"
            | "relative-vigor"
            | "ultimate-oscillator"
            | "bull-bear-power"
            | "percentage-price-oscillator"
            | "trix"
            | "true-strength-index"
            | "balance-of-power" => Self::Oscillators,
            "gator-oscillator"
            | "awesome-oscillator"
            | "accelerator-oscillator"
            | "market-facilitation"
            | "williams-alligator"
            | "williams-fractals" => Self::BillWilliams,
            "relative-volatility"
            | "ulcer-index"
            | "mass-index"
            | "choppiness-index"
            | "bollinger-percent-b"
            | "bollinger-bandwidth"
            | "historical-volatility"
            | "envelopes" => Self::Volatility,
            "klinger-oscillator"
            | "volume-oscillator"
            | "volume-delta"
            | "twap"
            | "positive-volume-index"
            | "negative-volume-index"
            | "ease-of-movement"
            | "percentage-volume-oscillator"
            | "accumulation-distribution"
            | "chaikin-money-flow"
            | "chaikin-oscillator"
            | "force-index"
            | "price-volume-trend"
            | "relative-volume" => Self::VolumeFlow,
            "moving-averages"
            | "ema-ribbon"
            | "supertrend"
            | "ichimoku"
            | "parabolic-sar"
            | "adaptive-moving-average"
            | "ma-cross"
            | "heikin-ashi" => Self::Trend,
            "rsi"
            | "macd"
            | "stochastic"
            | "stochastic-divergence"
            | "cci"
            | "williams-r"
            | "mfi"
            | "adx"
            | "squeeze-momentum"
            | "wavetrend" => Self::Oscillators,
            "bollinger-bands" | "keltner-channels" | "donchian-channels" | "atr" => {
                Self::Volatility
            }
            "volume"
            | "obv"
            | "cumulative-volume-delta"
            | "bar-analysis"
            | "open-interest"
            | "vwap"
            | "anchored-vwap" => Self::VolumeFlow,
            "previous-levels"
            | "opening-range"
            | "trendline-breaks"
            | "pivot-points-standard"
            | "pivot-points"
            | "sr-multitime"
            | "smart-money-concepts"
            | "critical-zones" => Self::Levels,
            "cot-report"
            | "outside-market"
            | "funding-rate"
            | "long-short-ratio" => Self::MarketData,
            _ => Self::Other,
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Gold => "VAYNEX · Gold",
            Self::Bitcoin => "VAYNEX · Bitcoin",
            Self::Vaynex => "VAYNEX tools",
            Self::Trend => "Trend",
            Self::Oscillators => "Oscillators",
            Self::BillWilliams => "Bill Williams",
            Self::Volatility => "Volatility & Channels",
            Self::VolumeFlow => "Volume & Order Flow",
            Self::Levels => "Levels",
            Self::MarketData => "Market data",
            Self::Other => "Patterns & More",
            Self::Pine => "My Pine scripts",
        }
    }
}

/// The starred indicators (TradingView's favourites), kept in the data folder, one id a line.
fn favorites() -> std::sync::MutexGuard<'static, Option<std::collections::BTreeSet<String>>> {
    static FAVORITES: std::sync::Mutex<Option<std::collections::BTreeSet<String>>> =
        std::sync::Mutex::new(None);
    let mut slot = FAVORITES.lock().unwrap_or_else(|p| p.into_inner());
    if slot.is_none() {
        let text = std::fs::read_to_string(data::data_path(Some("indicator-favorites.txt")))
            .unwrap_or_default();
        *slot = Some(
            text.lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_owned)
                .collect(),
        );
    }
    slot
}

fn is_favorite(id: &data::chart::kline::IndicatorId) -> bool {
    favorites()
        .as_ref()
        .is_some_and(|f| f.contains(&id.to_string()))
}

pub(super) fn toggle_favorite(id: &data::chart::kline::IndicatorId) {
    let mut slot = favorites();
    let Some(set) = slot.as_mut() else {
        return;
    };
    let key = id.to_string();
    if !set.remove(&key) {
        set.insert(key);
    }
    let text: String = set.iter().map(|k| format!("{k}\n")).collect();
    let _ = std::fs::write(data::data_path(Some("indicator-favorites.txt")), text);
}

/// A deleted indicator leaves the favourites too.
pub(super) fn forget_favorite(id: &data::chart::kline::IndicatorId) {
    if is_favorite(id) {
        toggle_favorite(id);
    }
}

/// Sections open by default ("Favorites"; "On chart" starts folded): the set holds the folded ones.
const OPEN_BY_DEFAULT: [&str; 1] = ["Favorites"];

/// A category heading that folds / unfolds its list, with the number of entries.
fn fold_title(label: &'static str, count: usize, folded: bool) -> Element<'static, BrowserMessage> {
    button(
        row![
            icon_text(
                if folded {
                    Icon::ChevronRight
                } else {
                    Icon::ChevronDown
                },
                10
            ),
            iced::widget::text(label).size(12.5),
            iced::widget::text(format!("{count}"))
                .size(11)
                .style(|theme: &iced::Theme| {
                    iced::widget::text::Style {
                        color: Some(theme.extended_palette().background.weak.text),
                    }
                }),
        ]
        .spacing(6)
        .align_y(Alignment::Center),
    )
    .style(|theme, status| style::button::transparent(theme, status, false))
    .padding([2, 2])
    .on_press(BrowserMessage::ToggleCategory(label))
    .into()
}

fn available_column(
    indicators: Vec<AvailableIndicator>,
    studies: Vec<AvailableStudy>,
    expanded: &std::collections::BTreeSet<&'static str>,
    searching: bool,
) -> Element<'static, BrowserMessage> {
    let folded_now =
        |label: &str| !searching && (expanded.contains(label) == OPEN_BY_DEFAULT.contains(&label));
    let mut sections = Vec::new();

    // On chart: everything active; a click opens an indicator's settings (another one is added
    // from its category below), a study is removed
    let active_rows: Vec<Element<'static, BrowserMessage>> = indicators
        .iter()
        .filter(|available| available.active_count > 0)
        .map(|available| {
            indicator_row_with(
                available.indicator.clone(),
                available.unavailable_reason,
                available.active_count,
                true,
            )
        })
        .chain(
            studies
                .iter()
                .filter(|available| available.active)
                .map(|available| study_row(available.study, available.availability, true)),
        )
        .collect();
    if !active_rows.is_empty() {
        let count = active_rows.len();
        let folded = folded_now("On chart");
        let mut body = iced::widget::Column::new()
            .spacing(2)
            .width(Length::Fill)
            .push(fold_title("On chart", count, folded));
        if !folded {
            body = body.push(
                iced::widget::Column::with_children(active_rows)
                    .spacing(2)
                    .width(Length::Fill),
            );
        }
        sections.push(InspectorSection::new(iced::widget::text("").size(1), body));
    }

    // Favorites: the starred indicators, wherever their category is
    let favorite_rows: Vec<Element<'static, BrowserMessage>> = indicators
        .iter()
        .filter(|available| is_favorite(&available.indicator))
        .map(|available| {
            indicator_row(
                available.indicator.clone(),
                available.unavailable_reason,
                available.active_count,
            )
        })
        .collect();
    if !favorite_rows.is_empty() {
        let count = favorite_rows.len();
        let folded = folded_now("Favorites");
        let mut body = iced::widget::Column::new()
            .spacing(2)
            .width(Length::Fill)
            .push(fold_title("Favorites", count, folded));
        if !folded {
            body = body.push(
                iced::widget::Column::with_children(favorite_rows)
                    .spacing(2)
                    .width(Length::Fill),
            );
        }
        sections.push(InspectorSection::new(iced::widget::text("").size(1), body));
    }

    let mut by_category: Vec<(Category, Vec<AvailableIndicator>)> =
        Category::ALL.into_iter().map(|c| (c, Vec::new())).collect();
    for available in indicators {
        let mut categories = vec![Category::of(&available.indicator)];
        for market in Category::markets_of(&available.indicator) {
            if !categories.contains(market) {
                categories.push(*market);
            }
        }
        for category in categories {
            if let Some((_, entries)) = by_category.iter_mut().find(|(c, _)| *c == category) {
                entries.push(available.clone());
            }
        }
    }

    // every category in one compact list: a fold row each, its indicators when opened
    let mut list = iced::widget::Column::new().spacing(1).width(Length::Fill);
    let block = |title: Element<'static, BrowserMessage>,
                 rows: Vec<Element<'static, BrowserMessage>>| {
        let mut block = iced::widget::Column::new()
            .spacing(2)
            .width(Length::Fill)
            .push(title);
        if !rows.is_empty() {
            block = block.push(
                iced::widget::Column::with_children(rows)
                    .spacing(2)
                    .padding(iced::padding::left(8).bottom(6))
                    .width(Length::Fill),
            );
        }
        block
    };
    for (category, mut entries) in by_category {
        if entries.is_empty() {
            continue;
        }
        entries.sort_by_cached_key(|available| available.indicator.to_string().to_lowercase());
        let count = entries.len();
        let folded = folded_now(category.label());
        let rows = if folded { Vec::new() } else { entries }
            .into_iter()
            .map(|available| {
                indicator_row(
                    available.indicator,
                    available.unavailable_reason,
                    available.active_count,
                )
            })
            .collect::<Vec<_>>();
        list = list.push(block(fold_title(category.label(), count, folded), rows));
    }

    let study_rows: Vec<Element<'static, BrowserMessage>> = {
        let mut studies = studies;
        studies.sort_by_cached_key(|available| available.study.to_string().to_lowercase());
        studies
            .into_iter()
            .map(|available| study_row(available.study, available.availability, available.active))
            .collect()
    };
    if !study_rows.is_empty() {
        const STUDIES: &str = "Profiles & Footprint studies";
        let count = study_rows.len();
        let folded = folded_now(STUDIES);
        let study_rows = if folded { Vec::new() } else { study_rows };
        list = list.push(block(fold_title(STUDIES, count, folded), study_rows));
    }

    let header: Element<'static, BrowserMessage> = row![
        iced::widget::text("Indicators")
            .size(12.5)
            .font(style::UI_BOLD),
        space::horizontal(),
        iced::widget::tooltip(
            button(iced::widget::text("+").size(14))
                .padding([0, 6])
                .style(|theme, status| style::button::transparent(theme, status, false))
                .on_press(BrowserMessage::OpenCatalog),
            container(iced::widget::text("Get more indicators"))
                .style(style::tooltip)
                .padding(8),
            Position::Bottom,
        ),
    ]
    .align_y(Alignment::Center)
    .into();
    let import = iced::widget::tooltip(
        button(
            row![
                icon_text(Icon::ChevronRight, 10),
                iced::widget::text("Import Pine Script…").size(12.5)
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .padding([4, 6])
        .style(|theme, status| style::button::transparent(theme, status, false))
        .on_press(BrowserMessage::OpenPineImport),
        container(iced::widget::text(
            "Paste a TradingView indicator (//@version=5 or 6) and run it on this chart",
        ))
        .style(style::tooltip)
        .padding(8),
        Position::Bottom,
    );
    let list = column![import, list].spacing(4).width(Length::Fill);
    sections.push(InspectorSection::new(header, list));

    InspectorContent::new(sections).into_element()
}

fn group_active_indicators(indicators: &[IndicatorId]) -> Vec<ActiveIndicator> {
    let mut grouped: Vec<ActiveIndicator> = Vec::new();

    for kind in indicators {
        if let Some(active) = grouped.iter_mut().find(|active| active.kind == *kind) {
            active.count += 1;
        } else {
            grouped.push(ActiveIndicator {
                kind: kind.clone(),
                count: 1,
            });
        }
    }

    grouped
}

fn count_badge(count: usize) -> Option<Element<'static, BrowserMessage>> {
    (count > 0)
        .then(|| format!("x{count}"))
        .map(|label| crate::widget::text::muted(label).into())
}

fn check_box(active: bool) -> Element<'static, BrowserMessage> {
    container(if active {
        icon_text(Icon::Checkmark, 10)
    } else {
        iced::widget::text("")
    })
    .width(16)
    .height(16)
    .align_x(Alignment::Center)
    .align_y(Alignment::Center)
    .style(move |theme| style::check_box(theme, active))
    .into()
}

fn indicator_row(
    indicator: IndicatorId,
    unavailable_reason: Option<IndicatorUnsupportedReason>,
    active_count: usize,
) -> Element<'static, BrowserMessage> {
    indicator_row_with(indicator, unavailable_reason, active_count, false)
}

fn indicator_row_with(
    indicator: IndicatorId,
    unavailable_reason: Option<IndicatorUnsupportedReason>,
    active_count: usize,
    opens_settings: bool,
) -> Element<'static, BrowserMessage> {
    let active = active_count > 0;
    let description = data::chart::kline::indicators::indicator_definition(&indicator)
        .description
        .clone()
        .unwrap_or_default();
    // One line: the first sentence, cut at a word boundary if it is still long.
    let first = description
        .split(". ")
        .next()
        .unwrap_or_default()
        .trim_end_matches('.');
    let short = if first.chars().count() > 64 {
        let cut: String = first.chars().take(64).collect();
        let cut = cut
            .rsplit_once(' ')
            .map_or(cut.as_str(), |(head, _)| head)
            .to_owned();
        format!("{cut}…")
    } else {
        first.to_owned()
    };

    let starred = is_favorite(&indicator);
    let star = iced::widget::tooltip(
        button(icon_text(
            if starred {
                Icon::StarFilled
            } else {
                Icon::Star
            },
            11,
        ))
        .padding([0, 2])
        .style(|theme, status| style::button::transparent(theme, status, false))
        .on_press(BrowserMessage::ToggleFavorite(indicator.clone())),
        container(iced::widget::text(if starred {
            "Remove from favorites"
        } else {
            "Add to favorites"
        }))
        .style(style::tooltip)
        .padding(6),
        Position::Left,
    );
    // the name takes what is left and wraps, so the count, "+" and star always fit
    let mut title_row = row![
        iced::widget::text(indicator.to_string())
            .size(crate::style::text_size::EMPHASIS)
            .width(Length::Fill)
    ]
    .spacing(4)
    .align_y(Alignment::Center);
    if let Some(badge) = count_badge(active_count) {
        title_row = title_row.push(badge);
    }
    // on the chart: "+" adds another copy with its own settings (a click on the row takes it off)
    if active && unavailable_reason.is_none() {
        title_row = title_row.push(iced::widget::tooltip(
            button(iced::widget::text("+").size(13))
                .padding([0, 2])
                .style(|theme, status| style::button::transparent(theme, status, false))
                .on_press(BrowserMessage::AddAnotherIndicator(indicator.clone())),
            container(iced::widget::text(
                "Add another copy with its own settings (e.g. a second EMA)",
            ))
            .style(style::tooltip)
            .padding(6),
            Position::Left,
        ));
    }
    title_row = title_row.push(star);

    let mut text_col = column![title_row].spacing(1).width(Length::Fill);
    if !short.is_empty() {
        text_col =
            text_col.push(crate::widget::text::muted(short).size(crate::style::text_size::SMALL));
    }

    let content = row![check_box(active), text_col]
        .spacing(10)
        .align_y(Alignment::Center)
        .width(Length::Fill);

    // missing only the chart's trade data: a click turns it on and adds the indicator
    let needs_trades_only = matches!(
        unavailable_reason,
        Some(IndicatorUnsupportedReason::MissingRequiredInput {
            source: data::chart::kline::indicators::IndicatorInputSource::Trades
        })
    );
    let toggle = (unavailable_reason.is_none() || needs_trades_only).then_some(
        if opens_settings && !needs_trades_only {
            BrowserMessage::OpenIndicatorSettings(indicator)
        } else {
            BrowserMessage::ToggleIndicator(indicator)
        },
    );

    let row = picker_button(content, toggle, active);

    availability_tooltip(
        row,
        if needs_trades_only {
            Some("Uses every trade: adding it turns on this chart's trade data".to_owned())
        } else {
            unavailable_reason.map(|reason| reason.indicator_unavailable_tooltip().to_owned())
        },
    )
}

fn study_row(
    study: KlineStudy,
    availability: StudyAvailability,
    active: bool,
) -> Element<'static, BrowserMessage> {
    let content = row![
        check_box(active),
        iced::widget::text(study.to_string()).size(crate::style::text_size::EMPHASIS),
        space::horizontal()
    ]
    .spacing(10);

    // Studies toggle both ways: a click on an active study removes it.
    // a study that needs trade data turns it on when picked (no longer greyed out)
    let message = (matches!(
        availability,
        StudyAvailability::Available | StudyAvailability::RequiresTradeData
    ) || active)
        .then_some(BrowserMessage::ToggleStudy(study));

    let row = picker_button(
        content.align_y(Alignment::Center).width(Length::Fill),
        message,
        active,
    );

    let tooltip = match availability {
        StudyAvailability::Available => None,
        StudyAvailability::UnsupportedBasis => {
            Some("Not available for the selected chart basis".to_owned())
        }
        StudyAvailability::RequiresTradeData => {
            Some("Built from individual trades: picking it turns trade data on for this chart (history fills in as the trades load)".to_owned())
        }
        StudyAvailability::SourceConflict(source) => Some(format!(
            "Source conflict:\n Remove active {} studies before adding this.",
            source_label(source),
        )),
    };

    availability_tooltip(row, tooltip)
}

fn source_label(source: StudyDataSource) -> &'static str {
    match source {
        StudyDataSource::Kline => "Candles",
        StudyDataSource::Trades => "Trades",
    }
}

fn picker_button(
    content: impl Into<Element<'static, BrowserMessage>>,
    message: Option<BrowserMessage>,
    active: bool,
) -> button::Button<'static, BrowserMessage> {
    button(content)
        .width(Length::Fill)
        .style(move |theme, status| style::button::indicator_row(theme, status, active))
        .on_press_maybe(message)
}

fn availability_tooltip(
    row: button::Button<'static, BrowserMessage>,
    message: Option<String>,
) -> Element<'static, BrowserMessage> {
    match message {
        Some(message) => iced::widget::tooltip(
            row,
            container(iced::widget::text(message))
                .style(style::tooltip)
                .padding(8),
            Position::Left,
        )
        .into(),
        None => row.into(),
    }
}

#[test]
fn gold_plans_flow_uses_gold_category() {
    let plans = IndicatorId::new("core.gold-plans-flow").unwrap();
    assert_eq!(Category::of(&plans), Category::Gold);
    assert_eq!(Category::markets_of(&plans), &[Category::Gold]);
}
