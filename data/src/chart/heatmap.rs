pub mod indicators;

use super::Basis;
use super::aggr::time::DataPoint;
use exchange::unit::MinQtySize;
use exchange::unit::price::{Price, PriceStep};
use exchange::unit::qty::{Qty, SizeUnit, volume_size_unit};
use exchange::{Timeframe, UnixMs, adapter::MarketKind, depth::Depth};

use rustc_hash::{FxBuildHasher, FxHashMap};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, ops::ControlFlow, sync::Arc};

pub const CLEANUP_THRESHOLD: usize = 4800;

#[derive(Debug, Copy, Clone, PartialEq, Deserialize, Serialize)]
pub struct Config {
    pub trade_size_filter: f32,
    pub order_size_filter: f32,
    pub trade_size_scale: Option<i32>,
    pub coalescing: Option<CoalesceKind>,
    #[serde(default)]
    pub color_scale: ColorScale,
    /// Resting sizes at or above this percentile of the visible book paint at full intensity.
    /// 100 = the visible maximum (one large order then washes out the rest of the map).
    #[serde(default = "default_upper_cutoff_pct")]
    pub upper_cutoff_pct: f32,
    /// How executed trades are drawn over the book.
    #[serde(default)]
    pub trade_bubbles: TradeBubbles,
    #[serde(default = "default_true")]
    pub price_path: bool,
    /// Current bid, ask and spread readout at the edge of the heatmap.
    #[serde(default = "default_true")]
    pub quote_guides: bool,
    #[serde(default = "default_true")]
    pub book_meters: bool,
    /// The XAUUSD and US100 CFDs: other exchanges' order books laid over Binance's.
    #[serde(default = "default_true")]
    pub venue_books: bool,
    /// Marks where far more traded at a price than was shown there.
    #[serde(default = "default_true")]
    pub icebergs: bool,
    /// Fit a new view to the recent Order Book once, when it opens.
    #[serde(default = "default_true")]
    pub fit_recent_book: bool,
    /// Bookmap's lower cutoff: resting sizes under this share (%) of the full-colour level stay
    /// dark, so thin noise does not fill the map.
    #[serde(default = "default_lower_cutoff_pct")]
    pub lower_cutoff_pct: f32,
    /// Contrast of the colour curve: higher keeps mid-sized levels darker, only walls glow.
    #[serde(default = "default_contrast")]
    pub contrast: f32,
    /// Trade bubbles: show only the largest `auto_trade_show_pct` % of what is on screen, so
    /// the filter fits any market (gold, BTC, an index) without typing sizes.
    #[serde(default = "default_true")]
    pub trade_filter_auto: bool,
    #[serde(default = "default_auto_trade_show_pct")]
    pub auto_trade_show_pct: f32,
    /// Traded value written beside the trade bubbles ("$5.8M"), OpenMarket style.
    #[serde(default = "default_true")]
    pub bubble_values: bool,
    /// Bubbles smaller than this radius (px) stay unlabelled.
    #[serde(default = "default_bubble_value_min_px")]
    pub bubble_value_min_px: f32,
    /// The label in quote currency (volume x price); false = size in the base asset.
    #[serde(default = "default_true")]
    pub bubble_value_quote: bool,
}

pub const DEFAULT_BUBBLE_VALUE_MIN_PX: f32 = 9.0;

fn default_bubble_value_min_px() -> f32 {
    DEFAULT_BUBBLE_VALUE_MIN_PX
}

/// One-click looks for the liquidity colours: lower cutoff, upper cutoff and contrast together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContrastPreset {
    /// Thin books (an index CFD, a quiet session): almost every level shows.
    ThinBook,
    /// The adaptive default.
    Balanced,
    /// Only the real walls glow; ordinary levels stay dark.
    WallsOnly,
    /// Everything in the book, flat curve: for reading the full ladder.
    FullDetail,
}

impl ContrastPreset {
    pub const ALL: [ContrastPreset; 4] = [
        Self::ThinBook,
        Self::Balanced,
        Self::WallsOnly,
        Self::FullDetail,
    ];

    /// (lower cutoff %, upper cutoff %, contrast)
    pub const fn values(self) -> (f32, f32, f32) {
        match self {
            Self::ThinBook => (15.0, 94.0, 1.0),
            Self::Balanced => (
                DEFAULT_LOWER_CUTOFF_PCT,
                DEFAULT_UPPER_CUTOFF_PCT,
                DEFAULT_CONTRAST,
            ),
            Self::WallsOnly => (55.0, 99.0, 2.0),
            Self::FullDetail => (0.0, 90.0, 0.7),
        }
    }

    pub fn apply(self, config: Config) -> Config {
        let (lower_cutoff_pct, upper_cutoff_pct, contrast) = self.values();
        Config {
            lower_cutoff_pct,
            upper_cutoff_pct,
            contrast,
            ..config
        }
    }

    /// The preset the config matches, if any.
    pub fn of(config: &Config) -> Option<Self> {
        Self::ALL.into_iter().find(|preset| {
            let (lower, upper, contrast) = preset.values();
            (config.lower_cutoff_pct - lower).abs() < 0.01
                && (config.upper_cutoff_pct - upper).abs() < 0.01
                && (config.contrast - contrast).abs() < 0.01
        })
    }
}

impl std::fmt::Display for ContrastPreset {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::ThinBook => "Thin book",
            Self::Balanced => "Balanced",
            Self::WallsOnly => "Walls only",
            Self::FullDetail => "Full detail",
        })
    }
}

pub const DEFAULT_LOWER_CUTOFF_PCT: f32 = 35.0;
pub const DEFAULT_CONTRAST: f32 = 1.3;
pub const DEFAULT_AUTO_TRADE_SHOW_PCT: f32 = 30.0;

fn default_lower_cutoff_pct() -> f32 {
    DEFAULT_LOWER_CUTOFF_PCT
}

fn default_contrast() -> f32 {
    DEFAULT_CONTRAST
}

fn default_true() -> bool {
    true
}

fn default_auto_trade_show_pct() -> f32 {
    DEFAULT_AUTO_TRADE_SHOW_PCT
}

/// The size a trade (bubble) must exceed to show, from the sizes on screen: the largest
/// `show_pct` % pass. Reorders `sizes`.
pub fn auto_trade_threshold(sizes: &mut [f64], show_pct: f32) -> f64 {
    if sizes.is_empty() || show_pct >= 100.0 {
        return 0.0;
    }
    let keep = ((sizes.len() as f64) * (show_pct.clamp(1.0, 100.0) as f64) / 100.0).ceil() as usize;
    let idx = sizes.len().saturating_sub(keep.max(1));
    let (_, nth, _) = sizes.select_nth_unstable_by(idx, |a, b| a.total_cmp(b));
    // strictly larger passes: step just under the cut value
    *nth * (1.0 - 1e-9)
}

/// Trade markers on the heatmap.
#[derive(Debug, Default, Copy, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub enum TradeBubbles {
    /// One bubble per time column (Bookmap style): area by traded volume, buy / sell split
    /// as a pie, outlined, at the volume-weighted price.
    #[default]
    Bookmap,
    /// One dot per price level and side, as upstream Flowsurface draws them.
    PerLevel,
    Off,
}

impl TradeBubbles {
    pub const ALL: [TradeBubbles; 3] = [
        TradeBubbles::Bookmap,
        TradeBubbles::PerLevel,
        TradeBubbles::Off,
    ];
}

impl std::fmt::Display for TradeBubbles {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            TradeBubbles::Bookmap => "Bubbles",
            TradeBubbles::PerLevel => "Per level",
            TradeBubbles::Off => "Off",
        })
    }
}

impl Default for Config {
    fn default() -> Self {
        Config {
            trade_size_filter: 0.0,
            order_size_filter: 0.0,
            trade_size_scale: Some(100),
            coalescing: Some(CoalesceKind::Average(0.15)),
            color_scale: ColorScale::default(),
            upper_cutoff_pct: DEFAULT_UPPER_CUTOFF_PCT,
            trade_bubbles: TradeBubbles::default(),
            price_path: true,
            quote_guides: true,
            book_meters: true,
            venue_books: true,
            icebergs: true,
            fit_recent_book: true,
            lower_cutoff_pct: DEFAULT_LOWER_CUTOFF_PCT,
            contrast: DEFAULT_CONTRAST,
            trade_filter_auto: true,
            auto_trade_show_pct: DEFAULT_AUTO_TRADE_SHOW_PCT,
            bubble_values: true,
            bubble_value_min_px: DEFAULT_BUBBLE_VALUE_MIN_PX,
            bubble_value_quote: true,
        }
    }
}

pub const DEFAULT_UPPER_CUTOFF_PCT: f32 = 97.0;
pub const MIN_UPPER_CUTOFF_PCT: f32 = 50.0;
pub const MAX_UPPER_CUTOFF_PCT: f32 = 100.0;

fn default_upper_cutoff_pct() -> f32 {
    DEFAULT_UPPER_CUTOFF_PCT
}

/// How resting liquidity is coloured on the heatmap.
#[derive(Debug, Default, Copy, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub enum ColorScale {
    /// Bid and ask each in their own colour, intensity as opacity.
    Sides,
    /// One spectrum for both sides: deep blue -> cyan -> yellow -> red.
    #[default]
    Thermal,
    /// One spectrum for both sides: black -> crimson -> orange -> white.
    Ember,
}

impl ColorScale {
    pub const ALL: [ColorScale; 3] = [ColorScale::Thermal, ColorScale::Ember, ColorScale::Sides];

    /// Index read by the heatmap shader.
    pub fn shader_mode(self) -> f32 {
        match self {
            ColorScale::Sides => 0.0,
            ColorScale::Thermal => 1.0,
            ColorScale::Ember => 2.0,
        }
    }
}

impl std::fmt::Display for ColorScale {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            ColorScale::Sides => "Bid / Ask",
            ColorScale::Thermal => "Thermal",
            ColorScale::Ember => "Ember",
        })
    }
}

