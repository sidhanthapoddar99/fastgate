//! Cargo chooses the build targets. Only a finished build with per-package coverage can pass.

mod alike;
pub(crate) mod configs;
mod dependencies;
mod driver;
mod folder;
pub mod report;

use crate::metadata::lint::{Metadata as Workspace, Package};
use crate::metadata::lockfile;
use crate::toolchain::Launch;
use fastgate_diag::StaleBuildGuard;
use fastgate_diag::findings::finding::{Finding, Level, Place};
use fastgate_diag::findings::result::{Evidence, Invocation, InvocationExit, Reported, UnitResult};
use fastgate_lint::run::{BuildDirFault, CheckoutDir, Ctx, Watch, invoke, keyed};
use fastgate_workspace::check::{Tool, Unit};
use fastgate_workspace::config::TestProfile;
pub(crate) use folder::is_own;
pub use folder::{builds_in, of_tests};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Runs this process as the Cargo that Clippy's front end starts, when it is one.
pub fn stand_in_for_cargo() -> Option<std::process::ExitCode> {
    driver::dispatch()
}

/// Whether the Clippy of `version`, such as `0.1.97`, came with a Cargo before 1.97.
fn is_too_old(version: &str) -> bool {
    let minor = version.strip_prefix("0.1.").map(str::parse::<u32>);
    minor.is_some_and(|minor| minor.is_ok_and(|minor| minor < 97))
}

