//! How much of a lease one Rust test process and one Cargo compiler job take, and the compiler
//! job count a target gets from it.

use fastgate_run::machine::Share;
use fastgate_schedule::run_table::Allowance;
use std::collections::BTreeMap;

// Round twice the 736 MiB case-phase peak (including the runner) up to a multiple of 256 MiB.
pub const CASE_BYTES: u64 = 1536 << 20;
// A compiler job shares the memory cap with its linker, artifacts and page cache.
pub const JOB_BYTES: u64 = 2 << 30;
// The largest cold peak at 12 jobs was 14.38 GiB. Round up to a whole GiB before using this rate.
const BUILD_ROOM: u64 = 15 << 30;
// The same peak plus a quarter, divided by 12 and rounded up to the next 256 MiB.
const COMPILER_BYTES: u64 = 1536 << 20;
pub(crate) const JOBS: &str = "CARGO_BUILD_JOBS";

/// A call that also runs tests keeps the full job charge.
pub(crate) fn compiler_job(memory: u64, test_slots: u32) -> u64 {
    if test_slots == 0 && memory >= BUILD_ROOM {
        COMPILER_BYTES
    } else {
        JOB_BYTES
    }
}

/// Caps `CARGO_BUILD_JOBS` at the target's `part` of the run's threads and at what the share's
/// memory funds, when the run is one queue job or the share says what memory the run has. A smaller
/// positive value the checkout or its environment asks for stays.
pub fn limit(share: &dyn Share, queue_job: bool, part: u32, env: &mut BTreeMap<String, String>) {
    if !queue_job && share.allowance().is_none() {
        return;
    }
    let width = share.width().min(part);
    let width = funded(width, share.allowance().map(|all| all.memory));
    // Stay within this job's grant even if a checkout or its environment asks for more.
    let jobs = env.get(JOBS).map_or(width, |configured| {
        asked(configured).map_or(width, |jobs| jobs.min(width))
    });
    env.insert(JOBS.into(), jobs.to_string());
}

/// The compiler jobs `width` threads fund within the run's memory, and at least one.
pub fn funded(width: u32, memory: Option<u64>) -> u32 {
    let width = memory.map_or(width, |memory| {
        u32::try_from((memory / JOB_BYTES).min(u64::from(width))).unwrap_or(width)
    });
    width.max(1)
}

/// How the run funds a target's Cargo builds, which take turns with the run's other builds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Funding {
    /// The target's name in the run: its run ID.
    pub member: String,
    /// The threads of the whole run, which its one build may use.
    pub width: u32,
    /// The target's place in the order the run started its targets. Of the builds that wait, the
    /// first goes next.
    pub place: u32,
    /// The threads each of its cases is told it may use, such as for a Cargo call of its own: the
    /// target's part of the run's threads.
    pub part: u32,
    /// Whether no other target runs beside this one, so its build has nobody to leave room for.
    pub alone: bool,
    /// The memory that the run's builds and cases share, when a lease says it.
    pub allowance: Option<Allowance>,
}

impl Funding {
    /// The threads that a test program is told: the target's part, as far as the memory that the run
    /// had when the target started holds a case for each.
    pub(crate) fn told(&self) -> u32 {
        let holds = |allowance: Allowance| allowance.width(self.part, CASE_BYTES);
        self.allowance.map_or(self.part, holds)
    }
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
    use super::{BUILD_ROOM, COMPILER_BYTES, JOB_BYTES, compiler_job, funded, variable, within};

    #[test]
    fn only_compilation_gets_the_lower_charge_at_the_threshold() {
        assert_eq!(compiler_job(BUILD_ROOM - 1, 0), JOB_BYTES);
        assert_eq!(compiler_job(BUILD_ROOM, 0), COMPILER_BYTES);
        assert_eq!(compiler_job(BUILD_ROOM, 1), JOB_BYTES);
    }
    use std::collections::BTreeMap;

    #[test]
    fn the_jobs_a_width_funds_stay_within_the_runs_memory() {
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
}
