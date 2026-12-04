//! Read native passes before preparing any fresh checker or publication window.

use super::fault;
use crate::commands::native_check::{
    cache,
    fifo::FifoProof,
    outcome,
    pick::Pick,
    probe::{self, Observation},
    shadow,
    tree::lookup,
};
use crate::frame::spec::{Failure, Outcome};
use fastgate_config::Loaded;
use fastgate_git::Repo;
use fastgate_lint::{Control, Job, Mode, ReportBudget, Tool, UnitResult};
use fastgate_process::process::{
    capture::{CompilerCpu, Session},
    owned::WorkPhase,
};
use fastgate_queue::Lease;
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

const NATIVE_BYTES: usize = 8 * 1024 * 1024;
const NATIVE_FINDINGS: usize = 20_000;

#[derive(Default)]
pub(in crate::commands::native_check) struct SharedChecks {
    pub units: Vec<UnitResult>,
    pub notes: Vec<cache::Note>,
}

pub(in crate::commands::native_check) struct Checked {
    pub outcome: Outcome,
    pub fresh: Vec<UnitResult>,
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
    home: &fastgate_home::Home,
    project: &fastgate_home::ProjectId,
    reuse: cache::Reuse,
    access: cache::Access,
    gate_samples: Option<
        &std::collections::BTreeMap<String, crate::commands::worktree_cache::Draw>,
    >,
    shared: SharedChecks,
    confirm: impl FnOnce() -> Result<(), Failure>,
) -> Result<Checked, Failure> {
    let jobs: Vec<_> = pick
        .jobs(loaded)
        .into_iter()
        .filter(|job| !shared.units.iter().any(|unit| unit.name() == job.unit.name))
        .collect();
    if jobs.is_empty() && !shared.units.is_empty() {
        confirm()?;
        return Ok(checked(
            json,
            reference,
            loaded,
            pick,
            (&[], &shared.notes),
            shared.units,
            lease,
        ));
    }
    let serial = pick.short_capture_batch(&jobs);
    if serial {
        lease.verify_capture_scope()?;
    }
    let threads = lease.threads() as usize;
    let recipe_ctx = fastgate_lint::Ctx {
        root: &loaded.root,
        project_files: &pick.files,
        tracked_files: &pick.tracked,
        mode: Mode::Check,
        threads,
        limit: fastgate_config::DEFAULT_TIMEOUT,
        control: Control {
            project: Some(project),
            inherit_affinity: lease.is_child_allocation(),
            ..Control::default()
        },
    };
    let mut lookup = access.looks_up_tree().then(|| {
        lookup::Plan::read(
            loaded,
            pick,
            &jobs,
            recipe_ctx,
            home,
            project,
            (lease.is_speculative(), gate_samples),
            &shared.units,
        )
    });
    if let Some(plan) = lookup.as_mut().filter(|plan| plan.ready()) {
        confirm()?;
        if !lease.is_speculative() {
            for origin in plan.speculative_origins() {
                fastgate_status::insights::speculation::notify_hit(home, project, origin);
            }
            fastgate_status::insights::speculation::notify_cross_checkout(
                home,
                project,
                plan.cross_checkout_credits(),
            );
        }
        let (mut units, mut notes) = hit_units(loaded, &jobs, plan);
        merge_shared(pick, &mut units, &mut notes, shared);
        return Ok(checked(
            json,
            reference,
            loaded,
            pick,
            (&[], &notes),
            units,
            lease,
        ));
    }
    if access == cache::Access::TreeProbe && lookup.as_ref().is_none_or(|plan| !plan.has_sample()) {
        confirm()?;
        observed.defer_warm.set(true);
        return Ok(checked(
            json,
            reference,
            loaded,
            pick,
            (&[], &[]),
            Vec::new(),
            lease,
        ));
    }
    let register = |path: &std::path::Path| lease.register_scratch(path).map_err(|d| d.cause);
    let session = if serial {
        Session::in_lease_tree(register)
    } else {
        let slice = lease.enclosing_slice()?;
        Session::under(slice.as_deref(), register)
    }
    .map_err(|error| {
        fault(format!(
            "the {} supervisor could not start: {error:?}",
            pick.kind.name()
        ))
    })?;
    let check = lease.capture_check(serial);
    let work_check = |phase, deadline, allow: &mut dyn FnMut() -> fastgate_diag::Result<()>| {
        check(phase == WorkPhase::Preflight, deadline, allow)
    };
    let compiler = lease.compiler_cpu();
    let report_budget = ReportBudget::new(NATIVE_BYTES, NATIVE_FINDINGS);
    let ctx = fastgate_lint::Ctx {
        control: Control {
            session: Some(&session),
            before_child: Some(&work_check),
            compiler_cpu: compiler.as_ref().map(|cpu| cpu as &dyn CompilerCpu),
            report_budget: Some(&report_budget),
            publication_baseline: Some(observed.baseline()),
            receipts: Some(&observed.receipts),
            ..recipe_ctx.control
        },
        ..recipe_ctx
    };
    let scan_start = observed
        .receipts
        .start_scan(&loaded.root, threads, || {
            cargo_test_scratch(&loaded.root, repo, pick, &jobs)
        })
        .err();
    let mut cache = cache::Cache::new(
        loaded,
        observed,
        repo,
        (pick, &jobs),
        (home, project),
        reuse,
        lease.run().to_string(),
    );
    let shadow = shadow::Run::new(loaded, pick, home, project, lease, access.looks_up_tree());
    let mut scheduled = shadow::schedule(
        shadow.as_ref(),
        &jobs,
        ctx,
        &mut cache,
        shadow::Scope {
            loaded,
            pick,
            home,
            project,
            lease,
            tree: access.looks_up_tree() || access == cache::Access::Shadow,
        },
        lookup,
        |fifo| {
            confirm()?;
            recorded_publication(observed, fifo, scan_start.as_ref())
        },
    )?;
    observed.cache_records.replace(cache.batch.records);
    observed.fifo.set(scheduled.fifo);
    observed.fresh_work.set(scheduled.fresh_work);
    let fresh = scheduled
        .results
        .iter()
        .filter(|unit| scheduled.fresh.contains(unit.name()))
        .cloned()
        .collect();
    merge_shared(pick, &mut scheduled.results, &mut cache.batch.notes, shared);
    let mut checked = checked(
        json,
        reference,
        loaded,
        pick,
        (&scheduled.skipped, &cache.batch.notes),
        scheduled.results,
        lease,
    );
    checked.fresh = fresh;
    checked.outcome =
        checked
            .outcome
            .diagnostics(scheduled.warnings)
            .diagnostics(scan_start.iter().map(|why| {
                super::super::publication_warning(loaded, &super::super::scan_refusal(why))
            }))
            .diagnostics(compiler.iter().flat_map(|loan| loan.take_warnings()));
    Ok(checked)
}

