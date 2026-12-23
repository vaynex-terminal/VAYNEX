use super::YUnit;
use super::composition::PanelId;
use crate::config::theme::{ThemeAccent, ThemeColorShade};
use exchange::UnixMs;
use serde::{Deserialize, Serialize};

pub const MIN_DRAWING_STROKE_WIDTH: f32 = 0.5;
pub const MAX_DRAWING_STROKE_WIDTH: f32 = 4.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DrawingId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum DrawingTool {
    #[default]
    Cursor,
    Trendline,
    HorizontalLine,
    VerticalLine,
    Box,
    Measure,
    FibRetracement,
    LongPosition,
    ShortPosition,
    Ray,
    ExtendedLine,
    Arrow,
    ParallelChannel,
    FibExtension,
    Pitchfork,
    Text,
    Path,
    XabcdPattern,
    AbcdPattern,
    HeadAndShoulders,
    ElliottImpulse,
    ElliottCorrection,
    ElliottTriangle,
    WyckoffAccumulation,
    WyckoffDistribution,
    FixedRangeVolumeProfile,
    FixedRangeTpo,
    HorizontalRay,
    InfoLine,
    TrendAngle,
    Crossline,
    RegressionTrend,
    FlatTopBottom,
    DisjointChannel,
    SchiffPitchfork,
    ModifiedSchiffPitchfork,
    FibChannel,
    FibTimeZone,
    FibSpeedFan,
    TrendFibTime,
    FibCircles,
    FibSpeedArcs,
    Pitchfan,
    GannBox,
    GannSquare,
    GannFan,
    CypherPattern,
    TrianglePattern,
    ThreeDrives,
    ElliottDoubleCombo,
    ElliottTripleCombo,
    CyclicLines,
    TimeCycles,
    SineLine,
    FibSpiral,
    FibWedge,
    GannSquareFixed,
    InsidePitchfork,
    Ellipse,
    TriangleShape,
    Arc,
    Brush,
    Highlighter,
    Callout,
    PriceLabel,
    ArrowUp,
    ArrowDown,
}

/// Groups of the drawing sidebar (TradingView keeps related tools under one button).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolGroup {
    Cursor,
    Lines,
    Channels,
    Fib,
    Gann,
    Shapes,
    Patterns,
    Elliott,
    Cycles,
    Wyckoff,
    Profiles,
    Positions,
    Measure,
}

impl ToolGroup {
    pub const ALL: [Self; 13] = [
        Self::Cursor,
        Self::Lines,
        Self::Channels,
        Self::Fib,
        Self::Gann,
        Self::Shapes,
        Self::Patterns,
        Self::Elliott,
        Self::Cycles,
        Self::Wyckoff,
        Self::Profiles,
        Self::Positions,
        Self::Measure,
    ];

    pub const fn tools(self) -> &'static [DrawingTool] {
        use DrawingTool as T;
        match self {
            Self::Cursor => &[T::Cursor],
            Self::Lines => &[
                T::Trendline,
                T::Ray,
                T::InfoLine,
                T::ExtendedLine,
                T::TrendAngle,
                T::HorizontalLine,
                T::HorizontalRay,
                T::VerticalLine,
                T::Crossline,
                T::Arrow,
            ],
            Self::Channels => &[
                T::ParallelChannel,
                T::RegressionTrend,
                T::FlatTopBottom,
                T::DisjointChannel,
                T::Pitchfork,
                T::SchiffPitchfork,
                T::ModifiedSchiffPitchfork,
                T::InsidePitchfork,
            ],
            Self::Fib => &[
                T::FibRetracement,
                T::FibExtension,
                T::FibChannel,
                T::FibTimeZone,
                T::FibSpeedFan,
                T::TrendFibTime,
                T::FibCircles,
                T::FibSpeedArcs,
                T::FibSpiral,
                T::FibWedge,
                T::Pitchfan,
            ],
            Self::Gann => &[T::GannBox, T::GannSquareFixed, T::GannSquare, T::GannFan],
            Self::Shapes => &[
                T::Box,
                T::Ellipse,
                T::TriangleShape,
                T::Arc,
                T::Path,
                T::Brush,
                T::Highlighter,
                T::Text,
                T::Callout,
                T::PriceLabel,
                T::ArrowUp,
                T::ArrowDown,
            ],
            Self::Patterns => &[
                T::XabcdPattern,
                T::CypherPattern,
                T::AbcdPattern,
                T::HeadAndShoulders,
                T::TrianglePattern,
                T::ThreeDrives,
            ],
            Self::Elliott => &[
                T::ElliottImpulse,
                T::ElliottCorrection,
                T::ElliottTriangle,
                T::ElliottDoubleCombo,
                T::ElliottTripleCombo,
            ],
            Self::Cycles => &[T::CyclicLines, T::TimeCycles, T::SineLine],
            Self::Wyckoff => &[T::WyckoffAccumulation, T::WyckoffDistribution],
            Self::Profiles => &[T::FixedRangeVolumeProfile, T::FixedRangeTpo],
            Self::Positions => &[T::LongPosition, T::ShortPosition],
            Self::Measure => &[T::Measure],
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Cursor => "Cursor",
            Self::Lines => "Lines",
            Self::Channels => "Channels & Pitchforks",
            Self::Fib => "Fibonacci",
            Self::Gann => "Gann",
            Self::Cycles => "Cycles",
            Self::Shapes => "Shapes & Text",
            Self::Patterns => "Patterns",
            Self::Elliott => "Elliott waves",
            Self::Wyckoff => "Wyckoff",
            Self::Profiles => "Volume profile & TPO (fixed range)",
            Self::Positions => "Positions",
            Self::Measure => "Measure",
        }
    }

    pub fn of(tool: DrawingTool) -> Self {
        Self::ALL
            .into_iter()
            .find(|group| group.tools().contains(&tool))
            .unwrap_or(Self::Cursor)
    }
}

/// Multi-point drawings: every click adds a point (TradingView's channel, pitchfork, pattern
/// and wave tools). Variable-length kinds finish with a right click, Esc or a double click.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PointsKind {
    Arrow,
    ParallelChannel,
    FibExtension,
    Pitchfork,
    Text,
    Path,
    Xabcd,
    Abcd,
    HeadAndShoulders,
    ElliottImpulse,
    ElliottCorrection,
    ElliottTriangle,
    WyckoffAccumulation,
    WyckoffDistribution,
    /// Fixed range volume profile: the bars between the two clicks.
    VolumeProfile,
    /// Fixed range market profile (TPO letters, 30-minute periods).
    Tpo,
    InfoLine,
    TrendAngle,
    Crossline,
    RegressionTrend,
    FlatTopBottom,
    DisjointChannel,
    SchiffPitchfork,
    ModifiedSchiffPitchfork,
    FibChannel,
    FibTimeZone,
    FibSpeedFan,
    TrendFibTime,
    FibCircles,
    FibSpeedArcs,
    Pitchfan,
    GannBox,
    GannSquare,
    GannFan,
    Cypher,
    TrianglePattern,
    ThreeDrives,
    ElliottDoubleCombo,
    ElliottTripleCombo,
    CyclicLines,
    TimeCycles,
    SineLine,
    FibSpiral,
    FibWedge,
    GannSquareFixed,
    InsidePitchfork,
    Ellipse,
    TriangleShape,
    Arc,
    Brush,
    Highlighter,
    Callout,
    PriceLabel,
    ArrowUp,
    ArrowDown,
}

