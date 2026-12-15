//! Everything fastgate knows about pytest, behind the run's `Language` hook: which Python runs the
//! tests, how the files spread over the run's cores, and what each process reported. The CLI
//! registers [`Python`] with the run.

mod env;
mod facts;
mod groups;
mod near;
mod process;
mod records;
mod runner;

use env::Search;
use fastgate_run::contract::{Runner, Schedule};
use fastgate_run::language::{Ask, CaseMemory, Language, PassInputs, ToolQuery};
use fastgate_workspace::config::{Run, Suite, SuiteTool};
use runner::PytestRunner;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// A folder of the project in fastgate's home, made when first asked for.
pub type Folder<'a> = &'a (dyn Fn() -> fastgate_diag::Result<PathBuf> + Sync);

/// The language of a Python project's tests.
pub struct Python<'a> {
    records: Folder<'a>,
}

impl<'a> Python<'a> {
    /// `records` holds what past runs taught about the project's test files.
    pub fn new(records: Folder<'a>) -> Self {
        Self { records }
    }
}

/// Whether a path is named as pytest names a test file by default, before any run has said which
/// files are tests.
pub(crate) fn is_test_file(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.starts_with("test_") && name.ends_with(".py") || name.ends_with("_test.py")
}

/// The target's pytest suite, and whether its files may run in groups.
fn suite(run: &Run) -> Option<(&Suite, bool)> {
    let suite = run.kind.suite()?;
    match suite.tool {
        SuiteTool::Pytest { split } => Some((suite, split)),
        _ => None,
    }
}

impl Language for Python<'_> {
    fn runs(&self, run: &Run) -> bool {
        suite(run).is_some()
    }

    fn runner<'a>(&'a self, run: &'a Run, schedule: Schedule<'a>) -> Option<Box<dyn Runner + 'a>> {
        let (suite, split) = suite(run)?;
        Some(Box::new(PytestRunner {
            suite,
            split,
            records: self.records,
            schedule,
        }))
    }

    fn case_memory(&self) -> Option<CaseMemory> {
        Some(CaseMemory {
            bytes: 1 << 30,
            what: "pytest process",
        })
    }

    fn pass_inputs(
        &self,
        root: &Path,
        run: &Run,
        env: &BTreeMap<String, String>,
        ask: &Ask<'_>,
    ) -> Option<Result<PassInputs, String>> {
        let (suite, _) = suite(run)?;
        let var = |name: &str| env.get(name).cloned().or_else(|| std::env::var(name).ok());
        let ask = |query: &ToolQuery| ask(query);
        let search = Search::of(suite, run, root, &var, &ask);
        let python = search.find();
        Some(
            python.and_then(|python| {
                facts::inputs(root, run.cwd.as_deref().unwrap_or(root), &python)
            }),
        )
    }
}
