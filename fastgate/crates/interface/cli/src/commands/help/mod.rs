//! `fastgate help [<topic>|<command>]`: a concept, one command's full page, or, under `--json`, the
//! whole catalog generated from the parser.

pub(crate) mod nudge;
pub(crate) mod topics;

use crate::frame::catalog;
use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use crate::frame::{suggest, tree};
use clap::{Arg, ArgAction, ArgMatches, Command};
use fastgate_diag::{Diagnostic, codes::cli as code};

pub(crate) const SPEC: Spec = Spec {
    name: "help",
    group: Group::Start,
    project: crate::frame::spec::Project::Anywhere,
    command,
    run,
    docs: &[Doc {
        path: "help",
        examples: &[
            Example {
                run: "fastgate help selection",
                does: "Explain how a change selects targets",
            },
            Example {
                run: "fastgate help explain",
                does: "Print the full page of one command, the same as fastgate explain --help",
            },
            Example {
                run: "fastgate help --json",
                does: "Print every command, flag, default and example as one JSON document",
            },
        ],
        failing: &[Example {
            run: "fastgate help no-such-topic",
            does: "Exit 2: no topic or command has that name",
        }],
        related: &["explain", "schema"],
        schema: Some(include_str!("../../../../../../schemas/commands/help.json")),
        ..Doc::EMPTY
    }],
    env: &[],
};

fn command() -> Command {
    Command::new("help")
        .about("Explain a concept or a command; with --json, print the whole catalog")
        .long_about(
            "With a topic, explain a concept that spans commands. With a command path, print that \
             command's full help. With neither, print the full help of fastgate and its topics. \
             Under --json, a topic prints its text, a command its catalog entry, and no name the \
             whole catalog.",
        )
        .arg(
            Arg::new("name")
                .value_name("TOPIC|COMMAND")
                .action(ArgAction::Append)
                .help("A topic, such as exit-codes, or a command path, such as config show"),
        )
}

fn run(ctx: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    let words: Vec<String> = m
        .get_many::<String>("name")
        .map(|v| v.cloned().collect())
        .unwrap_or_default();
    for_path(ctx.root, &words)
}

/// `fastgate help <words>`: none, a topic or a command path. No topic shares a command's name, so
/// the order of the two lookups never matters.
pub(crate) fn for_path(root: &Command, words: &[String]) -> Result<Outcome, Failure> {
    let joined = words.join(" ");
    if let Some(topic) = topics::find(&joined) {
        return Ok(Outcome::new().text(topic.body()).field(
            "topic",
            serde_json::json!({ "name": topic.name, "summary": topic.summary, "body": topic.body() }),
        ));
    }
    let path: Vec<&str> = words.iter().map(String::as_str).collect();
    let visible = tree::find(root, &path).is_some_and(|c| !c.is_hide_set());
    if words.is_empty() || visible {
        return entry_for(root, words);
    }
    Err(unknown(root, &joined).into())
}

/// The help the parser asked for, `fastgate <path> --help --json`: the entry of the command where
/// parsing stopped, or the whole catalog for `fastgate` itself. Never a topic.
pub(crate) fn entry_for(root: &Command, path: &[String]) -> Result<Outcome, Failure> {
    let words: Vec<&str> = path.iter().map(String::as_str).collect();
    let Some(cmd) = tree::find(root, &words).filter(|_| !path.is_empty()) else {
        return Ok(root_entry(root));
    };
    Ok(Outcome::new()
        .text(cmd.clone().render_long_help().to_string())
        .field("entry", catalog::entry(cmd, &path.join(" "))))
}

/// The whole catalog, and for an agent the skill's nudge as the last line and as `skill_hint`.
fn root_entry(root: &Command) -> Outcome {
    let nudge = nudge::for_this_process();
    let text = nudge::append(root.clone().render_long_help().to_string(), nudge.as_ref());
    let outcome = Outcome::new()
        .text(text)
        .field("catalog", catalog::catalog(root));
    match nudge {
        Some(nudge) => outcome.field("skill_hint", nudge),
        None => outcome,
    }
    .next("fastgate help selection")
}

fn unknown(root: &Command, name: &str) -> Diagnostic {
    let mut names: Vec<String> = topics::ALL.iter().map(|t| t.name.to_owned()).collect();
    names.extend(tree::paths(root));
    let d = suggest::unknown(
        &code::UNKNOWN_TOPIC,
        format!("no help topic or command is named `{name}`"),
        name,
        &names,
        |c| format!("fastgate help {c}"),
        "fastgate help",
    );
    if suggest::closest(name, &names).is_some() {
        return d;
    }
    d.note(format!("topics: {}", topics_list()))
}

fn topics_list() -> String {
    topics::ALL
        .iter()
        .map(|t| t.name)
        .collect::<Vec<_>>()
        .join(", ")
}
