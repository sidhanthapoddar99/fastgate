//! Idle background checks with no foreground result or receipt.

mod admission;
mod service;
mod watch;
pub(super) mod work;

use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use clap::{ArgMatches, Command};
use fastgate_diag::{Diagnostic, codes::run::CANNOT_START};
use fastgate_home::Home;
use fastgate_queue::Lease;
use serde::{Deserialize, Serialize};
use std::{
    io::{self, Read, Write},
    process::ExitCode,
};

const WORKER: &str = "__pregate";
const MAX_JOB: usize = 64 * 1024;
const REQUEST: u8 = b'R';
const APPROVED: u8 = b'Y';
const STATUS_EXAMPLE: Example = Example {
    run: "fastgate pregate status",
    does: "Show whether idle pre-gating is enabled and its service is running",
};
const SERVE_EXAMPLE: Example = Example {
    run: "fastgate pregate serve",
    does: "Run the per-user idle service until stopped, when pre-gating is enabled",
};

pub const SPEC: Spec = Spec {
    name: "pregate",
    group: Group::Setup,
    command,
    run,
    docs: &[
        Doc {
            path: "pregate",
            examples: &[STATUS_EXAMPLE, SERVE_EXAMPLE],
            related: &["status", "queue"],
            ..Doc::EMPTY
        },
        Doc {
            path: "pregate status",
            examples: &[
                STATUS_EXAMPLE,
                Example {
                    run: "fastgate pregate status --json",
                    does: "Print the service state as a JSON document",
                },
            ],
            failing: &[Example {
                run: "FASTGATE_HOME= fastgate pregate status",
                does: "Exit 2: FASTGATE_HOME is set but empty",
            }],
            related: &["status", "queue"],
            schema: Some(include_str!(
                "../../../../schemas/commands/pregate-status.json"
            )),
            ..Doc::EMPTY
        },
        Doc {
            path: "pregate serve",
            examples: &[
                SERVE_EXAMPLE,
                Example {
                    run: "fastgate pregate serve --help",
                    does: "Show the service command's help without starting it",
                },
            ],
            failing: &[Example {
                run: "FASTGATE_HOME= fastgate pregate serve",
                does: "Exit 2: FASTGATE_HOME is set but empty",
            }],
            related: &["pregate status"],
            schema: Some(include_str!(
                "../../../../schemas/commands/pregate-serve.json"
            )),
            ..Doc::EMPTY
        },
    ],
    env: &[super::load_args::HOME_VAR],
};

fn command() -> Command {
    Command::new("pregate")
        .about("Watch opted-in checkouts and prepare verified passes while the queue is idle")
        .subcommand_required(true)
        .subcommand(Command::new("serve").about("Run the opt-in idle service in the foreground"))
        .subcommand(Command::new("status").about("Show whether the service is enabled and running"))
}

fn run(_: &Ctx, args: &ArgMatches) -> Result<Outcome, Failure> {
    match args.subcommand_name() {
        Some("serve") => service::serve(),
        Some("status") => service::status(),
        _ => Err(fault("choose pregate serve or pregate status").into()),
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) enum Job {
    Lint(String),
    Typecheck(String),
    Files(super::run::pregate::Job),
}

impl Job {
    fn name(&self) -> &str {
        match self {
            Self::Lint(name) | Self::Typecheck(name) => name,
            Self::Files(job) => &job.target,
        }
    }
}

pub(crate) fn dispatch() -> Option<ExitCode> {
    let mut args = std::env::args_os().skip(1);
    if args.next()? != WORKER {
        return None;
    }
    let result = args
        .next()
        .filter(|arg| arg.as_encoded_bytes().len() <= MAX_JOB && args.next().is_none())
        .and_then(|arg| serde_json::from_slice::<Job>(arg.as_encoded_bytes()).ok())
        .ok_or_else(|| Failure::from(fault("invalid speculative worker assignment")))
        .and_then(work::execute);
    Some(match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::from(3),
    })
}

/// Reconcile the worker's exact edit while it owns the publication fence.
fn approve_publication() -> io::Result<()> {
    let mut stdout = io::stdout().lock();
    stdout.write_all(&[REQUEST])?;
    stdout.flush()?;
    let mut reply = [0];
    if io::stdin().read_exact(&mut reply).is_ok() && reply == [APPROVED] {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "the speculative edit was withdrawn",
        ))
    }
}

pub(crate) fn publish<T>(
    home: &Home,
    lease: &Lease,
    commit: impl FnOnce() -> fastgate_diag::Result<T>,
) -> fastgate_diag::Result<Option<T>> {
    let (queue, _) = super::queue::open_for(home).map_err(|failure| {
        Box::new(
            failure
                .0
                .into_iter()
                .next()
                .unwrap_or_else(|| *fault("could not confirm the speculative queue")),
        )
    })?;
    publish_in(&queue, &lease.registration(), commit)
}

pub(crate) fn publish_in<T>(
    queue: &fastgate_queue::Queue,
    registration: &fastgate_queue::model::Registration,
    commit: impl FnOnce() -> fastgate_diag::Result<T>,
) -> fastgate_diag::Result<Option<T>> {
    queue
        .publish_speculative(registration, || {
            if approve_publication().is_err() {
                return Ok(None);
            }
            commit().map(Some)
        })
        .map(Option::flatten)
}

fn fault(why: impl Into<String>) -> Box<Diagnostic> {
    Diagnostic::error(&CANNOT_START, why).into()
}
