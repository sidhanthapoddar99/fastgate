//! A target's doctests: one guarded Cargo call over the target's own packages, so it uses the
//! libraries that the target's build left. Where fastgate cannot place its suites, one call for
//! each package. The one call can begin beside the target's cases, as [`beside`] says.

pub(super) mod beside;
mod scan;
pub(super) mod stand_in;

use super::cargo::compile_error;
use super::ids::RUSTDOC_PREFIX;
use super::{DocPackage, Planned};
use crate::stale_guard::{MAX_CALLS, NextAction, Session};
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_exec::process::Retire;
use fastgate_exec::process::capture::MAX_OUTPUT;
use fastgate_run::case::{CaseId, CaseResult, Reported};
use fastgate_run::contract::{
    CompiledInputs, Executed, Filter, Listing, Report, ResultSink, RunCtx, RunEnd,
};
use fastgate_run::judge::tool_error::ToolError;
use fastgate_run::placement::Placement;
use fastgate_run::process::{Beside, Captured};
use fastgate_workspace::config::{RustBuild, RustTest, project::RunIgnored};
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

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
    begun: Option<Begun>,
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
    if selection.is_some_and(|text| text.contains(char::is_whitespace)) && !packages.is_empty() {
        return unsupported(ctx, "stable rustdoc splits doctest filters at whitespace");
    }
    if packages.is_empty() {
        return result;
    }
    let step = step(settings, planned, selection, width);
    if let Some(stand_in) = stand_in::environment(ctx, packages) {
        let whole = whole(settings, planned, &stand_in);
        let mut whole_cost = |stdout: &str, took| {
            if selection.is_none() && !settings.doc_only {
                beside::Cost::keep(ctx, settings, planned, (stdout, took, step.width));
            }
        };
        match run_call(settings, ctx, &whole, &step, sink, begun, &mut whole_cost).transpose() {
            Some(executed) => {
                let executed = executed.unwrap_or_else(|why| Executed::stopped(*why));
                append(ctx, &mut result, executed);
                return result;
            }
            None => ctx.launcher.note(
                "fastgate: the doctests run again with one Cargo call for each package, because \
                 Cargo did not start fastgate in place of rustdoc",
            ),
        }
    }
    for package in packages {
        let mut build = settings.build.clone();
        build.packages = vec![package.spec.clone()];
        let one = Call {
            build,
            packages: std::slice::from_ref(package),
            stand_in: &[],
        };
        let executed = run_call(settings, ctx, &one, &step, sink, None, &mut |_, _| {})
            .map(|executed| executed.expect("a call without the stand-in places every suite"))
            .unwrap_or_else(|why| Executed::stopped(*why));
        append(ctx, &mut result, executed);
        if !result.faults.is_empty() {
            break;
        }
    }
    result
}

/// One Cargo call and the packages whose doctests it runs.
struct Call<'a> {
    /// The target's build settings, with the packages that Cargo selects.
    build: RustBuild,
    packages: &'a [DocPackage],
    /// The variables that make Cargo start the stand-in for rustdoc, or none.
    stand_in: &'a [(String, String)],
}

impl Call<'_> {
    /// A problem of the call, about the package at `place` or the only one.
    fn problem(
        &self,
        code: &'static fastgate_diag::Code,
        target: &str,
        place: Option<usize>,
        why: &str,
    ) -> Box<Diagnostic> {
        let only = (self.packages.len() == 1).then_some(0);
        let package = place.or(only).map(|place| &self.packages[place].name);
        let package = package.map_or_else(String::new, |name| format!(", package `{name}`"));
        Diagnostic::error(code, format!("target `{target}`{package}: {why}")).boxed()
    }
}

/// The one call over every package of the target.
fn whole<'a>(
    settings: &RustTest,
    planned: &'a Planned<'_>,
    stand_in: &'a [(String, String)],
) -> Call<'a> {
    let mut build = settings.build.clone();
    // The packages of the build that made the target's libraries, so Cargo gives them the
    // same features. The stand-in skips those the target does not test.
    if let Some(asked) = planned.asked.get() {
        build.packages.clone_from(&asked.packages);
        build.features.clone_from(&asked.features);
    }
    Call {
        build,
        packages: planned.doc_packages,
        stand_in,
    }
}

/// What every call of one doctest pass shares.
struct Step<'a> {
    selection: Option<&'a str>,
    /// The folders of packages that the calls build for other targets only.
    others: &'a BTreeSet<std::path::PathBuf>,
    width: u32,
    /// The compiler jobs the run funds, when more than the target's own share.
    jobs: Option<u32>,
    deadline: Instant,
    profile_config: Option<&'a str>,
    incremental_env: Option<&'static str>,
    metadata: &'a crate::metadata::runner::Metadata,
    compiler: &'a std::sync::OnceLock<crate::toolchain::CompilerStamp>,
}

