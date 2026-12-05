//! The command catalog, read from the built parser and the registered docs: every command with its
//! usage, summary, examples, related commands and variables, and every flag with its default and
//! allowed values as fields.

use super::spec::{Doc, EnvVar, Example};
use super::{exits, tree};
use clap::{Arg, ArgAction, Command};
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct Catalog {
    pub program: &'static str,
    pub version: &'static str,
    pub exit_codes: &'static [exits::ExitCode],
    /// Flags every command takes, such as `--json`.
    pub global_flags: Vec<Flag>,
    /// Flags only `fastgate` itself takes, such as `--version`.
    pub root_flags: Vec<Flag>,
    /// Every `FASTGATE_*` variable any command reads.
    pub environment: Vec<EnvVar>,
    pub commands: Vec<Entry>,
    pub topics: Vec<TopicEntry>,
}

#[derive(Debug, Serialize)]
pub struct TopicEntry {
    pub name: &'static str,
    pub summary: &'static str,
}

#[derive(Debug, Serialize)]
pub struct Entry {
    /// The command path, such as `config show`.
    pub path: String,
    pub group: Option<super::spec::Group>,
    pub summary: String,
    pub description: String,
    pub usage: String,
    pub examples: Vec<Example>,
    /// Command lines that fail; each may start with `NAME=value` words.
    pub failing: Vec<Example>,
    pub related: Vec<String>,
    /// The `FASTGATE_*` variables the command reads.
    pub environment: Vec<EnvVar>,
    pub exit_codes: Vec<ExitPair>,
    pub flags: Vec<Flag>,
    pub arguments: Vec<Flag>,
    pub subcommands: Vec<String>,
    /// Whether `fastgate schema <path>` prints a schema for this command's document.
    pub has_schema: bool,
}

#[derive(Debug, Serialize)]
pub struct ExitPair {
    pub code: u8,
    pub meaning: String,
}

/// A flag or a positional argument.
#[derive(Debug, Serialize)]
pub struct Flag {
    pub name: String,
    pub long: Option<String>,
    pub short: Option<String>,
    pub value_name: Option<String>,
    pub takes_value: bool,
    pub help: String,
    pub default: Option<String>,
    pub values: Vec<String>,
    pub required: bool,
    pub repeatable: bool,
}

/// The whole catalog of the built tree `root`.
pub fn catalog(root: &Command) -> Catalog {
    let mut environment: Vec<EnvVar> = Vec::new();
    for spec in crate::commands::ALL {
        for v in spec.env {
            if !environment.iter().any(|e| e.name == v.name) {
                environment.push(*v);
            }
        }
    }
    Catalog {
        program: "fastgate",
        version: crate::version::shown(),
        exit_codes: exits::EXIT_CODES,
        global_flags: root
            .get_arguments()
            .filter(|a| a.is_global_set() && !a.is_hide_set())
            .map(flag)
            .collect(),
        root_flags: root
            .get_arguments()
            .filter(|a| !a.is_global_set() && !a.is_hide_set() && !is_help(a))
            .map(flag)
            .collect(),
        environment,
        commands: tree::paths(root)
            .iter()
            .filter_map(|p| {
                let words: Vec<&str> = p.split(' ').collect();
                tree::find(root, &words).map(|c| entry(c, p))
            })
            .collect(),
        topics: crate::commands::help::topics::ALL
            .iter()
            .map(|t| TopicEntry {
                name: t.name,
                summary: t.summary,
            })
            .collect(),
    }
}