/// Nearest-rank percentile of `sizes`, each counted `weight` times, by a histogram with 64 steps
/// per doubling: the largest size in the step the rank falls in, so at most 1.1 % over the exact one.
pub fn weighted_percentile(sizes: impl Iterator<Item = (Qty, u64)>, pct: f32) -> Qty {
    const STEPS_PER_DOUBLING: f64 = 64.0;
    const STEPS: usize = 64 * 64;
    // sizes from 2^-24 up
    let step_of = |qty: Qty| {
        (((qty.to_f64().max(f64::MIN_POSITIVE).log2() + 24.0) * STEPS_PER_DOUBLING).max(0.0)
            as usize)
            .min(STEPS - 1)
    };
    let mut steps = vec![(0_u64, Qty::ZERO); STEPS];
    let mut total = 0_u64;
    for (qty, weight) in sizes {
        if weight == 0 {
            continue;
        }
        let step = &mut steps[step_of(qty)];
        step.0 += weight;
        step.1 = step.1.max(qty);
        total += weight;
    }
    let rank = ((f64::from(pct.clamp(0.0, 100.0)) / 100.0 * total as f64).ceil() as u64).max(1);
    let mut below = 0;
    for (weight, largest) in steps {
        below += weight;
        if below >= rank {
            return largest;
        }
    }
    Qty::ZERO
}

#[derive(Debug, Clone)]
pub struct SettingsSnapshot {
    pub config: Option<Config>,
    pub indicators: indicators::HeatmapIndicatorConfig,
}

#[derive(Clone, Default)]
pub struct HeatmapDataPoint {
    pub grouped_trades: Arc<[GroupedTrade]>,
    pub buy_sell: (Qty, Qty),
}

impl DataPoint for HeatmapDataPoint {
    fn add_trade(&mut self, trade: &exchange::Trade, step: PriceStep) {
        let grouped_price: Price = trade.price.round_to_side_step(trade.is_sell, step);

        match self
            .grouped_trades
            .binary_search_by(|probe| probe.compare_with(grouped_price, trade.is_sell))
        {
            Ok(index) => Arc::make_mut(&mut self.grouped_trades)[index].qty += trade.qty,
            Err(index) => {
                let mut trades = self.grouped_trades.to_vec();
                trades.insert(
                    index,
                    GroupedTrade {
                        is_sell: trade.is_sell,
                        price: grouped_price,
                        qty: trade.qty,
                    },
                );
                self.grouped_trades = trades.into();
            }
        }

        if trade.is_sell {
            self.buy_sell.1 += trade.qty;
        } else {
            self.buy_sell.0 += trade.qty;
        }
    }

    fn clear_trades(&mut self) {
        self.grouped_trades = Arc::default();
        self.buy_sell = (Qty::default(), Qty::default());
    }
}

#[derive(Default, Debug, Clone, Copy, PartialEq)]
pub struct OrderRun {
    pub start_time: UnixMs,
    pub until_time: UnixMs,
    pub qty: Qty,
    pub is_bid: bool,
}

impl OrderRun {
    pub fn new(start_time: UnixMs, aggr_time: Timeframe, qty: Qty, is_bid: bool) -> Self {
        OrderRun {
            start_time,
            until_time: start_time.saturating_add(aggr_time.to_milliseconds()),
            qty,
            is_bid,
        }
    }

    pub fn with_range(&self, earliest: UnixMs, latest: UnixMs) -> Option<&OrderRun> {
        if self.start_time <= latest && self.until_time >= earliest {
            Some(self)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct HistoricalDepth {
    price_levels: BTreeMap<Price, Arc<Vec<OrderRun>>>,
    pub aggr_time: Timeframe,
    tick_size: PriceStep,
    min_order_qty: MinQtySize,
    last_snapshot_time: Option<UnixMs>,
    best_quotes: BTreeMap<UnixMs, (Price, Price)>,
    lineage: Lineage,
}

/// Stays the same while a history only grows at its live end; a change further back gives it a
/// new one, and the saved file is then written whole (`saved::encode_since`).
#[derive(Debug, Clone, Copy)]
struct Lineage(u64);

impl Lineage {
    fn fresh() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Self(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
    }
}

/// Not part of the recorded book.
impl PartialEq for Lineage {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

pub enum DepthSnapshotUpdate {
    Stale,
    Continuous,
}

/// Saved heatmap history: the book's order runs and the trades per time column, so a heatmap
/// reopened on the same market continues where it was (exchanges publish no past order book).
pub mod saved {
    use super::*;

    const MAGIC: &[u8; 6] = b"VXHM01";

    struct Reader<'a>(&'a [u8]);
    impl Reader<'_> {
        fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
            let (head, rest) = self.0.split_first_chunk::<N>()?;
            self.0 = rest;
            Some(*head)
        }
        fn u64(&mut self) -> Option<u64> {
            self.take::<8>().map(u64::from_le_bytes)
        }
        fn i64(&mut self) -> Option<i64> {
            self.take::<8>().map(i64::from_le_bytes)
        }
        fn u32(&mut self) -> Option<u32> {
            self.take::<4>().map(u32::from_le_bytes)
        }
        fn u8(&mut self) -> Option<u8> {
            self.take::<1>().map(|b| b[0])
        }
    }

    pub fn last_snapshot(bytes: &[u8]) -> Option<UnixMs> {
        let mut reader = Reader(bytes.strip_prefix(MAGIC.as_slice())?);
        reader.take::<16>()?;
        reader.u64().filter(|time| *time > 0).map(UnixMs::new)
    }

    fn count(out: &mut Vec<u8>, items: usize) {
        out.extend_from_slice(&(items as u32).to_le_bytes());
    }

    fn put_levels<'a>(
        out: &mut Vec<u8>,
        levels: impl ExactSizeIterator<Item = (&'a Price, &'a [OrderRun])>,
    ) {
        count(out, levels.len());
        for (price, runs) in levels {
            out.extend_from_slice(&price.units.to_le_bytes());
            count(out, runs.len());
            for run in runs {
                out.extend_from_slice(&run.start_time.as_u64().to_le_bytes());
                out.extend_from_slice(&run.until_time.as_u64().to_le_bytes());
                out.extend_from_slice(&run.qty.units_i64_saturating().to_le_bytes());
                out.push(u8::from(run.is_bid));
            }
        }
    }

