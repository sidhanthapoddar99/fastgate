//! The Python and JavaScript tools lint runs itself, Ruff, mypy and ty in [`python`] and tsc,
//! oxlint and oxfmt in [`js`], and the one place the engine asks about them. The engine names no
//! tool: it asks these functions what a tool's command, exit codes, configs, report and checks
//! are, and a tool neither module owns gets nothing from them, so a language crate's hooks decide.

pub(crate) mod chains;
mod git_ignores;
pub mod js;
pub(crate) mod python;
#[cfg(test)]
mod report_tests;
pub mod state;
#[cfg(test)]
mod table_tests;

use crate::inputs::{Paths, Roots, snapshot::Snapshot};
use crate::parse::{Report, Warnings};
use crate::run::{Ctx, Watch, invoke};
use crate::tool::{Argv, Exit};
use fastgate_diag::findings::finding::Place;
use fastgate_diag::findings::result::{Evidence, UnitResult};
use fastgate_diag::{Diagnostic, codes::lint as code};
use fastgate_exec::process::capture::Output;
use fastgate_workspace::check::{Discovery, Tool, Unit};
use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

/// A tool's report, or why it could not be read. The outer fault is the reader's whole sentence;
/// the inner one is told with the tool's exit code.
pub(crate) type Read = Result<Result<Report, String>, String>;

/// The words before and after the project's arguments; `None` for a tool neither module owns.
pub(crate) fn command(tool: Tool) -> Option<(&'static [&'static str], &'static [&'static str])> {
    python::command(tool).or_else(|| js::command(tool))
}

/// A thread limit: the words after `tail` and the variables the process gets.
pub(crate) type ThreadLimit = (Vec<String>, Vec<(String, String)>);

/// The thread limit `n` for the tool.
pub(crate) fn thread_limit(tool: Tool, n: &str) -> ThreadLimit {
    python::thread_limit(tool, n)
        .or_else(|| js::thread_limit(tool, n))
        .unwrap_or_default()
}

/// What a nonzero exit code means; `Other` for a code the tool does not use for findings.
pub(crate) fn exit(tool: Tool, code: i32) -> Exit {
    python::exit(tool, code)
        .or_else(|| js::exit(tool, code))
        .unwrap_or(Exit::Other)
}

/// The version in the one line the tool prints for its version.
pub(crate) fn version(tool: Tool, line: &str) -> Option<&str> {
    python::version(tool, line).or_else(|| js::version(tool, line))
}

/// The warnings past which a check fails, from the tool's command or the unit's arguments.
pub(crate) fn warning_limit(tool: Tool, args: &[String]) -> Option<usize> {
    python::warning_limit(tool).or_else(|| js::warning_limit(tool, args))
}

/// The run-wide error for warnings past the limit, when the tool words it its own way.
pub(crate) fn over_limit(tool: Tool, warned: usize) -> Option<String> {
    python::over_limit(tool, warned)
}

/// Whether the tool writes its progress, inventory or findings to stderr.
pub(crate) fn reports_on_stderr(tool: Tool) -> bool {
    matches!(
        tool,
        Tool::Mypy | Tool::Ruff | Tool::Ty | Tool::Oxfmt | Tool::BunCheck
    )
}

/// Whether the tool explicitly reports an empty input, which needs no finding to agree with.
pub(crate) fn reports_empty_input(tool: Tool) -> bool {
    tool == Tool::Oxfmt
}

/// The tool's report read whole; `None` for a tool neither module owns.
pub(crate) fn report(
    tool: Tool,
    exit: Exit,
    code: i32,
    out: &Output,
    place: Place<'_>,
) -> Option<Read> {
    python::parse::report(tool, code, out, place)
        .or_else(|| js::parse::report(tool, exit, code, out, place))
}

