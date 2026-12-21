//! Bar-by-bar interpreter for a compiled Pine [`Program`].

use super::ast::{AssignOp, BinOp, UnOp};
use super::calls;
use super::drawings::DrawState;
use super::ir::*;
use super::objects::{Heap, Kind, Obj, POINT_TYPE};
use super::value::{V, format_number, transparency_of, with_transparency};
use crate::frame::{
    AlertOutput, BaseSeriesSource, FrameOutput, IndicatorFrame, MarkerOutput, PlotOutput,
    RegionOutput, RegionUpdate, SeriesInputValue,
};
use crate::scene::Color;
use crate::types::{IndicatorConfig, InputValue, Value};
use chrono::{Datelike, TimeZone, Timelike, Utc};
use std::collections::VecDeque;
use std::sync::Arc;

const MAX_WORK_PER_BAR: usize = 20_000_000;
const MAX_CALL_DEPTH: usize = 64;

type R<T> = Result<T, String>;

// ----- history containers -----

#[derive(Debug, Clone, Default)]
struct Ring {
    buf: VecDeque<V>,
    cap: usize,
}

impl Ring {
    fn new(cap: usize) -> Self {
        Self {
            buf: VecDeque::with_capacity(cap.min(64)),
            cap: cap.max(1),
        }
    }

    fn push(&mut self, value: V) {
        if self.buf.len() == self.cap {
            self.buf.pop_front();
        }
        self.buf.push_back(value);
    }

    fn set_last(&mut self, value: V) {
        match self.buf.back_mut() {
            Some(last) => *last = value,
            None => self.buf.push_back(value),
        }
    }

    fn get(&self, back: usize) -> V {
        self.buf
            .len()
            .checked_sub(1 + back)
            .and_then(|index| self.buf.get(index))
            .cloned()
            .unwrap_or(V::Na)
    }
}

#[derive(Debug, Clone, Default)]
struct SlotState {
    cur: V,
    hist: Option<Ring>,
    init: bool,
}

impl SlotState {
    fn new(meta: &SlotMeta, max_bars_back: usize) -> Self {
        let cap = meta.history.capacity(max_bars_back);
        Self {
            cur: V::Na,
            hist: (cap > 0).then(|| Ring::new(cap)),
            init: false,
        }
    }

    fn push(&mut self, value: V) {
        if let Some(hist) = &mut self.hist {
            hist.push(value.clone());
        }
        self.cur = value;
    }

    fn set(&mut self, value: V) {
        if let Some(hist) = &mut self.hist {
            hist.set_last(value.clone());
        }
        self.cur = value;
    }

    fn get(&self, back: usize) -> V {
        if back == 0 {
            return self.cur.clone();
        }
        self.hist.as_ref().map_or(V::Na, |hist| hist.get(back))
    }
}

/// Rolling window of numbers (NaN = na), newest at the back.
#[derive(Debug, Clone, Default)]
struct Win {
    buf: VecDeque<f64>,
    cap: usize,
    sum: f64,
    nans: usize,
    pushes: usize,
}

impl Win {
    fn resize(&mut self, cap: usize) {
        if self.cap != cap {
            self.cap = cap;
            while self.buf.len() > cap {
                self.pop();
            }
            self.recompute();
        }
    }

    fn pop(&mut self) {
        if let Some(old) = self.buf.pop_front() {
            if old.is_finite() {
                self.sum -= old;
            } else {
                self.nans -= 1;
            }
        }
    }

    fn push(&mut self, value: f64, cap: usize) {
        self.resize(cap);
        if self.buf.len() == self.cap {
            self.pop();
        }
        if value.is_finite() {
            self.sum += value;
        } else {
            self.nans += 1;
        }
        self.buf.push_back(value);
        self.pushes += 1;
        if self.pushes.is_multiple_of(self.cap.max(64)) {
            self.recompute();
        }
    }

    fn recompute(&mut self) {
        self.sum = self.buf.iter().filter(|v| v.is_finite()).sum();
        self.nans = self.buf.iter().filter(|v| !v.is_finite()).count();
    }

    fn full(&self) -> bool {
        self.cap > 0 && self.buf.len() == self.cap
    }

    fn clean(&self) -> bool {
        self.full() && self.nans == 0
    }

    /// `back` bars ago (0 = newest).
    fn at(&self, back: usize) -> f64 {
        self.buf
            .len()
            .checked_sub(1 + back)
            .and_then(|index| self.buf.get(index))
            .copied()
            .unwrap_or(f64::NAN)
    }

    fn mean(&self) -> f64 {
        if self.clean() {
            self.sum / self.cap as f64
        } else {
            f64::NAN
        }
    }
}

#[derive(Debug, Clone, Default)]
enum Ta {
    #[default]
    Empty,
    Win(Win),
    Win2(Win, Win),
    Ema {
        value: f64,
        win: Win,
    },
    Cum(f64),
    Prev {
        a: f64,
        b: f64,
        init: bool,
    },
    Values(VecDeque<V>),
    Since(Option<i64>),
    Fix(V),
    Vwap {
        day: i64,
        pv: f64,
        v: f64,
    },
}

#[derive(Debug, Clone)]
struct Ctx {
    slots: Vec<SlotState>,
    ta: Vec<Ta>,
    calls: Vec<Option<Box<Ctx>>>,
    hist: Vec<Ring>,
}

impl Ctx {
    fn new(layout: &Layout, max_bars_back: usize) -> Self {
        Self {
            slots: layout
                .slots
                .iter()
                .map(|meta| SlotState::new(meta, max_bars_back))
                .collect(),
            ta: vec![Ta::Empty; layout.n_ta as usize],
            calls: vec![None; layout.calls.len()],
            hist: layout
                .hist
                .iter()
                .map(|history| Ring::new(history.capacity(max_bars_back).max(1)))
                .collect(),
        }
    }
}

/// Chart bars (and source-input values) kept for `close[n]`-style history.
#[derive(Debug, Clone, Default)]
struct Bars {
    cols: Vec<VecDeque<f64>>,
    cap: usize,
}

fn bar_columns(prog: &Program) -> usize {
    if prog.uses_wick { 24 } else { 6 }
}

impl Bars {
    fn new(columns: usize, cap: usize) -> Self {
        Self {
            cols: vec![VecDeque::new(); columns],
            cap: cap.max(1),
        }
    }

    fn push(&mut self, row: &[f64]) -> Option<Vec<f64>> {
        let evicted = (self.cols[0].len() == self.cap).then(|| {
            self.cols
                .iter_mut()
                .map(|col| col.pop_front().unwrap_or(f64::NAN))
                .collect()
        });
        for (col, value) in self.cols.iter_mut().zip(row) {
            col.push_back(*value);
        }
        evicted
    }

    fn pop(&mut self, evicted: Option<Vec<f64>>) {
        for col in &mut self.cols {
            col.pop_back();
        }
        if let Some(row) = evicted {
            for (col, value) in self.cols.iter_mut().zip(row) {
                col.push_front(value);
            }
        }
    }

    fn get(&self, column: usize, back: usize) -> f64 {
        let col = &self.cols[column];
        col.len()
            .checked_sub(1 + back)
            .and_then(|index| col.get(index))
            .copied()
            .unwrap_or(f64::NAN)
    }
}

/// What the running bar knows about itself and its chart.
#[derive(Debug, Clone, Default)]
pub struct BarInfo {
    pub index: i64,
    pub time: i64,
    pub interval_ms: u64,
    pub last_index: Option<i64>,
    pub last_time: Option<i64>,
    pub min_tick: Option<f64>,
    pub ticker: Arc<str>,
    pub exchange: Arc<str>,
    pub visible: Option<(i64, i64)>,
    /// Key of the instrument's higher-time-frame bars in `crate::htf`.
    pub htf_key: u64,
    /// Open time of the first bar the script saw.
    pub first_time: i64,
}

/// Pine time-frame string for a bar length ("1", "60", "D", "W", "M", "30S").
pub fn tf_string(ms: u64) -> String {
    if ms == 0 {
        return String::new();
    }
    let day = 86_400_000;
    if ms.is_multiple_of(30 * day) && ms >= 28 * day {
        let n = ms / (30 * day);
        return if n == 1 {
            "M".to_owned()
        } else {
            format!("{n}M")
        };
    }
    if ms.is_multiple_of(7 * day) {
        let n = ms / (7 * day);
        return if n == 1 {
            "W".to_owned()
        } else {
            format!("{n}W")
        };
    }
    if ms.is_multiple_of(day) {
        let n = ms / day;
        return if n == 1 {
            "D".to_owned()
        } else {
            format!("{n}D")
        };
    }
    if ms.is_multiple_of(60_000) {
        return (ms / 60_000).to_string();
    }
    format!("{}S", ms / 1000)
}

/// Bar length in ms of a Pine time-frame string; "" is the chart's own.
pub fn tf_ms(text: &str, chart: u64) -> Option<u64> {
    let text = text.trim().to_ascii_uppercase();
    if text.is_empty() {
        return Some(chart);
    }
    let (number, unit) = match text.find(|c: char| !c.is_ascii_digit()) {
        Some(at) => (&text[..at], &text[at..]),
        None => (text.as_str(), ""),
    };
    let n: u64 = if number.is_empty() {
        1
    } else {
        number.parse().ok()?
    };
    Some(match unit {
        "" => n * 60_000,
        "S" => n * 1000,
        "D" => n * 86_400_000,
        "W" => n * 7 * 86_400_000,
        "M" => n * 30 * 86_400_000,
        "H" => n * 3_600_000,
        _ => return None,
    })
}

/// A `request.security` context: the expression and the statements it needs,
/// run bar by bar on another time frame's bars.
pub(crate) struct Child {
    source: Arc<Vec<crate::htf::HtfBar>>,
    tf_ms: u64,
    state: State,
    owner: Option<Ctx>,
    bars: Bars,
    results: Vec<V>,
    last_served: Option<usize>,
    developing: Option<((usize, u64, u64, u64), V)>,
}

impl Child {
    fn new(prog: &Program, site: usize, source: Arc<Vec<crate::htf::HtfBar>>, tf_ms: u64) -> Self {
        let spec = &prog.securities[site];
        let cap = prog.bar_history.capacity(prog.max_bars_back).max(3);
        Self {
            source,
            tf_ms,
            state: State::new(prog),
            owner: spec
                .owner
                .map(|func| Ctx::new(&prog.funcs[func as usize].layout, prog.max_bars_back)),
            bars: Bars::new(bar_columns(&prog) + prog.source_history.len(), cap),
            results: Vec::new(),
            last_served: None,
            developing: None,
        }
    }
}

fn htf_row(prog: &Program, bar: &crate::htf::HtfBar) -> Vec<f64> {
    let mut row = vec![
        bar.open,
        bar.high,
        bar.low,
        bar.close,
        bar.volume,
        bar.time as f64,
    ];
    // HTF history has only OHLCV. Never substitute chart footprint values.
    row.resize(bar_columns(prog), f64::NAN);
    for spec in &prog.inputs {
        if spec.kind == InputKind::Source {
            row.push(match spec.source_field.unwrap_or(Field::Close) {
                Field::Open => bar.open,
                Field::High => bar.high,
                Field::Low => bar.low,
                Field::Volume => bar.volume,
                Field::Hl2 => (bar.high + bar.low) / 2.0,
                Field::Hlc3 => (bar.high + bar.low + bar.close) / 3.0,
                Field::Ohlc4 => (bar.open + bar.high + bar.low + bar.close) / 4.0,
                Field::Hlcc4 => (bar.high + bar.low + 2.0 * bar.close) / 4.0,
                _ => bar.close,
            });
        }
    }
    row
}

