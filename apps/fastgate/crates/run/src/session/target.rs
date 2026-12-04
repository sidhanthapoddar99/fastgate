//! One target of a run: its folder, log and slice, its runner through the driver, and how its tree
//! ended. A tree that had to be killed, or that could not be seen to end, is a fault in the
//! target's evidence, so the target does not pass.

use super::{
    OwnedSlice, Phase, Request, RustCaseRecordings, SubsetVerdict, TargetReport, around, faulted,
    parts::StopReason,
};
use crate::CaseId;
use crate::builds::{self, Placement, studio};
use crate::cargo_test::CargoTestRunner;
use crate::command::CommandRunner;
use crate::contract::{Filter, Listing, RunCtx};
use crate::driver::{self, Driven, Event};
use crate::folder::Folder;
use crate::go_test::{GoRunner, cache::Source};
use crate::judge::evidence::{Evidence, Pressure};
use crate::judge::mask;
use crate::machine::{CARGO_JOB_BYTES, LoadWatch, RUST_CASE_BYTES, memory_width};
use crate::nextest::{NextestRunner, Schedule};
use crate::process::{Launcher, Retire};
use crate::verdict;
use crate::verdict::TargetStatus;
use fastgate_config::Run;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_queue::{THREADS_ENV, TOOL_WIDTH_ENV_NAMES};
use std::{collections::BTreeMap, time::Instant};

/// One target as the run hands it over.
#[derive(Clone, Copy)]
pub struct In<'a> {
    pub name: &'a str,
    pub run: &'a Run,
    pub index: usize,
    pub share: &'a dyn crate::machine::Share,
    pub slice: Option<&'a OwnedSlice>,
    pub dir: &'a Folder,
    pub filter: Option<&'a Filter>,
    pub part: Option<Part<'a>>,
}

impl In<'_> {
    pub(super) fn lease_value(&self, name: &str) -> Option<String> {
        if self.run.env.contains_key(name) {
            return None;
        }
        let leased = self.share.lease_env().iter().find(|(key, _)| key == name);
        if let Some(width) = self.run.kind.command_width()
            && (name == THREADS_ENV || (leased.is_some() && TOOL_WIDTH_ENV_NAMES.contains(&name)))
        {
            return Some(width.min(self.share.width()).to_string());
        }
        leased.map(|(_, value)| value.clone())
    }

    pub(super) fn ordinary_environment(&self, req: &Request<'_>) -> BTreeMap<String, String> {
        let mut env = super::run_env(req, &self.run.env, self.share);
        if self.run.kind.command_width().is_some() {
            let width_names = std::iter::once(THREADS_ENV).chain(TOOL_WIDTH_ENV_NAMES);
            env.extend(
                width_names.filter_map(|name| {
                    self.lease_value(name).map(|value| (name.to_owned(), value))
                }),
            );
        }
        env
    }
}

#[derive(Clone, Copy)]
pub(super) struct Part<'a> {
    pub parent: &'a str,
    pub index: usize,
}

pub(super) struct Leaf {
    pub report: TargetReport,
    pub outcome: Outcome,
}

pub(super) enum Outcome {
    Passed,
    Filtered,
    Failed(StopReason),
}

enum Build {
    Judged,
    Failed,
}

impl Leaf {
    pub fn blocked(report: TargetReport) -> Self {
        Self {
            report,
            outcome: Outcome::Failed(StopReason::CouldNotRun),
        }
    }
}

/// A part's observations name its parent target and the part, so whoever reads them by target,
/// such as the foreground that owns the parent, sees every one of them.
pub(super) fn in_part<'a>(event: Event<'a>, part: Option<Part<'a>>) -> Event<'a> {
    let Some(part) = part else {
        return event;
    };
    match event {
        Event::Case(mut case) => {
            case.part = Some(case.target);
            case.target = part.parent;
            Event::Case(case)
        }
        Event::Start { target, .. } => Event::Start {
            target: part.parent,
            part: Some(target),
        },
        Event::Around { target, .. } => Event::Around {
            target: part.parent,
            part: Some(target),
        },
        event @ Event::End(..) => event,
    }
}

