use chrono::{DateTime, Datelike, Timelike};
use serde::{Deserialize, Deserializer};

pub(crate) fn stable_hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        hash.wrapping_mul(0x0000_0100_0000_01b3)
            .wrapping_add(u64::from(*byte))
    })
}

pub fn reorder_vec<T>(items: &mut Vec<T>, index: usize, target: usize) -> Option<()> {
    if index >= items.len() || target > items.len() {
        return None;
    }

    if target != index {
        let item = items.remove(index);
        items.insert(if index < target { target - 1 } else { target }, item);
    }

    Some(())
}

pub fn unique_name<'a>(
    proposed: &str,
    existing: impl Iterator<Item = &'a str>,
    max_chars: usize,
) -> String {
    let existing = existing.collect::<Vec<_>>();
    let proposed = proposed.trim();
    let mut name = proposed.chars().take(max_chars).collect::<String>();
    let mut suffix = 2;

    while existing.contains(&name.as_str()) {
        let ending = format!(" ({suffix})");
        let prefix = proposed
            .chars()
            .take(max_chars.saturating_sub(ending.len()))
            .collect::<String>();
        name = format!("{prefix}{ending}");
        suffix += 1;
    }

    name
}

pub fn ok_or_default<'a, T, D>(deserializer: D) -> Result<T, D::Error>
where
    T: Deserialize<'a> + Default,
    D: Deserializer<'a>,
{
    let v: serde_json::Value = Deserialize::deserialize(deserializer)?;
    Ok(T::deserialize(v).unwrap_or_default())
}

pub fn abbr_large_numbers(value: f64) -> String {
    let abs_value = value.abs();
    let sign = if value < 0.0 { "-" } else { "" };

    match abs_value {
        v if v >= 1_000_000_000.0 => {
            format!("{}{:.3}b", sign, v / 1_000_000_000.0)
        }
        v if v >= 1_000_000.0 => format!("{}{:.2}m", sign, v / 1_000_000.0),
        v if v >= 10_000.0 => format!("{}{:.1}k", sign, v / 1_000.0),
        v if v >= 1_000.0 => format!("{}{:.2}k", sign, v / 1_000.0),
        v if v >= 100.0 => format!("{}{:.0}", sign, v),
        v if v >= 10.0 => format!("{}{:.1}", sign, v),
        v if v >= 1.0 => format!("{}{:.2}", sign, v),
        v if v >= 0.001 => format!("{}{:.3}", sign, v),
        v if v >= 0.0001 => format!("{}{:.4}", sign, v),
        v if v >= 0.00001 => format!("{}{:.5}", sign, v),
        _ => {
            if abs_value == 0.0 {
                "0".to_string()
            } else {
                let s = format!("{}{:.3}", sign, abs_value);
                s.trim_end_matches('0').trim_end_matches('.').to_string()
            }
        }
    }
}

pub fn format_with_commas(num: f64) -> String {
    if num == 0.0 {
        return "0".to_string();
    }

    let abs_num = num.abs();
    let decimals = match abs_num {
        n if n >= 1000.0 => 0,
        n if n >= 100.0 => 1,
        n if n >= 10.0 => 2,
        _ => 3,
    };

    let is_negative = num < 0.0;

    if abs_num < 1000.0 {
        return format!(
            "{}{:.*}",
            if is_negative { "-" } else { "" },
            decimals,
            abs_num
        );
    }

    let s = format!("{:.*}", decimals, abs_num);

    let (integer_part, decimal_part) = match s.find('.') {
        Some(pos) => (&s[..pos], Some(&s[pos..])),
        None => (s.as_str(), None),
    };

    let mut result = {
        let num_commas = (integer_part.len() - 1) / 3;
        let decimal_len = decimal_part.map_or(0, str::len);

        String::with_capacity(
            usize::from(is_negative) + integer_part.len() + num_commas + decimal_len,
        )
    };

    if is_negative {
        result.push('-');
    }

    let digits_len = integer_part.len();
    for (i, ch) in integer_part.chars().enumerate() {
        result.push(ch);

        let pos_from_right = digits_len - i - 1;
        if i < digits_len - 1 && pos_from_right % 3 == 0 {
            result.push(',');
        }
    }

    if let Some(decimal) = decimal_part {
        result.push_str(decimal);
    }

    result
}

pub fn round_to_next_tick(value: f32, tick_size: f32, down: bool) -> f32 {
    if down {
        (value / tick_size).floor() * tick_size
    } else {
        (value / tick_size).ceil() * tick_size
    }
}

