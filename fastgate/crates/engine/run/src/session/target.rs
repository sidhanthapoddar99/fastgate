//! One target of a run: its folder, log and slice, its runner through the driver, and how its tree
//! ended. A tree that had to be killed, or that could not be seen to end, is a fault in the
//! target's evidence, so the target does not pass.

use super::{Phase, Request, RunUnit, TargetReport, around, faulted, parts::StopReason};
use crate::CaseId;
use crate::command::CommandRunner;
use crate::contract::{Filter, Listing, RunCtx, Schedule, ToolReplay};
use crate::driver::{self, Driven, Event};
use crate::judge::evidence::Evidence;
use crate::judge::mask;
use crate::judge::said::{self, Folders, Reached};
use crate::language::{CaseMemory, Languages};
use crate::machine::LoadWatch;
use crate::process::{Launcher, clock};
use crate::running::Looks;
use crate::skips::SkipList;
use crate::verdict;
use crate::verdict::{CaseStatus, TargetStatus};
use crate::verdict_cache::LeadsBack;
use fastgate_base::env::{THREADS_ENV, TOOL_WIDTH_ENV_NAMES};
use fastgate_base::fs::claimed::Claimed as Folder;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_exec::process::{Retire, left::Left};
use fastgate_workspace::config::{Run, RunKind};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

/// One target as the run hands it over.
#[derive(Clone, Copy)]
pub(super) struct In<'a> {
    pub name: &'a str,
    pub run: &'a Run,
    pub index: usize,
    pub share: &'a dyn crate::machine::Share,
    pub slice: Option<&'a RunUnit>,
    pub dir: &'a Folder,
    pub filter: Option<&'a Filter>,
    pub part: Option<Part<'a>>,
    /// Who names the compiler of a build that other targets of the run may use, unless the
    /// target's own snapshot already did.
    pub compiler: crate::contract::BuilderCompiler<'a>,
}

impl In<'_> {
    pub(super) fn case_width(&self, req: &Request<'_>) -> u32 {
        let width = self.share.width();
        let memory = req.languages.case_memory(self.run);
        memory
            .zip(self.share.allowance())
            .map_or(width, |(each, all)| all.width(width, each.bytes))
    }

    /// Why `needed` of the target's processes cannot run at once in the run's memory, when they
    /// cannot. The caller has checked the threads.
    pub(super) fn unfunded(&self, req: &Request<'_>, needed: u32) -> Option<String> {
        let funded = self.case_width(req);
        (funded < needed).then(|| unfunded(needed, funded, req.languages.unfunded_case(self.run)))
    }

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

    pub(super) fn environment(&self, req: &Request<'_>) -> BTreeMap<String, String> {
        let mut env = super::environment::run(req.root, &req.staging(), &self.run.env, self.share);
        if self.run.kind.command_width().is_some() {
            let width_names = std::iter::once(THREADS_ENV).chain(TOOL_WIDTH_ENV_NAMES);
            env.extend(
                width_names.filter_map(|name| {
                    self.lease_value(name).map(|value| (name.to_owned(), value))
                }),
            );
        }
        if let Some(language) = req.languages.of(self.run) {
            language.limit_env(self.share, req.queue_job, &mut env);
        }
        env
    }

    /// Every file in a command target inherits the same environment.
    fn launch_env(
        &self,
        req: &Request<'_>,
        replay: ToolReplay,
    ) -> fastgate_diag::Result<BTreeMap<String, String>> {
        let cwd = self.run.cwd.as_deref().unwrap_or(req.root);
        let started = crate::verdict_cache::started(self.run);
        super::environment::refuse_hidden((req.root, cwd), &self.run.env, started)?;
        let mut env = self.environment(req);
        if req.config.strict_env {
            let root = match self.run.kind {
                RunKind::PerFile(_) => self.run.cwd.as_deref().unwrap_or(req.root),
                _ => req.root,
            };
            env = super::environment::strict(req.config, req.languages, root, &self.run.env, env)?;
        }
        if replay == ToolReplay::Off
            && let Some(command) = super::go_flags::Command::target(req.root, self.run)
        {
            req.languages
                .go_flags
                .guard(command, &mut env, req.config.strict_env)?;
        }
        Ok(env)
    }
}

