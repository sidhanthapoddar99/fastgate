//! Runs one unit. In order: refuses a mode the tool cannot do and an argument fast-gate keeps for
//! itself; reads the tool's version and refuses one other than the pin, even when the cache could
//! answer; resolves the unit's paths, each of which must hold a file; then runs the unit whole or
//! file by file, as its tool's caching allows. A check takes a snapshot of every input before the
//! tool runs and after, and a change means the answer is not trusted or kept.
//!
//! Every way out goes through [`UnitResult::judged`], and only a run that recorded its evidence
//! with [`UnitResult::complete`] can pass.

mod by_file;
mod invoke;
mod key;
mod whole;

use crate::inputs::{self, snapshot::Snapshot};
use crate::result::UnitResult;
use crate::tool::{Argv, Caching, Mode, refused};
use crate::unit::Unit;
use fast_gate_diag::{Diagnostic, codes::lint as code};
use fast_gate_findings::Cache;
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
    /// `None` runs every file, as with `--no-cache`.
    pub cache: Option<&'a Cache>,
    pub mode: Mode,
    /// The cores this unit's tool may use.
    pub threads: usize,
    /// How long one tool process may run.
    pub limit: Duration,
}

pub fn run(unit: &Unit, ctx: Ctx<'_>) -> UnitResult {
    let start = Instant::now();
    let mut result = run_timed(unit, &ctx);
    result.millis = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
    result.judged()
}

fn run_timed(unit: &Unit, ctx: &Ctx<'_>) -> UnitResult {
    let mut result = UnitResult::new(&unit.name, unit.tool.name());
    let Some(argv) = Argv::new(unit.tool, ctx.mode, ctx.threads) else {
        let why = format!(
            "{}: {} has nothing to do in {:?} mode",
            unit.name,
            unit.tool.name(),
            ctx.mode
        );
        return result.not_run(Diagnostic::error(&code::BAD_UNIT, why));
    };
    if let Some(why) = refused(unit.tool, &unit.args) {
        return result.not_run(Diagnostic::error(
            &code::BAD_UNIT,
            format!("{}: {why}", unit.name),
        ));
    }
    let version = match invoke::version(unit, ctx) {
        Ok(v) => v,
        Err(d) => return result.not_run(*d),
    };
    result.version = Some(version.clone());
    let paths = match inputs::paths(unit, ctx.root, ctx.project_files) {
        Ok(p) => p,
        Err(why) => {
            return result.not_run(Diagnostic::error(
                &code::NO_FILES,
                format!("{}: {why}", unit.name),
            ));
        }
    };
    match unit.tool.caching() {
        Caching::PerFile => by_file::run(unit, ctx, &version, &argv, &paths, result),
        Caching::PerUnit | Caching::None => whole::run(unit, ctx, &version, &argv, &paths, result),
    }
}

/// The cache a run may use: none outside a check, for a tool whose answer is never kept, or when
/// a config makes the tool read files fast-gate cannot name, which is a warning.
fn cache_for<'a>(
    unit: &Unit,
    ctx: &Ctx<'a>,
    uncached: Option<&str>,
    problems: &mut Vec<Diagnostic>,
) -> Option<&'a Cache> {
    if !whole::keeps(unit, ctx.mode) {
        return None;
    }
    let cache = ctx.cache?;
    match uncached {
        Some(why) => {
            problems.push(Diagnostic::warning(
                &code::CACHE,
                format!("{}: not cached, because {why}", unit.name),
            ));
            None
        }
        None => Some(cache),
    }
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
fn unchanged(
    unit: &Unit,
    ctx: &Ctx<'_>,
    before: &Snapshot,
    watched: &[String],
) -> invoke::Result<()> {
    if ctx.mode != Mode::Check {
        return Ok(());
    }
    let after = Snapshot::take(ctx.root, watched)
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
