//! Everything fastgate knows about CMake and CTest, behind the run's `Language` hook: the build
//! folder it keeps for each checkout and each set of options, the build, CTest's list and its
//! report, and what a pass depends on. The CLI registers [`Cmake`] with the run.

mod asked;
mod build;
mod changes;
mod clashes;
mod folder;
mod inputs;
mod listing;
mod project;
mod report;
mod runner;
mod sharing;

pub use folder::unnamed;
pub use folder::upkeep as folders;
/// Does the work of this process when CMake started it as a compiler or a linker, or a run
/// started it to hold two calls of CTest, and gives its status.
pub fn stand_in() -> Option<std::process::ExitCode> {
    sharing::compile::stand_in().or_else(runner::lanes::stand_in)
}

use fastgate_run::contract::{Runner, Schedule};
use fastgate_run::language::{Ask, Language, PassInputs};
use fastgate_workspace::config::{Run, SuiteTool};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use fastgate_run::language::Folder as Builds;

/// The language of a C or C++ project's tests.
pub struct Cmake<'a> {
    builds: Builds<'a>,
}

impl<'a> Cmake<'a> {
    pub fn new(builds: Builds<'a>) -> Self {
        Self { builds }
    }

    fn runner_of<'r>(&'r self, run: &'r Run) -> Option<runner::CmakeRunner<'r>> {
        let suite = run.kind.suite()?;
        let project = project::Project::of(suite)?;
        Some(runner::CmakeRunner {
            suite,
            project,
            builds: self.builds,
        })
    }
}

impl Language for Cmake<'_> {
    fn runs(&self, run: &Run) -> bool {
        run.kind
            .suite()
            .is_some_and(|suite| matches!(suite.tool, SuiteTool::Cmake { .. }))
    }

    /// CTest runs every test to its end, so the schedule changes nothing.
    fn runner<'a>(&'a self, run: &'a Run, _schedule: Schedule<'a>) -> Option<Box<dyn Runner + 'a>> {
        Some(Box::new(self.runner_of(run)?))
    }

    fn build_folder(
        &self,
        root: &Path,
        run: &Run,
        env: &dyn Fn() -> Option<BTreeMap<String, String>>,
    ) -> Option<PathBuf> {
        self.runner_of(run)?.folder(root, run, &env()?).ok()
    }

    fn keeps_programs(&self, root: &Path) -> bool {
        use fastgate_reuse::table;
        let table = table::Table::load(root).ok().flatten();
        let section = table
            .as_ref()
            .and_then(|it| it.section(table::Language::Cmake));
        section.is_some_and(table::Section::programs)
    }

    fn pass_inputs(
        &self,
        root: &Path,
        run: &Run,
        env: &BTreeMap<String, String>,
        ask: &Ask<'_>,
    ) -> Option<Result<PassInputs, String>> {
        let project = project::Project::of(run.kind.suite()?)?;
        let cwd = project::start(run, root);
        // A folder that could not be made names no output, so nothing more is left out.
        let builds = (self.builds)().ok();
        Some(inputs::of(&project, (root, cwd), env, ask, builds))
    }
}
