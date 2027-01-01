//! A target's doctests: one guarded Cargo call over the target's own packages, so it uses the
//! libraries that the target's build left. Where fastgate cannot place its suites, one call for
//! each package. The one call can begin beside the target's cases, as [`beside`] says.

pub(super) mod beside;
mod scan;
pub(super) mod stand_in;

use super::cargo::compile_error;
use super::ids::RUSTDOC_PREFIX;
use super::shared::turn::Funded;
use super::{DocPackage, Planned};
use crate::stale_guard::{MAX_CALLS, NextAction, Session};
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_exec::process::Retire;
use fastgate_exec::process::capture::MAX_OUTPUT;
use fastgate_reuse::compiled::CompiledInputs;
use fastgate_run::case::{CaseId, CaseResult, Reported};
use fastgate_run::contract::{Executed, Filter, Listing, Report, ResultSink, RunCtx, RunEnd};
use fastgate_run::judge::tool_error::ToolError;
use fastgate_run::placement::Placement;
use fastgate_run::process::{Apart, Captured, Launcher, Stop};
use fastgate_workspace::config::{RustBuild, RustTest, project::RunIgnored};
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

pub(super) fn is_doc(id: &CaseId) -> bool {
    id.group()
        .is_some_and(|group| group.starts_with(RUSTDOC_PREFIX))
}

/// How a doctest pass runs beside the run's other work.
#[derive(Clone, Copy)]
pub(super) struct Turns<'a> {
    /// The most doctests that run at once, before the target's own cap.
    pub tests: u32,
    /// Waits for the turn of one Cargo call, which rustdoc compiles in as well as runs tests. Each
    /// call takes its own, so none is held while a retry waits for another build's lock.
    pub take: &'a dyn Fn() -> fastgate_diag::Result<Funded>,
}

/// Whether a run can hand `filter` to rustdoc. Cargo passes it through rustdoc's `--test-args`,
/// which splits on whitespace, as a doctest's own name does.
pub(super) fn takes(filter: &Filter) -> bool {
    match filter {
        Filter::Holds(texts) => !texts.iter().any(|text| spaced(text)),
        Filter::Case(id) => !is_doc(id),
        Filter::Files(_) => false,
    }
}

fn spaced(text: &str) -> bool {
    text.contains(char::is_whitespace)
}

pub(super) fn run(
    settings: &RustTest,
    ctx: &RunCtx<'_>,
    planned: &Planned<'_>,
    filter: Option<&Filter>,
    sink: &mut dyn ResultSink,
    turns: Turns<'_>,
    begun: Option<Begun>,
) -> Executed {
    let packages = planned.doc_packages;
    let mut result = evidence(Vec::new(), Some(0), false, None);
    if !settings.doc_only && !settings.build.targets.is_default() {
        return result;
    }
    // What the run asks for replaces what the config names.
    let selection = match filter {
        Some(Filter::Case(id)) if is_doc(id) => {
            return unsupported(ctx, "stable rustdoc cannot receive an exact doctest name");
        }
        Some(Filter::Case(_) | Filter::Files(_)) => return result,
        Some(Filter::Holds(texts)) => texts.as_slice(),
        None => &settings.names.parts,
    };
    let mut words = selection.iter().chain(settings.names.parts_left_out());
    if words.any(|text| spaced(text)) && !packages.is_empty() {
        return unsupported(ctx, "stable rustdoc splits doctest filters at whitespace");
    }
    if packages.is_empty() {
        if settings.doc_only && planned.automatic_docs {
            result.faults.push(Diagnostic::error(
                &code::NO_TESTS,
                format!(
                    "target `{}`: none of its packages supports doctests, so remove this doctest group",
                    ctx.target
                ),
            ));
        }
        return result;
    }
    let step = step(settings, planned, selection, turns);
    if let Some(stand_in) = stand_in::environment(ctx, planned) {
        let whole = whole(settings, planned, &stand_in);
        let mut whole_cost = |stdout: &str, took, width| {
            if stand_in.skipped.is_empty() && selection.is_empty() && !settings.doc_only {
                beside::Cost::keep(ctx, settings, planned, (stdout, took, width));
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
                 fastgate could not identify every rustdoc call",
            ),
        }
    }
    for package in packages {
        let mut build = settings.build.clone();
        build.packages = vec![package.spec.clone()];
        let one = Call {
            build,
            packages: std::slice::from_ref(package),
            stand_in: None,
        };
        let executed = run_call(settings, ctx, &one, &step, sink, None, &mut |_, _, _| {})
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
    stand_in: Option<&'a stand_in::StandIn>,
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
    stand_in: &'a stand_in::StandIn,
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
        stand_in: Some(stand_in),
    }
}

