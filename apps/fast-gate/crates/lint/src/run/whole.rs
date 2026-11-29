//! A unit its tool checks whole, with the tool's file listing where available.

use super::{Ctx, invoke};
use crate::finding::{Finding, Place};
use crate::inputs::{self, Paths, configs, snapshot::Snapshot};
use crate::result::UnitResult;
use crate::tool::{Argv, Discovery, Tool};
use crate::unit::Unit;
use fast_gate_diag::{Diagnostic, codes::lint as code};

pub fn run(
    unit: &Unit,
    ctx: &Ctx<'_>,
    argv: &Argv,
    paths: &Paths,
    mut result: UnitResult,
) -> UnitResult {
    match checked(unit, ctx, argv, paths, &mut result) {
        Ok(findings) => {
            result.findings = findings;
            result.complete()
        }
        Err(d) => result.not_run(*d),
    }
}

/// The unit's findings, after checking its inputs.
fn checked(
    unit: &Unit,
    ctx: &Ctx<'_>,
    argv: &Argv,
    paths: &Paths,
    result: &mut UnitResult,
) -> invoke::Result<Vec<Finding>> {
    let files = checked_files(unit, ctx, argv, paths)?;
    result.files = files.len();
    let resolved = configs::resolve(unit, ctx.root, &files);
    let watched: Vec<String> = files.iter().chain(&resolved).cloned().collect();
    let before = super::snapshot(unit, ctx, &watched)?;
    let given = match unit.tool.discovery() {
        Discovery::Lists(_) => files
            .iter()
            .filter_map(|f| unit.from_root(f))
            .map(inputs::word)
            .collect::<Vec<_>>(),
        _ => paths.given.clone(),
    };
    let findings = fresh(unit, ctx, argv, &given, files.len(), (&before, &watched))?;
    result.checked = files.len();
    Ok(findings)
}

/// The tool's findings, when it checked every file it listed and no input changed while it ran.
fn fresh(
    unit: &Unit,
    ctx: &Ctx<'_>,
    argv: &Argv,
    given: &[String],
    listed: usize,
    (before, watched): (&Snapshot, &[String]),
) -> invoke::Result<Vec<Finding>> {
    let report = invoke::check(unit, ctx, argv, given)?;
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

/// The files the tool checks, as project-root paths, or `Err` when there are none, because a check
/// of nothing proves nothing.
fn checked_files(
    unit: &Unit,
    ctx: &Ctx<'_>,
    argv: &Argv,
    paths: &Paths,
) -> invoke::Result<Vec<String>> {
    let files = listed_files(unit, ctx, argv, paths)?;
    if files.is_empty() {
        let why = format!(
            "{}: {} lists no file to check under {:?}",
            unit.name,
            unit.tool.name(),
            unit.paths
        );
        return Err(Box::new(Diagnostic::error(&code::NO_FILES, why)));
    }
    paths
        .ensure_covered(unit, &files)
        .map_err(|why| invoke::error(&code::NO_FILES, format!("{}: {why}", unit.name)))?;
    Ok(files)
}

/// The files the tool checks, as project-root paths: its own listing where it has one, else every
/// file under the unit's paths.
fn listed_files(
    unit: &Unit,
    ctx: &Ctx<'_>,
    grant: &Argv,
    paths: &Paths,
) -> invoke::Result<Vec<String>> {
    let Discovery::Lists(words) = unit.tool.discovery() else {
        return Ok(paths.tree.clone());
    };
    let mut argv: Vec<String> = words.iter().map(|w| (*w).to_owned()).collect();
    argv.extend(unit.args.iter().cloned());
    argv.extend(grant.threads.iter().cloned());
    argv.extend(paths.given.iter().cloned());
    let out = invoke::call(unit, ctx, &argv, &grant.env)?;
    if out.code != Some(0) {
        return Err(invoke::unreadable(
            unit,
            &format!("could not list its files (exit {:?})", out.code),
        ));
    }
    let cwd = unit.cwd(ctx.root);
    let place = Place {
        root: ctx.root,
        cwd: &cwd,
    };
    let no_python = out.stdout.is_empty()
        && unit.tool == Tool::Ruff
        && out.stderr == "warning: No Python files found under the given path(s)\n";
    if !out.stderr.is_empty() && !no_python {
        return Err(invoke::unreadable(
            unit,
            "wrote unexpected output while listing files",
        ));
    }
    let listed = inputs::listed(unit.tool, &out.stdout, place)
        .map_err(|why| invoke::unreadable(unit, &why))?;
    if listed
        .iter()
        .any(|file| unit.from_root(file).is_none() || !paths.includes(unit, file))
    {
        return Err(invoke::unreadable(
            unit,
            "listed a file outside the supplied paths",
        ));
    }
    Ok(listed)
}
