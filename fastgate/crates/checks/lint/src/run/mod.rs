//! Runs a unit at its pinned version and verifies that check inputs stayed unchanged.

mod basis;
mod build_dir;
mod build_reads;
pub mod by_file;
pub mod folders;
pub mod invoke;
pub(crate) mod launch;
pub(crate) mod loose;
mod publication;
mod report_budget;
mod skip_hint;
pub(crate) mod whole;

use crate::inputs::receipt::FileReceipt;
use crate::inputs::{self, Paths, snapshot::Snapshot};
use crate::tool::Argv;
use fastgate_diag::findings::result::UnitResult;
use fastgate_diag::{Diagnostic, codes::lint as code};
use fastgate_exec::process::capture::Session;
use fastgate_workspace::check::{Tool, Unit};
use fastgate_workspace::config::TestProfile;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// What every unit of one run shares.
#[derive(Clone, Copy)]
pub struct Ctx<'a> {
    /// The project root, absolute.
    pub root: &'a Path,
    /// Every file git tracks or would add under the root, relative to it. A listed file that is
    /// gone from disk is left out of every run.
    pub project_files: &'a [String],
    /// The cores this unit's tool may use.
    pub threads: usize,
    /// How long one tool process may run.
    pub limit: Duration,
    pub control: Control<'a>,
}

pub use basis::{Basis, basis};
pub use build_dir::{BuildDirFault, CheckoutDir, keyed};
pub(crate) use build_dir::{build_dir, located, unique, unit_folder};
pub use build_reads::BuildReads;
use fastgate_exec::process::capture::WorkCheck;
pub use launch::Unseen;
pub use loose::{Loose, has_loose_candidates};
pub use report_budget::{ReportBudget, ReportLimits};

/// The launcher and the tool of one launch, by the files they were found at.
#[derive(Clone, Copy)]
pub struct Bound<'a> {
    pub launcher: Option<&'a Path>,
    pub tool: &'a Path,
    /// The search path every call gets instead of the one other tools get.
    pub search: Option<&'a OsStr>,
}

/// Containment and the live machine check from an enclosing lease.
#[derive(Default, Clone, Copy)]
pub struct Control<'a> {
    /// The invoking command's open home, shared by units that need a build folder.
    pub home: Option<&'a fastgate_store::Home>,
    pub project: Option<&'a fastgate_store::ProjectId>,
    pub session: Option<&'a Session>,
    pub before_child: Option<WorkCheck<'a>>,
    /// The jobserver of a compiler that can change width after launch.
    pub jobs: Option<&'a Path>,
    /// What each unit's native reports may hold. Each unit gets its own allowance under them.
    pub report_limits: Option<ReportLimits>,
    /// The running unit's own allowance, which [`scoped`] makes from `report_limits`.
    pub report_budget: Option<&'a ReportBudget>,
    /// The words in front of the unit's tool, such as those that lower its priority.
    pub front: &'a [String],
    /// The files that every call of the running unit's tool starts, found once with its inputs.
    pub bound: Option<Bound<'a>>,
    /// The invoking command's pre-launch evidence, held through publication.
    pub publication_baseline: Option<&'a CommandBaseline>,
    /// Native-only files discovered after the command baseline, held through publication.
    pub receipts: Option<&'a inputs::receipt::FileReceipts>,
    /// Where a tool that is a build says what it read, when a pass may rest on it.
    pub build_reads: Option<&'a BuildReads>,
    /// Where a tool that is a build may build inside the checkout, by the folder of the workspace
    /// it checks. A scan of the checkout passes these folders by.
    pub build_folders: Option<&'a BTreeMap<PathBuf, BuildFolder>>,
    /// In strict mode only these inherited variables reach the tool.
    pub strict: Option<&'a BTreeMap<String, String>>,
    /// Project-level `variables.keep`, so native checks strip any variable kept only for a boundary.
    pub pass_env: &'a [String],
    /// Project-level `variables.remove`.
    pub strip_session_env: &'a [String],
    /// Context for deciding whether an ignored `Discovery::ProjectFile` candidate is loose.
    pub loose: Loose<'a>,
}

