//! What traded at each exact price of one bar. A chart with trades holds millions of these, so
//! they are kept in 40 bytes each, sorted by price, instead of a hash map of `GroupedTrades`
//! (73 bytes a slot and up to half of the slots empty). Nothing is rounded: a bar whose numbers
//! do not fit, or with so many prices that inserting in order would be slow, uses the map.

use super::footprint::GroupedTrades;
use exchange::unit::Price;
use exchange::unit::qty::Qty;
use exchange::{Trade, UnixMs};
use rustc_hash::FxHashMap;

/// More prices than this in a bar (hours and longer) go to the map.
const MOST: usize = 1_024;

#[derive(Debug, Clone, Copy)]
pub(super) struct Level {
    price: i64,
    buy: i64,
    sell: i64,
    /// First and last trade, in ms from `Levels::Packed::base`.
    first: u32,
    last: u32,
    buys: u32,
    sells: u32,
}

#[derive(Debug, Clone)]
pub(super) enum Levels {
    Packed { base: u64, levels: Vec<Level> },
    Map(FxHashMap<Price, GroupedTrades>),
}

impl Default for Levels {
    fn default() -> Self {
        Self::Packed {
            base: 0,
            levels: Vec::new(),
        }
    }
}

fn pack(price: Price, group: &GroupedTrades, base: u64) -> Option<Level> {
    let since = |time: UnixMs| u32::try_from(time.as_u64().checked_sub(base)?).ok();
    Some(Level {
        price: price.units,
        buy: i64::try_from(group.buy_qty.units).ok()?,
        sell: i64::try_from(group.sell_qty.units).ok()?,
        first: since(group.first_time)?,
        last: since(group.last_time)?,
        buys: u32::try_from(group.buy_count).ok()?,
        sells: u32::try_from(group.sell_count).ok()?,
    })
}

fn unpack(level: &Level, base: u64) -> (Price, GroupedTrades) {
    let qty = |units: i64| Qty {
        units: i128::from(units),
    };
    (
        Price::from_units(level.price),
        GroupedTrades {
            buy_qty: qty(level.buy),
            sell_qty: qty(level.sell),
            first_time: UnixMs::new(base + u64::from(level.first)),
            last_time: UnixMs::new(base + u64::from(level.last)),
            buy_count: level.buys as usize,
            sell_count: level.sells as usize,
        },
    )
}

impl Levels {
    pub fn len(&self) -> usize {
        match self {
            Self::Packed { levels, .. } => levels.len(),
            Self::Map(map) => map.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// The prices with their trades (ascending when packed).
    pub fn iter(&self) -> impl Iterator<Item = (Price, GroupedTrades)> + '_ {
        let (packed, map) = match self {
            Self::Packed { base, levels } => (Some((*base, levels)), None),
            Self::Map(map) => (None, Some(map)),
        };
        packed
            .into_iter()
            .flat_map(|(base, levels)| levels.iter().map(move |level| unpack(level, base)))
            .chain(
                map.into_iter()
                    .flatten()
                    .map(|(price, group)| (*price, group.clone())),
            )
    }

    pub fn prices(&self) -> impl Iterator<Item = Price> + '_ {
        self.iter().map(|(price, _)| price)
    }

    pub fn get(&self, price: Price) -> Option<GroupedTrades> {
        match self {
            Self::Packed { base, levels } => levels
                .binary_search_by_key(&price.units, |level| level.price)
                .ok()
                .map(|at| unpack(&levels[at], *base).1),
            Self::Map(map) => map.get(&price).cloned(),
        }
    }

    pub fn add_trade(&mut self, price: Price, trade: &Trade) {
        self.merge(price, &GroupedTrades::new(trade));
    }

    pub fn merge(&mut self, price: Price, group: &GroupedTrades) {
        if !self.merge_packed(price, group) {
            self.as_map()
                .entry(price)
                .and_modify(|current| current.merge(group))
                .or_insert_with(|| group.clone());
        }
    }

    /// Whether the group went in packed.
    fn merge_packed(&mut self, price: Price, group: &GroupedTrades) -> bool {
        let Self::Packed { base, levels } = self else {
            return false;
        };
        if levels.is_empty() {
            // room for 24 days before and after the first trade
            *base = group.first_time.as_u64().saturating_sub(1 << 31);
        }
        match levels.binary_search_by_key(&price.units, |level| level.price) {
            Ok(at) => {
                let (_, mut whole) = unpack(&levels[at], *base);
                whole.merge(group);
                let Some(level) = pack(price, &whole, *base) else {
                    return false;
                };
                levels[at] = level;
            }
            Err(at) => {
                if levels.len() >= MOST {
                    return false;
                }
                let Some(level) = pack(price, group, *base) else {
                    return false;
                };
                if levels.len() == levels.capacity() {
                    // a quarter at a time: a closed bar keeps what it grew to
                    levels.reserve_exact(levels.len() / 4 + 4);
                }
                levels.insert(at, level);
            }
        }
        true
    }

    fn as_map(&mut self) -> &mut FxHashMap<Price, GroupedTrades> {
        if matches!(self, Self::Packed { .. }) {
            *self = Self::Map(self.iter().collect());
        }
        match self {
            Self::Map(map) => map,
            Self::Packed { .. } => unreachable!("made a map above"),
        }
    }

    /// Moves every price by `units`.
    pub fn shift(&mut self, units: i64) {
        match self {
            Self::Packed { levels, .. } => {
                for level in levels {
                    level.price += units;
                }
            }
            Self::Map(map) => {
                *map = std::mem::take(map)
                    .into_iter()
                    .map(|(price, group)| (Price::from_units(price.units + units), group))
                    .collect();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Same content as the plain map, whatever the numbers and the order.
    #[test]
    fn holds_what_a_map_holds() {
        let mut seed = 7u64;
        let mut next = move |n: u64| {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) % n
        };
        let day = 1_790_000_000_000u64;
        for (prices, span, wide) in [
            (50, 60_000, false),
            (3_000, 60_000, false),
            (40, 40 * 86_400_000, false),
            (30, 60_000, true),
        ] {
            let mut levels = Levels::default();
            let mut map: FxHashMap<Price, GroupedTrades> = FxHashMap::default();
            for i in 0..20_000 {
                let trade = Trade {
                    aggregate_id: i,
                    time: UnixMs::new(day + next(span)),
                    is_sell: next(2) == 0,
                    price: Price::from_units(365_200_000_000 + next(prices) as i64 * 1_000_000),
                    qty: Qty {
                        units: if wide {
                            i128::from(i64::MAX) / 50 + i128::from(next(1_000))
                        } else {
                            i128::from(next(1 << 30))
                        },
                    },
                };
                levels.add_trade(trade.price, &trade);
                map.entry(trade.price)
                    .and_modify(|g| g.merge(&GroupedTrades::new(&trade)))
                    .or_insert_with(|| GroupedTrades::new(&trade));
            }
            let check = |levels: &Levels, map: &FxHashMap<Price, GroupedTrades>| {
                assert_eq!(levels.len(), map.len());
                assert_eq!(levels.prices().count(), map.len());
                for (price, group) in levels.iter() {
                    assert_eq!(format!("{group:?}"), format!("{:?}", map[&price]));
                    assert_eq!(
                        format!("{:?}", levels.get(price)),
                        format!("{:?}", Some(group))
                    );
                }
            };
            check(&levels, &map);
            levels.shift(-500);
            let moved = map
                .into_iter()
                .map(|(p, g)| (Price::from_units(p.units - 500), g))
                .collect();
            check(&levels, &moved);
            levels.clear();
            assert!(levels.is_empty());
        }
    }
}
