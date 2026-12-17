//! `fastgate run`: run targets through their runners, judge every case on its own time against its
//! budget, reconcile the results with what was selected, and keep the times in the home's store.

use super::load_args::{
    self, BUDGET_VAR, CONFIG_DIR_VAR, CONFIG_VAR, HOME_VAR, TIER_VAR, load_args, set_arg,
};
use crate::commands::cache::old_builds::AfterAnswer;
use crate::commands::queue::project::Checkout;
use crate::frame::spec::EnvVar;
use crate::frame::spec::{Ctx, Doc, Example, Exit, Failure, Group, Outcome, Spec};
use crate::frame::usage_error::quote;
use crate::runview::output::{self, Shown};
use crate::runview::progress::Progress;
use crate::runview::{self, Picked, record};
use clap::{Arg, ArgAction, ArgMatches, Command};
use fastgate_base::env::{GUARD_ENV, PYTEST_PRELOAD_ENV};
use fastgate_base::fs::claimed::Claimed as Folder;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_exec::process::guard::Guard;
use fastgate_run::contract::Filter;
use fastgate_store::{Area, Home, ProjectId};
use fastgate_workspace::config::Loaded;
pub(super) mod audit;
mod disks;
mod gate;
mod machine;
mod reuse;
pub(super) use machine::again::refusal;
pub(crate) use machine::lease_unit;
pub(super) use machine::{cap_clear, fault, queue_fault};
pub(crate) mod per_file;
pub(super) use gate::{Tests, gate_request};
mod checkout;
pub(crate) mod session_environment;
use fastgate_run::session::{self, Report, Request};
use std::time::{SystemTime, UNIX_EPOCH};

use fastgate_exec::isolation::host::HOLDS_WRITE_CAP;

/// The failing examples every host shows; a host that holds no write cap adds its refusal.
const FAILING: [Example; 3] = [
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
];

