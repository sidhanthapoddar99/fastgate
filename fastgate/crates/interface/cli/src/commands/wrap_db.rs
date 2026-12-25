//! `fastgate wrap-db <test program> [arguments]…`: the wrapper a test runner puts around each
//! database case. It runs about 650 times in one run of a large project, so it reads only the run file. It is a
//! pass-through wrapper: the test's output, with the copy's password masked, and its exit status are
//! the caller's, so it prints nothing of its own on stdout and takes no `--json`.

use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use clap::{Arg, ArgMatches, Command};
use std::ffi::OsString;

pub(crate) const SPEC: Spec = Spec {
    name: "wrap-db",
    group: Group::Rare,
    project: crate::frame::spec::Project::Anywhere,
    command,
    run,
    docs: &[Doc {
        path: "wrap-db",
        examples: &[
            Example {
                run: "fastgate wrap-db --help",
                does: "Show what the wrapper does around one case",
            },
            Example {
                run: "fastgate wrap-db --json --help",
                does: "The same help as one JSON document; a run of the wrapper itself takes no --json",
            },
        ],
        failing: &[Example {
            run: "fastgate wrap-db --json true",
            does: "Exit 2: a wrapper takes no --json, because its stdout belongs to the test",
        }],
        related: &["db session --help", "db status"],
        exit_codes: &[
            (0, "the test passed"),
            (
                1,
                "any other code is the program's own: the test's exit; a test killed by a signal ends the wrapper by the same signal",
            ),
            (2, "no database run is active, or --json was given"),
            (
                3,
                "the broker failed, so the test did not run on its own copy; the case's record says so",
            ),
        ],
        schema: Some(include_str!("../../../../../schemas/commands/wrap-db.json")),
        env: None,
        wrapper: true,
    }],
    env: super::db::RUN_FILE_VARS,
};

fn command() -> Command {
    Command::new("wrap-db")
        .hide(true)
        .about("Run one test case on a fresh database copy; a test runner calls it")
        .long_about(
            "Inside `fastgate db session`, make a fresh copy of the run's template for one case, run the \
             `after-copy` hook, run the test with every connection variable set for the copy, pass on any \
             termination signal, run `before-drop`, drop the copy, and record the case's own time beside \
             the run file. A `before-drop` or drop that fails is a warning, and the session's end tries \
             again. Its stdout and stderr are the test's own with the copy's password masked, and its exit \
             status is the test's: the test's exit code, \
             or, when a signal killed the test, the wrapper ends by the same signal after its cleanup. When the broker itself fails, the wrapper exits 3 \
             and records the case as broker-failed beside the run file, so the session reports it as \
             could-not-run. Invoke the wrapper with the test program and its arguments.",
        )
        .arg(
            Arg::new("program")
                .required(true)
                .num_args(1..)
                .trailing_var_arg(true)
                .allow_hyphen_values(true)
                .value_name("TEST")
                .value_parser(clap::value_parser!(OsString))
                .help("The test program and its arguments, as the runner passes them"),
        )
}

fn run(_ctx: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    let words: Vec<OsString> = m
        .get_many::<OsString>("program")
        .expect("required")
        .cloned()
        .collect();
    let run_file = super::db::run_file("wrap-db", m)?;
    let (program, args) = words.split_first().expect("one word at least");
    let ended = fastgate_db::cli::wrap(&run_file, program, args)?;
    Ok(Outcome::new()
        .diagnostics(ended.warnings)
        .exit(super::db::passing_on(&ended.status)))
}
