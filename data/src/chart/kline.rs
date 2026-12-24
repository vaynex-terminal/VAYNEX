pub mod bar;
pub mod chart_data;
pub mod composition;
pub mod drawing;
pub mod fetch_plan;
pub mod footprint;
pub mod indicators;
mod levels;
pub mod poc;
pub mod series;
pub mod studies;
pub mod trade_store;
pub mod viewport;

use self::footprint::{ClusterKind, ClusterScaling};
use crate::chart::Basis;
pub use crate::config::theme::ThemeAccent;
use crate::config::theme::ThemeColor;
use crate::config::theme::ThemeColorRole;
use crate::config::theme::ThemeColorShade;

pub use chart_data::{HistoricalInputUpdate, KlineData, LiveIndicatorUpdate};
use composition::{
    LayerSource as DomainLayerSource, LayerSpec, PanelSpec,
    PanelValuePrecision as DomainPanelValuePrecision,
};
pub use fetch_plan::{FetchBatch, FetchPlanInput, FetchRange, visible_window};
pub use footprint::VenueBars;
pub use indicators::{
    BaseSeriesSource, CatalogInstallError, IndicatorAuthor, IndicatorCatalog, IndicatorColorSpec,
    IndicatorConfigError, IndicatorDefinition, IndicatorDefinitionError, IndicatorFillGeometry,
    IndicatorFillSpec, IndicatorHistoryRequirement, IndicatorHost, IndicatorInputAvailability,
    IndicatorInputCoverage, IndicatorInputCoverageState, IndicatorInputRequirement,
    IndicatorInputSource, IndicatorMarkSpec, IndicatorOutputLayerSpec, IndicatorOutputRef,
    IndicatorOverlayChannelSpec, IndicatorPanelRecipe, IndicatorReadoutScope, IndicatorReadoutSpec,
    IndicatorSegmentSpec, IndicatorSetting, IndicatorSettingChoice, IndicatorSettingControl,
    IndicatorSettingValue, IndicatorSettingsContext, IndicatorSourceInput,
    IndicatorUnsupportedReason, OpenInterestSeries, OutputChannelSpec, OutputValue,
    OutputValueType, TableColumnColor, TableColumnFormat, TableColumnSpec, availability,
    declared_input_requirements, indicator_definition, table_columns, unsupported_reason,
};
pub use indicators::{IndicatorConfig, IndicatorId};
pub use series::{KlineIndexChange, KlineSeriesPoint, KlineSeriesPoints, KlineUpdate, SeriesColor};
pub use studies::tpo::{
    TPO_TRADE_COVERAGE_TIMEFRAME, TpoAnchor, TpoBoundaryEdits, TpoCalculationError, TpoProfile,
    TpoProfileSettings, TpoProfileStatus, TpoRow, TradeTpoCache,
    build_tpo_profile_with_source_timeframe, build_tpo_profiles_with_source_timeframe,
};
pub use studies::volume_profile::{
    AnchoredProfileDistribution, ProfileDistribution, ProfileLevel, RecurringKlineProfileIndex,
    kline_volume_profile, recurring_kline_volume_profiles,
};
pub use studies::{
    BigTradesConfig, DEFAULT_BIG_TRADES_THRESHOLD, DEFAULT_RECURRING_VOLUME_PROFILE_INTERVAL,
    DEFAULT_RECURRING_VOLUME_PROFILE_OPACITY_PERCENT, DEFAULT_TPO_LETTER_PERIOD,
    DEFAULT_TPO_VALUE_AREA_PERCENT, DEFAULT_VISIBLE_VOLUME_PROFILE_OPACITY_PERCENT,
    DEFAULT_VOLUME_PROFILE_WIDTH_PERCENT, KlineStudy, KlineStudyId, MAX_BIG_TRADES_THRESHOLD,
    MAX_TPO_VALUE_AREA_PERCENT, MAX_VOLUME_PROFILE_OPACITY_PERCENT,
    MAX_VOLUME_PROFILE_WIDTH_PERCENT, MIN_BIG_TRADES_THRESHOLD, MIN_TPO_VALUE_AREA_PERCENT,
    MIN_VOLUME_PROFILE_OPACITY_PERCENT, MIN_VOLUME_PROFILE_WIDTH_PERCENT, SourceConstraint,
    StudyDataSource, TpoColorConfig, VolumeProfileColorConfig, VolumeProfileColorSlot,
    VolumeProfileColorSpec, VolumeProfileSchedule, big_trades_step_count,
    big_trades_step_for_threshold, big_trades_threshold_at_step, big_trades_threshold_label, tpo,
    volume_profile,
};
pub use viewport::{
    ChartCoord, ChartStepMs, DEFAULT_HORIZONTAL_SPACING_PX, HorizontalWorld,
    MAX_HORIZONTAL_SPACING_PX, MIN_HORIZONTAL_SPACING_PX, PanelYValueRange, WorldAxis, YUnit,
    YUnitRange, ZOOM_SENSITIVITY,
};

use rustc_hash::FxHashSet;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::{BTreeMap, BTreeSet};

pub const MIN_CANDLESTICK_OPACITY_PERCENT: u8 = 5;
pub const MAX_CANDLESTICK_OPACITY_PERCENT: u8 = 100;
pub const MIN_LINE_WIDTH: u8 = 1;
pub const MAX_LINE_WIDTH: u8 = 4;

const DEFAULT_FOOTPRINT_IMBALANCE_THRESHOLD_PERCENT: usize = 200;
const DEFAULT_FOOTPRINT_IMBALANCE_IGNORE_ZEROS: bool = true;
const DEFAULT_FOOTPRINT_IMBALANCE_COLOR: ThemeColor =
    ThemeColor::new(ThemeColorRole::Warning, ThemeColorShade::Strong);
const DEFAULT_CANDLESTICK_OPACITY_PERCENT: u8 = 100;

const DEFAULT_INDICATOR_INSTANCE_ID_BASE: u64 = 1 << 63;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FootprintPocColorSlot {
    Poc,
    Npoc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FootprintPocColorSpec {
    pub label: &'static str,
    pub slot: FootprintPocColorSlot,
}

const FOOTPRINT_POC_COLOR_SPECS: [FootprintPocColorSpec; 2] = [
    FootprintPocColorSpec {
        label: "POC",
        slot: FootprintPocColorSlot::Poc,
    },
    FootprintPocColorSpec {
        label: "NPOC",
        slot: FootprintPocColorSlot::Npoc,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FootprintPocColorConfig {
    pub poc: ThemeColor,
    pub npoc: ThemeColor,
}

impl Default for FootprintPocColorConfig {
    fn default() -> Self {
        Self::defaults()
    }
}

impl FootprintPocColorConfig {
    pub const fn defaults() -> Self {
        Self {
            poc: ThemeColor::new(ThemeColorRole::Neutral, ThemeColorShade::Strong),
            npoc: ThemeColor::new(ThemeColorRole::Warning, ThemeColorShade::Strong),
        }
    }

    pub const fn color_specs() -> &'static [FootprintPocColorSpec] {
        &FOOTPRINT_POC_COLOR_SPECS
    }

    pub const fn color_for(self, slot: FootprintPocColorSlot) -> ThemeColor {
        match slot {
            FootprintPocColorSlot::Poc => self.poc,
            FootprintPocColorSlot::Npoc => self.npoc,
        }
    }

    pub const fn with_color(self, slot: FootprintPocColorSlot, color: ThemeColor) -> Self {
        match slot {
            FootprintPocColorSlot::Poc => Self { poc: color, ..self },
            FootprintPocColorSlot::Npoc => Self {
                npoc: color,
                ..self
            },
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FootprintPocConfig {
    pub show_poc: bool,
    pub show_npoc: bool,
    #[serde(default)]
    pub colors: FootprintPocColorConfig,
}

impl FootprintPocConfig {
    pub const fn with_show_poc(self, show_poc: bool) -> Self {
        Self { show_poc, ..self }
    }

    pub const fn with_show_npoc(self, show_npoc: bool) -> Self {
        Self { show_npoc, ..self }
    }

    pub const fn with_colors(self, colors: FootprintPocColorConfig) -> Self {
        Self { colors, ..self }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FootprintImbalanceConfig {
    // saved as "highlight": layouts from before the order-flow reads kept `show: false`
    #[serde(rename = "highlight")]
    pub show: bool,
    pub threshold_percent: usize,
    pub ignore_zeros: bool,
    pub color: ThemeColor,
}

impl Default for FootprintImbalanceConfig {
    fn default() -> Self {
        Self {
            show: true,
            threshold_percent: DEFAULT_FOOTPRINT_IMBALANCE_THRESHOLD_PERCENT,
            ignore_zeros: DEFAULT_FOOTPRINT_IMBALANCE_IGNORE_ZEROS,
            color: DEFAULT_FOOTPRINT_IMBALANCE_COLOR,
        }
    }
}

impl FootprintImbalanceConfig {
    pub const fn with_show(self, show: bool) -> Self {
        Self { show, ..self }
    }

    pub const fn with_threshold_percent(self, threshold_percent: usize) -> Self {
        Self {
            threshold_percent,
            ..self
        }
    }

    pub const fn with_ignore_zeros(self, ignore_zeros: bool) -> Self {
        Self {
            ignore_zeros,
            ..self
        }
    }

    pub const fn with_color(self, color: ThemeColor) -> Self {
        Self { color, ..self }
    }
}

/// Order-flow reads drawn on the footprint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FootprintReadsConfig {
    /// Three or more diagonal imbalances in a row on one side.
    pub stacked: bool,
    /// Bar highs / lows where both sides traded, until price trades through them.
    pub unfinished: bool,
    /// Which unfinished auctions are shown.
    pub ua_mode: UaMode,
    /// Custom: the smaller side at the extreme row at least this % of the larger.
    #[serde(default = "default_ua_pct")]
    pub ua_balance_pct: u16,
    /// Custom: the extreme row at least this % of the bar's average row.
    #[serde(default = "default_ua_pct")]
    pub ua_row_pct: u16,
    /// Custom: each side at the extreme row at least this volume (ATAS filter; 0 = off).
    pub ua_min_volume: u64,
    /// Custom: the nearest this many above and below the price (0 = all).
    #[serde(default = "default_ua_lines")]
    pub ua_lines: u8,
    /// Heavy aggressive volume at a bar's extreme that failed to move price.
    pub absorption: bool,
    /// Absorption: the aggressor at the level against the other side, at least (percent).
    #[serde(default = "default_abs_ratio")]
    pub abs_ratio_pct: u16,
    /// Absorption: the aggressor at the level against the bar's average row (percent).
    #[serde(default = "default_abs_heavy")]
    pub abs_heavy_pct: u16,
    /// Absorption: adjacent heavy rows needed.
    #[serde(default = "default_abs_stack")]
    pub abs_stack: u8,
    /// Absorption: move away from the level that confirms it (percent of the average bar).
    #[serde(default = "default_abs_bounce")]
    pub abs_bounce_pct: u16,
    /// Absorption: the nearest this many levels above and below the price (0 = all).
    #[serde(default = "default_abs_lines")]
    pub abs_lines: u8,
    /// Bars that close against their own delta.
    pub divergence: bool,
    /// A thin print at a bar's extreme after a one-sided push (the move ran out).
    #[serde(default = "default_true")]
    pub exhaustion: bool,
    /// Bars that ran the stops above the recent high / below the recent low on heavy volume and
    /// closed back inside.
    #[serde(default = "default_true")]
    pub stop_runs: bool,
    /// ATAS Cluster Search: the price cells with the most volume on screen (top 1 %).
    #[serde(default = "default_true")]
    pub cluster_search: bool,
    /// ATAS Dynamic Levels: the session's developing POC and value area, bar by bar.
    #[serde(default = "default_true")]
    pub dynamic_levels: bool,
    /// The bars' POCs joined into a path; POC up / down after three bars moving one way.
    #[serde(default = "default_true")]
    pub poc_migration: bool,
    /// A bar whose delta turned over against the bar before it (both clearly one-sided).
    #[serde(default = "default_true")]
    pub delta_flip: bool,
}

const fn default_true() -> bool {
    true
}

const fn default_ua_pct() -> u16 {
    20
}

const fn default_ua_lines() -> u8 {
    3
}

const fn default_abs_ratio() -> u16 {
    300
}

const fn default_abs_heavy() -> u16 {
    300
}

const fn default_abs_stack() -> u8 {
    1
}

const fn default_abs_bounce() -> u16 {
    30
}

const fn default_abs_lines() -> u8 {
    3
}

/// How strict the unfinished auction read is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum UaMode {
    /// Every extreme where both sides traded (the plain ATAS / NinjaTrader rule, no filter).
    Standard,
    /// Both sides real (each at least 20 % of the other), the row at least 20 % of the bar's
    /// average row, the 3 nearest above and below the price.
    #[default]
    Important,
    /// The user's own limits.
    Custom,
}

impl UaMode {
    pub const ALL: [UaMode; 3] = [UaMode::Standard, UaMode::Important, UaMode::Custom];
}

impl std::fmt::Display for UaMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            UaMode::Standard => "Standard (all)",
            UaMode::Important => "Important only",
            UaMode::Custom => "Custom",
        })
    }
}

/// The limits an unfinished auction must pass.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UaRule {
    /// the smaller side / the larger side
    pub balance: f64,
    /// the row / the bar's average row
    pub row: f64,
    /// each side at least this volume
    pub min_volume: f64,
    /// the nearest this many per side (None = all)
    pub lines: Option<usize>,
}

