use crate::serde_util;
use crate::{TickerInfo, adapter::MarketKind};

use super::MinQtySize;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU8, Ordering};

/// Unit for displaying volume/quantity size values.
///
/// - `Base`: Display in base asset units (e.g., BTC for BTCUSDT)
/// - `Quote`: Display in quote currency value (e.g., USD/USDT equivalent)
///
/// Note: Only applies to linear perpetuals and spot markets.
/// Inverse perpetuals always display in USD regardless of this setting.
#[repr(u8)]
#[derive(Default, Copy, Clone, Debug, Eq, PartialEq, Hash, Deserialize, Serialize)]
pub enum SizeUnit {
    Base = 0,
    #[default]
    Quote = 1,
}

static SIZE_CALC_UNIT: AtomicU8 = AtomicU8::new(SizeUnit::Quote as u8);

pub fn set_preferred_currency(v: SizeUnit) {
    SIZE_CALC_UNIT.store(v as u8, Ordering::Relaxed);
}

pub fn volume_size_unit() -> SizeUnit {
    match SIZE_CALC_UNIT.load(Ordering::Relaxed) {
        0 => SizeUnit::Base,
        1 => SizeUnit::Quote,
        _ => SizeUnit::default(),
    }
}

/// Fixed atomic unit scale: 10^-QTY_SCALE is the smallest stored fraction.
///
/// `units` is an `i128` so quote-currency totals of whole weeks / months on major pairs
/// (well past the ~92 billion an `i64` holds at 1e-8) stay exact. `packed(8)` keeps the
/// alignment of the old `i64` field, so `Trade` and the footprint cells only grow by 8 bytes.
#[repr(C, packed(8))]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Ord, PartialOrd)]
pub struct Qty {
    /// number of atomic units (atomic unit = 10^-QTY_SCALE)
    pub units: i128,
}

impl Qty {
    /// number of decimal places of the atomic unit
    pub const QTY_SCALE: i32 = 8;
    pub const ZERO: Self = Self { units: 0 };
    /// Saturation guard: about 1.7e30 in display units, far beyond any real volume.
    pub const MAX: Self = Self { units: i128::MAX };

    /// Lossy: convert qty to f32, may lose precision beyond `QTY_SCALE`
    pub fn to_f32_lossy(self) -> f32 {
        self.to_f64() as f32
    }

    pub fn to_f64(self) -> f64 {
        let scale = 10f64.powi(Self::QTY_SCALE);
        (self.units as f64) / scale
    }

    /// Create Qty from f64 (rounds to nearest atomic unit, saturating; NaN is zero).
    pub fn from_f64(v: f64) -> Self {
        let scale = 10f64.powi(Self::QTY_SCALE);
        let units = (v * scale).round() as i128;
        Self { units }
    }

    pub const fn from_units(units: i128) -> Self {
        Self { units }
    }

    /// Atomic units clamped into an `i64`, for fixed-width binary formats that predate
    /// the `i128` storage (no single order-book level or trade comes near the limit).
    pub fn units_i64_saturating(self) -> i64 {
        let units = self.units;
        units.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
    }

    /// Absolute quantity, panics on `i128::MIN`.
    pub fn abs(self) -> Self {
        Self {
            units: self.units.checked_abs().expect("Qty abs overflowed"),
        }
    }

    /// Absolute difference between two quantities.
    pub fn abs_diff(self, other: Self) -> Self {
        if self.units >= other.units {
            self - other
        } else {
            other - self
        }
    }

    /// Guards scale/denominator values against zero-ish inputs.
    pub fn scale_or_one(v: f64) -> f64 {
        if v <= f64::EPSILON { 1.0 } else { v }
    }

    /// Converts to f64 and applies `scale_or_one`.
    pub fn to_scale_or_one(self) -> f64 {
        Self::scale_or_one(self.to_f64())
    }

    pub fn min_qty_units(min_qty: MinQtySize) -> i64 {
        let exp = Self::QTY_SCALE + (min_qty.power as i32);
        assert!(exp >= 0, "QTY_SCALE must be >= -min_qty.power");
        10i64
            .checked_pow(exp as u32)
            .expect("Qty min_qty units overflowed")
    }

    pub fn round_to_min_qty(self, min_qty: MinQtySize) -> Self {
        let unit = Self::min_qty_units(min_qty);
        if unit <= 1 {
            return self;
        }

        Self {
            units: Self::round_units_half_away(self.units, i128::from(unit)),
        }
    }

    /// Quantity as a count of `min_qty` lots, saturating at the `i64` range.
    pub fn to_lots(self, min_qty: MinQtySize) -> i64 {
        let unit = i128::from(Self::min_qty_units(min_qty));
        let lots = if unit <= 1 {
            self.units
        } else {
            Self::round_units_half_away(self.units, unit).div_euclid(unit)
        };
        lots.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
    }

