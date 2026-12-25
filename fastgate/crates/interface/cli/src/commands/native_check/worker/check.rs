//! Run every selected checker under its verified resource grant and report its evidence.

use super::ends;
use super::open::Open;
use super::retained::Retained;
use super::reuse::{Ground, Scoped, Settled};
use super::unnamed::Makers;
use super::{fault, recipes, schedule};
use crate::commands::native_check::{check_context, outcome, pick::Pick, probe::Observation};
use crate::frame::events::{
    seen::{Ended, Seen},
    worker::Tells,
};
use crate::frame::spec::{Failure, Outcome};
use crate::runview::proof;
use fastgate_cache::ordinary::Results;
use fastgate_diag::findings::{Status, UnitResult};
use fastgate_exec::process::{capture::Session, owned::WorkPhase, room::Waits};
use fastgate_lang_rust::clippy;
use fastgate_lint::inputs::receipt::{LeftOut, Reads};
use fastgate_lint::run::BuildReads;
use fastgate_lint::{Control, Job, Scope, run_jobs};
use fastgate_queue::Lease;
use fastgate_run::verdict::TargetStatus;
use fastgate_run::verdict_cache::Checked as Proved;
use fastgate_workspace::config::Loaded;
use fastgate_workspace::git::Repo;
use std::collections::{BTreeMap, BTreeSet};
use std::time::SystemTime;

/// A unit that the lint rung's pass answers: that pass, and the name it is shown under. The run
/// copies the pass only once it is charged.
pub(in crate::commands::native_check) struct SharedCheck<'a> {
    pub original: &'a UnitResult,
    pub name: String,
}

/// What a gate rung takes from an earlier rung of the same gate.
#[derive(Default)]
pub(in crate::commands::native_check) struct Borrowed<'a> {
    /// Each unit an exact twin on the earlier rung answered, so it does not run.
    pub aliases: Vec<SharedCheck<'a>>,
    /// Verified passes whose tools also answer for this rung. They prove coverage of the paths
    /// they checked and nothing else: every unit of this rung still runs. The rung reads them
    /// where the earlier rung keeps them, and copies none.
    pub credit: Vec<&'a UnitResult>,
    /// Lint checks that would have answered for this rung had they passed, and did not.
    pub unmet_lenders: Vec<String>,
    /// Whether the gate's other native rung follows. Its recipes run first then, because this rung
    /// may read what they make.
    pub ahead: bool,
}

pub(in crate::commands::native_check) struct Checked {
    pub outcome: Outcome,
    /// Whether a carried pass in [`Borrowed::credit`] proved a path of this rung.
    pub credited: bool,
    pub fresh: Vec<UnitResult>,
    /// The passes that stored results answered, confirmed again after the fresh work ended.
    pub answered: Vec<UnitResult>,
    /// The units whose pass the store holds now: the answered ones, and each fresh one it took.
    pub stored: BTreeSet<String>,
}

/// What a check came to.
pub(in crate::commands::native_check) enum Looked {
    Done(Box<Checked>),
    /// Something is left to run, and there is no grant to run it under. Holds the units that were
    /// drawn for a verification sample, which must run although a pass matches.
    Left(BTreeSet<String>),
}

