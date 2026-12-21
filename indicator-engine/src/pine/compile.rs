//! Resolve a Pine syntax tree into the executable [`Program`].

use super::PineError;
use super::ast::*;
use super::ir::*;
use super::objects::{self, Kind, POINT_TYPE};
use super::value::{V, named_color, with_transparency};
use crate::diagnostics::Span;
use std::collections::HashMap;
use std::sync::Arc;

const DEFAULT_PLOT_COLOR: u32 = 0xff29_62ff;
const DEFAULT_HLINE_COLOR: u32 = 0xff78_7b86;
pub const DEFAULT_MAX_BARS_BACK: usize = 5000;

pub struct Compiler {
    pub version: u8,
    errors: Vec<PineError>,
    globals: Vec<SlotMeta>,
    global_scopes: Vec<HashMap<String, Slot>>,
    func: Option<FnCtx>,
    root: Layout,
    funcs: Vec<Func>,
    func_names: HashMap<String, u32>,
    plot_refs: HashMap<String, u32>,
    consts: HashMap<String, V>,
    local_depth: usize,
    inputs: Vec<InputSpec>,
    plots: Vec<PlotSpec>,
    fills: Vec<FillSpec>,
    backgrounds: u32,
    shapes: u32,
    alerts: u32,
    bar_history: History,
    uses_wick: bool,
    source_history: Vec<History>,
    max_length: usize,
    header: Option<Header>,
    types: Vec<TypeDef>,
    type_names: HashMap<String, u32>,
    enums: HashMap<String, Vec<String>>,
    /// User methods by name: (function, kind of its first parameter).
    methods: HashMap<String, Vec<(u32, Kind)>>,
    securities: Vec<SecuritySpec>,
    strategy: Option<super::strategy::StrategySpec>,
    /// Index of the top-level statement being compiled.
    top_index: usize,
}

struct FnCtx {
    layout: Layout,
    scopes: Vec<HashMap<String, Slot>>,
}

struct Header {
    title: String,
    short_title: Option<String>,
    overlay: bool,
    precision: Option<u8>,
    volume_format: bool,
    max_bars_back: usize,
    max_lines: usize,
    max_labels: usize,
    max_boxes: usize,
    max_polylines: usize,
}

type Res<T> = Result<T, PineError>;

fn err<T>(span: Span, message: impl Into<String>) -> Res<T> {
    Err(PineError::new(span, message))
}

/// Argument binding by Pine's positional order and parameter names.
fn bind<'a>(
    args: &'a [Arg],
    names: &[&str],
    callee: &str,
    span: Span,
) -> Res<Vec<Option<&'a Expr>>> {
    let mut bound: Vec<Option<&Expr>> = vec![None; names.len()];
    let mut position = 0;
    for arg in args {
        match &arg.name {
            None => {
                if position >= names.len() {
                    return err(arg.value.span, format!("too many arguments for {callee}()"));
                }
                bound[position] = Some(&arg.value);
                position += 1;
            }
            Some(name) => {
                let Some(index) = names.iter().position(|candidate| candidate == name) else {
                    return err(
                        arg.value.span,
                        format!("{callee}() has no argument named '{name}'"),
                    );
                };
                bound[index] = Some(&arg.value);
            }
        }
    }
    let _ = span;
    Ok(bound)
}

fn field_of(name: &str) -> Option<Field> {
    Some(match name {
        "open" => Field::Open,
        "high" => Field::High,
        "low" => Field::Low,
        "close" => Field::Close,
        "fp_lower_delta" => Field::Wick(0),
        "fp_upper_delta" => Field::Wick(1),
        "fp_lower_count" => Field::Wick(2),
        "fp_upper_count" => Field::Wick(3),
        "fp_lower_width" => Field::Wick(4),
        "fp_upper_width" => Field::Wick(5),
        "fp_body" => Field::Wick(6),
        "fp_ready" => Field::Wick(7),
        "fp_ratio" => Field::Wick(8),
        "fp_minute_poc" => Field::Wick(9),
        "fp_first_id" => Field::Wick(10),
        "gp_ir" => Field::Wick(12),
        "gp_shake" => Field::Wick(13),
        "gp_multi" => Field::Wick(14),
        "gp_tight" => Field::Wick(15),
        "gp_sweep" => Field::Wick(16),
        "gp_offset" => Field::Wick(17),
        "fp_last_id" => Field::Wick(11),
        "volume" => Field::Volume,
        "time" => Field::Time,
        "hl2" => Field::Hl2,
        "hlc3" => Field::Hlc3,
        "ohlc4" => Field::Ohlc4,
        "hlcc4" => Field::Hlcc4,
        "bar_index" => Field::BarIndex,
        _ => return None,
    })
}

const ENUM_PREFIXES: [&str; 31] = [
    "plot.linestyle_",
    "dividends.",
    "earnings.",
    "strategy.long",
    "strategy.short",
    "strategy.fixed",
    "strategy.cash",
    "strategy.percent_of_equity",
    "strategy.commission.",
    "plot.style_",
    "shape.",
    "location.",
    "size.",
    "hline.style_",
    "display.",
    "format.",
    "position.",
    "scale.",
    "xloc.",
    "yloc.",
    "text.",
    "font.",
    "extend.",
    "line.style_",
    "label.style_",
    "order.",
    "currency.",
    "adjustment.",
    "barmerge.",
    "session.",
    "alert.freq_",
];

fn native_signature(name: &str) -> Option<(Native, &'static [&'static str])> {
    use Native::*;
    const SRC_LEN: &[&str] = &["source", "length"];
    const ONE: &[&str] = &["number"];
    Some(match name {
        "na" => (Na, &["x"]),
        "nz" => (Nz, &["source", "replacement"]),
        "int" => (ToInt, &["x"]),
        "float" => (ToFloat, &["x"]),
        "math.abs" => (Abs, ONE),
        "math.ceil" => (Ceil, ONE),
        "math.floor" => (Floor, ONE),
        "math.round" => (Round, &["number", "precision"]),
        "math.sqrt" => (Sqrt, ONE),
        "math.pow" => (Pow, &["base", "exponent"]),
        "math.log" => (Log, ONE),
        "math.log10" => (Log10, ONE),
        "math.exp" => (Exp, ONE),
        "math.sign" => (Sign, ONE),
        "math.sin" => (Sin, &["angle"]),
        "math.cos" => (Cos, &["angle"]),
        "math.tan" => (Tan, &["angle"]),
        "math.asin" => (Asin, &["angle"]),
        "math.acos" => (Acos, &["angle"]),
        "math.atan" => (Atan, &["angle"]),
        "math.todegrees" => (ToDegrees, &["radians"]),
        "math.toradians" => (ToRadians, &["degrees"]),
        "math.round_to_mintick" => (RoundToMintick, ONE),
        "color.new" => (ColorNew, &["color", "transp"]),
        "color.rgb" => (ColorRgb, &["red", "green", "blue", "transp"]),
        "color.r" => (ColorR, &["color"]),
        "color.g" => (ColorG, &["color"]),
        "color.b" => (ColorB, &["color"]),
        "color.t" => (ColorT, &["color"]),
        "color.from_gradient" => (
            ColorFromGradient,
            &[
                "value",
                "bottom_value",
                "top_value",
                "bottom_color",
                "top_color",
            ],
        ),
        "str.tostring" => (StrToString, &["value", "format"]),
        "str.tonumber" => (StrToNumber, &["string"]),
        "str.length" => (StrLength, &["string"]),
        "str.contains" => (StrContains, &["source", "str"]),
        "str.upper" => (StrUpper, &["source"]),
        "str.lower" => (StrLower, &["source"]),
        "str.replace_all" => (StrReplaceAll, &["source", "target", "replacement"]),
        "str.substring" => (StrSubstring, &["source", "begin_pos", "end_pos"]),
        "str.startswith" => (StrStartsWith, &["source", "str"]),
        "str.endswith" => (StrEndsWith, &["source", "str"]),
        "year" => (TimeYear, &["time", "timezone"]),
        "month" => (TimeMonth, &["time", "timezone"]),
        "dayofmonth" => (TimeDayOfMonth, &["time", "timezone"]),
        "dayofweek" => (TimeDayOfWeek, &["time", "timezone"]),
        "hour" => (TimeHour, &["time", "timezone"]),
        "minute" => (TimeMinute, &["time", "timezone"]),
        "second" => (TimeSecond, &["time", "timezone"]),
        "weekofyear" => (TimeWeekOfYear, &["time", "timezone"]),
        "runtime.error" => (RuntimeError, &["message"]),
        "ta.sma" => (Sma, SRC_LEN),
        "ta.ema" => (Ema, SRC_LEN),
        "ta.rma" => (Rma, SRC_LEN),
        "ta.wma" => (Wma, SRC_LEN),
        "ta.vwma" => (Vwma, SRC_LEN),
        "ta.swma" => (Swma, &["source"]),
        "ta.alma" => (Alma, &["series", "length", "offset", "sigma", "floor"]),
        "ta.stdev" => (Stdev, &["source", "length", "biased"]),
        "ta.variance" => (Variance, &["source", "length", "biased"]),
        "ta.dev" => (Dev, SRC_LEN),
        "math.sum" => (Sum, SRC_LEN),
        "ta.cum" => (Cum, &["source"]),
        "ta.change" => (Change, SRC_LEN),
        "ta.roc" => (Roc, SRC_LEN),
        "ta.crossover" => (Crossover, &["source1", "source2"]),
        "ta.crossunder" => (Crossunder, &["source1", "source2"]),
        "ta.cross" => (Cross, &["source1", "source2"]),
        "ta.valuewhen" => (ValueWhen, &["condition", "source", "occurrence"]),
        "ta.barssince" => (BarsSince, &["condition"]),
        "ta.linreg" => (Linreg, &["source", "length", "offset"]),
        "ta.percentrank" => (PercentRank, SRC_LEN),
        "ta.median" => (Median, SRC_LEN),
        "ta.rising" => (Rising, SRC_LEN),
        "ta.falling" => (Falling, SRC_LEN),
        "ta.correlation" => (Correlation, &["source1", "source2", "length"]),
        "ta.tr" => (Tr, &["handle_na"]),
        "fixnan" => (Fixnan, &["source"]),
        _ => return None,
    })
}

fn variadic_native(name: &str) -> Option<Native> {
    Some(match name {
        "math.max" => Native::Max,
        "math.min" => Native::Min,
        "math.avg" => Native::Avg,
        "str.format" => Native::StrFormat,
        _ => return None,
    })
}