/// Run one bar of a security context: its statements, then its expression.
#[allow(clippy::too_many_arguments)]
fn child_step(
    prog: &Program,
    inputs: &[V],
    source_ordinal: &[usize],
    site: usize,
    child: &mut Child,
    index: usize,
    bar: crate::htf::HtfBar,
    base: &BarInfo,
    preview: bool,
) -> R<V> {
    let row = htf_row(prog, &bar);
    let evicted = child.bars.push(&row);
    let info = BarInfo {
        index: index as i64,
        time: bar.time,
        interval_ms: child.tf_ms,
        last_index: Some(child.source.len() as i64 - 1),
        last_time: child.source.last().map(|b| b.time),
        visible: None,
        ..base.clone()
    };
    let spec = &prog.securities[site];
    let run_on = |state: &mut State, owner: Option<&mut Ctx>, bars: &Bars| -> R<V> {
        let State {
            globals,
            root,
            backgrounds,
            heap,
            draw,
            ..
        } = state;
        let mut run = Run {
            strategy: None,
            backgrounds,
            prog,
            inputs,
            source_ordinal,
            globals,
            bars,
            info: &info,
            heap,
            draw,
            children: None,
            preview,
            bar_index: info.index,
            work: 0,
            depth: 0,
            out: Out::default(),
        };
        for at in &spec.slice {
            run.exec(root, &prog.top.stmts[*at as usize])?;
        }
        let value = match owner {
            Some(ctx) => run.eval(ctx, &spec.expr)?,
            None => run.eval(root, &spec.expr)?,
        };
        // objects of the other context cannot cross over: keep plain values
        Ok(match value {
            V::Ref(_) => V::Na,
            V::Tuple(items) => V::Tuple(
                items
                    .iter()
                    .map(|v| {
                        if matches!(v, V::Ref(_)) {
                            V::Na
                        } else {
                            v.clone()
                        }
                    })
                    .collect(),
            ),
            other => other,
        })
    };
    let result = if preview {
        let mut state = child.state.clone();
        let mut owner = child.owner.clone();
        run_on(&mut state, owner.as_mut(), &child.bars)
    } else {
        run_on(&mut child.state, child.owner.as_mut(), &child.bars)
    };
    if preview || result.is_err() {
        child.bars.pop(evicted);
    }
    result
}

#[derive(Debug, Clone)]
struct State {
    globals: Vec<SlotState>,
    root: Ctx,
    heap: Heap,
    draw: DrawState,
    strategy: Option<super::strategy::StrategyState>,
    /// Per `bgcolor()`: the run of consecutive bars with one colour (start, colour, last bar),
    /// drawn as one region so neighbouring bars do not overlap.
    backgrounds: Vec<Option<(i64, u32, i64)>>,
}

#[derive(Default)]
struct Out {
    plots: Vec<PlotOutput>,
    markers: Vec<MarkerOutput>,
    regions: Vec<RegionUpdate>,
    alerts: Vec<AlertOutput>,
}

enum Flow {
    Normal(V),
    Break,
    Continue,
}

pub struct PineInstance {
    prog: Arc<Program>,
    inputs: Vec<V>,
    source_ordinal: Vec<usize>,
    state: State,
    bars: Bars,
    committed: Option<usize>,
    failed: Option<String>,
    children: Vec<Option<Child>>,
    /// The last open-bar result of a script that is slow per tick: reused for a moment
    /// instead of recomputing on every trade (closed bars always compute).
    last_preview: Option<(std::time::Instant, std::time::Duration, FrameOutput)>,
    first_time: Option<i64>,
    /// Bar length learned from bar times when the host gives no chart context.
    inferred_interval: u64,
    last_time_seen: Option<i64>,
}

impl std::fmt::Debug for PineInstance {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PineInstance")
            .field("title", &self.prog.title)
            .finish_non_exhaustive()
    }
}

/// Higher-time-frame bars asked for before the chart's first bar (request.security warm-up).
const HTF_WARMUP_BARS: i64 = 1000;

pub fn input_id(index: usize) -> String {
    format!("in{index}")
}

impl PineInstance {
    pub fn new(prog: Arc<Program>, config: &IndicatorConfig) -> Self {
        let inputs = prog
            .inputs
            .iter()
            .enumerate()
            .map(|(index, spec)| configured_input(spec, config.values.get(&input_id(index))))
            .collect();
        let mut ordinal = 0;
        let source_ordinal = prog
            .inputs
            .iter()
            .map(|spec| {
                let current = ordinal;
                if spec.kind == InputKind::Source {
                    ordinal += 1;
                }
                current
            })
            .collect();
        let cap = prog.bar_history.capacity(prog.max_bars_back).max(3);
        let bars = Bars::new(bar_columns(&prog) + prog.source_history.len(), cap);
        let state = State::new(&prog);
        let children = (0..prog.securities.len()).map(|_| None).collect();
        Self {
            first_time: None,
            last_preview: None,
            children,
            prog,
            inputs,
            source_ordinal,
            state,
            bars,
            committed: None,
            failed: None,
            inferred_interval: 0,
            last_time_seen: None,
        }
    }

    fn bar_info(&mut self, frame: &IndicatorFrame) -> BarInfo {
        if let Some(previous) = self.last_time_seen
            && frame.time > previous
        {
            let delta = (frame.time - previous) as u64;
            if self.inferred_interval == 0 || delta < self.inferred_interval {
                self.inferred_interval = delta;
            }
        }
        let context = frame.context.as_deref();
        BarInfo {
            index: frame.index as i64,
            time: frame.time,
            interval_ms: context
                .map(|c| c.interval_ms)
                .filter(|ms| *ms > 0)
                .unwrap_or(self.inferred_interval),
            last_index: context.map(|c| c.last_index as i64),
            last_time: context.map(|c| c.last_time),
            min_tick: frame.instrument.min_tick,
            ticker: Arc::from(context.map_or("", |c| c.ticker.as_str())),
            exchange: Arc::from(context.map_or("", |c| c.exchange.as_str())),
            visible: context.and_then(|c| c.visible),
            htf_key: frame.instrument.key,
            first_time: self.first_time.unwrap_or(frame.time),
        }
    }

    pub fn committed_index(&self) -> Option<usize> {
        self.committed
    }

    pub fn evaluate(
        &mut self,
        frame: &IndicatorFrame,
        preview: bool,
    ) -> Result<FrameOutput, String> {
        if let Some(error) = &self.failed {
            return Err(error.clone());
        }
        if !preview && self.committed.is_some_and(|index| frame.index <= index) {
            return Err("closed frames must arrive in order".to_owned());
        }
        if preview
            && let Some((at, took, output)) = &self.last_preview
            && output.index == frame.index
            && *took > std::time::Duration::from_millis(15)
            && at.elapsed() < (*took * 8).min(std::time::Duration::from_secs(1))
        {
            return Ok(output.clone());
        }
        let started = std::time::Instant::now();
        if self.first_time.is_none() {
            self.first_time = Some(frame.time);
        }
        let info = self.bar_info(frame);
        let row = self.bar_row(frame);
        let evicted = self.bars.push(&row);
        let result = if preview {
            let mut state = self.state.clone();
            let result = run_bar(
                &self.prog,
                &self.inputs,
                &self.source_ordinal,
                &mut state,
                &self.bars,
                &info,
                true,
                &mut self.children,
            );
            // varip keeps its realtime updates across ticks of the open bar
            for (index, meta) in self.prog.globals.iter().enumerate() {
                if meta.varip {
                    self.state.globals[index].cur = state.globals[index].cur.clone();
                }
            }
            self.bars.pop(evicted);
            result
        } else {
            let result = run_bar(
                &self.prog,
                &self.inputs,
                &self.source_ordinal,
                &mut self.state,
                &self.bars,
                &info,
                false,
                &mut self.children,
            );
            if result.is_ok() {
                self.committed = Some(frame.index);
                self.last_time_seen = Some(frame.time);
                if self.state.heap.live >= self.state.heap.next_gc.max(4096) {
                    let roots = self.state.roots();
                    self.state.heap.collect(&roots);
                }
            } else {
                self.bars.pop(evicted);
            }
            result
        };
        if let Err(error) = &result {
            self.failed = Some(error.clone());
        }
        match &result {
            Ok(output) if preview => {
                self.last_preview =
                    Some((std::time::Instant::now(), started.elapsed(), output.clone()))
            }
            _ if !preview => self.last_preview = None,
            _ => {}
        }
        result
    }

    fn bar_row(&self, frame: &IndicatorFrame) -> Vec<f64> {
        let finite = |value: Option<f64>| value.filter(|v| v.is_finite()).unwrap_or(f64::NAN);
        let mut row = vec![
            finite(frame.chart.open),
            finite(frame.chart.high),
            finite(frame.chart.low),
            finite(frame.chart.close),
            finite(frame.chart.volume),
            frame.time as f64,
        ];
        if self.prog.uses_wick {
            row.extend(frame.chart.trade.map_or([None; 12], |t| t.wick).map(finite));
            row.extend(frame.gold_setup);
        }
        for (index, spec) in self.prog.inputs.iter().enumerate() {
            if spec.kind == InputKind::Source {
                row.push(source_value(spec, frame, self.source_ordinal[index]));
            }
        }
        row
    }
}

fn source_value(spec: &InputSpec, frame: &IndicatorFrame, ordinal: usize) -> f64 {
    let base = |field: Field| -> f64 {
        let source = match field {
            Field::Open => BaseSeriesSource::Open,
            Field::High => BaseSeriesSource::High,
            Field::Low => BaseSeriesSource::Low,
            Field::Close => BaseSeriesSource::Close,
            Field::Hl2 => BaseSeriesSource::Hl2,
            Field::Hlc3 => BaseSeriesSource::Hlc3,
            Field::Ohlc4 => BaseSeriesSource::Ohlc4,
            Field::Hlcc4 => BaseSeriesSource::Hlcc4,
            Field::Volume => {
                return frame
                    .chart
                    .volume
                    .filter(|v| v.is_finite())
                    .unwrap_or(f64::NAN);
            }
            _ => return f64::NAN,
        };
        source.value(frame).unwrap_or(f64::NAN)
    };
    match frame.series_input(ordinal) {
        SeriesInputValue::Default => base(spec.source_field.unwrap_or(Field::Close)),
        SeriesInputValue::Base(source) => source.value(frame).unwrap_or(f64::NAN),
        SeriesInputValue::Value(Some(value)) if value.is_finite() => value,
        SeriesInputValue::Value(_) => f64::NAN,
    }
}

fn configured_input(spec: &InputSpec, configured: Option<&InputValue>) -> V {
    match (spec.kind, configured) {
        (InputKind::Int, Some(InputValue::Int(v))) => V::Int(*v),
        (InputKind::Float, Some(InputValue::Float(v))) => V::Float(*v),
        (InputKind::Float, Some(InputValue::Int(v))) => V::Float(*v as f64),
        (InputKind::Bool, Some(InputValue::Bool(v))) => V::Bool(*v),
        (InputKind::Color, Some(InputValue::Color(v))) => V::Color(*v),
        (InputKind::Str, Some(InputValue::String(v))) => V::str(v),
        // numeric inputs with options are stored as their option text
        (InputKind::Int, Some(InputValue::String(text))) => text
            .trim()
            .parse::<i64>()
            .map_or(spec.default.clone(), V::Int),
        (InputKind::Float, Some(InputValue::String(text))) => text
            .trim()
            .parse::<f64>()
            .map_or(spec.default.clone(), V::Float),
        _ => spec.default.clone(),
    }
}

impl State {
    fn new(prog: &Program) -> Self {
        State {
            globals: prog
                .globals
                .iter()
                .map(|meta| SlotState::new(meta, prog.max_bars_back))
                .collect(),
            root: Ctx::new(&prog.root, prog.max_bars_back),
            backgrounds: vec![None; prog.backgrounds as usize],
            heap: Heap::default(),
            draw: DrawState::new(
                prog.max_lines,
                prog.max_labels,
                prog.max_boxes,
                prog.max_polylines,
            ),
            strategy: prog
                .strategy
                .clone()
                .map(super::strategy::StrategyState::new),
        }
    }

    /// Every value the script can still reach (garbage-collection roots).
    fn roots(&self) -> Vec<V> {
        let mut roots = Vec::new();
        for slot in &self.globals {
            slot_values(slot, &mut roots);
        }
        ctx_values(&self.root, &mut roots);
        roots.extend(self.draw.roots().map(V::Ref));
        roots
    }
}