    fn put_columns<'a>(
        out: &mut Vec<u8>,
        columns: impl ExactSizeIterator<Item = (&'a UnixMs, &'a HeatmapDataPoint)>,
    ) {
        count(out, columns.len());
        for (time, point) in columns {
            out.extend_from_slice(&time.as_u64().to_le_bytes());
            count(out, point.grouped_trades.len());
            for t in point.grouped_trades.iter() {
                out.extend_from_slice(&t.price.units.to_le_bytes());
                out.extend_from_slice(&t.qty.units_i64_saturating().to_le_bytes());
                out.push(u8::from(t.is_sell));
            }
        }
    }

    fn put_quotes<'a>(
        out: &mut Vec<u8>,
        quotes: impl Iterator<Item = (&'a UnixMs, &'a (Price, Price))> + Clone,
    ) {
        count(out, quotes.clone().count());
        for (time, (bid, ask)) in quotes {
            out.extend_from_slice(&time.as_u64().to_le_bytes());
            out.extend_from_slice(&bid.units.to_le_bytes());
            out.extend_from_slice(&ask.units.to_le_bytes());
        }
    }

    /// The order runs and trades as bytes.
    pub fn encode(
        depth: &HistoricalDepth,
        trades: &crate::aggr::time::TimeSeries<HeatmapDataPoint>,
    ) -> Vec<u8> {
        let orders: usize = depth
            .price_levels
            .values()
            .map(|runs| 12 + 25 * runs.len())
            .sum();
        let tape: usize = trades
            .datapoints
            .values()
            .map(|point| 12 + 17 * point.grouped_trades.len())
            .sum();
        let mut out = Vec::with_capacity(42 + orders + tape + 24 * depth.best_quotes.len());
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&depth.aggr_time_ms().to_le_bytes());
        out.extend_from_slice(&depth.tick_size.units.to_le_bytes());
        out.extend_from_slice(
            &depth
                .last_snapshot_time
                .map_or(0, UnixMs::as_u64)
                .to_le_bytes(),
        );
        let levels = depth.price_levels.iter();
        put_levels(&mut out, levels.map(|(price, runs)| (price, &runs[..])));
        put_columns(&mut out, trades.datapoints.iter());
        // Optional trailer: older files end after the trades, and older readers ignore it.
        put_quotes(&mut out, depth.best_quotes.iter());
        out
    }

    type Tape = crate::aggr::time::TimeSeries<HeatmapDataPoint>;
    type Columns = BTreeMap<UnixMs, (usize, Qty, Qty)>;

    fn columns(trades: &Tape) -> Columns {
        trades
            .datapoints
            .iter()
            .map(|(time, point)| {
                let (buy, sell) = point.buy_sell;
                (*time, (point.grouped_trades.len(), buy, sell))
            })
            .collect()
    }

    /// What a file and the pieces appended to it hold, so the next save adds only the rest.
    pub struct Written {
        lineage: u64,
        base: Base,
        last: UnixMs,
        columns: Columns,
    }

    /// The whole file a piece belongs to.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Base {
        pub bytes: u64,
        pub snapshot: u64,
    }

    impl Written {
        /// After `bytes`, the whole of this history, was written.
        pub fn whole(depth: &HistoricalDepth, trades: &Tape, bytes: &[u8]) -> Option<Self> {
            let last = depth.last_snapshot_time?;
            Some(Self {
                lineage: depth.lineage.0,
                base: Base {
                    bytes: bytes.len() as u64,
                    snapshot: last.as_u64(),
                },
                last,
                columns: columns(trades),
            })
        }

        pub fn base(&self) -> Base {
            self.base
        }

        /// Whether `depth` is the history written, longer or the same.
        pub fn continued_by(&self, depth: &HistoricalDepth) -> bool {
            self.lineage == depth.lineage.0 && depth.last_snapshot_time >= Some(self.last)
        }

        /// The piece to append for `depth` and what is written then; nothing when nothing is new.
        pub fn piece(&self, depth: &HistoricalDepth, trades: &Tape) -> Option<(Vec<u8>, Self)> {
            let last = depth.last_snapshot_time?;
            let columns = columns(trades);
            let changed: Vec<_> = trades
                .datapoints
                .iter()
                .filter(|(time, _)| self.columns.get(time) != columns.get(time))
                .collect();
            if last == self.last && changed.is_empty() {
                return None;
            }
            let from = self.last.floor_to(depth.aggr_time);
            let mut out = Vec::new();
            out.extend_from_slice(&from.as_u64().to_le_bytes());
            let levels: Vec<_> = depth
                .price_levels
                .iter()
                .filter_map(|(price, runs)| {
                    let first = runs.partition_point(|run| run.until_time < from);
                    (first < runs.len()).then(|| (price, &runs[first..]))
                })
                .collect();
            put_levels(&mut out, levels.into_iter());
            put_columns(&mut out, changed.into_iter());
            put_quotes(&mut out, depth.best_quotes.range(from..));
            let written = Self {
                lineage: self.lineage,
                base: self.base,
                last,
                columns,
            };
            Some((seal(self.base, last, &out), written))
        }
    }

    const PIECE: &[u8; 4] = b"VXHP";
    const PIECE_HEAD: usize = 36;

    /// A piece as it is stored: head, checksum, packed body.
    fn seal(base: Base, last: UnixMs, body: &[u8]) -> Vec<u8> {
        use std::io::Write;
        let mut packed = flate2::write::DeflateEncoder::new(
            Vec::with_capacity(body.len() / 2),
            flate2::Compression::fast(),
        );
        // writing to memory does not fail
        let _ = packed.write_all(body);
        let packed = packed.finish().unwrap_or_default();
        let mut out = Vec::with_capacity(PIECE_HEAD + packed.len());
        out.extend_from_slice(PIECE);
        out.extend_from_slice(&base.bytes.to_le_bytes());
        out.extend_from_slice(&base.snapshot.to_le_bytes());
        out.extend_from_slice(&last.as_u64().to_le_bytes());
        out.extend_from_slice(&(packed.len() as u32).to_le_bytes());
        out.extend_from_slice(&checksum(&out, &packed).to_le_bytes());
        out.extend_from_slice(&packed);
        out
    }

    fn checksum(head: &[u8], packed: &[u8]) -> u32 {
        let mut sum = flate2::Crc::new();
        sum.update(head);
        sum.update(packed);
        sum.sum()
    }

    /// The base, newest snapshot and body length a piece's head names.
    pub fn piece_head(head: &[u8]) -> Option<(Base, UnixMs, u64)> {
        let mut r = Reader(head.strip_prefix(PIECE.as_slice())?);
        let base = Base {
            bytes: r.u64()?,
            snapshot: r.u64()?,
        };
        Some((base, UnixMs::new(r.u64()?), u64::from(r.u32()?)))
    }

    pub const fn piece_head_len() -> usize {
        PIECE_HEAD
    }

    /// The bodies of the whole pieces appended for `base`, up to the first damaged one (the
    /// program or the PC stopped while it was written).
    fn bodies(mut log: &[u8], base: Base) -> Vec<(UnixMs, Vec<u8>)> {
        use std::io::Read;
        let mut out = Vec::new();
        while let Some((head, rest)) = log.split_at_checked(PIECE_HEAD) {
            let Some((of, last, len)) = piece_head(head) else {
                break;
            };
            let Some((packed, rest)) = rest.split_at_checked(len as usize) else {
                break;
            };
            let (fields, sum) = head.split_at(PIECE_HEAD - 4);
            if of != base || checksum(fields, packed).to_le_bytes() != sum {
                break;
            }
            let mut body = Vec::new();
            if flate2::read::DeflateDecoder::new(packed)
                .read_to_end(&mut body)
                .is_err()
            {
                break;
            }
            out.push((last, body));
            log = rest;
        }
        out
    }

    fn read_levels(r: &mut Reader) -> Option<Vec<(Price, Vec<OrderRun>)>> {
        let mut levels = Vec::new();
        for _ in 0..r.u32()? {
            let price = Price { units: r.i64()? };
            let n = r.u32()? as usize;
            let mut runs = Vec::with_capacity(n.min(1 << 20));
            for _ in 0..n {
                runs.push(OrderRun {
                    start_time: UnixMs::new(r.u64()?),
                    until_time: UnixMs::new(r.u64()?),
                    qty: Qty::from_units(r.i64()?.into()),
                    is_bid: r.u8()? != 0,
                });
            }
            levels.push((price, runs));
        }
        Some(levels)
    }

    type SavedColumns = Vec<(UnixMs, Vec<exchange::Trade>)>;

    fn read_columns(r: &mut Reader) -> Option<SavedColumns> {
        let mut trades = Vec::new();
        for _ in 0..r.u32()? {
            let time = UnixMs::new(r.u64()?);
            let n = r.u32()? as usize;
            let mut column = Vec::with_capacity(n.min(1 << 16));
            for _ in 0..n {
                let price = Price { units: r.i64()? };
                let qty = Qty::from_units(r.i64()?.into());
                column.push(exchange::Trade {
                    aggregate_id: 0,
                    time,
                    is_sell: r.u8()? != 0,
                    price,
                    qty,
                });
            }
            trades.push((time, column));
        }
        Some(trades)
    }

    fn read_quotes(r: &mut Reader) -> Option<Vec<(UnixMs, (Price, Price))>> {
        let mut quotes = Vec::new();
        for _ in 0..r.u32()? {
            let time = UnixMs::new(r.u64()?);
            let bid = Price { units: r.i64()? };
            let ask = Price { units: r.i64()? };
            quotes.push((time, (bid, ask)));
        }
        Some(quotes)
    }

    /// Order runs and trades (time column, its trades) saved for this time step and tick size:
    /// the whole file, then the pieces appended since (`log`, may be empty).
    pub fn decode(
        bytes: &[u8],
        log: &[u8],
        min_order_qty: MinQtySize,
        tick_size: PriceStep,
        basis: Basis,
    ) -> Option<(HistoricalDepth, Vec<(UnixMs, Vec<exchange::Trade>)>)> {
        let mut r = Reader(bytes.strip_prefix(MAGIC.as_slice())?);
        let mut depth = HistoricalDepth::new(min_order_qty, tick_size, basis);
        if r.u64()? != depth.aggr_time_ms() || r.i64()? != tick_size.units {
            return None;
        }
        let last = r.u64()?;
        depth.last_snapshot_time = (last > 0).then(|| UnixMs::new(last));
        for (price, runs) in read_levels(&mut r)? {
            depth.price_levels.insert(price, Arc::new(runs));
        }
        let mut trades = read_columns(&mut r)?;
        if !r.0.is_empty() {
            depth.best_quotes.extend(read_quotes(&mut r)?);
        }
        let base = Base {
            bytes: bytes.len() as u64,
            snapshot: last,
        };
        let pieces = pieces(log, base);
        if !pieces.is_empty() {
            let mut columns: BTreeMap<_, _> = trades.into_iter().collect();
            for piece in pieces {
                // what stood at the end of the last piece may have changed since
                for (price, runs) in piece.levels {
                    let level = Arc::make_mut(depth.price_levels.entry(price).or_default());
                    level.truncate(level.partition_point(|run| run.until_time < piece.from));
                    level.extend(runs);
                }
                drop(depth.best_quotes.split_off(&piece.from));
                depth.best_quotes.extend(piece.quotes);
                columns.extend(piece.columns);
                depth.last_snapshot_time = Some(piece.last);
            }
            trades = columns.into_iter().collect();
        }
        depth.hold_recorded();
        Some((depth, trades))
    }

    struct Piece {
        from: UnixMs,
        last: UnixMs,
        levels: Vec<(Price, Vec<OrderRun>)>,
        columns: SavedColumns,
        quotes: Vec<(UnixMs, (Price, Price))>,
    }

    fn pieces(log: &[u8], base: Base) -> Vec<Piece> {
        bodies(log, base)
            .into_iter()
            .map_while(|(last, body)| {
                let mut r = Reader(&body);
                Some(Piece {
                    from: UnixMs::new(r.u64()?),
                    last,
                    levels: read_levels(&mut r)?,
                    columns: read_columns(&mut r)?,
                    quotes: read_quotes(&mut r)?,
                })
            })
            .collect()
    }
}

/// A book without an update for longer than this may have been lost: not held.
pub const BOOK_HOLD_MS: u64 = 1_000;

/// Whether the book of column `last` stands until the one of column `next`.
fn is_held(last: UnixMs, next: UnixMs, interval: u64) -> bool {
    next.saturating_diff(last) <= BOOK_HOLD_MS.max(interval)
}

#[cfg(test)]
mod saved_tests {
    use super::*;

    #[test]
    fn a_book_stands_until_the_next_update_but_not_over_a_lost_connection() {
        let basis = Basis::Time(Timeframe::MS100);
        let tick = PriceStep {
            units: 1_000_000_000,
        };
        let min_qty = MinQtySize::from(0.001_f32);
        let bid = Price::from_f64(100.0);
        let ask = Price::from_f64(101.0);
        let gone = Price::from_f64(102.0);
        let mut book = Depth::default();
        book.bids.insert(bid, Qty::from_units(42));
        book.asks.insert(ask, Qty::from_units(25));
        book.asks.insert(gone, Qty::from_units(7));
        let mut live = HistoricalDepth::new(min_qty, tick, basis);
        live.insert_latest_depth(&book, UnixMs::new(1_020));
        book.asks.remove(&gone);
        live.insert_latest_depth(&book, UnixMs::new(1_370));
        live.insert_latest_depth(&book, UnixMs::new(3_000));
        // a recording from before columns were held
        let mut old = HistoricalDepth::new(min_qty, tick, basis);
        for time in [1_000, 1_300, 3_000] {
            let time = UnixMs::new(time);
            let run =
                |qty, is_bid| OrderRun::new(time, Timeframe::MS100, Qty::from_units(qty), is_bid);
            let mut push = |price, run| {
                Arc::make_mut(old.price_levels.entry(price).or_default()).push(run);
            };
            push(bid, run(42, true));
            push(ask, run(25, false));
            if time.as_u64() == 1_000 {
                push(gone, run(7, false));
            }
            old.best_quotes.insert(time, (bid, ask));
        }
        old.hold_recorded();
        for depth in [&live, &old] {
            let runs = |price: Price| -> Vec<(u64, u64)> {
                depth.price_levels[&price]
                    .iter()
                    .map(|run| (run.start_time.as_u64(), run.until_time.as_u64()))
                    .collect()
            };
            assert_eq!(runs(bid), [(1_000, 1_400), (3_000, 3_100)]);
            assert_eq!(runs(ask), runs(bid));
            assert_eq!(runs(gone), [(1_000, 1_300)]);
            let columns: Vec<u64> = depth
                .best_quotes(UnixMs::ZERO, UnixMs::new(9_000))
                .map(|(time, _, _)| time.as_u64())
                .collect();
            assert_eq!(columns, [1_000, 1_100, 1_200, 1_300, 3_000]);
        }
    }

