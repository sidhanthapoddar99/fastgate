//! `fast-gate schema [<command>]`: the JSON Schema of a command's `--json` document, with the shared
//! envelope bundled in, or the list of commands that have one.
//!
//! Each command's schema file is `allOf` a `$ref` to `envelope.json` and its own fields. The printed
//! schema carries the envelope under `$defs` with `$id: "envelope.json"`, so the reference resolves
//! inside the one document and a reader needs no second file.

use crate::commands::help::closest;
use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use crate::frame::tree;
use clap::{Arg, ArgAction, ArgMatches, Command};
use fast_gate_diag::{Diagnostic, codes::cli as code};
use serde_json::Value;

/// The envelope every document shares.
pub const ENVELOPE: &str = include_str!("../../../../schemas/commands/envelope.json");

pub const SPEC: Spec = Spec {
    name: "schema",
    group: Group::Reference,
    command,
    run,
    docs: &[Doc {
        path: "schema",
        examples: &[
            Example {
                run: "fast-gate schema explain",
                does: "Print the JSON Schema of fast-gate explain --json",
            },
            Example {
                run: "fast-gate schema",
                does: "List every command that has a JSON Schema",
            },
        ],
        failing: &[Example {
            run: "fast-gate schema no-such-command",
            does: "Exit 2: no command has that name",
        }],
        related: &["help json"],
        schema: Some(include_str!("../../../../schemas/commands/schema.json")),
        ..Doc::EMPTY
    }],
};

fn command() -> Command {
    Command::new("schema")
        .about("Print the JSON Schema of a command's --json document")
        .arg(
            Arg::new("command")
                .value_name("COMMAND")
                .action(ArgAction::Append)
                .help("A command path, such as explain or config show; none lists them"),
        )
}

fn run(ctx: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    let root = tree::tree();
    let words: Vec<&str> = m
        .get_many::<String>("command")
        .map(|v| v.map(String::as_str).collect())
        .unwrap_or_default();
    if words.is_empty() {
        let paths = with_schema(&root);
        return Ok(Outcome::new()
            .text(paths.join("\n"))
            .field("commands", paths)
            .next("fast-gate schema <command>"));
    }
    let path = words.join(" ");
    if tree::find(&root, &words).is_none() {
        return Err(unknown(&root, &path).into());
    }
    let schema = tree::doc_of(&path)
        .and_then(|d| d.schema)
        .ok_or_else(|| {
            Diagnostic::error(
                &code::NO_SCHEMA,
                format!("`fast-gate {path}` has no JSON document of its own"),
            )
        })?;
    let bundled = bundle(schema)?;
    let outcome = Outcome::new().field("schema", &bundled);
    if ctx.json {
        return Ok(outcome);
    }
    let text = serde_json::to_string_pretty(&bundled).unwrap_or_default();
    Ok(outcome.text(text))
}

/// Every command path whose doc has a schema.
pub fn with_schema(root: &Command) -> Vec<String> {
    tree::paths(root)
        .into_iter()
        .filter(|p| tree::doc_of(p).and_then(|d| d.schema).is_some())
        .collect()
}

/// The command schema with the envelope under `$defs`.
pub fn bundle(schema: &str) -> Result<Value, Failure> {
    let mut command = parse(schema)?;
    let mut envelope = parse(ENVELOPE)?;
    if let Some(e) = envelope.as_object_mut() {
        e.remove("$schema");
        e.insert("$id".into(), Value::from("envelope.json"));
    }
    let obj = command
        .as_object_mut()
        .ok_or_else(|| internal("a command schema is not a JSON object"))?;
    let defs = obj
        .entry("$defs")
        .or_insert_with(|| Value::Object(Default::default()));
    defs.as_object_mut()
        .ok_or_else(|| internal("a command schema's $defs is not an object"))?
        .insert("envelope".into(), envelope);
    Ok(command)
}

fn parse(text: &str) -> Result<Value, Failure> {
    serde_json::from_str(text).map_err(|e| internal(&format!("a built-in schema is not JSON: {e}")))
}

fn internal(why: &str) -> Failure {
    Diagnostic::error(&code::INTERNAL, why.to_owned()).into()
}

fn unknown(root: &Command, path: &str) -> Diagnostic {
    let paths = tree::paths(root);
    let d = Diagnostic::error(
        &code::UNKNOWN_COMMAND,
        format!("`fast-gate` has no command `{path}`"),
    );
    match closest(path, &paths) {
        Some(c) => d
            .note(format!("the closest match is `{c}`"))
            .next(format!("fast-gate schema {c}")),
        None => d.next("fast-gate schema"),
    }
}
