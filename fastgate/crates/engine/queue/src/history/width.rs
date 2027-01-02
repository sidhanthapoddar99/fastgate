//! How many threads a workload gets once a run of it was stopped at its cap although it had all the
//! memory that its limits allow. More memory is not to be had then, so the next runs do less at once.

use super::{Sample, WorkloadHistory, with_headroom};
use crate::sizing::worth_waiting;
use serde::{Deserialize, Serialize};

/// A run that was stopped with all the memory it may have.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TooWide {
    /// The threads that it had.
    pub threads: u32,
    /// The cap that it hit, without the services beside it.
    pub cap: u64,
    /// The most that its limits allowed, with those services.
    most: u64,
    /// The run before it that was stopped so had about the same limits. What narrower runs used said
    /// too little then, so from here on the stop itself counts too.
    again: bool,
}

/// What the next run of a workload gets, one run of which was [`TooWide`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Fits {
    pub(crate) threads: u32,
    /// What each thread needs, once a whole run was measured after the stop.
    pub(crate) each: Option<u64>,
}

impl TooWide {
    pub(super) fn after(old: Option<Self>, (threads, cap): (u32, u64), most: u64) -> Self {
        Self {
            threads,
            cap,
            most,
            again: old.is_some_and(|old| !worth_waiting(old.most, most)),
        }
    }

    /// What a run gets that may have `most` with its services. `measured` holds the threads of a
    /// whole run since the stop, and what each of them used. `None` when there is none and the limits
    /// allow clearly more than before: more memory comes before fewer threads.
    fn fits(&self, most: u64, measured: Option<(u32, u64)>) -> Option<Fits> {
        let Some((ran, used)) = measured else {
            let threads = (self.threads / 2).max(1);
            return (!worth_waiting(self.most, most)).then_some(Fits {
                threads,
                each: None,
            });
        };
        let shown = with_headroom(self.cap).div_ceil(self.threads.max(1).into());
        let each = if self.again { used.max(shown) } else { used }.max(1);
        // The services are the same, so the runner has the change of the limits.
        let room = self.cap.saturating_add(most).saturating_sub(self.most);
        let threads = u32::try_from(room / each).unwrap_or(u32::MAX);
        // It got through on so many, also when that left less than the usual headroom.
        let went = u64::from(ran).saturating_mul(used) <= with_headroom(room);
        Some(Fits {
            threads: threads.max(if went { ran } else { 1 }),
            each: Some(each),
        })
    }
}

impl WorkloadHistory {
    /// The last observed wave of a complete run, with its whole-scope peak.
    /// A stop clears the associated thread count, including in older histories.
    pub fn case_width(&self) -> Option<(u32, u64)> {
        if self.peaks.stopped_at.is_some() {
            return None;
        }
        self.peaks.runs.iter().rev().find_map(|run| {
            let cases = run.cases?.min(run.threads?);
            (cases > 0).then_some((cases, run.measured.peak))
        })
    }

    /// Use the widest recent run to avoid charging fixed costs once per thread.
    pub fn service_width(&self, growth: &mut fastgate_schedule::model::Growth) {
        if self.peaks.stopped_at.is_some() {
            return;
        }
        let runs = self.peaks.runs.iter().filter_map(|sample| {
            let (threads, each) = sample.each_thread()?;
            Some((threads, each, sample.used?))
        });
        if let Some((threads, each, used)) = runs.max() {
            growth.measured = each;
            growth.proven = Some((threads, used));
        }
    }

    /// The last run that was stopped with all the memory it may have.
    pub fn too_wide(&self) -> Option<TooWide> {
        self.peaks.too_wide
    }

    /// What the next run gets that may have `most` with its services, or `None` when no stop says so.
    pub(crate) fn fits(&self, most: u64) -> Option<Fits> {
        let peaks = &self.peaks;
        // Part of the memory does not grow with the threads, such as that of a build. So of the whole
        // runs since the stop the one on the most threads says best what more of them need.
        let measured = peaks.runs.iter().filter(|_| peaks.stopped_at.is_none());
        let widest = measured.filter_map(Sample::each_thread).max();
        peaks.too_wide?.fits(most, widest)
    }
}

#[cfg(test)]
mod tests;
