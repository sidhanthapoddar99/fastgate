//! Run every selected checker under its verified resource grant and report its evidence.

use super::{fault, schedule};
use crate::commands::native_check::{outcome, pick::Pick, probe::Observation};
use crate::frame::spec::{Failure, Outcome};
use fastgate_config::Loaded;
use fastgate_git::Repo;
use fastgate_lint::{Control, Job, Mode, ReportBudget, Tool, UnitResult, run_jobs};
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
    home: &fastgate_home::Home,
    project: &fastgate_home::ProjectId,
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
    let base_ctx = fastgate_lint::Ctx {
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
            ..base_ctx.control
        },
        ..base_ctx
    };
    let scan_start = observed
        .receipts
        .start_scan(&loaded.root, threads, || {
            cargo_test_scratch(&loaded.root, repo, pick, &jobs)
        })
        .err();
    let timings_home = (!lease.is_speculative()).then_some((home, project));
    let mut scheduled = schedule::run(&jobs, timings_home, |job| {
        run_jobs(std::slice::from_ref(job), ctx, threads).remove(0)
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
    }))
    .diagnostics(compiler.iter().flat_map(|loan| loan.take_warnings()));
    Ok(Checked { outcome, fresh })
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

fn lease_report(report: Outcome, lease: &Lease) -> Outcome {
    report
        .field("lease", lease.run().to_string())
        .field("threads", lease.threads())
        .field("memory_bytes", lease.memory())
}
