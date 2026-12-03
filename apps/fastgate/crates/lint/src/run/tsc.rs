//! A TypeScript check needs matching source inventories or a verified configuration failure.

mod coverage;

use super::{Ctx, Watch, invoke, whole::verified};
use crate::finding::{Finding, Place};
use crate::inputs::{self, receipt::FileReceipt};
use crate::parse::Warnings;
use crate::result::{Evidence, UnitResult};
use crate::tool::Argv;
use crate::unit::Unit;
use fastgate_diag::codes::lint as code;
use std::collections::BTreeSet;
use std::path::Path;

// At this measured size, widening inventory paid for a separate durable loan.
const WIDE_INVENTORY_FROM: usize = 256;
// By the smallest measured compile, bookkeeping outweighed the CPU saving.
const SHORT_COMPILE_THROUGH: usize = 16;

enum Preflight {
    Program(Inventory),
    RejectedConfig(Vec<Finding>),
}

struct Inventory {
    files: Vec<String>,
    findings: Vec<Finding>,
}

pub(super) fn run(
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
    match preflight(unit, ctx, argv, watch, place)? {
        Preflight::Program(before) => {
            checked_program(unit, ctx, argv, watch, result, place, before)
        }
        Preflight::RejectedConfig(findings) => {
            Evidence::configuration_error(result.clone(), &watch.typescript_project, findings)
                .map_err(|why| invoke::unreadable(unit, why))
        }
    }
}

fn preflight(
    unit: &Unit,
    ctx: &Ctx<'_>,
    grant: &Argv,
    watch: &Watch,
    place: Place<'_>,
) -> invoke::Result<Preflight> {
    let mut args = grant.words(&unit.args, &[]);
    args.retain(|arg| arg != "--listFiles");
    args.push("--listFilesOnly".into());
    let call = if large_inventory(unit, ctx) {
        invoke::with_compiler_loan
    } else {
        invoke::call
    };
    let out = call(unit, ctx, &args, &grant.env)?;
    if out.code == Some(0) && out.stderr.is_empty() {
        let files = inputs::tsc_inventory(out.stdout.lines(), place)
            .map_err(|why| invoke::unreadable(unit, why))?;
        return Ok(Preflight::Program(Inventory {
            files,
            findings: Vec::new(),
        }));
    }

    let report = invoke::decode(unit, ctx, &out, Warnings::default())?.report;
    if report.findings.iter().any(|finding| {
        finding
            .file
            .as_ref()
            .is_none_or(|file| !watch.typescript_project.contains(file))
    }) {
        return Err(invoke::unreadable(
            unit,
            "the TypeScript preflight reported a finding outside the observed config chain",
        ));
    }
    if report.sources.is_empty() {
        Ok(Preflight::RejectedConfig(report.findings))
    } else {
        let files = inputs::tsc_inventory(report.sources.iter().map(String::as_str), place)
            .map_err(|why| invoke::unreadable(unit, why))?;
        Ok(Preflight::Program(Inventory {
            files,
            findings: report.findings,
        }))
    }
}

fn large_inventory(unit: &Unit, ctx: &Ctx<'_>) -> bool {
    ctx.control.compiler_cpu.is_some()
        && ctx
            .project_files
            .iter()
            .filter_map(|file| unit.from_root(file))
            .filter(|file| inputs::typescript_source(Path::new(file)))
            .nth(WIDE_INVENTORY_FROM - 1)
            .is_some()
}

fn compiler(
    unit: &Unit,
    ctx: &Ctx<'_>,
    argv: &Argv,
    files: usize,
) -> invoke::Result<invoke::Checked> {
    if files <= SHORT_COMPILE_THROUGH {
        return invoke::check(unit, ctx, argv, &[]);
    }
    let output = invoke::with_compiler_loan(unit, ctx, &argv.words(&unit.args, &[]), &argv.env)?;
    invoke::decode(unit, ctx, &output, Warnings::of(unit.tool, &unit.args))
}

fn checked_program(
    unit: &Unit,
    ctx: &Ctx<'_>,
    argv: &Argv,
    watch: &Watch,
    result: &UnitResult,
    place: Place<'_>,
    before: Inventory,
) -> invoke::Result<Evidence> {
    let files = inputs::listed_records(unit.tool, before.files.iter().map(String::as_str), place)
        .map_err(|why| invoke::unreadable(unit, &why))?;
    if files.is_empty() {
        return Err(invoke::error(
            &code::NO_FILES,
            format!("{}: TypeScript listed no project source", unit.name),
        ));
    }
    watch.require(unit, ctx, &files)?;
    let dependencies = FileReceipt::take(before.files.iter().map(String::as_str))
        .map_err(|_| invoke::unreadable(unit, "could not bind every TypeScript inventory input"))?;
    if let Some(receipts) = ctx.control.receipts {
        let mut roots = inputs::Roots::default();
        for file in &before.files {
            roots
                .dependency(ctx.root, std::path::Path::new(file))
                .map_err(|_| {
                    invoke::unreadable(unit, "a TypeScript dependency root could not be resolved")
                })?;
        }
        receipts
            .observe_roots(roots)
            .map_err(|_| invoke::unreadable(unit, "could not record the TypeScript input roots"))?;
    }
    let files = coverage::checked_sources(unit, ctx, argv, files)?;
    if files.is_empty() {
        return Err(invoke::error(
            &code::NO_FILES,
            format!(
                "{}: TypeScript proved no semantically checked project source",
                unit.name
            ),
        ));
    }
    let report = compiler(unit, ctx, argv, files.len())?;
    let after = inputs::tsc_inventory(report.report.sources.iter().map(String::as_str), place)
        .map_err(|why| invoke::unreadable(unit, why))?;
    if before.files != after {
        return Err(invoke::unreadable(
            unit,
            "the check and preflight inventories differ",
        ));
    }
    verify_preflight_findings(unit, before.findings, &report.report.findings)?;
    let mut deps = inputs::diagnostic_paths(&after, &report.report.findings, place)
        .map_err(|why| invoke::unreadable(unit, why))?;
    deps.extend(watch.typescript_project.iter().cloned());
    verify_dependencies(unit, ctx, dependencies)?;
    let mut evidence = verified(unit, result, files, report, &deps)?;
    evidence.witness(after);
    Ok(evidence)
}

fn verify_dependencies(unit: &Unit, ctx: &Ctx<'_>, receipt: FileReceipt) -> invoke::Result<()> {
    let fault = |_| {
        invoke::error(
            &code::INPUT_CHANGED,
            format!(
                "{}: the TypeScript inventory input identities could not be verified",
                unit.name
            ),
        )
    };
    receipt.verify().map_err(fault)?;
    if let Some(receipts) = ctx.control.receipts {
        receipts.add(receipt).map_err(fault)?;
    }
    Ok(())
}

fn verify_preflight_findings(
    unit: &Unit,
    before: Vec<Finding>,
    after: &[Finding],
) -> invoke::Result<()> {
    if before.is_empty() {
        return Ok(());
    }
    let actual: BTreeSet<_> = after.iter().collect();
    if before.iter().any(|finding| !actual.contains(finding)) {
        return Err(invoke::unreadable(
            unit,
            "the check contradicted the config findings from preflight",
        ));
    }
    Ok(())
}
