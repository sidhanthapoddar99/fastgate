//! `fastgate db session <database> -- <command>…`: one database run around a command.

use crate::commands::load_args::CONFIG_VARS;
use crate::frame::spec::{Doc, Example};
use clap::{Arg, ArgAction, Command};
use std::ffi::OsString;
use std::path::PathBuf;

#[cfg(target_os = "linux")]
mod backend;
#[cfg(target_os = "linux")]
pub(super) use backend::run;

pub(super) const DOC: Doc = Doc {
    path: "db session",
    examples: &[
        Example {
            run: "fastgate db session --test-threads 4 --connections-per-case 32 --pool-copies 4 --help",
            does: "Show how a session keeps four offline copies ready for separate cases",
        },
        Example {
            run: "fastgate db session --config fastgate.toml --tier heavy --budget 1m --test-threads 6 --connections-per-case 12 --createdb-case suite::creates_database --handout-timings --serve-handouts --hook-socket /tmp/fixture/socket --hook-pid 1234 --help",
            does: "The same help; the flags name the project file and options a run reads",
        },
        Example {
            run: "fastgate db session --test-threads 4 --connections-per-case 32 --prepare-worker-slots --help",
            does: "Show how a session prepares one template copy per worker slot",
        },
    ],
    failing: &[Example {
        run: "fastgate db session --json nope -- true",
        does: "Exit 2: a wrapper takes no --json, because its stdout belongs to the command",
    }],
    related: &["db status", "wrap-db --help"],
    exit_codes: &[
        (0, "the command passed"),
        (
            1,
            "any other code is the program's own: the command's exit; a command killed by a signal ends the session by the same signal",
        ),
        (2, "bad usage or config, or --json was given"),
        (
            3,
            "the server or the template could not be made ready, or a case's wrapper failed",
        ),
    ],
    schema: Some(include_str!(
        "../../../../../../schemas/commands/db-session.json"
    )),
    env: Some(CONFIG_VARS),
    wrapper: true,
};

pub(super) fn command() -> Command {
    Command::new("session")
        .about("Run a command as one database run: the server, the template, and a copy per case")
        .long_about(
            "Start or find the shared test server of the database's image and settings, build its \
             template when its inputs changed, record the run, and run the command with \
             FASTGATE_DB_RUN_FILE set. Inside it, `fastgate wrap-db` gives each test case its own copy, \
             and `fastgate db copy` hands one to any other caller. When the command ends, every copy \
             the run still leases gets its `before-drop` and is dropped; what cannot be is an error, and \
             `db gc` tries again. Its stdout, stderr and exit status are the command's own; its \
             own summary goes to stderr. When any case's wrapper failed, it exits 3 at the end, \
             because those cases did not run on their own copies. It takes no --json.",
        )
        .arg(Arg::new("database").required(true).value_name("DATABASE").help("The `[database.<name>]` of fastgate.toml"))
        .arg(Arg::new("test-threads").long("test-threads").requires("connections-per-case")
            .value_parser(clap::value_parser!(u32).range(1..=10_000))
            .help("Maximum number of case copies in use at once"))
        .arg(Arg::new("connections-per-case").long("connections-per-case").requires("test-threads")
            .value_parser(clap::value_parser!(u32).range(1..=10_000))
            .help("Connections to reserve for each case and cap on each copy"))
        .arg(Arg::new("createdb-case").long("createdb-case").requires("test-threads")
            .action(ArgAction::Append).value_name("CASE")
            .help("Allow one exact case name to create throwaway databases (repeatable)"))
        .arg(Arg::new("handout-timings").long("handout-timings").action(ArgAction::SetTrue)
            .help("Record phase timings for db copy and db drop beside this run's case records"))
        .arg(Arg::new("serve-handouts").long("serve-handouts").action(ArgAction::SetTrue)
            .help("Pass a private copy/drop socket to the session command in place of the database run file"))
        .arg(Arg::new("prepare-worker-slots").long("prepare-worker-slots").requires("test-threads")
            .conflicts_with("serve-handouts").action(ArgAction::SetTrue)
            .help("Prepare one single-schema copy per reserved slot and set FASTGATE_DB_WORKER_URLS"))
        .arg(Arg::new("pool-copies").long("pool-copies").requires("test-threads")
            .conflicts_with_all(["prepare-worker-slots", "serve-handouts"])
            .value_parser(clap::value_parser!(u32).range(1..=4))
            .help("Keep this many offline copies ready within the reserved test width"))
        .arg(Arg::new("hook-socket").long("hook-socket").value_parser(clap::value_parser!(PathBuf))
            .requires("hook-pid")
            .value_name("PATH").help("Send copy hook requests to an existing session-local Unix socket"))
        .arg(Arg::new("hook-pid").long("hook-pid").value_parser(clap::value_parser!(u32).range(1..))
            .requires("hook-socket")
            .value_name("PID").help("The process expected to own the hook socket"))
        .arg(
            Arg::new("command")
                .required(true)
                .num_args(1..)
                .last(true)
                .value_name("COMMAND")
                .value_parser(clap::value_parser!(OsString))
                .help("The test command and its arguments, after `--`"),
        )
}
