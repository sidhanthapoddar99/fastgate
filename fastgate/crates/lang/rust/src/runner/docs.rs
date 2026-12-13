//! One guarded Cargo doctest step per selected package.

mod scan;

use super::cargo::compile_error;
use super::ids::RUSTDOC_PREFIX;
use super::{DocPackage, Planned};
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_exec::process::Retire;
use fastgate_exec::process::capture::MAX_OUTPUT;
use fastgate_run::case::{CaseId, CaseResult, Reported};
use fastgate_run::contract::{
    CompiledInputs, Executed, Filter, Listing, Report, ResultSink, RunCtx, RunEnd,
};
use fastgate_run::judge::tool_error::ToolError;
use fastgate_run::placement::Placement;
use fastgate_workspace::config::{RustBuild, RustTest, project::RunIgnored};
use std::collections::BTreeSet;
use std::time::Instant;

pub(super) fn is_doc(id: &CaseId) -> bool {
    id.group()
        .is_some_and(|group| group.starts_with(RUSTDOC_PREFIX))
}

/// How wide a doctest pass runs: the target's own width, unless the run funds its Cargo calls
/// with more compiler jobs, which then set the pass's width too.
#[derive(Clone, Copy)]
pub(super) struct Width {
    pub own: u32,
    pub funded: Option<u32>,
}

impl Width {
    fn tests(self) -> u32 {
        self.funded.map_or(self.own, |jobs| jobs.max(self.own))
    }
}

pub(super) fn run(
    settings: &RustTest,
    ctx: &RunCtx<'_>,
    planned: &Planned<'_>,
    filter: Option<&Filter>,
    sink: &mut dyn ResultSink,
    width: Width,
) -> Executed {
    let packages = planned.doc_packages;
    let mut result = evidence(Vec::new(), Some(0), false, None);
    if !settings.doc_only && !settings.build.targets.is_default() {
        return result;
    }
    // An explicit CLI selection replaces the configured default.
    let selection = match filter {
        Some(Filter::Case(id)) if is_doc(id) => {
            return unsupported(ctx, "stable rustdoc cannot receive an exact doctest name");
        }
        Some(Filter::Case(_)) => return result,
        Some(Filter::Holds(text)) => Some(text.as_str()),
        None => settings.filter.as_deref(),
    };
    // Cargo passes filters through rustdoc's `--test-args`, which splits on whitespace.
    if selection.is_some_and(|text| text.contains(char::is_whitespace))
        && packages.iter().any(|package| package.has_doctests)
    {
        return unsupported(ctx, "stable rustdoc splits doctest filters at whitespace");
    }
    let jobs = width.funded;
    let width = fastgate_run::width::test_width(settings.threads, width.tests());
    for package in packages.iter().filter(|package| package.has_doctests) {
        let prefix = format!("{RUSTDOC_PREFIX}{}", package.name);
        let step = Step {
            prefix: &prefix,
            selection,
            width,
            jobs,
            deadline: planned.deadline,
            profile_config: planned.profile_config,
            incremental_env: planned.incremental_env,
            metadata: planned.metadata,
            compiler: planned.compiler,
        };
        let package_result = run_package(settings, ctx, package, step, sink)
            .unwrap_or_else(|why| Executed::stopped(*why));
        append(ctx, &mut result, package_result);
        if !result.faults.is_empty() {
            break;
        }
    }
    result
}

struct Step<'a> {
    prefix: &'a str,
    selection: Option<&'a str>,
    width: u32,
    /// The compiler jobs the run funds, when more than the target's own share.
    jobs: Option<u32>,
    deadline: Instant,
    profile_config: Option<&'a str>,
    incremental_env: Option<&'static str>,
    metadata: &'a crate::metadata::runner::Metadata,
    compiler: &'a std::sync::OnceLock<crate::toolchain::CompilerStamp>,
}