impl FootprintReadsConfig {
    pub fn ua_rule(&self) -> UaRule {
        match self.ua_mode {
            UaMode::Standard => UaRule {
                balance: 0.0,
                row: 0.0,
                min_volume: 0.0,
                lines: None,
            },
            UaMode::Important => UaRule {
                balance: 0.2,
                row: 0.2,
                min_volume: 0.0,
                lines: Some(3),
            },
            UaMode::Custom => UaRule {
                balance: f64::from(self.ua_balance_pct.min(100)) / 100.0,
                row: f64::from(self.ua_row_pct) / 100.0,
                min_volume: self.ua_min_volume as f64,
                lines: (self.ua_lines > 0).then_some(usize::from(self.ua_lines)),
            },
        }
    }
}

impl Default for FootprintReadsConfig {
    fn default() -> Self {
        Self {
            stacked: true,
            unfinished: true,
            ua_mode: UaMode::Important,
            ua_balance_pct: default_ua_pct(),
            ua_row_pct: default_ua_pct(),
            ua_min_volume: 0,
            ua_lines: default_ua_lines(),
            absorption: true,
            abs_ratio_pct: default_abs_ratio(),
            abs_heavy_pct: default_abs_heavy(),
            abs_stack: default_abs_stack(),
            abs_bounce_pct: default_abs_bounce(),
            abs_lines: default_abs_lines(),
            divergence: true,
            exhaustion: true,
            stop_runs: true,
            cluster_search: true,
            dynamic_levels: true,
            poc_migration: true,
            delta_flip: true,
        }
    }
}

/// Rows of the statistics table under the footprint (ATAS Cluster Statistic, OpenMarket).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FootprintStatsConfig {
    /// Buy minus sell volume of the bar.
    pub delta: bool,
    /// Delta as a share of the bar's volume (-100 % .. +100 %).
    pub delta_pct: bool,
    /// Cumulative delta since 00:00 UTC.
    pub session_delta: bool,
    /// The bar's delta minus the previous bar's.
    pub delta_change: bool,
    /// Cumulative delta over every loaded bar.
    pub cvd: bool,
    /// Traded volume of the bar.
    pub volume: bool,
    /// Forced liquidations in the bar (Binance USD-M futures stream, quote currency).
    pub liquidations: bool,
}

impl Default for FootprintStatsConfig {
    fn default() -> Self {
        Self {
            delta: true,
            delta_pct: true,
            session_delta: true,
            delta_change: true,
            cvd: true,
            volume: true,
            liquidations: true,
        }
    }
}

/// One row of the footprint statistics table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FootprintStatsRow {
    Delta,
    DeltaPct,
    SessionDelta,
    DeltaChange,
    Cvd,
    Volume,
    Liquidations,
}

impl FootprintStatsRow {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Delta => "Delta",
            Self::DeltaPct => "Delta %",
            Self::SessionDelta => "Sess Δ",
            Self::DeltaChange => "Δ chg",
            Self::Cvd => "CVD",
            Self::Volume => "Volume",
            Self::Liquidations => "LIQ",
        }
    }
}

impl FootprintStatsConfig {
    /// The rows switched on, top to bottom.
    pub fn rows(self) -> Vec<FootprintStatsRow> {
        [
            (self.delta, FootprintStatsRow::Delta),
            (self.delta_pct, FootprintStatsRow::DeltaPct),
            (self.session_delta, FootprintStatsRow::SessionDelta),
            (self.delta_change, FootprintStatsRow::DeltaChange),
            (self.cvd, FootprintStatsRow::Cvd),
            (self.volume, FootprintStatsRow::Volume),
            (self.liquidations, FootprintStatsRow::Liquidations),
        ]
        .into_iter()
        .filter_map(|(on, row)| on.then_some(row))
        .collect()
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FootprintConfig {
    pub visible: bool,
    pub cluster_kind: ClusterKind,
    pub cluster_scaling: ClusterScaling,
    pub imbalance: FootprintImbalanceConfig,
    pub poc: FootprintPocConfig,
    pub reads: FootprintReadsConfig,
    pub stats: FootprintStatsConfig,
    /// Clean / Pro / Institutional (the layers below set by the mode) or Custom.
    pub mode: FootprintMode,
    pub display: FootprintDisplay,
    pub colors: FootprintColors,
    /// The user's own layers, kept while a built-in mode is shown.
    pub custom: FootprintLayers,
    pub custom_saved: bool,
}

/// How much the footprint shows: three built-in layouts and the user's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum FootprintMode {
    /// Bid x Ask, POC, imbalances, delta and volume: fast scalping, little to read.
    Clean,
    /// Plus the row delta, stacked imbalances, value area, absorption, exhaustion, unfinished
    /// auctions, delta divergence.
    Pro,
    /// Everything: session POC / value area, naked POCs, stop runs, big clusters, POC migration,
    /// delta flips, the whole statistics table.
    Institutional,
    /// The user's own switches.
    #[default]
    Custom,
}

impl FootprintMode {
    pub const ALL: [FootprintMode; 4] = [
        FootprintMode::Clean,
        FootprintMode::Pro,
        FootprintMode::Institutional,
        FootprintMode::Custom,
    ];

    /// `config` with this built-in mode's switches (thresholds and colours stay the user's).
    pub fn apply(self, config: FootprintConfig) -> FootprintConfig {
        let mut c = config;
        let (pro, inst) = match self {
            FootprintMode::Clean => (false, false),
            FootprintMode::Pro => (true, false),
            FootprintMode::Institutional => (true, true),
            FootprintMode::Custom => return config,
        };
        c.cluster_kind = if pro {
            ClusterKind::BidAskDelta
        } else {
            ClusterKind::BidAsk
        };
        c.imbalance.show = true;
        c.poc.show_poc = true;
        c.poc.show_npoc = inst;
        let r = &mut c.reads;
        r.stacked = pro;
        r.unfinished = pro;
        r.absorption = pro;
        r.exhaustion = pro;
        r.divergence = pro;
        r.stop_runs = inst;
        r.cluster_search = inst;
        r.dynamic_levels = inst;
        r.poc_migration = inst;
        r.delta_flip = inst;
        let s = &mut c.stats;
        s.delta = true;
        s.volume = true;
        s.delta_pct = pro;
        s.delta_change = pro;
        s.session_delta = inst;
        s.cvd = inst;
        s.liquidations = inst;
        let d = &mut c.display;
        d.value_area = pro;
        d.strongest = pro;
        d.large_cells = inst;
        c
    }

    pub fn matches(self, config: &FootprintConfig) -> bool {
        self != FootprintMode::Custom && self.apply(*config).layers() == config.layers()
    }
}

impl std::fmt::Display for FootprintMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            FootprintMode::Clean => "Clean",
            FootprintMode::Pro => "Pro",
            FootprintMode::Institutional => "Institutional",
            FootprintMode::Custom => "Custom",
        })
    }
}

/// Extra marks on each footprint bar and how its numbers read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FootprintDisplay {
    /// Numbers as a share of the bar's volume instead of quantities.
    pub percent: bool,
    /// Each bar's value area (VAH / VAL) as a bracket beside its cells.
    pub value_area: bool,
    pub value_area_pct: u8,
    /// Cells of at least `large_x10 / 10` times the bar's average cell framed (high volume).
    pub large_cells: bool,
    pub large_x10: u16,
    /// The bar's biggest buy cell and biggest sell cell outlined.
    pub strongest: bool,
    /// The trade data's source under the footprint title (exchange trades or estimates).
    pub source_note: bool,
    /// How the candle body is drawn over the footprint.
    pub candle_body: FootprintCandleBody,
}

/// The footprint's candle body.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum FootprintCandleBody {
    /// Solid where a bar has no cells to show, an outline around the cells where it has.
    #[default]
    Auto,
    /// Always filled (lightly over the cells, so their numbers stay readable).
    Solid,
    /// Always an outline across the cluster.
    Outline,
    /// A slim OHLC candle between the Bid and Ask columns.
    Center,
    Left,
    Right,
}

impl FootprintCandleBody {
    pub const ALL: [FootprintCandleBody; 6] = [
        FootprintCandleBody::Auto,
        FootprintCandleBody::Solid,
        FootprintCandleBody::Outline,
        FootprintCandleBody::Center,
        FootprintCandleBody::Left,
        FootprintCandleBody::Right,
    ];
}