/// The words for a run's memory that holds `funded` processes of `each` size where `needed` must
/// run at once.
fn unfunded(needed: u32, funded: u32, each: Option<CaseMemory>) -> String {
    let one = each.map_or("one case".to_owned(), |each| {
        format!("one {} ({} MiB)", each.what, each.bytes >> 20)
    });
    if needed == 1 {
        return format!("the run's memory cannot fund {one}");
    }
    format!(
        "{needed} processes must run at once, and the run's memory funds {funded}, counting {one} for each"
    )
}

#[cfg(test)]
#[test]
fn a_lack_of_memory_is_said_as_one() {
    let each = CaseMemory {
        bytes: 3 << 29,
        what: "Rust case",
    };
    assert_eq!(
        unfunded(1, 0, Some(each)),
        "the run's memory cannot fund one Rust case (1536 MiB)"
    );
    assert_eq!(
        unfunded(1, 0, None),
        "the run's memory cannot fund one case"
    );
    assert_eq!(
        unfunded(4, 2, Some(each)),
        "4 processes must run at once, and the run's memory funds 2, counting one Rust case (1536 MiB) for each"
    );
}

#[derive(Clone, Copy)]
pub(super) struct Part<'a> {
    pub parent: &'a str,
    pub index: usize,
}

pub(super) struct Leaf {
    pub retired: bool,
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
    pub(super) fn blocked(report: TargetReport) -> Self {
        Self {
            report,
            outcome: Outcome::Failed(StopReason::CouldNotRun),
            retired: true,
        }
    }

