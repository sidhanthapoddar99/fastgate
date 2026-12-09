//! How much of a lease one Rust test process and one Cargo compiler job take, and the compiler
//! job count a target gets from it.

use fastgate_run::machine::{Share, memory_width};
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
    let width = memory_width(share, JOB_BYTES).max(1);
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
