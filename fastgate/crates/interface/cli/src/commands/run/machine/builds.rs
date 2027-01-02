//! A run settles its Cargo build folder once. Either the lane or the checkout's
//! own disk folder can seed a private incremental session in spare memory.

use super::starter::BuildLane;
use super::{Lease, Work};
use crate::commands::cache::old_builds::cargo_runs;
use crate::commands::queue::project::Checkout;
use crate::frame::spec::Outcome;
use crate::frame::{WorkerPlan, worker::BuildFolder};
use crate::runview::facts::{RAM_SKIPPED, RAM_WRITE_BYTES};
use fastgate_base::ram_builds::{self, CRATES_ON_DISK, NO_RAM};
use fastgate_diag::Diagnostic;
use fastgate_diag::codes::run::{BUILDS_NOT_SHARED, CANNOT_START};
use fastgate_lang_rust::builds::lane::{self, Held, Lanes};
use fastgate_lang_rust::builds::{locked_folder, native, turn};
use fastgate_queue::Queue;
use fastgate_queue::builds::{Budget, Cache, PlacementSummary};
use fastgate_run::contract::BUILT;
use fastgate_run::placement::Lane;
use fastgate_schedule::model::Builds;
use fastgate_schedule::request::Request;
use fastgate_schedule::run_table::Allowance;
use fastgate_schedule::schedule::Reason;
use fastgate_store::{Area, CacheShare, Home};
use fastgate_workspace::config::{Config, Loaded, RunKind, ShareBuilds};
use std::cell::OnceCell;
use std::path::Path;
use std::time::Instant;

mod funding;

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
    // Even when incremental sessions live in RAM, Cargo locks this disk folder.
    if !only_builds || matches!(lane, Some(Ok(_))) {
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
    capacity: (Capacity, fastgate_schedule::Limits),
) -> Placed {
    let lane = match plan {
        _ if !shares(&loaded.config, targets, checkout) => None,
        Some(WorkerPlan::Run {
            lane: Some(lane), ..
        }) => Some(
            lane.as_ref()
                .map_err(Clone::clone)
                .and_then(lane::still_there),
        ),
        _ if super::is_gate(lease) => {
            Some(Err("a run of several kinds waits for no build lane".into()))
        }
        _ => Some(Err(
            "a run inside another run waits for no build lane".into()
        )),
    };
    let held = lane.as_ref().and_then(|result| result.as_ref().ok());
    let offer = offer(lease, plan, home, loaded, targets);
    let reader = offer.as_ref().is_ok_and(|(b, _)| b.bytes() > 0);
    let claim = offer.and_then(|(budget, after)| {
        claim(
            lease,
            budget,
            (home, after),
            loaded,
            targets,
            capacity,
            held,
        )
    });
    if claim.is_err() {
        let _ = lease.end_build();
    }
    placed(lease, lane, claim, reader)
}

fn placed(
    lease: &Lease,
    lane: Option<Result<Lane, String>>,
    claim: Result<Cache, String>,
    reader: bool,
) -> Placed {
    match (lane, claim) {
        (Some(Ok(mut lane)), claim) => {
            if let Err(reason) = &claim {
                if let Err(why) = lane::on_disk(&lane) {
                    return (
                        BuildFolder::Disk(format!("could not restore the lane: {why}")),
                        None,
                    );
                }
                if reader {
                    lane.name.push_str(&format!("{NO_RAM}{reason}"));
                }
                lane.no_ram = Some(reason.clone());
            }
            let cache = claim.ok();
            lane.ram = cache.as_ref().map(|c| c.directory().to_owned());
            (BuildFolder::Lane(lane), cache)
        }
        (_, Ok(cache)) => (BuildFolder::Ram(cache.directory().to_owned()), Some(cache)),
        (Some(Err(why)), Err(no_ram)) => {
            (BuildFolder::Disk(format!("{why}{NO_RAM}{no_ram}")), None)
        }
        (None, Err(why)) => {
            if reader && let Some(path) = lease.finished_notes() {
                return (BuildFolder::Read(path, why), None);
            }
            (BuildFolder::Disk(why), None)
        }
    }
}

fn offer(
    lease: &Lease,
    plan: Option<&WorkerPlan>,
    home: &Path,
    loaded: &Loaded,
    targets: &[String],
) -> Result<(Budget, Option<std::time::Duration>), String> {
    if plan.is_none() || lease.is_child_allocation() || lease.is_explicit_share() {
        return Err("a run inside another run leaves the memory to that run".into());
    }
    if !super::super::targets_use_cargo(&loaded.config, targets) {
        return Err("this run has no guarded native Cargo target".into());
    }
    ram_budget(home, loaded)
}

