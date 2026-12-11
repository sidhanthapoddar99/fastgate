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
    /// How widely the run funds the target's Cargo builds beyond its own share: with the threads
    /// of the targets that wait for them.
    funding: Option<jobs::Funding>,
}

impl Rust {
    pub const fn new() -> Self {
        Self { funding: None }
    }

    /// The language for a target whose Cargo builds the run funds as `funding` says.
    pub const fn with_funding(funding: Option<jobs::Funding>) -> Self {
        Self { funding }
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
                .funded(self.funding.clone()),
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
