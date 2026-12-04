//! Runs a unit at its pinned version and verifies that check inputs stayed unchanged.

mod by_file;
mod invoke;
mod launch;
mod mypy;
mod recipe;
mod report_budget;
pub(crate) mod rust;
mod tsc;
mod ty;
mod whole;

use crate::inputs::{self, Paths, snapshot::Snapshot};
use crate::result::UnitResult;
use crate::tool::{Argv, Mode, Tool};
use crate::unit::Unit;
use fastgate_diag::{Diagnostic, codes::lint as code};
use fastgate_process::process::capture::Session;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::{Duration, Instant};

/// What every unit of one run shares.
#[derive(Clone, Copy)]
pub struct Ctx<'a> {
    /// The project root, absolute.
    pub root: &'a Path,
    /// Every file git tracks or would add under the root, relative to it. A listed file that is
    /// gone from disk is left out of every run.
    pub project_files: &'a [String],
    /// Every tracked name, including tracked files absent from disk.
    pub tracked_files: &'a [String],
    pub mode: Mode,
    /// The cores this unit's tool may use.
    pub threads: usize,
    /// How long one tool process may run.
    pub limit: Duration,
    pub control: Control<'a>,
}

pub use fastgate_process::process::capture::WorkCheck;
pub use recipe::{RecipeCommands, recipe_commands};
pub use report_budget::ReportBudget;
pub use rust::{RustfmtEdition, RustfmtSource, clippy_target_dir};

/// The recorder cannot credit input from a previous rustc incremental session.
pub const RECORDED_CLIPPY_INCREMENTAL: (&str, &str) = ("CARGO_INCREMENTAL", "0");

/// Containment and the live machine check from an enclosing lease.
#[derive(Default, Clone, Copy)]
pub struct Control<'a> {
    pub project: Option<&'a fastgate_home::ProjectId>,
    pub session: Option<&'a Session>,
    pub before_child: Option<WorkCheck<'a>>,
    pub compiler_cpu: Option<&'a dyn fastgate_process::process::capture::CompilerCpu>,
    pub report_budget: Option<&'a ReportBudget>,
    /// Keep the inherited mask when siblings have no coordinated CPU placement.
    pub inherit_affinity: bool,
    /// The invoking command's pre-launch evidence, held through publication.
    pub publication_baseline: Option<&'a CommandBaseline>,
    /// Native-only files discovered after the command baseline, held through publication.
    pub receipts: Option<&'a inputs::receipt::FileReceipts>,
    /// A declared cache pass also accounts for runtime roots reported during the check.
    pub cache_runtime: Option<&'a RuntimeCheck<'a>>,
    /// Records every child of each unit, closed behind the narrow tracer, in shadow: what the
    /// children asked is kept beside the verdict, which it does not change.
    pub recording: Option<&'a crate::Recording>,
}

/// Both identities and per-unit membership must agree through command publication.
#[derive(PartialEq, Eq, serde::Serialize)]
pub struct CommandBaseline {
    pub identities: Snapshot,
    pub units: BTreeMap<String, BTreeSet<String>>,
}

/// A full unit or the Git paths eligible for a partial check.
#[derive(Default, Debug, Clone, Copy)]
pub enum Scope<'a> {
    #[default]
    Full,
    Changed(&'a BTreeSet<String>),
}

impl Scope<'_> {
    fn allows(&self, file: &str) -> bool {
        match self {
            Self::Full => true,
            Self::Changed(paths) => paths.contains(file),
        }
    }

    fn partial(&self) -> bool {
        matches!(self, Self::Changed(_))
    }
}

pub fn run(unit: &Unit, ctx: Ctx<'_>) -> UnitResult {
    scoped(unit, ctx, Scope::Full).unwrap_or_else(|| {
        UnitResult::new(&unit.name, unit.tool.name()).not_run(Diagnostic::error(
            &code::NO_FILES,
            format!("{}: the full unit checked no files", unit.name),
        ))
    })
}

