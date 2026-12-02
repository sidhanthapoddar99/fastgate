//! Cargo chooses the build targets. Only a finished build with per-package coverage can pass.

use super::super::{Ctx, Watch, invoke};
use crate::finding::{Finding, Level, Place};
use crate::parse;
use crate::result::{Evidence, Invocation, InvocationExit, UnitResult};
use crate::{Tool, Unit};
use fastgate_home::{CacheShare, Home, ProjectId};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::path::PathBuf;

#[derive(Deserialize)]
struct Workspace {
    workspace_root: PathBuf,
    workspace_members: BTreeSet<String>,
    packages: Vec<Package>,
}

#[derive(Deserialize)]
struct Package {
    id: String,
    name: String,
}

pub(in super::super) fn run(
    unit: &Unit,
    ctx: &Ctx<'_>,
    watch: &Watch,
    result: &UnitResult,
) -> invoke::Result<Evidence> {
    let argv = super::super::checked_args(unit, ctx)?;
    let workspace = inventory(unit, ctx)?;
    let selected = workspace.selected(unit)?;
    let mut words = argv.words(&unit.args, &[]);
    if !unit.args.iter().any(|arg| arg.starts_with("--package=")) {
        words.push("--workspace".into());
    }
    let environment = build_environment(unit, ctx, argv.env)?;
    let out = invoke::call(unit, ctx, &words, &environment)?;
    let mut report = parse::clippy_report(
        &out.stdout,
        Place {
            root: ctx.root,
            cwd: &workspace.workspace_root,
        },
    )
    .map_err(|why| invoke::unreadable(unit, &why))?;
    if out.code == Some(101) && !report.success {
        return failed_build(unit, ctx, watch, result, report.findings);
    }
    if out.code != Some(0)
        || !report.success
        || !selected.is_subset(&report.packages)
        || report
            .findings
            .iter()
            .any(|finding| finding.level == Level::Error)
    {
        return Err(invoke::unreadable(
            unit,
            "did not prove a build for every selected Cargo package",
        ));
    }
    deny_warnings(&mut report.findings);
    charge(unit, ctx, &report.findings)?;
    record(unit, ctx, watch, result, report.files, report.findings)
}

fn failed_build(
    unit: &Unit,
    ctx: &Ctx<'_>,
    watch: &Watch,
    result: &UnitResult,
    mut findings: Vec<Finding>,
) -> invoke::Result<Evidence> {
    deny_warnings(&mut findings);
    charge(unit, ctx, &findings)?;
    let reported_files: Vec<_> = findings
        .iter()
        .filter_map(|finding| finding.file.clone())
        .collect();
    watch.require(unit, ctx, &reported_files)?;
    Evidence::native_failure(result.clone(), findings).map_err(|why| invoke::unreadable(unit, why))
}

fn deny_warnings(findings: &mut Vec<Finding>) {
    // Cargo can report success in JSON mode even with its deny setting. Apply the
    // same policy to the diagnostics so the compiler flags can stay cache-compatible.
    if findings
        .iter()
        .any(|finding| finding.level == Level::Warning)
        && !findings.iter().any(|finding| finding.level == Level::Error)
    {
        findings.push(Finding {
            rule: Some("deny-warnings".into()),
            ..Finding::new(Level::Error, "Warnings fail this Clippy check")
        });
    }
}

fn build_environment(
    unit: &Unit,
    ctx: &Ctx<'_>,
    mut environment: Vec<(String, String)>,
) -> invoke::Result<Vec<(String, String)>> {
    let target_dir = build_dir(unit, ctx)?;
    environment.push(("CARGO_TARGET_DIR".into(), target_dir.clone()));
    environment.push(("CARGO_BUILD_BUILD_DIR".into(), target_dir));
    Ok(environment)
}