/// A folder that a tool shares with the tests of the workspace it checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildFolder {
    pub path: PathBuf,
    /// Where the tests' build starts, and fastgate's settings of its profile when it has one way.
    pub tests: Option<(PathBuf, TestProfile)>,
}

/// Both identities and per-unit membership must agree through command publication.
#[derive(PartialEq, Eq, serde::Serialize)]
pub struct CommandBaseline {
    pub identities: Snapshot,
    pub units: BTreeMap<String, BTreeSet<String>>,
    /// Those names of each unit that are its config files.
    pub configs: BTreeMap<String, BTreeSet<String>>,
}

/// Whether a language owns the tool and knows its inputs whole before it runs.
pub(crate) fn whole_inputs_known(tool: Tool) -> bool {
    crate::language::of(tool).is_some_and(|language| language.whole_inputs_known(tool))
}

/// A full unit or the Git paths eligible for a partial check.
#[derive(Default, Debug, Clone, Copy)]
pub enum Scope<'a> {
    #[default]
    Full,
    Changed(&'a BTreeSet<String>),
}

impl Scope<'_> {
    /// Whether the scope reaches the file.
    pub fn allows(&self, file: &str) -> bool {
        match self {
            Self::Full => true,
            Self::Changed(paths) => paths.contains(file),
        }
    }

    /// Whether the scope is narrower than the whole unit.
    pub fn partial(&self) -> bool {
        matches!(self, Self::Changed(_))
    }
}

/// A partial unit can establish that none of the changed paths is eligible.
pub(crate) fn scoped(unit: &Unit, ctx: Ctx<'_>, scope: Scope<'_>) -> Option<UnitResult> {
    let start = Instant::now();
    if let Some(fault) = unit.validate().into_iter().next() {
        let code = if fault.key == "version" {
            &code::TOOL_VERSION
        } else {
            &code::BAD_UNIT
        };
        return Some(
            UnitResult::new(&unit.name, unit.tool.name()).not_run(Diagnostic::error(
                code,
                format!("{}: {}", unit.name, fault.reason),
            )),
        );
    }
    let budget = ctx.control.report_limits.map(ReportBudget::new);
    let ctx = Ctx {
        control: Control {
            report_budget: budget.as_ref(),
            ..ctx.control
        },
        ..ctx
    };
    let mut result =
        match normalized(unit, ctx.root) {
            Ok(unit) => run_timed(&unit, &ctx, scope),
            Err(why) => Some(UnitResult::new(&unit.name, unit.tool.name()).not_run(
                Diagnostic::error(&code::NO_FILES, format!("{}: {why}", unit.name)),
            )),
        };
    if let Some(result) = &mut result {
        result.millis = fastgate_base::time::millis(start.elapsed());
    }
    result
}

fn normalized(unit: &Unit, root: &Path) -> Result<Unit, String> {
    let mut unit = unit.clone();
    unit.root = fastgate_workspace::check::paths::normalize(&unit.root)?;
    if let Some(file) = &mut unit.project_file {
        *file = fastgate_workspace::check::paths::normalize(file)?;
    }
    inputs::working_dir(&unit, root)?;
    Ok(unit)
}

fn run_timed(unit: &Unit, ctx: &Ctx<'_>, scope: Scope<'_>) -> Option<UnitResult> {
    let result = UnitResult::new(&unit.name, unit.tool.name());
    match checked(unit, ctx, scope, &result) {
        Ok(measured) => measured,
        Err(d) => Some(result.clone().not_run(*d)),
    }
}

