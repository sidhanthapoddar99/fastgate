//! The Rust language as a run sees it: its runner, the memory its cases need, its compiler job
//! limit, its doctest IDs, and where Cargo's outputs go.

use crate::{builds, jobs, runner};
use fastgate_base::toolchain_files;
use fastgate_run::CaseId;
use fastgate_run::contract::{Runner, Schedule};
use fastgate_run::language::{
    Ask, Builds, CaseMemory, Language, Listed, PassInputs, Setting, ToolStart,
};
use fastgate_run::machine::Share;
use fastgate_run::placement::Placement;
use fastgate_workspace::config::{Run, RunKind};
use std::collections::BTreeMap;
use std::path::Path;

/// The Rust language, registered by the CLI.
#[derive(Default)]
pub struct Rust<'a> {
    /// How widely the run funds the target's Cargo builds beyond its own share: with the threads
    /// of the targets that wait for them.
    funding: Option<jobs::Funding>,
    builds: crate::builds::notes::Builds<'a>,
    placement: Option<Placement>,
}

impl<'a> Rust<'a> {
    pub const fn new() -> Self {
        Self::with_funding(None)
    }

    /// The language for a target whose Cargo builds the run funds as `funding` says.
    pub const fn with_funding(funding: Option<jobs::Funding>) -> Self {
        Self {
            funding,
            builds: crate::builds::notes::Builds::none(),
            placement: None,
        }
    }

    /// The same language with its notes of each build folder kept in the home folder that `share`
    /// gives.
    pub fn with_notes(
        mut self,
        share: fastgate_run::language::Folder<'a>,
        slots: builds::notes::Slots<'a>,
        extra: &'a (dyn Fn(&str) + Sync),
    ) -> Self {
        self.builds = crate::builds::notes::Builds::new(share);
        self.builds.slots = Some(slots);
        self.builds.extra = Some(extra);
        self
    }

    /// The build folder placement for this run, when already settled.
    pub fn with_placement(mut self, placement: Option<Placement>) -> Self {
        self.placement = placement;
        self
    }
}

impl Language for Rust<'_> {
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
                .funded(self.funding.clone())
                .noted(&self.builds),
        ))
    }

    fn case_memory(&self) -> Option<CaseMemory> {
        Some(CaseMemory {
            bytes: jobs::CASE_BYTES,
            what: "Rust case",
        })
    }

    fn limit_env(&self, share: &dyn Share, queue_job: bool, env: &mut BTreeMap<String, String>) {
        let part = self
            .funding
            .as_ref()
            .map_or(u32::MAX, |funding| funding.part);
        jobs::limit(share, queue_job, part, env);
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

    /// No Cargo of a run installs a toolchain, as `runner::cargo::asking_only` says.
    fn tool_start(&self, _run: &Run) -> ToolStart {
        ToolStart {
            installs: false,
            ..ToolStart::default()
        }
    }

    fn setting(&self, name: &str) -> Option<Setting> {
        let manifest = ["Cargo.toml", "Cargo.lock"].contains(&name);
        (manifest || toolchain_files::NAMES.contains(&name)).then_some(Setting::Found)
    }

    fn pass_inputs(
        &self,
        root: &Path,
        run: &Run,
        env: &BTreeMap<String, String>,
        ask: &Ask<'_>,
    ) -> Option<Result<PassInputs, String>> {
        self.listed_inputs(root, run, env, ask, None)
    }

    fn listed_inputs(
        &self,
        root: &Path,
        run: &Run,
        env: &BTreeMap<String, String>,
        ask: &Ask<'_>,
        listed: Option<&Listed<'_>>,
    ) -> Option<Result<PassInputs, String>> {
        let RunKind::Rust(_) = &run.kind else {
            return None;
        };
        Some(crate::pass::inputs_with(
            root,
            run,
            env,
            ask,
            listed,
            (&self.builds, self.placement.as_ref()),
        ))
    }

    fn refresh_builds(&self) {
        self.builds.refresh();
    }
}

impl Builds for Rust<'_> {
    fn placement(
        &self,
        root: &Path,
        run: &Run,
        cache: &Placement,
        entry: &dyn Fn(&Path) -> Result<(), String>,
    ) -> Placement {
        builds::placement(root, run, cache, entry)
    }
}
