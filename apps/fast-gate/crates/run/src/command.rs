//! The `command` runner: any program, judged by its exit status. The whole command is one case,
//! named after the target; when it writes a JUnit file, each test in it is a case too.

use crate::case::{CaseId, CaseResult, Reported};
use crate::contract::{
    Capabilities, DatabaseMode, Executed, Grain, Inventory, ResultSink, RunCtx, RunEnd, Runner,
    matches,
};
use crate::junit;
use fast_gate_config::RunKind;
use fast_gate_diag::{Diagnostic, codes::run as code};

/// The command runner for one target.
pub struct CommandRunner<'a> {
    pub argv: &'a [String],
    /// The JUnit file the command writes, relative to the project root.
    pub junit: Option<&'a str>,
}

impl<'a> CommandRunner<'a> {
    pub fn of(kind: &'a RunKind) -> Option<Self> {
        match kind {
            RunKind::Command { argv, junit } => Some(Self {
                argv,
                junit: junit.as_deref(),
            }),
            RunKind::Nextest(_) => None,
        }
    }

    /// The one case that stands for the whole command.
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
        filter: Option<&str>,
        sink: &mut dyn ResultSink,
    ) -> fast_gate_diag::Result<Executed> {
        let inventory = Inventory {
            cases: vec![Self::whole(ctx.target)],
        };
        // The command runs whole or not at all: a filter that misses its one case runs nothing,
        // and the driver reports the filter.
        if filter.is_some_and(|f| !matches(&inventory.cases[0], f)) {
            let end = RunEnd {
                exit: None,
                killed: false,
                report: None,
            };
            return Ok(Executed {
                warnings: Vec::new(),
                inventory,
                end,
                tool: None,
            });
        }
        let end = self.run(ctx, sink)?;
        Ok(Executed {
            warnings: Vec::new(),
            inventory,
            end,
            tool: None,
        })
    }
}

impl CommandRunner<'_> {
    fn run(&self, ctx: &RunCtx<'_>, sink: &mut dyn ResultSink) -> fast_gate_diag::Result<RunEnd> {
        let report_path = self.junit.map(|j| ctx.root.join(j));
        if let Some(p) = &report_path {
            let _ = std::fs::remove_file(p);
        }
        let cap = if self.junit.is_none() {
            ctx.case_cap()
        } else {
            None
        };
        let ended = ctx.launcher.run(self.argv, &[], cap, &mut |_| true)?;
        let reported = match (ended.killed, ended.exit) {
            (true, _) => Reported::TimedOut,
            (false, Some(0)) => Reported::Passed,
            _ => Reported::Failed,
        };
        let own_time = self.junit.is_none().then_some(ended.wall);
        let mut whole = CaseResult::new(Self::whole(ctx.target), reported, own_time);
        if reported != Reported::Passed {
            whole.message = Some(format!("the command exited {:?}", ended.exit));
        }
        sink.case(whole.clone());
        let report = match &report_path {
            None => Some(vec![whole]),
            Some(p) => match std::fs::read_to_string(p) {
                Err(_) => None,
                Ok(xml) => {
                    let mut cases = junit::parse(&xml).map_err(|e| {
                        Diagnostic::error(
                            &code::NO_REPORT,
                            format!(
                                "target `{}`: {} does not parse: {e}",
                                ctx.target,
                                p.display()
                            ),
                        )
                    })?;
                    cases.push(whole);
                    Some(cases)
                }
            },
        };
        Ok(RunEnd {
            exit: ended.exit,
            killed: ended.killed,
            report,
        })
    }
}
