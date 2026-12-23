use crate::hir::{CallSiteId, IntrinsicId};
use crate::types::{ArrayValue, Qualifier, Type, Value, ValueType};
use chrono::{Datelike, TimeZone, Utc};
use std::collections::BTreeMap;
use std::collections::VecDeque;
use std::fmt::{Display, Formatter};
use std::mem::size_of;
use std::sync::Arc;

pub type QualifiedName = &'static str;

#[derive(Debug, Clone, PartialEq)]
pub enum IntrinsicState {
    PreviousWhen {
        value: Option<Value>,
    },
    Ema {
        previous: Option<f64>,
    },
    Rma {
        previous: Option<f64>,
    },
    Sma {
        values: VecDeque<Option<f64>>,
    },
    Wma {
        values: VecDeque<Option<f64>>,
    },
    Vwma {
        values: VecDeque<Option<(f64, f64)>>,
    },
    Window {
        maximum: bool,
        values: VecDeque<Option<f64>>,
    },
    Pivot {
        maximum: bool,
        values: VecDeque<Option<f64>>,
    },
    Cum {
        total: f64,
    },
    Stdev {
        values: VecDeque<Option<f64>>,
    },
    Dev {
        values: VecDeque<Option<f64>>,
    },
    ExtremeBars {
        maximum: bool,
        values: VecDeque<Option<(f64, usize)>>,
    },
    TrueRange {
        previous_close: Option<f64>,
    },
    Rsi {
        previous_source: Option<f64>,
        initial_gain_sum: f64,
        initial_loss_sum: f64,
        initial_count: usize,
        average_gain: Option<f64>,
        average_loss: Option<f64>,
    },
    AnchoredVwap {
        anchor: i64,
        price_volume: f64,
        volume: f64,
    },
}

impl IntrinsicState {
    pub(crate) fn copy_work(&self) -> usize {
        match self {
            Self::Sma { values }
            | Self::Wma { values }
            | Self::Window { values, .. }
            | Self::Pivot { values, .. }
            | Self::Stdev { values }
            | Self::Dev { values } => values.len().saturating_add(1),
            Self::Vwma { values } => values.len().saturating_add(1),
            Self::ExtremeBars { values, .. } => values.len().saturating_add(1),
            Self::PreviousWhen { value } => {
                1usize.saturating_add(value.as_ref().map_or(0, Value::copy_work))
            }
            _ => 1,
        }
    }