    fn round_units_half_away(units: i128, unit: i128) -> i128 {
        let magnitude = units.unsigned_abs();
        let half = (unit / 2) as u128;
        let rounded_magnitude =
            (magnitude.saturating_add(half) / unit as u128).saturating_mul(unit as u128);
        let limit = if units >= 0 {
            i128::MAX as u128
        } else {
            i128::MAX as u128 + 1
        };
        let rounded_magnitude = rounded_magnitude.min(limit / unit as u128 * unit as u128);

        if units >= 0 {
            rounded_magnitude as i128
        } else if rounded_magnitude == i128::MAX as u128 + 1 {
            i128::MIN
        } else {
            -(rounded_magnitude as i128)
        }
    }

    pub const fn is_zero(self) -> bool {
        self.units == 0
    }
}

// Serialized as `{"units": n}` exactly like the old derived `i64` form, so saved layouts
// load unchanged and values that fit an `i64` are written byte-identically. Larger values
// are written as an `i128` integer; a float `units` (e.g. through `serde_json::Value`,
// which turns integers past `u64` into floats) is accepted and rounded.
impl Serialize for Qty {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let units = self.units;
        let mut state = serializer.serialize_struct("Qty", 1)?;
        match i64::try_from(units) {
            Ok(small) => state.serialize_field("units", &small)?,
            Err(_) => state.serialize_field("units", &units)?,
        }
        state.end()
    }
}

impl<'de> Deserialize<'de> for Qty {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Units(i128);

        impl<'de> Deserialize<'de> for Units {
            fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                struct V;
                impl serde::de::Visitor<'_> for V {
                    type Value = Units;
                    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                        f.write_str("integer qty units")
                    }
                    fn visit_i64<E>(self, v: i64) -> Result<Units, E> {
                        Ok(Units(v.into()))
                    }
                    fn visit_u64<E>(self, v: u64) -> Result<Units, E> {
                        Ok(Units(v.into()))
                    }
                    fn visit_i128<E>(self, v: i128) -> Result<Units, E> {
                        Ok(Units(v))
                    }
                    fn visit_u128<E>(self, v: u128) -> Result<Units, E> {
                        Ok(Units(i128::try_from(v).unwrap_or(i128::MAX)))
                    }
                    fn visit_f64<E>(self, v: f64) -> Result<Units, E> {
                        Ok(Units(v.round() as i128))
                    }
                }
                d.deserialize_i128(V)
            }
        }

        #[derive(Deserialize)]
        struct Raw {
            units: Units,
        }

        Raw::deserialize(deserializer).map(|raw| Qty { units: raw.units.0 })
    }
}

impl From<Qty> for f64 {
    fn from(value: Qty) -> Self {
        value.to_f64()
    }
}

impl From<f64> for Qty {
    fn from(value: f64) -> Self {
        Qty::from_f64(value)
    }
}

impl std::ops::Add for Qty {
    type Output = Self;

    // Saturates instead of panicking: `i128` holds any real volume, but a corrupt feed
    // value should cap a bar rather than crash the terminal.
    fn add(self, rhs: Self) -> Self::Output {
        Self {
            units: self.units.saturating_add(rhs.units),
        }
    }
}

impl std::ops::AddAssign for Qty {
    fn add_assign(&mut self, rhs: Self) {
        self.units = self.units.saturating_add(rhs.units);
    }
}

impl std::ops::Sub for Qty {
    type Output = Self;

    fn sub(self, rhs: Self) -> Self::Output {
        Self {
            units: self
                .units
                .checked_sub(rhs.units)
                .expect("Qty sub overflowed"),
        }
    }
}

impl std::ops::SubAssign for Qty {
    fn sub_assign(&mut self, rhs: Self) {
        self.units = self
            .units
            .checked_sub(rhs.units)
            .expect("Qty sub_assign overflowed");
    }
}

#[derive(Debug, Clone, Copy)]
pub struct QtyNormalization {
    size_in_quote_ccy: bool,
    contract_size: Option<f64>,
    market_kind: MarketKind,
    raw_qty_unit: Option<RawQtyUnit>,
}

/// Unit of raw quantity values returned by an exchange API.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawQtyUnit {
    /// Raw quantity is in base asset units (e.g., BTC).
    Base,
    /// Raw quantity is in quote currency value (e.g., USD/USDT).
    Quote,
    /// Raw quantity is in contract count and requires `contract_size` for conversion.
    Contracts,
}

impl QtyNormalization {
    pub fn new(size_in_quote_ccy: bool, ticker: TickerInfo) -> Self {
        let market_kind = ticker.exchange().market_type();

        let contract_size = ticker.contract_size.map(|cs| cs.as_f64()).or({
            if matches!(market_kind, MarketKind::InversePerps) {
                Some(1.0)
            } else {
                None
            }
        });

        Self {
            size_in_quote_ccy,
            contract_size,
            market_kind,
            raw_qty_unit: None,
        }
    }