fn step<'a>(
    settings: &RustTest,
    planned: &'a Planned<'_>,
    selection: Option<&'a str>,
    width: Width,
) -> Step<'a> {
    static NONE: BTreeSet<std::path::PathBuf> = BTreeSet::new();
    Step {
        selection,
        others: planned.asked.get().map_or(&NONE, |asked| &asked.others),
        width: fastgate_run::width::test_width(settings.threads, width.tests()),
        jobs: width.funded,
        deadline: planned.deadline,
        profile_config: planned.profile_config,
        incremental_env: planned.incremental_env,
        metadata: planned.metadata,
        compiler: planned.compiler,
    }
}

/// A call whose first Cargo run ended.
pub(super) struct Begun {
    captured: Captured,
    guard: Session,
    took: Duration,
    /// Whether the guard already found every library of the call good.
    verified: bool,
    /// Whether its processes are gone, once that was asked.
    frozen: Option<fastgate_diag::Result<Retire>>,
}

impl Begun {
    fn first(
        settings: &RustTest,
        ctx: &RunCtx<'_>,
        call: &Call<'_>,
        step: &Step<'_>,
        beside: Option<Beside<'_>>,
    ) -> fastgate_diag::Result<Self> {
        let (argv, environment) = invocation(settings, ctx, call, step);
        let (target_dir, build_dir) =
            crate::stale_guard::output_dirs(ctx, &call.build, step.metadata);
        let compiler = step
            .compiler
            .get_or_init(|| super::shared::resolve_compiler(ctx, false))
            .clone();
        let folders = (target_dir.as_path(), build_dir.as_path());
        let mut guard = Session::begin(step.metadata, folders, ctx.invocation, true);
        guard.compiler = compiler;
        let began = Instant::now();
        let captured = run_doc_once(ctx, call, &argv, &environment, step.deadline, beside)?;
        Ok(Self {
            captured,
            guard,
            took: began.elapsed(),
            verified: false,
            frozen: None,
        })
    }

    /// Checks the libraries of a call whose Cargo exited by itself, and records those it compiled.
    /// `false` when Cargo must run again.
    fn verify(&mut self) -> bool {
        self.guard.observe_output(&self.captured.stdout);
        self.verified = matches!(self.guard.end_call(1), Ok(NextAction::Done));
        if self.verified {
            self.guard.record();
        }
        self.verified
    }
}

/// The command and the variables of one call.
fn invocation(
    settings: &RustTest,
    ctx: &RunCtx<'_>,
    call: &Call<'_>,
    step: &Step<'_>,
) -> (Vec<String>, Vec<(String, String)>) {
    let argv = super::args::test_command(
        ctx,
        command(
            &call.build,
            settings.run_ignored,
            step.width,
            step.selection,
        ),
        step.profile_config,
    );
    let mut environment = vec![("RUST_TEST_NOCAPTURE".into(), "0".into())];
    environment.extend_from_slice(call.stand_in);
    environment.extend(step.jobs.map(crate::jobs::variable));
    environment.extend(super::shared::incremental_env_pair(step.incremental_env));
    (argv, environment)
}