impl std::fmt::Display for FootprintCandleBody {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            FootprintCandleBody::Auto => "Auto (solid without cells)",
            FootprintCandleBody::Solid => "Solid",
            FootprintCandleBody::Outline => "Outline",
            FootprintCandleBody::Center => "Center candle",
            FootprintCandleBody::Left => "Left candle",
            FootprintCandleBody::Right => "Right candle",
        })
    }
}

impl Default for FootprintDisplay {
    fn default() -> Self {
        Self {
            percent: false,
            value_area: true,
            value_area_pct: 70,
            large_cells: true,
            large_x10: 20,
            strongest: true,
            source_note: true,
            candle_body: FootprintCandleBody::Auto,
        }
    }
}

/// The footprint's own colours.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FootprintColors {
    pub buy: ThemeColor,
    pub sell: ThemeColor,
    /// Blue for buying, orange for selling (instead of green / red).
    pub colorblind: bool,
    /// Cell fill opacity (percent).
    pub opacity_pct: u8,
    /// How strongly size shows in the cells (percent; 100 = linear, more = bigger cells stand out).
    pub contrast_pct: u8,
}

impl Default for FootprintColors {
    fn default() -> Self {
        Self {
            buy: ThemeColor::new(ThemeColorRole::Success, ThemeColorShade::Base),
            sell: ThemeColor::new(ThemeColorRole::Danger, ThemeColorShade::Base),
            colorblind: false,
            opacity_pct: 100,
            contrast_pct: 100,
        }
    }
}

/// What a footprint mode decides: the parts switched between modes.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FootprintLayers {
    pub cluster_kind: ClusterKind,
    pub imbalance: FootprintImbalanceConfig,
    pub poc: FootprintPocConfig,
    pub reads: FootprintReadsConfig,
    pub stats: FootprintStatsConfig,
    pub display: FootprintDisplay,
}

impl FootprintConfig {
    pub const fn with_visible(self, visible: bool) -> Self {
        Self { visible, ..self }
    }

    pub const fn with_cluster_kind(self, cluster_kind: ClusterKind) -> Self {
        Self {
            cluster_kind,
            ..self
        }
    }

    pub const fn with_cluster_scaling(self, cluster_scaling: ClusterScaling) -> Self {
        Self {
            cluster_scaling,
            ..self
        }
    }

    pub const fn with_imbalance(self, imbalance: FootprintImbalanceConfig) -> Self {
        Self { imbalance, ..self }
    }

    pub const fn with_poc(self, poc: FootprintPocConfig) -> Self {
        Self { poc, ..self }
    }

    pub const fn with_reads(self, reads: FootprintReadsConfig) -> Self {
        Self { reads, ..self }
    }

    pub const fn with_stats(self, stats: FootprintStatsConfig) -> Self {
        Self { stats, ..self }
    }

    pub const fn layers(&self) -> FootprintLayers {
        FootprintLayers {
            cluster_kind: self.cluster_kind,
            imbalance: self.imbalance,
            poc: self.poc,
            reads: self.reads,
            stats: self.stats,
            display: self.display,
        }
    }

    pub const fn with_layers(self, l: FootprintLayers) -> Self {
        Self {
            cluster_kind: l.cluster_kind,
            imbalance: l.imbalance,
            poc: l.poc,
            reads: l.reads,
            stats: l.stats,
            display: l.display,
            ..self
        }
    }

    /// Switch mode: leaving Custom keeps the user's layers; back to Custom brings them again.
    pub fn with_mode(self, mode: FootprintMode) -> Self {
        let mut c = self;
        if c.mode == FootprintMode::Custom {
            c.custom = c.layers();
            c.custom_saved = true;
        }
        c = match mode {
            FootprintMode::Custom if c.custom_saved => c.with_layers(c.custom),
            FootprintMode::Custom => c,
            builtin => builtin.apply(c),
        };
        c.mode = mode;
        c
    }

    /// After a switch changed by hand: a built-in mode that no longer matches becomes Custom.
    pub fn settle_mode(self) -> Self {
        if self.mode != FootprintMode::Custom && !self.mode.matches(&self) {
            Self {
                mode: FootprintMode::Custom,
                custom: self.layers(),
                custom_saved: true,
                ..self
            }
        } else {
            self
        }
    }

