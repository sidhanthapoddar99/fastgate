//! Supervise standalone native execution and verify the inputs through publication.

use super::{Kind, Output, load_pick, outcome, probe, verify_receipt, worker};
use crate::frame::WorkerPlan;
use crate::frame::spec::{Ctx, Exit, Failure, Outcome};
use clap::ArgMatches;

pub(super) fn execute(
    kind: Kind,
    ctx: &Ctx<'_>,
    m: &ArgMatches,
    reference: &str,
    base: &mut Option<String>,
) -> Result<(Outcome, worker::report::Evidence), Failure> {
    let mut warnings = Vec::new();
    let notices = ctx.run_worker.is_none().then_some(&mut warnings);
    let sight = WorkerPlan::sight(ctx.run_worker.as_ref());
    let (loaded, repo, pick, seen) = load_pick(kind, m, (reference, sight), base, notices)?;
    let no_work = pick.no_work(&loaded);
    let mut observed = probe::Observation::take(&loaded, &repo, &pick, !no_work)?;
    observed.seen = seen;
    let binding = observed.binding(&loaded, &pick, reference)?;
    if let Some(expected) = &ctx.run_worker
        && !matches!(expected, WorkerPlan::Native { binding: selected, .. } if *selected == binding)
    {
        return Err(probe::drift("the admitted native check inputs changed"));
    }

    let output = if ctx.json {
        Output::Json
    } else if m.get_flag("agent") {
        Output::Agent
    } else {
        Output::Full
    };
    let report = if no_work {
        outcome(output, reference, &loaded, &pick, &[], &[], (&[], &[]))
            .outcome
            .diagnostics(loaded.warnings.iter().cloned())
    } else {
        worker::run(
            ctx,
            output,
            reference,
            &loaded,
            &repo,
            &pick,
            &mut observed,
            &binding,
        )?
    };
    if report.exit_code(ctx.json) == Exit::Interrupted.code() {
        return Ok((report, Default::default()));
    }
    // A drift voids a pass. A report that holds none keeps its own cause, which the drift may
    // only follow from, such as an input the check itself saw change. A worker that ran proved the
    // same plan a moment ago, and the files that its checks read are looked at again below.
    if !observed.confirmed.get()
        && let Err(drift) = observed.confirm(m, reference, &loaded, &pick, !no_work)
        && report.exit_code(ctx.json) == 0
    {
        return Err(drift);
    }
    let measured = observed.history.get_mut().take();
    let (_, mut receipt) = observed.finish()?;
    if ctx.run_worker.is_some() {
        return Ok((report, receipt));
    }
    verify_receipt(&mut receipt.live, &loaded, false)?;
    if report.exit_code(ctx.json) == 0 {
        warnings.extend(measured.and_then(super::history::Pending::record));
    }
    let mut report = worker::warnings(report, ctx.json, warnings)?;
    if !pick.commands.is_empty() && !matches!(report.exit_code(ctx.json), 2 | 130) {
        report = super::commands::run_and_merge(
            ctx,
            m,
            loaded,
            (kind, reference, &pick.base),
            no_work,
            &pick.commands,
            report,
        )?;
    }
    Ok((report, receipt))
}
