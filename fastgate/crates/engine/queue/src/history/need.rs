//! The memory a workload's next run asks for, and what it is worth giving, from runs that were
//! stopped at their cap and from the peaks of complete ones.

use super::with_headroom;
use super::{
    MeasuredRun, Peaks, Sample, TooWide, WorkloadHistory, push_sample, read, round_mib,
    update_peaks,
};

impl WorkloadHistory {
    /// What the next run waits for, or `None` while nothing says: the cap a stopped run hit, which
    /// the machine could give once, or what a complete run used. That is drawn from its use without
    /// the file cache, because cache fills any cap and would raise every ask to the most a run may
    /// have.
    pub fn needs(&self) -> Option<u64> {
        let peak = self.observed().map(|peak| round_mib(with_headroom(peak)));
        self.peaks.stopped_at.max(peak)
    }

    /// What the next run waits a while for rather than start below, when it may get `most`: the cap
    /// a stopped run hit, and what a complete run used. The queue may start an ask it sized itself on
    /// less than the ask, and less than these were too little already.
    pub fn least(&self, most: u64) -> u64 {
        [self.peaks.stopped_at, self.observed()]
            .into_iter()
            .flatten()
            .filter(|known| crate::sizing::worth_waiting(*known, most))
            .max()
            .unwrap_or(0)
    }

    /// What sets [`Self::needs`] and [`Self::least`]: the cap a stopped run hit, the use of a
    /// complete run, or both when each of them sets one.
    pub fn shown(&self) -> (Option<u64>, Option<u64>) {
        let (stopped, used) = (self.peaks.stopped_at, self.observed());
        let padded = used.map(with_headroom);
        (
            stopped.filter(|cap| Some(*cap) > used),
            used.filter(|_| padded > stopped),
        )
    }

    /// What the next run is worth giving when it is free. A stopped run needed more than its cap,
    /// but nothing measured how much, so twice that cap is a guess, and no run waits for it.
    pub fn wants(&self) -> Option<u64> {
        let stopped = self.peaks.stopped_at.map(|cap| cap.saturating_mul(2));
        stopped.max(self.needs())
    }

    /// The memory that each thread of a complete run used at most, with headroom, or `None` while
    /// nothing says: no fresh run was measured, or none since one was stopped at its cap.
    pub fn each_thread(&self) -> Option<u64> {
        if self.peaks.stopped_at.is_some() {
            return None;
        }
        let each = self.peaks.runs.iter().filter_map(Sample::each_thread);
        each.map(|(_, each)| each).max()
    }

    /// Whether a run was ever stopped at its cap.
    pub fn was_stopped(&self) -> bool {
        self.peaks.was_stopped || self.peaks.stopped_at.is_some()
    }

    /// Whether a run was ever stopped at its cap after it had borrowed threads.
    pub fn stopped_on_loan(&self) -> bool {
        self.peaks.stopped_on_loan
    }

    /// Highest measured process use, before headroom and what a stop teaches.
    pub fn observed(&self) -> Option<u64> {
        self.peaks
            .runs
            .iter()
            .filter_map(|sample| sample.used)
            .max()
    }

    /// The cap that stopped the processes excludes any independently
    /// funded servers. The next request will charge those servers again. `lends` says whether the
    /// machine lends its reserve. On one that does not, the run borrowed nothing, also when its
    /// record cannot tell. `all` holds the threads that the run had and the most memory that its
    /// limits allow, when it had about that much.
    pub fn record_runner_stop(
        &self,
        lease: &crate::Lease,
        lends: bool,
        all: Option<(u32, u64)>,
    ) -> fastgate_diag::Result<()> {
        self.stopped(lease.most_memory(), lends && lease.borrowed(), all)
    }

    /// Records a run that was stopped at its own hard cap of `cap` bytes. It is no measured run,
    /// so it changes neither the usual time nor the pace.
    pub fn record_stop(&self, cap: u64) -> fastgate_diag::Result<()> {
        self.stopped(cap, false, None)
    }

    /// `borrowed` says that the run had more threads than its grant. A later run that fits did so
    /// on fewer, which says nothing about that width, so the workload borrows no more. What the
    /// threads of earlier runs used was too little in any case, so only a new run can say it.
    pub(crate) fn stopped(
        &self,
        cap: u64,
        borrowed: bool,
        all: Option<(u32, u64)>,
    ) -> fastgate_diag::Result<()> {
        update_peaks(&self.path, |peaks| {
            if let Some((threads, most)) = all {
                let before = peaks.too_wide;
                peaks.too_wide = Some(TooWide::after(before, (threads, cap), most));
            }
            peaks.stopped_at = peaks.stopped_at.max(Some(cap));
            peaks.was_stopped = true;
            peaks.stopped_on_loan |= borrowed;
            peaks.runs.iter_mut().for_each(|run| run.threads = None);
        })
    }

    /// Records a complete run that did all of its work fresh. It ends an earlier stop when its own
    /// peak shows what the workload needs. `threads` are those it could use the whole time, when
    /// that is known.
    pub fn record_whole(
        &self,
        mut measured: MeasuredRun,
        threads: Option<u32>,
    ) -> fastgate_diag::Result<()> {
        measured.0.threads = threads;
        update_peaks(&self.path, |peaks| {
            peaks.settle_stop(&measured.0);
            push_sample(peaks, measured.0);
        })
    }

    /// Records a run that got through after one like it was stopped at its cap, and leaves the stop.
    /// A run that used less than that cap had less to do, so it says nothing of what a whole one
    /// needs. Without a stop there is nothing to record.
    pub fn record_past_stop(&self, measured: MeasuredRun) -> fastgate_diag::Result<()> {
        let stopped = read(&self.path)?.and_then(|peaks| peaks.stopped_at);
        match stopped.zip(measured.0.used) {
            Some((cap, used)) if used >= cap => self.record_pass(measured),
            _ => Ok(()),
        }
    }
}

impl Sample {
    /// The threads that the run had, and what each of them used, with headroom.
    pub(super) fn each_thread(&self) -> Option<(u32, u64)> {
        let threads = self.threads.filter(|threads| *threads > 0)?;
        let each = with_headroom(self.used?).div_ceil(threads.into());
        Some((threads, each))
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
