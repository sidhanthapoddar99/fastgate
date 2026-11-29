//! Evidence from a check whose tool runs the entire unit once.

use super::{Ctx, Watch, invoke};
use crate::finding::Place;
use crate::inputs::{self, Paths};
use crate::result::{Evidence, Requirement, UnitResult};
use crate::tool::{Argv, Discovery, Tool};
use crate::unit::Unit;
use fast_gate_diag::codes::lint as code;

pub(super) fn run(
    unit: &Unit,
    ctx: &Ctx<'_>,
    argv: &Argv,
    paths: &Paths,
    watch: &mut Watch,
    result: UnitResult,
) -> UnitResult {
    match checked(unit, ctx, argv, paths, watch) {
        Ok(evidence) => evidence.finish(result),
        Err(d) => result.not_run(*d),
    }
}

fn checked(
    unit: &Unit,
    ctx: &Ctx<'_>,
    argv: &Argv,
    paths: &Paths,
    watch: &mut Watch,
) -> invoke::Result<Evidence> {
    if unit.tool == Tool::Mypy {
        return mypy(unit, ctx, argv, paths);
    }
    let files = checked_files(unit, ctx, argv, paths)?;
    if unit.tool.discovery() != Discovery::Walks {
        watch.extend(unit, ctx, &files)?;
    }
    let given = match unit.tool.discovery() {
        Discovery::Lists(_) => files
            .iter()
            .filter_map(|f| unit.from_root(f))
            .map(inputs::word)
            .collect::<Vec<_>>(),
        _ => paths.given.clone(),
    };
    let report = invoke::check(unit, ctx, argv, &given)?;
    verified(unit, files, report)
}

fn mypy(unit: &Unit, ctx: &Ctx<'_>, argv: &Argv, paths: &Paths) -> invoke::Result<Evidence> {
    let report = invoke::check(unit, ctx, argv, &paths.given)?;
    let cwd = unit.cwd(ctx.root);
    let place = Place {
        root: ctx.root,
        cwd: &cwd,
    };
    let files = inputs::listed(unit.tool, &report.sources.join("\n"), place)
        .map_err(|why| invoke::unreadable(unit, &why))?;
    paths
        .ensure_covered(unit, &files)
        .map_err(|why| invoke::error(&code::NO_FILES, format!("{}: {why}", unit.name)))?;
    if files
        .iter()
        .any(|file| paths.tree.binary_search(file).is_err())
    {
        return Err(invoke::unreadable(
            unit,
            "reported a source outside the observed inputs",
        ));
    }
    verified(unit, files, report)
}

fn verified(
    unit: &Unit,
    files: Vec<String>,
    report: crate::parse::Report,
) -> invoke::Result<Evidence> {
    if let Some(counted) = report.checked.filter(|&count| count != files.len()) {
        return Err(invoke::unreadable(
            unit,
            &format!("checked {counted} files of the {} it listed", files.len()),
        ));
    }
    let mut evidence = Evidence::new(&files, Requirement::Files);
    evidence
        .record(&files, &files, report.findings)
        .map_err(|why| invoke::unreadable(unit, why))?;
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
    let args = match unit.tool.discovery() {
        Discovery::Lists(words) => discovery_args(words, unit, grant, paths),
        Discovery::ProjectFile => {
            let mut args = grant.words(&unit.args, &[]);
            args.push("--listFilesOnly".into());
            args
        }
        _ => return Ok(paths.tree.clone()),
    };
    let out = invoke::call(unit, ctx, &args, &grant.env)?;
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
    if listed.iter().any(|file| !paths.includes(unit, file)) {
        return Err(invoke::unreadable(
            unit,
            "listed a file outside the supplied paths",
        ));
    }
    Ok(listed)
}

fn discovery_args(words: &[&str], unit: &Unit, grant: &Argv, paths: &Paths) -> Vec<String> {
    words
        .iter()
        .map(|w| (*w).to_owned())
        .chain(unit.args.iter().cloned())
        .chain(grant.threads.iter().cloned())
        .chain(paths.given.iter().cloned())
        .collect()
}
