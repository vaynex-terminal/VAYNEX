//! The trades a chart keeps (for rebuilding footprints on a time frame switch, profiles and big
//! trades), packed into 16 bytes each instead of the 48 of [`Trade`]: the time and the price from
//! the block's first trade, and the size units with the side in the sign. Exact, nothing is
//! rounded: a block with a trade that does not fit (a price on a finer grid, weeks apart) keeps
//! its trades in 24 bytes, and one trade's size always fits 64 bits (92 billion units).
//! Ten days of BTC footprint (25 million trades) take about 400 MB instead of 1.2 GB.

use exchange::unit::Price;
use exchange::unit::qty::Qty;
use exchange::{Trade, UnixMs};
use std::ops::Range;

#[derive(Debug, Clone, Copy)]
struct Packed {
    time: u64,
    price: i64,
    /// size units; a sell is stored as `!units` (negative)
    qty: i64,
}

impl Packed {
    fn pack(trade: &Trade) -> Self {
        let units = i64::try_from(trade.qty.units.max(0)).unwrap_or(i64::MAX);
        Self {
            time: trade.time.as_u64(),
            price: trade.price.units,
            qty: if trade.is_sell { !units } else { units },
        }
    }

    fn unpack(self) -> Trade {
        let (units, is_sell) = if self.qty < 0 {
            (!self.qty, true)
        } else {
            (self.qty, false)
        };
        Trade {
            aggregate_id: 0,
            time: UnixMs::new(self.time),
            is_sell,
            price: Price { units: self.price },
            qty: Qty {
                units: i128::from(units),
            },
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Small {
    /// ms from `Block::Small::time`.
    time: u32,
    /// Steps from `Block::Small::price`.
    price: i32,
    qty: i64,
}

#[derive(Debug, Clone)]
enum Block {
    Small {
        time: u64,
        price: i64,
        step: i64,
        trades: Vec<Small>,
    },
    Wide(Vec<Packed>),
}

impl Block {
    fn new(first: Packed) -> Self {
        // the grid: 8 digits under the first digit of the price (a gold trade: $0.00001)
        let digits = first.price.unsigned_abs().checked_ilog10().unwrap_or(0);
        Self::Small {
            // room for 24 days before and after the first trade
            time: first.time.saturating_sub(1 << 31),
            price: first.price,
            step: 10i64.pow(digits.saturating_sub(8)),
            trades: Vec::with_capacity(BLOCK),
        }
    }

    fn len(&self) -> usize {
        match self {
            Self::Small { trades, .. } => trades.len(),
            Self::Wide(trades) => trades.len(),
        }
    }

    fn at(&self, index: usize) -> Packed {
        match self {
            Self::Small {
                time,
                price,
                step,
                trades,
            } => {
                let small = &trades[index];
                Packed {
                    time: time + u64::from(small.time),
                    price: price + i64::from(small.price) * step,
                    qty: small.qty,
                }
            }
            Self::Wide(trades) => trades[index],
        }
    }

    fn push(&mut self, trade: Packed) {
        if let Self::Small {
            time,
            price,
            step,
            trades,
        } = self
        {
            let since = trade.time.checked_sub(*time).map(u32::try_from);
            let steps = trade.price.checked_sub(*price).filter(|d| d % *step == 0);
            if let (Some(Ok(time)), Some(Ok(price))) =
                (since, steps.map(|d| i32::try_from(d / *step)))
            {
                trades.push(Small {
                    time,
                    price,
                    qty: trade.qty,
                });
                return;
            }
            let mut wide = Vec::with_capacity(BLOCK);
            wide.extend((0..self.len()).map(|index| self.at(index)));
            *self = Self::Wide(wide);
        }
        if let Self::Wide(trades) = self {
            trades.push(trade);
        }
    }
}

/// Trades in arrival order; appending keeps the indices of the earlier ones. Held in fixed
/// blocks of 65 536 trades: no spare half-empty block after a big load, and nothing is copied
/// again as the history grows (a growing single list moves hundreds of MB each time it doubles).
#[derive(Debug, Clone, Default)]
pub struct TradeStore {
    blocks: Vec<Block>,
    len: usize,
}

const BLOCK_BITS: u32 = 16;
const BLOCK: usize = 1 << BLOCK_BITS;

impl TradeStore {
    /// Trades handed out at once by [`TradeStore::chunks`].
    pub const CHUNK: usize = 100_000;

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn clear(&mut self) {
        self.blocks = Vec::new();
        self.len = 0;
    }

    pub fn extend_from_slice(&mut self, trades: &[Trade]) {
        for trade in trades {
            let trade = Packed::pack(trade);
            if self.blocks.last().is_none_or(|block| block.len() == BLOCK) {
                self.blocks.push(Block::new(trade));
            }
            if let Some(block) = self.blocks.last_mut() {
                block.push(trade);
            }
        }
        self.len += trades.len();
    }

    fn packed(&self, index: usize) -> Packed {
        self.blocks[index >> BLOCK_BITS].at(index & (BLOCK - 1))
    }

    pub fn get(&self, index: usize) -> Option<Trade> {
        (index < self.len).then(|| self.packed(index).unpack())
    }

    pub fn time(&self, index: usize) -> UnixMs {
        UnixMs::new(self.packed(index).time)
    }

    /// Every trade, oldest first (in arrival order).
    pub fn iter(&self) -> impl Iterator<Item = Trade> + '_ {
        self.iter_from(0)
    }

    /// The trades from `start` on.
    pub fn iter_from(&self, start: usize) -> impl Iterator<Item = Trade> + '_ {
        let start = start.min(self.len);
        let (first, offset) = (start >> BLOCK_BITS, start & (BLOCK - 1));
        self.blocks
            .iter()
            .skip(first)
            .enumerate()
            .flat_map(move |(i, block)| {
                let from = if i == 0 { offset.min(block.len()) } else { 0 };
                (from..block.len()).map(move |index| block.at(index))
            })
            .map(|p| p.unpack())
    }

    pub fn range_iter(&self, range: Range<usize>) -> impl Iterator<Item = Trade> + '_ {
        let count = range.end.min(self.len).saturating_sub(range.start);
        self.iter_from(range.start).take(count)
    }

