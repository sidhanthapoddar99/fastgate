//! How much of a lease one Rust test process and one Cargo compiler job take, and the compiler
//! job count a target gets from it.

use crate::builds::funded::Idle;
use fastgate_run::machine::Share;
use std::collections::BTreeMap;

// Round twice the 736 MiB case-phase peak (including the runner) up to a multiple of 256 MiB.
pub const CASE_BYTES: u64 = 1536 << 20;
// A compiler job shares the memory cap with its linker, artifacts and page cache.
const JOB_BYTES: u64 = 2 << 30;
const JOBS: &str = "CARGO_BUILD_JOBS";

/// Caps `CARGO_BUILD_JOBS` at what the share's memory funds, when the run is one queue job or the
/// share has a gate memory limit. A smaller positive value the checkout or its environment asks
/// for stays.
pub fn limit(share: &dyn Share, queue_job: bool, env: &mut BTreeMap<String, String>) {
    if !queue_job && share.gate_memory().is_none() {
        return;
    }
    let width = funded(share.width(), share.gate_memory());
    // Stay within this job's grant even if a checkout or its environment asks for more.
    let jobs = env.get(JOBS).map_or(width, |configured| {
        asked(configured).map_or(width, |jobs| jobs.min(width))
    });
    env.insert(JOBS.into(), jobs.to_string());
}

/// The compiler jobs `width` threads fund within a gate's memory limit, and at least one.
pub fn funded(width: u32, gate_memory: Option<u64>) -> u32 {
    let width = gate_memory.map_or(width, |memory| {
        u32::try_from((memory / JOB_BYTES).min(u64::from(width))).unwrap_or(width)
    });
    width.max(1)
}

/// The test cases `width` threads run at once within a gate's memory limit.
pub fn cases(width: u32, gate_memory: Option<u64>) -> u32 {
    gate_memory.map_or(width, |memory| {
        u32::try_from(memory / CASE_BYTES).map_or(width, |cases| cases.min(width))
    })
}

/// How a run funds a target's Cargo builds beyond its own share.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Funding {
    /// Only the one build of the target's group, which no other member makes at the same time,
    /// with this many compiler jobs: the threads of every member started with it.
    Group(u32),
    /// Every Cargo build the target makes, each one alone among its output folder's funded
    /// builds, as wide as the threads the folder's ledger shows idle.
    Folder(Ledgered),
}

/// A target whose builds its output folder's ledger funds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ledgered {
    /// The target's name in the ledger: its run ID.
    pub member: String,
    /// The gate memory that caps the compiler jobs, when the share has one.
    pub memory: Option<u64>,
}

impl Funding {
    /// The funding of a build other than the group's one build: only an output folder's.
    pub fn outside_group(&self) -> Option<&Self> {
        matches!(self, Self::Folder(_)).then_some(self)
    }
}

/// The compiler jobs a build its output folder funds runs. The threads it may take are its own and
/// those of the members that wait, and the memory those threads leave is the gate's less one case
/// for each thread other members use. It never runs narrower than its own share alone would.
pub(crate) fn pooled(idle: Idle, memory: Option<u64>) -> u32 {
    let free = memory.map(|memory| memory.saturating_sub(u64::from(idle.used) * CASE_BYTES));
    funded(idle.own, memory).max(funded(idle.free, free))
}

/// The compiler jobs a funded build runs: the funded jobs, or fewer when the target's own
/// variables ask for fewer.
pub(crate) fn within(funded: u32, configured: &BTreeMap<String, String>) -> u32 {
    configured
        .get(JOBS)
        .and_then(|value| asked(value))
        .map_or(funded, |asked| asked.min(funded))
        .max(1)
}

/// The variable that gives Cargo `jobs` compiler jobs.
pub(crate) fn variable(jobs: u32) -> (String, String) {
    (JOBS.to_owned(), jobs.to_string())
}

/// A positive job count a value asks for.
fn asked(value: &str) -> Option<u32> {
    value.parse::<u32>().ok().filter(|jobs| *jobs > 0)
}

#[cfg(test)]
mod tests {
    use super::{
        CASE_BYTES, Funding, Idle, JOB_BYTES, Ledgered, cases, funded, pooled, variable, within,
    };
    use std::collections::BTreeMap;

    #[test]
    fn the_cases_a_width_runs_stay_within_the_gate_memory() {
        assert_eq!(cases(8, None), 8);
        assert_eq!(cases(8, Some(3 * CASE_BYTES)), 3);
        assert_eq!(cases(8, Some(CASE_BYTES - 1)), 0);
        assert_eq!(cases(8, Some(u64::MAX)), 8);
    }

    #[test]
    fn the_jobs_a_width_funds_stay_within_the_gate_memory() {
        assert_eq!(funded(8, None), 8);
        assert_eq!(funded(8, Some(3 * JOB_BYTES)), 3);
        assert_eq!(funded(2, Some(16 * JOB_BYTES)), 2);
        assert_eq!(funded(8, Some(JOB_BYTES / 2)), 1);
        assert_eq!(funded(0, None), 1);
    }

    #[test]
    fn a_funded_build_takes_the_funded_jobs_unless_the_target_asks_for_fewer() {
        let jobs = |funded, configured: Option<&str>| {
            let env: BTreeMap<String, String> = configured
                .map(|value| ("CARGO_BUILD_JOBS".to_owned(), value.to_owned()))
                .into_iter()
                .collect();
            within(funded, &env)
        };
        assert_eq!(jobs(8, None), 8);
        assert_eq!(jobs(8, Some("3")), 3);
        assert_eq!(jobs(4, Some("16")), 4);
        assert_eq!(jobs(4, Some("0")), 4);
        assert_eq!(jobs(4, Some("many")), 4);
        assert_eq!(variable(4), ("CARGO_BUILD_JOBS".to_owned(), "4".to_owned()));
    }

    #[test]
    fn only_an_output_folder_funds_a_build_other_than_the_groups() {
        let folder = Funding::Folder(Ledgered {
            member: "a".into(),
            memory: None,
        });
        assert_eq!(Funding::Group(8).outside_group(), None);
        assert_eq!(folder.outside_group(), Some(&folder));
    }

    /// A build takes the threads no other member uses, and the memory their cases leave.
    #[test]
    fn a_folder_build_takes_the_idle_threads_within_the_memory_cases_leave() {
        let idle = |own, free, used| Idle { own, free, used };
        assert_eq!(pooled(idle(1, 8, 0), None), 8);
        assert_eq!(pooled(idle(1, 3, 5), None), 3, "five threads run cases");
        assert_eq!(pooled(idle(5, 5, 3), None), 5);
        let memory = Some(16 * JOB_BYTES);
        assert_eq!(pooled(idle(1, 8, 0), memory), 8);
        // Seven cases take 10.5 GiB of 32 GiB, which leaves ten jobs' memory for one thread.
        assert_eq!(pooled(idle(1, 1, 7), memory), 1);
        let tight = Some(8 * JOB_BYTES);
        // Four cases take 6 GiB of 16 GiB, which funds five jobs, but only four threads are idle.
        assert_eq!(pooled(idle(1, 4, 4), tight), 4);
        // Eight cases take 12 GiB, which funds two jobs.
        assert_eq!(pooled(idle(1, 8, 8), tight), 2);
        // Ten cases take all of it, and the build still has its own share.
        assert_eq!(pooled(idle(2, 6, 10), tight), 2);
    }
}
