//! `fastgate run`: run targets through their runners, judge every case on its own time against its
//! budget, reconcile the results with what was selected, and keep the times in the home's store.

use super::load_args::{
    self, BUDGET_VAR, CONFIG_DIR_VAR, CONFIG_VAR, HOME_VAR, TIER_VAR, load_args,
};
use crate::frame::spec::EnvVar;
use crate::frame::spec::{Ctx, Doc, Example, Exit, Failure, Group, Outcome, Spec};
use crate::frame::usage_error::quote;
use crate::runview::output::{self, Shown};
use crate::runview::progress::Progress;
use crate::runview::{self, Picked, cache, record};
use clap::{Arg, ArgAction, ArgMatches, Command};
use fastgate_config::Loaded;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_home::{Area, Home, ProjectId};
use fastgate_run::contract::Filter;
use fastgate_run::folder::Folder;
use fastgate_run::guard::{GUARD_ENV, Guard};
mod disks;
mod gate;
mod machine;
pub(crate) mod per_file;
pub(super) mod postsubmit;
pub(in crate::commands) mod pregate;
mod storage;
pub(super) use gate::{TestCredit, gate_request, gate_test_hits, gate_tests};
pub(crate) mod ordinary_cache;
#[cfg(test)]
mod reuse_tests;
pub(crate) mod session_environment;
pub(crate) mod warm;
use fastgate_run::session::{self, Report, Request};
use std::time::{SystemTime, UNIX_EPOCH};

pub const SPEC: Spec = Spec {
    name: "run",
    group: Group::Start,
    command,
    run,
    docs: &[Doc {
        path: "run",
        examples: &[
            Example {
                run: "fastgate run --events --cache",
                does: "Stream JSON Lines, and trace targets with no declared inputs so their passes can be reused",
            },
            Example {
                run: "fastgate run --changed HEAD~1 --config fastgate.toml --tier heavy --budget 1m --filter t --verbose --headless --use-warm-tools --log logs/run.log",
                does: "The cases whose name holds `t` in the targets the changes since the commit before HEAD reach, from a named project file with options set over it; `--headless`, the last mode given, prints nothing, and logs/run.log takes every line as the run goes",
            },
            Example {
                run: "fastgate run t --no-fail-fast --case t --max-output 20 --quiet --agent --no-cache --why --verify-warm-tools",
                does: "Run one case by its whole ID, bypass reuse and enable comparison for an eligible tool. `--agent` prints at most 20 lines",
            },
        ],
        failing: &[
            Example {
                run: "fastgate run --changed main",
                does: "Exit 3: nothing changed since main, so nothing was checked",
            },
            Example {
                run: "fastgate run no-such-target",
                does: "Exit 2: no target has that name",
            },
            Example {
                run: "fastgate run t --filter no-such-case",
                does: "Exit 2: no case name holds that text; the closest names are listed",
            },
        ],
        related: &["plan", "times", "why --help"],
        exit_codes: &[
            (
                0,
                "every selected case passed within its budget, or every changed path is ignored",
            ),
            (
                1,
                "a case failed, ran over its budget, or a target's build failed",
            ),
            (
                2,
                "a config error, an unknown target or ref, or a --filter or --case that matches no case",
            ),
            (
                3,
                "a selected case has no result, a report is missing, a case is unjudged, or nothing changed",
            ),
        ],
        schema: Some(include_str!("../../../../schemas/commands/run.json")),
        env: None,
        wrapper: false,
    }],
    env: RUN_VARS,
};

/// The config's variables and the guard's.
pub(super) const RUN_VARS: &[EnvVar] = &[
    HOME_VAR,
    CONFIG_VAR,
    CONFIG_DIR_VAR,
    TIER_VAR,
    BUDGET_VAR,
    EnvVar {
        name: GUARD_ENV,
        meaning: "the memory guard: `required`, or `off` on a machine with no user systemd, such as CI",
        default: Some("required"),
    },
    EnvVar {
        name: fastgate_run::builds::SEED_ENV,
        meaning: "set to 0 to disable seeding missing Cargo dependency units from siblings",
        default: Some("1"),
    },
    EnvVar {
        name: ordinary_cache::RATE,
        meaning: "basis points of cache hits sampled, with a 100 basis-point minimum for warm verdicts",
        default: Some("25"),
    },
    EnvVar {
        name: "FASTGATE_PYTEST_PRELOAD",
        meaning: "space-separated installed modules to import in the pytest parent",
        default: None,
    },
];

fn command() -> Command {
    Command::new("run")
        .about("Run the selected targets and judge every test case")
        .long_about(
            "Run targets through their runners: named ones, the ones changes since a ref reach, or \
             every default target. Every case is judged on its own time against its target's \
             budget, and the results are reconciled with the cases the runner listed, so a case \
             with no result is never a pass. Each case's time goes into the home's store for \
             `plan`, `times` and slowest-first order. By default a failure stops new work and \
             fastgate runs the unrun cases in its module. The full output of each target is in its log. \
             --delta selects from the supplied base, like --changed. A stored pass is reused by default \
             when the memory guard is required and the target declares cache-inputs; --cache also traces \
             the other targets to key theirs; --no-cache runs every selected target fresh. Use --why to see \
             cache decisions and Cargo build seeds.",
        )
        .arg(
            Arg::new("targets")
                .value_name("TARGET")
                .num_args(0..)
                .conflicts_with("changed")
                .help("Targets to run by name, opt-in ones included [default: every default target]"),
        )
        .arg(
            Arg::new("changed")
                .long("changed")
                .visible_alias("delta")
                .value_name("REF")
                .help("Run the targets the changes since the merge base of REF and HEAD reach [default: none]"),
        )
        .arg(
            Arg::new("events")
                .long("events")
                .action(ArgAction::SetTrue)
                .conflicts_with("json")
                .conflicts_with_all(PRINTED_MODES)
                .help("Stream JSON Lines with the first reported failure and one final summary"),
        )
        .args(mode_args())
        .args(case_args())
        .args(cache_args())
        .arg(postsubmit::arg())
        .arg(postsubmit::protected_arg())
        .arg(super::land::presubmit::worker_arg()
            .requires("targets")
            .conflicts_with_all(["cache", "case", "filter"]))
        .arg(
            Arg::new("no-fail-fast")
                .long("no-fail-fast")
                .action(ArgAction::SetTrue)
                .help("Run the whole selection even when a case fails"),
        )
        .arg(
            Arg::new("verify-warm-tools")
                .long("verify-warm-tools")
                .action(ArgAction::SetTrue)
                .help("Compare an eligible command with its warm tool in a separate queue scope"),
        )
        .arg(
            Arg::new("use-warm-tools")
                .long("use-warm-tools")
                .action(ArgAction::SetTrue)
                .conflicts_with_all(["verify-warm-tools", "events"])
                .help("Use a passing warm verdict after three agreements on the same declared inputs"),
        )
        .args(load_args())
}