fn run_package(
    settings: &RustTest,
    ctx: &RunCtx<'_>,
    package: &DocPackage,
    step: Step<'_>,
    sink: &mut dyn ResultSink,
) -> fastgate_diag::Result<Executed> {
    use crate::stale_guard::{MAX_CALLS, NextAction, Session};
    let argv = super::args::test_command(
        ctx,
        command(
            &settings.build,
            &package.spec,
            settings.run_ignored,
            step.width,
            step.selection,
        ),
        step.profile_config,
    );
    let mut environment = vec![("RUST_TEST_NOCAPTURE".into(), "0".into())];
    environment.extend(step.jobs.map(crate::jobs::variable));
    environment.extend(super::shared::incremental_env_pair(step.incremental_env));
    let (target_dir, build_dir) =
        crate::stale_guard::output_dirs(ctx, &settings.build, step.metadata);
    let compiler = step
        .compiler
        .get_or_init(|| super::shared::resolve_compiler(ctx, false, step.deadline))
        .clone();
    let mut guard = Session::begin(
        step.metadata,
        target_dir,
        build_dir,
        compiler,
        ctx.invocation,
    );

    let began = Instant::now();
    let mut captured = run_doc_once(ctx, package, &argv, &environment, step.deadline)?;
    let mut retirement = freeze_doctest(ctx, package, captured.end.killed);
    let mut retry_lock = None;
    for call_num in 1..=MAX_CALLS {
        if captured.end.killed || retirement.is_some() {
            break;
        }
        guard.observe_retry_output(&captured.stdout);
        match guard.end_call(call_num) {
            NextAction::Done => break,
            NextAction::Failed(why) => {
                guard.record();
                return Err(problem(&code::NOT_RUN, ctx.target, &package.name, &why));
            }
            NextAction::Retry { reset_units } => {
                if retry_lock.is_none() {
                    let lock_path = guard.retry_lock_path();
                    if let Some(parent) = lock_path.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    retry_lock =
                        super::shared::wait_for(ctx, &lock_path, None, None, step.deadline)?;
                }
                match guard.prepare_retry(reset_units, step.deadline) {
                    Ok(Some(note)) => ctx.launcher.note(&note),
                    Ok(None) => {}
                    Err(why) => {
                        guard.record();
                        return Err(problem(&code::NOT_RUN, ctx.target, &package.name, &why));
                    }
                }
                captured = run_doc_once(ctx, package, &argv, &environment, step.deadline)?;
                retirement = freeze_doctest(ctx, package, captured.end.killed);
            }
        }
    }
    guard.record();
    drop(retry_lock);
    let stale_guard = guard.report(ctx.root);
    let compiled_inputs = Some(
        guard
            .observed_inputs()
            .into_compiled_inputs(&BTreeSet::new()),
    );
    let end = captured.end;
    let mut scan = scan::Scan::new(
        step.prefix,
        step.selection,
        settings.run_ignored,
        ctx.run.budget,
    );
    for line in String::from_utf8_lossy(&captured.stderr).lines() {
        ctx.launcher.note(line);
    }
    for line in String::from_utf8_lossy(&captured.stdout).lines() {
        scan.line(line);
        ctx.launcher.note(line);
    }
    let found = scan.finish(end.exit, end.killed);
    if let Some(Placement::Lane(lane)) = ctx.placement {
        let built = !end.killed && !matches!(found, scan::Evidence::BuildFailed);
        crate::builds::lane::built(lane, began.elapsed(), built);
    }
    let (rows, fault) = match found {
        scan::Evidence::Cases(rows) => (rows, None),
        scan::Evidence::BuildFailed => (
            Vec::new(),
            Some(ToolError::explain(
                compile_error::printed(&captured.stderr, &|text| ctx.launcher.redact(text)),
                *problem(
                    &code::TARGET_FAILED,
                    ctx.target,
                    &package.name,
                    "the doctest package failed to build",
                ),
            )),
        ),
        scan::Evidence::Incomplete(rows, why) => (
            rows,
            Some(*problem(&code::NOT_RUN, ctx.target, &package.name, why)),
        ),
    };
    for case in &rows {
        if case.reported != Reported::Skipped {
            sink.case(case.clone());
        }
    }
    let mut executed = evidence(rows, end.exit, end.killed, fault);
    executed.stale_guard = stale_guard;
    executed.compiled_inputs = compiled_inputs;
    if let Some(why) = retirement {
        executed.faults.push(why);
    }
    Ok(executed)
}

fn run_doc_once(
    ctx: &RunCtx<'_>,
    package: &DocPackage,
    argv: &[String],
    environment: &[(String, String)],
    deadline: Instant,
) -> fastgate_diag::Result<fastgate_run::process::Captured> {
    let cap = deadline
        .checked_duration_since(Instant::now())
        .filter(|cap| !cap.is_zero())
        .ok_or_else(|| {
            problem(
                &code::NOT_RUN,
                ctx.target,
                &package.name,
                "the target deadline elapsed before doctests started",
            )
        })?;
    ctx.launcher.testing(|| {
        super::lock_wait::watched(ctx, |watch| {
            ctx.launcher
                .run_bounded(argv, environment, cap, MAX_OUTPUT, None, watch)
        })
    })
}

fn freeze_doctest(ctx: &RunCtx<'_>, package: &DocPackage, killed: bool) -> Option<Diagnostic> {
    match ctx.launcher.freeze() {
        Ok(Retire::Clean) => None,
        Ok(_) if killed => None,
        Ok(_) => Some(*problem(
            &code::NOT_RUN,
            ctx.target,
            &package.name,
            "the doctest process tree did not retire cleanly",
        )),
        Err(why) => Some(*why),
    }
}

fn unsupported(ctx: &RunCtx<'_>, why: &str) -> Executed {
    Executed::stopped(
        Diagnostic::error(&code::NOT_RUN, format!("target `{}`: {why}", ctx.target))
            .next("fastgate run --filter NAME_FRAGMENT"),
    )
}