fn claim(
    lease: &Lease,
    budget: Budget,
    (home, after): (&Path, Option<std::time::Duration>),
    loaded: &Loaded,
    targets: &[String],
    (capacity, limits): (Capacity, fastgate_schedule::Limits),
    lane: Option<&Lane>,
) -> Result<Cache, String> {
    let budget = configured(budget)?;
    let seeds = fastgate_lang_rust::builds::incremental::available(
        &loaded.root,
        &cargo_runs(&loaded.config, targets),
        lane,
    )?;
    let spare = funding::available(lease, capacity, limits, budget)?;
    let cache = lease
        .ram_cache(budget, spare)
        .map(|cache| cache.with_expiry(home, after))?;
    seeds.start(cache, loaded.config.rust.ram_test_programs)
}

/// Disk placement before admission when this run takes neither a build lane nor RAM.
pub(super) fn disk_only(
    home: &Home,
    work: &Work<'_>,
) -> Option<fastgate_run::placement::Placement> {
    let checkout = Checkout::new(&work.loaded.root);
    if shares(&work.loaded.config, &work.picked.targets, &checkout) {
        return None;
    }
    if let Ok((budget, _)) = ram_budget(home.root(), work.loaded)
        && budget.bytes() > 0
    {
        return None;
    }
    Some(fastgate_run::placement::Placement::Disk(String::new()))
}

/// The RAM the machine's owner gave to build folders, or why there is none.
fn ram_budget(
    home: &Path,
    loaded: &Loaded,
) -> Result<(Budget, Option<std::time::Duration>), String> {
    let ram = loaded.ram_settings(home).map_err(|faults| {
        faults.first().map_or_else(
            || "machine configuration is unreadable".into(),
            |fault| fault.cause.clone(),
        )
    })?;
    let budget = crate::commands::queue::ram_budget(&ram, || {
        fastgate_queue::machine::probe().map(|m| m.memory_total)
    })?;
    Ok((budget, ram.empty_after().map_err(|d| d.cause)?))
}

pub(in crate::commands) fn recipe_budget(
    home: &Path,
    loaded: &Loaded,
) -> Result<(u64, Option<std::time::Duration>), String> {
    let (budget, after) = ram_budget(home, loaded)?;
    Ok((configured(budget)?, after))
}

fn configured(budget: Budget) -> Result<u64, String> {
    match budget {
        Budget::Configured(0) => Err(ram_builds::ZERO_BUDGET.into()),
        Budget::Unconfigured => Err(ram_builds::NO_BUDGET.into()),
        Budget::Configured(bytes) => Ok(bytes),
    }
}

/// The job count the same Cargo invocation would receive on disk.
pub(super) struct Capacity {
    memory: u64,
    jobs: u32,
}

impl Capacity {
    pub(super) fn alone(disk: Allowance, width: u32) -> Self {
        Self::from_disk(disk, width, true)
    }

    pub(super) fn beside(disk: Allowance, width: u32) -> Self {
        Self::from_disk(disk, width, false)
    }

    fn from_disk(disk: Allowance, width: u32, alone: bool) -> Self {
        Self {
            memory: disk.memory,
            jobs: turn::first_jobs(disk, width, alone),
        }
    }
}

/// Measures the folder after the last build and test in it, and warns when that failed.
pub(in crate::commands::run) fn settle(
    lease: &Lease,
    cache: &Cache,
    passed: Option<bool>,
) -> Option<Diagnostic> {
    let measured = passed.and_then(|passed| cache.complete(passed).err());
    let returned = lease.end_build().err();
    let error = measured
        .map(|e| e.to_string())
        .or_else(|| returned.map(|d| d.cause))?;
    Some(
        Diagnostic::warning(
            &CANNOT_START,
            format!("the RAM cache usage could not be recorded: {error}"),
        )
        .about("the RAM cache"),
    )
}

/// Save writes belong to the coordinator. The compiler charge already counts
/// each tool's writes and must not also count the coordinator's copies.
pub(in crate::commands::run) fn account(
    outcome: Outcome,
    cache: Option<&Cache>,
    folder: Option<&BuildFolder>,
) -> Outcome {
    let mut outcome = outcome;
    let recipes = if let Some(output) = outcome.supervised_output()
        && let Some(doc) = &mut output.run_document
    {
        recipe_usage(doc.get_mut("steps"))
    } else {
        recipe_usage(outcome.field_mut("steps"))
    };
    if cache.is_none() && recipes.is_empty() {
        return outcome;
    }
    let bytes = cache.map_or(0, Cache::saved_bytes);
    let summary = cache.map(Cache::placement_summary).unwrap_or_default();
    account_all(outcome, bytes, summary, folder, recipes)
}