/// Checks `pick` under the grant of `scope`. Without a grant it starts nothing: it reports the
/// check only when stored passes answer every unit.
#[allow(clippy::too_many_arguments)]
pub(in crate::commands::native_check) fn check(
    json: bool,
    reference: &str,
    loaded: &Loaded,
    repo: &Repo,
    pick: &Pick,
    observed: &Observation,
    scope: Scoped<'_>,
    borrowed: &Borrowed<'_>,
) -> Result<Looked, Failure> {
    let Scoped { home, project, .. } = scope;
    // Every result the run keeps is charged before it is kept, copies included.
    let mut retained = Retained::new();
    let shared: Vec<_> = borrowed
        .aliases
        .iter()
        .map(|unit| retained.copy(unit.original, &unit.name))
        .collect();
    let given =
        |units: &[UnitResult], job: &Job<'_>| units.iter().any(|unit| unit.name() == job.unit.name);
    let mut jobs = pick.jobs(loaded);
    jobs.retain(|job| !given(&shared, job));
    let made = recipes::make(loaded, &jobs, (scope, borrowed.ahead))?;
    observed.with_made((loaded, repo, pick), (!made.steps.is_empty(), made.files))?;
    let shared = joined([shared, made.blocked]);
    jobs.retain(|job| !given(&shared, job));
    // Another rung's passes may have answered every unit already. A look that cannot answer every
    // unit would only be made again under the grant.
    let looks = scope.lease.is_none() && !jobs.is_empty();
    let may = || pick.may_be_answered(loaded) && Results::holds_a_pass(home, project);
    if looks && !may() {
        return Ok(Looked::Left(BTreeSet::new()));
    }
    let ground = Ground::of(loaded, &jobs, observed, scope, repo);
    let holds = |ground: &Ground<'_>| ground.holds_all(&jobs);
    if looks && !ground.as_ref().is_some_and(holds) {
        return Ok(Looked::Left(BTreeSet::new()));
    }
    let mut answers = ground.as_ref().and_then(|ground| ground.look());
    let mut answered = answers
        .as_mut()
        .map(|answers| std::mem::take(&mut answers.units))
        .unwrap_or_default()
        .into_iter()
        .map(|unit| retained.keep(unit))
        .collect::<Vec<_>>();
    jobs.retain(|job| !given(&answered, job));
    let twins = twins(&jobs);
    let selected = jobs.clone();
    jobs.retain(|job| !twins.contains_key(job.unit.name.as_str()));
    let report = |mut units: Vec<UnitResult>, skipped: &[String], settled: Settled| {
        let place = |unit: &UnitResult| {
            let mut picked = pick.units.iter();
            picked.position(|picked| picked.name == unit.name())
        };
        units.sort_by_key(place);
        for unit in &mut units {
            let note = settled.notes.get(unit.name());
            unit.cache = note.and_then(|note| serde_json::to_value(note).ok());
            let end = proof::End {
                note,
                reused: unit.reused_from().is_some(),
                red: unit.status() == Status::Failed,
                ..proof::End::default()
            };
            unit.proof = Some(end.document());
        }
        let green = units.iter().filter(|unit| unit.status() == Status::Passed);
        ends::keep((loaded, pick), scope, green.map(|unit| (unit, true)));
        let judged = outcome(
            json,
            reference,
            loaded,
            pick,
            &units,
            skipped,
            (&borrowed.credit, &borrowed.unmet_lenders),
        );
        let mut report = lease_report(judged.outcome, scope.lease).diagnostics(settled.warnings);
        if !made.steps.is_empty() {
            let steps = made.steps.iter().map(crate::runview::output::step);
            report = report.field("steps", steps.collect::<Vec<_>>());
            report = report.diagnostics(crate::commands::recipes::unkept(&made.steps));
        }
        (report, judged.credited)
    };
    let settle = |answers, ran: Vec<(String, Proved)>| {
        let ground = ground.as_ref();
        ground.map_or_else(Settled::default, |ground| ground.settle(answers, ran))
    };
    if jobs.is_empty() {
        let settled = settle(answers, Vec::new());
        let carried = passes(&mut retained, &answered);
        let stored = names(&carried);
        let (outcome, credited) = report(joined([shared, answered]), &[], settled);
        return Ok(Looked::Done(Box::new(Checked {
            outcome,
            credited,
            fresh: Vec::new(),
            answered: carried,
            stored,
        })));
    }
    let Some(lease) = scope.lease else {
        let sampled = answers.map(|answers| answers.sampled);
        return Ok(Looked::Left(sampled.unwrap_or_default()));
    };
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
    let build_reads = BuildReads::default();
    let makers = Makers::of(loaded);
    let build_folders = clippy::of_tests(
        &loaded.root,
        jobs.iter().map(|job| job.unit),
        loaded.config.runs.values(),
    );
    let ctx = check_context(
        loaded,
        pick,
        observed,
        threads,
        Control {
            home: Some(home),
            project: Some(project),
            session: Some(&session),
            build_reads: Some(&build_reads),
            build_folders: Some(&build_folders),
            ..Control::default()
        },
    );
    // A unit that runs unwatched could keep a pass over an edit made while it ran.
    let start = |left_out| {
        observed
            .receipts
            .start_scan(&loaded.root, threads, left_out)
    };
    let started = LeftOut::new(&loaded.root, loaded.project.fastignore.clone())
        .map(|left_out| left_out.building_in(build_folders.values().map(|it| it.path.clone())))
        .map(|left_out| match reads(&selected, observed) {
            Some(reads) => left_out.standing(&pick.tracked, threads, reads),
            None => left_out,
        })
        .and_then(start);
    started.map_err(|why| super::super::scan_failed(&why, loaded))?;
    let began = SystemTime::now();
    let keeps = selected.iter().map(|job| job.unit);
    let keeps = keeps.filter(|unit| fastgate_lint::tools::keeps_pass(unit.tool));
    let mut unlooked: Vec<&str> = keeps.map(|unit| unit.name.as_str()).collect();
    if let Some(answers) = &mut answers {
        let looked: BTreeSet<_> = (selected.iter().map(|job| job.unit.name.as_str()))
            .filter(|name| answers.start(name))
            .collect();
        unlooked.retain(|name| !looked.contains(name));
    }
    let open = Open::start(scope, pick.kind.name(), unlooked.into_iter());
    // The first lane's compiler jobs have their memory. A second one gets what is left, and only
    // cores the first leaves free: its tools yield to the others.
    let front = fastgate_exec::producer::yielding();
    let spare = schedule::lanes::jobs_beside(lease);
    let beside = jobs.len() > 1 && spare > 0 && !front.is_empty() && session.can_overlap();
    let place = |job: &Job<'_>| {
        beside.then(|| clippy::builds_in(&loaded.root, job.unit, &build_folders))?
    };
    let places: Vec<_> = jobs.iter().map(place).collect();
    if let Some(tells) = scope.tells {
        tells.left(jobs.iter().map(|job| job.unit.name.as_str()));
    }
    let scheduled = schedule::run(
        &jobs,
        (home, project, pick.kind.name()),
        &mut retained,
        &places,
        |job, lane| {
            let mut job_ctx = ctx;
            let mut threads = threads;
            if lane != schedule::lanes::FIRST {
                job_ctx.control.front = &front;
                threads = spare;
            }
            let check = loaded.config.checks.get(&job.unit.name);
            let alone = check.is_some_and(|check| !check.parallel);
            let threads = if alone { 1 } else { threads };
            job_ctx.threads = threads;
            let waits = Waits::default();
            let starts = lease.capture_check(serial, |told| waits.hear(told));
            let check =
                |phase, until, allow: &mut dyn FnMut() -> fastgate_diag::Result<()>| match phase {
                    WorkPhase::Preflight => starts(phase, waits.left(until), allow),
                    WorkPhase::Handoff | WorkPhase::Case => starts(phase, until, allow),
                };
            job_ctx.control.before_child = Some(&check);
            let run = || {
                let ended = run_jobs(std::slice::from_ref(job), job_ctx, threads).remove(0)?;
                Some(makers.judged(ended, build_reads.of(&job.unit.name).as_ref()))
            };
            let mut ended = told(scope.tells, &job.unit.name, run);
            if let Some(unit) = &mut ended {
                unit.start_wait = waits.whole();
                let waited = unit.start_wait.as_ref().map_or(0, |room| room.waited_ms);
                unit.millis = unit.millis.saturating_sub(waited);
                open.ended(unit, &twins);
            }
            ended
        },
    );
    // A run that some passes answered says nothing of what the whole selection takes.
    let whole = scheduled.fresh_work && answered.is_empty();
    observed.fresh_work.set(whole);
    let (mut fresh, mut skipped) = (scheduled.results, scheduled.skipped);
    for (twin, source) in &twins {
        if let Some(unit) = fresh.iter().find(|unit| unit.name() == *source) {
            // The twin's own state never ran, and a failure on these inputs contradicts it too.
            let own = selected.iter().find(|job| job.unit.name == **twin);
            if let Some(job) = own.filter(|_| retained.status(unit) == Status::Failed) {
                fastgate_lint::tools::state::forget(job.unit, &ctx);
            }
            fresh.push(retained.copy(unit, twin));
        } else if skipped.iter().any(|name| name == source) {
            skipped.push((*twin).to_owned());
        }
    }
    // This comes before the files are known to have held still, because a failure counts all the same.
    let failed = fresh
        .iter()
        .filter(|unit| retained.status(unit) != Status::Passed);
    ends::keep((loaded, pick), scope, failed.map(|unit| (unit, false)));
    let red = |unit: &&UnitResult| retained.checked(unit).status != TargetStatus::Passed;
    let red: BTreeSet<_> = fresh.iter().filter(red).map(UnitResult::name).collect();
    let unknown = match &mut answers {
        Some(answers) => answers.ended(&red),
        None => red.clone(),
    };
    // One of the changed files alone looked up no pass, and contradicts that of the whole unit.
    let failed = (&unknown, began);
    let (kept_on, ended) = Ground::failed(loaded, &selected, observed, scope, repo, failed);
    if ended {
        open.close();
    }
    // A pass is kept only once the files every tool read are known to have held still until the
    // tools ended. A failure here gives the command FG9013 and keeps nothing.
    let verify = |receipt: &mut _| super::super::verify_receipt(receipt, loaded);
    let held = observed.receipts.check(verify);
    held.map_err(|why| super::super::scan_failed(&why, loaded))??;
    let proved = fresh.iter().map(|unit| {
        let mut proved = retained.checked(unit);
        if let Some(over) = &mut proved.coverage {
            // One build answered for a twin too.
            let ran = twins.get(unit.name()).copied().unwrap_or(unit.name());
            over.built = build_reads.of(ran);
        }
        (unit.name().to_owned(), proved)
    });
    let mut settled = settle(answers, proved.collect());
    settled.warnings.extend(kept_on);
    let mut stored = std::mem::take(&mut settled.stored);
    if let Some(ground) = ground.as_ref().filter(|_| !answered.is_empty()) {
        ground.look_again(&mut answered);
    }
    let lacking = fresh.iter().filter_map(|unit| makers.lacking(unit));
    let lacking: Vec<_> = lacking.collect();
    // Only a pass can answer for another rung, so only passes are copied for it.
    let kept = passes(&mut retained, &fresh);
    let carried = passes(&mut retained, &answered);
    stored.extend(names(&carried));
    let units = joined([fresh, shared, answered]);
    let (outcome, credited) = report(units, &skipped, settled);
    let unkept = ground.iter().flat_map(|ground| ground.warnings());
    let warnings = scheduled.warnings.into_iter().chain(unkept).chain(lacking);
    let mut outcome = outcome.diagnostics(warnings);
    if !twins.is_empty() {
        outcome = outcome.field("shared_units", twins);
    }
    Ok(Looked::Done(Box::new(Checked {
        outcome,
        credited,
        fresh: kept,
        answered: carried,
        stored,
    })))
}

