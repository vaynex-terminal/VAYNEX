use crate::{
    MinTicksize, Price, UnixMs, serde_util,
    unit::qty::{Qty, QtyNormalization},
};

use serde::Deserializer;
use serde::de::Error as SerdeError;
use serde_json::Value;

use std::{collections::BTreeMap, sync::Arc};

#[derive(Clone, Copy)]
pub struct DeOrder {
    pub price: f64,
    pub qty: f64,
}

impl<'de> serde::Deserialize<'de> for DeOrder {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        // can be either an array like ["price","qty", ...] or an object with keys "0" and "1"
        let value = Value::deserialize(deserializer)?;

        let price = match &value {
            Value::Array(arr) => arr.first().and_then(serde_util::value_as_f64),
            Value::Object(map) => map.get("0").and_then(serde_util::value_as_f64),
            _ => None,
        }
        .ok_or_else(|| SerdeError::custom("Order price not found or invalid"))?;

        let qty = match &value {
            Value::Array(arr) => arr.get(1).and_then(serde_util::value_as_f64),
            Value::Object(map) => map.get("1").and_then(serde_util::value_as_f64),
            _ => None,
        }
        .ok_or_else(|| SerdeError::custom("Order qty not found or invalid"))?;

        Ok(DeOrder { price, qty })
    }
}

pub struct DepthPayload {
    pub last_update_id: u64,
    pub time: UnixMs,
    pub bids: Vec<DeOrder>,
    pub asks: Vec<DeOrder>,
}

pub enum DepthUpdate {
    Snapshot(DepthPayload),
    /// A snapshot that keeps the levels outside its own price range (see `Depth::complete`).
    MergeSnapshot(DepthPayload),
    Diff(DepthPayload),
}

#[derive(Clone, Default)]
pub struct Depth {
    pub bids: BTreeMap<Price, Qty>,
    pub asks: BTreeMap<Price, Qty>,
    /// Price ranges (low, high) where the book is known in full: covered by a snapshot since
    /// the stream connected and kept up by the diffs since. Outside them a book that merges its
    /// snapshots (Binance) holds only the levels that changed while connected. Empty: unknown
    /// (the whole book is taken as complete).
    pub complete: Vec<(Price, Price)>,
    /// Units added to the source market's prices (the gold CFD's offset; 0: none).
    pub shift: i64,
    /// The source market's prices were multiplied by this (the US100 CFD's ratio; 0: not).
    pub ratio: f64,
}

/// Most separate complete ranges kept (the oldest go first).
const MAX_COMPLETE_RANGES: usize = 16;

fn add_complete_range(ranges: &mut Vec<(Price, Price)>, low: Price, high: Price) {
    let (mut low, mut high) = (low, high);
    ranges.retain(|&(l, h)| {
        if l <= high && h >= low {
            low = low.min(l);
            high = high.max(h);
            false
        } else {
            true
        }
    });
    ranges.push((low, high));
    if ranges.len() > MAX_COMPLETE_RANGES {
        ranges.remove(0);
    }
}

impl std::fmt::Debug for Depth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Depth")
            .field("bids", &self.bids.len())
            .field("asks", &self.asks.len())
            .finish()
    }
}

impl Depth {
    fn update_with_qty_norm(
        &mut self,
        diff: &DepthPayload,
        min_ticksize: MinTicksize,
        qty_norm: Option<QtyNormalization>,
    ) {
        Self::diff_price_levels(&mut self.bids, &diff.bids, min_ticksize, qty_norm);
        Self::diff_price_levels(&mut self.asks, &diff.asks, min_ticksize, qty_norm);
    }

    fn diff_price_levels(
        price_map: &mut BTreeMap<Price, Qty>,
        orders: &[DeOrder],
        min_ticksize: MinTicksize,
        qty_norm: Option<QtyNormalization>,
    ) {
        orders.iter().for_each(|order| {
            let normalized_qty = qty_norm
                .map(|normalizer| normalizer.normalize(order.qty, order.price))
                .unwrap_or(order.qty);

            let price = Price::from_f64(order.price).round_to_min_tick(min_ticksize);
            let qty = Qty::from_f64(normalized_qty);

            if qty.is_zero() {
                price_map.remove(&price);
            } else {
                price_map.insert(price, qty);
            }
        });
    }

