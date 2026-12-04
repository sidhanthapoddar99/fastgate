//! Cargo chooses the build targets. Only a finished build with per-package coverage can pass.

mod dependencies;

use super::super::{Ctx, Watch, invoke};
use super::metadata::{self, Package, Workspace};
use crate::finding::{Finding, Level, Place};
use crate::parse;
use crate::result::{Evidence, Invocation, InvocationExit, UnitResult};
use crate::{Tool, Unit};
use fastgate_home::{Area, CacheShare, Home, ProjectId};
use fastgate_observe::ColdCargoMount;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

pub(in super::super) fn run(
    unit: &Unit,
    ctx: &Ctx<'_>,
    watch: &Watch,
    result: &UnitResult,
) -> invoke::Result<Evidence> {
    let argv = super::super::checked_args(unit, ctx)?;
    let cwd = unit.cwd(ctx.root);
    let workspace = metadata::read(unit, ctx, &cwd.join("Cargo.toml"))?;
    let packages = workspace.selected(unit, &cwd)?;
    let selected = packages.iter().map(|package| package.id.clone()).collect();
    watch.require(
        unit,
        ctx,
        &packages
            .iter()
            .map(|package| crate::inputs::configs::shown(ctx.root, &package.manifest_path))
            .collect::<Vec<_>>(),
    )?;
    let mut words = argv.words(&unit.args, &[]);
    if !unit.args.iter().any(|arg| arg.starts_with("--package=")) {
        if cwd == workspace.workspace_root {
            words.push("--workspace".into());
        } else {
            words.push(format!("--package={}", packages[0].name));
        }
    }
    let (target_dir, cold_mount) = build_dir(unit, ctx)?;
    let mut environment = argv.env;
    environment.push(("CARGO_TARGET_DIR".into(), target_dir.clone()));
    environment.push(("CARGO_BUILD_BUILD_DIR".into(), target_dir.clone()));
    let out = invoke::cargo_check(
        unit,
        ctx,
        &words,
        &environment,
        &workspace.workspace_root,
        cold_mount.as_ref(),
    )?;
    let mut report = parse::clippy_report(
        &out.stdout,
        Place {
            root: ctx.root,
            cwd: &workspace.workspace_root,
        },
        &selected,
    )
    .map_err(|why| invoke::unreadable(unit, &why))?;
    report.findings.extend(stderr_warnings(&out.stderr));
    if out.code == Some(101) && !report.success {
        return failed_build(unit, ctx, watch, result, report.findings, &out.stderr);
    }
    let denied_warnings = out.code == Some(101)
        && report
            .findings
            .iter()
            .any(|finding| finding.level == Level::Warning);
    if (out.code != Some(0) && !denied_warnings)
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
    let inputs = dependencies::read(
        ctx.root,
        &workspace.workspace_root,
        Path::new(&target_dir),
        &report.artifacts,
    )
    .map_err(|why| invoke::unreadable(unit, &why))?;
    let clean = report.findings.is_empty();
    let evidence = record(unit, ctx, watch, result, inputs, report.findings)?;
    if clean && let Some(recording) = ctx.control.recording {
        recording.cargo(
            &unit.name,
            &out.stdout,
            &workspace.workspace_root,
            Path::new(&target_dir),
        );
    }
    Ok(evidence)
}

fn failed_build(
    unit: &Unit,
    ctx: &Ctx<'_>,
    watch: &Watch,
    result: &UnitResult,
    mut findings: Vec<Finding>,
    stderr: &str,
) -> invoke::Result<Evidence> {
    if !findings.iter().any(|finding| finding.level == Level::Error) {
        let reason = stderr
            .lines()
            .find_map(|line| line.strip_prefix("error: "))
            .unwrap_or("Cargo reported a failed build");
        findings.push(Finding::new(Level::Error, reason));
    }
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

fn build_dir(unit: &Unit, ctx: &Ctx<'_>) -> invoke::Result<(String, Option<ColdCargoMount>)> {
    // Cargo is allowed to write its artifacts. The checkout scan must see only inputs.
    let home = Home::open(&fastgate_home::locate()?)?;
    let id = ctx
        .control
        .project
        .ok_or_else(|| invoke::unreadable(unit, "has no project ID for its build directory"))?;
    let (_, _written) = home.cache_dir(CacheShare::Lint, id)?;
    let dir = target_dir(&home, id, &unit.cwd(ctx.root));
    let cold =
        if ctx.control.recording.is_some() && unit.launcher.is_empty() && unit.executable.is_none()
        {
            ColdCargoMount::create(&dir, "debug").ok()
        } else {
            None
        };
    let _ = fastgate_home::entry_dir(&dir)?;
    if let Some((witness, run)) = cold.as_ref().zip(
        ctx.control
            .recording
            .and_then(|recording| recording.cargo_creation_run()),
    ) {
        let created = witness.creation_identity();
        let _ = home.record_cargo_root_creation(
            id,
            &dir,
            fastgate_home::CargoRootIdentity {
                mount: created.mount,
                device: created.device,
                inode: created.inode,
                born: created.born,
                uid: created.uid,
                gid: created.gid,
                mode: created.mode,
            },
            run,
        );
    }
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
        .map(|path| (path.to_owned(), cold))
        .ok_or_else(|| invoke::unreadable(unit, "its Cargo build directory must be UTF-8"))
}

/// The checkout-local build directory used by native Clippy. Resolving this path creates nothing.
pub fn target_dir(home: &Home, project: &ProjectId, cwd: &Path) -> PathBuf {
    let digest = Sha256::digest(cwd.as_os_str().as_encoded_bytes());
    let key = u128::from_be_bytes(digest[..16].try_into().expect("digest prefix"));
    home.path(Area::Cache)
        .join(project.folder_name())
        .join(CacheShare::Lint.name())
        .join(format!("rust-checkout-{key:032x}"))
}

impl Workspace {
    fn selected(&self, unit: &Unit, cwd: &Path) -> invoke::Result<Vec<&Package>> {
        let mut names: BTreeSet<_> = unit
            .args
            .iter()
            .filter_map(|arg| arg.strip_prefix("--package="))
            .collect();
        let explicit = !names.is_empty();
        let manifest = cwd.join("Cargo.toml");
        let packages: Vec<_> = self
            .packages
            .iter()
            .filter(|package| self.workspace_members.contains(&package.id))
            .filter(|package| {
                if explicit {
                    names.remove(package.name.as_str())
                } else {
                    cwd == self.workspace_root || package.manifest_path == manifest
                }
            })
            .collect();
        if packages.is_empty() || !names.is_empty() {
            return Err(invoke::unreadable(
                unit,
                "a selected package is missing from the Cargo workspace",
            ));
        }
        Ok(packages)
    }
}

fn stderr_warnings(stderr: &str) -> impl Iterator<Item = Finding> + '_ {
    stderr
        .lines()
        .filter_map(|line| line.trim_start().strip_prefix("warning: "))
        .map(|warning| Finding::new(Level::Warning, warning))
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
    inputs: dependencies::Inputs,
    findings: Vec<Finding>,
) -> invoke::Result<Evidence> {
    let dependencies: Vec<_> = findings
        .iter()
        .filter_map(|finding| finding.file.clone())
        .collect();
    watch.require(unit, ctx, &inputs.read)?;
    watch.require(unit, ctx, &dependencies)?;
    // Only module files count as checked. A file read as text is an input, not checked Rust.
    let files = inputs.checked;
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
    evidence.witness(
        inputs
            .witness
            .iter()
            .map(|path| crate::finding::slashed(path)),
    );
    Ok(evidence)
}
