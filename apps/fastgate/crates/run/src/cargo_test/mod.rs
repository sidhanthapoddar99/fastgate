//! The runner for Cargo's built-in libtest and rustdoc harnesses.

pub mod args;
mod rustdoc_tool;
mod trace;
mod wrap;

pub use wrap::dispatch;

use crate::Reported;
use crate::contract::{
    Capabilities, DatabaseMode, Executed, Filter, Grain, Listing, Report, ResultSink, RunCtx,
    RunEnd, Runner, ToolObservation,
};
use crate::folder::Producer;
use crate::process::Ended;
use fastgate_config::{CargoTest, RunKind};
use fastgate_diag::{Diagnostic, codes::run as code};
use trace::{Line, Mode, Programs, Trace};

pub struct CargoTestRunner<'a> {
    settings: &'a CargoTest,
}

impl<'a> CargoTestRunner<'a> {
    pub fn of(kind: &'a RunKind) -> Option<Self> {
        if let RunKind::CargoTest(settings) = kind {
            Some(Self { settings })
        } else {
            None
        }
    }
}

impl Runner for CargoTestRunner<'_> {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            grain: Grain::Case,
            per_case_timeout: false,
            database: DatabaseMode::None,
            filter: true,
        }
    }

    fn execute(
        &self,
        ctx: &RunCtx<'_>,
        filter: Option<&Filter>,
        _phase: &mut crate::session::Phase,
        sink: &mut dyn ResultSink,
    ) -> Executed {
        self.execute_test(ctx, filter, sink)
            .unwrap_or_else(|d| Executed::stopped(*d))
    }
}

enum Action<'a> {
    Discover,
    Run {
        filter: Option<&'a Filter>,
        programs: &'a Programs,
    },
}

struct Observation {
    trace: Trace,
    ended: Ended,
}

impl CargoTestRunner<'_> {
    fn execute_test(
        &self,
        ctx: &RunCtx<'_>,
        filter: Option<&Filter>,
        sink: &mut dyn ResultSink,
    ) -> fastgate_diag::Result<Executed> {
        let listed = self.observe(ctx, Action::Discover, &mut |_| {})?;
        if listed.trace.built_failed() && !listed.ended.killed {
            let unbuilt =
                Listing::Unbuilt(issue(ctx, &code::TARGET_FAILED, "Cargo's build failed"));
            return Ok(listed.executed(ctx, unbuilt, None));
        }
        listed.check_discovery(ctx)?;
        if filter.is_some_and(|f| !listed.trace.listed.keys().any(|id| f.matches(id))) {
            return Ok(listed.miss(ctx));
        }
        let pick = match filter {
            Some(Filter::Case(case)) => listed.trace.listed.get(case),
            _ => None,
        };
        let programs = Programs {
            pick: pick.cloned(),
        };
        let primary = self.observe(
            ctx,
            Action::Run {
                filter,
                programs: &programs,
            },
            &mut |case| sink.case(case),
        )?;
        let inventory = if primary.trace.built_failed() && !primary.ended.killed {
            Listing::Unbuilt(issue(ctx, &code::TARGET_FAILED, "Cargo's build failed"))
        } else {
            Listing::Cases(listed.trace.listed.keys().cloned().collect())
        };
        Ok(primary.executed(ctx, inventory, Some(&listed.trace)))
    }

    fn observe(
        &self,
        ctx: &RunCtx<'_>,
        action: Action<'_>,
        result: &mut dyn FnMut(crate::CaseResult),
    ) -> fastgate_diag::Result<Observation> {
        let producer = Producer::create(ctx.scratch, ctx.launcher)?;
        let all = Programs::default();
        let (harness, programs, mode) = match action {
            Action::Discover => (
                ["-Z", "unstable-options", "--format", "json", "--list"]
                    .map(String::from)
                    .to_vec(),
                &all,
                Mode::Discover(self.settings.run_ignored),
            ),
            Action::Run { filter, programs } => (
                args::harness_args(self.settings, ctx.width, filter),
                programs,
                Mode::Run(programs.clone()),
            ),
        };
        let argv = wrap::command(
            ctx,
            &producer.folder,
            ctx.cargo_command(args::build_command(self.settings)),
            harness,
            programs,
        )?;
        let mut trace = Trace::new(mode);
        let ended = ctx.launcher.run(
            &argv,
            &crate::rust_runner_env(),
            ctx.target_cap(),
            &mut |line| match trace.read(line) {
                Line::Log => true,
                Line::Protocol => false,
                Line::Case(case) => {
                    if case.reported == Reported::Failed {
                        ctx.launcher.note(&case.log_block());
                    }
                    result(case);
                    false
                }
            },
        )?;
        ctx.launcher.freeze()?;
        Ok(Observation { trace, ended })
    }
}

impl Observation {
    fn check_discovery(&self, ctx: &RunCtx<'_>) -> fastgate_diag::Result<()> {
        if self.ended.exit == Some(0) && !self.ended.killed && self.trace.complete() {
            return Ok(());
        }
        Err(Box::new(issue(
            ctx,
            &code::NOT_RUN,
            self.trace
                .fault()
                .unwrap_or("Cargo did not finish listing its tests"),
        )))
    }

    fn tool(&self, ctx: &RunCtx<'_>) -> ToolObservation {
        match self.trace.version() {
            Some(version) => ToolObservation::Read(version.to_owned()),
            None => ToolObservation::Failed(issue(
                ctx,
                &code::CANNOT_START,
                "Cargo's version was not observed",
            )),
        }
    }

    fn miss(self, ctx: &RunCtx<'_>) -> Executed {
        Executed {
            tool: self.tool(ctx),
            inventory: Listing::Cases(self.trace.listed.into_keys().collect()),
            end: Some(RunEnd {
                exit: self.ended.exit,
                killed: false,
                report: Report::Read(Vec::new()),
                crashed: false,
                no_cases: true,
            }),
            faults: Vec::new(),
            warnings: Vec::new(),
        }
    }

    fn executed(self, ctx: &RunCtx<'_>, inventory: Listing, listed: Option<&Trace>) -> Executed {
        let tool = self.tool(ctx);
        let fault = self.trace.fault().or_else(|| {
            if self.trace.built_failed() {
                None
            } else if listed.is_some_and(|listed| !self.trace.matches_doctests(listed)) {
                Some("Cargo did not account for the same rustdoc invocations it listed")
            } else {
                (!self.trace.complete())
                    .then_some("Cargo did not finish every selected test harness")
            }
        });
        let faults = fault
            .map(|why| issue(ctx, &code::REPORT_DISAGREES, why))
            .into_iter()
            .collect();
        let rows = self.trace.rows.into_values().collect();
        Executed {
            inventory,
            tool,
            end: Some(RunEnd {
                exit: self.ended.exit,
                killed: self.ended.killed,
                report: Report::Read(rows),
                crashed: !self.ended.killed && !matches!(self.ended.exit, Some(0 | 101)),
                no_cases: false,
            }),
            faults,
            warnings: Vec::new(),
        }
    }
}

fn issue(ctx: &RunCtx<'_>, code: &'static fastgate_diag::Code, why: &str) -> Diagnostic {
    Diagnostic::error(
        code,
        format!(
            "target `{}`: {why}; see {}",
            ctx.target,
            ctx.launcher.log_path().display()
        ),
    )
}
