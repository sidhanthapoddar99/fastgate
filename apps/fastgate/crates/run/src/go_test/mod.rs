//! Run the Go tool under the target's guard, then reconcile its results against an independent list.

mod artifacts;
pub use artifacts::dispatch;
pub mod cache;
mod inventory;
mod protocol;
mod results;
pub mod trimpath;

use crate::contract::{
    Capabilities, DatabaseMode, Executed, Filter, Grain, Listing, Report, ResultSink, RunCtx,
    RunEnd, Runner, ToolObservation,
};
use crate::process::Ended;
use crate::session::Phase;
use fastgate_config::{GoTest, RunKind};
use fastgate_diag::{Diagnostic, codes::run as code};

use inventory::Inventory;
use results::Results;
use trimpath::Trimpath;

pub(crate) struct GoRunner<'a>(&'a GoTest);

struct Options {
    width: String,
    trimpath: Trimpath,
}

impl Options {
    fn environment(&self) -> [(String, String); 1] {
        [("GOMAXPROCS".into(), self.width.clone())]
    }
}

impl<'a> GoRunner<'a> {
    pub(crate) fn of(kind: &'a RunKind) -> Option<Self> {
        if let RunKind::Go(settings) = kind {
            return Some(Self(settings));
        }
        None
    }
}

impl Runner for GoRunner<'_> {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            grain: Grain::TopLevel,
            per_case_timeout: false,
            database: DatabaseMode::None,
            filter: true,
        }
    }

    fn execute(
        &self,
        ctx: &RunCtx<'_>,
        filter: Option<&Filter>,
        _phase: &mut Phase,
        sink: &mut dyn ResultSink,
    ) -> Executed {
        let options = Options {
            width: crate::test_width(self.0.threads, ctx.width).to_string(),
            trimpath: Trimpath::of(self.0.trimpath, &ctx.run.env),
        };
        let inventory = match self.list(ctx, &options) {
            Ok(listed) => listed,
            Err(listing) => return execution(*listing, None, Vec::new()),
        };
        let Some((packages, pattern)) = inventory.args(filter) else {
            return execution(Listing::Cases(inventory.cases), None, Vec::new());
        };
        let expected: Vec<_> = if filter.is_some() {
            packages.iter().map(String::as_str).collect()
        } else {
            inventory.packages.names().collect()
        };
        let attempt = self.run(ctx, &options, (&packages, &pattern), &expected, sink);
        let (end, faults) = match attempt {
            Ok((end, faults)) => (Some(end), faults),
            Err(fault) => (None, vec![*fault]),
        };
        execution(Listing::Cases(inventory.cases), end, faults)
    }
}

impl GoRunner<'_> {
    fn argv(&self, options: &Options, flags: &[String], packages: &[String]) -> Vec<String> {
        let mut argv = vec![
            "go".into(),
            "test".into(),
            "-json".into(),
            "-count=1".into(),
            format!("-p={}", options.width),
            format!("-parallel={}", options.width),
        ];
        argv.extend(options.trimpath.argument().map(str::to_owned));
        argv.extend_from_slice(flags);
        argv.extend_from_slice(if packages.is_empty() {
            &self.0.packages
        } else {
            packages
        });
        argv
    }

    fn list(&self, ctx: &RunCtx<'_>, options: &Options) -> Result<Inventory, Box<Listing>> {
        let argv = self.argv(options, &[format!("-list={}", inventory::PATTERN)], &[]);
        let mut listed = Inventory::default();
        let ended = ctx
            .launcher
            .run(
                &argv,
                &options.environment(),
                ctx.target_cap(),
                &mut |line| listed.line(line),
            )
            .map_err(|d| Box::new(Listing::Unknown(*d)))?;
        ctx.launcher
            .freeze()
            .map_err(|d| Box::new(Listing::Unknown(*d)))?;
        if ended.exit == Some(1)
            && (listed.packages.build_failed || listed.packages.failed().next().is_some())
        {
            return Err(Box::new(Listing::Unbuilt(Diagnostic::error(
                &code::TARGET_FAILED,
                format!(
                    "target `{}`: Go could not build or list its tests",
                    ctx.target
                ),
            ))));
        }
        let invalid = listed
            .fault
            .take()
            .or_else(|| listed.packages.complete(listed.packages.names()).err());
        if ended.exit != Some(0) || listed.packages.names().next().is_none() || invalid.is_some() {
            return Err(Box::new(Listing::Unknown(Diagnostic::error(
                &code::CANNOT_START,
                format!(
                    "target `{}`: {}",
                    ctx.target,
                    invalid.unwrap_or_else(|| format!(
                        "Go did not list any completed packages (exit {:?})",
                        ended.exit
                    ))
                ),
            ))));
        }
        Ok(listed)
    }

    fn run(
        &self,
        ctx: &RunCtx<'_>,
        options: &Options,
        selection: (&[String], &str),
        expected: &[&str],
        sink: &mut dyn ResultSink,
    ) -> fastgate_diag::Result<(RunEnd, Vec<Diagnostic>)> {
        let (packages, pattern) = selection;
        let capture = artifacts::Capture::start(ctx, expected.len());
        let mut flags = vec![format!("-run={pattern}")];
        flags.extend(capture.as_ref().map(|capture| capture.flag().to_owned()));
        let argv = self.argv(options, &flags, packages);
        let mut results = Results::default();
        let ended = ctx.launcher.run(
            &argv,
            &options.environment(),
            ctx.target_cap(),
            &mut |line| results.line(line, sink, &|text| ctx.launcher.redact(text)),
        )?;
        if let Some(capture) = capture
            && ended.exit == Some(0)
            && ctx.launcher.freeze()? == crate::process::Retire::Clean
            && let Some(paths) = capture.paths(results.packages.passed().count())
        {
            ctx.launcher.capture_executables(paths);
        }
        Ok(report(ctx.target, ended, results, expected))
    }
}

fn report(
    target: &str,
    ended: Ended,
    results: Results,
    expected: &[&str],
) -> (RunEnd, Vec<Diagnostic>) {
    let mut faults = Vec::new();
    if results.packages.build_failed {
        faults.push(Diagnostic::error(
            &code::TARGET_FAILED,
            format!("target `{target}`: Go could not build its tests"),
        ));
    }
    if let Some(why) = &results.fault {
        faults.push(Diagnostic::error(&code::REPORT_DISAGREES, why.clone()));
    }
    if ended.exit == Some(0)
        && let Err(why) = results
            .packages
            .complete(expected.iter().copied().chain(results.packages.names()))
    {
        faults.push(Diagnostic::error(&code::REPORT_DISAGREES, why));
    }
    if let Some(name) = results.unexplained_failure() {
        faults.push(Diagnostic::error(
            &code::EXIT_DISAGREES,
            format!("target `{target}`: Go package {name} failed without a failed case"),
        ));
    }
    (
        RunEnd {
            exit: ended.exit,
            killed: ended.killed,
            report: Report::Read(results.rows),
            crashed: ended.exit.is_none() && !ended.killed,
            no_cases: false,
        },
        faults,
    )
}

fn execution(inventory: Listing, end: Option<RunEnd>, faults: Vec<Diagnostic>) -> Executed {
    Executed {
        inventory,
        end,
        faults,
        tool: ToolObservation::NotApplicable,
        prior_attempts: Vec::new(),
        rust_cases: None,
        warnings: Vec::new(),
    }
}