/// The printed modes a person or an agent picks between. They override each other, the last one
/// given winning, as `-q` and `-v` do in POSIX tools, so a mode added to the end of a command line
/// always takes effect. `--json` wins over every one of them, because it is the one document every
/// command prints, and `--events` refuses them. A flag is the only switch: with none, a terminal
/// gets every line and a pipe, where agents read, gets the agent's compact lines.
const PRINTED_MODES: [&str; 4] = ["quiet", "agent", "headless", "verbose"];

fn printed_mode(name: &'static str, help: &'static str) -> Arg {
    Arg::new(name)
        .long(name)
        .action(ArgAction::SetTrue)
        .overrides_with_all(PRINTED_MODES.iter().filter(|m| **m != name))
        .help(help)
}

fn mode_args() -> [Arg; 5] {
    [
        printed_mode("quiet", "Print only the summary"),
        printed_mode(
            "agent",
            "Print a compact summary for an agent: a start line, the verdict, each failure in a few lines, next and the log [default: through a pipe]",
        ),
        printed_mode(
            "headless",
            "Print nothing; the exit code carries the verdict, and the log, always written, holds everything as it happens",
        ),
        printed_mode(
            "verbose",
            "Print every line as plain text: each target's line, the summary and every failure. With no mode flag a terminal gets the live view: lines that redraw in place, then a coloured line per target and the verdict",
        ),
        Arg::new("log")
            .long("log")
            .value_name("PATH")
            .value_parser(clap::value_parser!(std::path::PathBuf))
            .help("Write the run's log to PATH, and its report beside it, whatever `[log]` says [default: `[log]`]"),
    ]
}

fn cache_args() -> [Arg; 3] {
    [
        // Reuse is on by default for declared inputs. A trace changes how a program that uses
        // ptrace runs, so only this flag, or the project's setting, traces the other targets.
        Arg::new("cache")
            .long("cache")
            .action(ArgAction::SetTrue)
            .help("Also trace targets with no cache-inputs, so their passes can be reused"),
        Arg::new("no-cache")
            .long("no-cache")
            .visible_alias("rerun")
            .action(ArgAction::SetTrue)
            .help("Run the selection fresh: read no stored pass, store none, and prune nothing"),
        Arg::new("why")
            .long("why")
            .action(ArgAction::SetTrue)
            .help("Show result-cache decisions, Cargo build seeds, and Go build-cache details"),
    ]
}

/// The flags that pick cases and shape the output.
fn case_args() -> Vec<Arg> {
    vec![
        Arg::new("filter")
            .long("filter")
            .value_name("TEXT")
            .help("Run only the cases whose name holds TEXT; one that matches none is an error [default: every case]"),
        Arg::new("case")
            .long("case")
            .value_name("ID")
            .conflicts_with("filter")
            .help("Select the case with this whole ID [default: every case]"),
        Arg::new("max-output")
            .long("max-output")
            .value_name("LINES")
            .value_parser(clap::value_parser!(usize))
            .default_value("30")
            .help("The most lines of failures shown; the logs hold the rest"),
    ]
}

pub(crate) type Prepared = (Guard, Loaded);

fn prepare_session(m: &ArgMatches) -> Result<Prepared, Failure> {
    Ok((Guard::from_env()?, session_environment::load(m)?))
}

pub(crate) fn prepare(m: &ArgMatches) -> Result<Prepared, Failure> {
    let (guard, mut loaded) = prepare_session(m)?;
    if let Some(base) = m.get_one::<String>(super::land::presubmit::WORKER_BASE) {
        let repo = fastgate_git::Repo::open(&loaded.root)?;
        super::land::presubmit::apply_worker(&mut loaded, &repo, base)?;
    }
    Ok((guard, loaded))
}

fn run(ctx: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    let prepared = ctx
        .run_config
        .expect("the frame prepared the run")
        .as_ref()
        .map_err(|failure| Failure(failure.0.clone()))?;
    execute(ctx, m, false, prepared)
}

pub(super) fn audit(ctx: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    if !m.get_flag("prepare")
        && m.get_many::<String>("targets")
            .is_some_and(|names| names.len() != 1)
    {
        return Err(Diagnostic::error(
            &fastgate_diag::codes::cli::USAGE,
            "an input audit needs one target; use --prepare to audit a shared producer",
        )
        .into());
    }
    execute(ctx, m, true, &prepare_session(m)?)
}

fn result_reuse(bypass: Option<&str>, audit: bool, guard: &Guard) -> bool {
    !audit && matches!(guard, Guard::Required) && bypass.is_none()
}

