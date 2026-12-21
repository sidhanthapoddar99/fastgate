//! How much of a lease one Rust test process and one Cargo compiler job take, and the compiler
//! job count a target gets from it.

use fastgate_run::machine::Share;
use std::collections::BTreeMap;

// Round twice the 736 MiB case-phase peak (including the runner) up to a multiple of 256 MiB.
pub const CASE_BYTES: u64 = 1536 << 20;
// A compiler job shares the memory cap with its linker, artifacts and page cache.
pub(crate) const JOB_BYTES: u64 = 2 << 30;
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
    /// The run's memory limit, which its builds and cases share, when it has one.
    pub memory: Option<u64>,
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
    use super::{CASE_BYTES, JOB_BYTES, cases, funded, variable, within};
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
}
