//! `fastgate db`: the shared test database server, its runs and its copies. `status` and `gc` see
//! and clean the server; `session` runs a command as one database run; `copy` and `drop` hand a
//! copy to a caller inside a run. `wrap-db`, the per-case wrapper, is its own command.

mod handout;
#[cfg_attr(not(target_os = "linux"), path = "refused.rs")]
mod served;
mod session;
pub(in crate::commands) mod workers;

pub(crate) use served::{Databases, known_databases};

use super::load_args::{CONFIG_VARS, load_args};
use crate::frame::spec::{Ctx, Doc, EnvVar, Example, Failure, Group, Outcome, Spec};
use clap::{Arg, ArgAction, ArgMatches, Command};
use fastgate_diag::{Diagnostic, codes};

const RUN_FILE_VAR: EnvVar = EnvVar {
    name: fastgate_base::env::DB_RUN_FILE_ENV,
    meaning: "the run file `fastgate db session` wrote; set for every process of a database run",
    default: None,
};
const HOME_VARS: &[EnvVar] = &[EnvVar {
    name: fastgate_base::env::HOME_ENV,
    meaning: "the home folder, which holds each server's record",
    default: Some(fastgate_store::DEFAULT_TEXT),
}];
pub(crate) const RUN_FILE_VARS: &[EnvVar] = &[RUN_FILE_VAR];

pub(crate) const SPEC: Spec = Spec {
    name: "db",
    group: Group::Setup,
    project: crate::frame::spec::Project::Anywhere,
    command,
    run,
    docs: DOCS,
    env: &[
        CONFIG_VARS[0],
        CONFIG_VARS[1],
        CONFIG_VARS[2],
        CONFIG_VARS[3],
        RUN_FILE_VAR,
    ],
};

const DOCS: &[Doc] = &[
    Doc {
        path: "db",
        examples: &[
            Example {
                run: "fastgate db status",
                does: "Show each test server, its templates, copies and runs",
            },
            Example {
                run: "fastgate db --help",
                does: "List the database subcommands",
            },
        ],
        related: &["wrap-db --help"],
        env: Some(&[]),
        ..Doc::EMPTY
    },
    Doc {
        path: "db status",
        examples: &[
            Example {
                run: "fastgate db status",
                does: "Show each test server, its templates, copies and runs",
            },
            Example {
                run: "fastgate db status --json",
                does: "The same as one JSON document",
            },
        ],
        failing: &[Example {
            run: "FASTGATE_HOME= fastgate db status",
            does: "Exit 2: FASTGATE_HOME is set but empty",
        }],
        related: &["db gc"],
        schema: Some(include_str!(
            "../../../../../../schemas/commands/db-status.json"
        )),
        env: Some(HOME_VARS),
        ..Doc::EMPTY
    },
    Doc {
        path: "db gc",
        examples: &[
            Example {
                run: "fastgate db gc",
                does: "Drop the copies of ended runs and stop servers idle past the limit",
            },
            Example {
                run: "fastgate db gc --stop",
                does: "Also stop every server no run holds now",
            },
        ],
        failing: &[Example {
            run: "FASTGATE_HOME= fastgate db gc",
            does: "Exit 2: FASTGATE_HOME is set but empty",
        }],
        related: &["db status"],
        exit_codes: &[
            (0, "collected"),
            (2, "bad usage"),
            (3, "Docker or a server could not be reached"),
        ],
        schema: Some(include_str!(
            "../../../../../../schemas/commands/db-gc.json"
        )),
        env: Some(HOME_VARS),
        wrapper: false,
    },
    session::DOC,
    handout::COPY_DOC,
    handout::DROP_DOC,
];

fn command() -> Command {
    Command::new("db")
        .hide(true)
        .about("The shared test database server: its runs, templates and copies")
        .subcommand_required(true)
        .subcommand(Command::new("status").about("Show each test server, its templates, copies and runs").long_about(
            "Show each test server this home started: its image, its containers and ports, whether a run \
             holds it and how long it has been idle, each template with its size, each live copy with \
             its run, and each recorded run with whether its processes still run. Reads only.",
        ))
        .subcommand(
            Command::new("gc")
                .about("Drop what ended runs left, and stop idle servers")
                .long_about(
                    "Drop the copies of every recorded run whose processes have all ended, and forget \
                     those runs. A copy whose run still runs, or whose run is not recorded, is kept and \
                     listed. Then stop each server no run holds that sat idle past `[db] idle-stop-minutes` \
                     of the global config when every database carries the broker’s ownership marker. \
                     Unrecorded containers are removed only when they never started.",
                )
                .arg(Arg::new("stop").long("stop").action(ArgAction::SetTrue).help("Stop every server no run holds now, however recently used")),
        )
        .subcommand(session::command().args(load_args()).arg(crate::commands::load_args::set_arg()))
        .subcommand(handout::copy_command())
        .subcommand(handout::drop_command())
}