/// Whether a run may trace a target that declares no inputs, to key its pass: only on request,
/// with `--cache` or the project's `deterministic-apart-from-traced-inputs`, because a trace
/// changes how a program that uses ptrace runs. Asked only of a run that is not an audit.
fn trace_undeclared(m: &ArgMatches, loaded: &Loaded) -> bool {
    m.get_flag("cache") || loaded.config.deterministic_apart_from_traced_inputs
}

fn verify_worker_selection(
    ctx: &Ctx,
    selected: &mut Vec<String>,
    target_job: Option<&crate::frame::worker::TargetJob>,
    audit: bool,
    prepare_audit: bool,
) -> Result<(), Failure> {
    if ctx
        .run_worker
        .as_ref()
        .is_some_and(|plan| !plan.matches(selected))
        || (audit
            && target_job.is_some_and(|job| {
                !prepare_audit
                    || !matches!(
                        job.staging.as_deref(),
                        Some(crate::frame::worker::StagingJob::Produce {
                            mode: session::PrepareMode::Audit,
                            ..
                        })
                    )
            }))
    {
        return Err(Diagnostic::error(
            &code::CANNOT_START,
            "selected targets changed while the run waited",
        )
        .into());
    }
    if let Some(job) = target_job {
        selected.retain(|name| name == &job.target);
    }
    Ok(())
}

fn verify_worker_recipe(
    job: Option<&crate::frame::worker::TargetJob>,
    loaded: &Loaded,
    limits: &fastgate_queue::model::Limits,
    lease: &fastgate_queue::Lease,
) -> Result<bool, Failure> {
    if let Some(job) = job {
        let input = job.input().map_err(machine::output_fault)?;
        lease.verify_job_worker(&job.registration, &job.invocation, &input)?;
        return crate::frame::worker::Recipe::new(loaded, limits)
            .verify_report()
            .map_err(|_| {
                Diagnostic::error(
                    &code::CANNOT_START,
                    "the job could not verify the coordinator's execution recipe",
                )
            })
            .map_err(Into::into);
    }
    Ok(false)
}

