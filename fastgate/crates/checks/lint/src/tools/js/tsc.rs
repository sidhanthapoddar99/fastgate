//! A TypeScript check needs matching source inventories or a verified configuration failure.
//! tsc and `bun check` take the same path: Bun's built-in libraries are left out of its
//! inventories, and its summary proves what it checked where tsc's effective options do.

mod coverage;
mod summary;

use super::bun_state::{self, Throwaway};
use super::inventory::{Listed, tsc_inventory};
use super::parse::is_bundled;
use crate::inputs::{self, receipt::FileReceipt};
use crate::parse::Warnings;
use crate::run::whole::{Inventory as Sources, verified};
use crate::run::{Ctx, Watch, invoke};
use crate::tool::Argv;
use fastgate_diag::codes::lint as code;
use fastgate_diag::findings::finding::{Finding, Place};
use fastgate_diag::findings::result::{Evidence, UnitResult};
use fastgate_workspace::check::{Tool, Unit};
use std::collections::BTreeSet;
use summary::Summary;

enum Preflight {
    Program(Inventory),
    RejectedConfig(Vec<Finding>),
}

struct Inventory {
    files: Listed,
    findings: Vec<Finding>,
}

pub(crate) fn run(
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
        Preflight::RejectedConfig(findings) => Evidence::configuration_error(
            result.clone(),
            &watch.native.typescript_project,
            findings,
        )
        .map_err(|why| invoke::unreadable(unit, why)),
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
    // A listing reads and keeps no state, so it gets an empty folder of its own.
    let throwaway = stateless(unit, &mut args)?;
    let out = invoke::call(unit, ctx, &args, &grant.env)?;
    drop(throwaway);
    if out.code == Some(0) {
        let files = tsc_inventory(listed(&out.stdout), place)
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
            .is_none_or(|file| !watch.native.typescript_project.contains(file))
    }) {
        return Err(invoke::unreadable(
            unit,
            "the TypeScript preflight reported a finding outside the observed config chain",
        ));
    }
    if report.sources.is_empty() {
        Ok(Preflight::RejectedConfig(report.findings))
    } else {
        let files = tsc_inventory(listed_sources(&report.sources), place)
            .map_err(|why| invoke::unreadable(unit, why))?;
        Ok(Preflight::Program(Inventory {
            files,
            findings: report.findings,
        }))
    }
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
    let files = inputs::listed_records(
        unit.tool,
        before.files.files.iter().map(String::as_str),
        place,
    )
    .map_err(|why| invoke::unreadable(unit, &why))?;
    if files.is_empty() {
        return Err(invoke::error(
            &code::NO_FILES,
            format!("{}: TypeScript listed no project source", unit.name),
        ));
    }
    watch.require(unit, ctx, &files)?;
    let dependencies = FileReceipt::take(before.files.named.iter().map(String::as_str))
        .map_err(|_| invoke::unreadable(unit, "could not bind every TypeScript inventory input"))?;
    if let Some(receipts) = ctx.control.receipts {
        let mut roots = inputs::Roots::default();
        for file in &before.files.named {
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
    let files = match unit.tool {
        Tool::BunCheck => {
            coverage::claimed_sources(ctx, files).map_err(|why| invoke::unreadable(unit, why))?
        }
        _ => coverage::checked_sources(unit, ctx, argv, files)?,
    };
    if files.is_empty() {
        return Err(invoke::error(
            &code::NO_FILES,
            format!(
                "{}: TypeScript proved no semantically checked project source",
                unit.name
            ),
        ));
    }
    let mut report = check(unit, ctx, argv, files.len())?;
    let after = tsc_inventory(listed_sources(&report.report.sources), place)
        .map_err(|why| invoke::unreadable(unit, why))?;
    if before.files != after {
        return Err(invoke::unreadable(
            unit,
            "the check and preflight inventories differ",
        ));
    }
    let outside = after.settle(&mut report.report.findings);
    verify_preflight_findings(unit, before.findings, &report.report.findings)?;
    let mut read = super::configs::named_places(ctx.root, &watch.native.typescript_project);
    read.extend(after.read);
    let files_read: Vec<_> = after.files.into_iter().collect();
    let mut deps = inputs::diagnostic_paths(&files_read, &report.report.findings, place)
        .map_err(|why| invoke::unreadable(unit, why))?;
    deps.extend(outside);
    deps.extend(watch.native.typescript_project.iter().cloned());
    verify_dependencies(unit, ctx, dependencies)?;
    let sources = Sources::project(&files);
    let mut evidence = verified(unit, ctx, result, sources, report, &deps)?;
    evidence.witness(read);
    Ok(evidence)
}

/// The whole check. A `bun check` passes only when its summary proves that it checked at least
/// the `claimed` sources, and fails only when the summary counts the errors read.
fn check(
    unit: &Unit,
    ctx: &Ctx<'_>,
    argv: &Argv,
    claimed: usize,
) -> invoke::Result<invoke::Checked> {
    if unit.tool != Tool::BunCheck {
        return invoke::check(unit, ctx, argv, &[]);
    }
    let words = argv.words(&unit.args, &[]);
    if !bun_state::named(&words) {
        return Err(invoke::unreadable(
            unit,
            "would run with no state file of its own",
        ));
    }
    let out = invoke::call(unit, ctx, &words, &argv.env)?;
    let checked = invoke::decode(unit, ctx, &out, Warnings::default())?;
    let summary = summary::read(&out.stderr).map_err(|why| invoke::unreadable(unit, &why))?;
    proven(&summary, out.code, &checked.report.findings, claimed)
        .map_err(|why| invoke::unreadable(unit, why))?;
    Ok(checked)
}

/// Whether Bun's exit, its errors and its summary agree, and the summary covers `claimed` files.
fn proven(
    summary: &Summary,
    code: Option<i32>,
    findings: &[Finding],
    claimed: usize,
) -> Result<(), &'static str> {
    use fastgate_diag::findings::finding::Level;
    let errors = findings.iter().filter(|f| f.level == Level::Error).count();
    match *summary {
        Summary::Clean { checked } if code == Some(0) && errors == 0 => {
            if checked == 0 {
                Err("checked no file")
            } else if checked < claimed {
                Err("checked fewer files than the program's sources")
            } else {
                Ok(())
            }
        }
        Summary::Found {
            errors: counted,
            checked,
        } if code == Some(1) && counted == errors && errors > 0 && checked > 0 => Ok(()),
        _ => Err("gave an exit code, errors and summary that disagree"),
    }
}