pub fn currency_abbr(price: f32) -> String {
    match price {
        p if p > 1_000_000_000.0 => format!("${:.2}b", p / 1_000_000_000.0),
        p if p > 1_000_000.0 => format!("${:.1}m", p / 1_000_000.0),
        p if p > 1000.0 => format!("${:.2}k", p / 1000.0),
        _ => format!("${:.2}", price),
    }
}

pub fn pct_change(change: f32) -> String {
    match change {
        c if c > 0.0 => format!("+{:.2}%", c),
        _ => format!("{:.2}%", change),
    }
}

pub fn format_duration_ms(diff_ms: u64) -> String {
    const DAY_MS: u64 = 86_400_000;
    const HOUR_MS: u64 = 3_600_000;
    const MINUTE_MS: u64 = 60_000;
    const SECOND_MS: u64 = 1_000;

    if diff_ms >= DAY_MS {
        let days = diff_ms / DAY_MS;
        let hours = (diff_ms % DAY_MS) / HOUR_MS;
        if hours > 0 {
            format!("{}d {}h", days, hours)
        } else {
            format!("{}d", days)
        }
    } else if diff_ms >= HOUR_MS {
        let hours = diff_ms / HOUR_MS;
        let mins = (diff_ms % HOUR_MS) / MINUTE_MS;
        if mins > 0 {
            format!("{}h {}m", hours, mins)
        } else {
            format!("{}h", hours)
        }
    } else if diff_ms >= MINUTE_MS {
        let mins = diff_ms / MINUTE_MS;
        let secs = (diff_ms % MINUTE_MS) / SECOND_MS;
        if secs > 0 {
            format!("{}m {}s", mins, secs)
        } else {
            format!("{}m", mins)
        }
    } else if diff_ms >= 5_000 {
        format!("{}s", diff_ms / SECOND_MS)
    } else {
        format!("{}ms", diff_ms)
    }
}

/// Round a positive value up to the nearest "nice" `1/2/5 * 10^k`.
pub fn round_125(v: f64) -> f64 {
    if !v.is_finite() || v <= 0.0 {
        return 1.0;
    }

    let base = 10.0f64.powf(v.log10().floor());
    let fraction = v / base;
    let mult = if fraction <= 1.0 {
        1.0
    } else if fraction <= 2.0 {
        2.0
    } else if fraction <= 5.0 {
        5.0
    } else {
        10.0
    };
    mult * base
}

pub fn reset_to_start_of_day_utc(dt: DateTime<chrono::Utc>) -> DateTime<chrono::Utc> {
    dt.with_hour(0)
        .unwrap_or(dt)
        .with_minute(0)
        .unwrap_or(dt)
        .with_second(0)
        .unwrap_or(dt)
        .with_nanosecond(0)
        .unwrap_or(dt)
}

pub fn reset_to_start_of_month_utc(dt: DateTime<chrono::Utc>) -> DateTime<chrono::Utc> {
    reset_to_start_of_day_utc(dt.with_day(1).unwrap_or(dt))
}

pub fn reset_to_start_of_year_utc(dt: DateTime<chrono::Utc>) -> DateTime<chrono::Utc> {
    reset_to_start_of_month_utc(dt.with_month(1).unwrap_or(dt))
}

/// Compact relative timestamp for the metadata freshness label.
/// Future-dated stamps clamp to "just now".
pub fn relative_time_label(updated: chrono::DateTime<chrono::Utc>) -> String {
    let elapsed = chrono::Utc::now()
        .signed_duration_since(updated)
        .to_std()
        .unwrap_or_default();
    let secs = elapsed.as_secs();

    match secs {
        0..=59 => "just now".to_string(),
        60..=3_599 => format!("{} min ago", secs / 60),
        3_600..=86_399 => format!("{} h ago", secs / 3_600),
        _ => format!("{} d ago", secs / 86_400),
    }
}

/// How order-flow sizes (Footprint, DOM, tape, volume) are written.
///
/// `Units` is what the exchange itself counts (BTC for BTCUSDT, troy ounces for XAUUSDT): the
/// way ATAS shows crypto. `Lots` divides that by the contract (100 oz for gold, like an MT5 lot
/// or a COMEX GC contract; 1 for the rest). `Usd` is the traded value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SizeDisplay {
    #[default]
    Units,
    Lots,
    Usd,
}

pub const SIZE_DISPLAYS: [SizeDisplay; 3] =
    [SizeDisplay::Units, SizeDisplay::Lots, SizeDisplay::Usd];

