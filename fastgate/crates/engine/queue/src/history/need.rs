//! The least memory a workload's next run must ask for, from runs that were stopped at their cap
//! and from the peaks of complete ones.

use super::with_headroom;
use super::{MeasuredRun, Peaks, Sample, WorkloadHistory, push_sample, round_mib, update_peaks};

impl WorkloadHistory {
    /// What the next run needs, or `None` while nothing says. A stopped run needed more than its
    /// cap, so twice that cap. A complete run's need is drawn from its use without the file cache,
    /// because cache fills any cap and would raise every ask to the most a run may have.
    pub fn needs(&self) -> Option<u64> {
        let stopped = self.peaks.stopped_at.map(|cap| cap.saturating_mul(2));
        let peak = self.observed().map(|peak| round_mib(with_headroom(peak)));
        stopped.max(peak)
    }

    /// Highest measured process use, before forecast padding and stop estimates.
    pub fn observed(&self) -> Option<u64> {
        self.peaks
            .runs
            .iter()
            .filter_map(|sample| sample.used)
            .max()
    }

    /// The cap that stopped the processes excludes any independently
    /// funded servers. The next request will charge those servers again.
    pub fn record_runner_stop(&self, lease: &crate::Lease) -> fastgate_diag::Result<()> {
        self.record_stop(lease.runner_memory())
    }

    /// Records a run that was stopped at its own hard cap of `cap` bytes. It is no measured run,
    /// so it never enters the estimate.
    pub fn record_stop(&self, cap: u64) -> fastgate_diag::Result<()> {
        update_peaks(&self.path, |peaks| {
            peaks.stopped_at = peaks.stopped_at.max(Some(cap));
        })
    }

    /// Records a complete run that did all of its work fresh. It ends an earlier stop when its own
    /// peak shows what the workload needs.
    pub fn record_whole(&self, measured: MeasuredRun) -> fastgate_diag::Result<()> {
        update_peaks(&self.path, |peaks| {
            peaks.settle_stop(&measured.0);
            push_sample(peaks, measured.0);
        })
    }
}

impl Peaks {
    /// Drops the stop when `sample` fits under the cap it hit, or when its sampled use reached
    /// that cap, which makes its peak the better number. In between, the rest of the peak is file
    /// cache or a burst that no sample saw, and only the stop is sure.
    fn settle_stop(&mut self, sample: &Sample) {
        self.stopped_at = self.stopped_at.filter(|cap| {
            let fits = sample.measured.peak <= *cap;
            let reached = sample.used.is_some_and(|used| used >= *cap);
            !fits && !reached
        });
    }
}

#[cfg(test)]
mod tests;
