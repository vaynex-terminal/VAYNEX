use crate::screen::dashboard::pane::{BackgroundJob, Completed};

use super::layout::IndicatorRebuildPlan;
use data::chart::Basis;
use data::chart::kline::{IndicatorHost, IndicatorInstanceId, IndicatorInstanceStore, KlineData};
use exchange::TickerInfo;
use indicator_engine::IndicatorFrame;
use std::sync::Arc;

pub(super) struct RebuildSnapshot {
    pub(super) plan: IndicatorRebuildPlan,
    pub(super) active_ids: Vec<IndicatorInstanceId>,
    pub(super) frames: Arc<Vec<IndicatorFrame>>,
    pub(super) instances: Arc<IndicatorInstanceStore>,
    pub(super) basis: Option<Basis>,
    pub(super) base_ticker: TickerInfo,
    pub(super) profile: bool,
}

impl RebuildSnapshot {
    pub(super) fn matches_calculation(
        &self,
        data: &KlineData,
        instances: &IndicatorInstanceStore,
        active: &[IndicatorInstanceId],
    ) -> bool {
        self.base_ticker == data.base_ticker()
            && self.basis == data.base_series().map(|series| series.basis())
            && self.active_ids == active
            && self.plan.replay_ids.iter().all(|id| {
                match (self.instances.get(*id), instances.get(*id)) {
                    (Some(previous), Some(current)) => {
                        previous.kind == current.kind
                            && previous.config == current.config
                            && previous.source_bindings == current.source_bindings
                            && previous.base_source_selections == current.base_source_selections
                    }
                    (None, None) => true,
                    _ => false,
                }
            })
    }

    /// The same candles, whatever trades or venue volume came in for them meanwhile.
    pub(super) fn has_candles_of(&self, frames: &[IndicatorFrame]) -> bool {
        same_candles(&self.frames, frames)
    }
}

fn same_candles(then: &[IndicatorFrame], now: &[IndicatorFrame]) -> bool {
    then.len() == now.len()
        && then.iter().zip(now).all(|(then, now)| {
            then.time == now.time
                && then.chart.open == now.chart.open
                && then.chart.high == now.chart.high
                && then.chart.low == now.chart.low
                && then.chart.close == now.chart.close
        })
}

struct RebuildWork {
    host: Option<Box<IndicatorHost>>,
    start: usize,
    ids: Vec<IndicatorInstanceId>,
    frames: Arc<Vec<IndicatorFrame>>,
    instances: Arc<IndicatorInstanceStore>,
    profile: bool,
}

impl RebuildWork {
    fn new(snapshot: &RebuildSnapshot, host: Option<Box<IndicatorHost>>, start: usize) -> Self {
        Self {
            host,
            start,
            ids: snapshot.plan.replay_ids.clone(),
            frames: Arc::clone(&snapshot.frames),
            instances: Arc::clone(&snapshot.instances),
            profile: snapshot.profile,
        }
    }
}

pub(super) type CompletedRebuild = Completed<RebuildSnapshot, IndicatorHost>;

#[derive(Default)]
pub(super) struct RebuildCoordinator {
    job: BackgroundJob<RebuildSnapshot, RebuildWork, IndicatorHost>,
    /// The bars of the last run, written over by the next one.
    spare: Vec<IndicatorFrame>,
}

impl RebuildCoordinator {
    pub(super) fn spare_frames(&mut self) -> &mut Vec<IndicatorFrame> {
        &mut self.spare
    }

    pub(super) fn keep_frames(&mut self, frames: Arc<Vec<IndicatorFrame>>) {
        if let Ok(frames) = Arc::try_unwrap(frames) {
            self.spare = frames;
        }
    }

    pub(super) fn pending_job(&self) -> Option<u64> {
        self.job.pending_job()
    }

    pub(super) fn snapshot_mut(&mut self) -> Option<&mut RebuildSnapshot> {
        self.job.snapshot_mut()
    }

    pub(super) fn in_flight_ids(&self) -> &[IndicatorInstanceId] {
        self.job
            .snapshot()
            .map_or(&[], |snapshot| snapshot.plan.replay_ids.as_slice())
    }

    pub(super) fn cancel(&mut self) {
        self.job.cancel();
    }

    pub(super) fn prepare(&mut self, snapshot: RebuildSnapshot) {
        let work = RebuildWork::new(&snapshot, None, 0);
        self.job.prepare(snapshot, work);
    }

    pub(super) fn prepare_catchup(
        &mut self,
        completed: CompletedRebuild,
        frames: Arc<Vec<IndicatorFrame>>,
    ) {
        let start = completed.snapshot.frames.len();
        let mut snapshot = completed.snapshot;
        snapshot.frames = frames;
        let work = RebuildWork::new(&snapshot, Some(Box::new(completed.output)), start);
        self.job
            .prepare_continuation(completed.job_id, snapshot, work);
    }

    pub(super) fn launch(
        &mut self,
    ) -> Option<impl std::future::Future<Output = u64> + Send + 'static + use<>> {
        self.job.launch(|work, cancelled| {
            let continuing = work.host.is_some();
            let mut host = work.host.map(|host| *host).unwrap_or_default();
            if work.profile {
                host.profile_rebuild();
            }
            let control = || cancelled.check();
            let result = if continuing {
                host.replay_closed_interruptible(&work.frames[work.start..], control)
            } else {
                host.recalculate_interruptible(&work.ids, &work.instances, &work.frames, control)
            };
            result.is_continue().then_some(host)
        })
    }

    pub(super) fn poll(&mut self, job_id: u64) -> Option<CompletedRebuild> {
        self.job.poll(job_id)
    }
}

#[cfg(test)]
mod tests {
    use super::same_candles;

    #[test]
    fn trades_that_come_in_leave_the_candles_as_they_were() {
        let bar = |time, close, venue| {
            let mut frame = crate::gold_history::frame(
                data::htf::HtfBar {
                    time,
                    open: 3600.0,
                    high: 3605.0,
                    low: 3599.0,
                    close,
                    volume: 10.0,
                },
                None,
            );
            frame.venue = venue;
            frame
        };
        let then = [bar(0, 3601.0, [0.0; 2]), bar(60_000, 3602.0, [0.0; 2])];
        let traded = [bar(0, 3601.0, [4.0, 5.0]), bar(60_000, 3602.0, [1.0, 2.0])];
        assert_ne!(then[0], traded[0]);
        assert!(same_candles(&then, &traded));
        // another close, another time or one more bar: not the same candles
        assert!(!same_candles(
            &then,
            &[then[0].clone(), bar(60_000, 3603.0, [0.0; 2])]
        ));
        assert!(!same_candles(
            &then,
            &[then[0].clone(), bar(120_000, 3602.0, [0.0; 2])]
        ));
        assert!(!same_candles(&then, &then[..1]));
    }
}
