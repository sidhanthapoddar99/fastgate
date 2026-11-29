//! Evidence from a check whose tool runs the entire unit once.

use super::{Ctx, Watch, invoke};
use crate::finding::Place;
use crate::inputs::{self, Paths};
use crate::result::{Evidence, Invocation, UnitResult};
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
    match checked(unit, ctx, argv, paths, watch, &result) {
        Ok(evidence) => evidence.finish(),
        Err(d) => result.not_run(*d),
    }
}

fn checked(
    unit: &Unit,
    ctx: &Ctx<'_>,
    argv: &Argv,
    paths: &Paths,
    watch: &mut Watch,
    result: &UnitResult,
) -> invoke::Result<Evidence> {
    match unit.tool {
        Tool::Mypy => return mypy(unit, ctx, argv, paths, result),
        Tool::Tsc => return tsc(unit, ctx, argv, watch, result),
        _ => {}
    }
    let files = checked_files(unit, ctx, argv, paths)?;
    watch.extend(unit, ctx, &files)?;
    let given = match unit.tool.discovery() {
        Discovery::Lists(_) => files
            .iter()
            .filter_map(|f| unit.from_root(f))
            .map(inputs::word)
            .collect::<Vec<_>>(),
        _ => paths.given.clone(),
    };
    let report = invoke::check(unit, ctx, argv, &given)?;
    if unit.tool == Tool::Ruff {
        verify_ruff(unit, ctx, &files, &report.report.sources)?;
    }
    verified(unit, result, files, report, &[])
}

fn verify_ruff(
    unit: &Unit,
    ctx: &Ctx<'_>,
    files: &[String],
    reported: &[String],
) -> invoke::Result<()> {
    let cwd = unit.cwd(ctx.root);
    let place = Place {
        root: ctx.root,
        cwd: &cwd,
    };
    let checked = inputs::listed(unit.tool, &reported.join("\n"), place)
        .map_err(|_| invoke::unreadable(unit, "could not verify the reported checks"))?;
    if checked != files {
        return Err(invoke::unreadable(
            unit,
            "did not report checks on every discovered input",
        ));
    }
    Ok(())
}

fn tsc(
    unit: &Unit,
    ctx: &Ctx<'_>,
    argv: &Argv,
    watch: &mut Watch,
    result: &UnitResult,
) -> invoke::Result<Evidence> {
    let cwd = unit.cwd(ctx.root);
    let place = Place {
        root: ctx.root,
        cwd: &cwd,
    };
    let before = tsc_preflight(unit, ctx, argv, place)?;
    let files = inputs::listed(unit.tool, &before.join("\n"), place)
        .map_err(|why| invoke::unreadable(unit, &why))?;
    if files.is_empty() {
        return Err(invoke::error(
            &code::NO_FILES,
            format!("{}: TypeScript listed no project source", unit.name),
        ));
    }
    watch.extend(unit, ctx, &files)?;
    let report = invoke::check(unit, ctx, argv, &[])?;
    let after = inputs::tsc_inventory(report.report.sources.iter().map(String::as_str), place)
        .map_err(|why| invoke::unreadable(unit, why))?;
    if before != after {
        return Err(invoke::unreadable(
            unit,
            "the check and preflight inventories differ",
        ));
    }
    let deps = inputs::diagnostic_paths(&after, &report.report.findings, place)
        .map_err(|why| invoke::unreadable(unit, why))?;
    verified(unit, result, files, report, &deps)
}

fn tsc_preflight(
    unit: &Unit,
    ctx: &Ctx<'_>,
    grant: &Argv,
    place: Place<'_>,
) -> invoke::Result<Vec<String>> {
    let mut args = grant.words(&unit.args, &[]);
    args.retain(|arg| arg != "--listFiles");
    args.push("--listFilesOnly".into());
    let out = invoke::call(unit, ctx, &args, &grant.env)?;
    if out.code != Some(0) || !out.stderr.is_empty() {
        return Err(invoke::unreadable(
            unit,
            "the TypeScript preflight did not return a complete inventory",
        ));
    }
    inputs::tsc_inventory(out.stdout.lines(), place).map_err(|why| invoke::unreadable(unit, why))
}

fn mypy(
    unit: &Unit,
    ctx: &Ctx<'_>,
    argv: &Argv,
    paths: &Paths,
    result: &UnitResult,
) -> invoke::Result<Evidence> {
    let report = invoke::check(unit, ctx, argv, &paths.given)?;
    let cwd = unit.cwd(ctx.root);
    let place = Place {
        root: ctx.root,
        cwd: &cwd,
    };
    let files = inputs::listed(unit.tool, &report.report.sources.join("\n"), place)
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
    let deps =
        inputs::diagnostic_paths(&report.report.dependencies, &report.report.findings, place)
            .map_err(|why| invoke::unreadable(unit, why))?;
    verified(unit, result, files, report, &deps)
}

fn verified(
    unit: &Unit,
    result: &UnitResult,
    files: Vec<String>,
    checked: invoke::Checked,
    dependencies: &[String],
) -> invoke::Result<Evidence> {
    let report = checked.report;
    if let Some(counted) = report.checked.filter(|&count| count != files.len()) {
        return Err(invoke::unreadable(
            unit,
            &format!("checked {counted} files of the {} it listed", files.len()),
        ));
    }
    let mut evidence = Evidence::files(result.clone(), &files);
    evidence
        .record_invocation(Invocation {
            exit: checked.exit,
            supplied: &files,
            checked: &files,
            excluded: &[],
            dependencies,
            findings: report.findings,
        })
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
    if paths.walks_for_globs() {
        return Ok(listed
            .into_iter()
            .filter(|file| paths.includes(unit, file))
            .collect());
    }
    if listed.iter().any(|file| !paths.includes(unit, file)) {
        return Err(invoke::unreadable(
            unit,
            "listed a file outside the supplied paths",
        ));
    }
    Ok(listed)
}

fn discovery_args(words: &[&str], unit: &Unit, grant: &Argv, paths: &Paths) -> Vec<String> {
    let operands: &[String] = if paths.walks_for_globs() {
        &[]
    } else {
        &paths.given
    };
    words
        .iter()
        .map(|w| (*w).to_owned())
        .chain(unit.args.iter().cloned())
        .chain(grant.threads.iter().cloned())
        .chain(operands.iter().cloned())
        .chain(paths.walks_for_globs().then(|| ".".to_owned()))
        .collect()
}
