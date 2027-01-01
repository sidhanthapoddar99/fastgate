//! `fastgate report decline <kind>`: the user does not want to report this kind of fault, so no run
//! on this computer asks about it again.

use crate::fault;
use crate::frame::spec::{Doc, Example, Failure, Outcome};
use clap::{ArgMatches, Command};
use fastgate_diag::{Diagnostic, codes::cli as cli_code};

const KIND: &str = "kind";

pub(super) const DOC: Doc = Doc {
    path: "report decline",
    examples: &[
        Example {
            run: "fastgate report decline --help",
            does: "Show the kinds of fault that fastgate asks about",
        },
        Example {
            run: "fastgate report decline waits-alone",
            does: "Never ask again on this computer about a run that waited while nothing else ran",
        },
    ],
    failing: &[Example {
        run: "fastgate report decline slow",
        does: "Exit 2: no kind of fault has this name, so nothing is remembered",
    }],
    related: &["report draft --help"],
    schema: Some(include_str!(
        "../../../../../../schemas/commands/report-decline.json"
    )),
    ..Doc::EMPTY
};

pub(super) fn command() -> Command {
    Command::new("decline")
        .about("Remember a no, so fastgate never asks again about this kind of fault")
        .long_about(
            "Remember that the person does not want to report this kind of fault of fastgate \
             itself. No run on this computer asks about it again, also after an update. \
             `internal-error`: fastgate crashed or hit an internal error. `stopped-with-room`: \
             fastgate's own memory limit stopped the tests while the computer had room. \
             `waits-alone`: a run waited a minute or more for memory or threads while no other \
             run was live. `slow-itself`: fastgate's own work took more than 30 s and more than a \
             quarter of a run. Without an answer fastgate asks about a kind once in each of its \
             versions, and at most one question a day comes up. `ask-to-report: false` in \
             `~/.fastgate/fastgate.yaml` turns every such question off. A report with \
             `fastgate report draft --fault` stays possible.",
        )
        .arg(
            super::fault_arg(KIND)
                .required(true)
                .help("The kind of fault, as the question names it"),
        )
}

pub(super) fn run(m: &ArgMatches) -> Result<Outcome, Failure> {
    let Some(kind) = super::fault_of(m, KIND) else {
        let why = "`fastgate report decline` needs the kind of fault";
        return Err(Diagnostic::error(&cli_code::USAGE, why).into());
    };
    let home = fastgate_store::Home::open(&fastgate_store::locate()?)?;
    fault::decline(home.root(), kind)?;
    let text = format!(
        "No run on this computer asks about `{}` again.\n",
        kind.name()
    );
    Ok(Outcome::new()
        .text(text)
        .field("kind", kind.name())
        .field("declined", true))
}
