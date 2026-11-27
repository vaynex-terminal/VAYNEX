//! The candles of each chart (market + time frame) on disk, so a chart opens painted from the
//! cache at once and then only tops up the bars since it was saved (TradingView does the same).
//!
//! `kline_cache/<market>_<timeframe>.bin`: `VXK1`, the XAUUSD CFD offset when saved (f64), the
//! bar count (u32), then per bar time (u64), open / high / low / close (f64), and the volume
//! (u8 0 = total, 1 = buy / sell, then one or two f64). The newest bar of a chart is left out
//! (it was still forming). A cached XAUUSD CFD bar from Binance moves with the offset since.

use exchange::adapter::convert;
use exchange::unit::price::Price;
use exchange::unit::qty::Qty;
use exchange::{Kline, TickerInfo, Timeframe, Volume};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Mutex, OnceLock};

/// Bars kept per chart (a 1m chart: a little over two days).
const MAX_BARS: usize = 3000;
const MAGIC: &[u8; 4] = b"VXK1";

fn path(info: &TickerInfo, timeframe: Timeframe) -> PathBuf {
    let (symbol, _) = info.ticker.to_full_symbol_and_type();
    // the enum name: "1m" and "1M" are one file name on Windows
    let safe: String = format!("{:?}_{symbol}_{timeframe:?}", info.ticker.exchange)
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    data::data_path(Some("kline_cache")).join(format!("{safe}.bin"))
}

fn offset_now(info: &TickerInfo) -> f64 {
    if convert::is_convert(&info.ticker) {
        convert::offset()
    } else {
        0.0
    }
}

fn encode(info: &TickerInfo, klines: &[Kline]) -> Vec<u8> {
    let mut out = Vec::with_capacity(16 + klines.len() * 50);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&offset_now(info).to_le_bytes());
    out.extend_from_slice(&(klines.len() as u32).to_le_bytes());
    for k in klines {
        out.extend_from_slice(&k.time.as_u64().to_le_bytes());
        for p in [k.open, k.high, k.low, k.close] {
            out.extend_from_slice(&p.to_f64().to_le_bytes());
        }
        match k.volume {
            Volume::TotalOnly(q) => {
                out.push(0);
                out.extend_from_slice(&q.to_f64().to_le_bytes());
            }
            Volume::BuySell(b, s) => {
                out.push(1);
                out.extend_from_slice(&b.to_f64().to_le_bytes());
                out.extend_from_slice(&s.to_f64().to_le_bytes());
            }
        }
    }
    out
}

fn decode(info: &TickerInfo, bytes: &[u8]) -> Option<Vec<Kline>> {
    let f64_at = |at: &mut usize| -> Option<f64> {
        let v = f64::from_le_bytes(bytes.get(*at..*at + 8)?.try_into().ok()?);
        *at += 8;
        v.is_finite().then_some(v)
    };
    if bytes.get(0..4)? != MAGIC {
        return None;
    }
    let mut at = 4;
    let saved_offset = f64_at(&mut at)?;
    let count = u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?) as usize;
    at += 4;
    // a converted symbol's Binance bars move with the offset; its Dukascopy bars (before the
    // listing) do not
    let shift = offset_now(info) - saved_offset;
    let shift_from = convert::binance_bars_from();
    let tick = info.min_ticksize;
    let mut out = Vec::with_capacity(count.min(MAX_BARS));
    for _ in 0..count {
        let time = u64::from_le_bytes(bytes.get(at..at + 8)?.try_into().ok()?);
        at += 8;
        let by = if shift != 0.0 && time >= shift_from {
            shift
        } else {
            0.0
        };
        let mut price = || f64_at(&mut at).map(|p| Price::from_f64(p + by).round_to_min_tick(tick));
        let (open, high, low, close) = (price()?, price()?, price()?, price()?);
        let tag = *bytes.get(at)?;
        at += 1;
        let volume = match tag {
            0 => Volume::TotalOnly(Qty::from_f64(f64_at(&mut at)?)),
            1 => Volume::BuySell(
                Qty::from_f64(f64_at(&mut at)?),
                Qty::from_f64(f64_at(&mut at)?),
            ),
            _ => return None,
        };
        out.push(Kline {
            time: time.into(),
            open,
            high,
            low,
            close,
            volume,
        });
    }
    Some(out)
}

