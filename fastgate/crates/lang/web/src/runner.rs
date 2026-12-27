//! Runs a target with one start of its test tool, which spreads the test files over as many
//! workers as the run was granted.

pub(crate) mod bun;
mod chosen;
mod exact;
mod node;
mod report;

use crate::Folder;

use chosen::Chosen;
use fastgate_diag::Diagnostic;
use fastgate_run::CaseId;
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
    /// Only complete discovery with no test-looking file may ask the tool for an empty pass.
    discovery: Discovery,
    paths: &'a [String],
    /// A folder of this start alone, for its report.
    folder: &'a Path,
    width: u32,
}

enum Discovery {
    Restricted,
    Empty,
    Candidate(String),
}

impl Discovery {
    fn of(suite: &Suite, cwd: &Path, filter: Option<&Filter>) -> Self {
        if filter.is_some() || !suite.paths.is_empty() || !suite.args.is_empty() {
            return Self::Restricted;
        }
        match suite.tool.first_test_file(cwd) {
            Some(file) => Self::Candidate(file),
            None => Self::Empty,
        }
    }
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

    /// A filter takes the place of the name pattern that the project's config or the target's own
    /// words hold. The tool reports each case that such a pattern left out as skipped, so nobody
    /// knows whether a skipped one runs under the filter.
    fn recalls(
        &self,
        (root, _): (&Path, &str),
        filter: &Filter,
        case: &CaseId,
        skipped: bool,
    ) -> Option<bool> {
        match filter.matches(case) {
            true => (!skipped && chosen::surely(root, filter, case)).then_some(true),
            false => Some(false),
        }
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
        let paths = &self.suite.paths[..];
        let Some(chosen) = Chosen::of(ctx.root, cwd, paths, filter) else {
            let missed = filter.map(|filter| filter.missed(ctx.target));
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
            discovery: Discovery::of(self.suite, cwd, filter),
            paths,
            folder: temp.path(),
            width: fastgate_run::width::test_width(self.suite.parallel, ctx.width),
        };
        let mut results = Results::new(filter, sink);
        let _run = fastgate_base::trace::target_span("web_test", ctx.target);
        let ended = match self.suite.tool {
            SuiteTool::Bun {
                isolate,
                ref bunfig,
                ..
            } => bun::run(&start, isolate, bunfig.as_deref(), &mut results)?,
            _ => node::run(&start, self.jest_cache, self.fresh, &mut results)?,
        };
        Ok(report::executed(&start, &ended, results))
    }
}

impl Start<'_> {
    fn allow_empty(&self) -> bool {
        matches!(self.discovery, Discovery::Empty)
    }

    /// The chosen files when a `--case` filter narrowed the run, or the target's configured paths.
    fn selected_paths(&self) -> Vec<String> {
        match self.chosen.files.as_slice() {
            [] => self.paths.to_vec(),
            files => files
                .iter()
                .map(|file| file.to_string_lossy().into_owned())
                .collect(),
        }
    }

    /// The whole command line: what starts the tool, the `files`, `ours` and then the target's own
    /// words. The files come first, because a flag of Jest takes every word after it.
    fn argv(&self, program: &[String], files: Vec<String>, ours: Vec<String>) -> Vec<String> {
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
    ctx.cannot_start(why).next_from_cause().boxed()
}
