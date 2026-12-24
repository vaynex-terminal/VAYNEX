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
/// What the replay keeps of a minute: half a year of them (`IndicatorFrame`'s own form of it
/// takes twice the memory).
struct Minute {
    /// Bit i: `wick[i]` is a value.
    known: u16,
    wick: [f64; 12],
    qty: [f64; 2],
    counts: [u64; 2],
    /// None: no setup (most minutes).
    setup: Option<Box<[f64; 6]>>,
}
impl Minute {
    fn new(trade: &TradeAggregate, setup: [f64; 6]) -> Self {
        let mut known = 0;
        for (i, value) in trade.wick.iter().enumerate() {
            known |= u16::from(value.is_some()) << i;
        }
        Self {
            known,
            wick: trade.wick.map(Option::unwrap_or_default),
            qty: [trade.buy_qty, trade.sell_qty],
            counts: [trade.buy_count, trade.sell_count],
            setup: setup.iter().any(|v| *v != 0.).then(|| Box::new(setup)),
        }
    }
    fn trade(&self) -> TradeAggregate {
        TradeAggregate {
            wick: std::array::from_fn(|i| (self.known >> i & 1 == 1).then_some(self.wick[i])),
            buy_qty: self.qty[0],
            sell_qty: self.qty[1],
            buy_count: self.counts[0],
            sell_count: self.counts[1],
        }
    }
    fn setup(&self) -> [f64; 6] {
        self.setup.as_deref().copied().unwrap_or_default()
    }
}
fn save_setups(setups: &BTreeMap<i64, Minute>) -> std::io::Result<()> {
    let (Some(first), Some(last)) = (setups.keys().next(), setups.keys().next_back()) else {
        return Ok(());
    };
    // its own first days lack what came before, too
    let mut text = format!("{} {}\n", first + 6 * DAY as i64, last);
    for (time, minute) in setups {
        if let Some(setup) = &minute.setup {
            text += &time.to_string();
            for v in setup.iter() {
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
    crate::gold_venues::wanted(crate::gold_venues::Market::Gold).hash(&mut h);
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
            convert::price_level_times(t, tf)
                .map(|time| convert::offset_at(time) - if raw { 0. } else { saved })
        } else {
            [0.; 3]
        };
        let x = |j: usize, off: f64| num(i + j).map(|p| cents(p + off));
        let tag = *b.get(i + 40).ok_or(bad)?;
        if tag > 1 {
            return Err(bad.into());
        }
        let a = HtfBar {
            time: t as i64,
            open: x(8, off[0])?,
            high: x(16, off[1])?.max(x(8, off[0])?).max(x(32, off[2])?),
            low: x(24, off[1])?.min(x(8, off[0])?).min(x(32, off[2])?),
            close: x(32, off[2])?,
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
pub(crate) fn frame(bar: HtfBar, trade: Option<TradeAggregate>) -> IndicatorFrame {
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
    /// The highest net so far, and the deepest fall from one.
    peak: f64,
    drawdown: f64,
    /// Losses in a row: now and at most.
    losses: usize,
    most_losses: usize,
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
        self.peak = self.peak.max(self.net);
        self.drawdown = self.drawdown.max(self.peak - self.net);
        self.losses = if e.net < 0. { self.losses + 1 } else { 0 };
        self.most_losses = self.most_losses.max(self.losses);
        for n in self.touch.iter_mut().take(e.touch) {
            *n += 1
        }
    }
    fn display(&self) -> String {
        if self.n == 0 {
            return "No closed trades".into();
        }
        format!(
            "{}  ·  TP {} / SL {} / Time {}  ·  Win {} ({:.1}%)  ·  {:+.2}R  ·  DD {:.1}R / {}",
            self.n,
            self.tp,
            self.sl,
            self.n - self.tp - self.sl,
            self.win,
            100. * self.win as f64 / self.n as f64,
            self.net,
            self.drawdown,
            self.most_losses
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
    stored_in(day * DAY, (day + 1) * DAY - 1)
}
fn stored_in(from: u64, to: u64) -> Vec<AggTrade> {
    let quote = exchange::unit::qty::volume_size_unit() == exchange::SizeUnit::Quote;
    crate::gold_venues::load(crate::gold_venues::Market::Gold, from, to, 0)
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
/// The other venues' trades in `[from, to)`, as `stored`.
pub fn other_venues(from: u64, to: u64) -> Vec<AggTrade> {
    let mut trades = Vec::new();
    for day in from / DAY..=(to - 1) / DAY {
        trades.extend(stored_in(from.max(day * DAY), to.min((day + 1) * DAY) - 1));
    }
    trades
}

/// A closed minute of the market's own trades with the other venues' (all of `others` or more):
/// its candle, its footprint and its sums. None: a hole nobody's trades stand in for.
fn read_minute(
    ticks: &[AggTrade],
    others: &[AggTrade],
    cached: &Bars,
) -> Option<(HtfBar, KlineTrades, TradeAggregate)> {
    let step = PriceStep {
        units: Price::from_f64(0.01).units,
    };
    let (first, last) = (ticks.first()?, ticks.last()?);
    let time = first.time / MIN * MIN;
    let whole = last.id - first.id + 1 == ticks.len() as u64;
    let others = &others[others.partition_point(|t| t.time < time)
        ..others.partition_point(|t| t.time < time + MIN)];
    // a hole in Binance's trades: the other venues' flow stands in
    if !whole && others.is_empty() {
        return None;
    }
    let off = convert::offset_at(time + MIN - 1);
    let mut fp = KlineTrades::new();
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    let mut tr = TradeAggregate::default();
    for x in ticks {
        let px = cents(x.price + off);
        lo = lo.min(px);
        hi = hi.max(px);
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
            let prices = || others.iter().map(|x| cents(x.price + off));
            HtfBar {
                high: prices().fold(bar.high, f64::max),
                low: prices().fold(bar.low, f64::min),
                ..bar
            }
        });
    }
    for x in others {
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
    tr.wick = fp.wick_flow();
    Some((bar, fp, tr))
}
/// The minute as the plans are given it.
fn minute_frame(bar: HtfBar, fp: &KlineTrades, trade: TradeAggregate) -> IndicatorFrame {
    let mut f = frame(bar, Some(trade));
    f.gold_levels = Some(fp.gold_levels());
    f.gold_flow = fp.gold_flow(corners(&bar), true);
    f
}
/// The flow of five minutes from their merged footprint and candles.
fn five_wick(five: &KlineTrades, mut bars: impl Iterator<Item = HtfBar>) -> [Option<f64>; 12] {
    bars.next()
        .and_then(|first| {
            let bar = bars.fold(first, |a, b| HtfBar {
                high: a.high.max(b.high),
                low: a.low.min(b.low),
                close: b.close,
                ..a
            });
            five.gold_flow(corners(&bar), false)
        })
        .map_or_else(|| five.wick_flow(), |flow| flow.trade.wick)
}
fn five_frame(start: i64, trade: TradeAggregate) -> IndicatorFrame {
    let blank = HtfBar {
        time: start,
        open: 0.,
        high: 0.,
        low: 0.,
        close: 0.,
        volume: 0.,
    };
    frame(blank, Some(trade))
}

/// "2026-12-09" of a day since 1970.
fn day_name(day: u64) -> String {
    chrono::DateTime::from_timestamp_millis((day * DAY) as i64)
        .map(|t| t.format("%Y-%m-%d").to_string())
        .unwrap_or_default()
}

/// Whether the plans have been on a chart of this PC.
pub fn is_used() -> bool {
    static USED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    use std::sync::atomic::Ordering::Relaxed;
    if !USED.load(Relaxed) && (setups_file().exists() || folder().join("live").exists()) {
        USED.store(true, Relaxed);
    }
    USED.load(Relaxed)
}

/// Follows the plans' flow minute by minute, for the live record (`gold_watch`).
#[derive(Default)]
pub struct Follower {
    native: GoldHistoryState,
    five: Option<(u64, KlineTrades, Vec<HtfBar>, TradeAggregate)>,
    minutes: u32,
}

impl Follower {
    pub fn minutes(&self) -> u32 {
        self.minutes
    }

    pub fn is_cold(&self) -> bool {
        self.native.is_cold()
    }

    /// A past day (days since 1970) from the files.
    pub fn read_day(&mut self, day: u64) -> Result<(), String> {
        if let Some(files) = days().get(&day_name(day)) {
            self.read(&read_day(files)?, &stored(day));
        }
        Ok(())
    }

    /// Whole minutes, ascending; their other venues' trades with them.
    pub fn read(&mut self, trades: &[AggTrade], others: &[AggTrade]) {
        self.feed(trades, others, false);
    }

    /// A minute that has just closed: written down where no chart did so. How many bars were.
    pub fn note(&mut self, trades: &[AggTrade], others: &[AggTrade]) -> u32 {
        self.feed(trades, others, true)
    }

    fn feed(&mut self, trades: &[AggTrade], others: &[AggTrade], live: bool) -> u32 {
        let none = Bars::new();
        let mut kept = 0;
        for ticks in trades.chunk_by(|a, b| a.time / MIN == b.time / MIN) {
            let time = ticks[0].time / MIN * MIN;
            if convert::cfd_closed(time) {
                continue;
            }
            let Some((bar, fp, trade)) = read_minute(ticks, others, &none) else {
                continue;
            };
            let mut f = minute_frame(bar, &fp, trade);
            self.native.feed(&mut f);
            self.minutes += 1;
            if live {
                kept += u32::from(gold_live::note(&f, MIN));
            }
            let start = time / (5 * MIN) * (5 * MIN);
            if self.five.as_ref().is_none_or(|five| five.0 != start) {
                self.five = Some((start, KlineTrades::new(), vec![], TradeAggregate::default()));
            }
            let Some((_, five, bars, sums)) = self.five.as_mut() else {
                continue;
            };
            five.merge_exact_trades(&fp);
            bars.push(bar);
            if let Some(minute) = f.chart.trade {
                sums.buy_qty += minute.buy_qty;
                sums.sell_qty += minute.sell_qty;
                sums.buy_count += minute.buy_count;
                sums.sell_count += minute.sell_count;
            }
            if live && bars.len() == 5 {
                let trade = TradeAggregate {
                    wick: five_wick(five, bars.iter().copied()),
                    ..*sums
                };
                kept += u32::from(gold_live::note(&five_frame(start as i64, trade), 5 * MIN));
            }
        }
        kept
    }
}
fn calculate(venues: Venues) -> Result<Vec<String>, String> {
    let now = UnixMs::now().as_u64();
    let mut minute = Bars::new();
    let cached: Bars = read_bars(Timeframe::M1, 1, now)?
        .into_iter()
        .map(|a| (a.time, a))
        .collect();
    let mut merged_from: Option<u64> = None;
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
                let time = ticks[0].time / MIN * MIN;
                if time + MIN > now || convert::cfd_closed(time) {
                    continue;
                }
                let Some((bar, fp, tr)) = read_minute(ticks, &others, &cached) else {
                    missing += 1;
                    continue;
                };
                minute.insert(bar.time, bar);
                five.merge_exact_trades(&fp);
                let mut f = minute_frame(bar, &fp, tr);
                native.feed(&mut f);
                gold_live::recall(&mut f, MIN);
                if let Some(tr) = f.chart.trade {
                    setups.insert(bar.time, Minute::new(&tr, f.gold_setup));
                }
            }
            let start = (group[0].time / (5 * MIN) * (5 * MIN)) as i64;
            let bars = minute
                .range(start..start + 5 * MIN as i64)
                .map(|(_, bar)| *bar);
            let wick = five_wick(&five, bars);
            let mut f = five_frame(
                start,
                TradeAggregate {
                    wick,
                    ..Default::default()
                },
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
                && let Some(minute) = setups.get(&t)
            {
                f.chart.trade = Some(minute.trade());
                f.gold_setup = minute.setup()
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
    let mut nets = vec![0.];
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
            nets.push(all.net);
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
    lines.push(Curve::of(&nets).to_line());
    Ok(lines)
}
/// Lines of a finished report; the last one is the equity curve.
const LINES: usize = 14;
const CURVE_POINTS: usize = 240;

/// Net R after each trade of all plans, once each, in the order they were opened.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Curve {
    /// (trade, net R).
    pub points: Vec<(usize, f64)>,
    /// Trades at the top and the bottom of the deepest fall.
    pub fall: (usize, usize),
}

impl Curve {
    fn of(nets: &[f64]) -> Self {
        let (mut top, mut deepest, mut fall) = (0, 0., (0, 0));
        for (at, net) in nets.iter().enumerate() {
            if *net > nets[top] {
                top = at;
            }
            if nets[top] - net > deepest {
                deepest = nets[top] - net;
                fall = (top, at);
            }
        }
        let last = nets.len().saturating_sub(1);
        let step = nets.len().div_ceil(CURVE_POINTS).max(1);
        let points = nets
            .iter()
            .copied()
            .enumerate()
            .filter(|(at, _)| at % step == 0 || *at == last || *at == fall.0 || *at == fall.1)
            .collect();
        Self { points, fall }
    }

    fn to_line(&self) -> String {
        let points: Vec<_> = self
            .points
            .iter()
            .map(|(at, net)| format!("{at}:{net:.2}"))
            .collect();
        format!("CURVE|{}|{}|{}", self.fall.0, self.fall.1, points.join(";"))
    }

    fn parse(line: &str) -> Option<Self> {
        let mut parts = line.strip_prefix("CURVE|")?.split('|');
        let fall = (parts.next()?.parse().ok()?, parts.next()?.parse().ok()?);
        let points = parts
            .next()?
            .split(';')
            .map(|point| {
                let (at, net) = point.split_once(':')?;
                Some((at.parse().ok()?, net.parse().ok()?))
            })
            .collect::<Option<Vec<_>>>()?;
        (points.len() > 2).then_some(Self { points, fall })
    }
}

/// The cached history's equity curve, once it is counted.
pub fn curve() -> Option<Curve> {
    let report = REPORT.get()?.lock().ok()?;
    Curve::parse(report.0.get(LINES - 1)?)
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
        if lines.len() == LINES {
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
/// This thread's work (minutes of it when a new day came) gives way to the charts'.
fn rest_behind() {
    #[cfg(windows)]
    {
        const BELOW_NORMAL: i32 = -1;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetCurrentThread() -> isize;
            fn SetThreadPriority(thread: isize, priority: i32) -> i32;
        }
        // SAFETY: the pseudo handle of the calling thread is always valid
        if unsafe { SetThreadPriority(GetCurrentThread(), BELOW_NORMAL) } == 0 {
            log::debug!("gold history: thread priority not set");
        }
    }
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
                rest_behind();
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
/// The text the script leaves where the cached history's title goes.
const HISTORY_MARK: &str = "Gold Plans · Cache history";
/// First plan row of the record table (`gold-plans-flow.ind`), and the one of all plans.
const PLAN_ROW: usize = 2;
const ALL_ROW: usize = PLAN_ROW + NAMES.len();
/// Text of the cell the equity curve is drawn in: its lines give it its height.
pub const CURVE_CELL: &str = "\u{200b}\n\n\n\n\n";
/// Columns of the script's record table; the drawdown's comes after them.
const COLUMNS: usize = 10;

fn starts_with(table: &DrawTable, title: &str) -> bool {
    table
        .cells
        .iter()
        .any(|cell| cell.row == 0 && cell.column == 0 && cell.text.starts_with(title))
}

/// The signal log of Gold Plans.
pub fn is_log(table: &DrawTable) -> bool {
    starts_with(table, "◆ GOLD PLANS")
}

/// The record of its plans, which is drawn beside the log.
pub fn is_record(table: &DrawTable) -> bool {
    table.columns == COLUMNS && starts_with(table, "◆ PLANS")
}

/// Trades, TP / SL / Time, win rate, net, touched targets and drawdown of a stats line.
fn stat_columns(line: &str) -> Option<[String; 6]> {
    let mut parts = line.split('·').map(str::trim);
    let trades = parts.next()?.to_owned();
    let (counts, win, net) = (parts.next()?, parts.next()?, parts.next()?);
    let counts = counts
        .replace("TP ", "")
        .replace("SL ", "")
        .replace("Time ", "");
    let win = win.split(['(', ')']).nth(1)?.to_owned();
    let drawdown = parts.next()?.strip_prefix("DD ")?.to_owned();
    let touched = parts
        .next()
        .unwrap_or_default()
        .split_whitespace()
        .filter(|word| !word.starts_with("TP"))
        .collect::<Vec<_>>()
        .join(" / ");
    Some([trades, counts, win, net.to_owned(), touched, drawdown])
}

/// The record table with the cached history's columns filled in.
pub fn decorate(table: &DrawTable) -> Option<DrawTable> {
    if !is_record(table) || !table.cells.iter().any(|cell| cell.text == HISTORY_MARK) {
        return None;
    }
    Some(with_history(table, &report()))
}

fn with_history(table: &DrawTable, rows: &[String]) -> DrawTable {
    let mut t = table.clone();
    t.columns = COLUMNS + 1;
    for cell in &mut t.cells {
        if cell.columns > 1 && cell.column + cell.columns == COLUMNS {
            cell.columns += 1;
        }
    }
    let beside: Vec<_> = t
        .cells
        .iter()
        .filter(|cell| cell.column == COLUMNS - 1 && cell.columns == 1 && cell.row <= ALL_ROW)
        .cloned()
        .collect();
    for mut cell in beside {
        cell.column = COLUMNS;
        if cell.row == 1 {
            cell.text = "Max DD / losses in a row".into();
        }
        t.cells.push(cell);
    }
    let title = rows.first().map_or("", String::as_str);
    let mut heading = title.split("  ·  ").skip(1);
    let range = heading.next();
    let complete = rows.len() > ALL_ROW;
    let mut fill = |row: usize, line: &str| {
        let line = line.strip_prefix("Unique  ").unwrap_or(line);
        let columns = stat_columns(line);
        for cell in t.cells.iter_mut().filter(|c| c.row == row && c.column >= 5) {
            cell.text = match &columns {
                Some(columns) => columns[cell.column - 5].clone(),
                None if cell.column == 5 => "0".into(),
                None => "—".into(),
            };
            let color = match (&columns, cell.column) {
                (None, _) => 0xff8c95a7,
                (Some(columns), 8) if columns[3].starts_with('-') => 0xffff8188,
                (Some(_), 8) => 0xff4cd3bb,
                (Some(_), COLUMNS) => 0xffe8b06a,
                _ => 0xffdfe4ee,
            };
            cell.text_color = Some(indicator_engine::Color(color));
        }
    };
    if complete {
        for id in 0..NAMES.len() {
            fill(PLAN_ROW + id, &rows[2 + id]);
        }
        // all plans' touched targets are not counted
        fill(ALL_ROW, rows[1].split("  ·  shared").next().unwrap_or(""));
    }
    for cell in &mut t.cells {
        if cell.text == HISTORY_MARK {
            cell.text = match range.filter(|_| complete) {
                Some(range) => format!("ALL HISTORY  ·  {range}"),
                None => title.to_owned(),
            };
        }
    }
    if complete && let Some(base) = t.cells.iter().find(|c| c.row == ALL_ROW + 1).cloned() {
        let flow = heading.collect::<Vec<_>>().join("  ·  ");
        let curve = rows
            .get(LINES - 1)
            .and_then(|line| Curve::parse(line))
            .map(|_| CURVE_CELL.to_owned());
        for (n, text) in [Some(flow), rows.get(LINES - 2).cloned(), curve]
            .into_iter()
            .flatten()
            .enumerate()
        {
            let mut cell = base.clone();
            cell.row += n + 1;
            cell.text = text;
            for (_, end) in &mut t.collapse {
                *end = (*end).max(cell.row);
            }
            t.rows = t.rows.max(cell.row + 1);
            t.cells.push(cell);
        }
    }
    t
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
    #[test]
    fn drawdown_is_the_deepest_fall_from_a_top() {
        let mut stats = Stats::default();
        let mut nets = vec![0.];
        for (n, net) in [2., -1., 3., -1., -1., 0.5, -1., 4.]
            .into_iter()
            .enumerate()
        {
            let message = format!("6|{}|1|X|{net}|0", n * 60_000);
            stats.add(&parse(&message).unwrap());
            nets.push(stats.net);
        }
        assert_eq!((stats.drawdown, stats.most_losses), (2.5, 2));
        let curve = Curve::of(&nets);
        assert_eq!(curve.fall, (3, 7));
        assert_eq!(Curve::parse(&curve.to_line()), Some(curve));
        // a long record keeps its top and bottom
        let long: Vec<f64> = (0..5000).map(|n| f64::from(n % 997)).collect();
        let curve = Curve::of(&long);
        assert!(curve.points.len() < CURVE_POINTS + 4);
        assert!(curve.points.iter().any(|(at, _)| *at == curve.fall.1));
    }
    #[test]
    fn a_stats_line_fills_the_record_columns() {
        let line = "324  ·  TP 158 / SL 144 / Time 22  ·  Win 158 (48.8%)  ·  +46.14R  ·  DD 12.0R / 7   ·   TP1 158 TP2 89 ";
        assert_eq!(
            stat_columns(line).unwrap(),
            [
                "324",
                "158 / 144 / 22",
                "48.8%",
                "+46.14R",
                "158 / 89",
                "12.0R / 7"
            ]
        );
        assert!(stat_columns("No closed trades").is_none());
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
