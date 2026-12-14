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

pub use folder::upkeep as folders;
pub use sharing::compile::stand_in as stand_in_for_a_compiler;

use fastgate_run::contract::{Runner, Schedule};
use fastgate_run::language::{Ask, Language, PassInputs};
use fastgate_workspace::config::{Run, SuiteTool};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The project's folder of CMake builds in fastgate's home, made when first asked for.
pub type Builds<'a> = &'a (dyn Fn() -> fastgate_diag::Result<PathBuf> + Sync);

/// The language of a C or C++ project's tests.
pub struct Cmake<'a> {
    builds: Builds<'a>,
    tools: PathBuf,
}

impl<'a> Cmake<'a> {
    /// `tools` is the folder of fastgate's home for the programs it fetches.
    pub fn new(builds: Builds<'a>, tools: PathBuf) -> Self {
        Self { builds, tools }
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
        let suite = run.kind.suite()?;
        let project = project::Project::of(suite)?;
        Some(Box::new(runner::CmakeRunner {
            suite,
            project,
            builds: self.builds,
            tools: &self.tools,
        }))
    }

    fn pass_inputs(
        &self,
        root: &Path,
        run: &Run,
        env: &BTreeMap<String, String>,
        ask: &Ask<'_>,
    ) -> Option<Result<PassInputs, String>> {
        let project = project::Project::of(run.kind.suite()?)?;
        Some(inputs::of(&project, root, env, ask))
    }
}