fn slot_values(slot: &SlotState, out: &mut Vec<V>) {
    if matches!(slot.cur, V::Ref(_) | V::Tuple(_)) {
        out.push(slot.cur.clone());
    }
    if let Some(hist) = &slot.hist {
        out.extend(
            hist.buf
                .iter()
                .filter(|v| matches!(v, V::Ref(_) | V::Tuple(_)))
                .cloned(),
        );
    }
}

fn ctx_values(ctx: &Ctx, out: &mut Vec<V>) {
    for slot in &ctx.slots {
        slot_values(slot, out);
    }
    for ring in &ctx.hist {
        out.extend(
            ring.buf
                .iter()
                .filter(|v| matches!(v, V::Ref(_) | V::Tuple(_)))
                .cloned(),
        );
    }
    for ta in &ctx.ta {
        match ta {
            Ta::Values(values) => out.extend(values.iter().cloned()),
            Ta::Fix(value) => out.push(value.clone()),
            _ => {}
        }
    }
    for child in ctx.calls.iter().flatten() {
        ctx_values(child, out);
    }
}

fn run_bar(
    prog: &Program,
    inputs: &[V],
    source_ordinal: &[usize],
    state: &mut State,
    bars: &Bars,
    info: &BarInfo,
    preview: bool,
    children: &mut Vec<Option<Child>>,
) -> Result<FrameOutput, String> {
    let State {
        globals,
        root,
        backgrounds,
        heap,
        draw,
        strategy,
    } = state;
    let (open, high, low, close) = (
        bars.get(0, 0),
        bars.get(1, 0),
        bars.get(2, 0),
        bars.get(3, 0),
    );
    let tick = info.min_tick.unwrap_or(0.01);
    if let Some(strategy) = strategy.as_mut() {
        // orders from earlier bars fill on this one
        strategy.fills.clear();
        strategy.fill(open, high, low, close, info.index, tick, false);
    }
    let mut run = Run {
        strategy: strategy.as_mut(),
        children: Some(children),
        backgrounds,
        prog,
        inputs,
        source_ordinal,
        globals,
        bars,
        info,
        heap,
        draw,
        preview,
        bar_index: info.index,
        work: 0,
        depth: 0,
        out: Out::default(),
    };
    for st in &prog.top.stmts {
        match run.exec(root, st)? {
            Flow::Normal(_) => {}
            Flow::Break | Flow::Continue => return Err("break/continue outside a loop".to_owned()),
        }
    }
    let mut out = run.out;
    let near_end = info.last_index.is_none_or(|last| info.index + 1 >= last);
    let mut strategy_table = None;
    let mut strategy_report = None;
    if let Some(strategy) = strategy.as_mut() {
        if prog.strategy.as_ref().is_some_and(|s| s.process_on_close) {
            strategy.fill(close, close, close, close, info.index, tick, true);
        }
        strategy.mark(close);
        out.markers.append(&mut strategy.fills);
        if preview || near_end {
            strategy_table = Some(strategy.table());
            strategy_report = Some(Arc::new(strategy.report()));
        }
    }
    // drawings: the host keeps the newest set, so send it near the end of the data and on previews
    let drawings = ((draw.dirty || strategy_table.is_some()) && (preview || near_end)).then(|| {
        let mut set = draw.snapshot(heap);
        set.tables.extend(strategy_table);
        set.strategy = strategy_report;
        Arc::new(set)
    });
    if drawings.is_some() && !preview {
        draw.dirty = false;
    }
    Ok(FrameOutput {
        index: info.index.max(0) as usize,
        time: info.time,
        plots: out.plots.into(),
        markers: out.markers.into(),
        region_updates: out.regions.into(),
        drawings,
        alerts: out.alerts.into(),
        ..FrameOutput::default()
    })
}

struct Run<'a> {
    backgrounds: &'a mut Vec<Option<(i64, u32, i64)>>,
    prog: &'a Program,
    inputs: &'a [V],
    source_ordinal: &'a [usize],
    globals: &'a mut Vec<SlotState>,
    bars: &'a Bars,
    info: &'a BarInfo,
    heap: &'a mut Heap,
    draw: &'a mut DrawState,
    strategy: Option<&'a mut super::strategy::StrategyState>,
    /// Security contexts; `None` inside a security context (nested calls run in place).
    children: Option<&'a mut Vec<Option<Child>>>,
    preview: bool,
    bar_index: i64,
    work: usize,
    depth: usize,
    out: Out,
}

fn offset_of(value: &V) -> Option<usize> {
    match value {
        V::Int(n) if *n >= 0 => Some(*n as usize),
        V::Float(f) if f.is_finite() && *f >= 0.0 => Some(*f as usize),
        _ => None,
    }
}

fn to_engine(value: &V) -> Value {
    match value {
        V::Int(v) => Value::Float(*v as f64),
        V::Float(v) if v.is_finite() => Value::Float(*v),
        V::Bool(v) => Value::Float(f64::from(u8::from(*v))),
        _ => Value::Na,
    }
}