fn checked(
    unit: &Unit,
    ctx: &Ctx<'_>,
    scope: Scope<'_>,
    result: &UnitResult,
) -> invoke::Result<Option<UnitResult>> {
    let mut argv = checked_args(unit, ctx)?;
    let paths = inputs::paths(unit, ctx.root, ctx.project_files)
        .map_err(|why| invoke::error(&code::NO_FILES, format!("{}: {why}", unit.name)))?;
    let watched = Watch::start(unit, ctx, &paths)?;
    let scope = watched.scope(unit.tool, scope);
    let mut result = result.clone();
    let toolchain = crate::language::toolchain(unit, ctx.root)?;
    let launch = launch::Inputs::take(unit, ctx, toolchain.as_deref())?;
    let mut state = None;
    let measured = {
        let check = launch::guard(&launch, unit, ctx, &watched);
        let guarded = Ctx {
            control: Control {
                before_child: Some(&check),
                bound: Some(launch.bound()),
                ..ctx.control
            },
            ..*ctx
        };
        match invoke::version(unit, &guarded, &launch, toolchain.as_deref()) {
            Err(d) => Err(d),
            Ok(version) => {
                // The state is taken once the version is known, which its mark binds.
                let taken =
                    crate::tools::state::take(unit, &guarded, &watched, &mut argv, &version);
                result.version = Some(version);
                if let Err(d) = taken.map(|taken| state = taken) {
                    Err(d)
                } else if let Some(language) = crate::language::of(unit.tool) {
                    let check = crate::language::Check {
                        ctx: &guarded,
                        paths: &paths,
                        watch: &watched,
                        scope,
                        result: &result,
                    };
                    language.check(unit, check)
                } else if unit.tool.formats() {
                    by_file::run(unit, &guarded, &argv, &paths, scope, &result)
                } else {
                    whole::run(unit, &guarded, &argv, &paths, &watched, scope, &result)
                }
            }
        }
    };
    let measured = launch.finish(unit, ctx).and(measured);
    let checked = match measured {
        Ok(evidence) => evidence.map(|mut evidence| {
            evidence.witness(crate::tools::led_to(unit, ctx.root, &watched.configs));
            evidence.finish()
        }),
        Err(d) => Some(result.clone().not_run(*d)),
    };
    let checked = match unchanged(unit, ctx, &paths, watched) {
        Ok(()) => checked,
        Err(d) => Some(checked.unwrap_or(result).not_run(*d)),
    };
    if let (Some(state), Some(result)) = (state, &checked) {
        state.settle(unit, ctx, result.status(), result.input_witness());
    }
    Ok(checked)
}

/// The unit's words, with its project file.
pub fn checked_args(unit: &Unit, ctx: &Ctx<'_>) -> invoke::Result<Argv> {
    let mut argv = Argv::new(unit.tool, ctx.threads).ok_or_else(|| {
        invoke::error(
            &code::BAD_UNIT,
            format!(
                "{}: {} has nothing to do in Check mode",
                unit.name,
                unit.tool.name()
            ),
        )
    })?;
    if let Some(file) = &unit.project_file {
        let file = unit.cwd(ctx.root).join(file);
        let Some(file) = file.to_str() else {
            return Err(invoke::error(
                &code::BAD_UNIT,
                format!("{}: project-file is not UTF-8", unit.name),
            ));
        };
        argv.head.extend(["--project".into(), file.to_owned()]);
    }
    Ok(argv)
}

/// What a check saw of its inputs before its tool started, so a change while it ran is caught.
#[derive(Default)]
pub struct Watch {
    pub(crate) before: Snapshot,
    links: Option<FileReceipt>,
    candidates: BTreeSet<String>,
    pub(crate) configs: BTreeSet<String>,
    /// What the unit's tool itself needs bound before it starts.
    pub(crate) native: crate::tools::Native,
}

