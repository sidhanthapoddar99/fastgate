//! The one RAM folder a run's Cargo builds share. Targets that share a build must all write to the
//! same folder, so the run claims it once, for every target, or for none.

use super::Lease;
use crate::frame::worker::BuildFolder;
use fastgate_diag::{Diagnostic, codes::run::CANNOT_START};
use fastgate_lang_rust::jobs::CASE_BYTES;
use fastgate_queue::builds::{Budget, Cache};
use fastgate_workspace::config::Config;
use std::path::Path;

/// Less than this is no room for a build's files.
const LEAST: u64 = 256 << 20;

/// Claims the checkout's RAM folder for the builds of `targets`, or says why they go to disk.
/// `worker` says whether this process runs in a lease of the run's own.
pub(super) fn claim(
    lease: &Lease,
    worker: bool,
    home: &Path,
    config: &Config,
    targets: &[String],
) -> Result<Cache, String> {
    if !worker || lease.is_child_allocation() || lease.is_explicit_share() {
        return Err("checkout builds preserve memory in the enclosing grant".into());
    }
    if !super::super::targets_use_cargo(config, targets) {
        return Err("this run has no guarded native Cargo target".into());
    }
    let global = fastgate_workspace::config::load_global(home).map_err(|faults| {
        faults.first().map_or_else(
            || "machine configuration is unreadable".into(),
            |fault| fault.cause.clone(),
        )
    })?;
    let machine = fastgate_queue::machine::probe().map_err(|d| d.cause)?;
    let budget = match crate::commands::queue::ram_budget(&global.global.ram, machine.memory_total)?
    {
        Budget::Configured(0) => {
            return Err("the configured machine RAM build budget is zero".into());
        }
        Budget::Unconfigured => {
            return Err("RAM builds require an explicit positive budget".into());
        }
        Budget::Configured(bytes) => bytes,
    };
    lease.ram_builds(budget, spare(lease.memory(), super::is_gate(lease))?)
}

/// What a grant can spare for build files. They are charged to it, so half stays with the
/// compilers and the tests, and a gate, which sizes its tests by its grant, keeps room for one.
fn spare(grant: u64, gate: bool) -> Result<u64, String> {
    let kept = if gate { CASE_BYTES } else { 0 };
    let spare = (grant / 2).min(grant.saturating_sub(kept));
    if spare < LEAST {
        return Err("the grant has no memory to spare for a RAM build folder".into());
    }
    Ok(spare)
}

/// The claim as the run's targets are told it.
pub(super) fn folder(claim: &Result<Cache, String>) -> BuildFolder {
    match claim {
        Ok(cache) => BuildFolder::Ram {
            path: cache.directory().to_owned(),
            growth: cache.growth(),
        },
        Err(why) => BuildFolder::Disk(why.clone()),
    }
}

/// Measures the folder after the last build and test in it, and warns when that failed.
pub(in crate::commands::run) fn settle(cache: &Cache, passed: bool) -> Option<Diagnostic> {
    let error = cache.complete(passed).err()?;
    Some(Diagnostic::warning(
        &CANNOT_START,
        format!("the RAM build cache measurement could not be kept: {error}"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_gate_keeps_room_for_a_test_beside_its_build_files() {
        let gib = 1 << 30;
        assert_eq!(spare(8 * gib, true), Ok(4 * gib));
        assert_eq!(spare(2 * gib, true), Ok(gib / 2));
        assert!(spare(CASE_BYTES, true).is_err());
        assert_eq!(spare(CASE_BYTES, false), Ok(CASE_BYTES / 2));
    }
}
