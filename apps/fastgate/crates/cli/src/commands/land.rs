//! Admit a landing, then let the detached worker own its entire lifecycle.

mod capture;
mod exact;
mod launch;
pub(super) mod parity_admission;
mod postsubmit;
mod preflight;
pub(super) mod presubmit;
mod worker;

use crate::frame::spec::{Ctx, Doc, Example, Exit, Failure, Group, Outcome, Spec};
use clap::{Arg, ArgAction, ArgGroup, ArgMatches, Command, value_parser};
use fastgate_diag::{Diagnostic, codes::run::CANNOT_START};
use fastgate_home::Home;
use fastgate_queue::landing::{
    Id, Job, LandingQueue, PostsubmitState, Receipt, Request, State, Verdict,
};
use serde_json::json;
use std::ffi::OsString;
use std::process::ExitCode;
use std::time::{Duration, Instant};

const WINDOW: &str = "FASTGATE_POSTSUBMIT_WINDOW";

pub const SPEC: Spec = Spec {
    name: "land",
    group: Group::Setup,
    command,
    run,
    docs: &[
        Doc {
            path: "land",
            schema: Some(include_str!("../../../../schemas/commands/land.json")),
            examples: &[
                Example {
                    run: "fastgate land topic --wait --prepare",
                    does: "Prepare evidence for this exact candidate without moving the default branch",
                },
                Example {
                    run: "fastgate land --help",
                    does: "Show syntax for queueing and waiting",
                },
            ],
            failing: &[
                Example {
                    run: "fastgate land",
                    does: "Exit 2: give a branch or a landing ID",
                },
                Example {
                    run: "fastgate land missing --minor=cli --major=volume",
                    does: "Exit 3: no worktree holds the named branch",
                },
                Example {
                    run: "fastgate land --wait-for 999 --postsubmit",
                    does: "Exit 3: that landing ID is unknown",
                },
            ],
            related: &["gate", "queue"],
            ..Doc::EMPTY
        },
        Doc {
            path: "land status",
            schema: Some(include_str!(
                "../../../../schemas/commands/land-status.json"
            )),
            examples: &[
                Example {
                    run: "fastgate land status",
                    does: "Read the last postsubmit-green commit for this repository",
                },
                Example {
                    run: "fastgate land status --json",
                    does: "Read the pushable commit and recent landing receipts",
                },
            ],
            failing: &[Example {
                run: "fastgate land status unexpected",
                does: "Exit 2: status takes no argument",
            }],
            related: &["queue", "status"],
            ..Doc::EMPTY
        },
    ],
    env: &[
        super::load_args::HOME_VAR,
        crate::frame::spec::EnvVar {
            name: WINDOW,
            meaning: "minimum time between grouped postsubmit starts",
            default: Some("20m"),
        },
    ],
};

fn command() -> Command {
    Command::new("land")
        .about("Queue a local branch for an exact-tree gate and fast-forward")
        .subcommand_negates_reqs(true)
        .group(ArgGroup::new("wait-mode").args(["wait", "wait-for"]))
        .subcommand(
            Command::new("status")
                .about("Show the last postsubmit-green default commit and recent landings"),
        )
        .arg(
            Arg::new("branch")
                .required_unless_present("wait-for")
                .help("Local branch in its own worktree"),
        )
        .arg(flag("wait", "Wait for this landing's verdict").requires("branch"))
        .arg(flag("prepare", "Prepare the exact merged tree's gate evidence").requires("branch"))
        .arg(
            flag("postsubmit", "Wait for the background check's verdict too")
                .requires("wait-mode")
                .conflicts_with("prepare"),
        )
        .arg(
            Arg::new("wait-for")
                .long("wait-for")
                .value_parser(value_parser!(Id))
                .conflicts_with("branch")
                .help("Wait for a previously queued landing ID"),
        )
        .arg(version_flag("minor"))
        .arg(version_flag("major"))
}

fn flag(name: &'static str, help: &'static str) -> Arg {
    Arg::new(name)
        .long(name)
        .action(ArgAction::SetTrue)
        .help(help)
}

fn version_flag(name: &'static str) -> Arg {
    Arg::new(name)
        .long(name)
        .value_name("PART")
        .num_args(0..=1)
        .require_equals(true)
        .default_missing_value("")
        .action(ArgAction::Append)
        .requires("branch")
        .help(format!("Raise a part's {name} version"))
}

