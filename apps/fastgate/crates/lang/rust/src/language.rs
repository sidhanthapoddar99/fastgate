//! The Rust language as a run sees it: its runner, the memory its cases need, its compiler job
//! limit, its doctest IDs, and where Cargo's outputs go.

use crate::{builds, jobs, runner};
use fastgate_run::CaseId;
use fastgate_run::contract::{Runner, Schedule};
use fastgate_run::language::{Builds, CaseMemory, Language, PassInputs, ToolQuery};
use fastgate_run::machine::Share;
use fastgate_run::placement::Placement;
use fastgate_workspace::config::{Run, RunKind};
use std::collections::BTreeMap;
use std::path::Path;

/// The Rust language, registered by the CLI.
#[derive(Default)]
pub struct Rust {
    /// The compiler jobs a group's one Cargo build may run, when the run funds that build more
    /// widely than one target's share: the threads of every member that waits for it.
    group_jobs: Option<u32>,
}

impl Rust {
    pub const fn new() -> Self {
        Self { group_jobs: None }
    }

    /// The language for a target whose group build the run funds with `jobs` compiler jobs.
    pub const fn with_group_jobs(jobs: Option<u32>) -> Self {
        Self { group_jobs: jobs }
    }
}

impl Language for Rust {
    fn runs(&self, run: &Run) -> bool {
        matches!(run.kind, RunKind::Rust(_))
    }

    fn runner<'a>(&'a self, run: &'a Run, schedule: Schedule<'a>) -> Option<Box<dyn Runner + 'a>> {
        let RunKind::Rust(settings) = &run.kind else {
            return None;
        };
        Some(Box::new(
            runner::RustRunner::new(settings)
                .scheduled(schedule)
                .group_jobs(self.group_jobs),
        ))
    }

    fn case_memory(&self) -> Option<CaseMemory> {
        Some(CaseMemory {
            bytes: jobs::CASE_BYTES,
            what: "Rust case",
        })
    }

    fn prepare_env(
        &self,
        _run: &Run,
        share: &dyn Share,
        queue_job: bool,
        env: &mut BTreeMap<String, String>,
    ) -> fastgate_diag::Result<()> {
        jobs::limit(share, queue_job, env);
        Ok(())
    }

    fn is_doc(&self, id: &CaseId) -> bool {
        runner::is_doc(id)
    }

    fn inherited_env(&self) -> &'static [&'static str] {
        &["CARGO_HOME", "RUSTUP_HOME", "RUSTUP_TOOLCHAIN"]
    }

    fn unexported_env(&self) -> &'static [&'static str] {
        // Package binary names may contain hyphens, and Cargo names a binary's path after it.
        &["CARGO_BIN_EXE_"]
    }

    fn pass_inputs(
        &self,
        root: &Path,
        run: &Run,
        env: &BTreeMap<String, String>,
        ask: &mut dyn FnMut(&ToolQuery) -> Result<String, String>,
    ) -> Option<Result<PassInputs, String>> {
        self.runs(run)
            .then(|| crate::pass::inputs(root, run, env, ask))
    }
}

impl Builds for Rust {
    fn placement(
        &self,
        root: &Path,
        run: &Run,
        cache: Result<&Path, &str>,
        entry: &dyn Fn(&Path) -> Result<(), String>,
    ) -> Placement {
        builds::placement(root, run, cache, entry)
    }
}
