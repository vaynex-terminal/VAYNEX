use crate::scene::Color;
use crate::types::Value;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// The two bar bases understood by the live indicator runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TimeOrTick {
    #[default]
    Time,
    Tick,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TradeAggregate {
    /// Lower/upper outer-half signed volume ratios, counts, widths, body, M5 coverage, exact delta ratio, POC, first and last contiguous minute trade IDs.
    pub wick: [Option<f64>; 12],
    pub buy_qty: f64,
    pub sell_qty: f64,
    pub buy_count: u64,
    pub sell_count: u64,
}

impl TradeAggregate {
    pub fn trade_count(self) -> u64 {
        self.buy_count.saturating_add(self.sell_count)
    }
}

/// Stable metadata shared by all bars for one instrument evaluation.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct InstrumentContext {
    pub min_tick: Option<f64>,
    /// Key of the instrument's bars in `htf` (0 = none).
    pub key: u64,
    /// 1 = gold (XAU, PAXG, XAUT, GOLD), 2 = bitcoin, 0 = anything else: the GoldFlow / BTCFlow
    /// indicators were measured per asset and switch their rules on this.
    pub asset: u8,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChartFrame {
    pub open: Option<f64>,
    pub high: Option<f64>,
    pub low: Option<f64>,
    pub close: Option<f64>,
    pub volume: Option<f64>,
    pub directional_volume_available: bool,
    pub buy_qty: f64,
    pub sell_qty: f64,
    pub trade: Option<TradeAggregate>,
}

impl ChartFrame {
    pub fn to_value(&self) -> Value {
        let mut fields = std::collections::BTreeMap::new();
        fields.insert("open".to_owned(), optional_float(self.open));
        fields.insert("high".to_owned(), optional_float(self.high));
        fields.insert("low".to_owned(), optional_float(self.low));
        fields.insert("close".to_owned(), optional_float(self.close));
        fields.insert("volume".to_owned(), optional_float(self.volume));
        fields.insert(
            "directional_volume_available".to_owned(),
            Value::Bool(self.directional_volume_available),
        );
        fields.insert(
            "buy_qty".to_owned(),
            directional_float(self.directional_volume_available, self.buy_qty),
        );
        fields.insert(
            "sell_qty".to_owned(),
            directional_float(self.directional_volume_available, self.sell_qty),
        );
        fields.insert("trade".to_owned(), trade_value(self.trade));
        Value::Record(fields)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameField {
    ChartTime,
    ChartOpen,
    ChartHigh,
    ChartLow,
    ChartClose,
    ChartHl2,
    ChartHlc3,
    ChartOhlc4,
    ChartHlcc4,
    ChartVolume,
    ChartDirectionalVolumeAvailable,
    ChartBuyQty,
    ChartSellQty,
    ChartTrade,
    ChartTradeAvailable,
    ChartTradeBuyQty,
    ChartTradeSellQty,
    ChartTradeBuyCount,
    ChartTradeSellCount,
    ChartTradeCount,
    InstrumentMinTick,
    OpenInterest,
    Chart,
}

/// Standard chart-derived numeric sources exposed by `input.source`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BaseSeriesSource {
    Open,
    High,
    Low,
    Close,
    Hl2,
    Hlc3,
    Ohlc4,
    Hlcc4,
}

impl BaseSeriesSource {
    pub const ALL: [Self; 8] = [
        Self::Open,
        Self::High,
        Self::Low,
        Self::Close,
        Self::Hl2,
        Self::Hlc3,
        Self::Ohlc4,
        Self::Hlcc4,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Open => "Open",
            Self::High => "High",
            Self::Low => "Low",
            Self::Close => "Close",
            Self::Hl2 => "(H + L)/2",
            Self::Hlc3 => "(H + L + C)/3",
            Self::Ohlc4 => "(O + H + L + C)/4",
            Self::Hlcc4 => "(H + L + C + C)/4",
        }
    }