    #[test]
    fn recorder_history_keeps_the_older_cache_and_the_real_gap() {
        let basis = Basis::Time(Timeframe::MS1000);
        let tick = PriceStep {
            units: 1_000_000_000,
        };
        let min_qty = MinQtySize::from(0.001_f32);
        let mut old = HistoricalDepth::new(min_qty, tick, basis);
        let mut newer = HistoricalDepth::new(min_qty, tick, basis);
        let mut book = Depth::default();
        let bid = Price::from_f64(100.0);
        let ask = Price::from_f64(101.0);
        book.bids.insert(bid, Qty::from_units(42));
        book.asks.insert(ask, Qty::from_units(25));

        old.insert_latest_depth(&book, UnixMs::new(1_000));
        newer.insert_latest_depth(&book, UnixMs::new(5_000));
        newer.prepend_before(old, UnixMs::new(5_000));

        assert_eq!(
            newer.depth_at(UnixMs::new(1_000)).bids.get(&bid),
            Some(&Qty::from_units(42))
        );
        assert!(newer.depth_at(UnixMs::new(3_000)).bids.is_empty());
        assert_eq!(
            newer.depth_at(UnixMs::new(5_000)).asks.get(&ask),
            Some(&Qty::from_units(25))
        );
        assert_eq!(
            newer.best_quotes(UnixMs::ZERO, UnixMs::new(6_000)).count(),
            2
        );
    }

    #[test]
    fn recorder_bridge_keeps_live_depth_and_leaves_unsampled_buckets_empty() {
        let basis = Basis::Time(Timeframe::MS1000);
        let tick = PriceStep {
            units: 1_000_000_000,
        };
        let min_qty = MinQtySize::from(0.001_f32);
        let mut history = HistoricalDepth::new(min_qty, tick, basis);
        let mut recorded = HistoricalDepth::new(min_qty, tick, basis);
        let bid = Price::from_f64(100.0);
        let ask = Price::from_f64(101.0);
        let mut book = Depth::default();
        book.bids.insert(bid, Qty::from_units(42));
        book.asks.insert(ask, Qty::from_units(25));
        let t = UnixMs::new;
        history.insert_latest_depth(&book, t(1_000));
        recorded.insert_latest_depth(&book, t(2_000));
        recorded.insert_latest_depth(&book, t(4_000));
        recorded.insert_latest_depth(&book, t(5_000));
        book.bids.insert(bid, Qty::from_units(90));
        history.insert_latest_depth(&book, t(5_000));

        assert!(history.bridge_book(&recorded, t(2_000), t(5_000)));
        assert_eq!(history.depth_at(t(1_000)).bids[&bid], Qty::from_units(42));
        assert_eq!(history.depth_at(t(2_000)).bids[&bid], Qty::from_units(42));
        assert!(history.depth_at(t(3_000)).bids.is_empty());
        assert_eq!(history.depth_at(t(4_000)).bids[&bid], Qty::from_units(42));
        assert_eq!(history.depth_at(t(5_000)).bids[&bid], Qty::from_units(90));
        assert_eq!(history.best_quotes(t(0), t(5_000)).count(), 4);
    }

    #[test]
    fn snapshot_gaps_keep_real_prices_without_carrying_liquidity() {
        let tick = PriceStep {
            units: 1_000_000_000,
        };
        let basis = Basis::Time(Timeframe::MS1000);
        let mut history = HistoricalDepth::new(MinQtySize::from(0.001_f32), tick, basis);
        let bid = Price::from_f64(100.0);
        let ask = Price::from_f64(101.0);
        let mut book = Depth::default();
        book.bids.insert(bid, Qty::from_units(42));
        book.asks.insert(ask, Qty::from_units(25));
        let t = UnixMs::new;
        history.insert_latest_depth(&book, t(1_100));
        history.insert_latest_depth(&book, t(5_100));

        assert_eq!(history.depth_at(t(1_000)).bids.len(), 1);
        assert!(history.depth_at(t(3_000)).bids.is_empty());
        assert!(history.depth_at(t(3_000)).asks.is_empty());
        assert_eq!(history.depth_at(t(5_000)).bids.len(), 1);
        assert_eq!(history.recent_book_span_ms(300_000), 1_000);
        history.insert_latest_depth(&book, t(6_100));
        assert_eq!(history.recent_book_span_ms(300_000), 2_000);
        assert_eq!(history.recorded_book_extent_ms(300_000), 6_000);
        assert_eq!(history.recorded_book_extent_ms(3_000), 2_000);
        assert_eq!(
            history.best_quotes(t(0), t(5_000)).collect::<Vec<_>>(),
            vec![(t(1_000), bid, ask), (t(5_000), bid, ask)],
        );
    }

    #[test]
    fn second_cache_repairs_only_uncovered_book_buckets() {
        let step = PriceStep {
            units: 1_000_000_000,
        };
        let basis = Basis::Time(Timeframe::MS1000);
        let mut preferred = HistoricalDepth::new(MinQtySize::from(0.001_f32), step, basis);
        let mut alternate = HistoricalDepth::new(MinQtySize::from(0.001_f32), step, basis);
        let bid = Price::from_f64(100.0);
        let ask = Price::from_f64(101.0);
        let book = |quantity| {
            let mut book = Depth::default();
            book.bids.insert(bid, Qty::from_units(quantity));
            book.asks.insert(ask, Qty::from_units(quantity));
            book
        };
        let t = UnixMs::new;
        preferred.insert_latest_depth(&book(70), t(1_000));
        preferred.insert_latest_depth(&book(90), t(9_000));
        alternate.insert_latest_depth(&book(42), t(1_000));
        alternate.insert_latest_depth(&book(42), t(2_000));
        alternate.insert_latest_depth(&book(45), t(7_000));
        alternate.insert_latest_depth(&book(45), t(9_000));
        assert_eq!(preferred.merge_missing_book(&alternate, t(1_000)), 2);
        assert_eq!(preferred.depth_at(t(1_000)).bids[&bid], Qty::from_units(70));
        assert_eq!(preferred.depth_at(t(2_000)).bids[&bid], Qty::from_units(42));
        assert!(preferred.depth_at(t(4_000)).bids.is_empty());
        assert_eq!(preferred.depth_at(t(7_000)).bids[&bid], Qty::from_units(45));
        assert_eq!(preferred.depth_at(t(9_000)).bids[&bid], Qty::from_units(90));
        assert_eq!(preferred.merge_missing_book(&alternate, t(1_000)), 0);
    }

    #[test]
    fn a_fuller_recording_replaces_its_stretch_only() {
        let t = |ms| UnixMs::new(1_800_000_000_000 + ms);
        let basis = Basis::Time(Timeframe::MS1000);
        let step = PriceStep {
            units: Price::from_f64(1.0).units,
        };
        let history = |times: std::ops::Range<u64>, qty: f64, extra: bool| {
            let mut history = HistoricalDepth::new(MinQtySize::from(0.001), step, basis);
            for i in times {
                let mut depth = Depth::default();
                depth.bids.insert(Price::from_f64(99.0), Qty::from_f64(qty));
                depth
                    .asks
                    .insert(Price::from_f64(101.0), Qty::from_f64(qty));
                if extra {
                    depth.bids.insert(Price::from_f64(95.0), Qty::from_f64(7.0));
                } else {
                    depth.bids.insert(Price::from_f64(98.0), Qty::from_f64(1.0));
                }
                history.insert_latest_depth(&depth, t(i * 1_000));
            }
            history
        };
        let mut own = history(0..40, 1.0, false);
        let fuller = history(10..20, 5.0, true);
        let at = |h: &HistoricalDepth, price: f64, second: u64| -> f64 {
            let time = t(second * 1_000);
            h.price_levels
                .get(&Price::from_f64(price))
                .and_then(|runs| {
                    runs.iter()
                        .find(|run| run.start_time <= time && time < run.until_time)
                })
                .map_or(0.0, |run| run.qty.to_f64())
        };
        assert_eq!(
            own.overlay_book(&fuller, UnixMs::ZERO, UnixMs::new(u64::MAX)),
            1
        );
        for (second, wall, own_level, theirs) in [
            (9, 1.0, 1.0, 0.0),
            (10, 5.0, 0.0, 7.0),
            (19, 5.0, 0.0, 7.0),
            (21, 1.0, 1.0, 0.0),
        ] {
            assert_eq!(at(&own, 99.0, second), wall, "at {second} s");
            assert_eq!(at(&own, 98.0, second), own_level, "at {second} s");
            assert_eq!(at(&own, 95.0, second), theirs, "at {second} s");
        }
        assert_eq!(own.latest_time(), Some(t(39_000)));
        // a recording that goes on longer carries the end with it
        let mut own = history(0..10, 1.0, false);
        own.overlay_book(
            &history(5..30, 5.0, true),
            UnixMs::ZERO,
            UnixMs::new(u64::MAX),
        );
        assert_eq!(own.latest_time(), Some(t(29_000)));
        assert_eq!((at(&own, 98.0, 4), at(&own, 98.0, 5)), (1.0, 0.0));
        assert_eq!(at(&own, 95.0, 29), 7.0);
    }

    #[test]
    fn depth_snapshot_keeps_its_original_runs_when_the_live_book_moves() {
        let tick = PriceStep {
            units: 1_000_000_000,
        };
        let mut depth = HistoricalDepth::new(
            MinQtySize::from(0.001_f32),
            tick,
            Basis::Time(Timeframe::MS100),
        );
        let price = Price::from_f64(100.0);
        depth.update_price_level(UnixMs::new(1_000), price, Qty::from_units(42), true);
        let snapshot = depth.clone();
        assert!(Arc::ptr_eq(
            &depth.price_levels[&price],
            &snapshot.price_levels[&price]
        ));
        depth.update_price_level(UnixMs::new(1_100), price, Qty::from_units(55), true);
        assert_eq!(snapshot.price_levels[&price].len(), 1);
        assert_eq!(depth.price_levels[&price].len(), 2);
        assert_eq!(snapshot.price_levels[&price][0].qty, Qty::from_units(42));
    }

