//! Fidelity tests: Pine builtins against TradingView's documented formulas
//! (written out independently here), hand-computed values, and whole scripts.

use crate::{
    ChartFrame, FrameOutput, IndicatorConfig, IndicatorFrame, InputValue, InstrumentContext,
    TimeOrTick, Value,
};
use std::path::Path;

#[derive(Clone, Copy)]
struct Bar {
    open: f64,
    high: f64,
    low: f64,
    close: f64,
    volume: f64,
}

#[test]
fn wick_flow_history_is_optional_and_shifted() {
    let src = "//@version=5\nindicator(\"Flow\")\nplot(fp_lower_delta[1])\nplot(fp_ready)\nplot(fp_lower_delta)\n";
    let c = compile(src);
    assert!(c.requirements.trades);
    let mut instance = c.instantiate(IndicatorConfig::default()).unwrap();
    let mut out = Vec::new();
    for (i, b) in bars(3).into_iter().enumerate() {
        let mut f = frame(i, b);
        if i == 0 {
            let mut t = crate::TradeAggregate::default();
            for v in [-0.5, 0.25] {
                t.wick[0] = Some(v);
                f.chart.trade = Some(t);
                let preview = instance.preview_open(f.clone()).unwrap();
                assert_eq!(series(&[preview], "p2"), vec![Some(v)]);
            }
            t.wick[0] = Some(-0.75);
            t.wick[7] = Some(1.0);
            f.chart.trade = Some(t);
        }
        out.push(instance.evaluate_closed(f).unwrap());
    }
    assert_eq!(series(&out, "p0"), vec![None, Some(-0.75), None]);
    assert_eq!(series(&out, "p1"), vec![Some(1.0), None, None]);
}

/// Deterministic pseudo-random walk.
fn bars(count: usize) -> Vec<Bar> {
    let mut seed: u64 = 0x2545_f491_4f6c_dd1d;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % 10_000) as f64 / 10_000.0
    };
    let mut close = 2000.0;
    (0..count)
        .map(|_| {
            let open = close;
            close = (open + (next() - 0.5) * 20.0).max(1.0);
            let high = open.max(close) + next() * 6.0;
            let low = open.min(close) - next() * 6.0;
            Bar {
                open,
                high,
                low,
                close,
                volume: 100.0 + next() * 900.0,
            }
        })
        .collect()
}

fn closes(values: &[f64]) -> Vec<Bar> {
    values
        .iter()
        .map(|&c| Bar {
            open: c,
            high: c,
            low: c,
            close: c,
            volume: 1.0,
        })
        .collect()
}

fn frame(index: usize, bar: Bar) -> IndicatorFrame {
    IndicatorFrame {
        gold_flow: None,
        gold_levels: None,
        gold_setup: [0.; 6],
        venue: [0.; 2],
        index,
        time: 1_700_000_000_000 + index as i64 * 60_000,
        basis: TimeOrTick::Time,
        instrument: InstrumentContext {
            min_tick: Some(0.01),
            key: 0,
            asset: 0,
        },
        chart: ChartFrame {
            open: Some(bar.open),
            high: Some(bar.high),
            low: Some(bar.low),
            close: Some(bar.close),
            volume: Some(bar.volume),
            directional_volume_available: false,
            buy_qty: 0.0,
            sell_qty: 0.0,
            trade: None,
        },
        open_interest: None,
        series_inputs: Vec::new().into(),
        context: None,
    }
}

fn compile(source: &str) -> crate::CompiledIndicator {
    match crate::compile(source, Path::new("pine/test.ind")) {
        Ok(compiled) => compiled,
        Err(errors) => panic!("compile failed: {errors:#?}"),
    }
}

fn run_with(source: &str, data: &[Bar], config: IndicatorConfig) -> Vec<FrameOutput> {
    let compiled = compile(source);
    let mut instance = compiled.instantiate(config).expect("instantiate");
    data.iter()
        .enumerate()
        .map(|(index, bar)| {
            instance
                .evaluate_closed(frame(index, *bar))
                .expect("evaluate")
        })
        .collect()
}

fn run(source: &str, data: &[Bar]) -> Vec<FrameOutput> {
    run_with(source, data, IndicatorConfig::default())
}

fn series(outputs: &[FrameOutput], id: &str) -> Vec<Option<f64>> {
    outputs
        .iter()
        .map(|output| {
            output
                .plots
                .iter()
                .find(|plot| plot.id == id)
                .and_then(|plot| match plot.value {
                    Value::Float(v) => Some(v),
                    Value::Int(v) => Some(v as f64),
                    _ => None,
                })
        })
        .collect()
}

fn script(body: &str) -> String {
    format!("//@version=5\nindicator(\"T\")\n{body}\n")
}

fn assert_close(actual: &[Option<f64>], expected: &[Option<f64>], label: &str) {
    assert_eq!(actual.len(), expected.len(), "{label}: length");
    for (index, (a, e)) in actual.iter().zip(expected).enumerate() {
        match (a, e) {
            (None, None) => {}
            (Some(a), Some(e)) => {
                let tolerance = 1e-9 * e.abs().max(1.0);
                assert!(
                    (a - e).abs() <= tolerance,
                    "{label}[{index}]: got {a}, expected {e}"
                );
            }
            _ => panic!("{label}[{index}]: got {a:?}, expected {e:?}"),
        }
    }
}

// ----- reference formulas (TradingView documentation) -----

fn sma_ref(x: &[Option<f64>], n: usize) -> Vec<Option<f64>> {
    (0..x.len())
        .map(|i| {
            if i + 1 < n {
                return None;
            }
            let window = &x[i + 1 - n..=i];
            let mut sum = 0.0;
            for value in window {
                sum += (*value)?;
            }
            Some(sum / n as f64)
        })
        .collect()
}

fn smoothing_ref(x: &[Option<f64>], n: usize, alpha: f64) -> Vec<Option<f64>> {
    let sma = sma_ref(x, n);
    let mut out: Vec<Option<f64>> = Vec::with_capacity(x.len());
    for i in 0..x.len() {
        let previous = if i == 0 { None } else { out[i - 1] };
        out.push(match previous {
            None => sma[i],
            Some(p) => x[i].map(|v| alpha * v + (1.0 - alpha) * p),
        });
    }
    out
}

fn ema_ref(x: &[Option<f64>], n: usize) -> Vec<Option<f64>> {
    smoothing_ref(x, n, 2.0 / (n as f64 + 1.0))
}

fn rma_ref(x: &[Option<f64>], n: usize) -> Vec<Option<f64>> {
    smoothing_ref(x, n, 1.0 / n as f64)
}

fn wma_ref(x: &[Option<f64>], n: usize) -> Vec<Option<f64>> {
    (0..x.len())
        .map(|i| {
            if i + 1 < n {
                return None;
            }
            let (mut norm, mut sum) = (0.0, 0.0);
            for k in 0..n {
                let weight = ((n - k) * n) as f64;
                norm += weight;
                sum += x[i - k]? * weight;
            }
            Some(sum / norm)
        })
        .collect()
}