fn prelude_alias(name: &str) -> Option<&'static str> {
    Some(match name {
        "ta.rsi" => "__ta_rsi",
        "ta.macd" => "__ta_macd",
        "ta.bb" => "__ta_bb",
        "ta.kc" => "__ta_kc",
        "ta.stoch" => "__ta_stoch",
        "ta.cci" => "__ta_cci",
        "ta.mfi" => "__ta_mfi",
        "ta.atr" => "__ta_atr",
        "ta.supertrend" => "__ta_supertrend",
        "ta.dmi" => "__ta_dmi",
        "ta.sar" => "__ta_sar",
        "ta.hma" => "__ta_hma",
        "ta.wpr" => "__ta_wpr",
        "ta.cmo" => "__ta_cmo",
        "ta.tsi" => "__ta_tsi",
        "ta.cog" => "__ta_cog",
        "ta.mom" => "__ta_mom",
        "ta.range" => "__ta_range",
        _ => return None,
    })
}

fn unsupported_namespace(name: &str) -> Option<&'static str> {
    let prefix = name.split('.').next().unwrap_or("");
    Some(match prefix {
        "request" => "only request.security and request.security_lower_tf are supported",
        "strategy" => "strategies (strategy.*) are not supported; only indicator() scripts run",
        "line" | "label" | "box" | "table" | "linefill" | "polyline" | "array" | "matrix"
        | "map" => "this function does not exist",
        "chart" => "this chart.* field is not supported yet",
        "ticker" => "ticker.* is not supported yet",
        "timeframe" => "this timeframe.* field is not supported yet",
        "syminfo" => "this syminfo.* field is not supported yet",
        "session" => "session.* is not supported yet",
        _ => return None,
    })
}

impl Compiler {
    pub fn new(version: u8) -> Self {
        Self {
            version,
            errors: Vec::new(),
            globals: Vec::new(),
            global_scopes: vec![HashMap::new()],
            func: None,
            root: Layout::default(),
            funcs: Vec::new(),
            func_names: HashMap::new(),
            plot_refs: HashMap::new(),
            consts: HashMap::new(),
            local_depth: 0,
            inputs: Vec::new(),
            plots: Vec::new(),
            fills: Vec::new(),
            backgrounds: 0,
            shapes: 0,
            alerts: 0,
            bar_history: History::Fixed(2),
            uses_wick: false,
            source_history: Vec::new(),
            max_length: 0,
            header: None,
            types: Vec::new(),
            type_names: HashMap::new(),
            enums: HashMap::new(),
            methods: HashMap::new(),
            securities: Vec::new(),
            strategy: None,
            top_index: 0,
        }
    }

    /// Compile the prelude's function definitions (no top-level code).
    pub fn prelude(&mut self, block: &Block) -> Res<()> {
        for statement in block {
            self.statement(statement)?;
        }
        Ok(())
    }

    pub fn finish(mut self, block: &Block) -> Result<Program, Vec<PineError>> {
        let mut top = Body::default();
        for statement in block {
            self.top_index = top.stmts.len();
            match self.statement(statement) {
                Ok(Some(st)) => top.stmts.push(st),
                Ok(None) => {}
                Err(error) => self.errors.push(error),
            }
        }
        if self.header.is_none() && self.errors.is_empty() {
            self.errors.push(PineError::new(
                Span::new(0, 0),
                "the script must declare indicator(...)",
            ));
        }
        if !self.errors.is_empty() {
            return Err(self.errors);
        }
        let header = self.header.expect("checked");
        let func_reads = super::deps::function_reads(&self.funcs);
        for spec in &mut self.securities {
            spec.slice = super::deps::slice(&top.stmts, spec.before, &spec.expr, &func_reads);
        }
        Ok(Program {
            version: self.version,
            title: header.title,
            short_title: header.short_title,
            overlay: header.overlay,
            precision: header.precision,
            volume_format: header.volume_format,
            max_bars_back: header.max_bars_back,
            globals: self.globals,
            root: self.root,
            funcs: self.funcs,
            top,
            inputs: self.inputs,
            plots: self.plots,
            fills: self.fills,
            backgrounds: self.backgrounds,
            shapes: self.shapes,
            bar_history: self.bar_history,
            uses_wick: self.uses_wick,
            source_history: self.source_history,
            max_length: self.max_length,
            types: self.types,
            securities: self.securities,
            strategy: self.strategy,
            max_lines: header.max_lines,
            max_labels: header.max_labels,
            max_boxes: header.max_boxes,
            max_polylines: header.max_polylines,
        })
    }

    // ----- scopes -----

    fn layout(&mut self) -> &mut Layout {
        match &mut self.func {
            Some(ctx) => &mut ctx.layout,
            None => &mut self.root,
        }
    }

    fn push_scope(&mut self) {
        match &mut self.func {
            Some(ctx) => ctx.scopes.push(HashMap::new()),
            None => self.global_scopes.push(HashMap::new()),
        }
        self.local_depth += 1;
    }

    fn pop_scope(&mut self) {
        match &mut self.func {
            Some(ctx) => {
                ctx.scopes.pop();
            }
            None => {
                self.global_scopes.pop();
            }
        }
        self.local_depth -= 1;
    }

    fn lookup(&self, name: &str) -> Option<Target> {
        if let Some(ctx) = &self.func {
            for scope in ctx.scopes.iter().rev() {
                if let Some(slot) = scope.get(name) {
                    return Some(Target::Local(*slot));
                }
            }
        }
        for scope in self.global_scopes.iter().rev() {
            if let Some(slot) = scope.get(name) {
                return Some(Target::Global(*slot));
            }
        }
        None
    }

    fn declare(&mut self, name: &str, varip: bool) -> Target {
        let meta = SlotMeta {
            name: name.to_owned(),
            history: History::None,
            varip,
        };
        match &mut self.func {
            Some(ctx) => {
                let slot = ctx.layout.slots.len() as Slot;
                ctx.layout.slots.push(meta);
                ctx.scopes
                    .last_mut()
                    .expect("scope")
                    .insert(name.to_owned(), slot);
                Target::Local(slot)
            }
            None => {
                let slot = self.globals.len() as Slot;
                self.globals.push(meta);
                self.global_scopes
                    .last_mut()
                    .expect("scope")
                    .insert(name.to_owned(), slot);
                Target::Global(slot)
            }
        }
    }

    fn mark_history(&mut self, target: Target, history: History) {
        let meta = match target {
            Target::Global(slot) => &mut self.globals[slot as usize],
            Target::Local(slot) => {
                &mut self.func.as_mut().expect("in function").layout.slots[slot as usize]
            }
        };
        meta.history = meta.history.merge(history);
    }

    fn new_ta_site(&mut self) -> u32 {
        let layout = self.layout();
        layout.n_ta += 1;
        layout.n_ta - 1
    }

    fn is_global_scope(&self) -> bool {
        self.func.is_none() && self.local_depth == 0
    }

    // ----- constant evaluation -----

    /// Evaluate a compile-time constant (literals, constant variables,
    /// colour constants, input defaults).
    pub fn const_eval(&self, expr: &Expr) -> Option<V> {
        match &expr.kind {
            ExprKind::Int(v) => Some(V::Int(*v)),
            ExprKind::Float(v) => Some(V::Float(*v)),
            ExprKind::Bool(v) => Some(V::Bool(*v)),
            ExprKind::Str(v) => Some(V::str(v)),
            ExprKind::Color(v) => Some(V::Color(*v)),
            ExprKind::Name(name) => {
                if name == "na" {
                    return Some(V::Na);
                }
                if self.lookup(name).is_some() {
                    return self.consts.get(name).cloned();
                }
                if let Some(color) = name.strip_prefix("color.").and_then(named_color) {
                    return Some(V::Color(color));
                }
                match name.as_str() {
                    "math.pi" => return Some(V::Float(std::f64::consts::PI)),
                    "math.e" => return Some(V::Float(std::f64::consts::E)),
                    "math.phi" => return Some(V::Float(1.618_033_988_749_895)),
                    "math.rphi" => return Some(V::Float(0.618_033_988_749_895)),
                    _ => {}
                }
                if let Some(day) = name.strip_prefix("dayofweek.") {
                    let index = [
                        "sunday",
                        "monday",
                        "tuesday",
                        "wednesday",
                        "thursday",
                        "friday",
                        "saturday",
                    ]
                    .iter()
                    .position(|candidate| *candidate == day)?;
                    return Some(V::Int(index as i64 + 1));
                }
                if ENUM_PREFIXES.iter().any(|prefix| name.starts_with(prefix)) {
                    return Some(V::str(name));
                }
                None
            }
            ExprKind::Unary(op, inner) => {
                let value = self.const_eval(inner)?;
                match (op, value) {
                    (UnOp::Neg, V::Int(v)) => Some(V::Int(-v)),
                    (UnOp::Neg, V::Float(v)) => Some(V::Float(-v)),
                    (UnOp::Plus, value) => Some(value),
                    (UnOp::Not, V::Bool(v)) => Some(V::Bool(!v)),
                    _ => None,
                }
            }
            ExprKind::Binary(op, left, right) => {
                let left = self.const_eval(left)?;
                let right = self.const_eval(right)?;
                const_binary(*op, &left, &right, self.version)
            }
            ExprKind::Ternary(cond, then, otherwise) => {
                if self.const_eval(cond)?.truthy() {
                    self.const_eval(then)
                } else {
                    self.const_eval(otherwise)
                }
            }
            ExprKind::Call { callee, args, .. } => match callee.as_str() {
                "color.new" => {
                    let bound = bind(args, &["color", "transp"], callee, expr.span).ok()?;
                    let color = self.const_eval(bound[0]?)?.color()?;
                    let transp =
                        bound[1].map_or(Some(0.0), |e| self.const_eval(e).map(|v| v.f()))?;
                    Some(V::Color(with_transparency(color, transp)))
                }
                "color.rgb" => {
                    let bound =
                        bind(args, &["red", "green", "blue", "transp"], callee, expr.span).ok()?;
                    let channel = |index: usize| -> Option<u32> {
                        Some(
                            self.const_eval(bound[index]?)?
                                .f()
                                .clamp(0.0, 255.0)
                                .round() as u32,
                        )
                    };
                    let rgb = (channel(0)? << 16) | (channel(1)? << 8) | channel(2)?;
                    let transp =
                        bound[3].map_or(Some(0.0), |e| self.const_eval(e).map(|v| v.f()))?;
                    Some(V::Color(with_transparency(rgb, transp)))
                }
                "input" | "input.int" | "input.float" | "input.bool" | "input.string"
                | "input.color" | "input.price" => {
                    let bound = bind(args, &["defval"], callee, expr.span).unwrap_or_default();
                    let value = args
                        .iter()
                        .find(|arg| arg.name.as_deref() == Some("defval"))
                        .map(|arg| &arg.value)
                        .or(bound.first().copied().flatten())
                        .or(args.first().map(|arg| &arg.value))?;
                    self.const_eval(value)
                }
                _ => None,
            },
            _ => None,
        }
    }

