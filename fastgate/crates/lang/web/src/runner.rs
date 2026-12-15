//! Runs a target with one start of its test tool, which spreads the test files over as many
//! workers as the run was granted.

mod bun;
mod chosen;
mod node;
mod opened;
mod report;

use crate::Folder;
pub(crate) use opened::{configures, records};

use chosen::Chosen;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_run::contract::{
    Capabilities, Executed, Filter, Grain, Listing, ResultSink, RunCtx, Runner,
};
use fastgate_run::session::Phase;
use fastgate_workspace::config::{Suite, SuiteTool};
use report::Results;
use std::path::Path;

/// The oldest major versions whose reporter interface the event reporters use.
pub(crate) const OLDEST_VITEST: u32 = 3;
pub(crate) const OLDEST_JEST: u32 = 29;

pub(crate) struct WebRunner<'a> {
    pub suite: &'a Suite,
    pub jest_cache: Folder<'a>,
    /// Whether the run reuses nothing.
    pub fresh: bool,
}

/// One start of a tool, as each tool's module reads it.
struct Start<'a> {
    ctx: &'a RunCtx<'a>,
    cwd: &'a Path,
    suite: &'a Suite,
    chosen: &'a Chosen,
    /// A folder of this start alone, for its report.
    folder: &'a Path,
    width: u32,
}

impl Runner for WebRunner<'_> {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            grain: Grain::Case,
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
        self.run(ctx, filter, sink)
            .unwrap_or_else(|fault| Executed::stopped(*fault))
    }
}

impl WebRunner<'_> {
    fn run(
        &self,
        ctx: &RunCtx<'_>,
        filter: Option<&Filter>,
        sink: &mut dyn ResultSink,
    ) -> fastgate_diag::Result<Executed> {
        let cwd = ctx.run.cwd.as_deref().unwrap_or(ctx.root);
        let Some(chosen) = Chosen::of(ctx.root, cwd, &self.suite.paths, filter) else {
            let missed = filter.map(|filter| report::missed(ctx.target, filter));
            let missed = missed.expect("only a filter chooses nothing");
            return Ok(Executed::new(Listing::Missed(missed), None, Vec::new()));
        };
        let temp = (ctx.scratch.producer())
            .map_err(|e| stopped(ctx, &format!("no folder for its report: {e}")))?;
        let start = Start {
            ctx,
            cwd,
            suite: self.suite,
            chosen: &chosen,
            folder: temp.path(),
            width: fastgate_run::width::test_width(self.suite.threads, ctx.width),
        };
        let mut results = Results::new(filter, sink);
        let _run = fastgate_base::trace::target_span("web_test", ctx.target);
        let (ended, record) = match self.suite.tool {
            SuiteTool::Bun { isolate } => (bun::run(&start, isolate, &mut results)?, None),
            _ => node::run(&start, self.jest_cache, self.fresh, &mut results)?,
        };
        let opened = ctx.opened.zip(record).map(|(plan, record)| {
            let (opened, kept) = plan.join(&results.masked(ctx.launcher), record);
            kept.into_iter().for_each(|row| results.case(row));
            opened
        });
        let mut executed = report::executed(ctx, self.suite.tool.name(), &ended, results);
        executed.opened = opened;
        Ok(executed)
    }
}

impl Start<'_> {
    /// The whole command line: what starts the tool, the files, `ours` and then the target's own
    /// words. The files come first, because a flag of Jest takes every word after it.
    fn argv(&self, program: &[String], ours: Vec<String>) -> Vec<String> {
        let files = match &self.chosen.file {
            Some(file) => vec![file.to_string_lossy().into_owned()],
            None => self.suite.paths.clone(),
        };
        let pattern = (self.chosen.pattern.iter()).map(|one| format!("--testNamePattern={one}"));
        let launcher = self.suite.launcher.iter().chain(program).cloned();
        launcher
            .chain(files)
            .chain(ours)
            .chain(self.suite.args.iter().cloned())
            .chain(pattern)
            .collect()
    }

    /// The program the target names in place of the one fastgate finds.
    fn executable(&self) -> Option<String> {
        let path = self.suite.executable.as_ref()?;
        Some(path.to_string_lossy().into_owned())
    }
}

fn stopped(ctx: &RunCtx<'_>, why: &str) -> Box<Diagnostic> {
    Diagnostic::error(
        &code::CANNOT_START,
        format!("target `{}`: {why}", ctx.target),
    )
    .next_from_cause()
    .boxed()
}