    /// The trades of `range` as plain trades (for code that takes a slice).
    pub fn to_vec(&self, range: Range<usize>) -> Vec<Trade> {
        self.range_iter(range).collect()
    }

    /// Plain-trade chunks of at most [`TradeStore::CHUNK`] trades from `start` on, so a slice
    /// consumer never needs the whole history unpacked at once.
    pub fn chunks(&self, start: usize) -> impl Iterator<Item = Vec<Trade>> + '_ {
        let len = self.len;
        (start.min(len)..len)
            .step_by(Self::CHUNK)
            .map(move |from| self.to_vec(from..(from + Self::CHUNK).min(len)))
    }

    /// The first index of the time-ordered run `run` whose time does not satisfy `pred`
    /// (binary search, like `slice::partition_point`).
    pub fn partition_point_time(&self, run: Range<usize>, pred: impl Fn(UnixMs) -> bool) -> usize {
        let (mut lo, mut hi) = (run.start, run.end.min(self.len));
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if pred(self.time(mid)) {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trade(time: u64, price: i64, qty: i128, is_sell: bool) -> Trade {
        Trade {
            aggregate_id: 0,
            time: UnixMs::new(time),
            is_sell,
            price: Price { units: price },
            qty: Qty { units: qty },
        }
    }

    #[test]
    fn packs_and_unpacks_exactly() {
        let trades = [
            trade(1, 5_812_340_000_000, 123_456_789, false),
            trade(2, 5_812_350_000_000, 0, true),
            trade(3, 1, 9_000_000_000_000_000_000, true),
            trade(4, 1, 0, false),
        ];
        let mut store = TradeStore::default();
        store.extend_from_slice(&trades);
        assert_eq!(std::mem::size_of::<Small>(), 16);
        assert!(matches!(store.blocks[0], Block::Wide(_)));
        // gold and BTC with cents, one of them later: stays small, and exact
        for price in [365_212_000_000_000i64, 9_876_543_000_000_000] {
            let trades = [
                trade(1_790_000_000_000, price, 5, false),
                trade(1_789_999_000_000, price - 1_000_000_000, 7, true),
                trade(1_791_000_000_000, price + 123_000_000_000, i64::MAX as i128, true),
            ];
            let mut store = TradeStore::default();
            store.extend_from_slice(&trades);
            assert!(matches!(store.blocks[0], Block::Small { .. }));
            for (a, b) in trades.iter().zip(store.iter()) {
                assert_eq!(format!("{a:?}"), format!("{b:?}"));
            }
        }
        for (a, b) in trades.iter().zip(store.iter()) {
            assert_eq!(a.time, b.time);
            assert_eq!(a.is_sell, b.is_sell);
            assert_eq!(a.price, b.price);
            assert_eq!(a.qty, b.qty);
        }
        assert_eq!(store.chunks(1).flatten().count(), 3);
        // across blocks: indices, ranges and searches stay exact
        let many: Vec<Trade> = (0..200_000u64)
            .map(|i| trade(i, i as i64, i as i128, i % 3 == 0))
            .collect();
        let mut big = TradeStore::default();
        big.extend_from_slice(&many[..70_000]);
        big.extend_from_slice(&many[70_000..]);
        assert_eq!(big.len(), 200_000);
        assert_eq!(big.get(131_071).map(|t| t.time), Some(UnixMs::new(131_071)));
        assert_eq!(
            big.iter_from(65_530).next().map(|t| t.time),
            Some(UnixMs::new(65_530))
        );
        assert_eq!(
            big.range_iter(65_534..65_538)
                .map(|t| t.time.as_u64())
                .collect::<Vec<_>>(),
            vec![65_534, 65_535, 65_536, 65_537]
        );
        assert_eq!(
            big.partition_point_time(0..200_000, |t| t.as_u64() < 150_000),
            150_000
        );
        assert_eq!(big.iter().count(), 200_000);
    }
}