    /// A live book saved in pieces reads back as the history in memory, whatever is torn off.
    #[test]
    fn appended_pieces_give_the_same_history_as_a_whole_file() {
        let tick = PriceStep {
            units: 1_000_000_000,
        };
        let basis = Basis::Time(Timeframe::MS1000);
        let min_qty = MinQtySize::from(0.001_f32);
        let mut live = HistoricalDepth::new(min_qty, tick, basis);
        let mut trades = crate::aggr::time::TimeSeries::<HeatmapDataPoint>::new(basis, tick);
        let mut seed = 7_u64;
        let mut random = |n: u64| {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) % n
        };
        let mut time = 1_800_000_000_000_u64;
        let mut step = |live: &mut HistoricalDepth,
                        trades: &mut crate::aggr::time::TimeSeries<HeatmapDataPoint>| {
            // several books per column, columns without one, a lost connection now and then
            time += [130, 350, 900, 1_700, 9_000][random(40).min(4) as usize];
            let mut book = Depth::default();
            for level in 0..12 {
                if random(4) > 0 {
                    let qty = Qty::from_units(1 + random(3) as i128);
                    book.bids.insert(Price::from_f64(99.0 - level as f64), qty);
                }
                if random(4) > 0 {
                    let qty = Qty::from_units(1 + random(3) as i128);
                    book.asks.insert(Price::from_f64(99.0 + level as f64), qty);
                }
            }
            live.insert_latest_depth(&book, UnixMs::new(time));
            // trades may arrive late, in an older column
            let late = random(5) * 700;
            trades.ingest_timed_trades(&[exchange::Trade {
                aggregate_id: 0,
                time: UnixMs::new(time - late),
                is_sell: random(2) == 0,
                price: Price::from_f64(95.0 + random(9) as f64),
                qty: Qty::from_units(1 + random(5) as i128),
            }]);
        };
        for _ in 0..50 {
            step(&mut live, &mut trades);
        }
        let base = saved::encode(&live, &trades);
        let mut written = saved::Written::whole(&live, &trades, &base).unwrap();
        assert!(written.piece(&live, &trades).is_none());
        let same = |log: &[u8], live: &HistoricalDepth, whole: &[u8]| {
            let (depth, columns) = saved::decode(&base, log, min_qty, tick, basis).unwrap();
            let (expected, expected_columns) =
                saved::decode(whole, &[], min_qty, tick, basis).unwrap();
            assert_eq!(depth, expected);
            assert_eq!(depth.price_levels, live.price_levels);
            assert_eq!(depth.last_snapshot_time, live.last_snapshot_time);
            assert_eq!(format!("{columns:?}"), format!("{expected_columns:?}"));
        };
        let mut log = Vec::new();
        for _ in 0..40 {
            for _ in 0..1 + written.base().bytes % 3 {
                step(&mut live, &mut trades);
            }
            let whole_before = saved::decode(&base, &log, min_qty, tick, basis).unwrap().0;
            assert!(written.continued_by(&live));
            let (piece, next) = written.piece(&live, &trades).unwrap();
            written = next;
            let start = log.len();
            log.extend(&piece);
            same(&log, &live, &saved::encode(&live, &trades));
            // cut short or damaged: what was written before it still reads
            for torn in [&log[..log.len() - 1], &log[..start + 5]] {
                let depth = saved::decode(&base, torn, min_qty, tick, basis).unwrap().0;
                assert_eq!(depth, whole_before);
            }
            let mut damaged = log.clone();
            *damaged.last_mut().unwrap() ^= 0x10;
            let depth = saved::decode(&base, &damaged, min_qty, tick, basis)
                .unwrap()
                .0;
            assert_eq!(depth, whole_before);
        }
        // pieces of another file are not applied
        let other = saved::encode(&live, &trades);
        let (depth, _) = saved::decode(&other, &log, min_qty, tick, basis).unwrap();
        assert_eq!(depth.price_levels, live.price_levels);
        // a change further back needs a whole file
        let older = HistoricalDepth::new(min_qty, tick, basis);
        live.prepend_before(older, UnixMs::new(1_800_000_000_000));
        assert!(!written.continued_by(&live));
    }

    #[test]
    fn saved_history_round_trips() {
        let tick = PriceStep {
            units: 1_000_000_000,
        };
        let basis = Basis::Time(Timeframe::MS100);
        let min_qty = MinQtySize::from(0.001_f32);
        let mut depth = HistoricalDepth::new(min_qty, tick, basis);
        depth.price_levels.insert(
            Price {
                units: 3_870_000_000_000_00,
            },
            Arc::new(vec![OrderRun {
                start_time: UnixMs::new(1_000),
                until_time: UnixMs::new(1_200),
                qty: Qty { units: 42 },
                is_bid: true,
            }]),
        );
        let time = UnixMs::new(1_200);
        let bid = Price {
            units: 3_870_000_000_000_01,
        };
        let ask = Price {
            units: 3_870_000_000_000_02,
        };
        let mut snapshot = Depth::default();
        snapshot.bids.insert(bid, Qty::from_units(42));
        snapshot.asks.insert(ask, Qty::from_units(25));
        depth.insert_latest_depth(&snapshot, time);
        assert_eq!(depth.best_quotes(time, time).next(), Some((time, bid, ask)));
        let mut trades = crate::aggr::time::TimeSeries::<HeatmapDataPoint>::new(basis, tick);
        let trade = exchange::Trade {
            aggregate_id: 0,
            time: UnixMs::new(1_100),
            is_sell: true,
            price: Price {
                units: 3_870_000_000_000_00,
            },
            qty: Qty { units: 7 },
        };
        trades.ingest_trades_bucket(UnixMs::new(1_100), &[trade], tick);
        let bytes = saved::encode(&depth, &trades);
        let (back, columns) = saved::decode(&bytes, &[], min_qty, tick, basis).unwrap();
        assert_eq!(back.price_levels, depth.price_levels);
        assert_eq!(back.last_snapshot_time, depth.last_snapshot_time);
        assert_eq!(columns.len(), 1);
        assert_eq!(columns[0].1[0].qty, Qty::from_units(7));
        assert_eq!(back.best_quotes(time, time).next(), Some((time, bid, ask)));
        // Legacy files contain no book quotes after the trade columns.
        let (old, columns) =
            saved::decode(&bytes[..bytes.len() - 28], &[], min_qty, tick, basis).unwrap();
        assert_eq!(old.price_levels, depth.price_levels);
        assert!(old.best_quotes(time, time).next().is_none());
        assert_eq!(columns.len(), 1);
        // another time step or tick size: not this history
        assert!(saved::decode(&bytes, &[], min_qty, PriceStep { units: 5 }, basis).is_none());
    }
}

impl HistoricalDepth {
    pub fn new(min_order_qty: MinQtySize, tick_size: PriceStep, basis: Basis) -> Self {
        Self {
            price_levels: BTreeMap::new(),
            aggr_time: match basis {
                Basis::Time(interval) => interval,
                Basis::Tick(_) | Basis::Event(_) => unimplemented!(),
            },
            tick_size,
            min_order_qty,
            last_snapshot_time: None,
            best_quotes: BTreeMap::new(),
            lineage: Lineage::fresh(),
        }
    }

    #[inline]
    pub fn aggr_time_ms(&self) -> u64 {
        self.aggr_time.to_milliseconds()
    }

    pub fn snapshot_time(&self) -> Option<UnixMs> {
        self.last_snapshot_time
    }

    pub fn latest_time(&self) -> Option<UnixMs> {
        self.last_snapshot_time
            .map(|time| time.floor_to(self.aggr_time))
    }

    pub fn insert_latest_depth(&mut self, depth: &Depth, time: UnixMs) -> DepthSnapshotUpdate {
        if let Some(prev_time) = self.last_snapshot_time
            && time < prev_time
        {
            return DepthSnapshotUpdate::Stale;
        }

        let bucket = time.floor_to(self.aggr_time);
        self.hold_until(bucket);
        // Take the actual quote before depth levels are rounded or liquidity-filtered.
        let bid = depth.bids.iter().rev().find(|(_, qty)| **qty > Qty::ZERO);
        let ask = depth.asks.iter().find(|(_, qty)| **qty > Qty::ZERO);
        if let (Some((&bid, _)), Some((&ask, _))) = (bid, ask)
            && bid <= ask
        {
            self.best_quotes.insert(bucket, (bid, ask));
        } else {
            self.best_quotes.remove(&bucket);
        }

        let same_column = self
            .last_snapshot_time
            .is_some_and(|last| last.floor_to(self.aggr_time) == bucket);
        self.process_side(&depth.bids, bucket, true);
        self.process_side(&depth.asks, bucket, false);
        if same_column {
            self.end_absent_levels(depth, bucket);
        }
        self.last_snapshot_time = Some(time);

        DepthSnapshotUpdate::Continuous
    }

    /// A column shows the last book in it: levels an earlier update of the same column still had
    /// and this one lacks end before it.
    fn end_absent_levels(&mut self, depth: &Depth, bucket: UnixMs) {
        let step = self.tick_size;
        let present: rustc_hash::FxHashSet<Price> = [(&depth.bids, true), (&depth.asks, false)]
            .into_iter()
            .flat_map(|(side, is_bid)| {
                side.keys()
                    .map(move |price| price.round_to_side_step(is_bid, step))
            })
            .collect();
        let end = bucket.saturating_add(self.aggr_time_ms());
        for (price, runs) in &mut self.price_levels {
            if runs.last().is_some_and(|run| run.until_time == end)
                && !present.contains(price)
                && let Some(run) = Arc::make_mut(runs).last_mut()
            {
                run.until_time = bucket;
            }
        }
    }

    /// A book stands until the next update: some markets send theirs every 110-350 ms, which
    /// leaves shorter columns without one. Longer silences (a lost connection) stay empty.
    fn hold_until(&mut self, bucket: UnixMs) {
        let Some(last) = self.latest_time() else {
            return;
        };
        let interval = self.aggr_time_ms();
        let end = last.saturating_add(interval);
        if bucket <= end || !is_held(last, bucket, interval) {
            return;
        }
        for runs in self.price_levels.values_mut() {
            if runs.last().is_some_and(|run| run.until_time == end)
                && let Some(run) = Arc::make_mut(runs).last_mut()
            {
                run.until_time = bucket;
            }
        }
        if let Some(&quote) = self.best_quotes.get(&last) {
            let mut time = end;
            while time < bucket {
                self.best_quotes.insert(time, quote);
                time = time.saturating_add(interval);
            }
        }
    }

