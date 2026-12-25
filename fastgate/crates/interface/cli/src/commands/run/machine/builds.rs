//! The one folder a run's Cargo builds share: in RAM, in a build lane, or the checkout's own.
//! Targets that share a build must all write to the same folder, so the run settles it once, for
//! every target. A lane the run's starter took for it comes first, then RAM.

use super::starter::BuildLane;
use super::{Lease, Work};
use crate::commands::cache::old_builds::cargo_runs;
use crate::commands::queue::project::Checkout;
use crate::frame::{WorkerPlan, worker::BuildFolder};
use fastgate_diag::Diagnostic;
use fastgate_diag::codes::run::{BUILDS_NOT_SHARED, CANNOT_START};
use fastgate_lang_rust::builds::lane::{self, Held, Lanes};
use fastgate_lang_rust::builds::{locked_folder, native};
use fastgate_lang_rust::jobs::CASE_BYTES;
use fastgate_queue::Queue;
use fastgate_queue::builds::{Budget, Cache};
use fastgate_run::contract::BUILT;
use fastgate_schedule::model::Builds;
use fastgate_schedule::request::Request;
use fastgate_schedule::schedule::Reason;
use fastgate_store::{Area, CacheShare, Home};
use fastgate_workspace::config::{Config, Loaded, RunKind, ShareBuilds};
use std::cell::OnceCell;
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

/// Takes a build lane for the run of `work`, which has not joined `queue` yet and holds the lane to
/// its end, or says why the run has none. It waits only when every lane is busy and the run would
/// build in one, until `limit` at most. `waits` hears why, and its no ends the wait. Nobody asked
/// for a lane under `auto`, so that wait leaves the run half its time to start without one. One more
/// lane needs a place beside the running builds for the run, which `asks` for its share of the
/// machine, and space for a whole build folder on the disk.
pub(super) fn take_lane(
    (home, queue): (&Home, &Queue),
    work: &Work<'_>,
    (asks, limit): (&Request, Instant),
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
    // Sizing a lane looks at each of its files, so only a run that could start does it, and once.
    let size = OnceCell::new();
    let room = || {
        queue.starts_now(asks.clone()).unwrap_or(false)
            && queue.disk_takes(&dir, *size.get_or_init(|| lanes.largest())) == Some(true)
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

/// Where the first Cargo build of a run without a `lane` goes, when the run can do nothing else before
/// that build: its queue then lets it wait for a build of the same folder without threads.
pub(super) fn first_build(home: &Home, work: &Work<'_>, lane: &BuildLane) -> Option<Builds> {
    let config = &work.loaded.config;
    let names = work.picked.targets.iter();
    let mut runs = names.flat_map(|name| config.execution_names(name));
    let only_builds = runs.all(|name| {
        let run = config.runs.get(name);
        run.is_some_and(|run| {
            let builds = native(run) || matches!(run.kind, RunKind::Parts(_));
            builds && !config.has_prerequisites(name)
        })
    });
    // A run that may build in RAM claims a folder there, or learns why it gets none.
    if !only_builds || matches!(lane, Some(Ok(_))) || ram_budget(home.root()).is_ok() {
        return None;
    }
    let builds = cargo_runs(config, &work.picked.targets);
    let folder = locked_folder(&work.loaded.root, &builds)?;
    let (logs, _) = home.project_dir(Area::Logs, work.project).ok()?;
    Some(Builds {
        folder,
        ended: logs.join(work.run_id).join(BUILT),
        patience_ms: 0,
    })
}

/// What a run that asked to share its builds says when it did not. Under `auto` it did not ask, and
/// its report's reason for the build folder is enough.
pub(super) fn not_shared(config: &Config, why: &str) -> Option<Diagnostic> {
    let cause = format!(
        "this run took no build lane: {why}. Remove the cause, or write `share-builds: false` in \
         `.fastgate/languages/rust.yaml`"
    );
    let asked = config.rust.share_builds == ShareBuilds::Always;
    asked.then(|| Diagnostic::warning(&BUILDS_NOT_SHARED, cause))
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
    match claim(lease, plan, home, &loaded.config, targets) {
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
    plan: Option<&WorkerPlan>,
    home: &Path,
    config: &Config,
    targets: &[String],
) -> Result<Cache, String> {
    if plan.is_none() || lease.is_child_allocation() || lease.is_explicit_share() {
        return Err("checkout builds preserve memory in the enclosing grant".into());
    }
    if !super::super::targets_use_cargo(config, targets) {
        return Err("this run has no guarded native Cargo target".into());
    }
    let budget = ram_budget(home)?;
    lease.ram_builds(
        budget,
        spare(lease.runner_memory(), super::is_gate(lease), 0)?,
    )
}

/// Disk placement before admission when this run takes neither a build lane nor RAM.
pub(super) fn disk_only(
    home: &Home,
    work: &Work<'_>,
) -> Option<fastgate_run::placement::Placement> {
    let checkout = Checkout::new(&work.loaded.root);
    if shares(&work.loaded.config, &work.picked.targets, &checkout)
        || ram_budget(home.root()).is_ok()
    {
        return None;
    }
    Some(fastgate_run::placement::Placement::Disk(String::new()))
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
        Budget::Configured(0) => Err("`ram.budget` in `~/.fastgate/fastgate.yaml` is zero".into()),
        Budget::Unconfigured => Err(
            "builds in memory need `ram.budget` in `~/.fastgate/fastgate.yaml`, above zero".into(),
        ),
        Budget::Configured(bytes) => Ok(bytes),
    }
}

/// What a grant can spare for build files. They are charged to it, so half stays with the
/// compilers and the tests, and a gate, which sizes its tests by its grant, keeps room for one.
fn spare(grant: u64, gate: bool, protected: u64) -> Result<u64, String> {
    let kept = if gate {
        protected.max(CASE_BYTES)
    } else {
        protected
    };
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
    fn a_cold_ram_build_cannot_spend_the_mixed_pool_allowance() {
        let gib = 1 << 30;
        assert!(spare(11 * gib, true, 11 * gib).is_err());
    }

    #[test]
    fn a_gate_keeps_room_for_a_test_beside_its_build_files() {
        let gib = 1 << 30;
        assert_eq!(spare(8 * gib, true, 0), Ok(4 * gib));
        assert_eq!(spare(2 * gib, true, 0), Ok(gib / 2));
        assert!(spare(CASE_BYTES, true, 0).is_err());
        assert_eq!(spare(CASE_BYTES, false, 0), Ok(CASE_BYTES / 2));
    }
}
