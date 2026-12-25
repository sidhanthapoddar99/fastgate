//! `fastgate home status`: where the home is, its state format, and each entry with its owner.
//! `fastgate home init` creates it.

pub(crate) mod init;

use crate::frame::spec::{Ctx, Doc, EnvVar, Example, Failure, Group, Outcome, Spec};
use clap::{ArgMatches, Command};
use fastgate_analytics::home_status::{State, Status, StoreState, VersionState};
use fastgate_diag::{Diagnostic, codes::cli as cli_code};
use std::fmt::Write;

pub(crate) const SPEC: Spec = Spec {
    name: "home",
    group: Group::Setup,
    project: crate::frame::spec::Project::Anywhere,
    command,
    run,
    docs: &[
        Doc {
            path: "home",
            examples: &[
                Example {
                    run: "fastgate home status",
                    does: "Show where the home is and what each entry holds",
                },
                Example {
                    run: "fastgate home init",
                    does: "Create the home with a settings file to fill in",
                },
                Example {
                    run: "fastgate home --help",
                    does: "List the home's subcommands",
                },
            ],
            related: &["help home-folder"],
            ..Doc::EMPTY
        },
        Doc {
            path: "home init",
            examples: &[
                Example {
                    run: "fastgate home init",
                    does: "Create what is missing of the home; nothing there is replaced",
                },
                Example {
                    run: "fastgate home init --json",
                    does: "The same, with what was made as one JSON document",
                },
            ],
            failing: &[Example {
                run: "FASTGATE_HOME= fastgate home init",
                does: "Exit 2: FASTGATE_HOME is set but empty",
            }],
            related: &["home status", "help home-folder"],
            schema: Some(include_str!(
                "../../../../../schemas/commands/home-init.json"
            )),
            ..Doc::EMPTY
        },
        Doc {
            path: "home status",
            examples: &[
                Example {
                    run: "fastgate home status",
                    does: "Show the home's path, state format and entries",
                },
                Example {
                    run: "fastgate home status --json",
                    does: "The same as one JSON document",
                },
            ],
            failing: &[Example {
                run: "FASTGATE_HOME= fastgate home status",
                does: "Exit 2: FASTGATE_HOME is set but empty",
            }],
            related: &["help home-folder"],
            schema: Some(include_str!(
                "../../../../../schemas/commands/home-status.json"
            )),
            ..Doc::EMPTY
        },
    ],
    env: &[EnvVar {
        name: fastgate_base::env::HOME_ENV,
        meaning: "the home folder, an absolute path; an empty, relative or `~` value is an error",
        default: Some(fastgate_store::DEFAULT_TEXT),
    }],
};

fn command() -> Command {
    Command::new("home")
        .about("The home folder every fastgate process shares")
        .subcommand_required(true)
        .subcommand(
            Command::new("init")
                .about("Create the home with a settings file to fill in")
                .long_about(
                    "Create the home that FASTGATE_HOME names, or ~/.fastgate, with its folders \
                     and a `fastgate.yaml` for this computer's settings, in which every setting is \
                     a comment. What is already there stays as it is, so it is safe to run again. \
                     The installer runs it. On a terminal it also draws the logo, as large as \
                     fits.",
                ),
        )
        .subcommand(
            Command::new("status")
                .about("Show where the home is, its state format and what each entry holds")
                .long_about(
                    "Show where the home is and what chose it (FASTGATE_HOME or ~/.fastgate), its \
                     state format, and each entry with the crate that owns it and whether it exists \
                     yet. Reads only: nothing is created or changed.",
                ),
        )
}

fn run(ctx: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    match m.subcommand() {
        Some(("init", _)) => init::run(ctx.json),
        Some(("status", _)) => status(),
        _ => Err(Diagnostic::error(
            &cli_code::MISSING_COMMAND,
            "`fastgate home` needs a subcommand",
        )
        .into()),
    }
}

fn status() -> Result<Outcome, Failure> {
    let located = fastgate_store::locate()?;
    let mut s = fastgate_analytics::home_status::status(&located)?;
    let findings = std::mem::take(&mut s.findings);
    Ok(Outcome::new()
        .text(text(&s))
        .diagnostics(findings)
        .field("home", &s))
}

fn text(s: &Status) -> String {
    let source = match s.source {
        fastgate_store::Source::Variable => fastgate_base::env::HOME_ENV,
        fastgate_store::Source::Default => "the default, ~/.fastgate",
    };
    let state = match (s.exists, s.version_state, s.version) {
        (false, ..) => "not created yet; the first command that writes state creates it".to_owned(),
        (true, VersionState::Present, Some(v)) => format!(
            "state format {}, usable by format {} and newer; this fastgate writes {}",
            v.written, v.oldest, s.this_build.written
        ),
        (true, VersionState::Unreadable, _) => {
            "VERSION is unreadable; the warning below says why".to_owned()
        }
        (true, ..) => "no VERSION file yet".to_owned(),
    };
    let store = match (s.store.state, s.store.schema) {
        (StoreState::Ready, Some(v)) => format!(
            "schema {}, usable by schema {} and newer",
            v.written, v.oldest
        ),
        (StoreState::NotSetUp, _) => "not set up: no schema step has run".to_owned(),
        (StoreState::Absent, _) => "not created yet".to_owned(),
        _ => format!(
            "schema unknown: {}",
            s.store.reason.as_deref().unwrap_or("no reason given")
        ),
    };
    let mut out = format!(
        "home: {} (from {source})\nstate: {state}\nstore: {store}\n\n",
        s.path.display()
    );
    for e in &s.entries {
        let mark = match e.state {
            State::Absent => "absent",
            State::Present => "present",
            State::WrongKind => "WRONG KIND",
            State::Link => "LINK",
            State::Unreadable => "UNREADABLE",
            State::NotChecked => "not checked",
        };
        let _ = writeln!(
            out,
            "  {:<13} {:<11} {:<17} {}",
            e.name, mark, e.owner, e.holds
        );
    }
    out
}
