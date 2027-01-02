//! `fastgate run`: check the whole project, or the part of it that somebody names. The tests go
//! through their runners, every case is judged on its own time against its budget, the results are
//! reconciled with what was selected, and the times stay in the home's store. Several kinds of
//! check run in their order under one grant.

use super::load_args::{
    self, CASE_LIMIT_VAR, CONFIG_DIR_VAR, CONFIG_VAR, GRAPH_VAR, HOME_VAR, LIMIT_VAR, load_args,
    set_arg,
};
use crate::commands::ladder::{self, exact, limits};
use crate::commands::queue::project::Checkout;
use crate::frame::spec::EnvVar;
use crate::frame::spec::{Ctx, Doc, Example, Exit, Failure, Group, Outcome, Spec};
use crate::frame::usage_error::quote;
use crate::frame::worker::{LeafEvidence, LeafWork, Start, WorkerPlan};
use crate::runview::progress::Progress;
use crate::runview::{self, Picked, record};
use crate::selection::asked::Asked;
use crate::selection::step::{self, Step};
use clap::{Arg, ArgAction, ArgMatches, Command};
use fastgate_base::env::GUARD_ENV;
use fastgate_base::fs::claimed::Claimed as Folder;
use fastgate_diag::{Diagnostic, codes::cli::USAGE, codes::run as code};
use fastgate_exec::process::guard::Guard;
use fastgate_run::TargetStatus;
use fastgate_run::contract::{Filter, Slots};
use fastgate_run::recipes::{Blocks, Moment};
use fastgate_store::{Area, Home, ProjectId};
use fastgate_workspace::config::Loaded;
pub(super) mod audit;
mod disks;
mod execute;
pub(super) mod fail_fast;
mod machine;
pub(super) mod other_rust;
mod reuse;
pub(super) use machine::WidthWatch;
pub(crate) use machine::again::keyed_leaf;
pub(super) use machine::again::refusal;
pub(super) use machine::builds::recipe_budget;
pub(crate) use machine::lease_unit;
pub(super) use machine::{cap_clear, fault, sweep_after_worker, worker_unit};
pub(crate) mod per_file;
pub(super) use checkout::take as take_checkout;
pub(super) use machine::forecast::{Raise, Stopped, gate_disk_jobs, record_disk, used_all};
pub(super) use machine::last_round::Confirmation;
pub(crate) use reuse::Stands;
pub(super) use rung::{GateRun, Tests, gate_request, width as gate_width};
mod checkout;
mod rung;
pub(crate) mod session_environment;
mod slots;
use fastgate_run::session::{self, Report, Request};
use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use fastgate_exec::isolation::host::HOLDS_WRITE_CAP;

/// The failing examples every host shows; a host that holds no write cap adds its refusal.
const FAILING: [Example; 4] = [
    Example {
        run: "fastgate run no-such-check",
        does: "Exit 2: no check has that name",
    },
    Example {
        run: "fastgate run --only tets",
        does: "Exit 2: the kinds are `lint`, `types`, `tests` and `checks`",
    },
    Example {
        run: "fastgate run api.unit --filter no-such-case",
        does: "Exit 2: no case name holds that text; the closest names are listed",
    },
    Example {
        run: "fastgate run --exact 3f0c9e1d2b7a4c58e6f1a09b8d7c6e5f4a3b2c1d --all --no-cache --events --max-threads 4 --max-memory 8GiB",
        does: "Exit 3: the checkout is not exactly that commit, or holds uncommitted files. Else it runs everything fresh within these limits, also what has `when: asked`, and streams JSON Lines",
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
                run: "fastgate run",
                does: "Check the whole project: lint, types, tests, then its own checks. What did not change answers from its last pass",
            },
            Example {
                run: "fastgate run --delta main --only lint,types --config .fastgate/fastgate.yaml --case-limit 1m --limit 30m --set checks.fail-fast=false --cache --agent --headless --log ~/.fastgate/logs/run.log",
                does: "Lint and type check only what the changes since main reach, uncommitted ones included. Headless mode sends the output to the managed log.",
            },
            Example {
                run: if HOLDS_WRITE_CAP {
                    "fastgate run api.unit --dir . --no-fail-fast --case tests/test_items.py::test_total --max-output 20 --agent --why --write-cap 1073741824"
                } else {
                    "fastgate run api.unit --dir . --no-fail-fast --case tests/test_items.py::test_total --max-output 20 --agent --why"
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
                FAILING[3],
                Example {
                    run: "fastgate run api.unit --write-cap 1073741824",
                    does: "Exit 3: write caps are unsupported on this platform",
                },
            ]
        },
        related: &[
            "plan",
            "why --help",
            "last",
            "merge --help",
            "check",
            "inspect",
        ],
        exit_codes: &[
            (
                0,
                "every check passed, possibly with a warning, or there was nothing to check",
            ),
            (
                1,
                "a check failed, a case timed out, a build failed, a package has a vulnerability \
                 that `vulnerabilities.fail-on` calls red, or `fastgate inspect` failed",
            ),
            (
                2,
                "an invalid command line, a config error, an unknown check, or a --filter or --case that matches no case",
            ),
            (
                3,
                "a check could not run, so there is no pass: a case has no result, a report is missing, a tool is not there or a file changed meanwhile",
            ),
            (130, "the run was interrupted"),
        ],
        schema: Some(include_str!("../../../../../schemas/commands/run.json")),
        env: None,
    }],
    env: RUN_VARS,
};