fn stdev_ref(x: &[Option<f64>], n: usize) -> Vec<Option<f64>> {
    let mean = sma_ref(x, n);
    (0..x.len())
        .map(|i| {
            let m = mean[i]?;
            let mut squares = 0.0;
            for k in 0..n {
                let d = x[i - k]? - m;
                let d = if d.abs() <= 1e-10 { 0.0 } else { d };
                squares += d * d;
            }
            Some((squares / n as f64).sqrt())
        })
        .collect()
}

fn change_ref(x: &[Option<f64>]) -> Vec<Option<f64>> {
    (0..x.len())
        .map(|i| {
            if i == 0 {
                None
            } else {
                Some(x[i]? - x[i - 1]?)
            }
        })
        .collect()
}

fn rsi_ref(x: &[Option<f64>], n: usize) -> Vec<Option<f64>> {
    let ch = change_ref(x);
    let up: Vec<_> = ch.iter().map(|c| c.map(|c| c.max(0.0))).collect();
    let down: Vec<_> = ch.iter().map(|c| c.map(|c| -c.min(0.0))).collect();
    let (up, down) = (rma_ref(&up, n), rma_ref(&down, n));
    up.iter()
        .zip(&down)
        .map(|(u, d)| {
            let (u, d) = ((*u)?, (*d)?);
            Some(if d == 0.0 {
                100.0
            } else if u == 0.0 {
                0.0
            } else {
                100.0 - 100.0 / (1.0 + u / d)
            })
        })
        .collect()
}

fn tr_ref(data: &[Bar]) -> Vec<Option<f64>> {
    (0..data.len())
        .map(|i| {
            let b = data[i];
            if i == 0 {
                return Some(b.high - b.low);
            }
            let pc = data[i - 1].close;
            Some(
                (b.high - b.low)
                    .max((b.high - pc).abs())
                    .max((b.low - pc).abs()),
            )
        })
        .collect()
}

fn highest_ref(x: &[f64], n: usize) -> Vec<Option<f64>> {
    (0..x.len())
        .map(|i| (i + 1 >= n).then(|| x[i + 1 - n..=i].iter().copied().fold(f64::MIN, f64::max)))
        .collect()
}

fn lowest_ref(x: &[f64], n: usize) -> Vec<Option<f64>> {
    (0..x.len())
        .map(|i| (i + 1 >= n).then(|| x[i + 1 - n..=i].iter().copied().fold(f64::MAX, f64::min)))
        .collect()
}

fn sub(a: &[Option<f64>], b: &[Option<f64>]) -> Vec<Option<f64>> {
    a.iter().zip(b).map(|(a, b)| Some((*a)? - (*b)?)).collect()
}

fn some(x: &[f64]) -> Vec<Option<f64>> {
    x.iter().map(|v| Some(*v)).collect()
}

fn close_series(data: &[Bar]) -> Vec<Option<f64>> {
    data.iter().map(|b| Some(b.close)).collect()
}

// ----- hand-computed values -----

#[test]
fn sma_and_ema_known_values() {
    let data = closes(&[1.0, 2.0, 3.0, 4.0, 5.0]);
    let out = run(
        &script("plot(ta.sma(close, 3))\nplot(ta.ema(close, 3))\nplot(ta.rma(close, 2))"),
        &data,
    );
    assert_close(
        &series(&out, "p0"),
        &[None, None, Some(2.0), Some(3.0), Some(4.0)],
        "sma",
    );
    // EMA seeds with the SMA, then alpha = 0.5
    assert_close(
        &series(&out, "p1"),
        &[None, None, Some(2.0), Some(3.0), Some(4.0)],
        "ema",
    );
    // RMA(2): seed sma(1,2) = 1.5, then 0.5*x + 0.5*prev
    assert_close(
        &series(&out, "p2"),
        &[None, Some(1.5), Some(2.25), Some(3.125), Some(4.0625)],
        "rma",
    );
}

#[test]
fn rsi_known_values() {
    let data = closes(&[1.0, 2.0, 3.0, 2.0, 3.0]);
    let out = run(&script("plot(ta.rsi(close, 2))"), &data);
    assert_close(
        &series(&out, "p0"),
        &[None, None, Some(100.0), Some(50.0), Some(75.0)],
        "rsi",
    );
}