/// Runs one call, or ends the one `begun`, and reads its cases. `cost` gets the output and the time
/// of a call that reported every case. `None` when Cargo never started the stand-in it was given, so
/// nothing says which package a case belongs to.
fn run_call(
    settings: &RustTest,
    ctx: &RunCtx<'_>,
    call: &Call<'_>,
    step: &Step<'_>,
    sink: &mut dyn ResultSink,
    begun: Option<Begun>,
    cost: &mut dyn FnMut(&str, Duration),
) -> fastgate_diag::Result<Option<Executed>> {
    let begun = match begun {
        Some(begun) => begun,
        None => Begun::first(settings, ctx, call, step, None)?,
    };
    let Begun {
        mut captured,
        mut guard,
        mut took,
        verified,
        frozen,
    } = begun;
    let not_run = |why: String| call.problem(&code::NOT_RUN, ctx.target, None, &why);
    let frozen = frozen.unwrap_or_else(|| ctx.launcher.freeze());
    let mut retirement = retired(ctx, call, captured.end.killed, frozen);
    let mut retry_lock = None;
    for call_num in 1..=MAX_CALLS {
        if verified || captured.end.killed || retirement.is_some() {
            break;
        }
        guard.observe_output(&captured.stdout);
        match guard.end_call(call_num).map_err(not_run)? {
            NextAction::Done => break,
            NextAction::Retry { reset_units } => {
                if retry_lock.is_none() {
                    let lock_path = guard.retry_lock_path();
                    retry_lock =
                        super::shared::wait_for(ctx, &lock_path, None, None, step.deadline)?;
                }
                let prepared = guard.prepare_retry(reset_units, step.deadline);
                if let Some(note) = prepared.map_err(not_run)? {
                    ctx.launcher.note(&note);
                }
                let (argv, environment) = invocation(settings, ctx, call, step);
                let began = Instant::now();
                captured = run_doc_once(ctx, call, &argv, &environment, step.deadline, None)?;
                took = began.elapsed();
                let frozen = ctx.launcher.freeze();
                retirement = retired(ctx, call, captured.end.killed, frozen);
            }
        }
    }
    guard.record();
    drop(retry_lock);
    let stale_guard = guard.report(ctx.root);
    let compiled_inputs = Some(guard.observed_inputs().into_compiled_inputs(step.others));
    let end = captured.end;
    let groups: Vec<String> = call
        .packages
        .iter()
        .map(|package| format!("{RUSTDOC_PREFIX}{}", package.name))
        .collect();
    let mut scan = scan::Scan::new(
        &groups,
        !call.stand_in.is_empty(),
        step.selection,
        settings.run_ignored,
        ctx.run.budget,
    );
    for line in String::from_utf8_lossy(&captured.stderr).lines() {
        ctx.launcher.note(line);
    }
    let stdout = String::from_utf8_lossy(&captured.stdout);
    for line in stdout.lines() {
        scan.line(line);
        ctx.launcher.note(line);
    }
    let subject = scan.subject();
    let found = scan.finish(end.exit, end.killed);
    if let Some(Placement::Lane(lane)) = ctx.placement {
        let built = !end.killed && !matches!(found, scan::Evidence::BuildFailed);
        crate::builds::lane::built(lane, took, built);
    }
    let (rows, fault) = match found {
        scan::Evidence::Cases(rows) => {
            cost(&stdout, took);
            (rows, None)
        }
        scan::Evidence::Unplaced => return Ok(None),
        scan::Evidence::BuildFailed => (
            Vec::new(),
            Some(ToolError::explain(
                compile_error::printed(&captured.stderr, &|text| ctx.launcher.redact(text)),
                *call.problem(
                    &code::TARGET_FAILED,
                    ctx.target,
                    None,
                    "the doctest package failed to build",
                ),
            )),
        ),
        scan::Evidence::Incomplete(rows, why) => (
            rows,
            Some(*call.problem(&code::NOT_RUN, ctx.target, subject, why)),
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
    Ok(Some(executed))
}

fn run_doc_once(
    ctx: &RunCtx<'_>,
    call: &Call<'_>,
    argv: &[String],
    environment: &[(String, String)],
    deadline: Instant,
    beside: Option<Beside<'_>>,
) -> fastgate_diag::Result<Captured> {
    let cap = deadline
        .checked_duration_since(Instant::now())
        .filter(|cap| !cap.is_zero())
        .ok_or_else(|| {
            call.problem(
                &code::NOT_RUN,
                ctx.target,
                None,
                "the target deadline elapsed before doctests started",
            )
        })?;
    ctx.launcher.testing(|| {
        super::lock_wait::watched(ctx, |watch| match beside {
            Some(beside) => {
                ctx.launcher
                    .run_beside(argv, environment, cap, MAX_OUTPUT, watch, beside)
            }
            None => ctx
                .launcher
                .run_bounded(argv, environment, cap, MAX_OUTPUT, None, watch),
        })
    })
}

fn retired(
    ctx: &RunCtx<'_>,
    call: &Call<'_>,
    killed: bool,
    frozen: fastgate_diag::Result<Retire>,
) -> Option<Diagnostic> {
    match frozen {
        Ok(Retire::Clean) => None,
        Ok(_) if killed => None,
        Ok(_) => Some(*call.problem(
            &code::NOT_RUN,
            ctx.target,
            None,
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

fn command(
    build: &RustBuild,
    policy: RunIgnored,
    width: u32,
    selection: Option<&str>,
) -> Vec<String> {
    let mut argv = [
        "cargo",
        "test",
        "--doc",
        "--no-fail-fast",
        "--color",
        "never",
        "--message-format",
        "json-render-diagnostics",
    ]
    .map(str::to_owned)
    .to_vec();
    argv.extend(super::args::cargo_args(build));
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
    let own = native.faults.len();
    // One error can break both builds. It is told once, as the tests' own.
    if let Listing::Unbuilt(why) = &native.inventory {
        docs.faults
            .retain(|fault| fault.tool_error.is_none() || fault.tool_error != why.tool_error);
    }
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
    } else if !ids.is_empty() {
        // The doctests of other packages ran, so the failed build is a fault beside their cases.
        match std::mem::replace(&mut native.inventory, Listing::Cases(ids)) {
            Listing::Unbuilt(why) => native.faults.insert(own, why),
            Listing::Unknown(why) => native.inventory = Listing::Unknown(why),
            Listing::Missed(_) | Listing::Cases(_) => {}
        }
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