fn run(_: &Ctx, args: &ArgMatches) -> Result<Outcome, Failure> {
    let home = Home::open(&fastgate_home::locate()?)?;
    let queue = LandingQueue::open(&home)?;
    if args.subcommand_name() == Some("status") {
        return status(&queue).map_err(Into::into);
    }
    postsubmit::window()?;
    if let Some(id) = args.get_one::<Id>("wait-for") {
        wake(&queue, home.root(), *id, args.get_flag("postsubmit"))?;
        return wait(&queue, home.root(), *id, args.get_flag("postsubmit")).map_err(Into::into);
    }
    let branch = args.get_one::<String>("branch").expect("required by clap");
    let job = submit(&queue, &home, branch, args)?;
    if args.get_flag("wait") {
        return wait(&queue, home.root(), job.id, args.get_flag("postsubmit")).map_err(Into::into);
    }
    Ok(Outcome::new()
        .text(format!("Queued landing {} for {}\n", job.id, branch))
        .field("event", "landing-queued")
        .field("id", job.id.to_string())
        .field("branch", branch))
}

fn submit(
    queue: &LandingQueue,
    home: &Home,
    branch: &str,
    args: &ArgMatches,
) -> fastgate_diag::Result<Job> {
    let from = std::env::current_dir().map_err(io_fault)?;
    queue.submit(|ahead| {
        let draft = preflight::discover(&from, branch)?;
        let peers = ahead
            .iter()
            .filter(|job| job.request.repository == draft.repo);
        if peers.clone().any(|job| job.request.branch == branch) {
            return Err(fault(format!("{branch} already has a landing request")));
        }
        preflight::check_queue(
            &draft,
            branch,
            peers
                .filter(|job| !job.request.prepare)
                .map(|job| (job.request.branch.as_str(), job.request.head.as_str())),
        )?;
        launch::start(home.root(), launch::WORKER).map_err(io_fault)?;
        Ok(Request {
            repository: draft.repo,
            worktree: draft.slot,
            default_branch: draft.default,
            branch: branch.to_owned(),
            base: draft.base,
            head: draft.head,
            version_args: version_args(args),
            prepare: args.get_flag("prepare"),
        })
    })
}

fn status(queue: &LandingQueue) -> fastgate_diag::Result<Outcome> {
    let from = std::env::current_dir().map_err(io_fault)?;
    let worktrees = fastgate_git::Worktree::list(&from)?;
    let root = worktrees
        .first()
        .ok_or_else(|| fault("no main checkout"))?
        .path
        .canonicalize()
        .map_err(io_fault)?;
    let (pushable, recent) = queue.status(&root)?;
    if let Some(commit) = &pushable {
        let branch = preflight::default_branch(&root)?;
        worker::git::require_ancestor(&root, commit, &format!("refs/heads/{branch}"))?;
    }
    let now_ms = fastgate_queue::model::now_ms();
    let landings = recent
        .iter()
        .map(|state| status_landing(state, now_ms))
        .collect::<fastgate_diag::Result<Vec<_>>>()?;
    Ok(Outcome::new()
        .text(format!(
            "Postsubmit-green commit {}\n",
            pushable.as_deref().unwrap_or("unknown")
        ))
        .field("pushable", pushable)
        .field("landings", landings))
}

fn status_landing(state: &State, now_ms: u64) -> fastgate_diag::Result<serde_json::Value> {
    let mut doc = serde_json::to_value(state).map_err(|why| fault(why.to_string()))?;
    if let State::Finished(receipt) = state
        && let Some(timing) = receipt.deferral()
    {
        let elapsed = now_ms.saturating_sub(timing.since_ms);
        doc["value"]["postsubmit"]["state"] = json!("deferred");
        doc["value"]["batch"]["deferral"]["elapsed_ms"] = json!(elapsed);
    }
    Ok(doc)
}

fn wake(
    queue: &LandingQueue,
    home: &std::path::Path,
    id: Id,
    postsubmit: bool,
) -> fastgate_diag::Result<()> {
    match queue.lookup(id)? {
        State::Queued(_) | State::Running(_) | State::Promoting(_, _) => {
            launch::start(home, launch::WORKER).map_err(io_fault)
        }
        State::Finished(receipt)
            if postsubmit
                && (receipt.postsubmit.outstanding()
                    || matches!(receipt.postsubmit, PostsubmitState::Retry(_)))
                && !queue.worker_alive(true)? =>
        {
            launch::start(home, launch::POSTSUBMIT).map_err(io_fault)
        }
        State::Finished(_) => Ok(()),
    }
}

fn version_args(args: &ArgMatches) -> Vec<String> {
    ["minor", "major"]
        .into_iter()
        .flat_map(|flag| {
            args.get_many::<String>(flag)
                .into_iter()
                .flatten()
                .map(move |part| {
                    if part.is_empty() {
                        format!("--{flag}")
                    } else {
                        format!("--{flag}={part}")
                    }
                })
        })
        .collect()
}

