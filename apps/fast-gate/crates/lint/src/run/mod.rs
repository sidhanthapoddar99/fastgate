//! Runs a unit at its pinned version and verifies that check inputs stayed unchanged.

mod by_file;
mod invoke;
mod mypy;
mod whole;

use crate::inputs::{self, Paths, snapshot::Snapshot};
use crate::result::UnitResult;
use crate::tool::{Argv, Mode, Tool, refused_launcher, refused_unit_args};
use crate::unit::Unit;
use fast_gate_diag::{Diagnostic, codes::lint as code};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::{Duration, Instant};

/// What every unit of one run shares.
#[derive(Debug, Clone, Copy)]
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
}

pub fn run(unit: &Unit, ctx: Ctx<'_>) -> UnitResult {
    let start = Instant::now();
    let mut result = match normalized(unit, ctx.root) {
        Ok(unit) => run_timed(&unit, &ctx),
        Err(why) => UnitResult::new(&unit.name, unit.tool.name()).not_run(Diagnostic::error(
            &code::NO_FILES,
            format!("{}: {why}", unit.name),
        )),
    };
    result.millis = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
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

fn run_timed(unit: &Unit, ctx: &Ctx<'_>) -> UnitResult {
    let mut result = UnitResult::new(&unit.name, unit.tool.name());
    let argv = match checked_args(unit, ctx) {
        Ok(argv) => argv,
        Err(d) => return result.not_run(*d),
    };
    let paths = match inputs::paths(unit, ctx.root, ctx.project_files) {
        Ok(p) => p,
        Err(why) => {
            return result.not_run(Diagnostic::error(
                &code::NO_FILES,
                format!("{}: {why}", unit.name),
            ));
        }
    };
    let watched = match Watch::start(unit, ctx, &paths) {
        Ok(watch) => watch,
        Err(d) => return result.not_run(*d),
    };
    let version = match invoke::version(unit, ctx) {
        Ok(v) => v,
        Err(d) => return watched.verify(unit, ctx, &paths, result.not_run(*d)),
    };
    result.version = Some(version);
    let result = if unit.tool.formats() {
        by_file::run(unit, ctx, &argv, &paths, result)
    } else {
        whole::run(unit, ctx, &argv, &paths, &watched, result)
    };
    watched.verify(unit, ctx, &paths, result)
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
        if unit.tool != Tool::Tsc || file.is_empty() {
            return Err(invoke::error(
                &code::BAD_UNIT,
                format!(
                    "{}: project-file must name a TypeScript config file",
                    unit.name
                ),
            ));
        }
        let file = unit.cwd(ctx.root).join(file);
        let Some(file) = file.to_str() else {
            return Err(invoke::error(
                &code::BAD_UNIT,
                format!("{}: project-file is not UTF-8", unit.name),
            ));
        };
        argv.head.extend(["--project".into(), file.to_owned()]);
    }
    if let Some(why) = refused_unit_args(unit.tool, &unit.args)
        .or_else(|| refused_launcher(unit.tool, &unit.launcher))
        .or_else(|| {
            unit.executable.as_deref().and_then(|path| {
                (path.starts_with('-')
                    || Path::new(path)
                        .file_name()
                        .is_none_or(|name| name != unit.tool.name()))
                .then(|| "executable path must end with the tool name".into())
            })
        })
    {
        return Err(invoke::error(
            &code::BAD_UNIT,
            format!("{}: {why}", unit.name),
        ));
    }
    Ok(argv)
}

#[derive(Default)]
struct Watch {
    before: Snapshot,
    namespaces: mypy::Namespaces,
    candidates: BTreeMap<String, Candidate>,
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
        let candidates = inputs::baseline::candidates(unit, ctx.root, paths)
            .map_err(|why| invoke::unreadable(unit, &why))?;
        let config_sources: Vec<_> = paths.tree.iter().chain(&candidates).cloned().collect();
        let configs = observed_configs(unit, ctx, &config_sources)?;
        let mypy_project_files = (unit.tool == Tool::Mypy).then_some(ctx.project_files);
        let names = ctx
            .tracked_files
            .iter()
            .chain(&paths.tree)
            .chain(&configs)
            .chain(&candidates)
            .chain(mypy_project_files.into_iter().flatten());
        let before =
            Snapshot::take(ctx.root, names).map_err(|why| invoke::unreadable(unit, &why))?;
        if unit.tool == Tool::Mypy {
            inputs::writes::check_mypy(ctx.root, &configs)
                .map_err(|why| invoke::error(&code::BAD_UNIT, format!("{}: {why}", unit.name)))?;
        }
        if candidates.iter().any(|path| !before.has_file(path)) {
            return Err(invoke::unreadable(
                unit,
                "a native candidate went missing before launch",
            ));
        }
        let candidates = candidates
            .into_iter()
            .map(|name| (name, Candidate::Before))
            .collect();
        let namespaces = if unit.tool == Tool::Mypy {
            mypy::Namespaces::take(ctx.root, ctx.project_files).map_err(|_| {
                invoke::unreadable(unit, "a namespace directory could not be inspected")
            })?
        } else {
            mypy::Namespaces::default()
        };
        Ok(Self {
            before,
            namespaces,
            candidates,
        })
    }

    fn require(&self, unit: &Unit, ctx: &Ctx<'_>, files: &[String]) -> invoke::Result<()> {
        if ctx.mode == Mode::Check {
            let configs = observed_configs(unit, ctx, files)?;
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

    fn verify(self, unit: &Unit, ctx: &Ctx<'_>, paths: &Paths, result: UnitResult) -> UnitResult {
        match unchanged(unit, ctx, paths, self) {
            Ok(()) => result,
            Err(d) => result.not_run(*d),
        }
    }
}

fn observed_configs(
    unit: &Unit,
    ctx: &Ctx<'_>,
    files: &[String],
) -> invoke::Result<BTreeSet<String>> {
    let configs = inputs::configs::resolve(unit, ctx.root, files)
        .map_err(|why| invoke::unreadable(unit, &why))?;
    inputs::snapshot::check_configs(ctx.root, &configs)
        .map_err(|why| invoke::unreadable(unit, &why))?;
    Ok(configs)
}

/// `Err` when a check's inputs changed while the tool ran. A fix changes them on purpose.
fn unchanged(unit: &Unit, ctx: &Ctx<'_>, paths: &Paths, watch: Watch) -> invoke::Result<()> {
    if ctx.mode != Mode::Check {
        return Ok(());
    }
    let after = Snapshot::take(ctx.root, watch.before.paths())
        .map_err(|why| invoke::error(&code::INPUT_CHANGED, format!("{}: {why}", unit.name)))?;
    let members = inputs::baseline::candidates(unit, ctx.root, paths)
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