/// The forming bar of each chart as last seen (memory only): a chart opened again within the
/// same bar paints it at once instead of ending on the previous close.
fn forming() -> &'static Mutex<HashMap<PathBuf, Kline>> {
    static FORMING: OnceLock<Mutex<HashMap<PathBuf, Kline>>> = OnceLock::new();
    FORMING.get_or_init(Default::default)
}

/// The cached bars of a chart, oldest first.
pub fn load(info: &TickerInfo, timeframe: Timeframe) -> Option<Vec<Kline>> {
    let path = path(info, timeframe);
    let bytes = std::fs::read(&path).ok()?;
    let mut klines = decode(info, &bytes)?;
    let forming_open = exchange::UnixMs::now().floor_to(timeframe);
    if let Ok(map) = forming().lock()
        && let Some(bar) = map.get(&path)
        && bar.time == forming_open
        && klines.last().is_none_or(|last| last.time < bar.time)
    {
        klines.push(*bar);
    }
    (!klines.is_empty()).then_some(klines)
}

fn writer() -> &'static Mutex<Sender<(PathBuf, Vec<u8>)>> {
    static WRITER: OnceLock<Mutex<Sender<(PathBuf, Vec<u8>)>>> = OnceLock::new();
    WRITER.get_or_init(|| {
        let (tx, rx) = channel::<(PathBuf, Vec<u8>)>();
        let _ = std::thread::Builder::new()
            .name("vaynex-kline-cache".into())
            .spawn(move || {
                for (path, bytes) in rx {
                    if let Some(dir) = path.parent() {
                        let _ = std::fs::create_dir_all(dir);
                    }
                    let tmp = path.with_extension("tmp");
                    if std::fs::write(&tmp, &bytes)
                        .and_then(|()| std::fs::rename(&tmp, &path))
                        .is_err()
                    {
                        let _ = std::fs::remove_file(&tmp);
                    }
                }
            });
        Mutex::new(tx)
    })
}

/// Keep a chart's bars (all but the newest, which is still forming), in the background.
pub fn save(info: &TickerInfo, timeframe: Timeframe, klines: &[Kline]) {
    let Some((newest, closed)) = klines.split_last() else {
        return;
    };
    if let Ok(mut map) = forming().lock() {
        map.insert(path(info, timeframe), *newest);
    }
    if closed.is_empty() {
        return;
    }
    let closed = &closed[closed.len().saturating_sub(MAX_BARS)..];
    let bytes = encode(info, closed);
    if let Ok(tx) = writer().lock() {
        let _ = tx.send((path(info, timeframe), bytes));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use exchange::Ticker;
    use exchange::adapter::Exchange;

    #[test]
    fn round_trip() {
        let info = TickerInfo::new(
            Ticker::new("BTCUSDT", Exchange::BinanceLinear),
            0.1,
            0.001,
            None,
        );
        let klines = vec![
            Kline::new(
                1_790_000_000_000u64,
                100.1,
                101.0,
                99.9,
                100.5,
                Volume::TotalOnly(Qty::from_f64(3.5)),
                info.min_ticksize,
            ),
            Kline::new(
                1_790_000_060_000u64,
                100.5,
                102.0,
                100.0,
                101.7,
                Volume::BuySell(Qty::from_f64(1.0), Qty::from_f64(2.25)),
                info.min_ticksize,
            ),
        ];
        let back = decode(&info, &encode(&info, &klines)).unwrap();
        assert_eq!(back, klines);
        assert!(decode(&info, b"nope").is_none());
    }
}
