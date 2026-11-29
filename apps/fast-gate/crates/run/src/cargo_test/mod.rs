//! The runner for Cargo's built-in libtest and rustdoc harnesses.

pub mod args;
mod trace;
mod wrap;

pub use wrap::dispatch;

use crate::contract::{
    Capabilities, DatabaseMode, Executed, Filter, Grain, Listing, Report, ResultSink, RunCtx,
    RunEnd, Runner, ToolObservation,
};
use crate::folder::Producer;
use crate::process::Ended;
use crate::{CaseId, Reported};
use fast_gate_config::{CargoTest, RunKind};
use fast_gate_diag::{Diagnostic, codes::run as code};
use std::collections::BTreeMap;
use trace::{Line, Program, Trace};

pub struct CargoTestRunner<'a>(&'a CargoTest);

impl<'a> CargoTestRunner<'a> {
    pub fn of(kind: &'a RunKind) -> Option<Self> {
        if let RunKind::CargoTest(settings) = kind {
            Some(Self(settings))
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
        pick: Option<&'a Program>,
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
    ) -> fast_gate_diag::Result<Executed> {
        let discovery = match filter {
            Some(Filter::Case(id)) => {
                let listed = self.discover(ctx)?;
                if !listed.trace.listed.contains_key(id) {
                    return Ok(listed.miss(ctx));
                }
                Some(listed.trace.listed)
            }
            _ => None,
        };
        let pick = match (filter, &discovery) {
            (Some(Filter::Case(case)), Some(programs)) => programs.get(case),
            _ => None,
        };
        let primary = self.observe(ctx, Action::Run { filter, pick }, &mut |case| {
            sink.case(case)
        })?;
        let inventory = self.inventory(ctx, &primary, filter, discovery);
        Ok(primary.executed(ctx, inventory))
    }

    fn discover(&self, ctx: &RunCtx<'_>) -> fast_gate_diag::Result<Observation> {
        let listing = self.observe(ctx, Action::Discover, &mut |_| {})?;
        if listing.ended.exit == Some(0) && !listing.ended.killed && listing.trace.complete() {
            Ok(listing)
        } else {
            Err(Box::new(issue(
                ctx,
                &code::NOT_RUN,
                listing
                    .trace
                    .fault
                    .as_deref()
                    .unwrap_or("Cargo did not finish listing its tests"),
            )))
        }
    }

    fn inventory(
        &self,
        ctx: &RunCtx<'_>,
        primary: &Observation,
        filter: Option<&Filter>,
        discovery: Option<BTreeMap<CaseId, Program>>,
    ) -> Listing {
        if primary.trace.built_failed() && !primary.ended.killed {
            return Listing::Unbuilt(issue(ctx, &code::TARGET_FAILED, "Cargo's build failed"));
        }
        let cases = primary.trace.cases();
        if primary.trace.complete() && (filter.is_none() || !cases.is_empty()) {
            return Listing::Cases(cases);
        }
        if let Some(listed) = discovery {
            return Listing::Cases(listed.into_keys().collect());
        }
        match self.discover(ctx) {
            Ok(listed) => Listing::Cases(listed.trace.listed.into_keys().collect()),
            Err(d) => Listing::Unknown(*d),
        }
    }

    fn observe(
        &self,
        ctx: &RunCtx<'_>,
        action: Action<'_>,
        result: &mut dyn FnMut(crate::CaseResult),
    ) -> fast_gate_diag::Result<Observation> {
        let producer = Producer::create(ctx.scratch, ctx.launcher)?;
        let listing = matches!(action, Action::Discover);
        let (harness, pick) = match action {
            Action::Discover => (
                ["-Z", "unstable-options", "--format", "json", "--list"]
                    .map(String::from)
                    .to_vec(),
                None,
            ),
            Action::Run { filter, pick } => (args::harness_args(self.0, ctx.width, filter), pick),
        };
        let argv = wrap::command(
            ctx,
            &producer.folder,
            args::build_command(self.0),
            harness,
            pick,
        )?;
        let mut trace = Trace::default();
        let ended =
            ctx.launcher
                .run(&argv, &[], ctx.target_cap(), &mut |line| match trace.read(
                    line,
                    listing,
                    self.0.run_ignored,
                    pick,
                ) {
                    Line::Log => true,
                    Line::Protocol => false,
                    Line::Case(case) => {
                        if case.reported == Reported::Failed {
                            ctx.launcher.note(&case.log_block());
                        }
                        result(case);
                        false
                    }
                })?;
        ctx.launcher.freeze()?;
        Ok(Observation { trace, ended })
    }
}

impl Observation {
    fn tool(&self, ctx: &RunCtx<'_>) -> ToolObservation {
        match &self.trace.version {
            Some(version) => ToolObservation::Read(version.clone()),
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
        }
    }

    fn executed(self, ctx: &RunCtx<'_>, inventory: Listing) -> Executed {
        let tool = self.tool(ctx);
        let fault = self.trace.fault.as_deref().or_else(|| {
            (!self.trace.complete() && !self.trace.built_failed())
                .then_some("Cargo did not finish every selected test harness")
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
        }
    }
}

fn issue(ctx: &RunCtx<'_>, code: &'static fast_gate_diag::Code, why: &str) -> Diagnostic {
    Diagnostic::error(
        code,
        format!(
            "target `{}`: {why}; see {}",
            ctx.target,
            ctx.launcher.log_path().display()
        ),
    )
}