impl PointsKind {
    /// Wyckoff accumulation events in schematic order (Pruden / Wyckoff schematic #1).
    pub const WYCKOFF_ACCUMULATION: [&'static str; 9] =
        ["PS", "SC", "AR", "ST", "Spring", "Test", "SOS", "LPS", "BU"];
    /// Wyckoff distribution events in schematic order.
    pub const WYCKOFF_DISTRIBUTION: [&'static str; 9] =
        ["PSY", "BC", "AR", "ST", "UT", "UTAD", "LPSY", "SOW", "LPSY"];

    /// The point count that completes the drawing; None = finished by the user.
    pub const fn required(self) -> Option<usize> {
        match self {
            Self::Text => Some(1),
            Self::Arrow | Self::VolumeProfile | Self::Tpo => Some(2),
            Self::ParallelChannel | Self::FibExtension | Self::Pitchfork => Some(3),
            Self::Abcd | Self::ElliottCorrection => Some(4),
            Self::Xabcd => Some(5),
            Self::ElliottImpulse | Self::ElliottTriangle => Some(6),
            Self::HeadAndShoulders => Some(7),
            Self::Crossline => Some(1),
            Self::InfoLine
            | Self::TrendAngle
            | Self::RegressionTrend
            | Self::FibTimeZone
            | Self::FibSpeedFan
            | Self::FibCircles
            | Self::FibSpeedArcs
            | Self::GannBox
            | Self::GannSquare
            | Self::GannFan
            | Self::CyclicLines
            | Self::TimeCycles
            | Self::SineLine => Some(2),
            Self::FlatTopBottom
            | Self::SchiffPitchfork
            | Self::ModifiedSchiffPitchfork
            | Self::FibChannel
            | Self::TrendFibTime
            | Self::Pitchfan => Some(3),
            Self::DisjointChannel | Self::TrianglePattern | Self::ElliottDoubleCombo => Some(4),
            Self::Cypher => Some(5),
            Self::ElliottTripleCombo => Some(6),
            Self::ThreeDrives => Some(7),
            Self::FibSpiral | Self::GannSquareFixed => Some(2),
            Self::FibWedge | Self::InsidePitchfork => Some(3),
            Self::PriceLabel | Self::ArrowUp | Self::ArrowDown => Some(1),
            Self::Ellipse | Self::Callout => Some(2),
            Self::TriangleShape | Self::Arc => Some(3),
            Self::Path
            | Self::Brush
            | Self::Highlighter
            | Self::WyckoffAccumulation
            | Self::WyckoffDistribution => None,
        }
    }

    pub const fn max_points(self) -> usize {
        match self.required() {
            Some(n) => n,
            None => match self {
                Self::Path => 24,
                Self::Brush | Self::Highlighter => FREEHAND_POINTS,
                _ => 9,
            },
        }
    }

    pub const fn min_points(self) -> usize {
        match self.required() {
            Some(n) => n,
            // a click that only shook a little is no stroke yet
            None if self.is_freehand() => 5,
            None => 2,
        }
    }

    /// Drawn with the mouse held (or between two clicks): every move adds a point.
    pub const fn is_freehand(self) -> bool {
        matches!(self, Self::Brush | Self::Highlighter)
    }

    /// Carries a text the trader writes.
    pub const fn has_text(self) -> bool {
        matches!(
            self,
            Self::Text | Self::Callout | Self::ArrowUp | Self::ArrowDown
        )
    }

    /// The text a new one starts with.
    fn first_text(self) -> String {
        match self {
            Self::Text | Self::Callout => "Text".to_owned(),
            _ => String::new(),
        }
    }

    /// A closed shape whose inside is tinted in the line's colour.
    pub const fn is_filled_shape(self) -> bool {
        matches!(self, Self::Ellipse | Self::TriangleShape)
    }

    /// Labels written at the points.
    pub fn labels(self) -> &'static [&'static str] {
        match self {
            Self::Xabcd => &["X", "A", "B", "C", "D"],
            Self::Abcd => &["A", "B", "C", "D"],
            Self::HeadAndShoulders => &["", "Left Shoulder", "", "Head", "", "Right Shoulder", ""],
            Self::ElliottImpulse => &["(0)", "(1)", "(2)", "(3)", "(4)", "(5)"],
            Self::ElliottCorrection => &["(0)", "(A)", "(B)", "(C)"],
            Self::ElliottTriangle => &["(0)", "(A)", "(B)", "(C)", "(D)", "(E)"],
            Self::WyckoffAccumulation => &Self::WYCKOFF_ACCUMULATION,
            Self::WyckoffDistribution => &Self::WYCKOFF_DISTRIBUTION,
            Self::Cypher => &["X", "A", "B", "C", "D"],
            Self::TrianglePattern => &["A", "B", "C", "D"],
            Self::ThreeDrives => &["", "Drive 1", "", "Drive 2", "", "Drive 3", ""],
            Self::ElliottDoubleCombo => &["(0)", "(W)", "(X)", "(Y)"],
            Self::ElliottTripleCombo => &["(0)", "(W)", "(X)", "(Y)", "(X)", "(Z)"],
            Self::Arrow
            | Self::ParallelChannel
            | Self::FibExtension
            | Self::Pitchfork
            | Self::Text
            | Self::Path
            | Self::VolumeProfile
            | Self::Tpo
            | Self::FibSpiral
            | Self::FibWedge
            | Self::GannSquareFixed
            | Self::InsidePitchfork
            | Self::InfoLine
            | Self::TrendAngle
            | Self::Crossline
            | Self::RegressionTrend
            | Self::FlatTopBottom
            | Self::DisjointChannel
            | Self::SchiffPitchfork
            | Self::ModifiedSchiffPitchfork
            | Self::FibChannel
            | Self::FibTimeZone
            | Self::FibSpeedFan
            | Self::TrendFibTime
            | Self::FibCircles
            | Self::FibSpeedArcs
            | Self::Pitchfan
            | Self::GannBox
            | Self::GannSquare
            | Self::GannFan
            | Self::CyclicLines
            | Self::TimeCycles
            | Self::SineLine
            | Self::Ellipse
            | Self::TriangleShape
            | Self::Arc
            | Self::Brush
            | Self::Highlighter
            | Self::Callout
            | Self::PriceLabel
            | Self::ArrowUp
            | Self::ArrowDown => &[],
        }
    }

    pub const fn tool(self) -> DrawingTool {
        match self {
            Self::Arrow => DrawingTool::Arrow,
            Self::ParallelChannel => DrawingTool::ParallelChannel,
            Self::FibExtension => DrawingTool::FibExtension,
            Self::Pitchfork => DrawingTool::Pitchfork,
            Self::Text => DrawingTool::Text,
            Self::Path => DrawingTool::Path,
            Self::Xabcd => DrawingTool::XabcdPattern,
            Self::Abcd => DrawingTool::AbcdPattern,
            Self::HeadAndShoulders => DrawingTool::HeadAndShoulders,
            Self::ElliottImpulse => DrawingTool::ElliottImpulse,
            Self::ElliottCorrection => DrawingTool::ElliottCorrection,
            Self::ElliottTriangle => DrawingTool::ElliottTriangle,
            Self::WyckoffAccumulation => DrawingTool::WyckoffAccumulation,
            Self::WyckoffDistribution => DrawingTool::WyckoffDistribution,
            Self::VolumeProfile => DrawingTool::FixedRangeVolumeProfile,
            Self::Tpo => DrawingTool::FixedRangeTpo,
            Self::FibSpiral => DrawingTool::FibSpiral,
            Self::FibWedge => DrawingTool::FibWedge,
            Self::GannSquareFixed => DrawingTool::GannSquareFixed,
            Self::InsidePitchfork => DrawingTool::InsidePitchfork,
            Self::Ellipse => DrawingTool::Ellipse,
            Self::TriangleShape => DrawingTool::TriangleShape,
            Self::Arc => DrawingTool::Arc,
            Self::Brush => DrawingTool::Brush,
            Self::Highlighter => DrawingTool::Highlighter,
            Self::Callout => DrawingTool::Callout,
            Self::PriceLabel => DrawingTool::PriceLabel,
            Self::ArrowUp => DrawingTool::ArrowUp,
            Self::ArrowDown => DrawingTool::ArrowDown,
            Self::InfoLine => DrawingTool::InfoLine,
            Self::TrendAngle => DrawingTool::TrendAngle,
            Self::Crossline => DrawingTool::Crossline,
            Self::RegressionTrend => DrawingTool::RegressionTrend,
            Self::FlatTopBottom => DrawingTool::FlatTopBottom,
            Self::DisjointChannel => DrawingTool::DisjointChannel,
            Self::SchiffPitchfork => DrawingTool::SchiffPitchfork,
            Self::ModifiedSchiffPitchfork => DrawingTool::ModifiedSchiffPitchfork,
            Self::FibChannel => DrawingTool::FibChannel,
            Self::FibTimeZone => DrawingTool::FibTimeZone,
            Self::FibSpeedFan => DrawingTool::FibSpeedFan,
            Self::TrendFibTime => DrawingTool::TrendFibTime,
            Self::FibCircles => DrawingTool::FibCircles,
            Self::FibSpeedArcs => DrawingTool::FibSpeedArcs,
            Self::Pitchfan => DrawingTool::Pitchfan,
            Self::GannBox => DrawingTool::GannBox,
            Self::GannSquare => DrawingTool::GannSquare,
            Self::GannFan => DrawingTool::GannFan,
            Self::Cypher => DrawingTool::CypherPattern,
            Self::TrianglePattern => DrawingTool::TrianglePattern,
            Self::ThreeDrives => DrawingTool::ThreeDrives,
            Self::ElliottDoubleCombo => DrawingTool::ElliottDoubleCombo,
            Self::ElliottTripleCombo => DrawingTool::ElliottTripleCombo,
            Self::CyclicLines => DrawingTool::CyclicLines,
            Self::TimeCycles => DrawingTool::TimeCycles,
            Self::SineLine => DrawingTool::SineLine,
        }
    }

    pub const fn title(self) -> &'static str {
        self.tool().label()
    }
}

/// The most points a brush stroke keeps.
pub const FREEHAND_POINTS: usize = 400;

/// Line pattern of a drawing's strokes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum LineStyle {
    #[default]
    Solid,
    Dashed,
    Dotted,
}

impl LineStyle {
    pub const ALL: [Self; 3] = [Self::Solid, Self::Dashed, Self::Dotted];

    pub fn dash(self) -> &'static [f32] {
        match self {
            Self::Solid => &[],
            Self::Dashed => &[6.0, 4.0],
            Self::Dotted => &[1.5, 3.0],
        }
    }
}

impl std::fmt::Display for LineStyle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Solid => "Solid",
            Self::Dashed => "Dashed",
            Self::Dotted => "Dotted",
        })
    }
}

/// One level of a fib tool.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct FibLevel {
    pub value: f64,
    pub on: bool,
}

pub const FIB_LEVEL_SLOTS: usize = 12;

/// Fib retracement / extension settings (TradingView's fib dialog): which levels, where the
/// labels sit (left like TradingView, right like MT5), what they show.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FibOptions {
    pub levels: [FibLevel; FIB_LEVEL_SLOTS],
    pub labels_right: bool,
    pub show_prices: bool,
    pub show_values: bool,
    /// Values as percentages (61.8%) instead of ratios (0.618).
    pub percent: bool,
    pub reverse: bool,
    pub background: bool,
}

impl FibOptions {
    const fn level(value: f64, on: bool) -> FibLevel {
        FibLevel { value, on }
    }

    pub const fn retracement() -> Self {
        Self {
            levels: [
                Self::level(0.0, true),
                Self::level(0.236, true),
                Self::level(0.382, true),
                Self::level(0.5, true),
                Self::level(0.618, true),
                Self::level(0.705, true),
                Self::level(0.786, true),
                Self::level(1.0, true),
                Self::level(1.272, false),
                Self::level(1.414, false),
                Self::level(1.618, true),
                Self::level(2.618, false),
            ],
            labels_right: true,
            show_prices: true,
            show_values: true,
            percent: false,
            reverse: false,
            background: true,
        }
    }

    pub const fn extension() -> Self {
        Self {
            levels: [
                Self::level(0.0, true),
                Self::level(0.382, false),
                Self::level(0.5, false),
                Self::level(0.618, true),
                Self::level(0.786, false),
                Self::level(1.0, true),
                Self::level(1.272, true),
                Self::level(1.414, false),
                Self::level(1.618, true),
                Self::level(2.0, false),
                Self::level(2.618, true),
                Self::level(3.618, false),
            ],
            ..Self::retracement()
        }
    }

    /// The enabled levels.
    pub fn active(&self) -> impl Iterator<Item = f64> + '_ {
        self.levels
            .iter()
            .filter(|l| l.on && l.value.is_finite())
            .map(|l| l.value)
    }

    pub fn label(&self, level: f64, price: Option<String>) -> String {
        let value = if self.percent {
            format!("{}%", trim_number(level * 100.0))
        } else {
            trim_number(level)
        };
        match (self.show_values, price) {
            (true, Some(price)) => format!("{value} ({price})"),
            (true, None) => value,
            (false, Some(price)) => price,
            (false, None) => String::new(),
        }
    }
}

impl Default for FibOptions {
    fn default() -> Self {
        Self::retracement()
    }
}

/// 0.618 -> "0.618", 1.0 -> "1", 61.8 -> "61.8"
pub fn trim_number(v: f64) -> String {
    let s = format!("{v:.3}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s.is_empty() || s == "-0" {
        "0".to_owned()
    } else {
        s.to_owned()
    }
}

/// Which line of a position drawing a handle drag moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PositionLine {
    Target,
    Stop,
}

/// Two-point level tools: fib retracement and TradingView-style long / short position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LevelsKind {
    Fib,
    Long,
    Short,
}

impl LevelsKind {
    /// Take-profit of a position in y units: the stored one, or entry +- reward-to-risk x risk.
    pub fn position_target(self, entry: YUnit, stop: YUnit, target: Option<YUnit>) -> YUnit {
        target.unwrap_or_else(|| {
            let risk = entry.0 - stop.0;
            YUnit(entry.0 + (risk as f64 * Self::DEFAULT_REWARD_RISK) as i64)
        })
    }

    pub fn tool(self) -> DrawingTool {
        match self {
            Self::Fib => DrawingTool::FibRetracement,
            Self::Long => DrawingTool::LongPosition,
            Self::Short => DrawingTool::ShortPosition,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Fib => "Fib Retracement",
            Self::Long => "Long Position",
            Self::Short => "Short Position",
        }
    }

    /// Fibonacci levels drawn by the fib tool (0 = end point, 1 = start point).
    pub const FIB_LEVELS: [f64; 9] = [0.0, 0.236, 0.382, 0.5, 0.618, 0.705, 0.786, 1.0, 1.618];

    /// Reward-to-risk of a new position drawing: target = entry + 2 x the dragged stop distance.
    pub const DEFAULT_REWARD_RISK: f64 = 2.0;
}