    pub fn with_default_options(self) -> Self {
        Self {
            visible: self.visible,
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct IndicatorInstanceId(u64);

impl IndicatorInstanceId {
    fn new(value: u64) -> Self {
        Self(value)
    }

    pub fn default_for(kind: &IndicatorId) -> Self {
        Self(DEFAULT_INDICATOR_INSTANCE_ID_BASE + kind.default_instance_slot())
    }
}

impl Serialize for IndicatorInstanceId {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_u64(self.0)
    }
}

impl<'de> Deserialize<'de> for IndicatorInstanceId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        u64::deserialize(deserializer).map(Self::new)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndicatorUpdateScope {
    Full,
    From(usize),
}

impl IndicatorUpdateScope {
    pub fn is_full(self) -> bool {
        matches!(self, Self::Full)
    }

    pub fn merge(self, other: Self) -> Self {
        match (self, other) {
            (Self::Full, _) | (_, Self::Full) => Self::Full,
            (Self::From(first), Self::From(second)) => Self::From(first.min(second)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CandlestickColorSlot {
    Bullish,
    Bearish,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CandlestickColorConfig {
    pub bullish: ThemeColor,
    pub bearish: ThemeColor,
    /// An exact colour picked from the palette, over the theme colour.
    #[serde(default)]
    pub bullish_rgb: Option<[u8; 3]>,
    #[serde(default)]
    pub bearish_rgb: Option<[u8; 3]>,
}

impl Default for CandlestickColorConfig {
    fn default() -> Self {
        Self::defaults()
    }
}

impl CandlestickColorConfig {
    pub const fn defaults() -> Self {
        Self {
            bullish: ThemeColor::new(ThemeColorRole::Success, ThemeColorShade::Base),
            bearish: ThemeColor::new(ThemeColorRole::Danger, ThemeColorShade::Base),
            bullish_rgb: None,
            bearish_rgb: None,
        }
    }

    /// The exact colour picked for a side, if any.
    pub const fn rgb_for(self, slot: CandlestickColorSlot) -> Option<[u8; 3]> {
        match slot {
            CandlestickColorSlot::Bullish => self.bullish_rgb,
            CandlestickColorSlot::Bearish => self.bearish_rgb,
        }
    }

    pub const fn with_rgb(self, slot: CandlestickColorSlot, rgb: Option<[u8; 3]>) -> Self {
        match slot {
            CandlestickColorSlot::Bullish => Self {
                bullish_rgb: rgb,
                ..self
            },
            CandlestickColorSlot::Bearish => Self {
                bearish_rgb: rgb,
                ..self
            },
        }
    }

    pub const fn color_for(self, slot: CandlestickColorSlot) -> ThemeColor {
        match slot {
            CandlestickColorSlot::Bullish => self.bullish,
            CandlestickColorSlot::Bearish => self.bearish,
        }
    }

    pub const fn with_color(self, slot: CandlestickColorSlot, color: ThemeColor) -> Self {
        match slot {
            CandlestickColorSlot::Bullish => Self {
                bullish: color,
                bullish_rgb: None,
                ..self
            },
            CandlestickColorSlot::Bearish => Self {
                bearish: color,
                bearish_rgb: None,
                ..self
            },
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PriceChartType {
    #[default]
    Candles,
    HollowCandles,
    VolumeCandles,
    HeikinAshi,
    Bars,
    HighLow,
    Line,
    LineWithMarkers,
    StepLine,
    Area,
    HlcArea,
    Baseline,
    Columns,
    VolumeBars,
    Range,
    Renko,
    PointAndFigure,
}

impl PriceChartType {
    pub const ALL: [Self; 17] = [
        Self::Candles,
        Self::HollowCandles,
        Self::VolumeCandles,
        Self::HeikinAshi,
        Self::Bars,
        Self::HighLow,
        Self::Line,
        Self::LineWithMarkers,
        Self::StepLine,
        Self::Area,
        Self::HlcArea,
        Self::Baseline,
        Self::Columns,
        Self::VolumeBars,
        Self::Range,
        Self::Renko,
        Self::PointAndFigure,
    ];

    pub fn candle_types() -> &'static [Self] {
        &Self::ALL[..13]
    }

    pub fn trade_types() -> &'static [Self] {
        &Self::ALL[13..]
    }

    pub fn for_display(style: Self, mark: self::composition::MarkKind, basis: Basis) -> Self {
        use crate::aggr::EventBars;
        if let Basis::Event(period) = basis {
            return match period {
                EventBars::Volume { .. } => Self::VolumeBars,
                EventBars::Range { .. } => Self::Range,
                EventBars::Renko { .. } => Self::Renko,
                EventBars::PointAndFigure { .. } => Self::PointAndFigure,
            };
        }
        if mark == self::composition::MarkKind::Line && !style.is_line() {
            return Self::Line;
        }
        style
    }

    pub fn is_line(self) -> bool {
        matches!(
            self,
            Self::Line
                | Self::LineWithMarkers
                | Self::StepLine
                | Self::Area
                | Self::HlcArea
                | Self::Baseline
                | Self::Columns
        )
    }

    pub fn is_event(self) -> bool {
        matches!(
            self,
            Self::VolumeBars | Self::Range | Self::Renko | Self::PointAndFigure
        )
    }

    pub fn event(self, amount: u64, reversal: u8) -> Option<crate::aggr::EventBars> {
        use crate::aggr::EventBars;
        if amount == 0 || reversal == 0 {
            return None;
        }
        match self {
            Self::VolumeBars => Some(EventBars::Volume { amount }),
            Self::Range => Some(EventBars::Range {
                ticks: u32::try_from(amount).ok()?,
            }),
            Self::Renko => Some(EventBars::Renko {
                ticks: u32::try_from(amount).ok()?,
            }),
            Self::PointAndFigure => Some(EventBars::PointAndFigure {
                ticks: u32::try_from(amount).ok()?,
                reversal,
            }),
            _ => None,
        }
    }
}

impl std::fmt::Display for PriceChartType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Candles => "Candles",
            Self::HollowCandles => "Hollow Candles",
            Self::VolumeCandles => "Volume Candles",
            Self::HeikinAshi => "Heikin Ashi",
            Self::Bars => "OHLC Bars",
            Self::HighLow => "High–Low",
            Self::Line => "Line",
            Self::LineWithMarkers => "Line with Markers",
            Self::StepLine => "Step Line",
            Self::Area => "Area",
            Self::HlcArea => "HLC Area",
            Self::Baseline => "Baseline",
            Self::Columns => "Columns",
            Self::VolumeBars => "Volume per Bar",
            Self::Range => "Range",
            Self::Renko => "Renko",
            Self::PointAndFigure => "Point & Figure",
        })
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TradeBarHistory {
    #[default]
    Auto,
    OneDay,
    ThreeDays,
    SevenDays,
    ThirtyDays,
    SixtyDays,
    NinetyDays,
    OneHundredEightyDays,
}

impl TradeBarHistory {
    pub const ALL: [Self; 8] = [
        Self::Auto,
        Self::OneDay,
        Self::ThreeDays,
        Self::SevenDays,
        Self::ThirtyDays,
        Self::SixtyDays,
        Self::NinetyDays,
        Self::OneHundredEightyDays,
    ];
    pub const MAX_TRADES_PER_VIEW: usize = 500_000;
    pub const AUTO_TARGET_BARS: usize = 250;
    pub const MAX_WINDOW_MS: u64 = 180 * 86_400_000;

    pub fn days(self) -> u64 {
        match self {
            Self::OneDay => 1,
            Self::Auto | Self::ThreeDays => 3,
            Self::SevenDays => 7,
            Self::ThirtyDays => 30,
            Self::SixtyDays => 60,
            Self::NinetyDays => 90,
            Self::OneHundredEightyDays => 180,
        }
    }
}

impl std::fmt::Display for TradeBarHistory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Auto => f.write_str("Auto"),
            Self::OneDay => f.write_str("1 day"),
            _ => write!(f, "{} days", self.days()),
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PointFigureSource {
    #[default]
    Trades,
    Close1m,
    Close5m,
    Close15m,
    Close1h,
    Close1d,
}

impl PointFigureSource {
    pub const ALL: [Self; 6] = [
        Self::Trades,
        Self::Close1m,
        Self::Close5m,
        Self::Close15m,
        Self::Close1h,
        Self::Close1d,
    ];

    pub fn timeframe(self) -> Option<exchange::Timeframe> {
        use exchange::Timeframe;
        match self {
            Self::Trades => None,
            Self::Close1m => Some(Timeframe::M1),
            Self::Close5m => Some(Timeframe::M5),
            Self::Close15m => Some(Timeframe::M15),
            Self::Close1h => Some(Timeframe::H1),
            Self::Close1d => Some(Timeframe::D1),
        }
    }
}

impl std::fmt::Display for PointFigureSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Trades => "Exchange trades",
            Self::Close1m => "1 min close",
            Self::Close5m => "5 min close",
            Self::Close15m => "15 min close",
            Self::Close1h => "1 hour close",
            Self::Close1d => "1 day close",
        })
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PointFigureDisplay {
    #[default]
    Auto,
    Symbols,
    Columns,
}
impl PointFigureDisplay {
    pub const ALL: [Self; 3] = [Self::Auto, Self::Symbols, Self::Columns];
}
impl std::fmt::Display for PointFigureDisplay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Auto => "X / O (Auto)",
            Self::Symbols => "X / O",
            Self::Columns => "Solid columns",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CandlestickConfig {
    pub visible: bool,
    pub colors: CandlestickColorConfig,
    pub opacity_percent: u8,
    pub price_chart_type: PriceChartType,
    pub point_figure_source: PointFigureSource,
    pub point_figure_display: PointFigureDisplay,
    pub trade_bar_history: TradeBarHistory,
    pub trade_bar_start_utc: Option<u64>,
    pub trade_bar_end_utc: Option<u64>,
}

impl Default for CandlestickConfig {
    fn default() -> Self {
        Self {
            visible: true,
            colors: CandlestickColorConfig::defaults(),
            opacity_percent: DEFAULT_CANDLESTICK_OPACITY_PERCENT,
            price_chart_type: PriceChartType::Candles,
            point_figure_source: PointFigureSource::Trades,
            point_figure_display: PointFigureDisplay::Auto,
            trade_bar_history: TradeBarHistory::Auto,
            trade_bar_start_utc: None,
            trade_bar_end_utc: None,
        }
    }
}

impl CandlestickConfig {
    pub fn history_selection_changed(&self, other: &Self) -> bool {
        self.point_figure_source != other.point_figure_source
            || self.trade_bar_history != other.trade_bar_history
            || self.trade_bar_start_utc != other.trade_bar_start_utc
            || self.trade_bar_end_utc != other.trade_bar_end_utc
    }
    pub fn older_history_end(&self, basis: crate::chart::Basis, first: u64) -> Option<u64> {
        let timeframe = match basis {
            crate::chart::Basis::Event(crate::aggr::EventBars::PointAndFigure { .. }) => {
                self.point_figure_source.timeframe()
            }
            _ => None,
        };
        let end = if let Some(timeframe) = timeframe {
            let end = first.checked_sub(1)?;
            if let Some(start) = self.trade_bar_start_utc
                && exchange::UnixMs::new(end).floor_to(timeframe)
                    <= exchange::UnixMs::new(start).floor_to(timeframe)
            {
                return None;
            }
            end
        } else {
            first
        };
        (end > self.trade_bar_start_utc.unwrap_or(0)
            && self
                .trade_bar_end_utc
                .is_none_or(|current_end| end < current_end))
        .then_some(end)
    }

    pub const fn with_visible(self, visible: bool) -> Self {
        Self { visible, ..self }
    }

    pub const fn with_color(self, slot: CandlestickColorSlot, color: ThemeColor) -> Self {
        Self {
            colors: self.colors.with_color(slot, color),
            ..self
        }
    }

    pub const fn with_rgb(self, slot: CandlestickColorSlot, rgb: Option<[u8; 3]>) -> Self {
        Self {
            colors: self.colors.with_rgb(slot, rgb),
            ..self
        }
    }

    pub const fn with_opacity_percent(self, opacity_percent: u8) -> Self {
        Self {
            opacity_percent,
            ..self
        }
    }

    pub fn with_default_style(self) -> Self {
        Self {
            visible: self.visible,
            point_figure_source: self.point_figure_source,
            trade_bar_history: self.trade_bar_history,
            trade_bar_start_utc: self.trade_bar_start_utc,
            trade_bar_end_utc: self.trade_bar_end_utc,
            ..Self::default()
        }
    }

    pub fn opacity_ratio(self) -> f32 {
        f32::from(self.opacity_percent.clamp(
            MIN_CANDLESTICK_OPACITY_PERCENT,
            MAX_CANDLESTICK_OPACITY_PERCENT,
        )) / f32::from(MAX_CANDLESTICK_OPACITY_PERCENT)
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LineStrokeStyle {
    #[default]
    Solid,
    Dashed,
    Dotted,
}

impl LineStrokeStyle {
    pub const ALL: [Self; 3] = [Self::Solid, Self::Dashed, Self::Dotted];
}

impl std::fmt::Display for LineStrokeStyle {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Solid => "Solid",
            Self::Dashed => "Dashed",
            Self::Dotted => "Dotted",
        })
    }
}

/// Definition-local style overrides keyed by stable declaration IDs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct IndicatorStyleOverrides {
    pub fill_visible: bool,
    #[serde(default)]
    colors: BTreeMap<String, ThemeColor>,
    #[serde(default)]
    line_widths: BTreeMap<String, u8>,
    #[serde(default)]
    stroke_styles: BTreeMap<String, LineStrokeStyle>,
    /// 0 = saved before 2026-11-18, when adding an indicator wrongly gave its first slot a
    /// generated accent even if that slot is a green-up / red-down one (see `migrated`).
    #[serde(default)]
    version: u8,
    /// The indicator's own opacity, 0..=100 % (times the chart-wide indicator opacity).
    #[serde(default = "full_opacity")]
    pub opacity: u8,
    /// Alert when the live price crosses one of the indicator's live level lines or enters
    /// one of its live zones (the bell in its settings). Not part of the style reset.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub level_alerts: bool,
}

/// The opacity of indicators and drawings saved before it could be changed.
pub const fn full_opacity() -> u8 {
    100
}

/// Current `IndicatorStyleOverrides::version`.
const STYLE_OVERRIDES_VERSION: u8 = 1;

impl Default for IndicatorStyleOverrides {
    fn default() -> Self {
        Self {
            fill_visible: true,
            colors: BTreeMap::new(),
            line_widths: BTreeMap::new(),
            stroke_styles: BTreeMap::new(),
            version: 0,
            opacity: full_opacity(),
            level_alerts: false,
        }
    }
}

impl IndicatorStyleOverrides {
    pub fn color(&self, id: &str) -> Option<ThemeColor> {
        self.colors.get(id).copied()
    }

    pub fn set_color(&mut self, id: impl Into<String>, color: ThemeColor) -> bool {
        let id = id.into();
        if id.trim().is_empty() {
            return false;
        }
        if self.color(&id) == Some(color) {
            return false;
        }
        self.colors.insert(id, color);
        true
    }

    pub fn line_width(&self, id: &str) -> Option<u8> {
        self.line_widths.get(id).copied()
    }

    pub fn stroke_style(&self, id: &str) -> Option<LineStrokeStyle> {
        self.stroke_styles.get(id).copied()
    }

    pub fn set_line_width(&mut self, id: impl Into<String>, width: u8) -> bool {
        let id = id.into();
        if id.trim().is_empty() {
            return false;
        }
        let width = width.clamp(MIN_LINE_WIDTH, MAX_LINE_WIDTH);
        if self.line_width(&id) == Some(width) {
            return false;
        }
        self.line_widths.insert(id, width);
        true
    }

    pub fn set_stroke_style(&mut self, id: impl Into<String>, style: LineStrokeStyle) -> bool {
        let id = id.into();
        if id.trim().is_empty() {
            return false;
        }
        if self.stroke_style(&id) == Some(style) {
            return false;
        }
        self.stroke_styles.insert(id, style);
        true
    }

    pub fn set_opacity(&mut self, percent: u8) -> bool {
        let percent = percent.min(100);
        if self.opacity == percent {
            return false;
        }
        self.opacity = percent;
        true
    }

    pub fn normalized(mut self) -> Self {
        self.opacity = self.opacity.min(100);
        for width in self.line_widths.values_mut() {
            *width = (*width).clamp(MIN_LINE_WIDTH, MAX_LINE_WIDTH);
        }
        self.line_widths.retain(|id, _| !id.trim().is_empty());
        self.stroke_styles.retain(|id, _| !id.trim().is_empty());
        self.colors.retain(|id, _| !id.trim().is_empty());
        self
    }

    /// Old saves: drop the accent the add-indicator bug stored on a first slot that declares
    /// a semantic colour (Supertrend / Parabolic SAR / Weis Wave "up" turned purple), so it
    /// shows its declared green / red again. Runs once; user choices made later are kept.
    fn migrated(mut self, slots: &[indicators::IndicatorColorSpec]) -> Self {
        if self.version < 1
            && let Some(first) = slots.first()
            && matches!(
                first.default_role,
                ThemeColorRole::Success | ThemeColorRole::Danger | ThemeColorRole::Warning
            )
            && self
                .colors
                .get(&first.id)
                .is_some_and(|color| color.accent.is_some() && color.role == first.default_role)
        {
            self.colors.remove(&first.id);
        }
        self.version = STYLE_OVERRIDES_VERSION;
        self
    }

    fn normalized_for_slots(self, slots: &[indicators::IndicatorColorSpec]) -> Self {
        let mut normalized = self.migrated(slots).normalized();
        normalized
            .colors
            .retain(|id, _| slots.iter().any(|slot| slot.id == *id));
        normalized
            .line_widths
            .retain(|id, _| slots.iter().any(|slot| slot.id == *id));
        normalized
            .stroke_styles
            .retain(|id, _| slots.iter().any(|slot| slot.id == *id));
        normalized
    }

    pub fn clear(&mut self) -> bool {
        let changed = !self.fill_visible
            || self.opacity != full_opacity()
            || !self.colors.is_empty()
            || !self.line_widths.is_empty()
            || !self.stroke_styles.is_empty();
        self.colors.clear();
        self.line_widths.clear();
        self.stroke_styles.clear();
        self.fill_visible = true;
        self.opacity = full_opacity();
        changed
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IndicatorInstance {
    pub id: IndicatorInstanceId,
    #[serde(rename = "indicator")]
    pub kind: IndicatorId,
    pub config: IndicatorConfig,
    pub style_overrides: IndicatorStyleOverrides,
    #[serde(default)]
    pub source_bindings: BTreeMap<String, IndicatorOutputRef>,
    #[serde(default)]
    pub base_source_selections: BTreeMap<String, BaseSeriesSource>,
}

impl IndicatorInstance {
    pub fn update_source_binding(
        &mut self,
        input_id: impl Into<String>,
        output: Option<IndicatorOutputRef>,
    ) -> bool {
        let input_id = input_id.into();
        if !self
            .kind
            .definition()
            .source_inputs
            .iter()
            .any(|input| input.id == input_id)
        {
            return false;
        }
        match output {
            Some(output) => {
                let binding_changed = self.source_bindings.get(&input_id) != Some(&output);
                let base_selection_removed = self.base_source_selections.remove(&input_id);
                self.source_bindings.insert(input_id, output);
                binding_changed || base_selection_removed.is_some()
            }
            None => self.source_bindings.remove(&input_id).is_some(),
        }
    }

    pub fn update_base_source(
        &mut self,
        input_id: impl Into<String>,
        source: Option<BaseSeriesSource>,
    ) -> bool {
        let input_id = input_id.into();
        if !self
            .kind
            .definition()
            .source_inputs
            .iter()
            .any(|input| input.id == input_id)
        {
            return false;
        }
        if self.source_bindings.contains_key(&input_id) {
            return false;
        }
        match source {
            Some(source) => {
                if self.base_source_selections.get(&input_id) == Some(&source) {
                    return false;
                }
                self.base_source_selections.insert(input_id, source);
                true
            }
            None => self.base_source_selections.remove(&input_id).is_some(),
        }
    }

    /// The slot's exact default colour (ARGB), unless the user picked a colour for it.
    pub fn exact_color(&self, slot: &str) -> Option<u32> {
        if self.style_overrides.color(slot).is_some() {
            return None;
        }
        self.kind
            .color_specs()
            .iter()
            .find(|spec| spec.id == slot)
            .and_then(|spec| spec.exact)
    }

    pub fn configured_color(&self, slot: &str) -> Option<ThemeColor> {
        self.style_overrides.color(slot).or_else(|| {
            self.kind
                .color_specs()
                .iter()
                .find(|spec| spec.id == slot)
                .map(|spec| spec.default_color())
        })
    }

    pub fn new(id: IndicatorInstanceId, kind: IndicatorId) -> Self {
        let config = IndicatorConfig::default_for(&kind);
        Self {
            id,
            kind,
            config,
            style_overrides: IndicatorStyleOverrides {
                version: STYLE_OVERRIDES_VERSION,
                ..IndicatorStyleOverrides::default()
            },
            source_bindings: BTreeMap::new(),
            base_source_selections: BTreeMap::new(),
        }
    }

    pub fn normalized(mut self) -> Self {
        self.config = self.config.normalized_for(&self.kind);
        self.style_overrides = if self.kind.is_registered() {
            self.style_overrides
                .normalized_for_slots(&self.kind.definition().style_slots)
        } else {
            self.style_overrides.normalized()
        };
        for input_id in self.source_bindings.keys().cloned().collect::<Vec<_>>() {
            self.base_source_selections.remove(&input_id);
        }
        self
    }
}

#[derive(Debug, Clone, Default)]
pub struct IndicatorInstanceStore {
    instances: Vec<IndicatorInstance>,
    next_id: u64,
    warmup_bars_by_id: BTreeMap<IndicatorInstanceId, Option<u64>>,
}

impl PartialEq for IndicatorInstanceStore {
    fn eq(&self, other: &Self) -> bool {
        self.instances == other.instances && self.next_id == other.next_id
    }
}

impl IndicatorInstanceStore {
    pub fn validate_source_binding(
        &self,
        active: &[IndicatorInstanceId],
        id: IndicatorInstanceId,
        input_id: &str,
    ) -> Result<(), String> {
        let active = active
            .iter()
            .copied()
            .collect::<BTreeSet<IndicatorInstanceId>>();
        let Some(instance) = self.get(id) else {
            return Err(format!(
                "source binding references missing indicator instance {id:?}"
            ));
        };
        if !active.contains(&id) {
            return Err("source binding target is not active".to_owned());
        }
        if !instance.kind.definition().has_numeric_plot_layers() {
            return Err("attached indicator has no numeric plot layer".to_owned());
        }
        let Some(target) = self
            .dependency_target(instance, input_id, &active)
            .map_err(|problem| problem.to_string())?
        else {
            return Ok(());
        };

        let edges = self.dependency_edges(&active, Some((id, input_id)));
        let mut pending = vec![target.id];
        let mut visited = FxHashSet::default();
        while let Some(current) = pending.pop() {
            if current == id {
                return Err("indicator dependency cycle".to_owned());
            }
            if visited.insert(current) {
                pending.extend(edges.get(&current).into_iter().flatten().copied());
            }
        }
        Ok(())
    }

    pub fn source_offsets(&self) -> Vec<i64> {
        let mut offsets = vec![0];
        for instance in self.instances() {
            let kind = &instance.kind;
            offsets.extend(
                kind.output_channels()
                    .iter()
                    .map(|output| i64::from(output.offset_bars)),
            );

            for fill in kind.fill_specs() {
                let channel_offset = |channel: &str| {
                    kind.output_channels()
                        .iter()
                        .find(|output| output.id == channel)
                        .map(|output| i64::from(output.offset_bars))
                        .unwrap_or_default()
                };
                offsets.push(if fill.upper_offset_bars == 0 {
                    channel_offset(&fill.upper)
                } else {
                    i64::from(fill.upper_offset_bars)
                });
                offsets.push(if fill.lower_offset_bars == 0 {
                    channel_offset(&fill.lower)
                } else {
                    i64::from(fill.lower_offset_bars)
                });
            }
        }
        offsets
    }

    pub fn max_positive_output_offset(&self) -> i64 {
        self.instances()
            .iter()
            .filter_map(|instance| {
                instance
                    .kind
                    .output_channels()
                    .iter()
                    .map(|output| output.offset_bars)
                    .filter(|offset| *offset > 0)
                    .max()
            })
            .map(i64::from)
            .max()
            .unwrap_or_default()
    }

    pub fn from_instances(instances: Vec<IndicatorInstance>) -> Self {
        let mut store = Self::default();
        for instance in instances {
            if !instance.kind.is_registered() {
                continue;
            }
            let instance = instance.normalized();
            if !instance.config.is_valid_for(&instance.kind) {
                continue;
            }
            if store.get(instance.id).is_none() {
                store.next_id = store.next_id.max(
                    instance
                        .id
                        .0
                        .checked_add(1)
                        .filter(|next| *next < DEFAULT_INDICATOR_INSTANCE_ID_BASE)
                        .unwrap_or(1),
                );
                store.instances.push(instance);
            }
        }
        store.rebuild_warmup_cache();
        store.next_id = store.next_id.max(1);
        store
    }

    pub fn instances(&self) -> &[IndicatorInstance] {
        &self.instances
    }

    pub fn get(&self, id: IndicatorInstanceId) -> Option<&IndicatorInstance> {
        self.instances.iter().find(|instance| instance.id == id)
    }

    pub fn warmup_bars(&self, id: IndicatorInstanceId) -> Option<u64> {
        self.warmup_bars_by_id.get(&id).copied().unwrap_or_else(|| {
            self.get(id)
                .and_then(|instance| instance.kind.warmup_bars(&instance.config))
        })
    }

    pub fn create(&mut self, kind: IndicatorId) -> IndicatorInstanceId {
        while self
            .instances
            .iter()
            .any(|instance| instance.id == IndicatorInstanceId::new(self.next_id))
        {
            self.next_id += 1;
        }
        let id = IndicatorInstanceId::new(self.next_id);
        self.next_id += 1;
        let instance = IndicatorInstance::new(id, kind);
        self.warmup_bars_by_id
            .insert(id, instance.kind.warmup_bars(&instance.config));
        self.instances.push(instance);
        id
    }

    pub fn update_config(&mut self, id: IndicatorInstanceId, config: IndicatorConfig) -> bool {
        let Some(instance) = self.instances.iter_mut().find(|instance| instance.id == id) else {
            return false;
        };
        let config = config.normalized_for(&instance.kind);
        if !config.is_valid_for(&instance.kind) {
            return false;
        }
        if instance.config == config {
            return false;
        }
        instance.config = config;
        let warmup_bars = instance.kind.warmup_bars(&instance.config);
        self.warmup_bars_by_id.insert(id, warmup_bars);
        true
    }

    pub fn reset_config(&mut self, id: IndicatorInstanceId) -> bool {
        let Some(kind) = self.get(id).map(|instance| instance.kind.clone()) else {
            return false;
        };
        self.update_config(id, IndicatorConfig::default_for(&kind))
    }

    pub fn update_source_binding(
        &mut self,
        id: IndicatorInstanceId,
        input_id: impl Into<String>,
        output: Option<IndicatorOutputRef>,
    ) -> bool {
        self.instances
            .iter_mut()
            .find(|instance| instance.id == id)
            .is_some_and(|instance| instance.update_source_binding(input_id, output))
    }

    pub fn update_base_source(
        &mut self,
        id: IndicatorInstanceId,
        input_id: impl Into<String>,
        source: Option<BaseSeriesSource>,
    ) -> bool {
        self.instances
            .iter_mut()
            .find(|instance| instance.id == id)
            .is_some_and(|instance| instance.update_base_source(input_id, source))
    }

    pub fn update_color(
        &mut self,
        id: IndicatorInstanceId,
        slot: impl Into<String>,
        color: ThemeColor,
    ) -> bool {
        self.instances
            .iter_mut()
            .find(|instance| instance.id == id)
            .is_some_and(|instance| instance.style_overrides.set_color(slot, color))
    }

    pub fn update_level_alerts(&mut self, id: IndicatorInstanceId, on: bool) -> bool {
        self.instances
            .iter_mut()
            .find(|instance| instance.id == id)
            .is_some_and(|instance| {
                let changed = instance.style_overrides.level_alerts != on;
                instance.style_overrides.level_alerts = on;
                changed
            })
    }

    pub fn update_fill_visibility(&mut self, id: IndicatorInstanceId, visible: bool) -> bool {
        self.instances
            .iter_mut()
            .find(|instance| instance.id == id)
            .is_some_and(|instance| {
                if instance.style_overrides.fill_visible == visible {
                    return false;
                }
                instance.style_overrides.fill_visible = visible;
                true
            })
    }

    pub fn update_opacity(&mut self, id: IndicatorInstanceId, percent: u8) -> bool {
        self.instances
            .iter_mut()
            .find(|instance| instance.id == id)
            .is_some_and(|instance| instance.style_overrides.set_opacity(percent))
    }

    pub fn update_line_width(
        &mut self,
        id: IndicatorInstanceId,
        slot: impl Into<String>,
        width: u8,
    ) -> bool {
        self.instances
            .iter_mut()
            .find(|instance| instance.id == id)
            .is_some_and(|instance| instance.style_overrides.set_line_width(slot, width))
    }

    pub fn update_stroke_style(
        &mut self,
        id: IndicatorInstanceId,
        slot: impl Into<String>,
        stroke_style: LineStrokeStyle,
    ) -> bool {
        self.instances
            .iter_mut()
            .find(|instance| instance.id == id)
            .is_some_and(|instance| {
                instance
                    .style_overrides
                    .set_stroke_style(slot, stroke_style)
            })
    }

    pub fn reset_style(&mut self, id: IndicatorInstanceId) -> bool {
        let Some(instance) = self.instances.iter_mut().find(|instance| instance.id == id) else {
            return false;
        };
        instance.style_overrides.clear()
    }

    pub fn remove(&mut self, id: IndicatorInstanceId) -> Option<IndicatorInstance> {
        let index = self
            .instances
            .iter()
            .position(|instance| instance.id == id)?;
        self.warmup_bars_by_id.remove(&id);
        Some(self.instances.remove(index))
    }

    pub fn history_requirement(
        &self,
        active: &[IndicatorInstanceId],
        basis: Basis,
        reference_time: exchange::UnixMs,
    ) -> IndicatorHistoryRequirement {
        let active_set = active
            .iter()
            .copied()
            .filter(|id| self.get(*id).is_some())
            .collect::<BTreeSet<_>>();
        let mut memo = BTreeMap::new();
        active
            .iter()
            .filter_map(|id| {
                history_requirement_for_instance(
                    *id,
                    self,
                    &active_set,
                    basis,
                    reference_time,
                    &mut memo,
                    &mut BTreeSet::new(),
                )
            })
            .fold(Default::default(), IndicatorHistoryRequirement::merge)
    }

    fn rebuild_warmup_cache(&mut self) {
        self.warmup_bars_by_id = self
            .instances
            .iter()
            .map(|instance| (instance.id, instance.kind.warmup_bars(&instance.config)))
            .collect();
    }
}

const MAX_INDICATOR_HISTORY_BARS: u64 = 50_000;

/// Why a declared source binding cannot act as an indicator dependency.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceBindingProblem {
    UnknownInput(String),
    InputDisallowsIndicator(String),
    SelfReference,
    MissingInstance(IndicatorInstanceId),
    MissingOutput(String),
    NotSourceableOutput(String),
}

impl std::fmt::Display for SourceBindingProblem {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownInput(input) => {
                write!(
                    formatter,
                    "source binding references unknown input '{input}'"
                )
            }
            Self::InputDisallowsIndicator(input) => write!(
                formatter,
                "source input '{input}' does not allow indicator bindings"
            ),
            Self::SelfReference => formatter.write_str("indicator cannot depend on itself"),
            Self::MissingInstance(id) => write!(
                formatter,
                "source binding references missing indicator instance {id:?}"
            ),
            Self::MissingOutput(channel) => write!(
                formatter,
                "source binding references missing output '{channel}'"
            ),
            Self::NotSourceableOutput(channel) => write!(
                formatter,
                "source binding output '{channel}' is not a sourceable numeric plot output"
            ),
        }
    }
}

impl IndicatorInstanceStore {
    /// Resolves `source_id` on `instance` to the instance it draws from.
    ///
    /// `Ok(None)` means the binding is absent, so the input contributes nothing.
    /// `Err` means the binding is present but cannot act as a dependency.
    pub fn dependency_target<'a>(
        &'a self,
        instance: &IndicatorInstance,
        source_id: &str,
        active: &BTreeSet<IndicatorInstanceId>,
    ) -> Result<Option<&'a IndicatorInstance>, SourceBindingProblem> {
        let definition = instance.kind.definition();
        let Some(input) = definition
            .source_inputs
            .iter()
            .find(|input| input.id == source_id)
        else {
            return Err(SourceBindingProblem::UnknownInput(source_id.to_owned()));
        };
        if !input.allow_indicator {
            return Err(SourceBindingProblem::InputDisallowsIndicator(
                source_id.to_owned(),
            ));
        }
        let Some(reference) = instance.source_bindings.get(source_id) else {
            return Ok(None);
        };
        if reference.instance_id == instance.id {
            return Err(SourceBindingProblem::SelfReference);
        }
        if !active.contains(&reference.instance_id) {
            return Err(SourceBindingProblem::MissingInstance(reference.instance_id));
        }
        let Some(target) = self.get(reference.instance_id) else {
            return Err(SourceBindingProblem::MissingInstance(reference.instance_id));
        };
        let target_definition = target.kind.definition();
        if target_definition.output(&reference.channel_id).is_none() {
            return Err(SourceBindingProblem::MissingOutput(
                reference.channel_id.clone(),
            ));
        }
        if target_definition
            .sourceable_numeric_output(&reference.channel_id)
            .is_none()
        {
            return Err(SourceBindingProblem::NotSourceableOutput(
                reference.channel_id.clone(),
            ));
        }
        Ok(Some(target))
    }

    /// Dependency edges among `active` instances, optionally ignoring one binding.
    pub fn dependency_edges(
        &self,
        active: &BTreeSet<IndicatorInstanceId>,
        excluded: Option<(IndicatorInstanceId, &str)>,
    ) -> BTreeMap<IndicatorInstanceId, Vec<IndicatorInstanceId>> {
        let mut edges = BTreeMap::<IndicatorInstanceId, Vec<IndicatorInstanceId>>::new();
        for id in active {
            let Some(instance) = self.get(*id) else {
                continue;
            };
            let mut targets = Vec::new();
            for source_id in instance.source_bindings.keys() {
                if excluded == Some((*id, source_id.as_str())) {
                    continue;
                }
                if let Ok(Some(target)) = self.dependency_target(instance, source_id, active)
                    && !targets.contains(&target.id)
                {
                    targets.push(target.id);
                }
            }
            if !targets.is_empty() {
                edges.insert(*id, targets);
            }
        }
        edges
    }
}

