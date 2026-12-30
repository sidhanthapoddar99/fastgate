//! What a language crate adds to lint for the tools it owns: their command lines, exit codes,
//! version records, pinned toolchain, config files, reports and whole checks. The CLI registers
//! each language crate once at start, so this crate names no language beside the tools it runs
//! itself, and a tool no registered language owns is one this build cannot run.

use crate::inputs::Paths;
use crate::parse::Report;
use crate::run::{Ctx, Scope, Watch, invoke};
use crate::tool::{Argv, Exit};
use crate::tools::PassReads;
use fastgate_diag::findings::finding::Place;
use fastgate_diag::findings::result::{Evidence, UnitResult};
use fastgate_exec::process::capture::Output;
use fastgate_workspace::check::{Tool, Unit};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

/// One language's tools.
pub trait Language: Sync {
    /// Whether this language runs the tool.
    fn owns(&self, tool: Tool) -> bool;

    /// The tool's words, limited to `threads`.
    fn argv(&self, tool: Tool, threads: usize) -> Argv;

    /// What a nonzero exit code means.
    fn exit(&self, tool: Tool, code: i32) -> Exit;

    /// The version in the one line the tool prints for its version, when the line is its record.
    fn version<'a>(&self, tool: Tool, line: &'a str) -> Option<&'a str>;

    /// The words before `--version`, such as a subcommand.
    fn version_words(&self, _tool: Tool) -> &'static [&'static str] {
        &[]
    }

    /// The pinned toolchain the unit's tool runs from, or why it cannot be used.
    fn toolchain(&self, unit: &Unit, root: &Path) -> invoke::Result<Box<dyn Toolchain>>;

    /// The tool's report, read whole, or why it could not be read. The outer fault is the
    /// reader's whole sentence; the inner one is told with the tool's exit code.
    fn report(
        &self,
        tool: Tool,
        out: &Output,
        place: Place<'_>,
        supplied: &[String],
    ) -> Result<Result<Report, String>, String>;

    /// The config files the unit reads for `files`, as project-root paths.
    fn configs(
        &self,
        unit: &Unit,
        root: &Path,
        files: &[String],
    ) -> Result<BTreeSet<String>, String>;

    /// Whether the tool's build tool chooses its sources, so its configs and sources are known
    /// whole before it runs, from [`Self::whole_inputs`], and native discovery adds none.
    fn whole_inputs_known(&self, _tool: Tool) -> bool {
        false
    }

    /// The configs and the project files the unit's build reads, for a tool whose inputs are
    /// known whole.
    fn whole_inputs(
        &self,
        unit: &Unit,
        root: &Path,
        project_files: &[String],
    ) -> Result<(BTreeSet<String>, Vec<String>), String>;

    /// What a pass of the tool reads. `None` for a tool whose passes are not kept.
    fn pass_reads(&self, _tool: Tool) -> Option<PassReads> {
        None
    }

    /// Whether the tool's own check decides which files a changed config reaches, so a changed
    /// config does not widen a partial check to the whole unit.
    fn scopes_configs(&self, _tool: Tool) -> bool {
        false
    }

    /// Checks the unit with the tool, its version already verified, and returns its evidence;
    /// `None` when no file was in scope.
    fn check(&self, unit: &Unit, check: Check<'_>) -> invoke::Result<Option<Evidence>>;

    /// File and folder names that decide how the language's tools resolve their inputs, bound in
    /// every ancestor of a scanned input.
    fn resolution_names(&self) -> &'static [&'static str] {
        &[]
    }

    /// Folders among the resolution names the language's tools write their own locks into, so
    /// only their identity is bound.
    fn lock_dirs(&self) -> &'static [&'static str] {
        &[]
    }
}

/// What a language's whole check of one unit is given.
#[derive(Clone, Copy)]
pub struct Check<'a> {
    pub ctx: &'a Ctx<'a>,
    pub paths: &'a Paths,
    pub watch: &'a Watch,
    pub scope: Scope<'a>,
    pub result: &'a UnitResult,
}

/// A pinned toolchain a tool runs from.
pub trait Toolchain {
    /// The installed program of `tool`.
    fn program(&self, tool: Tool) -> PathBuf;

    /// The installed files the tool's launch reads, bound before it starts.
    fn files(&self, tool: Tool) -> Vec<PathBuf>;

    /// Points the command at the toolchain.
    fn apply(&self, command: &mut Command);
}

static LANGUAGES: OnceLock<Vec<&'static dyn Language>> = OnceLock::new();

/// Registers the build's languages. The first registration stands for the whole process, so
/// every unit of every run sees the same tools.
pub fn register(languages: Vec<&'static dyn Language>) {
    let _ = LANGUAGES.set(languages);
}

/// The registered language that runs the tool.
pub fn of(tool: Tool) -> Option<&'static dyn Language> {
    all().find(|language| language.owns(tool))
}

pub(crate) fn all() -> impl Iterator<Item = &'static dyn Language> {
    LANGUAGES.get().into_iter().flatten().copied()
}

/// The pinned toolchain of the unit's tool, when a language owns it.
pub(crate) fn toolchain(unit: &Unit, root: &Path) -> invoke::Result<Option<Box<dyn Toolchain>>> {
    of(unit.tool)
        .map(|language| language.toolchain(unit, root))
        .transpose()
}
