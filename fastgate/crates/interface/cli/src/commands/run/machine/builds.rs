//! The one folder a run's Cargo builds share: in RAM, in a build lane, or the checkout's own.
//! Targets that share a build must all write to the same folder, so the run settles it once, for
//! every target. A lane the run's starter took for it comes first, then RAM.

use super::{Lease, Work};
use crate::commands::queue::project::Checkout;
use crate::frame::{WorkerPlan, worker::BuildFolder};
use fastgate_diag::Diagnostic;
use fastgate_diag::codes::run::{BUILDS_NOT_SHARED, CANNOT_START};
use fastgate_lang_rust::builds::lane::{self, Held, Lanes};
use fastgate_lang_rust::jobs::CASE_BYTES;
use fastgate_queue::Queue;
use fastgate_queue::builds::{Budget, Cache};
use fastgate_schedule::schedule::Reason;
use fastgate_store::{Area, CacheShare, Home, logs};
use fastgate_workspace::config::{Config, Loaded, Run, RunKind, ShareBuilds};
use std::path::Path;
use std::time::Instant;

/// Less than this is no room for a build's files.
const LEAST: u64 = 256 << 20;

/// Whether the builds of `targets` in `checkout` go to a build lane when one can be had. Under
/// `auto` that is so in a linked worktree alone: the main checkout's own folder is warm, and a
/// person's editor and plain Cargo use it too.
pub(super) fn shares(config: &Config, targets: &[String], checkout: &Checkout) -> bool {
    super::super::targets_use_cargo(config, targets)
        && match config.rust.share_builds {
            ShareBuilds::Always => true,
            ShareBuilds::Never => false,
            ShareBuilds::Auto => checkout.linked(),
        }
}

/// Why a run that reuses its passes has no lane, which is no fault to tell of.
const REUSED: &str = "every build lane was busy, and the run looked set to reuse its passes";

/// Takes a build lane for the run of `work`, which has not joined `queue` yet and holds the lane to
/// its end, or says why the run has none. It waits only when every lane is busy and the run would
/// build in one, until `limit` at most. `waits` hears why, and its no ends the wait. Nobody asked
/// for a lane under `auto`, so that wait leaves the run half its time to start without one.
pub(super) fn take_lane(
    (home, queue): (&Home, &Queue),
    work: &Work<'_>,
    (threads, limit): (u32, Instant),
    waits: &mut dyn FnMut(Reason) -> bool,
) -> Result<Held, String> {
    let (root, config) = (&work.loaded.root, &work.loaded.config);
    let every: Vec<String> = config.runs.keys().cloned().collect();
    let limit = match config.rust.share_builds {
        ShareBuilds::Auto => {
            let now = Instant::now();
            now + limit.saturating_duration_since(now) / 2
        }
        _ => limit,
    };
    let runs = cargo_runs(config, &work.picked.targets);
    let checkout = lane::Checkout::of(root, &runs, &cargo_runs(config, &every), work.run_id)?;
    let shared = home.cache_dir(CacheShare::Lanes, work.project);
    let dir = shared.map_err(|why| why.cause)?.0;
    let lanes = Lanes::at(dir.clone());
    if let Some(held) = lanes.free(&checkout)? {
        return Ok(held);
    }
    if !lanes.numbers().is_empty() && work.all_reused(home, &dir) {
        return Err(REUSED.into());
    }
    let room = || {
        let now = queue.snapshot();
        now.is_ok_and(|now| {
            let charged = now.running.iter().filter(|run| run.machine_charge);
            let held: u32 = charged.map(|run| run.threads).sum();
            now.waiting.is_empty() && held.saturating_add(threads) <= now.budget.threads
        })
    };
    let mut go_on = |lane, run, held_ms, longest_ms| {
        waits(Reason::Lane {
            lane,
            run,
            held_ms,
            longest_ms,
        })
    };
    lanes.take(&checkout, limit, &room, &mut go_on)
}

