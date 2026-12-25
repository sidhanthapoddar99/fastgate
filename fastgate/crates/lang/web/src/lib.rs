//! Everything fastgate knows about Vitest, Jest and Bun: where a project keeps its tool, the runner
//! that starts it once and reads each case from the tool's own report, and what a pass of the
//! target depends on beside the checkout's files. The CLI registers [`Web`] with the run.

mod install;
mod near;
mod pass;
mod runner;

use fastgate_lint::tools::js::configs::leads::suite as leads;
use fastgate_run::contract::{Runner, Schedule};
use fastgate_run::language::{Ask, Language, Outside, PassInputs, Setting, ToolStart};
use fastgate_workspace::config::{Run, Suite, SuiteTool};
use fastgate_workspace::imports::suite::Suite as Scan;
use runner::WebRunner;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use fastgate_run::language::Folder;

/// The language of a TypeScript or JavaScript project's tests.
pub struct Web<'a> {
    /// Where Jest keeps what it compiled.
    jest_cache: Folder<'a>,
    fresh: bool,
}

impl<'a> Web<'a> {
    /// `fresh` is for a run that reuses nothing, so not a file that a tool compiled earlier.
    pub fn new(jest_cache: Folder<'a>, fresh: bool) -> Self {
        Self { jest_cache, fresh }
    }
}

impl Language for Web<'_> {
    fn runs(&self, run: &Run) -> bool {
        suite(run).is_some()
    }

    fn runner<'a>(&'a self, run: &'a Run, _schedule: Schedule<'a>) -> Option<Box<dyn Runner + 'a>> {
        let suite = suite(run)?;
        Some(Box::new(WebRunner {
            suite,
            jest_cache: self.jest_cache,
            fresh: self.fresh,
        }))
    }

    fn tool_start(&self, run: &Run) -> ToolStart {
        match suite(run).map(|suite| &suite.tool) {
            Some(SuiteTool::Bun { .. }) => ToolStart {
                env: &runner::bun::ENVIRONMENT,
                ..ToolStart::default()
            },
            _ => ToolStart::default(),
        }
    }

    fn setting(&self, name: &str) -> Option<Setting> {
        Scan::Web.parent_config(name).then_some(Setting::Read)
    }

    fn named_in(&self, settings: &BTreeSet<PathBuf>, cwd: &Path) -> BTreeSet<PathBuf> {
        leads::named(settings, cwd)
    }

    fn led_to(&self, places: &BTreeSet<PathBuf>, asked: &Outside<'_>) -> BTreeSet<PathBuf> {
        let (held, gone) = (asked.held, asked.gone);
        leads::files(places, &leads::Asked { held, gone })
    }

    fn pass_inputs(
        &self,
        root: &Path,
        run: &Run,
        _env: &BTreeMap<String, String>,
        ask: &Ask<'_>,
    ) -> Option<Result<PassInputs, String>> {
        let cwd = run.cwd.as_deref().unwrap_or(root);
        Some(pass::inputs((root, cwd), suite(run)?, ask, self.jest_cache))
    }
}

fn suite(run: &Run) -> Option<&Suite> {
    run.kind.suite().filter(|suite| {
        matches!(
            suite.tool,
            SuiteTool::Vitest { .. } | SuiteTool::Jest | SuiteTool::Bun { .. }
        )
    })
}

/// The runtime both the version probe and the installed tool launch use.
fn runtime(suite: &Suite) -> &'static str {
    use fastgate_workspace::config::keys::target::WebRuntime;
    match suite.tool {
        SuiteTool::Vitest {
            runtime: WebRuntime::Bun,
        } => "bun",
        _ => "node",
    }
}