/// One command's entry: what the parser knows, then what its doc adds.
pub fn entry(cmd: &Command, path: &str) -> Entry {
    let doc = tree::doc_of(path);
    let spec = tree::spec_of(path);
    Entry {
        path: path.to_owned(),
        group: (!path.contains(' '))
            .then(|| spec.map(|s| s.group))
            .flatten(),
        summary: cmd.get_about().map(|a| a.to_string()).unwrap_or_default(),
        description: cmd
            .get_long_about()
            .or(cmd.get_about())
            .map(|a| a.to_string())
            .unwrap_or_default(),
        usage: usage(cmd),
        examples: doc.map(|d| d.examples.to_vec()).unwrap_or_default(),
        failing: doc.map(|d| d.failing.to_vec()).unwrap_or_default(),
        related: doc
            .map(|d| d.related.iter().map(|r| (*r).to_owned()).collect())
            .unwrap_or_default(),
        environment: spec.map(|s| s.env_of(path).to_vec()).unwrap_or_default(),
        exit_codes: exit_pairs(doc),
        flags: cmd
            .get_arguments()
            .filter(|a| own_flag(a))
            .map(flag)
            .collect(),
        arguments: cmd
            .get_positionals()
            .filter(|a| !a.is_hide_set())
            .map(flag)
            .collect(),
        subcommands: cmd
            .get_subcommands()
            .filter(|s| !s.is_hide_set())
            .map(|s| s.get_name().to_owned())
            .collect(),
        has_schema: doc.and_then(|d| d.schema).is_some(),
    }
}

/// The doc's own exit codes, else the shared table.
fn exit_pairs(doc: Option<&Doc>) -> Vec<ExitPair> {
    let codes = match doc.map(|d| d.exit_codes) {
        Some(c) if !c.is_empty() => c.to_vec(),
        _ => exits::pairs(),
    };
    codes
        .into_iter()
        .map(|(code, meaning)| ExitPair {
            code,
            meaning: meaning.to_owned(),
        })
        .collect()
}

fn is_help(a: &Arg) -> bool {
    matches!(
        a.get_action(),
        ArgAction::Help | ArgAction::HelpShort | ArgAction::HelpLong
    )
}

/// A flag this command defines: not a positional, not hidden, not global, not `--help`.
pub fn own_flag(a: &Arg) -> bool {
    !a.is_positional()
        && !a.is_hide_set()
        && !a.is_global_set()
        && !is_help(a)
        && !matches!(a.get_action(), ArgAction::Version)
}

fn usage(cmd: &Command) -> String {
    let text = cmd.clone().render_usage().to_string();
    text.strip_prefix("Usage: ")
        .unwrap_or(&text)
        .trim()
        .to_owned()
}

fn flag(a: &Arg) -> Flag {
    let raw = a
        .get_long_help()
        .or(a.get_help())
        .map(|h| h.to_string())
        .unwrap_or_default();
    let (help, default) = lift_default(&raw);
    let clap_default: Vec<String> = a
        .get_default_values()
        .iter()
        .map(|v| v.to_string_lossy().into_owned())
        .collect();
    Flag {
        name: a.get_id().to_string(),
        long: a.get_long().map(|l| format!("--{l}")),
        short: a.get_short().map(|s| format!("-{s}")),
        value_name: a
            .get_value_names()
            .and_then(|v| v.first())
            .map(|v| v.to_string()),
        takes_value: a.get_action().takes_values(),
        help,
        default: if clap_default.is_empty() {
            default
        } else {
            Some(clap_default.join(","))
        },
        values: a
            .get_possible_values()
            .iter()
            .filter(|v| !v.is_hide_set())
            .map(|v| v.get_name().to_owned())
            .collect(),
        required: a.is_required_set(),
        repeatable: matches!(a.get_action(), ArgAction::Append | ArgAction::Count)
            || a.get_num_args().is_some_and(|n| n.max_values() > 1),
    }
}

/// Help text with its `[default: TEXT]` marker lifted out. A flag whose default is computed names it
/// this way, because clap's own default would be applied as a value. A variable is never marked by
/// hand: each command declares the variables it reads, and help generates their markers.
pub fn lift_default(help: &str) -> (String, Option<String>) {
    let mut text = help.to_owned();
    let default = take_marker(&mut text, "[default: ");
    (
        text.split_whitespace().collect::<Vec<_>>().join(" "),
        default,
    )
}

fn take_marker(text: &mut String, open: &str) -> Option<String> {
    let start = text.find(open)?;
    let end = start + text[start..].find(']')?;
    let value = text[start + open.len()..end].trim().to_owned();
    text.replace_range(start..=end, "");
    Some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_default_marker_becomes_a_field() {
        let (help, default) = lift_default("The project file [default: the first fastgate.toml]");
        assert_eq!(help, "The project file");
        assert_eq!(default.as_deref(), Some("the first fastgate.toml"));
        assert_eq!(lift_default("Plain"), ("Plain".to_owned(), None));
    }
}

#[cfg(test)]
mod tests;