impl Run<'_> {
    fn tick(&mut self) -> R<()> {
        self.work += 1;
        if self.work > MAX_WORK_PER_BAR {
            return Err("the script ran too long on one bar (loop limit)".to_owned());
        }
        Ok(())
    }

    fn field(&self, field: Field, back: usize) -> V {
        let column = |c: usize| self.bars.get(c, back);
        let value = match field {
            Field::Open => column(0),
            Field::High => column(1),
            Field::Low => column(2),
            Field::Close => column(3),
            Field::Volume => column(4),
            Field::Wick(i) => column(6 + i as usize),
            Field::Time => {
                let t = column(5);
                return if t.is_finite() {
                    V::Int(t as i64)
                } else {
                    V::Na
                };
            }
            Field::Hl2 => (column(1) + column(2)) / 2.0,
            Field::Hlc3 => (column(1) + column(2) + column(3)) / 3.0,
            Field::Ohlc4 => (column(0) + column(1) + column(2) + column(3)) / 4.0,
            Field::Hlcc4 => (column(1) + column(2) + column(3) + column(3)) / 4.0,
            Field::BarIndex => {
                let index = self.bar_index - back as i64;
                return if index >= 0 { V::Int(index) } else { V::Na };
            }
        };
        V::float(value)
    }

    fn target_get<'s>(&'s mut self, ctx: &'s mut Ctx, target: Target) -> &'s mut SlotState {
        match target {
            Target::Global(slot) => &mut self.globals[slot as usize],
            Target::Local(slot) => &mut ctx.slots[slot as usize],
        }
    }

    fn exec_body(&mut self, ctx: &mut Ctx, body: &Body) -> R<Flow> {
        let mut last = V::Na;
        for st in &body.stmts {
            match self.exec(ctx, st)? {
                Flow::Normal(value) => last = value,
                other => return Ok(other),
            }
        }
        Ok(Flow::Normal(last))
    }

    fn exec(&mut self, ctx: &mut Ctx, st: &St) -> R<Flow> {
        self.tick()?;
        Ok(Flow::Normal(match st {
            St::Decl {
                target,
                value,
                coerce,
            } => {
                let value = coerce_value(self.eval(ctx, value)?, *coerce);
                self.target_get(ctx, *target).push(value.clone());
                value
            }
            St::VarDecl {
                target,
                value,
                coerce,
            } => {
                let initialized = self.target_get(ctx, *target).init;
                if initialized {
                    let slot = self.target_get(ctx, *target);
                    let carried = slot.cur.clone();
                    slot.push(carried.clone());
                    carried
                } else {
                    let value = coerce_value(self.eval(ctx, value)?, *coerce);
                    let slot = self.target_get(ctx, *target);
                    slot.init = true;
                    slot.push(value.clone());
                    value
                }
            }
            St::TupleDecl { targets, value } => {
                let value = self.eval(ctx, value)?;
                if value.is_na() {
                    for target in targets {
                        self.target_get(ctx, *target).push(V::Na);
                    }
                    return Ok(Flow::Normal(V::Na));
                }
                let V::Tuple(items) = &value else {
                    return Err(format!(
                        "expected a tuple result, got {}",
                        value.type_name()
                    ));
                };
                if items.len() != targets.len() {
                    return Err(format!(
                        "expected {} values, the function returned {}",
                        targets.len(),
                        items.len()
                    ));
                }
                for (target, item) in targets.iter().zip(items.iter()) {
                    self.target_get(ctx, *target).push(item.clone());
                }
                value
            }
            St::Assign { target, op, value } => {
                let rhs = self.eval(ctx, value)?;
                let current = self.target_get(ctx, *target).cur.clone();
                let new = match op {
                    AssignOp::Set => {
                        // keep the declared numeric kind
                        match (&current, rhs) {
                            (V::Float(_), V::Int(v)) => V::Float(v as f64),
                            (_, rhs) => rhs,
                        }
                    }
                    AssignOp::Add => binary(BinOp::Add, &current, &rhs, false, self.prog.version),
                    AssignOp::Sub => binary(BinOp::Sub, &current, &rhs, false, self.prog.version),
                    AssignOp::Mul => binary(BinOp::Mul, &current, &rhs, false, self.prog.version),
                    AssignOp::Div => binary(BinOp::Div, &current, &rhs, false, self.prog.version),
                    AssignOp::Mod => binary(BinOp::Mod, &current, &rhs, false, self.prog.version),
                };
                self.target_get(ctx, *target).set(new.clone());
                new
            }
            St::AssignField {
                obj,
                field,
                op,
                value,
            } => {
                let obj = self.eval(ctx, obj)?;
                let rhs = self.eval(ctx, value)?;
                let current = self.field_get(&obj, field)?;
                let new = match op {
                    AssignOp::Set => rhs,
                    AssignOp::Add => binary(BinOp::Add, &current, &rhs, false, self.prog.version),
                    AssignOp::Sub => binary(BinOp::Sub, &current, &rhs, false, self.prog.version),
                    AssignOp::Mul => binary(BinOp::Mul, &current, &rhs, false, self.prog.version),
                    AssignOp::Div => binary(BinOp::Div, &current, &rhs, false, self.prog.version),
                    AssignOp::Mod => binary(BinOp::Mod, &current, &rhs, false, self.prog.version),
                };
                self.field_set(&obj, field, new.clone())?;
                new
            }
            St::Expr(expr) => match expr {
                Ex::If { .. } | Ex::Switch { .. } => return self.eval_flow(ctx, expr),
                _ => self.eval(ctx, expr)?,
            },
            St::Break => return Ok(Flow::Break),
            St::Continue => return Ok(Flow::Continue),
            St::Plot {
                index,
                value,
                color,
            } => {
                let value = self.eval(ctx, value)?;
                let color = match color {
                    Some(color) => self.eval(ctx, color)?,
                    None => V::Na,
                };
                let spec = &self.prog.plots[*index as usize];
                let (value, color) = match color {
                    V::Color(c) if (c >> 24) == 0 => (Value::Na, None),
                    V::Color(c) => (to_engine(&value), Some(Color(c))),
                    _ => (Value::Na, None),
                };
                self.out.plots.push(PlotOutput {
                    id: spec.id.clone(),
                    value,
                    color,
                });
                V::Na
            }
            St::Background {
                index,
                color,
                offset,
            } => {
                let color = self.eval(ctx, color)?;
                let at = self.bar_index + i64::from(*offset);
                let id = format!("bg{index}");
                let run = &mut self.backgrounds[*index as usize];
                match color {
                    V::Color(c) if (c >> 24) != 0 && at >= 0 => {
                        let start = match *run {
                            Some((start, color, last))
                                if color == c && last + 1 >= at && start <= at =>
                            {
                                start
                            }
                            _ => at,
                        };
                        *run = Some((start, c, at));
                        self.out.regions.push(RegionUpdate::Upsert(RegionOutput {
                            id,
                            key: start,
                            left_index: start as usize,
                            right_index: at as usize + 1,
                            upper: 1e12,
                            lower: -1e12,
                            border_color: None,
                            fill_color: Some(Color(c)),
                            border_color_slot: None,
                            fill_color_slot: None,
                            extend_right: false,
                            width: 1.0,
                        }));
                    }
                    _ => *run = None,
                }
                V::Na
            }
            St::Alert {
                index,
                cond,
                message,
                close_only,
            } => {
                let fire = match cond {
                    Some(cond) => self.eval(ctx, cond)?.truthy(),
                    None => true,
                };
                if fire {
                    let message = match self.eval(ctx, message)? {
                        V::Str(text) => text.to_string(),
                        V::Na => String::new(),
                        other => format!("{}", other.f()),
                    };
                    let close = self.field(Field::Close, 0).f();
                    let message = message
                        .replace("{{close}}", &format!("{close}"))
                        .replace("{{ticker}}", "");
                    let id = format!("a{index}");
                    // alert() inside a loop fires once per bar and call site
                    if !self.out.alerts.iter().any(|a| a.id == id) {
                        self.out.alerts.push(AlertOutput {
                            id,
                            message,
                            close_only: *close_only,
                        });
                    }
                }
                V::Na
            }
            St::Shape {
                index,
                series,
                location,
                color,
                text,
            } => {
                let series = self.eval(ctx, series)?;
                let color = match color {
                    Some(color) => self.eval(ctx, color)?,
                    None => V::Na,
                };
                let high = self.field(Field::High, 0).f();
                let low = self.field(Field::Low, 0).f();
                let pad = ((high - low).abs() * 0.25).max(high.abs() * 1e-5);
                let value = match location {
                    Location::Absolute => series.f(),
                    Location::AboveBar if series.truthy() => high + pad,
                    Location::BelowBar if series.truthy() => low - pad,
                    _ => f64::NAN,
                };
                let visible_color = match color {
                    V::Color(c) if (c >> 24) == 0 => None,
                    V::Color(c) => Some(Some(Color(c))),
                    _ => None,
                };
                if value.is_finite()
                    && let Some(color) = visible_color
                {
                    self.out.markers.push(MarkerOutput {
                        id: format!("s{index}"),
                        value: Some(value),
                        color,
                        text: text.clone(),
                    });
                }
                V::Na
            }
        }))
    }

    fn eval(&mut self, ctx: &mut Ctx, e: &Ex) -> R<V> {
        self.tick()?;
        Ok(match e {
            Ex::Const(value) => value.clone(),
            Ex::Bar(field) => self.field(*field, 0),
            Ex::BarHist(field, offset) => {
                let offset = self.eval(ctx, offset)?;
                match offset_of(&offset) {
                    Some(back) => self.field(*field, back),
                    None => V::Na,
                }
            }
            Ex::Builtin(builtin) => self.builtin(*builtin),
            Ex::Global(slot) => self.globals[*slot as usize].cur.clone(),
            Ex::Local(slot) => ctx.slots[*slot as usize].cur.clone(),
            Ex::GlobalHist(slot, offset) => {
                let offset = self.eval(ctx, offset)?;
                offset_of(&offset).map_or(V::Na, |back| self.globals[*slot as usize].get(back))
            }
            Ex::LocalHist(slot, offset) => {
                let offset = self.eval(ctx, offset)?;
                offset_of(&offset).map_or(V::Na, |back| ctx.slots[*slot as usize].get(back))
            }
            Ex::Input(index) => self.inputs[*index as usize].clone(),
            Ex::Source(index) => {
                let column = bar_columns(self.prog) + self.source_ordinal[*index as usize];
                V::float(self.bars.get(column, 0))
            }
            Ex::SourceHist(index, offset) => {
                let offset = self.eval(ctx, offset)?;
                let column = bar_columns(self.prog) + self.source_ordinal[*index as usize];
                offset_of(&offset).map_or(V::Na, |back| V::float(self.bars.get(column, back)))
            }
            Ex::ExprHist { site, expr, offset } => {
                let value = self.eval(ctx, expr)?;
                let offset = self.eval(ctx, offset)?;
                let ring = &mut ctx.hist[*site as usize];
                ring.push(value);
                offset_of(&offset).map_or(V::Na, |back| ring.get(back))
            }
            Ex::Unary(op, inner) => {
                let value = self.eval(ctx, inner)?;
                match (op, value) {
                    (UnOp::Neg, V::Int(v)) => V::Int(v.wrapping_neg()),
                    (UnOp::Neg, V::Float(v)) => V::float(-v),
                    (UnOp::Neg, _) => V::Na,
                    (UnOp::Plus, value) => value,
                    (UnOp::Not, V::Bool(v)) => V::Bool(!v),
                    (UnOp::Not, value) if value.is_na() => {
                        if self.prog.version >= 6 {
                            V::Bool(true)
                        } else {
                            V::Na
                        }
                    }
                    (UnOp::Not, value) => V::Bool(!value.truthy()),
                }
            }
            Ex::Binary(op, left, right, int_division) => {
                let left = self.eval(ctx, left)?;
                match op {
                    BinOp::And if self.prog.version >= 6 => {
                        if !left.truthy() {
                            return Ok(V::Bool(false));
                        }
                        let right = self.eval(ctx, right)?;
                        V::Bool(right.truthy())
                    }
                    BinOp::Or if self.prog.version >= 6 => {
                        if left.truthy() {
                            return Ok(V::Bool(true));
                        }
                        let right = self.eval(ctx, right)?;
                        V::Bool(right.truthy())
                    }
                    _ => {
                        let right = self.eval(ctx, right)?;
                        binary(*op, &left, &right, *int_division, self.prog.version)
                    }
                }
            }
            Ex::Ternary(cond, then, otherwise) => {
                if self.eval(ctx, cond)?.truthy() {
                    self.eval(ctx, then)?
                } else {
                    self.eval(ctx, otherwise)?
                }
            }
            Ex::Tuple(items) => {
                let mut values = Vec::with_capacity(items.len());
                for item in items {
                    values.push(self.eval(ctx, item)?);
                }
                V::Tuple(values.into())
            }
            Ex::Call { func, site, args } => {
                let mut values = Vec::with_capacity(args.len());
                for arg in args {
                    values.push(self.eval(ctx, arg)?);
                }
                self.call_user(ctx, *func, *site, values)?
            }
            Ex::Field(obj, name) => {
                let obj = self.eval(ctx, obj)?;
                self.field_get(&obj, name)?
            }
            Ex::Obj {
                f,
                args,
                point_args,
            } => {
                let first = match args.first() {
                    Some(Some(first)) => Some(self.eval(ctx, first)?),
                    _ => None,
                };
                let points = point_args.is_some()
                    && first
                        .as_ref()
                        .is_some_and(|v| self.heap.kind(v) == Kind::Struct(POINT_TYPE));
                let binding = if points {
                    point_args.as_ref().expect("checked")
                } else {
                    args
                };
                let mut values = Vec::with_capacity(binding.len());
                for (index, arg) in binding.iter().enumerate() {
                    values.push(match (index, arg) {
                        (0, Some(_)) => first.clone(),
                        (_, Some(arg)) => Some(self.eval(ctx, arg)?),
                        (_, None) => None,
                    });
                }
                self.obj_call(*f, &values, points)?
            }
            Ex::Method {
                recv,
                name,
                args,
                targets,
            } => {
                let recv = self.eval(ctx, recv)?;
                // fast paths for the hot array calls of loops: no temporary vectors
                if let V::Ref(id) = recv
                    && args.len() <= 1
                    && matches!(&**name, "get" | "size" | "last" | "first")
                    && matches!(self.heap.get(id), Some(Obj::Array(_)))
                {
                    let index = match args.first() {
                        Some(arg) => Some(self.eval(ctx, arg)?),
                        None => None,
                    };
                    let Some(Obj::Array(items)) = self.heap.get(id) else {
                        unreachable!()
                    };
                    return match (&**name, index) {
                        ("size", None) => Ok(V::Int(items.len() as i64)),
                        ("get", Some(index)) => {
                            let raw = index.f();
                            if !raw.is_finite() {
                                return Err("array.get index is na".to_owned());
                            }
                            let raw = raw as i64;
                            let at = if raw < 0 {
                                items.len() as i64 + raw
                            } else {
                                raw
                            };
                            if at < 0 || at >= items.len() as i64 {
                                return Err(format!(
                                    "index {raw} is out of bounds (array size is {})",
                                    items.len()
                                ));
                            }
                            Ok(items[at as usize].clone())
                        }
                        ("last", None) => items
                            .last()
                            .cloned()
                            .ok_or_else(|| "the array is empty".to_owned()),
                        ("first", None) => items
                            .first()
                            .cloned()
                            .ok_or_else(|| "the array is empty".to_owned()),
                        _ => Err(format!("{name}() was called with the wrong arguments")),
                    };
                }
                let mut values = Vec::with_capacity(args.len() + 1);
                values.push(recv.clone());
                for arg in args {
                    values.push(self.eval(ctx, arg)?);
                }
                self.method(ctx, &recv, name, &values, targets)?
            }
            Ex::NewStruct { ty, args } => {
                let prog = self.prog;
                let def = &prog.types[*ty as usize];
                let mut fields = Vec::with_capacity(def.fields.len());
                for (index, (_, default)) in def.fields.iter().enumerate() {
                    fields.push(match (args.get(index).and_then(Option::as_ref), default) {
                        (Some(arg), _) => self.eval(ctx, arg)?,
                        (None, Some(default)) => self.eval(ctx, default)?,
                        (None, None) => V::Na,
                    });
                }
                self.heap.alloc(Obj::Struct { ty: *ty, fields })
            }
            Ex::Security {
                site,
                sym,
                tf,
                gaps,
                lookahead,
            } => {
                let sym = self.eval(ctx, sym)?;
                let tf_value = self.eval(ctx, tf)?;
                self.security(
                    ctx,
                    *site as usize,
                    &sym,
                    tf_value.as_str().unwrap_or(""),
                    *gaps,
                    *lookahead,
                )?
            }
            Ex::Strategy { op, args } => {
                let mut values = Vec::with_capacity(args.len());
                for arg in args {
                    values.push(match arg {
                        Some(arg) => self.eval(ctx, arg)?,
                        None => V::Na,
                    });
                }
                if let Some(strategy) = self.strategy.as_deref_mut() {
                    strategy.call(*op, &values);
                }
                V::Na
            }
            Ex::StrategyVar(var) => self.strategy.as_deref().map_or(V::Na, |s| s.get(*var)),
            Ex::TfSeconds(tf) => {
                let ms = match tf {
                    None => self.info.interval_ms,
                    Some(tf) => {
                        let text = self.eval(ctx, tf)?;
                        let text = text.as_str().unwrap_or("").to_owned();
                        tf_ms(&text, self.info.interval_ms)
                            .ok_or_else(|| format!("unknown time frame '{text}'"))?
                    }
                };
                V::Int((ms / 1000) as i64)
            }
            Ex::TfFromSeconds(seconds) => {
                let seconds = self.eval(ctx, seconds)?.f();
                if seconds.is_finite() && seconds > 0.0 {
                    V::str(&tf_string(seconds as u64 * 1000))
                } else {
                    V::Na
                }
            }
            Ex::ForIn {
                index,
                item,
                iterable,
                body,
            } => {
                let iterable = self.eval(ctx, iterable)?;
                let items: Vec<V> = match &iterable {
                    V::Ref(id) => match self.heap.get(*id) {
                        Some(Obj::Array(items)) => items.clone(),
                        Some(Obj::Map(map)) => map.keys.clone(),
                        Some(Obj::Matrix { cols, data, .. }) => {
                            let cols = (*cols).max(1);
                            let rows: Vec<Vec<V>> = data.chunks(cols).map(<[V]>::to_vec).collect();
                            rows.into_iter()
                                .map(|row| self.heap.alloc(Obj::Array(row)))
                                .collect()
                        }
                        _ => return Err("for ... in needs an array".to_owned()),
                    },
                    V::Tuple(items) => items.to_vec(),
                    V::Na => Vec::new(),
                    _ => return Err("for ... in needs an array".to_owned()),
                };
                let mut last = V::Na;
                for (position, value) in items.into_iter().enumerate() {
                    if let Some(index) = index {
                        self.target_get(ctx, *index).push(V::Int(position as i64));
                    }
                    self.target_get(ctx, *item).push(value);
                    match self.exec_body(ctx, body)? {
                        Flow::Normal(value) => last = value,
                        Flow::Break => break,
                        Flow::Continue => {}
                    }
                }
                last
            }
            Ex::Native { f, site, args } => self.native(ctx, *f, *site, args)?,
            Ex::If { .. } | Ex::Switch { .. } => match self.eval_flow(ctx, e)? {
                Flow::Normal(value) => value,
                _ => return Err("break/continue cannot be used inside an expression".to_owned()),
            },
            Ex::For {
                var,
                from,
                to,
                step,
                body,
            } => {
                let from = self.eval(ctx, from)?;
                let to = self.eval(ctx, to)?;
                let (start, end) = (from.f(), to.f());
                if !start.is_finite() || !end.is_finite() {
                    return Ok(V::Na);
                }
                let step = match step {
                    Some(step) => self.eval(ctx, step)?.f().abs(),
                    None => 1.0,
                };
                if !(step > 0.0) {
                    return Err("for loop step must be positive".to_owned());
                }
                let integer = matches!(from, V::Int(_)) && step.fract() == 0.0;
                let down = start > end;
                let mut i = start;
                let mut last = V::Na;
                loop {
                    if (down && i < end) || (!down && i > end) {
                        break;
                    }
                    let counter = if integer {
                        V::Int(i as i64)
                    } else {
                        V::Float(i)
                    };
                    self.target_get(ctx, *var).push(counter);
                    match self.exec_body(ctx, body)? {
                        Flow::Normal(value) => last = value,
                        Flow::Break => break,
                        Flow::Continue => {}
                    }
                    self.tick()?;
                    i = if down { i - step } else { i + step };
                }
                last
            }
            Ex::While { cond, body } => {
                let mut last = V::Na;
                while self.eval(ctx, cond)?.truthy() {
                    match self.exec_body(ctx, body)? {
                        Flow::Normal(value) => last = value,
                        Flow::Break => break,
                        Flow::Continue => {}
                    }
                }
                last
            }
        })
    }

    /// `if` / `switch`: their blocks may `break` / `continue` an enclosing loop.
    fn eval_flow(&mut self, ctx: &mut Ctx, e: &Ex) -> R<Flow> {
        match e {
            Ex::If {
                cond,
                then,
                otherwise,
            } => {
                if self.eval(ctx, cond)?.truthy() {
                    self.exec_body(ctx, then)
                } else if let Some(otherwise) = otherwise {
                    self.exec_body(ctx, otherwise)
                } else {
                    Ok(Flow::Normal(V::Na))
                }
            }
            Ex::Switch { subject, cases } => {
                let subject = match subject {
                    Some(subject) => Some(self.eval(ctx, subject)?),
                    None => None,
                };
                for (value, body) in cases {
                    let matched = match value {
                        None => true,
                        Some(value) => {
                            let value = self.eval(ctx, value)?;
                            match &subject {
                                Some(subject) => values_equal(subject, &value),
                                None => value.truthy(),
                            }
                        }
                    };
                    if matched {
                        return self.exec_body(ctx, body);
                    }
                }
                Ok(Flow::Normal(V::Na))
            }
            other => Ok(Flow::Normal(self.eval(ctx, other)?)),
        }
    }

    fn security(
        &mut self,
        ctx: &mut Ctx,
        site: usize,
        sym: &V,
        tf_text: &str,
        gaps: bool,
        lookahead: bool,
    ) -> R<V> {
        let prog = self.prog;
        let spec = &prog.securities[site];
        let symbol = sym.as_str().unwrap_or("").trim().to_owned();
        let own = symbol.is_empty()
            || symbol.eq_ignore_ascii_case(&self.info.ticker)
            || symbol.eq_ignore_ascii_case(&format!("{}:{}", self.info.exchange, self.info.ticker))
            || symbol
                .rsplit(':')
                .next()
                .is_some_and(|s| s.eq_ignore_ascii_case(&self.info.ticker));
        if !own {
            return Err(format!(
                "request.security on another symbol ({symbol}) is not supported yet; only this chart's symbol"
            ));
        }
        let chart_ms = self.info.interval_ms;
        let Some(tf) = tf_ms(tf_text, chart_ms) else {
            return Err(format!("unknown time frame '{tf_text}'"));
        };
        let tuple_width = match &spec.expr {
            Ex::Tuple(items) => Some(items.len()),
            _ => None,
        };
        let wrap = move |run: &mut Self, values: Vec<V>| -> V {
            // lower_tf: an array per value (a tuple of arrays for a tuple expression)
            let width = match values.first() {
                Some(V::Tuple(first)) => Some(first.len()),
                _ => tuple_width,
            };
            match width {
                Some(width) => {
                    let columns: Vec<V> = (0..width)
                        .map(|c| {
                            let column = values
                                .iter()
                                .map(|v| {
                                    if let V::Tuple(t) = v {
                                        t[c].clone()
                                    } else {
                                        V::Na
                                    }
                                })
                                .collect();
                            run.heap.alloc(Obj::Array(column))
                        })
                        .collect();
                    V::Tuple(columns.into())
                }
                _ => run.heap.alloc(Obj::Array(values)),
            }
        };
        if tf == chart_ms || (tf_text.is_empty()) {
            let value = self.eval(ctx, &spec.expr)?;
            return Ok(if spec.lower {
                wrap(self, vec![value])
            } else {
                value
            });
        }
        let Some(children) = self.children.take() else {
            // nested in another security context: run in place
            return self.eval(ctx, &spec.expr);
        };
        let result = self.security_value(&mut *children, site, tf, gaps, lookahead, &wrap);
        self.children = Some(children);
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn security_value(
        &mut self,
        children: &mut Vec<Option<Child>>,
        site: usize,
        tf: u64,
        gaps: bool,
        lookahead: bool,
        wrap: &dyn Fn(&mut Self, Vec<V>) -> V,
    ) -> R<V> {
        let prog = self.prog;
        let spec = &prog.securities[site];
        if children[site].as_ref().is_none_or(|c| c.tf_ms != tf) {
            let source = if tf >= 28 * 86_400_000 {
                crate::htf::bars_for(self.info.htf_key, "M")
            } else {
                crate::htf::bars(self.info.htf_key, tf)
            };
            // ask the host for this time frame back to the chart's first bar and a warm-up before it
            // (TradingView has it all): averages and swings are settled where the chart begins, so
            // the values do not depend on where the loaded history happens to start
            let wanted = self
                .info
                .first_time
                .saturating_sub(HTF_WARMUP_BARS.saturating_mul(tf as i64));
            if source
                .as_ref()
                .is_none_or(|s| s.first().is_none_or(|b| b.time > wanted))
                && tf < 28 * 86_400_000
            {
                crate::htf::request_coverage(self.info.htf_key, tf, wanted);
            }
            let Some(source) = source.filter(|s| !s.is_empty()) else {
                // the bars of that time frame are not loaded (yet): the chart rebuilds when they arrive
                return Ok(if spec.lower {
                    wrap(self, Vec::new())
                } else {
                    V::Na
                });
            };
            children[site] = Some(Child::new(prog, site, source, tf));
        }
        let child = children[site].as_mut().expect("created");
        let (inputs, source_ordinal, info) = (self.inputs, self.source_ordinal, self.info);
        let advance = |child: &mut Child, upto: usize| -> R<()> {
            while child.results.len() < upto.min(child.source.len()) {
                let index = child.results.len();
                let bar = child.source[index];
                let value = child_step(
                    prog,
                    inputs,
                    source_ordinal,
                    site,
                    child,
                    index,
                    bar,
                    info,
                    false,
                )?;
                child.results.push(value);
            }
            Ok(())
        };
        let t = self.info.time;
        let chart_ms = self.info.interval_ms.max(1) as i64;
        let n = child.source.len();
        if spec.lower || (tf as i64) < chart_ms {
            let from = child.source.partition_point(|b| b.time < t);
            let upto = child.source.partition_point(|b| b.time < t + chart_ms);
            advance(child, upto)?;
            if spec.lower {
                let values = child.results[from..upto].to_vec();
                return Ok(wrap(self, values));
            }
            // the open bar: the newest intrabar there is, even if its minute is not stored yet
            return Ok(if upto > from || (self.preview && upto > 0) {
                child.results[upto - 1].clone()
            } else {
                V::Na
            });
        }
        let Some(k) = child.source.partition_point(|b| b.time <= t).checked_sub(1) else {
            return Ok(V::Na);
        };
        let closes = match child.source.get(k + 1) {
            Some(next) => t + chart_ms >= next.time,
            None => t + chart_ms >= child.source[k].time + tf as i64,
        };
        let want = if self.preview || lookahead || closes {
            Some(k)
        } else {
            k.checked_sub(1)
        };
        let Some(want) = want else { return Ok(V::Na) };
        let value = if want + 1 < n {
            // a completed bar of the other time frame: its final value
            advance(child, want + 1)?;
            child.results[want].clone()
        } else {
            // the developing bar: its stored data brought up to this chart bar
            advance(child, want)?;
            let mut bar = child.source[want];
            if t >= bar.time {
                let (high, low, close) = (
                    self.field(Field::High, 0).f(),
                    self.field(Field::Low, 0).f(),
                    self.field(Field::Close, 0).f(),
                );
                if high.is_finite() {
                    bar.high = bar.high.max(high);
                }
                if low.is_finite() {
                    bar.low = bar.low.min(low);
                }
                if close.is_finite() {
                    bar.close = close;
                }
            }
            let key = (
                want,
                bar.high.to_bits(),
                bar.low.to_bits(),
                bar.close.to_bits(),
            );
            match &child.developing {
                Some((cached, value)) if *cached == key => value.clone(),
                _ => {
                    let value = child_step(
                        prog,
                        inputs,
                        source_ordinal,
                        site,
                        child,
                        want,
                        bar,
                        info,
                        true,
                    )?;
                    child.developing = Some((key, value.clone()));
                    value
                }
            }
        };
        if gaps {
            if child.last_served == Some(want) {
                return Ok(V::Na);
            }
            if !self.preview {
                child.last_served = Some(want);
            }
        }
        Ok(value)
    }

    fn call_user(&mut self, ctx: &mut Ctx, func: u32, site: u32, values: Vec<V>) -> R<V> {
        let prog = self.prog;
        let func = &prog.funcs[func as usize];
        let child = ctx.calls[site as usize]
            .get_or_insert_with(|| Box::new(Ctx::new(&func.layout, prog.max_bars_back)));
        for (slot, value) in func.params.iter().zip(values) {
            child.slots[*slot as usize].push(value);
        }
        self.depth += 1;
        if self.depth > MAX_CALL_DEPTH {
            return Err("functions are nested too deeply".to_owned());
        }
        let flow = self.exec_body(child, &func.body);
        self.depth -= 1;
        match flow? {
            Flow::Normal(value) => Ok(value),
            _ => Err("break/continue outside a loop".to_owned()),
        }
    }

    fn obj_call(&mut self, f: super::objects::F, values: &[Option<V>], points: bool) -> R<V> {
        let mut env = calls::Env {
            heap: &mut *self.heap,
            draw: &mut *self.draw,
            bar_index: self.info.index,
            time: self.info.time,
        };
        calls::call(&mut env, f, values, points)
    }

    fn method(
        &mut self,
        ctx: &mut Ctx,
        recv: &V,
        name: &str,
        values: &[V],
        targets: &[MethodTarget],
    ) -> R<V> {
        let kind = self.heap.kind(recv);
        if name == "copy"
            && let (Kind::Struct(_), V::Ref(id)) = (kind, recv)
        {
            let obj = self.heap.get(*id).cloned().expect("struct");
            return Ok(self.heap.alloc(obj));
        }
        for target in targets {
            if target.kind != kind {
                continue;
            }
            return match &target.call {
                MethodCall::User { func, site, map } => {
                    let mut args = Vec::with_capacity(map.len());
                    for (index, entry) in map.iter().enumerate() {
                        args.push(match entry {
                            Some(at) => values[*at].clone(),
                            None => match &self.prog.funcs[*func as usize].defaults[index] {
                                Some(default) => self.eval(ctx, default)?,
                                None => V::Na,
                            },
                        });
                    }
                    self.call_user(ctx, *func, *site, args)
                }
                MethodCall::Obj { f, map, .. } => {
                    let bound: Vec<Option<V>> = map
                        .iter()
                        .map(|entry| entry.map(|at| values[at].clone()))
                        .collect();
                    self.obj_call(*f, &bound, false)
                }
            };
        }
        if recv.is_na() {
            // methods on an na drawing do nothing in Pine; on other objects they fail
            if targets.iter().any(|t| {
                matches!(
                    t.kind,
                    Kind::Line
                        | Kind::Label
                        | Kind::Box
                        | Kind::Polyline
                        | Kind::Linefill
                        | Kind::Table
                )
            }) {
                return Ok(V::Na);
            }
            return Err(format!("{name}() was called on an na object"));
        }
        Err(format!(
            "{name}() does not apply to a {}",
            match kind {
                Kind::Struct(_) => "user-defined type object",
                Kind::Other => recv.type_name(),
                other => other.namespace(),
            }
        ))
    }

    fn field_index(&self, ty: u32, name: &str) -> R<usize> {
        if ty == POINT_TYPE {
            return ["time", "index", "price"]
                .iter()
                .position(|f| *f == name)
                .ok_or_else(|| format!("chart.point has no field '{name}'"));
        }
        let def = &self.prog.types[ty as usize];
        def.fields
            .iter()
            .position(|(f, _)| f == name)
            .ok_or_else(|| format!("type {} has no field '{name}'", def.name))
    }

    fn field_get(&self, obj: &V, name: &str) -> R<V> {
        match obj {
            V::Ref(id) => match self.heap.get(*id) {
                Some(Obj::Struct { ty, fields }) => {
                    Ok(fields[self.field_index(*ty, name)?].clone())
                }
                _ => Err(format!("'.{name}': not an object with fields")),
            },
            V::Na => Ok(V::Na),
            other => Err(format!("'.{name}': a {} has no fields", other.type_name())),
        }
    }

    fn field_set(&mut self, obj: &V, name: &str, value: V) -> R<()> {
        let V::Ref(id) = obj else {
            return Err(format!("cannot set '.{name}' of an na object"));
        };
        let ty = match self.heap.get(*id) {
            Some(Obj::Struct { ty, .. }) => *ty,
            _ => return Err(format!("'.{name}': not an object with fields")),
        };
        let index = self.field_index(ty, name)?;
        if let Some(Obj::Struct { fields, .. }) = self.heap.get_mut(*id) {
            fields[index] = value;
        }
        Ok(())
    }

    fn builtin(&self, builtin: BuiltinVar) -> V {
        let time = || Utc.timestamp_millis_opt(self.info.time).single();
        let part = |f: fn(&chrono::DateTime<Utc>) -> i64| time().map_or(V::Na, |t| V::Int(f(&t)));
        match builtin {
            BuiltinVar::IsFirst => V::Bool(self.bar_index == 0),
            BuiltinVar::IsLast => {
                V::Bool(self.preview || self.info.last_index == Some(self.bar_index))
            }
            BuiltinVar::IsRealtime => V::Bool(self.preview),
            BuiltinVar::IsLastConfirmedHistory => {
                V::Bool(!self.preview && self.info.last_index == Some(self.bar_index + 1))
            }
            BuiltinVar::LastBarIndex => self.info.last_index.map_or(V::Na, V::Int),
            BuiltinVar::LastBarTime => self.info.last_time.map_or(V::Na, V::Int),
            BuiltinVar::TimeNow => V::Int(crate::now_ms()),
            BuiltinVar::TimeClose => {
                if self.info.interval_ms > 0 {
                    V::Int(self.info.time + self.info.interval_ms as i64)
                } else {
                    V::Na
                }
            }
            BuiltinVar::TfPeriod => V::str(&tf_string(self.info.interval_ms)),
            BuiltinVar::TfMultiplier => {
                let text = tf_string(self.info.interval_ms);
                let digits: String = text.chars().take_while(char::is_ascii_digit).collect();
                V::Int(digits.parse().unwrap_or(1))
            }
            BuiltinVar::TfIsIntraday => V::Bool(self.info.interval_ms < 86_400_000),
            BuiltinVar::TfIsDaily => V::Bool(
                self.info.interval_ms >= 86_400_000 && self.info.interval_ms < 7 * 86_400_000,
            ),
            BuiltinVar::TfIsWeekly => V::Bool(
                self.info.interval_ms >= 7 * 86_400_000 && self.info.interval_ms < 28 * 86_400_000,
            ),
            BuiltinVar::TfIsMonthly => V::Bool(self.info.interval_ms >= 28 * 86_400_000),
            BuiltinVar::TfIsMinutes => V::Bool(
                self.info.interval_ms.is_multiple_of(60_000) && self.info.interval_ms < 86_400_000,
            ),
            BuiltinVar::TfIsSeconds => V::Bool(
                self.info.interval_ms < 60_000 || !self.info.interval_ms.is_multiple_of(60_000),
            ),
            BuiltinVar::TfIsDwm => V::Bool(self.info.interval_ms >= 86_400_000),
            BuiltinVar::SymTicker | BuiltinVar::SymRoot | BuiltinVar::SymDescription => {
                V::Str(self.info.ticker.clone())
            }
            BuiltinVar::SymTickerId => {
                V::str(&format!("{}:{}", self.info.exchange, self.info.ticker))
            }
            BuiltinVar::SymPrefix => V::Str(self.info.exchange.clone()),
            BuiltinVar::SymCurrency => {
                let ticker = self.info.ticker.to_ascii_uppercase();
                V::str(
                    ["USDT", "USDC", "USD", "EUR", "BTC"]
                        .iter()
                        .find(|c| ticker.ends_with(*c))
                        .copied()
                        .unwrap_or("USD"),
                )
            }
            BuiltinVar::SymType => V::str("crypto"),
            BuiltinVar::SymPointValue => V::Float(1.0),
            BuiltinVar::ChartLeftTime => match self.info.visible {
                Some((left, _)) => V::Int(left),
                None => self
                    .info
                    .last_time
                    .map_or(V::Na, |t| V::Int(t - 150 * self.info.interval_ms as i64)),
            },
            BuiltinVar::ChartRightTime => match self.info.visible {
                Some((_, right)) => V::Int(right),
                None => self.info.last_time.map_or(V::Na, V::Int),
            },
            BuiltinVar::IsConfirmed | BuiltinVar::IsNew | BuiltinVar::IsHistory => {
                V::Bool(!self.preview)
            }
            BuiltinVar::MinTick => self.info.min_tick.map_or(V::Na, V::float),
            BuiltinVar::Year => part(|t| i64::from(t.year())),
            BuiltinVar::Month => part(|t| i64::from(t.month())),
            BuiltinVar::DayOfMonth => part(|t| i64::from(t.day())),
            BuiltinVar::DayOfWeek => part(|t| i64::from(t.weekday().num_days_from_sunday()) + 1),
            BuiltinVar::Hour => part(|t| i64::from(t.hour())),
            BuiltinVar::Minute => part(|t| i64::from(t.minute())),
            BuiltinVar::Second => part(|t| i64::from(t.second())),
            BuiltinVar::WeekOfYear => part(|t| i64::from(t.iso_week().week())),
        }
    }

    fn native(&mut self, ctx: &mut Ctx, f: Native, site: u32, args: &[Option<Ex>]) -> R<V> {
        use Native::*;
        if f == Ignore {
            return Ok(V::Na);
        }
        let mut values = Vec::with_capacity(args.len());
        for arg in args {
            values.push(match arg {
                Some(arg) => Some(self.eval(ctx, arg)?),
                None => None,
            });
        }
        let arg = |index: usize| -> V { values.get(index).cloned().flatten().unwrap_or(V::Na) };
        let given = |index: usize| values.get(index).is_some_and(Option::is_some);
        let num = |index: usize| arg(index).f();
        let length = |index: usize| -> R<Option<usize>> {
            let value = num(index);
            if !value.is_finite() {
                return Ok(None);
            }
            let len = value as i64;
            if len <= 0 {
                return Err(format!("length must be greater than 0 (got {len})"));
            }
            if len > 5000 {
                return Err(format!("length {len} is larger than the 5000-bar limit"));
            }
            Ok(Some(len as usize))
        };
        let version = self.prog.version;
        if !f.stateful() {
            return stateless(f, &values, self.info.min_tick, version);
        }
        let state = &mut ctx.ta[site as usize];
        // Window access without cloning for the common path.
        macro_rules! win {
            ($value:expr, $cap:expr) => {{
                if !matches!(state, Ta::Win(_)) {
                    *state = Ta::Win(Win::default());
                }
                let Ta::Win(win) = state else { unreachable!() };
                win.push($value, $cap);
                &*win
            }};
        }
        Ok(match f {
            Sma | Sum | Wma | Swma | Alma | Stdev | Variance | Dev | Highest | Lowest
            | HighestBars | LowestBars | Median | Linreg => {
                let len = if f == Swma { Some(4) } else { length(1)? };
                let Some(len) = len else { return Ok(V::Na) };
                let src = num(0);
                let win = win!(src, len);
                match f {
                    Sma => V::float(win.mean()),
                    Sum => {
                        if win.clean() {
                            V::float(win.sum)
                        } else {
                            V::Na
                        }
                    }
                    Wma => {
                        if !win.clean() {
                            return Ok(V::Na);
                        }
                        let (mut norm, mut sum) = (0.0, 0.0);
                        for i in 0..len {
                            let weight = ((len - i) * len) as f64;
                            norm += weight;
                            sum += win.at(i) * weight;
                        }
                        V::float(sum / norm)
                    }
                    Swma => {
                        if !win.clean() {
                            return Ok(V::Na);
                        }
                        V::float(
                            win.at(3) / 6.0
                                + win.at(2) * 2.0 / 6.0
                                + win.at(1) * 2.0 / 6.0
                                + win.at(0) / 6.0,
                        )
                    }
                    Alma => {
                        if !win.clean() {
                            return Ok(V::Na);
                        }
                        let offset = if given(2) { num(2) } else { 0.85 };
                        let sigma = if given(3) { num(3) } else { 6.0 };
                        let floor = arg(4).truthy();
                        let m = if floor {
                            (offset * (len as f64 - 1.0)).floor()
                        } else {
                            offset * (len as f64 - 1.0)
                        };
                        let s = len as f64 / sigma;
                        let (mut norm, mut sum) = (0.0, 0.0);
                        for i in 0..len {
                            let weight = (-(i as f64 - m).powi(2) / (2.0 * s * s)).exp();
                            norm += weight;
                            sum += win.at(len - i - 1) * weight;
                        }
                        V::float(sum / norm)
                    }
                    Stdev | Variance => {
                        if !win.clean() {
                            return Ok(V::Na);
                        }
                        let biased = !given(2) || arg(2).truthy();
                        let mean = win.mean();
                        let mut squares = 0.0;
                        for i in 0..len {
                            let mut deviation = win.at(i) - mean;
                            if deviation.abs() <= 1e-10 {
                                deviation = 0.0;
                            }
                            squares += deviation * deviation;
                        }
                        let divisor = if biased { len as f64 } else { len as f64 - 1.0 };
                        let variance = squares / divisor;
                        V::float(if f == Stdev {
                            variance.sqrt()
                        } else {
                            variance
                        })
                    }
                    Dev => {
                        if !win.clean() {
                            return Ok(V::Na);
                        }
                        let mean = win.mean();
                        let total: f64 = (0..len).map(|i| (win.at(i) - mean).abs()).sum();
                        V::float(total / len as f64)
                    }
                    Highest | Lowest | HighestBars | LowestBars => {
                        if !win.full() {
                            return Ok(V::Na);
                        }
                        let high = matches!(f, Highest | HighestBars);
                        let mut best: Option<(usize, f64)> = None;
                        for i in 0..len {
                            let value = win.at(i);
                            if !value.is_finite() {
                                continue;
                            }
                            let better = match best {
                                None => true,
                                Some((_, b)) => {
                                    if high {
                                        value > b
                                    } else {
                                        value < b
                                    }
                                }
                            };
                            if better {
                                best = Some((i, value));
                            }
                        }
                        match (best, f) {
                            (None, _) => V::Na,
                            (Some((_, value)), Highest | Lowest) => V::Float(value),
                            (Some((offset, _)), _) => V::Int(-(offset as i64)),
                        }
                    }
                    Median => {
                        if !win.clean() {
                            return Ok(V::Na);
                        }
                        let mut sorted: Vec<f64> = win.buf.iter().copied().collect();
                        sorted.sort_by(f64::total_cmp);
                        let mid = sorted.len() / 2;
                        V::float(if sorted.len().is_multiple_of(2) {
                            (sorted[mid - 1] + sorted[mid]) / 2.0
                        } else {
                            sorted[mid]
                        })
                    }
                    Linreg => {
                        if !win.clean() {
                            return Ok(V::Na);
                        }
                        let offset = num(2);
                        let offset = if offset.is_finite() { offset } else { 0.0 };
                        let n = len as f64;
                        let (mut sx, mut sy, mut sxy, mut sxx) = (0.0, 0.0, 0.0, 0.0);
                        for i in 0..len {
                            let x = i as f64;
                            let y = win.at(len - 1 - i);
                            sx += x;
                            sy += y;
                            sxy += x * y;
                            sxx += x * x;
                        }
                        let denominator = n * sxx - sx * sx;
                        let slope = if denominator == 0.0 {
                            0.0
                        } else {
                            (n * sxy - sx * sy) / denominator
                        };
                        let intercept = (sy - slope * sx) / n;
                        V::float(intercept + slope * (n - 1.0 - offset))
                    }
                    _ => unreachable!(),
                }
            }
            Ema | Rma => {
                let Some(len) = length(1)? else {
                    return Ok(V::Na);
                };
                let src = num(0);
                if !matches!(state, Ta::Ema { .. }) {
                    *state = Ta::Ema {
                        value: f64::NAN,
                        win: Win::default(),
                    };
                }
                let Ta::Ema { value, win } = state else {
                    unreachable!()
                };
                win.push(src, len);
                let alpha = if f == Ema {
                    2.0 / (len as f64 + 1.0)
                } else {
                    1.0 / len as f64
                };
                *value = if value.is_finite() {
                    alpha * src + (1.0 - alpha) * *value
                } else {
                    win.mean()
                };
                if !value.is_finite() {
                    *value = f64::NAN;
                }
                V::float(*value)
            }
            Vwma | Correlation => {
                let Some(len) = length(if f == Correlation { 2 } else { 1 })? else {
                    return Ok(V::Na);
                };
                let (a, b) = if f == Vwma {
                    let volume = self_volume(self.bars);
                    (num(0) * volume, volume)
                } else {
                    (num(0), num(1))
                };
                if !matches!(state, Ta::Win2(..)) {
                    *state = Ta::Win2(Win::default(), Win::default());
                }
                let Ta::Win2(wa, wb) = state else {
                    unreachable!()
                };
                wa.push(a, len);
                wb.push(b, len);
                if !wa.clean() || !wb.clean() {
                    return Ok(V::Na);
                }
                if f == Vwma {
                    V::float(wa.sum / wb.sum)
                } else {
                    let (ma, mb) = (wa.mean(), wb.mean());
                    let (mut cov, mut va, mut vb) = (0.0, 0.0, 0.0);
                    for i in 0..len {
                        let (da, db) = (wa.at(i) - ma, wb.at(i) - mb);
                        cov += da * db;
                        va += da * da;
                        vb += db * db;
                    }
                    V::float(cov / (va * vb).sqrt())
                }
            }
            Cum => {
                if !matches!(state, Ta::Cum(_)) {
                    *state = Ta::Cum(0.0);
                }
                let Ta::Cum(total) = state else {
                    unreachable!()
                };
                let value = num(0);
                if value.is_finite() {
                    *total += value;
                }
                V::float(*total)
            }
            Change | Roc | Rising | Falling | PercentRank => {
                let len = if given(1) { length(1)? } else { Some(1) };
                let Some(len) = len else { return Ok(V::Na) };
                let source = arg(0);
                let is_bool = matches!(source, V::Bool(_));
                let win = win!(source.f(), len + 1);
                if !win.full() {
                    return Ok(V::Na);
                }
                let (now, then) = (win.at(0), win.at(len));
                match f {
                    Change if is_bool => V::Bool(now != then),
                    Change => match (&source, now.is_finite() && then.is_finite()) {
                        (V::Int(_), true) => V::Int((now - then) as i64),
                        _ => V::float(now - then),
                    },
                    Roc => V::float(100.0 * (now - then) / then),
                    Rising | Falling => {
                        if !win.clean() {
                            return Ok(V::Bool(false));
                        }
                        V::Bool((1..=len).all(|i| {
                            if f == Rising {
                                now > win.at(i)
                            } else {
                                now < win.at(i)
                            }
                        }))
                    }
                    PercentRank => {
                        if !win.clean() {
                            return Ok(V::Na);
                        }
                        let count = (1..=len).filter(|i| win.at(*i) <= now).count();
                        V::float(count as f64 / len as f64 * 100.0)
                    }
                    _ => unreachable!(),
                }
            }
            Crossover | Crossunder | Cross => {
                let (a, b) = (num(0), num(1));
                if !matches!(state, Ta::Prev { .. }) {
                    *state = Ta::Prev {
                        a: f64::NAN,
                        b: f64::NAN,
                        init: false,
                    };
                }
                let Ta::Prev { a: pa, b: pb, init } = state else {
                    unreachable!()
                };
                let over = *init && a > b && *pa <= *pb;
                let under = *init && a < b && *pa >= *pb;
                *pa = a;
                *pb = b;
                *init = true;
                V::Bool(match f {
                    Crossover => over,
                    Crossunder => under,
                    _ => over || under,
                })
            }
            ValueWhen => {
                if !matches!(state, Ta::Values(_)) {
                    *state = Ta::Values(VecDeque::new());
                }
                let Ta::Values(values) = state else {
                    unreachable!()
                };
                if arg(0).truthy() {
                    values.push_front(arg(1));
                    values.truncate(5000);
                }
                let occurrence = num(2);
                let occurrence = if occurrence.is_finite() {
                    occurrence.max(0.0) as usize
                } else {
                    0
                };
                values.get(occurrence).cloned().unwrap_or(V::Na)
            }
            BarsSince => {
                if !matches!(state, Ta::Since(_)) {
                    *state = Ta::Since(None);
                }
                let Ta::Since(last) = state else {
                    unreachable!()
                };
                if arg(0).truthy() {
                    *last = Some(self.bar_index);
                }
                last.map_or(V::Na, |last| V::Int(self.bar_index - last))
            }
            PivotHigh | PivotLow => {
                let (Some(left), Some(right)) = (length(1)?, length(2)?) else {
                    return Ok(V::Na);
                };
                let win = win!(num(0), left + right + 1);
                if !win.clean() {
                    return Ok(V::Na);
                }
                let center = win.at(right);
                let high = f == PivotHigh;
                let left_ok = (1..=left).all(|i| {
                    let value = win.at(right + i);
                    if high { center > value } else { center < value }
                });
                let right_ok = (1..=right).all(|i| {
                    let value = win.at(right - i);
                    if high {
                        center >= value
                    } else {
                        center <= value
                    }
                });
                if left_ok && right_ok {
                    V::Float(center)
                } else {
                    V::Na
                }
            }
            Tr => {
                let handle_na = arg(0).truthy();
                let (high, low) = (self.bars.get(1, 0), self.bars.get(2, 0));
                let previous_close = self.bars.get(3, 1);
                if !previous_close.is_finite() {
                    if handle_na {
                        V::float(high - low)
                    } else {
                        V::Na
                    }
                } else {
                    V::float(
                        (high - low)
                            .max((high - previous_close).abs())
                            .max((low - previous_close).abs()),
                    )
                }
            }
            Fixnan => {
                if !matches!(state, Ta::Fix(_)) {
                    *state = Ta::Fix(V::Na);
                }
                let Ta::Fix(last) = state else { unreachable!() };
                let value = arg(0);
                if !value.is_na() {
                    *last = value;
                }
                last.clone()
            }
            Vwap => {
                let day = self.info.time.div_euclid(86_400_000);
                if !matches!(state, Ta::Vwap { .. }) {
                    *state = Ta::Vwap {
                        day,
                        pv: 0.0,
                        v: 0.0,
                    };
                }
                let Ta::Vwap {
                    day: current,
                    pv,
                    v,
                } = state
                else {
                    unreachable!()
                };
                if *current != day {
                    *current = day;
                    *pv = 0.0;
                    *v = 0.0;
                }
                let (src, volume) = (num(0), self_volume(self.bars));
                if src.is_finite() && volume.is_finite() {
                    *pv += src * volume;
                    *v += volume;
                }
                if *v > 0.0 { V::float(*pv / *v) } else { V::Na }
            }
            _ => return Err(format!("{f:?} is not implemented")),
        })
    }
}

