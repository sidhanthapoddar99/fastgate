//! `fastgate report draft` writes a redacted report about fastgate for the person to read, and
//! sends nothing; `fastgate report send` sends exactly that file after their yes. `fastgate report
//! decline` remembers their no.

pub(crate) mod config;
mod decline;
mod draft;
mod gh;
pub(crate) mod redact;
mod run;
mod send;

use crate::fault::Kind;
use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use clap::{Arg, ArgMatches, Command};
use fastgate_diag::{Diagnostic, codes::cli as cli_code};

pub(crate) const SPEC: Spec = Spec {
    name: "report",
    group: Group::Reference,
    project: crate::frame::spec::Project::Anywhere,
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
                Example {
                    run: "fastgate report send --help",
                    does: "Show how a drafted report is sent after a yes",
                },
                Example {
                    run: "fastgate report decline --help",
                    does: "Show how runs stop telling of one kind of fault",
                },
            ],
            related: &[
                "report draft --help",
                "report send --help",
                "report decline --help",
                "doctor",
                "last",
            ],
            ..Doc::EMPTY
        },
        draft::DOC,
        send::DOC,
        decline::DOC,
    ],
    env: super::load_args::CONFIG_VARS,
};

fn command() -> Command {
    Command::new("report")
        .about("Draft a redacted report about fastgate, then send it to its GitHub after a yes")
        .long_about(
            "Report a problem with fastgate itself, such as a crash, a pass that looks wrong or \
             an error that does not say what to do, to its maintainers, in two steps. `draft` \
             writes the report to `reports/` in the home with every private name, path and \
             secret taken out, lists what it took out, and sends nothing. The person reads the \
             file; `send` then posts exactly that file as an issue on fastgate's GitHub through \
             gh, after their yes, or prints a filled-in new-issue link when gh is not logged in. \
             Every run or gate that shows a fault of fastgate itself ends with a line that says so \
             and whether it was reported, with the commands for a yes and a no. `decline` \
             remembers the no. `ask-to-report: false` in `~/.fastgate/fastgate.yaml` turns these \
             lines off.",
        )
        .subcommand_required(true)
        .subcommand(draft::command())
        .subcommand(send::command())
        .subcommand(decline::command())
}

fn run(ctx: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    match m.subcommand() {
        Some(("draft", sub)) => draft::run(sub),
        Some(("send", sub)) => send::run(ctx, sub),
        Some(("decline", sub)) => decline::run(sub),
        _ => Err(Diagnostic::error(
            &cli_code::MISSING_COMMAND,
            "`fastgate report` needs a subcommand: draft, send or decline",
        )
        .into()),
    }
}

/// The one of the faults of fastgate itself that `name` takes.
fn fault_arg(name: &'static str) -> Arg {
    Arg::new(name)
        .value_name("KIND")
        .value_parser(Kind::ALL.map(Kind::name))
}

/// The value of a [`fault_arg`], which the parser has checked.
fn fault_of(m: &ArgMatches, name: &str) -> Option<Kind> {
    m.get_one::<String>(name).and_then(|word| Kind::of(word))
}

/// What `uname <flag>` prints, trimmed, where the program runs; nothing elsewhere.
fn uname(flag: &str) -> Option<String> {
    let out = fastgate_base::launch::output(std::process::Command::new("uname").arg(flag)).ok()?;
    let text = String::from_utf8(out.stdout).ok()?;
    Some(text.trim().to_owned()).filter(|t| out.status.success() && !t.is_empty())
}
