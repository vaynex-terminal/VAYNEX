//! Isolated, offline Gold Plans replay. No live registrations, orders, alerts or forward journal.
use data::chart::kline::{
    footprint::KlineTrades,
    indicators::scripting::{GoldHistoryState, gold_live},
};
use exchange::{
    Timeframe, Trade, UnixMs,
    adapter::{aggtrades::AggTrade, convert},
    unit::{
        price::{Price, PriceStep},
        qty::Qty,
    },
};
use indicator_engine::{
    ChartContext, ChartFrame, DrawTable, IndicatorConfig, IndicatorFrame, InputValue,
    InstrumentContext, TimeOrTick, TradeAggregate,
    htf::{self, HtfBar},
};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    io::BufReader,
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};
const KEY: u64 = 0x47504C414E535631;
const MIN: u64 = 60000;
const SOURCE: &str = include_str!("../data/indicators/sources/gold-plans-flow.ind");
const NAMES: [&str; 9] = [
    "ABS M5",
    "Day M5",
    "Ext M15",
    "3B M30 2R",
    "IR H1 2R",
    "Shake 1R",
    "HVN 4R",
    "Tight 1R",
    "Sweep 1R",
];
fn folder() -> PathBuf {
    data::market_cache_path("gold-plans")
}
/// The setups of the replay, for the first days of the charts (`gold_live::set_replay`):
/// "first last" of the minutes covered, then "time setup.." for those with any.
fn setups_file() -> PathBuf {
    folder().join("setups-v1.txt")
}
fn publish_setups() {
    let Ok(text) = fs::read_to_string(setups_file()) else {
        return;
    };
    let mut lines = text.lines().map(|l| {
        l.split(' ')
            .filter_map(|x| x.parse::<f64>().ok())
            .collect::<Vec<_>>()
    });
    let Some(&[first, last]) = lines.next().as_deref() else {
        return;
    };
    let setups = lines
        .filter_map(|l| Some((*l.first()? as i64, l.get(1..)?.try_into().ok()?)))
        .collect();
    gold_live::set_replay((first as i64, last as i64), setups);
}
fn save_setups(setups: &BTreeMap<i64, (TradeAggregate, [f64; 6])>) -> std::io::Result<()> {
    let (Some(first), Some(last)) = (setups.keys().next(), setups.keys().next_back()) else {
        return Ok(());
    };
    // its own first days lack what came before, too
    let mut text = format!("{} {}\n", first + 6 * DAY as i64, last);
    for (time, (_, setup)) in setups {
        if setup.iter().any(|v| *v != 0.) {
            text += &time.to_string();
            for v in setup {
                text += &format!(" {v}");
            }
            text += "\n";
        }
    }
    let temp = setups_file().with_extension(format!("{}.tmp", std::process::id()));
    fs::write(&temp, text)?;
    fs::rename(temp, setups_file())
}
fn snapshot() -> PathBuf {
    folder().join("long-history-v1.txt")
}
fn days() -> BTreeMap<String, Vec<PathBuf>> {
    let mut paths = BTreeMap::<String, Vec<PathBuf>>::new();
    for dir in [
        data::market_cache_path("footprint_record/BinanceLinear_XAUUSDT"),
        crate::gold_archive::folder(),
    ] {
        for item in fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = item.path();
            if path.extension().is_some_and(|x| x == "agg")
                && let Some(date) = path.file_stem().and_then(|s| s.to_str())
                && chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").is_ok()
            {
                paths.entry(date.to_owned()).or_default().push(path)
            }
        }
    }
    paths
}
const FRAMES: [(u64, Timeframe); 6] = [
    (1, Timeframe::M1),
    (5, Timeframe::M5),
    (15, Timeframe::M15),
    (30, Timeframe::M30),
    (60, Timeframe::H1),
    (240, Timeframe::H4),
];
fn candle_path(tf: Timeframe) -> PathBuf {
    data::market_cache_path(&format!("kline_cache/BinanceLinear_XAUUSD_CFD_{tf:?}.bin"))
}
fn fingerprint() -> String {
    let mut h = DefaultHasher::new();
    SOURCE.hash(&mut h);
    env!("CARGO_PKG_VERSION").hash(&mut h);
    // Hourly buckets keep live appends from continuously re-running the full replay.
    let today = UnixMs::now().format_utc("%Y-%m-%d").unwrap_or_default();
    today.hash(&mut h);
    for (day, paths) in days() {
        for path in paths {
            day.hash(&mut h);
            if let Ok(m) = fs::metadata(path) {
                if day == today {
                    if let Ok(v) = m.modified().and_then(|t| {
                        t.duration_since(std::time::UNIX_EPOCH)
                            .map_err(std::io::Error::other)
                    }) {
                        (v.as_secs() / 10800).hash(&mut h);
                    }
                } else {
                    m.len().hash(&mut h);
                    m.modified().ok().hash(&mut h)
                }
            }
        }
    }
    crate::gold_venues::wanted().hash(&mut h);
    crate::gold_venue_archive::held_days(&crate::gold_venues::root()).hash(&mut h);
    for (_, tf) in FRAMES {
        if let Ok(m) = fs::metadata(candle_path(tf)) {
            (m.len() > 16).hash(&mut h);
            if let Some(v) = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            {
                (v.as_secs() / 10800).hash(&mut h);
            }
        }
    }
    format!("GP4-{:x}", h.finish())
}
fn read_day(files: &[PathBuf]) -> Result<Vec<AggTrade>, String> {
    let mut out = Vec::new();
    for path in files {
        let f = fs::File::open(path).map_err(|e| e.to_string())?;
        let len = f.metadata().map_err(|e| e.to_string())?.len();
        if len > 512 * 1024 * 1024
            || !crate::trade_recorder::agg::decode_day_range(
                BufReader::new(f),
                len,
                0,
                u64::MAX,
                &mut out,
                10_000_000,
            )
        {
            return Err("Daily archive too large".into());
        }
    }
    out.sort_unstable_by_key(|x| x.id);
    out.dedup_by_key(|x| x.id);
    // the study's lost trades: half of one minute in 200
    #[cfg(test)]
    if std::env::var_os("GP_HOLES").is_some() {
        out.retain(|x| x.time / MIN * 7919 % 200 != 0 || x.id % 2 == 0);
    }
    Ok(out)
}
fn cents(p: f64) -> f64 {
    (p * 100.).round() / 100.
}
fn read_bars(tf: Timeframe, k: u64, now: u64) -> Result<Vec<HtfBar>, String> {
    let path = candle_path(tf);
    if !path.exists() {
        return Ok(vec![]);
    }
    let b = fs::read(path).map_err(|e| e.to_string())?;
    let bad = "Invalid candle cache";
    let raw = match b.get(..4) {
        Some(b"VXK2") => true,
        Some(b"VXK1") => false,
        _ => return Err(bad.into()),
    };
    let num = |i: usize| -> Result<f64, String> {
        Ok(f64::from_le_bytes(
            b.get(i..i + 8).ok_or(bad)?.try_into().unwrap(),
        ))
    };
    let saved = num(4)?;
    let count = u32::from_le_bytes(b.get(12..16).ok_or(bad)?.try_into().unwrap());
    let mut rows = vec![];
    let mut i = 16;
    for _ in 0..count {
        let t = u64::from_le_bytes(b.get(i..i + 8).ok_or(bad)?.try_into().unwrap());
        let off = if t >= convert::binance_bars_from() {
            convert::offset_at(convert::bar_level_time(t, tf)) - if raw { 0. } else { saved }
        } else {
            0.
        };
        let x = |j: usize| num(i + j).map(|p| cents(p + off));
        let tag = *b.get(i + 40).ok_or(bad)?;
        if tag > 1 {
            return Err(bad.into());
        }
        let a = HtfBar {
            time: t as i64,
            open: x(8)?,
            high: x(16)?,
            low: x(24)?,
            close: x(32)?,
            volume: num(i + 41)? + if tag == 1 { num(i + 49)? } else { 0. },
        };
        if t.saturating_add(k * MIN) <= now
            && !convert::cfd_bar_closed(t, tf)
            && a.low <= a.open.min(a.close)
            && a.high >= a.open.max(a.close)
        {
            rows.push(a)
        }
        i += 49 + 8 * tag as usize;
    }
    Ok(rows)
}
fn corners(bar: &HtfBar) -> [Price; 4] {
    [bar.open, bar.high, bar.low, bar.close].map(Price::from_f64)
}
fn frame(bar: HtfBar, trade: Option<TradeAggregate>) -> IndicatorFrame {
    IndicatorFrame {
        gold_flow: None,
        gold_levels: None,
        gold_setup: [0.; 6],
        venue: [0.; 2],
        index: 0,
        time: bar.time,
        basis: TimeOrTick::Time,
        instrument: InstrumentContext {
            key: KEY,
            min_tick: Some(0.01),
            asset: 1,
        },
        chart: ChartFrame {
            open: Some(bar.open),
            high: Some(bar.high),
            low: Some(bar.low),
            close: Some(bar.close),
            volume: Some(bar.volume),
            directional_volume_available: false,
            buy_qty: 0.,
            sell_qty: 0.,
            trade,
        },
        open_interest: None,
        series_inputs: Arc::from([]),
        context: None,
    }
}
#[derive(Default)]
struct Stats {
    n: usize,
    tp: usize,
    sl: usize,
    win: usize,
    net: f64,
    touch: [usize; 4],
}
struct Event {
    start: i64,
    side: i32,
    id: usize,
    reason: String,
    net: f64,
    touch: usize,
}
impl Stats {
    fn add(&mut self, e: &Event) {
        self.n += 1;
        // a TP once TP1 is touched; an SL only when the stop came before TP1
        self.tp += usize::from(e.touch > 0);
        self.sl += usize::from(e.touch == 0 && e.reason == "SL");
        self.win += usize::from(e.touch > 0);
        self.net += e.net;
        for n in self.touch.iter_mut().take(e.touch) {
            *n += 1
        }
    }
    fn display(&self) -> String {
        if self.n == 0 {
            return "No closed trades".into();
        }
        format!(
            "{}  ·  TP {} / SL {} / Time {}  ·  Win {} ({:.1}%)  ·  {:+.2}R",
            self.n,
            self.tp,
            self.sl,
            self.n - self.tp - self.sl,
            self.win,
            100. * self.win as f64 / self.n as f64,
            self.net
        )
    }
}
fn parse(msg: &str) -> Option<Event> {
    let mut a = msg.split('|');
    let id = a.next()?.parse::<usize>().ok()?;
    if id >= 9 {
        return None;
    }
    Some(Event {
        id,
        start: a.next()?.parse().ok()?,
        side: a.next()?.parse().ok()?,
        reason: a.next()?.to_owned(),
        net: a.next()?.parse().ok()?,
        touch: a.next()?.parse().ok()?,
    })
}
type Bars = BTreeMap<i64, HtfBar>;
fn aggregate(base: &Bars, k: u64) -> Bars {
    let mut rows = Bars::new();
    let dt = (k * MIN) as i64;
    for a in base.values() {
        let t = a.time / dt * dt;
        rows.entry(t)
            .and_modify(|x| {
                x.high = x.high.max(a.high);
                x.low = x.low.min(a.low);
                x.close = a.close;
                x.volume += a.volume
            })
            .or_insert(HtfBar { time: t, ..*a });
    }
    rows
}
// Tap each close in the offline copy only. Separate call sites preserve simultaneous closes.
fn replay_source() -> Result<String, String> {
    let marker = "            array.set(won,id,";
    if SOURCE.matches(marker).count() != 1 {
        return Err("Unknown Gold Plans version".into());
    }
    let mut code = String::from(
        "            string eventText = str.tostring(id)+\"|\"+str.tostring(start)+\"|\"+str.tostring(pos)+\"|\"+why+\"|\"+str.tostring(net,\"#.########\")+\"|\"+str.tostring(touched)\n",
    );
    for id in 0..9 {
        code +=
            &format!("            if id=={id}\n                alert(eventText,alert.freq_all)\n");
    }
    Ok(SOURCE.replace(marker, &(code + marker)))
}
/// The other venues' trades (oz, on Binance's level) of a day, by time.
type Venues<'a> = &'a dyn Fn(u64) -> Vec<AggTrade>;
const DAY: u64 = 86_400_000;
/// What the app holds of them: about the last two weeks, the days before are Binance's alone.
fn stored(day: u64) -> Vec<AggTrade> {
    let quote = exchange::unit::qty::volume_size_unit() == exchange::SizeUnit::Quote;
    crate::gold_venues::load(day * DAY, (day + 1) * DAY - 1, 0)
        .into_iter()
        .map(|t| {
            let price = t.price.to_f64();
            AggTrade {
                id: 0,
                time: t.time.as_u64(),
                price,
                qty: t.qty.to_f64() / if quote { price } else { 1. },
                is_sell: t.is_sell,
            }
        })
        .collect()
}
fn calculate(venues: Venues) -> Result<Vec<String>, String> {
    let now = UnixMs::now().as_u64();
    let mut minute = Bars::new();
    let cached: Bars = read_bars(Timeframe::M1, 1, now)?
        .into_iter()
        .map(|a| (a.time, a))
        .collect();
    let mut merged_from: Option<u64> = None;
    let step = PriceStep {
        units: Price::from_f64(0.01).units,
    };
    let mut setups = BTreeMap::new();
    let mut wicks = BTreeMap::new();
    let mut native = GoldHistoryState::default();
    let mut missing = 0;
    for files in days().values() {
        let tape = read_day(files)?;
        let others = tape.first().map_or_else(Vec::new, |t| venues(t.time / DAY));
        if let Some(first) = others.first() {
            merged_from.get_or_insert(first.time);
        }
        for group in tape.chunk_by(|a, b| a.time / (5 * MIN) == b.time / (5 * MIN)) {
            let mut five = KlineTrades::new();
            for ticks in group.chunk_by(|a, b| a.time / MIN == b.time / MIN) {
                let first = ticks[0];
                let last = ticks[ticks.len() - 1];
                let time = first.time / MIN * MIN;
                if time + MIN > now || convert::cfd_closed(time) {
                    continue;
                }
                let whole = last.id - first.id + 1 == ticks.len() as u64;
                let range = others.partition_point(|t| t.time < time)
                    ..others.partition_point(|t| t.time < time + MIN);
                // a hole in Binance's trades: the other venues' flow stands in
                if !whole && range.is_empty() {
                    missing += 1;
                    continue;
                }
                let off = convert::offset_at(time + MIN - 1);
                let mut fp = KlineTrades::new();
                let mut lo = f64::INFINITY;
                let mut hi = f64::NEG_INFINITY;
                for x in ticks {
                    let px = cents(x.price + off);
                    lo = lo.min(px);
                    hi = hi.max(px);
                }
                let mut tr = TradeAggregate::default();
                for x in ticks {
                    let px = cents(x.price + off);
                    if x.is_sell {
                        tr.sell_qty += x.qty;
                        tr.sell_count += 1
                    } else {
                        tr.buy_qty += x.qty;
                        tr.buy_count += 1
                    }
                    fp.add_exact_trade_in(
                        &Trade {
                            aggregate_id: x.id,
                            time: UnixMs(x.time),
                            is_sell: x.is_sell,
                            price: Price::from_f64(px),
                            qty: Qty::from_f64(x.qty),
                        },
                        false,
                    )
                }
                let mut bar = HtfBar {
                    time: time as i64,
                    open: cents(first.price + off),
                    high: hi,
                    low: lo,
                    close: cents(last.price + off),
                    volume: tr.buy_qty + tr.sell_qty,
                };
                if !whole {
                    // the candle as cached, or as far as every venue's trades reach
                    bar = cached.get(&bar.time).copied().unwrap_or_else(|| {
                        let prices = || others[range.clone()].iter().map(|x| cents(x.price + off));
                        HtfBar {
                            high: prices().fold(bar.high, f64::max),
                            low: prices().fold(bar.low, f64::min),
                            ..bar
                        }
                    });
                }
                for x in &others[range] {
                    let px = cents(x.price + off).clamp(bar.low, bar.high);
                    fp.add_venue_trade(
                        &Trade {
                            aggregate_id: 0,
                            time: UnixMs(x.time),
                            is_sell: x.is_sell,
                            price: Price::from_f64(px),
                            qty: Qty::from_f64(x.qty),
                        },
                        step,
                    )
                }
                minute.insert(bar.time, bar);
                tr.wick = fp.wick_flow();
                five.merge_exact_trades(&fp);
                let mut f = frame(bar, Some(tr));
                f.gold_levels = Some(fp.gold_levels());
                f.gold_flow = fp.gold_flow(corners(&bar), true).map(Arc::new);
                native.feed(&mut f);
                gold_live::recall(&mut f, MIN);
                if let Some(tr) = f.chart.trade {
                    setups.insert(bar.time, (tr, f.gold_setup));
                }
            }
            let start = (group[0].time / (5 * MIN) * (5 * MIN)) as i64;
            let mut bars = minute
                .range(start..start + 5 * MIN as i64)
                .map(|(_, bar)| *bar);
            let wick = bars
                .next()
                .and_then(|first| {
                    let bar = bars.fold(first, |a, b| HtfBar {
                        high: a.high.max(b.high),
                        low: a.low.min(b.low),
                        close: b.close,
                        ..a
                    });
                    five.gold_flow(corners(&bar), false)
                })
                .map_or_else(|| five.wick_flow(), |flow| flow.trade.wick);
            let blank = HtfBar {
                time: start,
                open: 0.,
                high: 0.,
                low: 0.,
                close: 0.,
                volume: 0.,
            };
            let mut f = frame(
                blank,
                Some(TradeAggregate {
                    wick,
                    ..Default::default()
                }),
            );
            gold_live::recall(&mut f, 5 * MIN);
            let wick = f.chart.trade.map_or(wick, |t| t.wick);
            if wick[7] == Some(1.) {
                wicks.insert(start, wick);
            }
        }
        std::thread::yield_now();
    }
    for (time, a) in cached {
        minute.entry(time).or_insert(a);
    }
    let mut inputs = Vec::new();
    for (k, tf) in FRAMES {
        let mut bars = aggregate(&minute, k);
        // Never replace a real higher-timeframe candle with a partial minute roll-up.
        if k > 1 {
            let mut counts = BTreeMap::<i64, u64>::new();
            for t in minute.keys() {
                *counts
                    .entry(*t / (k * MIN) as i64 * (k * MIN) as i64)
                    .or_default() += 1;
            }
            bars.retain(|t, _| counts[t] == k);
            for a in read_bars(tf, k, now)? {
                bars.insert(a.time, a);
            }
        }
        if k > 1 {
            htf::set_bars_quiet(KEY, k * MIN, bars.values().copied().collect())
        }
        if k <= 15 {
            inputs.push((k, bars))
        }
    }
    let mut events = vec![];
    let code = replay_source()?;
    let mut ranges = vec![];
    for (k, bars) in inputs {
        if bars.len() < 2 {
            continue;
        }
        let src = indicator_engine::compile(&code, "gold-plans-flow.ind")
            .map_err(|e| format!("{:?}", e.first()))?;
        let cfg = IndicatorConfig::default()
            .with("in0", InputValue::Bool(k == 5))
            .with("in1", InputValue::Bool(k == 5))
            .with("in2", InputValue::Bool(k == 15))
            .with("in12", InputValue::Bool(false))
            .with("in15", InputValue::Bool(false));
        let mut inst = src
            .instantiate_with_limits(cfg, indicator_engine::RuntimeLimits::untrusted())
            .map_err(|e| format!("{e}"))?;
        let end = *bars.keys().next_back().unwrap();
        let ctx = Arc::new(ChartContext {
            ticker: "XAUUSD_CFD".into(),
            exchange: "BinanceLinear".into(),
            interval_ms: k * MIN,
            last_index: bars.len() - 1,
            last_time: end,
            ..Default::default()
        });
        ranges.push(format!("M{k} {}", bars.len()));
        let mut gap = 0;
        let mut prev = None;
        for (idx, bar) in bars.values().enumerate() {
            let t = bar.time;
            if let Some(pt) = prev {
                let step = (k * MIN) as i64;
                if ((pt + step)..t)
                    .step_by(step as usize)
                    .any(|ts| !convert::cfd_closed(ts as u64))
                {
                    gap = t;
                }
            }
            prev = Some(t);
            let mut f = frame(*bar, None);
            f.index = idx;
            f.context = Some(ctx.clone());
            if k == 1
                && let Some((tr, v)) = setups.get(&t)
            {
                f.chart.trade = Some(*tr);
                f.gold_setup = *v
            }
            if k == 5
                && let Some(wick) = wicks.get(&t)
            {
                f.chart.trade = Some(TradeAggregate {
                    wick: *wick,
                    ..Default::default()
                })
            }
            let output = inst
                .evaluate_closed(f)
                .map_err(|e| format!("M{k} bar {idx}: {e}"))?;
            for msg in output.alerts.iter() {
                let e =
                    parse(&msg.message).ok_or_else(|| format!("Invalid close {}", msg.message))?;
                if e.start >= gap {
                    events.push(e)
                } else {
                    missing += 1
                }
            }
        }
    }
    if ranges.is_empty() {
        return Err("No cached XAUUSD CFD bars".into());
    }
    let mut stats: [Stats; 9] = Default::default();
    let mut all = Stats::default();
    let mut live = Stats::default();
    let seen_live = |start: i64| {
        [MIN, 5 * MIN]
            .into_iter()
            .any(|k| gold_live::is_live(k, start - k as i64))
    };
    let mut seen = HashSet::new();
    let mut audit =
        String::from("entry_ms,engine,side,reason,net_R,highest_touch,include_unique\n");
    events.sort_by_key(|e| (e.start, e.id));
    for e in &events {
        stats[e.id].add(e);
        let unique = seen.insert((e.start, e.side));
        audit += &format!(
            "{},{},{},{},{:.8},{},{}\n",
            e.start, NAMES[e.id], e.side, e.reason, e.net, e.touch, unique
        );
        if unique {
            all.add(e);
            if seen_live(e.start) {
                live.add(e)
            }
        }
    }
    fs::create_dir_all(folder()).map_err(|e| e.to_string())?;
    save_setups(&setups).map_err(|e| e.to_string())?;
    let path = folder().join("long-history-trades.csv");
    let temp = path.with_extension(format!("{}.tmp", std::process::id()));
    fs::write(&temp, audit)
        .and_then(|_| fs::rename(temp, path))
        .map_err(|e| e.to_string())?;
    let date = |t: &i64| UnixMs(*t as u64).format_utc("%d/%m/%y").unwrap_or_default();
    let range = if let (Some(a), Some(b)) = (setups.keys().next(), setups.keys().next_back()) {
        format!("{}–{}  ·  {} M1 flow", date(a), date(b), setups.len())
    } else {
        "No M1 Footprint".into()
    };
    let mut lines = vec![
        format!("CACHE  ·  {range}  ·  defaults $0.35/oz"),
        format!(
            "Unique  {}  ·  shared {}",
            all.display(),
            events.len() - all.n
        ),
    ];
    for (id, s) in stats.iter().enumerate() {
        let mut text = s.display();
        if s.n > 0 {
            text += "   ·   ";
            for j in 0..[3, 3, 3, 2, 2, 1, 4, 1, 1][id] {
                text += &format!("TP{} {} ", j + 1, s.touch[j]);
            }
        }
        lines.push(text)
    }
    lines[0] += &merged_from.map_or_else(
        || "  ·  Binance flow".to_owned(),
        |t| format!("  ·  merged flow from {}", date(&(t as i64))),
    );
    lines.push(format!(
        "{} · M5 flow {} · skipped {} · TP = TP1 touched · TP1–4 = touched",
        ranges.join(" / "),
        wicks.len(),
        missing
    ));
    lines.push(gold_live::since().map_or_else(
        || "LIVE  ·  recorded from the next closed bar on".into(),
        |t| format!("LIVE as seen since {}  ·  {}", date(&t), live.display()),
    ));
    Ok(lines)
}
static REPORT: OnceLock<Mutex<(Vec<String>, Option<Instant>, bool)>> = OnceLock::new();
fn publish(lines: Vec<String>) {
    if let Some(r) = REPORT.get()
        && let Ok(mut g) = r.lock()
    {
        g.0 = lines
    }
}
fn update(force: bool) -> Result<(), String> {
    let fingerprint = fingerprint();
    if !force && let Ok(s) = fs::read_to_string(snapshot()) {
        let mut it = s.lines();
        let key = it.next();
        let lines: Vec<_> = it.map(str::to_owned).collect();
        if lines.len() == 13 {
            publish_setups();
            if key == Some(&fingerprint) {
                publish(lines);
                return Ok(());
            }
            let mut cached = lines;
            cached[0] += "  ·  refreshing";
            publish(cached)
        }
    }
    let mut lines = calculate(&stored)?;
    lines[0] += &format!(
        " · {} UTC",
        UnixMs::now().format_utc("%d/%m %H:%M").unwrap_or_default()
    );
    fs::create_dir_all(folder()).map_err(|e| e.to_string())?;
    let tmp = snapshot().with_extension(format!("{}.tmp", std::process::id()));
    fs::write(&tmp, format!("{fingerprint}\n{}", lines.join("\n"))).map_err(|e| e.to_string())?;
    fs::rename(tmp, snapshot()).map_err(|e| e.to_string())?;
    publish_setups();
    publish(lines);
    Ok(())
}
pub fn build() -> Result<(), String> {
    crate::gold_archive::fill(usize::MAX);
    update(true)
}
fn report() -> Vec<String> {
    let lock = REPORT
        .get_or_init(|| Mutex::new((vec!["CACHE · Reading local history…".into()], None, false)));
    let Ok(mut g) = lock.lock() else {
        return vec![];
    };
    if !g.2 && g.1.is_none_or(|t| t.elapsed() >= Duration::from_secs(300)) {
        g.2 = true;
        if std::thread::Builder::new()
            .name("gold-history".into())
            .stack_size(8 * 1024 * 1024)
            .spawn(|| {
                let done = std::panic::catch_unwind(|| {
                    // the newest two weeks first, so stats show quickly, then the rest
                    let first = update(false);
                    let mut done = first;
                    for batch in [14, usize::MAX] {
                        if crate::gold_archive::fill(batch) > 0 {
                            done = update(false);
                        }
                    }
                    done
                })
                .unwrap_or_else(|_| Err("Worker stopped".into()));
                if let Ok(mut g) = lock.lock() {
                    if let Err(e) = done {
                        log::warn!("Gold archive: {e}");
                        g.0[0] = "CACHE · Update failed / incomplete · retry in 5 min".into();
                    }
                    g.1 = Some(Instant::now());
                    g.2 = false;
                }
            })
            .is_err()
        {
            g.2 = false;
            g.1 = Some(Instant::now());
        }
    }
    let mut rows = g.0.clone();
    if let (Some(first), Some(note)) = (rows.first_mut(), crate::gold_archive::progress()) {
        *first += &format!("  ·  {note}");
    }
    rows
}
/// Starts or refreshes the replay when it is due.
pub fn keep_ready() {
    report();
}
pub fn decorate(table: &DrawTable) -> Option<DrawTable> {
    let base = table
        .cells
        .iter()
        .find(|x| x.text == "Gold Plans · Cache history" && x.columns == 11)?;
    let rows = report();
    let extra = rows.len().checked_sub(1)?;
    let mut t = table.clone();
    let shift = |r: usize| if r > base.row { r + extra } else { r };
    t.rows += extra;
    t.scroll = t.scroll.map(|(a, b, n)| (shift(a), shift(b), n));
    for (a, b) in &mut t.collapse {
        *a = shift(*a);
        if *b >= base.row {
            *b += extra
        }
    }
    t.cells.retain(|c| c.row != base.row);
    for c in &mut t.cells {
        c.row = shift(c.row)
    }
    for (i, text) in rows.into_iter().enumerate() {
        let mut cell = base.clone();
        cell.row += i;
        cell.text = text;
        if (2..11).contains(&i) {
            let mut name = cell.clone();
            name.columns = 2;
            name.text = NAMES[i - 2].to_owned();
            t.cells.push(name);
            cell.column = 2;
            cell.columns = 9;
            if cell.text.contains("·  -") {
                cell.text_color = Some(indicator_engine::Color(0xffff8188))
            } else if cell.text.contains("·  +") {
                cell.text_color = Some(indicator_engine::Color(0xff4cd3bb))
            }
        }
        t.cells.push(cell)
    }
    Some(t)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn closed_stats() {
        let mut s = Stats::default();
        for code in [
            "6|120000|1|SL|-1|3",
            "6|60000|-1|TIME|0.2|0",
            "6|240000|1|TP|4|4",
        ] {
            s.add(&parse(code).unwrap())
        }
        assert_eq!(s.touch, [2, 2, 2, 1]);
        assert_eq!((s.win, s.sl, s.tp), (2, 0, 2));
        assert!(s.display().contains("66.7%"));
        assert!(parse("9|0|1|SL|-1|0").is_none())
    }
    /// Gold Plans on Binance's flow against the merged flow (Gate, Bitget, OKX, Bybit) and
    /// against the same merged volume with every other-venue side drawn at random, over the
    /// days in VAYNEX_GP_VENUES (`<venue>/<day>.bin`: time u64, price f64, oz f32, sell u8).
    /// Run with VAYNEX_DATA_PATH on a folder of its own; one variant per process (GP_VARIANT).
    #[test]
    #[ignore]
    fn merged_flow_study() {
        let root = PathBuf::from(std::env::var("VAYNEX_GP_VENUES").unwrap());
        let variant = std::env::var("GP_VARIANT").unwrap();
        let seed: u64 = variant
            .strip_prefix("random")
            .map_or(0, |s| s.parse().unwrap());
        let load = |day: u64| -> Vec<AggTrade> {
            let own: BTreeMap<u64, f64> = {
                let date = UnixMs(day * DAY).format_utc("%Y-%m-%d").unwrap();
                let files = days().remove(&date).unwrap_or_default();
                read_day(&files)
                    .unwrap()
                    .iter()
                    .map(|t| (t.time / MIN, t.price))
                    .collect()
            };
            let mut out = Vec::new();
            for venue in ["gate", "bitget", "okx", "bybit"] {
                // one venue out for a third of the days, in turn
                let turn = ["gate", "bitget", "okx", "bybit"]
                    .iter()
                    .position(|v| *v == venue);
                if variant == "outage" && day % 3 == 0 && turn == Some((day / 3 % 4) as usize) {
                    continue;
                }
                let date = UnixMs(day * DAY).format_utc("%Y-%m-%d").unwrap();
                let bytes = fs::read(root.join(venue).join(format!("{date}.bin"))).unwrap();
                let rows: Vec<(u64, f64, f64, bool)> = bytes
                    .chunks_exact(21)
                    .map(|r| {
                        (
                            u64::from_le_bytes(r[..8].try_into().unwrap()),
                            f64::from_le_bytes(r[8..16].try_into().unwrap()),
                            f64::from(f32::from_le_bytes(r[16..20].try_into().unwrap())),
                            r[20] != 0,
                        )
                    })
                    .collect();
                let gaps: Vec<(u64, f64)> = rows
                    .chunk_by(|a, b| a.0 / MIN == b.0 / MIN)
                    .filter_map(|m| {
                        let last = m.last()?;
                        Some((last.0 / MIN, own.get(&(last.0 / MIN))? - last.1))
                    })
                    .collect();
                for minute in rows.chunk_by(|a, b| a.0 / MIN == b.0 / MIN) {
                    let m = minute[0].0 / MIN;
                    // only what was known then: the 30 minutes before
                    let a = gaps.partition_point(|g| g.0 + 30 < m);
                    let b = gaps.partition_point(|g| g.0 < m);
                    let mut near: Vec<f64> = gaps[a..b].iter().map(|g| g.1).collect();
                    if near.len() < 3 {
                        continue;
                    }
                    near.sort_by(f64::total_cmp);
                    let gap = near[near.len() / 2];
                    out.extend(minute.iter().map(|&(time, price, qty, is_sell)| AggTrade {
                        id: 0,
                        time,
                        price: price + gap,
                        qty,
                        is_sell,
                    }));
                }
            }
            out.sort_by_key(|t| t.time);
            if seed > 0 {
                let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ day;
                for t in &mut out {
                    x ^= x << 13;
                    x ^= x >> 7;
                    x ^= x << 17;
                    t.is_sell = x & 0x100 != 0;
                }
            }
            out
        };
        let lines = if variant == "binance" {
            calculate(&|_| Vec::new())
        } else {
            calculate(&load)
        };
        println!("{}", lines.unwrap().join("\n"));
        fs::copy(
            folder().join("long-history-trades.csv"),
            std::env::var("GP_OUT").unwrap(),
        )
        .unwrap();
    }
    /// Writes Binance's M1 bars of the archive as CSV (GP_OUT), for the zone studies.
    #[test]
    #[ignore]
    fn export_minutes() {
        use std::io::Write;
        let mut out =
            std::io::BufWriter::new(fs::File::create(std::env::var("GP_OUT").unwrap()).unwrap());
        for files in days().values() {
            for m in read_day(files)
                .unwrap()
                .chunk_by(|a, b| a.time / MIN == b.time / MIN)
            {
                let p = |f: fn(f64, f64) -> f64| m.iter().map(|t| t.price).reduce(f).unwrap();
                let oz: f64 = m.iter().map(|t| t.qty).sum();
                let buy: f64 = m.iter().filter(|t| !t.is_sell).map(|t| t.qty).sum();
                writeln!(
                    out,
                    "{},{},{},{},{},{oz},{buy}",
                    m[0].time / MIN * MIN,
                    m[0].price,
                    p(f64::max),
                    p(f64::min),
                    m[m.len() - 1].price
                )
                .unwrap();
            }
        }
    }
    #[test]
    fn compile_replay() {
        let src = replay_source().unwrap();
        assert!(indicator_engine::compile(&src, "gold-plans-flow.ind").is_ok());
    }
}
