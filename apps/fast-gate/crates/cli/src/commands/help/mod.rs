//! `fast-gate help [<topic>|<command>]`: a concept, one command's full page, or, under `--json`, the
//! whole catalog generated from the parser.

pub mod topics;

use crate::frame::catalog;
use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use crate::frame::tree;
use clap::{Arg, ArgAction, ArgMatches, Command};
use fast_gate_diag::{Diagnostic, codes::cli as code};

pub const SPEC: Spec = Spec {
    name: "help",
    group: Group::Start,
    command,
    run,
    docs: &[Doc {
        path: "help",
        examples: &[
            Example {
                run: "fast-gate help selection",
                does: "Explain how a change selects targets",
            },
            Example {
                run: "fast-gate help explain",
                does: "Print the full page of one command, the same as fast-gate explain --help",
            },
            Example {
                run: "fast-gate help --json",
                does: "Print every command, flag, default and example as one JSON document",
            },
        ],
        failing: &[Example {
            run: "fast-gate help no-such-topic",
            does: "Exit 2: no topic or command has that name",
        }],
        related: &["explain", "schema"],
        schema: Some(include_str!("../../../../../schemas/commands/help.json")),
        ..Doc::EMPTY
    }],
};

fn command() -> Command {
    Command::new("help")
        .about("Explain a concept or a command; with --json, print the whole catalog")
        .long_about(
            "With a topic, explain a concept that spans commands. With a command path, print that \
             command's full help. With neither, print the full help of fast-gate and its topics. \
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

fn run(_ctx: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    let root = tree::tree();
    let words: Vec<String> = m
        .get_many::<String>("name")
        .map(|v| v.cloned().collect())
        .unwrap_or_default();
    for_path(&root, &words)
}

/// Help for these words: none, a topic or a command path.
pub fn for_path(root: &Command, words: &[String]) -> Result<Outcome, Failure> {
    if words.is_empty() {
        return Ok(Outcome::new()
            .text(root.clone().render_long_help().to_string())
            .field("catalog", catalog::catalog(root))
            .next("fast-gate help <topic>"));
    }
    let joined = words.join(" ");
    if let Some(topic) = topics::find(&joined) {
        return Ok(Outcome::new().text(topic.body()).field(
            "topic",
            serde_json::json!({ "name": topic.name, "summary": topic.summary, "body": topic.body() }),
        ));
    }
    let path: Vec<&str> = words.iter().map(String::as_str).collect();
    match tree::find(root, &path) {
        Some(cmd) => Ok(Outcome::new()
            .text(cmd.clone().render_long_help().to_string())
            .field("entry", catalog::entry(cmd, &joined))),
        None => Err(unknown(root, &joined).into()),
    }
}

fn unknown(root: &Command, name: &str) -> Diagnostic {
    let mut names: Vec<String> = topics::ALL.iter().map(|t| t.name.to_owned()).collect();
    names.extend(tree::paths(root));
    let d = Diagnostic::error(
        &code::UNKNOWN_TOPIC,
        format!("no help topic or command is named `{name}`"),
    );
    match closest(name, &names) {
        Some(c) => d
            .note(format!("the closest match is `{c}`"))
            .next(format!("fast-gate help {c}")),
        None => d.note(format!("topics: {}", topics_list())),
    }
}

fn topics_list() -> String {
    topics::ALL
        .iter()
        .map(|t| t.name)
        .collect::<Vec<_>>()
        .join(", ")
}

/// The candidate closest to `word`, when one is close enough to be a typo.
pub fn closest<'a>(word: &str, candidates: &'a [String]) -> Option<&'a str> {
    candidates
        .iter()
        .map(|c| {
            let score = strsim::normalized_levenshtein(&word.to_lowercase(), &c.to_lowercase());
            (score, c)
        })
        .filter(|(score, _)| *score >= 0.6)
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, c)| c.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_typo_finds_the_closest_name() {
        let names = vec!["exit-codes".to_owned(), "selection".to_owned()];
        assert_eq!(closest("exit-code", &names), Some("exit-codes"));
        assert_eq!(closest("zzzz", &names), None);
    }
}
