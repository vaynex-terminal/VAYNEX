//! "US100 CFD · VAYNEX Convert": Binance's QQQ perpetual (QQQUSDT) scaled onto the Nasdaq 100
//! cash level a broker's US100 / NAS100 / USTEC CFD shows.
//!
//! QQQ follows the Nasdaq 100 at about 1/41 of the index; the ratio drifts slowly (dividends,
//! fees, the perpetual's premium). It is calibrated live every 20 s against the Nasdaq 100 oracle
//! of Hyperliquid's xyz:XYZ100 market (the cash index, within about a point of ^NDX), smoothed
//! over about five minutes, and logged so past bars keep the ratio of their own time.
//! Measured over 8 days (Dec 2026): scaled QQQUSDT within ±9 points of ^NDX (5th-95th
//! percentile) during US cash hours, 5-minute returns correlating 0.988.
use super::Exchange;
use crate::{Kline, Price, Ticker, TickerInfo, Trade};
use std::sync::{
    OnceLock, RwLock,
    atomic::{AtomicU64, Ordering},
};

pub const SYMBOL: &str = "US100_CFD";
const SOURCE: &str = "QQQUSDT";
const DISPLAY: &str = "US100 CFD";
/// ^NDX / QQQUSDT measured 2026-12-14..22 (median of US cash-hour minutes).
const DEFAULT_RATIO: f64 = 41.01;
/// A sample this far from the default is a bad print (QQQ pays about 0.6 % a year).
const RATIO_BAND: f64 = 0.06;
const CALIBRATE_EVERY: std::time::Duration = std::time::Duration::from_secs(20);
const SMOOTHING: f64 = 1.0 / 15.0;
/// Binance lists QQQUSDT from 6 Apr 2026; before it the chart shows Dukascopy's Nasdaq 100 cash
/// index bars, already on the CFD level.
pub const LISTED_MS: u64 = 1_775_433_600_000; // 2026-04-06 00:00 UTC
const LIVE_MAX_AGE_MS: u64 = 60_000;
const LOG_EVERY_MS: u64 = 5 * 60_000;
/// About two index points.
const LOG_MOVE: f64 = 0.00001;
/// XYZ100 trades this many points under ^NDX on average in cash hours (seeding old days).
const XYZ_UNDER_INDEX: f64 = 12.0;

static RATIO_BITS: AtomicU64 = AtomicU64::new(0);
static LIVE_MS: AtomicU64 = AtomicU64::new(0);

pub fn ticker() -> Ticker {
    Ticker::new_with_display(SYMBOL, Exchange::BinanceLinear, Some(DISPLAY))
}
pub fn source_ticker() -> Ticker {
    Ticker::new(SOURCE, Exchange::BinanceLinear)
}
pub fn is_convert(ticker: &Ticker) -> bool {
    *ticker == self::ticker()
}
pub fn is_source(ticker: &Ticker) -> bool {
    *ticker == source_ticker()
}
pub fn is_convert_symbol(symbol: &str) -> bool {
    symbol == SYMBOL || symbol.eq_ignore_ascii_case(DISPLAY)
}

fn file(name: &str) -> Option<std::path::PathBuf> {
    Some(super::data_dir()?.join("market_data").join(name))
}

/// The ratio now applied: the live one, else the newest logged, else the measured default.
pub fn ratio() -> f64 {
    let bits = RATIO_BITS.load(Ordering::Relaxed);
    if bits != 0 {
        return f64::from_bits(bits);
    }
    log()
        .read()
        .ok()
        .and_then(|l| l.last().map(|e| e.1))
        .unwrap_or(DEFAULT_RATIO)
}

pub fn is_calibrated() -> bool {
    RATIO_BITS.load(Ordering::Relaxed) != 0
}

/// Whether the ratio came from a live sample in the last minute.
pub fn live_at(time_ms: u64) -> bool {
    let at = LIVE_MS.load(Ordering::Acquire);
    at != 0 && time_ms.abs_diff(at) <= LIVE_MAX_AGE_MS && !super::convert::cfd_closed(time_ms)
}

fn log() -> &'static RwLock<Vec<(u64, f64)>> {
    static LOG: OnceLock<RwLock<Vec<(u64, f64)>>> = OnceLock::new();
    LOG.get_or_init(|| {
        let text = file("us100_cfd_ratios.csv")
            .and_then(|f| std::fs::read_to_string(f).ok())
            .unwrap_or_default();
        RwLock::new(parse_log(&text))
    })
}

