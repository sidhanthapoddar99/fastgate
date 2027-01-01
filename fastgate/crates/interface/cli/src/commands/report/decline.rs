//! `fastgate report decline <kind>`: the user does not want to report this kind of fault, so no run
//! on this computer tells of it again until `--undo` takes that back.

use crate::fault;
use crate::frame::spec::{Doc, Example, Failure, Outcome};
use clap::{Arg, ArgAction, ArgMatches, Command};
use fastgate_diag::{Diagnostic, codes::cli as cli_code};

const KIND: &str = "kind";
const UNDO: &str = "undo";

pub(super) const DOC: Doc = Doc {
    path: "report decline",
    examples: &[
        Example {
            run: "fastgate report decline --help",
            does: "Show the kinds of fault that fastgate tells of",
        },
        Example {
            run: "fastgate report decline waits-alone",
            does: "Never tell again on this computer of a run that waited while nothing else ran",
        },
        Example {
            run: "fastgate report decline waits-alone --undo",
            does: "Take that back, so the next such run tells of it again",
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
        .about("Remember a no, so no run tells of this kind of fault again")
        .long_about(
            "Remember that the person does not want to report this kind of fault of fastgate \
             itself. No run on this computer tells of it again, also after an update, until \
             `--undo` takes the no back. `internal-error`: fastgate crashed or hit an internal \
             error. `stopped-with-room`: fastgate's own memory limit stopped the tests while the \
             computer had room. \
             `waits-alone`: a run waited a minute or more for memory or threads while no other \
             run was live. `few-threads`: for a minute or more, and most of the time its tests \
             ran, a run had a quarter or less of its threads although its tests waited for one and \
             the computer had room. `slow-itself`: fastgate's own work took more than 30 s and \
             more than a quarter of a run. `slower-with-update`: tests on the same files take at \
             least half as long again, and 10 s longer, as with the version before. Without a no, \
             every run that shows a fault says so, and whether it was reported. \
             `ask-to-report: false` in `~/.fastgate/fastgate.yaml` turns all of these lines off. \
             A report with `fastgate report draft --fault` stays possible.",
        )
        .arg(
            super::fault_arg(KIND)
                .required(true)
                .help("The kind of fault, as the line at the end of a run names it"),
        )
        .arg(
            Arg::new(UNDO)
                .long(UNDO)
                .action(ArgAction::SetTrue)
                .help("Take the no back, so runs tell of this kind of fault again"),
        )
}

pub(super) fn run(m: &ArgMatches) -> Result<Outcome, Failure> {
    let Some(kind) = super::fault_of(m, KIND) else {
        let why = "`fastgate report decline` needs the kind of fault";
        return Err(Diagnostic::error(&cli_code::USAGE, why).into());
    };
    let home = fastgate_store::Home::open(&fastgate_store::locate()?)?;
    let (name, undo) = (kind.name(), m.get_flag(UNDO));
    let text = if !undo {
        fault::decline(home.root(), kind)?;
        format!("No run on this computer tells of `{name}` again.\n")
    } else if fault::undo(home.root(), kind)? {
        format!("The next run that shows `{name}` tells of it again.\n")
    } else {
        format!("Nobody had said no to `{name}`, so nothing changed.\n")
    };
    Ok(Outcome::new()
        .text(text)
        .field("kind", name)
        .field("declined", !undo))
}
