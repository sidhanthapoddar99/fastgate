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
#[cfg(test)]
mod tests;

use env::Search;
use fastgate_run::contract::{Runner, Schedule};
use fastgate_run::language::{Ask, CaseMemory, Language, PassInputs, ToolQuery};
use fastgate_workspace::config::{Run, Suite, SuiteTool};
use fastgate_workspace::imports::python::is_test_file;
use runner::PytestRunner;
use std::collections::BTreeMap;
use std::path::Path;

use fastgate_run::language::Folder;

/// The language of a Python project's tests.
pub struct Python<'a> {
    records: Folder<'a>,
    databases: Option<&'a dyn fastgate_run::database::Databases>,
}

impl<'a> Python<'a> {
    /// `records` holds what past runs taught about the project's test files.
    pub fn new(records: Folder<'a>) -> Self {
        Self {
            records,
            databases: None,
        }
    }

    /// The same broker that serves a native Rust target, inside this run's grant.
    pub fn with_databases(mut self, databases: &'a dyn fastgate_run::database::Databases) -> Self {
        self.databases = Some(databases);
        self
    }
}

/// The target's pytest suite, and whether its files may run in groups.
fn suite(run: &Run) -> Option<(&Suite, bool)> {
    let suite = run.kind.suite()?;
    match suite.tool {
        SuiteTool::Pytest { split, .. } => Some((suite, split)),
        _ => None,
    }
}

fn has_worker_database(suite: &Suite) -> bool {
    matches!(
        suite.tool,
        SuiteTool::Pytest {
            database: Some(_),
            ..
        }
    )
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
            databases: self.databases,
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
        if has_worker_database(suite) {
            return Some(Err(
                "the pytest worker database is outside the pass key".into()
            ));
        }
        self.audit_inputs(root, run, env, ask)
    }

    fn audit_inputs(
        &self,
        root: &Path,
        run: &Run,
        env: &BTreeMap<String, String>,
        ask: &Ask<'_>,
    ) -> Option<Result<PassInputs, String>> {
        let (suite, _) = suite(run)?;
        // `env` is all the tests get. In strict mode they get none of fastgate's own variables, so
        // reading those would find a Python the tests never run.
        let var = |name: &str| env.get(name).cloned();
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