fn parse_log(text: &str) -> Vec<(u64, f64)> {
    let mut out: Vec<(u64, f64)> = text
        .lines()
        .filter_map(|l| {
            let (t, v) = l.split_once(',')?;
            let v = v.trim().parse::<f64>().ok()?;
            ((v - DEFAULT_RATIO).abs() / DEFAULT_RATIO < 0.1).then_some((t.trim().parse().ok()?, v))
        })
        .collect();
    out.sort_by_key(|e| e.0);
    out.dedup_by_key(|e| e.0);
    out
}

fn append(entries: &[(u64, f64)]) {
    let Some(f) = file("us100_cfd_ratios.csv") else {
        return;
    };
    if let Some(dir) = f.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    use std::io::Write;
    if let Ok(mut out) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(f)
    {
        for (t, v) in entries {
            let _ = writeln!(out, "{t},{v:.6}");
        }
    }
}

/// Noted every few minutes, sooner after a move: past prices are read back with the ratio they
/// were shown on, so one that is noted late moves them.
fn is_due(last: Option<(u64, f64)>, time: u64, value: f64) -> bool {
    last.is_none_or(|(t, v)| {
        time > t && (time - t >= LOG_EVERY_MS || (value - v).abs() / v >= LOG_MOVE)
    })
}

fn record(time: u64, value: f64) {
    let Ok(mut l) = log().write() else {
        return;
    };
    if !is_due(l.last().copied(), time, value) {
        return;
    }
    l.push((time, value));
    append(&[(time, value)]);
}

/// The ratio a CFD price of `time` carries, from the noted ones around it (see
/// `convert::level_in`).
pub fn ratio_at(time_ms: u64) -> f64 {
    let now = ratio();
    let Ok(l) = log().read() else {
        return now;
    };
    super::convert::level_in(&l, time_ms, (crate::clock::now_ms(), now))
}

fn scale(p: Price, ratio: f64, info: &TickerInfo) -> Price {
    Price::from_f64(p.to_f64() * ratio).round_to_min_tick(info.min_ticksize)
}
pub fn scale_price(p: Price, time_ms: u64, info: &TickerInfo) -> Price {
    scale(p, ratio_at(time_ms), info)
}
pub fn scale_kline(mut k: Kline, level_times: [u64; 3], info: &TickerInfo) -> Kline {
    let [open, middle, close] = level_times.map(ratio_at);
    k.open = scale(k.open, open, info);
    k.high = scale(k.high, middle, info);
    k.low = scale(k.low, middle, info);
    k.close = scale(k.close, close, info);
    super::convert::around_body(k)
}
pub fn scale_trades(info: &TickerInfo, trades: impl Iterator<Item = Trade>) -> Vec<Trade> {
    let mut last: Option<(u64, f64)> = None;
    trades
        .filter(|t| !super::convert::cfd_closed(t.time.as_u64()))
        .map(|mut t| {
            let minute = t.time.as_u64() / 60_000;
            let r = match last {
                Some((m, r)) if m == minute => r,
                _ => {
                    let r = ratio_at(t.time.as_u64());
                    last = Some((minute, r));
                    r
                }
            };
            t.price = scale(t.price, r, info);
            t
        })
        .collect()
}
/// Trades as they arrive, on the same ratio as the book.
pub fn scale_trades_now(info: &TickerInfo, trades: impl Iterator<Item = Trade>) -> Vec<Trade> {
    let r = ratio();
    trades
        .filter(|t| !super::convert::cfd_closed(t.time.as_u64()))
        .map(|mut t| {
            t.price = scale(t.price, r, info);
            t
        })
        .collect()
}

/// A CFD price scaled by `from`, as it is by `to`: through the source market's own price, so the
/// same order lands on the same price whatever the ratio was when it arrived.
pub fn relevel(p: Price, from: f64, to: f64, info: &TickerInfo) -> Price {
    // the CFD keeps its source's tick, far finer than one source tick times the ratio
    scale(scale(p, 1.0 / from, info), to, info)
}