    fn const_string(&self, expr: Option<&Expr>, what: &str) -> Res<Option<String>> {
        let Some(expr) = expr else { return Ok(None) };
        match self.const_eval(expr) {
            Some(V::Str(text)) => Ok(Some(text.to_string())),
            Some(V::Na) => Ok(None),
            _ => err(expr.span, format!("{what} must be a constant string")),
        }
    }

    fn const_number(&self, expr: Option<&Expr>, what: &str) -> Res<Option<f64>> {
        let Some(expr) = expr else { return Ok(None) };
        match self.const_eval(expr) {
            Some(V::Int(v)) => Ok(Some(v as f64)),
            Some(V::Float(v)) => Ok(Some(v)),
            Some(V::Na) => Ok(None),
            _ => err(expr.span, format!("{what} must be a constant number")),
        }
    }

    fn const_bool(&self, expr: Option<&Expr>, what: &str) -> Res<Option<bool>> {
        let Some(expr) = expr else { return Ok(None) };
        match self.const_eval(expr) {
            Some(V::Bool(v)) => Ok(Some(v)),
            _ => err(expr.span, format!("{what} must be a constant true/false")),
        }
    }

    fn is_const_int(&self, expr: &Expr) -> bool {
        matches!(self.const_eval(expr), Some(V::Int(_)))
    }

    // ----- statements -----

    fn block(&mut self, block: &Block) -> Res<Body> {
        self.push_scope();
        let mut body = Body::default();
        let result = (|| {
            for statement in block {
                if let Some(st) = self.statement(statement)? {
                    body.stmts.push(st);
                }
            }
            Ok(())
        })();
        self.pop_scope();
        result.map(|()| body)
    }

    fn coerce_of(&self, ty: Option<&str>, span: Span) -> Res<Coerce> {
        let Some(ty) = ty else {
            return Ok(Coerce::None);
        };
        Ok(match ty {
            "int" => Coerce::Int,
            "float" => Coerce::Float,
            "bool" => Coerce::Bool,
            "color" | "string" => Coerce::None,
            other => {
                let base = other.split(['<', '[']).next().unwrap_or(other);
                let known = matches!(
                    base,
                    "line"
                        | "label"
                        | "box"
                        | "table"
                        | "linefill"
                        | "polyline"
                        | "chart.point"
                        | "array"
                        | "matrix"
                        | "map"
                ) || other.ends_with("[]")
                    || self.type_names.contains_key(base)
                    || self.enums.contains_key(base);
                if !known {
                    return err(span, format!("unknown type '{other}'"));
                }
                Coerce::None
            }
        })
    }

    fn statement(&mut self, statement: &Stmt) -> Res<Option<St>> {
        let span = statement.span;
        match &statement.kind {
            StmtKind::Unsupported(feature) => err(span, format!("{feature} is not supported yet")),
            StmtKind::AssignTarget { target, op, value } => {
                let (obj, field) = match &target.kind {
                    ExprKind::Name(path) if path.contains('.') => {
                        let (head, field) = path.rsplit_once('.').expect("dotted");
                        (self.name(head, target.span)?, field.to_owned())
                    }
                    ExprKind::Member(base, field) => (self.expr(base)?, field.clone()),
                    _ => return err(span, "only variables and object fields can be assigned"),
                };
                let value = self.expr(value)?;
                Ok(Some(St::AssignField {
                    obj,
                    field: Arc::from(field.as_str()),
                    op: *op,
                    value,
                }))
            }
            StmtKind::TypeDef { name, fields } => {
                if self.func.is_some() || self.local_depth > 0 {
                    return err(span, "types must be declared at the top level");
                }
                let id = self.types.len() as u32;
                self.type_names.insert(name.clone(), id);
                let mut compiled = Vec::new();
                for field in fields {
                    self.coerce_of(Some(field.ty.as_str()).filter(|t| !t.is_empty()), span)?;
                    let default = field.default.as_ref().map(|e| self.expr(e)).transpose()?;
                    compiled.push((field.name.clone(), default));
                }
                self.types.push(TypeDef {
                    name: name.clone(),
                    fields: compiled,
                });
                Ok(None)
            }
            StmtKind::EnumDef { name, members } => {
                self.enums.insert(
                    name.clone(),
                    members.iter().map(|(m, _)| m.clone()).collect(),
                );
                Ok(None)
            }
            StmtKind::Break => Ok(Some(St::Break)),
            StmtKind::Continue => Ok(Some(St::Continue)),
            StmtKind::FuncDef {
                name,
                params,
                body,
                method,
            } => {
                if self.func.is_some() || self.local_depth > 0 {
                    return err(span, "functions must be declared at the top level");
                }
                if *method {
                    let Some(first) = params.first() else {
                        return err(
                            span,
                            "a method needs a first parameter (the object it works on)",
                        );
                    };
                    let ty = first.ty.clone().unwrap_or_default();
                    let types = &self.type_names;
                    let Some(kind) = Kind::of_type(&ty, |n| types.get(n).copied()) else {
                        return err(
                            span,
                            format!("unknown type '{ty}' for the method's first parameter"),
                        );
                    };
                    let func = self.function(
                        &format!("__method_{name}_{}", self.funcs.len()),
                        params,
                        body,
                        span,
                    )?;
                    self.methods
                        .entry(name.clone())
                        .or_default()
                        .push((func, kind));
                    return Ok(None);
                }
                self.function(name, params, body, span)?;
                Ok(None)
            }
            StmtKind::Decl {
                mode,
                ty,
                name,
                value,
            } => {
                if let ExprKind::Call { callee, args, .. } = &value.kind
                    && matches!(callee.as_str(), "plot" | "hline")
                {
                    if *mode != DeclMode::Plain {
                        return err(span, "plot handles cannot be var");
                    }
                    let (st, index) = self.output_plot(callee, args, value.span)?;
                    self.plot_refs.insert(name.clone(), index);
                    return Ok(Some(st));
                }
                let coerce = self.coerce_of(ty.as_deref(), span)?;
                let ex = self.expr(value)?;
                if *mode == DeclMode::Varip && self.func.is_some() {
                    return err(span, "varip inside functions is not supported yet");
                }
                let target = self.declare(name, *mode == DeclMode::Varip);
                if self.func.is_none() && self.local_depth == 0 {
                    match (*mode, self.const_eval(value)) {
                        (DeclMode::Plain, Some(v)) if !matches!(v, V::Na) => {
                            self.consts.insert(name.clone(), v);
                        }
                        _ => {
                            self.consts.remove(name);
                        }
                    }
                } else {
                    self.consts.remove(name);
                }
                Ok(Some(match mode {
                    DeclMode::Plain => St::Decl {
                        target,
                        value: ex,
                        coerce,
                    },
                    DeclMode::Var | DeclMode::Varip => St::VarDecl {
                        target,
                        value: ex,
                        coerce,
                    },
                }))
            }
            StmtKind::TupleDecl { names, value } => {
                let ex = self.expr(value)?;
                let targets = names.iter().map(|name| self.declare(name, false)).collect();
                for name in names {
                    self.consts.remove(name);
                }
                Ok(Some(St::TupleDecl { targets, value: ex }))
            }
            StmtKind::Assign { name, op, value } => {
                let Some(target) = self.lookup(name) else {
                    return err(span, format!("unknown variable '{name}'"));
                };
                if self.func.is_some() && matches!(target, Target::Global(_)) {
                    return err(
                        span,
                        format!("cannot modify global variable '{name}' inside a function"),
                    );
                }
                self.consts.remove(name);
                let ex = self.expr(value)?;
                Ok(Some(St::Assign {
                    target,
                    op: *op,
                    value: ex,
                }))
            }
            StmtKind::Expr(expr) => {
                if let ExprKind::Call { callee, args, .. } = &expr.kind
                    && let Some(st) = self.output_statement(callee, args, expr.span)?
                {
                    return Ok(st);
                }
                Ok(Some(St::Expr(self.expr(expr)?)))
            }
        }
    }

    fn function(&mut self, name: &str, params: &[Param], body: &Block, span: Span) -> Res<u32> {
        if self.func_names.contains_key(name) {
            return err(span, format!("function '{name}' is already defined"));
        }
        let mut ctx = FnCtx {
            layout: Layout::default(),
            scopes: vec![HashMap::new()],
        };
        let mut param_slots = Vec::new();
        for param in params {
            let slot = ctx.layout.slots.len() as Slot;
            ctx.layout.slots.push(SlotMeta {
                name: param.name.clone(),
                history: History::None,
                varip: false,
            });
            ctx.scopes[0].insert(param.name.clone(), slot);
            param_slots.push(slot);
        }
        let mut defaults = Vec::new();
        for param in params {
            defaults.push(match &param.default {
                Some(default) => Some(self.expr(default)?),
                None => None,
            });
        }
        let saved_depth = self.local_depth;
        self.local_depth = 0;
        self.func = Some(ctx);
        let compiled = (|| {
            let mut out = Body::default();
            for statement in body {
                if let Some(st) = self.statement(statement)? {
                    out.stmts.push(st);
                }
            }
            Ok(out)
        })();
        let ctx = self.func.take().expect("function context");
        self.local_depth = saved_depth;
        let body = compiled?;
        let index = self.funcs.len() as u32;
        self.funcs.push(Func {
            name: name.to_owned(),
            params: param_slots,
            defaults,
            layout: ctx.layout,
            body,
        });
        self.func_names.insert(name.to_owned(), index);
        Ok(index)
    }

    // ----- outputs -----

    fn require_global(&self, callee: &str, span: Span) -> Res<()> {
        if self.is_global_scope() {
            Ok(())
        } else {
            err(
                span,
                format!("{callee}() cannot be used in a local scope (functions, if/for blocks)"),
            )
        }
    }

