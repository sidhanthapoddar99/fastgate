//! Everything fastgate knows about Vitest, Jest and Bun: where a project keeps its tool, the runner
//! that starts it once and reads each case from the tool's own report, and what a pass of the
//! target depends on beside the checkout's files. The CLI registers [`Web`] with the run.

mod install;
mod pass;
mod runner;

use fastgate_run::contract::{Runner, Schedule};
use fastgate_run::language::{Ask, Language, PassInputs};
use fastgate_workspace::config::{Run, Suite, SuiteTool};
use runner::WebRunner;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// A folder of the project in fastgate's home, made when first asked for.
pub type Folder<'a> = &'a (dyn Fn() -> fastgate_diag::Result<PathBuf> + Sync);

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

    fn records(&self, root: &Path, run: &Run) -> Option<Result<(), String>> {
        let cwd = run.cwd.as_deref().unwrap_or(root);
        runner::records(root, cwd, suite(run)?)
    }

    fn configures(&self, name: &str) -> bool {
        runner::configures(name)
    }

    fn pass_inputs(
        &self,
        root: &Path,
        run: &Run,
        _env: &BTreeMap<String, String>,
        ask: &Ask<'_>,
    ) -> Option<Result<PassInputs, String>> {
        let cwd = run.cwd.as_deref().unwrap_or(root);
        Some(pass::inputs(root, cwd, suite(run)?, ask))
    }
}

fn suite(run: &Run) -> Option<&Suite> {
    run.kind.suite().filter(|suite| {
        matches!(
            suite.tool,
            SuiteTool::Vitest | SuiteTool::Jest | SuiteTool::Bun { .. }
        )
    })
}