/// Checks the unit's selected Cargo packages with Clippy and records what Cargo built.
pub fn run(
    unit: &Unit,
    ctx: &Ctx<'_>,
    watch: &Watch,
    result: &UnitResult,
) -> invoke::Result<Evidence> {
    let _ = fastgate_lint::run::checked_args(unit, ctx)?;
    if result.version.as_deref().is_some_and(is_too_old) {
        let why = "requires Cargo 1.97 or newer to deny warnings without changing build flags";
        return Err(invoke::unreadable(unit, why));
    }
    let mut argv = crate::lint::clippy_argv(unit.clippy, ctx.threads);
    let pipe = ctx.control.jobs.and_then(Path::to_str);
    if pipe.is_some() || crate::jobserver::inherited() {
        // With a jobserver Cargo ignores -j and warns. The environment sets
        // NUM_JOBS for build scripts and the fallback width for a missing pipe.
        argv.threads.clear();
        argv.env
            .push((crate::jobs::JOBS.into(), ctx.threads.max(1).to_string()));
    }
    if let Some(pipe) = pipe {
        argv.env
            .push((fastgate_base::env::CLIPPY_JOBS_ENV.into(), pipe.into()));
    }
    let cwd = unit.cwd(ctx.root);
    // One toolchain for the unit: Cargo's metadata, Clippy itself and the compiler stamp.
    let launch = crate::toolchain::launch(unit, ctx.root)?;
    let workspace = crate::lint::metadata(unit, ctx, &launch, &cwd.join("Cargo.toml"))?;
    let packages = workspace.selected(unit, &cwd)?;
    let selected = packages.iter().map(|package| package.id.clone()).collect();
    // Without `--no-deps`, Clippy lints every crate of the workspace that the build needs.
    let deps = !unit.clippy.no_deps;
    let linted = if deps {
        &workspace.workspace_members
    } else {
        &selected
    };
    watch.require(
        unit,
        ctx,
        &packages
            .iter()
            .map(|package| fastgate_lint::inputs::configs::shown(ctx.root, &package.manifest_path))
            .collect::<Vec<_>>(),
    )?;
    let mut words = argv.words(&unit.args, &[]);
    let mut asked: BTreeSet<_> = (unit.args.iter())
        .filter(|arg| arg.starts_with("--package="))
        .cloned()
        .collect();
    if asked.is_empty() {
        let own = match cwd == workspace.workspace_root {
            true => "--workspace".to_owned(),
            false => format!("--package={}", packages[0].name),
        };
        words.push(own.clone());
        asked.insert(own);
    }
    asked.extend(deps.then(|| "deps".to_owned()));
    let configs = configs(unit, ctx, &workspace, linted)?;
    let kind = driver::Kind {
        workspace: &workspace.workspace_root,
        asked: &asked,
        configs: &configs,
    };
    let own = CheckoutDir::open(ctx).map_err(|fault| no_folder(unit, fault))?;
    let linked = linked(unit, ctx, (&launch, &own), &kind)?;
    let (target_dir, tests) = build_dir(unit, ctx, &own, &workspace.workspace_root)?;
    let named = !asked.contains("--workspace");
    let lock = (named || tests.is_some())
        .then(|| std::fs::read_to_string(workspace.workspace_root.join("Cargo.lock")).ok())
        .flatten();
    if let Some((cwd, tests)) = tests
        && let Some(lock) = lock.as_deref()
    {
        let place = (cwd.as_path(), workspace.workspace_root.as_path());
        let settings = alike::settings(unit, ctx, (&launch, &own), place, tests, lock);
        words.extend(
            settings
                .into_iter()
                .flat_map(|file| ["--config".to_owned(), file]),
        );
    }
    let words = if named && let Some(locked) = lock.as_deref().and_then(lockfile::packages) {
        let members = packages.iter().map(|p| (&*p.name, &*p.version, &*p.id));
        lockfile::qualify(&words, members, &locked)
    } else {
        std::borrow::Cow::Borrowed(&words[..])
    };
    let mut environment = argv.env;
    environment.push(("CARGO_TARGET_DIR".into(), target_dir.clone()));
    environment.push(("CARGO_BUILD_BUILD_DIR".into(), target_dir.clone()));
    let (out, guard_report, waited) = guarded_clippy(
        unit,
        ctx,
        (&launch, &linked, &configs),
        &workspace,
        &target_dir,
        &words,
        &environment,
    )?;
    let mut result = result.clone();
    result.waited_for_build_in = waited.then(|| target_dir.clone());
    let result = &result;
    let mut report = report::read(
        &out.stdout,
        Place {
            root: ctx.root,
            cwd: &workspace.workspace_root,
        },
        &selected,
        linted,
    )
    .map_err(|why| invoke::unreadable_said(unit, &why, &out.stderr))?;
    report.findings.extend(stderr_warnings(&out.stderr));
    if out.code == Some(101) && !report.success {
        return failed_build(
            unit,
            ctx,
            (watch, Path::new(&target_dir)),
            result,
            guard_report,
            report.findings,
            &out,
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
        return Err(invoke::unreadable_said(
            unit,
            "did not prove a build for every selected Cargo package",
            &out.stderr,
        ));
    }
    deny_warnings(&mut report.findings);
    charge(unit, ctx, &report.findings)?;
    let inputs = dependencies::read(
        ctx.root,
        &workspace.workspace_root,
        Path::new(&target_dir),
        &report.artifacts,
        (&launch.rustc(), ctx.threads),
    )
    .map_err(|why| invoke::unreadable(unit, &why))?;
    record(
        unit,
        ctx,
        (watch, Path::new(&target_dir)),
        result,
        guard_report,
        inputs,
        report.findings,
    )
}

fn guarded_clippy(
    unit: &Unit,
    ctx: &Ctx<'_>,
    (launch, linked, configs): (&Launch, &driver::Linked<'_>, &configs::Configs),
    workspace: &Workspace,
    target_dir: &str,
    words: &[String],
    environment: &[(String, String)],
) -> invoke::Result<(
    fastgate_exec::process::capture::Output,
    Option<StaleBuildGuard>,
    bool,
)> {
    use crate::stale_guard::{MAX_CALLS, Session};

    let compiler = clippy_compiler(unit, ctx, launch);
    let mut guard = Session::begin_for_clippy(workspace, Path::new(target_dir));
    guard.compiler = compiler;
    guard.clippy_configs = configs.clone();
    let failed = |why: String| invoke::unreadable(unit, &why);
    let waited = std::cell::Cell::new(false);
    let call = || {
        let mut out = invoke::call_in(unit, ctx, linked, None, words, environment)?;
        let Some(stderr) = driver::taken(&out.stderr) else {
            let why = "did not start its driver through fastgate, so a finding could be lost";
            return Err(invoke::unreadable_said(unit, why, &out.stderr));
        };
        out.stderr = stderr;
        waited.set(waited.get() || crate::runner::blocked(&out.stderr));
        Ok(out)
    };
    let mut out = call()?;
    let mut retry_lock = None;
    for call_num in 1..=MAX_CALLS {
        guard.observe_output(out.stdout.as_bytes());
        if !guard.next_call(
            call_num,
            &mut retry_lock,
            |session| {
                session
                    .take_retry_lock(Instant::now() + ctx.limit)
                    .map(Some)
                    .map_err(failed)
            },
            || Instant::now() + Duration::from_secs(30),
            failed,
            |_| {},
        )? {
            break;
        }
        out = call()?;
    }
    guard.record();
    drop(retry_lock);
    if guard.without_config {
        let why = "read another clippy.toml than the one that was there before, or none";
        return Err(invoke::unreadable(unit, why));
    }
    if let Some(reads) = ctx.control.build_reads {
        let read = guard.observed_inputs();
        reads.keep(unit, read.into_compiled_inputs(&BTreeSet::new()));
    }
    let report = guard.report(ctx.root);
    Ok((out, report, waited.get()))
}

/// The compiler of the toolchain Clippy runs from.
fn clippy_compiler(unit: &Unit, ctx: &Ctx<'_>, launch: &Launch) -> crate::toolchain::CompilerStamp {
    let program = launch.rustc();
    let cwd = unit.cwd(ctx.root);
    // Clippy's toolchain launcher explicitly clears `RUSTC_WRAPPER` and `RUSTC_WORKSPACE_WRAPPER`.
    crate::toolchain::CompilerStamp {
        version: crate::toolchain::ask(&cwd, program.as_os_str(), &[]).version(),
        wrappers: Some(String::new()),
    }
}

fn failed_build(
    unit: &Unit,
    ctx: &Ctx<'_>,
    (watch, build_dir): (&Watch, &Path),
    result: &UnitResult,
    guard: Option<StaleBuildGuard>,
    mut findings: Vec<Finding>,
    out: &fastgate_exec::process::capture::Output,
) -> invoke::Result<Evidence> {
    if !findings.iter().any(|finding| finding.level == Level::Error) {
        let reason = (out.stderr.lines())
            .find_map(|line| line.strip_prefix("error: "))
            .unwrap_or("Cargo reported a failed build");
        findings.push(Finding::new(Level::Error, reason));
    }
    charge(unit, ctx, &findings)?;
    watch.require(
        unit,
        ctx,
        &dependencies::sources(ctx.root, build_dir, &findings),
    )?;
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

/// The config that Clippy takes for each package in `linted`, before Cargo starts.
fn configs(
    unit: &Unit,
    ctx: &Ctx<'_>,
    workspace: &Workspace,
    linted: &BTreeSet<String>,
) -> invoke::Result<configs::Configs> {
    let named = crate::inputs::clippy_dir(unit, ctx.root, &workspace.workspace_root)
        .map_err(|why| invoke::unreadable(unit, &why))?;
    let packages = (workspace.packages.iter()).filter(|package| linted.contains(&package.id));
    let folders = packages.filter_map(|package| package.manifest_path.parent());
    Ok(configs::Configs::of(folders, named.as_deref()))
}

/// Clippy's front end with a driver path for what `unit` asks for, so that no other call's build
/// answers for it.
fn linked<'a>(
    unit: &Unit,
    ctx: &Ctx<'_>,
    (launch, own): (&'a Launch, &CheckoutDir),
    kind: &driver::Kind<'_>,
) -> invoke::Result<driver::Linked<'a>> {
    let failed = |why: String| invoke::unreadable(unit, &why);
    let none = |why| failed(format!("could not place Clippy's driver: {why}"));
    let real = driver::real(launch).map_err(none)?;
    let folder = own.folder(&kind.name(&real).map_err(failed)?);
    let folder = folder.map_err(|fault| no_folder(unit, fault))?;
    let get = |name: &str| std::env::var_os(name);
    let wrapped = crate::inputs::cargo::names_build(&unit.cwd(ctx.root), get, "rustc-wrapper");
    driver::Linked::new(launch, &real, &folder, wrapped).map_err(none)
}

/// The folder that the Clippy units of a workspace build in: the one of the workspace's tests, or
/// else one in fastgate's home, in the checkout's `own`. A unit for another system has its own below
/// it. With the folder of the tests, how their build is started and set.
fn build_dir<'a>(
    unit: &Unit,
    ctx: &Ctx<'a>,
    own: &CheckoutDir,
    workspace: &Path,
) -> invoke::Result<(String, Option<&'a (PathBuf, TestProfile)>)> {
    let shares = folder::marked(&unit.cwd(ctx.root));
    let folders = ctx.control.build_folders.filter(|_| shares);
    let of_tests = folders.and_then(|folders| {
        let workspace = fastgate_base::path::canonical(workspace).ok()?;
        folders.get(&workspace)
    });
    let dir = match of_tests {
        Some(folder) => folder.path.clone(),
        None => (own.folder(&keyed("rust", workspace))).map_err(|why| no_folder(unit, why))?,
    };
    let target_dir = folder::own(&unit.args, dir.clone());
    let tests = of_tests.filter(|_| target_dir == dir);
    let target_dir = (target_dir.to_str())
        .map(str::to_owned)
        .ok_or_else(|| invoke::unreadable(unit, "its Cargo build directory must be UTF-8"))?;
    Ok((target_dir, tests.and_then(|folder| folder.tests.as_ref())))
}

/// Why the unit has no folder in the project's lint cache, outside the checkout.
fn no_folder(unit: &Unit, fault: BuildDirFault) -> Box<fastgate_diag::Diagnostic> {
    match fault {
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
    }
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
    (watch, build_dir): (&Watch, &Path),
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
    watch.require(
        unit,
        ctx,
        &dependencies::sources(ctx.root, build_dir, &findings),
    )?;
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
            reported: Reported::Files(&files),
            dependencies: &dependencies,
            findings,
        })
        .map_err(|why| invoke::bad_batch(unit, why))?;
    Ok(evidence)
}
