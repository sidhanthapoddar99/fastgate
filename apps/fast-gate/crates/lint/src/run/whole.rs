//! A unit its tool checks whole: a linter, whose rules may read other files, or a type checker. Its
//! files are the ones the tool itself lists, where it can list them. A linter's answer is kept for
//! the whole unit, keyed on every file and config the tool reads, so any change runs all of it; a
//! type checker's is never kept.

use super::{Ctx, invoke, key};
use crate::finding::{Finding, Place};
use crate::inputs::{self, Paths, configs, snapshot::Snapshot};
use crate::parse::Warnings;
use crate::result::UnitResult;
use crate::tool::{Argv, Caching, Discovery, Mode, Tool};
use crate::unit::Unit;
use fast_gate_diag::{Diagnostic, codes::lint as code};

pub fn run(
    unit: &Unit,
    ctx: &Ctx<'_>,
    version: &str,
    argv: &Argv,
    paths: &Paths,
    mut result: UnitResult,
) -> UnitResult {
    match checked(unit, ctx, (version, argv), paths, &mut result) {
        Ok(findings) => finish(unit, result, findings),
        Err(d) => result.not_run(*d),
    }
}

/// The unit's findings, from the cache when every input it reads is unchanged, else from the tool.
fn checked(
    unit: &Unit,
    ctx: &Ctx<'_>,
    (version, argv): (&str, &Argv),
    paths: &Paths,
    result: &mut UnitResult,
) -> invoke::Result<Vec<Finding>> {
    let files = checked_files(unit, ctx, paths)?;
    result.files = files.len();
    let resolved = configs::resolve(unit, ctx.root, &files);
    let watched: Vec<String> = files.iter().chain(&resolved.paths).cloned().collect();
    let before = super::snapshot(unit, ctx, &watched)?;
    let uncached = resolved.uncached.as_deref();
    let cache = super::cache_for(unit, ctx, uncached, &mut result.problems);
    let inputs: Vec<_> = before.present().collect();
    let kept = cache.map(|c| (c, key::base(unit, ctx, version, argv, &inputs).finish()));
    if let Some(found) = kept.as_ref().and_then(|(c, k)| c.get(k)) {
        result.cached = files.len();
        return Ok(found);
    }
    let findings = fresh(unit, ctx, argv, paths, files.len(), (&before, &watched))?;
    result.checked = files.len();
    if let Some(Err(d)) = kept.as_ref().map(|(c, k)| c.put(k, &findings)) {
        result.problems.push(*d);
    }
    Ok(findings)
}

/// The tool's findings, when it checked every file it listed and no input changed while it ran.
fn fresh(
    unit: &Unit,
    ctx: &Ctx<'_>,
    argv: &Argv,
    paths: &Paths,
    listed: usize,
    (before, watched): (&Snapshot, &[String]),
) -> invoke::Result<Vec<Finding>> {
    let report = invoke::check(unit, ctx, argv, &paths.given)?;
    if let Some(n) = report.checked.filter(|n| *n != listed) {
        let tool = unit.tool.name();
        let why = format!(
            "{}: {tool} checked {n} file(s) of the {listed} it listed",
            unit.name
        );
        return Err(Box::new(Diagnostic::error(&code::TOOL_OUTPUT, why)));
    }
    super::unchanged(unit, ctx, before, watched)?;
    Ok(report.findings)
}

/// The unit with the tool's findings and, past the project's warning limit, the error the tool's
/// exit gave it, which the report itself does not hold.
fn finish(unit: &Unit, mut result: UnitResult, mut findings: Vec<Finding>) -> UnitResult {
    findings.extend(Warnings::of(unit.tool, &unit.args).over(&findings));
    result.findings = findings;
    result.complete()
}

/// The files the tool checks, as project-root paths, or `Err` when there are none, because a check
/// of nothing proves nothing.
fn checked_files(unit: &Unit, ctx: &Ctx<'_>, paths: &Paths) -> invoke::Result<Vec<String>> {
    let files = listed_files(unit, ctx, paths)?;
    if files.is_empty() {
        let why = format!(
            "{}: {} lists no file to check under {:?}",
            unit.name,
            unit.tool.name(),
            unit.paths
        );
        return Err(Box::new(Diagnostic::error(&code::NO_FILES, why)));
    }
    Ok(files)
}

/// The files the tool checks, as project-root paths: its own listing where it has one, else every
/// file under the unit's paths.
fn listed_files(unit: &Unit, ctx: &Ctx<'_>, paths: &Paths) -> invoke::Result<Vec<String>> {
    let Discovery::Lists(words) = unit.tool.discovery() else {
        return Ok(paths.tree.clone());
    };
    let mut argv: Vec<String> = words.iter().map(|w| (*w).to_owned()).collect();
    argv.extend(unit.args.iter().cloned());
    argv.extend(paths.given.iter().cloned());
    let out = invoke::call(unit, ctx, &argv, &[])?;
    if out.code != Some(0) {
        return Err(invoke::unreadable(
            unit,
            &format!("could not list its files (exit {:?})", out.code),
            &out,
        ));
    }
    let cwd = unit.cwd(ctx.root);
    let place = Place {
        root: ctx.root,
        cwd: &cwd,
    };
    let listed = inputs::listed(unit.tool, &out.stdout, place)
        .map_err(|why| invoke::unreadable(unit, &why, &out))?;
    // Ruff lists the configs it read beside the files; they are inputs, not files it checks.
    Ok(listed
        .into_iter()
        .filter(|f| unit.tool != Tool::Ruff || !f.ends_with(".toml"))
        .collect())
}

/// Whether the tool's answer may be kept at all.
pub fn keeps(unit: &Unit, mode: Mode) -> bool {
    mode == Mode::Check && unit.tool.caching() != Caching::None
}