fn execute(
    ctx: &Ctx,
    m: &ArgMatches,
    audit: bool,
    (guard, loaded): &Prepared,
) -> Result<Outcome, Failure> {
    let guard = *guard;
    let postsubmit = (!audit)
        .then(|| m.get_one::<std::path::PathBuf>(postsubmit::ARG))
        .flatten();
    let mut picked = super::land::presubmit::filter_targets(loaded, runview::pick(loaded, m)?);
    let prepare_audit = audit && m.get_flag("prepare");
    let cache_args = (!audit).then_some(m);
    let bypass = cache_args.and_then(|args| cache::bypass(args, ctx.landing));
    let target_job = ctx
        .run_worker
        .as_ref()
        .and_then(crate::frame::WorkerPlan::target);
    verify_worker_selection(ctx, &mut picked.targets, target_job, audit, prepare_audit)?;
    let rerun = rerun_of(m);
    let filter = if prepare_audit {
        m.get_one::<String>("case")
            .map(|id| Filter::Case(fastgate_run::CaseId(id.clone())))
    } else if audit {
        None
    } else {
        filter_of(m)
    };
    let quiet = audit || m.get_flag("quiet");
    let fail_fast = !audit && !m.get_flag("no-fail-fast") && loaded.config.fail_fast;
    let max_output = if audit {
        30
    } else {
        m.get_one::<usize>("max-output").copied().unwrap_or(30)
    };
    let nothing = runview::nothing_to_run(&picked);
    let delay_activity = ctx.run_worker.is_none()
        && result_reuse(bypass, audit, &guard)
        && machine::tree::enabled(loaded);
    let project = runview::project_id(loaded)?;
    let storage = storage::Open::for_run(delay_activity && nothing.is_none())?;
    let home = storage.home();
    // `--no-cache` touches no verdict store, so it also skips the prune on exit.
    let automatic =
        !audit && !m.get_flag("no-cache") && ctx.run_worker.is_none() && nothing.is_none();
    let plan_stream = |run_id: &str, fresh| {
        prepare_stream(
            ctx,
            Stream {
                loaded,
                home,
                project: &project,
                run_id,
                picked: &picked,
                filter: filter.as_ref(),
                log: log_flag(m),
            },
            fresh,
        );
    };
    let start_activity = |home: &Home, run_id: &str| -> Result<(), Failure> {
        let activity = super::cache::Activity::start(home, &project, automatic)?;
        let _ = ctx.cache_activity.set(activity);
        plan_stream(run_id, true);
        Ok(())
    };
    let started = SystemTime::now();
    let mut run_id = new_run_id(started);
    if !delay_activity {
        start_activity(home, &run_id)?;
    }
    let mut entered_staging = None;
    let mut subset_authorized = false;
    let machine = if nothing.is_none() {
        let (mut queue, warnings, enclosing) = storage.queue(ctx.run_worker.is_some())?;
        postsubmit::require_grant(
            postsubmit.is_some(),
            postsubmit.is_some() && m.get_flag(postsubmit::PROTECTED),
            enclosing.as_ref(),
        )?;
        match enclosing {
            Some(_) if prepare_audit && target_job.is_none() => {
                return Err(machine::fault("a prepare audit needs its own queue job"));
            }
            Some(lease) => {
                subset_authorized =
                    verify_worker_recipe(target_job, loaded, &queue.limits, &lease)?;
                entered_staging = target_job
                    .and_then(|job| job.staging.as_ref())
                    .map(|staging| staging.enter(&lease))
                    .transpose()?;
                let checkout = machine::verify_scope(
                    &queue,
                    &lease,
                    loaded,
                    &project,
                    &picked.targets,
                    target_job.is_some(),
                )?;
                if ctx.run_worker.is_some() {
                    run_id = lease.run().to_string();
                }
                let outputs = target_job.map_or_else(
                    || disks::selection(loaded, &picked.targets),
                    |job| disks::job(loaded, job),
                )?;
                queue.disk_paths.extend(outputs);
                Some(machine::Reserved::new(
                    queue.retain_outputs(lease, &checkout)?,
                    guard,
                    ctx.run_worker.is_some(),
                )?)
            }
            None => {
                let reuse = result_reuse(bypass, audit, &guard);
                let trace = reuse && trace_undeclared(m, loaded);
                let verify_warm = warm::requested(m, guard, audit);
                // Only a run that may reuse a pass keeps every other run out of its checkout.
                let eligible = reuse && machine::any_eligible(loaded, &picked.targets, trace);
                let hold = ordinary_cache::hold(&loaded.root, eligible || verify_warm.is_some())?;
                let off = reuse_off(guard, verify_warm, &hold, eligible);
                let cache_notes = cache_args
                    .map(|args| reuse_notes(bypass, args, &picked, loaded, off, (eligible, trace)))
                    .unwrap_or_default();
                let commit = head_of(&loaded.root);
                let mut work = machine::Work {
                    loaded,
                    project: &project,
                    picked: &picked,
                    filter: filter.as_ref(),
                    run_id: &run_id,
                    started,
                    commit: commit.as_deref(),
                    rerun: &rerun,
                    result_reuse: eligible && off.is_none(),
                    tree_samples: None,
                    gate_samples: None,
                    trace_undeclared: trace,
                    // A warm comparison keeps the checkout exclusive through its fresh runs.
                    checkout: verify_warm.is_none().then_some(&hold),
                    matches: (!audit).then_some(m),
                    fail_fast,
                    quiet,
                    prepare_audit,
                    cache_notes: &cache_notes,
                    explain_cache: !audit && m.get_flag("why"),
                    worker_command: None,
                };
                let mut samples = std::collections::BTreeMap::new();
                if delay_activity
                    && verify_warm.is_none()
                    && let Some(outcome) = machine::tree::early(home, &work, &mut samples)
                {
                    plan_stream(&run_id, false);
                    return Ok(outcome.diagnostics(warnings));
                }
                work.tree_samples = (!samples.is_empty()).then_some(&samples);
                let (opened, queue, warnings) = storage.for_execution(queue, warnings)?;
                let home = opened.as_ref().unwrap_or(home);
                if delay_activity {
                    start_activity(home, &run_id)?;
                }
                let _pressure = fastgate_queue::pressure::record(&queue, home);
                return warm::launch(
                    ctx,
                    home,
                    &queue,
                    warnings,
                    work,
                    verify_warm.filter(|_| hold.exclusive()),
                );
            }
        }
    } else {
        None
    };
    if delay_activity {
        start_activity(home, &run_id)?;
    }
    let staging = entered_staging.as_ref().map(|proof| proof.assignment());
    let producer_started =
        matches!(staging, Some(session::Staging::Produce { .. })).then(std::time::SystemTime::now);
    if matches!(staging, Some(session::Staging::Produce { .. })) {
        picked.targets.clear();
    }
    let run_dir = report_directory(home, &project, &run_id, target_job)?;
    let (commit, clean_at_start) = if audit && !prepare_audit {
        super::audit::source_at_start(&loaded.root)?
    } else {
        (head_of(&loaded.root), false)
    };
    let mut diags = loaded.warnings.clone();
    diags.extend(home.warnings().iter().cloned());
    let mut scratch_warnings = Vec::new();
    use fastgate_run::folder::Scratch;
    let (mut report, timing, proof_scratch) = match (nothing, machine.as_ref()) {
        (Some(why), _) => {
            Scratch::sweep_only(home.root(), &mut scratch_warnings);
            (runview::early(&picked, why, &mut diags), None, None)
        }
        (None, Some(machine)) => {
            let scratch = Scratch::start(home.root(), &run_id, &mut scratch_warnings)?;
            machine.register_scratch(scratch.path())?;
            let run = Started {
                loaded,
                home,
                project: &project,
                run_id: &run_id,
                started,
                run_dir: &run_dir,
                scratch: &scratch,
                machine,
                job: target_job,
                subset_authorized,
                staging,
                fail_fast,
                landing: ctx.landing,
                audit: audit && !prepare_audit,
                commit: commit.as_deref(),
            };
            let mut progress = Progress::new(ctx, &run_id, &rerun);
            let (report, timing) = targets(
                &run,
                &picked,
                filter.as_ref(),
                guard,
                &mut progress,
                &mut diags,
            )?;
            let proof = handoff_case_scratch(scratch, target_job, &report);
            (report, timing, proof)
        }
        (None, None) => return Err(machine::unleased()),
    };
    postsubmit::write(
        postsubmit,
        machine.as_ref(),
        commit.as_deref(),
        &report,
        home,
        loaded,
    )?;
    if !scratch_warnings.is_empty() {
        mask_scratch_warnings(&mut scratch_warnings, loaded, filter.as_ref());
    }
    diags.extend(scratch_warnings);
    diags.extend(report.diagnostics.iter().cloned());
    diags.extend(
        report
            .targets
            .iter()
            .flat_map(|t| t.diagnostics.iter().cloned()),
    );
    if audit && !prepare_audit {
        return Ok(super::audit::finish(
            loaded,
            home,
            &project,
            commit,
            clean_at_start,
            report,
            &rerun,
        )?
        .diagnostics(diags));
    }
    let off = leased_reuse(ctx, machine.is_some(), guard);
    let cache_notes = cache_args
        .filter(|_| target_job.is_none())
        .map(|args| cache::notes(bypass, args, &picked, &loaded.config.runs, off))
        .unwrap_or_default();
    if !target_job.is_some_and(|job| !matches!(job.logs, crate::frame::LogDirectory::Private)) {
        diags.extend(cache::retain(&run_dir, &cache_notes));
    }
    let shown = Shown {
        cache_notes: &cache_notes,
        explain_cache: !audit && m.get_flag("why"),
        picked: &picked,
        report: &report,
        run_id: &run_id,
        run_dir: run_dir.path(),
        max_output,
        quiet,
        rerun: &rerun,
    };
    let outcome = output::outcome(&shown)
        .field("root", &loaded.root)
        .diagnostics(diags)
        .exit(worst(&report));
    let outcome = worker_evidence(
        outcome,
        target_job,
        &mut report,
        &run_id,
        producer_started,
        proof_scratch,
    );
    Ok(with_timings(
        ctx,
        home,
        &project,
        &loaded.root,
        outcome,
        timing,
    ))
}