    pub(crate) fn heap_bytes(&self) -> usize {
        let state_bytes = size_of::<Self>();
        match self {
            Self::Rsi { .. }
            | Self::Ema { .. }
            | Self::Rma { .. }
            | Self::Cum { .. }
            | Self::TrueRange { .. }
            | Self::AnchoredVwap { .. } => state_bytes,
            Self::PreviousWhen { value } => state_bytes.saturating_add(
                value
                    .as_ref()
                    .map(|value| value.resource_usage().1)
                    .unwrap_or(0),
            ),
            Self::Sma { values }
            | Self::Wma { values }
            | Self::Window { values, .. }
            | Self::Pivot { values, .. }
            | Self::Stdev { values }
            | Self::Dev { values } => state_bytes
                .saturating_add(values.capacity().saturating_mul(size_of::<Option<f64>>())),
            Self::Vwma { values } => state_bytes.saturating_add(
                values
                    .capacity()
                    .saturating_mul(size_of::<Option<(f64, f64)>>()),
            ),
            Self::ExtremeBars { values, .. } => state_bytes.saturating_add(
                values
                    .capacity()
                    .saturating_mul(size_of::<Option<(f64, usize)>>()),
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct IntrinsicSignature {
    pub arguments: Vec<ArgumentSignature>,
    pub result: Type,
    pub variadic: bool,
    pub min_arguments: usize,
    pub(crate) warmup: Option<WarmupSpec>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum WarmupSpec {
    Window {
        argument: usize,
        preceding: usize,
    },
    Centered {
        left_argument: usize,
        right_argument: usize,
    },
}

impl IntrinsicSignature {
    pub(crate) fn at_least(mut self, arguments: usize) -> Self {
        self.min_arguments = arguments;
        self
    }

    pub(crate) fn windowed(mut self, argument: usize) -> Self {
        self.warmup = Some(WarmupSpec::Window {
            argument,
            preceding: 0,
        });
        self
    }

    pub(crate) fn windowed_with_history(mut self, argument: usize, preceding: usize) -> Self {
        self.warmup = Some(WarmupSpec::Window {
            argument,
            preceding,
        });
        self
    }

    pub(crate) fn centered(mut self, left: usize, right: usize) -> Self {
        self.warmup = Some(WarmupSpec::Centered {
            left_argument: left,
            right_argument: right,
        });
        self
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ArgumentSignature {
    pub name: &'static str,
    pub ty: Type,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IntrinsicEffects {
    pub stateful: bool,
}

impl IntrinsicEffects {
    pub const PURE: Self = Self { stateful: false };

    pub const STATEFUL: Self = Self { stateful: true };
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IntrinsicError {
    InvalidArguments(&'static str),
    InvalidState(&'static str),
    LimitExceeded(&'static str),
    ExecutionLimitExceeded,
}

impl Display for IntrinsicError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidArguments(message) | Self::InvalidState(message) => {
                formatter.write_str(message)
            }
            Self::LimitExceeded(resource) => {
                write!(formatter, "{resource} exceeds the runtime limit")
            }
            Self::ExecutionLimitExceeded => formatter.write_str("execution work limit exceeded"),
        }
    }
}

impl std::error::Error for IntrinsicError {}

pub struct IntrinsicEvalContext<'a> {
    pub bar_index: usize,
    pub bar_time: i64,
    /// When the bar closes (its open time on charts without a time frame).
    pub bar_end: i64,
    pub instrument_key: u64,
    pub instrument_asset: u8,
    pub max_heap_bytes: usize,
    pub max_window_length: usize,
    pub fixed_window: bool,
    pub max_collection_elements: usize,
    pub states: &'a mut BTreeMap<CallSiteId, IntrinsicState>,
    pub executed_work: &'a mut usize,
    pub max_work: usize,
}

impl IntrinsicEvalContext<'_> {
    pub(crate) fn charge(&mut self, work: usize) -> Result<(), IntrinsicError> {
        charge_intrinsic_work(self.executed_work, self.max_work, work)
    }
}

fn charge_intrinsic_work(
    used: &mut usize,
    limit: usize,
    work: usize,
) -> Result<(), IntrinsicError> {
    if crate::runtime::charge_work(used, limit, work) {
        Ok(())
    } else {
        Err(IntrinsicError::ExecutionLimitExceeded)
    }
}

pub type IntrinsicEvaluator = for<'a> fn(
    &mut IntrinsicEvalContext<'a>,
    CallSiteId,
    &[Value],
) -> Result<Value, IntrinsicError>;

#[derive(Clone)]
pub struct IntrinsicDefinition {
    pub name: QualifiedName,
    pub signature: IntrinsicSignature,
    pub effects: IntrinsicEffects,
    pub evaluator: IntrinsicEvaluator,
}

impl std::fmt::Debug for IntrinsicDefinition {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("IntrinsicDefinition")
            .field("name", &self.name)
            .field("signature", &self.signature)
            .field("effects", &self.effects)
            .finish()
    }
}

#[derive(Debug, Clone)]
pub struct IntrinsicRegistry {
    definitions: Vec<IntrinsicDefinition>,
    ids: BTreeMap<&'static str, IntrinsicId>,
}

impl IntrinsicRegistry {
    pub fn standard() -> Self {
        let mut registry = Self {
            definitions: Vec::new(),
            ids: BTreeMap::new(),
        };
        registry.register("math.abs", math_abs(), IntrinsicEffects::PURE, eval_abs);
        // VAYNEX additions: math and UTC calendar helpers for session/day based studies.
        registry.register("math.sqrt", math_abs(), IntrinsicEffects::PURE, eval_sqrt);
        registry.register("math.floor", math_abs(), IntrinsicEffects::PURE, eval_floor);
        registry.register("math.ceil", math_abs(), IntrinsicEffects::PURE, eval_ceil);
        registry.register("math.round", math_abs(), IntrinsicEffects::PURE, eval_round);
        registry.register("math.log", math_abs(), IntrinsicEffects::PURE, eval_ln);
        registry.register("math.pow", math_pow(), IntrinsicEffects::PURE, eval_pow);
        registry.register(
            "time.shift",
            time_shift(),
            IntrinsicEffects::PURE,
            eval_time_shift,
        );
        registry.register(
            "time.day",
            time_part(),
            IntrinsicEffects::PURE,
            eval_time_day,
        );
        registry.register(
            "time.week",
            time_part(),
            IntrinsicEffects::PURE,
            eval_time_week,
        );
        registry.register(
            "time.month",
            time_part(),
            IntrinsicEffects::PURE,
            eval_time_month,
        );
        registry.register(
            "time.hour",
            time_part(),
            IntrinsicEffects::PURE,
            eval_time_hour,
        );
        registry.register(
            "time.minute",
            time_part(),
            IntrinsicEffects::PURE,
            eval_time_minute,
        );
        registry.register(
            "time.dayofweek",
            time_part(),
            IntrinsicEffects::PURE,
            eval_time_dayofweek,
        );
        registry.register(
            "math.max",
            math_min_max(true),
            IntrinsicEffects::PURE,
            eval_max,
        );
        registry.register(
            "math.min",
            math_min_max(true),
            IntrinsicEffects::PURE,
            eval_min,
        );
        registry.register("ta.sma", ta_average(), IntrinsicEffects::STATEFUL, eval_sma);
        registry.register("ta.ema", ta_average(), IntrinsicEffects::STATEFUL, eval_ema);
        registry.register("ta.rma", ta_average(), IntrinsicEffects::STATEFUL, eval_rma);
        registry.register(
            "ta.rsi",
            ta_rsi_signature(),
            IntrinsicEffects::STATEFUL,
            eval_rsi,
        );
        registry.register(
            "ta.previous_when",
            ta_previous_when_signature(),
            IntrinsicEffects::STATEFUL,
            eval_previous_when,
        );
        registry.register(
            "ta.wma",
            signature(
                vec![
                    number("source", Qualifier::Series),
                    number("length", Qualifier::Series),
                ],
                Type::series(ValueType::Float),
                false,
            )
            .windowed(1),
            IntrinsicEffects::STATEFUL,
            eval_wma,
        );
        registry.register("ta.vwma", ta_vwma(), IntrinsicEffects::STATEFUL, eval_vwma);
        registry.register(
            "ta.highest",
            ta_window(),
            IntrinsicEffects::STATEFUL,
            eval_highest,
        );
        registry.register(
            "ta.lowest",
            ta_window(),
            IntrinsicEffects::STATEFUL,
            eval_lowest,
        );
        registry.register(
            "ta.pivothigh",
            ta_pivot(),
            IntrinsicEffects::STATEFUL,
            eval_pivothigh,
        );
        registry.register(
            "ta.pivotlow",
            ta_pivot(),
            IntrinsicEffects::STATEFUL,
            eval_pivotlow,
        );
        registry.register("ta.cum", ta_cum(), IntrinsicEffects::STATEFUL, eval_cum);
        registry.register(
            "ta.stdev",
            ta_window(),
            IntrinsicEffects::STATEFUL,
            eval_stdev,
        );
        registry.register("ta.dev", ta_window(), IntrinsicEffects::STATEFUL, eval_dev);
        registry.register(
            "ta.highestbars",
            ta_window(),
            IntrinsicEffects::STATEFUL,
            eval_highest_bars,
        );
        registry.register(
            "ta.lowestbars",
            ta_window(),
            IntrinsicEffects::STATEFUL,
            eval_lowest_bars,
        );
        registry.register(
            "ta.highestbars_recent",
            ta_window(),
            IntrinsicEffects::STATEFUL,
            |context, site, args| eval_extreme_bars(context, site, args, true, true),
        );
        registry.register(
            "ta.lowestbars_recent",
            ta_window(),
            IntrinsicEffects::STATEFUL,
            |context, site, args| eval_extreme_bars(context, site, args, false, true),
        );
        registry.register(
            "ta.tr",
            ta_tr_signature(),
            IntrinsicEffects::STATEFUL,
            eval_true_range,
        );
        registry.register(
            "ta.avwap",
            ta_avwap_signature(),
            IntrinsicEffects::STATEFUL,
            eval_anchored_vwap,
        );
        registry.register("nz", nz_signature(), IntrinsicEffects::PURE, eval_nz);
        registry.register(
            "na",
            signature(
                vec![ArgumentSignature {
                    name: "value",
                    ty: Type::series(ValueType::Any),
                }],
                Type::series(ValueType::Bool),
                false,
            ),
            IntrinsicEffects::PURE,
            eval_na,
        );
        registry.register(
            "coalesce",
            coalesce_signature(),
            IntrinsicEffects::PURE,
            eval_coalesce,
        );
        registry.register(
            "select",
            select_signature(),
            IntrinsicEffects::PURE,
            eval_select,
        );
        registry.register(
            "str.tostring",
            signature(
                vec![ArgumentSignature {
                    name: "value",
                    ty: Type::series(ValueType::Any),
                }],
                Type::series(ValueType::String),
                false,
            ),
            IntrinsicEffects::PURE,
            eval_tostring,
        );
        registry.register(
            "instrument.asset",
            signature(Vec::new(), Type::series(ValueType::String), false),
            IntrinsicEffects::PURE,
            eval_instrument_asset,
        );
        registry.register(
            "htf.mean",
            signature(
                vec![
                    ArgumentSignature {
                        name: "timeframe",
                        // any string, also one worked out on the chart (e.g. one step above it)
                        ty: Type::series(ValueType::String),
                    },
                    ArgumentSignature {
                        name: "field",
                        ty: Type::simple(ValueType::String),
                    },
                    ArgumentSignature {
                        name: "from_ago",
                        ty: Type::series(ValueType::Int),
                    },
                    ArgumentSignature {
                        name: "to_ago",
                        ty: Type::series(ValueType::Int),
                    },
                ],
                Type::series(ValueType::Float),
                false,
            ),
            IntrinsicEffects::PURE,
            eval_htf_mean,
        );
        registry.register(
            "htf.pivot_ago",
            signature(
                vec![
                    ArgumentSignature {
                        name: "timeframe",
                        ty: Type::series(ValueType::String),
                    },
                    ArgumentSignature {
                        name: "side",
                        ty: Type::simple(ValueType::String),
                    },
                    ArgumentSignature {
                        name: "radius",
                        ty: Type::series(ValueType::Int),
                    },
                ],
                Type::series(ValueType::Int),
                false,
            ),
            IntrinsicEffects::PURE,
            eval_htf_pivot_ago,
        );
        registry.register(
            "htf.highest",
            signature(
                vec![
                    ArgumentSignature {
                        name: "timeframe",
                        // any string, also one worked out on the chart (e.g. one step above it)
                        ty: Type::series(ValueType::String),
                    },
                    ArgumentSignature {
                        name: "field",
                        ty: Type::simple(ValueType::String),
                    },
                    ArgumentSignature {
                        name: "from_ago",
                        ty: Type::series(ValueType::Int),
                    },
                    ArgumentSignature {
                        name: "to_ago",
                        ty: Type::series(ValueType::Int),
                    },
                ],
                Type::series(ValueType::Float),
                false,
            ),
            IntrinsicEffects::PURE,
            eval_htf_highest,
        );
        registry.register(
            "htf.lowest",
            signature(
                vec![
                    ArgumentSignature {
                        name: "timeframe",
                        // any string, also one worked out on the chart (e.g. one step above it)
                        ty: Type::series(ValueType::String),
                    },
                    ArgumentSignature {
                        name: "field",
                        ty: Type::simple(ValueType::String),
                    },
                    ArgumentSignature {
                        name: "from_ago",
                        ty: Type::series(ValueType::Int),
                    },
                    ArgumentSignature {
                        name: "to_ago",
                        ty: Type::series(ValueType::Int),
                    },
                ],
                Type::series(ValueType::Float),
                false,
            ),
            IntrinsicEffects::PURE,
            eval_htf_lowest,
        );
        registry.register(
            "htf.absorb",
            signature(
                vec![
                    ArgumentSignature {
                        name: "timeframe",
                        ty: Type::series(ValueType::String),
                    },
                    ArgumentSignature {
                        name: "oldest_time",
                        ty: Type::series(ValueType::Float),
                    },
                    ArgumentSignature {
                        name: "rank",
                        ty: Type::series(ValueType::Int),
                    },
                ],
                Type::series(ValueType::Float),
                false,
            ),
            IntrinsicEffects::PURE,
            eval_htf_absorb,
        );
        registry.register(
            "htf.absorb_time",
            signature(
                vec![
                    ArgumentSignature {
                        name: "timeframe",
                        ty: Type::series(ValueType::String),
                    },
                    ArgumentSignature {
                        name: "oldest_time",
                        ty: Type::series(ValueType::Float),
                    },
                    ArgumentSignature {
                        name: "rank",
                        ty: Type::series(ValueType::Int),
                    },
                ],
                Type::series(ValueType::Float),
                false,
            ),
            IntrinsicEffects::PURE,
            eval_htf_absorb_time,
        );
        registry.register(
            "htf.azone",
            signature(
                vec![
                    ArgumentSignature {
                        name: "timeframe",
                        ty: Type::series(ValueType::String),
                    },
                    ArgumentSignature {
                        name: "rank",
                        ty: Type::series(ValueType::Int),
                    },
                    ArgumentSignature {
                        name: "field",
                        ty: Type::simple(ValueType::String),
                    },
                    ArgumentSignature {
                        name: "oldest_time",
                        ty: Type::series(ValueType::Float),
                    },
                    ArgumentSignature {
                        name: "bin",
                        ty: Type::series(ValueType::Float),
                    },
                    ArgumentSignature {
                        name: "back",
                        ty: Type::series(ValueType::Float),
                    },
                    ArgumentSignature {
                        name: "break_dist",
                        ty: Type::series(ValueType::Float),
                    },
                ],
                Type::series(ValueType::Float),
                false,
            ),
            IntrinsicEffects::PURE,
            eval_htf_azone,
        );
        registry.register(
            "htf.level",
            signature(
                vec![
                    ArgumentSignature {
                        name: "timeframe",
                        ty: Type::series(ValueType::String),
                    },
                    ArgumentSignature {
                        name: "level",
                        ty: Type::series(ValueType::Float),
                    },
                    ArgumentSignature {
                        name: "direction",
                        ty: Type::series(ValueType::Float),
                    },
                    ArgumentSignature {
                        name: "tolerance",
                        ty: Type::series(ValueType::Float),
                    },
                    ArgumentSignature {
                        name: "break_dist",
                        ty: Type::series(ValueType::Float),
                    },
                    ArgumentSignature {
                        name: "since_time",
                        ty: Type::series(ValueType::Float),
                    },
                ],
                Type::series(ValueType::Float),
                false,
            ),
            IntrinsicEffects::PURE,
            eval_htf_level,
        );
        registry.register(
            "htf.level_odds",
            signature(
                vec![
                    ArgumentSignature {
                        name: "timeframe",
                        ty: Type::series(ValueType::String),
                    },
                    ArgumentSignature {
                        name: "back",
                        ty: Type::series(ValueType::Float),
                    },
                    ArgumentSignature {
                        name: "direction",
                        ty: Type::series(ValueType::Float),
                    },
                ],
                Type::series(ValueType::Float),
                false,
            ),
            IntrinsicEffects::PURE,
            eval_htf_level_odds,
        );
        let float = |name| ArgumentSignature {
            name,
            ty: Type::series(ValueType::Float),
        };
        let string = |name| ArgumentSignature {
            name,
            ty: Type::series(ValueType::String),
        };
        registry.register(
            "htf.hvn_odds",
            signature(
                vec![
                    string("period"),
                    string("timeframe"),
                    float("bin"),
                    float("relative"),
                    float("nodes"),
                    float("min_strength"),
                ],
                Type::series(ValueType::Float),
                false,
            ),
            IntrinsicEffects::PURE,
            eval_htf_hvn_odds,
        );
        registry.register(
            "htf.absorb_odds",
            signature(
                vec![string("timeframe"), float("bin")],
                Type::series(ValueType::Float),
                false,
            ),
            IntrinsicEffects::PURE,
            eval_htf_absorb_odds,
        );
        registry.register(
            "htf.swing_odds",
            signature(
                vec![ArgumentSignature {
                    name: "side",
                    ty: Type::series(ValueType::Float),
                }],
                Type::series(ValueType::Float),
                false,
            ),
            IntrinsicEffects::PURE,
            eval_htf_swing_odds,
        );
        registry.register(
            "htf.touch",
            signature(
                vec![
                    ArgumentSignature {
                        name: "timeframe",
                        ty: Type::series(ValueType::String),
                    },
                    ArgumentSignature {
                        name: "level",
                        ty: Type::series(ValueType::Float),
                    },
                    ArgumentSignature {
                        name: "since_time",
                        ty: Type::series(ValueType::Float),
                    },
                    ArgumentSignature {
                        name: "away",
                        ty: Type::series(ValueType::Float),
                    },
                    ArgumentSignature {
                        name: "back",
                        ty: Type::series(ValueType::Float),
                    },
                    ArgumentSignature {
                        name: "break_dist",
                        ty: Type::series(ValueType::Float),
                    },
                ],
                Type::series(ValueType::Float),
                false,
            ),
            IntrinsicEffects::PURE,
            eval_htf_touch,
        );
        registry.register(
            "htf.touch_close",
            signature(
                vec![
                    ArgumentSignature {
                        name: "timeframe",
                        ty: Type::series(ValueType::String),
                    },
                    ArgumentSignature {
                        name: "level",
                        ty: Type::series(ValueType::Float),
                    },
                    ArgumentSignature {
                        name: "since_time",
                        ty: Type::series(ValueType::Float),
                    },
                    ArgumentSignature {
                        name: "away",
                        ty: Type::series(ValueType::Float),
                    },
                    ArgumentSignature {
                        name: "back",
                        ty: Type::series(ValueType::Float),
                    },
                    ArgumentSignature {
                        name: "break_dist",
                        ty: Type::series(ValueType::Float),
                    },
                ],
                Type::series(ValueType::Float),
                false,
            ),
            IntrinsicEffects::PURE,
            eval_htf_touch_close,
        );
        registry.register(
            "htf.profile_reaction",
            signature(
                vec![
                    ArgumentSignature {
                        name: "kind",
                        ty: Type::simple(ValueType::String),
                    },
                    ArgumentSignature {
                        name: "field",
                        ty: Type::simple(ValueType::String),
                    },
                ],
                Type::series(ValueType::Float),
                false,
            ),
            IntrinsicEffects::PURE,
            eval_profile_reaction,
        );
        registry.register(
            "htf.barpoc",
            signature(
                vec![
                    ArgumentSignature {
                        name: "timeframe",
                        ty: Type::series(ValueType::String),
                    },
                    ArgumentSignature {
                        name: "sub_timeframe",
                        ty: Type::series(ValueType::String),
                    },
                    ArgumentSignature {
                        name: "oldest_time",
                        ty: Type::series(ValueType::Float),
                    },
                    ArgumentSignature {
                        name: "rank",
                        ty: Type::series(ValueType::Int),
                    },
                    ArgumentSignature {
                        name: "field",
                        ty: Type::simple(ValueType::String),
                    },
                ],
                Type::series(ValueType::Float),
                false,
            ),
            IntrinsicEffects::PURE,
            eval_htf_barpoc,
        );
        for (name, evaluate) in [
            ("htf.hvn_node", eval_htf_hvn_node as IntrinsicEvaluator),
            (
                "htf.hvn_node_pct",
                eval_htf_hvn_node_pct as IntrinsicEvaluator,
            ),
        ] {
            registry.register(
                name,
                signature(
                    vec![
                        ArgumentSignature {
                            name: "timeframe",
                            ty: Type::series(ValueType::String),
                        },
                        ArgumentSignature {
                            name: "from_time",
                            ty: Type::series(ValueType::Float),
                        },
                        ArgumentSignature {
                            name: "to_time",
                            ty: Type::series(ValueType::Float),
                        },
                        ArgumentSignature {
                            name: "bin",
                            ty: Type::series(ValueType::Float),
                        },
                        ArgumentSignature {
                            name: "rank",
                            ty: Type::series(ValueType::Int),
                        },
                        ArgumentSignature {
                            name: "field",
                            ty: Type::simple(ValueType::String),
                        },
                    ],
                    Type::series(ValueType::Float),
                    false,
                ),
                IntrinsicEffects::PURE,
                evaluate,
            );
        }
        registry.register(
            "htf.hvn",
            signature(
                vec![
                    ArgumentSignature {
                        name: "timeframe",
                        ty: Type::series(ValueType::String),
                    },
                    ArgumentSignature {
                        name: "from_time",
                        ty: Type::series(ValueType::Float),
                    },
                    ArgumentSignature {
                        name: "to_time",
                        ty: Type::series(ValueType::Float),
                    },
                    ArgumentSignature {
                        name: "bin",
                        ty: Type::series(ValueType::Float),
                    },
                    ArgumentSignature {
                        name: "rank",
                        ty: Type::series(ValueType::Int),
                    },
                ],
                Type::series(ValueType::Float),
                false,
            ),
            IntrinsicEffects::PURE,
            eval_htf_hvn,
        );
        registry.register(
            "htf.value",
            signature(
                vec![
                    ArgumentSignature {
                        name: "timeframe",
                        // any string, also one worked out on the chart (e.g. one step above it)
                        ty: Type::series(ValueType::String),
                    },
                    ArgumentSignature {
                        name: "field",
                        ty: Type::simple(ValueType::String),
                    },
                    ArgumentSignature {
                        name: "ago",
                        ty: Type::series(ValueType::Int),
                    },
                ],
                Type::series(ValueType::Float),
                false,
            ),
            IntrinsicEffects::PURE,
            eval_htf_value,
        );
        registry.register(
            "feed.value",
            signature(
                vec![
                    ArgumentSignature {
                        name: "series",
                        ty: Type::series(ValueType::String),
                    },
                    ArgumentSignature {
                        name: "ago",
                        ty: Type::series(ValueType::Int),
                    },
                ],
                Type::series(ValueType::Float),
                false,
            ),
            IntrinsicEffects::PURE,
            eval_feed_value,
        );
        registry.register(
            "str.fixed",
            signature(
                vec![
                    ArgumentSignature {
                        name: "value",
                        ty: Type::series(ValueType::Float),
                    },
                    ArgumentSignature {
                        name: "decimals",
                        ty: Type::simple(ValueType::Int),
                    },
                ],
                Type::series(ValueType::String),
                false,
            ),
            IntrinsicEffects::PURE,
            eval_str_fixed,
        );
        registry.register(
            "color.rgb",
            color_rgb_signature(),
            IntrinsicEffects::PURE,
            eval_color_rgb,
        );
        registry.register(
            "array.new",
            signature(Vec::new(), Type::simple(ValueType::Array), true),
            IntrinsicEffects::PURE,
            eval_array_new,
        );
        registry.register(
            "array.push",
            signature(
                vec![
                    ArgumentSignature {
                        name: "array",
                        ty: Type::series(ValueType::Array),
                    },
                    ArgumentSignature {
                        name: "value",
                        ty: Type::series(ValueType::Any),
                    },
                ],
                Type::series(ValueType::Array),
                false,
            ),
            IntrinsicEffects::PURE,
            eval_array_push,
        );
        registry.register(
            "array.get",
            signature(
                vec![
                    ArgumentSignature {
                        name: "array",
                        ty: Type::series(ValueType::Array),
                    },
                    ArgumentSignature {
                        name: "index",
                        ty: Type::series(ValueType::Int),
                    },
                ],
                Type::series(ValueType::Any),
                false,
            ),
            IntrinsicEffects::PURE,
            eval_array_get,
        );
        registry.register(
            "array.size",
            signature(
                vec![ArgumentSignature {
                    name: "array",
                    ty: Type::series(ValueType::Array),
                }],
                Type::series(ValueType::Int),
                false,
            ),
            IntrinsicEffects::PURE,
            eval_array_size,
        );
        registry.register(
            "array.near",
            signature(
                vec![
                    ArgumentSignature {
                        name: "array",
                        ty: Type::series(ValueType::Array),
                    },
                    ArgumentSignature {
                        name: "value",
                        ty: Type::series(ValueType::Float),
                    },
                    ArgumentSignature {
                        name: "tolerance",
                        ty: Type::series(ValueType::Float),
                    },
                ],
                Type::series(ValueType::Bool),
                false,
            ),
            IntrinsicEffects::PURE,
            eval_array_near,
        );
        registry.register(
            "record.new",
            signature(Vec::new(), Type::simple(ValueType::Record), false),
            IntrinsicEffects::PURE,
            eval_record_new,
        );
        registry.register(
            "record.set",
            signature(
                vec![
                    ArgumentSignature {
                        name: "record",
                        ty: Type::series(ValueType::Record),
                    },
                    ArgumentSignature {
                        name: "key",
                        ty: Type::series(ValueType::String),
                    },
                    ArgumentSignature {
                        name: "value",
                        ty: Type::series(ValueType::Any),
                    },
                ],
                Type::series(ValueType::Record),
                false,
            ),
            IntrinsicEffects::PURE,
            eval_record_set,
        );
        registry.register(
            "record.get",
            signature(
                vec![
                    ArgumentSignature {
                        name: "record",
                        ty: Type::series(ValueType::Record),
                    },
                    ArgumentSignature {
                        name: "key",
                        ty: Type::series(ValueType::String),
                    },
                ],
                Type::series(ValueType::Any),
                false,
            ),
            IntrinsicEffects::PURE,
            eval_record_get,
        );
        registry
    }

    pub fn get(&self, id: IntrinsicId) -> Option<&IntrinsicDefinition> {
        self.definitions.get(id.0)
    }

    pub fn find(&self, name: &str) -> Option<(IntrinsicId, &IntrinsicDefinition)> {
        let id = *self.ids.get(name)?;
        Some((id, &self.definitions[id.0]))
    }

    pub fn register(
        &mut self,
        name: &'static str,
        signature: IntrinsicSignature,
        effects: IntrinsicEffects,
        evaluator: IntrinsicEvaluator,
    ) -> IntrinsicId {
        let id = IntrinsicId(self.definitions.len());
        self.ids.insert(name, id);
        self.definitions.push(IntrinsicDefinition {
            name,
            signature,
            effects,
            evaluator,
        });
        id
    }
}

fn signature(
    arguments: Vec<ArgumentSignature>,
    result: Type,
    variadic: bool,
) -> IntrinsicSignature {
    IntrinsicSignature {
        arguments,
        result,
        variadic,
        min_arguments: 0,
        warmup: None,
    }
}

fn number(name: &'static str, qualifier: Qualifier) -> ArgumentSignature {
    ArgumentSignature {
        name,
        ty: Type {
            value: ValueType::Float,
            qualifier,
        },
    }
}

fn math_abs() -> IntrinsicSignature {
    signature(
        vec![number("value", Qualifier::Series)],
        Type::series(ValueType::Float),
        false,
    )
}

fn math_pow() -> IntrinsicSignature {
    signature(
        vec![
            number("base", Qualifier::Series),
            number("exponent", Qualifier::Series),
        ],
        Type::series(ValueType::Float),
        false,
    )
}

/// `time.day(t)` and friends: UTC calendar fields of a Unix-ms time. Use
/// `time.shift(t, hours)` first to count days on a broker or exchange session clock.
fn time_part() -> IntrinsicSignature {
    signature(
        vec![ArgumentSignature {
            name: "time",
            ty: Type::series(ValueType::Time),
        }],
        Type::series(ValueType::Int),
        false,
    )
}

fn time_shift() -> IntrinsicSignature {
    signature(
        vec![
            ArgumentSignature {
                name: "time",
                ty: Type::series(ValueType::Time),
            },
            number("hours", Qualifier::Series),
        ],
        Type::series(ValueType::Time),
        false,
    )
}

fn math_min_max(variadic: bool) -> IntrinsicSignature {
    signature(
        vec![
            number("left", Qualifier::Series),
            number("right", Qualifier::Series),
        ],
        Type::series(ValueType::Float),
        variadic,
    )
    .at_least(2)
}

fn ta_average() -> IntrinsicSignature {
    signature(
        vec![
            number("source", Qualifier::Series),
            ArgumentSignature {
                name: "length",
                ty: Type::simple(ValueType::Int),
            },
        ],
        Type::series(ValueType::Float),
        false,
    )
    .windowed(1)
}

fn ta_rsi_signature() -> IntrinsicSignature {
    ta_average().windowed_with_history(1, 1)
}

fn ta_previous_when_signature() -> IntrinsicSignature {
    signature(
        vec![
            ArgumentSignature {
                name: "condition",
                ty: Type::series(ValueType::Bool),
            },
            number("source", Qualifier::Series),
        ],
        Type::series(ValueType::Any),
        false,
    )
}

fn nz_signature() -> IntrinsicSignature {
    signature(
        vec![
            number("source", Qualifier::Series),
            number("replacement", Qualifier::Simple),
        ],
        Type::series(ValueType::Float),
        false,
    )
}

fn ta_vwma() -> IntrinsicSignature {
    signature(
        vec![
            number("source", Qualifier::Series),
            number("volume", Qualifier::Series),
            ArgumentSignature {
                name: "length",
                ty: Type::simple(ValueType::Int),
            },
        ],
        Type::series(ValueType::Float),
        false,
    )
    .windowed(2)
}

fn ta_window() -> IntrinsicSignature {
    signature(
        vec![
            number("source", Qualifier::Series),
            ArgumentSignature {
                name: "length",
                ty: Type::simple(ValueType::Int),
            },
        ],
        Type::series(ValueType::Float),
        false,
    )
    .windowed(1)
}

fn ta_pivot() -> IntrinsicSignature {
    signature(
        vec![
            number("source", Qualifier::Series),
            ArgumentSignature {
                name: "left",
                ty: Type::simple(ValueType::Int),
            },
            ArgumentSignature {
                name: "right",
                ty: Type::simple(ValueType::Int),
            },
        ],
        Type::series(ValueType::Float),
        false,
    )
    .centered(1, 2)
}

fn ta_cum() -> IntrinsicSignature {
    signature(
        vec![number("source", Qualifier::Series)],
        Type::series(ValueType::Float),
        false,
    )
}

fn ta_tr_signature() -> IntrinsicSignature {
    signature(
        vec![
            number("high", Qualifier::Series),
            number("low", Qualifier::Series),
            number("close", Qualifier::Series),
        ],
        Type::series(ValueType::Float),
        false,
    )
}

fn ta_avwap_signature() -> IntrinsicSignature {
    signature(
        vec![
            number("source", Qualifier::Series),
            number("volume", Qualifier::Series),
            ArgumentSignature {
                name: "anchor",
                ty: Type::simple(ValueType::String),
            },
        ],
        Type::series(ValueType::Float),
        false,
    )
}

fn select_signature() -> IntrinsicSignature {
    signature(
        vec![
            ArgumentSignature {
                name: "condition",
                ty: Type::series(ValueType::Bool),
            },
            ArgumentSignature {
                name: "when_true",
                ty: Type::series(ValueType::Any),
            },
            ArgumentSignature {
                name: "when_false",
                ty: Type::series(ValueType::Any),
            },
        ],
        Type::series(ValueType::Any),
        false,
    )
}

fn coalesce_signature() -> IntrinsicSignature {
    signature(
        vec![
            ArgumentSignature {
                name: "source",
                ty: Type::series(ValueType::Any),
            },
            ArgumentSignature {
                name: "fallback",
                ty: Type::series(ValueType::Any),
            },
        ],
        Type::series(ValueType::Any),
        false,
    )
}

fn color_rgb_signature() -> IntrinsicSignature {
    signature(
        vec![
            ArgumentSignature {
                name: "red",
                ty: Type::series(ValueType::Int),
            },
            ArgumentSignature {
                name: "green",
                ty: Type::series(ValueType::Int),
            },
            ArgumentSignature {
                name: "blue",
                ty: Type::series(ValueType::Int),
            },
            ArgumentSignature {
                name: "alpha",
                ty: Type::series(ValueType::Int),
            },
        ],
        Type::series(ValueType::Color),
        true,
    )
    .at_least(3)
}

fn eval_abs(
    _context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    let Some(value) = args.first().and_then(Value::as_float) else {
        return Ok(Value::Na);
    };
    Ok(float_value(value.abs()))
}

fn unary_float(args: &[Value], f: impl Fn(f64) -> f64) -> Result<Value, IntrinsicError> {
    let Some(value) = args.first().and_then(Value::as_float) else {
        return Ok(Value::Na);
    };
    Ok(float_value(f(value)))
}

fn eval_sqrt(
    _context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    unary_float(args, |v| if v < 0.0 { f64::NAN } else { v.sqrt() })
}

fn eval_floor(
    _context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    unary_float(args, f64::floor)
}

fn eval_ceil(
    _context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    unary_float(args, f64::ceil)
}

fn eval_round(
    _context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    unary_float(args, f64::round)
}

fn eval_ln(
    _context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    unary_float(args, |v| if v <= 0.0 { f64::NAN } else { v.ln() })
}

fn eval_pow(
    _context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    let (Some(base), Some(exponent)) = (
        args.first().and_then(Value::as_float),
        args.get(1).and_then(Value::as_float),
    ) else {
        return Ok(Value::Na);
    };
    Ok(float_value(base.powf(exponent)))
}

const MS_PER_HOUR: i64 = 3_600_000;
const MS_PER_DAY: i64 = 86_400_000;

/// Unix-ms time shifted by the optional hour offset, or `None` for missing input.
fn shifted_ms(args: &[Value]) -> Option<i64> {
    let time = args.first().and_then(Value::as_int)?;
    let offset_hours = match args.get(1) {
        None => 0.0,
        Some(value) => value.as_float()?,
    };
    Some(time + (offset_hours * MS_PER_HOUR as f64).round() as i64)
}

/// Days since 1970-01-01 of a shifted time.
fn day_index(args: &[Value]) -> Option<i64> {
    shifted_ms(args).map(|ms| ms.div_euclid(MS_PER_DAY))
}

/// Proleptic Gregorian (year, month 1-12) for a day index (Howard Hinnant's algorithm).
fn civil_year_month(days: i64) -> (i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month)
}

fn int_result(value: Option<i64>) -> Result<Value, IntrinsicError> {
    Ok(value.map_or(Value::Na, Value::Int))
}

fn eval_time_shift(
    _context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    int_result(shifted_ms(args))
}

fn eval_time_day(
    _context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    int_result(day_index(args))
}

fn eval_time_week(
    _context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    // 1970-01-01 was a Thursday; +3 makes weeks start on Monday.
    int_result(day_index(args).map(|d| (d + 3).div_euclid(7)))
}

fn eval_time_month(
    _context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    int_result(day_index(args).map(|d| {
        let (year, month) = civil_year_month(d);
        (year - 1970) * 12 + (month - 1)
    }))
}

fn eval_time_hour(
    _context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    int_result(shifted_ms(args).map(|ms| ms.rem_euclid(MS_PER_DAY) / MS_PER_HOUR))
}

fn eval_time_minute(
    _context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    int_result(shifted_ms(args).map(|ms| ms.rem_euclid(MS_PER_HOUR) / 60_000))
}

fn eval_time_dayofweek(
    _context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    // 1 = Monday ... 7 = Sunday
    int_result(day_index(args).map(|d| (d + 3).rem_euclid(7) + 1))
}

#[cfg(test)]
mod vaynex_calendar_tests {
    use super::*;

    fn t(ms: i64) -> Vec<Value> {
        vec![Value::Int(ms)]
    }

    #[test]
    fn calendar_fields_match_known_dates() {
        // 2026-11-15 13:45 UTC, a Sunday
        let ms = 1_794_750_300_000;
        assert_eq!(day_index(&t(ms)), Some(20_772));
        assert_eq!(civil_year_month(20_772), (2026, 11));
        assert_eq!(
            shifted_ms(&t(ms)).map(|m| m.rem_euclid(MS_PER_DAY) / MS_PER_HOUR),
            Some(13)
        );
        assert_eq!(
            day_index(&t(ms)).map(|d| (d + 3).rem_euclid(7) + 1),
            Some(7)
        );
        // 1970-01-05 was the first Monday: week index increments there
        assert_eq!((4_i64 + 3).div_euclid(7), 1);
        assert_eq!((3_i64 + 3).div_euclid(7), 0);
    }

    #[test]
    fn offset_shifts_the_day_boundary() {
        // 23:30 UTC with +2h broker offset is already the next broker day
        let ms = 20_000 * MS_PER_DAY + 23 * MS_PER_HOUR + 30 * 60_000;
        assert_eq!(day_index(&t(ms)), Some(20_000));
        assert_eq!(day_index(&[Value::Int(ms), Value::Int(2)]), Some(20_001));
    }

    #[test]
    fn leap_year_months() {
        // 2024-02-29 = day 19782
        assert_eq!(civil_year_month(19_782), (2024, 2));
        assert_eq!(civil_year_month(19_783), (2024, 3));
    }
}

fn eval_max(
    _context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    fold_min_max(args, f64::max)
}

fn eval_min(
    _context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    fold_min_max(args, f64::min)
}

fn fold_min_max(args: &[Value], operation: fn(f64, f64) -> f64) -> Result<Value, IntrinsicError> {
    if args.iter().any(Value::is_na) {
        return Ok(Value::Na);
    }
    let mut values = args.iter().filter_map(Value::as_float);
    let Some(first) = values.next() else {
        return Ok(Value::Na);
    };
    Ok(float_value(values.fold(first, operation)))
}

fn eval_nz(
    context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    context.charge(
        args.iter()
            .fold(0usize, |work, value| work.saturating_add(value.copy_work())),
    )?;
    let source = args
        .first()
        .ok_or(IntrinsicError::InvalidArguments("nz expects a source"))?;
    if source.is_na() {
        Ok(args.get(1).cloned().unwrap_or(Value::Float(0.0)))
    } else {
        Ok(source.clone())
    }
}

fn eval_na(
    _context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    Ok(Value::Bool(args.first().is_some_and(Value::is_na)))
}

fn eval_coalesce(
    _context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    let source = args.first().ok_or(IntrinsicError::InvalidArguments(
        "coalesce expects a source",
    ))?;
    Ok(if source.is_na() {
        args.get(1).cloned().unwrap_or(Value::Na)
    } else {
        source.clone()
    })
}

fn eval_select(
    _context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    let condition = args.first().ok_or(IntrinsicError::InvalidArguments(
        "select expects a condition",
    ))?;
    Ok(if condition.is_truthy() {
        args.get(1).cloned().unwrap_or(Value::Na)
    } else {
        args.get(2).cloned().unwrap_or(Value::Na)
    })
}

fn eval_tostring(
    context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    context.charge(
        args.iter()
            .fold(0usize, |work, value| work.saturating_add(value.copy_work())),
    )?;
    let value = args.first().cloned().unwrap_or(Value::Na);
    let text = match value {
        Value::Int(value) => value.to_string(),
        Value::Float(value) => value.to_string(),
        Value::Bool(value) => value.to_string(),
        Value::String(value) => value,
        Value::Color(value) => format!("#{:08x}", value),
        Value::Tuple(values) => format!("({} values)", values.len()),
        Value::Array(values) => format!("[{} values]", values.len()),
        Value::Record(values) => format!("{{{} fields}}", values.len()),
        Value::Na => "na".to_owned(),
    };
    Ok(Value::String(text))
}

/// "gold", "btc" or "other" (InstrumentContext::asset).
fn eval_instrument_asset(
    context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    _args: &[Value],
) -> Result<Value, IntrinsicError> {
    Ok(Value::String(
        match context.instrument_asset {
            1 => "gold",
            2 => "btc",
            _ => "other",
        }
        .to_owned(),
    ))
}

/// htf.value("D", "high", 1): a field of the higher-time-frame bar `ago` bars before the one
/// containing this bar (0 = that bar, still forming on the live bar). Fields: open, high, low,
/// close, volume, time, month (1-12 UTC). na until the host has fetched that time frame.
fn eval_htf_value(
    context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    context.charge(4)?;
    let (Some(Value::String(tf)), Some(Value::String(field))) = (args.first(), args.get(1)) else {
        return Ok(Value::Na);
    };
    let Some(ago) = args
        .get(2)
        .and_then(Value::as_int)
        .and_then(|ago| usize::try_from(ago).ok())
    else {
        return Ok(Value::Na);
    };
    let Some(bars) = crate::htf::bars_for(context.instrument_key, tf) else {
        return Ok(Value::Na);
    };
    let Some(bar) = crate::htf::bar_at(&bars, context.bar_time, ago) else {
        return Ok(Value::Na);
    };
    Ok(match field.as_str() {
        "time" => Value::Int(bar.time),
        "month" => Value::Int(utc_month(bar.time)),
        name => crate::htf::field(&bar, name).map_or(Value::Na, Value::Float),
    })
}

/// feed.value(series, ago): the point of an outside series (crate::feed) known when the bar
/// closed, `ago` points back; na before the series is loaded or where the market has none.
fn eval_feed_value(
    context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    context.charge(4)?;
    let Some(Value::String(series)) = args.first() else {
        return Ok(Value::Na);
    };
    let Some(ago) = args
        .get(1)
        .and_then(Value::as_int)
        .and_then(|ago| usize::try_from(ago).ok())
    else {
        return Ok(Value::Na);
    };
    Ok(
        crate::feed::value(context.instrument_key, series, context.bar_end, ago)
            .map_or(Value::Na, Value::Float),
    )
}

/// htf.absorb(tf, oldest_time, rank) / htf.absorb_time(..): the middle / open time of the rank-th newest
/// absorption bar (crate::htf::absorption_bars) since oldest_time; na when there is none.
fn eval_htf_absorb_field(
    context: &mut IntrinsicEvalContext<'_>,
    args: &[Value],
    time_field: bool,
) -> Result<Value, IntrinsicError> {
    let Some(Value::String(tf)) = args.first() else {
        return Ok(Value::Na);
    };
    let Some(oldest) = args.get(1).and_then(Value::as_float) else {
        return Ok(Value::Na);
    };
    let Some(rank) = args
        .get(2)
        .and_then(Value::as_int)
        .and_then(|r| usize::try_from(r).ok())
    else {
        return Ok(Value::Na);
    };
    let Some(bars) = crate::htf::bars_for(context.instrument_key, tf) else {
        return Ok(Value::Na);
    };
    context.charge(16 + bars.len() / 8)?;
    Ok(
        crate::htf::absorption_bars(&bars, context.bar_time, oldest as i64)
            .get(rank)
            .map_or(Value::Na, |(t, mid)| {
                if time_field {
                    Value::Int(*t)
                } else {
                    Value::Float(*mid)
                }
            }),
    )
}

fn eval_htf_absorb(
    context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    eval_htf_absorb_field(context, args, false)
}

fn eval_htf_absorb_time(
    context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    eval_htf_absorb_field(context, args, true)
}

/// htf.azone(tf, rank, field, oldest_time, bin, back, break): the rank-th newest absorption zone
/// (crate::htf::absorption_zones on tf absorption bars - M1 / M5 / M15 / M30 / H1 / H4 - with the
/// previous day's M15 volume nodes, H1 touches, D days);
/// field "price" / "time" / "touch" / "status" / "side". The zones of one bar are worked out once.
fn eval_htf_azone(
    context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    type Key = (
        u64,
        u64,
        i64,
        u64,
        u64,
        u64,
        u64,
        usize,
        usize,
        usize,
        usize,
    );
    thread_local! {
        // a few entries: one per time frame a chart's scripts ask for
        static CACHE: std::cell::RefCell<Vec<(Key, std::rc::Rc<Vec<crate::htf::AbsorptionZone>>)>> =
            const { std::cell::RefCell::new(Vec::new()) };
    }
    let Some(Value::String(tf)) = args.first() else {
        return Ok(Value::Na);
    };
    let Some(rank) = args
        .get(1)
        .and_then(Value::as_int)
        .and_then(|r| usize::try_from(r).ok())
    else {
        return Ok(Value::Na);
    };
    let Some(Value::String(field)) = args.get(2) else {
        return Ok(Value::Na);
    };
    let num = |i: usize| args.get(i).and_then(Value::as_float);
    let (Some(oldest), Some(bin), Some(back), Some(brk)) = (num(3), num(4), num(5), num(6)) else {
        return Ok(Value::Na);
    };
    let Some(abs_ms) = crate::htf::timeframe_ms(tf) else {
        return Ok(Value::Na);
    };
    // how long an absorption level waits for its first touch, in H1 bars (as measured)
    let life = crate::htf::absorption_life(abs_ms as i64);
    context.charge(24)?;
    const M15_MS: u64 = 900_000;
    const H1_MS: u64 = 3_600_000;
    // the history the zones need, fetched by the host if it is not loaded yet
    let key = context.instrument_key;
    let from = oldest as i64 - 3 * 86_400_000;
    crate::htf::request_coverage(key, M15_MS, from);
    crate::htf::request_coverage(key, H1_MS, from);
    crate::htf::request_coverage(key, abs_ms, from);
    let (Some(abs_bars), Some(m15), Some(h1), Some(days)) = (
        crate::htf::bars_for(key, tf),
        crate::htf::bars_for(key, "M15"),
        crate::htf::bars_for(key, "H1"),
        crate::htf::bars_for(key, "D"),
    ) else {
        return Ok(Value::Na);
    };
    let cache_key: Key = (
        key,
        abs_ms,
        context.bar_time,
        (oldest as i64) as u64,
        bin.to_bits(),
        back.to_bits(),
        brk.to_bits(),
        abs_bars.len(),
        m15.len(),
        h1.len(),
        days.len(),
    );
    let zones = CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some((_, zones)) = cache.iter().find(|(k, _)| *k == cache_key) {
            return zones.clone();
        }
        let zones = std::rc::Rc::new(crate::htf::absorption_zones(
            &abs_bars,
            abs_ms as i64,
            &h1,
            &days,
            &m15,
            context.bar_time,
            oldest as i64,
            bin,
            life,
            back,
            brk,
        ));
        cache.push((cache_key, zones.clone()));
        if cache.len() > 12 {
            cache.remove(0);
        }
        zones
    });
    let Some(zone) = zones.get(rank) else {
        return Ok(Value::Na);
    };
    Ok(match field.as_str() {
        "price" => Value::Float(zone.price),
        "time" => Value::Int(zone.time),
        "touch" => zone.touch.map_or(Value::Na, Value::Int),
        "status" => Value::Int(i64::from(zone.status)),
        "side" => Value::Int(i64::from(zone.side)),
        "live" => Value::Int(i64::from(zone.live)),
        "volume_ratio" => abs_bars
            .binary_search_by_key(&zone.time, |bar| bar.time)
            .ok()
            .filter(|&index| index >= 20)
            .and_then(|index| {
                let mean = abs_bars[index - 20..index]
                    .iter()
                    .map(|bar| bar.volume)
                    .sum::<f64>()
                    / 20.0;
                (mean > 0.0).then(|| Value::Float(abs_bars[index].volume / mean))
            })
            .unwrap_or(Value::Na),
        _ => Value::Na,
    })
}

/// htf.level(tf, level, direction, tolerance, break_dist, since_time): what price did at a level on
/// the tf bars since it formed (crate::htf::level_state), as state + 10 x touches: 31 = came to it
/// three times and broke it. direction > 0: a high (broken upwards), else a low.
fn eval_htf_level(
    context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    let Some(Value::String(tf)) = args.first() else {
        return Ok(Value::Na);
    };
    let num = |i: usize| args.get(i).and_then(Value::as_float);
    let (Some(level), Some(direction), Some(tol), Some(buf), Some(since)) =
        (num(1), num(2), num(3), num(4), num(5))
    else {
        return Ok(Value::Na);
    };
    let Some(tf_ms) = crate::htf::timeframe_ms(tf) else {
        return Ok(Value::Na);
    };
    crate::htf::request_coverage(context.instrument_key, tf_ms, since as i64);
    let Some(bars) = crate::htf::bars_for(context.instrument_key, tf) else {
        return Ok(Value::Na);
    };
    context.charge(16 + bars.len() / 8)?;
    let (touches, state) = crate::htf::level_state(
        &bars,
        context.bar_time,
        level,
        direction > 0.0,
        tol,
        buf,
        since as i64,
    );
    Ok(Value::Float(f64::from(touches) * 10.0 + f64::from(state)))
}

/// htf.level_odds(tf, back, direction): over the last year of H1 bars, how often the highest
/// high (direction > 0) / lowest low of the `back` tf periods before held when price first came to
/// it in the next period, and how often other prices nearby did (crate::htf::level_odds), as
/// touches x 1000000 + held % x 1000 + others' %: 57044050 = 57 touches, 44% held, others 50%.
fn eval_htf_level_odds(
    context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    let Some(Value::String(tf)) = args.first() else {
        return Ok(Value::Na);
    };
    let num = |i: usize| args.get(i).and_then(Value::as_float);
    let (Some(back), Some(direction)) = (num(1), num(2)) else {
        return Ok(Value::Na);
    };
    const YEAR_MS: i64 = 365 * 86_400_000;
    crate::htf::request_coverage(
        context.instrument_key,
        3_600_000,
        // whole days, or every bar would ask for a little less
        (context.bar_time - YEAR_MS) / 86_400_000 * 86_400_000,
    );
    context.charge(64)?;
    let Some(odds) = crate::htf::period_odds(
        context.instrument_key,
        tf,
        back.clamp(1.0, 400.0) as usize,
        direction > 0.0,
        context.bar_time,
    ) else {
        return Ok(Value::Na);
    };
    Ok(odds_value(odds))
}

fn odds_value(odds: crate::htf::LevelOdds) -> Value {
    if odds.touches == 0 || odds.other_touches == 0 {
        return Value::Na;
    }
    Value::Float(
        f64::from(odds.touches) * 1e6
            + odds.held_pct().round() * 1e3
            + odds.chance_pct().round(),
    )
}

/// Asks for `days` whole days of bars before this one.
fn request_days(context: &IntrinsicEvalContext<'_>, tf: &str, days: i64) {
    const DAY_MS: i64 = 86_400_000;
    if let Some(tf_ms) = crate::htf::timeframe_ms(tf) {
        crate::htf::request_coverage(
            context.instrument_key,
            tf_ms,
            (context.bar_time / DAY_MS - days) * DAY_MS,
        );
    }
}

/// htf.hvn_odds(period, tf, bin, relative, nodes, min_strength): how often the volume nodes of the
/// period before held (crate::htf::node_odds), as htf.level_odds writes it.
fn eval_htf_hvn_odds(
    context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    let (Some(Value::String(period)), Some(Value::String(tf))) = (args.first(), args.get(1)) else {
        return Ok(Value::Na);
    };
    let num = |i: usize| args.get(i).and_then(Value::as_float);
    let (Some(bin), Some(relative), Some(nodes), Some(need)) = (num(2), num(3), num(4), num(5))
    else {
        return Ok(Value::Na);
    };
    // as far back as the feed gives of these bars, a year at most
    let days = match tf.as_str() {
        "M1" => 10,
        "M5" => 60,
        "M15" => 180,
        _ => 365,
    };
    request_days(context, tf, days);
    if matches!(period.as_str(), "D" | "W" | "M") {
        request_days(context, "H1", days);
    }
    context.charge(64)?;
    Ok(crate::htf::node_odds(
        context.instrument_key,
        period,
        tf,
        bin,
        relative > 0.0,
        nodes.clamp(1.0, 20.0) as usize,
        need,
        context.bar_time,
    )
    .map_or(Value::Na, odds_value))
}

/// htf.absorb_odds(tf, bin): how often absorption zones held at their first retest
/// (crate::htf::absorption_odds), as htf.level_odds writes it.
fn eval_htf_absorb_odds(
    context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    let (Some(Value::String(tf)), Some(bin)) =
        (args.first(), args.get(1).and_then(Value::as_float))
    else {
        return Ok(Value::Na);
    };
    let days = match tf.as_str() {
        "M1" => 10,
        "M5" => 60,
        _ => 200,
    };
    // three days more for the averages and the first nodes
    let pooled = !matches!(tf.as_str(), "M1" | "M5");
    let more = if pooled { ["M30", "H4"] } else { [tf.as_str(); 2] };
    for code in ["M15", "H1"].into_iter().chain(more) {
        request_days(context, code, days + 3);
    }
    context.charge(64)?;
    const DAY_MS: i64 = 86_400_000;
    Ok(crate::htf::absorption_odds(
        context.instrument_key,
        tf,
        bin,
        (context.bar_time / DAY_MS - days) * DAY_MS,
        context.bar_time,
    )
    .map_or(Value::Na, odds_value))
}

/// htf.swing_odds(side): how often the swings of the chart's own time frame held over about 3000
/// bars, as htf.level_odds writes it; na on time frames that are not stored.
fn eval_htf_swing_odds(
    context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    let Some(side) = args.first().and_then(Value::as_float) else {
        return Ok(Value::Na);
    };
    let tf_ms = context.bar_end - context.bar_time;
    if tf_ms < 60_000 {
        return Ok(Value::Na);
    }
    crate::htf::request_coverage(
        context.instrument_key,
        tf_ms as u64,
        (context.bar_time - 3000 * tf_ms) / 86_400_000 * 86_400_000,
    );
    context.charge(64)?;
    Ok(crate::htf::swing_odds(
        context.instrument_key,
        tf_ms as u64,
        side.clamp(1.0, 50.0) as usize,
        context.bar_time,
    )
    .map_or(Value::Na, odds_value))
}

/// htf.touch(tf, level, since_time, away, back, break): a level's first-touch status on the tf bars
/// since since_time (crate::htf::first_touch), as status + 10 x side code (0 none, 1 from below,
/// 2 from above): 21 = touched, price came from above.
fn eval_htf_touch(
    context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    let Some(Value::String(tf)) = args.first() else {
        return Ok(Value::Na);
    };
    let num = |i: usize| args.get(i).and_then(Value::as_float);
    let (Some(level), Some(since), Some(away), Some(back), Some(brk)) =
        (num(1), num(2), num(3), num(4), num(5))
    else {
        return Ok(Value::Na);
    };
    let Some(bar_ms) = crate::htf::timeframe_ms(tf) else {
        return Ok(Value::Na);
    };
    let Some(bars) = crate::htf::bars_for(context.instrument_key, tf) else {
        return Ok(Value::Na);
    };
    context.charge(16 + 126 / 4)?;
    let (status, side) = crate::htf::first_touch(
        &bars,
        context.bar_time,
        level,
        since as i64,
        bar_ms as i64,
        away,
        back,
        brk,
    );
    let side_code = match side {
        -1 => 1,
        1 => 2,
        _ => 0,
    };
    Ok(Value::Float(
        f64::from(status) + 10.0 * f64::from(side_code),
    ))
}

/// The Confluence variant uses a closed bar's close for its break threshold.
fn eval_htf_touch_close(
    context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    let Some(Value::String(tf)) = args.first() else {
        return Ok(Value::Na);
    };
    let num = |i: usize| args.get(i).and_then(Value::as_float);
    let (Some(level), Some(since), Some(away), Some(back), Some(brk)) =
        (num(1), num(2), num(3), num(4), num(5))
    else {
        return Ok(Value::Na);
    };
    let Some(bars) = crate::htf::bars_for(context.instrument_key, tf) else {
        return Ok(Value::Na);
    };
    context.charge(150)?;
    let Some(containing) = bars
        .partition_point(|bar| bar.time <= context.bar_time)
        .checked_sub(1)
    else {
        return Ok(Value::Float(0.0));
    };
    let first = bars[..=containing].partition_point(|bar| bar.time < since as i64);
    let first = first.max((containing + 1).saturating_sub(126));
    let mut status = 0;
    let mut side = 0;
    for (index, bar) in bars[first..=containing].iter().enumerate() {
        if side == 0 {
            if (bar.close - level).abs() >= away {
                side = if bar.close < level { 1 } else { 2 };
            }
            continue;
        }
        if status == 0 {
            if bar.low <= level && level <= bar.high {
                status = 1;
            }
            continue;
        }
        let (past, bounce) = if side == 1 {
            (bar.close - level, level - bar.low)
        } else {
            (level - bar.close, bar.high - level)
        };
        if first + index < containing && past >= brk {
            status = 3;
            break;
        }
        if bounce >= back {
            status = 2;
            break;
        }
    }
    Ok(Value::Float(f64::from(status + 10 * side)))
}

/// htf.barpoc(tf, sub_tf, oldest_time, rank, field): the rank-th newest heavy tf bar's POC
/// (crate::htf::heavy_bar_pocs: volume >= 2 x the 20 before, the fullest sub_tf bar's middle);
/// field "price" / "time"; na when there is none.
fn eval_profile_reaction(
    context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    let [Value::String(kind), Value::String(field)] = args else {
        return Ok(Value::Na);
    };
    context.charge(15_000)?;
    let Some(zone) = crate::htf::profile_reaction(context.instrument_key, context.bar_time, kind)
    else {
        return Ok(Value::Na);
    };
    Ok(match field.as_str() {
        "price" => Value::Float(zone.price),
        "time" => Value::Float(zone.origin as f64),
        "touched" => Value::Float(if zone.touched { 1.0 } else { 0.0 }),
        _ => Value::Na,
    })
}

fn eval_htf_barpoc(
    context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    let (Some(Value::String(tf)), Some(Value::String(sub_tf))) = (args.first(), args.get(1)) else {
        return Ok(Value::Na);
    };
    let Some(oldest) = args.get(2).and_then(Value::as_float) else {
        return Ok(Value::Na);
    };
    let Some(rank) = args
        .get(3)
        .and_then(Value::as_int)
        .and_then(|r| usize::try_from(r).ok())
    else {
        return Ok(Value::Na);
    };
    let Some(Value::String(field)) = args.get(4) else {
        return Ok(Value::Na);
    };
    let (Some(bar_ms), Some(sub_ms)) = (
        crate::htf::timeframe_ms(tf),
        crate::htf::timeframe_ms(sub_tf),
    ) else {
        return Ok(Value::Na);
    };
    let key = context.instrument_key;
    crate::htf::request_coverage(key, bar_ms, oldest as i64 - 2 * 3_600_000);
    crate::htf::request_coverage(key, sub_ms, oldest as i64);
    let (Some(bars), Some(sub)) = (
        crate::htf::bars_for(key, tf),
        crate::htf::bars_for(key, sub_tf),
    ) else {
        return Ok(Value::Na);
    };
    context.charge(16 + bars.len() / 8)?;
    let pocs =
        crate::htf::heavy_bar_pocs(&bars, bar_ms as i64, &sub, context.bar_time, oldest as i64);
    let Some((time, price)) = pocs.get(rank) else {
        return Ok(Value::Na);
    };
    Ok(match field.as_str() {
        "price" => Value::Float(*price),
        "time" => Value::Int(*time),
        _ => Value::Na,
    })
}

/// htf.hvn_node(tf, from_time, to_time, bin, rank, field): the rank-th fullest node of the tf bars
/// opening in [from_time, to_time) (crate::htf::hvn_nodes); field "price" / "strength" (x the
/// median price's volume) / "low" / "high" (where it still has half the peak's volume); na if none.
fn eval_htf_hvn_node(
    context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    eval_hvn_node(context, args, false)
}

/// Fractional bin size anchored to the last closed bar in the profile period.
fn eval_htf_hvn_node_pct(
    context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    eval_hvn_node(context, args, true)
}

fn eval_hvn_node(
    context: &mut IntrinsicEvalContext<'_>,
    args: &[Value],
    relative: bool,
) -> Result<Value, IntrinsicError> {
    let Some(Value::String(tf)) = args.first() else {
        return Ok(Value::Na);
    };
    let num = |i: usize| args.get(i).and_then(Value::as_float);
    let (Some(from), Some(to), Some(bin)) = (num(1), num(2), num(3)) else {
        return Ok(Value::Na);
    };
    let Some(rank) = args
        .get(4)
        .and_then(Value::as_int)
        .and_then(|r| usize::try_from(r).ok())
    else {
        return Ok(Value::Na);
    };
    let Some(Value::String(field)) = args.get(5) else {
        return Ok(Value::Na);
    };
    // a week's or a month's profile may reach back further than the bars loaded: ask for them
    if let Some(tf_ms) = crate::htf::timeframe_ms(tf) {
        crate::htf::request_coverage(context.instrument_key, tf_ms, from as i64);
    }
    let Some(bars) = crate::htf::bars_for(context.instrument_key, tf) else {
        return Ok(Value::Na);
    };
    let bin = if relative {
        let Some(last) = bars[..bars.partition_point(|bar| bar.time < to as i64)]
            .last()
            .filter(|bar| bar.time >= from as i64)
        else {
            return Ok(Value::Na);
        };
        bin * last.close
    } else {
        bin
    };
    // a period's nodes are worked out once; the fields and ranks after that are lookups
    type Key = (u64, u64, i64, i64, u64, usize, i64);
    thread_local! {
        static NODES: std::cell::RefCell<Vec<(Key, std::rc::Rc<Vec<crate::htf::VolumeNode>>)>> =
            const { std::cell::RefCell::new(Vec::new()) };
    }
    let cache_key: Key = (
        context.instrument_key,
        crate::htf::timeframe_ms(tf).unwrap_or(0),
        from as i64,
        to as i64,
        bin.to_bits(),
        bars.len(),
        bars.last().map_or(0, |b| b.time),
    );
    let cached = NODES.with(|c| {
        c.borrow()
            .iter()
            .find(|(k, _)| *k == cache_key)
            .map(|(_, n)| n.clone())
    });
    let nodes = match cached {
        Some(nodes) => {
            context.charge(8)?;
            nodes
        }
        None => {
            context.charge(16 + bars.len() / 4)?;
            let nodes = std::rc::Rc::new(crate::htf::hvn_nodes(&bars, from as i64, to as i64, bin));
            NODES.with(|c| {
                let mut c = c.borrow_mut();
                c.push((cache_key, nodes.clone()));
                if c.len() > 16 {
                    c.remove(0);
                }
            });
            nodes
        }
    };
    let Some(node) = nodes.get(rank) else {
        return Ok(Value::Na);
    };
    if field == "time" {
        let row = (node.price / bin).floor();
        let start = bars.partition_point(|bar| bar.time < from as i64);
        let end = bars.partition_point(|bar| bar.time < to as i64);
        if start >= end {
            return Ok(Value::Na);
        }
        for bar in &bars[start..end] {
            context.charge(1)?;
            if (bar.low / bin).floor() <= row && row <= (bar.high / bin).floor() {
                return Ok(Value::Float(bar.time as f64));
            }
        }
        return Ok(Value::Na);
    }
    Ok(Value::Float(match field.as_str() {
        "price" => node.price,
        "strength" => node.strength,
        "volume_share" => node.volume_share,
        "low" => node.low,
        "high" => node.high,
        _ => return Ok(Value::Na),
    }))
}

/// htf.hvn(tf, from_time, to_time, bin, rank): the rank-th fullest high-volume node (0 = the fullest)
/// of the tf bars opening in [from_time, to_time) (crate::htf::hvn_peaks); na when there is none.
fn eval_htf_hvn(
    context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    let Some(Value::String(tf)) = args.first() else {
        return Ok(Value::Na);
    };
    let num = |i: usize| args.get(i).and_then(Value::as_float);
    let (Some(from), Some(to), Some(bin)) = (num(1), num(2), num(3)) else {
        return Ok(Value::Na);
    };
    let Some(rank) = args
        .get(4)
        .and_then(Value::as_int)
        .and_then(|r| usize::try_from(r).ok())
    else {
        return Ok(Value::Na);
    };
    let Some(bars) = crate::htf::bars_for(context.instrument_key, tf) else {
        return Ok(Value::Na);
    };
    context.charge(16 + bars.len() / 4)?;
    Ok(crate::htf::hvn_peaks(&bars, from as i64, to as i64, bin)
        .get(rank)
        .map_or(Value::Na, |v| Value::Float(*v)))
}

/// htf.mean / htf.highest / htf.lowest(tf, field, from_ago, to_ago): over bars `from_ago..=to_ago`
/// before the one containing this bar (e.g. the 200-day close MA = htf.mean("D", "close", 0, 199)).
/// na when the range is not fully loaded.
fn eval_htf_stat(
    context: &mut IntrinsicEvalContext<'_>,
    args: &[Value],
    stat: fn(&[f64]) -> f64,
) -> Result<Value, IntrinsicError> {
    let (Some(Value::String(tf)), Some(Value::String(field))) = (args.first(), args.get(1)) else {
        return Ok(Value::Na);
    };
    let ago = |i: usize| {
        args.get(i)
            .and_then(Value::as_int)
            .and_then(|v| usize::try_from(v).ok())
    };
    let (Some(from), Some(to)) = (ago(2), ago(3)) else {
        return Ok(Value::Na);
    };
    context.charge(4 + to.saturating_sub(from) / 8)?;
    let Some(bars) = crate::htf::bars_for(context.instrument_key, tf) else {
        return Ok(Value::Na);
    };
    Ok(
        crate::htf::range_values(&bars, context.bar_time, from, to, field)
            .filter(|values| !values.is_empty())
            .map_or(Value::Na, |values| Value::Float(stat(&values))),
    )
}

fn eval_htf_mean(
    context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    eval_htf_stat(context, args, |v| v.iter().sum::<f64>() / v.len() as f64)
}

/// Most recent pivot confirmed by closed source bars. The containing bar is
/// excluded from its confirmation window.
fn eval_htf_pivot_ago(
    context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    let [Value::String(tf), Value::String(side), radius] = args else {
        return Ok(Value::Int(-1));
    };
    let Some(radius) = radius.as_int().filter(|radius| (1..=30).contains(radius)) else {
        return Ok(Value::Int(-1));
    };
    let Some(bars) = crate::htf::bars_for(context.instrument_key, tf) else {
        return Ok(Value::Int(-1));
    };
    let Some(containing) = bars
        .partition_point(|bar| bar.time <= context.bar_time)
        .checked_sub(1)
    else {
        return Ok(Value::Int(-1));
    };
    let radius = radius as usize;
    for ago in radius + 1..=400.min(containing.saturating_sub(radius)) {
        context.charge(1 + 2 * radius)?;
        let index = containing - ago;
        let pivot = &bars[index];
        let neighbors = &bars[index - radius..=index + radius];
        let found = match side.as_str() {
            "high" => neighbors.iter().all(|bar| pivot.high >= bar.high),
            "low" => neighbors.iter().all(|bar| pivot.low <= bar.low),
            _ => return Ok(Value::Int(-1)),
        };
        if found {
            return Ok(Value::Int(ago as i64));
        }
    }
    Ok(Value::Int(-1))
}

fn eval_htf_highest(
    context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    eval_htf_stat(context, args, |v| {
        v.iter().copied().fold(f64::MIN, f64::max)
    })
}

fn eval_htf_lowest(
    context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    eval_htf_stat(context, args, |v| {
        v.iter().copied().fold(f64::MAX, f64::min)
    })
}

/// Calendar month (1-12, UTC) of a Unix-ms time (civil-from-days).
fn utc_month(ms: i64) -> i64 {
    let days = ms.div_euclid(86_400_000) + 719_468;
    let era = days.div_euclid(146_097);
    let doe = days - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    if mp < 10 { mp + 3 } else { mp - 9 }
}

/// "3877.35" for (3877.3456, 2); "na" for na.
fn eval_str_fixed(
    context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    context.charge(1)?;
    let decimals = args
        .get(1)
        .and_then(Value::as_int)
        .unwrap_or(2)
        .clamp(0, 10) as usize;
    Ok(Value::String(
        match args.first().and_then(Value::as_float) {
            Some(value) if value.is_finite() => format!("{value:.decimals$}"),
            _ => "na".to_owned(),
        },
    ))
}

fn eval_color_rgb(
    _context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    let component = |index: usize, name: &'static str| {
        args.get(index)
            .and_then(Value::as_int)
            .filter(|value| (0..=255).contains(value))
            .ok_or(IntrinsicError::InvalidArguments(name))
    };
    let red = component(0, "color.rgb red must be between 0 and 255")? as u32;
    let green = component(1, "color.rgb green must be between 0 and 255")? as u32;
    let blue = component(2, "color.rgb blue must be between 0 and 255")? as u32;
    let alpha = args
        .get(3)
        .filter(|value| !value.is_na())
        .map(|_| component(3, "color.rgb alpha must be between 0 and 255"))
        .transpose()?
        .unwrap_or(255) as u32;
    Ok(Value::Color(
        (alpha << 24) | (red << 16) | (green << 8) | blue,
    ))
}

fn eval_array_new(
    context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    context.charge(args.iter().fold(args.len(), |work, value| {
        work.saturating_add(value.copy_work())
    }))?;
    let array = ArrayValue::new(args.to_vec());
    let (elements, heap_bytes) = array.resource_usage();
    check_collection_limits(context, elements, heap_bytes)?;
    Ok(Value::Array(Arc::new(array)))
}

fn eval_array_push(
    context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    let Some(Value::Array(values)) = args.first() else {
        return Err(IntrinsicError::InvalidArguments(
            "array.push expects an array",
        ));
    };
    let value = args.get(1).cloned().unwrap_or(Value::Na);
    let (projected, projected_heap) = values.projected_push_usage(&value);
    check_collection_limits(context, projected, projected_heap)?;
    context.charge(values.as_slice().iter().fold(values.len(), |work, value| {
        work.saturating_add(value.copy_work())
    }))?;
    let mut values = Arc::clone(values);
    Arc::make_mut(&mut values).push(value);
    Ok(Value::Array(values))
}

fn eval_array_get(
    context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    let Some(Value::Array(values)) = args.first() else {
        return Err(IntrinsicError::InvalidArguments(
            "array.get expects an array",
        ));
    };
    let Some(index) = args
        .get(1)
        .and_then(Value::as_int)
        .and_then(|index| usize::try_from(index).ok())
    else {
        return Ok(Value::Na);
    };
    context.charge(values.get(index).map_or(0, Value::copy_work))?;
    Ok(values.get(index).cloned().unwrap_or(Value::Na))
}

fn eval_array_size(
    _context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    let Some(Value::Array(values)) = args.first() else {
        return Err(IntrinsicError::InvalidArguments(
            "array.size expects an array",
        ));
    };
    Ok(Value::Int(values.len() as i64))
}

/// array.near(array, value, tolerance): true when a number in the array lies within `tolerance` of
/// `value` (one call instead of a comparison per element in the script).
fn eval_array_near(
    context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    let Some(Value::Array(values)) = args.first() else {
        return Err(IntrinsicError::InvalidArguments(
            "array.near expects an array",
        ));
    };
    let (Some(value), Some(tolerance)) = (
        args.get(1).and_then(Value::as_float),
        args.get(2).and_then(Value::as_float),
    ) else {
        return Ok(Value::Bool(false));
    };
    context.charge(1 + values.len() / 8)?;
    Ok(Value::Bool(values.as_slice().iter().any(|v| {
        v.as_float().is_some_and(|x| (x - value).abs() <= tolerance)
    })))
}

fn eval_record_new(
    _context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    _args: &[Value],
) -> Result<Value, IntrinsicError> {
    Ok(Value::Record(BTreeMap::new()))
}

fn eval_record_set(
    context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    let Some(Value::Record(values)) = args.first() else {
        return Err(IntrinsicError::InvalidArguments(
            "record.set expects a record",
        ));
    };
    let Some(Value::String(key)) = args.get(1) else {
        return Err(IntrinsicError::InvalidArguments(
            "record.set expects a string key",
        ));
    };
    let value = args.get(2).cloned().unwrap_or(Value::Na);
    let previous = values
        .get(key)
        .map(|value| 1usize.saturating_add(value.resource_usage().0))
        .unwrap_or(0);
    let previous_heap = values
        .get(key)
        .map(|value| {
            size_of::<String>()
                .saturating_add(key.capacity())
                .saturating_add(value.resource_usage().1)
        })
        .unwrap_or(0);
    let projected = record_elements(values)
        .saturating_sub(previous)
        .saturating_add(1)
        .saturating_add(value.resource_usage().0);
    let projected_heap = record_heap_bytes(values)
        .saturating_sub(previous_heap)
        .saturating_add(size_of::<String>())
        .saturating_add(key.capacity())
        .saturating_add(value.resource_usage().1);
    check_collection_limits(context, projected, projected_heap)?;
    context.charge(values.iter().fold(values.len(), |work, (key, value)| {
        work.saturating_add(key.len())
            .saturating_add(value.copy_work())
    }))?;
    let mut values = values.clone();
    values.insert(key.clone(), value);
    Ok(Value::Record(values))
}

fn eval_record_get(
    context: &mut IntrinsicEvalContext<'_>,
    _site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    let Some(Value::Record(values)) = args.first() else {
        return Ok(Value::Na);
    };
    let Some(Value::String(key)) = args.get(1) else {
        return Err(IntrinsicError::InvalidArguments(
            "record.get expects a string key",
        ));
    };
    context.charge(values.get(key).map_or(0, Value::copy_work))?;
    Ok(values.get(key).cloned().unwrap_or(Value::Na))
}

fn record_elements(values: &BTreeMap<String, Value>) -> usize {
    values.values().fold(values.len(), |total, value| {
        total.saturating_add(value.resource_usage().0)
    })
}

fn record_heap_bytes(values: &BTreeMap<String, Value>) -> usize {
    values.iter().fold(
        size_of::<BTreeMap<String, Value>>()
            .saturating_add(values.len().saturating_mul(size_of::<(String, Value)>())),
        |total, (key, value)| {
            total
                .saturating_add(size_of::<String>())
                .saturating_add(key.capacity())
                .saturating_add(value.resource_usage().1)
        },
    )
}

fn check_collection_limits(
    context: &IntrinsicEvalContext<'_>,
    elements: usize,
    heap_bytes: usize,
) -> Result<(), IntrinsicError> {
    if elements > context.max_collection_elements {
        return Err(IntrinsicError::LimitExceeded("collection elements"));
    }
    if heap_bytes > context.max_heap_bytes {
        return Err(IntrinsicError::LimitExceeded("heap bytes"));
    }
    Ok(())
}

fn eval_wma(
    context: &mut IntrinsicEvalContext<'_>,
    site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    if args
        .get(1)
        .and_then(Value::as_float)
        .is_none_or(|n| n.fract() != 0.0)
    {
        return Err(IntrinsicError::InvalidArguments(
            "window length must be an integer",
        ));
    }
    let length = window_length(context, args, 1)?;
    let state = context
        .states
        .entry(site)
        .or_insert_with(|| IntrinsicState::Wma {
            values: VecDeque::new(),
        });
    let IntrinsicState::Wma { values } = state else {
        return Err(IntrinsicError::InvalidState(
            "ta.wma call site has incompatible state",
        ));
    };
    push_window(values, args.first().and_then(Value::as_float), length);
    charge_intrinsic_work(context.executed_work, context.max_work, values.len() * 2)?;
    if values.len() != length || values.iter().any(Option::is_none) {
        return Ok(Value::Na);
    }
    let weighted: f64 = values
        .iter()
        .flatten()
        .enumerate()
        .map(|(index, value)| (index + 1) as f64 * value)
        .sum();
    let n = length as f64;
    Ok(float_value(weighted / (n * (n + 1.0) / 2.0)))
}

fn eval_sma(
    context: &mut IntrinsicEvalContext<'_>,
    site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    let source = args.first().and_then(Value::as_float);
    let length = window_length(context, args, 1)?;
    let state = context
        .states
        .entry(site)
        .or_insert_with(|| IntrinsicState::Sma {
            values: VecDeque::new(),
        });
    let IntrinsicState::Sma { values } = state else {
        return Err(IntrinsicError::InvalidState(
            "ta.sma call site has incompatible state",
        ));
    };
    push_window(values, source, length);
    charge_intrinsic_work(
        context.executed_work,
        context.max_work,
        values.len().saturating_mul(3),
    )?;
    if values.len() < length || values.iter().any(|value| value.is_none()) {
        Ok(Value::Na)
    } else {
        Ok(float_value(
            values.iter().flatten().sum::<f64>() / values.len() as f64,
        ))
    }
}

fn eval_ema(
    context: &mut IntrinsicEvalContext<'_>,
    site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    let length = window_length(context, args, 1)?;
    let Some(source) = args.first().and_then(Value::as_float) else {
        return Ok(Value::Na);
    };
    let state = context
        .states
        .entry(site)
        .or_insert_with(|| IntrinsicState::Ema { previous: None });
    let previous = match &mut *state {
        IntrinsicState::Ema { previous } => previous,
        _ => {
            return Err(IntrinsicError::InvalidState(
                "ta.ema call site has incompatible state",
            ));
        }
    };
    let next = match *previous {
        Some(previous) => {
            let alpha = 2.0 / (length as f64 + 1.0);
            alpha * source + (1.0 - alpha) * previous
        }
        None => source,
    };
    if !next.is_finite() {
        return Ok(Value::Na);
    }
    *previous = Some(next);
    Ok(float_value(next))
}

fn eval_rma(
    context: &mut IntrinsicEvalContext<'_>,
    site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    let length = window_length(context, args, 1)?;
    let Some(source) = args.first().and_then(Value::as_float) else {
        return Ok(Value::Na);
    };
    let state = context
        .states
        .entry(site)
        .or_insert_with(|| IntrinsicState::Rma { previous: None });
    let previous = match &mut *state {
        IntrinsicState::Rma { previous } => previous,
        _ => {
            return Err(IntrinsicError::InvalidState(
                "ta.rma call site has incompatible state",
            ));
        }
    };
    let next = match *previous {
        Some(previous) => (previous * (length as f64 - 1.0) + source) / length as f64,
        None => source,
    };
    if !next.is_finite() {
        return Ok(Value::Na);
    }
    *previous = Some(next);
    Ok(float_value(next))
}

fn eval_rsi(
    context: &mut IntrinsicEvalContext<'_>,
    site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    let length = window_length(context, args, 1)?;
    let source = args.first().and_then(Value::as_float);
    let state = context
        .states
        .entry(site)
        .or_insert_with(|| IntrinsicState::Rsi {
            previous_source: None,
            initial_gain_sum: 0.0,
            initial_loss_sum: 0.0,
            initial_count: 0,
            average_gain: None,
            average_loss: None,
        });
    let IntrinsicState::Rsi {
        previous_source,
        initial_gain_sum,
        initial_loss_sum,
        initial_count,
        average_gain,
        average_loss,
    } = state
    else {
        return Err(IntrinsicError::InvalidState(
            "ta.rsi call site has incompatible state",
        ));
    };

    let Some(source) = source else {
        *previous_source = None;
        return Ok(Value::Na);
    };
    let Some(previous) = *previous_source else {
        *previous_source = Some(source);
        return Ok(Value::Na);
    };
    *previous_source = Some(source);

    let delta = source - previous;
    if !delta.is_finite() {
        return Ok(Value::Na);
    }
    let gain = delta.max(0.0);
    let loss = (-delta).max(0.0);
    let (next_gain, next_loss) = match (*average_gain, *average_loss) {
        (Some(previous_gain), Some(previous_loss)) => (
            (previous_gain * (length as f64 - 1.0) + gain) / length as f64,
            (previous_loss * (length as f64 - 1.0) + loss) / length as f64,
        ),
        (None, None) => {
            let next_gain_sum = *initial_gain_sum + gain;
            let next_loss_sum = *initial_loss_sum + loss;
            if !next_gain_sum.is_finite() || !next_loss_sum.is_finite() {
                return Ok(Value::Na);
            }
            *initial_gain_sum = next_gain_sum;
            *initial_loss_sum = next_loss_sum;
            *initial_count = initial_count.saturating_add(1);
            if *initial_count < length {
                return Ok(Value::Na);
            }
            (next_gain_sum / length as f64, next_loss_sum / length as f64)
        }
        _ => {
            return Err(IntrinsicError::InvalidState(
                "ta.rsi call site has incomplete average state",
            ));
        }
    };
    if !next_gain.is_finite() || !next_loss.is_finite() {
        return Ok(Value::Na);
    }
    *average_gain = Some(next_gain);
    *average_loss = Some(next_loss);

    let value = if next_gain == 0.0 {
        if next_loss == 0.0 { 50.0 } else { 0.0 }
    } else if next_loss == 0.0 {
        100.0
    } else {
        let relative_strength = next_gain / next_loss;
        100.0 - 100.0 / (1.0 + relative_strength)
    };
    Ok(float_value(value))
}

fn eval_previous_when(
    context: &mut IntrinsicEvalContext<'_>,
    site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    let condition = args.first().is_some_and(Value::is_truthy);
    let source = args.get(1).cloned().unwrap_or(Value::Na);
    if !matches!(source, Value::Int(_) | Value::Float(_) | Value::Na) {
        return Err(IntrinsicError::InvalidArguments(
            "ta.previous_when source must be numeric",
        ));
    }
    let state = context
        .states
        .entry(site)
        .or_insert_with(|| IntrinsicState::PreviousWhen { value: None });
    let IntrinsicState::PreviousWhen { value } = state else {
        return Err(IntrinsicError::InvalidState(
            "ta.previous_when call site has incompatible state",
        ));
    };
    let previous = value.clone().unwrap_or(Value::Na);
    if condition {
        *value = Some(source);
    }
    Ok(previous)
}

fn eval_vwma(
    context: &mut IntrinsicEvalContext<'_>,
    site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    let length = window_length(context, args, 2)?;
    let source = args.first().and_then(Value::as_float);
    let volume = args.get(1).and_then(Value::as_float);
    let state = context
        .states
        .entry(site)
        .or_insert_with(|| IntrinsicState::Vwma {
            values: VecDeque::new(),
        });
    let IntrinsicState::Vwma { values } = state else {
        return Err(IntrinsicError::InvalidState(
            "ta.vwma call site has incompatible state",
        ));
    };
    push_window(values, source.zip(volume), length);
    charge_intrinsic_work(
        context.executed_work,
        context.max_work,
        values.len().saturating_mul(3),
    )?;
    if values.len() < length || values.iter().any(|value| value.is_none()) {
        return Ok(Value::Na);
    }
    let (weighted, total) = values
        .iter()
        .flatten()
        .fold((0.0, 0.0), |(weighted, total), &(source, volume)| {
            (weighted + source * volume, total + volume)
        });
    Ok(if total == 0.0 {
        Value::Na
    } else {
        float_value(weighted / total)
    })
}

fn eval_highest(
    context: &mut IntrinsicEvalContext<'_>,
    site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    eval_window(context, site, args, true)
}

fn eval_lowest(
    context: &mut IntrinsicEvalContext<'_>,
    site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    eval_window(context, site, args, false)
}

fn eval_pivothigh(
    context: &mut IntrinsicEvalContext<'_>,
    site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    eval_pivot(context, site, args, true)
}

fn eval_pivotlow(
    context: &mut IntrinsicEvalContext<'_>,
    site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    eval_pivot(context, site, args, false)
}

fn eval_pivot(
    context: &mut IntrinsicEvalContext<'_>,
    site: CallSiteId,
    args: &[Value],
    maximum: bool,
) -> Result<Value, IntrinsicError> {
    let left = pivot_leg(context, args, 1)?;
    let right = pivot_leg(context, args, 2)?;
    let length = left
        .checked_add(right)
        .and_then(|length| length.checked_add(1))
        .ok_or(IntrinsicError::LimitExceeded("pivot window"))?;
    if length > context.max_window_length {
        return Err(IntrinsicError::LimitExceeded("pivot window"));
    }
    let source = args.first().and_then(Value::as_float);
    let state = context
        .states
        .entry(site)
        .or_insert_with(|| IntrinsicState::Pivot {
            maximum,
            values: VecDeque::new(),
        });
    let IntrinsicState::Pivot {
        maximum: state_maximum,
        values,
    } = state
    else {
        return Err(IntrinsicError::InvalidState(
            "pivot call site has incompatible state",
        ));
    };
    if *state_maximum != maximum {
        return Err(IntrinsicError::InvalidState(
            "pivot mode changed at a call site",
        ));
    }
    let retained_length = if context.fixed_window {
        length
    } else {
        context.max_window_length
    };
    push_window(values, source, retained_length);
    if values.len() < length {
        return Ok(Value::Na);
    }
    charge_intrinsic_work(
        context.executed_work,
        context.max_work,
        length.saturating_mul(3),
    )?;
    let candidate_index = values.len() - 1 - right;
    let Some(candidate) = values[candidate_index] else {
        return Ok(Value::Na);
    };
    let window_start = values.len() - length;
    let window = values.iter().skip(window_start).take(length);
    if window.clone().any(Option::is_none) {
        return Ok(Value::Na);
    }
    let extreme = if maximum {
        window.flatten().copied().fold(f64::NEG_INFINITY, f64::max)
    } else {
        window.flatten().copied().fold(f64::INFINITY, f64::min)
    };
    Ok(if candidate == extreme {
        float_value(candidate)
    } else {
        Value::Na
    })
}

fn pivot_leg(
    context: &IntrinsicEvalContext<'_>,
    args: &[Value],
    index: usize,
) -> Result<usize, IntrinsicError> {
    let value = match args.get(index) {
        Some(Value::Int(value)) => *value,
        _ => {
            return Err(IntrinsicError::InvalidArguments(
                "pivot legs must be integers",
            ));
        }
    };
    if value <= 0 {
        return Err(IntrinsicError::InvalidArguments(
            "pivot legs must be positive",
        ));
    }
    let value = usize::try_from(value)
        .map_err(|_| IntrinsicError::InvalidArguments("pivot leg is too large"))?;
    if value > context.max_window_length {
        return Err(IntrinsicError::LimitExceeded("pivot window"));
    }
    Ok(value)
}

fn eval_window(
    context: &mut IntrinsicEvalContext<'_>,
    site: CallSiteId,
    args: &[Value],
    maximum: bool,
) -> Result<Value, IntrinsicError> {
    let length = window_length(context, args, 1)?;
    let source = args.first().and_then(Value::as_float);
    let state = context
        .states
        .entry(site)
        .or_insert_with(|| IntrinsicState::Window {
            maximum,
            values: VecDeque::new(),
        });
    let IntrinsicState::Window {
        maximum: state_maximum,
        values,
    } = state
    else {
        return Err(IntrinsicError::InvalidState(
            "window call site has incompatible state",
        ));
    };
    if *state_maximum != maximum {
        return Err(IntrinsicError::InvalidState(
            "window mode changed at a call site",
        ));
    }
    push_window(values, source, length);
    charge_intrinsic_work(
        context.executed_work,
        context.max_work,
        values.len().saturating_mul(3),
    )?;
    if values.len() < length || values.iter().any(|value| value.is_none()) {
        Ok(Value::Na)
    } else {
        let value = if maximum {
            values
                .iter()
                .flatten()
                .copied()
                .fold(f64::NEG_INFINITY, f64::max)
        } else {
            values
                .iter()
                .flatten()
                .copied()
                .fold(f64::INFINITY, f64::min)
        };
        Ok(float_value(value))
    }
}

fn eval_cum(
    context: &mut IntrinsicEvalContext<'_>,
    site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    let Some(source) = args.first().and_then(Value::as_float) else {
        return Ok(Value::Na);
    };
    let state = context
        .states
        .entry(site)
        .or_insert_with(|| IntrinsicState::Cum { total: 0.0 });
    let IntrinsicState::Cum { total } = state else {
        return Err(IntrinsicError::InvalidState(
            "ta.cum call site has incompatible state",
        ));
    };
    let next = *total + source;
    if !next.is_finite() {
        return Ok(Value::Na);
    }
    *total = next;
    Ok(float_value(next))
}

fn window_length(
    context: &IntrinsicEvalContext<'_>,
    args: &[Value],
    index: usize,
) -> Result<usize, IntrinsicError> {
    let length =
        args.get(index)
            .and_then(Value::as_int)
            .ok_or(IntrinsicError::InvalidArguments(
                "window length must be an integer",
            ))?;
    if length <= 0 {
        return Err(IntrinsicError::InvalidArguments(
            "window length must be positive",
        ));
    }
    let length = usize::try_from(length)
        .map_err(|_| IntrinsicError::InvalidArguments("window length is too large"))?;
    if length > context.max_window_length {
        return Err(IntrinsicError::LimitExceeded("window length"));
    }
    Ok(length)
}

fn push_window<T>(values: &mut VecDeque<Option<T>>, value: Option<T>, length: usize) {
    while values.len() >= length {
        values.pop_front();
    }
    values.push_back(value);
}

fn eval_stdev(
    context: &mut IntrinsicEvalContext<'_>,
    site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    let length = window_length(context, args, 1)?;
    let state = context
        .states
        .entry(site)
        .or_insert_with(|| IntrinsicState::Stdev {
            values: VecDeque::new(),
        });
    let IntrinsicState::Stdev { values } = state else {
        return Err(IntrinsicError::InvalidState(
            "ta.stdev call site has incompatible state",
        ));
    };
    push_window(values, args.first().and_then(Value::as_float), length);
    charge_intrinsic_work(
        context.executed_work,
        context.max_work,
        values.len().saturating_mul(3),
    )?;
    if values.len() < length || values.iter().any(|value| value.is_none()) {
        return Ok(Value::Na);
    }
    let mean = values.iter().flatten().sum::<f64>() / values.len() as f64;
    let variance = values
        .iter()
        .flatten()
        .map(|value| {
            let difference = *value - mean;
            difference * difference
        })
        .sum::<f64>()
        / values.len() as f64;
    Ok(float_value(variance.max(0.0).sqrt()))
}

fn eval_dev(
    context: &mut IntrinsicEvalContext<'_>,
    site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    let length = window_length(context, args, 1)?;
    let state = context
        .states
        .entry(site)
        .or_insert_with(|| IntrinsicState::Dev {
            values: VecDeque::new(),
        });
    let IntrinsicState::Dev { values } = state else {
        return Err(IntrinsicError::InvalidState(
            "ta.dev call site has incompatible state",
        ));
    };
    push_window(values, args.first().and_then(Value::as_float), length);
    charge_intrinsic_work(
        context.executed_work,
        context.max_work,
        values.len().saturating_mul(3),
    )?;
    if values.len() < length || values.iter().any(|value| value.is_none()) {
        return Ok(Value::Na);
    }
    let mean = values.iter().flatten().sum::<f64>() / values.len() as f64;
    let deviation = values
        .iter()
        .flatten()
        .map(|value| (*value - mean).abs())
        .sum::<f64>()
        / values.len() as f64;
    Ok(float_value(deviation))
}

fn eval_highest_bars(
    context: &mut IntrinsicEvalContext<'_>,
    site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    eval_extreme_bars(context, site, args, true, false)
}

fn eval_lowest_bars(
    context: &mut IntrinsicEvalContext<'_>,
    site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    eval_extreme_bars(context, site, args, false, false)
}

fn eval_extreme_bars(
    context: &mut IntrinsicEvalContext<'_>,
    site: CallSiteId,
    args: &[Value],
    maximum: bool,
    prefer_recent_tie: bool,
) -> Result<Value, IntrinsicError> {
    let length = window_length(context, args, 1)?;
    let source = args.first().and_then(Value::as_float);
    let state = context
        .states
        .entry(site)
        .or_insert_with(|| IntrinsicState::ExtremeBars {
            maximum,
            values: VecDeque::new(),
        });
    let IntrinsicState::ExtremeBars {
        maximum: state_maximum,
        values,
    } = state
    else {
        return Err(IntrinsicError::InvalidState(
            "extreme bars call site has incompatible state",
        ));
    };
    if *state_maximum != maximum {
        return Err(IntrinsicError::InvalidState(
            "extreme bar mode changed at a call site",
        ));
    }
    push_window(
        values,
        source.map(|source| (source, context.bar_index)),
        length,
    );
    charge_intrinsic_work(
        context.executed_work,
        context.max_work,
        values.len().saturating_mul(3),
    )?;
    if values.len() < length || values.iter().any(|value| value.is_none()) {
        return Ok(Value::Na);
    }
    let mut best = values
        .iter()
        .flatten()
        .next()
        .copied()
        .expect("window is non-empty");
    for &candidate in values.iter().flatten().skip(1) {
        let better = if maximum {
            candidate.0 > best.0
        } else {
            candidate.0 < best.0
        };
        if better || (prefer_recent_tie && candidate.0 == best.0) {
            best = candidate;
        }
    }
    Ok(float_value((context.bar_index - best.1) as f64))
}

fn eval_true_range(
    context: &mut IntrinsicEvalContext<'_>,
    site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    let Some(high) = args.first().and_then(Value::as_float) else {
        return Ok(Value::Na);
    };
    let Some(low) = args.get(1).and_then(Value::as_float) else {
        return Ok(Value::Na);
    };
    let Some(close) = args.get(2).and_then(Value::as_float) else {
        return Ok(Value::Na);
    };
    let state = context
        .states
        .entry(site)
        .or_insert_with(|| IntrinsicState::TrueRange {
            previous_close: None,
        });
    let IntrinsicState::TrueRange { previous_close } = state else {
        return Err(IntrinsicError::InvalidState(
            "ta.tr call site has incompatible state",
        ));
    };
    let range = match *previous_close {
        Some(previous_close) => (high - low)
            .max((high - previous_close).abs())
            .max((low - previous_close).abs()),
        None => high - low,
    };
    *previous_close = Some(close);
    Ok(float_value(range))
}

fn eval_anchored_vwap(
    context: &mut IntrinsicEvalContext<'_>,
    site: CallSiteId,
    args: &[Value],
) -> Result<Value, IntrinsicError> {
    let Some(Value::String(anchor_name)) = args.get(2) else {
        return Err(IntrinsicError::InvalidArguments(
            "ta.avwap anchor must be a string",
        ));
    };
    let Some(anchor) = anchored_start(context.bar_time, anchor_name) else {
        return Ok(Value::Na);
    };
    let state = context
        .states
        .entry(site)
        .or_insert_with(|| IntrinsicState::AnchoredVwap {
            anchor: 0,
            price_volume: 0.0,
            volume: 0.0,
        });
    let IntrinsicState::AnchoredVwap {
        anchor: current_anchor,
        price_volume,
        volume,
    } = state
    else {
        return Err(IntrinsicError::InvalidState(
            "ta.avwap call site has incompatible state",
        ));
    };
    if *current_anchor != anchor {
        *current_anchor = anchor;
        *price_volume = 0.0;
        *volume = 0.0;
    }
    if let (Some(source), Some(volume_value)) = (
        args.first().and_then(Value::as_float),
        args.get(1).and_then(Value::as_float),
    ) {
        let next_price_volume = *price_volume + source * volume_value;
        let next_volume = *volume + volume_value;
        if !next_price_volume.is_finite() || !next_volume.is_finite() {
            return Ok(Value::Na);
        }
        *price_volume = next_price_volume;
        *volume = next_volume;
    }
    if *volume > f64::EPSILON {
        Ok(float_value(*price_volume / *volume))
    } else {
        Ok(Value::Na)
    }
}

fn float_value(value: f64) -> Value {
    if value.is_finite() {
        Value::Float(value)
    } else {
        Value::Na
    }
}

pub(crate) fn anchored_start(time: i64, anchor: &str) -> Option<i64> {
    let datetime = Utc.timestamp_millis_opt(time).single()?;
    let date = datetime.date_naive();
    let date = match anchor.to_ascii_lowercase().as_str() {
        "day" => date,
        "week" => date.checked_sub_days(chrono::Days::new(u64::from(
            date.weekday().num_days_from_monday(),
        )))?,
        "month" => date.with_day(1)?,
        _ => return None,
    };
    let midnight = date.and_hms_opt(0, 0, 0)?;
    Some(Utc.from_utc_datetime(&midnight).timestamp_millis())
}