impl Watch {
    fn start(unit: &Unit, ctx: &Ctx<'_>, paths: &Paths) -> invoke::Result<Self> {
        let loose = Loose::from_unit(ctx.project_files, &ctx.control);
        let WatchPaths {
            candidates,
            configs,
            names,
        } = WatchPaths::of(unit, ctx.root, paths, ctx.project_files, Some(loose))?;
        // A unit watches only what it names, or every project file when its tool reads them all.
        // The command's baseline holds every tracked file, and the command compares them all again
        // after its last unit, so an edit elsewhere still stops its verdict.
        let every = crate::tools::reads_project_files(unit.tool).then_some(ctx.project_files);
        let before = Snapshot::take(ctx.root, names.iter().chain(every.into_iter().flatten()))
            .map_err(|why| invoke::unreadable(unit, &why))?;
        if let Some(baseline) = ctx.control.publication_baseline
            && !loose::baseline_matches(baseline, unit, &configs, &names, &before, &loose)
        {
            return Err(invoke::error(
                &code::INPUT_CHANGED,
                format!(
                    "{}: a native input differs from the command's baseline",
                    unit.name
                ),
            ));
        }
        let mut native = crate::tools::Native::configured(unit, ctx, &configs)?;
        if candidates.iter().any(|path| {
            !before.has_file(path)
                && !loose.is_loose(
                    path,
                    ctx.control.publication_baseline,
                    Some((unit, &configs)),
                )
        }) {
            return Err(invoke::unreadable(
                unit,
                "a native candidate went missing before launch",
            ));
        }
        native.observe(unit, ctx, &candidates, &before)?;
        let links = paths
            .link_receipt(ctx.root)
            .map_err(|why| invoke::unreadable(unit, &why))?;
        let mut watch = Self {
            links,
            before,
            candidates,
            configs,
            native,
        };
        watch.observe_roots(unit, ctx)?;
        Ok(watch)
    }

    fn observe_roots(&mut self, unit: &Unit, ctx: &Ctx<'_>) -> invoke::Result<()> {
        if let Some(receipts) = ctx.control.receipts {
            let mut roots = inputs::Roots::default();
            self.native.import_roots(unit, &mut roots)?;
            for name in &self.configs {
                let path = ctx.root.join(name);
                if !path.starts_with(ctx.root) && self.before.has_file(name) {
                    roots.entry(path);
                }
            }
            for path in self.native.external_candidates.drain(..) {
                roots.candidate(path);
            }
            receipts
                .observe_roots(roots)
                .map_err(|_| invoke::unreadable(unit, "could not record native config roots"))?;
        }
        Ok(())
    }

    /// Git names a linked folder, never the files a tool reports below it. Those names stay
    /// in coverage so a pass cannot be stored for an input that its key does not hold.
    pub(crate) fn require_sources(
        &self,
        unit: &Unit,
        ctx: &Ctx<'_>,
        paths: &Paths,
        files: &[String],
    ) -> invoke::Result<()> {
        if paths.folders.is_empty() {
            return self.require(unit, ctx, files);
        }
        let plain: Vec<_> = files
            .iter()
            .filter(|file| !paths.through_folder(file))
            .cloned()
            .collect();
        self.require(unit, ctx, &plain)
    }

    pub(crate) fn native_source(&self, paths: &Paths, file: &str) -> bool {
        paths
            .tree
            .binary_search_by(|path| path.as_str().cmp(file))
            .is_ok()
            || paths.through_folder(file)
            || self.candidates.contains(file) && self.before.has_file(file)
    }