/// The first reason a run in its own grant reuses no pass, or `None` when it may reuse, or, when
/// no target's settings allow reuse (`eligible` false), when each target gives its own reason.
fn reuse_off(
    guard: Guard,
    warm: Option<warm::Mode>,
    hold: &ordinary_cache::Hold,
    eligible: bool,
) -> Option<cache::Off> {
    cache::Off::first([
        (!matches!(guard, Guard::Required), cache::Off::Guard),
        (warm == Some(warm::Mode::Verify), cache::Off::WarmVerify),
        (warm == Some(warm::Mode::Credit), cache::Off::WarmCredit),
    ])
    .or_else(|| {
        hold.off()
            .filter(|off| eligible || *off != cache::Off::CheckoutBusy)
    })
}

/// Each target's note before the run: the reason reuse is off for the whole run, or, when no
/// target's settings allow reuse, each target's own reason. `trace` says whether the run may
/// trace a target that declares no inputs.
fn reuse_notes<'a>(
    bypass: Option<&'static str>,
    args: &ArgMatches,
    picked: &'a Picked,
    loaded: &Loaded,
    off: Option<cache::Off>,
    (eligible, trace): (bool, bool),
) -> Vec<cache::Note<'a>> {
    let runs = &loaded.config.runs;
    match off {
        None if !eligible => cache::notes_each(bypass, args, picked, runs, |target| {
            machine::ineligible(loaded, target, trace)
        }),
        off => cache::notes(bypass, args, picked, runs, off),
    }
}

/// Why a run that started inside a lease reuses no pass. A queue job gives no notes at all,
/// because its coordinator decides reuse and settles the job with its own note.
fn leased_reuse(ctx: &Ctx<'_>, ran: bool, guard: Guard) -> Option<cache::Off> {
    let why = match &ctx.run_worker {
        Some(crate::frame::WorkerPlan::Whole(_)) => cache::Off::Serial,
        None if ran => cache::Off::Enclosed,
        _ => return None,
    };
    Some(match guard {
        Guard::Required => why,
        Guard::Off => cache::Off::Guard,
    })
}

fn with_timings(
    ctx: &Ctx<'_>,
    home: &Home,
    project: &ProjectId,
    root: &std::path::Path,
    outcome: Outcome,
    timing: Option<record::Pending>,
) -> Outcome {
    if let Some(timing) = timing {
        if ctx.run_worker.is_some() {
            return outcome.job_timings(timing);
        }
        record::defer(ctx.live, home, project, root, vec![timing]);
    }
    outcome
}

/// `--log`, which `audit` does not take.
fn log_flag(m: &ArgMatches) -> Option<&std::path::Path> {
    let named = m.try_get_one::<std::path::PathBuf>("log").ok().flatten();
    named.map(std::path::PathBuf::as_path)
}

/// What the run's own frame needs before the run starts.
struct Stream<'a> {
    loaded: &'a Loaded,
    home: &'a Home,
    project: &'a ProjectId,
    run_id: &'a str,
    picked: &'a Picked,
    filter: Option<&'a Filter>,
    log: Option<&'a std::path::Path>,
}

fn prepare_stream(ctx: &Ctx<'_>, s: Stream<'_>, fresh: bool) {
    if let Some(live) = ctx.live {
        live.run_id(s.run_id);
        live.show_insights(s.loaded.show_insights());
        if fresh {
            live.remember(runview::explain::Retention::new(
                &s.loaded.root,
                s.project.clone(),
                s.picked,
                session::run_redactor(&s.loaded.config, s.filter),
            ));
        }
        let log = stream_log(&s, live.headless(), fresh);
        // The live view draws in the theme `fastgate tui` saved; one it cannot read draws violet,
        // because a run's look never stops a run.
        let theme = live.draws().then(|| {
            fastgate_home::tui_file::saved_theme(s.home.root())
                .ok()
                .flatten()
                .and_then(|name| fastgate_tui::Scheme::named(&name))
        });
        live.plan(crate::frame::events::Plan {
            targets: if fresh {
                runview::expected(s.home, s.project, &s.picked.targets)
            } else {
                s.picked
                    .targets
                    .iter()
                    .map(|name| runview::model::Planned {
                        name: name.clone(),
                        median: None,
                        cases: None,
                    })
                    .collect()
            },
            header: s.picked.header.clone(),
            log,
            theme: theme.flatten(),
        });
    }
}

fn stream_log(
    s: &Stream<'_>,
    headless: bool,
    fresh: bool,
) -> Option<Result<crate::frame::events::LogPlace, String>> {
    use crate::frame::events::LogPlace;
    if fresh {
        return runview::log_place(s.loaded, s.home, s.project, s.run_id, s.log, headless);
    }
    // A hit already has an original log. Write only requested output and skip history.
    if let Some(path) = s.log {
        return Some(Ok(LogPlace::named(path)));
    }
    let log = &s.loaded.config.log;
    if let Some(dir) = &log.dir
        && (log.enabled || headless)
    {
        return Some(Ok(LogPlace::in_folder(dir, s.run_id)));
    }
    headless.then(|| {
        s.home
            .project_dir(Area::Runs, s.project)
            .map(|(runs, _)| LogPlace::in_folder(&runs.join("logs"), s.run_id))
            .map_err(|why| why.cause)
    })
}

