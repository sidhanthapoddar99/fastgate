//! Run the kinds of check of a project, in their order, under one machine grant.

mod capture;
pub(super) mod exact;
mod ground;
pub(super) mod limits;
mod plan;
mod report;
pub(super) mod retirement;
mod supervisor;

use crate::frame::spec::{Ctx, Failure, Outcome};
use crate::selection::asked::Asked;
use clap::ArgMatches;
use fastgate_diag::{Diagnostic, codes::lint::INPUT_CHANGED};
use fastgate_schedule::Cap;
use fastgate_workspace::config::Loaded;
use report::Report;

pub(super) const TARGET: &str = "run:kinds";

#[derive(Clone, Copy)]
pub(super) struct Admission {
    pub(super) cap: Cap,
    pub(super) test_only: bool,
    /// What it asks for because it runs in the place of a run that was stopped with less.
    pub(super) raise: Option<super::run::Raise>,
}

/// Runs what is `asked` of the project that the frame `loaded`. In the worker of such a run it
/// prints the report that the starter reads.
pub(super) fn run(
    ctx: &Ctx<'_>,
    args: &ArgMatches,
    asked: &Asked,
    loaded: &Loaded,
) -> Result<Outcome, Failure> {
    let rerun = super::run::rerun_of(args);
    let again = asked.typed(&rerun);
    let mut report = Report::new(asked.clone(), rerun);
    report.goes_on = !super::run::fail_fast::on(args, &loaded.config);
    let result = supervisor::run(ctx, args, (asked, loaded), &mut report);
    let result = result.map_err(|fault| next_time(fault, &again));
    if ctx.run_worker.is_some() {
        return match result {
            Ok(warnings) => report.worker(warnings),
            Err(fault) => report.refused(fault).worker(Vec::new()),
        };
    }
    let report = match result {
        Ok(warnings) => {
            report.add(warnings);
            report
        }
        Err(fault) => report.refused(fault),
    };
    Ok(report.settle(ctx))
}

/// Names the run to type once more where a file moved under this one.
fn next_time(mut fault: Failure, again: &str) -> Failure {
    let moved = |said: &&mut Diagnostic| said.code.id == INPUT_CHANGED.id;
    for said in fault.0.iter_mut().filter(moved) {
        *said = said.clone().next(again);
    }
    fault
}

/// Apply the same empty-selection verdict in either worker.
fn run_selected_tests(
    loaded: &fastgate_workspace::config::Loaded,
    picked: &crate::runview::Picked,
    run: impl FnOnce() -> Result<Outcome, Failure>,
) -> Result<Outcome, Failure> {
    use crate::runview::{EmptyPlan, empty_tests};
    let no_work = match empty_tests(picked, loaded) {
        Some(EmptyPlan::NoTests) => "no_tests",
        Some(EmptyPlan::IgnoredChanges) => "every_change_ignored",
        Some(EmptyPlan::NothingChanged) => "nothing_changed",
        Some(EmptyPlan::NoTargets) => {
            return Err(supervisor::fault(
                "the changes selected no test that can run",
            ));
        }
        None => return run(),
    };
    Ok(Outcome::new()
        .field("outcome", "no-work")
        .field("no_work", no_work))
}
