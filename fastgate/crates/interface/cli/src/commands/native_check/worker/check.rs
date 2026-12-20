//! Run every selected checker under its verified resource grant and report its evidence.

use super::reuse::{Ground, Settled};
use super::{fault, schedule};
use crate::commands::native_check::{
    check_context, outcome, pick::Pick, probe::Observation, report_budget,
};
use crate::frame::spec::{Failure, Outcome};
use fastgate_diag::findings::UnitResult;
use fastgate_exec::process::capture::Session;
use fastgate_lint::inputs::receipt::LeftOut;
use fastgate_lint::{Control, Job, Scope, run_jobs};
use fastgate_queue::Lease;
use fastgate_workspace::check::Tool;
use fastgate_workspace::config::{Loaded, Reuse};
use fastgate_workspace::git::Repo;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

pub(in crate::commands::native_check) struct SharedCheck {
    pub result: UnitResult,
    pub source: String,
}

/// What a gate rung takes from an earlier rung of the same gate.
#[derive(Default)]
pub(in crate::commands::native_check) struct Borrowed {
    /// Each unit an exact twin on the earlier rung answered, so it does not run.
    pub aliases: Vec<SharedCheck>,
    /// Verified passes whose tools also answer for this rung. They prove coverage of the paths
    /// they checked and nothing else: every unit of this rung still runs.
    pub credit: Vec<UnitResult>,
}

pub(in crate::commands::native_check) struct Checked {
    pub outcome: Outcome,
    /// Whether a carried pass in [`Borrowed::credit`] proved a path of this rung.
    pub credited: bool,
    pub fresh: Vec<UnitResult>,
    /// The passes that stored results answered, confirmed again after the fresh work ended.
    pub answered: Vec<UnitResult>,
}

#[allow(clippy::too_many_arguments)]
pub(in crate::commands::native_check) fn check(
    json: bool,
    reference: &str,
    loaded: &Loaded,
    repo: &Repo,
    pick: &Pick,
    observed: &Observation,
    lease: &Lease,
    home: &fastgate_store::Home,
    project: &fastgate_store::ProjectId,
    borrowed: &Borrowed,
) -> Result<Checked, Failure> {
    let shared: Vec<_> = borrowed
        .aliases
        .iter()
        .map(|unit| unit.result.clone())
        .collect();
    let given =
        |units: &[UnitResult], job: &Job<'_>| units.iter().any(|unit| unit.name() == job.unit.name);
    let mut jobs = pick.jobs(loaded);
    jobs.retain(|job| !given(&shared, job));
    let scope = (lease, home, project);
    let ground = Ground::of(loaded, &jobs, observed, scope, repo);
    let mut answers = ground.as_ref().and_then(Ground::look);
    let mut answered = answers
        .as_mut()
        .map(|answers| std::mem::take(&mut answers.units))
        .unwrap_or_default();
    jobs.retain(|job| !given(&answered, job));
    let twins = twins(&jobs);
    let selected = jobs.clone();
    jobs.retain(|job| !twins.contains_key(job.unit.name.as_str()));
    let report = |mut units: Vec<UnitResult>, skipped: &[String], (notes, warnings): Settled| {
        let place = |unit: &UnitResult| {
            let mut picked = pick.units.iter();
            picked.position(|picked| picked.name == unit.name())
        };
        units.sort_by_key(place);
        for unit in &mut units {
            let note = notes.get(unit.name());
            unit.cache = note.and_then(|note| serde_json::to_value(note).ok());
        }
        let judged = outcome(
            json,
            reference,
            loaded,
            pick,
            &units,
            skipped,
            &borrowed.credit,
        );
        let report = lease_report(judged.outcome, lease).diagnostics(warnings);
        (report, judged.credited)
    };
    let settle = |answers, ran: &[UnitResult]| {
        let ground = ground.as_ref();
        ground.map_or_else(Settled::default, |ground| ground.settle(answers, ran))
    };
    if jobs.is_empty() {
        let settled = settle(answers, &[]);
        let (outcome, credited) = report([shared, answered.clone()].concat(), &[], settled);
        return Ok(Checked {
            outcome,
            credited,
            fresh: Vec::new(),
            answered,
        });
    }
    let serial = pick.short_capture_batch(&jobs);
    if serial {
        lease.verify_capture_scope()?;
    }
    let threads = lease.threads() as usize;
    let register = |path: &std::path::Path| lease.register_scratch(path).map_err(|d| d.cause);
    let parent = if serial {
        None
    } else {
        lease
            .enclosing_slice()?
            .and_then(|root| crate::commands::run::lease_unit(lease, &root, root.clone()))
    };
    let session = Session::under(parent.as_ref(), register).map_err(|error| {
        fault(format!(
            "the {} supervisor could not start: {error:?}",
            pick.kind.name()
        ))
    })?;
    let work_check = lease.capture_check(serial);
    let report_budget = report_budget();
    let ctx = check_context(
        loaded,
        pick,
        observed,
        threads,
        &report_budget,
        Control {
            home: Some(home),
            project: Some(project),
            inherit_affinity: lease.is_child_allocation(),
            session: Some(&session),
            before_child: Some(&work_check),
            ..Control::default()
        },
    );
    // A unit that runs unwatched could keep a pass over an edit made while it ran.
    let start = |left_out| {
        observed
            .receipts
            .start_scan(&loaded.root, threads, left_out, || {
                cargo_test_scratch(&loaded.root, repo, pick, &jobs)
            })
    };
    let started = LeftOut::new(&loaded.root, loaded.project.fastignore.clone()).and_then(start);
    started.map_err(|why| super::super::scan_failed(&why, loaded))?;
    let scheduled = schedule::run(&jobs, (home, project), |job| {
        let capped = loaded
            .config
            .checks
            .get(&job.unit.name)
            .and_then(|check| check.threads)
            .map_or(threads, |limit| threads.min(limit.get() as usize).max(1));
        let mut job_ctx = ctx;
        job_ctx.threads = capped;
        run_jobs(std::slice::from_ref(job), job_ctx, capped).remove(0)
    });
    // A run that some passes answered says nothing of what the whole selection takes.
    let whole = scheduled.fresh_work && answered.is_empty();
    observed.fresh_work.set(whole);
    let (mut fresh, mut skipped) = (scheduled.results, scheduled.skipped);
    for (twin, source) in &twins {
        if let Some(unit) = fresh.iter().find(|unit| unit.name() == *source) {
            // The twin's own state never ran, and a failure on these inputs contradicts it too.
            let own = selected.iter().find(|job| job.unit.name == **twin);
            if let Some(job) =
                own.filter(|_| unit.status() == fastgate_diag::findings::result::Status::Failed)
            {
                fastgate_lint::tools::state::forget(job.unit, &ctx);
            }
            fresh.push(unit.clone().reported_as(twin));
        } else if skipped.iter().any(|name| name == source) {
            skipped.push((*twin).to_owned());
        }
    }
    // A unit that keeps state has a pass checked with it and one checked without, such as a
    // gate's. A fresh failure contradicts both on these inputs, whichever way it ran: a run may
    // check without state because another run holds it.
    let stateful = |job: &Job<'_>| job.unit.tool.keeps_state();
    if loaded.config.reuse == Reuse::Nothing || jobs.iter().any(stateful) {
        Ground::failed(loaded, &selected, observed, scope, repo, &fresh);
    }
    // A pass is kept only once the files every tool read are known to have held still until the
    // tools ended. A failure here gives the command FG9013 and keeps nothing.
    let verify = |receipt: &mut _| super::super::verify_receipt(receipt, loaded);
    let held = observed.receipts.check(verify);
    held.map_err(|why| super::super::scan_failed(&why, loaded))??;
    let settled = settle(answers, &fresh);
    if let Some(ground) = ground.as_ref().filter(|_| !answered.is_empty()) {
        ground.look_again(&mut answered);
    }
    let units = [fresh.clone(), shared, answered.clone()].concat();
    let (outcome, credited) = report(units, &skipped, settled);
    let mut outcome = outcome.diagnostics(scheduled.warnings);
    if !twins.is_empty() {
        outcome = outcome.field("shared_units", twins);
    }
    Ok(Checked {
        outcome,
        credited,
        fresh,
        answered,
    })
}