fn build_dir(unit: &Unit, ctx: &Ctx<'_>) -> invoke::Result<String> {
    // Cargo is allowed to write its artifacts. The checkout scan must see only inputs.
    let home = Home::open(&fastgate_home::locate()?)?;
    let digest = Sha256::digest(unit.cwd(ctx.root).as_os_str().as_encoded_bytes());
    let key = u128::from_be_bytes(digest[..16].try_into().expect("digest prefix"));
    let id = ProjectId::explicit(&format!("rust-checkout-{key:032x}"))?;
    let (dir, _) = home.cache_dir(CacheShare::Lint, &id)?;
    let dir = dir
        .canonicalize()
        .map_err(|_| invoke::unreadable(unit, "could not resolve its Cargo build directory"))?;
    if dir.starts_with(ctx.root) {
        return Err(invoke::unreadable(
            unit,
            "needs a Cargo build directory outside the checkout",
        ));
    }
    dir.to_str()
        .map(str::to_owned)
        .ok_or_else(|| invoke::unreadable(unit, "its Cargo build directory must be UTF-8"))
}

fn inventory(unit: &Unit, ctx: &Ctx<'_>) -> invoke::Result<Workspace> {
    let words = ["metadata", "--locked", "--no-deps", "--format-version=1"].map(str::to_owned);
    let out = invoke::call(unit, ctx, &words, &[])?;
    if out.code != Some(0) {
        return Err(invoke::unreadable(
            unit,
            "could not read its locked Cargo workspace",
        ));
    }
    let workspace: Workspace = serde_json::from_str(&out.stdout)
        .map_err(|_| invoke::unreadable(unit, "returned invalid Cargo metadata"))?;
    if !workspace.workspace_root.starts_with(ctx.root) {
        return Err(invoke::unreadable(
            unit,
            "the Cargo workspace is outside the project",
        ));
    }
    Ok(workspace)
}

impl Workspace {
    fn selected(&self, unit: &Unit) -> invoke::Result<BTreeSet<String>> {
        let mut names: BTreeSet<_> = unit
            .args
            .iter()
            .filter_map(|arg| arg.strip_prefix("--package="))
            .collect();
        if names.is_empty() && !self.workspace_members.is_empty() {
            return Ok(self.workspace_members.clone());
        }
        let ids: BTreeSet<_> = self
            .packages
            .iter()
            .filter(|package| {
                self.workspace_members.contains(&package.id) && names.remove(package.name.as_str())
            })
            .map(|package| package.id.clone())
            .collect();
        if ids.is_empty() || !names.is_empty() {
            return Err(invoke::unreadable(
                unit,
                "a selected package is missing from the Cargo workspace",
            ));
        }
        Ok(ids)
    }
}

fn charge(unit: &Unit, ctx: &Ctx<'_>, findings: &[Finding]) -> invoke::Result<()> {
    if let Some(budget) = ctx.control.report_budget {
        budget.charge(unit, findings.len())?;
    }
    Ok(())
}

fn record(
    unit: &Unit,
    ctx: &Ctx<'_>,
    watch: &Watch,
    result: &UnitResult,
    files: Vec<String>,
    findings: Vec<Finding>,
) -> invoke::Result<Evidence> {
    let dependencies: Vec<_> = findings
        .iter()
        .filter_map(|finding| finding.file.clone())
        .collect();
    watch.require(unit, ctx, &files)?;
    watch.require(unit, ctx, &dependencies)?;
    let mut evidence = Evidence::files(result.clone(), &files);
    let exit = if findings.iter().any(|finding| finding.level == Level::Error) {
        InvocationExit::Findings
    } else {
        InvocationExit::Clean
    };
    evidence
        .record_invocation(Invocation {
            unit: (&unit.name, Tool::Clippy.name()),
            exit,
            supplied: &files,
            checked: &files,
            excluded: &[],
            dependencies: &dependencies,
            findings,
        })
        .map_err(|why| invoke::unreadable(unit, why))?;
    Ok(evidence)
}
