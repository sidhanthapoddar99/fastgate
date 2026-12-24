//! Sizing a request: what a run nothing has measured asks for, a fixture's own estimate on a fixed
//! machine, and the cycle that sizes a request from its workload's recent runs.

use crate::history::WorkloadHistory;
use crate::store::Store;
use fastgate_schedule::model::Growth;
use fastgate_schedule::request::Request;
use std::time::Duration;

/// Minimum useful cold allocation for a runner.
pub const MIN_COLD_MEMORY: u64 = 256 << 20;

/// How long a run that may wait for `patience` waits for what earlier runs showed that it needs,
/// before it starts on less: until it counts as starved after `starves`, or for half its time.
pub fn known_for(starves: Duration, patience: Duration) -> Duration {
    starves.min(patience / 2)
}

/// Whether a run that may get `most` waits for `least` at all. Not when that is within a tenth of
/// `most`: other programs may hold that much for good, and waiting could bring little more.
pub fn worth_waiting(least: u64, most: u64) -> bool {
    least > 0 && least < most - most / 10
}

/// What a run asks for before anything has measured it.
const FIRST_MEMORY: u64 = 4 << 30;
/// What each thread it is granted adds, once that is more than the first ask.
const THREAD_MEMORY: u64 = 2 << 30;
const FIRST_SETTING: &str = "FG_TEST_COLD_MEMORY_MIB";
const THREAD_SETTING: &str = "FG_TEST_THREAD_MEMORY_MIB";

impl crate::Queue {
    /// Private fixtures can give their small workload a cold estimate of their own: on a fixed
    /// machine, `setting` names an environment variable that holds the estimate in MiB, at least
    /// 256. Anywhere else, and for any other value, the estimate is `default`.
    pub fn fixture_memory(&self, setting: &str, default: u64) -> u64 {
        self.fixture_setting(setting).unwrap_or(default)
    }

    fn fixture_setting(&self, setting: &str) -> Option<u64> {
        if !matches!(self.probe, crate::Probe::Fixed(_)) {
            return None;
        }
        std::env::var(setting)
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .and_then(|mib| mib.checked_mul(1 << 20))
            .filter(|bytes| *bytes >= MIN_COLD_MEMORY)
    }

    /// Sizes a run nothing has measured: the least it starts with, at most `ceiling`, and the
    /// memory each granted thread adds. It waits only for the least, so a busy machine starts it
    /// as soon as before. A child of another run keeps its cold share of that run's grant.
    pub fn size_first(&self, request: &mut Request, ceiling: u64) -> fastgate_diag::Result<()> {
        let fixture = self.fixture_setting(FIRST_SETTING);
        let first = fixture.unwrap_or(FIRST_MEMORY).min(ceiling);
        request.ask.memory = self.cold_memory_for_run(first)?;
        // A fixture that sets its own first ask grows only with a thread's memory of its own.
        let per_thread = self
            .fixture_setting(THREAD_SETTING)
            .or(fixture.is_none().then_some(THREAD_MEMORY));
        if let Some(per_thread) = per_thread.filter(|_| self.child_memory_budget().is_none()) {
            let most = self.most_memory(request)?;
            request.ask.grow = Some(Growth {
                per_thread,
                most,
                ..Default::default()
            });
        }
        Ok(())
    }

    /// The most memory `request`'s run may be given with nothing else running: all that the
    /// machine's budget, the shares and the cgroups above the run allow.
    pub fn most_memory(&self, request: &Request) -> fastgate_diag::Result<u64> {
        let (_, memory) = self.stable_capacity(request)?;
        Ok(memory)
    }

    /// Sizes `request` from the recent runs of its workload `key`: it asks for at least what they
    /// show it needs, waits a while rather than start with less than was too little or was used, may
    /// get what they show it wants, and is expected to take as long as they did. All of it is the
    /// runner's own. The caller adds the services beside it, and records how the run ended in the
    /// history it gets back.
    pub fn size_from_history(
        &self,
        request: &mut Request,
        key: &str,
    ) -> fastgate_diag::Result<WorkloadHistory> {
        let history = self
            .store
            .workload_history(&request.project, key, request.class)?;
        self.ask_by(request, &history)?;
        self.allow_loan(request, &history);
        request.expected_ms = history.usual_ms();
        request.pace = history.pace();
        Ok(history)
    }

    /// As [`Self::size_from_history`] for a gate. It gets what it got before anything was measured,
    /// and asks by the recent gates only once one like it was stopped at its own limit.
    pub fn size_gate_from_history(
        &self,
        request: &mut Request,
        key: &str,
    ) -> fastgate_diag::Result<WorkloadHistory> {
        let history = self
            .store
            .workload_history(&request.project, key, request.class)?;
        if history.was_stopped() {
            self.ask_by(request, &history)?;
        }
        self.allow_loan(request, &history);
        Ok(history)
    }

    /// Lets `request` ask for what the runs in `history` show that it needs, and for no more threads
    /// than all of its memory holds.
    fn ask_by(
        &self,
        request: &mut Request,
        history: &WorkloadHistory,
    ) -> fastgate_diag::Result<()> {
        if self.child_memory_budget().is_some() {
            return Ok(());
        }
        let (threads, most) = self.stable_capacity(request)?;
        if let Some(need) = history.needs() {
            request.ask.memory = request.ask.memory.max(need.min(most));
            let growth = request.ask.grow.get_or_insert(Growth {
                most,
                ..Default::default()
            });
            growth.wanted = history.wants().unwrap_or(0).min(most);
            growth.known = history.least(most);
        }
        if let Some(fits) = history.fits(most) {
            let ask = &mut request.ask;
            ask.at_most(fits.threads);
            // Its threads each need this much, and it was stopped for less of it once.
            let threads = u64::from(ask.threads_max.min(threads));
            let all = fits.each.map_or(0, |each| each.saturating_mul(threads));
            ask.memory = ask.memory.max(all.min(most));
        }
        Ok(())
    }

    /// On a machine that lends, tells `request` what each thread of the runs in `history` used and
    /// whether it may borrow any.
    fn allow_loan(&self, request: &mut Request, history: &WorkloadHistory) {
        if !self.limits.lends {
            return;
        }
        request.ask.no_loan = history.stopped_on_loan();
        if let Some(growth) = &mut request.ask.grow {
            growth.measured = history.each_thread().unwrap_or(0);
        }
    }
}

impl Store {
    /// Reads the measured runs of the workload `key` in `request`'s project and class, and tells
    /// `request` how long they took and how fast they went. The caller records the run's pass in the
    /// history it gets back.
    pub fn workload_for(
        &self,
        request: &mut Request,
        key: &str,
    ) -> fastgate_diag::Result<WorkloadHistory> {
        let history = self.workload_history(&request.project, key, request.class)?;
        request.expected_ms = history.usual_ms();
        request.pace = history.pace();
        Ok(history)
    }
}

#[cfg(test)]
mod tests;