    pub(super) fn reused(report: TargetReport) -> Self {
        Self {
            report,
            outcome: Outcome::Passed,
            retired: true,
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
        event @ (Event::End(..) | Event::Step(..)) => event,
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
    workers: Option<&mut super::resources::Workers>,
    (watch, programs, replay): (
        &LoadWatch,
        Option<&crate::contract::Programs>,
        crate::contract::ToolReplay,
    ),
    progress: &mut dyn FnMut(Event<'_>),
    phase: &mut Phase,
    (probes, test_files, leads_back): (
        Option<crate::verdict_cache::Probes<'_>>,
        Option<&[String]>,
        Option<bool>,
    ),
) -> Leaf {
    let scoped_target = In {
        run: req.scoped.get(t.name).unwrap_or(t.run),
        ..*t
    };
    let t = &scoped_target;
    let log_name = format!("{}.log", t.name);
    let log = t.dir.path().join(&log_name);
    let env = match t.launch_env(req, replay) {
        Ok(env) => env,
        Err(fault) => return Leaf::blocked(faulted(t.name, log, *fault)),
    };
    // Only a selected case may borrow outputs. Cargo and the listing
    // process use the ordinary target launcher.
    let (cases, workers) = if t.run.kind.case_resources() {
        (
            workers
                .as_deref()
                .map(|w| super::resources::Cases::new(req, t, w)),
            None,
        )
    } else {
        (None, workers)
    };
    if let RunKind::PerFile(settings) = &t.run.kind {
        return super::per_file::execute(
            req,
            t,
            settings,
            (env, cases.as_ref()),
            watch,
            progress,
            phase,
        );
    }
    let width = t.case_width(req);
    if let Some(why) = t.unfunded(req, 1) {
        let why = format!("target `{}`: {why}", t.name);
        return Leaf::blocked(faulted(t.name, log, Diagnostic::error(&code::NOT_RUN, why)));
    }
    let placement = req.languages.placement(req.root, t.run, req.build_cache);
    let pool_copies = workers.as_deref().and_then(|w| w.pool);
    let leads_back = leads_back.map_or_else(
        || LeadsBack::unknown(&t.run.env, (req.invocation_folder, req.case_key)),
        LeadsBack::known,
    );
    let (folder, launcher) = match launcher(req, t, &log_name, env, workers) {
        Ok(made) => made,
        Err(d) => return Leaf::blocked(faulted(t.name, log, *d)),
    };
    let priorities = req.priorities.get(t.name).map_or(&[][..], Vec::as_slice);
    let part_order = t.part.map(|part| part_case_order(req, part.parent, t.name));
    let left_out = crate::skips::left_out(t.run, t.filter);
    let mut ctx = RunCtx {
        root: req.root,
        target: t.name,
        run: t.run,
        folder: &folder,
        invocation_folder: req.invocation_folder,
        scratch: req.scratch,
        left_out: &left_out,
        width,
        pool_copies,
        case_order: part_order.as_deref().unwrap_or(priorities),
        changed: req.changed,
        launcher: &launcher,
        cases: cases.as_ref(),
        invocation: req.invocation,
        placement: Some(&placement),
        builder_compiler: t.compiler,
        probes,
        test_files,
        leads_back,
        programs,
        replay,
        part_of: t.part.map(|part| part.parent),
        hears: req.hears,
    };
    progress(in_part(
        Event::Start {
            target: t.name,
            part: None,
        },
        t.part,
    ));
    let started = Instant::now();
    let waits = WaitsFrom::start(t.run);
    let schedule = if req.fail_fast {
        Schedule::FailFast
    } else {
        Schedule::Full
    };
    let mut note = |event: Event<'_>| progress(in_part(event, t.part));
    let mut pass = judged(
        &ctx,
        req.languages,
        watch,
        t.filter,
        schedule,
        phase,
        &mut note,
    );
    // A neighbourhood replay follows commands that could have changed the tool.
    ctx.probes = None;
    if req.fail_fast {
        if pass.first_failed.is_some()
            && let Some(close) = req.close_on_failure
            && let Err(fault) = close()
        {
            pass.verdict.status = TargetStatus::NotRun;
            pass.verdict.diagnostics.push(*fault);
        }
        // A neighbour of a failure runs to show how it ends now.
        around::after(
            &ctx,
            req.languages,
            watch,
            t.filter,
            &mut pass,
            phase,
            &mut note,
        );
        around::mask(phase, &ctx);
    }
    let key = |raw: &str| match t.part {
        Some(_) => (req.case_key)(&super::parts::case_name(t.name, raw)),
        None => (req.case_key)(raw),
    };
    let outcome = outcome(&pass);
    if whole(req, t, &pass.verdict) {
        let missing = pass.skip_list.warnings(t.name);
        pass.verdict.diagnostics.extend(missing);
    }
    let verdict = mask::shown(pass.verdict, &|s| launcher.redact(s), &key);
    let peak_bytes = pass.peak_bytes;
    let left_running = longest_wait(pass.left, &verdict.cases);
    let report = TargetReport {
        name: t.name.to_owned(),
        status: verdict.status,
        cases: verdict.cases,
        reused: None,
        skipped: verdict.skipped.len(),
        skipped_cases: verdict.skipped,
        skip_list: pass.skip_list.map(&|s| launcher.redact(s)),
        diagnostics: verdict.diagnostics,
        filter_missed: verdict.filter_missed,
        unmatched: verdict.unmatched,
        tool: pass.tool,
        filterable: pass.filterable,
        build_mode: pass.built.mode,
        first_red_ms: None,
        shared_build: pass.built.shared,
        binaries: pass.built.binaries,
        stale_guard: pass.built.stale_guard,
        in_run_queue_ms: None,
        waits: waits.so_far(),
        left_running,
        start_wait: launcher.start_wait(),
        compiled_inputs: pass.built.compiled_inputs,
        wall: started.elapsed(),
        peak_scope: super::peak_scope(peak_bytes),
        peak_bytes,
        average: pass.used.memory,
        busy: pass.used.busy,
        phases: launcher.phases(),
        writes: launcher.writes(),
        build_placement: placement,
        log,
        parts: Vec::new(),
    };
    Leaf {
        report,
        outcome,
        retired: pass.retired,
    }
}

/// The waits since a target's start: one process runs one target at a time, so the waits the
/// process counts meanwhile are the target's.
pub(super) struct WaitsFrom {
    stood: Duration,
    /// Only a target with a database meets the broker.
    broker: Option<Duration>,
}

impl WaitsFrom {
    pub(super) fn start(run: &fastgate_workspace::config::Run) -> Self {
        let broker = &fastgate_base::waited::DATABASE_BROKER;
        Self {
            stood: clock::stood(),
            broker: run.database.as_ref().map(|_| broker.so_far()),
        }
    }

    pub(super) fn so_far(&self) -> super::Waits {
        let broker = fastgate_base::waited::DATABASE_BROKER.so_far();
        super::Waits {
            others: Some(clock::stood().saturating_sub(self.stood)),
            broker: self.broker.map(|then| broker.saturating_sub(then)),
        }
    }
}

/// Whether the run looked for every case of the target, so one it did not find is in none of it.
fn whole(req: &Request<'_>, t: &In<'_>, verdict: &verdict::Verdict) -> bool {
    let stopped = req.fail_fast && verdict.status == TargetStatus::Failed;
    matches!(verdict.status, TargetStatus::Passed | TargetStatus::Failed)
        && !stopped
        && t.filter.is_none()
        && !req.scoped.contains_key(t.name)
        && !verdict.cases.iter().any(|case| case.result.rested)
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
        .flatten()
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
    retired: bool,
    pub verdict: verdict::Verdict,
    pub first_failed: Option<CaseId>,
    tool: Option<String>,
    filterable: bool,
    built: crate::contract::Built,
    skip_list: SkipList,
    pub peak_bytes: Option<u64>,
    /// The CPU and the memory its processes used.
    pub used: crate::process::busy::Used,
    build: Build,
    left: Option<Left>,
}

/// Judges one pass after its producers drained, while the target still owns its guard.
pub(super) fn judged(
    ctx: &RunCtx<'_>,
    languages: &Languages<'_>,
    watch: &LoadWatch,
    filter: Option<&Filter>,
    schedule: Schedule<'_>,
    phase: &mut Phase,
    progress: &mut dyn FnMut(Event<'_>),
) -> Pass {
    watch.begin_window();
    let (read, memory) = (ctx.launcher.sampler(), ctx.launcher.memory_reader());
    let tests = Looks {
        running: ctx.launcher.running(),
        target: ctx.part_of.unwrap_or(ctx.target),
        part: ctx.part_of.map(|_| ctx.target),
        history: ctx.case_order,
        cap: ctx.case_cap(),
        shown: &|id| ctx.launcher.redact(id),
        hears: ctx.hears,
        last: Default::default(),
    };
    let look = |at| tests.look(at);
    let ((driven, finished), used) = crate::process::busy::watched(&read, &memory, &look, || {
        let driven = drive(ctx, languages, filter, schedule, phase, progress);
        (driven, ctx.launcher.finish())
    });
    let mut evidence = driven.evidence;
    evidence.cut = tests.end(|id| evidence.has_result(id));
    evidence.pressure = super::pressure(watch, |why| {
        Diagnostic::error(&code::NOT_RUN, format!("target `{}`: {why}", ctx.target))
    });
    evidence.faults.extend(finished.faults);
    evidence
        .faults
        .extend(retire_fault(ctx.target, finished.retire));
    let verdict = {
        let _judge = fastgate_base::trace::agg_target_span("judging", ctx.target);
        let mut verdict = verdict::decide(&evidence);
        let folders = Folders::of(ctx.root, ctx.run);
        // The other tools' places start at the project's root already.
        if matches!(ctx.run.kind, RunKind::Rust(_)) {
            let places = verdict.diagnostics.iter_mut();
            for place in places.filter_map(|said| said.location.as_mut()) {
                place.file = folders.from_root(&place.file);
            }
        }
        // A failed case explains the end of its tool by itself.
        if verdict.status == TargetStatus::NotRun
            && !verdict
                .cases
                .iter()
                .any(|case| case.status == CaseStatus::Failed)
        {
            let reached = match evidence.selection {
                Listing::Unknown(_) => Reached::Nothing,
                _ if verdict.cases.is_empty() => Reached::Tests,
                _ => Reached::Cases,
            };
            let log = ctx.launcher.log_path();
            said::explain(&mut verdict.diagnostics, log, reached, folders);
        }
        verdict
    };
    let first_failed = around::first_failed(&evidence, &verdict);
    Pass {
        retired: finished.retire != Retire::Unknown,
        verdict,
        first_failed,
        tool: driven.tool,
        filterable: driven.filterable,
        built: driven.built,
        skip_list: driven.skip_list,
        peak_bytes: finished.peak_bytes,
        left: finished.left,
        used,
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

pub(super) fn target_slice(t: &In<'_>) -> Option<crate::process::scope::Slice> {
    t.slice.and_then(|s| match t.part {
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
    mut env: BTreeMap<String, String>,
    mut workers: Option<&mut super::resources::Workers>,
) -> fastgate_diag::Result<(Folder, Launcher)> {
    let folder = t
        .dir
        .claim_child(t.name)
        .map_err(|why| Diagnostic::error(&code::CANNOT_START, why).boxed())?;
    let slice = target_slice(t);
    let cwd = start_folder(t.name, t.run, req.root)?;
    if let Some(language) = req.languages.of(t.run) {
        language.prepare_env(t.run, &mut env)?;
    }
    let mut redactor = req.redactor.clone();
    if let Some(workers) = &mut workers {
        redactor = redactor.with_values(std::mem::take(&mut workers.secrets));
    }
    let launcher = Launcher::new(
        cwd,
        &t.run.wrap,
        &env,
        (t.dir, log_name),
        slice,
        t.share,
        &redactor,
    )?;
    let launcher = super::environment::equipped(
        launcher,
        (req.config, req.languages),
        t.share,
        (&t.run.env, t.run.timeout),
    )?
    .in_unit(t.slice, t.index, t.part.map(|part| part.index))
    .with_lease_slice(t.share.unit());
    let launcher = if let Some(workers) = workers {
        if workers
            .exports
            .keys()
            .any(|key| env.keys().any(|k| k.eq_ignore_ascii_case(key)))
        {
            return Err(Diagnostic::error(
                &code::CANNOT_START,
                "resource output collides with the test environment",
            )
            .boxed());
        }
        launcher.borrowing(
            std::mem::take(&mut workers.exports),
            workers.until,
            std::mem::take(&mut workers.loss),
        )
    } else {
        launcher
    };
    Ok((folder, launcher))
}

/// The folder the target `name`, which is `run`, starts in. A `cwd` that is not there fails here
/// with its name, because starting the program there would blame the program instead.
pub(super) fn start_folder<'a>(
    name: &str,
    run: &'a Run,
    root: &'a Path,
) -> fastgate_diag::Result<&'a Path> {
    let Some(cwd) = run.cwd.as_deref() else {
        return Ok(root);
    };
    if cwd.is_dir() {
        return Ok(cwd);
    }
    let shown = cwd.strip_prefix(root).unwrap_or(cwd).display();
    let why = format!(
        "target `{name}` cannot start in `{shown}`, its `cwd`, because no such folder exists. A step it \
needs must make it, or `cwd` must name a folder that exists"
    );
    Err(Diagnostic::error(&code::CANNOT_START, why)
        .next("fastgate config show")
        .boxed())
}

fn drive(
    ctx: &RunCtx<'_>,
    languages: &Languages<'_>,
    filter: Option<&Filter>,
    schedule: Schedule<'_>,
    phase: &mut Phase,
    progress: &mut dyn FnMut(Event<'_>),
) -> Driven {
    let language = languages
        .of(ctx.run)
        .and_then(|language| language.runner(ctx.run, schedule));
    if let Some(r) = language {
        driver::drive(&*r, ctx, filter, phase, progress)
    } else if let Some(r) = CommandRunner::of(&ctx.run.kind) {
        let r = r.served(languages.databases());
        driver::drive(&r, ctx, filter, phase, progress)
    } else {
        let d = Diagnostic::error(
            &fastgate_diag::codes::cli::INTERNAL,
            format!("target `{}` has a runner this build cannot run", ctx.target),
        );
        Driven {
            evidence: Evidence::stopped(ctx.target, d),
            tool: None,
            filterable: false,
            built: Default::default(),
            skip_list: SkipList::default(),
        }
    }
}

/// The longest wait for a leftover: one of a case, by its name, or else `own`, the longest that
/// the target's launcher saw.
pub(super) fn longest_wait(own: Option<Left>, cases: &[verdict::Judged]) -> Option<Left> {
    let of_cases = cases.iter().filter_map(|case| {
        let left = case.result.left.clone()?;
        let case = Some(case.result.id.to_string());
        Some(Left { case, ..left })
    });
    own.into_iter()
        .chain(of_cases)
        .max_by_key(|left| left.waited_ms)
}

/// The fault of a tree that did not end by itself.
pub(super) fn retire_fault(name: &str, retire: Retire) -> Option<Diagnostic> {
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
pub(super) fn unknown(req: &Request<'_>, name: &str) -> TargetReport {
    let d = Diagnostic::error(
        &fastgate_diag::codes::cli::INTERNAL,
        format!("target `{name}` was asked for, but the config has no run for it"),
    );
    faulted(name, req.dir.path().join(format!("{name}.log")), d)
}