/// `relevel` for a whole book (`Depth::ratio`).
pub fn relevel_depth(
    depth: &crate::depth::Depth,
    to: f64,
    info: &TickerInfo,
) -> crate::depth::Depth {
    let at = |p: Price| relevel(p, depth.ratio, to, info);
    crate::depth::Depth {
        bids: depth.bids.iter().map(|(p, q)| (at(*p), *q)).collect(),
        asks: depth.asks.iter().map(|(p, q)| (at(*p), *q)).collect(),
        complete: depth
            .complete
            .iter()
            .map(|&(lo, hi)| (at(lo), at(hi)))
            .collect(),
        shift: depth.shift,
        ratio: to,
    }
}

pub fn scale_depth(depth: &crate::depth::Depth, info: &TickerInfo) -> crate::depth::Depth {
    let r = ratio();
    crate::depth::Depth {
        bids: depth
            .bids
            .iter()
            .map(|(p, q)| (scale(*p, r, info), *q))
            .collect(),
        asks: depth
            .asks
            .iter()
            .map(|(p, q)| (scale(*p, r, info), *q))
            .collect(),
        complete: depth
            .complete
            .iter()
            .map(|&(lo, hi)| (scale(lo, r, info), scale(hi, r, info)))
            .collect(),
        shift: 0,
        ratio: r,
    }
}

fn next_ratio(previous: Option<f64>, sample: f64) -> f64 {
    match previous {
        Some(p) => p + (sample - p) * SMOOTHING,
        None => sample,
    }
}

async fn json(client: &reqwest::Client, req: reqwest::RequestBuilder) -> Option<serde_json::Value> {
    let _ = client;
    req.send()
        .await
        .ok()?
        .json::<serde_json::Value>()
        .await
        .ok()
}

/// XYZ100 oracle price from Hyperliquid's xyz dex (the Nasdaq 100 cash index).
fn xyz_oracle(reply: &serde_json::Value) -> Option<f64> {
    let meta = reply.get(0)?.get("universe")?.as_array()?;
    let ctxs = reply.get(1)?.as_array()?;
    let at = meta
        .iter()
        .position(|u| u.get("name").and_then(|n| n.as_str()) == Some("xyz:XYZ100"))?;
    ctxs.get(at)?.get("oraclePx")?.as_str()?.parse().ok()
}

fn book_mid(book: &serde_json::Value) -> Option<f64> {
    let num = |k: &str| book.get(k)?.as_str()?.parse::<f64>().ok();
    let (bid, ask) = (num("bidPrice")?, num("askPrice")?);
    (bid > 0.0 && ask >= bid).then_some((bid + ask) * 0.5)
}

/// Days before the live log: one ratio per UTC day from Hyperliquid's XYZ100 daily closes
/// (plus its usual gap to the index) against Binance's QQQUSDT daily closes.
async fn seed(client: &reqwest::Client) {
    let first = log().read().ok().and_then(|l| l.first().map(|e| e.0));
    if first.is_some_and(|t| t <= LISTED_MS + 86_400_000) {
        return;
    }
    let until = first.unwrap_or_else(crate::clock::now_ms);
    let hl = client.post("https://api.hyperliquid.xyz/info").json(
        &serde_json::json!({"type": "candleSnapshot", "req": {"coin": "xyz:XYZ100",
            "interval": "1d", "startTime": LISTED_MS, "endTime": until}}),
    );
    let bn = client.get(format!(
        "https://fapi.binance.com/fapi/v1/klines?symbol={SOURCE}&interval=1d&startTime={LISTED_MS}&limit=1000"
    ));
    let (Some(hl), Some(bn)) = (json(client, hl).await, json(client, bn).await) else {
        return;
    };
    let mut xyz = std::collections::HashMap::new();
    for c in hl.as_array().into_iter().flatten() {
        if let (Some(t), Some(close)) = (
            c.get("t").and_then(|v| v.as_u64()),
            c.get("c")
                .and_then(|v| v.as_str())
                .and_then(|s| s.parse::<f64>().ok()),
        ) {
            xyz.insert(t / 86_400_000, close);
        }
    }
    let mut seeded = Vec::new();
    for k in bn.as_array().into_iter().flatten() {
        let (Some(t), Some(close)) = (
            k.get(0).and_then(|v| v.as_u64()),
            k.get(4)
                .and_then(|v| v.as_str())
                .and_then(|s| s.parse::<f64>().ok()),
        ) else {
            continue;
        };
        // the day's close stands for the whole day: logged at the day's start
        if t >= until || close <= 0.0 {
            continue;
        }
        if let Some(x) = xyz.get(&(t / 86_400_000)) {
            let r = (x + XYZ_UNDER_INDEX) / close;
            if (r - DEFAULT_RATIO).abs() < RATIO_BAND * DEFAULT_RATIO {
                seeded.push((t, r));
            }
        }
    }
    if seeded.is_empty() {
        return;
    }
    if let Ok(mut l) = log().write() {
        l.extend(seeded.iter().copied());
        l.sort_by_key(|e| e.0);
        l.dedup_by_key(|e| e.0);
    }
    append(&seeded);
    log::info!("US100 CFD: {} daily ratios seeded", seeded.len());
}