    pub fn value(self, frame: &IndicatorFrame) -> Option<f64> {
        let finite = |value: Option<f64>| value.filter(|value| value.is_finite());
        let average = |values: &[Option<f64>]| {
            let sum = values
                .iter()
                .try_fold(0.0, |sum, value| Some(sum + finite(*value)?))?;
            Some(sum / values.len() as f64).filter(|value| value.is_finite())
        };

        match self {
            Self::Open => finite(frame.chart.open),
            Self::High => finite(frame.chart.high),
            Self::Low => finite(frame.chart.low),
            Self::Close => finite(frame.chart.close),
            Self::Hl2 => average(&[frame.chart.high, frame.chart.low]),
            Self::Hlc3 => average(&[frame.chart.high, frame.chart.low, frame.chart.close]),
            Self::Ohlc4 => average(&[
                frame.chart.open,
                frame.chart.high,
                frame.chart.low,
                frame.chart.close,
            ]),
            Self::Hlcc4 => average(&[
                frame.chart.high,
                frame.chart.low,
                frame.chart.close,
                frame.chart.close,
            ]),
        }
    }
}

impl FrameField {
    pub const fn source_input_label(self) -> Option<&'static str> {
        match self {
            Self::ChartOpen => Some(BaseSeriesSource::Open.label()),
            Self::ChartHigh => Some(BaseSeriesSource::High.label()),
            Self::ChartLow => Some(BaseSeriesSource::Low.label()),
            Self::ChartClose => Some(BaseSeriesSource::Close.label()),
            Self::ChartHl2 => Some(BaseSeriesSource::Hl2.label()),
            Self::ChartHlc3 => Some(BaseSeriesSource::Hlc3.label()),
            Self::ChartOhlc4 => Some(BaseSeriesSource::Ohlc4.label()),
            Self::ChartHlcc4 => Some(BaseSeriesSource::Hlcc4.label()),
            Self::ChartVolume => Some("Volume"),
            Self::OpenInterest => Some("Open interest"),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum SeriesInputValue {
    Default,
    Base(BaseSeriesSource),
    Value(Option<f64>),
}

/// What a script may ask about the chart it runs on (Pine `timeframe.*`, `syminfo.*`,
/// `last_bar_index`, `chart.*_visible_bar_time`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChartContext {
    /// Exchange ticker, e.g. "XAUUSD" / "BTCUSDT".
    pub ticker: String,
    /// Exchange / venue, e.g. "BINANCE".
    pub exchange: String,
    /// Bar length in ms (0 = tick or range bars).
    pub interval_ms: u64,
    /// Index and open time of the newest bar of the chart's data.
    pub last_index: usize,
    pub last_time: i64,
    /// Visible time range (Unix ms), when the host knows it.
    pub visible: Option<(i64, i64)>,
    /// Since when (Unix ms) the bars close on complete data, live (gold charts).
    pub settled_since: Option<i64>,
}

/// A gold bar's flow with the trades of the other gold venues counted.
#[derive(Debug, Clone, PartialEq)]
pub struct GoldFlow {
    pub trade: TradeAggregate,
    /// The chart's own market has trades in the bar (else the other venues stand in for it).
    pub own: bool,
    pub levels: Arc<[(f64, f64)]>,
}

#[derive(Debug, Clone)]
pub struct IndicatorFrame {
    /// Merged flow of the bar, read by the Gold Plans only; `None` = the chart's own market alone.
    pub gold_flow: Option<Arc<GoldFlow>>,
    /// Exact price and volume pairs only when the CFD minute has contiguous trades.
    pub gold_levels: Option<Arc<[(f64, f64)]>>,
    /// Signed paper risks and limit offset, computed only by the bundled Gold Plans runtime.
    pub gold_setup: [f64; 6],
    /// Buy and sell size other venues traded in this bar (merged gold flow). Only the volume
    /// and CVD indicators add it; every other script sees the chart's own market.
    pub venue: [f64; 2],
    pub index: usize,
    pub time: i64,
    pub basis: TimeOrTick,
    pub instrument: InstrumentContext,
    pub chart: ChartFrame,
    pub open_interest: Option<f64>,
    pub series_inputs: Arc<[SeriesInputValue]>,
    /// Chart facts for Pine scripts; `None` from hosts that do not provide them.
    pub context: Option<Arc<ChartContext>>,
}

/// Thousands of frames are compared at a time, and most share their lists with the one before.
impl PartialEq for IndicatorFrame {
    fn eq(&self, other: &Self) -> bool {
        fn same<T: PartialEq + ?Sized>(a: &Arc<T>, b: &Arc<T>) -> bool {
            Arc::ptr_eq(a, b) || a == b
        }
        fn both<T: PartialEq + ?Sized>(a: &Option<Arc<T>>, b: &Option<Arc<T>>) -> bool {
            match (a, b) {
                (Some(a), Some(b)) => same(a, b),
                (None, None) => true,
                _ => false,
            }
        }
        let Self {
            gold_flow,
            gold_levels,
            gold_setup,
            venue,
            index,
            time,
            basis,
            instrument,
            chart,
            open_interest,
            series_inputs,
            context,
        } = self;
        *index == other.index
            && *time == other.time
            && *venue == other.venue
            && *chart == other.chart
            && *open_interest == other.open_interest
            && *gold_setup == other.gold_setup
            && *basis == other.basis
            && *instrument == other.instrument
            && both(gold_flow, &other.gold_flow)
            && both(gold_levels, &other.gold_levels)
            && same(series_inputs, &other.series_inputs)
            && both(context, &other.context)
    }
}

impl IndicatorFrame {
    pub(crate) fn primary_value(&self, field: FrameField) -> Value {
        match field {
            FrameField::ChartTime => Value::Int(self.time),
            FrameField::ChartOpen => optional_float(self.chart.open),
            FrameField::ChartHigh => optional_float(self.chart.high),
            FrameField::ChartLow => optional_float(self.chart.low),
            FrameField::ChartClose => optional_float(self.chart.close),
            FrameField::ChartHl2 => BaseSeriesSource::Hl2
                .value(self)
                .map_or(Value::Na, Value::Float),
            FrameField::ChartHlc3 => BaseSeriesSource::Hlc3
                .value(self)
                .map_or(Value::Na, Value::Float),
            FrameField::ChartOhlc4 => BaseSeriesSource::Ohlc4
                .value(self)
                .map_or(Value::Na, Value::Float),
            FrameField::ChartHlcc4 => BaseSeriesSource::Hlcc4
                .value(self)
                .map_or(Value::Na, Value::Float),
            FrameField::ChartVolume => optional_float(self.chart.volume),
            FrameField::ChartDirectionalVolumeAvailable => {
                Value::Bool(self.chart.directional_volume_available)
            }
            FrameField::ChartBuyQty => {
                directional_float(self.chart.directional_volume_available, self.chart.buy_qty)
            }
            FrameField::ChartSellQty => {
                directional_float(self.chart.directional_volume_available, self.chart.sell_qty)
            }
            FrameField::ChartTrade => trade_value(self.chart.trade),
            FrameField::ChartTradeAvailable => Value::Bool(self.chart.trade.is_some()),
            FrameField::ChartTradeBuyQty => trade_float(self.chart.trade, |trade| trade.buy_qty),
            FrameField::ChartTradeSellQty => trade_float(self.chart.trade, |trade| trade.sell_qty),
            FrameField::ChartTradeBuyCount => trade_int(self.chart.trade, |trade| trade.buy_count),
            FrameField::ChartTradeSellCount => {
                trade_int(self.chart.trade, |trade| trade.sell_count)
            }
            FrameField::ChartTradeCount => trade_int(self.chart.trade, TradeAggregate::trade_count),
            FrameField::InstrumentMinTick => optional_float(self.instrument.min_tick),
            FrameField::OpenInterest => optional_float(self.open_interest),
            FrameField::Chart => self.chart.to_value(),
        }
    }

