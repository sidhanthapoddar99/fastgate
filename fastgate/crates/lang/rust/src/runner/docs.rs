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
    Executed, Filter, Listing, Report, ResultSink, RunCtx, RunEnd, ToolObservation,
};
use fastgate_run::judge::tool_error::ToolError;
use fastgate_workspace::config::{RustBuild, RustTest, project::RunIgnored};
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
}

fn run_package(
    settings: &RustTest,
    ctx: &RunCtx<'_>,
    package: &DocPackage,
    step: Step<'_>,
    sink: &mut dyn ResultSink,
) -> fastgate_diag::Result<Executed> {
    let cap = step
        .deadline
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
    let mut scan = scan::Scan::new(
        step.prefix,
        step.selection,
        settings.run_ignored,
        ctx.run.budget,
    );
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
    let captured = ctx.launcher.testing(|| {
        super::lock_wait::watched(ctx, |watch| {
            ctx.launcher
                .run_bounded_watched(&argv, &environment, cap, MAX_OUTPUT, watch)
        })
    })?;
    let end = captured.end;
    let retirement = match ctx.launcher.freeze() {
        Ok(Retire::Clean) => None,
        Ok(_) if end.killed => None,
        Ok(_) => Some(*problem(
            &code::NOT_RUN,
            ctx.target,
            &package.name,
            "the doctest process tree did not retire cleanly",
        )),
        Err(why) => Some(*why),
    };
    for line in String::from_utf8_lossy(&captured.stderr).lines() {
        ctx.launcher.note(line);
    }
    for line in String::from_utf8_lossy(&captured.stdout).lines() {
        scan.line(line);
        ctx.launcher.note(line);
    }
    let (rows, fault) = match scan.finish(end.exit, end.killed) {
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
    if let Some(why) = retirement {
        executed.faults.push(why);
    }
    Ok(executed)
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
    Executed {
        inventory: Listing::Cases(selected),
        end: Some(RunEnd {
            exit,
            killed,
            crashed,
            no_cases,
            report: Report::Read(rows),
        }),
        faults: fault.into_iter().collect(),
        tool: ToolObservation::NotApplicable,

        warnings: Vec::new(),
        build_mode: None,
        shared_build: None,
        binaries: Vec::new(),
    }
}

pub(super) fn append(ctx: &RunCtx<'_>, native: &mut Executed, mut docs: Executed) {
    native.faults.append(&mut docs.faults);
    native.warnings.append(&mut docs.warnings);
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

#[cfg(test)]
mod tests;
