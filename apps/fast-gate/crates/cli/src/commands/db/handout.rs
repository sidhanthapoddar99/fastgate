//! `fast-gate db copy` and `fast-gate db drop`: a copy for a caller inside a database run, such as a
//! pytest fixture, and its drop.

use crate::frame::spec::{Doc, Example, Failure, Outcome};
use clap::{Arg, ArgMatches, Command};

pub const COPY_DOC: Doc = Doc {
    path: "db copy",
    examples: &[
        Example {
            run: "fast-gate db copy --help",
            does: "Show how a caller inside a run gets a copy",
        },
        Example {
            run: "fast-gate db copy --case tests::one --help",
            does: "The same help; --case names the case for the hooks' filter",
        },
    ],
    failing: &[Example {
        run: "fast-gate db copy",
        does: "Exit 2: no database run is active, so FASTGATE_DB_RUN_FILE is unset",
    }],
    related: &["db drop --help", "db session --help"],
    schema: Some(include_str!("../../../../../schemas/commands/db-copy.json")),
    env: Some(super::RUN_FILE_VARS),
    ..Doc::EMPTY
};

pub const DROP_DOC: Doc = Doc {
    path: "db drop",
    examples: &[
        Example {
            run: "fast-gate db drop --help",
            does: "Show how a caller drops the copy it was given",
        },
        Example {
            run: "fast-gate db drop fgc_0123456789abcdef_0123456789abcdef0123456789abcdef --help",
            does: "The same help; the copy's case comes from its lease",
        },
    ],
    failing: &[Example {
        run: "fast-gate db drop fgc_0123456789abcdef_0123456789abcdef0123456789abcdef",
        does: "Exit 2: no database run is active, so FASTGATE_DB_RUN_FILE is unset",
    }],
    related: &["db copy --help"],
    schema: Some(include_str!("../../../../../schemas/commands/db-drop.json")),
    env: Some(super::RUN_FILE_VARS),
    ..Doc::EMPTY
};

fn case_arg() -> Arg {
    Arg::new("case").long("case").value_name("NAME").help("The case the copy is for, matched against each hook's `cases` [default: none, so only hooks with no filter run]")
}

pub fn copy_command() -> Command {
    Command::new("copy")
        .about("Make a fresh database copy inside a database run, and print its URLs and variables")
        .long_about(
            "Inside `fast-gate db session`, make a copy of the run's template, rename its schemas, run the \
             `after-copy` hook, and print the copy's name, its URL per schema and the run's variables \
             expanded for it. The caller drops it with `fast-gate db drop <name>`; a copy the caller \
             never drops goes when the session ends.",
        )
        .arg(case_arg())
}

pub fn drop_command() -> Command {
    Command::new("drop")
        .about("Drop a copy `fast-gate db copy` made, after its `before-drop` hook")
        .arg(
            Arg::new("name").required(true).value_name("COPY").help(
                "The copy's name, as `db copy` printed it; its case comes from the copy's lease",
            ),
        )
}

pub fn copy(m: &ArgMatches) -> Result<Outcome, Failure> {
    let run_file = super::run_file()?;
    let handed =
        fast_gate_db::handout::copy(&run_file, m.get_one::<String>("case").map(String::as_str))?;
    let mut text = format!("copy {}\n", handed.name);
    for (schema, url) in handed.schemas.iter().zip(&handed.urls) {
        text.push_str(&format!("schema {schema} {url}\n"));
    }
    for (k, v) in &handed.env {
        text.push_str(&format!("{k}={v}\n"));
    }
    Ok(Outcome::new().text(text).field("copy", &handed))
}

pub fn drop(m: &ArgMatches) -> Result<Outcome, Failure> {
    let run_file = super::run_file()?;
    let name = m.get_one::<String>("name").expect("required");
    fast_gate_db::handout::drop(&run_file, name)?;
    Ok(Outcome::new()
        .text(format!("dropped {name}"))
        .field("dropped", name))
}