/// The whole-unit check of a type checker that proves its own inventory; `None` for a tool the
/// engine's own whole run checks.
pub(crate) fn whole(
    unit: &Unit,
    ctx: &Ctx<'_>,
    argv: &Argv,
    paths: &Paths,
    watch: &Watch,
    result: &UnitResult,
) -> Option<invoke::Result<Evidence>> {
    match unit.tool {
        Tool::Mypy => Some(python::mypy::run(unit, ctx, argv, paths, watch, result)),
        Tool::Ty => Some(python::ty::run(unit, ctx, argv, paths, watch, result)),
        Tool::Tsc | Tool::BunCheck => Some(js::tsc::run(unit, ctx, argv, watch, result)),
        _ => None,
    }
}

/// The effective warning policy the tool prints for `first`, when it has one to print.
pub(crate) fn warning_policy(
    unit: &Unit,
    ctx: &Ctx<'_>,
    argv: &Argv,
    first: &str,
) -> invoke::Result<Warnings> {
    js::warning_policy(unit, ctx, argv, first)
}

/// Checks that the files the tool reported checking are the files it was given.
pub(crate) fn verify_reported(
    unit: &Unit,
    ctx: &Ctx<'_>,
    files: &[String],
    reported: &[String],
) -> invoke::Result<()> {
    python::verify_reported(unit, ctx, files, reported)
}

/// Whether a lister's whole output says it found no file, which is not a fault.
pub(crate) fn quiet_empty_listing(tool: Tool, stdout: &str, stderr: &str) -> bool {
    stdout.is_empty()
        && tool == Tool::Ruff
        && stderr == "warning: No Python files found under the given path(s)\n"
}

/// Whether the tool reads the project's other files besides the ones it checks, so the snapshot
/// before it starts covers them all.
pub(crate) fn reads_project_files(tool: Tool) -> bool {
    matches!(tool, Tool::Mypy | Tool::Ty)
}

/// The files that a tool opens, for a pass that rests on their content and on every other name.
#[derive(Clone, Copy, Default)]
pub struct PassReads {
    /// Whether every file of the checkout counts by content, because the tool's configs or plugins
    /// may lead it to any.
    pub every: bool,
    /// Of a tool with `every`, the endings of the files that it checks. Empty when it checks files
    /// of any kind. No key asks for this: a file of another kind may still run the tool again, and
    /// moves beside it without a word.
    pub checks: &'static [&'static str],
    /// Endings without the dot.
    pub endings: &'static [&'static str],
    /// Names it opens in any folder.
    pub names: &'static [&'static str],
    /// Whether it reads the packages in `node_modules`.
    pub node: bool,
    /// Whether it reads those of a Python environment.
    pub python: bool,
    /// Whether only the files that the unit rests on count. With no `endings`, each of them does,
    /// whatever its kind.
    pub own_files: bool,
    /// Whether it is a build, which says what else it read.
    pub builds: bool,
    /// The endings of its source files, by which a build finds more of them.
    pub sources: &'static [&'static str],
    /// Whether it leaves out what Git ignores, a file that Git lists all the same too.
    pub git_ignores: bool,
}

impl PassReads {
    /// Whether the file at `path` is of a kind that the tool opens.
    pub(crate) fn opens(&self, path: &Path) -> bool {
        let named = |part: Option<&std::ffi::OsStr>, known: &[&str]| {
            part.is_some_and(|part| known.iter().any(|name| part == *name))
        };
        let endings = if self.every {
            self.checks
        } else {
            self.endings
        };
        endings.is_empty()
            || named(path.extension(), endings)
            || named(path.file_name(), self.names)
            || self.git_ignores && named(path.file_name(), &[".gitignore", ".ignore"])
    }
}

/// What a pass of `tool` reads. `None` for a tool whose passes are not kept.
pub(crate) fn pass_reads(tool: Tool) -> Option<PassReads> {
    python::pass_reads(tool)
        .or_else(|| js::pass_reads(tool))
        .or_else(|| crate::language::of(tool)?.pass_reads(tool))
}

/// Whether a pass of `tool` is kept at all.
pub fn keeps_pass(tool: Tool) -> bool {
    pass_reads(tool).is_some()
}