    /// The same for a recording made before (`hold_until`).
    fn hold_recorded(&mut self) {
        let interval = self.aggr_time_ms();
        let mut held: BTreeMap<UnixMs, UnixMs> = BTreeMap::new();
        let mut quotes = Vec::new();
        for ((&last, &quote), (&next, _)) in
            self.best_quotes.iter().zip(self.best_quotes.iter().skip(1))
        {
            let end = last.saturating_add(interval);
            if next > end && is_held(last, next, interval) {
                held.insert(end, next);
                let mut time = end;
                while time < next {
                    quotes.push((time, quote));
                    time = time.saturating_add(interval);
                }
            }
        }
        if held.is_empty() {
            return;
        }
        self.best_quotes.extend(quotes);
        for runs in self.price_levels.values_mut() {
            let mut out: Vec<OrderRun> = Vec::with_capacity(runs.len());
            for run in runs.iter() {
                let mut run = *run;
                if let Some(&until) = held.get(&run.until_time) {
                    run.until_time = until;
                }
                match out.last_mut() {
                    Some(last)
                        if last.until_time == run.start_time
                            && last.qty == run.qty
                            && last.is_bid == run.is_bid =>
                    {
                        last.until_time = run.until_time;
                    }
                    _ => out.push(run),
                }
            }
            *runs = Arc::new(out);
        }
    }

    fn process_side(&mut self, side: &BTreeMap<Price, Qty>, time: UnixMs, is_bid: bool) {
        let mut current_price = None;
        let mut current_qty = Qty::ZERO;

        let step = self.tick_size;

        for (price, qty) in side {
            let rounded_price = price.round_to_side_step(is_bid, step);
            if Some(rounded_price) == current_price {
                current_qty += *qty;
            } else {
                if let Some(price) = current_price {
                    self.update_price_level(time, price, current_qty, is_bid);
                }
                current_price = Some(rounded_price);
                current_qty = *qty;
            }
        }

        if let Some(price) = current_price {
            self.update_price_level(time, price, current_qty, is_bid);
        }
    }