    fn replace_all_with_qty_norm(
        &mut self,
        snapshot: &DepthPayload,
        min_ticksize: MinTicksize,
        qty_norm: Option<QtyNormalization>,
    ) {
        self.bids = snapshot
            .bids
            .iter()
            .map(|de_order| {
                let normalized_qty = qty_norm
                    .map(|normalizer| normalizer.normalize(de_order.qty, de_order.price))
                    .unwrap_or(de_order.qty);

                (
                    Price::from_f64(de_order.price).round_to_min_tick(min_ticksize),
                    Qty::from_f64(normalized_qty),
                )
            })
            .collect::<BTreeMap<Price, Qty>>();
        self.asks = snapshot
            .asks
            .iter()
            .map(|de_order| {
                let normalized_qty = qty_norm
                    .map(|normalizer| normalizer.normalize(de_order.qty, de_order.price))
                    .unwrap_or(de_order.qty);

                (
                    Price::from_f64(de_order.price).round_to_min_tick(min_ticksize),
                    Qty::from_f64(normalized_qty),
                )
            })
            .collect::<BTreeMap<Price, Qty>>();
    }

    /// A snapshot laid over the book: inside the snapshot's price range it replaces the book,
    /// outside it the levels seen so far stay (the diff stream keeps them current).
    fn merge_snapshot_with_qty_norm(
        &mut self,
        snapshot: &DepthPayload,
        min_ticksize: MinTicksize,
        qty_norm: Option<QtyNormalization>,
    ) {
        let price = |o: &DeOrder| Price::from_f64(o.price).round_to_min_tick(min_ticksize);
        let low = snapshot.bids.iter().map(price).min();
        let high = snapshot.asks.iter().map(price).max();
        let (Some(low), Some(high)) = (low, high) else {
            self.replace_all_with_qty_norm(snapshot, min_ticksize, qty_norm);
            self.complete.clear();
            return;
        };
        // no bid at or above the snapshot's lowest bid, no ask at or below its highest ask,
        // other than the snapshot's own
        self.bids.retain(|p, _| *p < low);
        self.asks.retain(|p, _| *p > high);
        Self::diff_price_levels(&mut self.bids, &snapshot.bids, min_ticksize, qty_norm);
        Self::diff_price_levels(&mut self.asks, &snapshot.asks, min_ticksize, qty_norm);
        add_complete_range(&mut self.complete, low, high);
    }

    /// Whether `price` lies where the book is known in full.
    pub fn is_complete_at(&self, price: Price) -> bool {
        self.complete.is_empty()
            || self
                .complete
                .iter()
                .any(|&(low, high)| price >= low && price <= high)
    }

    pub fn mid_price(&self) -> Option<Price> {
        match (self.asks.first_key_value(), self.bids.last_key_value()) {
            (Some((ask_price, _)), Some((bid_price, _))) => Some((*ask_price + *bid_price) / 2),
            _ => None,
        }
    }
}

#[derive(Default)]
pub struct LocalDepthCache {
    pub last_update_id: u64,
    pub time: UnixMs,
    pub depth: Arc<Depth>,
}

impl LocalDepthCache {
    /// A fresh snapshot laid over a live book (see `Depth::complete`) while the diffs kept
    /// coming: `applied` holds the diffs applied since the snapshot was asked for, in order.
    /// Those newer than the snapshot are applied again over it (a diff sets absolute sizes, so
    /// repeating one is harmless); the book's update id stays the live one.
    pub fn refresh_with_snapshot<'a>(
        &mut self,
        snapshot: &DepthPayload,
        applied: impl IntoIterator<Item = &'a DepthPayload>,
        min_ticksize: MinTicksize,
        qty_norm: Option<QtyNormalization>,
    ) {
        let depth = Arc::make_mut(&mut self.depth);
        depth.merge_snapshot_with_qty_norm(snapshot, min_ticksize, qty_norm);
        for diff in applied {
            if diff.last_update_id > snapshot.last_update_id {
                depth.update_with_qty_norm(diff, min_ticksize, qty_norm);
            }
        }
    }

    pub fn update(&mut self, new_depth: DepthUpdate, min_ticksize: MinTicksize) {
        self.update_with_qty_norm(new_depth, min_ticksize, None);
    }

    pub fn update_with_qty_norm(
        &mut self,
        new_depth: DepthUpdate,
        min_ticksize: MinTicksize,
        qty_norm: Option<QtyNormalization>,
    ) {
        match new_depth {
            DepthUpdate::Snapshot(snapshot) => {
                self.last_update_id = snapshot.last_update_id;
                self.time = snapshot.time;

                let depth = Arc::make_mut(&mut self.depth);
                depth.replace_all_with_qty_norm(&snapshot, min_ticksize, qty_norm);
                depth.complete.clear();
            }
            DepthUpdate::MergeSnapshot(snapshot) => {
                self.last_update_id = snapshot.last_update_id;
                self.time = snapshot.time;

                let depth = Arc::make_mut(&mut self.depth);
                depth.merge_snapshot_with_qty_norm(&snapshot, min_ticksize, qty_norm);
            }
            DepthUpdate::Diff(diff) => {
                self.last_update_id = diff.last_update_id;
                self.time = diff.time;

                let depth = Arc::make_mut(&mut self.depth);
                depth.update_with_qty_norm(&diff, min_ticksize, qty_norm);
            }
        }
    }
}

