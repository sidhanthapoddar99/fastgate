//! Evidence from a check whose tool runs the entire unit once.

pub(crate) mod operands;

use super::{Ctx, Scope, Watch, by_file, invoke};
use crate::inputs::{self, Paths};
use crate::parse::{Report, Warnings};
use crate::tool::Argv;
use fastgate_diag::codes::lint as code;
use fastgate_diag::findings::finding::{Level, Place};
use fastgate_diag::findings::result::{Evidence, Invocation, InvocationExit, Reported, UnitResult};
use fastgate_workspace::check::{Discovery, Language, Unit};
use std::borrow::Cow;

/// A native walk can also find files Git never listed. Keep those verified inputs.
pub(crate) struct Inventory<'a> {
    supplied: Cow<'a, [String]>,
    read: &'a [String],
}

impl<'a> Inventory<'a> {
    pub(crate) fn project(read: &'a [String]) -> Self {
        Self {
            supplied: Cow::Borrowed(read),
            read,
        }
    }

    pub(crate) fn discovered(
        unit: &Unit,
        paths: &Paths,
        scope: Scope<'_>,
        read: &'a [String],
    ) -> Self {
        let mut inventory = Self::project(read);
        let language = unit.tool.language();
        let matches = |file: &str| match Language::of_path(file) {
            Some(Language::JavaScript) => language == Some(Language::TypeScript),
            Some(found) => Some(found) == language,
            None => false,
        };
        // Both lists are sorted. Most runs need no second copy of the native list.
        let mut listed = read.iter().peekable();
        for path in &paths.tree {
            while listed.next_if(|item| *item < path).is_some() {}
            let known = listed.next_if(|item| *item == path).is_some();
            if !known && scope.allows(path) && matches(path) {
                inventory.supplied.to_mut().push(path.clone());
            }
        }
        inventory
    }
}

pub(super) fn run(
    unit: &Unit,
    ctx: &Ctx<'_>,
    argv: &Argv,
    paths: &Paths,
    watch: &Watch,
    scope: Scope<'_>,
    result: &UnitResult,
) -> invoke::Result<Option<Evidence>> {
    if let Some(checked) = crate::tools::whole(unit, ctx, argv, paths, watch, result) {
        return checked.map(Some);
    }
    let mut files = checked_files(unit, ctx, argv, paths)?;
    files.retain(|file| scope.allows(file));
    let inventory = Inventory::discovered(unit, paths, scope, &files);
    if inventory.supplied.is_empty() {
        return Ok(None);
    }
    if files.is_empty() {
        // The listing succeeded but left out every changed source. Never run on an empty argv.
        let listed = invoke::Checked {
            report: Report::default(),
            exit: InvocationExit::Clean,
        };
        return record(unit, result, inventory, listed, &[]).map(Some);
    }
    watch.require_sources(unit, ctx, paths, &files)?;
    check_selected(unit, ctx, argv, inventory, result).map(Some)
}

fn check_selected(
    unit: &Unit,
    ctx: &Ctx<'_>,
    argv: &Argv,
    inventory: Inventory<'_>,
    result: &UnitResult,
) -> invoke::Result<Evidence> {
    let files = inventory.read;
    let batches = by_file::chunks(files);
    if batches.len() == 1 {
        let checked = check_native(unit, ctx, argv, files, |report| {
            if report
                .findings
                .iter()
                .any(|finding| finding.level == Level::Warning)
            {
                crate::tools::warning_policy(unit, ctx, argv, &files[0])
            } else {
                Ok(Warnings::default())
            }
        })?;
        return verified(unit, ctx, result, inventory, checked, &[]);
    }
    let warnings = crate::tools::warning_policy(unit, ctx, argv, &files[0])?;
    let mut report = Report::default();
    for batch in batches {
        let checked = check_native(unit, ctx, argv, batch, |_| Ok(warnings))?;
        if checked.outside(unit, ctx, batch, &[])? {
            report.findings.extend(checked.report.findings);
            return Ok(Evidence::outside_batch(result.clone(), report.findings));
        }
        verify_count(unit, batch, &checked.report)?;
        // A batch's warning-limit finding is derived from its own findings. Apply the limit
        // once to the combined native findings after every batch has supplied evidence.
        report
            .findings
            .extend(checked.report.findings.into_iter().filter(|finding| {
                finding.file.is_some() || finding.rule.as_deref() != Some("max-warnings")
            }));
    }
    let checked = combined(unit, ctx, warnings, report)?;
    record(unit, result, inventory, checked, &[])
}

fn combined(
    unit: &Unit,
    ctx: &Ctx<'_>,
    warnings: Warnings,
    mut report: Report,
) -> invoke::Result<invoke::Checked> {
    let combined_limit = warnings.over(unit.tool, &report.findings);
    if let Some(budget) = ctx.control.report_budget {
        budget.charge(unit, usize::from(combined_limit.is_some()))?;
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

fn check_native(
    unit: &Unit,
    ctx: &Ctx<'_>,
    argv: &Argv,
    files: &[String],
    policy: impl FnOnce(&Report) -> invoke::Result<Warnings>,
) -> invoke::Result<invoke::Checked> {
    let checked = invoke::check_with_policy(unit, ctx, argv, &by_file::words(unit, files), policy)?;
    crate::tools::verify_reported(unit, ctx, files, &checked.report.sources)?;
    Ok(checked)
}

pub(crate) fn verified(
    unit: &Unit,
    ctx: &Ctx<'_>,
    result: &UnitResult,
    inventory: Inventory<'_>,
    checked: invoke::Checked,
    dependencies: &[String],
) -> invoke::Result<Evidence> {
    if checked.outside(unit, ctx, inventory.read, dependencies)? {
        return Ok(Evidence::outside_batch(
            result.clone(),
            checked.report.findings,
        ));
    }
    verify_count(unit, inventory.read, &checked.report)?;
    record(unit, result, inventory, checked, dependencies)
}

fn record(
    unit: &Unit,
    result: &UnitResult,
    inventory: Inventory<'_>,
    checked: invoke::Checked,
    dependencies: &[String],
) -> invoke::Result<Evidence> {
    let report = checked.report;
    let mut evidence = Evidence::files(result.clone(), &inventory.supplied);
    evidence
        .record_invocation(Invocation {
            unit: (&unit.name, unit.tool.name()),
            exit: checked.exit,
            supplied: &inventory.supplied,
            reported: Reported::Files(inventory.read),
            dependencies,
            findings: report.findings,
        })
        .map_err(|why| invoke::bad_batch(unit, why))?;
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
        _ => return Err(invoke::unreadable(unit, "has no file listing")),
    };
    let out = invoke::call(unit, ctx, &args, &grant.env)?;
    if out.code != Some(0) {
        return Err(invoke::unreadable_said(
            unit,
            &format!("could not list its files (exit {:?})", out.code),
            &out.stderr,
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