/// The virtual environment whose packages the tool loads, when one of its programs or variables
/// names it.
pub(crate) use python::launch::environment_of;

/// Whether the tool checks a whole program, so a partial scope becomes the whole unit.
pub(crate) fn checks_whole_program(tool: Tool) -> bool {
    matches!(tool, Tool::Mypy | Tool::Ty) || tool.checks_typescript()
}

/// Whether the tool runs on one thread, so its lane gives it one.
pub(crate) fn single_threaded(tool: Tool) -> bool {
    tool == Tool::Mypy
}

/// Whether the tool's units share one walk of the checkout for their native candidates.
pub(crate) fn shares_project_walk(tool: Tool) -> bool {
    tool.checks_typescript()
}

/// Whether a file a native walk finds is a source the walking tool reads.
pub(crate) fn walk_source(discovery: Discovery, path: &Path) -> bool {
    match discovery {
        Discovery::ProjectFile => js::inventory::source(path),
        Discovery::Walks => python::source(path),
        _ => true,
    }
}

/// Whether a listed path is an installed library or external dependency the tool's inventory
/// holds, which never counts as project coverage. `relative` is the path within the project, or
/// `None` outside it.
pub(crate) fn skips_dependencies(tool: Tool, relative: Option<&Path>) -> bool {
    tool.checks_typescript() && relative.is_none_or(js::inventory::dependency)
}

/// Sets the variables the tool's process gets besides the thread limit.
pub(crate) fn environment(command: &mut Command, tool: Tool) {
    python::environment(command, tool);
}

/// The variables removed from every tool's environment: the tools' own, and what a shell or systemd
/// sets for each process, so that no tool sees a value that its stored pass does not hold.
pub(crate) fn removed_env() -> impl Iterator<Item = &'static str> {
    let own = python::REMOVED_ENV.iter().copied();
    own.chain(fastgate_base::env::LAUNCHER_STRIPPED_NAMES)
}

/// File and folder names that decide how these tools resolve their inputs.
pub(crate) fn resolution_names() -> impl Iterator<Item = &'static &'static str> {
    js::RESOLUTION_NAMES.iter().chain(python::RESOLUTION_NAMES)
}

/// The switch that keeps a launcher's own remarks out of the tool's output, for one that has some.
pub(crate) fn quiet_switch(launcher: &str) -> Option<&'static str> {
    python::quiet_switch(launcher)
}

/// Where a launcher keeps the tools it installed, beneath a project folder.
pub(crate) fn installed_dir(launcher: &str) -> Option<&'static str> {
    python::installed_dir(launcher).or_else(|| js::installed_dir(launcher))
}

/// The fault of a tool whose verified configs are pinned at handoff and rechecked before it
/// starts, when the tool's are.
pub(crate) fn pinned_configs(tool: Tool) -> Option<fn(&Unit) -> Box<Diagnostic>> {
    (tool == Tool::Mypy).then_some(python::launch::config_changed)
}

/// Binds the roots the tool's interpreter imports from, beside its launch inputs. `executable` is
/// `None` for a tool that fastgate never opens.
pub(crate) fn launch_roots(
    unit: &Unit,
    roots: &mut Roots,
    files: &BTreeSet<String>,
    executable: Option<&Path>,
    cwd: &Path,
) -> io::Result<()> {
    if unit.tool == Tool::Mypy {
        python::launch::observe(roots, files, executable, cwd)?;
    }
    Ok(())
}

/// The config files the tool looks for in each folder.
pub(crate) fn config_names(tool: Tool) -> &'static [&'static str] {
    python::configs::names(tool)
        .or_else(|| js::configs::names(tool))
        .unwrap_or_default()
}

/// The configs a unit reads besides the ones in its folders and the ones its options name.
pub(crate) fn tool_configs(unit: &Unit, root: &Path) -> Vec<PathBuf> {
    let mut files = python::configs::tool_configs(unit);
    files.extend(js::configs::tool_configs(unit, root));
    if pass_reads(unit.tool).is_some_and(|reads| reads.git_ignores) {
        files.extend(git_ignores::files(root));
    }
    files
}

