//! Resolved Pine program: names are slots, builtins are enum values, and every
//! stateful call has its own site so each call keeps separate state, as in Pine.

use super::ast::{AssignOp, BinOp, UnOp};
use super::objects::{F, Kind};
use super::value::V;
use std::sync::Arc;

pub type Slot = u32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Open,
    High,
    Low,
    Close,
    Volume,
    Wick(u8),
    Time,
    Hl2,
    Hlc3,
    Ohlc4,
    Hlcc4,
    BarIndex,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuiltinVar {
    IsFirst,
    IsLast,
    IsRealtime,
    IsConfirmed,
    IsNew,
    IsHistory,
    MinTick,
    Year,
    Month,
    DayOfMonth,
    DayOfWeek,
    Hour,
    Minute,
    Second,
    WeekOfYear,
    LastBarIndex,
    LastBarTime,
    TimeNow,
    TimeClose,
    TfPeriod,
    TfMultiplier,
    TfIsIntraday,
    TfIsDaily,
    TfIsWeekly,
    TfIsMonthly,
    TfIsMinutes,
    TfIsSeconds,
    TfIsDwm,
    SymTicker,
    SymTickerId,
    SymRoot,
    SymPrefix,
    SymCurrency,
    SymType,
    SymDescription,
    SymPointValue,
    ChartLeftTime,
    ChartRightTime,
    IsLastConfirmedHistory,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Native {
    // stateless
    Na,
    Nz,
    ToInt,
    ToFloat,
    Abs,
    Ceil,
    Floor,
    Round,
    Sqrt,
    Pow,
    Log,
    Log10,
    Exp,
    Sign,
    Max,
    Min,
    Avg,
    Sin,
    Cos,
    Tan,
    Asin,
    Acos,
    Atan,
    ToDegrees,
    ToRadians,
    RoundToMintick,
    ColorNew,
    ColorRgb,
    ColorR,
    ColorG,
    ColorB,
    ColorT,
    ColorFromGradient,
    StrToString,
    StrToNumber,
    StrLength,
    StrContains,
    StrUpper,
    StrLower,
    StrReplaceAll,
    StrFormat,
    StrSubstring,
    StrStartsWith,
    StrEndsWith,
    TimeYear,
    TimeMonth,
    TimeDayOfMonth,
    TimeDayOfWeek,
    TimeHour,
    TimeMinute,
    TimeSecond,
    TimeWeekOfYear,
    Ignore,
    RuntimeError,
    // stateful (own site state)
    Sma,
    Ema,
    Rma,
    Wma,
    Vwma,
    Swma,
    Alma,
    Stdev,
    Variance,
    Dev,
    Highest,
    Lowest,
    HighestBars,
    LowestBars,
    Sum,
    Cum,
    Change,
    Roc,
    Crossover,
    Crossunder,
    Cross,
    ValueWhen,
    BarsSince,
    PivotHigh,
    PivotLow,
    Linreg,
    PercentRank,
    Median,
    Rising,
    Falling,
    Correlation,
    Tr,
    Fixnan,
    Vwap,
}

impl Native {
    pub fn stateful(self) -> bool {
        (self as u16) >= (Native::Sma as u16)
    }
}

#[derive(Debug, Clone)]
pub enum Ex {
    Const(V),
    Bar(Field),
    BarHist(Field, Box<Ex>),
    Builtin(BuiltinVar),
    Global(Slot),
    GlobalHist(Slot, Box<Ex>),
    Local(Slot),
    LocalHist(Slot, Box<Ex>),
    Input(u32),
    Source(u32),
    SourceHist(u32, Box<Ex>),
    /// History of an arbitrary expression, recorded each time this site evaluates.
    ExprHist {
        site: u32,
        expr: Box<Ex>,
        offset: Box<Ex>,
    },
    Unary(UnOp, Box<Ex>),
    /// `bool`: integer division truncates (v5 `const int / const int`).
    Binary(BinOp, Box<Ex>, Box<Ex>, bool),
    Ternary(Box<Ex>, Box<Ex>, Box<Ex>),
    Call {
        func: u32,
        site: u32,
        args: Vec<Ex>,
    },
    Native {
        f: Native,
        site: u32,
        args: Vec<Option<Ex>>,
    },
    Tuple(Vec<Ex>),
    /// Field of a user-defined type object or `chart.point`.
    Field(Box<Ex>, Arc<str>),
    /// A namespace object function (`array.push(a, x)`, `line.new(...)`).
    Obj {
        f: F,
        args: Vec<Option<Ex>>,
        /// The `chart.point` overload's binding of the same call, when it has one.
        point_args: Option<Vec<Option<Ex>>>,
    },
    /// `value.name(args)`: resolved by the receiver's kind when it runs.
    Method {
        recv: Box<Ex>,
        name: Arc<str>,
        args: Vec<Ex>,
        targets: Vec<MethodTarget>,
    },
    NewStruct {
        ty: u32,
        args: Vec<Option<Ex>>,
    },
    /// `timeframe.in_seconds(tf)` / `timeframe.from_seconds(s)`.
    TfSeconds(Option<Box<Ex>>),
    TfFromSeconds(Box<Ex>),
    /// `request.security` / `request.security_lower_tf`: the expression is
    /// `Program::securities[site]`, run in its own context on the other bars.
    Security {
        site: u32,
        sym: Box<Ex>,
        tf: Box<Ex>,
        gaps: bool,
        lookahead: bool,
    },
    Strategy {
        op: super::strategy::Op,
        args: Vec<Option<Ex>>,
    },
    StrategyVar(super::strategy::Var),
    ForIn {
        index: Option<Target>,
        item: Target,
        iterable: Box<Ex>,
        body: Body,
    },
    If {
        cond: Box<Ex>,
        then: Body,
        otherwise: Option<Body>,
    },
    Switch {
        subject: Option<Box<Ex>>,
        cases: Vec<(Option<Ex>, Body)>,
    },
    For {
        var: Target,
        from: Box<Ex>,
        to: Box<Ex>,
        step: Option<Box<Ex>>,
        body: Body,
    },
    While {
        cond: Box<Ex>,
        body: Body,
    },
}

/// One way to run `value.name(...)`: `map[p]` is the argument feeding parameter `p`
/// (0 = the receiver, i + 1 = the i-th written argument).
#[derive(Debug, Clone)]
pub struct MethodTarget {
    pub kind: Kind,
    pub call: MethodCall,
}

#[derive(Debug, Clone)]
pub enum MethodCall {
    User {
        func: u32,
        site: u32,
        map: Vec<Option<usize>>,
    },
    Obj {
        f: F,
        map: Vec<Option<usize>>,
        point_map: Option<Vec<Option<usize>>>,
    },
}

#[derive(Debug, Clone)]
pub struct SecuritySpec {
    pub expr: Ex,
    /// The function whose layout the expression's sites belong to (None = top level).
    pub owner: Option<u32>,
    /// Top-level statements the expression depends on, in order.
    pub slice: Vec<u32>,
    pub before: usize,
    /// `request.security_lower_tf`: an array of every intrabar value.
    pub lower: bool,
}

#[derive(Debug, Clone)]
pub struct TypeDef {
    pub name: String,
    pub fields: Vec<(String, Option<Ex>)>,
}

/// A variable a statement writes: a global slot or a slot of the current function.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Global(Slot),
    Local(Slot),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Coerce {
    None,
    Int,
    Float,
    Bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Location {
    AboveBar,
    BelowBar,
    Absolute,
}

#[derive(Debug, Clone)]
pub enum St {
    Decl {
        target: Target,
        value: Ex,
        coerce: Coerce,
    },
    VarDecl {
        target: Target,
        value: Ex,
        coerce: Coerce,
    },
    TupleDecl {
        targets: Vec<Target>,
        value: Ex,
    },
    Assign {
        target: Target,
        op: AssignOp,
        value: Ex,
    },
    Expr(Ex),
    AssignField {
        obj: Ex,
        field: Arc<str>,
        op: AssignOp,
        value: Ex,
    },
    Break,
    Continue,
    Plot {
        index: u32,
        value: Ex,
        color: Option<Ex>,
    },
    Background {
        index: u32,
        color: Ex,
        offset: i32,
    },
    /// `alertcondition(cond, title, message)` (cond is Some) or `alert(message, freq)`.
    Alert {
        index: u32,
        cond: Option<Ex>,
        message: Ex,
        close_only: bool,
    },
    Shape {
        index: u32,
        series: Ex,
        location: Location,
        color: Option<Ex>,
        text: Option<String>,
    },
}

#[derive(Debug, Clone, Default)]
pub struct Body {
    pub stmts: Vec<St>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum History {
    None,
    Fixed(usize),
    Dynamic,
}

impl History {
    pub fn merge(self, other: History) -> History {
        match (self, other) {
            (History::Dynamic, _) | (_, History::Dynamic) => History::Dynamic,
            (History::Fixed(a), History::Fixed(b)) => History::Fixed(a.max(b)),
            (History::None, other) | (other, History::None) => other,
        }
    }

    pub fn capacity(self, max_bars_back: usize) -> usize {
        match self {
            History::None => 0,
            History::Fixed(n) => n + 1,
            History::Dynamic => max_bars_back + 1,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SlotMeta {
    pub name: String,
    pub history: History,
    pub varip: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Layout {
    pub slots: Vec<SlotMeta>,
    pub n_ta: u32,
    /// Function index of each call site.
    pub calls: Vec<u32>,
    pub hist: Vec<History>,
}

#[derive(Debug, Clone)]
pub struct Func {
    pub name: String,
    pub params: Vec<Slot>,
    pub defaults: Vec<Option<Ex>>,
    pub layout: Layout,
    pub body: Body,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputKind {
    Int,
    Float,
    Bool,
    Str,
    Color,
    Source,
}

#[derive(Debug, Clone)]
pub struct InputSpec {
    pub kind: InputKind,
    pub default: V,
    pub title: String,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub step: Option<f64>,
    pub options: Vec<V>,
    pub group: Option<String>,
    pub tooltip: Option<String>,
    pub inline: Option<String>,
    /// Source inputs: the chart field of the default (`close`, `hl2`, ...).
    pub source_field: Option<Field>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlotKind {
    Line,
    Step,
    Histogram,
    Columns,
    Area,
    Circles,
    Cross,
}

#[derive(Debug, Clone)]
pub struct PlotSpec {
    pub id: String,
    pub title: String,
    pub kind: PlotKind,
    pub width: f32,
    pub color: Option<u32>,
    pub offset: i32,
    pub hidden: bool,
    pub hline: Option<&'static str>,
    pub precision: Option<u8>,
    /// Line style of the slot: "solid", "dotted" or "dashed".
    pub dash: &'static str,
}

#[derive(Debug, Clone)]
pub struct FillSpec {
    pub upper: String,
    pub lower: String,
    pub color: Option<u32>,
    pub title: String,
}

#[derive(Debug, Clone)]
pub struct Program {
    pub version: u8,
    pub title: String,
    pub short_title: Option<String>,
    pub overlay: bool,
    pub precision: Option<u8>,
    pub volume_format: bool,
    pub max_bars_back: usize,
    pub globals: Vec<SlotMeta>,
    pub root: Layout,
    pub funcs: Vec<Func>,
    pub top: Body,
    pub inputs: Vec<InputSpec>,
    pub plots: Vec<PlotSpec>,
    pub fills: Vec<FillSpec>,
    pub backgrounds: u32,
    pub shapes: u32,
    pub bar_history: History,
    pub uses_wick: bool,
    pub source_history: Vec<History>,
    /// Largest literal length passed to a windowed builtin, for warmup planning.
    pub max_length: usize,
    pub types: Vec<TypeDef>,
    pub securities: Vec<SecuritySpec>,
    pub strategy: Option<super::strategy::StrategySpec>,
    pub max_lines: usize,
    pub max_labels: usize,
    pub max_boxes: usize,
    pub max_polylines: usize,
}