pub(crate) const SPEC: Spec = Spec {
    name: "run",
    group: Group::Start,
    project: crate::frame::spec::Project::Required,
    command,
    run,
    docs: &[Doc {
        path: "run",
        examples: &[
            Example {
                run: "fastgate run --all --events --no-cache",
                does: "Run every test target fresh and stream JSON Lines",
            },
            Example {
                run: "fastgate run --changed HEAD~1 --config fastgate.toml --tier heavy --budget 1m --set test.fail-fast=false --cache --cache-shadow --agent --headless --log ~/.fastgate/logs/run.log",
                does: "Run affected targets and record which targets could have reused a pass. Headless mode sends the output to the managed log.",
            },
            Example {
                run: if HOLDS_WRITE_CAP {
                    "fastgate run t --dir . --no-fail-fast --case t --max-output 20 --agent --why --write-cap 1073741824"
                } else {
                    "fastgate run t --dir . --no-fail-fast --case t --max-output 20 --agent --why"
                },
                does: "Run one case by its whole ID in the project at --dir and print a compact report",
            },
        ],
        failing: if HOLDS_WRITE_CAP {
            &FAILING
        } else {
            &[
                FAILING[0],
                FAILING[1],
                FAILING[2],
                Example {
                    run: "fastgate run t --write-cap 1073741824",
                    does: "Exit 3: write caps are unsupported on this platform",
                },
            ]
        },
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
        schema: Some(include_str!("../../../../../schemas/commands/run.json")),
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
        name: PYTEST_PRELOAD_ENV,
        meaning: "space-separated installed modules to import in the pytest parent",
        default: None,
    },
];

fn command() -> Command {
    Command::new("run")
        .about("Run the selected targets and judge every test case")
        .long_about(
            "Run named boundaries or targets, the ones changes since a ref reach, or \
             every default target. Every case is judged on its own time against its target's \
             budget, and the results are reconciled with the cases the runner listed, so a case \
             with no result is never a pass. Each case's time goes into the home's store for \
             `plan`, `times` and slowest-first order. By default a failure stops new work and \
             fastgate runs the unrun cases in its module. The full output of each target is in its log. \
             --delta selects from the supplied base, like --changed. Use --why to see Cargo and Go build-cache details.",
        )
        .arg(
            Arg::new("targets")
                .value_name("BOUNDARY_OR_TARGET")
                .num_args(0..)
                .help("Run these boundaries or targets, or limit --changed to them [default: every default target]"),
        )
        .arg(
            Arg::new("all")
                .long("all")
                .action(ArgAction::SetTrue)
                .conflicts_with_all(["targets", "changed"])
                .help("Run every test target in every boundary, including opt-in targets"),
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
        .args(reuse::args())
        .arg(Arg::new("why").long("why").action(ArgAction::SetTrue)
            .help("Show Go build-cache details"))
        .arg(
            Arg::new("no-fail-fast")
                .long("no-fail-fast")
                .action(ArgAction::SetTrue)
                .help("Run the whole selection even when a case fails"),
        )
        .arg(
            Arg::new("write-cap")
                .long("write-cap")
                .value_name("BYTES")
                .value_parser(clap::value_parser!(u64))
                .help("Stop this Linux run once measured writes exceed BYTES"),
        )
        .args(load_args())
        .arg(set_arg())
}

/// The printed modes a person or an agent picks between. They override each other, the last one
/// given winning. `--json` wins over both, and `--events` refuses both. With no flag,
/// a terminal gets the live view and a pipe gets the compact summary.
const PRINTED_MODES: [&str; 2] = ["agent", "headless"];

fn printed_mode(name: &'static str, help: &'static str) -> Arg {
    Arg::new(name)
        .long(name)
        .action(ArgAction::SetTrue)
        .overrides_with_all(PRINTED_MODES.iter().filter(|m| **m != name))
        .help(help)
}

fn mode_args() -> [Arg; 3] {
    [
        printed_mode(
            "agent",
            "Print a compact summary for an agent: a start line, the verdict, each failure in a few lines, next and the log [default: through a pipe]",
        ),
        printed_mode(
            "headless",
            "Print nothing; the exit code carries the verdict, and the log, always written, holds everything as it happens",
        ),
        Arg::new("log")
            .long("log")
            .value_name("PATH")
            .value_parser(clap::value_parser!(std::path::PathBuf))
            .help("Write the log and report at PATH under the fastgate home's logs directory"),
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

pub(crate) fn prepare(m: &ArgMatches) -> Result<Prepared, Failure> {
    Ok((Guard::from_env()?, session_environment::load(m)?))
}

fn run(ctx: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    let prepared = ctx
        .run_config
        .expect("the frame prepared the run")
        .as_ref()
        .map_err(|failure| Failure(failure.0.clone()))?;
    execute(ctx, m, prepared)
}

fn verify_worker_selection(
    ctx: &Ctx,
    selected: &mut Vec<String>,
    target_job: Option<&crate::frame::worker::TargetJob>,
) -> Result<(), Failure> {
    if ctx
        .run_worker
        .as_ref()
        .is_some_and(|plan| !plan.matches_run_selection(selected))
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
    worker: Option<&crate::frame::WorkerPlan>,
    job: Option<&crate::frame::worker::TargetJob>,
    loaded: &Loaded,
    limits: &fastgate_schedule::model::Limits,
    lease: &fastgate_queue::Lease,
    rust_scopes: &std::collections::BTreeMap<String, fastgate_workspace::config::RustScope>,
) -> Result<(), Failure> {
    let mut recipe = crate::frame::worker::Recipe::new(loaded, limits, rust_scopes);
    if let Some(job) = job {
        if !job.coordinator.is_parent()
            || lease.registration() != job.registration
            || !(1..=lease.threads()).contains(&job.threads)
            || job
                .build_threads
                .is_some_and(|wide| !(job.threads..=lease.threads()).contains(&wide))
            || job.build_threads.is_some() && job.funding(&loaded.config, None).is_none()
        {
            return Err(machine::unleased());
        }
        let configured = loaded.config.runs.get(&job.target);
        let leaf = job.part.as_ref().unwrap_or(&job.target);
        let valid = match (configured.map(|run| &run.kind), &job.part) {
            (Some(fastgate_workspace::config::RunKind::Parts(parts)), Some(part)) => {
                parts.contains(part)
            }
            (Some(fastgate_workspace::config::RunKind::Parts(_)), None) | (_, Some(_)) => false,
            (Some(_), None) => true,
            (None, _) => false,
        };
        if !valid
            || loaded
                .config
                .runs
                .get(leaf)
                .and_then(|run| run.kind.command_width())
                .is_some_and(|width| width != job.threads)
        {
            return Err(machine::fault(
                "the worker could not verify its assigned target and width",
            ));
        }
        recipe = recipe.bind(job).map_err(machine::output_fault)?;
    } else if let Some(plan) = worker {
        if let crate::frame::WorkerPlan::Run {
            coordinator: Some(coordinator),
            ..
        } = plan
            && !coordinator.is_parent()
        {
            return Err(machine::unleased());
        }
        recipe = recipe.bind(plan).map_err(machine::output_fault)?;
    }
    if worker.is_some() {
        recipe.verify_report().map_err(|_| {
            Diagnostic::error(
                &code::CANNOT_START,
                "the job could not verify the coordinator's execution recipe",
            )
        })?;
    }
    Ok(())
}

/// Refuses a write cap on a host that has no way to hold one.
fn refuse_write_cap(guard: Guard) -> Result<(), Failure> {
    use fastgate_exec::capabilities::{Asked, Refusal, plan};
    let declared = fastgate_exec::isolation::host::declared(true);
    match plan(&declared, &Asked::WriteCap, guard) {
        Ok(_) => Ok(()),
        Err(Refusal::WriteCap) => Err(Diagnostic::error(
            &code::CANNOT_START,
            "the write cap is unsupported on this platform",
        )
        .into()),
        Err(other) => Err(Diagnostic::error(&code::CANNOT_START, other.to_string()).into()),
    }
}

fn run_warnings(
    ctx: &Ctx,
    opened: &Checkout,
    loaded: &Loaded,
    picked: &runview::Picked,
    tracked: Option<&[String]>,
) -> Result<Vec<Diagnostic>, Failure> {
    if ctx.run_worker.is_some() {
        return Ok(Vec::new());
    }
    crate::selection::boundaries::warnings_with(loaded, &picked.targets, tracked, || {
        opened.repo()?.tracked()
    })
}

fn execute(ctx: &Ctx, m: &ArgMatches, (guard, loaded): &Prepared) -> Result<Outcome, Failure> {
    let guard = *guard;
    let write_cap = m.get_one::<u64>("write-cap").copied();
    if write_cap.is_some() {
        refuse_write_cap(guard)?;
    }
    crate::frame::worker::receive_known(ctx, fastgate_link::report::SEAL);
    let opened = &Checkout::new(&loaded.root);
    runview::keep_cargo_answers(loaded, || Ok(opened.repo()?.common_dir()?));
    let mut picked = runview::pick(loaded, opened, m)?;
    let tracked = picked.tracked.take();
    let filter = filter_of(m);
    if filter.is_some() {
        // An explicit case can live outside the default affected crate or test executable.
        picked.rust_scopes.clear();
        picked.only_go_source = false;
    }
    let target_job = ctx
        .run_worker
        .as_ref()
        .and_then(crate::frame::WorkerPlan::target);
    verify_worker_selection(ctx, &mut picked.targets, target_job)?;
    let rerun = rerun_of(m);
    let fail_fast = !m.get_flag("no-fail-fast") && loaded.config.fail_fast;
    let max_output = max_output(m);
    let nothing = runview::nothing_to_run(&picked);
    let project = {
        let _span = fastgate_base::trace::span("change_detection");
        runview::project_id_with(loaded, || Ok(opened.repo()?.common_dir()?))?
    };
    let (home, _logs, started, mut run_id) = {
        let _setup = fastgate_base::trace::span("run_setup");
        let home = Home::open(&fastgate_store::locate()?)?;
        if ctx.run_worker.is_none() {
            let worktree = runview::canonical_worktree(&loaded.root)?;
            picked
                .warnings
                .extend(super::cache::record_limit(&home, &project, loaded));
            AfterAnswer::leave(ctx, loaded, &picked.targets, (&home, &project));
            runview::started::Started::now("run").keep(&home, &project, &worktree);
        }
        let logs = runview::managed_logs(loaded, &home, log_flag(m))?;
        let started = SystemTime::now();
        let run_id = new_run_id(started);
        prepare_stream(
            ctx,
            Stream {
                loaded,
                home: &home,
                project: &project,
                run_id: &run_id,
                picked: &picked,
                filter: filter.as_ref(),
                log: log_flag(m),
            },
        );
        (home, logs, started, run_id)
    };
    let home = &home;
    let commit = {
        let _span = fastgate_base::trace::span("change_detection");
        // A target worker's history row goes to its coordinator, which names the commit it read
        // before any target started.
        target_job.is_none().then(|| head_of(opened)).flatten()
    };
    if let Some(live) = ctx.live {
        live.origin(runview::costs::Origin {
            home: home.clone(),
            project: Some(project.clone()),
            root: loaded.root.clone(),
            commit: commit.clone(),
            filter: filter
                .as_ref()
                .map(|filter| session::kept_filter(&loaded.config, filter)),
            args: runview::costs::own_args(
                "run",
                session::run_redactor(&loaded.config, filter.as_ref()),
            ),
            grant_bytes: None,
            grant_threads: None,
            picked: picked.targets.clone(),
            saved: last_save(ctx, opened),
        });
    }
    let selection = picked.targets.clone();
    // This worker runs what the run's starter left over, and only reports the rest.
    let answered = (ctx.run_worker.as_ref()).map(crate::frame::WorkerPlan::answered);
    if let Some(answered) = &answered {
        picked.targets = answered.left(&selection);
    }
    let picked = &picked;
    let reused = reuse::asked(m, &loaded.config).then_some(m);
    let work = |run_id| machine::Work {
        loaded,
        project: &project,
        picked,
        selection: &selection,
        answered: answered.as_ref(),
        filter: filter.as_ref(),
        run_id,
        started,
        commit: commit.as_deref(),
        rerun: &rerun,
        fail_fast,
        explain_cache: m.get_flag("why"),
        worker_command: None,
        write_cap,
        checkout: opened,
        reuse: reused,
        audit: false,
    };
    let machine = if nothing.is_none() {
        let (mut queue, warnings, lease) = {
            let _setup = fastgate_base::trace::span("run_setup");
            let (mut queue, mut warnings) = super::queue::open_for(home)?;
            warnings.retain(|w| !loaded.warnings.contains(w));
            queue.disk_paths.extend(disks::logs(loaded, log_flag(m)));
            let delegated = target_job.is_some()
                || matches!(
                    ctx.run_worker.as_ref(),
                    Some(crate::frame::WorkerPlan::Run {
                        coordinator: Some(_),
                        ..
                    }),
                );
            let lease = if delegated {
                queue.enclosing()?
            } else {
                queue.enclosing_for_run(ctx.run_worker.is_some())?
            };
            (queue, warnings, lease)
        };
        match lease {
            Some(lease) => {
                if let Some(live) = ctx.live {
                    live.granted(lease.memory(), lease.threads());
                }
                let checkout = {
                    let _verify = fastgate_base::trace::span("worker_verify");
                    if ctx.run_worker.is_some() {
                        machine::stop_on_cancel(&lease)?;
                    }
                    if write_cap.is_some() && ctx.run_worker.is_none() {
                        return Err(Diagnostic::error(
                            &code::CANNOT_START,
                            "a write cap requires a new run lease",
                        )
                        .into());
                    }
                    verify_worker_recipe(
                        ctx.run_worker.as_ref(),
                        target_job,
                        loaded,
                        &queue.limits,
                        &lease,
                        &picked.rust_scopes,
                    )?;
                    machine::verify_scope(
                        &queue,
                        &lease,
                        (loaded, opened),
                        &project,
                        &picked.targets,
                        target_job.is_some(),
                    )?
                };
                if let Some(job) = target_job {
                    run_id = job.run.to_string();
                } else if let Some(crate::frame::WorkerPlan::Run { coordinator, .. }) =
                    &ctx.run_worker
                {
                    run_id = coordinator
                        .as_ref()
                        .map_or_else(|| lease.run(), |coordinator| &coordinator.run)
                        .to_string();
                    let work = work(&run_id);
                    if let Some(outcome) = machine::coordinate(ctx, home, &queue, &lease, &work)? {
                        return Ok(outcome);
                    }
                    fastgate_base::trace::set_role(fastgate_base::trace::ProcessRole::Worker);
                }
                let outputs = target_job.map_or_else(
                    || disks::selection(loaded, &picked.targets),
                    |job| disks::job(loaded, job),
                )?;
                queue.disk_paths.extend(outputs);
                let width = target_job.map(|job| job.threads).or_else(|| {
                    let [target] = picked.targets.as_slice() else {
                        return None;
                    };
                    loaded.config.runs[target].kind.command_width()
                });
                let worker = ctx.run_worker.as_ref();
                let lease = queue.retain_outputs(lease, &checkout)?;
                let mut reserved = machine::Reserved::new(lease, guard, worker.is_some(), width)?;
                reserved.place_builds(
                    (target_job, worker),
                    home.root(),
                    (loaded, opened),
                    &picked.targets,
                );
                Some(reserved)
            }
            None if ctx.run_worker.is_some() => return Err(machine::unleased()),
            None => {
                let _hold = {
                    let _setup = fastgate_base::trace::span("run_setup");
                    checkout::hold(opened)?
                };
                return machine::launch(ctx, home, &queue, warnings, &work(&run_id), tracked);
            }
        }
    } else {
        None
    };
    let (run_dir, coordinator_dir) = report_directory(home, &project, &run_id, target_job)?;
    let mut diags = loaded.warnings.clone();
    diags.extend(picked.warnings.iter().cloned());
    diags.extend(run_warnings(
        ctx,
        opened,
        loaded,
        picked,
        tracked.as_deref(),
    )?);
    diags.extend(home.warnings().iter().cloned());
    let mut scratch_warnings = Vec::new();
    use fastgate_exec::scratch::Scratch;
    let (report, timing, verdicts) = match (nothing, machine.as_ref()) {
        (Some(why), _) => {
            Scratch::sweep_only(&mut scratch_warnings);
            (
                runview::early(picked, why, &mut diags),
                None,
                Default::default(),
            )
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
                invocation_folder: coordinator_dir.as_ref().unwrap_or(&run_dir),
                scratch: &scratch,
                machine,
                checkout: opened,
                job: target_job,
                fail_fast,
                commit: commit.as_deref(),
                verdicts: reused,
                args: m,
                selection: &selection,
                drawn: answered.is_some(),
                answered: answered.unwrap_or_default(),
                // A read audit has every tool run its tests, so none answers from its own cache.
                fresh: crate::selection::reuses_nothing(m, &loaded.config)
                    || reuse::audit(m).is_some(),
            };
            let mut progress = Progress::new(ctx, &run_id, &rerun);
            targets(
                &run,
                picked,
                filter.as_ref(),
                guard,
                &mut progress,
                &mut diags,
            )?
        }
        (None, None) => return Err(machine::unleased()),
    };
    count_run_folder(&run_dir, target_job);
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
    if target_job.is_none() && !verdicts.stale_shared_build.is_empty() {
        diags.push(stale_shared_warning(&verdicts.stale_shared_build));
    }
    let set_overrides = loaded.options.set_args();
    let shown = Shown {
        verdict_notes: &verdicts.notes,
        shadow: &verdicts.shadow,
        explain_cache: m.get_flag("why"),
        runs: &loaded.config.runs,
        setting_sources: &loaded.setting_sources,
        set_overrides: &set_overrides,
        picked,
        root: &loaded.root,
        report: &report,
        run_id: &run_id,
        run_dir: run_dir.path(),
        max_output,
        rerun: &rerun,
    };
    let outcome = output::outcome(&shown)
        .field("root", &loaded.root)
        .diagnostics(diags)
        .exit(worst(&report));
    let stale_shared = merge_stale_shared(&verdicts.stale_shared_build);
    let outcome = worker_evidence(outcome, target_job, &report, stale_shared);
    Ok(with_timings(
        ctx,
        home,
        &project,
        &loaded.root,
        outcome,
        timing,
    ))
}

/// Counts what the run left in its own folder toward the log area's next prune. Only the run that
/// made the folder counts it, once its targets' workers have ended, so it holds all they wrote.
fn count_run_folder(run_dir: &Folder, target_job: Option<&crate::frame::TargetJob>) {
    if target_job.is_none() {
        fastgate_store::logs::wrote_folder(run_dir.path());
    }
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

/// `--log`.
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

fn prepare_stream(ctx: &Ctx<'_>, s: Stream<'_>) {
    if let Some(live) = ctx.live {
        live.run_id(s.run_id);
        live.show_insights(s.loaded.show_insights());
        if ctx.run_worker.is_none() {
            live.daily(super::update::daily::start(live.draws(), s.home.root()));
        }
        live.remember(runview::explain::Retention::new(
            &s.loaded.root,
            s.project.clone(),
            s.picked,
            session::run_redactor(&s.loaded.config, s.filter),
        ));
        let log = runview::log_place(
            s.loaded,
            s.home,
            s.project,
            s.run_id,
            s.log,
            live.headless(),
        );
        // The live view draws in the theme `fastgate tui` saved; one it cannot read draws violet,
        // because a run's look never stops a run.
        let theme = live.draws().then(|| {
            super::tui::settings::saved_theme(s.home.root())
                .ok()
                .flatten()
                .and_then(|name| fastgate_tui::Scheme::named(&name))
        });
        live.plan(crate::frame::events::Plan {
            targets: runview::expected(s.home, s.project, &s.picked.targets),
            header: s.picked.header.clone(),
            log,
            theme: theme.flatten(),
        });
    }
}

fn merge_stale_shared(
    entries: &[(String, fastgate_run::verdict_cache::StaleSharedBuild)],
) -> Option<fastgate_run::verdict_cache::StaleSharedBuild> {
    use fastgate_run::verdict_cache::{SharedChange, StaleSharedBuild};
    let change = entries
        .iter()
        .map(|(_, stale)| stale.change)
        .reduce(SharedChange::merge)?;
    let mut files = Vec::new();
    for (_, stale) in entries {
        for file in &stale.files {
            if !files.contains(file) {
                files.push(file.clone());
            }
            if files.len() >= 3 {
                break;
            }
        }
        if files.len() >= 3 {
            break;
        }
    }
    Some(StaleSharedBuild { change, files })
}

pub(super) fn stale_shared_warning(
    targets: &[(String, fastgate_run::verdict_cache::StaleSharedBuild)],
) -> Diagnostic {
    use fastgate_run::verdict_cache::SharedChange;
    let names = targets
        .iter()
        .map(|(name, _)| name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let merged = merge_stale_shared(targets);
    let kind = merged.as_ref().map_or(SharedChange::Files, |s| s.change);
    let files = merged.map_or_else(Vec::new, |s| s.files);
    let changed = if files.is_empty() {
        String::new()
    } else {
        format!(" ({})", files.join(", "))
    };
    let file_advice = "run again if you edited them; if a test writes them, write them somewhere else or list them in [cache] exclude";
    let cause = match kind {
        SharedChange::Files => format!(
            "files changed while the run was going for {names}{changed}; the result is for the code before the change — {file_advice}"
        ),
        SharedChange::Compiler => format!(
            "the compiler changed while the run was going for {names}; the result is for the build before the change — run again"
        ),
        SharedChange::Both => format!(
            "files and the compiler changed while the run was going for {names}{changed}; the result is for the code before the change — {file_advice}"
        ),
    };
    Diagnostic::warning(&code::SHARED_BUILD_CHANGED, cause)
}

fn worker_evidence(
    outcome: Outcome,
    job: Option<&crate::frame::TargetJob>,
    report: &Report,
    stale_shared_build: Option<fastgate_run::verdict_cache::StaleSharedBuild>,
) -> Outcome {
    match job {
        Some(job) => leaf_evidence(outcome, job.part.as_deref(), report, stale_shared_build),
        None => outcome,
    }
}

/// `outcome` with the evidence a worker's report gives for its leaf: the whole target in
/// `report`, or its `part`.
fn leaf_evidence(
    outcome: Outcome,
    part: Option<&str>,
    report: &Report,
    stale_shared_build: Option<fastgate_run::verdict_cache::StaleSharedBuild>,
) -> Outcome {
    let [target] = report.targets.as_slice() else {
        return outcome;
    };
    let reason = match target.parts.as_slice() {
        [session::PartReport::Result { reason, .. }] => *reason,
        _ => None,
    };
    outcome.job_evidence(crate::frame::worker::JobEvidence {
        reason,
        filter_missed: target.filter_missed,
        cases: if part.is_some() {
            record::case_rows(report)
        } else {
            Vec::new()
        },
        stale_shared_build,
    })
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
    invocation_folder: &'a Folder,
    scratch: &'a fastgate_exec::scratch::Scratch,
    machine: &'a machine::Reserved,
    /// The project's Git checkout, opened once for the whole command.
    checkout: &'a Checkout,
    job: Option<&'a crate::frame::TargetJob>,
    fail_fast: bool,
    commit: Option<&'a str>,
    /// Which targets may reuse a pass, and the arguments that load the config again to confirm
    /// it did not change under the run; `None` when none may.
    verdicts: Option<&'a ArgMatches>,
    args: &'a ArgMatches,
    /// Every target of the run, also those that its starter settled.
    selection: &'a [String],
    /// What the run's starter settled before it asked the queue.
    answered: fastgate_run::verdict_cache::Answered,
    /// Whether the run's starter drew already which stored pass the run checks.
    drawn: bool,
    /// Whether the run reuses nothing.
    fresh: bool,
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
) -> Result<
    (
        Report,
        Option<record::Pending>,
        fastgate_run::verdict_cache::Finished,
    ),
    Failure,
> {
    let warn = |d: Box<Diagnostic>| Diagnostic {
        severity: fastgate_diag::Severity::Warning,
        ..*d
    };
    let keys = run.home.case_keys().map_err(|d| diags.push(warn(d))).ok();
    let priorities = runview::order::priorities(
        run.home,
        (run.project, &run.loaded.root),
        &picked.targets,
        keys.as_ref(),
    )
    .unwrap_or_else(|d| {
        diags.push(warn(d));
        Default::default()
    });
    let progress = std::cell::RefCell::new(progress);
    let close = || progress.borrow_mut().case_failed();

    let part = run.job.and_then(|job| job.part.as_ref());
    let file_cases = per_file::for_run(run.loaded, &picked.targets, run.job)
        .map_err(|why| Diagnostic::error(&code::CANNOT_START, why))?;
    // Rust targets of one group share one Cargo build, chosen from the whole run's selection. A
    // reused pass is keyed by that plan, so the verdict cache reads the planned config too.
    let selection = run.job.map_or(run.selection, |job| &job.selection);
    let planned = fastgate_lang_rust::builds::group::loaded_for_run(run.loaded, selection);
    let config = &planned.config;
    let scoped = fastgate_lang_rust::cargo::scoped_runs(&config.runs, &picked.rust_scopes);
    let folder = |share| run.home.cache_dir(share, run.project).map(|(path, _)| path);
    let go_cache = || folder(fastgate_store::CacheShare::Go);
    let go_temp = || folder(fastgate_store::CacheShare::GoTemp);
    let go = fastgate_lang_go::Go::new(&go_cache, &go_temp, run.fresh)
        .over_change(picked.only_go_source);
    let cmake_builds = || folder(fastgate_store::CacheShare::Cmake);
    let cmake = fastgate_lang_cmake::Cmake::new(&cmake_builds);
    let jest_cache = || folder(fastgate_store::CacheShare::Jest);
    let web = fastgate_lang_web::Web::new(&jest_cache, run.fresh);
    // A build the coordinator funds with its pool's threads runs as wide as the pool funds it.
    let funding = run
        .job
        .and_then(|job| job.funding(&run.loaded.config, run.machine.gate_memory()));
    let lease = Some(run.machine.lease());
    let databases = super::db::Databases::new(run.loaded, run.home, lease);
    let notes = || folder(fastgate_store::CacheShare::Builds);
    let rust = fastgate_lang_rust::language::Rust::with_funding(funding)
        .with_databases(&databases)
        .with_notes(&notes);
    let pytest = || folder(fastgate_store::CacheShare::Pytest);
    let python = fastgate_lang_python::Python::new(&pytest);
    let languages = crate::languages::run(&go, &python, &web, &cmake, &rust);
    let req = Request {
        root: &run.loaded.root,
        config,
        targets: &picked.targets,
        part,
        file_cases: Some(&file_cases),
        scoped: &scoped,
        languages: &languages,
        dir: run.run_dir,
        invocation_folder: run.invocation_folder,
        run_id: run.run_id,
        // A worker's own run ID names its job alone; its coordinator's names the whole run.
        invocation: run
            .job
            .map_or(run.run_id, |job| job.coordinator.run.as_str()),
        filter,
        priorities: &priorities,
        changed: &picked.changed,
        machine: run.machine,
        case_key: &|id| keys.as_ref().map(|keys| keys.for_case(id)),
        scratch: run.scratch,
        build_cache: &run.machine.build_cache(),
        shares_passes: run.job.is_some_and(|job| job.started_at.is_some()),
        queue_job: run.job.is_some(),
        guard,
        fail_fast: run.fail_fast,
        close_on_failure: run
            .job
            .map(|_| &close as &dyn Fn() -> fastgate_diag::Result<()>),
    };
    let decisions = |look: bool| {
        let args = look.then_some(run.args)?;
        let repo = run.checkout.repo().ok()?.clone();
        let scope = fastgate_run::verdict_cache::Scope {
            loaded: &planned,
            scoped: &scoped,
            home: run.home,
            project: run.project,
            run_id: run.run_id,
            dir: run.run_dir,
            languages: &languages,
            shadow: reuse::shadow(args),
            repo,
        };
        fastgate_run::verdict_cache::Run::new(
            scope,
            Box::new(move || {
                crate::commands::load_args::load_options(args)
                    .ok()
                    .map(|(options, _)| options)
            }),
        )
    };
    let mut verdicts = decisions(run.verdicts.is_some());
    let audit = reuse::audit(run.args);
    if let Some(verdicts) = verdicts.as_mut().filter(|_| audit.is_some()) {
        verdicts.audit_reads();
    }
    if let Some(verdicts) = verdicts.as_mut().filter(|_| run.drawn) {
        verdicts.sample(&run.answered.sampled);
    }
    if let Some(verdicts) = verdicts.as_mut()
        && let Some(job) = run.job
    {
        if job.sample {
            verdicts.sample_every_match();
        }
        verdicts.set_coordinator_snapshot(
            job.target.clone(),
            job.coordinator_snapshot.clone(),
            job.started_at,
        );
        if let Some(metadata) = job
            .shared_metadata
            .as_ref()
            .and_then(|meta_ref| load_shared_metadata(run.invocation_folder, meta_ref))
        {
            verdicts.with_shared_metadata(metadata);
        }
    }
    let mut report = session::run(
        &req,
        &mut |e| progress.borrow_mut().event(e),
        verdicts.as_mut(),
    )?;
    // Every target here has ended, so a cap hit counted after this read cannot have reached one.
    let mut finished = verdicts.map_or_else(Default::default, |verdicts| {
        let clear = run
            .machine
            .memory_cap_clear()
            .and_then(|()| no_memory_kill(&report));
        verdicts.finish(&report, clear)
    });
    diags.append(&mut finished.wrong);
    if let Some(folder) = audit {
        audit::leave(folder, &finished.audits)?;
    }
    let in_ram = |target: &session::TargetReport| target.build_placement.name() == "ram";
    if let Some(cache) = run.machine.claimed_builds()
        && report.targets.iter().any(in_ram)
    {
        diags.extend(machine::builds::settle(cache, report.exit() == 0));
    }
    machine::look::merge(
        &run.answered,
        run.selection,
        run.run_dir,
        (&mut report, &mut finished.notes),
    )?;
    if run.job.is_none() {
        let place = (run.loaded.root.as_path(), config, &languages);
        let since = machine::again::since(Some(&run.answered), run.run_id);
        let look = |leaves| {
            machine::again::moved(
                leaves,
                &run.machine.lease().env(),
                place,
                (decisions(run.verdicts.is_some()), since),
            )
        };
        machine::again::check(config, (&mut report, &mut finished.notes), look);
    }
    let place = (run.loaded.root.as_path(), config, &languages);
    let asked = run.verdicts.is_some() && filter.is_none();
    machine::again::failed(
        &report,
        &run.machine.lease().env(),
        place,
        |_| asked,
        || decisions(true),
    );

    let timing = if part.is_some() || keys.is_none() {
        None
    } else {
        Some(timing_row(
            run.run_id,
            (run.commit, run.started),
            &report,
            picked,
        ))
    };
    Ok((report, timing, finished))
}

/// The history row of `report`, a run with ID `id` that started at `started` on `commit`.
fn timing_row(
    id: &str,
    (commit, started): (Option<&str>, SystemTime),
    report: &Report,
    picked: &Picked,
) -> record::Pending {
    let mut row = record::Pending::from_report(id, commit, started, report);
    if row.timing.filter.is_none() && !picked.rust_scopes.is_empty() {
        row.timing.filter = Some("Cargo selection scope".into());
    }
    row
}

/// The most lines of failures a report shows, as `--max-output` asks.
fn max_output(m: &ArgMatches) -> usize {
    // `gate` has no such flag.
    let asked = m.try_get_one::<usize>("max-output").ok().flatten();
    asked.copied().unwrap_or(crate::frame::events::MAX_OUTPUT)
}

fn targets_use_cargo(config: &fastgate_workspace::config::Config, names: &[String]) -> bool {
    names
        .iter()
        .filter_map(|name| config.runs.get(name))
        .any(|run| {
            if let fastgate_workspace::config::RunKind::Parts(parts) = &run.kind {
                return targets_use_cargo(config, parts);
            }
            fastgate_lang_rust::builds::native(run)
        })
}

/// When the checkout was last saved. A gate's worker leaves that to the gate.
fn last_save(ctx: &Ctx, checkout: &Checkout) -> runview::costs::LastSave {
    let repo = checkout.repo().ok().filter(|_| ctx.run_worker.is_none());
    runview::costs::LastSave::look(repo)
}

/// The commit the run tests, read before any target starts, because with the guard off every
/// process fastgate starts while a target runs is taken for part of that target's tree. `None`
/// when it cannot be read: the history then names no commit, which is never a wrong one.
fn head_of(checkout: &Checkout) -> Option<String> {
    checkout.repo().and_then(|r| r.head()).ok().flatten()
}

/// The filter the command line gives: `--filter` text, or one `--case`.
fn filter_of(m: &ArgMatches) -> Option<Filter> {
    match (m.get_one::<String>("filter"), m.get_one::<String>("case")) {
        (Some(t), _) => Some(Filter::Holds(t.clone())),
        (_, Some(id)) => Some(Filter::Case(fastgate_run::CaseId(id.clone()))),
        _ => None,
    }
}

/// Why no pass of the run may be stored, if one of its targets or steps says a process was killed
/// for memory: a test can pass with a killed child, and the kill a worker of the run saw is in its
/// target's faults, or its step's reason, even after the unit it saw it in is gone.
fn no_memory_kill(report: &session::Report) -> Result<(), String> {
    let targets = report.targets.iter().flat_map(|target| {
        target
            .diagnostics
            .iter()
            .map(move |diagnostic| ("target", &target.name, &diagnostic.cause))
    });
    let steps = report
        .steps
        .iter()
        .filter_map(|step| Some(("step", &step.name, step.why.as_ref()?)));
    match targets
        .chain(steps)
        .find(|(_, _, why)| fastgate_exec::isolation::killed_for_memory(why))
    {
        Some((kind, name, why)) => Err(format!(
            "{kind} {name} reported a process killed for memory ({why}), so the run's pass is not stored"
        )),
        None => Ok(()),
    }
}

/// How this run was started, without its targets and filter, so each failure's rerun reads the
/// same config.
fn rerun_of(m: &ArgMatches) -> String {
    let start = m.get_one::<u64>("write-cap").map_or_else(
        || "fastgate run".to_owned(),
        |bytes| format!("fastgate run --write-cap {bytes}"),
    );
    std::iter::once(crate::frame::folder::command(&start).into_owned())
        .chain(
            load_args::given(m)
                .iter()
                .map(|a| quote(&a.to_string_lossy())),
        )
        .collect::<Vec<_>>()
        .join(" ")
}

/// The run's own folder in the home, made by this run alone: a folder already at its name is an
/// error, because a run's files are evidence and no other run may have written any of them.
fn run_dir(home: &Home, project: &ProjectId, run_id: &str) -> Result<Folder, Failure> {
    let (runs, _) = home.project_dir(Area::Logs, project)?;
    Folder::claim(&runs.join(run_id))
        .map_err(|why| Diagnostic::error(&code::CANNOT_START, why).into())
}

fn report_directory(
    home: &Home,
    project: &ProjectId,
    run_id: &str,
    worker: Option<&crate::frame::TargetJob>,
) -> Result<(Folder, Option<Folder>), Failure> {
    if let Some(worker) = worker {
        let (runs, _) = home.project_dir(Area::Logs, project)?;
        return worker_log_folder(&runs, run_id, worker)
            .map_err(|why| Diagnostic::error(&code::CANNOT_START, why).into());
    }
    run_dir(home, project, run_id).map(|folder| (folder, None))
}

fn worker_log_folder(
    runs: &std::path::Path,
    run_id: &str,
    worker: &crate::frame::TargetJob,
) -> Result<(Folder, Option<Folder>), String> {
    use crate::frame::LogDirectory;
    let (LogDirectory::Invocation(identity) | LogDirectory::GraphJob(identity)) = worker.logs;
    let root = Folder::reopen_claim(&runs.join(worker.coordinator.run.as_str()), identity)?;
    let child = match (worker.logs, &worker.part) {
        (LogDirectory::GraphJob(_), _) => format!("job-{run_id}"),
        (_, Some(part)) => format!("part-{run_id}-{part}"),
        (_, None) => return Ok((root, None)),
    };
    root.claim_child(&child).map(|child| (child, Some(root)))
}

/// A run ID no other run takes: the start time in milliseconds and this process's ID. Nothing reads
/// the time back out of it.
fn new_run_id(started: SystemTime) -> String {
    let ms = started
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    format!("{ms}-{}", std::process::id())
}

/// Reads and verifies the coordinator's pre-run `cargo metadata` answers from `invocation_folder`.
/// Checks regular-file type and byte cap before reading so a large or special file is never pulled
/// into memory. Any missing file, invalid filename, size/digest mismatch or malformed JSON returns
/// `None` so the worker asks Cargo itself.
fn load_shared_metadata(
    invocation_folder: &Folder,
    meta_ref: &crate::frame::worker::SharedMetadataRef,
) -> Option<fastgate_run::verdict_cache::SharedMetadata> {
    use fastgate_base::fs::regular;
    use sha2::{Digest, Sha256};
    const MAX_BYTES: usize = 32 << 20;
    let valid_name = !meta_ref.file.is_empty()
        && !meta_ref.file.contains(['/', '\\'])
        && meta_ref.file != "."
        && meta_ref.file != "..";
    if !valid_name {
        return None;
    }
    let path = invocation_folder.path().join(&meta_ref.file);
    let file = regular::open(&path).ok()??;
    if file.metadata().ok()?.len() > MAX_BYTES as u64 {
        return None;
    }
    let bytes = regular::read_from(file, MAX_BYTES).ok()?;
    let actual = fastgate_base::hex::encode(Sha256::digest(&bytes));
    if actual != meta_ref.sha256 {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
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
        let located = fastgate_store::Located {
            path: dir.path().join("h"),
            source: fastgate_store::Source::Variable,
        };
        let home = fastgate_store::Home::open(&located).expect("home");
        let project = fastgate_store::ProjectId::explicit("p").expect("id");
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

#[cfg(all(test, target_os = "linux"))]
mod disk_paths_tests {
    use super::*;

    #[test]
    fn a_required_step_adds_its_own_output_destination() {
        let checkout = tempfile::tempdir().expect("project");
        let volume = tempfile::tempdir_in("/dev/shm").expect("step output");
        let declared = volume.path().join("declared-output");
        let path = checkout.path().join("fastgate.toml");
        fastgate_workspace::config::migrate::write_test_project(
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

[boundary.fixture]
paths = ['**']
[target.main]
boundary = 'fixture'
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
        let opts = fastgate_workspace::config::LoadOptions::files_only(
            fastgate_workspace::config::Find::File(path),
        );
        let project = fastgate_workspace::config::load(&opts).expect("project loaded");
        let output = disks::selection(&project, &["main".into()]).expect("disk paths");
        assert!(output.contains(&volume.path().to_path_buf()));
        assert!(output.contains(&declared));
        assert!(output.contains(&project.root));
    }
}