/// The files and places that the unit's `configs` lead its tool to, for a tool that does not say
/// what it read. A pass is kept only while its key holds each of them.
pub(crate) fn led_to(unit: &Unit, root: &Path, configs: &BTreeSet<String>) -> Vec<String> {
    match unit.tool {
        Tool::Oxlint | Tool::Oxfmt => js::configs::leads::places(root, configs),
        _ => Vec::new(),
    }
}

/// Files explicitly named by the tool's options are config inputs.
pub(crate) fn named_configs(unit: &Unit, root: &Path, dirs: &BTreeSet<PathBuf>) -> Vec<PathBuf> {
    let mut args = unit.args.iter();
    let mut files = Vec::new();
    while let Some(arg) = args.next() {
        let (flag, value) = arg
            .split_once('=')
            .map_or((arg.as_str(), None), |(f, v)| (f, Some(v)));
        if !python::configs::file_option(unit.tool, flag)
            && !js::configs::file_option(unit.tool, flag)
        {
            continue;
        }
        let Some(value) = value
            .or_else(|| args.next().map(String::as_str))
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let path = unit.cwd(root).join(value);
        if python::configs::inline_config(unit.tool, value, &path) {
            continue;
        }
        files.extend(js::configs::ignore_names(unit.tool, flag, value, dirs));
        files.push(path);
    }
    files
}

/// What a unit's tool needs bound before it starts, beyond its sources and configs: the import
/// roots and namespace folders mypy's configs and sources reach, and the TypeScript project chain.
#[derive(Default)]
pub(crate) struct Native {
    pub(crate) import_paths: BTreeSet<PathBuf>,
    pub(crate) namespaces: python::mypy::Namespaces,
    pub(crate) typescript_project: BTreeSet<String>,
    pub(crate) external_candidates: Vec<PathBuf>,
}

impl Native {
    /// Reads what the unit's configs say the tool may import or write, before its candidates
    /// are checked.
    pub(crate) fn configured(
        unit: &Unit,
        ctx: &Ctx<'_>,
        configs: &BTreeSet<String>,
    ) -> invoke::Result<Self> {
        if unit.tool != Tool::Mypy {
            return Ok(Self::default());
        }
        use python::settings::MypyFault;
        let import_paths = python::settings::check_mypy(ctx.root, &unit.cwd(ctx.root), configs)
            .map_err(|fault| match fault {
                MypyFault::Report(why) => {
                    invoke::error(&code::BAD_UNIT, format!("{}: {why}", unit.name))
                }
                MypyFault::Unverified(why) => invoke::unreadable(unit, &why),
            })?;
        Ok(Self {
            import_paths,
            ..Self::default()
        })
    }

    /// Records the folders and project chain the tool resolves, once its candidates are known
    /// and `before` holds their identities.
    pub(crate) fn observe(
        &mut self,
        unit: &Unit,
        ctx: &Ctx<'_>,
        candidates: &BTreeSet<String>,
        before: &Snapshot,
    ) -> invoke::Result<()> {
        if unit.tool == Tool::Mypy {
            self.namespaces = python::mypy::Namespaces::take(
                ctx.root,
                ctx.project_files.iter().chain(candidates),
            )
            .map_err(|_| {
                invoke::unreadable(unit, "a namespace directory could not be inspected")
            })?;
        }
        if unit.tool.checks_typescript() {
            self.typescript_project = js::configs::typescript_project(
                unit,
                ctx.root,
                before,
                &mut self.external_candidates,
            )
            .map_err(|why| invoke::unreadable(unit, &why))?;
        }
        Ok(())
    }

    /// Binds the import roots the unit's configs name.
    pub(crate) fn import_roots(&self, unit: &Unit, roots: &mut Roots) -> invoke::Result<()> {
        for path in &self.import_paths {
            roots
                .import_path(path.clone())
                .map_err(|_| invoke::unreadable(unit, "a mypy import root could not be bound"))?;
        }
        Ok(())
    }
}