fn self_volume(bars: &Bars) -> f64 {
    bars.get(4, 0)
}

fn coerce_value(value: V, coerce: Coerce) -> V {
    match (coerce, value) {
        (Coerce::Float, V::Int(v)) => V::Float(v as f64),
        (Coerce::Int, V::Float(v)) if v.is_finite() => V::Int(v.trunc() as i64),
        (_, value) => value,
    }
}

/// Offset in ms of a Pine time zone: "UTC", "GMT", "Etc/UTC", "UTC+3", "GMT-05:30", "+0200".
pub fn zone_offset(text: &str) -> Option<i64> {
    let text = text.trim();
    let rest = ["Etc/UTC", "Etc/GMT", "UTC", "GMT", "Z"]
        .iter()
        .find_map(|p| text.strip_prefix(p))
        .unwrap_or(text);
    if rest.is_empty() {
        return Some(0);
    }
    let (sign, digits) = match rest.as_bytes()[0] {
        b'+' => (1, &rest[1..]),
        b'-' => (-1, &rest[1..]),
        _ => return None,
    };
    let (hours, minutes) = match digits.split_once(':') {
        Some((h, m)) => (h.parse::<i64>().ok()?, m.parse::<i64>().ok()?),
        None if digits.len() == 4 => (digits[..2].parse().ok()?, digits[2..].parse().ok()?),
        None => (digits.parse().ok()?, 0),
    };
    Some(sign * (hours * 3_600_000 + minutes * 60_000))
}