fn outcome(pass: &Pass) -> Outcome {
    match &pass.verdict {
        v if v.filter_missed => Outcome::Filtered,
        v if v.status == TargetStatus::Passed => Outcome::Passed,
        v if v.status == TargetStatus::Failed => Outcome::Failed(match pass.build {
            Build::Judged => StopReason::CaseFailure,
            Build::Failed => StopReason::BuildFailure,
        }),
        _ => Outcome::Failed(StopReason::CouldNotRun),
    }
}

/// Runs one target. Every fault becomes part of the target's evidence, judged once its tree has
/// retired.
pub(super) fn run(
    req: &Request<'_>,
    t: &In<'_>,
    watch: &LoadWatch,
    progress: &mut dyn FnMut(Event<'_>),
    phase: &mut Phase,
) -> Leaf {
    let log_name = format!("{}.log", t.name);
    let log = t.dir.path().join(&log_name);
    if let fastgate_config::RunKind::PerFile(settings) = &t.run.kind {
        return super::per_file::execute(req, t, settings, watch, progress, phase);
    }
    let width = if uses_cargo(t.run) {
        memory_width(t.share, RUST_CASE_BYTES)
    } else {
        t.share.width()
    };
    if width == 0 {
        let why = format!(
            "target `{}`: the gate grant cannot fund one Rust case ({} MiB)",
            t.name,
            RUST_CASE_BYTES >> 20,
        );
        return Leaf::blocked(faulted(t.name, log, Diagnostic::error(&code::NOT_RUN, why)));
    }
    let route = route(req, t);
    let (folder, launcher) = match launcher(req, t, &log_name, &route) {
        Ok(made) => made,
        Err(d) => return Leaf::blocked(faulted(t.name, log, *d)),
    };
    let none = crate::contract::CasePriorities::default();
    let priorities = req.priorities.get(t.name).unwrap_or(&none);
    let part_order = t.part.map(|part| part_case_order(req, part.parent, t.name));
    let ctx = RunCtx {
        root: req.root,
        target: t.name,
        run: t.run,
        folder: &folder,
        scratch: req.scratch,
        width,
        priorities: &priorities.external,
        case_order: part_order.as_deref().unwrap_or(&priorities.bundled),
        launcher: &launcher,
        subset: req.subset,
        cargo_placement: route.cargo_placement(),
    };
    progress(in_part(
        Event::Start {
            target: t.name,
            part: None,
        },
        t.part,
    ));
    let started = Instant::now();
    let build_seed = seed(req, t, &route, &launcher).into_iter().collect();
    let schedule = if req.fail_fast {
        Schedule::FailFast
    } else {
        Schedule::Full
    };
    let mut note = |event: Event<'_>| progress(in_part(event, t.part));
    let mut pass = judged(&ctx, watch, t.filter, schedule, phase, &mut note);
    if req.fail_fast {
        if pass.first_failed.is_some()
            && let Some(close) = req.close_on_failure
            && let Err(fault) = close()
        {
            pass.verdict.status = TargetStatus::NotRun;
            pass.verdict.diagnostics.push(*fault);
        }
        around::after(&ctx, watch, t.filter, &mut pass, phase, &mut note);
        around::mask(phase, &ctx);
    }
    let key = |raw: &str| match t.part {
        Some(_) => (req.case_key)(&super::parts::case_name(t.name, raw)),
        None => (req.case_key)(raw),
    };
    let outcome = outcome(&pass);
    let has_doctests = pass.verdict.cases.iter().any(|case| {
        let id = &case.result.id.0;
        id.starts_with(crate::cargo_test::AUTOMATIC_DOCTEST_PREFIX) || id.contains("::doctest ")
    });
    let verdict = mask::shown(pass.verdict, &|s| launcher.redact(s), &key);
    let peak_bytes = pass.peak_bytes;
    let report = TargetReport {
        name: t.name.to_owned(),
        status: verdict.status,
        cases: verdict.cases,
        skipped: verdict.skipped,
        diagnostics: verdict.diagnostics,
        filter_missed: verdict.filter_missed,
        tool: pass.tool,
        filterable: pass.filterable,
        wall: started.elapsed(),
        peak_scope: if peak_bytes.is_some() {
            "cgroup slice"
        } else {
            "none"
        },
        peak_bytes,
        busy: pass.busy,
        writes: launcher.writes(),
        build_placement: route.observed(),
        build_seed,
        log,
        parts: Vec::new(),
        observations: launcher.observation().into_iter().collect(),
        artifacts: if has_doctests {
            Vec::new()
        } else {
            launcher.artifacts()
        },
        rust_cases: pass.rust_cases,
        subset: pass.subset,
    };
    Leaf { report, outcome }
}

fn seed(req: &Request<'_>, target: &In<'_>, route: &Route, launcher: &Launcher) -> Option<String> {
    // An observed run must keep its existing input and publication boundary.
    if req.observation.is_some() || launcher.records_rust_cases() {
        return None;
    }
    let placement = route.cargo_placement()?;
    let note = builds::seed::prepare(
        req.root,
        target.run,
        placement,
        req.build_cache.ok(),
        launcher,
    )?;
    let note = launcher.redact(&note);
    launcher.note(&note);
    Some(note)
}

fn part_case_order(
    req: &Request<'_>,
    parent: &str,
    part: &str,
) -> Vec<crate::contract::CasePriority> {
    let prefix = super::parts::case_name(part, "");
    req.priorities
        .get(parent)
        .into_iter()
        .flat_map(|order| &order.bundled)
        .filter_map(|entry| {
            let id = entry.case.0.strip_prefix(&prefix)?;
            Some(crate::contract::CasePriority {
                case: crate::CaseId(id.to_owned()),
                last_failed: entry.last_failed,
                p95: entry.p95,
            })
        })
        .collect()
}

pub(super) struct Pass {
    pub verdict: verdict::Verdict,
    pub first_failed: Option<CaseId>,
    tool: Option<String>,
    filterable: bool,
    pub peak_bytes: Option<u64>,
    pub busy: Option<crate::process::busy::Busy>,
    rust_cases: Option<RustCaseRecordings>,
    subset: Option<SubsetVerdict>,
    build: Build,
}

/// Judges one pass after its producers drained, while the target still owns its guard.
pub(super) fn judged(
    ctx: &RunCtx<'_>,
    watch: &LoadWatch,
    filter: Option<&Filter>,
    schedule: Schedule<'_>,
    phase: &mut Phase,
    progress: &mut dyn FnMut(Event<'_>),
) -> Pass {
    watch.begin_window();
    let slice = ctx.launcher.slice();
    let read = move || crate::process::busy::reading(slice.as_deref());
    let ((driven, finished), busy) = crate::process::busy::watched(&read, || {
        let driven = drive(ctx, filter, schedule, phase, progress);
        (driven, ctx.launcher.finish())
    });
    let mut evidence = driven.evidence;
    evidence.pressure = match watch.window().pressure() {
        Ok(over_full) => Pressure::Measured(over_full),
        Err(why) => Pressure::Unread(Diagnostic::error(
            &code::NOT_RUN,
            format!("target `{}`: {why}", ctx.target),
        )),
    };
    evidence.faults.extend(finished.faults);
    evidence
        .faults
        .extend(retire_fault(ctx.target, finished.retire));
    let verdict = verdict::decide(&evidence);
    let first_failed = around::first_failed(&evidence, &verdict);
    let subset = driven.applied_subset.map(|applied| SubsetVerdict {
        applied,
        cases: verdict
            .cases
            .iter()
            .map(|case| (case.result.id.clone(), case.status))
            .collect(),
    });
    let rust_cases = driven.rust_producer.and_then(|producer| {
        primary_case_evidence(&mut evidence, &verdict, schedule, subset.as_ref(), producer)
    });
    Pass {
        verdict,
        first_failed,
        tool: driven.tool,
        filterable: driven.filterable,
        peak_bytes: finished.peak_bytes,
        busy,
        rust_cases,
        subset,
        build: match evidence.selection {
            Listing::Unbuilt(_) => Build::Failed,
            _ if evidence
                .faults
                .iter()
                .any(|d| d.code.id == code::TARGET_FAILED.id) =>
            {
                Build::Failed
            }
            _ => Build::Judged,
        },
    }
}

fn primary_case_evidence(
    evidence: &mut Evidence,
    verdict: &verdict::Verdict,
    schedule: Schedule<'_>,
    subset: Option<&SubsetVerdict>,
    producer: crate::folder::RustProducerLease,
) -> Option<RustCaseRecordings> {
    if matches!(schedule, Schedule::Around(_))
        || !evidence.faults.is_empty()
        || verdict.status != TargetStatus::Passed
    {
        return None;
    }
    let Listing::Cases(selected) = &evidence.selection else {
        return None;
    };
    let mut observed = evidence.rust_cases.take()?;
    let passed: std::collections::BTreeSet<_> = verdict
        .cases
        .iter()
        .filter(|case| case.status == verdict::CaseStatus::Passed && !case.result.retried())
        .map(|case| &case.result.id)
        .collect();
    observed.cases.retain(|record| passed.contains(&record.id));
    Some(RustCaseRecordings {
        inventory: subset
            .map_or(selected.as_slice(), |judged| judged.applied.inventory())
            .to_vec(),
        evidence: observed,
        producer,
    })
}

enum Route {
    Native(Placement),
    Studio(studio::Entry),
}

impl Route {
    fn observed(self) -> Placement {
        match self {
            Self::Native(placement) => placement,
            Self::Studio(entry) if entry.routed() => Placement::Ram(entry.target),
            Self::Studio(_) => {
                Placement::Disk("Studio did not start the managed native Cargo route".into())
            }
        }
    }

    fn cargo_placement(&self) -> Option<&Placement> {
        match self {
            Self::Native(placement) => Some(placement),
            Self::Studio(_) => None,
        }
    }

    fn environment(&self) -> Vec<(String, String)> {
        match self {
            Self::Native(_) => Vec::new(),
            Self::Studio(entry) => entry.environment().to_vec(),
        }
    }
}

fn route(req: &Request<'_>, t: &In<'_>) -> Route {
    if let Some(reason) = req.checkout_builds {
        return Route::Native(builds::retained_placement(req.root, t.run, reason));
    }
    if !studio::applies(req.root, t.run) {
        return Route::Native(builds::placement(req.root, t.run, req.build_cache));
    }
    let entry = req.build_cache.map_err(str::to_owned).and_then(|cache| {
        let part = t
            .part
            .map_or_else(|| "target".to_owned(), |part| part.index.to_string());
        let scratch = Folder::claim(
            &req.scratch
                .staging()
                .join(format!("studio-cargo-{}-{part}", t.index)),
        )?;
        let scope = target_slice(t).ok_or("the Studio Cargo entry has no verified target scope")?;
        studio::prepare(req.root, t.run, cache, &scratch, &scope.name)
    });
    match entry {
        Ok(entry) => Route::Studio(entry),
        Err(why) => Route::Native(Placement::Disk(why)),
    }
}

pub(super) fn target_slice(t: &In<'_>) -> Option<crate::process::scope::Slice> {
    t.slice.map(|s| match t.part {
        Some(part) => s.part(t.index, part.index),
        None => s.target(t.index),
    })
}

/// The target's folder, made by this run alone, and the launcher that starts its children in its
/// own slice.
fn launcher(
    req: &Request<'_>,
    t: &In<'_>,
    log_name: &str,
    route: &Route,
) -> fastgate_diag::Result<(Folder, Launcher)> {
    let folder = t
        .dir
        .claim_child(t.name)
        .map_err(|why| Box::new(Diagnostic::error(&code::CANNOT_START, why)))?;
    let slice = target_slice(t);
    let cwd = t.run.cwd.as_deref().unwrap_or(req.root);
    let mut watched = super::observation::target(req, t)?;
    let result_cache = req.observation.is_some_and(|plan| plan.result_cache);
    let explicit = ((watched.is_none() || result_cache)
        && t.part.is_none()
        && req.staging.is_none())
    .then(|| super::CommandEnvironment::for_target(req.config, t.name, req.root))
    .flatten()
    .map(|env| {
        env.values(|name| match name {
            "FASTGATE_RUN_DIR" => Some(req.scratch.staging().to_string_lossy().into_owned()),
            "FASTGATE_SLICE" => slice.as_ref().map(|slice| slice.name.clone()),
            _ => t.lease_value(name),
        })
    })
    .transpose()
    .map_err(|why| Box::new(Diagnostic::error(&code::CANNOT_START, why.to_string())))?;
    let uses_explicit_environment = explicit.is_some();
    let mut env = explicit
        .or_else(|| watched.as_ref().and_then(|w| w.environment.clone()))
        .unwrap_or_else(|| t.ordinary_environment(req));
    env.extend(route.environment());
    if matches!(t.run.kind, fastgate_config::RunKind::Go(_)) {
        Source::of(&t.run.env).apply(&mut env, req.go_cache)?;
    }
    if uses_cargo(t.run) && (req.queue_job || t.share.gate_memory().is_some()) {
        let width = memory_width(t.share, CARGO_JOB_BYTES).max(1);
        // Stay within this job's grant even if a checkout or its environment asks for more.
        let jobs = env.get("CARGO_BUILD_JOBS").map_or(width, |configured| {
            configured
                .parse::<u32>()
                .ok()
                .filter(|jobs| *jobs > 0)
                .map_or(width, |jobs| jobs.min(width))
        });
        env.insert("CARGO_BUILD_JOBS".into(), jobs.to_string());
    }
    if let Some(watched) = watched.as_mut().filter(|watched| watched.narrow) {
        route.recording_roots(&mut watched.recorder, req, t.run, cwd, &env);
    }
    let launcher = Launcher::new(cwd, &t.run.wrap, &env, t.dir, log_name, slice)?
        .with_redactor(super::run_redactor(req.config, req.filter))
        .with_work_check(t.share.work_check())
        .with_lease_slice(if req.queue_job { t.share.slice() } else { None })
        .with_unit_evidence(t.share.hold_unit())
        .with_artifact_capture(req.root, req.cache_artifacts)
        .with_rust_case_recording(super::observation::rust_cases(req, t));
    let launcher = match watched {
        Some(watched) if uses_explicit_environment => launcher
            .with_recorder(watched.recorder, true, watched.narrow)
            .with_explicit_environment(),
        Some(watched) => launcher.with_recorder(
            watched.recorder,
            watched.environment.is_some(),
            watched.narrow,
        ),
        None if uses_explicit_environment => launcher.with_explicit_environment(),
        None => launcher,
    };
    let launcher = if let Some(home) = req
        .observation
        .and_then(|watch| watch.stable_temp_home.as_deref())
    {
        launcher.with_stable_temp(home, req.root, t.name)
    } else {
        launcher
    };
    Ok((folder, super::staging::constrain(launcher, req, t.run)?))
}

fn uses_cargo(run: &Run) -> bool {
    matches!(
        run.kind,
        fastgate_config::RunKind::Nextest(_) | fastgate_config::RunKind::CargoTest(_)
    )
}

impl Route {
    fn recording_roots(
        &self,
        recorder: &mut fastgate_observe::Recorder,
        req: &Request<'_>,
        run: &Run,
        cwd: &std::path::Path,
        env: &BTreeMap<String, String>,
    ) {
        let mut paths = match builds::recording_outputs(req.root, run) {
            Ok(paths) => paths,
            Err(why) => {
                recorder.refuse(fastgate_observe::Unkeyable::UnsupportedOperation(why));
                return;
            }
        };
        match self {
            Self::Studio(entry) => paths.push(entry.target.clone()),
            Self::Native(
                Placement::Ram(path)
                | Placement::RamBuildDir(path)
                | Placement::DiskBuildDir(path, _),
            ) => paths.push(path.clone()),
            Self::Native(Placement::Disk(_) | Placement::Mixed) => {}
        }
        if matches!(run.kind, fastgate_config::RunKind::Go(_)) {
            paths.extend(Source::disk_path(cwd, env));
        }
        for path in paths
            .into_iter()
            .filter_map(|path| path.canonicalize().ok())
        {
            if path != req.root && path != cwd && path.parent().is_some() {
                recorder.scratch(path);
            }
        }
    }
}

fn drive(
    ctx: &RunCtx<'_>,
    filter: Option<&Filter>,
    schedule: Schedule<'_>,
    phase: &mut Phase,
    progress: &mut dyn FnMut(Event<'_>),
) -> Driven {
    if let Some(r) = NextestRunner::of(&ctx.run.kind) {
        driver::drive(&r.scheduled(schedule), ctx, filter, phase, progress)
    } else if let Some(r) = CargoTestRunner::of(&ctx.run.kind) {
        driver::drive(&r, ctx, filter, phase, progress)
    } else if let Some(r) = GoRunner::of(&ctx.run.kind) {
        driver::drive(&r, ctx, filter, phase, progress)
    } else if let Some(r) = CommandRunner::of(&ctx.run.kind) {
        driver::drive(&r, ctx, filter, phase, progress)
    } else {
        let d = Diagnostic::error(
            &fastgate_diag::codes::cli::INTERNAL,
            format!("target `{}` has a runner this build cannot run", ctx.target),
        );
        Driven {
            evidence: Evidence::stopped(ctx.target, d),
            tool: None,
            applied_subset: None,
            rust_producer: None,
            filterable: false,
        }
    }
}

/// The fault of a tree that did not end by itself.
pub fn retire_fault(name: &str, retire: Retire) -> Option<Diagnostic> {
    let what = match retire {
        Retire::Clean => return None,
        Retire::Killed => {
            "processes it left running after its command ended were killed, so its work may be unfinished"
        }
        Retire::Unknown => {
            "processes it left running could not be killed or could not be seen to end"
        }
    };
    Some(Diagnostic::error(
        &code::INTERRUPTED,
        format!("target `{name}`: {what}"),
    ))
}

/// A target the config has no run for, which the caller should never ask for.
pub fn unknown(req: &Request<'_>, name: &str) -> TargetReport {
    let d = Diagnostic::error(
        &fastgate_diag::codes::cli::INTERNAL,
        format!("target `{name}` was asked for, but the config has no run for it"),
    );
    faulted(name, req.dir.path().join(format!("{name}.log")), d)
}

#[cfg(test)]
mod cargo_placement_tests {
    use super::*;
    use std::fs;
    use std::process::Command;

    #[test]
    fn independent_nested_cargo_fixtures_keep_their_own_targets() {
        let fixture = tempfile::tempdir_in("/dev/shm").expect("fixture tmpfs");
        let root = fixture.path();
        for (name, source) in [
            (
                "first",
                "#[test] fn first() { println!(\"proof-of-first\"); }",
            ),
            (
                "second",
                "#[test] fn second() { println!(\"proof-of-second\"); }",
            ),
        ] {
            let nested = root.join(name);
            fs::create_dir_all(nested.join("src")).expect("nested crate");
            fs::write(
                nested.join("Cargo.toml"),
                "[package]\nname = 'same-fixture'\nversion = '0.1.0'\nedition = '2024'\n",
            )
            .expect("nested manifest");
            fs::write(nested.join("src/lib.rs"), source).expect("nested sources");
        }
        fs::create_dir(root.join("src")).expect("outer sources");
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = 'outer-fixture'\nedition = '2024'\n",
        )
        .expect("outer manifest");
        fs::write(
            root.join("src/lib.rs"),
            r#"
#[test]
fn nested_cargo() {
    use std::{path::Path, process::Command};
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    for name in ["first", "second"] {
        let nested = root.join(name);
        let output = Command::new(env!("CARGO"))
            .args(["test", "--offline", "--quiet", "--", "--nocapture"])
            .current_dir(&nested)
            .output().unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stdout).contains(&format!("proof-of-{name}")));
        assert!(nested.join("target/debug").is_dir(), "nested Cargo used a foreign target");
    }
}
"#,
        )
        .expect("code that invokes both nested workers");
        let ram = root.join("ram").join("outer");
        let route = Route::Native(Placement::Ram(ram.clone()));
        let base = ["cargo", "test", "--offline", "--quiet"]
            .map(String::from)
            .to_vec();
        let argv = route
            .cargo_placement()
            .expect("managed route")
            .cargo_command(base);
        let output = Command::new(env!("CARGO"))
            .args(&argv[1..])
            .current_dir(root)
            .env_remove("CARGO_TARGET_DIR")
            .env_remove("CARGO_BUILD_TARGET_DIR")
            .env_remove("CARGO_BUILD_BUILD_DIR")
            .envs(route.environment())
            .output()
            .expect("outer Cargo");
        assert!(output.status.success(), "{output:?}");
        assert!(
            ram.join("debug").is_dir(),
            "the outer target uses the admitted placement"
        );
    }
}