    fn update_price_level(&mut self, time: UnixMs, price: Price, qty: Qty, is_bid: bool) {
        let aggr_time = self.aggr_time;
        let runs = self.price_levels.entry(price).or_default();
        if runs.last().is_some_and(|last| {
            last.is_bid == is_bid
                && last.qty == qty
                && time.saturating_add(aggr_time.to_milliseconds()) <= last.until_time
        }) {
            return;
        }
        let price_level = Arc::make_mut(runs);

        match price_level.last_mut() {
            Some(last_run) if last_run.is_bid == is_bid => {
                if time > last_run.until_time {
                    price_level.push(OrderRun::new(time, aggr_time, qty, is_bid));
                    return;
                }

                if qty == last_run.qty {
                    let new_until = time.saturating_add(aggr_time.to_milliseconds());
                    if new_until > last_run.until_time {
                        last_run.until_time = new_until;
                    }
                } else {
                    if last_run.until_time > time {
                        last_run.until_time = time;
                    }
                    price_level.push(OrderRun::new(time, aggr_time, qty, is_bid));
                }
            }
            Some(last_run) => {
                if last_run.until_time > time {
                    last_run.until_time = time;
                }
                price_level.push(OrderRun::new(time, aggr_time, qty, is_bid));
            }
            None => {
                price_level.push(OrderRun::new(time, aggr_time, qty, is_bid));
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.price_levels.is_empty()
    }

    pub fn iter_time_filtered(
        &self,
        earliest: UnixMs,
        latest: UnixMs,
        highest: Price,
        lowest: Price,
    ) -> impl Iterator<Item = (&Price, &[OrderRun])> {
        self.price_levels
            .range(lowest..=highest)
            .filter_map(move |(price, runs)| {
                // Runs at each price are chronological and non-overlapping.
                let start = runs.partition_point(|run| run.until_time < earliest);
                let end = start + runs[start..].partition_point(|run| run.start_time <= latest);
                (start < end).then_some((price, &runs[start..end]))
            })
    }

    pub fn order_runs_at(
        &self,
        highest: Price,
        lowest: Price,
        time: UnixMs,
    ) -> impl Iterator<Item = (&Price, &OrderRun)> {
        self.price_levels
            .range(lowest..=highest)
            .filter_map(move |(price, runs)| {
                let first = runs.partition_point(|run| run.until_time <= time);
                runs.get(first)
                    .filter(|run| run.start_time <= time && run.qty > Qty::ZERO)
                    .map(|run| (price, run))
            })
    }

    pub fn depth_at(&self, time: UnixMs) -> Depth {
        let mut depth = Depth::default();
        for (&price, runs) in &self.price_levels {
            let first = runs.partition_point(|run| run.until_time <= time);
            if let Some(run) = runs.get(first)
                && run.start_time <= time
                && run.qty > Qty::ZERO
            {
                let side = if run.is_bid {
                    &mut depth.bids
                } else {
                    &mut depth.asks
                };
                side.insert(price, run.qty);
            }
        }
        depth
    }

    pub fn replay_depth_interruptible(
        &self,
        start: UnixMs,
        mut on_snapshot: impl FnMut(UnixMs, &Depth),
        mut control: impl FnMut() -> ControlFlow<()>,
    ) -> ControlFlow<()> {
        #[derive(PartialEq, Eq, PartialOrd, Ord)]
        enum Change {
            Remove,
            Insert,
        }

        let Some(latest) = self.latest_time().filter(|latest| *latest >= start) else {
            return ControlFlow::Continue(());
        };

        // One pending event per price level bounds replay memory.
        let mut cursors = Vec::new();
        for (&price, runs) in &self.price_levels {
            control()?;
            let first = runs.partition_point(|run| run.until_time <= start);
            let mut remaining = runs[first..]
                .iter()
                .take_while(|run| run.start_time <= latest)
                .filter(|run| run.qty > Qty::ZERO && run.start_time < run.until_time);
            if let Some(current) = remaining.next() {
                cursors.push((price, current, remaining));
            }
        }

        let mut changes = BTreeMap::<(UnixMs, Change), Vec<usize>>::new();
        for (index, (_, run, _)) in cursors.iter().enumerate() {
            control()?;
            changes
                .entry((run.start_time.max(start), Change::Insert))
                .or_default()
                .push(index);
        }

        let mut depth = Depth::default();
        let mut time = start;
        while let Some(((next, change), indices)) = changes.pop_first() {
            control()?;
            if next != time {
                on_snapshot(time, &depth);
                time = next;
            }

            for index in indices {
                let (price, current, remaining) = &mut cursors[index];
                let side = if current.is_bid {
                    &mut depth.bids
                } else {
                    &mut depth.asks
                };
                match change {
                    Change::Insert => {
                        side.insert(*price, current.qty);
                        if current.until_time <= latest {
                            changes
                                .entry((current.until_time, Change::Remove))
                                .or_default()
                                .push(index);
                        }
                    }
                    Change::Remove => match remaining.next() {
                        Some(next) if next.start_time == time && next.is_bid == current.is_bid => {
                            side.insert(*price, next.qty);
                            *current = next;
                            if next.until_time <= latest {
                                changes
                                    .entry((next.until_time, Change::Remove))
                                    .or_default()
                                    .push(index);
                            }
                        }
                        Some(next) => {
                            side.remove(price);
                            *current = next;
                            changes
                                .entry((next.start_time, Change::Insert))
                                .or_default()
                                .push(index);
                        }
                        None => {
                            side.remove(price);
                        }
                    },
                }
            }
        }

        control()?;
        on_snapshot(time, &depth);
        if time < latest {
            control()?;
            on_snapshot(latest, &depth);
        }

        ControlFlow::Continue(())
    }

    pub fn best_quotes(
        &self,
        from: UnixMs,
        to: UnixMs,
    ) -> impl DoubleEndedIterator<Item = (UnixMs, Price, Price)> + '_ {
        self.best_quotes
            .range(from..=to)
            .map(|(&time, &(bid, ask))| (time, bid, ask))
    }

    /// Duration of the most recent run with recorded two-sided quotes.
    pub fn recent_book_span_ms(&self, limit_ms: u64) -> u64 {
        let Some(latest) = self.latest_time() else {
            return 0;
        };
        let interval = self.aggr_time_ms();
        let from = UnixMs::new(latest.as_u64().saturating_sub(limit_ms));
        let mut next = latest.as_u64().saturating_add(interval);
        let mut span = 0;
        for (time, _, _) in self.best_quotes(from, latest).rev() {
            if next.saturating_sub(time.as_u64()) > interval * 3 {
                break;
            }
            next = time.as_u64();
            span = latest
                .as_u64()
                .saturating_sub(next)
                .saturating_add(interval);
        }
        span.min(limit_ms)
    }

    /// Time from the first real quote in the opening window to the latest bucket.
    /// Internal gaps still occupy their original time on the chart.
    pub fn recorded_book_extent_ms(&self, limit_ms: u64) -> u64 {
        let Some(latest) = self.latest_time() else {
            return 0;
        };
        let interval = self.aggr_time_ms();
        let from = latest.saturating_sub(limit_ms.saturating_sub(interval));
        self.best_quotes(from, latest)
            .next()
            .map_or(0, |(first, _, _)| {
                latest
                    .saturating_diff(first)
                    .saturating_add(interval)
                    .min(limit_ms)
            })
    }

    /// Fill uncovered buckets with snapshots from a second recording of the same market and grid.
    pub fn merge_missing_book(&mut self, recorded: &Self, from: UnixMs) -> usize {
        let Some(latest) = self.latest_time() else {
            return 0;
        };
        if from > latest || self.aggr_time != recorded.aggr_time {
            return 0;
        }
        let interval = self.aggr_time_ms();
        let mut ranges: Vec<(UnixMs, UnixMs)> = Vec::new();
        let mut restored = 0;
        for (&time, _) in recorded.best_quotes.range(from..=latest) {
            if self.best_quotes.contains_key(&time) {
                continue;
            }
            let end = time.saturating_add(interval);
            if let Some((_, last_end)) = ranges.last_mut()
                && *last_end == time
            {
                *last_end = end;
            } else {
                ranges.push((time, end));
            }
            restored += 1;
        }
        for (from, until) in ranges {
            self.bridge_book(recorded, from, until);
        }
        restored
    }

    /// Takes over what `recorded` holds in `from..until`: a fuller recording of the same market
    /// (other exchanges' books in it) replaces what is here. Where it has a gap, this stays.
    /// How many stretches were taken.
    pub fn overlay_book(&mut self, recorded: &Self, from: UnixMs, until: UnixMs) -> usize {
        self.lineage = Lineage::fresh();
        if from >= until || self.aggr_time != recorded.aggr_time {
            return 0;
        }
        let interval = self.aggr_time_ms();
        let hold = BOOK_HOLD_MS.max(interval * 3);
        let mut ranges: Vec<(UnixMs, UnixMs)> = Vec::new();
        for (&time, _) in recorded.best_quotes.range(from..until) {
            let end = time.saturating_add(interval);
            match ranges.last_mut() {
                Some((_, last)) if time.saturating_diff(*last) <= hold => *last = end,
                _ => ranges.push((time, end)),
            }
        }
        for &(from, until) in &ranges {
            for runs in self.price_levels.values_mut() {
                let first = runs.partition_point(|run| run.until_time <= from);
                let last = first + runs[first..].partition_point(|run| run.start_time < until);
                if first == last {
                    continue;
                }
                let left = Some(runs[first])
                    .filter(|run| run.start_time < from)
                    .map(|run| OrderRun {
                        until_time: from,
                        ..run
                    });
                let right = Some(runs[last - 1])
                    .filter(|run| run.until_time > until)
                    .map(|run| OrderRun {
                        start_time: until,
                        ..run
                    });
                Arc::make_mut(runs).splice(first..last, left.into_iter().chain(right));
            }
            self.bridge_book(recorded, from, until);
        }
        self.price_levels.retain(|_, runs| !runs.is_empty());
        if until > recorded.latest_time().unwrap_or(UnixMs::ZERO) {
            self.last_snapshot_time = self.last_snapshot_time.max(recorded.last_snapshot_time);
        }
        ranges.len()
    }

    /// Fill the short handoff gap with real snapshots from the recorder, leaving live runs in place.
    pub fn bridge_book(&mut self, recorded: &Self, from: UnixMs, until: UnixMs) -> bool {
        self.lineage = Lineage::fresh();
        let quotes = recorded.best_quotes.range(from..until);
        if quotes.clone().next().is_none() {
            return false;
        }
        self.best_quotes
            .extend(quotes.map(|(&time, &pair)| (time, pair)));
        for (&price, runs) in &recorded.price_levels {
            let first = runs.partition_point(|run| run.until_time <= from);
            let replacements: Vec<_> = runs[first..]
                .iter()
                .take_while(|run| run.start_time < until)
                .filter_map(|run| {
                    let start_time = run.start_time.max(from);
                    let until_time = run.until_time.min(until);
                    (start_time < until_time).then_some(OrderRun {
                        start_time,
                        until_time,
                        ..*run
                    })
                })
                .collect();
            if replacements.is_empty() {
                continue;
            }
            let existing = Arc::make_mut(self.price_levels.entry(price).or_default());
            let first = existing.partition_point(|run| run.until_time <= from);
            let last = first + existing[first..].partition_point(|run| run.start_time < until);
            let left = existing
                .get(first)
                .filter(|run| run.start_time < from)
                .map(|run| OrderRun {
                    until_time: from,
                    ..*run
                });
            let right = last
                .checked_sub(1)
                .and_then(|index| existing.get(index))
                .filter(|run| run.start_time < until && run.until_time > until)
                .map(|run| OrderRun {
                    start_time: until,
                    ..*run
                });
            existing.splice(
                first..last,
                left.into_iter().chain(replacements).chain(right),
            );
        }
        true
    }

    /// Prepend the older portion of another recording without inventing depth through a gap.
    pub fn prepend_before(&mut self, mut older: Self, boundary: UnixMs) {
        self.lineage = Lineage::fresh();
        drop(older.best_quotes.split_off(&boundary));
        older.best_quotes.append(&mut self.best_quotes);
        self.best_quotes = older.best_quotes;

        for (price, old_runs) in older.price_levels {
            let mut old_runs = Arc::unwrap_or_clone(old_runs);
            old_runs.truncate(old_runs.partition_point(|run| run.start_time < boundary));
            if let Some(last) = old_runs.last_mut() {
                last.until_time = last.until_time.min(boundary);
            }
            if old_runs.is_empty() {
                continue;
            }
            let newer = self.price_levels.entry(price).or_default();
            // The newer file may include runs that started before its first recorded quote.
            let overlap_end = newer.first().map_or(boundary, |run| run.start_time);
            old_runs.truncate(old_runs.partition_point(|run| run.start_time < overlap_end));
            if let Some(last) = old_runs.last_mut() {
                last.until_time = last.until_time.min(overlap_end);
            }
            old_runs.extend_from_slice(newer);
            *newer = Arc::new(old_runs);
        }
    }

    pub fn cleanup_old_price_levels(&mut self, oldest_time: UnixMs) {
        self.best_quotes = self.best_quotes.split_off(&oldest_time);
        self.price_levels.iter_mut().for_each(|(_, runs)| {
            if runs.first().is_some_and(|run| run.until_time < oldest_time) {
                Arc::make_mut(runs).retain(|run| run.until_time >= oldest_time);
            }
        });

        self.price_levels.retain(|_, runs| !runs.is_empty());
    }

    pub fn coalesced_runs(
        &self,
        earliest: UnixMs,
        latest: UnixMs,
        highest: Price,
        lowest: Price,
        market_type: MarketKind,
        order_size_filter: f32,
        coalesce_kind: CoalesceKind,
    ) -> Vec<(Price, OrderRun)> {
        let mut result_runs = Vec::new();

        let size_in_quote_ccy = volume_size_unit() == SizeUnit::Quote;

        for (price_at_level, runs_at_price_level) in
            self.iter_time_filtered(earliest, latest, highest, lowest)
        {
            let candidate_runs = runs_at_price_level
                .iter()
                .filter(|run_ref| {
                    let order_size = market_type.qty_in_quote_value(
                        run_ref.qty,
                        *price_at_level,
                        size_in_quote_ccy,
                    );
                    order_size as f32 > order_size_filter
                })
                .collect::<Vec<&OrderRun>>();

            if candidate_runs.is_empty() {
                continue;
            }

            let mut current_accumulator_opt: Option<CoalescingRun> = None;

            for run_to_process_ref in candidate_runs {
                let run_to_process = *run_to_process_ref;

                if let Some(current_accumulator) = current_accumulator_opt.as_mut() {
                    let comparison_base_qty = current_accumulator.comparison_qty(&coalesce_kind);
                    let qty_within_threshold = coalesce_kind.is_within_lot_similarity(
                        comparison_base_qty,
                        run_to_process.qty,
                        self.min_order_qty,
                    );

                    if run_to_process.start_time <= current_accumulator.until_time
                        && run_to_process.is_bid == current_accumulator.is_bid
                        && qty_within_threshold
                    {
                        current_accumulator.merge_run(&run_to_process);
                    } else {
                        result_runs.push((
                            *price_at_level,
                            current_accumulator.to_order_run(&coalesce_kind),
                        ));
                        current_accumulator_opt = Some(CoalescingRun::new(&run_to_process));
                    }
                } else {
                    current_accumulator_opt = Some(CoalescingRun::new(&run_to_process));
                }
            }

            if let Some(accumulator) = current_accumulator_opt {
                result_runs.push((*price_at_level, accumulator.to_order_run(&coalesce_kind)));
            }
        }
        result_runs
    }

    pub fn query_grid_qtys(
        &self,
        center_time: UnixMs,
        center_price: Price,
        time_interval_offsets: &[i64],
        price_tick_offsets: &[i64],
        market_type: MarketKind,
        order_size_filter: f32,
        coalesce_kind: Option<CoalesceKind>,
    ) -> FxHashMap<(UnixMs, Price), (Qty, bool)> {
        let aggr_time_ms = self.aggr_time_ms();
        let aggr_time = self.aggr_time;

        let step = self.tick_size;
        let target_prices: Vec<Price> = price_tick_offsets
            .iter()
            .copied()
            .filter_map(|offset| center_price.checked_add_steps(offset, step))
            .collect();
        let capacity = time_interval_offsets.len() * target_prices.len();
        if target_prices.is_empty() {
            return FxHashMap::with_capacity_and_hasher(capacity, FxBuildHasher);
        }

        let query_earliest_time = time_interval_offsets
            .iter()
            .map(|offset| center_time.offset_by_timeframe(aggr_time, *offset))
            .min()
            .unwrap_or(center_time);

        let query_latest_time = time_interval_offsets
            .iter()
            .map(|offset| center_time.offset_by_timeframe(aggr_time, *offset))
            .max()
            .map_or(center_time, |t| t.saturating_add(aggr_time_ms));

        let query_lowest = target_prices.iter().copied().min().unwrap_or(center_price);
        let query_highest = target_prices.iter().copied().max().unwrap_or(center_price);

        let runs_in_vicinity: Vec<(Price, OrderRun)> = if let Some(ck) = coalesce_kind {
            self.coalesced_runs(
                query_earliest_time,
                query_latest_time,
                query_highest,
                query_lowest,
                market_type,
                order_size_filter,
                ck,
            )
        } else {
            self.iter_time_filtered(
                query_earliest_time,
                query_latest_time,
                query_highest,
                query_lowest,
            )
            .flat_map(|(price_level, runs_at_price)| {
                runs_at_price.iter().map(move |run| (*price_level, *run))
            })
            .collect()
        };

        let mut grid_quantities: FxHashMap<(UnixMs, Price), (Qty, bool)> =
            FxHashMap::with_capacity_and_hasher(capacity, FxBuildHasher);
        for target_price_key in target_prices {
            for time_offset in time_interval_offsets {
                let target_time_val = center_time.offset_by_timeframe(aggr_time, *time_offset);
                let current_grid_key = (target_time_val, target_price_key);

                for (run_price_level, run_data) in &runs_in_vicinity {
                    if *run_price_level == target_price_key
                        && run_data.start_time <= target_time_val
                        && run_data.until_time > target_time_val
                    {
                        grid_quantities.insert(current_grid_key, (run_data.qty, run_data.is_bid));
                        break;
                    }
                }
            }
        }
        grid_quantities
    }

    pub fn max_qty_in_range_raw(
        &self,
        earliest: UnixMs,
        latest: UnixMs,
        highest: Price,
        lowest: Price,
    ) -> Qty {
        self.iter_time_filtered(earliest, latest, highest, lowest)
            .flat_map(|(_, runs)| runs)
            .map(|run| run.qty)
            .fold(Qty::ZERO, Qty::max)
    }

    /// Upper colour cutoff for the visible window: the `pct` percentile of the liquidity as it is
    /// drawn, each resting order counted for as long as it stood there (runs at or under
    /// `order_size_filter`, in quote or base value as the user chose, are left out, exactly as the
    /// renderer leaves them out). Counting every change of a level once instead let the few
    /// restless levels at the touch decide the colour of the whole map.
    pub fn depth_qty_percentile_in_range(
        &self,
        earliest: UnixMs,
        latest: UnixMs,
        highest: Price,
        lowest: Price,
        market_type: MarketKind,
        order_size_filter: f32,
        pct: f32,
    ) -> Qty {
        let size_in_quote_ccy = volume_size_unit() == SizeUnit::Quote;
        let sizes = self
            .iter_time_filtered(earliest, latest, highest, lowest)
            .flat_map(|(price, runs)| runs.iter().map(move |run| (price, run)))
            .filter(|(price, run)| {
                run.qty > Qty::ZERO
                    && (order_size_filter <= 0.0
                        || market_type.qty_in_quote_value(run.qty, **price, size_in_quote_ccy)
                            as f32
                            > order_size_filter)
            })
            .map(|(_, run)| {
                let shown = run
                    .until_time
                    .min(latest)
                    .saturating_diff(run.start_time.max(earliest));
                (run.qty, shown)
            });

        weighted_percentile(sizes, pct)
    }

    pub fn max_depth_qty_in_range(
        &self,
        earliest: UnixMs,
        latest: UnixMs,
        highest: Price,
        lowest: Price,
        market_type: MarketKind,
        order_size_filter: f32,
    ) -> Qty {
        let size_in_quote_ccy = volume_size_unit() == SizeUnit::Quote;
        self.iter_time_filtered(earliest, latest, highest, lowest)
            .flat_map(|(price, runs)| runs.iter().map(move |run| (price, run)))
            .filter(|(price, run)| {
                market_type.qty_in_quote_value(run.qty, **price, size_in_quote_ccy) as f32
                    > order_size_filter
            })
            .map(|(_, run)| run.qty)
            .fold(Qty::ZERO, Qty::max)
    }
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
pub enum CoalesceKind {
    First(f32),
    Average(f32),
    Max(f32),
}

impl CoalesceKind {
    pub fn threshold(&self) -> f32 {
        match self {
            CoalesceKind::Average(t) | CoalesceKind::First(t) | CoalesceKind::Max(t) => *t,
        }
    }

    pub fn with_threshold(&self, threshold: f32) -> Self {
        match self {
            CoalesceKind::First(_) => CoalesceKind::First(threshold),
            CoalesceKind::Average(_) => CoalesceKind::Average(threshold),
            CoalesceKind::Max(_) => CoalesceKind::Max(threshold),
        }
    }

    fn is_within_lot_similarity(
        self,
        base_qty: Qty,
        candidate_qty: Qty,
        min_qty: MinQtySize,
    ) -> bool {
        let ratio = self.threshold().max(0.0);

        if !ratio.is_finite() {
            return false;
        }

        let base_lots = base_qty.to_lots(min_qty).max(0);
        let candidate_lots = candidate_qty.to_lots(min_qty).max(0);

        if base_lots == 0 {
            return candidate_lots == 0;
        }

        let lots_diff = base_lots.abs_diff(candidate_lots) as f64;
        let allowed_diff = (base_lots as f64) * (ratio as f64);

        lots_diff <= allowed_diff
    }
}

impl PartialEq for CoalesceKind {
    fn eq(&self, other: &Self) -> bool {
        std::mem::discriminant(self) == std::mem::discriminant(other)
    }
}

impl Eq for CoalesceKind {}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq)]
pub struct CoalescingRun {
    pub start_time: UnixMs,
    pub until_time: UnixMs,
    pub is_bid: bool,
    pub qty_sum: Qty,
    pub run_count: u32,
    first_qty: Qty,
    max_qty: Qty,
}