impl DrawingTool {
    pub fn levels_kind(self) -> Option<LevelsKind> {
        match self {
            Self::FibRetracement => Some(LevelsKind::Fib),
            Self::LongPosition => Some(LevelsKind::Long),
            Self::ShortPosition => Some(LevelsKind::Short),
            _ => None,
        }
    }

    pub fn points_kind(self) -> Option<PointsKind> {
        Some(match self {
            Self::Arrow => PointsKind::Arrow,
            Self::ParallelChannel => PointsKind::ParallelChannel,
            Self::FibExtension => PointsKind::FibExtension,
            Self::Pitchfork => PointsKind::Pitchfork,
            Self::Text => PointsKind::Text,
            Self::Path => PointsKind::Path,
            Self::XabcdPattern => PointsKind::Xabcd,
            Self::AbcdPattern => PointsKind::Abcd,
            Self::HeadAndShoulders => PointsKind::HeadAndShoulders,
            Self::ElliottImpulse => PointsKind::ElliottImpulse,
            Self::ElliottCorrection => PointsKind::ElliottCorrection,
            Self::ElliottTriangle => PointsKind::ElliottTriangle,
            Self::WyckoffAccumulation => PointsKind::WyckoffAccumulation,
            Self::WyckoffDistribution => PointsKind::WyckoffDistribution,
            Self::FixedRangeVolumeProfile => PointsKind::VolumeProfile,
            Self::FixedRangeTpo => PointsKind::Tpo,
            Self::FibSpiral => PointsKind::FibSpiral,
            Self::FibWedge => PointsKind::FibWedge,
            Self::GannSquareFixed => PointsKind::GannSquareFixed,
            Self::InsidePitchfork => PointsKind::InsidePitchfork,
            Self::Ellipse => PointsKind::Ellipse,
            Self::TriangleShape => PointsKind::TriangleShape,
            Self::Arc => PointsKind::Arc,
            Self::Brush => PointsKind::Brush,
            Self::Highlighter => PointsKind::Highlighter,
            Self::Callout => PointsKind::Callout,
            Self::PriceLabel => PointsKind::PriceLabel,
            Self::ArrowUp => PointsKind::ArrowUp,
            Self::ArrowDown => PointsKind::ArrowDown,
            Self::InfoLine => PointsKind::InfoLine,
            Self::TrendAngle => PointsKind::TrendAngle,
            Self::Crossline => PointsKind::Crossline,
            Self::RegressionTrend => PointsKind::RegressionTrend,
            Self::FlatTopBottom => PointsKind::FlatTopBottom,
            Self::DisjointChannel => PointsKind::DisjointChannel,
            Self::SchiffPitchfork => PointsKind::SchiffPitchfork,
            Self::ModifiedSchiffPitchfork => PointsKind::ModifiedSchiffPitchfork,
            Self::FibChannel => PointsKind::FibChannel,
            Self::FibTimeZone => PointsKind::FibTimeZone,
            Self::FibSpeedFan => PointsKind::FibSpeedFan,
            Self::TrendFibTime => PointsKind::TrendFibTime,
            Self::FibCircles => PointsKind::FibCircles,
            Self::FibSpeedArcs => PointsKind::FibSpeedArcs,
            Self::Pitchfan => PointsKind::Pitchfan,
            Self::GannBox => PointsKind::GannBox,
            Self::GannSquare => PointsKind::GannSquare,
            Self::GannFan => PointsKind::GannFan,
            Self::CypherPattern => PointsKind::Cypher,
            Self::TrianglePattern => PointsKind::TrianglePattern,
            Self::ThreeDrives => PointsKind::ThreeDrives,
            Self::ElliottDoubleCombo => PointsKind::ElliottDoubleCombo,
            Self::ElliottTripleCombo => PointsKind::ElliottTripleCombo,
            Self::CyclicLines => PointsKind::CyclicLines,
            Self::TimeCycles => PointsKind::TimeCycles,
            Self::SineLine => PointsKind::SineLine,
            _ => return None,
        })
    }

    pub fn allows_panning(self) -> bool {
        matches!(self, Self::Cursor)
    }

    pub const fn supports_magnet(self) -> bool {
        !matches!(self, Self::Cursor | Self::Measure | Self::Text | Self::Brush | Self::Highlighter)
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Cursor => "Crosshair",
            Self::Trendline => "Trend line (Alt+T)",
            Self::Box => "Rectangle (Alt+R)",
            Self::HorizontalLine => "Horizontal line (Alt+H)",
            Self::VerticalLine => "Vertical line (Alt+V)",
            Self::Measure => "Measure: price & date range (Alt+M)",
            Self::FibRetracement => "Fib retracement (Alt+F)",
            Self::LongPosition => "Long position",
            Self::ShortPosition => "Short position",
            Self::Ray => "Ray",
            Self::ExtendedLine => "Extended line",
            Self::Arrow => "Arrow",
            Self::ParallelChannel => "Parallel channel (3 clicks)",
            Self::FibExtension => "Trend-based fib extension (3 clicks)",
            Self::Pitchfork => "Pitchfork (3 clicks)",
            Self::Text => "Text",
            Self::Path => "Path (Alt+P; right click / Esc to finish)",
            Self::XabcdPattern => "XABCD pattern (5 clicks)",
            Self::AbcdPattern => "ABCD pattern (4 clicks)",
            Self::HeadAndShoulders => "Head and shoulders (7 clicks)",
            Self::ElliottImpulse => "Elliott impulse wave 0-5 (6 clicks)",
            Self::ElliottCorrection => "Elliott correction A-B-C (4 clicks)",
            Self::ElliottTriangle => "Elliott triangle A-B-C-D-E (6 clicks)",
            Self::WyckoffAccumulation => {
                "Wyckoff accumulation PS SC AR ST Spring Test SOS LPS BU (right click / Esc to stop early)"
            }
            Self::WyckoffDistribution => {
                "Wyckoff distribution PSY BC AR ST UT UTAD LPSY SOW LPSY (right click / Esc to stop early)"
            }
            Self::FixedRangeVolumeProfile => {
                "Fixed range volume profile (click the first and last bar)"
            }
            Self::FixedRangeTpo => {
                "Fixed range TPO / market profile (click the first and last bar)"
            }
            Self::HorizontalRay => "Horizontal ray (Alt+J)",
            Self::FibSpiral => "Fib spiral (center, then radius)",
            Self::FibWedge => "Fib wedge (apex, then the two edges)",
            Self::GannSquareFixed => "Gann square fixed (square on screen)",
            Self::InsidePitchfork => "Inside pitchfork (3 clicks)",
            Self::Ellipse => "Circle / ellipse (corner to corner, Shift = circle)",
            Self::TriangleShape => "Triangle (3 clicks)",
            Self::Arc => "Curve (start, end, then the bend)",
            Self::Brush => "Brush (hold and draw)",
            Self::Highlighter => "Highlighter (hold and draw)",
            Self::Callout => "Callout (the spot, then the text box)",
            Self::PriceLabel => "Price label",
            Self::ArrowUp => "Arrow up",
            Self::ArrowDown => "Arrow down",
            Self::InfoLine => "Info line (price, %, bars, time, angle)",
            Self::TrendAngle => "Trend angle",
            Self::Crossline => "Cross line (Alt+C)",
            Self::RegressionTrend => "Regression trend (click the first and last bar)",
            Self::FlatTopBottom => "Flat top / bottom (3 clicks)",
            Self::DisjointChannel => "Disjoint channel (4 clicks)",
            Self::SchiffPitchfork => "Schiff pitchfork (3 clicks)",
            Self::ModifiedSchiffPitchfork => "Modified Schiff pitchfork (3 clicks)",
            Self::FibChannel => "Fib channel (3 clicks)",
            Self::FibTimeZone => "Fib time zone",
            Self::FibSpeedFan => "Fib speed resistance fan",
            Self::TrendFibTime => "Trend-based fib time (3 clicks)",
            Self::FibCircles => "Fib circles",
            Self::FibSpeedArcs => "Fib speed resistance arcs",
            Self::Pitchfan => "Pitchfan (3 clicks)",
            Self::GannBox => "Gann box",
            Self::GannSquare => "Gann square",
            Self::GannFan => "Gann fan",
            Self::CypherPattern => "Cypher pattern (5 clicks)",
            Self::TrianglePattern => "Triangle pattern (4 clicks)",
            Self::ThreeDrives => "Three drives pattern (7 clicks)",
            Self::ElliottDoubleCombo => "Elliott double combo W-X-Y (4 clicks)",
            Self::ElliottTripleCombo => "Elliott triple combo W-X-Y-X-Z (6 clicks)",
            Self::CyclicLines => "Cyclic lines",
            Self::TimeCycles => "Time cycles",
            Self::SineLine => "Sine line",
        }
    }

    pub fn default_style(self) -> DrawingStyle {
        let mut style = DrawingStyle::default();

        match self {
            Self::Cursor | Self::Measure => {}
            Self::FibRetracement => {
                style.stroke_color = DrawingColor::accent(ThemeAccent::One, 0.9);
                style.stroke_width = 1.0;
                style.fill_color = Some(DrawingColor::accent(ThemeAccent::One, 0.08));
            }
            Self::FibExtension => {
                style.stroke_color = DrawingColor::accent(ThemeAccent::One, 0.9);
                style.stroke_width = 1.0;
                style.fib = FibOptions::extension();
            }
            Self::Ray => {
                style.extend_right = true;
            }
            Self::ExtendedLine => {
                style.extend_left = true;
                style.extend_right = true;
            }
            Self::ParallelChannel | Self::Pitchfork => {
                style.stroke_width = 1.2;
                style.fill_color = Some(DrawingColor::accent(ThemeAccent::One, 0.08));
            }
            Self::XabcdPattern | Self::AbcdPattern | Self::HeadAndShoulders => {
                style.stroke_width = 1.5;
                style.fill_color = Some(DrawingColor::accent(ThemeAccent::One, 0.14));
            }
            Self::Arrow | Self::Path | Self::Text | Self::Arc | Self::Brush => {
                style.stroke_width = 1.5;
            }
            Self::ElliottImpulse | Self::ElliottCorrection | Self::ElliottTriangle => {
                style.stroke_width = 1.5;
            }
            Self::WyckoffAccumulation | Self::WyckoffDistribution => {
                style.stroke_width = 1.0;
            }
            Self::Ellipse | Self::TriangleShape => {
                style.stroke_width = 1.2;
                style.fill_color = Some(DrawingColor::accent(ThemeAccent::One, 0.14));
            }
            Self::Highlighter => {
                style.stroke_width = 12.0;
                style.opacity = 30;
            }
            Self::HorizontalRay
            | Self::Callout
            | Self::PriceLabel
            | Self::ArrowUp
            | Self::ArrowDown => {
                style.stroke_width = 1.0;
            }
            Self::FibChannel
            | Self::FibSpeedFan
            | Self::FibCircles
            | Self::FibSpeedArcs
            | Self::Pitchfan
            | Self::GannBox
            | Self::GannSquare
            | Self::GannFan
            | Self::FibSpiral
            | Self::FibWedge
            | Self::GannSquareFixed
            | Self::TrendFibTime
            | Self::FibTimeZone
            | Self::CyclicLines
            | Self::TimeCycles => {
                style.stroke_color = DrawingColor::accent(ThemeAccent::One, 0.9);
                style.stroke_width = 1.0;
                style.text_size = 10.0;
            }
            Self::RegressionTrend
            | Self::FlatTopBottom
            | Self::DisjointChannel
            | Self::SchiffPitchfork
            | Self::ModifiedSchiffPitchfork
            | Self::InsidePitchfork => {
                style.stroke_width = 1.2;
                style.fill_color = Some(DrawingColor::accent(ThemeAccent::One, 0.08));
            }
            Self::CypherPattern | Self::TrianglePattern | Self::ThreeDrives => {
                style.stroke_width = 1.5;
                style.fill_color = Some(DrawingColor::accent(ThemeAccent::One, 0.14));
            }
            Self::InfoLine
            | Self::TrendAngle
            | Self::Crossline
            | Self::SineLine
            | Self::ElliottDoubleCombo
            | Self::ElliottTripleCombo => {
                style.stroke_width = 1.3;
            }
            Self::FixedRangeVolumeProfile | Self::FixedRangeTpo => {
                style.stroke_width = 1.0;
                style.text_size = 11.0;
            }
            Self::LongPosition | Self::ShortPosition => {
                style.stroke_color = DrawingColor::accent(ThemeAccent::One, 1.0);
                style.stroke_width = 1.0;
            }
            Self::Trendline => {
                style.stroke_color = DrawingColor::accent(ThemeAccent::One, 1.0);
                style.stroke_width = 1.2;
            }
            Self::Box => {
                style.stroke_color = DrawingColor::accent(ThemeAccent::One, 1.0);
                style.stroke_width = 1.2;
                style.fill_color = Some(DrawingColor::accent(ThemeAccent::One, 0.16));
            }
            Self::HorizontalLine => {
                style.stroke_color = DrawingColor::accent(ThemeAccent::One, 1.0);
                style.stroke_width = 1.0;
            }
            Self::VerticalLine => {
                style.stroke_color = DrawingColor::accent(ThemeAccent::One, 1.0);
                style.stroke_width = 1.0;
            }
        }

        style
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DrawingColor {
    pub accent: ThemeAccent,
    #[serde(default)]
    pub shade: ThemeColorShade,
    pub alpha: f32,
}

impl DrawingColor {
    pub const fn accent(accent: ThemeAccent, alpha: f32) -> Self {
        Self::themed(accent, ThemeColorShade::Base, alpha)
    }

    pub const fn themed(accent: ThemeAccent, shade: ThemeColorShade, alpha: f32) -> Self {
        Self {
            accent,
            shade,
            alpha,
        }
    }

    pub fn with_accent(self, accent: ThemeAccent, alpha: f32) -> Self {
        Self {
            accent,
            alpha,
            ..self
        }
    }

    pub fn scale_alpha(self, factor: f32) -> Self {
        Self {
            alpha: self.alpha * factor,
            ..self
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DrawingX {
    Time(UnixMs),
    Tick(f64),
}

impl Default for DrawingX {
    fn default() -> Self {
        Self::Time(UnixMs::new(0))
    }
}

impl Serialize for DrawingX {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Time(time) => time.serialize(serializer),
            Self::Tick(_) => Err(serde::ser::Error::custom("tick drawings are session-only")),
        }
    }
}

impl<'de> Deserialize<'de> for DrawingX {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        UnixMs::deserialize(deserializer).map(Self::Time)
    }
}

impl PartialOrd for DrawingX {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        match (*self, *other) {
            (Self::Time(a), Self::Time(b)) => a.partial_cmp(&b),
            (Self::Tick(a), Self::Tick(b)) if a.is_finite() && b.is_finite() => a.partial_cmp(&b),
            _ => None,
        }
    }
}

