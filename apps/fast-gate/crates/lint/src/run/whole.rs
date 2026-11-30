//! Evidence from a check whose tool runs the entire unit once.

use super::{Ctx, Scope, Watch, by_file, invoke};
use crate::finding::{Level, Place};
use crate::inputs::{self, Paths};
use crate::parse::{Report, Warnings};
use crate::result::{Evidence, Invocation, InvocationExit, UnitResult, findings_fit};
use crate::tool::{Argv, Discovery, Mode, Tool};
use crate::unit::Unit;
use fast_gate_diag::codes::lint as code;

pub(super) fn run(
    unit: &Unit,
    ctx: &Ctx<'_>,
    argv: &Argv,
    paths: &Paths,
    watch: &Watch,
    scope: Scope<'_>,
    result: &UnitResult,
) -> invoke::Result<Option<Evidence>> {
    match unit.tool {
        Tool::Mypy => return super::mypy::run(unit, ctx, argv, paths, watch, result).map(Some),
        Tool::Tsc => return tsc(unit, ctx, argv, watch, result).map(Some),
        _ => {}
    }
    let mut files = checked_files(unit, ctx, argv, paths)?;
    files.retain(|file| scope.allows(file));
    if files.is_empty() {
        return Ok(None);
    }
    watch.require(unit, ctx, &files)?;
    let report = check_selected(unit, ctx, argv, &files)?;
    verified(unit, result, files, report, &[]).map(Some)
}

fn check_selected(
    unit: &Unit,
    ctx: &Ctx<'_>,
    argv: &Argv,
    files: &[String],
) -> invoke::Result<invoke::Checked> {
    let batches = by_file::chunks(files);
    if ctx.mode != Mode::Check {
        return check_native(unit, ctx, argv, files, Warnings::of(unit.tool, &unit.args));
    }
    let warnings = warning_policy(unit, ctx, argv, &files[0])?;
    if batches.len() == 1 {
        return check_native(unit, ctx, argv, files, warnings);
    }
    let mut report = Report::default();
    for batch in batches {
        let checked = check_native(unit, ctx, argv, batch, warnings)?;
        verify_count(unit, batch, &checked.report)?;
        findings_fit(batch, batch.len(), &checked.report.findings)
            .map_err(|why| invoke::unreadable(unit, why))?;
        // A batch's warning-limit finding is derived from its own findings. Apply the limit
        // once to the combined native findings after every batch has supplied evidence.
        report
            .findings
            .extend(checked.report.findings.into_iter().filter(|finding| {
                finding.file.is_some() || finding.rule.as_deref() != Some("max-warnings")
            }));
    }
    let combined_limit = warnings.over(&report.findings);
    if let Some(budget) = ctx.control.report_budget {
        budget.charge(unit, 0, usize::from(combined_limit.is_some()))?;
    }
    report.findings.extend(combined_limit);
    let exit = if report
        .findings
        .iter()
        .any(|finding| finding.level == Level::Error)
    {
        InvocationExit::Findings
    } else {
        InvocationExit::Clean
    };
    Ok(invoke::Checked { report, exit })
}

fn warning_policy(
    unit: &Unit,
    ctx: &Ctx<'_>,
    argv: &Argv,
    first: &str,
) -> invoke::Result<Warnings> {
    if unit.tool != Tool::Oxlint {
        return Ok(Warnings::default());
    }
    let sample = unit
        .from_root(first)
        .ok_or_else(|| invoke::unreadable(unit, "cannot name a file for the warning policy"))?;
    let args: Vec<_> = ["--print-config".to_owned()]
        .into_iter()
        .chain(unit.args.iter().cloned())
        .chain(argv.threads.iter().cloned())
        .chain([inputs::word(sample)])
        .collect();
    let out = invoke::call(unit, ctx, &args, &argv.env)?;
    if out.code != Some(0) || !out.stderr.is_empty() {
        return Err(invoke::unreadable(
            unit,
            "could not verify its effective warning policy",
        ));
    }
    Warnings::printed_oxlint(&out.stdout)
        .map_err(|_| invoke::unreadable(unit, "did not print a valid effective warning policy"))
}

fn words(unit: &Unit, files: &[String]) -> Vec<String> {
    files
        .iter()
        .filter_map(|file| unit.from_root(file))
        .map(inputs::word)
        .collect()
}

fn check_native(
    unit: &Unit,
    ctx: &Ctx<'_>,
    argv: &Argv,
    files: &[String],
    warnings: Warnings,
) -> invoke::Result<invoke::Checked> {
    let checked = invoke::check_with_warnings(unit, ctx, argv, &words(unit, files), warnings)?;
    if unit.tool == Tool::Ruff {
        verify_ruff(unit, ctx, files, &checked.report.sources)?;
    }
    Ok(checked)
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
    watch: &Watch,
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
    watch.require(unit, ctx, &files)?;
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

pub(super) fn verified(
    unit: &Unit,
    result: &UnitResult,
    files: Vec<String>,
    checked: invoke::Checked,
    dependencies: &[String],
) -> invoke::Result<Evidence> {
    let report = checked.report;
    verify_count(unit, &files, &report)?;
    let mut evidence = Evidence::files(result.clone(), &files);
    evidence
        .record_invocation(Invocation {
            unit: (&unit.name, unit.tool.name()),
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

fn verify_count(unit: &Unit, files: &[String], report: &Report) -> invoke::Result<()> {
    if let Some(counted) = report.checked.filter(|&count| count != files.len()) {
        return Err(invoke::unreadable(
            unit,
            &format!("checked {counted} files of the {} it listed", files.len()),
        ));
    }
    Ok(())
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
    if paths.walks_for_globs() {
        return inputs::listed_matching(unit.tool, &out.stdout, place, |file| {
            paths.includes(unit, file)
        })
        .map_err(|why| invoke::unreadable(unit, &why));
    }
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
        .chain(paths.listing_operands())
        .collect()
}