/// What every call of one doctest pass shares.
struct Step<'a> {
    /// The texts of which a case's name holds one; none runs every doctest.
    selection: &'a [String],
    /// The folders of packages that the calls build for other targets only.
    others: &'a BTreeSet<std::path::PathBuf>,
    width: u32,
    turn: &'a dyn Fn() -> fastgate_diag::Result<Funded>,
    deadline: Instant,
    profile_config: Option<&'a str>,
    incremental_env: Option<&'static str>,
    metadata: &'a crate::metadata::runner::Metadata,
    compiler: &'a std::sync::OnceLock<crate::toolchain::CompilerStamp>,
}

impl Step<'_> {
    /// How many doctests a call on `turn` runs at once. Each compiles too, so no more run than the
    /// memory of its jobs allows.
    fn at_once(&self, turn: &Funded) -> u32 {
        turn.jobs().map_or(self.width, |jobs| jobs.min(self.width))
    }
}

fn step<'a>(
    settings: &RustTest,
    planned: &'a Planned<'_>,
    selection: &'a [String],
    turns: Turns<'a>,
) -> Step<'a> {
    static NONE: BTreeSet<std::path::PathBuf> = BTreeSet::new();
    Step {
        selection,
        others: planned.asked.get().map_or(&NONE, |asked| &asked.others),
        width: fastgate_run::width::test_width(settings.parallel, turns.tests),
        turn: turns.take,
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
    /// How many doctests it ran at once.
    width: u32,
    /// Whether the guard already found every library of the call good.
    verified: bool,
    /// Whether its processes are gone.
    retired: fastgate_diag::Result<Retire>,
}