/// Makes a listing call stateless: its own empty state folder, held until the call ends.
fn stateless(unit: &Unit, words: &mut Vec<String>) -> invoke::Result<Option<Throwaway>> {
    if !words.iter().any(|word| word == "--tsBuildInfoFile") {
        return Ok(None);
    }
    let throwaway = Throwaway::new().map_err(|why| {
        invoke::unreadable(unit, &format!("could not prepare a state file: {why}"))
    })?;
    bun_state::stateless(words, &throwaway).map_err(|why| invoke::unreadable(unit, why))?;
    Ok(Some(throwaway))
}

/// The listed files on disk: every line but Bun's built-in libraries.
fn listed(stdout: &str) -> impl Iterator<Item = &str> {
    stdout.lines().filter(|line| !is_bundled(line))
}

fn listed_sources(sources: &[String]) -> impl Iterator<Item = &str> {
    sources
        .iter()
        .map(String::as_str)
        .filter(|line| !is_bundled(line))
}

fn verify_dependencies(unit: &Unit, ctx: &Ctx<'_>, receipt: FileReceipt) -> invoke::Result<()> {
    let fault = |why| {
        invoke::error(
            &code::INPUT_CHANGED,
            format!(
                "{}: the TypeScript inventory input identities could not be verified: {why}",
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
