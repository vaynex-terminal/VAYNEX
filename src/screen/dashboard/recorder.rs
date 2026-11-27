//! VAYNEX: records order book depth and trades of the symbol on the active candle chart in
//! the background, so a heatmap opened for it starts with minutes of history (as Bookmap
//! does) instead of an empty map that fills from the right edge.

use data::aggr::time::TimeSeries;
use data::chart::Basis;
use data::chart::heatmap::{DepthSnapshotUpdate, HeatmapDataPoint, HistoricalDepth};
use data::layout::pane::{ContentKind, PaneSetup};
use exchange::adapter::StreamKind;
use exchange::depth::Depth;
use exchange::unit::PriceStep;
use exchange::{TickerInfo, Trade, UnixMs};

/// Buckets kept: what the heatmap's texture ring can show (8 minutes at 100 ms).
const KEEP_BUCKETS: u64 = 4800;

pub struct DepthRecorder {
    pub ticker_info: TickerInfo,
    pub basis: Basis,
    pub step: PriceStep,
    depth_stream: StreamKind,
    trades_stream: StreamKind,
    depth: HistoricalDepth,
    trades: TimeSeries<HeatmapDataPoint>,
    updates: u64,
    first_update: Option<UnixMs>,
}

/// What a heatmap needs to start with history.
pub struct RecordedHistory {
    pub depth: HistoricalDepth,
    pub trades: TimeSeries<HeatmapDataPoint>,
}

/// The setup a Bookmap heatmap pane of this symbol opens with.
fn heatmap_setup(ticker_info: TickerInfo) -> PaneSetup {
    // the Bookmap workspace opens its heatmap on 1-second columns (template.rs): record
    // with that, so the history can be handed over when the Bookmap button is pressed
    let bookmap_basis = ticker_info
        .exchange()
        .supports_heatmap_timeframe(exchange::Timeframe::MS1000)
        .then_some(Basis::Time(exchange::Timeframe::MS1000));
    PaneSetup::new(
        ContentKind::ShaderHeatmap,
        ticker_info,
        None,
        bookmap_basis,
        None,
    )
}

/// The full-book depth stream of a symbol, exactly the one the heatmap and this recorder use,
/// so a candle chart that shows the book (VAYNEX DOM) shares their subscription.
pub fn book_stream(ticker_info: TickerInfo) -> StreamKind {
    let setup = heatmap_setup(ticker_info);
    StreamKind::Depth {
        ticker_info,
        depth_aggr: setup.depth_aggr,
        push_freq: setup.push_freq,
    }
}

impl DepthRecorder {
    /// Records with exactly the stream, aggregation and price step a heatmap pane would
    /// open with, so its history can be handed over as-is.
    pub fn new(ticker_info: TickerInfo) -> Option<Self> {
        let setup = heatmap_setup(ticker_info);
        let basis = setup.basis?;
        if !basis.is_time() {
            return None;
        }
        Some(Self {
            ticker_info,
            basis,
            step: setup.price_step,
            depth_stream: StreamKind::Depth {
                ticker_info,
                depth_aggr: setup.depth_aggr,
                push_freq: setup.push_freq,
            },
            trades_stream: StreamKind::Trades { ticker_info },
            depth: HistoricalDepth::new(ticker_info.min_qty, setup.price_step, basis),
            trades: TimeSeries::<HeatmapDataPoint>::new(basis, setup.price_step),
            updates: 0,
            first_update: None,
        })
    }

    pub fn streams(&self) -> [&StreamKind; 2] {
        [&self.depth_stream, &self.trades_stream]
    }

    pub fn insert_depth(&mut self, stream: &StreamKind, depth: &Depth, update_t: UnixMs) -> bool {
        if *stream != self.depth_stream {
            return false;
        }
        if matches!(
            self.depth.insert_latest_depth(depth, update_t),
            DepthSnapshotUpdate::Stale
        ) {
            return true;
        }
        self.first_update.get_or_insert(update_t);
        self.updates = self.updates.wrapping_add(1);
        if self.updates % 64 == 0 {
            self.prune();
        }
        true
    }

    pub fn insert_trades(
        &mut self,
        stream: &StreamKind,
        trades: &[Trade],
        update_t: UnixMs,
    ) -> bool {
        if *stream != self.trades_stream {
            return false;
        }
        if !trades.is_empty() {
            let rounded = update_t.floor_to(self.depth.aggr_time);
            self.trades.ingest_trades_bucket(rounded, trades, self.step);
        }
        true
    }

    fn prune(&mut self) {
        let Some(latest) = self.depth.latest_time() else {
            return;
        };
        let keep_ms = KEEP_BUCKETS.saturating_mul(self.depth.aggr_time_ms());
        let cutoff =
            UnixMs::new(latest.as_u64().saturating_sub(keep_ms)).floor_to(self.depth.aggr_time);
        self.trades.datapoints = self.trades.datapoints.split_off(&cutoff);
        self.depth.cleanup_old_price_levels(cutoff);
    }

    /// Seconds of book history held.
    pub fn recorded_secs(&self) -> u64 {
        match (self.first_update, self.depth.latest_time()) {
            (Some(earliest), Some(latest)) => {
                latest
                    .as_u64()
                    .saturating_sub(earliest.as_u64())
                    .min(KEEP_BUCKETS.saturating_mul(self.depth.aggr_time_ms()))
                    / 1000
            }
            _ => 0,
        }
    }

    pub fn into_history(self) -> RecordedHistory {
        RecordedHistory {
            depth: self.depth,
            trades: self.trades,
        }
    }
}