/// The config's variables and the guard's.
pub(super) const RUN_VARS: &[EnvVar] = &[
    HOME_VAR,
    CONFIG_VAR,
    CONFIG_DIR_VAR,
    CASE_LIMIT_VAR,
    LIMIT_VAR,
    GRAPH_VAR,
    EnvVar {
        name: GUARD_ENV,
        meaning: "the memory guard: `required`, or `off` on a machine with no user systemd, such as CI",
        default: Some("required"),
    },
];

fn command() -> Command {
    Command::new("run")
        .about("Check the whole project, or the part that you name")
        .long_about(
            "Check the whole project: lint, types, tests, then the project's own checks. A check \
             whose inputs did not change answers from its last pass, so the whole project costs what \
             changed. A red kind stops the later ones, unless `--no-fail-fast` or \
             `checks.fail-fast: false` says to go on. Name boundaries or checks, or use `--only` and \
             `--delta`, to run less. Such a run says in its last line what it did not check.\n\n\
             A full run gives no pass when a file changes while it runs, so that all of its checks \
             stand on the same files. A test over `case-limit` warns with FG6011 and can be reused. An \
             individual case timeout still stops a test at three times that limit. The results are \
             reconciled with the cases that the runner listed, so a case with no result is never a \
             pass. Each case's time goes into the home's store for `plan`, `times` and slowest-first \
             order. The full output of each check is in its log.",
        )
        .arg(
            Arg::new("targets")
                .value_name("BOUNDARY_OR_CHECK")
                .num_args(0..)
                .help("Run these checks, of any kind, or all those of these boundaries [default: every check but those with `when: asked`]"),
        )
        .arg(
            Arg::new("all")
                .long("all")
                .action(ArgAction::SetTrue)
                .conflicts_with_all(["targets", "changed"])
                .help("Run every check, also those with `when: asked`"),
        )
        .arg(step::only("Run only these kinds of check, such as `--only lint,types` [default: all four]"))
        .arg(
            Arg::new("changed")
                .long("delta")
                .visible_alias("changed")
                .value_name("REF")
                .help("Run only what the changes since the merge base of REF and HEAD reach, uncommitted ones included. `--delta HEAD` takes only the uncommitted ones [default: everything]"),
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
            .help("Add to --json how Go's own build cache is set for each Go check, and why"))
        .arg(fail_fast::arg(
            "Go on after a failure: every case and every kind runs to its end, also the tests after a red lint. The run still exits 1",
        ))
        .arg(
            exact::arg()
                .conflicts_with_all(CASE_FLAGS),
        )
        .args(limits::args().map(|arg| arg.conflicts_with_all(CASE_FLAGS)))
        .arg(
            Arg::new("write-cap")
                .long("write-cap")
                .value_name("BYTES")
                .value_parser(clap::value_parser!(u64))
                .help("Stop this Linux run of tests once measured writes exceed BYTES"),
        )
        .args(load_args())
        .arg(set_arg())
}

/// What picks cases of the tests.
const CASE_FLAGS: [&str; 2] = ["filter", "case"];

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
            .action(clap::ArgAction::Append)
            .help("Select cases by name or, with Bun, Jest, Vitest and pytest, by test file or folder (for example src/math or math/). Repeat for a union. An unmatched text is an error. Unchanged cases answer from their last pass, as without it; --no-cache runs them [default: every case]"),
        Arg::new("case")
            .long("case")
            .value_name("ID")
            .conflicts_with("filter")
            .help("Select the case with this whole ID. It answers from its last pass when nothing changed; --no-cache runs it [default: every case]"),
        Arg::new("max-output")
            .long("max-output")
            .value_name("LINES")
            .value_parser(clap::value_parser!(usize))
            .default_value("30")
            .help("The most lines of failures shown; the logs hold the rest"),
    ]
}

