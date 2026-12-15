//! `fastgate report draft` writes a redacted report about fastgate for the person to read, and
//! sends nothing.

mod draft;
mod gh;
mod redact;

use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use clap::{Arg, ArgMatches, Command};
use fastgate_diag::{Diagnostic, codes::cli as cli_code};

pub(crate) const SPEC: Spec = Spec {
    name: "report",
    group: Group::Reference,
    command,
    run,
    docs: &[
        Doc {
            path: "report",
            examples: &[
                Example {
                    run: "fastgate report --help",
                    does: "Show how to draft a report about fastgate",
                },
                Example {
                    run: "fastgate report draft --help",
                    does: "Show what a draft holds and what it leaves out",
                },
            ],
            related: &["report draft --help", "doctor", "last"],
            ..Doc::EMPTY
        },
        draft::DOC,
    ],
    env: super::load_args::CONFIG_VARS,
};

fn command() -> Command {
    Command::new("report")
        .about("Draft a report about fastgate for its maintainers, redacted, without sending it")
        .long_about(
            "Write a report about a problem with fastgate itself, such as a crash, a pass that \
             looks wrong or an error that does not say what to do, for its maintainers. `draft` \
             writes it to `reports/` in the home with every private name, path and secret taken \
             out, and lists what it took out. It sends nothing.",
        )
        .subcommand_required(true)
        .subcommand(draft::command())
}

fn run(_ctx: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    match m.subcommand() {
        Some(("draft", sub)) => draft::run(sub),
        _ => Err(Diagnostic::error(
            &cli_code::MISSING_COMMAND,
            "`fastgate report` needs a subcommand: draft",
        )
        .into()),
    }
}

/// A required one-line text flag.
fn text_arg(name: &'static str, value: &'static str, help: &'static str) -> Arg {
    Arg::new(name)
        .long(name)
        .value_name(value)
        .required(true)
        .help(help)
}
