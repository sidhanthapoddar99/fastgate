//! Run the Go tool under the target's guard, then reconcile its results against an independent list.

pub(crate) mod protocol;
mod results;

use crate::cache::{headers, trimpath::Trimpath};
use crate::inventory::{self, Inventory};
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_run::contract::{
    Capabilities, DatabaseMode, Executed, Filter, Grain, Listing, Report, ResultSink, RunCtx,
    RunEnd, Runner, ToolObservation,
};
use fastgate_run::process::Ended;
use fastgate_run::session::Phase;
use fastgate_workspace::config::{GoTest, RunKind};

use results::Results;

pub(crate) struct GoRunner<'a> {
    go: &'a GoTest,
    /// Whether the run reuses nothing.
    fresh: bool,
}

struct Options {
    width: String,
    trimpath: Trimpath,
    /// Whether Go compiles every package again, whatever its build cache holds.
    rebuild: bool,
}

impl Options {
    fn environment(&self) -> [(String, String); 1] {
        [("GOMAXPROCS".into(), self.width.clone())]
    }
}

impl<'a> GoRunner<'a> {
    pub(crate) fn of(kind: &'a RunKind, fresh: bool) -> Option<Self> {
        if let RunKind::Go(go) = kind {
            return Some(Self { go, fresh });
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
        let mut options = Options {
            width: fastgate_run::width::test_width(self.go.threads, ctx.width).to_string(),
            trimpath: Trimpath::of(self.go.trimpath, &ctx.run.env),
            rebuild: false,
        };
        if self.fresh {
            match self.has_unkeyed(ctx, &options) {
                Ok(found) => options.rebuild = found,
                Err(d) => return execution(Listing::Unknown(*d), None, Vec::new()),
            }
        }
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
        let attempt = {
            let _run = fastgate_base::trace::target_span("go_test", ctx.target);
            self.run(ctx, &options, (&packages, &pattern), &expected, sink)
        };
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
        argv.extend(options.rebuild.then(|| "-a".into()));
        argv.extend(options.trimpath.argument().map(str::to_owned));
        argv.extend_from_slice(flags);
        argv.extend_from_slice(if packages.is_empty() {
            &self.go.packages
        } else {
            packages
        });
        argv
    }

    /// Whether the target builds a package that Go does not key by all it is built from. A target
    /// whose packages Go cannot list may build one too.
    fn has_unkeyed(&self, ctx: &RunCtx<'_>, options: &Options) -> fastgate_diag::Result<bool> {
        let _list = fastgate_base::trace::agg_target_span("test_list", ctx.target);
        let mut found = false;
        let ended = ctx.launcher.run(
            &headers::unkeyed(&self.go.packages),
            &options.environment(),
            ctx.target_cap(),
            &mut |line| {
                found |= !line.trim().is_empty();
                false
            },
        )?;
        Ok(found || ended.exit != Some(0))
    }

    fn list(&self, ctx: &RunCtx<'_>, options: &Options) -> Result<Inventory, Box<Listing>> {
        fastgate_base::trace::record_list_call();
        let _list = fastgate_base::trace::agg_target_span("test_list", ctx.target);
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
            return Err(Box::new(Listing::Unbuilt(listed.packages.explain(
                &|text| ctx.launcher.redact(text),
                Diagnostic::error(
                    &code::TARGET_FAILED,
                    format!(
                        "target `{}`: Go could not build or list its tests",
                        ctx.target
                    ),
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
        let argv = self.argv(options, &[format!("-run={pattern}")], packages);
        let mut results = Results::default();
        let ended = ctx.launcher.run(
            &argv,
            &options.environment(),
            ctx.target_cap(),
            &mut |line| results.line(line, sink, &|text| ctx.launcher.redact(text)),
        )?;
        Ok(report(ctx, ended, results, expected))
    }
}

fn report(
    ctx: &RunCtx<'_>,
    ended: Ended,
    results: Results,
    expected: &[&str],
) -> (RunEnd, Vec<Diagnostic>) {
    let target = ctx.target;
    let mut faults = Vec::new();
    if results.packages.build_failed {
        let failure = Diagnostic::error(
            &code::TARGET_FAILED,
            format!("target `{target}`: Go could not build its tests"),
        );
        let redact = |text: &str| ctx.launcher.redact(text);
        faults.push(results.packages.explain(&redact, failure));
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

        warnings: Vec::new(),
        build_mode: None,
        shared_build: None,
        binaries: Vec::new(),
        stale_guard: None,
        compiled_inputs: None,
    }
}