pub(crate) type Prepared = (Guard, Loaded);

/// The run's config, in the environment of its commands. The process that `starts` a run of tests
/// looks at the whole checkout next. With `--delta`, the comparison lists it instead, and a run of
/// several kinds lists it once it holds the checkout.
pub(crate) fn prepare(m: &ArgMatches, starts: bool) -> Result<Prepared, Failure> {
    let guard = Guard::from_env()?;
    let several = !["targets", "filter", "case"]
        .iter()
        .any(|id| m.contains_id(id))
        && !Step::chosen(m).iter().eq([&Step::Test]);
    let lists = starts && !several && !m.contains_id("changed");
    let load = match lists {
        true => session_environment::load_and_list,
        false => session_environment::load,
    };
    Ok((guard, load(m)?))
}

fn run(ctx: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    let prepared = ctx
        .run_config
        .expect("the frame prepared the run")
        .as_ref()
        .map_err(|failure| Failure(failure.0.clone()))?;
    let loaded = &prepared.1;
    let asked = Asked::of(m, loaded)?;
    if !in_order(ctx, m, &asked, loaded) {
        return execute::execute(ctx, m, prepared, asked);
    }
    if m.contains_id("write-cap") {
        let cause = "`--write-cap` counts the writes of tests alone, and this run checks more";
        let next = "add `--only tests`, or name a test";
        return Err(Diagnostic::error(&USAGE, cause).note(next).into());
    }
    ladder::run(ctx, m, &asked, loaded)
}

/// Whether the kinds of check run in their order under one grant, with the looks at the files
/// between them. Tests alone need none of it, and do not pay for it. A worker goes on with what its
/// starter began.
fn in_order(ctx: &Ctx, m: &ArgMatches, asked: &Asked, loaded: &Loaded) -> bool {
    match &ctx.run_worker {
        Some(plan) => matches!(plan, WorkerPlan::Gate { .. }),
        None => !asked.for_the_runner(loaded) || m.contains_id(exact::ARG) || limits::given(m),
    }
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
    crate::selection::boundaries::warnings(loaded, &picked.targets, tracked, || opened.repo())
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
    loaded: &Loaded,
    outcome: Outcome,
    timing: Option<record::Pending>,
) -> Outcome {
    if let Some(timing) = timing {
        if ctx.run_worker.is_some() {
            return outcome.job_timings(timing);
        }
        record::defer(ctx.live, home, project, loaded, vec![timing]);
    }
    outcome
}

/// `--log`.
pub(super) fn log_flag(m: &ArgMatches) -> Option<&std::path::Path> {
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
        if ctx.run_worker.is_none() {
            live.packages(super::vulnerabilities::Project::of(
                s.home,
                s.loaded,
                Some(s.project),
            ));
            live.daily(super::update::daily::start(live.draws(), s.home.root()));
        }
        show_run(ctx, s, true);
    }
}