    fn output_statement(
        &mut self,
        callee: &str,
        args: &[Arg],
        span: Span,
    ) -> Res<Option<Option<St>>> {
        match callee {
            "indicator" => {
                self.require_global(callee, span)?;
                self.header(args, span)?;
                Ok(Some(None))
            }
            "study" => err(
                span,
                "study() is Pine v4; convert the script to v5 in TradingView first",
            ),
            "strategy" => {
                self.require_global(callee, span)?;
                self.strategy_header(args, span)?;
                Ok(Some(None))
            }
            "library" => err(
                span,
                "libraries are not supported; paste an indicator() script",
            ),
            "plot" | "hline" => {
                let (st, _) = self.output_plot(callee, args, span)?;
                Ok(Some(Some(st)))
            }
            "fill" => {
                self.require_global(callee, span)?;
                self.fill(args, span)?;
                Ok(Some(None))
            }
            "bgcolor" => {
                self.require_global(callee, span)?;
                let bound = bind(
                    args,
                    &[
                        "color",
                        "offset",
                        "editable",
                        "show_last",
                        "title",
                        "display",
                        "force_overlay",
                    ],
                    callee,
                    span,
                )?;
                let Some(color) = bound[0] else {
                    return err(span, "bgcolor() needs a colour");
                };
                if self.const_bool(bound[6], "force_overlay")? == Some(true) {
                    return err(span, "force_overlay is not supported yet");
                }
                let color = self.expr(color)?;
                let offset = self.const_number(bound[1], "offset")?.unwrap_or(0.0) as i32;
                let index = self.backgrounds;
                self.backgrounds += 1;
                Ok(Some(Some(St::Background {
                    index,
                    color,
                    offset,
                })))
            }
            "plotshape" | "plotchar" => {
                self.require_global(callee, span)?;
                let names: &[&str] = if callee == "plotshape" {
                    &[
                        "series",
                        "title",
                        "style",
                        "location",
                        "color",
                        "offset",
                        "text",
                        "textcolor",
                        "editable",
                        "size",
                        "show_last",
                        "display",
                        "format",
                        "precision",
                        "force_overlay",
                    ]
                } else {
                    &[
                        "series",
                        "title",
                        "char",
                        "location",
                        "color",
                        "offset",
                        "text",
                        "textcolor",
                        "editable",
                        "size",
                        "show_last",
                        "display",
                        "format",
                        "precision",
                        "force_overlay",
                    ]
                };
                let bound = bind(args, names, callee, span)?;
                let Some(series) = bound[0] else {
                    return err(span, format!("{callee}() needs a series"));
                };
                if self.const_number(bound[5], "offset")?.unwrap_or(0.0) != 0.0 {
                    return err(span, format!("{callee}() offset is not supported yet"));
                }
                if self.const_bool(bound[14], "force_overlay")? == Some(true) {
                    return err(span, "force_overlay is not supported yet");
                }
                let location = match self.const_string(bound[3], "location")?.as_deref() {
                    None | Some("location.abovebar") => Location::AboveBar,
                    Some("location.belowbar") => Location::BelowBar,
                    Some("location.absolute") => Location::Absolute,
                    Some(other) => {
                        return err(
                            bound[3].map_or(span, |e| e.span),
                            format!(
                                "{other} is not supported yet (use abovebar, belowbar or absolute)"
                            ),
                        );
                    }
                };
                if location != Location::Absolute
                    && !self.header.as_ref().is_some_and(|h| h.overlay)
                {
                    return err(
                        bound[3].map_or(span, |e| e.span),
                        format!(
                            "{callee}() above/below the bar needs overlay = true; in a separate pane use location = location.absolute"
                        ),
                    );
                }
                let mut text = String::new();
                if callee == "plotchar"
                    && let Some(ch) = self.const_string(bound[2], "char")?
                {
                    text.push_str(&ch);
                }
                if let Some(extra) = self.const_string(bound[6], "text")? {
                    if !text.is_empty() && !extra.is_empty() {
                        text.push(' ');
                    }
                    text.push_str(&extra);
                }
                let series = self.expr(series)?;
                let color = bound[4].map(|e| self.expr(e)).transpose()?;
                let index = self.shapes;
                self.shapes += 1;
                Ok(Some(Some(St::Shape {
                    index,
                    series,
                    location,
                    color: Some(color.unwrap_or(Ex::Const(V::Color(DEFAULT_PLOT_COLOR)))),
                    text: (!text.is_empty()).then_some(text),
                })))
            }
            "alertcondition" => {
                let bound = bind(args, &["condition", "title", "message"], callee, span)?;
                let Some(cond) = bound[0] else {
                    return err(span, "alertcondition() needs a condition");
                };
                let title = self.const_string(bound[1], "title")?;
                let message = self.const_string(bound[2], "message")?;
                let text = match (title, message) {
                    (Some(t), Some(m)) if !m.is_empty() && m != t => format!("{t}: {m}"),
                    (Some(t), _) if !t.is_empty() => t,
                    (_, Some(m)) if !m.is_empty() => m,
                    _ => "Alert condition".to_owned(),
                };
                let cond = self.expr(cond)?;
                let index = self.alerts;
                self.alerts += 1;
                Ok(Some(Some(St::Alert {
                    index,
                    cond: Some(cond),
                    message: Ex::Const(V::Str(text.into())),
                    close_only: true,
                })))
            }
            "alert" => {
                let bound = bind(args, &["message", "freq"], callee, span)?;
                let Some(message) = bound[0] else {
                    return err(span, "alert() needs a message");
                };
                let close_only = match self.const_string(bound[1], "freq")?.as_deref() {
                    None | Some("alert.freq_once_per_bar") | Some("alert.freq_all") => false,
                    Some("alert.freq_once_per_bar_close") => true,
                    Some(other) => {
                        return err(span, format!("unknown alert frequency {other}"));
                    }
                };
                let message = self.expr(message)?;
                let index = self.alerts;
                self.alerts += 1;
                Ok(Some(Some(St::Alert {
                    index,
                    cond: None,
                    message,
                    close_only,
                })))
            }
            "max_bars_back" | "log.info" | "log.warning" | "log.error" => Ok(Some(None)),
            "barcolor" => err(span, "barcolor() is not supported yet"),
            "plotarrow" | "plotcandle" | "plotbar" => {
                err(span, format!("{callee}() is not supported yet"))
            }
            _ => Ok(None),
        }
    }

    fn strategy_header(&mut self, args: &[Arg], span: Span) -> Res<()> {
        use super::strategy::{CommissionType, QtyType, StrategySpec};
        let names = [
            "title",
            "shorttitle",
            "overlay",
            "format",
            "precision",
            "scale",
            "pyramiding",
            "calc_on_order_fills",
            "calc_on_every_tick",
            "max_bars_back",
            "backtest_fill_limits_assumption",
            "default_qty_type",
            "default_qty_value",
            "initial_capital",
            "currency",
            "slippage",
            "commission_type",
            "commission_value",
            "process_orders_on_close",
            "close_entries_rule",
            "margin_long",
            "margin_short",
            "explicit_plot_zorder",
            "max_lines_count",
            "max_labels_count",
            "max_boxes_count",
            "calc_bars_count",
            "risk_free_rate",
            "use_bar_magnifier",
            "fill_orders_on_standard_ohlc",
            "max_polylines_count",
            "dynamic_requests",
            "behind_chart",
        ];
        let bound = bind(args, &names, "strategy", span)?;
        // the indicator() header from the shared arguments
        let mut header_args: Vec<Arg> = Vec::new();
        for (index, name) in [
            "title",
            "shorttitle",
            "overlay",
            "format",
            "precision",
            "scale",
        ]
        .iter()
        .enumerate()
        {
            if let Some(expr) = bound[index] {
                header_args.push(Arg {
                    name: Some((*name).to_owned()),
                    value: expr.clone(),
                });
            }
        }
        for (index, name) in [
            (9, "max_bars_back"),
            (23, "max_lines_count"),
            (24, "max_labels_count"),
            (25, "max_boxes_count"),
            (30, "max_polylines_count"),
        ] {
            if let Some(expr) = bound[index] {
                header_args.push(Arg {
                    name: Some(name.to_owned()),
                    value: expr.clone(),
                });
            }
        }
        self.header(&header_args, span)?;
        let qty_type = match self.const_string(bound[11], "default_qty_type")?.as_deref() {
            Some("strategy.cash") => QtyType::Cash,
            Some("strategy.percent_of_equity") => QtyType::Percent,
            _ => QtyType::Fixed,
        };
        let commission_type = match self.const_string(bound[16], "commission_type")?.as_deref() {
            Some("strategy.commission.cash_per_contract") => CommissionType::CashPerContract,
            Some("strategy.commission.cash_per_order") => CommissionType::CashPerOrder,
            _ => CommissionType::Percent,
        };
        self.strategy = Some(StrategySpec {
            initial_capital: self
                .const_number(bound[13], "initial_capital")?
                .unwrap_or(1_000_000.0),
            qty_type,
            qty_value: self
                .const_number(bound[12], "default_qty_value")?
                .unwrap_or(1.0),
            pyramiding: self
                .const_number(bound[6], "pyramiding")?
                .unwrap_or(0.0)
                .max(0.0) as usize,
            commission_type,
            commission_value: self
                .const_number(bound[17], "commission_value")?
                .unwrap_or(0.0),
            process_on_close: self
                .const_bool(bound[18], "process_orders_on_close")?
                .unwrap_or(false),
            slippage_ticks: self.const_number(bound[15], "slippage")?.unwrap_or(0.0),
        });
        Ok(())
    }

    fn header(&mut self, args: &[Arg], span: Span) -> Res<()> {
        if self.header.is_some() {
            return err(span, "indicator() is declared twice");
        }
        let bound = bind(
            args,
            &[
                "title",
                "shorttitle",
                "overlay",
                "format",
                "precision",
                "scale",
                "max_bars_back",
                "timeframe",
                "timeframe_gaps",
                "explicit_plot_zorder",
                "max_lines_count",
                "max_labels_count",
                "max_boxes_count",
                "calc_bars_count",
                "max_polylines_count",
                "dynamic_requests",
                "behind_chart",
            ],
            "indicator",
            span,
        )?;
        let title = self
            .const_string(bound[0], "title")?
            .unwrap_or_else(|| "Pine indicator".to_owned());
        let short_title = self.const_string(bound[1], "shorttitle")?;
        let overlay = self.const_bool(bound[2], "overlay")?.unwrap_or(false);
        let format = self.const_string(bound[3], "format")?;
        let precision = self
            .const_number(bound[4], "precision")?
            .map(|p| p.clamp(0.0, 16.0) as u8);
        if let Some(timeframe) = self.const_string(bound[7], "timeframe")?
            && !timeframe.is_empty()
        {
            return err(
                bound[7].map_or(span, |e| e.span),
                "indicator(timeframe = ...) is not supported yet",
            );
        }
        if let Some(scale) = self.const_string(bound[5], "scale")?
            && scale != "scale.right"
        {
            return err(
                bound[5].map_or(span, |e| e.span),
                format!("{scale} is not supported yet"),
            );
        }
        let max_bars_back = self
            .const_number(bound[6], "max_bars_back")?
            .map_or(DEFAULT_MAX_BARS_BACK, |n| (n as usize).clamp(1, 50_000));
        let count = |index: usize, compiler: &Self| -> Res<usize> {
            Ok(compiler
                .const_number(bound[index], "max count")?
                .map_or(50, |n| (n as usize).clamp(1, 500)))
        };
        let (max_lines, max_labels, max_boxes, max_polylines) = (
            count(10, self)?,
            count(11, self)?,
            count(12, self)?,
            count(14, self)?,
        );
        self.header = Some(Header {
            title,
            short_title,
            overlay,
            precision,
            volume_format: format.as_deref() == Some("format.volume"),
            max_bars_back,
            max_lines,
            max_labels,
            max_boxes,
            max_polylines,
        });
        Ok(())
    }