#[cfg(test)]
mod merge_tests {
    use super::*;

    fn payload(bids: &[(f64, f64)], asks: &[(f64, f64)]) -> DepthPayload {
        let orders = |v: &[(f64, f64)]| {
            v.iter()
                .map(|&(price, qty)| DeOrder { price, qty })
                .collect()
        };
        DepthPayload {
            last_update_id: 1,
            time: UnixMs::default(),
            bids: orders(bids),
            asks: orders(asks),
        }
    }

    #[test]
    fn merge_keeps_far_levels_and_replaces_the_snapshot_range() {
        let tick = MinTicksize::new(-2);
        let mut cache = LocalDepthCache::default();
        cache.update(
            DepthUpdate::MergeSnapshot(payload(&[(99.0, 1.0), (98.0, 1.0)], &[(101.0, 1.0)])),
            tick,
        );
        // a far bid and a far ask seen live
        cache.update(
            DepthUpdate::Diff(payload(&[(90.0, 5.0)], &[(120.0, 7.0)])),
            tick,
        );
        // price moved up: the new snapshot covers 100..=103 only
        cache.update(
            DepthUpdate::MergeSnapshot(payload(&[(101.0, 2.0), (100.0, 2.0)], &[(103.0, 2.0)])),
            tick,
        );
        let d = &cache.depth;
        let bids: Vec<f64> = d.bids.keys().map(|p| p.to_f64()).collect();
        let asks: Vec<f64> = d.asks.keys().map(|p| p.to_f64()).collect();
        assert_eq!(bids, vec![90.0, 98.0, 99.0, 100.0, 101.0]);
        // the old ask at 101 is inside the new snapshot's range and not in it: gone
        assert_eq!(asks, vec![103.0, 120.0]);
        assert!(d.is_complete_at(Price::from_f64(98.5)));
        assert!(d.is_complete_at(Price::from_f64(102.0)));
        assert!(!d.is_complete_at(Price::from_f64(90.0)));
        assert!(!d.is_complete_at(Price::from_f64(110.0)));
    }

    #[test]
    fn refresh_replays_the_diffs_newer_than_the_snapshot() {
        let tick = MinTicksize::new(-2);
        let mut cache = LocalDepthCache::default();
        cache.update(
            DepthUpdate::MergeSnapshot(payload(&[(99.0, 1.0)], &[(101.0, 1.0)])),
            tick,
        );
        let mut d5 = payload(&[(99.0, 3.0)], &[]);
        d5.last_update_id = 5;
        let mut d7 = payload(&[(99.0, 4.0), (80.0, 9.0)], &[]);
        d7.last_update_id = 7;
        cache.update(DepthUpdate::Diff(payload(&[], &[])), tick);
        cache.last_update_id = 7;
        // the snapshot was taken at id 6: 99 -> 3 there; d7 must win again
        let mut snap = payload(&[(99.0, 3.0)], &[(101.0, 1.0)]);
        snap.last_update_id = 6;
        cache.refresh_with_snapshot(&snap, [&d5, &d7], tick, None);
        assert_eq!(cache.last_update_id, 7);
        let qty = |p: f64| {
            cache
                .depth
                .bids
                .get(&Price::from_f64(p))
                .map(|q| q.to_f64())
        };
        assert_eq!(qty(99.0), Some(4.0));
        assert_eq!(qty(80.0), Some(9.0));
    }
}