impl CoalescingRun {
    pub fn new(run: &OrderRun) -> Self {
        let run_qty = run.qty;
        CoalescingRun {
            start_time: run.start_time,
            until_time: run.until_time,
            is_bid: run.is_bid,
            qty_sum: run_qty,
            run_count: 1,
            first_qty: run_qty,
            max_qty: run_qty,
        }
    }

    pub fn merge_run(&mut self, run: &OrderRun) {
        self.until_time = self.until_time.max(run.until_time);
        let run_qty = run.qty;
        self.qty_sum += run_qty;
        self.run_count += 1;
        self.max_qty = self.max_qty.max(run_qty);
    }

    pub fn comparison_qty(&self, kind: &CoalesceKind) -> Qty {
        match kind {
            CoalesceKind::Average(_) => self.current_average_qty(),
            CoalesceKind::Max(_) | CoalesceKind::First(_) => self.first_qty,
        }
    }

    pub fn current_average_qty(&self) -> Qty {
        if self.run_count == 0 {
            Qty::ZERO
        } else {
            let count = i128::from(self.run_count);
            let rounded_units = (self.qty_sum.units + (count / 2)) / count;
            Qty::from_units(rounded_units)
        }
    }

    pub fn to_order_run(&self, kind: &CoalesceKind) -> OrderRun {
        let final_qty = match kind {
            CoalesceKind::Average(_) => self.current_average_qty(),
            CoalesceKind::First(_) => self.first_qty,
            CoalesceKind::Max(_) => self.max_qty,
        };
        OrderRun {
            start_time: self.start_time,
            until_time: self.until_time,
            qty: final_qty,
            is_bid: self.is_bid,
        }
    }
}

#[derive(Debug, Clone)]
pub struct GroupedTrade {
    pub is_sell: bool,
    pub price: Price,
    pub qty: Qty,
}

impl GroupedTrade {
    pub fn compare_with(&self, price: Price, is_sell: bool) -> std::cmp::Ordering {
        if self.is_sell == is_sell {
            self.price.cmp(&price)
        } else {
            self.is_sell.cmp(&is_sell)
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub enum ProfileKind {
    FixedWindow(usize),
    #[default]
    VisibleRange,
}

impl std::fmt::Display for ProfileKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ProfileKind::FixedWindow(_) => write!(f, "Fixed window"),
            ProfileKind::VisibleRange => write!(f, "Visible range"),
        }
    }
}

#[cfg(test)]
mod color_cutoff_tests {
    use super::*;

    fn q(v: f64) -> Qty {
        Qty::from_f64(v)
    }

    #[test]
    fn bookmap_query_keeps_overlapping_runs_and_omits_the_other_buckets() {
        let price = Price::from_f64(100.0);
        let min = exchange::unit::MinQtySize::from(0.001_f32);
        let mut depth = HistoricalDepth::new(
            min,
            PriceStep::from(exchange::unit::MinTicksize::new(-1)),
            Basis::Time(Timeframe::MS1000),
        );
        depth.price_levels.insert(
            price,
            Arc::new(
                [1000, 3000, 4000, 8000]
                    .map(|time| OrderRun::new(UnixMs::new(time), Timeframe::MS1000, q(1.0), true))
                    .to_vec(),
            ),
        );
        let runs = depth
            .iter_time_filtered(UnixMs::new(3000), UnixMs::new(4000), price, price)
            .next()
            .unwrap()
            .1;
        assert_eq!(
            runs.iter()
                .map(|run| run.start_time.as_u64())
                .collect::<Vec<_>>(),
            vec![3000, 4000]
        );
        assert!(
            depth
                .order_runs_at(price, price, UnixMs::new(2_500))
                .next()
                .is_none()
        );
    }

    fn percentile(values: impl IntoIterator<Item = f64>, pct: f32) -> Qty {
        weighted_percentile(values.into_iter().map(|v| (q(v), 1)), pct)
    }

    #[test]
    fn percentiles_follow_the_nearest_rank() {
        assert_eq!(percentile([], 97.0), Qty::ZERO);
        assert_eq!(percentile([5.0, 1.0, 9.0], 100.0), q(9.0));
        assert_eq!(percentile([5.0, 1.0, 9.0], 0.0), q(1.0));
        // n = 20, p = 50 -> 10th smallest, p = 51 -> 11th
        assert_eq!(percentile((1..=20).map(f64::from), 50.0), q(10.0));
        assert_eq!(percentile((1..=20).map(f64::from), 51.0), q(11.0));
        // one wall does not set the scale
        let sizes = (1..=99).map(f64::from).chain([10_000.0]);
        let cut = percentile(sizes, 97.0).to_f64();
        assert!((97.0..98.1).contains(&cut), "{cut}");
    }

    #[test]
    fn a_standing_wall_outweighs_a_restless_level() {
        // 100 changes of 1 ms each against one level that stood for 10 s
        let restless = (0..100).map(|_| (q(1.0), 1));
        assert_eq!(
            weighted_percentile(restless.chain([(q(50.0), 10_000)]), 50.0),
            q(50.0)
        );
        // sizes replaced within their own column were never drawn
        assert_eq!(
            weighted_percentile([(q(900.0), 0), (q(2.0), 100)].into_iter(), 100.0),
            q(2.0)
        );
    }

    #[test]
    fn old_saved_config_loads_with_new_defaults() {
        let json = r#"{"trade_size_filter":0.0,"order_size_filter":0.0,"trade_size_scale":100,"coalescing":null}"#;
        let cfg: Config = serde_json::from_str(json).expect("legacy config");
        assert_eq!(cfg.color_scale, ColorScale::Thermal);
        assert_eq!(cfg.upper_cutoff_pct, DEFAULT_UPPER_CUTOFF_PCT);
    }
}
