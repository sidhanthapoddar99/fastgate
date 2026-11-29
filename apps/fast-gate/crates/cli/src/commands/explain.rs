//! `fast-gate explain [<code>]`: the long form of one error code, or every code with its title.

use crate::commands::help::closest;
use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use clap::{Arg, ArgMatches, Command};
use fast_gate_diag::{Code, Diagnostic, codes, codes::cli as code};
use serde::Serialize;
use std::fmt::Write;

pub const SPEC: Spec = Spec {
    name: "explain",
    group: Group::Reference,
    command,
    run,
    docs: &[Doc {
        path: "explain",
        examples: &[
            Example {
                run: "fast-gate explain FG1002",
                does: "Print what FG1002 means and how to fix it",
            },
            Example {
                run: "fast-gate explain",
                does: "List every error code with its exit code and title",
            },
        ],
        failing: &[Example {
            run: "fast-gate explain FG0000",
            does: "Exit 2: no error code has that id",
        }],
        related: &["help exit-codes", "schema"],
        schema: Some(include_str!("../../../../schemas/commands/explain.json")),
        ..Doc::EMPTY
    }],
};

fn command() -> Command {
    Command::new("explain")
        .about("Explain an error code: what it means, why, and the fix")
        .arg(
            Arg::new("code")
                .value_name("CODE")
                .help("An error code fast-gate printed, such as FG1002; none lists every code"),
        )
}

/// One code as the JSON document carries it.
#[derive(Serialize)]
struct Entry {
    code: &'static str,
    exit_class: fast_gate_diag::ExitClass,
    exit_code: u8,
    title: &'static str,
    explain: &'static str,
    next: Option<&'static str>,
}

impl Entry {
    fn of(c: &'static Code) -> Self {
        Self {
            code: c.id,
            exit_class: c.exit,
            exit_code: c.exit.code(),
            title: c.title,
            explain: c.explain,
            next: c.next,
        }
    }
}

fn run(_ctx: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    let Some(id) = m.get_one::<String>("code") else {
        return Ok(list());
    };
    let found = codes::find(id).ok_or_else(|| unknown(id))?;
    let mut text = format!(
        "{}: {}\nexit {} ({})\n\n{}\n",
        found.id,
        found.title,
        found.exit.code(),
        class_word(found),
        found.explain
    );
    if let Some(next) = found.next {
        let _ = write!(text, "\nNext: {next}\n");
    }
    Ok(Outcome::new().text(text).field("code", Entry::of(found)))
}

fn class_word(c: &Code) -> String {
    serde_json::to_value(c.exit)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

fn list() -> Outcome {
    let all = codes::all();
    let mut text = String::from("Every error code, its exit code and its title:\n");
    for c in &all {
        let _ = writeln!(text, "  {}  {}  {}", c.id, c.exit.code(), c.title);
    }
    Outcome::new()
        .text(text)
        .field("codes", all.into_iter().map(Entry::of).collect::<Vec<_>>())
        .next("fast-gate explain <code>")
}

fn unknown(id: &str) -> Diagnostic {
    let ids: Vec<String> = codes::all().iter().map(|c| c.id.to_owned()).collect();
    let d = Diagnostic::error(&code::UNKNOWN_CODE, format!("no error code is `{id}`"));
    match closest(id, &ids) {
        Some(c) => d
            .note(format!("the closest code is `{c}`"))
            .next(format!("fast-gate explain {c}")),
        None => d,
    }
}