impl std::fmt::Display for SizeDisplay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Units => "Coins / ounces (BTC, oz)",
            Self::Lots => "Lots (gold: 1 lot = 100 oz, like MT5)",
            Self::Usd => "USD value",
        })
    }
}

const SIZE_DISPLAY_FILE: &str = "size-display.txt";
/// 0 = not read yet, else the mode + 1.
static SIZE_DISPLAY: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

pub fn size_display() -> SizeDisplay {
    use std::sync::atomic::Ordering;
    let mut value = SIZE_DISPLAY.load(Ordering::Relaxed);
    if value == 0 {
        value = match std::fs::read_to_string(crate::data_path(Some(SIZE_DISPLAY_FILE)))
            .unwrap_or_default()
            .trim()
        {
            "lots" => 2,
            "usd" => 3,
            _ => 1,
        };
        SIZE_DISPLAY.store(value, Ordering::Relaxed);
    }
    match value {
        2 => SizeDisplay::Lots,
        3 => SizeDisplay::Usd,
        _ => SizeDisplay::Units,
    }
}

pub fn set_size_display(mode: SizeDisplay) {
    let (value, name) = match mode {
        SizeDisplay::Units => (1, "units"),
        SizeDisplay::Lots => (2, "lots"),
        SizeDisplay::Usd => (3, "usd"),
    };
    SIZE_DISPLAY.store(value, std::sync::atomic::Ordering::Relaxed);
    let _ = std::fs::write(crate::data_path(Some(SIZE_DISPLAY_FILE)), name);
}

const BOOK_SIZE_DISPLAY_FILE: &str = "book-size-display.txt";
/// 0 = not read yet, else the mode + 1.
static BOOK_SIZE_DISPLAY: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// How order book sizes are written (DOM ladder, Bookmap's order depth): set apart from
/// [`size_display`], USD value unless the user picks another (Settings > Data).
pub fn book_size_display() -> SizeDisplay {
    use std::sync::atomic::Ordering;
    let mut value = BOOK_SIZE_DISPLAY.load(Ordering::Relaxed);
    if value == 0 {
        value = match std::fs::read_to_string(crate::data_path(Some(BOOK_SIZE_DISPLAY_FILE)))
            .unwrap_or_default()
            .trim()
        {
            "units" => 1,
            "lots" => 2,
            _ => 3,
        };
        BOOK_SIZE_DISPLAY.store(value, Ordering::Relaxed);
    }
    match value {
        1 => SizeDisplay::Units,
        2 => SizeDisplay::Lots,
        _ => SizeDisplay::Usd,
    }
}

pub fn set_book_size_display(mode: SizeDisplay) {
    let (value, name) = match mode {
        SizeDisplay::Units => (1, "units"),
        SizeDisplay::Lots => (2, "lots"),
        SizeDisplay::Usd => (3, "usd"),
    };
    BOOK_SIZE_DISPLAY.store(value, std::sync::atomic::Ordering::Relaxed);
    let _ = std::fs::write(crate::data_path(Some(BOOK_SIZE_DISPLAY_FILE)), name);
}

/// [`size_divisor`] for order book sizes ([`book_size_display`]).
pub fn book_size_divisor(price: f64, lot: f64) -> f64 {
    let stored_in_usd =
        exchange::unit::qty::volume_size_unit() == exchange::unit::qty::SizeUnit::Quote;
    size_divisor_for(book_size_display(), stored_in_usd, price, lot)
}

/// [`size_text`] for an order book size.
pub fn book_size_text(value: f64, price: f64, lot: f64) -> String {
    fmt_size_value(value / book_size_divisor(price, lot))
}

/// Units in one lot of `symbol`: 100 troy ounces for gold, 1 otherwise.
pub fn lot_units(symbol: &str) -> f64 {
    let s = symbol.to_ascii_uppercase();
    if s.starts_with("XAU") || s.starts_with("PAXG") || s.contains("GOLD") {
        100.0
    } else {
        1.0
    }
}

/// [`lot_units`] for a chart's market, or 0 when its sizes are not traded quantities (MT5
/// CFDs and Dukascopy spot count ticks or estimates): those are shown as they are.
pub fn size_lot(ticker: &exchange::Ticker) -> f64 {
    use exchange::adapter::Exchange;
    if matches!(ticker.exchange, Exchange::Mt5Cfd | Exchange::DukascopySpot) {
        0.0
    } else {
        lot_units(&ticker.to_string())
    }
}