fn recipe_usage(steps: Option<&mut serde_json::Value>) -> Vec<serde_json::Value> {
    steps
        .and_then(serde_json::Value::as_array_mut)
        .into_iter()
        .flatten()
        .filter_map(|step| step.as_object_mut()?.remove("ram_cache"))
        .collect()
}

#[cfg(test)]
fn apply_account(
    outcome: Outcome,
    bytes: u64,
    summary: PlacementSummary,
    folder: Option<&BuildFolder>,
) -> Outcome {
    account_all(outcome, bytes, summary, folder, Vec::new())
}

fn account_all(
    mut outcome: Outcome,
    save_bytes: u64,
    summary: PlacementSummary,
    folder: Option<&BuildFolder>,
    recipes: Vec<serde_json::Value>,
) -> Outcome {
    let value = serde_json::json!({
        "rust": {
            "save_bytes": save_bytes,
            "notes": summary.notes,
            "output_admitted_bytes": summary.admitted,
            "output_spilled_bytes": summary.spilled,
            "units": summary.units,
            "units_in_ram": summary.units_in_ram,
        },
        "recipes": recipes,
    });
    if let Some(output) = outcome.supervised_output()
        && let Some(doc) = &mut output.run_document
    {
        doc["ram_cache"] = value;
        account_targets(doc.get_mut("targets"), &summary, folder);
    } else {
        account_targets(outcome.field_mut("targets"), &summary, folder);
        outcome = outcome.field("ram_cache", value);
    }
    outcome
}

/// Gives each target whose build had a folder in RAM what it wrote there, and the placement that
/// the folder's use proves.
fn account_targets(
    targets: Option<&mut serde_json::Value>,
    summary: &PlacementSummary,
    folder: Option<&BuildFolder>,
) {
    let Some(targets) = targets.and_then(serde_json::Value::as_array_mut) else {
        return;
    };
    let update = placement_update(summary, folder);
    for target in targets {
        let placed = target["build_placement"].as_str();
        if !matches!(placed, Some("ram" | "mixed")) {
            continue;
        }
        let in_ram = placed == Some("ram");
        let name = target["name"].as_str().unwrap_or_default();
        let wrote = summary.written.as_ref();
        let wrote = wrote.map(|all| all.get(name).copied().unwrap_or(0));
        target[RAM_WRITE_BYTES] = serde_json::json!(wrote);
        if in_ram && let Some((placement, reason)) = &update {
            apply_placement(target, placement, reason, &summary.disk_reasons);
        }
    }
}

fn apply_placement(
    target: &mut serde_json::Value,
    placement: &str,
    reason: &str,
    reasons: &[(String, usize)],
) {
    target["build_placement"] = serde_json::json!(placement);
    target["build_placement_reason"] = serde_json::json!(reason);
    if placement != "ram"
        && let Some((most, _)) = reasons.first()
    {
        target[RAM_SKIPPED] = serde_json::json!(most);
    }
}

fn format_reasons(reasons: &[(String, usize)]) -> String {
    let top = &reasons[..reasons.len().min(3)];
    match top {
        [] => "unknown reason".to_owned(),
        [(only, _)] => only.clone(),
        many => many
            .iter()
            .map(|(why, count)| format!("{why} ({count})"))
            .collect::<Vec<_>>()
            .join(", "),
    }
}

fn placement_update(
    summary: &PlacementSummary,
    folder: Option<&BuildFolder>,
) -> Option<(&'static str, String)> {
    if summary.units == 0 || summary.units_in_ram == summary.units {
        return None;
    }
    let lane = match folder {
        Some(BuildFolder::Lane(lane)) => Some(lane.name.as_str()),
        _ => None,
    };
    let reasons = format_reasons(&summary.disk_reasons);
    let (placement, detail) = if summary.units_in_ram > 0 {
        (
            "ram",
            format!(
                "{} of {} crate builds. The others: {reasons}",
                summary.units_in_ram, summary.units
            ),
        )
    } else {
        let placement = if summary.admitted > 0 {
            "ram"
        } else if lane.is_some() {
            "lane"
        } else {
            "disk"
        };
        (
            placement,
            format!("0 of {}{CRATES_ON_DISK}{reasons}", summary.units),
        )
    };
    let reason = match lane {
        Some(name) => format!("{name}. {detail}"),
        None => detail,
    };
    Some((placement, reason))
}

#[cfg(test)]
mod tests;