    pub fn with_raw_qty_unit(
        size_in_quote_ccy: bool,
        ticker: TickerInfo,
        raw_qty_unit: RawQtyUnit,
    ) -> Self {
        let mut normalizer = Self::new(size_in_quote_ccy, ticker);
        normalizer.raw_qty_unit = Some(raw_qty_unit);
        normalizer
    }

    fn normalize_with_raw_unit(self, qty: f64, price: f64, raw_qty_unit: RawQtyUnit) -> f64 {
        let safe_price = Qty::scale_or_one(price);

        let (base_qty, quote_qty) = match raw_qty_unit {
            RawQtyUnit::Base => (qty, qty * price),
            RawQtyUnit::Quote => (qty / safe_price, qty),
            RawQtyUnit::Contracts => {
                let contract_size = self.contract_size.unwrap_or(1.0);

                if matches!(self.market_kind, MarketKind::InversePerps) {
                    let quote_qty = qty * contract_size;
                    (quote_qty / safe_price, quote_qty)
                } else {
                    let base_qty = qty * contract_size;
                    (base_qty, base_qty * price)
                }
            }
        };

        if matches!(self.market_kind, MarketKind::InversePerps) || self.size_in_quote_ccy {
            quote_qty
        } else {
            base_qty
        }
    }

    pub fn normalize(self, qty: f64, price: f64) -> f64 {
        if let Some(raw_qty_unit) = self.raw_qty_unit {
            return self.normalize_with_raw_unit(qty, price, raw_qty_unit);
        }

        let is_inverse = matches!(self.market_kind, MarketKind::InversePerps);

        match self.contract_size {
            Some(contract_size) => {
                if is_inverse {
                    if self.size_in_quote_ccy {
                        qty * contract_size
                    } else {
                        qty
                    }
                } else if self.size_in_quote_ccy {
                    qty * contract_size * price
                } else {
                    qty * contract_size
                }
            }
            None => {
                if self.size_in_quote_ccy {
                    qty * price
                } else {
                    qty
                }
            }
        }
    }

    pub fn normalize_qty(self, qty: f64, price: f64) -> Qty {
        Qty::from_f64(self.normalize(qty, price))
    }
}

pub fn de_qty_from_number<'de, D>(deserializer: D) -> Result<Qty, D::Error>
where
    D: serde::Deserializer<'de>,
{
    serde_util::de_number_like_or_object(deserializer, "qty", Qty::from_f64)
}

#[cfg(test)]
mod wide_volume_tests {
    use super::Qty;
    use crate::{Kline, MinTicksize, Timeframe, Volume, aggregate_klines};

    #[test]
    fn trillion_usd_month_round_trips_through_klines() {
        // 30 daily bars of ~33.4B USD each: a ~1 trillion USD month, past the old i64 cap.
        let day_ms = 86_400_000u64;
        let start = 1_793_491_200_000u64; // 2026-11-01 00:00 UTC
        let daily = 1e12 / 30.0;
        let days: Vec<Kline> = (0..30)
            .map(|d| {
                let half = Qty::from_f64(daily / 2.0);
                Kline::new(
                    start + d * day_ms,
                    1.0,
                    2.0,
                    0.5,
                    1.5,
                    Volume::BuySell(half, half),
                    MinTicksize::new(-2),
                )
            })
            .collect();
        let months = aggregate_klines(&days, Timeframe::MN1);
        assert_eq!(months.len(), 1);
        let total = months[0].volume.total();
        assert!((total.to_f64() - 1e12).abs() < 1.0, "{}", total.to_f64());
        assert!(total.to_f64() > 92.3e9);
        // 1e-8 precision is kept for tiny base quantities.
        assert_eq!(Qty::from_f64(0.000_000_01), Qty::from_units(1));
        assert_eq!(
            Qty::from_f64(1e12) + Qty::from_f64(0.000_000_01),
            Qty::from_units(100_000_000_000_000_000_001)
        );
        // Saturation guard still holds.
        assert_eq!(Qty::MAX + Qty::from_f64(1.0), Qty::MAX);
    }

    #[test]
    fn serde_old_format_loads_and_wide_values_round_trip() {
        let old: Qty = serde_json::from_str(r#"{"units":123456789}"#).unwrap();
        assert_eq!(old, Qty::from_units(123_456_789));
        assert_eq!(
            serde_json::to_string(&old).unwrap(),
            r#"{"units":123456789}"#
        );
        let wide = Qty::from_f64(1e12);
        let json = serde_json::to_string(&wide).unwrap();
        assert_eq!(serde_json::from_str::<Qty>(&json).unwrap(), wide);
        let via_value: Qty = serde_json::from_value(serde_json::json!({"units": 42})).unwrap();
        assert_eq!(via_value, Qty::from_units(42));
    }
}
