//! `fast-gate schema [<command>]`: the JSON Schema of a command's `--json` document, with the shared
//! envelope bundled in, or the list of commands that have one.
//!
//! Each command's schema file is `allOf` a `$ref` to `envelope.json` and its own fields. The printed
//! schema carries the envelope under `$defs` with `$id: "envelope.json"`, so the reference resolves
//! inside the one document and a reader needs no second file.

use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use crate::frame::{suggest, tree};
use clap::{Arg, ArgAction, ArgMatches, Command};
use fast_gate_diag::{Diagnostic, codes::cli as code};
use serde_json::Value;

/// Documents the frame prints that belong to no command, by the name `fast-gate schema` takes:
/// `version` is `fast-gate --version --json`. No command may take one of these names.
const RUN_EVENTS: &str = "run-events";
pub const FRAME_DOCUMENTS: &[(&str, &str)] = &[
    (
        crate::frame::skill::NAME,
        include_str!("../../../../schemas/commands/skill.json"),
    ),
    (
        "version",
        include_str!("../../../../schemas/commands/version.json"),
    ),
    (
        RUN_EVENTS,
        include_str!("../../../../schemas/commands/run-events.json"),
    ),
];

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
    env: &[],
};

fn command() -> Command {
    Command::new("schema")
        .about("Print the JSON Schema for command output or run events")
        .arg(
            Arg::new("command")
                .value_name("COMMAND")
                .action(ArgAction::Append)
                .help(
                    "A command path, skill for --skill, version for --version, or run-events for the event stream; none lists them",
                ),
        )
}

fn run(ctx: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    let root = ctx.root;
    let words: Vec<&str> = m
        .get_many::<String>("command")
        .map(|v| v.map(String::as_str).collect())
        .unwrap_or_default();
    if words.is_empty() {
        let paths = with_schema(root);
        return Ok(Outcome::new()
            .text(paths.join("\n"))
            .field("commands", paths)
            .next("fast-gate schema explain"));
    }
    let path = words.join(" ");
    if let Some((_, schema)) = FRAME_DOCUMENTS.iter().find(|(name, _)| *name == path) {
        return print(ctx, bundle_for(&path, schema)?);
    }
    if tree::find(root, &words).is_none() {
        return Err(unknown(root, &path).into());
    }
    let schema = tree::doc_of(&path).and_then(|d| d.schema).ok_or_else(|| {
        Diagnostic::error(
            &code::NO_SCHEMA,
            format!("`fast-gate {path}` has no JSON document of its own"),
        )
    })?;
    print(ctx, bundle_for(&path, schema)?)
}

fn bundle_for(path: &str, schema: &str) -> Result<Value, Failure> {
    let mut schema = bundle(schema)?;
    if matches!(path, RUN_EVENTS | "last") {
        let mut run = parse(include_str!("../../../../schemas/commands/run.json"))?;
        run.as_object_mut()
            .ok_or_else(|| internal("the run schema is not an object"))?
            .remove("$schema");
        run["$id"] = Value::from("run.json");
        schema["$defs"]["run"] = run;
    }
    Ok(schema)
}

fn print(ctx: &Ctx, bundled: Value) -> Result<Outcome, Failure> {
    let outcome = Outcome::new().field("schema", &bundled);
    if ctx.json {
        return Ok(outcome);
    }
    let text = serde_json::to_string_pretty(&bundled).unwrap_or_default();
    Ok(outcome.text(text))
}

/// Every command path whose doc has a schema, then the frame's own documents.
pub fn with_schema(root: &Command) -> Vec<String> {
    tree::paths(root)
        .into_iter()
        .filter(|p| tree::doc_of(p).and_then(|d| d.schema).is_some())
        .chain(FRAME_DOCUMENTS.iter().map(|(name, _)| (*name).to_owned()))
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
    suggest::unknown(
        &code::UNKNOWN_COMMAND,
        format!("`fast-gate` has no command `{path}`"),
        path,
        &with_schema(root),
        |c| format!("fast-gate schema {c}"),
        "fast-gate schema",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_command_takes_a_frame_documents_name() {
        let root = tree::tree();
        for (name, _) in FRAME_DOCUMENTS {
            assert!(
                tree::find(&root, &[name]).is_none(),
                "`{name}` is a command"
            );
        }
    }
}