/// A partial unit can establish that none of the changed paths is eligible.
pub(crate) fn scoped(unit: &Unit, ctx: Ctx<'_>, scope: Scope<'_>) -> Option<UnitResult> {
    let start = Instant::now();
    let _record = ctx
        .control
        .recording
        .map(|recording| recording.begin(&unit.name));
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
    let mut result =
        match normalized(unit, ctx.root) {
            Ok(unit) => run_timed(&unit, &ctx, scope),
            Err(why) => Some(UnitResult::new(&unit.name, unit.tool.name()).not_run(
                Diagnostic::error(&code::NO_FILES, format!("{}: {why}", unit.name)),
            )),
        };
    if let Some(result) = &mut result {
        result.millis = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
    }
    result
}

fn normalized(unit: &Unit, root: &Path) -> Result<Unit, String> {
    let mut unit = unit.clone();
    unit.root = inputs::normalize(&unit.root)?;
    if let Some(file) = &mut unit.project_file {
        *file = inputs::normalize(file)?;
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
    let argv = checked_args(unit, ctx)?;
    let paths = inputs::paths(unit, ctx.root, ctx.project_files)
        .map_err(|why| invoke::error(&code::NO_FILES, format!("{}: {why}", unit.name)))?;
    let watched = Watch::start(unit, ctx, &paths)?;
    let scope = watched.scope(unit.tool, scope);
    let mut result = result.clone();
    let launch = launch::Inputs::take(unit, ctx)?;
    let measured = {
        let check = launch::guard(&launch, unit, ctx, &watched);
        let guarded = Ctx {
            control: Control {
                before_child: Some(&check),
                ..ctx.control
            },
            ..*ctx
        };
        match invoke::version(unit, &guarded) {
            Err(d) => Err(d),
            Ok(version) => {
                result.version = Some(version);
                if unit.tool == Tool::Clippy {
                    rust::clippy(unit, &guarded, &watched, &result).map(Some)
                } else if unit.tool == Tool::Rustfmt {
                    rust::format(unit, &guarded, &paths, &watched, scope, &result)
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
        Ok(evidence) => evidence.map(crate::result::Evidence::finish),
        Err(d) => Some(result.clone().not_run(*d)),
    };
    match unchanged(unit, ctx, &paths, watched) {
        Ok(()) => Ok(checked),
        Err(d) => Ok(Some(checked.unwrap_or(result).not_run(*d))),
    }
}

fn checked_args(unit: &Unit, ctx: &Ctx<'_>) -> invoke::Result<Argv> {
    let mut argv = Argv::new(unit.tool, ctx.mode, ctx.threads).ok_or_else(|| {
        invoke::error(
            &code::BAD_UNIT,
            format!(
                "{}: {} has nothing to do in {:?} mode",
                unit.name,
                unit.tool.name(),
                ctx.mode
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

#[derive(Default)]
struct Watch {
    before: Snapshot,
    namespaces: mypy::Namespaces,
    candidates: BTreeMap<String, Candidate>,
    configs: BTreeSet<String>,
    typescript_project: BTreeSet<String>,
}

enum Candidate {
    Before,
    Observed,
    Gone,
}

impl Candidate {
    fn advance(self, listed: bool, has_file: bool) -> Self {
        match self {
            Self::Before if listed && has_file => Self::Observed,
            Self::Before => Self::Gone,
            terminal => terminal,
        }
    }
}

impl Watch {
    fn start(unit: &Unit, ctx: &Ctx<'_>, paths: &Paths) -> invoke::Result<Self> {
        if ctx.mode != Mode::Check {
            return Ok(Self::default());
        }
        let WatchPaths {
            candidates,
            configs,
            names,
        } = WatchPaths::of(unit, ctx.root, paths, ctx.project_files)?;
        let before = Snapshot::take(
            ctx.root,
            ctx.tracked_files.iter().chain(&names).chain(
                matches!(unit.tool, Tool::Mypy | Tool::Ty)
                    .then_some(ctx.project_files)
                    .into_iter()
                    .flatten(),
            ),
        )
        .map_err(|why| invoke::unreadable(unit, &why))?;
        if let Some(baseline) = ctx.control.publication_baseline
            && (baseline.units.get(&unit.name) != Some(&names)
                || !before.changed_since(&baseline.identities).is_empty())
        {
            return Err(invoke::error(
                &code::INPUT_CHANGED,
                format!(
                    "{}: a native input differs from the command's baseline",
                    unit.name
                ),
            ));
        }
        let mypy_paths = if unit.tool == Tool::Mypy {
            use inputs::writes::MypyFault;
            inputs::writes::check_mypy(ctx.root, &unit.cwd(ctx.root), &configs).map_err(
                |fault| match fault {
                    MypyFault::Report(why) => {
                        invoke::error(&code::BAD_UNIT, format!("{}: {why}", unit.name))
                    }
                    MypyFault::Unverified(why) => invoke::unreadable(unit, &why),
                },
            )?
        } else {
            BTreeSet::new()
        };
        if candidates.iter().any(|path| !before.has_file(path)) {
            return Err(invoke::unreadable(
                unit,
                "a native candidate went missing before launch",
            ));
        }
        let namespaces = if unit.tool == Tool::Mypy {
            mypy::Namespaces::take(ctx.root, ctx.project_files.iter().chain(&candidates)).map_err(
                |_| invoke::unreadable(unit, "a namespace directory could not be inspected"),
            )?
        } else {
            mypy::Namespaces::default()
        };
        let candidates = candidates
            .into_iter()
            .map(|name| (name, Candidate::Before))
            .collect();
        let typescript_project = if unit.tool == Tool::Tsc {
            inputs::configs::typescript_project(unit, ctx.root, &before)
                .map_err(|why| invoke::unreadable(unit, &why))?
        } else {
            BTreeSet::new()
        };
        if let Some(receipts) = ctx.control.receipts {
            let mut roots = inputs::Roots::default();
            for path in mypy_paths {
                roots.import_path(path).map_err(|_| {
                    invoke::unreadable(unit, "a mypy import root could not be bound")
                })?;
            }
            for name in &configs {
                let path = ctx.root.join(name);
                if !path.starts_with(ctx.root) && before.has_file(name) {
                    roots.entry(path);
                }
            }
            for candidate in
                inputs::configs::external_typescript_candidates(unit, ctx.root, &typescript_project)
                    .map_err(|why| invoke::unreadable(unit, &why))?
            {
                roots.candidate(candidate);
            }
            receipts
                .observe_roots(roots)
                .map_err(|_| invoke::unreadable(unit, "could not record native config roots"))?;
        }
        Ok(Self {
            before,
            namespaces,
            candidates,
            configs,
            typescript_project,
        })
    }

    fn native_source(&self, file: &str) -> bool {
        self.candidates.contains_key(file) && self.before.has_file(file)
    }

    fn require(&self, unit: &Unit, ctx: &Ctx<'_>, files: &[String]) -> invoke::Result<()> {
        if ctx.mode == Mode::Check {
            let configs = if unit.tool == Tool::Clippy {
                BTreeSet::new()
            } else {
                observed_configs(unit, ctx.root, files)?
            };
            if files.iter().any(|file| !self.before.has_file(file))
                || configs.iter().any(|config| !self.before.contains(config))
            {
                return Err(invoke::unreadable(
                    unit,
                    "a native input had no pre-launch observation",
                ));
            }
        }
        Ok(())
    }

    fn scope<'a>(&self, tool: Tool, scope: Scope<'a>) -> Scope<'a> {
        match scope {
            Scope::Changed(paths)
                if matches!(tool, Tool::Mypy | Tool::Ty | Tool::Tsc)
                    || (tool != Tool::Rustfmt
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

struct WatchPaths {
    names: BTreeSet<String>,
    candidates: BTreeSet<String>,
    configs: BTreeSet<String>,
}

impl WatchPaths {
    fn of(
        unit: &Unit,
        root: &Path,
        paths: &Paths,
        project_files: &[String],
    ) -> invoke::Result<Self> {
        let candidates = inputs::baseline::candidates(unit, root, paths)
            .map_err(|why| invoke::unreadable(unit, &why))?;
        let (configs, config_sources) = if unit.tool == Tool::Clippy {
            let (configs, sources) = inputs::rust::clippy_inputs(unit, root, project_files)
                .map_err(|why| invoke::unreadable(unit, &why))?;
            verify_configs(unit, root, &configs)?;
            (configs, sources)
        } else {
            let sources = paths
                .tree
                .iter()
                .chain(&candidates)
                .cloned()
                .collect::<Vec<_>>();
            (observed_configs(unit, root, &sources)?, sources)
        };
        let names = config_sources
            .into_iter()
            .chain(configs.iter().cloned())
            .collect();
        Ok(Self {
            names,
            candidates,
            configs,
        })
    }
}

/// Every path that needs evidence even when Git does not list it.
pub fn publication_inputs(
    unit: &Unit,
    root: &Path,
    files: &[String],
) -> invoke::Result<BTreeSet<String>> {
    publication_watch(unit, root, files).map(|watch| watch.names)
}

/// Files the native checker can see beyond its declared Git inputs.
#[derive(PartialEq, Eq)]
pub struct CacheWatch {
    pub paths: BTreeSet<String>,
    pub configs: BTreeSet<String>,
}

/// The command's stability watch and the unit-local files to add to its declared cache receipt.
pub fn cache_watch(
    unit: &Unit,
    root: &Path,
    files: &[String],
) -> invoke::Result<(BTreeSet<String>, CacheWatch)> {
    let unit = normalized(unit, root).map_err(|why| invoke::unreadable(unit, &why))?;
    let watch = publication_watch(&unit, root, files)?;
    let local = if unit.tool == Tool::Tsc {
        watch
            .configs
            .iter()
            .cloned()
            .chain(
                watch
                    .candidates
                    .into_iter()
                    .filter(|name| unit.from_root(name).is_some()),
            )
            .collect()
    } else {
        watch.names.clone()
    };
    Ok((
        watch.names,
        CacheWatch {
            paths: local,
            configs: watch.configs,
        },
    ))
}

fn publication_watch(unit: &Unit, root: &Path, files: &[String]) -> invoke::Result<WatchPaths> {
    let unit = normalized(unit, root).map_err(|why| invoke::unreadable(unit, &why))?;
    let paths = inputs::paths(&unit, root, files).map_err(|why| invoke::unreadable(&unit, &why))?;
    WatchPaths::of(&unit, root, &paths, files)
}

pub use launch::{CacheLaunch, RuntimeCheck, cache_launch};

/// Check the installed version under the same lease and launch guard used by a full check.
pub fn cache_version(unit: &Unit, ctx: Ctx<'_>) -> invoke::Result<String> {
    let _record = ctx
        .control
        .recording
        .map(|recording| recording.begin(&unit.name));
    let unit = normalized(unit, ctx.root).map_err(|why| invoke::unreadable(unit, &why))?;
    let launch = launch::Inputs::take(&unit, &ctx)?;
    let watch = Watch::default();
    let guard = launch::guard(&launch, &unit, &ctx, &watch);
    let version = invoke::version(
        &unit,
        &Ctx {
            control: Control {
                before_child: Some(&guard),
                ..ctx.control
            },
            ..ctx
        },
    );
    drop(guard);
    launch.finish(&unit, &ctx).and(version)
}

/// `Err` when a check's inputs changed while the tool ran. A fix changes them on purpose.
fn unchanged(unit: &Unit, ctx: &Ctx<'_>, paths: &Paths, watch: Watch) -> invoke::Result<()> {
    if ctx.mode != Mode::Check {
        return Ok(());
    }
    let (members, after) = inputs::baseline::final_view(ctx.root, watch.before.paths(), || {
        inputs::baseline::candidates(unit, ctx.root, paths)
    })
    .map_err(|why| invoke::error(&code::INPUT_CHANGED, format!("{}: {why}", unit.name)))?;
    if members
        .iter()
        .any(|name| !watch.candidates.contains_key(name))
    {
        return Err(invoke::error(
            &code::INPUT_CHANGED,
            format!("{}: a native input candidate appeared", unit.name),
        ));
    }
    for (name, state) in watch.candidates {
        if matches!(
            state.advance(members.contains(&name), after.has_file(&name)),
            Candidate::Gone
        ) {
            return Err(invoke::error(
                &code::INPUT_CHANGED,
                format!("{}: a native input candidate disappeared", unit.name),
            ));
        }
    }
    let changed = after.changed_since(&watch.before);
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
