//! A run of the lint or of the types inside another run of fastgate.

use super::super::{ground::Ground, plan::Inputs, report::Report};
use super::work::Work;
use crate::commands::resources::funding;
use crate::frame::spec::{Ctx, Failure};
use crate::runview;
use crate::selection::{asked::Asked, step::Step};
use clap::ArgMatches;
use fastgate_base::{RunId, sync::lock};
use fastgate_diag::Diagnostic;
use fastgate_queue::{Lease, Queue};
use fastgate_run::verdict_cache::{Answered, Waited};
use fastgate_store::{Home, ProjectId};
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::sync::Mutex;

/// Refuses a run that can't work inside another one. The lint or the types alone ask for little and
/// share the checkout. The other runs of this kind want the machine and the checkout for themselves.
pub(super) fn allowed(asked: &Asked) -> Result<(), Failure> {
    if matches!(asked.steps[..], [Step::Lint | Step::Typecheck]) {
        return Ok(());
    }
    Err(Diagnostic::error(
        &fastgate_diag::codes::queue::COMMAND_NOT_RUN,
        "a run of several kinds of checks needs a place of its own in the queue, and this one starts \
         inside another run of fastgate",
    )
    .note("the lint, the types or the tests alone can run there")
    .next("fastgate run --only tests")
    .into())
}

/// Runs the checks in the share of the command that holds `lease`, without a worker of their own.
pub(super) fn run(
    ctx: &Ctx<'_>,
    (args, asked): (&ArgMatches, &Asked),
    (inputs, ground): (&Inputs, Ground),
    (home, project, queue): (&Home, &ProjectId, &Queue),
    lease: &Lease,
    report: &mut Report,
) -> Result<(), Failure> {
    lease.verify_scope(project.as_str(), &inputs.repo.top)?;
    funding::inherit(&inputs.loaded, lease);
    let command = RunId::generate();
    report.id = Some(command.to_string());
    report.granted(lease);
    let times = Mutex::new(Vec::new());
    let ctx = Ctx {
        gate_times: Some(&times),
        ..ctx.clone()
    };
    let work = Work {
        ctx: &ctx,
        relay: None,
        args,
        asked,
        inputs,
        home,
        project,
        queue,
        run: lease.run(),
        command: &command,
        lease: Some(lease),
        answered: &Answered::default(),
        answers_hold: false,
        drawn: &BTreeSet::new(),
        waited: &RefCell::new(Waited::default()),
    };
    work.scope().open_ends().end_at_stop();
    let no_tests = runview::named(&inputs.loaded, &[])?;
    let ran = work.run(lease, Ok(no_tests), ground, None, report);
    report.pending_timings = std::mem::take(&mut *lock(&times));
    ran
}