fn cargo_test_scratch(
    root: &Path,
    repo: &Repo,
    pick: &Pick,
    jobs: &[Job<'_>],
) -> BTreeSet<PathBuf> {
    let mut candidates: BTreeSet<_> = jobs
        .iter()
        .filter(|job| matches!(job.unit.tool, Tool::Rustfmt | Tool::Clippy))
        .map(|job| job.unit.cwd(root).join("target/tmp"))
        .collect();
    if !candidates.is_empty() {
        let retained = fastgate_queue::builds::sweep::retained_cargo_scratch(&repo.top);
        candidates.extend(retained.unwrap_or_default());
    }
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

fn merge_shared(
    pick: &Pick,
    units: &mut Vec<UnitResult>,
    notes: &mut Vec<cache::Note>,
    shared: SharedChecks,
) {
    if shared.units.is_empty() {
        return;
    }
    units.extend(shared.units);
    notes.extend(shared.notes);
    let order = |name: &str| pick.units.iter().position(|unit| unit.name == name);
    units.sort_by_key(|unit| order(unit.name()));
    notes.sort_by_key(|note| order(&note.target));
}

fn checked(
    json: bool,
    reference: &str,
    loaded: &Loaded,
    pick: &Pick,
    (skipped, notes): (&[String], &[cache::Note]),
    units: Vec<UnitResult>,
    lease: &Lease,
) -> Checked {
    Checked {
        outcome: lease_report(
            outcome(json, reference, loaded, pick, &units, skipped, notes),
            lease,
        ),
        fresh: Vec::new(),
    }
}

fn recorded_publication(
    observed: &Observation,
    fifo: FifoProof,
    scan_start: Option<&std::io::Error>,
) -> Result<Option<String>, Failure> {
    use super::super::{input_changed, scan_refusal};

    if let Some(why) = scan_start {
        return Ok(Some(scan_refusal(why)));
    }
    match observed.receipts.publication_has_fifo() {
        Err(why) if input_changed(&why) => Err(probe::drift(scan_refusal(&why))),
        Err(why) => Ok(Some(scan_refusal(&why))),
        Ok(_) if fifo == FifoProof::Opened => Ok(Some("a native checker opened a FIFO".into())),
        Ok(true) if fifo == FifoProof::Unproven => Ok(Some(
            "a native input root contains a FIFO without an open proof".into(),
        )),
        Ok(_) => Ok(None),
    }
}

fn lease_report(report: Outcome, lease: &Lease) -> Outcome {
    report
        .field("lease", lease.run().to_string())
        .field("threads", lease.threads())
        .field("memory_bytes", lease.memory())
}

pub(in crate::commands::native_check) fn hit_report(
    json: bool,
    reference: &str,
    loaded: &Loaded,
    pick: &Pick,
    jobs: &[fastgate_lint::Job<'_>],
    plan: &mut lookup::Plan,
) -> Outcome {
    let (results, notes) = hit_units(loaded, jobs, plan);
    outcome(json, reference, loaded, pick, &results, &[], &notes)
}

fn hit_units(
    loaded: &Loaded,
    jobs: &[fastgate_lint::Job<'_>],
    plan: &mut lookup::Plan,
) -> (Vec<UnitResult>, Vec<cache::Note>) {
    let redactor = fastgate_run::session::run_redactor(&loaded.config, None);
    let mut results = Vec::with_capacity(jobs.len());
    let mut notes = Vec::with_capacity(jobs.len());
    for job in jobs {
        let choice = plan.take(job);
        let mut note = plan.note(job, &choice);
        note.why = redactor.apply(&note.why);
        notes.push(note);
        if let lookup::Choice::Hit(hit) = choice {
            results.push(hit.result);
        }
    }
    (results, notes)
}