#[test]
fn sma_is_na_while_the_window_holds_na() {
    let data = closes(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
    let out = run(
        &script("x = bar_index == 2 ? na : close\nplot(ta.sma(x, 2))"),
        &data,
    );
    assert_close(
        &series(&out, "p0"),
        &[None, Some(1.5), None, None, Some(4.5), Some(5.5)],
        "sma na",
    );
}

#[test]
fn stdev_is_biased() {
    let data = closes(&[2.0, 4.0, 4.0, 4.0, 5.0, 5.0, 7.0, 9.0]);
    let out = run(
        &script("plot(ta.stdev(close, 8))\nplot(ta.stdev(close, 8, false))"),
        &data,
    );
    assert_close(&series(&out, "p0")[7..], &[Some(2.0)], "biased stdev");
    assert_close(
        &series(&out, "p1")[7..],
        &[Some((32.0f64 / 7.0).sqrt())],
        "unbiased stdev",
    );
}

#[test]
fn wma_known_values() {
    let data = closes(&[1.0, 2.0, 3.0]);
    let out = run(&script("plot(ta.wma(close, 3))"), &data);
    // (3*3 + 2*2 + 1*1) / 6
    assert_close(&series(&out, "p0"), &[None, None, Some(14.0 / 6.0)], "wma");
}

#[test]
fn integer_division_follows_the_version() {
    let data = closes(&[1.0]);
    let v5 = run(
        &script("plot(5 / 2)\nplot(5.0 / 2)\nlen = 5\nplot(len / 2)"),
        &data,
    );
    assert_close(&series(&v5, "p0"), &[Some(2.0)], "v5 const int division");
    assert_close(&series(&v5, "p1"), &[Some(2.5)], "v5 float division");
    let v6 = run("//@version=6\nindicator(\"T\")\nplot(5 / 2)\n", &data);
    assert_close(&series(&v6, "p0"), &[Some(2.5)], "v6 division");
}

#[test]
fn na_rules() {
    let data = closes(&[1.0, 2.0, 3.0]);
    let out = run(
        &script(
            "plot(na(close[1]) ? 1 : 0)\nplot(nz(close[1]))\nplot(nz(close[1], -1))\nplot(close[1] + 1)\nplot(close / 0)",
        ),
        &data,
    );
    assert_close(
        &series(&out, "p0"),
        &[Some(1.0), Some(0.0), Some(0.0)],
        "na()",
    );
    assert_close(
        &series(&out, "p1"),
        &[Some(0.0), Some(1.0), Some(2.0)],
        "nz",
    );
    assert_close(
        &series(&out, "p2"),
        &[Some(-1.0), Some(1.0), Some(2.0)],
        "nz replacement",
    );
    assert_close(
        &series(&out, "p3"),
        &[None, Some(2.0), Some(3.0)],
        "na arithmetic",
    );
    assert_close(&series(&out, "p4"), &[None, None, None], "division by zero");
}

#[test]
fn var_persists_and_keeps_history() {
    let data = closes(&[1.0, 2.0, 3.0, 4.0]);
    let out = run(
        &script(
            "var count = 0\ncount += 1\nplot(count)\nplot(count[1])\nx = 0.0\nx := close * 2\nplot(x[2])",
        ),
        &data,
    );
    assert_close(
        &series(&out, "p0"),
        &some(&[1.0, 2.0, 3.0, 4.0]),
        "var counter",
    );
    assert_close(
        &series(&out, "p1"),
        &[None, Some(1.0), Some(2.0), Some(3.0)],
        "var history",
    );
    assert_close(
        &series(&out, "p2"),
        &[None, None, Some(2.0), Some(4.0)],
        "reassigned history",
    );
}

#[test]
fn each_call_site_keeps_its_own_state() {
    let data = closes(&[1.0, 2.0, 3.0, 4.0, 5.0]);
    let out = run(
        &script(
            "avg(src) => ta.sma(src, 2)\nplot(avg(close))\nplot(avg(close * 10))\nf(x) =>\n    var total = 0.0\n    total += x\n    total\nplot(f(1))\nplot(f(2))",
        ),
        &data,
    );
    assert_close(
        &series(&out, "p0"),
        &[None, Some(1.5), Some(2.5), Some(3.5), Some(4.5)],
        "site 1",
    );
    assert_close(
        &series(&out, "p1"),
        &[None, Some(15.0), Some(25.0), Some(35.0), Some(45.0)],
        "site 2",
    );
    assert_close(
        &series(&out, "p2"),
        &some(&[1.0, 2.0, 3.0, 4.0, 5.0]),
        "var in call 1",
    );
    assert_close(
        &series(&out, "p3"),
        &some(&[2.0, 4.0, 6.0, 8.0, 10.0]),
        "var in call 2",
    );
}

#[test]
fn ta_in_a_branch_only_sees_bars_where_it_runs() {
    let data = closes(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
    let out = run(
        &script("float s = na\nif bar_index % 2 == 0\n    s := ta.sma(close, 2)\nplot(s)"),
        &data,
    );
    // the SMA sees 1, 3, 5
    assert_close(
        &series(&out, "p0"),
        &[None, None, Some(2.0), None, Some(4.0), None],
        "branch sma",
    );
}

#[test]
fn control_flow() {
    let data = closes(&[1.0, 2.0, 3.0]);
    let body = r#"
total = 0
for i = 0 to 4
    if i == 3
        break
    total += i
down = 0
for i = 3 to 1
    down := down * 10 + i
n = 0
while n < 5
    n += 2
kind = switch
    close > 2 => 2
    close > 1 => 1
    => 0
label = switch bar_index
    0 => "a"
    1 => "b"
    => "c"
[a, b] = pair(close)
plot(total)
plot(down)
plot(n)
plot(kind)
plot(label == "b" ? 1 : 0)
plot(a + b)
pair(x) =>
    [x, x * 2]
"#;
    // functions must be defined before use: move pair() up
    let body = body.replace("pair(x) =>\n    [x, x * 2]\n", "");
    let source = script(&format!("pair(x) =>\n    [x, x * 2]\n{body}"));
    let out = run(&source, &data);
    assert_close(&series(&out, "p0"), &some(&[3.0, 3.0, 3.0]), "for/break");
    assert_close(
        &series(&out, "p1"),
        &some(&[321.0, 321.0, 321.0]),
        "descending for",
    );
    assert_close(&series(&out, "p2"), &some(&[6.0, 6.0, 6.0]), "while");
    assert_close(
        &series(&out, "p3"),
        &some(&[0.0, 1.0, 2.0]),
        "switch without subject",
    );
    assert_close(
        &series(&out, "p4"),
        &some(&[0.0, 1.0, 0.0]),
        "switch on value",
    );
    assert_close(&series(&out, "p5"), &some(&[3.0, 6.0, 9.0]), "tuple");
}

#[test]
fn crossover_and_barssince() {
    let data = closes(&[1.0, 3.0, 1.0, 3.0, 3.0]);
    let out = run(
        &script(
            "up = ta.crossover(close, 2)\ndn = ta.crossunder(close, 2)\nplot(up ? 1 : 0)\nplot(dn ? 1 : 0)\nplot(ta.barssince(up))\nplot(ta.valuewhen(up, bar_index, 1))",
        ),
        &data,
    );
    assert_close(
        &series(&out, "p0"),
        &some(&[0.0, 1.0, 0.0, 1.0, 0.0]),
        "crossover",
    );
    assert_close(
        &series(&out, "p1"),
        &some(&[0.0, 0.0, 1.0, 0.0, 0.0]),
        "crossunder",
    );
    assert_close(
        &series(&out, "p2"),
        &[None, Some(0.0), Some(1.0), Some(0.0), Some(1.0)],
        "barssince",
    );
    assert_close(
        &series(&out, "p3"),
        &[None, None, None, Some(1.0), Some(1.0)],
        "valuewhen",
    );
}

// ----- builtins against the documented formulas on a random walk -----

#[test]
fn moving_averages_match_reference() {
    let data = bars(400);
    let c = close_series(&data);
    let out = run(
        &script(
            "plot(ta.sma(close, 20))\nplot(ta.ema(close, 20))\nplot(ta.rma(close, 14))\nplot(ta.wma(close, 10))\nplot(ta.hma(close, 9))",
        ),
        &data,
    );
    assert_close(&series(&out, "p0"), &sma_ref(&c, 20), "sma");
    assert_close(&series(&out, "p1"), &ema_ref(&c, 20), "ema");
    assert_close(&series(&out, "p2"), &rma_ref(&c, 14), "rma");
    assert_close(&series(&out, "p3"), &wma_ref(&c, 10), "wma");
    let half = wma_ref(&c, 4);
    let full = wma_ref(&c, 9);
    let raw: Vec<_> = half
        .iter()
        .zip(&full)
        .map(|(h, f)| Some(2.0 * (*h)? - (*f)?))
        .collect();
    assert_close(&series(&out, "p4"), &wma_ref(&raw, 3), "hma");
}

#[test]
fn oscillators_match_reference() {
    let data = bars(400);
    let c = close_series(&data);
    let out = run(
        &script(
            "plot(ta.rsi(close, 14))\n[m, s, h] = ta.macd(close, 12, 26, 9)\nplot(m)\nplot(s)\nplot(h)\nplot(ta.stoch(close, high, low, 14))\nplot(ta.cci(hlc3, 20))",
        ),
        &data,
    );
    assert_close(&series(&out, "p0"), &rsi_ref(&c, 14), "rsi");
    let macd = sub(&ema_ref(&c, 12), &ema_ref(&c, 26));
    let signal = ema_ref(&macd, 9);
    assert_close(&series(&out, "p1"), &macd, "macd");
    assert_close(&series(&out, "p2"), &signal, "signal");
    assert_close(&series(&out, "p3"), &sub(&macd, &signal), "hist");
    let highs: Vec<f64> = data.iter().map(|b| b.high).collect();
    let lows: Vec<f64> = data.iter().map(|b| b.low).collect();
    let (hh, ll) = (highest_ref(&highs, 14), lowest_ref(&lows, 14));
    let stoch: Vec<_> = (0..data.len())
        .map(|i| Some(100.0 * (data[i].close - ll[i]?) / (hh[i]? - ll[i]?)))
        .collect();
    assert_close(&series(&out, "p4"), &stoch, "stoch");
    let tp: Vec<_> = data
        .iter()
        .map(|b| Some((b.high + b.low + b.close) / 3.0))
        .collect();
    let ma = sma_ref(&tp, 20);
    let cci: Vec<_> = (0..data.len())
        .map(|i| {
            let m = ma[i]?;
            let dev = (0..20).map(|k| (tp[i - k].unwrap() - m).abs()).sum::<f64>() / 20.0;
            Some((tp[i]? - m) / (0.015 * dev))
        })
        .collect();
    assert_close(&series(&out, "p5"), &cci, "cci");
}

#[test]
fn bands_and_atr_match_reference() {
    let data = bars(400);
    let c = close_series(&data);
    let out = run(
        &script(
            "[b, u, l] = ta.bb(close, 20, 2)\nplot(b)\nplot(u)\nplot(l)\nplot(ta.atr(14))\nplot(ta.tr)\nplot(ta.tr(true))",
        ),
        &data,
    );
    let basis = sma_ref(&c, 20);
    let dev = stdev_ref(&c, 20);
    assert_close(&series(&out, "p0"), &basis, "bb basis");
    let upper: Vec<_> = basis
        .iter()
        .zip(&dev)
        .map(|(b, d)| Some((*b)? + 2.0 * (*d)?))
        .collect();
    assert_close(&series(&out, "p1"), &upper, "bb upper");
    let tr = tr_ref(&data);
    assert_close(&series(&out, "p3"), &rma_ref(&tr, 14), "atr");
    let mut tr_no_na = tr.clone();
    tr_no_na[0] = None;
    assert_close(&series(&out, "p4"), &tr_no_na, "ta.tr");
    assert_close(&series(&out, "p5"), &tr, "ta.tr(true)");
}

fn supertrend_ref(
    data: &[Bar],
    factor: f64,
    period: usize,
) -> (Vec<Option<f64>>, Vec<Option<f64>>) {
    let atr = rma_ref(&tr_ref(data), period);
    let (mut st, mut dir) = (Vec::new(), Vec::new());
    let (mut prev_upper, mut prev_lower) = (f64::NAN, f64::NAN);
    let mut prev_st: Option<f64> = None;
    for i in 0..data.len() {
        let src = (data[i].high + data[i].low) / 2.0;
        let a = atr[i];
        let mut upper = a.map(|a| src + factor * a);
        let mut lower = a.map(|a| src - factor * a);
        let pl = if prev_lower.is_finite() {
            prev_lower
        } else {
            0.0
        };
        let pu = if prev_upper.is_finite() {
            prev_upper
        } else {
            0.0
        };
        let prev_close = (i > 0).then(|| data[i - 1].close);
        lower = lower.map(|l| {
            if l > pl || prev_close.is_some_and(|c| c < pl) {
                l
            } else {
                pl
            }
        });
        upper = upper.map(|u| {
            if u < pu || prev_close.is_some_and(|c| c > pu) {
                u
            } else {
                pu
            }
        });
        let direction = if i == 0 || atr[i - 1].is_none() {
            1.0
        } else if prev_st == Some(pu) {
            if upper.is_some_and(|u| data[i].close > u) {
                -1.0
            } else {
                1.0
            }
        } else if lower.is_some_and(|l| data[i].close < l) {
            1.0
        } else {
            -1.0
        };
        let value = if direction == -1.0 { lower } else { upper };
        st.push(value);
        dir.push(Some(direction));
        prev_st = value;
        prev_upper = upper.unwrap_or(f64::NAN);
        prev_lower = lower.unwrap_or(f64::NAN);
    }
    (st, dir)
}

#[test]
fn supertrend_matches_reference() {
    let data = bars(400);
    let out = run(
        &script("[st, dir] = ta.supertrend(3, 10)\nplot(st)\nplot(dir)"),
        &data,
    );
    let (st, dir) = supertrend_ref(&data, 3.0, 10);
    assert_close(&series(&out, "p0"), &st, "supertrend");
    assert_close(&series(&out, "p1"), &dir, "direction");
}

// ----- whole scripts -----

const RSI_SCRIPT: &str = r#"//@version=5
indicator(title="Relative Strength Index", shorttitle="RSI", format=format.price, precision=2)
len = input.int(14, minval=1, title="Length")
src = input(close, "Source")
up = ta.rma(math.max(ta.change(src), 0), len)
down = ta.rma(-math.min(ta.change(src), 0), len)
rsi = down == 0 ? 100 : up == 0 ? 0 : 100 - (100 / (1 + up / down))
plot(rsi, "RSI", color=#7E57C2)
band1 = hline(70, "Upper Band", color=#787B86)
band0 = hline(30, "Lower Band", color=#787B86)
fill(band1, band0, color=color.rgb(126, 87, 194, 90), title="Background")
"#;

#[test]
fn rsi_script_matches_and_declares_inputs() {
    let data = bars(300);
    let compiled = compile(RSI_SCRIPT);
    assert_eq!(compiled.descriptor.title, "Relative Strength Index");
    assert_eq!(compiled.descriptor.inputs[0].label, "Length");
    assert_eq!(compiled.descriptor.series_inputs.len(), 1);
    assert_eq!(compiled.descriptor.presentation.fills.len(), 1);
    let out = run(RSI_SCRIPT, &data);
    assert_close(
        &series(&out, "p0"),
        &rsi_ref(&close_series(&data), 14),
        "rsi script",
    );
    assert_close(
        &series(&out, "h1")[..3],
        &some(&[70.0, 70.0, 70.0]),
        "hline",
    );
    // a changed input reaches the script
    let config = IndicatorConfig::default().with("in0", InputValue::Int(7));
    let out = run_with(RSI_SCRIPT, &data, config);
    assert_close(
        &series(&out, "p0"),
        &rsi_ref(&close_series(&data), 7),
        "rsi length 7",
    );
    let colour = out[50]
        .plots
        .iter()
        .find(|p| p.id == "p0")
        .and_then(|p| p.color)
        .map(|c| c.0);
    assert_eq!(colour, Some(0xff7e57c2));
}

const MA_CROSS_SCRIPT: &str = r#"//@version=5
indicator("MA Cross", overlay = true)
fastLen = input.int(9, "Fast")
slowLen = input.int(21, "Slow")
type = input.string("EMA", "Type", options = ["EMA", "SMA", "WMA"])
ma(src, len) =>
    switch type
        "SMA" => ta.sma(src, len)
        "WMA" => ta.wma(src, len)
        => ta.ema(src, len)
fast = ma(close, fastLen)
slow = ma(close, slowLen)
longSignal = ta.crossover(fast, slow)
plot(fast, "Fast", color = color.new(color.teal, 0), linewidth = 2)
plot(slow, "Slow", color = fast > slow ? color.green : color.red)
plotshape(longSignal, "Long", shape.triangleup, location.belowbar, color.green, text = "L")
bgcolor(fast > slow ? color.new(color.green, 90) : na)
"#;

#[test]
fn ma_cross_script() {
    let data = bars(300);
    let c = close_series(&data);
    let out = run(MA_CROSS_SCRIPT, &data);
    let fast = ema_ref(&c, 9);
    let slow = ema_ref(&c, 21);
    assert_close(&series(&out, "p0"), &fast, "fast");
    assert_close(&series(&out, "p1"), &slow, "slow");
    let mut crosses = 0;
    for i in 1..data.len() {
        let expected = matches!((fast[i], slow[i], fast[i - 1], slow[i - 1]), (Some(f), Some(s), Some(pf), Some(ps)) if f > s && pf <= ps);
        let marked = out[i].markers.iter().any(|m| m.id == "s0");
        assert_eq!(marked, expected, "signal at {i}");
        crosses += usize::from(expected);
        let background = !out[i].region_updates.is_empty();
        let above = matches!((fast[i], slow[i]), (Some(f), Some(s)) if f > s);
        assert_eq!(background, above, "background at {i}");
    }
    assert!(crosses > 0, "the walk should cross");
    let config = IndicatorConfig::default().with("in2", InputValue::String("SMA".to_owned()));
    let out = run_with(MA_CROSS_SCRIPT, &data, config);
    assert_close(&series(&out, "p0"), &sma_ref(&c, 9), "sma option");
}

#[test]
fn overlay_with_source_input_and_fill() {
    let source = r#"//@version=5
indicator("Bollinger Pine", overlay = true)
length = input.int(20, "Length", minval = 1)
mult = input.float(2.0, "StdDev", minval = 0.001, maxval = 50)
src = input.source(close, "Source")
[basis, upper, lower] = ta.bb(src, length, mult)
plot(basis, "Basis", color = #FF6D00)
p1 = plot(upper, "Upper", color = #2962FF)
p2 = plot(lower, "Lower", color = #2962FF)
fill(p1, p2, color = color.rgb(33, 150, 243, 95), title = "Background")
"#;
    let data = bars(120);
    let c = close_series(&data);
    let out = run(source, &data);
    assert_close(&series(&out, "p0"), &sma_ref(&c, 20), "basis");
}

#[test]
fn shell_variants_compile() {
    let scripts = [
        "//@version=5\nindicator(\"A\")\nsrc = input.source(hl2, \"Src\")\nplot(ta.ema(src, 10))",
        "//@version=5\nindicator(\"B\", overlay = true)\nplotshape(close > open, \"Up\", location = location.belowbar)",
        "//@version=5\nindicator(\"C\")\nbgcolor(close > open ? color.new(color.green, 80) : na)",
        "//@version=5\nindicator(\"D\", overlay = true)\nlen = input.int(10, \"Len\", options = [5, 10, 20])\nc = input.color(color.red, \"Colour\")\nb = input.bool(true, \"Show\")\nm = input.string(\"A\", \"Mode\", options = [\"A\", \"B\"], group = \"G\", tooltip = \"t\")\nf = input.float(1.5, \"F\", step = 0.5)\nplot(b ? ta.sma(close, len) * f : na, color = c, offset = 2)",
        "//@version=6\nindicator(\"E\", format = format.volume)\nplot(volume, style = plot.style_columns)\nplot(ta.sma(volume, 20), style = plot.style_circles)\nplot(close, display = display.none)\nplot(open, style = plot.style_cross)\nplot(high, style = plot.style_area)\nplot(low, style = plot.style_stepline)",
        "//@version=5\nindicator(title = \"F \\\"quoted\\\" title\", shorttitle = \"F\", precision = 4)\nx = input(14, \"Old-style\")\ny = input(close, \"Old source\")\nhline(0, linestyle = hline.style_dotted)\nplotchar(ta.change(y) > 0, char = \"↑\", location = location.absolute)\nplot(ta.rsi(y, x))",
    ];
    for (index, source) in scripts.iter().enumerate() {
        let compiled = crate::compile(source, Path::new("pine/variant.ind"))
            .unwrap_or_else(|errors| panic!("script {index}: {errors:#?}"));
        let mut instance = compiled
            .instantiate(IndicatorConfig::default())
            .expect("instance");
        for (i, bar) in bars(40).into_iter().enumerate() {
            instance
                .evaluate_closed(frame(i, bar))
                .unwrap_or_else(|e| panic!("script {index}: {e}"));
        }
    }
}

#[test]
fn open_bar_preview_does_not_commit() {
    let data = bars(50);
    let compiled = compile(&script(
        "var n = 0\nn += 1\nplot(n)\nplot(ta.ema(close, 5))",
    ));
    let mut instance = compiled
        .instantiate(IndicatorConfig::default())
        .expect("instance");
    for (index, bar) in data.iter().enumerate().take(40) {
        instance
            .evaluate_closed(frame(index, *bar))
            .expect("closed");
    }
    let first = instance.preview_open(frame(40, data[40])).expect("preview");
    let second = instance.preview_open(frame(40, data[41])).expect("preview");
    assert_eq!(series(&[first.clone()], "p0"), vec![Some(41.0)]);
    assert_eq!(series(&[second], "p0"), vec![Some(41.0)]);
    let closed = instance
        .evaluate_closed(frame(40, data[40]))
        .expect("closed");
    assert_eq!(series(&[closed.clone()], "p1"), series(&[first], "p1"));
    assert_eq!(series(&[closed], "p0"), vec![Some(41.0)]);
}

// ----- errors -----

fn error_of(source: &str) -> String {
    match crate::compile(source, Path::new("pine/test.ind")) {
        Ok(_) => panic!("expected an error"),
        Err(errors) => errors
            .iter()
            .map(|e| e.message.clone())
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

#[test]
fn unsupported_features_name_the_line() {
    let message = error_of(
        "//@version=5\nindicator(\"x\")\na = close\nb = request.dividends(syminfo.tickerid)\nplot(b)\n",
    );
    assert!(
        message.contains("line 4") && message.contains("request"),
        "{message}"
    );
    let message = error_of(
        "//@version=5
indicator(\"x\")
import user/lib/1 as l
plot(close)
",
    );
    assert!(
        message.contains("line 3") && message.contains("import"),
        "{message}"
    );
    let message = error_of(
        "//@version=5
indicator(\"x\")
var a = array.new<float>()
a.frobnicate()
",
    );
    assert!(
        message.contains("line 4") && message.contains("frobnicate"),
        "{message}"
    );
    let message = error_of("//@version=5\nlibrary(\"x\")\n");
    assert!(
        message.contains("line 2") && message.contains("librar"),
        "{message}"
    );
    let message = error_of("//@version=4\nstudy(\"x\")\n");
    assert!(message.contains("v4"), "{message}");
    let message = error_of("//@version=5\nindicator(\"x\")\nplot(ta.foo(close))\n");
    assert!(
        message.contains("line 3") && message.contains("ta.foo"),
        "{message}"
    );
    let message = error_of("//@version=5\nindicator(\"x\")\nif close > open\nplot(close)\n");
    assert!(message.contains("line 4"), "{message}");
}

#[test]
fn source_detection() {
    assert!(super::is_pine_source("//@version=5\nindicator(\"x\")"));
    assert!(super::is_pine_source(
        "// header\n//@version=6\nindicator(\"x\")"
    ));
    assert!(!super::is_pine_source(
        "language(1)\nindicator(\"x\", id = \"a.b\")"
    ));
    assert_eq!(
        super::indicator_id_for(Path::new("C:/x/pine/My Script_2.ind")),
        "pine.my-script-2"
    );
}

#[test]
fn speed_on_five_thousand_bars() {
    let data = bars(5000);
    let source = script(
        "[m, s, h] = ta.macd(close, 12, 26, 9)\nplot(m)\nplot(s)\nplot(h)\n[b, u, l] = ta.bb(close, 20, 2)\nplot(u)\nplot(l)\nplot(ta.rsi(close, 14))\n[st, d] = ta.supertrend(3, 10)\nplot(st)\nplot(ta.atr(14))\nplot(ta.stoch(close, high, low, 14))\nplot(ta.hma(close, 21))",
    );
    let compiled = compile(&source);
    let mut instance = compiled
        .instantiate(IndicatorConfig::default())
        .expect("instance");
    let start = std::time::Instant::now();
    for (index, bar) in data.iter().enumerate() {
        instance
            .evaluate_closed(frame(index, *bar))
            .expect("evaluate");
    }
    let closed = start.elapsed();
    let start = std::time::Instant::now();
    for _ in 0..100 {
        instance
            .preview_open(frame(5000, data[4999]))
            .expect("preview");
    }
    let preview = start.elapsed() / 100;
    eprintln!("pine speed: 5000 closed bars {closed:?}, one open-bar preview {preview:?}");
    assert!(closed.as_millis() < 2000, "too slow: {closed:?}");
}

// ----- phase 2: objects, types, methods, drawings -----

#[test]
fn arrays_maps_and_matrices() {
    let data = closes(&[1.0, 2.0, 3.0, 4.0, 5.0]);
    let body = r#"
var array<float> xs = array.new<float>()
xs.push(close)
if xs.size() > 3
    xs.shift()
m = map.new<string, float>()
m.put("a", 1.5)
m.put("b", 2.5)
mx = matrix.new<int>(2, 3, 0)
mx.set(1, 2, 7)
total = 0.0
for x in xs
    total += x
idx = 0
for [i, v] in array.from(10, 20, 30)
    idx += i * v
sorted = array.from(3.0, 1.0, 2.0)
order = sorted.sort_indices(order.descending)
parts = str.split("a,b,c", ",")
plot(xs.sum())
plot(total)
plot(m.get("b") + m.size())
plot(mx.get(1, 2) + mx.rows() * 10)
plot(idx)
plot(order.get(0))
plot(parts.size() + str.pos("hello", "l"))
plot(xs.slice(0, 1).max())
plot(array.from(5, 1, 9).min())
"#;
    let out = run(&script(body), &data);
    assert_close(
        &series(&out, "p0"),
        &some(&[1.0, 3.0, 6.0, 9.0, 12.0]),
        "array window sum",
    );
    assert_close(
        &series(&out, "p1"),
        &some(&[1.0, 3.0, 6.0, 9.0, 12.0]),
        "for in",
    );
    assert_close(&series(&out, "p2"), &some(&[4.5; 5]), "map");
    assert_close(&series(&out, "p3"), &some(&[27.0; 5]), "matrix");
    assert_close(&series(&out, "p4"), &some(&[80.0; 5]), "for [i, v]");
    assert_close(&series(&out, "p5"), &some(&[0.0; 5]), "sort_indices");
    assert_close(&series(&out, "p6"), &some(&[5.0; 5]), "str.split / str.pos");
    assert_close(
        &series(&out, "p7"),
        &some(&[1.0, 1.0, 1.0, 2.0, 3.0]),
        "slice max",
    );
    assert_close(&series(&out, "p8"), &some(&[1.0; 5]), "int min");
}

#[test]
fn user_types_methods_and_enums() {
    let data = closes(&[1.0, 2.0, 3.0]);
    let body = r#"
type Pivot
    float price = 0.0
    int bar = na
    array<float> hits

enum Side
    long = "Long"
    short

method grow(Pivot p, float by = 1.0) =>
    p.price += by
    p.price

method total(array<float> a) =>
    a.sum()

var Pivot pv = Pivot.new(10.0, 0, array.new<float>())
pv.grow()
pv.grow(by = 2.0)
pv.hits.push(close)
cp = Pivot.copy(pv)
cp.price := 0.0
s = Side.long
plot(pv.price)
plot(pv.hits.total())
plot(cp.price)
plot(s == Side.long ? 1 : 0)
pt = chart.point.from_index(bar_index, close * 2)
plot(pt.price)
"#;
    let out = run(&script(body), &data);
    assert_close(
        &series(&out, "p0"),
        &some(&[13.0, 16.0, 19.0]),
        "method on UDT",
    );
    assert_close(
        &series(&out, "p1"),
        &some(&[1.0, 3.0, 6.0]),
        "method on array",
    );
    assert_close(
        &series(&out, "p2"),
        &some(&[0.0, 0.0, 0.0]),
        "copy is separate",
    );
    assert_close(&series(&out, "p3"), &some(&[1.0, 1.0, 1.0]), "enum");
    assert_close(&series(&out, "p4"), &some(&[2.0, 4.0, 6.0]), "chart.point");
}

#[test]
fn drawings_snapshot_and_limits() {
    let data = closes(&[1.0, 2.0, 3.0, 4.0, 5.0]);
    let source = r#"//@version=6
indicator("D", overlay = true, max_lines_count = 3)
var array<label> ls = array.new<label>()
line.new(bar_index, close, bar_index + 1, close + 1, color = color.red, style = line.style_dashed, width = 2)
if barstate.islast
    while ls.size() > 0
        ls.pop().delete()
    ls.push(label.new(bar_index, high, "hi", style = label.style_label_left, size = size.small, text_font_family = font.family_monospace))
    b = box.new(chart.point.from_index(0, 5), chart.point.from_index(2, 1), bgcolor = color.new(color.blue, 80))
    b.set_text("zone")
    var table t = table.new(position.top_right, 2, 2)
    t.cell(1, 0, "x", text_color = color.white)
    polyline.new(array.from(chart.point.from_index(0, 1.0), chart.point.from_index(1, 2.0)), closed = true, fill_color = color.green)
plot(close)
"#;
    let compiled = compile(source);
    let mut instance = compiled
        .instantiate(IndicatorConfig::default())
        .expect("instance");
    let mut last = None;
    for (index, bar) in data.iter().enumerate() {
        let mut f = frame(index, *bar);
        f.context = Some(std::sync::Arc::new(crate::ChartContext {
            last_index: 4,
            last_time: 0,
            interval_ms: 60_000,
            ..Default::default()
        }));
        let out = instance.evaluate_closed(f).expect("evaluate");
        if out.drawings.is_some() {
            last = out.drawings.clone();
        }
    }
    let set = last.expect("drawings at the last bar");
    assert_eq!(set.lines.len(), 3, "max_lines_count keeps the newest 3");
    assert_eq!(set.lines[2].x1.value, 4);
    assert_eq!(set.lines[0].dash, crate::DrawDash::Dashed);
    assert_eq!(set.labels.len(), 1);
    assert_eq!(set.labels[0].text, "hi");
    assert!(set.labels[0].mono);
    assert_eq!(set.boxes.len(), 1);
    assert_eq!(set.boxes[0].text, "zone");
    assert_eq!(set.tables.len(), 1);
    assert_eq!(set.tables[0].cells[0].text, "x");
    assert_eq!(set.polylines.len(), 1);
}

// ----- request.security -----

fn htf_frames(count: usize, key: u64, interval: u64) -> Vec<IndicatorFrame> {
    (0..count)
        .map(|i| {
            let c = i as f64;
            let mut f = frame(
                i,
                Bar {
                    open: c,
                    high: c + 0.5,
                    low: c - 0.5,
                    close: c,
                    volume: 1.0,
                },
            );
            f.time = i as i64 * interval as i64;
            f.instrument.key = key;
            f.context = Some(std::sync::Arc::new(crate::ChartContext {
                ticker: "TEST".to_owned(),
                exchange: "X".to_owned(),
                interval_ms: interval,
                last_index: count - 1,
                last_time: (count as i64 - 1) * interval as i64,
                visible: None,
                settled_since: None,
            }));
            f
        })
        .collect()
}

fn store_bars(key: u64, minutes: usize, per: usize) {
    // per-minute closes 0, 1, 2, ... aggregated `per` minutes a bar
    let bars: Vec<crate::htf::HtfBar> = (0..minutes / per)
        .map(|k| {
            let first = (k * per) as f64;
            let last = (k * per + per - 1) as f64;
            crate::htf::HtfBar {
                time: (k * per) as i64 * 60_000,
                open: first,
                high: last + 0.5,
                low: first - 0.5,
                close: last,
                volume: per as f64,
            }
        })
        .collect();
    crate::htf::set_bars(key, per as u64 * 60_000, bars);
}

fn run_frames(source: &str, frames: &[IndicatorFrame]) -> Vec<FrameOutput> {
    let compiled = compile(source);
    let mut instance = compiled
        .instantiate(IndicatorConfig::default())
        .expect("instance");
    frames
        .iter()
        .map(|f| instance.evaluate_closed(f.clone()).expect("evaluate"))
        .collect()
}

#[test]
fn security_lookahead_and_dependencies() {
    let key = 0x7e57_0001;
    store_bars(key, 30, 5);
    let frames = htf_frames(30, key, 60_000);
    let source = script(
        "double = close * 2\ncount() =>\n    var c = 0\n    c += 1\n    c\nplot(request.security(syminfo.tickerid, \"5\", close))\nplot(request.security(syminfo.tickerid, \"5\", close[1], lookahead = barmerge.lookahead_on))\nplot(request.security(syminfo.tickerid, \"5\", double))\nplot(request.security(syminfo.tickerid, \"5\", count()))\nplot(request.security(syminfo.tickerid, \"5\", close, gaps = barmerge.gaps_on))\nplot(request.security(syminfo.tickerid, \"\", close + 1))",
    );
    let out = run_frames(&source, &frames);
    let expect = |f: &dyn Fn(usize) -> Option<f64>| (0..30).map(f).collect::<Vec<_>>();
    // lookahead off: the 5-minute close appears on the minute that closes it, until then the previous one
    let off = expect(&|i| {
        if (i + 1) % 5 == 0 {
            Some(i as f64)
        } else {
            (i / 5).checked_sub(1).map(|k| (5 * k + 4) as f64)
        }
    });
    assert_close(&series(&out, "p0"), &off, "lookahead off");
    // lookahead on + close[1]: the previous 5-minute close from the period's first minute
    let on = expect(&|i| (i / 5).checked_sub(1).map(|k| (5 * k + 4) as f64));
    assert_close(&series(&out, "p1"), &on, "lookahead on, close[1]");
    // a global the expression needs is computed on the 5-minute bars
    let doubled: Vec<_> = off.iter().map(|v| v.map(|x| x * 2.0)).collect();
    assert_close(&series(&out, "p2"), &doubled, "dependency");
    // var inside: counts 5-minute bars
    let counts = expect(&|i| {
        if (i + 1) % 5 == 0 {
            Some((i / 5 + 1) as f64)
        } else {
            (i / 5).checked_sub(1).map(|k| (k + 1) as f64)
        }
    });
    assert_close(&series(&out, "p3"), &counts, "var in the other context");
    let gaps = expect(&|i| {
        if i % 5 == 4 {
            Some(i as f64)
        } else if i % 5 == 0 && i > 0 {
            None
        } else {
            None
        }
    });
    let got = series(&out, "p4");
    for i in 0..30 {
        if (i + 1) % 5 == 0 {
            assert_eq!(got[i], gaps[i], "gaps_on at {i}");
        }
    }
    assert_eq!(got[5], None, "gaps_on gives na between updates");
    assert_close(
        &series(&out, "p5"),
        &expect(&|i| Some(i as f64 + 1.0)),
        "same time frame",
    );
}

#[test]
fn security_lower_tf_arrays() {
    let key = 0x7e57_0002;
    store_bars(key, 30, 1);
    let frames = htf_frames(6, key, 300_000);
    let source = script(
        "closes = request.security_lower_tf(syminfo.tickerid, \"1\", close)\nplot(closes.size())\nplot(closes.size() > 0 ? closes.sum() : na)\n[hs, ls] = request.security_lower_tf(syminfo.tickerid, \"1\", [high, low])\nplot(hs.max() - ls.min())",
    );
    let out = run_frames(&source, &frames);
    assert_close(&series(&out, "p0"), &some(&[5.0; 6]), "five intrabars");
    let sums: Vec<f64> = (0..6)
        .map(|k| (0..5).map(|m| (5 * k + m) as f64).sum())
        .collect();
    assert_close(&series(&out, "p1"), &some(&sums), "intrabar closes");
    assert_close(&series(&out, "p2"), &some(&[5.0; 6]), "tuple of arrays");
}

/// Manual timing of a real script: PINE_TIMING_SCRIPT=<path> cargo test --release timing_of_a_script -- --ignored --nocapture
#[test]
#[ignore]
fn timing_of_a_script() {
    let Ok(path) = std::env::var("PINE_TIMING_SCRIPT") else {
        return;
    };
    let source = std::fs::read_to_string(&path).expect("script");
    let key = 0x7e57_0099;
    let data = bars(3000);
    let interval = 300_000u64;
    let t0 = 1_700_000_000_000i64 - 1_700_000_000_000 % 86_400_000;
    for tf in [
        60_000u64,
        300_000,
        900_000,
        3_600_000,
        14_400_000,
        86_400_000,
        604_800_000,
    ] {
        // aggregate the 5-minute walk (and split it for one-minute bars)
        let mut out: Vec<crate::htf::HtfBar> = Vec::new();
        for (i, b) in data.iter().enumerate() {
            let time = t0 + i as i64 * interval as i64;
            if tf < interval {
                for m in 0..5 {
                    out.push(crate::htf::HtfBar {
                        time: time + m * 60_000,
                        open: b.open,
                        high: b.high,
                        low: b.low,
                        close: b.close,
                        volume: b.volume / 5.0,
                    });
                }
                continue;
            }
            let start = time - time.rem_euclid(tf as i64);
            match out.last_mut() {
                Some(last) if last.time == start => {
                    last.high = last.high.max(b.high);
                    last.low = last.low.min(b.low);
                    last.close = b.close;
                    last.volume += b.volume;
                }
                _ => out.push(crate::htf::HtfBar {
                    time: start,
                    open: b.open,
                    high: b.high,
                    low: b.low,
                    close: b.close,
                    volume: b.volume,
                }),
            }
        }
        crate::htf::set_bars(key, tf, out);
    }
    let compiled = crate::compile(&source, Path::new("pine/timing.ind")).expect("compiles");
    let mut config = IndicatorConfig::default();
    for off in std::env::var("PINE_TIMING_OFF")
        .unwrap_or_default()
        .split(',')
        .filter(|s| !s.is_empty())
    {
        config = config.with(format!("in{off}"), InputValue::Bool(false));
    }
    let mut instance = compiled.instantiate(config).expect("instance");
    let last = data.len() - 1;
    let frame_at = |i: usize| {
        let mut f = frame(i, data[i]);
        f.time = t0 + i as i64 * interval as i64;
        f.instrument.key = key;
        f.context = Some(std::sync::Arc::new(crate::ChartContext {
            ticker: "XAUUSD".to_owned(),
            exchange: "TEST".to_owned(),
            interval_ms: interval,
            last_index: last,
            last_time: t0 + last as i64 * interval as i64,
            visible: None,
            settled_since: None,
        }));
        f
    };
    let start = std::time::Instant::now();
    for i in 0..last {
        instance
            .evaluate_closed(frame_at(i))
            .unwrap_or_else(|e| panic!("bar {i}: {e}"));
    }
    let history = start.elapsed();
    let start = std::time::Instant::now();
    let out = instance.preview_open(frame_at(last)).expect("preview");
    let first_tick = start.elapsed();
    let start = std::time::Instant::now();
    instance.preview_open(frame_at(last)).expect("preview");
    let tick = start.elapsed();
    let d = out.drawings.as_deref().cloned().unwrap_or_default();
    eprintln!(
        "{path}: {} closed bars {history:?}, first open-bar tick {first_tick:?}, next tick {tick:?}; drawings: {} lines, {} labels, {} boxes, {} polylines, {} tables",
        last,
        d.lines.len(),
        d.labels.len(),
        d.boxes.len(),
        d.polylines.len(),
        d.tables.len()
    );
}

// ----- strategies -----

#[test]
fn strategy_fills_on_the_next_bar() {
    let data = closes(&[10.0, 11.0, 12.0, 13.0, 12.0, 11.0, 10.0]);
    let source = "//@version=5\nstrategy(\"S\", overlay = true)\nif bar_index == 1\n    strategy.entry(\"L\", strategy.long)\nif bar_index == 4\n    strategy.close(\"L\")\nplot(strategy.position_size)\nplot(strategy.netprofit)\nplot(strategy.closedtrades)\n";
    let out = run(source, &data);
    assert_close(
        &series(&out, "p0"),
        &some(&[0.0, 0.0, 1.0, 1.0, 1.0, 0.0, 0.0]),
        "position",
    );
    assert_close(
        &series(&out, "p1"),
        &some(&[0.0, 0.0, 0.0, 0.0, 0.0, -1.0, -1.0]),
        "net profit",
    );
    assert_close(
        &series(&out, "p2"),
        &some(&[0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0]),
        "closed trades",
    );
    assert!(
        out[2]
            .markers
            .iter()
            .any(|m| m.text.as_deref() == Some("L")),
        "entry marker"
    );

    let source = "//@version=5\nstrategy(\"S\", overlay = true, default_qty_value = 2)\nif bar_index == 1\n    strategy.entry(\"L\", strategy.long)\nstrategy.exit(\"X\", \"L\", limit = 12.5)\nplot(strategy.netprofit)\nplot(strategy.position_size)\n";
    let out = run(source, &data);
    // in at 12 (bar 2 open); bar 3 opens at 13, through the 12.5 limit: filled at the open, +1 x 2
    assert_close(
        &series(&out, "p0"),
        &some(&[0.0, 0.0, 0.0, 2.0, 2.0, 2.0, 2.0]),
        "limit exit",
    );
    assert_close(
        &series(&out, "p1"),
        &some(&[0.0, 0.0, 2.0, 0.0, 0.0, 0.0, 0.0]),
        "qty 2",
    );
}

#[test]
fn alertcondition_and_alert_report_the_bars_they_fire_on() {
    let source = script(
        r#"up = close > close[1]
alertcondition(up, "Up", "closed higher at {{close}}")
if close < close[1]
    alert("down " + str.tostring(close), alert.freq_once_per_bar_close)
if bar_index == 2
    for i = 0 to 3
        alert("loop")
plot(close)"#,
    );
    let out = run(&source, &closes(&[1.0, 2.0, 1.5, 3.0]));
    let ids = |i: usize| {
        out[i]
            .alerts
            .iter()
            .map(|a| a.id.as_str())
            .collect::<Vec<_>>()
    };
    assert!(out[0].alerts.is_empty());
    assert_eq!(ids(1), ["a0"]);
    assert_eq!(out[1].alerts[0].message, "Up: closed higher at 2");
    assert!(out[1].alerts[0].close_only);
    // the loop's alert() fires once for its call site
    assert_eq!(ids(2), ["a1", "a2"]);
    assert_eq!(out[2].alerts[0].message, "down 1.5");
    assert!(out[2].alerts[0].close_only);
    assert!(!out[2].alerts[1].close_only);
    assert_eq!(ids(3), ["a0"]);
}

#[test]
fn strategy_report_lists_each_closed_trade() {
    let data = closes(&[10.0, 11.0, 12.0, 13.0, 12.0, 11.0, 10.0]);
    let source = "//@version=5\nstrategy(\"S\", overlay = true)\nif bar_index == 1\n    strategy.entry(\"L\", strategy.long)\nif bar_index == 4\n    strategy.close(\"L\", comment = \"done\")\nplot(close)\n";
    let out = run(source, &data);
    let report = out
        .iter()
        .rev()
        .find_map(|frame| frame.drawings.as_ref()?.strategy.clone())
        .expect("report near the end");
    assert_eq!(report.trades.len(), 1);
    let trade = &report.trades[0];
    assert_eq!((trade.entry_bar, trade.exit_bar), (2, 5));
    assert_eq!((trade.entry_price, trade.exit_price), (12.0, 11.0));
    assert_eq!(trade.side, 1.0);
    assert_eq!(trade.exit_comment, "done");
    assert!((trade.profit + 1.0).abs() < 1e-9);
    assert!((trade.run_up - 1.0).abs() < 1e-9, "best was 13");
    assert!((trade.drawdown + 1.0).abs() < 1e-9);
    assert_eq!((report.first_close, report.last_close), (10.0, 10.0));
}