/// One point of a gold market as brokers count it (0.01; an MT5 feed's own smallest step),
/// None for markets that are not counted in points here.
pub fn gold_point(info: &exchange::TickerInfo) -> Option<f64> {
    let symbol = info.ticker.to_string().to_ascii_uppercase();
    // XAUT is a token, not the metal's own quote
    if !symbol.starts_with("XAU") || symbol.starts_with("XAUT") {
        return None;
    }
    Some(if info.ticker.exchange == exchange::adapter::Exchange::Mt5Cfd {
        10f64.powi(i32::from(info.min_ticksize.power))
    } else {
        0.01
    })
}

#[cfg(test)]
#[test]
fn gold_is_counted_in_points() {
    use exchange::{Ticker, TickerInfo, adapter::Exchange};
    let point = |symbol: &str, exchange, tick| {
        gold_point(&TickerInfo::new(Ticker::new(symbol, exchange), tick, 0.01, None))
    };
    let near = |a: Option<f64>, b: f64| a.is_some_and(|a| (a - b).abs() < 1e-9);
    assert!(near(point("XAUUSD_CFD", Exchange::BinanceLinear, 0.01), 0.01));
    assert!(near(point("XAUUSDT", Exchange::BybitLinear, 0.1), 0.01));
    assert!(near(point("XAUUSD.iux", Exchange::Mt5Cfd, 0.01), 0.01));
    assert!(near(point("XAUUSD", Exchange::Mt5Cfd, 0.001), 0.001));
    assert!(point("XAUTUSDT", Exchange::BybitLinear, 0.01).is_none());
    assert!(point("US100_CFD", Exchange::BinanceLinear, 0.01).is_none());
    assert!(point("BTCUSDT", Exchange::BinanceLinear, 0.1).is_none());
}

/// What a stored size is divided by to be shown in `mode`: sizes are stored in USD when
/// `stored_in_usd` (Settings > Data > Size in quote currency), else in exchange units.
/// `price` is the price the size traded / rests at.
pub fn size_divisor_for(mode: SizeDisplay, stored_in_usd: bool, price: f64, lot: f64) -> f64 {
    // lot 0: a market whose sizes are not traded quantities (see `size_lot`)
    if !(price.is_finite() && price > 0.0 && lot.is_finite() && lot > 0.0) {
        return 1.0;
    }
    match (mode, stored_in_usd) {
        (SizeDisplay::Usd, true) => 1.0,
        (SizeDisplay::Usd, false) => 1.0 / price,
        (SizeDisplay::Units, true) => price,
        (SizeDisplay::Units, false) => 1.0,
        (SizeDisplay::Lots, true) => price * lot,
        (SizeDisplay::Lots, false) => lot,
    }
}

/// [`size_divisor_for`] with the user's mode and storage unit.
pub fn size_divisor(price: f64, lot: f64) -> f64 {
    let stored_in_usd =
        exchange::unit::qty::volume_size_unit() == exchange::unit::qty::SizeUnit::Quote;
    size_divisor_for(size_display(), stored_in_usd, price, lot)
}

const SIZE_SHORT_FILE: &str = "size-short-numbers.txt";
/// 0 = not read yet, 1 = short (k/m), 2 = full numbers.
static SIZE_SHORT: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Sizes of 10,000 and more are written 12.4k / 1.25m (Settings > Data > Short numbers).
pub fn size_short_numbers() -> bool {
    use std::sync::atomic::Ordering;
    let mut value = SIZE_SHORT.load(Ordering::Relaxed);
    if value == 0 {
        value = match std::fs::read_to_string(crate::data_path(Some(SIZE_SHORT_FILE)))
            .unwrap_or_default()
            .trim()
        {
            "full" => 2,
            _ => 1,
        };
        SIZE_SHORT.store(value, Ordering::Relaxed);
    }
    value == 1
}

pub fn set_size_short_numbers(short: bool) {
    SIZE_SHORT.store(
        if short { 1 } else { 2 },
        std::sync::atomic::Ordering::Relaxed,
    );
    let _ = std::fs::write(
        crate::data_path(Some(SIZE_SHORT_FILE)),
        if short { "short" } else { "full" },
    );
}

