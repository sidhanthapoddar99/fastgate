//! Evidence from a check whose tool runs the entire unit once.

use super::{Ctx, invoke};
use crate::finding::Place;
use crate::inputs::{self, Paths, configs};
use crate::result::{Evidence, Requirement, UnitResult};
use crate::tool::{Argv, Discovery, Tool};
use crate::unit::Unit;
use fast_gate_diag::codes::lint as code;

pub fn run(
    unit: &Unit,
    ctx: &Ctx<'_>,
    argv: &Argv,
    paths: &Paths,
    result: UnitResult,
) -> UnitResult {
    match checked(unit, ctx, argv, paths) {
        Ok(evidence) => evidence.finish(result),
        Err(d) => result.not_run(*d),
    }
}

fn checked(unit: &Unit, ctx: &Ctx<'_>, argv: &Argv, paths: &Paths) -> invoke::Result<Evidence> {
    let files = checked_files(unit, ctx, argv, paths)?;
    let configs = configs::resolve(unit, ctx.root, &files);
    let watched: Vec<String> = files.iter().chain(&configs).cloned().collect();
    let before = super::snapshot(unit, ctx, &watched)?;
    let given = match unit.tool.discovery() {
        Discovery::Lists(_) => files
            .iter()
            .filter_map(|f| unit.from_root(f))
            .map(inputs::word)
            .collect::<Vec<_>>(),
        _ => paths.given.clone(),
    };
    let report = invoke::check(unit, ctx, argv, &given)?;
    let counted = report.checked.unwrap_or(files.len());
    if counted != files.len() {
        return Err(invoke::unreadable(
            unit,
            &format!("checked {counted} files of the {} it listed", files.len()),
        ));
    }
    let mut evidence = Evidence::new(&files, Requirement::Files);
    evidence
        .record(&files, counted, report.findings)
        .map_err(|why| invoke::unreadable(unit, why))?;
    super::unchanged(unit, ctx, &before, &watched)?;
    Ok(evidence)
}

fn checked_files(
    unit: &Unit,
    ctx: &Ctx<'_>,
    argv: &Argv,
    paths: &Paths,
) -> invoke::Result<Vec<String>> {
    let files = listed_files(unit, ctx, argv, paths)?;
    paths
        .ensure_covered(unit, &files)
        .map_err(|why| invoke::error(&code::NO_FILES, format!("{}: {why}", unit.name)))?;
    if files.is_empty() {
        return Err(invoke::error(
            &code::NO_FILES,
            format!("{}: {} lists no file to check", unit.name, unit.tool.name()),
        ));
    }
    Ok(files)
}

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
    let no_python = out.stdout.is_empty()
        && unit.tool == Tool::Ruff
        && out.stderr == "warning: No Python files found under the given path(s)\n";
    if !out.stderr.is_empty() && !no_python {
        return Err(invoke::unreadable(
            unit,
            "wrote unexpected output while listing files",
        ));
    }
    let cwd = unit.cwd(ctx.root);
    let place = Place {
        root: ctx.root,
        cwd: &cwd,
    };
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
