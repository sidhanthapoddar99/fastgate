//! How much of a lease one Rust test process and one Cargo compiler job take, and the compiler
//! job count a target gets from it.

use fastgate_run::machine::Share;
use std::collections::BTreeMap;

// Round twice the 736 MiB case-phase peak (including the runner) up to a multiple of 256 MiB.
pub const CASE_BYTES: u64 = 1536 << 20;
// A compiler job shares the memory cap with its linker, artifacts and page cache.
const JOB_BYTES: u64 = 2 << 30;

/// Caps `CARGO_BUILD_JOBS` at what the share's memory funds, when the run is one queue job or the
/// share has a gate memory limit. A smaller positive value the checkout or its environment asks
/// for stays.
pub fn limit(share: &dyn Share, queue_job: bool, env: &mut BTreeMap<String, String>) {
    if !queue_job && share.gate_memory().is_none() {
        return;
    }
    let width = funded(share.width(), share.gate_memory());
    // Stay within this job's grant even if a checkout or its environment asks for more.
    let jobs = env.get("CARGO_BUILD_JOBS").map_or(width, |configured| {
        configured
            .parse::<u32>()
            .ok()
            .filter(|jobs| *jobs > 0)
            .map_or(width, |jobs| jobs.min(width))
    });
    env.insert("CARGO_BUILD_JOBS".into(), jobs.to_string());
}

/// The compiler jobs `width` threads fund within a gate's memory limit, and at least one.
pub fn funded(width: u32, gate_memory: Option<u64>) -> u32 {
    let width = gate_memory.map_or(width, |memory| {
        u32::try_from((memory / JOB_BYTES).min(u64::from(width))).unwrap_or(width)
    });
    width.max(1)
}

#[cfg(test)]
mod tests {
    use super::{JOB_BYTES, funded};

    #[test]
    fn the_jobs_a_width_funds_stay_within_the_gate_memory() {
        assert_eq!(funded(8, None), 8);
        assert_eq!(funded(8, Some(3 * JOB_BYTES)), 3);
        assert_eq!(funded(2, Some(16 * JOB_BYTES)), 2);
        assert_eq!(funded(8, Some(JOB_BYTES / 2)), 1);
        assert_eq!(funded(0, None), 1);
    }
}