pub fn values_equal(a: &V, b: &V) -> bool {
    match (a, b) {
        (V::Ref(a), V::Ref(b)) => a == b,
        (V::Str(a), V::Str(b)) => a == b,
        (V::Bool(a), V::Bool(b)) => a == b,
        (V::Color(a), V::Color(b)) => a == b,
        (V::Int(a), V::Int(b)) => a == b,
        (a, b) if !a.is_na() && !b.is_na() => a.f() == b.f(),
        _ => false,
    }
}

pub fn binary(op: BinOp, left: &V, right: &V, int_division: bool, version: u8) -> V {
    use BinOp::*;
    match op {
        And => return V::Bool(left.truthy() && right.truthy()),
        Or => return V::Bool(left.truthy() || right.truthy()),
        _ => {}
    }
    if matches!(op, Eq | Ne | Lt | Le | Gt | Ge) {
        if left.is_na() || right.is_na() {
            return if version >= 6 { V::Bool(false) } else { V::Na };
        }
        let ordering = match (left, right) {
            (V::Str(a), V::Str(b)) => Some(a.cmp(b)),
            (V::Bool(a), V::Bool(b)) => Some(a.cmp(b)),
            (V::Color(a), V::Color(b)) => Some(a.cmp(b)),
            (V::Int(a), V::Int(b)) => Some(a.cmp(b)),
            (V::Ref(a), V::Ref(b)) => Some(a.cmp(b)),
            (a, b) => a.f().partial_cmp(&b.f()),
        };
        let Some(ordering) = ordering else {
            return V::Na;
        };
        use std::cmp::Ordering::*;
        return V::Bool(match op {
            Eq => ordering == Equal,
            Ne => ordering != Equal,
            Lt => ordering == Less,
            Le => ordering != Greater,
            Gt => ordering == Greater,
            Ge => ordering != Less,
            _ => unreachable!(),
        });
    }
    if op == Add
        && let (V::Str(a), V::Str(b)) = (left, right)
    {
        return V::str(&format!("{a}{b}"));
    }
    if left.is_na() || right.is_na() {
        return V::Na;
    }
    if let (V::Int(a), V::Int(b)) = (left, right) {
        return match op {
            Add => a.checked_add(*b).map_or(V::Na, V::Int),
            Sub => a.checked_sub(*b).map_or(V::Na, V::Int),
            Mul => a.checked_mul(*b).map_or(V::Na, V::Int),
            Div if int_division => {
                if *b == 0 {
                    V::Na
                } else {
                    V::Int(a / b)
                }
            }
            Div => {
                if *b == 0 {
                    V::Na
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
            _ => unreachable!(),
        };
    }
    let (a, b) = (left.f(), right.f());
    match op {
        Add => V::float(a + b),
        Sub => V::float(a - b),
        Mul => V::float(a * b),
        Div => {
            if b == 0.0 {
                V::Na
            } else {
                V::float(a / b)
            }
        }
        Mod => {
            if b == 0.0 {
                V::Na
            } else {
                V::float(a % b)
            }
        }
        _ => unreachable!(),
    }
}

fn stateless(f: Native, values: &[Option<V>], min_tick: Option<f64>, version: u8) -> R<V> {
    use Native::*;
    let arg = |index: usize| -> V { values.get(index).cloned().flatten().unwrap_or(V::Na) };
    let given = |index: usize| values.get(index).is_some_and(Option::is_some);
    let num = |index: usize| arg(index).f();
    let unary = |op: fn(f64) -> f64| V::float(op(num(0)));
    let _ = version;
    Ok(match f {
        Na => V::Bool(arg(0).is_na()),
        Nz => {
            let value = arg(0);
            if value.is_na() {
                if given(1) {
                    arg(1)
                } else {
                    match value {
                        V::Int(_) => V::Int(0),
                        _ => V::Float(0.0),
                    }
                }
            } else {
                value
            }
        }
        ToInt => {
            let value = num(0);
            if value.is_finite() {
                V::Int(value.trunc() as i64)
            } else {
                V::Na
            }
        }
        ToFloat => V::float(num(0)),
        Abs => match arg(0) {
            V::Int(v) => V::Int(v.abs()),
            other => V::float(other.f().abs()),
        },
        Ceil | Floor => {
            let value = num(0);
            if !value.is_finite() {
                V::Na
            } else {
                V::Int(if f == Ceil {
                    value.ceil()
                } else {
                    value.floor()
                } as i64)
            }
        }
        Round => {
            let value = num(0);
            if !value.is_finite() {
                return Ok(V::Na);
            }
            if given(1) {
                let scale = 10f64.powi(num(1) as i32);
                V::float((value * scale + 0.5).floor() / scale)
            } else {
                V::Int((value + 0.5).floor() as i64)
            }
        }
        Sqrt => {
            let value = num(0);
            if value < 0.0 {
                V::Na
            } else {
                V::float(value.sqrt())
            }
        }
        Pow => V::float(num(0).powf(num(1))),
        Log => {
            let value = num(0);
            if value <= 0.0 {
                V::Na
            } else {
                V::float(value.ln())
            }
        }
        Log10 => {
            let value = num(0);
            if value <= 0.0 {
                V::Na
            } else {
                V::float(value.log10())
            }
        }
        Exp => unary(f64::exp),
        Sign => {
            let value = num(0);
            if !value.is_finite() {
                V::Na
            } else {
                V::Float(if value > 0.0 {
                    1.0
                } else if value < 0.0 {
                    -1.0
                } else {
                    0.0
                })
            }
        }
        Max | Min | Avg => {
            let all: Vec<V> = values.iter().map(|v| v.clone().unwrap_or(V::Na)).collect();
            if all.is_empty() || all.iter().any(V::is_na) {
                return Ok(V::Na);
            }
            if f == Avg {
                return Ok(V::float(
                    all.iter().map(V::f).sum::<f64>() / all.len() as f64,
                ));
            }
            if all.iter().all(|v| matches!(v, V::Int(_))) {
                let ints = all.iter().map(|v| if let V::Int(i) = v { *i } else { 0 });
                return Ok(V::Int(if f == Max {
                    ints.max().unwrap_or(0)
                } else {
                    ints.min().unwrap_or(0)
                }));
            }
            let floats = all.iter().map(V::f);
            V::float(if f == Max {
                floats.fold(f64::NEG_INFINITY, f64::max)
            } else {
                floats.fold(f64::INFINITY, f64::min)
            })
        }
        Sin => unary(f64::sin),
        Cos => unary(f64::cos),
        Tan => unary(f64::tan),
        Asin => unary(f64::asin),
        Acos => unary(f64::acos),
        Atan => unary(f64::atan),
        ToDegrees => unary(f64::to_degrees),
        ToRadians => unary(f64::to_radians),
        RoundToMintick => match min_tick.filter(|t| *t > 0.0) {
            Some(tick) => V::float(((num(0) / tick) + 0.5).floor() * tick),
            None => V::float(num(0)),
        },
        ColorNew => match arg(0) {
            V::Color(color) => {
                let transp = if given(1) { num(1) } else { 0.0 };
                if !transp.is_finite() {
                    V::Na
                } else {
                    V::Color(with_transparency(color, transp))
                }
            }
            _ => V::Na,
        },
        ColorRgb => {
            let channel = |index: usize| -> Option<u32> {
                let value = num(index);
                value
                    .is_finite()
                    .then(|| value.clamp(0.0, 255.0).round() as u32)
            };
            match (channel(0), channel(1), channel(2)) {
                (Some(r), Some(g), Some(b)) => {
                    let transp = if given(3) { num(3) } else { 0.0 };
                    V::Color(with_transparency(
                        (r << 16) | (g << 8) | b,
                        if transp.is_finite() { transp } else { 0.0 },
                    ))
                }
                _ => V::Na,
            }
        }
        ColorR | ColorG | ColorB | ColorT => match arg(0) {
            V::Color(color) => match f {
                ColorR => V::Float(f64::from((color >> 16) & 0xff)),
                ColorG => V::Float(f64::from((color >> 8) & 0xff)),
                ColorB => V::Float(f64::from(color & 0xff)),
                _ => V::Float(transparency_of(color)),
            },
            _ => V::Na,
        },
        ColorFromGradient => {
            let (value, bottom, top) = (num(0), num(1), num(2));
            let (Some(low), Some(high)) = (arg(3).color(), arg(4).color()) else {
                return Ok(V::Na);
            };
            if !value.is_finite() || !bottom.is_finite() || !top.is_finite() {
                return Ok(V::Na);
            }
            let ratio = if top == bottom {
                0.0
            } else {
                ((value - bottom) / (top - bottom)).clamp(0.0, 1.0)
            };
            let mix = |shift: u32| -> u32 {
                let a = f64::from((low >> shift) & 0xff);
                let b = f64::from((high >> shift) & 0xff);
                ((a + (b - a) * ratio).round() as u32) << shift
            };
            V::Color(mix(24) | mix(16) | mix(8) | mix(0))
        }
        StrToString => V::str(&to_string(&arg(0), arg(1).as_str())),
        StrToNumber => arg(0)
            .as_str()
            .and_then(|s| s.trim().parse::<f64>().ok())
            .map_or(V::Na, V::float),
        StrLength => arg(0)
            .as_str()
            .map_or(V::Na, |s| V::Int(s.chars().count() as i64)),
        StrContains => match (arg(0).as_str(), arg(1).as_str()) {
            (Some(a), Some(b)) => V::Bool(a.contains(b)),
            _ => V::Na,
        },
        StrStartsWith => match (arg(0).as_str(), arg(1).as_str()) {
            (Some(a), Some(b)) => V::Bool(a.starts_with(b)),
            _ => V::Na,
        },
        StrEndsWith => match (arg(0).as_str(), arg(1).as_str()) {
            (Some(a), Some(b)) => V::Bool(a.ends_with(b)),
            _ => V::Na,
        },
        StrUpper => arg(0).as_str().map_or(V::Na, |s| V::str(&s.to_uppercase())),
        StrLower => arg(0).as_str().map_or(V::Na, |s| V::str(&s.to_lowercase())),
        StrReplaceAll => match (arg(0).as_str(), arg(1).as_str(), arg(2).as_str()) {
            (Some(a), Some(b), Some(c)) => V::str(&a.replace(b, c)),
            _ => V::Na,
        },
        StrSubstring => match arg(0).as_str() {
            Some(text) => {
                let chars: Vec<char> = text.chars().collect();
                let begin = (num(1).max(0.0) as usize).min(chars.len());
                let end = if given(2) {
                    (num(2).max(0.0) as usize).min(chars.len())
                } else {
                    chars.len()
                };
                V::str(&chars[begin..end.max(begin)].iter().collect::<String>())
            }
            None => V::Na,
        },
        StrFormat => {
            let Some(pattern) = arg(0).as_str().map(str::to_owned) else {
                return Ok(V::Na);
            };
            let mut text = pattern;
            for index in 1..values.len() {
                text = text.replace(&format!("{{{}}}", index - 1), &to_string(&arg(index), None));
            }
            V::str(&text)
        }
        TimeYear | TimeMonth | TimeDayOfMonth | TimeDayOfWeek | TimeHour | TimeMinute
        | TimeSecond | TimeWeekOfYear => {
            let millis = num(0);
            if !millis.is_finite() {
                return Ok(V::Na);
            }
            let offset = match arg(1).as_str() {
                Some(zone) => zone_offset(zone)
                    .ok_or_else(|| format!("time zone '{zone}' is not supported yet"))?,
                None => 0,
            };
            let Some(t) = Utc.timestamp_millis_opt(millis as i64 + offset).single() else {
                return Ok(V::Na);
            };
            V::Int(match f {
                TimeYear => i64::from(t.year()),
                TimeMonth => i64::from(t.month()),
                TimeDayOfMonth => i64::from(t.day()),
                TimeDayOfWeek => i64::from(t.weekday().num_days_from_sunday()) + 1,
                TimeHour => i64::from(t.hour()),
                TimeMinute => i64::from(t.minute()),
                TimeSecond => i64::from(t.second()),
                _ => i64::from(t.iso_week().week()),
            })
        }
        RuntimeError => {
            return Err(format!(
                "runtime.error: {}",
                arg(0).as_str().unwrap_or("error")
            ));
        }
        Ignore => V::Na,
        _ => return Err(format!("{f:?} is not implemented")),
    })
}

fn to_string(value: &V, format: Option<&str>) -> String {
    match value {
        V::Na => "NaN".to_owned(),
        V::Int(v) => match format {
            Some(pattern) if pattern.contains('.') => format_with(*v as f64, pattern),
            _ => v.to_string(),
        },
        V::Float(v) => match format {
            Some(pattern) if pattern.contains('#') || pattern.contains('0') => {
                format_with(*v, pattern)
            }
            Some("format.percent") => format!("{}%", format_number(*v)),
            _ => format_number(*v),
        },
        V::Bool(v) => v.to_string(),
        V::Str(text) => text.to_string(),
        V::Color(color) => format!("#{:06X}", color & 0xffffff),
        V::Tuple(items) => format!(
            "[{}]",
            items
                .iter()
                .map(|v| to_string(v, None))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        V::PlotRef(_) => "plot".to_owned(),
        V::Ref(_) => "object".to_owned(),
    }
}

/// `#.##` / `0.00` style patterns: the decimals after '.' set the precision.
fn format_with(value: f64, pattern: &str) -> String {
    let decimals = pattern.split('.').nth(1).map_or(0, |tail| {
        tail.chars().filter(|c| *c == '#' || *c == '0').count()
    });
    let fixed = pattern
        .split('.')
        .nth(1)
        .is_some_and(|tail| tail.contains('0'));
    let text = format!("{value:.decimals$}");
    if fixed || !text.contains('.') {
        text
    } else {
        text.trim_end_matches('0').trim_end_matches('.').to_owned()
    }
}
