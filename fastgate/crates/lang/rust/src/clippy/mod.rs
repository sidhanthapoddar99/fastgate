//! Cargo chooses the build targets. Only a finished build with per-package coverage can pass.

mod dependencies;
pub mod report;

use crate::metadata::lint::{Metadata as Workspace, Package};
use fastgate_diag::StaleBuildGuard;
use fastgate_diag::findings::finding::{Finding, Level, Place};
use fastgate_diag::findings::result::{Evidence, Invocation, InvocationExit, UnitResult};
use fastgate_lint::run::{BuildDirFault, Ctx, Watch, build_dir as build_dir_named, invoke};
use fastgate_workspace::check::{Tool, Unit};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Checks the unit's selected Cargo packages with Clippy and records what Cargo built.
pub fn run(
    unit: &Unit,
    ctx: &Ctx<'_>,
    watch: &Watch,
    result: &UnitResult,
) -> invoke::Result<Evidence> {
    let _ = fastgate_lint::run::checked_args(unit, ctx)?;
    let argv = crate::lint::clippy_argv(unit.clippy, ctx.threads);
    let cwd = unit.cwd(ctx.root);
    let workspace = crate::lint::metadata(unit, ctx, &cwd.join("Cargo.toml"))?;
    let packages = workspace.selected(unit, &cwd)?;
    let selected = packages.iter().map(|package| package.id.clone()).collect();
    watch.require(
        unit,
        ctx,
        &packages
            .iter()
            .map(|package| fastgate_lint::inputs::configs::shown(ctx.root, &package.manifest_path))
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
    let target_dir = build_dir(unit, ctx)?;
    let mut environment = argv.env;
    environment.push(("CARGO_TARGET_DIR".into(), target_dir.clone()));
    environment.push(("CARGO_BUILD_BUILD_DIR".into(), target_dir.clone()));
    let (out, guard_report) =
        guarded_clippy(unit, ctx, &workspace, &target_dir, &words, &environment)?;
    let mut report = report::read(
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
        return failed_build(
            unit,
            ctx,
            watch,
            result,
            guard_report,
            report.findings,
            &out.stderr,
        );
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
    record(
        unit,
        ctx,
        watch,
        result,
        guard_report,
        inputs,
        report.findings,
    )
}

fn guarded_clippy(
    unit: &Unit,
    ctx: &Ctx<'_>,
    workspace: &Workspace,
    target_dir: &str,
    words: &[String],
    environment: &[(String, String)],
) -> invoke::Result<(
    fastgate_exec::process::capture::Output,
    Option<StaleBuildGuard>,
)> {
    use crate::stale_guard::{MAX_CALLS, NextAction, Session};

    let compiler = clippy_compiler(unit, ctx);
    let mut guard = Session::begin_for_clippy(workspace, PathBuf::from(target_dir), compiler);
    let mut out = invoke::call(unit, ctx, words, environment)?;
    let mut retry_lock = None;
    for call_num in 1..=MAX_CALLS {
        guard.observe_retry_output(out.stdout.as_bytes());
        match guard.end_call(call_num) {
            NextAction::Done => break,
            NextAction::Failed(why) => {
                guard.record();
                return Err(invoke::unreadable(unit, &why));
            }
            NextAction::Retry { reset_units } => {
                if retry_lock.is_none() {
                    let lock = guard.take_retry_lock(Instant::now() + ctx.limit);
                    retry_lock = Some(lock.map_err(|why| invoke::unreadable(unit, &why))?);
                }
                let lock_deadline = Instant::now() + Duration::from_secs(30);
                if let Err(why) = guard.prepare_retry(reset_units, lock_deadline) {
                    guard.record();
                    return Err(invoke::unreadable(unit, &why));
                }
                out = invoke::call(unit, ctx, words, environment)?;
            }
        }
    }
    guard.record();
    drop(retry_lock);
    let report = guard.report(ctx.root);
    Ok((out, report))
}

fn clippy_compiler(unit: &Unit, ctx: &Ctx<'_>) -> crate::toolchain::CompilerStamp {
    let program = crate::toolchain::launch(unit, ctx.root)
        .ok()
        .map(|launch| launch.rustc())
        .unwrap_or_else(|| PathBuf::from("rustc"));
    let mut cmd = std::process::Command::new(program);
    cmd.arg("-vV").current_dir(unit.cwd(ctx.root));
    let version = fastgate_base::launch::output(&mut cmd)
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .filter(|text| !text.trim().is_empty());
    // Clippy's toolchain launcher explicitly clears `RUSTC_WRAPPER` and `RUSTC_WORKSPACE_WRAPPER`.
    crate::toolchain::CompilerStamp {
        version,
        wrappers: String::new(),
    }
}

fn failed_build(
    unit: &Unit,
    ctx: &Ctx<'_>,
    watch: &Watch,
    result: &UnitResult,
    guard: Option<StaleBuildGuard>,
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
    let mut evidence = Evidence::native_failure(result.clone(), findings)
        .map_err(|why| invoke::unreadable(unit, why))?;
    if let Some(guard) = guard {
        evidence.stale_build_guard(guard);
    }
    Ok(evidence)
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

fn build_dir(unit: &Unit, ctx: &Ctx<'_>) -> invoke::Result<String> {
    // Cargo is allowed to write its artifacts. The checkout scan must see only inputs.
    let key = Sha256::digest(unit.cwd(ctx.root).as_os_str().as_encoded_bytes());
    let key = u128::from_be_bytes(key[..16].try_into().expect("digest prefix"));
    let dir =
        build_dir_named(ctx, &format!("rust-checkout-{key:032x}")).map_err(
            |fault| match fault {
                BuildDirFault::NoProject => {
                    invoke::unreadable(unit, "has no project ID for its build directory")
                }
                BuildDirFault::Home(fault) => fault,
                BuildDirFault::Unresolved => {
                    invoke::unreadable(unit, "could not resolve its Cargo build directory")
                }
                BuildDirFault::InsideCheckout => {
                    invoke::unreadable(unit, "needs a Cargo build directory outside the checkout")
                }
            },
        )?;
    dir.to_str()
        .map(str::to_owned)
        .ok_or_else(|| invoke::unreadable(unit, "its Cargo build directory must be UTF-8"))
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
    guard: Option<StaleBuildGuard>,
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
    if let Some(guard) = guard {
        evidence.stale_build_guard(guard);
    }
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
            .map(|path| fastgate_diag::findings::finding::slashed(path)),
    );
    Ok(evidence)
}