/// Runs the unit `name`, and tells its start and its end where a gate shows them.
fn told(
    tells: Option<Tells<'_>>,
    name: &str,
    run: impl FnOnce() -> Option<UnitResult>,
) -> Option<UnitResult> {
    let Some(tells) = tells else { return run() };
    let target = name.to_owned();
    tells.send(Seen::Start { target, part: None });
    let ended = run();
    let status = match ended.as_ref().map(UnitResult::status) {
        Some(Status::Passed) => Ended::Passed,
        Some(Status::Failed) => Ended::Failed,
        Some(Status::NotRun) | None => Ended::NotRun,
    };
    let target = name.to_owned();
    tells.send(Seen::End { target, status });
    ended
}

/// What the units of `jobs` read. `None` when nobody looked at the inputs of one.
fn reads(jobs: &[Job<'_>], observed: &Observation) -> Option<Reads> {
    let baseline = observed.baseline();
    let units = jobs.iter().map(|job| {
        let name = &job.unit.name;
        let files = baseline.units.get(name)?;
        Some((job.unit, files, baseline.configs.get(name)?))
    });
    units.collect::<Option<Vec<_>>>().map(Reads::of)
}

fn names(units: &[UnitResult]) -> BTreeSet<String> {
    units.iter().map(|unit| unit.name().to_owned()).collect()
}

/// A charged copy of each pass in `units`, which another rung of the gate may take.
fn passes(retained: &mut Retained, units: &[UnitResult]) -> Vec<UnitResult> {
    let passed = units.iter().filter(|unit| unit.status() == Status::Passed);
    passed
        .map(|unit| retained.copy(unit, unit.name()))
        .collect()
}

/// The results of `parts` in one list, moved, not copied.
fn joined<const N: usize>(parts: [Vec<UnitResult>; N]) -> Vec<UnitResult> {
    parts.into_iter().flatten().collect()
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

/// Adds the grant to `report`: null for a check that stored passes answered before it asked for one.
fn lease_report(report: Outcome, lease: Option<&Lease>) -> Outcome {
    report
        .field("lease", lease.map(|lease| lease.run().to_string()))
        .field("threads", lease.map(Lease::threads))
        .field("memory_bytes", lease.map(Lease::memory))
}