    /// `Err` when a file the tool read, or a config it reads for them, was not seen before it
    /// started: by the unit, or by the command's baseline, which the command compares again after
    /// its last unit.
    pub fn require(&self, unit: &Unit, ctx: &Ctx<'_>, files: &[String]) -> invoke::Result<()> {
        let loose = Loose::from_unit(ctx.project_files, &ctx.control);
        let is_loose = |file: &str| {
            loose.is_loose(
                file,
                ctx.control.publication_baseline,
                Some((unit, &self.configs)),
            )
        };
        let configs = if whole_inputs_known(unit.tool) {
            BTreeSet::new()
        } else {
            let config_files: Vec<String> = files
                .iter()
                .filter(|file| !is_loose(file))
                .cloned()
                .collect();
            observed_configs(unit, ctx.root, &config_files)?
        };
        let baseline = ctx
            .control
            .publication_baseline
            .map(|seen| &seen.identities);
        let file = |file: &String| {
            self.before.has_file(file)
                || baseline.is_some_and(|seen| seen.has_file(file))
                || is_loose(file)
        };
        let config = |config: &String| {
            self.before.contains(config) || baseline.is_some_and(|seen| seen.contains(config))
        };
        if let Some(missing) = files.iter().find(|path| !file(path)) {
            return Err(invoke::unreadable(
                unit,
                &format!("a native input had no pre-launch observation: `{missing}`"),
            ));
        }
        if !configs.iter().all(config) {
            return Err(invoke::unreadable(
                unit,
                "a native input had no pre-launch observation",
            ));
        }
        Ok(())
    }

    fn scope<'a>(&self, tool: Tool, scope: Scope<'a>) -> Scope<'a> {
        match scope {
            Scope::Changed(paths)
                if crate::tools::checks_whole_program(tool)
                    || (!crate::language::of(tool)
                        .is_some_and(|language| language.scopes_configs(tool))
                        && self.configs.iter().any(|file| paths.contains(file))) =>
            {
                Scope::Full
            }
            _ => scope,
        }
    }
}

fn observed_configs(
    unit: &Unit,
    root: &Path,
    files: &[String],
) -> invoke::Result<BTreeSet<String>> {
    let configs = inputs::configs::resolve(unit, root, files)
        .map_err(|why| invoke::unreadable(unit, &why))?;
    verify_configs(unit, root, &configs)?;
    Ok(configs)
}

fn verify_configs(unit: &Unit, root: &Path, configs: &BTreeSet<String>) -> invoke::Result<()> {
    inputs::snapshot::check_configs(root, configs).map_err(|why| invoke::unreadable(unit, &why))
}

pub use publication::PublicationInputs;
use publication::WatchPaths;

/// `Err` when a check's inputs changed while the tool ran.
fn unchanged(unit: &Unit, ctx: &Ctx<'_>, paths: &Paths, watch: Watch) -> invoke::Result<()> {
    if let Some(links) = watch.links {
        let changed = |why| invoke::error(&code::INPUT_CHANGED, format!("{}: {why}", unit.name));
        links.verify().map_err(changed)?;
        if let Some(receipts) = ctx.control.receipts {
            receipts.add(links).map_err(changed)?;
        }
    }
    let loose = Loose::from_unit(ctx.project_files, &ctx.control);
    let skip = |path: &str| {
        loose.is_loose(
            path,
            ctx.control.publication_baseline,
            Some((unit, &watch.configs)),
        )
    };
    let (members, after) = inputs::baseline::final_view_ignoring(
        ctx.root,
        watch.before.paths(),
        || inputs::baseline::candidates(unit, ctx.root, paths),
        skip,
    )
    .map_err(|why| invoke::error(&code::INPUT_CHANGED, format!("{}: {why}", unit.name)))?;
    if members.difference(&watch.candidates).any(|p| !skip(p)) {
        return Err(invoke::error(
            &code::INPUT_CHANGED,
            format!("{}: a native input candidate appeared", unit.name),
        ));
    }
    let disappeared =
        |name: &String| (!members.contains(name) || !after.has_file(name)) && !skip(name);
    if watch.candidates.iter().any(disappeared) {
        return Err(invoke::error(
            &code::INPUT_CHANGED,
            format!("{}: a native input candidate disappeared", unit.name),
        ));
    }
    let changed: Vec<_> = after
        .changed_since(&watch.before)
        .into_iter()
        .filter(|path| !skip(path))
        .collect();
    let Some(first) = changed.first() else {
        return Ok(());
    };
    let why = format!(
        "{}: {} file(s) changed while {} checked them, first `{first}`",
        unit.name,
        changed.len(),
        unit.tool.name()
    );
    Err(invoke::error(&code::INPUT_CHANGED, why))
}