fn history_requirement_for_instance(
    id: IndicatorInstanceId,
    store: &IndicatorInstanceStore,
    active: &BTreeSet<IndicatorInstanceId>,
    basis: Basis,
    reference_time: exchange::UnixMs,
    memo: &mut BTreeMap<IndicatorInstanceId, IndicatorHistoryRequirement>,
    visiting: &mut BTreeSet<IndicatorInstanceId>,
) -> Option<IndicatorHistoryRequirement> {
    if let Some(requirement) = memo.get(&id) {
        return Some(*requirement);
    }
    if !visiting.insert(id) {
        return Some(IndicatorHistoryRequirement::default());
    }
    let instance = store.get(id)?;
    let own_warmup = store.warmup_bars(id);
    let own = instance.kind.history_requirement_with_warmup(
        instance.config.clone(),
        basis,
        reference_time,
        own_warmup,
    );
    let dependency = instance
        .source_bindings
        .keys()
        .filter_map(|source_id| {
            store
                .dependency_target(instance, source_id, active)
                .ok()
                .flatten()
                .and_then(|target| {
                    history_requirement_for_instance(
                        target.id,
                        store,
                        active,
                        basis,
                        reference_time,
                        memo,
                        visiting,
                    )
                })
        })
        .fold(Default::default(), IndicatorHistoryRequirement::merge);
    visiting.remove(&id);
    let history_start = match (own.history_start(), dependency.history_start()) {
        (Some(left), Some(right)) => Some(left.min(right)),
        (Some(time), None) | (None, Some(time)) => Some(time),
        (None, None) => None,
    };
    let requirement = IndicatorHistoryRequirement::new(
        history_start,
        own.history_bars()
            .saturating_add(dependency.history_bars())
            .min(MAX_INDICATOR_HISTORY_BARS),
        own_warmup
            .unwrap_or_default()
            .saturating_add(dependency.warmup_bars())
            .min(MAX_INDICATOR_HISTORY_BARS),
    );
    memo.insert(id, requirement);
    Some(requirement)
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FloatingToolbarPosition {
    pub x_ratio: f32,
    pub y_ratio: f32,
}

impl Default for FloatingToolbarPosition {
    fn default() -> Self {
        Self {
            x_ratio: 0.0,
            y_ratio: 0.0,
        }
    }
}

impl FloatingToolbarPosition {
    pub fn clamped(self) -> Self {
        let clamp_ratio = |ratio: f32| {
            if ratio.is_finite() {
                ratio.clamp(0.0, 1.0)
            } else {
                0.0
            }
        };

        Self {
            x_ratio: clamp_ratio(self.x_ratio),
            y_ratio: clamp_ratio(self.y_ratio),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LegendVisibility {
    ShowOnHover,
    #[default]
    KeepLegendVisible,
    KeepLegendAndValuesVisible,
}

impl LegendVisibility {
    pub const ALL: [Self; 3] = [
        Self::ShowOnHover,
        Self::KeepLegendVisible,
        Self::KeepLegendAndValuesVisible,
    ];

    pub const fn legend_always_visible(self) -> bool {
        !matches!(self, Self::ShowOnHover)
    }

    pub const fn legend_values_always_visible(self) -> bool {
        matches!(self, Self::KeepLegendAndValuesVisible)
    }
}

impl std::fmt::Display for LegendVisibility {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::ShowOnHover => "Show on hover",
            Self::KeepLegendVisible => "Keep legend visible",
            Self::KeepLegendAndValuesVisible => "Keep legend and values visible",
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub settings: SettingsSnapshot,
    #[serde(default)]
    pub selected_preset: Option<uuid::Uuid>,
    pub drawings: Vec<DrawingConfig>,
    pub active_drawing_tool: DrawingTool,
    pub floating_toolbar_position: FloatingToolbarPosition,
    pub drawing_sidebar_visible: bool,
    pub series: Vec<SeriesConfig>,
}

impl Config {
    /// A fresh chart config with footprints on (used by layout templates).
    pub fn with_footprint_visible(visible: bool) -> Self {
        let mut config = Self::default();
        config.settings.options.footprint = config.settings.options.footprint.with_visible(visible);
        config
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            settings: SettingsSnapshot::default(),
            selected_preset: None,
            drawings: Vec::new(),
            active_drawing_tool: DrawingTool::Cursor,
            floating_toolbar_position: FloatingToolbarPosition::default(),
            drawing_sidebar_visible: true,
            series: Vec::new(),
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChartOptions {
    #[serde(rename = "trade_data_enabled")]
    pub trade_data_requested: bool,
    pub legend_visibility: LegendVisibility,
    pub candlestick: CandlestickConfig,
    pub footprint: FootprintConfig,
    pub readability: ChartReadability,
    /// VAYNEX: draw options open-interest walls (OI Zones) on this chart.
    pub oi_zones: bool,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChartReadability {
    pub footprint: TextReadability,
    pub price: TextReadability,
    pub time: TextReadability,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TextReadability {
    pub percent: u8,
    pub high_contrast: bool,
}

impl Default for TextReadability {
    fn default() -> Self {
        Self {
            percent: 100,
            high_contrast: false,
        }
    }
}

impl TextReadability {
    pub const MIN: u8 = 80;
    pub const MAX: u8 = 150;

    pub fn scale(self) -> f32 {
        f32::from(self.percent.clamp(Self::MIN, Self::MAX)) / 100.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopySection {
    Candles,
    Footprint,
    Indicators,
    Readability,
}

impl CopySection {
    pub const ALL: [Self; 4] = [
        Self::Candles,
        Self::Footprint,
        Self::Indicators,
        Self::Readability,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Candles => "Candle style",
            Self::Footprint => "Footprint settings",
            Self::Indicators => "Indicators and studies",
            Self::Readability => "Text size and contrast",
        }
    }
}

impl ChartOptions {
    pub fn set_trade_data_requested(&mut self, enabled: bool, basis: Basis) -> bool {
        let mut changed = self.trade_data_requested != enabled;
        self.trade_data_requested = enabled;
        if !matches!(basis, Basis::Tick(_) | Basis::Event(_)) {
            changed |= self.footprint.visible != enabled;
            self.footprint = self.footprint.with_visible(enabled);
        }
        changed
    }
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SettingsSnapshot {
    pub primary_scale_inverted: bool,
    pub primary_series_style: Option<PrimarySeriesStyle>,
    #[serde(flatten)]
    pub options: ChartOptions,
    pub panels: Vec<PanelConfig>,
    pub splits: Vec<f32>,
    pub active_studies: Vec<KlineStudyId>,
    pub study_configs: Vec<KlineStudy>,
    #[serde(default)]
    pub tpo_profile_edits: TpoBoundaryEdits,
    pub indicator_instances: Vec<IndicatorInstance>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PrimarySeriesStyle {
    pub color: SeriesColor,
    pub line_width: u8,
    pub stroke_style: LineStrokeStyle,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct ChartSettings {
    pub drawing: drawing::DrawingSettings,
}

impl SettingsSnapshot {
    pub fn copy_sections_from(&mut self, source: &Self, sections: &[CopySection]) {
        for section in sections {
            match section {
                CopySection::Candles => {
                    self.options.candlestick.colors = source.options.candlestick.colors;
                    self.options.candlestick.opacity_percent =
                        source.options.candlestick.opacity_percent;
                    self.primary_series_style = source.primary_series_style;
                }
                CopySection::Footprint => {
                    self.options.footprint = source
                        .options
                        .footprint
                        .with_visible(self.options.footprint.visible);
                }
                CopySection::Readability => self.options.readability = source.options.readability,
                CopySection::Indicators => {
                    self.copy_indicator_panels(source);
                    self.indicator_instances
                        .clone_from(&source.indicator_instances);
                    self.active_studies.clone_from(&source.active_studies);
                    self.study_configs.clone_from(&source.study_configs);
                }
            }
        }
    }

    fn copy_indicator_panels(&mut self, source: &Self) {
        use composition::PanelId;
        let is_indicator =
            |layer: &LayerConfig| matches!(layer.source, LayerSource::IndicatorOutput(_));
        if self.panels.is_empty() {
            self.panels = composition::ChartComposition::prototype_kline()
                .panels
                .iter()
                .map(panel_config_from_spec)
                .collect();
        }
        let mut next_layer = self
            .panels
            .iter()
            .flat_map(|p| &p.layers)
            .map(|layer| layer.id)
            .max()
            .unwrap_or_default();
        for panel in &mut self.panels {
            panel.layers.retain(|layer| !is_indicator(layer));
            if panel
                .base_layer
                .is_some_and(|id| !panel.layers.iter().any(|layer| layer.id == id))
            {
                panel.base_layer = panel.layers.first().map(|layer| layer.id);
            }
        }
        for provider in &source.panels {
            if !provider.layers.iter().any(is_indicator) {
                continue;
            }
            let index = self
                .panels
                .iter()
                .position(|panel| panel.id == provider.id)
                .or_else(|| {
                    if provider.id.is_main() {
                        return None;
                    }
                    self.panels.iter().position(|panel| {
                        panel.id.is_aux()
                            && panel.layers.is_empty()
                            && !source.panels.iter().any(|source| source.id == panel.id)
                    })
                })
                .unwrap_or_else(|| {
                    let mut panel = provider.clone();
                    panel.layers.clear();
                    panel.base_layer = None;
                    self.panels.push(panel);
                    self.panels.len() - 1
                });
            let panel = &mut self.panels[index];
            for layer in provider.layers.iter().filter(|layer| is_indicator(layer)) {
                let mut layer = layer.clone();
                next_layer = next_layer.saturating_add(1);
                layer.id = next_layer;
                panel.layers.push(layer);
            }
            if panel.id != PanelId::Main && panel.base_layer.is_none() {
                panel.base_layer = panel.layers.first().map(|layer| layer.id);
            }
        }
    }
    pub fn normalized_preset(self) -> Self {
        let mut settings = self.preset_settings();
        settings.indicator_instances = settings
            .indicator_instances
            .into_iter()
            .map(IndicatorInstance::normalized)
            .collect();
        settings
    }

    pub fn preset_settings(mut self) -> Self {
        self.tpo_profile_edits = TpoBoundaryEdits::default();
        for panel in &mut self.panels {
            panel
                .layers
                .retain(|layer| !matches!(layer.source, LayerSource::Comparison(_)));
            if panel
                .base_layer
                .is_some_and(|id| !panel.layers.iter().any(|layer| layer.id == id))
            {
                panel.base_layer = panel.layers.first().map(|layer| layer.id);
            }
        }
        self
    }

    pub fn indicator_instance_store(&self) -> IndicatorInstanceStore {
        if self.panels.is_empty() && self.indicator_instances.is_empty() {
            let kind = IndicatorId::parse("core.volume").expect("static ID is valid");
            IndicatorInstanceStore::from_instances(vec![IndicatorInstance::new(
                IndicatorInstanceId::default_for(&kind),
                kind,
            )])
        } else {
            IndicatorInstanceStore::from_instances(self.indicator_instances.clone())
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChartPreset {
    pub id: uuid::Uuid,
    pub name: String,
    pub settings: SettingsSnapshot,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PanelConfig {
    pub id: composition::PanelId,
    pub presentation: composition::PanelPresentation,
    #[serde(default)]
    pub named_pane: Option<u32>,
    pub title: Option<String>,
    pub value_precision: Option<ValuePrecision>,
    pub value_label_policy: ValueLabelPolicy,
    pub base_layer: Option<u32>,
    pub preferred_scale: PanelScaleMode,
    pub comparison_policy: ComparisonPolicy,
    pub layers: Vec<LayerConfig>,
}

impl Default for PanelConfig {
    fn default() -> Self {
        Self {
            id: composition::PanelId::Main,
            presentation: composition::PanelPresentation::Plot,
            named_pane: None,
            title: None,
            value_precision: None,
            value_label_policy: ValueLabelPolicy::default(),
            base_layer: None,
            preferred_scale: PanelScaleMode::Absolute,
            comparison_policy: ComparisonPolicy::default(),
            layers: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LayerConfig {
    pub id: u32,
    pub name: String,
    pub source: LayerSource,
    pub data_kind: LayerDataKind,
    #[serde(default)]
    pub purpose: LayerPurpose,
    pub mark: Option<MarkKind>,
    pub mark_override: Option<MarkKind>,
    pub axis: AxisBinding,
    pub visible: bool,
    pub style: LayerStyle,
}

impl Default for LayerConfig {
    fn default() -> Self {
        Self {
            id: 0,
            name: String::new(),
            source: LayerSource::Primary,
            data_kind: LayerDataKind::Scalar,
            purpose: LayerPurpose::Plot,
            mark: None,
            mark_override: None,
            axis: AxisBinding::Primary,
            visible: true,
            style: LayerStyle::default(),
        }
    }
}

pub use composition::{
    AxisBinding, BarMode, HistogramMode, LayerDataKind, LayerPurpose, LayerStyle, MarkKind,
    PanelPresentation, PanelScaleMode, PanelValueId, PanelValueLabelMode, PanelValueLabelPolicy,
};
pub type ComparisonPolicy = composition::PanelComparisonPolicy;
pub type ValueLabelPolicy = composition::PanelValueLabelPolicy;

#[cfg(test)]
mod settings_transfer_tests {
    use super::*;

    #[test]
    fn selective_copy_preserves_target_mode_history_and_other_settings() {
        let mut source = SettingsSnapshot::default();
        source.options.candlestick.opacity_percent = 65;
        source.options.footprint.visible = true;
        source.options.readability.time.percent = 135;
        let mut target = SettingsSnapshot::default();
        target.options.candlestick.trade_bar_start_utc = Some(42_000);
        target.options.oi_zones = true;
        target.copy_sections_from(&source, &[CopySection::Candles, CopySection::Readability]);
        assert_eq!(target.options.candlestick.opacity_percent, 65);
        assert_eq!(target.options.candlestick.trade_bar_start_utc, Some(42_000));
        assert_eq!(target.options.readability.time.percent, 135);
        assert_eq!(target.options.readability.price, TextReadability::default());
        assert!(target.options.oi_zones);
        target.copy_sections_from(&source, &[CopySection::Footprint]);
        assert!(!target.options.footprint.visible);
    }

    #[test]
    fn old_settings_keep_normal_size_and_contrast() {
        let options: ChartOptions = serde_json::from_str(r#"{"oi_zones":true}"#).unwrap();
        assert_eq!(options.readability, ChartReadability::default());
        let mut saved = options;
        saved.readability.price = TextReadability {
            percent: 140,
            high_contrast: true,
        };
        let restored: ChartOptions =
            serde_json::from_str(&serde_json::to_string(&saved).unwrap()).unwrap();
        assert_eq!(restored, saved);
        assert_eq!(restored.readability.footprint.scale(), 1.0);
    }

    #[test]
    fn indicator_copy_preserves_target_comparison_and_panel() {
        let mut config = composition::ChartComposition::prototype_kline();
        let kind = IndicatorId::parse("core.volume").unwrap();
        let instance = IndicatorInstanceId::default_for(&kind);
        let _ = config.add_indicator(instance, kind.clone());
        let source = SettingsSnapshot {
            panels: config.panels.iter().map(panel_config_from_spec).collect(),
            indicator_instances: vec![IndicatorInstance::new(instance, kind)],
            ..Default::default()
        };
        let mut target = SettingsSnapshot::default();
        let mut panel = source
            .panels
            .iter()
            .find(|p| p.id.is_main())
            .unwrap()
            .clone();
        let comparison =
            exchange::Ticker::new("BTCUSDT", exchange::adapter::Exchange::BinanceLinear);
        panel.layers.push(LayerConfig {
            id: 1000,
            source: LayerSource::Comparison(comparison),
            ..Default::default()
        });
        target.panels.push(panel);
        target.copy_sections_from(&source, &[CopySection::Indicators]);
        assert_eq!(target.indicator_instances, source.indicator_instances);
        assert!(
            target.panels[0]
                .layers
                .iter()
                .any(|l| l.id == 1000 && l.source == LayerSource::Comparison(comparison))
        );
        let layer_ids: std::collections::BTreeSet<_> = target
            .panels
            .iter()
            .flat_map(|p| &p.layers)
            .map(|l| l.id)
            .collect();
        assert_eq!(
            layer_ids.len(),
            target.panels.iter().map(|p| p.layers.len()).sum::<usize>()
        );
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum LayerSource {
    #[default]
    Primary,
    Comparison(exchange::Ticker),
    IndicatorOutput(indicators::IndicatorOutputRef),
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum ValuePrecision {
    BaseTickerMinTick,
    BaseTickerMinQty,
    FixedPower10(i8),
    FixedStep(f64),
}

pub use drawing::{
    DrawingAnchor, DrawingColor, DrawingEntity, DrawingObject, DrawingSettings, DrawingStyle,
    DrawingStyleDefaults, DrawingTool,
};
pub type DrawingConfig = DrawingEntity;
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SeriesConfig {
    pub ticker: exchange::Ticker,
    #[serde(default)]
    pub color: Option<iced_core::Color>,
    #[serde(default)]
    pub accent: Option<ThemeAccent>,
    #[serde(default)]
    pub shade: ThemeColorShade,
    #[serde(default = "default_series_line_width")]
    pub line_width: u8,
    #[serde(default)]
    pub stroke_style: LineStrokeStyle,
}

fn default_series_line_width() -> u8 {
    MIN_LINE_WIDTH
}

pub fn panel_config_from_spec(panel: &PanelSpec) -> PanelConfig {
    PanelConfig {
        id: panel.id,
        presentation: panel.presentation,
        named_pane: panel.named_pane,
        title: panel.title.clone(),
        value_precision: panel.value_precision.map(value_precision_from_domain),
        value_label_policy: panel.value_label_policy,
        base_layer: panel.base_layer.map(|layer_id| layer_id.0),
        preferred_scale: panel.preferred_scale,
        comparison_policy: panel.comparison_policy,
        layers: panel.layers.iter().map(layer_config_from_spec).collect(),
    }
}

fn layer_config_from_spec(layer: &LayerSpec) -> LayerConfig {
    LayerConfig {
        id: layer.id.0,
        name: layer.name.clone(),
        source: layer_source_from_domain(&layer.source),
        data_kind: layer.data_kind,
        purpose: layer.purpose,
        mark: Some(layer.mark),
        mark_override: layer.mark_override,
        axis: layer.axis,
        visible: layer.visible,
        style: layer.style.clone(),
    }
}

pub fn panel_spec_from_config(panel: &PanelConfig) -> PanelSpec {
    PanelSpec {
        id: panel.id,
        presentation: panel.presentation,
        named_pane: panel.named_pane,
        title: panel.title.clone(),
        value_precision: panel.value_precision.map(value_precision_into_domain),
        value_label_policy: panel.value_label_policy,
        base_layer: panel.base_layer.map(composition::LayerId),
        preferred_scale: panel.preferred_scale,
        comparison_policy: panel.comparison_policy,
        layers: panel.layers.iter().map(layer_spec_from_config).collect(),
    }
}

fn layer_spec_from_config(layer: &LayerConfig) -> LayerSpec {
    let source = layer_source_into_domain(layer.source.clone());
    LayerSpec {
        id: composition::LayerId(layer.id),
        name: layer.name.clone(),
        source: source.clone(),
        data_kind: layer.data_kind,
        purpose: layer.purpose,
        mark: layer
            .mark
            .unwrap_or_else(|| composition::default_mark_for_data_kind(layer.data_kind)),
        mark_override: layer.mark_override,
        axis: layer.axis,
        visible: layer.visible,
        style: layer.style.clone(),
    }
}

fn layer_source_from_domain(source: &DomainLayerSource) -> LayerSource {
    match source {
        DomainLayerSource::RawKline {
            source: composition::DataSourceId::Comparison(ticker),
        } => LayerSource::Comparison(*ticker),
        DomainLayerSource::RawKline { .. } => LayerSource::Primary,
        DomainLayerSource::IndicatorOutput { output, .. } => {
            LayerSource::IndicatorOutput(output.clone())
        }
    }
}

fn layer_source_into_domain(source: LayerSource) -> DomainLayerSource {
    match source {
        LayerSource::Primary => DomainLayerSource::RawKline {
            source: composition::DataSourceId::Primary,
        },
        LayerSource::Comparison(ticker) => DomainLayerSource::RawKline {
            source: composition::DataSourceId::Comparison(ticker),
        },
        LayerSource::IndicatorOutput(output) => DomainLayerSource::IndicatorOutput {
            source: composition::DataSourceId::Primary,
            output,
        },
    }
}

fn value_precision_from_domain(precision: DomainPanelValuePrecision) -> ValuePrecision {
    match precision {
        DomainPanelValuePrecision::BaseTickerMinTick => ValuePrecision::BaseTickerMinTick,
        DomainPanelValuePrecision::BaseTickerMinQty => ValuePrecision::BaseTickerMinQty,
        DomainPanelValuePrecision::FixedPower10(step) => ValuePrecision::FixedPower10(step.power),
        DomainPanelValuePrecision::FixedStep(step) => ValuePrecision::FixedStep(step),
    }
}

fn value_precision_into_domain(precision: ValuePrecision) -> DomainPanelValuePrecision {
    match precision {
        ValuePrecision::BaseTickerMinTick => DomainPanelValuePrecision::BaseTickerMinTick,
        ValuePrecision::BaseTickerMinQty => DomainPanelValuePrecision::BaseTickerMinQty,
        ValuePrecision::FixedPower10(power) => {
            DomainPanelValuePrecision::FixedPower10(exchange::unit::Power10::new(power))
        }
        ValuePrecision::FixedStep(step) => DomainPanelValuePrecision::FixedStep(step),
    }
}

#[cfg(test)]
mod style_override_migration_tests {
    use super::*;
    use crate::config::theme::{ThemeColorRole, ThemeColorShade};

    fn slots() -> Vec<indicators::IndicatorColorSpec> {
        vec![
            indicators::IndicatorColorSpec::new(
                "up",
                "Up",
                ThemeColorRole::Success,
                ThemeColorShade::Base,
            ),
            indicators::IndicatorColorSpec::new(
                "down",
                "Down",
                ThemeColorRole::Danger,
                ThemeColorShade::Base,
            ),
        ]
    }

    #[test]
    fn saves_without_an_opacity_load_at_full_strength() {
        let old: IndicatorStyleOverrides =
            serde_json::from_str(r#"{"fill_visible":true}"#).unwrap();
        assert_eq!(old.opacity, 100);
        let mut style = drawing::DrawingStyle::default();
        style.opacity = 30;
        let mut json = serde_json::to_value(style).unwrap();
        json.as_object_mut().unwrap().remove("opacity");
        let old: drawing::DrawingStyle = serde_json::from_value(json).unwrap();
        assert_eq!(old.opacity, 100);
    }

    #[test]
    fn style_reset_brings_the_opacity_back() {
        let mut style = IndicatorStyleOverrides::default();
        assert!(style.set_opacity(30));
        assert!(!style.set_opacity(30));
        assert!(style.clear());
        assert_eq!(style.opacity, 100);
    }

    #[test]
    fn old_save_loses_the_bug_accent_but_keeps_other_colours() {
        // saved before the fix: "up" got a generated accent, "down" a user's choice
        let old: IndicatorStyleOverrides = serde_json::from_str(
            r#"{"fill_visible":true,"colors":{"up":{"role":"Success","shade":"Base","accent":"Four"},"down":{"role":"Danger","shade":"Strong","accent":"Two"}}}"#,
        )
        .unwrap();
        assert_eq!(old.version, 0);
        let migrated = old.normalized_for_slots(&slots());
        assert_eq!(migrated.color("up"), None);
        assert!(migrated.color("down").is_some());
        assert_eq!(migrated.version, STYLE_OVERRIDES_VERSION);
        // after the migration a user's own pick on "up" stays
        let mut picked = migrated.clone();
        picked.set_color(
            "up",
            ThemeColor::with_accent(
                ThemeColorRole::Success,
                Some(ThemeAccent::Four),
                ThemeColorShade::Base,
            ),
        );
        let reloaded: IndicatorStyleOverrides =
            serde_json::from_str(&serde_json::to_string(&picked).unwrap()).unwrap();
        assert!(
            reloaded
                .normalized_for_slots(&slots())
                .color("up")
                .is_some()
        );
    }
}

#[cfg(test)]
mod footprint_mode_tests {
    use super::*;

    #[test]
    fn modes_switch_and_custom_comes_back() {
        let mut mine = FootprintConfig::default();
        mine.reads.abs_ratio_pct = 450;
        mine.cluster_kind = ClusterKind::Table;
        let clean = mine.with_mode(FootprintMode::Clean);
        assert_eq!(clean.mode, FootprintMode::Clean);
        assert_eq!(clean.cluster_kind, ClusterKind::BidAsk);
        assert!(!clean.reads.absorption);
        // thresholds stay the user's
        assert_eq!(clean.reads.abs_ratio_pct, 450);
        let inst = clean.with_mode(FootprintMode::Institutional);
        assert!(inst.reads.absorption && inst.reads.dynamic_levels && inst.poc.show_npoc);
        assert!(FootprintMode::Institutional.matches(&inst));
        let back = inst.with_mode(FootprintMode::Custom);
        assert_eq!(back.cluster_kind, ClusterKind::Table);
        // a hand change in a built-in mode makes it Custom
        let mut pro = back.with_mode(FootprintMode::Pro);
        pro.reads.stop_runs = true;
        let settled = pro.settle_mode();
        assert_eq!(settled.mode, FootprintMode::Custom);
        assert!(settled.reads.stop_runs);
    }
}