impl DrawingX {
    pub fn is_time(self) -> bool {
        matches!(self, Self::Time(_))
    }

    pub fn is_valid(self) -> bool {
        match self {
            Self::Time(_) => true,
            Self::Tick(position) => position.is_finite(),
        }
    }

    pub fn compatible(self, other: Self) -> bool {
        self.partial_cmp(&other).is_some()
    }

    pub fn min(self, other: Self) -> Self {
        if self <= other { self } else { other }
    }

    pub fn max(self, other: Self) -> Self {
        if self >= other { self } else { other }
    }

    pub fn tick_bar_position(self, trades_per_bar: u64) -> Option<f64> {
        match self {
            Self::Tick(position) if position.is_finite() && trades_per_bar > 0 => {
                Some(position / trades_per_bar as f64)
            }
            _ => None,
        }
    }

    fn translated(self, origin: Self, current: Self) -> Option<Self> {
        match (self, origin, current) {
            (Self::Time(time), Self::Time(origin), Self::Time(current))
                if SESSION_AXIS.with(std::cell::Cell::get).is_some() =>
            {
                let (timeframe, sessions) = SESSION_AXIS.with(std::cell::Cell::get)?;
                Some(Self::Time(
                    sessions.translate(timeframe, time, origin, current),
                ))
            }
            (Self::Time(time), Self::Time(origin), Self::Time(current)) => {
                Some(Self::Time(if current >= origin {
                    time.saturating_add(current.saturating_diff(origin))
                } else {
                    time.saturating_sub(origin.saturating_diff(current))
                }))
            }
            (Self::Tick(position), Self::Tick(origin), Self::Tick(current))
                if position.is_finite() && origin.is_finite() && current.is_finite() =>
            {
                let translated = position + (current - origin);
                translated.is_finite().then_some(Self::Tick(translated))
            }
            _ => None,
        }
    }
}

thread_local! {
    /// Drawings move by displayed bars when their chart compresses closed sessions.
    static SESSION_AXIS: std::cell::Cell<Option<(exchange::Timeframe, super::viewport::AxisSessions)>> =
        const { std::cell::Cell::new(None) };
}