/// A size already in the user's unit: whole numbers up to 9,999 are written in full (3254, as
/// Sierra Chart and ATAS do, so neighbouring cells compare at a glance), larger ones 12.4k /
/// 1.25m / 2.1b; small ones keep their decimals (32.5, 0.53). With short numbers off every size
/// is written in full with thousands separators (12,040,000).
pub fn fmt_size_value(value: f64) -> String {
    if !value.is_finite() {
        return "0".to_owned();
    }
    let magnitude = value.abs();
    let sign = if value < 0.0 { "-" } else { "" };
    let trimmed = |text: String| {
        if text.contains('.') {
            text.trim_end_matches('0').trim_end_matches('.').to_owned()
        } else {
            text
        }
    };
    if magnitude >= 9_999.5 {
        if !size_short_numbers() {
            return format_with_commas(value.round());
        }
        let (scaled, suffix) = if magnitude >= 999_500_000.0 {
            (magnitude / 1e9, "b")
        } else if magnitude >= 999_500.0 {
            (magnitude / 1e6, "m")
        } else {
            (magnitude / 1e3, "k")
        };
        // k: 12.4k / 150k; m and b keep two decimals (12.04m), as before
        let digits = match suffix {
            "k" if scaled >= 99.95 => format!("{scaled:.0}"),
            "k" => trimmed(format!("{scaled:.1}")),
            _ => trimmed(format!("{scaled:.2}")),
        };
        return format!("{sign}{digits}{suffix}");
    }
    let digits = match magnitude {
        m if m >= 99.95 => format!("{m:.0}"),
        m if m >= 9.995 => trimmed(format!("{m:.1}")),
        m if m >= 0.0995 => trimmed(format!("{m:.2}")),
        0.0 => "0".to_owned(),
        m if m >= 0.001 => trimmed(format!("{m:.3}")),
        m if m >= 0.0001 => trimmed(format!("{m:.4}")),
        m => trimmed(format!("{m:.5}")),
    };
    if digits == "0" {
        return "0".to_owned();
    }
    format!("{sign}{digits}")
}

/// A stored size written in the user's size mode, e.g. 12.04m (USD) -> 3254 (oz) -> 32.5 (lots).
pub fn size_text(value: f64, price: f64, lot: f64) -> String {
    fmt_size_value(value / size_divisor(price, lot))
}

/// [`size_text`] for a size the exchange sent in its own units (not converted to USD).
pub fn size_text_units(value: f64, price: f64, lot: f64) -> String {
    fmt_size_value(value / size_divisor_for(size_display(), false, price, lot))
}

#[cfg(test)]
mod size_display_tests {
    use super::*;

    #[test]
    fn usd_sizes_shrink_to_units_and_lots() {
        // 12m USD of gold at 3,700: 3,243 oz = 32.4 lots; of BTC at 100k: 120 BTC.
        let gold = 12_000_000.0 / size_divisor_for(SizeDisplay::Units, true, 3700.0, 100.0);
        assert!((gold - 3243.24).abs() < 0.01);
        let lots = 12_000_000.0 / size_divisor_for(SizeDisplay::Lots, true, 3700.0, 100.0);
        assert!((lots - 32.43).abs() < 0.01);
        let btc = 12_000_000.0 / size_divisor_for(SizeDisplay::Units, true, 100_000.0, 1.0);
        assert!((btc - 120.0).abs() < 1e-9);
        assert_eq!(size_divisor_for(SizeDisplay::Usd, true, 3700.0, 100.0), 1.0);
        // sizes stored in coins: USD multiplies by the price
        let usd = 2.0 / size_divisor_for(SizeDisplay::Usd, false, 3700.0, 100.0);
        assert!((usd - 7400.0).abs() < 1e-9);
        assert_eq!(
            size_divisor_for(SizeDisplay::Units, true, f64::NAN, 1.0),
            1.0
        );
        assert_eq!(lot_units("XAUUSDT"), 100.0);
        assert_eq!(lot_units("BTCUSDT"), 1.0);
        assert_eq!(size_divisor_for(SizeDisplay::Units, true, 3700.0, 0.0), 1.0);
    }

    #[test]
    fn sizes_are_full_up_to_four_digits_then_short() {
        SIZE_SHORT.store(1, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(fmt_size_value(3254.4), "3254");
        assert_eq!(fmt_size_value(9999.0), "9999");
        assert_eq!(fmt_size_value(12_400.0), "12.4k");
        assert_eq!(fmt_size_value(-12_400.0), "-12.4k");
        assert_eq!(fmt_size_value(12_040_000.0), "12.04m");
        assert_eq!(fmt_size_value(150_000.0), "150k");
        assert_eq!(fmt_size_value(32.45), "32.5");
        assert_eq!(fmt_size_value(0.532), "0.53");
        assert_eq!(fmt_size_value(5.0), "5");
        assert_eq!(fmt_size_value(0.0), "0");
        SIZE_SHORT.store(2, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(fmt_size_value(12_040_000.0), "12,040,000");
        assert_eq!(fmt_size_value(3254.4), "3254");
        SIZE_SHORT.store(1, std::sync::atomic::Ordering::Relaxed);
    }
}