    fn output_plot(&mut self, callee: &str, args: &[Arg], span: Span) -> Res<(St, u32)> {
        self.require_global(callee, span)?;
        let index = self.plots.len() as u32;
        if callee == "hline" {
            let bound = bind(
                args,
                &[
                    "price",
                    "title",
                    "color",
                    "linestyle",
                    "linewidth",
                    "editable",
                    "display",
                ],
                callee,
                span,
            )?;
            let Some(price) = bound[0] else {
                return err(span, "hline() needs a price");
            };
            let value = self.expr(price)?;
            let title = self
                .const_string(bound[1], "title")?
                .unwrap_or_else(|| "Price".to_owned());
            let style = match self.const_string(bound[3], "linestyle")?.as_deref() {
                None | Some("hline.style_dashed") => "dashed",
                Some("hline.style_dotted") => "dotted",
                Some(_) => "solid",
            };
            let width = self.const_number(bound[4], "linewidth")?.unwrap_or(1.0) as f32;
            let color = match bound[2] {
                Some(expr) => match self.const_eval(expr) {
                    Some(V::Color(color)) => Some(color),
                    Some(V::Na) => None,
                    _ => return err(expr.span, "hline colour must be constant"),
                },
                None => Some(DEFAULT_HLINE_COLOR),
            };
            let hidden = self.const_string(bound[6], "display")?.as_deref() == Some("display.none");
            self.plots.push(PlotSpec {
                id: format!("h{index}"),
                title,
                kind: PlotKind::Line,
                width,
                color,
                offset: 0,
                hidden: hidden || color.is_none(),
                hline: Some(style),
                precision: None,
                dash: style,
            });
            let color = color.map(|c| Ex::Const(V::Color(c)));
            return Ok((
                St::Plot {
                    index,
                    value,
                    color,
                },
                index,
            ));
        }
        let bound = bind(
            args,
            &[
                "series",
                "title",
                "color",
                "linewidth",
                "style",
                "trackprice",
                "histbase",
                "offset",
                "join",
                "editable",
                "show_last",
                "display",
                "format",
                "precision",
                "force_overlay",
                "linestyle",
            ],
            callee,
            span,
        )?;
        let dash: &'static str = match self.const_string(bound[15], "linestyle")?.as_deref() {
            Some("plot.linestyle_dotted") => "dotted",
            Some("plot.linestyle_dashed") => "dashed",
            _ => "solid",
        };
        let Some(series) = bound[0] else {
            return err(span, "plot() needs a series");
        };
        if self.const_bool(bound[14], "force_overlay")? == Some(true) {
            return err(span, "force_overlay is not supported yet");
        }
        let value = self.expr(series)?;
        let title = self
            .const_string(bound[1], "title")?
            .unwrap_or_else(|| "Plot".to_owned());
        let kind = match self.const_string(bound[4], "style")?.as_deref() {
            None | Some("plot.style_line" | "plot.style_linebr") => PlotKind::Line,
            Some(
                "plot.style_stepline" | "plot.style_steplinebr" | "plot.style_stepline_diamond",
            ) => PlotKind::Step,
            Some("plot.style_histogram") => PlotKind::Histogram,
            Some("plot.style_columns") => PlotKind::Columns,
            Some("plot.style_area" | "plot.style_areabr") => PlotKind::Area,
            Some("plot.style_circles") => PlotKind::Circles,
            Some("plot.style_cross") => PlotKind::Cross,
            Some(other) => {
                return err(
                    bound[4].map_or(span, |e| e.span),
                    format!("{other} is not supported"),
                );
            }
        };
        let width = self.const_number(bound[3], "linewidth")?.unwrap_or(1.0) as f32;
        let offset = self.const_number(bound[7], "offset")?.unwrap_or(0.0) as i32;
        let hidden = matches!(
            self.const_string(bound[11], "display")?.as_deref(),
            Some("display.none" | "display.data_window" | "display.status_line")
        );
        let precision = self
            .const_number(bound[13], "precision")?
            .map(|p| p.clamp(0.0, 16.0) as u8);
        let (color_static, color) = match bound[2] {
            None => (
                Some(DEFAULT_PLOT_COLOR),
                Some(Ex::Const(V::Color(DEFAULT_PLOT_COLOR))),
            ),
            Some(expr) => match self.const_eval(expr) {
                Some(V::Color(c)) => (Some(c), Some(Ex::Const(V::Color(c)))),
                Some(V::Na) => (None, Some(Ex::Const(V::Na))),
                _ => {
                    let ex = self.expr(expr)?;
                    (self.first_color(expr), Some(ex))
                }
            },
        };
        self.plots.push(PlotSpec {
            id: format!("p{index}"),
            title,
            kind,
            width,
            color: color_static,
            offset,
            hidden,
            hline: None,
            precision,
            dash,
        });
        Ok((
            St::Plot {
                index,
                value,
                color,
            },
            index,
        ))
    }

    /// First constant colour found in an expression (for the legend swatch).
    fn first_color(&self, expr: &Expr) -> Option<u32> {
        if let Some(V::Color(color)) = self.const_eval(expr) {
            return Some(color);
        }
        match &expr.kind {
            ExprKind::Ternary(_, a, b) => self.first_color(a).or_else(|| self.first_color(b)),
            ExprKind::Call { args, .. } => args.iter().find_map(|arg| self.first_color(&arg.value)),
            _ => None,
        }
    }

    fn fill(&mut self, args: &[Arg], span: Span) -> Res<()> {
        if args.iter().any(|arg| {
            matches!(
                arg.name.as_deref(),
                Some("top_value" | "bottom_value" | "top_color" | "bottom_color")
            )
        }) {
            return err(span, "gradient fills are not supported yet");
        }
        let mut renamed: Vec<Arg> = args.to_vec();
        for arg in &mut renamed {
            match arg.name.as_deref() {
                Some("hline1") => arg.name = Some("plot1".to_owned()),
                Some("hline2") => arg.name = Some("plot2".to_owned()),
                _ => {}
            }
        }
        let bound = bind(
            &renamed,
            &[
                "plot1",
                "plot2",
                "color",
                "title",
                "editable",
                "show_last",
                "fillgaps",
                "display",
            ],
            "fill",
            span,
        )?;
        let reference = |expr: Option<&Expr>| -> Res<String> {
            let Some(expr) = expr else {
                return err(span, "fill() needs two plots or hlines");
            };
            match &expr.kind {
                ExprKind::Name(name) => match self.plot_refs.get(name) {
                    Some(index) => Ok(self.plots[*index as usize].id.clone()),
                    None => err(
                        expr.span,
                        format!("'{name}' is not a plot() or hline() handle"),
                    ),
                },
                _ => err(
                    expr.span,
                    "fill() arguments must be plot() or hline() handles (gradient fills are not supported yet)",
                ),
            }
        };
        let upper = reference(bound[0])?;
        let lower = reference(bound[1])?;
        let color = match bound[2] {
            None => Some(with_transparency(0x2962ff, 80.0)),
            Some(expr) => match self.const_eval(expr) {
                Some(V::Color(color)) => Some(color),
                Some(V::Na) => None,
                _ => {
                    return err(
                        expr.span,
                        "fill() colour must be constant here (dynamic fill colours are not supported yet)",
                    );
                }
            },
        };
        let title = self
            .const_string(bound[3], "title")?
            .unwrap_or_else(|| "Fill".to_owned());
        self.fills.push(FillSpec {
            upper,
            lower,
            color,
            title,
        });
        Ok(())
    }

    // ----- inputs -----

    fn input(&mut self, callee: &str, args: &[Arg], span: Span) -> Res<Ex> {
        let kind_names: (&[&str], InputKind) = match callee {
            "input.int" => (
                &[
                    "defval", "title", "minval", "maxval", "step", "tooltip", "inline", "group",
                    "confirm", "display", "options",
                ],
                InputKind::Int,
            ),
            "input.float" | "input.price" => (
                &[
                    "defval", "title", "minval", "maxval", "step", "tooltip", "inline", "group",
                    "confirm", "display", "options",
                ],
                InputKind::Float,
            ),
            "input.bool" => (
                &[
                    "defval", "title", "tooltip", "inline", "group", "confirm", "display",
                ],
                InputKind::Bool,
            ),
            "input.string" => (
                &[
                    "defval", "title", "options", "tooltip", "inline", "group", "confirm",
                    "display",
                ],
                InputKind::Str,
            ),
            "input.color" => (
                &[
                    "defval", "title", "tooltip", "inline", "group", "confirm", "display",
                ],
                InputKind::Color,
            ),
            "input.source" => (
                &["defval", "title", "tooltip", "inline", "group", "display"],
                InputKind::Source,
            ),
            "input" => (
                &["defval", "title", "tooltip", "inline", "group", "display"],
                InputKind::Float,
            ),
            "input.text_area" => (
                &["defval", "title", "tooltip", "group", "confirm", "display"],
                InputKind::Str,
            ),
            "input.timeframe" | "input.session" | "input.symbol" | "input.time" | "input.enum" => {
                return err(span, format!("{callee}() is not supported yet"));
            }
            _ => return err(span, format!("unknown input function {callee}()")),
        };
        let (names, mut kind) = kind_names;
        // input.int(defval, title, options, ...) is an alternative overload
        let options_positional = matches!(kind, InputKind::Int | InputKind::Float)
            && args.get(2).is_some_and(|arg| {
                arg.name.is_none() && matches!(arg.value.kind, ExprKind::Tuple(_))
            });
        let names: Vec<&str> = if options_positional {
            vec![
                "defval", "title", "options", "tooltip", "inline", "group", "confirm", "display",
            ]
        } else {
            names.to_vec()
        };
        let bound = bind(args, &names, callee, span)?;
        let get = |name: &str| names.iter().position(|n| *n == name).and_then(|i| bound[i]);
        let Some(defval) = get("defval") else {
            return err(span, format!("{callee}() needs a default value"));
        };
        let mut source_field = None;
        let default = if kind == InputKind::Source
            || (callee == "input"
                && matches!(&defval.kind, ExprKind::Name(n) if field_of(n).is_some()))
        {
            let ExprKind::Name(name) = &defval.kind else {
                return err(
                    defval.span,
                    "input.source() default must be a price series such as close or hl2",
                );
            };
            match field_of(name) {
                Some(field) if !matches!(field, Field::Time | Field::BarIndex | Field::Wick(_)) => {
                    kind = InputKind::Source;
                    source_field = Some(field);
                    V::Na
                }
                _ => {
                    return err(
                        defval.span,
                        "input.source() default must be open/high/low/close/volume/hl2/hlc3/ohlc4/hlcc4",
                    );
                }
            }
        } else {
            let Some(value) = self.const_eval(defval) else {
                return err(defval.span, "input default must be a constant");
            };
            if callee == "input" {
                kind = match value {
                    V::Int(_) => InputKind::Int,
                    V::Bool(_) => InputKind::Bool,
                    V::Str(_) => InputKind::Str,
                    V::Color(_) => InputKind::Color,
                    _ => InputKind::Float,
                };
            }
            match (kind, value) {
                (InputKind::Int, V::Int(v)) => V::Int(v),
                (InputKind::Int, V::Float(v)) => V::Int(v as i64),
                (InputKind::Float, V::Int(v)) => V::Float(v as f64),
                (InputKind::Float, V::Float(v)) => V::Float(v),
                (InputKind::Bool, V::Bool(v)) => V::Bool(v),
                (InputKind::Str, V::Str(v)) => V::Str(v),
                (InputKind::Color, V::Color(v)) => V::Color(v),
                (_, other) => {
                    return err(
                        defval.span,
                        format!(
                            "{callee}() default has the wrong type ({})",
                            other.type_name()
                        ),
                    );
                }
            }
        };
        let title = match get("title") {
            Some(expr) => self
                .const_string(Some(expr), "input title")?
                .unwrap_or_default(),
            None => String::new(),
        };
        let options = match get("options") {
            Some(expr) => match &expr.kind {
                ExprKind::Tuple(items) => items
                    .iter()
                    .map(|item| {
                        self.const_eval(item)
                            .ok_or_else(|| PineError::new(item.span, "options must be constants"))
                    })
                    .collect::<Res<Vec<_>>>()?,
                _ => return err(expr.span, "options must be a list like [\"A\", \"B\"]"),
            },
            None => Vec::new(),
        };
        let spec = InputSpec {
            kind,
            default,
            title,
            min: self.const_number(get("minval"), "minval")?,
            max: self.const_number(get("maxval"), "maxval")?,
            step: self.const_number(get("step"), "step")?,
            options,
            group: self.const_string(get("group"), "group")?,
            tooltip: self.const_string(get("tooltip"), "tooltip")?,
            inline: self.const_string(get("inline"), "inline")?,
            source_field,
        };
        let index = self.inputs.len() as u32;
        self.inputs.push(spec);
        if kind == InputKind::Source {
            let source_index = self.source_history.len() as u32;
            self.source_history.push(History::None);
            // map input index -> source index through the spec order
            let _ = source_index;
            return Ok(Ex::Source(index));
        }
        Ok(Ex::Input(index))
    }

    fn source_slot(&self, input: u32) -> usize {
        self.inputs[..input as usize]
            .iter()
            .filter(|spec| spec.kind == InputKind::Source)
            .count()
    }

    // ----- expressions -----

    fn history_of(&self, offset: &Expr) -> Res<History> {
        match self.const_eval(offset) {
            Some(V::Int(n)) if n >= 0 => Ok(History::Fixed(n as usize)),
            Some(V::Int(_)) => err(offset.span, "history offsets cannot be negative"),
            Some(V::Float(_)) => err(offset.span, "history offsets must be integers"),
            _ => Ok(History::Dynamic),
        }
    }

    fn expr(&mut self, expr: &Expr) -> Res<Ex> {
        let span = expr.span;
        match &expr.kind {
            ExprKind::Int(v) => Ok(Ex::Const(V::Int(*v))),
            ExprKind::Float(v) => Ok(Ex::Const(V::Float(*v))),
            ExprKind::Bool(v) => Ok(Ex::Const(V::Bool(*v))),
            ExprKind::Str(v) => Ok(Ex::Const(V::str(v))),
            ExprKind::Color(v) => Ok(Ex::Const(V::Color(*v))),
            ExprKind::Name(name) => self.name(name, span),
            ExprKind::Member(base, field) => Ok(Ex::Field(
                Box::new(self.expr(base)?),
                Arc::from(field.as_str()),
            )),
            ExprKind::MethodCall { recv, name, args } => {
                let recv = self.expr(recv)?;
                self.method_call(recv, name, args, span)
            }
            ExprKind::Tuple(items) => Ok(Ex::Tuple(
                items
                    .iter()
                    .map(|item| self.expr(item))
                    .collect::<Res<_>>()?,
            )),
            ExprKind::Unary(op, inner) => Ok(Ex::Unary(*op, Box::new(self.expr(inner)?))),
            ExprKind::Binary(op, left, right) => {
                let int_division = *op == BinOp::Div
                    && self.version < 6
                    && self.is_const_int(left)
                    && self.is_const_int(right);
                Ok(Ex::Binary(
                    *op,
                    Box::new(self.expr(left)?),
                    Box::new(self.expr(right)?),
                    int_division,
                ))
            }
            ExprKind::Ternary(cond, then, otherwise) => Ok(Ex::Ternary(
                Box::new(self.expr(cond)?),
                Box::new(self.expr(then)?),
                Box::new(self.expr(otherwise)?),
            )),
            ExprKind::Index(base, offset) => self.index(base, offset, span),
            ExprKind::Call {
                callee,
                generic,
                args,
            } => {
                if generic.is_some() && objects::signature(callee).is_none() {
                    return err(span, format!("{callee}<...>() is not supported"));
                }
                self.call(callee, args, span)
            }
            ExprKind::If {
                cond,
                then,
                otherwise,
            } => {
                let cond = self.expr(cond)?;
                let then = self.block(then)?;
                let otherwise = otherwise
                    .as_ref()
                    .map(|block| self.block(block))
                    .transpose()?;
                Ok(Ex::If {
                    cond: Box::new(cond),
                    then,
                    otherwise,
                })
            }
            ExprKind::Switch { subject, cases } => {
                let subject = subject
                    .as_ref()
                    .map(|s| self.expr(s).map(Box::new))
                    .transpose()?;
                let mut out = Vec::new();
                for case in cases {
                    let value = case.value.as_ref().map(|v| self.expr(v)).transpose()?;
                    out.push((value, self.block(&case.body)?));
                }
                Ok(Ex::Switch {
                    subject,
                    cases: out,
                })
            }
            ExprKind::For {
                var,
                from,
                to,
                step,
                body,
            } => {
                let from = self.expr(from)?;
                let to = self.expr(to)?;
                let step = step
                    .as_ref()
                    .map(|s| self.expr(s).map(Box::new))
                    .transpose()?;
                self.push_scope();
                let target = self.declare(var, false);
                let body = self.block(body);
                self.pop_scope();
                Ok(Ex::For {
                    var: target,
                    from: Box::new(from),
                    to: Box::new(to),
                    step,
                    body: body?,
                })
            }
            ExprKind::ForIn {
                index,
                item,
                iterable,
                body,
            } => {
                let iterable = self.expr(iterable)?;
                self.push_scope();
                let index = index.as_ref().map(|name| self.declare(name, false));
                let item = self.declare(item, false);
                let body = self.block(body);
                self.pop_scope();
                Ok(Ex::ForIn {
                    index,
                    item,
                    iterable: Box::new(iterable),
                    body: body?,
                })
            }
            ExprKind::While { cond, body } => {
                let cond = self.expr(cond)?;
                let body = self.block(body)?;
                Ok(Ex::While {
                    cond: Box::new(cond),
                    body,
                })
            }
        }
    }

    fn name(&mut self, name: &str, span: Span) -> Res<Ex> {
        if name == "na" {
            return Ok(Ex::Const(V::Na));
        }
        // `obj.field.field`: a variable followed by fields
        if let Some((head, _)) = name.split_once('.')
            && self.lookup(head).is_some()
        {
            let mut parts = name.split('.');
            let mut ex = self.name(parts.next().expect("head"), span)?;
            for field in parts {
                ex = Ex::Field(Box::new(ex), Arc::from(field));
            }
            return Ok(ex);
        }
        if let Some((enum_name, member)) = name.split_once('.')
            && let Some(members) = self.enums.get(enum_name)
        {
            if !members.iter().any(|m| m == member) {
                return err(span, format!("enum {enum_name} has no member '{member}'"));
            }
            return Ok(Ex::Const(V::str(name)));
        }
        if let Some(target) = self.lookup(name) {
            return Ok(match target {
                Target::Global(slot) => Ex::Global(slot),
                Target::Local(slot) => Ex::Local(slot),
            });
        }
        if self.plot_refs.contains_key(name) {
            return err(
                span,
                format!("'{name}' is a plot handle; only fill() can use it"),
            );
        }
        if let Some(field) = field_of(name) {
            self.uses_wick |= matches!(field, Field::Wick(_));
            return Ok(Ex::Bar(field));
        }
        let builtin = match name {
            "barstate.isfirst" => Some(BuiltinVar::IsFirst),
            "barstate.islast" => Some(BuiltinVar::IsLast),
            "barstate.isrealtime" => Some(BuiltinVar::IsRealtime),
            "barstate.isconfirmed" => Some(BuiltinVar::IsConfirmed),
            "barstate.isnew" => Some(BuiltinVar::IsNew),
            "barstate.ishistory" => Some(BuiltinVar::IsHistory),
            "syminfo.mintick" => Some(BuiltinVar::MinTick),
            "year" => Some(BuiltinVar::Year),
            "month" => Some(BuiltinVar::Month),
            "dayofmonth" => Some(BuiltinVar::DayOfMonth),
            "dayofweek" => Some(BuiltinVar::DayOfWeek),
            "hour" => Some(BuiltinVar::Hour),
            "minute" => Some(BuiltinVar::Minute),
            "second" => Some(BuiltinVar::Second),
            "weekofyear" => Some(BuiltinVar::WeekOfYear),
            "last_bar_index" => Some(BuiltinVar::LastBarIndex),
            "last_bar_time" => Some(BuiltinVar::LastBarTime),
            "timenow" => Some(BuiltinVar::TimeNow),
            "time_close" => Some(BuiltinVar::TimeClose),
            "timeframe.period" | "timeframe.main_period" => Some(BuiltinVar::TfPeriod),
            "timeframe.multiplier" => Some(BuiltinVar::TfMultiplier),
            "timeframe.isintraday" => Some(BuiltinVar::TfIsIntraday),
            "timeframe.isdaily" => Some(BuiltinVar::TfIsDaily),
            "timeframe.isweekly" => Some(BuiltinVar::TfIsWeekly),
            "timeframe.ismonthly" => Some(BuiltinVar::TfIsMonthly),
            "timeframe.isminutes" => Some(BuiltinVar::TfIsMinutes),
            "timeframe.isseconds" => Some(BuiltinVar::TfIsSeconds),
            "timeframe.isdwm" => Some(BuiltinVar::TfIsDwm),
            "syminfo.ticker" => Some(BuiltinVar::SymTicker),
            "syminfo.tickerid" => Some(BuiltinVar::SymTickerId),
            "syminfo.root" => Some(BuiltinVar::SymRoot),
            "syminfo.prefix" => Some(BuiltinVar::SymPrefix),
            "syminfo.currency" => Some(BuiltinVar::SymCurrency),
            "syminfo.type" => Some(BuiltinVar::SymType),
            "syminfo.description" => Some(BuiltinVar::SymDescription),
            "syminfo.pointvalue" => Some(BuiltinVar::SymPointValue),
            "chart.left_visible_bar_time" => Some(BuiltinVar::ChartLeftTime),
            "chart.right_visible_bar_time" => Some(BuiltinVar::ChartRightTime),
            "barstate.islastconfirmedhistory" => Some(BuiltinVar::IsLastConfirmedHistory),
            _ => None,
        };
        if let Some(builtin) = builtin {
            return Ok(Ex::Builtin(builtin));
        }
        if let Some(var) = super::strategy::variable(name) {
            if self.strategy.is_none() {
                return err(span, format!("{name} needs a strategy() script"));
            }
            return Ok(Ex::StrategyVar(var));
        }
        match name {
            "ta.tr" => {
                let site = self.new_ta_site();
                return Ok(Ex::Native {
                    f: Native::Tr,
                    site,
                    args: vec![Some(Ex::Const(V::Bool(false)))],
                });
            }
            "ta.obv" => return self.call("__ta_obv", &[], span),
            "ta.accdist" => return self.call("__ta_accdist", &[], span),
            "ta.vwap" => {
                let site = self.new_ta_site();
                return Ok(Ex::Native {
                    f: Native::Vwap,
                    site,
                    args: vec![Some(Ex::Bar(Field::Hlc3))],
                });
            }
            "time_tradingday" => {
                return err(span, format!("{name} is not supported yet"));
            }
            _ => {}
        }
        if let Some(value) = self.const_eval(&Expr {
            kind: ExprKind::Name(name.to_owned()),
            span,
        }) {
            return Ok(Ex::Const(value));
        }
        if let Some(message) = unsupported_namespace(name) {
            return err(span, format!("{name}: {message}"));
        }
        if name.starts_with("ta.") {
            return err(span, format!("{name} is not supported yet"));
        }
        err(span, format!("unknown identifier '{name}'"))
    }

    fn index(&mut self, base: &Expr, offset: &Expr, span: Span) -> Res<Ex> {
        let history = self.history_of(offset)?;
        let offset_ex = self.expr(offset)?;
        if let ExprKind::Name(name) = &base.kind {
            if let Some(target) = self.lookup(name) {
                self.mark_history(target, history);
                return Ok(match target {
                    Target::Global(slot) => Ex::GlobalHist(slot, Box::new(offset_ex)),
                    Target::Local(slot) => Ex::LocalHist(slot, Box::new(offset_ex)),
                });
            }
            if let Some(field) = field_of(name) {
                self.uses_wick |= matches!(field, Field::Wick(_));
                self.bar_history = self.bar_history.merge(history);
                return Ok(Ex::BarHist(field, Box::new(offset_ex)));
            }
        }
        let base_ex = self.expr(base)?;
        match base_ex {
            Ex::Input(_) | Ex::Const(_) => Ok(base_ex),
            Ex::Source(input) => {
                let slot = self.source_slot(input);
                self.source_history[slot] = self.source_history[slot].merge(history);
                Ok(Ex::SourceHist(input, Box::new(offset_ex)))
            }
            other => {
                let _ = span;
                let layout = self.layout();
                let site = layout.hist.len() as u32;
                layout.hist.push(history);
                Ok(Ex::ExprHist {
                    site,
                    expr: Box::new(other),
                    offset: Box::new(offset_ex),
                })
            }
        }
    }

    fn note_length(&mut self, expr: Option<&Expr>) {
        if let Some(expr) = expr
            && let Some(value) = self.const_eval(expr)
            && value.f().is_finite()
        {
            self.max_length = self.max_length.max(value.f().max(0.0) as usize);
        }
    }

    fn call(&mut self, callee: &str, args: &[Arg], span: Span) -> Res<Ex> {
        if let Some(&func) = self.func_names.get(callee) {
            return self.user_call(func, args, span);
        }
        // `obj.method(...)` / `obj.field.method(...)` on a variable
        if let Some((head, method)) = callee.rsplit_once('.')
            && let Some((root, _)) = head.split_once('.').or(Some((head, "")))
            && self.lookup(root).is_some()
        {
            let recv = self.name(head, span)?;
            return self.method_call(recv, method, args, span);
        }
        // `Type.new(...)` / `Type.copy(obj)` of a user-defined type
        if let Some((type_name, what)) = callee.rsplit_once('.')
            && let Some(&ty) = self.type_names.get(type_name)
        {
            return match what {
                "new" => {
                    let names: Vec<String> = self.types[ty as usize]
                        .fields
                        .iter()
                        .map(|(n, _)| n.clone())
                        .collect();
                    let names: Vec<&str> = names.iter().map(String::as_str).collect();
                    let bound = bind(args, &names, callee, span)?;
                    let args = bound
                        .iter()
                        .map(|a| a.map(|e| self.expr(e)).transpose())
                        .collect::<Res<Vec<_>>>()?;
                    Ok(Ex::NewStruct { ty, args })
                }
                "copy" => {
                    let Some(arg) = args.first() else {
                        return err(span, format!("{callee}() needs the object to copy"));
                    };
                    let recv = self.expr(&arg.value)?;
                    Ok(Ex::Method {
                        recv: Box::new(recv),
                        name: Arc::from("copy"),
                        args: Vec::new(),
                        targets: Vec::new(),
                    })
                }
                _ => err(span, format!("type {type_name} has no function '{what}'")),
            };
        }
        // a user method called as a function: dispatch on its first argument
        if self.methods.contains_key(callee) && !args.is_empty() {
            let recv = self.expr(&args[0].value)?;
            return self.method_call(recv, callee, &args[1..], span);
        }
        if callee == "request.security" || callee == "request.security_lower_tf" {
            let lower = callee == "request.security_lower_tf";
            let names: &[&str] = if lower {
                &[
                    "symbol",
                    "timeframe",
                    "expression",
                    "ignore_invalid_symbol",
                    "currency",
                    "ignore_invalid_timeframe",
                    "calc_bars_count",
                ]
            } else {
                &[
                    "symbol",
                    "timeframe",
                    "expression",
                    "gaps",
                    "lookahead",
                    "ignore_invalid_symbol",
                    "currency",
                    "calc_bars_count",
                ]
            };
            let bound = bind(args, names, callee, span)?;
            let (Some(sym), Some(tf), Some(expression)) = (bound[0], bound[1], bound[2]) else {
                return err(
                    span,
                    format!("{callee}() needs a symbol, a time frame and an expression"),
                );
            };
            let (gaps, lookahead) = if lower {
                (false, false)
            } else {
                (
                    self.const_string(bound[3], "gaps")?.as_deref() == Some("barmerge.gaps_on"),
                    self.const_string(bound[4], "lookahead")?.as_deref()
                        == Some("barmerge.lookahead_on"),
                )
            };
            if !lower
                && self
                    .const_string(bound[6], "currency")?
                    .is_some_and(|c| !c.is_empty() && c != "currency.NONE")
            {
                return err(
                    span,
                    "request.security currency conversion is not supported yet",
                );
            }
            let sym = Box::new(self.expr(sym)?);
            let tf = Box::new(self.expr(tf)?);
            let expr = self.expr(expression)?;
            if super::deps::uses_locals(&expr) {
                return err(
                    expression.span,
                    "this request.security expression uses the enclosing function's local variables; pass the calculation as a separate function instead",
                );
            }
            let owner = self.func.is_some().then_some(self.funcs.len() as u32);
            let site = self.securities.len() as u32;
            self.securities.push(SecuritySpec {
                expr,
                owner,
                slice: Vec::new(),
                before: self.top_index,
                lower,
            });
            return Ok(Ex::Security {
                site,
                sym,
                tf,
                gaps,
                lookahead,
            });
        }
        if let Some((op, names)) = super::strategy::signature(callee) {
            if self.strategy.is_none() {
                return err(span, format!("{callee}() needs a strategy() script"));
            }
            let bound = bind(args, names, callee, span)?;
            let args = bound
                .iter()
                .map(|a| a.map(|e| self.expr(e)).transpose())
                .collect::<Res<Vec<_>>>()?;
            return Ok(Ex::Strategy { op, args });
        }
        if callee == "timeframe.in_seconds" {
            let tf = args
                .first()
                .map(|a| self.expr(&a.value).map(Box::new))
                .transpose()?;
            return Ok(Ex::TfSeconds(tf));
        }
        if callee == "timeframe.from_seconds" {
            let Some(arg) = args.first() else {
                return err(span, "timeframe.from_seconds() needs seconds");
            };
            return Ok(Ex::TfFromSeconds(Box::new(self.expr(&arg.value)?)));
        }
        if let Some((f, names)) = objects::signature(callee) {
            let compiled = if objects::is_variadic(f) {
                args.iter()
                    .map(|a| self.expr(&a.value).map(Some))
                    .collect::<Res<Vec<_>>>()?
            } else {
                let bound = bind(args, names, callee, span)?;
                bound
                    .iter()
                    .map(|a| a.map(|e| self.expr(e)).transpose())
                    .collect::<Res<Vec<_>>>()?
            };
            let point_args = match objects::point_signature(f) {
                Some(point_names) => match bind(args, point_names, callee, span) {
                    Ok(bound) => Some(
                        bound
                            .iter()
                            .map(|a| a.map(|e| self.expr(e)).transpose())
                            .collect::<Res<Vec<_>>>()?,
                    ),
                    Err(_) => None,
                },
                None => None,
            };
            return Ok(Ex::Obj {
                f,
                args: compiled,
                point_args,
            });
        }
        if let Some(alias) = prelude_alias(callee) {
            if callee == "ta.wpr" || callee == "ta.atr" {
                if let Some(arg) = args.first() {
                    self.note_length(Some(&arg.value));
                }
            } else if let Some(arg) = args.get(1) {
                self.note_length(Some(&arg.value));
            }
            if callee == "ta.macd"
                && let Some(arg) = args.get(2)
            {
                self.note_length(Some(&arg.value));
            }
            if let Some(&func) = self.func_names.get(alias) {
                return self.user_call(func, args, span);
            }
        }
        if matches!(
            callee,
            "plot" | "hline" | "fill" | "bgcolor" | "plotshape" | "plotchar" | "indicator"
        ) {
            return err(
                span,
                format!("{callee}() must be used as a statement at the top level"),
            );
        }
        if callee == "input" || callee.starts_with("input.") {
            return self.input(callee, args, span);
        }
        if let Some(native) = variadic_native(callee) {
            if args.iter().any(|arg| arg.name.is_some()) {
                return err(span, format!("{callee}() takes positional arguments only"));
            }
            let args = args
                .iter()
                .map(|arg| self.expr(&arg.value).map(Some))
                .collect::<Res<Vec<_>>>()?;
            return Ok(Ex::Native {
                f: native,
                site: 0,
                args,
            });
        }
        if matches!(
            callee,
            "alertcondition" | "alert" | "max_bars_back" | "log.info" | "log.warning" | "log.error"
        ) {
            return Ok(Ex::Native {
                f: Native::Ignore,
                site: 0,
                args: Vec::new(),
            });
        }
        // overloads whose first argument is optional
        let (callee_sig, args): (&str, Vec<Arg>) = match callee {
            "ta.highest" | "ta.lowest" | "ta.highestbars" | "ta.lowestbars"
                if args.len() == 1 && args[0].name.is_none() =>
            {
                let source = if callee.contains("high") {
                    "high"
                } else {
                    "low"
                };
                (
                    callee,
                    vec![
                        Arg {
                            name: None,
                            value: Expr {
                                kind: ExprKind::Name(source.to_owned()),
                                span,
                            },
                        },
                        args[0].clone(),
                    ],
                )
            }
            "ta.pivothigh" | "ta.pivotlow"
                if args.len() == 2 && args.iter().all(|a| a.name.is_none()) =>
            {
                let source = if callee == "ta.pivothigh" {
                    "high"
                } else {
                    "low"
                };
                (
                    callee,
                    vec![
                        Arg {
                            name: None,
                            value: Expr {
                                kind: ExprKind::Name(source.to_owned()),
                                span,
                            },
                        },
                        args[0].clone(),
                        args[1].clone(),
                    ],
                )
            }
            _ => (callee, args.to_vec()),
        };
        let native = match callee_sig {
            "ta.highest" => Some((Native::Highest, &["source", "length"][..])),
            "ta.lowest" => Some((Native::Lowest, &["source", "length"][..])),
            "ta.highestbars" => Some((Native::HighestBars, &["source", "length"][..])),
            "ta.lowestbars" => Some((Native::LowestBars, &["source", "length"][..])),
            "ta.pivothigh" => Some((Native::PivotHigh, &["source", "leftbars", "rightbars"][..])),
            "ta.pivotlow" => Some((Native::PivotLow, &["source", "leftbars", "rightbars"][..])),
            other => native_signature(other),
        };
        if let Some((native, names)) = native {
            let bound = bind(&args, names, callee, span)?;
            if matches!(
                native,
                Native::TimeYear
                    | Native::TimeMonth
                    | Native::TimeDayOfMonth
                    | Native::TimeDayOfWeek
                    | Native::TimeHour
                    | Native::TimeMinute
                    | Native::TimeSecond
                    | Native::TimeWeekOfYear
            ) && let Some(zone) = bound.get(1).copied().flatten()
                && let Some(V::Str(text)) = self.const_eval(zone)
                && super::runtime::zone_offset(&text).is_none()
            {
                return err(
                    zone.span,
                    format!(
                        "time zone '{text}' is not supported yet; use \"UTC\" or a fixed offset such as \"UTC+3\""
                    ),
                );
            }
            if native == Native::Vwap {
                return err(span, "ta.vwap() with arguments is not supported yet");
            }
            if names.get(1) == Some(&"length") || native == Native::Correlation {
                let index = if native == Native::Correlation { 2 } else { 1 };
                self.note_length(bound.get(index).copied().flatten());
            }
            if matches!(native, Native::PivotHigh | Native::PivotLow) {
                let left = bound[1]
                    .and_then(|e| self.const_eval(e))
                    .map_or(0.0, |v| v.f());
                let right = bound[2]
                    .and_then(|e| self.const_eval(e))
                    .map_or(0.0, |v| v.f());
                self.max_length = self.max_length.max((left + right + 1.0) as usize);
            }
            let compiled = bound
                .iter()
                .map(|arg| arg.map(|e| self.expr(e)).transpose())
                .collect::<Res<Vec<_>>>()?;
            let site = if native.stateful() {
                self.new_ta_site()
            } else {
                0
            };
            return Ok(Ex::Native {
                f: native,
                site,
                args: compiled,
            });
        }
        if callee == "ta.vwap" {
            return err(span, "ta.vwap() with arguments is not supported yet");
        }
        if callee == "math.random" {
            return err(
                span,
                "math.random() is not supported (results would not be reproducible)",
            );
        }
        if callee == "timestamp" || callee == "time" || callee == "time_close" {
            return err(span, format!("{callee}() is not supported yet"));
        }
        if let Some(message) = unsupported_namespace(callee) {
            return err(span, format!("{callee}(): {message}"));
        }
        if callee.starts_with("ta.")
            || callee.starts_with("math.")
            || callee.starts_with("str.")
            || callee.starts_with("color.")
        {
            return err(span, format!("{callee}() is not supported yet"));
        }
        err(span, format!("unknown function '{callee}'"))
    }

    /// `recv.name(args)`: every way it could run, chosen by the receiver's kind at runtime.
    fn method_call(&mut self, recv: Ex, name: &str, args: &[Arg], span: Span) -> Res<Ex> {
        let compiled = args
            .iter()
            .map(|a| self.expr(&a.value))
            .collect::<Res<Vec<_>>>()?;
        let names: Vec<Option<&str>> = args.iter().map(|a| a.name.as_deref()).collect();
        let map_args = |params: &[&str]| -> Option<Vec<Option<usize>>> {
            let mut map = vec![None; params.len()];
            if params.is_empty() {
                return None;
            }
            map[0] = Some(0);
            let mut position = 1;
            for (index, arg_name) in names.iter().enumerate() {
                match arg_name {
                    None => {
                        if position >= params.len() {
                            return None;
                        }
                        map[position] = Some(index + 1);
                        position += 1;
                    }
                    Some(n) => {
                        let at = params.iter().position(|p| p == n)?;
                        map[at] = Some(index + 1);
                    }
                }
            }
            Some(map)
        };
        let mut targets = Vec::new();
        if let Some(candidates) = self.methods.get(name).cloned() {
            for (func, kind) in candidates {
                let params: Vec<String> = {
                    let f = &self.funcs[func as usize];
                    f.params
                        .iter()
                        .map(|slot| f.layout.slots[*slot as usize].name.clone())
                        .collect()
                };
                let params: Vec<&str> = params.iter().map(String::as_str).collect();
                let Some(mut map) = map_args(&params) else {
                    continue;
                };
                // missing arguments with defaults are filled at runtime from the function's defaults
                for (index, entry) in map.iter_mut().enumerate() {
                    if entry.is_none() && self.funcs[func as usize].defaults[index].is_none() {
                        return err(
                            span,
                            format!("{name}() is missing argument '{}'", params[index]),
                        );
                    }
                }
                let layout = self.layout();
                let site = layout.calls.len() as u32;
                layout.calls.push(func);
                targets.push(super::ir::MethodTarget {
                    kind,
                    call: super::ir::MethodCall::User { func, site, map },
                });
            }
        }
        for kind in [
            Kind::Array,
            Kind::Matrix,
            Kind::Map,
            Kind::Line,
            Kind::Label,
            Kind::Box,
            Kind::Polyline,
            Kind::Linefill,
            Kind::Table,
            Kind::Struct(POINT_TYPE),
            Kind::Str,
        ] {
            let Some((f, params)) = objects::signature(&format!("{}.{name}", kind.namespace()))
            else {
                continue;
            };
            let Some(map) = map_args(params) else {
                continue;
            };
            let point_map = objects::point_signature(f).and_then(map_args);
            targets.push(super::ir::MethodTarget {
                kind,
                call: super::ir::MethodCall::Obj { f, map, point_map },
            });
        }
        if targets.is_empty() && name != "copy" {
            return err(span, format!("unknown method '{name}'"));
        }
        Ok(Ex::Method {
            recv: Box::new(recv),
            name: Arc::from(name),
            args: compiled,
            targets,
        })
    }

    fn user_call(&mut self, func: u32, args: &[Arg], span: Span) -> Res<Ex> {
        let (params, n_defaults): (Vec<String>, Vec<bool>) = {
            let f = &self.funcs[func as usize];
            (
                f.params
                    .iter()
                    .map(|slot| f.layout.slots[*slot as usize].name.clone())
                    .collect(),
                f.defaults.iter().map(Option::is_some).collect(),
            )
        };
        let names: Vec<&str> = params.iter().map(String::as_str).collect();
        let name = self.funcs[func as usize].name.clone();
        let display = name
            .strip_prefix("__ta_")
            .map_or(name.clone(), |n| format!("ta.{n}"));
        let bound = bind(args, &names, &display, span)?;
        let mut compiled = Vec::new();
        for (index, arg) in bound.iter().enumerate() {
            match arg {
                Some(expr) => compiled.push(self.expr(expr)?),
                None if n_defaults[index] => compiled.push(
                    self.funcs[func as usize].defaults[index]
                        .clone()
                        .expect("default"),
                ),
                None => {
                    return err(
                        span,
                        format!("{display}() is missing argument '{}'", names[index]),
                    );
                }
            }
        }
        let layout = self.layout();
        let site = layout.calls.len() as u32;
        layout.calls.push(func);
        Ok(Ex::Call {
            func,
            site,
            args: compiled,
        })
    }
}