fn handoff_case_scratch(
    scratch: fastgate_run::folder::Scratch,
    job: Option<&crate::frame::TargetJob>,
    report: &Report,
) -> Option<fastgate_run::folder::ScratchIdentity> {
    if job.is_some_and(|job| job.record_rust_cases)
        && report.exit() == 0
        && matches!(report.targets.as_slice(), [target] if target.rust_cases.is_some())
    {
        scratch.handoff().ok()
    } else {
        None
    }
}

fn worker_evidence(
    mut outcome: Outcome,
    target_job: Option<&crate::frame::TargetJob>,
    report: &mut Report,
    run_id: &str,
    producer_started: Option<std::time::SystemTime>,
    proof_scratch: Option<fastgate_run::folder::ScratchIdentity>,
) -> Outcome {
    if let Some(started) = producer_started {
        outcome = outcome.field("producer_started", started);
        if let Some(why) = report.steps.iter().find_map(|step| step.why.as_deref()) {
            outcome = outcome.field("prepare_failure", why);
        }
    }
    let Some(job) = target_job else {
        return outcome;
    };
    let exit = report.exit();
    let cases = if job.part.is_some() {
        record::case_rows(report)
    } else {
        Vec::new()
    };
    if let [target] = report.targets.as_mut_slice() {
        let reason = match target.parts.as_slice() {
            [session::PartReport::Result { reason, .. }] => *reason,
            _ => None,
        };
        outcome = worker_recordings(outcome, job, target, run_id, proof_scratch);
        let (applied_subset, subset_cases) =
            target.subset.take().map_or((None, Vec::new()), |subset| {
                (Some(subset.applied), subset.cases)
            });
        outcome = outcome.job_evidence(crate::frame::worker::JobEvidence {
            reason,
            filter_missed: target.filter_missed,
            cache: job.record_result.then(|| ordinary_evidence(target, exit)),
            artifacts: target.artifacts.clone(),
            file_failures: per_file::failures(job, target),
            cases,
            applied_subset,
            subset_cases,
        });
    }
    outcome
}

fn worker_recordings(
    mut outcome: Outcome,
    job: &crate::frame::TargetJob,
    target: &mut session::TargetReport,
    run_id: &str,
    proof_scratch: Option<fastgate_run::folder::ScratchIdentity>,
) -> Outcome {
    use crate::frame::worker::{RustTreeEvidence, TreeEvidence};
    if job.files.is_some() {
        outcome = outcome.job_tree(per_file::evidence(job, target));
    } else if job.record_tree
        && let [recorded] = target.observations.as_slice()
    {
        outcome = outcome.job_tree(TreeEvidence {
            identity: recorded.identity().clone(),
            logs: recorded
                .questions()
                .map(<[_]>::to_vec)
                .map_err(ordinary_cache::observation_fault),
            files: Vec::new(),
        });
    }
    if let Some(scratch) = proof_scratch
        && let Some(recorded) = target.rust_cases.take()
    {
        outcome = outcome.job_rust_cases(RustTreeEvidence {
            identity: fastgate_observe::RunIdentity {
                run_id: run_id.to_owned(),
                target: job.target.clone(),
                lane: RustTreeEvidence::LANE.into(),
            },
            inventory: recorded.inventory,
            evidence: recorded.evidence,
            scratch,
            retained: None,
            retained_producer: Some(recorded.producer),
        });
    }
    outcome
}

fn ordinary_evidence(
    target: &session::TargetReport,
    exit: u8,
) -> Result<Vec<fastgate_observe::ordinary::InputStamp>, crate::frame::worker::CacheRefusal> {
    use crate::frame::worker::CacheRefusal;
    if exit != 0 {
        return Err(CacheRefusal {
            why: "the run did not pass".into(),
            incomplete: false,
        });
    }
    let [recorded] = target.observations.as_slice() else {
        return Err(CacheRefusal {
            why: "the target produced no trace".into(),
            incomplete: true,
        });
    };
    let inputs = recorded.ordinary_pass().map_err(|why| CacheRefusal {
        why: ordinary_cache::observation_fault(why),
        incomplete: recorded.ordinary_trace_incomplete(),
    })?;
    if serde_json::to_vec(inputs).is_ok_and(|bytes| bytes.len() <= 512 * 1024) {
        Ok(inputs.to_vec())
    } else {
        Err(CacheRefusal {
            why: "the observed inputs exceeded the report limit".into(),
            incomplete: true,
        })
    }
}

fn mask_scratch_warnings(diags: &mut [Diagnostic], loaded: &Loaded, filter: Option<&Filter>) {
    let redactor = session::run_redactor(&loaded.config, filter);
    for diag in diags {
        diag.cause = redactor.apply(&diag.cause);
        if let Some(next) = diag.next.as_mut() {
            *next = redactor.apply(next);
        }
        for note in &mut diag.notes {
            *note = redactor.apply(note);
        }
    }
}

/// The run's exit from its targets alone, the worst of them, which the diagnostics can only raise.
pub(super) fn worst(report: &Report) -> Exit {
    match report.exit() {
        0 => Exit::Passed,
        1 => Exit::Failed,
        2 => Exit::Usage,
        _ => Exit::CouldNotRun,
    }
}

/// What a run that has started holds.
struct Started<'a> {
    loaded: &'a Loaded,
    home: &'a Home,
    project: &'a ProjectId,
    run_id: &'a str,
    started: SystemTime,
    run_dir: &'a Folder,
    scratch: &'a fastgate_run::folder::Scratch,
    machine: &'a machine::Reserved,
    job: Option<&'a crate::frame::TargetJob>,
    subset_authorized: bool,
    staging: Option<session::Staging<'a>>,
    fail_fast: bool,
    landing: bool,
    audit: bool,
    commit: Option<&'a str>,
}

