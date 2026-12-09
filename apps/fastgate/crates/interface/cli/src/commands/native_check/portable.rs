//! Select the native checks before admission and run them in the portable worker.

use super::{
    Kind, check_context, load_pick, outcome, pick::Pick, probe::Observation, report_budget,
};
use crate::commands::{portable, queue};
use crate::frame::{
    WorkerPlan,
    spec::{Ctx, Failure, Outcome},
};
use fastgate_diag::{Diagnostic, codes::lint as code};
use fastgate_lint::{Control, run_jobs};
use fastgate_queue::Lease;
use fastgate_schedule::Cap;
use fastgate_store::{Home, ProjectId};
use fastgate_workspace::{config::Loaded, git::Repo};

pub(super) fn run(kind: Kind, ctx: &Ctx<'_>, args: &clap::ArgMatches) -> Result<Outcome, Failure> {
    let reference = args.get_one::<String>("changed").expect("a default base");
    let (loaded, repo, pick) = load_pick(kind, args, reference, &mut None)?;
    let has_jobs = !pick.jobs(&loaded).is_empty();
    if !has_jobs && ctx.run_worker.is_none() {
        return Ok(outcome(ctx.json, reference, &loaded, &pick, &[], &[]));
    }
    let home = Home::open(&fastgate_store::locate()?)?;
    let project = crate::runview::project_id_with(&loaded, || Ok(repo.common_dir()?))?;
    let (mut queue, mut warnings) = queue::open_for(&home)?;
    let request = portable::request(
        &queue,
        &loaded,
        &project,
        kind.name(),
        Cap::default(),
        &mut warnings,
    )?;
    let observed = Observation::take(&loaded, &repo, &pick, has_jobs)?;
    let binding = observed.binding(&loaded, &pick, reference)?;
    if let Some(worker) = &ctx.run_worker {
        let lease = portable::verify(&mut queue, &request, &loaded, None)?;
        if !matches!(worker, WorkerPlan::Native { binding: expected } if *expected == binding) {
            return Err(changed());
        }
        let result = drive(reference, &loaded, &pick, &lease, &project, &observed)?;
        observed.confirm(args, reference, &loaded, &pick, has_jobs)?;
        let receipts = observed.receipts.finish().map_err(portable::fault)?;
        warnings.extend(super::verify_receipt(&receipts, &loaded)?);
        return Ok(result.diagnostics(warnings));
    }
    let capture = portable::supervise(
        ctx,
        &queue,
        request,
        &loaded,
        WorkerPlan::Native { binding },
        None,
    )?;
    portable::relay(capture, ctx)
}

pub(in crate::commands) fn check(
    reference: &str,
    loaded: &Loaded,
    repo: &Repo,
    pick: &Pick,
    lease: &Lease,
    project: &ProjectId,
) -> Result<Outcome, Failure> {
    let has_jobs = !pick.jobs(loaded).is_empty();
    let observed = Observation::take(loaded, repo, pick, has_jobs)?;
    let result = drive(reference, loaded, pick, lease, project, &observed)?;
    observed.confirm_pick(loaded, pick, loaded, repo, pick, has_jobs)?;
    let receipts = observed.receipts.finish().map_err(portable::fault)?;
    Ok(result.diagnostics(super::verify_receipt(&receipts, loaded)?))
}

fn drive(
    reference: &str,
    loaded: &Loaded,
    pick: &Pick,
    lease: &Lease,
    project: &ProjectId,
    observed: &Observation,
) -> Result<Outcome, Failure> {
    let report_budget = report_budget();
    let threads = lease.threads() as usize;
    let context = check_context(
        loaded,
        pick,
        observed,
        threads,
        &report_budget,
        Control {
            project: Some(project),
            ..Control::default()
        },
    );
    let results = run_jobs(&pick.jobs(loaded), context, threads)
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
    Ok(outcome(false, reference, loaded, pick, &results, &[])
        .field("queue", "machine")
        .field("width", lease.threads())
        .diagnostics(loaded.warnings.iter().cloned()))
}

fn changed() -> Failure {
    Diagnostic::error(
        &code::INPUT_CHANGED,
        "the native check inputs changed while its lease was active",
    )
    .into()
}
