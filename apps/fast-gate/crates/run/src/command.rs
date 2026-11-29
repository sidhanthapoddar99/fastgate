//! The `command` runner: any program, judged by its exit status. Without a report the whole command
//! is one case, named after the target. With a report, each test in it is a case, and the exit
//! status is judged beside them, never as a case of its own.

use crate::case::{CaseId, CaseResult, Reported};
use crate::contract::{
    Capabilities, DatabaseMode, Executed, Filter, Grain, Inventory, ResultSink, RunCtx, RunEnd,
    Runner,
};
use crate::junit;
use fast_gate_config::RunKind;
use fast_gate_diag::{Diagnostic, codes::run as code};

/// The variable that tells a command where to write its JUnit report.
pub const JUNIT_ENV: &str = "FASTGATE_JUNIT";
/// The argument text a command's report path replaces.
pub const JUNIT_PLACEHOLDER: &str = "{junit}";

/// The command runner for one target.
pub struct CommandRunner<'a> {
    pub argv: &'a [String],
    /// The command writes a JUnit report to the path fast-gate gives it.
    pub junit: bool,
}

impl<'a> CommandRunner<'a> {
    pub fn of(kind: &'a RunKind) -> Option<Self> {
        match kind {
            RunKind::Command { argv, junit } => Some(Self {
                argv,
                junit: *junit,
            }),
            RunKind::Nextest(_) => None,
        }
    }

    /// The one case that stands for a command with no report.
    pub fn whole(target: &str) -> CaseId {
        CaseId(target.to_owned())
    }
}

impl Runner for CommandRunner<'_> {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            grain: Grain::Whole,
            per_case_timeout: false,
            database: DatabaseMode::None,
            filter: false,
        }
    }

    fn execute(
        &self,
        ctx: &RunCtx<'_>,
        filter: Option<&Filter>,
        sink: &mut dyn ResultSink,
    ) -> fast_gate_diag::Result<Executed> {
        // A command runs whole or not at all, so a filter must name the target.
        if let Some(f) = filter
            && !f.matches(&Self::whole(ctx.target))
        {
            return Err(Box::new(Diagnostic::error(
                &code::FILTER_MATCHES_NOTHING,
                format!(
                    "target `{}`: {} `{}` does not match it, and a command target runs whole",
                    ctx.target,
                    f.flag(),
                    f.text()
                ),
            )));
        }
        // With a report, the cases come from the report alone.
        let inventory = Inventory {
            cases: if self.junit {
                Vec::new()
            } else {
                vec![Self::whole(ctx.target)]
            },
        };
        let end = self.run(ctx, sink)?;
        Ok(Executed {
            inventory,
            end,
            tool: None,
            warnings: Vec::new(),
        })
    }
}

impl CommandRunner<'_> {
    fn run(&self, ctx: &RunCtx<'_>, sink: &mut dyn ResultSink) -> fast_gate_diag::Result<RunEnd> {
        if !self.junit {
            return self.run_whole(ctx, sink);
        }
        // A fresh path in the run's own folder: no other run reads or writes it, and fast-gate
        // never removes a file it did not name.
        let path = ctx.dir.join("junit.xml");
        let shown = path.to_string_lossy().into_owned();
        let argv: Vec<String> = self
            .argv
            .iter()
            .map(|a| a.replace(JUNIT_PLACEHOLDER, &shown))
            .collect();
        let env = [(JUNIT_ENV.to_owned(), shown.clone())];
        let ended = ctx
            .launcher
            .run(&argv, &env, ctx.target_cap(), &mut |_| true)?;
        let report = junit::read_kept(&path, &|xml| ctx.launcher.redact_xml(xml))
            .map_err(|e| unreadable(ctx, &shown, &e))?;
        for c in report.iter().flatten() {
            // A command's report is the only place its failures are told, so each goes to the
            // log the failure view points at.
            if !matches!(c.reported, Reported::Passed | Reported::Skipped) {
                ctx.launcher.note(&c.log_block());
            }
            sink.case(c.clone());
        }
        Ok(RunEnd {
            exit: ended.exit,
            killed: ended.killed,
            report,
            // Any exit code may mean a failed case, but a signal fast-gate did not send means
            // the command did not end on its own.
            crashed: ended.exit.is_none() && !ended.killed,
            unreadable: None,
        })
    }

    /// A command with no report: one case, its own time, its exit status as its result.
    fn run_whole(
        &self,
        ctx: &RunCtx<'_>,
        sink: &mut dyn ResultSink,
    ) -> fast_gate_diag::Result<RunEnd> {
        let ended = ctx
            .launcher
            .run(self.argv, &[], ctx.case_cap(), &mut |_| true)?;
        let reported = match (ended.killed, ended.exit) {
            (true, _) => Reported::TimedOut,
            (false, Some(0)) => Reported::Passed,
            _ => Reported::Failed,
        };
        let mut whole = CaseResult::new(Self::whole(ctx.target), reported, Some(ended.wall));
        whole.whole = true;
        if reported != Reported::Passed {
            whole.message = Some(match ended.exit {
                Some(c) => format!("the command exited {c}"),
                None if ended.killed => "the command was stopped at its time cap".to_owned(),
                None => "the command was killed by a signal".to_owned(),
            });
        }
        sink.case(whole.clone());
        Ok(RunEnd {
            exit: ended.exit,
            killed: ended.killed,
            report: Some(vec![whole]),
            // The command's exit, a signal's included, is its one case's result.
            crashed: false,
            unreadable: None,
        })
    }
}

fn unreadable(ctx: &RunCtx<'_>, path: &str, why: &str) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::NO_REPORT,
        format!(
            "target `{}`: the report {path} is not a JUnit report: {why}",
            ctx.target
        ),
    ))
}