/// A revised selection keeps the log that was opened before the wait.
fn show_run(ctx: &Ctx<'_>, s: Stream<'_>, open_log: bool) {
    if let Some(live) = ctx.live {
        live.run_id(s.run_id);
        live.remember(runview::explain::Retention::new(
            &s.loaded.root,
            s.project.clone(),
            s.picked,
            session::run_redactor(&s.loaded.config, s.filter),
        ));
        let log = if open_log {
            runview::log_place(
                s.loaded,
                s.home,
                s.project,
                s.run_id,
                s.log,
                live.headless(),
            )
        } else {
            None
        };
        let filter = s.filter.map(|f| session::kept_filter(&s.loaded.config, f));
        let filter = filter.map(|f| f.shown(str::to_owned));
        live.plan(crate::frame::events::Plan {
            limits: crate::frame::events::RunLimits::of(s.loaded),
            kinds: None,
            targets: runview::expected(
                (s.home, s.project),
                (&s.loaded.config, &s.picked.targets),
                filter.as_deref(),
            ),
            header: s.picked.header.clone(),
            log,
            theme: super::tui::settings::theme_of(live, s.home),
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
    let unnamed = files
        .is_empty()
        .then(|| unnamed_by_target(entries))
        .flatten();
    Some(StaleSharedBuild {
        change,
        files,
        unnamed,
    })
}

/// Why the targets name no file: the one reason when they all give it, else each target's own,
/// for the first three.
fn unnamed_by_target(
    entries: &[(String, fastgate_run::verdict_cache::StaleSharedBuild)],
) -> Option<String> {
    let reasons: Vec<_> = entries
        .iter()
        .filter_map(|(name, stale)| Some((name, stale.unnamed.as_deref()?)))
        .collect();
    let (_, first) = reasons.first()?;
    if reasons.iter().all(|(_, why)| why == first) {
        return Some((*first).to_owned());
    }
    let each: Vec<_> = reasons
        .iter()
        .take(3)
        .map(|(name, why)| format!("for {name}, {why}"))
        .collect();
    let more = match reasons.len().saturating_sub(3) {
        0 => String::new(),
        n => format!("; {n} more"),
    };
    Some(format!("{}{more}", each.join("; ")))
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
    let (files, unnamed) = merged.map_or_else(Default::default, |s| (s.files, s.unnamed));
    let changed = match (files.is_empty(), unnamed) {
        (false, _) => format!(" ({})", files.join(", ")),
        (true, Some(why)) => format!(" (no file named: {why})"),
        (true, None) => " (no file named: no worker said which)".to_owned(),
    };
    let file_advice = "run again if you edited them; if a test writes them, write them somewhere else or list them in .fastignore only if no test reads them";
    let cause = match kind {
        SharedChange::Files => format!(
            "files changed while the run was going for {names}{changed}; the result is for the code before the change — {file_advice}"
        ),
        SharedChange::Folders => format!(
            "a name was made or removed while the run was going in a folder that {names} reads{changed}, though every file it reads stayed the same; the result stands, and no pass was stored — if a build makes that name, the next run stores the pass"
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

/// The pass that a leaf's worker leaves to its coordinator, and the shared build it found stale.
type Found = (
    Option<fastgate_run::verdict_cache::DeferredPass>,
    Option<fastgate_run::verdict_cache::StaleSharedBuild>,
);

/// `outcome` with the evidence a worker's report gives for its leaf: the whole target in
/// `report`, or its `part`.
fn leaf_evidence(
    outcome: Outcome,
    part: Option<&str>,
    report: &Report,
    (deferred, stale_shared_build): Found,
) -> Outcome {
    let [target] = report.targets.as_slice() else {
        return outcome;
    };
    let reason = match target.parts.as_slice() {
        [session::PartReport::Result { reason, .. }] => *reason,
        // No failed case row exists for an empty suite. Without the reason
        // the coordinator would infer a build failure and stop its peers.
        [] if target.status == TargetStatus::NoTests && !target.filter_missed => {
            Some(session::StopReason::CaseFailure)
        }
        _ => None,
    };
    outcome.job_evidence(LeafEvidence {
        reason,
        deferred,
        filter_missed: target.filter_missed,
        unmatched: target.unmatched.clone(),
        cases: part.map_or_else(Vec::new, |_| record::case_rows(report)),
        listed: part.map_or_else(Vec::new, |_| crate::runview::listed::of(report)),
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
    retryable: bool,
    work: machine::Work<'a>,
    home: &'a Home,
    run_dir: &'a Folder,
    invocation_folder: &'a Folder,
    scratch: &'a fastgate_exec::scratch::Scratch,
    machine: &'a machine::Reserved,
    job: Option<&'a crate::frame::TargetJob>,
    /// What this process was handed for its leaf, when it is the worker of one.
    leaf: Option<&'a LeafWork>,
    args: &'a ArgMatches,
    /// Whether the run reuses nothing.
    fresh: bool,
}

impl Started<'_> {
    /// The threads that the coordinator took for the leaf of this worker. Those of a Rust target are
    /// not among them, because each of its cases takes its own.
    fn slots(&self) -> Option<slots::Held<'_>> {
        let job = self.job?;
        self.leaf.filter(|leaf| leaf.build.is_none())?;
        let run = self.work.loaded.config.runs.get(job.leaf())?;
        let place = fastgate_queue::run_table::Place {
            run: self.invocation_folder,
            memory: self.scratch.memory(),
        };
        let own = (job.run.as_str(), job.threads);
        let each = crate::languages::case_bytes(run);
        Some(slots::Held::new(own, (place, job.allowance), each))
    }

    /// The notes of the whole run that this process works for.
    fn open_ends(&self) -> super::open_ends::OpenEnds<'_> {
        let whole = self.job.map(|job| job.coordinator.run.as_str());
        super::open_ends::OpenEnds {
            home: self.home,
            project: self.work.project,
            lease: self.machine.lease().run().as_str(),
            run: whole.unwrap_or(self.work.run_id),
        }
    }
}

type TargetResults = (
    Report,
    Option<record::Pending>,
    fastgate_run::verdict_cache::Finished,
);

/// Runs the picked targets, on at most `most` threads, and keeps the run in the store. The
/// slow-first order only saves time, and the store only serves later runs, so a history that cannot
/// be read or written is a warning, and the run goes on.
fn targets(
    run: &Started<'_>,
    most: u32,
    guard: Guard,
    progress: &mut Progress,
    diags: &mut Vec<Diagnostic>,
) -> Result<TargetResults, Failure> {
    let work = &run.work;
    let allowance = run.machine.allowance();
    // Without a coordinator the targets run one at a time, each with the whole run.
    let alone = || fastgate_lang_rust::jobs::Funding {
        member: work.run_id.to_owned(),
        width: most,
        // It may lose what it gets later, or get it only once its cases are told.
        part: run.machine.width(),
        place: 0,
        alone: true,
        allowance,
    };
    let funding = match run.job {
        Some(job) => run.leaf.and_then(|leaf| leaf.funding(job)),
        None => Some(alone()),
    };
    let running = crate::languages::Running {
        shared: run.leaf.and_then(|leaf| leaf.shared.as_ref()),
        fresh: run.fresh,
        only_go_source: work.picked.only_go_source,
        funding,
        lease: run.machine.lease(),
        teller: run.machine.teller(),
    };
    let project = (work.loaded, run.home, work.project);
    let placement = Some(run.machine.build_cache());
    crate::languages::of_project_placed(project, Some(running), placement, |languages| {
        run_targets(run, guard, progress, diags, languages)
    })
}

fn run_targets(
    run: &Started<'_>,
    guard: Guard,
    progress: &mut Progress,
    diags: &mut Vec<Diagnostic>,
    languages: &fastgate_run::language::Languages<'_>,
) -> Result<TargetResults, Failure> {
    let work = &run.work;
    let (picked, filter) = (work.picked, work.filter);
    // Rust targets of one group share one Cargo build, chosen from the whole run's selection. A
    // reused pass is keyed by that plan, so the verdict cache reads the planned config too.
    let keyed = run.keyed(languages);
    let config = &keyed.planned.config;
    let decisions = |look: bool| look.then(|| keyed.verdicts(run.args)).flatten();
    let targets = config.graph.in_turn(&picked.targets);
    let mut verdicts = decisions(work.reuse.is_some());
    let audit = reuse::audit(run.args);
    if let Some(verdicts) = verdicts.as_mut().filter(|_| audit.is_some()) {
        verdicts.audit_reads();
        verdicts.audit_recipes(&targets);
    }
    // The coordinator of a leaf's worker made them for the whole run.
    let made = match run.job {
        Some(_) => Vec::new(),
        None => run.make_recipes(progress, verdicts.as_mut().filter(|_| audit.is_some()))?,
    };
    diags.extend(super::recipes::unkept(&made));
    let warn = |d: Box<Diagnostic>| Diagnostic {
        severity: fastgate_diag::Severity::Warning,
        ..*d
    };
    let keys = run.home.case_keys().map_err(|d| diags.push(warn(d))).ok();
    let priorities = runview::order::priorities(
        run.home,
        (work.project, &work.loaded.root),
        &picked.targets,
        keys.as_ref(),
    )
    .unwrap_or_else(|d| {
        diags.push(warn(d));
        Default::default()
    });
    let hears = progress.hears();
    let progress = std::cell::RefCell::new(progress);
    let close = || progress.borrow_mut().case_failed();

    let leaf = run.leaf;
    let file_cases = per_file::for_run(work.loaded, &picked.targets, run.job)
        .map_err(|why| Diagnostic::error(&code::CANNOT_START, why))?;
    let mark = |names: &[&str], mark| keyed.mark(run, names, mark);
    let builds = run.machine.build_cache();
    let store = (run.home, work.project);
    let blocks = Blocks::open(work.loaded, store, languages);
    let looked = Moment::default();
    let slots = run.slots();
    // A worker's ID names its job alone. Its coordinator's ID names the whole run.
    let invocation = run
        .job
        .map_or(work.run_id, |job| job.coordinator.run.as_str());
    let lazy_reds = if verdicts.is_none() && reuse::audit(run.args).is_none() {
        work.checkout.repo().ok().and_then(|repo| {
            let common_git_dir = repo.common_dir().ok()?;
            let home = run.home.clone();
            let project = work.project.clone();
            let prefix = repo.prefix.clone();
            let invocation = invocation.to_owned();
            Some(move |target: &str| {
                fastgate_run::verdict_cache::lazy_program_reds(
                    home.clone(),
                    project.clone(),
                    common_git_dir.clone(),
                    prefix.clone(),
                    invocation.clone(),
                    target.to_owned(),
                )
            })
        })
    } else {
        None
    };
    let req = Request {
        root: &work.loaded.root,
        config,
        targets: &targets,
        part: run.job.and_then(|job| job.part.as_ref()),
        file_cases: Some(&file_cases),
        scoped: &keyed.scoped,
        languages,
        dir: run.run_dir,
        invocation_folder: run.invocation_folder,
        run_id: work.run_id,
        invocation,
        filter,
        redactor: session::run_redactor(&work.loaded.config, filter),
        priorities: &priorities,
        changed: &picked.changed,
        machine: run.machine,
        case_key: &|id| keys.as_ref().map(|keys| keys.for_case(id)),
        scratch: run.scratch,
        build_cache: &builds,
        guard,
        fail_fast: work.fail_fast,
        close_on_failure: leaf.map(|_| &close as &dyn Fn() -> fastgate_diag::Result<()>),
        mark: &mark,
        program_reds: lazy_reds
            .as_ref()
            .map(|f| f as &(dyn Fn(&str) -> fastgate_run::contract::ProgramReds + Sync)),
        queue_job: run.job.is_some(),
        shares_passes: leaf.is_some_and(|leaf| leaf.shares_passes),
        slots: slots.as_ref().map(|slots| slots as &dyn Slots),
        hears: &hears,
        recipes: blocks.as_ref().map(|blocks| (blocks, &looked)),
    };
    if let Some(verdicts) = &mut verdicts {
        verdicts.tells_tools(progress.borrow().tools());
    }
    if let (Some(verdicts), Some(answered)) = (verdicts.as_mut(), work.answered) {
        verdicts.goes_on_from(answered);
    }
    if let Some(verdicts) = verdicts.as_mut()
        && let (Some(job), Some(leaf)) = (run.job, leaf)
    {
        apply_leaf_handoff(verdicts, job, leaf);
    }
    let mut report = session::run(
        &req,
        &mut |e| progress.borrow_mut().event(e),
        verdicts.as_mut(),
    )?;
    report.steps.splice(0..0, made);
    // Every target here has ended, so a cap hit counted after this read cannot have reached one.
    let mut finished = verdicts.map_or_else(Default::default, |verdicts| {
        let clear = cap_clear(run.machine.lease()).and_then(|()| no_memory_kill(&report));
        verdicts.finish(&report, clear)
    });
    diags.append(&mut finished.wrong);
    diags.extend(keyed.said());
    // A worker runs one leaf, so only the coordinator sees whether another target took a text.
    // One that none took is an error of the command line and says nothing against the passes.
    if let (None, Some(filter)) = (run.job, filter) {
        let show = session::run_redactor(config, Some(filter));
        let missed = report.missed_texts(filter, |text| show.apply(text));
        report.diagnostics.extend(missed);
    }
    if let Some(folder) = audit {
        audit::leave(folder, &finished.audits)?;
    }
    let in_ram = |target: &session::TargetReport| target.build_placement.name() == "ram";
    if let Some(cache) = run.machine.claimed_builds() {
        let passed = report
            .targets
            .iter()
            .any(in_ram)
            .then(|| report.exit() == 0);
        diags.extend(machine::builds::settle(run.machine.lease(), cache, passed));
    }
    let empty = Default::default();
    let answered = work.answered.unwrap_or(&empty);
    machine::look::merge(
        answered,
        work.selection,
        run.run_dir,
        (&mut report, &mut finished.notes),
    )?;
    if run.job.is_none() {
        let place = (work.loaded.root.as_path(), config, languages);
        let since = machine::again::since(Some(answered), work.run_id);
        let look = |leaves: Vec<String>| {
            let env = run.machine.lease().env();
            let lease = (env.as_slice(), Stands::Inside);
            let open = || decisions(work.reuse.is_some());
            if machine::again::carried(answered, &leaves)
                && machine::again::confirm(&leaves, lease, place, open(), answered)
            {
                return BTreeMap::new();
            }
            machine::again::moved(leaves, lease, place, (open(), since))
        };
        let found = (&mut report, &mut finished.notes);
        machine::again::check(work.loaded, found, work.waited_with_answers(), look);
    }

    let timing = if req.part.is_some() || keys.is_none() {
        None
    } else {
        Some(timing_row(
            work.run_id,
            (work.commit, work.started),
            &report,
            picked,
        ))
    };
    Ok((report, timing, finished))
}

impl Started<'_> {
    /// Where the run finds and keeps its passes, by the Cargo plan of its whole selection.
    fn keyed<'a>(
        &'a self,
        languages: &'a fastgate_run::language::Languages<'a>,
    ) -> reuse::Keyed<'a> {
        let selection = self.job.map_or(self.work.selection, |job| &job.selection);
        let place = (self.home, self.run_dir);
        self.work.keyed(place, selection, languages)
    }

    /// Runs what the recipes behind the picked targets must make first.
    fn make_recipes(
        &self,
        progress: &mut Progress,
        auditing: Option<&mut fastgate_run::verdict_cache::Run<'_>>,
    ) -> Result<Vec<session::StepReport>, Failure> {
        let work = &self.work;
        let redactor = session::run_redactor(&work.loaded.config, work.filter);
        let kitchen = super::recipes::Kitchen {
            retryable: self.retryable && auditing.is_none(),
            loaded: work.loaded,
            home: self.home,
            project: work.project,
            lease: self.machine.lease(),
            dir: Some(self.run_dir),
            redactor: &redactor,
            fresh: self.fresh || auditing.is_some(),
            stopped: &|| false,
            threads: match auditing.is_some() {
                true => 1,
                false => self.machine.lease().threads(),
            },
        };
        let progress = std::cell::RefCell::new(progress);
        let targets = work.picked.targets.iter().map(String::as_str);
        let tells = |name: &str, told| {
            let Some(passed) = super::recipes::shown(told) else {
                return;
            };
            progress
                .borrow_mut()
                .event(fastgate_run::driver::Event::Step(name, passed));
        };
        let made = match auditing {
            Some(verdicts) => {
                let mut watch = |starts: bool| match starts {
                    true => verdicts.step_starts(),
                    false => verdicts.step_ends(),
                };
                kitchen.make_watching(targets, &tells, Some(&mut watch))?
            }
            None => kitchen.make(targets, &tells)?,
        };
        Ok(made.steps)
    }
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
    let asked = m.get_one::<usize>("max-output");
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

/// The filter the command line gives: each `--filter` text, or one `--case`.
fn filter_of(m: &ArgMatches) -> Option<Filter> {
    let texts = m
        .get_many::<String>("filter")
        .into_iter()
        .flatten()
        .cloned();
    Filter::holds(texts.collect()).or_else(|| {
        let id = m.get_one::<String>("case")?;
        Some(Filter::Case(fastgate_run::CaseId(id.clone())))
    })
}

/// Why no pass of the run may be stored, if one of its targets or recipes says a process was killed
/// for memory: a test can pass with a killed child, and the kill a worker of the run saw is in its
/// target's faults, or its recipe's reason, even after the unit it saw it in is gone.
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
        .filter_map(|step| Some(("recipe", &step.name, step.why.as_ref()?)));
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
pub(super) fn rerun_of(m: &ArgMatches) -> String {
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
pub(super) fn run_dir(home: &Home, project: &ProjectId, run_id: &str) -> Result<Folder, Failure> {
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
    let crate::frame::LogDirectory(identity) = worker.logs;
    let root = Folder::reopen_claim(&runs.join(worker.coordinator.run.as_str()), identity)?;
    let Some(part) = &worker.part else {
        return Ok((root, None));
    };
    let child = root.claim_child(&format!("part-{run_id}-{part}"))?;
    Ok((child, Some(root)))
}

/// A run ID no other run takes: the start time in milliseconds and this process's ID. Nothing reads
/// the time back out of it.
fn new_run_id(started: SystemTime) -> String {
    let ms = started
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    format!("{ms}-{}", std::process::id())
}

/// Reads and verifies the coordinator's pre-run `cargo metadata` answers. Checks regular-file type
/// and byte cap before reading so a large or special file is never pulled into memory. Any missing
/// file, size/digest mismatch or malformed JSON returns `None` so the worker asks Cargo itself.
fn load_shared_metadata(
    meta_ref: &fastgate_run::verdict_cache::SealedFile,
) -> Option<fastgate_run::verdict_cache::SharedMetadata> {
    let bytes = meta_ref.read(fastgate_run::verdict_cache::SharedMetadata::MAX_BYTES)?;
    serde_json::from_slice(&bytes).ok()
}

fn load_before_handoff(
    handoff_ref: &fastgate_run::verdict_cache::SealedFile,
) -> Option<fastgate_run::verdict_cache::BeforeHandoff> {
    let bytes = handoff_ref.read(fastgate_run::verdict_cache::BeforeHandoff::MAX_BYTES)?;
    fastgate_run::verdict_cache::BeforeHandoff::from_bytes(&bytes)
}

fn apply_leaf_handoff<'a>(
    verdicts: &mut fastgate_run::verdict_cache::Run<'a>,
    job: &'a crate::frame::TargetJob,
    leaf: &LeafWork,
) {
    verdicts.part_of(job.coordinator.run.as_str());
    if leaf.sample {
        verdicts.sample_every_match();
    }
    Start::tell(leaf.start.as_ref(), job.leaf(), verdicts);
    verdicts.waited_before(&leaf.waited);
    verdicts.beside_recipes(&leaf.beside);
    if let Some(metadata) = leaf.shared_metadata.as_ref().and_then(load_shared_metadata) {
        verdicts.with_shared_metadata(metadata);
    }
    if let Some(handoff) = leaf.before_handoff.as_ref().and_then(load_before_handoff) {
        verdicts.with_before_handoff(handoff);
    }
    if let Some(listing) = leaf.watch_listing.as_ref() {
        verdicts.with_watch_listing_file(listing.clone());
    }
}

#[cfg(test)]
mod tests {
    use fastgate_run::verdict_cache::{SharedChange, StaleSharedBuild};

    fn stale(files: &[&str], unnamed: Option<&str>) -> StaleSharedBuild {
        StaleSharedBuild {
            change: SharedChange::Files,
            files: files.iter().map(|f| (*f).to_owned()).collect(),
            unnamed: unnamed.map(str::to_owned),
        }
    }

    fn warning(targets: &[(&str, StaleSharedBuild)]) -> String {
        let targets: Vec<_> = targets
            .iter()
            .map(|(n, s)| ((*n).to_owned(), s.clone()))
            .collect();
        super::stale_shared_warning(&targets).cause
    }

    #[test]
    fn fg6034_names_a_changed_file_any_target_names() {
        let said = warning(&[
            ("api", stale(&[], Some("protected"))),
            ("web", stale(&["a.rs"], None)),
        ]);
        assert!(said.contains("for api, web (a.rs);"), "{said}");
    }

    #[test]
    fn fg6034_gives_the_shared_reason_once() {
        let why = "no path of its key written after the run started was identified";
        let said = warning(&[
            ("api", stale(&[], Some(why))),
            ("web", stale(&[], Some(why))),
        ]);
        assert!(
            said.contains(&format!("for api, web (no file named: {why});")),
            "{said}"
        );
    }

    #[test]
    fn fg6034_keeps_each_targets_own_reason_when_they_differ() {
        let (a, b) = (
            "the names of the changed paths are protected",
            "no path was identified",
        );
        let said = warning(&[("api", stale(&[], Some(a))), ("web", stale(&[], Some(b)))]);
        assert!(
            said.contains(&format!("(no file named: for api, {a}; for web, {b});")),
            "{said}"
        );
    }

    #[test]
    fn run_lists_only_the_config_variables_and_the_guard() {
        let names: Vec<_> = super::RUN_VARS.iter().map(|v| v.name).collect();
        let config = crate::commands::load_args::CONFIG_VARS;
        assert_eq!(names.len(), config.len() + 1);
        assert!(names.contains(&super::GUARD_ENV));
        for v in config {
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

#[cfg(test)]
mod disk_paths_tests {
    use super::*;
    use fastgate_workspace::config::{Find, LoadOptions, load};

    #[test]
    fn a_recipe_behind_a_check_adds_what_it_writes() {
        let checkout = tempfile::tempdir().expect("project");
        let config = checkout.path().join(".fastgate");
        for (path, text) in [
            ("fastgate.yaml", ""),
            (
                "recipes/seed.yaml",
                "run: ['true']\nreads: []\nwrites: [seeds/first]\n",
            ),
            (
                "recipes/prep.yaml",
                "run: ['true']\nreads: []\nwrites: [made/output]\nrecipes: [seed]\n",
            ),
            (
                "boundaries/app.yaml",
                "paths: ['**']\ncustom:\n  main: { type: test, reads: [], run: ['true'], \
                 recipes: [prep] }\n",
            ),
        ] {
            let path = config.join(path);
            std::fs::create_dir_all(path.parent().expect("a folder")).expect("a folder");
            std::fs::write(path, text).expect("project input");
        }
        let file = Find::File(config.join("fastgate.yaml"));
        let project = load(&LoadOptions::files_only(file)).expect("project loaded");
        let output = disks::selection(&project, &["app.main".into()]).expect("disk paths");
        for path in ["seeds/first", "made/output", ""] {
            assert!(output.contains(&project.root.join(path)), "{path}");
        }
    }
}