fn run(ctx: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    match m.subcommand() {
        Some(("copy", sub)) => handout::copy(sub),
        Some(("drop", sub)) => handout::drop(sub),
        Some((name @ ("status" | "session"), sub)) => {
            refuse_in_new_form(&format!("db {name}"), sub)?;
            served::served(ctx, m)
        }
        _ => served::served(ctx, m),
    }
}

/// Stops a command of the built-in PostgreSQL in a project of the new form, whose config has no
/// place for it: an answer such as "no servers" would mislead there. `db gc` still runs, because it
/// takes away what an older fastgate left.
fn refuse_in_new_form(command: &str, args: &ArgMatches) -> Result<(), Failure> {
    if !crate::frame::project::is_in_new_form(args) {
        return Ok(());
    }
    let why = format!(
        "`fastgate {command}` does not know the databases of this project. A database is a service \
         now, in a file such as `.fastgate/resources/database.yaml`"
    );
    let fault = Diagnostic::error(&codes::cli::USAGE, why)
        .note("the fastgate skill has a PostgreSQL to copy: `templates/resources/database.yaml`")
        .note("`fastgate db gc --stop` takes away the servers that an older fastgate started")
        .next("fastgate resources status");
    Err(fault.into())
}

/// The run file this process's run set, for `copy`, `drop` and `wrap-db`. Outside a run, a project
/// of the new form hears first where its databases live. Where the broker cannot run, its refusal
/// comes next, so nothing is read.
pub(crate) fn run_file(command: &str, args: &ArgMatches) -> Result<std::path::PathBuf, Failure> {
    let given = std::env::var_os(fastgate_base::env::DB_RUN_FILE_ENV).filter(|v| !v.is_empty());
    if given.is_none() {
        refuse_in_new_form(command, args)?;
    }
    if let Some(refused) = fastgate_db::cli::refusal() {
        return Err(refused.into());
    }
    given.map(std::path::PathBuf::from).ok_or_else(|| {
        let why = format!("{} is not set", fastgate_base::env::DB_RUN_FILE_ENV);
        Diagnostic::error(&codes::db::NO_RUN_FILE, why).into()
    })
}

/// How a wrapper passes its child's end on: the same exit code, or death by the same signal.
pub(crate) fn passing_on(status: &std::process::ExitStatus) -> crate::frame::spec::Exit {
    match fastgate_db::cli::pass_on(status) {
        fastgate_db::cli::PassOn::Code(c) => crate::frame::spec::Exit::Child(c),
        fastgate_db::cli::PassOn::Signal(s) => crate::frame::spec::Exit::Signal(s),
    }
}

/// Retire the private servers of a worker that has ended, and close the sessions it left. A caller whose worker left a report
/// adds a failure here to that report, so the verdicts that finished stay beside it.
pub(in crate::commands) fn retire_workers(lease: &fastgate_queue::Lease) -> Result<(), Failure> {
    retire_both(
        || super::resources::recovery::finish(lease),
        || served::finish_workers(lease),
    )
}

fn retire_both(
    resources: impl FnOnce() -> Result<(), Failure>,
    postgres: impl FnOnce() -> Result<(), Failure>,
) -> Result<(), Failure> {
    match (resources(), postgres()) {
        (Err(mut first), Err(second)) => {
            first.0.extend(second.0);
            Err(first)
        }
        (Ok(()), result) | (result, Ok(())) => result,
    }
}

/// A failed cleanup must block a pass without hiding what stopped the worker.
pub(in crate::commands) fn with_launch_error<T>(
    launch: &fastgate_diag::Result<T>,
    mut cleanup: Failure,
) -> Failure {
    if let Err(primary) = launch {
        cleanup.0.insert(0, *primary.clone());
    }
    cleanup
}

#[test]
fn failed_worker_cleanup_preserves_the_primary_launch_error() {
    use codes::db::BAD_STATE;
    let launched = Err::<(), _>(Diagnostic::error(&BAD_STATE, "launch").boxed());
    let cleanup = Diagnostic::error(&BAD_STATE, "cleanup").into();
    let failure = with_launch_error(&launched, cleanup);
    let causes = failure
        .0
        .iter()
        .map(|d| d.cause.as_str())
        .collect::<Vec<_>>();
    assert_eq!(causes, ["launch", "cleanup"]);
}

#[test]
fn failed_worker_cleanup_attempts_both_and_keeps_both_faults() {
    use codes::db::BAD_STATE;
    let fail = |what| Err(Diagnostic::error(&BAD_STATE, what).into());
    let Err(failure) = retire_both(|| fail("container"), || fail("database")) else {
        panic!("cleanup succeeded")
    };
    assert_eq!(
        failure
            .0
            .iter()
            .map(|d| d.cause.as_str())
            .collect::<Vec<_>>(),
        ["container", "database"]
    );
    assert!(retire_both(|| Ok(()), || fail("database")).is_err());
    assert!(retire_both(|| fail("container"), || Ok(())).is_err());
    assert!(retire_both(|| Ok(()), || Ok(())).is_ok());
}