fn wait(
    queue: &LandingQueue,
    home: &std::path::Path,
    id: Id,
    postsubmit: bool,
) -> fastgate_diag::Result<Outcome> {
    let mut next_probe = Instant::now() + Duration::from_secs(1);
    let mut restarted = [false; 2];
    loop {
        let checking = match queue.lookup(id)? {
            State::Finished(receipt)
                if !postsubmit
                    || (!receipt.postsubmit.outstanding() && receipt.deferral().is_none()) =>
            {
                return Ok(document(&receipt, postsubmit));
            }
            State::Finished(_) => true,
            _ => false,
        };
        if Instant::now() >= next_probe {
            keep_waiting(queue, home, checking, &mut restarted[usize::from(checking)])?;
            next_probe = Instant::now() + Duration::from_secs(1);
        }
        std::thread::sleep(Duration::from_millis(75));
    }
}

fn keep_waiting(
    queue: &LandingQueue,
    home: &std::path::Path,
    postsubmit: bool,
    restarted: &mut bool,
) -> fastgate_diag::Result<()> {
    if queue.worker_alive(postsubmit)? {
        return Ok(());
    }
    if *restarted {
        return Err(fault(
            "the landing worker stopped again before saving a verdict",
        ));
    }
    *restarted = true;
    let worker = if postsubmit {
        launch::POSTSUBMIT
    } else {
        launch::WORKER
    };
    launch::start(home, worker).map_err(io_fault)
}

fn document(receipt: &Receipt, postsubmit: bool) -> Outcome {
    let verdict = receipt.outcome.verdict;
    let mut exit = match verdict {
        Verdict::Landed | Verdict::Prepared => Exit::Passed,
        Verdict::Red => Exit::Failed,
        Verdict::CouldNotRun => Exit::CouldNotRun,
    };
    if postsubmit && let Some(result) = receipt.postsubmit.result() {
        use fastgate_queue::landing::PostsubmitVerdict;
        exit = match result.verdict {
            PostsubmitVerdict::Passed => Exit::Passed,
            PostsubmitVerdict::Red => Exit::Failed,
            PostsubmitVerdict::CouldNotRun => Exit::CouldNotRun,
        };
    }
    let shown = if postsubmit && let Some(result) = receipt.postsubmit.result() {
        json!(result.verdict)
    } else {
        json!(verdict)
    };
    let label = shown.as_str().unwrap_or("could-not-run");
    let note = if postsubmit {
        receipt
            .batch
            .as_ref()
            .and_then(|batch| batch.reason.as_deref())
    } else {
        receipt.outcome.reason.as_deref()
    }
    .unwrap_or("");
    let (kind, log) = receipt
        .postsubmit
        .result()
        .filter(|_| postsubmit)
        .map_or(("Landing", &receipt.log), |result| {
            ("Postsubmit", &result.log)
        });
    let outcome = Outcome::new()
        .exit(exit)
        .text(format!(
            "{kind} {} {label} {note}\nLog {}\n",
            receipt.job.id,
            log.display()
        ))
        .field(
            "event",
            if postsubmit {
                "postsubmit-finished"
            } else {
                "landing-finished"
            },
        )
        .field("id", receipt.job.id.to_string())
        .field("verdict", shown)
        .field("new_main", &receipt.outcome.new_main)
        .field("receipt", receipt);
    let where_ = if postsubmit { "postsubmit" } else { "landing" };
    match exit {
        Exit::Failed => outcome.diagnostic(Diagnostic::error(
            &fastgate_diag::codes::queue::COMMAND_FAILED,
            format!("{where_} {} is red. See {}", receipt.job.id, log.display()),
        )),
        Exit::CouldNotRun => outcome.diagnostic(*fault(format!(
            "{where_} {} could not run. {note}",
            receipt.job.id
        ))),
        _ => outcome,
    }
}

pub(crate) fn dispatch(args: &[OsString]) -> Option<ExitCode> {
    let result = match args.first()?.to_str()? {
        launch::WORKER => worker::drain(),
        launch::POSTSUBMIT => postsubmit::drain(),
        postsubmit::CONFIGURED_WORKER => {
            postsubmit::dispatch_configured(&args[1..]).inspect_err(|why| {
                crate::frame::emit::write_diagnostic(why);
            })
        }
        _ => return None,
    };
    Some(if result.is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(3)
    })
}

pub(super) fn fault(cause: impl Into<String>) -> Box<Diagnostic> {
    Diagnostic::error(&CANNOT_START, cause).into()
}

fn io_fault(error: std::io::Error) -> Box<Diagnostic> {
    fault(error.to_string())
}