fn problem(
    code: &'static fastgate_diag::Code,
    target: &str,
    package: &str,
    why: &str,
) -> Box<Diagnostic> {
    Diagnostic::error(
        code,
        format!("target `{target}`, package `{package}`: {why}"),
    )
    .boxed()
}

fn command(
    build: &RustBuild,
    package: &str,
    policy: RunIgnored,
    width: u32,
    selection: Option<&str>,
) -> Vec<String> {
    let mut build = build.clone();
    build.packages = vec![package.to_owned()];
    let mut argv = [
        "cargo",
        "test",
        "--doc",
        "--color",
        "never",
        "--message-format",
        "json-render-diagnostics",
    ]
    .map(str::to_owned)
    .to_vec();
    argv.extend(super::args::cargo_args(&build, "--profile"));
    argv.extend([
        "--".into(),
        "--format=pretty".into(),
        format!("--test-threads={width}"),
    ]);
    match policy {
        RunIgnored::Default => (),
        RunIgnored::Only => argv.push("--ignored".into()),
        RunIgnored::All => argv.push("--include-ignored".into()),
    }
    if let Some(selection) = selection {
        argv.extend(["--".into(), selection.to_owned()]);
    }
    argv
}

fn evidence(
    rows: Vec<CaseResult>,
    exit: Option<i32>,
    killed: bool,
    fault: Option<Diagnostic>,
) -> Executed {
    let selected: Vec<_> = rows
        .iter()
        .filter(|row| row.reported != Reported::Skipped)
        .map(|row| row.id.clone())
        .collect();
    let no_cases = selected.is_empty();
    let crashed = fault
        .as_ref()
        .is_some_and(|fault| fault.code.id != code::TARGET_FAILED.id);
    let end = RunEnd {
        exit,
        killed,
        crashed,
        no_cases,
        report: Report::Read(rows),
    };
    let faults = fault.into_iter().collect();
    Executed::new(Listing::Cases(selected), Some(end), faults)
}

pub(super) fn append(ctx: &RunCtx<'_>, native: &mut Executed, mut docs: Executed) {
    native.faults.append(&mut docs.faults);
    native.warnings.append(&mut docs.warnings);
    merge_guard(&mut native.stale_guard, docs.stale_guard);
    merge_compiled_inputs(&mut native.compiled_inputs, docs.compiled_inputs);
    let Listing::Cases(mut ids) = docs.inventory else {
        match docs.inventory {
            Listing::Unknown(why) | Listing::Unbuilt(why) | Listing::Missed(why) => {
                native.faults.push(why)
            }
            Listing::Cases(_) => unreachable!(),
        }
        return;
    };
    if let Listing::Cases(existing) = &mut native.inventory {
        existing.append(&mut ids);
    } else if matches!(native.inventory, Listing::Missed(_)) && !ids.is_empty() {
        native.inventory = Listing::Cases(ids);
    }
    let Some(docs_end) = docs.end else { return };
    let Some(native_end) = native.end.as_mut() else {
        native.end = Some(docs_end);
        return;
    };
    let Report::Read(mut rows) = docs_end.report else {
        native.faults.push(Diagnostic::error(
            &code::NO_REPORT,
            format!(
                "target `{}`: no doctest report reached the runner",
                ctx.target
            ),
        ));
        return;
    };
    match &mut native_end.report {
        Report::Read(existing) => existing.append(&mut rows),
        Report::Missing if native_end.no_cases => native_end.report = Report::Read(rows),
        _ => (),
    }
    if native_end.no_cases || (native_end.exit == Some(0) && docs_end.exit != Some(0)) {
        native_end.exit = docs_end.exit;
    }
    native_end.killed |= docs_end.killed;
    native_end.crashed |= docs_end.crashed;
    native_end.no_cases &= docs_end.no_cases;
}

fn merge_guard(
    target: &mut Option<fastgate_diag::StaleBuildGuard>,
    doc_guard: Option<fastgate_diag::StaleBuildGuard>,
) {
    let Some(doc_guard) = doc_guard else {
        return;
    };
    let Some(existing) = target.as_mut() else {
        *target = Some(doc_guard);
        return;
    };
    existing.retried |= doc_guard.retried;
    existing.total_files += doc_guard.total_files;
    existing.total_units += doc_guard.total_units;
    for f in doc_guard.files {
        if existing.files.len() < 20 && !existing.files.contains(&f) {
            existing.files.push(f);
        }
    }
    for u in doc_guard.units {
        if existing.units.len() < 20 && !existing.units.contains(&u) {
            existing.units.push(u);
        }
    }
}

/// Adds what the doctests' build read to what the target's build read.
fn merge_compiled_inputs(target: &mut Option<CompiledInputs>, doc_inputs: Option<CompiledInputs>) {
    match (target.as_mut(), doc_inputs) {
        (Some(target), Some(doc_inputs)) => target.merge(doc_inputs),
        (None, doc_inputs) => *target = doc_inputs,
        (Some(_), None) => {}
    }
}

#[cfg(test)]
mod tests;