/// Keeps the ratio live: every 20 s Hyperliquid's XYZ100 oracle against Binance's QQQUSDT mid.
pub fn start() {
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        let _ = std::thread::Builder::new()
            .name("vaynex-convert-us100".into())
            .spawn(|| {
                let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    return;
                };
                let client = reqwest::Client::builder()
                    .timeout(std::time::Duration::from_secs(10))
                    .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) VAYNEX")
                    .build()
                    .unwrap_or_default();
                // opened again shortly after: goes on from the ratio it had (one sample is several
                // points off)
                let last = log().read().ok().and_then(|l| Some(l.last()?.0));
                let mut take_direct =
                    !super::convert::is_recent_level(last, crate::clock::now_ms());
                runtime.block_on(seed(&client));
                loop {
                    let now = crate::clock::now_ms();
                    if super::convert::cfd_closed(now) {
                        LIVE_MS.store(0, Ordering::Release);
                        take_direct = true;
                        std::thread::sleep(CALIBRATE_EVERY);
                        continue;
                    }
                    let (oracle, book) = runtime.block_on(async {
                        let o = client
                            .post("https://api.hyperliquid.xyz/info")
                            .json(&serde_json::json!({"type": "metaAndAssetCtxs", "dex": "xyz"}));
                        let b = client.get(format!(
                            "https://fapi.binance.com/fapi/v1/ticker/bookTicker?symbol={SOURCE}"
                        ));
                        futures::join!(json(&client, o), json(&client, b))
                    });
                    if let (Some(index), Some(mid)) =
                        (oracle.as_ref().and_then(xyz_oracle), book.as_ref().and_then(book_mid))
                    {
                        let sample = index / mid;
                        if (sample - DEFAULT_RATIO).abs() < RATIO_BAND * DEFAULT_RATIO {
                            let jump = take_direct && super::convert::may_jump(true);
                            let previous = (!jump).then(ratio);
                            let next = next_ratio(previous, sample);
                            if RATIO_BITS.load(Ordering::Relaxed) == 0 {
                                log::info!(
                                    "US100 CFD: live ratio {next:.4} (XYZ100 oracle {index}, QQQUSDT mid {mid})"
                                );
                            }
                            RATIO_BITS.store(next.to_bits(), Ordering::Relaxed);
                            LIVE_MS.store(now, Ordering::Release);
                            record(now, next);
                            take_direct = false;
                        }
                    }
                    std::thread::sleep(CALIBRATE_EVERY);
                }
            });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn log_lookup_and_parse() {
        let l = parse_log("3000,41.02\n1000,41.00\nbad\n2000,99\n");
        assert_eq!(l, vec![(1000, 41.0), (3000, 41.02)]);
        assert_eq!(next_ratio(None, 41.1), 41.1);
        assert!((next_ratio(Some(41.0), 41.15) - 41.01).abs() < 1e-9);
    }
    #[test]
    fn a_ratio_is_noted_when_due_or_moved() {
        assert!(is_due(None, 1_000, 41.0));
        assert!(!is_due(Some((1_000, 41.0)), 61_000, 41.0001));
        assert!(is_due(Some((1_000, 41.0)), 61_000, 41.004));
        assert!(is_due(Some((1_000, 41.0)), 301_000, 41.0));
    }
    #[test]
    fn oracle_reply() {
        let reply = serde_json::json!([
            {"universe": [{"name": "xyz:SP500"}, {"name": "xyz:XYZ100"}]},
            [{"oraclePx": "6900.1"}, {"oraclePx": "27838.0"}]
        ]);
        assert_eq!(xyz_oracle(&reply), Some(27838.0));
    }
}
