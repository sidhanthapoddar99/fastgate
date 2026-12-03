//! The runner for Cargo's built-in libtest and rustdoc harnesses.

pub mod args;
mod rustdoc_tool;
mod selection;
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
use fastgate_config::{CargoTest, CargoTestScope, Nextest, RunKind};
use fastgate_diag::{Diagnostic, codes::run as code};
use trace::{Line, Mode, Programs, Trace};

/// Cargo package names cannot contain a slash, so no nextest binary ID has this prefix.
pub(crate) const AUTOMATIC_DOCTEST_PREFIX: &str = "rustdoc/";

pub struct CargoTestRunner<'a> {
    settings: &'a CargoTest,
    docs: DocPolicy,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum DocPolicy {
    Cargo,
    Automatic,
}

pub(crate) fn doctests(nextest: &Nextest) -> CargoTest {
    CargoTest {
        build: nextest.build.clone(),
        run_ignored: nextest.run_ignored,
        threads: nextest.threads,
        scope: CargoTestScope::Doc,
    }
}

impl<'a> CargoTestRunner<'a> {
    pub fn of(kind: &'a RunKind) -> Option<Self> {
        if let RunKind::CargoTest(settings) = kind {
            Some(Self {
                settings,
                docs: DocPolicy::Cargo,
            })
        } else {
            None
        }
    }

    pub(crate) fn automatic_docs(settings: &'a CargoTest) -> Self {
        Self {
            settings,
            docs: DocPolicy::Automatic,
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
    no_library: bool,
}

impl CargoTestRunner<'_> {
    fn execute_test(
        &self,
        ctx: &RunCtx<'_>,
        filter: Option<&Filter>,
        sink: &mut dyn ResultSink,
    ) -> fastgate_diag::Result<Executed> {
        let listed = self.observe(ctx, Action::Discover, &mut |_| {})?;
        if self.verified_empty_doctests(ctx, &listed) {
            return Ok(listed.empty(ctx));
        }
        if listed.trace.built_failed() && !listed.ended.killed {
            let unbuilt =
                Listing::Unbuilt(issue(ctx, &code::TARGET_FAILED, "Cargo's build failed"));
            return Ok(listed.executed(ctx, unbuilt, None));
        }
        listed.check_discovery(ctx)?;
        if (self.docs == DocPolicy::Automatic && listed.trace.docs_with_cases().is_empty())
            || filter.is_some_and(|f| !listed.trace.listed.keys().any(|id| f.matches(id)))
        {
            return Ok(listed.miss(ctx));
        }
        let pick = match filter {
            Some(Filter::Case(case)) => listed.trace.listed.get(case),
            _ => None,
        };
        let programs = Programs {
            pick: pick.cloned(),
            doc_packages: (self.docs == DocPolicy::Automatic)
                .then(|| listed.trace.docs_with_cases().clone()),
        };
        if ctx.launcher.captures_artifacts() && self.settings.scope == CargoTestScope::Default {
            ctx.launcher
                .capture_executables(listed.trace.executable_paths());
        }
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
        if self.settings.scope == CargoTestScope::Default
            && primary.trace.executable_paths() != listed.trace.executable_paths()
        {
            ctx.launcher.capture_executables(Default::default());
        }
        Ok(primary.executed(ctx, inventory, Some(&listed.trace)))
    }

    pub(crate) fn inventory(&self, ctx: &RunCtx<'_>) -> fastgate_diag::Result<Vec<crate::CaseId>> {
        let listed = self.observe(ctx, Action::Discover, &mut |_| {})?;
        if self.verified_empty_doctests(ctx, &listed) {
            return Ok(Vec::new());
        }
        listed.check_discovery(ctx)?;
        Ok(listed.trace.listed.into_keys().collect())
    }

    fn verified_empty_doctests(&self, ctx: &RunCtx<'_>, listed: &Observation) -> bool {
        self.docs == DocPolicy::Automatic
            && listed.no_library()
            && selection::has_no_library(ctx, &self.settings.build)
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
            self.docs,
        )?;
        let mut trace = Trace::new(mode, self.docs);
        let mut no_library = false;
        let ended = ctx.launcher.run_observed(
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
            &mut |line| no_library |= cargo_has_no_doctest_library(line),
        )?;
        ctx.launcher.freeze()?;
        Ok(Observation {
            trace,
            ended,
            no_library,
        })
    }
}

// Cargo's `--doc` reports no library during selection, before its build starts. Any other
// exit, failure inside the build or result from a harness is still evidence to judge.
fn cargo_has_no_doctest_library(line: &str) -> bool {
    line.strip_prefix("error: no library targets found in package `")
        .and_then(|name| name.strip_suffix('`'))
        .is_some_and(|name| !name.is_empty() && !name.contains('`'))
        || line
            .strip_prefix("error: no library targets found in packages: ")
            .is_some_and(|names| !names.is_empty())
}

impl Observation {
    fn no_library(&self) -> bool {
        self.no_library
            && self.ended.exit == Some(101)
            && !self.ended.killed
            && self.trace.selecting()
    }

    fn empty(self, ctx: &RunCtx<'_>) -> Executed {
        let mut empty = self.miss(ctx);
        empty.end.as_mut().expect("an empty result has an end").exit = Some(0);
        empty
    }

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
            prior_attempts: Vec::new(),
            rust_cases: None,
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
            prior_attempts: Vec::new(),
            rust_cases: None,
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