impl Started<'_> {
    fn checkout_builds(&self, cache_artifacts: bool) -> Option<&'static str> {
        if self.staging.is_some() || self.audit {
            None
        } else if self.machine.borrows_enclosing_grant() {
            Some("checkout builds preserve memory in the enclosing grant")
        } else if cache_artifacts {
            Some("the results cache retains the test executables on disk")
        } else {
            None
        }
    }
}

/// Runs the picked targets and keeps the run in the store. The slow-first order only saves time,
/// and the store only serves later runs, so a history that cannot be read or written is a
/// warning, and the run goes on.
fn targets(
    run: &Started<'_>,
    picked: &Picked,
    filter: Option<&Filter>,
    guard: Guard,
    progress: &mut Progress,
    diags: &mut Vec<Diagnostic>,
) -> Result<(Report, Option<record::Pending>), Failure> {
    let warn = |d: Box<Diagnostic>| Diagnostic {
        severity: fastgate_diag::Severity::Warning,
        ..*d
    };
    let keys = run.home.case_keys().map_err(|d| diags.push(warn(d))).ok();
    let priorities =
        runview::order::priorities(run.home, run.project, &picked.targets, keys.as_ref())
            .unwrap_or_else(|d| {
                diags.push(warn(d));
                Default::default()
            });
    let record_rust_cases = !run.landing
        && !run.audit
        && filter.is_none()
        && matches!(guard, Guard::Required)
        && run.job.is_some_and(|job| job.record_rust_cases);
    let observations = if record_rust_cases {
        None
    } else if run
        .job
        .is_some_and(|job| job.record_result || job.record_tree)
    {
        Some(session::Observations {
            policy: fastgate_observe::Policy::project(run.loaded.root.clone()),
            targets: picked
                .targets
                .iter()
                .map(|target| (target.clone(), None))
                .collect(),
            audit: false,
            result_cache: true,
            narrow: run.job.is_some_and(|job| job.record_tree),
            stable_temp_home: run
                .job
                .filter(|job| job.record_tree)
                .map(|_| run.home.root().to_owned()),
        })
    } else {
        match super::audit::observations(run.loaded, &picked.targets, run.audit) {
            Ok(observations) => observations,
            Err(d) if run.audit => return Err(d.into()),
            Err(d) => {
                diags.push(warn(d));
                None
            }
        }
    };
    let cache_artifacts = run.job.is_some_and(|job| job.cache_artifacts);
    let checkout_builds = run.checkout_builds(cache_artifacts);
    let cache = if run.audit || run.staging.is_some() {
        Err("this route uses the configured Cargo output paths".to_owned())
    } else if let Some(reason) = checkout_builds {
        Err(reason.to_owned())
    } else if matches!(guard, Guard::Required)
        && targets_use_cargo(&run.loaded.root, &run.loaded.config, &picked.targets)
    {
        let budget = session::start_budget(&run.loaded.config, &picked.targets);
        fastgate_process::deadline::MonotonicDeadline::after(budget)
            .ok_or_else(|| "the RAM placement deadline does not fit the clock".to_owned())
            .and_then(|deadline| run.machine.build_cache(run.home.root(), deadline))
    } else {
        Err("this run has no guarded native Cargo target".to_owned())
    };
    let close = || {
        let job = run.job.expect("only an assigned job fences the invocation");
        run.machine.close_after_case_failure(&job.invocation)
    };
    let part = run.job.and_then(|job| job.part.as_ref());
    let file_cases = per_file::for_run(run.loaded, &picked.targets, run.job)
        .map_err(|why| Diagnostic::error(&code::CANNOT_START, why))?;
    let prepare_cache = run.home.path(Area::Cache);
    let req = Request {
        root: &run.loaded.root,
        config: &run.loaded.config,
        targets: &picked.targets,
        part,
        file_cases: Some(&file_cases),
        staging: run.staging,
        dir: run.run_dir,
        run_id: run.run_id,
        observation: observations.as_ref(),
        cache_artifacts,
        checkout_builds,
        filter,
        subset: run
            .job
            .filter(|_| run.subset_authorized)
            .and_then(|job| job.subset.as_ref()),
        record_rust_cases,
        priorities: &priorities,
        machine: run.machine,
        case_key: &|id| keys.as_ref().map(|keys| keys.for_case(id)),
        scratch: run.scratch,
        go_cache: &|| {
            run.home
                .cache_dir(fastgate_home::CacheShare::Go, run.project)
                .map(|(path, _)| path)
        },
        prepare_cache: &prepare_cache,
        prepare_cache_leased: run.machine.prepare_cache_leased(&run.loaded.root),
        build_cache: cache
            .as_ref()
            .map(fastgate_queue::builds::Cache::directory)
            .map_err(String::as_str),
        threads: u32::MAX,
        queue_job: run.job.is_some(),
        guard,
        fail_fast: run.fail_fast,
        close_on_failure: run
            .job
            .map(|_| &close as &dyn Fn() -> fastgate_diag::Result<()>),
    };
    let report = session::run(&req, &mut |e| progress.event(e))?;
    if report.exit() == 0
        && report
            .targets
            .iter()
            .any(|target| target.build_placement.name() != "disk")
        && let Ok(cache) = &cache
        && let Err(error) = cache.complete()
    {
        diags.push(Diagnostic::warning(
            &code::CANNOT_START,
            format!("the RAM build cache measurement could not be kept: {error}"),
        ));
    }

    let timing = if run.audit
        || part.is_some()
        || matches!(run.staging, Some(session::Staging::Produce { .. }))
        || keys.is_none()
    {
        None
    } else {
        Some(record::Pending::from_report(
            run.run_id,
            run.commit,
            run.started,
            &report,
        ))
    };
    Ok((report, timing))
}