fn const_binary(op: BinOp, left: &V, right: &V, version: u8) -> Option<V> {
    use BinOp::*;
    match (left, right) {
        (V::Int(a), V::Int(b)) => Some(match op {
            Add => V::Int(a.checked_add(*b)?),
            Sub => V::Int(a.checked_sub(*b)?),
            Mul => V::Int(a.checked_mul(*b)?),
            Div => {
                if *b == 0 {
                    V::Na
                } else if version < 6 {
                    V::Int(a / b)
                } else {
                    V::float(*a as f64 / *b as f64)
                }
            }
            Mod => {
                if *b == 0 {
                    V::Na
                } else {
                    V::Int(a % b)
                }
            }
            Eq => V::Bool(a == b),
            Ne => V::Bool(a != b),
            Lt => V::Bool(a < b),
            Le => V::Bool(a <= b),
            Gt => V::Bool(a > b),
            Ge => V::Bool(a >= b),
            And | Or => return None,
        }),
        (V::Bool(a), V::Bool(b)) => Some(match op {
            And => V::Bool(*a && *b),
            Or => V::Bool(*a || *b),
            Eq => V::Bool(a == b),
            Ne => V::Bool(a != b),
            _ => return None,
        }),
        (V::Str(a), V::Str(b)) => Some(match op {
            Add => V::str(&format!("{a}{b}")),
            Eq => V::Bool(a == b),
            Ne => V::Bool(a != b),
            _ => return None,
        }),
        (a, b) if matches!(a, V::Int(_) | V::Float(_)) && matches!(b, V::Int(_) | V::Float(_)) => {
            let (a, b) = (a.f(), b.f());
            Some(match op {
                Add => V::float(a + b),
                Sub => V::float(a - b),
                Mul => V::float(a * b),
                Div => V::float(a / b),
                Mod => V::float(a % b),
                Eq => V::Bool(a == b),
                Ne => V::Bool(a != b),
                Lt => V::Bool(a < b),
                Le => V::Bool(a <= b),
                Gt => V::Bool(a > b),
                Ge => V::Bool(a >= b),
                And | Or => return None,
            })
        }
        _ => None,
    }
}