/// Removes every project's lanes that no run took for as long as fastgate keeps a log, and what is
/// left of removals that did not end. A lane that cannot be removed now stays for a later run.
pub(super) fn expire_lanes(home: &Home) {
    let projects = std::fs::read_dir(home.path(Area::Cache));
    for project in projects.into_iter().flatten().flatten() {
        Lanes::at(project.path().join(CacheShare::Lanes.name())).expire(logs::MAX_AGE);
    }
}

/// What a run that asked to share its builds says when it did not. Under `auto` it did not ask, and
/// its report's reason for the build folder is enough.
pub(super) fn not_shared(config: &Config, why: &str) -> Option<Diagnostic> {
    let cause = format!(
        "this run took no build lane: {why}. Remove the cause, or turn off \
         `rust.test.share-builds`"
    );
    let asked = config.rust.share_builds == ShareBuilds::Always;
    (asked && why != REUSED).then(|| Diagnostic::warning(&BUILDS_NOT_SHARED, cause))
}

/// The runs of `targets` and their parts that build with Cargo.
fn cargo_runs<'a>(config: &'a Config, targets: &[String]) -> Vec<&'a Run> {
    let runs = targets.iter().filter_map(|name| config.runs.get(name));
    runs.flat_map(|run| match &run.kind {
        RunKind::Parts(parts) => cargo_runs(config, parts),
        _ => vec![run],
    })
    .filter(|run| fastgate_lang_rust::builds::native(run))
    .collect()
}

/// The folder of a run's builds, and the claim on it when it is in RAM.
pub(super) type Placed = (BuildFolder, Option<Cache>);

/// Settles where the builds of `targets` go, in a worker whose starter sent `plan`, or outside one.
pub(super) fn place(
    lease: &Lease,
    plan: Option<&WorkerPlan>,
    home: &Path,
    (loaded, checkout): (&Loaded, &Checkout),
    targets: &[String],
) -> Placed {
    let no_lane = match plan {
        _ if !shares(&loaded.config, targets, checkout) => None,
        Some(WorkerPlan::Run {
            lane: Some(lane), ..
        }) => match lane.clone().and_then(|lane| lane::still_there(&lane)) {
            Ok(lane) => return (BuildFolder::Lane(lane), None),
            Err(why) => Some(why),
        },
        _ if super::is_gate(lease) => Some("a gate waits for no build lane".into()),
        _ => Some("a run inside another run waits for no build lane".into()),
    };
    match claim(lease, plan.is_some(), home, &loaded.config, targets) {
        Ok(cache) => {
            let (path, growth) = (cache.directory().to_owned(), cache.growth());
            (BuildFolder::Ram { path, growth }, Some(cache))
        }
        Err(no_ram) => {
            let why = no_lane.map(|no_lane| format!("{no_lane}. No RAM folder: {no_ram}"));
            (BuildFolder::Disk(why.unwrap_or(no_ram)), None)
        }
    }
}

/// Claims the checkout's RAM folder for the builds of `targets`, or says why they go to disk.
/// `worker` says whether this process runs in a lease of the run's own.
fn claim(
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
    let budget = ram_budget(home)?;
    lease.ram_builds(budget, spare(lease.memory(), super::is_gate(lease))?)
}

/// The RAM the machine's owner gave to build folders, or why there is none.
fn ram_budget(home: &Path) -> Result<u64, String> {
    let global = fastgate_workspace::config::load_global(home).map_err(|faults| {
        faults.first().map_or_else(
            || "machine configuration is unreadable".into(),
            |fault| fault.cause.clone(),
        )
    })?;
    let machine = fastgate_queue::machine::probe().map_err(|d| d.cause)?;
    match crate::commands::queue::ram_budget(&global.global.ram, machine.memory_total)? {
        Budget::Configured(0) => Err("the configured machine RAM build budget is zero".into()),
        Budget::Unconfigured => Err("RAM builds require an explicit positive budget".into()),
        Budget::Configured(bytes) => Ok(bytes),
    }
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