/// Each unit that asks for the same check as an earlier one, over the same files and with the same
/// time limit, and that earlier unit. One run of the tool then answers for both.
fn twins<'a>(jobs: &[Job<'a>]) -> BTreeMap<&'a str, &'a str> {
    let same = |one: &Job<'_>, other: &Job<'_>| {
        let scope = match (one.scope, other.scope) {
            (Scope::Full, Scope::Full) => true,
            (Scope::Changed(one), Scope::Changed(other)) => one == other,
            _ => false,
        };
        scope && one.limit == other.limit && one.unit.same_invocation(other.unit)
    };
    let first = |at: usize| jobs[..at].iter().find(|job| same(job, &jobs[at]));
    (0..jobs.len())
        .filter_map(|at| Some((jobs[at].unit.name.as_str(), first(at)?.unit.name.as_str())))
        .collect()
}

fn cargo_test_scratch(
    root: &Path,
    repo: &Repo,
    pick: &Pick,
    jobs: &[Job<'_>],
) -> BTreeSet<PathBuf> {
    let candidates: BTreeSet<_> = jobs
        .iter()
        .filter(|job| matches!(job.unit.tool, Tool::Rustfmt | Tool::Clippy))
        .map(|job| job.unit.cwd(root).join("target/tmp"))
        .collect();
    candidates
        .into_iter()
        .filter(|path| {
            let Some(relative) = path.strip_prefix(root).ok().and_then(Path::to_str) else {
                return false;
            };
            !pick
                .tracked
                .iter()
                .any(|tracked| Path::new(tracked).starts_with(relative))
                && repo.ignores(relative).ok() == Some(true)
        })
        .collect()
}

fn lease_report(report: Outcome, lease: &Lease) -> Outcome {
    report
        .field("lease", lease.run().to_string())
        .field("threads", lease.threads())
        .field("memory_bytes", lease.memory())
}
