//! Runs a unit at its pinned version and verifies that check inputs stayed unchanged.

mod by_file;
mod invoke;
mod mypy;
mod whole;

use crate::inputs::{self, snapshot::Snapshot};
use crate::result::UnitResult;
use crate::tool::{Argv, Mode, Tool, refused};
use crate::unit::Unit;
use fast_gate_diag::{Diagnostic, codes::lint as code};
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
    let mut watched = match Watch::start(unit, ctx, &paths.tree) {
        Ok(watch) => watch,
        Err(d) => return result.not_run(*d),
    };
    let version = match invoke::version(unit, ctx) {
        Ok(v) => v,
        Err(d) => return watched.verify(unit, ctx, result.not_run(*d)),
    };
    result.version = Some(version);
    let result = if unit.tool.formats() {
        by_file::run(unit, ctx, &argv, &paths, result)
    } else {
        whole::run(unit, ctx, &argv, &paths, &mut watched, result)
    };
    watched.verify(unit, ctx, result)
}

fn checked_args(unit: &Unit, ctx: &Ctx<'_>) -> invoke::Result<Argv> {
    let argv = Argv::new(unit.tool, ctx.mode, ctx.threads).ok_or_else(|| {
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
    let launcher_args = unit.launcher.get(1..).unwrap_or_default();
    if let Some(why) = refused(unit.tool, &unit.args).or_else(|| refused(unit.tool, launcher_args))
    {
        return Err(invoke::error(
            &code::BAD_UNIT,
            format!("{}: {why}", unit.name),
        ));
    }
    Ok(argv)
}

struct Watch(Snapshot);

impl Watch {
    fn start(unit: &Unit, ctx: &Ctx<'_>, files: &[String]) -> invoke::Result<Self> {
        if ctx.mode != Mode::Check {
            return Ok(Self(Snapshot::default()));
        }
        let configs = observed_configs(unit, ctx, files)?;
        let paths: Vec<String> = ctx
            .tracked_files
            .iter()
            .chain(files)
            .chain(&configs)
            .cloned()
            .collect();
        let before = snapshot(unit, ctx, &paths)?;
        if unit.tool == Tool::Mypy {
            inputs::writes::check_mypy(ctx.root, &configs)
                .map_err(|why| invoke::error(&code::BAD_UNIT, format!("{}: {why}", unit.name)))?;
        }
        Ok(Self(before))
    }

    fn extend(&mut self, unit: &Unit, ctx: &Ctx<'_>, files: &[String]) -> invoke::Result<()> {
        if ctx.mode == Mode::Check {
            let configs = observed_configs(unit, ctx, files)?;
            self.0
                .extend(ctx.root, files.iter().chain(&configs).cloned())
                .map_err(|why| invoke::unreadable(unit, &why))?;
        }
        Ok(())
    }

    fn verify(self, unit: &Unit, ctx: &Ctx<'_>, result: UnitResult) -> UnitResult {
        match unchanged(unit, ctx, &self.0) {
            Ok(()) => result,
            Err(d) => result.not_run(*d),
        }
    }
}

fn observed_configs(
    unit: &Unit,
    ctx: &Ctx<'_>,
    files: &[String],
) -> invoke::Result<std::collections::BTreeSet<String>> {
    let configs = inputs::configs::resolve(unit, ctx.root, files);
    inputs::snapshot::check_configs(ctx.root, &configs)
        .map_err(|why| invoke::unreadable(unit, &why))?;
    Ok(configs)
}

/// Every input as it is before the tool runs, or `Err` when one cannot be read, because a change
/// to it could then not be seen.
fn snapshot(unit: &Unit, ctx: &Ctx<'_>, watched: &[String]) -> invoke::Result<Snapshot> {
    Snapshot::take(ctx.root, watched).map_err(|why| {
        Box::new(Diagnostic::error(
            &code::TOOL_OUTPUT,
            format!("{}: {why}", unit.name),
        ))
    })
}

/// `Err` when a check's inputs changed while the tool ran. A fix changes them on purpose.
fn unchanged(unit: &Unit, ctx: &Ctx<'_>, before: &Snapshot) -> invoke::Result<()> {
    if ctx.mode != Mode::Check {
        return Ok(());
    }
    let after = Snapshot::take(ctx.root, before.paths())
        .map_err(|why| invoke::error(&code::INPUT_CHANGED, format!("{}: {why}", unit.name)))?;
    let changed = after.changed_since(before);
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