fn targets_use_cargo(
    root: &std::path::Path,
    config: &fastgate_config::Config,
    names: &[String],
) -> bool {
    names
        .iter()
        .filter_map(|name| config.runs.get(name))
        .any(|run| {
            if let fastgate_config::RunKind::Parts(parts) = &run.kind {
                return targets_use_cargo(root, config, parts);
            }
            fastgate_run::builds::native(root, run)
        })
}

/// The commit the run tests, read before any target starts, because with the guard off every
/// process fastgate starts while a target runs is taken for part of that target's tree. `None`
/// when it cannot be read: the history then names no commit, which is never a wrong one.
fn head_of(root: &std::path::Path) -> Option<String> {
    fastgate_git::Repo::open(root)
        .and_then(|r| r.head())
        .ok()
        .flatten()
}

/// The filter the command line gives: `--filter` text, or one `--case`.
fn filter_of(m: &ArgMatches) -> Option<Filter> {
    match (m.get_one::<String>("filter"), m.get_one::<String>("case")) {
        (Some(t), _) => Some(Filter::Holds(t.clone())),
        (_, Some(id)) => Some(Filter::Case(fastgate_run::CaseId(id.clone()))),
        _ => None,
    }
}

/// How this run was started, without its targets and filter, so each failure's rerun reads the
/// same config.
fn rerun_of(m: &ArgMatches) -> String {
    std::iter::once("fastgate run".to_owned())
        .chain(load_args::given(m).iter().map(|a| quote(a)))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The run's own folder in the home, made by this run alone: a folder already at its name is an
/// error, because a run's files are evidence and no other run may have written any of them.
fn run_dir(home: &Home, project: &ProjectId, run_id: &str) -> Result<Folder, Failure> {
    let (runs, _) = home.project_dir(Area::Runs, project)?;
    Folder::claim(&runs.join(run_id))
        .map_err(|why| Diagnostic::error(&code::CANNOT_START, why).into())
}

fn report_directory(
    home: &Home,
    project: &ProjectId,
    run_id: &str,
    worker: Option<&crate::frame::TargetJob>,
) -> Result<Folder, Failure> {
    if let Some(worker) = worker {
        let (runs, _) = home.project_dir(Area::Runs, project)?;
        return worker_log_folder(&runs, run_id, worker, true)
            .map_err(|why| Diagnostic::error(&code::CANNOT_START, why).into());
    }
    run_dir(home, project, run_id)
}

fn worker_log_folder(
    runs: &std::path::Path,
    run_id: &str,
    worker: &crate::frame::TargetJob,
    claim: bool,
) -> Result<Folder, String> {
    use crate::frame::LogDirectory;
    let (LogDirectory::Invocation(identity) | LogDirectory::GraphJob(identity)) = worker.logs
    else {
        let path = runs.join(run_id);
        return if claim {
            Folder::claim(&path)
        } else {
            Folder::open_private(&path)
        };
    };
    let root = Folder::reopen_claim(&runs.join(worker.invocation.run.as_str()), identity)?;
    let child = match (worker.logs, &worker.part) {
        (LogDirectory::GraphJob(_), _) => format!("job-{run_id}"),
        (_, Some(part)) => format!("part-{run_id}-{part}"),
        (_, None) => return Ok(root),
    };
    if claim {
        root.claim_child(&child)
    } else {
        Folder::open_private(&root.path().join(child))
    }
}

/// A run ID no other run takes: the start time in milliseconds and this process's ID. Nothing reads
/// the time back out of it.
fn new_run_id(started: SystemTime) -> String {
    let ms = started
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    format!("{ms}-{}", std::process::id())
}

#[cfg(test)]
mod tests {
    #[test]
    fn run_reads_every_config_variable() {
        let names: Vec<_> = super::RUN_VARS.iter().map(|v| v.name).collect();
        for v in crate::commands::load_args::CONFIG_VARS {
            assert!(names.contains(&v.name), "{}", v.name);
        }
    }
}

#[cfg(test)]
mod run_dir_tests {
    #[test]
    fn a_run_folder_that_is_already_there_is_never_shared() {
        let dir = tempfile::tempdir().expect("temp");
        let located = fastgate_home::Located {
            path: dir.path().join("h"),
            source: fastgate_home::Source::Variable,
        };
        let home = fastgate_home::Home::open(&located).expect("home");
        let project = fastgate_home::ProjectId::explicit("p").expect("id");
        assert!(
            super::run_dir(&home, &project, "1-2").is_ok(),
            "the first claim"
        );
        assert!(
            super::run_dir(&home, &project, "1-2").is_err(),
            "a second claim of one folder"
        );
    }
}

#[cfg(test)]
mod disk_paths_tests {
    use super::*;

    #[test]
    fn a_required_step_adds_its_own_output_destination() {
        let checkout = tempfile::tempdir().expect("project");
        let volume = tempfile::tempdir_in("/dev/shm").expect("step output");
        let declared = volume.path().join("declared-output");
        let path = checkout.path().join("fastgate.toml");
        std::fs::write(
            &path,
            format!(
                r#"
[step.prep]
command = ["true"]
env = {{ CARGO_BUILD_BUILD_DIR = {:?} }}
outputs = [{:?}]

[external.output]
root = {:?}
targets = ["main"]

[target.main]
runner = "command"
command = ["true"]
needs = ["prep"]
"#,
                volume.path(),
                declared,
                volume.path()
            ),
        )
        .expect("project input");
        let opts = fastgate_config::LoadOptions::files_only(fastgate_config::Find::File(path));
        let project = fastgate_config::load(&opts).expect("project loaded");
        let output = disks::selection(&project, &["main".into()]).expect("disk paths");
        assert!(output.contains(&volume.path().to_path_buf()));
        assert!(output.contains(&declared));
        assert!(output.contains(&project.root));
    }
}