impl Begun {
    fn first(
        settings: &RustTest,
        ctx: &RunCtx<'_>,
        call: &Call<'_>,
        step: &Step<'_>,
        (turn, stop): (Funded, Option<Stop<'_>>),
    ) -> fastgate_diag::Result<Self> {
        let (target_dir, build_dir) =
            crate::stale_guard::output_dirs(ctx, &call.build, step.metadata);
        let compiler = step
            .compiler
            .get_or_init(|| super::shared::resolve_compiler(ctx))
            .clone();
        let folders = (target_dir.as_path(), build_dir.as_path());
        let mut guard = Session::begin(step.metadata, folders, ctx.invocation, true);
        guard.compiler = compiler;
        guard.track_lane(ctx.placement);
        let width = step.at_once(&turn);
        let began = Instant::now();
        let (captured, retired) = run_doc_once(settings, ctx, call, step, turn, stop)?;
        Ok(Self {
            captured,
            guard,
            took: began.elapsed(),
            width,
            verified: false,
            retired,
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
    turn: &Funded,
) -> (Vec<String>, Vec<(String, String)>) {
    let argv = super::args::test_command(
        ctx,
        command(
            &call.build,
            settings.run_ignored,
            step.at_once(turn),
            (&more(settings), step.selection),
        ),
        step.profile_config,
    );
    let mut environment = vec![("RUST_TEST_NOCAPTURE".into(), "0".into())];
    if let Some(stand_in) = call.stand_in {
        environment.extend_from_slice(&stand_in.env);
    }
    let jobs = |jobs| crate::jobs::variable(crate::jobs::within(jobs, &ctx.run.env));
    environment.extend(turn.jobs().map(jobs));
    environment.extend(super::shared::incremental_env_pair(step.incremental_env));
    environment.extend(super::ram_writer(ctx));
    (argv, environment)
}

/// Runs one call, or ends the one `begun`, and reads its cases. `cost` gets the output, the time and
/// the width of a call that reported every case. `None` when Cargo never started the stand-in it was given, so
/// nothing says which package a case belongs to.
fn run_call(
    settings: &RustTest,
    ctx: &RunCtx<'_>,
    call: &Call<'_>,
    step: &Step<'_>,
    sink: &mut dyn ResultSink,
    begun: Option<Begun>,
    cost: &mut dyn FnMut(&str, Duration, u32),
) -> fastgate_diag::Result<Option<Executed>> {
    let begun = match begun {
        Some(begun) => begun,
        // Before the compiler is asked and the folder is read, so both follow the build before.
        None => Begun::first(settings, ctx, call, step, ((step.turn)()?, None))?,
    };
    let Begun {
        mut captured,
        mut guard,
        mut took,
        mut width,
        verified,
        retired: gone,
    } = begun;
    let not_run = |why: String| call.problem(&code::NOT_RUN, ctx.target, None, &why);
    let mut retirement = retired(ctx, call, captured.end.killed, gone);
    let mut retry_lock = None;
    for call_num in 1..=MAX_CALLS {
        if verified || captured.end.killed || retirement.is_some() {
            break;
        }
        guard.observe_output(&captured.stdout);
        if !guard.next_call(
            call_num,
            &mut retry_lock,
            |session| {
                let limit = (step.deadline, std::thread::sleep as fn(Duration));
                super::shared::wait_for(ctx, &session.retry_lock_path(), limit)
            },
            || super::clock::real(step.deadline),
            not_run,
            |note| ctx.launcher.note(note),
        )? {
            break;
        }
        let turn = (step.turn)()?;
        width = step.at_once(&turn);
        let began = Instant::now();
        let gone;
        (captured, gone) = run_doc_once(settings, ctx, call, step, turn, None)?;
        took = began.elapsed();
        retirement = retired(ctx, call, captured.end.killed, gone);
    }
    guard.record();
    if captured.end.exit == Some(0) && !captured.end.killed && retirement.is_none() {
        guard.keep_units();
    }
    drop(retry_lock);
    ctx.build_ended();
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
        call.stand_in.map(|s| &s.skipped),
        step.selection,
        settings.run_ignored,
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
            if let Some(stand_in) = call.stand_in {
                for &place in &stand_in.skipped {
                    let name = &call.packages[place].name;
                    ctx.launcher.note(&format!("fastgate: doctests of {name} did not run because the change did not reach that package"));
                }
            }
            cost(&stdout, took, width);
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
    executed.built.stale_guard = stale_guard;
    executed.built.compiled_inputs = compiled_inputs;
    if let Some(why) = retirement {
        executed.faults.push(why);
    }
    Ok(Some(executed))
}

/// Runs the call once on what `turn` holds, until `stop` says so, and says how it ended and whether
/// its processes are gone.
fn run_doc_once(
    settings: &RustTest,
    ctx: &RunCtx<'_>,
    call: &Call<'_>,
    step: &Step<'_>,
    mut turn: Funded,
    stop: Option<Stop<'_>>,
) -> fastgate_diag::Result<(Captured, fastgate_diag::Result<Retire>)> {
    let (argv, environment) = invocation(settings, ctx, call, step, &turn);
    let argv = super::args::qualify(step.metadata, ctx.root, &argv);
    let environment = &super::cargo::asking_only(&environment);
    let cap = step
        .deadline
        .checked_duration_since(super::clock::now())
        .filter(|cap| !cap.is_zero())
        .ok_or_else(|| {
            call.problem(
                &code::NOT_RUN,
                ctx.target,
                None,
                "the target deadline elapsed before doctests started",
            )
        })?;
    let run = |launcher: &Launcher| {
        super::lock_wait::watched(ctx, |watch| {
            launcher.run_bounded(&argv, environment, cap, MAX_OUTPUT, watch, stop)
        })
    };
    let until = super::clock::real(step.deadline);
    // Nothing else of the target runs beside a call that could not be shown gone apart.
    turn.launching();
    let apart = || ctx.launcher.apart(until, run);
    let Apart { ran, retired } = ctx.launcher.testing(apart);
    if let Err(why) = turn.settle(&retired) {
        return Err(super::incomplete(ctx, why));
    }
    match (ran, retired) {
        (Ok(captured), retired) => Ok((captured, retired)),
        (Err(_), Err(why)) | (Err(why), Ok(_)) => Err(why),
    }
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

/// The words that the config adds for libtest: its flags, and the parts of names it leaves out.
fn more(settings: &RustTest) -> Vec<String> {
    let except = settings.names.parts_left_out();
    let except = except.flat_map(|part| ["--skip".to_owned(), part.clone()]);
    settings.flags.iter().cloned().chain(except).collect()
}

fn command(
    build: &RustBuild,
    policy: RunIgnored,
    width: u32,
    (more, selection): (&[String], &[String]),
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
    argv.extend_from_slice(more);
    // libtest runs a case whose name holds any of the texts after the `--`.
    if !selection.is_empty() {
        argv.push("--".into());
        argv.extend(selection.iter().cloned());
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
    let (tests, docs_built) = (&mut native.built, docs.built);
    merge_guard(&mut tests.stale_guard, docs_built.stale_guard);
    merge_compiled_inputs(&mut tests.compiled_inputs, docs_built.compiled_inputs);
    let Listing::Cases(mut ids) = docs.inventory else {
        match docs.inventory {
            Listing::Unknown(why) | Listing::Unbuilt(why) | Listing::Missed(why) => {
                native.faults.push(why)
            }
            Listing::Cases(_) | Listing::Untested(_) => unreachable!(),
        }
        return;
    };
    // No doctest runs after a build of the tests that failed, so the tests were listed.
    if let Listing::Cases(existing) = &mut native.inventory {
        existing.append(&mut ids);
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