pub fn set_session_axis(axis: Option<(exchange::Timeframe, super::viewport::AxisSessions)>) {
    SESSION_AXIS.with(|cell| cell.set(axis));
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DrawingAnchor {
    pub panel_id: PanelId,
    #[serde(rename = "time")]
    pub x: DrawingX,
    pub y_unit: YUnit,
}

#[derive(Debug, Clone, PartialEq)]
pub enum KlineWidgetDrawingEvent {
    MagnetModifierChanged(bool),
    Selected(Option<DrawingId>),
    MarqueeSelected(Vec<DrawingId>),
    AnchorPressed(DrawingAnchor),
    AnchorMoved(DrawingAnchor),
    DragStarted {
        id: DrawingId,
        target: DrawingDragTarget,
        operation: DrawingDragOperation,
        anchor: DrawingAnchor,
    },
    DragMoved {
        id: DrawingId,
        target: DrawingDragTarget,
        anchor: DrawingAnchor,
    },
    DragFinished {
        id: DrawingId,
    },
    MeasureClick(DrawingAnchor),
    MeasureMove(DrawingAnchor),
    MeasureCanceled,
    DraftCanceled,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeasureState {
    pub panel_id: PanelId,
    pub start: DrawingAnchor,
    pub end: DrawingAnchor,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DrawingMeasure {
    Pending(MeasureState),
    Committed(MeasureState),
}

impl DrawingMeasure {
    pub fn state(self) -> MeasureState {
        match self {
            Self::Pending(state) | Self::Committed(state) => state,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct DrawingSnapshot<'a> {
    pub active_tool: DrawingTool,
    pub magnet_enabled: bool,
    pub entities: &'a [DrawingEntity],
    pub selected_drawings: &'a [DrawingId],
    pub drawing_draft: Option<&'a DrawingDraft>,
    pub measure: Option<DrawingMeasure>,
}

impl<'a> DrawingSnapshot<'a> {
    pub const fn new(
        active_tool: DrawingTool,
        magnet_enabled: bool,
        entities: &'a [DrawingEntity],
        selected_drawings: &'a [DrawingId],
        drawing_draft: Option<&'a DrawingDraft>,
        measure: Option<DrawingMeasure>,
    ) -> Self {
        Self {
            active_tool,
            magnet_enabled,
            entities,
            selected_drawings,
            drawing_draft,
            measure,
        }
    }

    pub fn allows_panning(&self) -> bool {
        self.active_tool.allows_panning()
    }

    pub fn has_state(&self) -> bool {
        !self.entities.is_empty()
            || !self.selected_drawings.is_empty()
            || self.drawing_draft.is_some()
            || self.measure.is_some()
    }

    pub fn draft_panel_id(&self) -> Option<PanelId> {
        self.drawing_draft.map(DrawingDraft::panel_id)
    }

    pub fn selected_visible_drawings(&self) -> impl Iterator<Item = &'a DrawingEntity> {
        self.entities
            .iter()
            .filter(|drawing| drawing.visible && self.selected_drawings.contains(&drawing.id))
    }

    fn selected_visible_drawing(&self) -> Option<&'a DrawingEntity> {
        if self.selected_drawings.len() == 1 {
            self.selected_visible_drawings().next()
        } else {
            None
        }
    }

    pub fn active_axis_labeled_object(&self) -> Option<DrawingObject> {
        if let Some(draft) = self.drawing_draft {
            return Some(draft.preview_object());
        }

        self.selected_visible_drawing()
            .map(|drawing| drawing.object.clone())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DrawingStyle {
    pub stroke_color: DrawingColor,
    pub stroke_width: f32,
    pub fill_color: Option<DrawingColor>,
    #[serde(default)]
    pub line_style: LineStyle,
    /// Lines (trend line, channel, fib levels) continue to the chart's left / right edge.
    #[serde(default)]
    pub extend_left: bool,
    #[serde(default)]
    pub extend_right: bool,
    #[serde(default)]
    pub fib: FibOptions,
    /// Text drawings and the labels of pattern / wave tools.
    #[serde(default = "default_text_size")]
    pub text_size: f32,
    /// 0..=100 %: strokes, fills and labels.
    #[serde(default = "super::full_opacity")]
    pub opacity: u8,
    /// Fixed range volume profile (TradingView's FRVP inputs).
    #[serde(default)]
    pub profile: ProfileOptions,
    /// The time frames it shows on (all unless the trader narrows them).
    #[serde(default, skip_serializing_if = "ShownOn::is_all")]
    pub shown_on: ShownOn,
}

/// How a fixed range volume profile splits its range into rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum RowLayout {
    /// A number of rows over the range (0 = automatic, about 6 px each).
    #[default]
    NumberOfRows,
    /// Each row this many price ticks tall.
    TicksPerRow,
}

/// What a fixed range volume profile's rows show.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ProfileVolume {
    /// Buying and selling side by side.
    #[default]
    UpDown,
    Total,
    /// Buying minus selling (green right of zero, red left).
    Delta,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProfileOptions {
    pub layout: RowLayout,
    /// Rows (NumberOfRows, 0 = automatic) or ticks a row (TicksPerRow).
    pub row_size: u32,
    pub volume: ProfileVolume,
    /// Share of the volume in the value area, percent.
    pub value_area: u8,
    /// Width of the longest row, percent of the range's width.
    pub width: u8,
    /// Rows grow from the range's right edge instead of its left.
    pub right_side: bool,
    pub show_poc: bool,
    pub show_value_area: bool,
    /// The POC and value area lines continue to the chart's right edge.
    pub extend_lines: bool,
}

impl Default for ProfileOptions {
    fn default() -> Self {
        Self {
            layout: RowLayout::NumberOfRows,
            row_size: 0,
            volume: ProfileVolume::UpDown,
            value_area: 70,
            width: 70,
            right_side: false,
            show_poc: true,
            show_value_area: true,
            extend_lines: false,
        }
    }
}

fn default_text_size() -> f32 {
    13.0
}

impl Default for DrawingStyle {
    fn default() -> Self {
        Self {
            stroke_color: DrawingColor::accent(ThemeAccent::One, 1.0),
            stroke_width: 1.2,
            fill_color: None,
            line_style: LineStyle::Solid,
            extend_left: false,
            extend_right: false,
            fib: FibOptions::retracement(),
            text_size: default_text_size(),
            opacity: super::full_opacity(),
            profile: ProfileOptions::default(),
            shown_on: ShownOn::default(),
        }
    }
}

/// The time frames a drawing shows on: from one bar length to another, both included.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShownOn {
    pub from_ms: u64,
    pub to_ms: u64,
}

impl Default for ShownOn {
    fn default() -> Self {
        Self {
            from_ms: 0,
            to_ms: u64::MAX,
        }
    }
}

impl ShownOn {
    pub fn is_all(&self) -> bool {
        *self == Self::default()
    }

    /// `None`: a chart without a time frame (tick bars) shows every drawing.
    pub fn includes(self, timeframe_ms: Option<u64>) -> bool {
        timeframe_ms.is_none_or(|ms| (self.from_ms..=self.to_ms).contains(&ms))
    }
}

impl DrawingStyle {
    pub fn normalized_stroke_width(self) -> f32 {
        Self::normalize_stroke_width(self.stroke_width)
    }

    pub fn set_stroke_width(&mut self, width: f32) -> bool {
        let width = Self::normalize_stroke_width(width);

        if self.stroke_width == width {
            return false;
        }

        self.stroke_width = width;
        true
    }

    fn normalize_stroke_width(width: f32) -> f32 {
        if width.is_finite() {
            width.clamp(MIN_DRAWING_STROKE_WIDTH, MAX_DRAWING_STROKE_WIDTH)
        } else {
            Self::default().stroke_width
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DrawingStyleDefaults {
    pub trendline: DrawingStyle,
    pub box_drawing: DrawingStyle,
    pub horizontal_line: DrawingStyle,
    pub vertical_line: DrawingStyle,
    pub fib_retracement: DrawingStyle,
    pub fib_extension: DrawingStyle,
}

impl Default for DrawingStyleDefaults {
    fn default() -> Self {
        Self {
            trendline: DrawingTool::Trendline.default_style(),
            box_drawing: DrawingTool::Box.default_style(),
            horizontal_line: DrawingTool::HorizontalLine.default_style(),
            vertical_line: DrawingTool::VerticalLine.default_style(),
            fib_retracement: DrawingTool::FibRetracement.default_style(),
            fib_extension: DrawingTool::FibExtension.default_style(),
        }
    }
}

impl DrawingStyleDefaults {
    pub fn style_for(self, tool: DrawingTool) -> DrawingStyle {
        match tool {
            DrawingTool::Trendline => self.trendline,
            // ray / extended line: the trend line's look with their own extension
            DrawingTool::Ray | DrawingTool::ExtendedLine => {
                let preset = tool.default_style();
                DrawingStyle {
                    extend_left: preset.extend_left,
                    extend_right: preset.extend_right,
                    ..self.trendline
                }
            }
            DrawingTool::Box => self.box_drawing,
            DrawingTool::HorizontalLine => self.horizontal_line,
            DrawingTool::VerticalLine => self.vertical_line,
            DrawingTool::FibRetracement => self.fib_retracement,
            DrawingTool::FibExtension => self.fib_extension,
            _ => tool.default_style(),
        }
    }

    pub fn set_style(&mut self, tool: DrawingTool, style: DrawingStyle) -> bool {
        let stored_style = match tool {
            DrawingTool::Trendline => &mut self.trendline,
            DrawingTool::Box => &mut self.box_drawing,
            DrawingTool::HorizontalLine => &mut self.horizontal_line,
            DrawingTool::VerticalLine => &mut self.vertical_line,
            DrawingTool::FibRetracement => &mut self.fib_retracement,
            DrawingTool::FibExtension => &mut self.fib_extension,
            _ => return false,
        };

        // a new drawing shows on every time frame, whatever the last one was narrowed to
        let style = DrawingStyle {
            shown_on: ShownOn::default(),
            ..style
        };
        if *stored_style == style {
            return false;
        }

        *stored_style = style;
        true
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DrawingSettings {
    pub style_defaults: DrawingStyleDefaults,
    pub horizontal_line_ray: bool,
    pub box_extend_right: bool,
    /// Keep the drawing tool after a drawing is finished (TradingView's "stay in drawing mode").
    pub stay_in_drawing_mode: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum DrawingObject {
    Trendline {
        start: DrawingAnchor,
        end: DrawingAnchor,
    },
    Box {
        start: DrawingAnchor,
        end: DrawingAnchor,
        #[serde(default)]
        extend_right: bool,
    },
    HorizontalLine {
        panel_id: PanelId,
        y_unit: YUnit,
        #[serde(default)]
        #[serde(rename = "time")]
        x: DrawingX,
        #[serde(default)]
        ray: bool,
    },
    VerticalLine {
        #[serde(rename = "time")]
        x: DrawingX,
    },
    Levels {
        start: DrawingAnchor,
        end: DrawingAnchor,
        kind: LevelsKind,
        /// Long / short position: the take-profit, dragged on its own (TradingView). None = the
        /// default reward-to-risk from entry (start) and stop (end).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<YUnit>,
    },
    /// Multi-point tools (channels, pitchfork, patterns, waves, Wyckoff, text, path).
    Points {
        kind: PointsKind,
        points: Vec<DrawingAnchor>,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        text: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DrawingEntity {
    pub id: DrawingId,
    pub object: DrawingObject,
    pub style: DrawingStyle,
    pub locked: bool,
    pub visible: bool,
    /// The bell: alert when the price crosses / enters this drawing (lines, rays, rectangles,
    /// channels). Off unless the trader turns it on.
    #[serde(default)]
    pub alert: bool,
    /// A price alert line (right click → "Add alert at …"): drawn in the alert colour with its
    /// price, listed in Alert settings; `alert` is then its on / off switch.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub alert_line: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum DrawingDraft {
    Trendline {
        start: DrawingAnchor,
        current: DrawingAnchor,
        style: DrawingStyle,
    },
    Box {
        start: DrawingAnchor,
        current: DrawingAnchor,
        style: DrawingStyle,
        extend_right: bool,
    },
    Levels {
        start: DrawingAnchor,
        current: DrawingAnchor,
        style: DrawingStyle,
        kind: LevelsKind,
    },
    Points {
        kind: PointsKind,
        /// The clicked points; `current` follows the cursor as the next one.
        points: Vec<DrawingAnchor>,
        current: DrawingAnchor,
        style: DrawingStyle,
    },
}

impl DrawingDraft {
    /// The point the cursor is held against while Shift is down (the last one placed), and
    /// whether the shape is kept square (a box) rather than its angle snapped to 0/45/90°.
    /// None for positions: a flat or 45° stop means nothing there.
    pub fn shift_origin(&self) -> Option<(DrawingAnchor, bool)> {
        match self {
            Self::Trendline { start, .. } => Some((*start, false)),
            Self::Box { start, .. } => Some((*start, true)),
            Self::Levels { start, kind, .. } => {
                matches!(kind, LevelsKind::Fib).then_some((*start, false))
            }
            Self::Points { kind, points, .. } => points
                .last()
                .map(|point| (*point, matches!(kind, PointsKind::Ellipse))),
        }
    }

    /// A click while drafting a multi-point drawing: Some(true) when it completes it.
    /// None for the two-point drafts, which complete on the second click.
    pub fn push_point(&mut self, anchor: DrawingAnchor) -> Option<bool> {
        let Self::Points {
            kind,
            points,
            current,
            ..
        } = self
        else {
            return None;
        };
        if anchor.panel_id != current.panel_id {
            return Some(false);
        }
        if kind.is_freehand() {
            // the button let go, or the second click
            return Some(points.len() >= kind.min_points());
        }
        // a click on the same spot as the last point (double click) finishes a free-length tool
        if kind.required().is_none()
            && points.len() >= kind.min_points()
            && points
                .last()
                .is_some_and(|last| last.x == anchor.x && last.y_unit == anchor.y_unit)
        {
            return Some(true);
        }
        points.push(anchor);
        *current = anchor;
        Some(points.len() >= kind.max_points())
    }

    /// Whether a right click / Esc should finish the draft (free-length tools with enough points).
    pub fn can_finish_early(&self) -> bool {
        matches!(self, Self::Points { kind, points, .. }
            if kind.required().is_none() && points.len() >= kind.min_points())
    }

    /// The finished multi-point drawing.
    pub fn finish_points(self) -> Option<(DrawingObject, DrawingStyle)> {
        match self {
            Self::Points {
                kind,
                points,
                style,
                ..
            } if points.len() >= kind.min_points() => Some((
                DrawingObject::Points {
                    kind,
                    points,
                    text: kind.first_text(),
                },
                style,
            )),
            _ => None,
        }
    }

    pub fn update_anchor(&mut self, anchor: DrawingAnchor) -> bool {
        if let Self::Points {
            kind,
            points,
            current,
            ..
        } = self
        {
            if anchor.panel_id != current.panel_id {
                return false;
            }
            *current = anchor;
            if kind.is_freehand() && points.last() != Some(&anchor) {
                if points.len() + 1 >= kind.max_points() {
                    // a very long stroke: every other point goes, the shape stays
                    let mut odd = false;
                    points.retain(|_| {
                        odd = !odd;
                        odd
                    });
                }
                points.push(anchor);
            }
            return true;
        }
        match self {
            Self::Points { .. } => unreachable!(),
            DrawingDraft::Trendline { start, current, .. }
            | DrawingDraft::Box { start, current, .. }
            | DrawingDraft::Levels { start, current, .. } => {
                if anchor.panel_id != start.panel_id {
                    return false;
                }

                *current = anchor;
            }
        }

        true
    }

    pub fn tool(&self) -> DrawingTool {
        match self {
            Self::Trendline { .. } => DrawingTool::Trendline,
            Self::Box { .. } => DrawingTool::Box,
            Self::Levels { kind, .. } => kind.tool(),
            Self::Points { kind, .. } => kind.tool(),
        }
    }

    pub fn style(&self) -> DrawingStyle {
        match self {
            Self::Trendline { style, .. }
            | Self::Box { style, .. }
            | Self::Levels { style, .. }
            | Self::Points { style, .. } => *style,
        }
    }

    pub fn preview_object(&self) -> DrawingObject {
        match self {
            Self::Trendline { start, current, .. } => DrawingObject::Trendline {
                start: *start,
                end: *current,
            },
            Self::Box {
                start,
                current,
                extend_right,
                ..
            } => DrawingObject::normalized_box(*start, *current, *extend_right),
            Self::Levels {
                start,
                current,
                kind,
                ..
            } => DrawingObject::Levels {
                start: *start,
                end: *current,
                kind: *kind,
                target: None,
            },
            Self::Points {
                kind,
                points,
                current,
                ..
            } => {
                let mut points = points.clone();
                if points.len() < kind.max_points() {
                    points.push(*current);
                }
                DrawingObject::Points {
                    kind: *kind,
                    points,
                    text: kind.first_text(),
                }
            }
        }
    }

    pub fn panel_id(&self) -> PanelId {
        match self {
            Self::Trendline { start, .. }
            | Self::Box { start, .. }
            | Self::Levels { start, .. } => start.panel_id,
            Self::Points { current, .. } => current.panel_id,
        }
    }

    pub fn belongs_to_panel(&self, panel_id: PanelId) -> bool {
        match self {
            Self::Trendline { start, current, .. }
            | Self::Box { start, current, .. }
            | Self::Levels { start, current, .. } => {
                start.panel_id == panel_id || current.panel_id == panel_id
            }
            Self::Points { current, .. } => current.panel_id == panel_id,
        }
    }

    pub fn try_commit(self, end: DrawingAnchor) -> Option<(DrawingObject, DrawingStyle)> {
        match self {
            Self::Trendline { start, style, .. } => {
                if end.panel_id != start.panel_id || !start.x.compatible(end.x) {
                    return None;
                }

                Some((DrawingObject::Trendline { start, end }, style))
            }
            Self::Box {
                start,
                style,
                extend_right,
                ..
            } => {
                if end.panel_id != start.panel_id || !start.x.compatible(end.x) {
                    return None;
                }

                Some((
                    DrawingObject::normalized_box(start, end, extend_right),
                    style,
                ))
            }
            Self::Levels {
                start, style, kind, ..
            } => {
                if end.panel_id != start.panel_id || !start.x.compatible(end.x) {
                    return None;
                }
                // a single click on the long / short tool: the box is placed for you (a stop of
                // about one and a half average bars, twenty bars wide); drag its handles after
                let mut end = end;
                if matches!(kind, LevelsKind::Long | LevelsKind::Short)
                    && end.y_unit == start.y_unit
                    && let Some((risk_units, width_ms)) = position_defaults()
                    && let DrawingX::Time(t) = start.x
                {
                    let risk = if kind == LevelsKind::Long {
                        -risk_units
                    } else {
                        risk_units
                    };
                    end.y_unit = YUnit(start.y_unit.0 + risk);
                    end.x = DrawingX::Time(UnixMs::new(t.as_u64() + width_ms));
                }

                Some((
                    DrawingObject::Levels {
                        start,
                        end,
                        kind,
                        target: None,
                    },
                    style,
                ))
            }
            Self::Points { .. } => {
                let mut draft = self;
                if draft.push_point(end) == Some(true) || draft.can_finish_early() {
                    draft.finish_points()
                } else {
                    None
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrawingHandleKind {
    TrendlineStart,
    TrendlineEnd,
    /// Long / short position take-profit.
    PositionTarget,
    /// A position's entry / stop line moved up or down only (its edges stay), and its left /
    /// right edge moved in time only (its prices stay): grabbed anywhere along the line.
    PositionEntry,
    PositionStop,
    PositionLeft,
    PositionRight,
    /// A position's corner dot: line 0 = target, 1 = entry, 2 = stop, on the right side or the
    /// left; it moves that line's price and that side's edge together.
    PositionCorner(u8, bool),
    HorizontalLineStart,
    BoxTopLeft,
    BoxTopRight,
    BoxBottomRight,
    BoxBottomLeft,
    /// The n-th point of a multi-point drawing.
    Point(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrawingDragTarget {
    Translate,
    Handle(DrawingHandleKind),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrawingDragOperation {
    Move,
    Copy,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AxisLabelAnchor {
    X { x: DrawingX },
    Y { panel_id: PanelId, y_unit: YUnit },
}

impl DrawingObject {
    fn normalized_box(
        mut start: DrawingAnchor,
        mut end: DrawingAnchor,
        extend_right: bool,
    ) -> Self {
        if extend_right && end.x < start.x {
            std::mem::swap(&mut start.x, &mut end.x);
        }

        Self::Box {
            start,
            end,
            extend_right,
        }
    }

    pub fn tool(&self) -> DrawingTool {
        match self {
            Self::Trendline { .. } => DrawingTool::Trendline,
            Self::Box { .. } => DrawingTool::Box,
            Self::HorizontalLine { .. } => DrawingTool::HorizontalLine,
            Self::VerticalLine { .. } => DrawingTool::VerticalLine,
            Self::Levels { kind, .. } => kind.tool(),
            Self::Points { kind, .. } => kind.tool(),
        }
    }

    pub fn title(&self) -> &'static str {
        match self {
            Self::Levels { kind, .. } => kind.title(),
            Self::Box { .. } => "Rectangle",
            Self::Trendline { .. } => "Trend Line",
            Self::HorizontalLine { .. } => "Horizontal Line",
            Self::VerticalLine { .. } => "Vertical Line",
            Self::Points { kind, .. } => match kind {
                PointsKind::Arrow => "Arrow",
                PointsKind::ParallelChannel => "Parallel Channel",
                PointsKind::FibExtension => "Fib Extension",
                PointsKind::Pitchfork => "Pitchfork",
                PointsKind::Text => "Text",
                PointsKind::Path => "Path",
                PointsKind::Xabcd => "XABCD Pattern",
                PointsKind::Abcd => "ABCD Pattern",
                PointsKind::HeadAndShoulders => "Head and Shoulders",
                PointsKind::ElliottImpulse => "Elliott Impulse",
                PointsKind::ElliottCorrection => "Elliott Correction",
                PointsKind::ElliottTriangle => "Elliott Triangle",
                PointsKind::WyckoffAccumulation => "Wyckoff Accumulation",
                PointsKind::WyckoffDistribution => "Wyckoff Distribution",
                PointsKind::VolumeProfile => "Fixed Range Volume Profile",
                PointsKind::Tpo => "Fixed Range TPO",
                PointsKind::FibSpiral => "Fib Spiral",
                PointsKind::FibWedge => "Fib Wedge",
                PointsKind::GannSquareFixed => "Gann Square Fixed",
                PointsKind::InsidePitchfork => "Inside Pitchfork",
                PointsKind::Ellipse => "Ellipse",
                PointsKind::TriangleShape => "Triangle",
                PointsKind::Arc => "Curve",
                PointsKind::Brush => "Brush",
                PointsKind::Highlighter => "Highlighter",
                PointsKind::Callout => "Callout",
                PointsKind::PriceLabel => "Price Label",
                PointsKind::ArrowUp => "Arrow Up",
                PointsKind::ArrowDown => "Arrow Down",
                PointsKind::InfoLine => "Info Line",
                PointsKind::TrendAngle => "Trend Angle",
                PointsKind::Crossline => "Cross Line",
                PointsKind::RegressionTrend => "Regression Trend",
                PointsKind::FlatTopBottom => "Flat Top/Bottom",
                PointsKind::DisjointChannel => "Disjoint Channel",
                PointsKind::SchiffPitchfork => "Schiff Pitchfork",
                PointsKind::ModifiedSchiffPitchfork => "Modified Schiff Pitchfork",
                PointsKind::FibChannel => "Fib Channel",
                PointsKind::FibTimeZone => "Fib Time Zone",
                PointsKind::FibSpeedFan => "Fib Speed Resistance Fan",
                PointsKind::TrendFibTime => "Trend-Based Fib Time",
                PointsKind::FibCircles => "Fib Circles",
                PointsKind::FibSpeedArcs => "Fib Speed Resistance Arcs",
                PointsKind::Pitchfan => "Pitchfan",
                PointsKind::GannBox => "Gann Box",
                PointsKind::GannSquare => "Gann Square",
                PointsKind::GannFan => "Gann Fan",
                PointsKind::Cypher => "Cypher Pattern",
                PointsKind::TrianglePattern => "Triangle Pattern",
                PointsKind::ThreeDrives => "Three Drives Pattern",
                PointsKind::ElliottDoubleCombo => "Elliott Double Combo",
                PointsKind::ElliottTripleCombo => "Elliott Triple Combo",
                PointsKind::CyclicLines => "Cyclic Lines",
                PointsKind::TimeCycles => "Time Cycles",
                PointsKind::SineLine => "Sine Line",
            },
        }
    }

    pub fn panel_id(&self) -> Option<PanelId> {
        match self {
            Self::Trendline { start, .. }
            | Self::Box { start, .. }
            | Self::Levels { start, .. } => Some(start.panel_id),
            Self::HorizontalLine { panel_id, .. } => Some(*panel_id),
            Self::VerticalLine { .. } => None,
            Self::Points { points, .. } => points.first().map(|p| p.panel_id),
        }
    }

    pub fn handle_panel_id(&self) -> Option<PanelId> {
        match self {
            Self::Trendline { start, end }
            | Self::Box { start, end, .. }
            | Self::Levels { start, end, .. } => {
                (start.panel_id == end.panel_id).then_some(start.panel_id)
            }
            Self::HorizontalLine { panel_id, .. } => Some(*panel_id),
            Self::VerticalLine { .. } => None,
            Self::Points { points, .. } => points.first().map(|p| p.panel_id),
        }
    }

    pub fn axis_label_anchors(&self) -> Vec<AxisLabelAnchor> {
        match self {
            Self::Trendline { start, end } | Self::Levels { start, end, .. } => vec![
                AxisLabelAnchor::X { x: start.x },
                AxisLabelAnchor::Y {
                    panel_id: start.panel_id,
                    y_unit: start.y_unit,
                },
                AxisLabelAnchor::X { x: end.x },
                AxisLabelAnchor::Y {
                    panel_id: end.panel_id,
                    y_unit: end.y_unit,
                },
            ],
            Self::Box {
                start,
                end,
                extend_right,
            } => {
                let panel_id = start.panel_id;
                let left = start.x.min(end.x);
                let top = YUnit(start.y_unit.0.max(end.y_unit.0));
                let bottom = YUnit(start.y_unit.0.min(end.y_unit.0));

                let mut anchors = vec![
                    AxisLabelAnchor::X { x: left },
                    AxisLabelAnchor::Y {
                        panel_id,
                        y_unit: top,
                    },
                    AxisLabelAnchor::Y {
                        panel_id,
                        y_unit: bottom,
                    },
                ];

                if !extend_right {
                    anchors.push(AxisLabelAnchor::X {
                        x: start.x.max(end.x),
                    });
                }

                anchors
            }
            Self::HorizontalLine {
                panel_id,
                y_unit,
                x,
                ray,
            } => {
                let mut anchors = Vec::with_capacity(2);
                if *ray {
                    anchors.push(AxisLabelAnchor::X { x: *x });
                }
                anchors.push(AxisLabelAnchor::Y {
                    panel_id: *panel_id,
                    y_unit: *y_unit,
                });
                anchors
            }
            Self::VerticalLine { x } => vec![AxisLabelAnchor::X { x: *x }],
            Self::Points { points, .. } => match (points.first(), points.last()) {
                (Some(first), Some(last)) => vec![
                    AxisLabelAnchor::X { x: first.x },
                    AxisLabelAnchor::X { x: last.x },
                    AxisLabelAnchor::Y {
                        panel_id: last.panel_id,
                        y_unit: last.y_unit,
                    },
                ],
                _ => Vec::new(),
            },
        }
    }

    pub fn belongs_to_panel(&self, panel_id: PanelId) -> bool {
        match self {
            Self::Trendline { start, end }
            | Self::Box { start, end, .. }
            | Self::Levels { start, end, .. } => {
                start.panel_id == panel_id || end.panel_id == panel_id
            }
            Self::HorizontalLine {
                panel_id: drawing_panel,
                ..
            } => *drawing_panel == panel_id,
            Self::VerticalLine { .. } => false,
            Self::Points { points, .. } => points.iter().any(|p| p.panel_id == panel_id),
        }
    }

    pub fn coordinates_match(&self, x: DrawingX) -> bool {
        match self {
            Self::Trendline { start, end }
            | Self::Box { start, end, .. }
            | Self::Levels { start, end, .. } => start.x.compatible(x) && end.x.compatible(x),
            Self::HorizontalLine { x: origin, .. } | Self::VerticalLine { x: origin } => {
                origin.compatible(x)
            }
            Self::Points { points, .. } => points.iter().all(|p| p.x.compatible(x)),
        }
    }

    pub fn translated(&self, origin: DrawingAnchor, current: DrawingAnchor) -> Option<Self> {
        let delta_y = current.y_unit.0.saturating_sub(origin.y_unit.0);
        let shift = |anchor: DrawingAnchor| -> Option<DrawingAnchor> {
            Some(DrawingAnchor {
                x: anchor.x.translated(origin.x, current.x)?,
                y_unit: Self::shift_y_by_delta(anchor.y_unit, delta_y),
                ..anchor
            })
        };
        Some(match self {
            Self::Trendline { start, end } => Self::Trendline {
                start: shift(*start)?,
                end: shift(*end)?,
            },
            Self::Levels {
                start,
                end,
                kind,
                target,
            } => Self::Levels {
                start: shift(*start)?,
                end: shift(*end)?,
                kind: *kind,
                // the take-profit moves with the drawing by the same price offset
                target: match target {
                    Some(target) => Some(
                        shift(DrawingAnchor {
                            y_unit: *target,
                            ..*start
                        })?
                        .y_unit,
                    ),
                    None => None,
                },
            },
            Self::Box {
                start,
                end,
                extend_right,
            } => Self::Box {
                start: shift(*start)?,
                end: shift(*end)?,
                extend_right: *extend_right,
            },
            Self::HorizontalLine {
                panel_id,
                y_unit,
                x,
                ray,
            } => Self::HorizontalLine {
                panel_id: *panel_id,
                y_unit: Self::shift_y_by_delta(*y_unit, delta_y),
                x: x.translated(origin.x, current.x)?,
                ray: *ray,
            },
            Self::VerticalLine { x } => Self::VerticalLine {
                x: x.translated(origin.x, current.x)?,
            },
            Self::Points { kind, points, text } => Self::Points {
                kind: *kind,
                points: points
                    .iter()
                    .map(|p| shift(*p))
                    .collect::<Option<Vec<_>>>()?,
                text: text.clone(),
            },
        })
    }

    pub fn handle_dragged(
        &self,
        handle: DrawingHandleKind,
        origin: DrawingAnchor,
        anchor: DrawingAnchor,
    ) -> Option<Self> {
        let moved = self.handle_moved(handle, origin, anchor)?;
        let dragged = match handle {
            DrawingHandleKind::PositionTarget | DrawingHandleKind::PositionCorner(0, _) => {
                PositionLine::Target
            }
            DrawingHandleKind::PositionStop | DrawingHandleKind::PositionCorner(2, _) => {
                PositionLine::Stop
            }
            _ => return Some(moved),
        };
        Some(moved.position_side_from(dragged))
    }

    /// A long / short position whose dragged take profit (or stop) crossed the entry turns
    /// round, as on TradingView's position tool: the side follows the take profit, and the
    /// other line jumps to the other side of the entry at the same distance.
    fn position_side_from(self, dragged: PositionLine) -> Self {
        let Self::Levels {
            start,
            mut end,
            kind: kind @ (LevelsKind::Long | LevelsKind::Short),
            target,
        } = self
        else {
            return self;
        };
        let entry = start.y_unit.0;
        let mut tp = kind.position_target(start.y_unit, end.y_unit, target).0;
        let mut sl = end.y_unit.0;
        let same_side = (tp - entry).signum() == (sl - entry).signum();
        if same_side && tp != entry && sl != entry {
            match dragged {
                PositionLine::Target => sl = 2 * entry - sl,
                PositionLine::Stop => tp = 2 * entry - tp,
            }
        }
        end.y_unit = YUnit(sl);
        let kind = if tp > entry {
            LevelsKind::Long
        } else if tp < entry {
            LevelsKind::Short
        } else {
            kind
        };
        Self::Levels {
            start,
            end,
            kind,
            target: Some(YUnit(tp)),
        }
    }

    fn handle_moved(
        &self,
        handle: DrawingHandleKind,
        origin: DrawingAnchor,
        mut anchor: DrawingAnchor,
    ) -> Option<Self> {
        if !self.coordinates_match(anchor.x) || !origin.x.compatible(anchor.x) {
            return None;
        }
        if matches!(anchor.x, DrawingX::Tick(_)) {
            let x = match (self, handle) {
                (Self::Trendline { start, .. }, DrawingHandleKind::TrendlineStart)
                | (Self::Levels { start, .. }, DrawingHandleKind::TrendlineStart) => start.x,
                (Self::Trendline { end, .. }, DrawingHandleKind::TrendlineEnd)
                | (Self::Levels { end, .. }, DrawingHandleKind::TrendlineEnd) => end.x,
                (Self::HorizontalLine { x, .. }, DrawingHandleKind::HorizontalLineStart) => *x,
                (
                    Self::Levels { start, .. },
                    DrawingHandleKind::PositionTarget
                    | DrawingHandleKind::PositionEntry
                    | DrawingHandleKind::PositionStop
                    | DrawingHandleKind::PositionLeft,
                ) => start.x,
                (Self::Levels { end, .. }, DrawingHandleKind::PositionRight) => end.x,
                (Self::Levels { start, end, .. }, DrawingHandleKind::PositionCorner(_, right)) => {
                    if (start.x <= end.x) == right {
                        end.x
                    } else {
                        start.x
                    }
                }
                (Self::Points { points, .. }, DrawingHandleKind::Point(i)) => {
                    points.get(i as usize)?.x
                }
                (
                    Self::Box { start, end, .. },
                    DrawingHandleKind::BoxTopLeft | DrawingHandleKind::BoxBottomLeft,
                ) => start.x.min(end.x),
                (
                    Self::Box { start, end, .. },
                    DrawingHandleKind::BoxTopRight | DrawingHandleKind::BoxBottomRight,
                ) => start.x.max(end.x),
                _ => return None,
            };
            anchor.x = x.translated(origin.x, anchor.x)?;
        }
        match (self, handle) {
            (
                Self::Levels {
                    start,
                    end,
                    kind,
                    target,
                },
                DrawingHandleKind::TrendlineStart,
            ) => Some(Self::Levels {
                start: DrawingAnchor {
                    panel_id: start.panel_id,
                    ..anchor
                },
                end: *end,
                kind: *kind,
                target: *target,
            }),
            (
                Self::Levels {
                    start,
                    end,
                    kind,
                    target,
                },
                DrawingHandleKind::TrendlineEnd,
            ) => Some(Self::Levels {
                start: *start,
                end: DrawingAnchor {
                    panel_id: end.panel_id,
                    ..anchor
                },
                kind: *kind,
                target: *target,
            }),
            // the take-profit handle moves only the target price
            (
                Self::Levels {
                    start, end, kind, ..
                },
                DrawingHandleKind::PositionTarget,
            ) => Some(Self::Levels {
                start: *start,
                end: *end,
                kind: *kind,
                target: Some(anchor.y_unit),
            }),
            // the entry / stop lines move their price only; the target stays where it is
            (
                Self::Levels {
                    start,
                    end,
                    kind,
                    target,
                },
                DrawingHandleKind::PositionEntry,
            ) => Some(Self::Levels {
                start: DrawingAnchor {
                    y_unit: anchor.y_unit,
                    ..*start
                },
                end: *end,
                kind: *kind,
                target: Some(kind.position_target(start.y_unit, end.y_unit, *target)),
            }),
            (
                Self::Levels {
                    start,
                    end,
                    kind,
                    target,
                },
                DrawingHandleKind::PositionStop,
            ) => Some(Self::Levels {
                start: *start,
                end: DrawingAnchor {
                    y_unit: anchor.y_unit,
                    ..*end
                },
                kind: *kind,
                target: Some(kind.position_target(start.y_unit, end.y_unit, *target)),
            }),
            // a corner dot: its line's price and its side's edge
            (
                Self::Levels {
                    start,
                    end,
                    kind,
                    target,
                },
                DrawingHandleKind::PositionCorner(line, right),
            ) => {
                let mut start = *start;
                let mut end = *end;
                let mut target = Some(kind.position_target(start.y_unit, end.y_unit, *target));
                // the right side is the later of the two anchors
                let end_is_right = start.x <= end.x;
                if end_is_right == right {
                    end.x = anchor.x;
                } else {
                    start.x = anchor.x;
                }
                match line {
                    0 => target = Some(anchor.y_unit),
                    1 => start.y_unit = anchor.y_unit,
                    _ => end.y_unit = anchor.y_unit,
                }
                Some(Self::Levels {
                    start,
                    end,
                    kind: *kind,
                    target,
                })
            }
            // the left / right edges move in time only
            (
                Self::Levels {
                    start,
                    end,
                    kind,
                    target,
                },
                DrawingHandleKind::PositionLeft,
            ) => Some(Self::Levels {
                start: DrawingAnchor {
                    x: anchor.x,
                    ..*start
                },
                end: *end,
                kind: *kind,
                target: *target,
            }),
            (
                Self::Levels {
                    start,
                    end,
                    kind,
                    target,
                },
                DrawingHandleKind::PositionRight,
            ) => Some(Self::Levels {
                start: *start,
                end: DrawingAnchor {
                    x: anchor.x,
                    ..*end
                },
                kind: *kind,
                target: *target,
            }),
            (Self::Trendline { start, end }, DrawingHandleKind::TrendlineStart) => {
                Some(Self::Trendline {
                    start: DrawingAnchor {
                        panel_id: start.panel_id,
                        ..anchor
                    },
                    end: *end,
                })
            }
            (Self::Trendline { start, end }, DrawingHandleKind::TrendlineEnd) => {
                Some(Self::Trendline {
                    start: *start,
                    end: DrawingAnchor {
                        panel_id: end.panel_id,
                        ..anchor
                    },
                })
            }
            (
                Self::HorizontalLine {
                    panel_id,
                    ray: true,
                    ..
                },
                DrawingHandleKind::HorizontalLineStart,
            ) if anchor.panel_id == *panel_id => Some(Self::HorizontalLine {
                panel_id: *panel_id,
                y_unit: anchor.y_unit,
                x: anchor.x,
                ray: true,
            }),
            (Self::Points { kind, points, text }, DrawingHandleKind::Point(i)) => {
                let mut points = points.clone();
                let point = points.get_mut(i as usize)?;
                *point = DrawingAnchor {
                    panel_id: point.panel_id,
                    ..anchor
                };
                Some(Self::Points {
                    kind: *kind,
                    points,
                    text: text.clone(),
                })
            }
            (
                Self::Box {
                    start,
                    end,
                    extend_right,
                },
                corner,
            ) => Self::resized_box(*start, *end, *extend_right, corner, anchor),
            _ => None,
        }
    }

    fn resized_box(
        start: DrawingAnchor,
        end: DrawingAnchor,
        extend_right: bool,
        corner: DrawingHandleKind,
        anchor: DrawingAnchor,
    ) -> Option<Self> {
        if start.panel_id != end.panel_id {
            return None;
        }

        let panel_id = start.panel_id;
        if anchor.panel_id != panel_id {
            return None;
        }

        if extend_right {
            return Self::resized_extended_box(start, end, corner, anchor);
        }

        let mut left = if start.x <= end.x { start.x } else { end.x };
        let mut right = if start.x <= end.x { end.x } else { start.x };

        let mut top = start.y_unit.0.max(end.y_unit.0);
        let mut bottom = start.y_unit.0.min(end.y_unit.0);

        match corner {
            DrawingHandleKind::BoxTopLeft => {
                left = anchor.x;
                top = anchor.y_unit.0;
            }
            DrawingHandleKind::BoxTopRight => {
                right = anchor.x;
                top = anchor.y_unit.0;
            }
            DrawingHandleKind::BoxBottomRight => {
                right = anchor.x;
                bottom = anchor.y_unit.0;
            }
            DrawingHandleKind::BoxBottomLeft => {
                left = anchor.x;
                bottom = anchor.y_unit.0;
            }
            DrawingHandleKind::TrendlineStart
            | DrawingHandleKind::TrendlineEnd
            | DrawingHandleKind::HorizontalLineStart
            | DrawingHandleKind::PositionTarget
            | DrawingHandleKind::PositionEntry
            | DrawingHandleKind::PositionStop
            | DrawingHandleKind::PositionLeft
            | DrawingHandleKind::PositionRight
            | DrawingHandleKind::PositionCorner(..)
            | DrawingHandleKind::Point(_) => {
                return None;
            }
        }

        Some(Self::Box {
            start: DrawingAnchor {
                panel_id,
                x: left,
                y_unit: YUnit(top),
            },
            end: DrawingAnchor {
                panel_id,
                x: right,
                y_unit: YUnit(bottom),
            },
            extend_right,
        })
    }

    fn resized_extended_box(
        start: DrawingAnchor,
        end: DrawingAnchor,
        corner: DrawingHandleKind,
        anchor: DrawingAnchor,
    ) -> Option<Self> {
        let top = start.y_unit.0.max(end.y_unit.0);
        let bottom = start.y_unit.0.min(end.y_unit.0);
        let (top, bottom) = match corner {
            DrawingHandleKind::BoxTopLeft => (anchor.y_unit.0, bottom),
            DrawingHandleKind::BoxBottomLeft => (top, anchor.y_unit.0),
            DrawingHandleKind::TrendlineStart
            | DrawingHandleKind::TrendlineEnd
            | DrawingHandleKind::HorizontalLineStart
            | DrawingHandleKind::BoxTopRight
            | DrawingHandleKind::BoxBottomRight
            | DrawingHandleKind::PositionTarget
            | DrawingHandleKind::PositionEntry
            | DrawingHandleKind::PositionStop
            | DrawingHandleKind::PositionLeft
            | DrawingHandleKind::PositionRight
            | DrawingHandleKind::PositionCorner(..)
            | DrawingHandleKind::Point(_) => return None,
        };

        Some(Self::Box {
            start: DrawingAnchor {
                panel_id: start.panel_id,
                x: anchor.x,
                y_unit: YUnit(top),
            },
            end: DrawingAnchor {
                panel_id: end.panel_id,
                x: end.x,
                y_unit: YUnit(bottom),
            },
            extend_right: true,
        })
    }

    fn shift_y_by_delta(y_unit: YUnit, delta_y: i64) -> YUnit {
        YUnit(y_unit.0.saturating_add(delta_y))
    }
}

impl DrawingEntity {
    pub fn belongs_to_panel(&self, panel_id: PanelId) -> bool {
        self.object.belongs_to_panel(panel_id)
    }
}

/// The chart's default position box (stop distance in y units, width in ms), set by the chart.
static POSITION_DEFAULTS: std::sync::Mutex<Option<(i64, u64)>> = std::sync::Mutex::new(None);

pub fn set_position_defaults(risk_units: i64, width_ms: u64) {
    if let Ok(mut d) = POSITION_DEFAULTS.lock() {
        *d = (risk_units > 0 && width_ms > 0).then_some((risk_units, width_ms));
    }
}

/// Whether a single click can place a whole position box.
pub fn has_position_defaults() -> bool {
    position_defaults().is_some()
}

fn position_defaults() -> Option<(i64, u64)> {
    POSITION_DEFAULTS.lock().ok().and_then(|d| *d)
}

#[cfg(test)]
mod position_drag_tests {
    use super::*;

    fn at(t: u64, y: i64) -> DrawingAnchor {
        DrawingAnchor {
            panel_id: PanelId::Main,
            x: DrawingX::Time(UnixMs::new(t)),
            y_unit: YUnit(y),
        }
    }

    #[test]
    fn a_position_line_moves_only_its_price_and_an_edge_only_its_time() {
        // entry 100 at t=10, stop 90 at t=50, target 120
        let pos = DrawingObject::Levels {
            start: at(10, 100),
            end: at(50, 90),
            kind: LevelsKind::Long,
            target: Some(YUnit(120)),
        };
        let grab = at(30, 0);
        let moved = |handle, to: DrawingAnchor| match pos.handle_dragged(handle, grab, to) {
            Some(DrawingObject::Levels {
                start, end, target, ..
            }) => (start, end, target),
            other => panic!("{other:?}"),
        };
        // the entry line grabbed mid-box: the entry price moves, the box keeps its edges
        let (s, e, t) = moved(DrawingHandleKind::PositionEntry, at(33, 104));
        assert_eq!(
            (s.x, s.y_unit, e, t),
            (at(10, 0).x, YUnit(104), at(50, 90), Some(YUnit(120)))
        );
        let (s, e, t) = moved(DrawingHandleKind::PositionStop, at(20, 85));
        assert_eq!(
            (s, e.x, e.y_unit, t),
            (at(10, 100), at(50, 0).x, YUnit(85), Some(YUnit(120)))
        );
        let (_, _, t) = moved(DrawingHandleKind::PositionTarget, at(44, 130));
        assert_eq!(t, Some(YUnit(130)));
        // an edge: time only
        let (s, e, _) = moved(DrawingHandleKind::PositionRight, at(70, 5));
        assert_eq!((s, e.x, e.y_unit), (at(10, 100), at(70, 0).x, YUnit(90)));
        let (s, e, _) = moved(DrawingHandleKind::PositionLeft, at(2, 5));
        assert_eq!((s.x, s.y_unit, e), (at(2, 0).x, YUnit(100), at(50, 90)));
        // a corner dot: its line's price and its side's edge together
        let (s, e, t) = moved(DrawingHandleKind::PositionCorner(0, false), at(4, 125));
        assert_eq!(
            (s.x, s.y_unit, e, t),
            (at(4, 0).x, YUnit(100), at(50, 90), Some(YUnit(125)))
        );
        let (s, e, t) = moved(DrawingHandleKind::PositionCorner(1, true), at(80, 102));
        assert_eq!(
            (s.x, s.y_unit, e.x, e.y_unit, t),
            (
                at(10, 0).x,
                YUnit(102),
                at(80, 0).x,
                YUnit(90),
                Some(YUnit(120))
            )
        );
        let (s, e, _) = moved(DrawingHandleKind::PositionCorner(2, false), at(6, 88));
        assert_eq!(
            (s.x, s.y_unit, e.x, e.y_unit),
            (at(6, 0).x, YUnit(100), at(50, 0).x, YUnit(88))
        );
    }

    #[test]
    fn a_take_profit_dragged_across_the_entry_turns_the_position_round() {
        // long: entry 100, stop 90, target 120
        let long = DrawingObject::Levels {
            start: at(10, 100),
            end: at(50, 90),
            kind: LevelsKind::Long,
            target: Some(YUnit(120)),
        };
        let grab = at(30, 0);
        let side = |pos: &DrawingObject, handle, to| match pos.handle_dragged(handle, grab, to) {
            Some(DrawingObject::Levels {
                end, kind, target, ..
            }) => (kind, end.y_unit, target),
            other => panic!("{other:?}"),
        };
        // the target below the entry: a short, its stop mirrored above at the same 10
        assert_eq!(
            side(&long, DrawingHandleKind::PositionTarget, at(44, 80)),
            (LevelsKind::Short, YUnit(110), Some(YUnit(80)))
        );
        // by a corner dot too
        assert_eq!(
            side(
                &long,
                DrawingHandleKind::PositionCorner(0, true),
                at(60, 70)
            ),
            (LevelsKind::Short, YUnit(110), Some(YUnit(70)))
        );
        // the stop dragged above the entry: a short, the target mirrored below
        assert_eq!(
            side(&long, DrawingHandleKind::PositionStop, at(44, 105)),
            (LevelsKind::Short, YUnit(105), Some(YUnit(80)))
        );
        // a short's target dragged above: a long again
        let short = DrawingObject::Levels {
            start: at(10, 100),
            end: at(50, 110),
            kind: LevelsKind::Short,
            target: Some(YUnit(80)),
        };
        assert_eq!(
            side(&short, DrawingHandleKind::PositionTarget, at(44, 125)),
            (LevelsKind::Long, YUnit(90), Some(YUnit(125)))
        );
        // a drag that stays on its side changes nothing but the line
        assert_eq!(
            side(&long, DrawingHandleKind::PositionTarget, at(44, 140)),
            (LevelsKind::Long, YUnit(90), Some(YUnit(140)))
        );
    }
}

#[cfg(test)]
mod shown_on_tests {
    use super::*;

    #[test]
    fn a_drawing_shows_on_its_time_frames_and_old_styles_on_all() {
        let hours = ShownOn {
            from_ms: 3_600_000,
            to_ms: 14_400_000,
        };
        assert!(!hours.includes(Some(900_000)));
        assert!(hours.includes(Some(3_600_000)));
        assert!(hours.includes(Some(14_400_000)));
        assert!(!hours.includes(Some(86_400_000)));
        assert!(hours.includes(None));

        // styles saved before the setting existed have no such field
        let saved = serde_json::to_value(DrawingStyle::default()).unwrap();
        assert!(saved.get("shown_on").is_none());
        let back: DrawingStyle = serde_json::from_value(saved).unwrap();
        assert!(back.shown_on.is_all());

        let limited = DrawingStyle {
            shown_on: hours,
            ..DrawingStyle::default()
        };
        let text = serde_json::to_string(&limited).unwrap();
        let back: DrawingStyle = serde_json::from_str(&text).unwrap();
        assert_eq!(back.shown_on, hours);
    }
}
