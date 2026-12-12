//! Run every selected checker under its verified resource grant and report its evidence.

use super::{fault, schedule};
use crate::commands::native_check::{
    check_context, outcome, pick::Pick, probe::Observation, report_budget,
};
use crate::frame::spec::{Failure, Outcome};
use fastgate_diag::findings::UnitResult;
use fastgate_exec::process::{capture::Session, owned::WorkPhase};
use fastgate_lint::{Control, Job, run_jobs};
use fastgate_queue::Lease;
use fastgate_workspace::check::Tool;
use fastgate_workspace::config::Loaded;
use fastgate_workspace::git::Repo;
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

pub(in crate::commands::native_check) struct SharedCheck {
    pub result: UnitResult,
    pub source: String,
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
    home: &fastgate_store::Home,
    project: &fastgate_store::ProjectId,
    shared: &[SharedCheck],
) -> Result<Checked, Failure> {
    let jobs: Vec<_> = pick
        .jobs(loaded)
        .into_iter()
        .filter(|job| {
            !shared
                .iter()
                .any(|unit| unit.result.name() == job.unit.name)
        })
        .collect();
    if jobs.is_empty() {
        let units = shared
            .iter()
            .map(|unit| unit.result.clone())
            .collect::<Vec<_>>();
        return Ok(Checked {
            outcome: lease_report(outcome(json, reference, loaded, pick, &units, &[]), lease),
            fresh: Vec::new(),
        });
    }
    let serial = pick.short_capture_batch(&jobs);
    if serial {
        lease.verify_capture_scope()?;
    }
    let threads = lease.threads() as usize;
    let register = |path: &std::path::Path| lease.register_scratch(path).map_err(|d| d.cause);
    let session = if serial {
        Session::in_lease_tree(register)
    } else {
        let parent = lease
            .enclosing_slice()?
            .and_then(|root| crate::commands::run::lease_unit(lease, &root, root.clone()));
        Session::under(parent.as_ref(), register)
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
    let report_budget = report_budget();
    let ctx = check_context(
        loaded,
        pick,
        observed,
        threads,
        &report_budget,
        Control {
            project: Some(project),
            inherit_affinity: lease.is_child_allocation(),
            session: Some(&session),
            before_child: Some(&work_check),
            ..Control::default()
        },
    );
    let scan_start = observed
        .receipts
        .start_scan(&loaded.root, threads, || {
            cargo_test_scratch(&loaded.root, repo, pick, &jobs)
        })
        .err();
    let mut scheduled = schedule::run(&jobs, (home, project), |job| {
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
    observed.fresh_work.set(scheduled.fresh_work);
    let fresh = scheduled.results.clone();
    if !shared.is_empty() {
        scheduled
            .results
            .extend(shared.iter().map(|unit| unit.result.clone()));
        scheduled.results.sort_by_key(|unit| {
            pick.units
                .iter()
                .position(|picked| picked.name == unit.name())
        });
    }
    let outcome = lease_report(
        outcome(
            json,
            reference,
            loaded,
            pick,
            &scheduled.results,
            &scheduled.skipped,
        ),
        lease,
    )
    .diagnostics(scheduled.warnings)
    .diagnostics(scan_start.map(|why| {
        let redactor = fastgate_run::session::run_redactor(&loaded.config, None);
        fastgate_diag::Diagnostic::warning(
            &fastgate_diag::codes::home::HOME_IO,
            redactor.apply(&super::super::scan_refusal(&why)),
        )
    }));
    Ok(Checked { outcome, fresh })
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
