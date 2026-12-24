//! Cases that each start services of their own. A run asks for the services of one case of every
//! such target, so it starts no later for them. What its grant holds beyond that decides how many
//! cases of a target run side by side.

use fastgate_workspace::config::{JobId, Loaded};

/// What one case is charged at least, beside its own services.
const PROCESS: u64 = 1 << 30;

/// What one more case takes in each target that starts services anew for its cases.
#[derive(Default)]
pub(super) struct Cases {
    /// The services of one case, over all of those targets.
    services: u64,
    /// The largest process of a case. Those targets share the run's threads, so together they run
    /// no more processes for a place in each of them.
    process: u64,
}

impl Cases {
    pub(super) fn of(loaded: &Loaded, jobs: &[JobId]) -> Self {
        let mut all = Self::default();
        for id in jobs {
            let run = &loaded.config.runs[id.run_name()];
            let services = loaded.case_services(run);
            if services > 0 {
                all.services = all.services.saturating_add(services);
                all.process = (all.process).max(crate::languages::case_bytes(run).max(PROCESS));
            }
        }
        all
    }

    /// The services of `cases` more cases in each target.
    pub(super) fn bytes(&self, cases: u32) -> u64 {
        self.services.saturating_mul(cases.into())
    }

    /// How many more cases of each target run beside the first on `threads` threads, when `held`
    /// bytes of the run's `memory` are taken by the services of all targets. Each brings its
    /// process, and all services together take at most half, because the run's builds and its other
    /// targets share the rest.
    pub(super) fn more(&self, memory: u64, held: u64, threads: u32) -> u32 {
        if self.services == 0 {
            return 0;
        }
        let within = |room: u64, held: u64, each: u64| room.saturating_sub(held) / each;
        let half = within(memory / 2, held, self.services);
        let taken = held.saturating_add(self.process);
        let both = within(memory, taken, self.services.saturating_add(self.process));
        let most = u64::from(threads.saturating_sub(1));
        u32::try_from(most.min(half).min(both)).unwrap_or(u32::MAX)
    }
}
