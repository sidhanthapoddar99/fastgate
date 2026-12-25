//! What a file runs: one command, or a list of them.

use crate::config::de::Sourced;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::Deserialize;

/// One command as a list of words: the program and what it gets. No shell reads it. `{name}` takes
/// a value of `args`, `request` or `env`, `{project}` is the full path of the checkout, and `{{`
/// and `}}` are braces.
pub type CommandLine = Vec<String>;

/// One command, or a list of commands that run in order. When one fails, the later ones do not run.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename = "$shape", rename_all = "lowercase")]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(feature = "schema", schemars(untagged, rename = "Commands"))]
pub enum Commands {
    Words(CommandLine),
    List(Vec<Sourced<CommandLine>>),
}

/// One command, or a list of lines that run in order. When one fails, the later ones do not run.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename = "$shape", rename_all = "lowercase")]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(feature = "schema", schemars(untagged, rename = "Run"))]
pub enum Run {
    Words(CommandLine),
    List(Vec<Sourced<Line>>),
}

/// One line of `run`: a command, or a command with its options.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename = "$shape", rename_all = "lowercase")]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(feature = "schema", schemars(untagged, rename = "Line"))]
pub enum Line {
    Words(CommandLine),
    Table(Program),
}

/// A command with its options.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Program {
    /// The command.
    pub run: Sourced<CommandLine>,
    /// The program keeps running. fastgate watches it and ends it, so it needs no `cleanup`.
    /// Normal: `false`.
    #[serde(default)]
    pub background: Sourced<bool>,
}

/// One command as it starts, whichever way it was written.
#[derive(Debug, Clone, PartialEq)]
pub struct Launch {
    pub words: Sourced<CommandLine>,
    /// It keeps running, and fastgate ends it.
    pub background: bool,
}

/// `value` at the place of `at`.
fn placed<T, U>(at: &Sourced<T>, value: U) -> Sourced<U> {
    Sourced {
        value,
        source: at.source.clone(),
        key: at.key.clone(),
    }
}

impl Sourced<Commands> {
    /// Every command, in order, each with its own place.
    pub fn lines(&self) -> Vec<Sourced<CommandLine>> {
        match &self.value {
            Commands::Words(words) => vec![placed(self, words.clone())],
            Commands::List(lines) => lines.clone(),
        }
    }
}

impl Sourced<Run> {
    /// Every command, in order, each with its own place.
    pub fn launches(&self) -> Vec<Launch> {
        let foreground = |words| Launch {
            words,
            background: false,
        };
        match &self.value {
            Run::Words(words) => vec![foreground(placed(self, words.clone()))],
            Run::List(lines) => lines
                .iter()
                .map(|line| match &line.value {
                    Line::Words(words) => foreground(placed(line, words.clone())),
                    Line::Table(program) => Launch {
                        words: program.run.clone(),
                        background: program.background.value,
                    },
                })
                .collect(),
        }
    }
}