    pub fn field(&self, field: FrameField) -> Value {
        self.primary_value(field)
    }

    pub fn series_input(&self, slot: usize) -> SeriesInputValue {
        self.series_inputs
            .get(slot)
            .cloned()
            .unwrap_or(SeriesInputValue::Default)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlotOutput {
    pub id: String,
    pub value: Value,
    pub color: Option<Color>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MarkerOutput {
    pub id: String,
    pub value: Option<f64>,
    pub color: Option<Color>,
    pub text: Option<String>,
}

/// A Pine `alertcondition()` that was true, or an `alert()` call, on this bar.
#[derive(Debug, Clone, PartialEq)]
pub struct AlertOutput {
    /// Stable per call site (`a0`, `a1`, ...).
    pub id: String,
    pub message: String,
    /// Fires only once the bar has closed (alertcondition, `alert.freq_once_per_bar_close`).
    pub close_only: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SegmentOutput {
    pub id: String,
    pub start_index: usize,
    pub start_value: Option<f64>,
    pub end_index: usize,
    pub end_value: Option<f64>,
    pub color: Option<Color>,
    pub text: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HorizontalLevelOutput {
    pub id: String,
    pub value: Option<f64>,
    pub color: Option<Color>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OhlcOutput {
    pub id: String,
    pub open: Option<f64>,
    pub high: Option<f64>,
    pub low: Option<f64>,
    pub close: Option<f64>,
    pub color: Option<Color>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RangeOutput {
    pub id: String,
    pub upper: Option<f64>,
    pub lower: Option<f64>,
    pub color: Option<Color>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RegionOutput {
    pub id: String,
    pub key: i64,
    pub left_index: usize,
    pub right_index: usize,
    pub upper: f64,
    pub lower: f64,
    pub border_color: Option<Color>,
    pub fill_color: Option<Color>,
    pub border_color_slot: Option<String>,
    pub fill_color_slot: Option<String>,
    pub extend_right: bool,
    pub width: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub enum RegionUpdate {
    Upsert(RegionOutput),
    Remove { id: String, key: i64 },
}

/// x of a drawing: a bar index or a bar time (Unix ms), as the script chose (`xloc`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DrawX {
    pub value: i64,
    pub time: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DrawDash {
    #[default]
    Solid,
    Dotted,
    Dashed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DrawAlign {
    Left,
    #[default]
    Center,
    Right,
    Top,
    Bottom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LabelAnchor {
    #[default]
    Price,
    AboveBar,
    BelowBar,
}

/// Pine label styles: `label.style_*`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LabelStyle {
    None,
    XCross,
    Cross,
    TriangleUp,
    TriangleDown,
    Flag,
    Circle,
    ArrowUp,
    ArrowDown,
    LabelUp,
    #[default]
    LabelDown,
    LabelLeft,
    LabelRight,
    LabelLowerLeft,
    LabelLowerRight,
    LabelUpperLeft,
    LabelUpperRight,
    LabelCenter,
    Square,
    Diamond,
    TextOutline,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DrawLine {
    pub x1: DrawX,
    pub y1: f64,
    pub x2: DrawX,
    pub y2: f64,
    pub extend_left: bool,
    pub extend_right: bool,
    pub color: Color,
    pub dash: DrawDash,
    pub arrow_start: bool,
    pub arrow_end: bool,
    pub width: f32,
    /// VAYNEX: drawings that share a non-empty group with a label show only while that label is
    /// clicked (`line/label/box.set_group`). Labels with a group are the click targets.
    pub group: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DrawLabel {
    pub x: DrawX,
    pub y: f64,
    pub anchor: LabelAnchor,
    pub text: String,
    pub style: LabelStyle,
    pub bg: Option<Color>,
    pub text_color: Option<Color>,
    /// Text height in px (Pine size.tiny .. size.huge).
    pub size: f32,
    pub align: DrawAlign,
    pub mono: bool,
    /// Pine `tooltip`: shown while the mouse is over the label (empty = none).
    pub tooltip: String,
    /// VAYNEX: drawings that share a non-empty group with a label show only while that label is
    /// clicked (`line/label/box.set_group`). Labels with a group are the click targets.
    pub group: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DrawBox {
    pub left: DrawX,
    pub top: f64,
    pub right: DrawX,
    pub bottom: f64,
    pub border: Option<Color>,
    pub border_width: f32,
    pub border_dash: DrawDash,
    pub extend_left: bool,
    pub extend_right: bool,
    pub bg: Option<Color>,
    pub text: String,
    pub text_color: Option<Color>,
    /// 0 = auto (fit the box).
    pub text_size: f32,
    pub halign: DrawAlign,
    pub valign: DrawAlign,
    pub mono: bool,
    /// VAYNEX: drawings that share a non-empty group with a label show only while that label is
    /// clicked (`line/label/box.set_group`). Labels with a group are the click targets.
    pub group: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DrawPolyline {
    pub points: Vec<(DrawX, f64)>,
    pub closed: bool,
    pub color: Option<Color>,
    pub fill: Option<Color>,
    pub dash: DrawDash,
    pub width: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DrawCell {
    pub column: usize,
    pub row: usize,
    pub columns: usize,
    pub rows: usize,
    pub text: String,
    pub text_color: Option<Color>,
    pub bg: Option<Color>,
    pub size: f32,
    pub halign: DrawAlign,
    pub valign: DrawAlign,
    pub mono: bool,
    /// Share of the chart width / height in percent; 0 = fit the text.
    pub width: f32,
    pub height: f32,
    /// VAYNEX `table.cell_set_link`: a click on the cell's row moves the chart to this time
    /// (UNIX ms) and opens this group (`label.set_group`).
    pub link: Option<(i64, String)>,
}

/// `position.*`: 0 top_left, 1 top_center, 2 top_right, 3 middle_left, 4 middle_center,
/// 5 middle_right, 6 bottom_left, 7 bottom_center, 8 bottom_right.
#[derive(Debug, Clone, PartialEq)]
pub struct DrawTable {
    pub position: u8,
    pub columns: usize,
    pub rows: usize,
    pub bg: Option<Color>,
    pub frame_color: Option<Color>,
    pub frame_width: f32,
    pub border_color: Option<Color>,
    pub border_width: f32,
    pub cells: Vec<DrawCell>,
    /// VAYNEX `table.set_scroll`: rows `first..=last` scroll with the mouse wheel, `visible` at a
    /// time (the rows above and below stay put).
    pub scroll: Option<(usize, usize, usize)>,
    /// VAYNEX `table.set_collapse`: row ranges (`first..=last`) that a click on the title row
    /// hides or shows. Empty = not collapsible.
    pub collapse: Vec<(usize, usize)>,
}

/// Every live drawing of a script (Pine `line` / `label` / `box` / `polyline` /
/// `linefill` / `table`), oldest first. A frame carries it when it changed.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DrawingSet {
    pub lines: Vec<DrawLine>,
    pub labels: Vec<DrawLabel>,
    pub boxes: Vec<DrawBox>,
    pub polylines: Vec<DrawPolyline>,
    pub tables: Vec<DrawTable>,
    /// A Pine strategy's full results (the Strategy Tester).
    pub strategy: Option<Arc<StrategyReport>>,
}

/// One closed trade of a Pine strategy. Bars are the script's bar indices.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StrategyTrade {
    pub entry_id: String,
    pub exit_comment: String,
    /// +1 long, -1 short.
    pub side: f64,
    pub qty: f64,
    pub entry_bar: i64,
    pub entry_price: f64,
    pub exit_bar: i64,
    pub exit_price: f64,
    /// After commission (entry and exit).
    pub profit: f64,
    /// Best and worst open profit while the trade was open (bar extremes).
    pub run_up: f64,
    pub drawdown: f64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct StrategyReport {
    pub initial_capital: f64,
    pub trades: Vec<StrategyTrade>,
    pub open_profit: f64,
    pub position: f64,
    pub max_drawdown: f64,
    /// First and last bar the script ran on, with their closes (buy & hold).
    pub first_close: f64,
    pub last_close: f64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct FrameOutput {
    pub index: usize,
    pub time: i64,
    pub plots: Arc<[PlotOutput]>,
    pub markers: Arc<[MarkerOutput]>,
    pub segments: Arc<[SegmentOutput]>,
    pub levels: Arc<[HorizontalLevelOutput]>,
    pub ohlc: Arc<[OhlcOutput]>,
    pub ranges: Arc<[RangeOutput]>,
    pub regions: Arc<[RegionOutput]>,
    pub region_updates: Arc<[RegionUpdate]>,
    /// The script's drawings after this frame, when they changed (Pine scripts).
    pub drawings: Option<Arc<DrawingSet>>,
    /// Alerts raised on this bar (Pine scripts).
    pub alerts: Arc<[AlertOutput]>,
}

fn optional_float(value: Option<f64>) -> Value {
    value.map_or(Value::Na, Value::Float)
}

fn directional_float(available: bool, value: f64) -> Value {
    if available {
        Value::Float(value)
    } else {
        Value::Na
    }
}

fn trade_float(trade: Option<TradeAggregate>, value: impl FnOnce(TradeAggregate) -> f64) -> Value {
    trade.map_or(Value::Na, |trade| Value::Float(value(trade)))
}

fn trade_int(trade: Option<TradeAggregate>, value: impl FnOnce(TradeAggregate) -> u64) -> Value {
    trade.map_or(Value::Na, |trade| Value::Int(value(trade) as i64))
}

fn trade_value(trade: Option<TradeAggregate>) -> Value {
    let mut fields = std::collections::BTreeMap::new();
    fields.insert("available".to_owned(), Value::Bool(trade.is_some()));
    fields.insert(
        "buy_qty".to_owned(),
        trade_float(trade, |trade| trade.buy_qty),
    );
    fields.insert(
        "sell_qty".to_owned(),
        trade_float(trade, |trade| trade.sell_qty),
    );
    fields.insert(
        "buy_count".to_owned(),
        trade_int(trade, |trade| trade.buy_count),
    );
    fields.insert(
        "sell_count".to_owned(),
        trade_int(trade, |trade| trade.sell_count),
    );
    fields.insert(
        "count".to_owned(),
        trade_int(trade, TradeAggregate::trade_count),
    );
    Value::Record(fields)
}
