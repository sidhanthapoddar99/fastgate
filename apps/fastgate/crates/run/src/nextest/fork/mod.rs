//! Assemble the bundled runner's inputs and supervise the scheduler under the target launcher.

pub(super) mod build;
pub(super) mod native;
mod profile;
mod results;
mod supervise;
mod wire;

use super::{NextestRunner, Pass, Schedule};
use crate::contract::{Executed, Filter, Listing, ResultSink, RunCtx, RunEnd, ToolObservation};
use crate::folder::Folder;
use crate::session::{Move, Phase};
use fastgate_diag::{Diagnostic, codes::run as code};

pub(super) enum Attempt {
    Executed(Box<Executed>),
    Unavailable(String),
}

pub(super) fn execute(
    runner: &NextestRunner<'_>,
    pass: &Pass<'_>,
    filter: Option<&Filter>,
    phase: &mut Phase,
    sink: &mut dyn ResultSink,
) -> Attempt {
    if !pass.ctx.launcher.scoped() {
        return Attempt::Unavailable("the target has no verified cgroup".into());
    }
    if pass.ctx.launcher.has_sealed_writes() {
        return Attempt::Unavailable(
            "the sealed write boundary does not allow delegated case cgroups".into(),
        );
    }
    let exe = match std::env::current_exe()
        .ok()
        .and_then(|path| path.into_os_string().into_string().ok())
    {
        Some(exe) => exe,
        None => {
            return Attempt::Unavailable(
                "the bundled scheduler's executable is unavailable".into(),
            );
        }
    };
    match supervise::supervised(runner, pass, filter, phase, sink, exe) {
        Ok(attempt) => attempt,
        Err(fault) => Attempt::Executed(Box::new(Executed::stopped(*fault))),
    }
}

struct Completed {
    exit: i32,
    selected: Vec<crate::CaseId>,
    first_failure: Option<crate::CaseId>,
    warning: Option<String>,
    /// The failures the target log already holds from the live case lines.
    logged: super::logged::Logged,
}

impl Completed {
    fn finish(
        self,
        runner: &NextestRunner<'_>,
        pass: &Pass<'_>,
        filter: Option<&Filter>,
        phase: &mut Phase,
        folder: &Folder,
    ) -> Executed {
        let mut faults = Vec::new();
        let report = results::report(pass, folder, &mut faults);
        self.logged.report(pass.ctx, &report);
        let mut cases = match runner.schedule {
            Schedule::Around(ids) => ids.to_vec(),
            _ => self.selected,
        };
        if matches!(runner.schedule, Schedule::FailFast)
            && let Some(first) = self.first_failure
        {
            phase.advance(Move::Failure);
            phase.advance(Move::Drained);
            cases = results::reconcile(
                pass,
                cases,
                filter,
                phase,
                Some(first),
                &report,
                &mut faults,
            );
        }
        let warnings = self
            .warning
            .into_iter()
            .map(|why| Diagnostic::warning(&code::NEXTEST_CONFIG, pass.ctx.launcher.redact(&why)))
            .collect();
        Executed {
            inventory: Listing::Cases(cases),
            tool: tool(),
            end: Some(RunEnd {
                exit: Some(self.exit),
                killed: false,
                report,
                crashed: false,
                no_cases: self.exit == super::NO_TESTS_RUN,
            }),
            faults,
            warnings,
            prior_attempts: Vec::new(),
        }
    }
}

fn tool() -> ToolObservation {
    ToolObservation::Read(format!("fastgate nextest {}", profile::VERSION))
}

fn failed(ctx: &RunCtx<'_>, why: impl AsRef<str>) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::CANNOT_START,
        format!(
            "target `{}`: {}; see {}",
            ctx.target,
            ctx.launcher.redact(why.as_ref()),
            ctx.launcher.log_path().display()
        ),
    ))
}
