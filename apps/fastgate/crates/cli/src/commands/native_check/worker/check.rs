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
use fastgate_lint::{Control, Mode, ReportBudget};
use fastgate_process::process::{
    capture::{CompilerCpu, Session},
    owned::WorkPhase,
};
use fastgate_queue::Lease;

const NATIVE_BYTES: usize = 8 * 1024 * 1024;
const NATIVE_FINDINGS: usize = 20_000;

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
    confirm: impl FnOnce() -> Result<(), Failure>,
) -> Result<Outcome, Failure> {
    let jobs = pick.jobs(loaded);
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
            (
                lease.is_speculative(),
                access == cache::Access::Landing,
                gate_samples,
            ),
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
        return Ok(lease_report(
            hit_report(json, reference, loaded, pick, &jobs, plan),
            lease,
        ));
    }
    if access == cache::Access::TreeProbe && lookup.as_ref().is_none_or(|plan| !plan.has_sample()) {
        confirm()?;
        observed.defer_warm.set(true);
        return Ok(lease_report(
            outcome(json, reference, loaded, pick, &[], &[], &[]),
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
    let scan_start = observed.receipts.start_scan(&loaded.root, threads).err();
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
    let scheduled = shadow::schedule(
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
            landing: access == cache::Access::Landing,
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
    let report = outcome(
        json,
        reference,
        loaded,
        pick,
        &scheduled.results,
        &scheduled.skipped,
        &cache.batch.notes,
    )
    .diagnostics(scheduled.warnings)
    .diagnostics(
        scan_start
            .iter()
            .map(|why| super::super::publication_warning(loaded, &super::super::scan_refusal(why))),
    )
    .diagnostics(compiler.iter().flat_map(|loan| loan.take_warnings()));
    Ok(lease_report(report, lease))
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
    outcome(json, reference, loaded, pick, &results, &[], &notes)
}
