//! What a command module gives the frame, and what its `run` returns.
//!
//! A module exports one `pub const SPEC: Spec`. The frame builds the parser from `command`, adds the
//! help sections from `docs`, prints what `run` returns, and maps it to the exit code. A command never
//! prints and never defines `--json`: the frame owns stdout, stderr and the global `--json`, so every
//! command's output has one shape.

use clap::{ArgMatches, Command};
use fast_gate_diag::{Diagnostic, codes::cli as code};
use serde::Serialize;
use serde_json::{Map, Value};

/// The groups `fast-gate --help` lists commands in, in this order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Group {
    /// The few commands to start with. At most three commands take this group.
    Start,
    Results,
    Lint,
    Setup,
    Reference,
}

impl Group {
    pub const ALL: [Group; 5] = [
        Self::Start,
        Self::Results,
        Self::Lint,
        Self::Setup,
        Self::Reference,
    ];

    pub const fn title(self) -> &'static str {
        match self {
            Self::Start => "Start here",
            Self::Results => "See what happened",
            Self::Lint => "Lint and judge",
            Self::Setup => "Config, tools and storage",
            Self::Reference => "Help and reference",
        }
    }
}

/// One example: a command line an agent can run as it stands, and what it does.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Example {
    /// The whole command line, starting with `fast-gate`. Plain words only: no pipe, quote or
    /// redirect, because a test runs each example as an argument list.
    pub run: &'static str,
    /// What it does, in one line.
    pub does: &'static str,
}

/// The help sections of one command path, such as `config show`.
#[derive(Debug, Clone, Copy)]
pub struct Doc {
    /// The command path without `fast-gate`, such as `config show`.
    pub path: &'static str,
    /// Two or three examples. Together they use every flag the command defines.
    pub examples: &'static [Example],
    /// Command lines that fail, at least one for a command with a schema, so a test checks the
    /// failure document against the schema too. Each may start with `NAME=value` words that set
    /// variables, such as `FASTGATE_HOME= fast-gate home status`. They are in the catalog, not in
    /// help.
    pub failing: &'static [Example],
    /// Related command paths, such as `check`.
    pub related: &'static [&'static str],
    /// This command's own exit codes and their meaning. Empty means the codes every command uses.
    pub exit_codes: &'static [(u8, &'static str)],
    /// The JSON Schema of the command's `--json` document, beside the envelope every document shares,
    /// such as `include_str!("../../../../schemas/commands/config-show.json")`. `None` only for a
    /// command that groups subcommands and does nothing alone.
    pub schema: Option<&'static str>,
}

impl Doc {
    /// A base for `Doc { path, examples, ..Doc::EMPTY }`.
    pub const EMPTY: Doc = Doc {
        path: "",
        examples: &[],
        failing: &[],
        related: &[],
        exit_codes: &[],
        schema: None,
    };
}

/// What `run` returns: the outcome to print, or the diagnostics that stopped the command.
pub type Run = fn(&Ctx, &ArgMatches) -> Result<Outcome, Failure>;

/// One command module's definition.
#[derive(Debug, Clone, Copy)]
pub struct Spec {
    /// The top-level name, the same as `command().get_name()`.
    pub name: &'static str,
    pub group: Group,
    /// The parser definition: the command, its arguments and its subcommands, each with help text.
    pub command: fn() -> Command,
    /// Runs the command with the matches of this top-level command. A command with subcommands
    /// dispatches on `ArgMatches::subcommand` itself.
    pub run: Run,
    /// One entry per command path this module defines, the top level and every subcommand.
    pub docs: &'static [Doc],
}

impl Spec {
    /// The help sections for one command path, such as `config show`.
    pub fn doc(&self, path: &str) -> Option<&'static Doc> {
        self.docs.iter().find(|d| d.path == path)
    }
}

/// What every command may read about this invocation.
#[derive(Debug, Clone, Default)]
pub struct Ctx {
    /// `--json` was given: the frame prints one JSON document.
    pub json: bool,
    /// The command path that runs, such as `["config", "show"]`.
    pub path: Vec<String>,
}

/// What a command produced. The frame prints `text` for a person, or `fields` inside the JSON
/// document, and the diagnostics on stderr or inside the document.
#[derive(Debug, Default)]
pub struct Outcome {
    exit: u8,
    text: String,
    fields: Map<String, Value>,
    /// Fields JSON cannot hold. They count only when a JSON document is printed.
    field_errors: Vec<Diagnostic>,
    diagnostics: Vec<Diagnostic>,
    next: Vec<String>,
}

/// Keys the frame writes in every document, so a command field may not take them.
pub const ENVELOPE_KEYS: [&str; 6] = [
    "schema_version",
    "command",
    "ok",
    "exit_code",
    "diagnostics",
    "next",
];

impl Outcome {
    pub fn new() -> Self {
        Self::default()
    }

    /// The text a person reads on stdout.
    pub fn text(mut self, text: impl Into<String>) -> Self {
        self.text = text.into();
        self
    }

    /// One field of the JSON document. A value that cannot be serialized, or a key the envelope
    /// owns, becomes an internal error instead of a document that lies.
    pub fn field(mut self, key: &str, value: impl Serialize) -> Self {
        if ENVELOPE_KEYS.contains(&key) {
            return self.diagnostic(Diagnostic::error(
                &code::INTERNAL,
                format!("a command set the envelope key `{key}`"),
            ));
        }
        match serde_json::to_value(value) {
            Ok(v) => {
                self.fields.insert(key.to_owned(), v);
                self
            }
            Err(e) => {
                self.field_errors.push(Diagnostic::error(
                    &code::NOT_JSON,
                    format!("the field `{key}` cannot be written as JSON: {e}"),
                ));
                self
            }
        }
    }

    pub fn diagnostic(mut self, d: Diagnostic) -> Self {
        self.diagnostics.push(d);
        self
    }

    // Used by commands that report several diagnostics at once, such as `check`.
    #[allow(dead_code)]
    pub fn diagnostics(mut self, ds: impl IntoIterator<Item = Diagnostic>) -> Self {
        self.diagnostics.extend(ds);
        self
    }

    /// A command that usually follows this one.
    pub fn next(mut self, command: impl Into<String>) -> Self {
        self.next.push(command.into());
        self
    }

    /// An exit code the diagnostics alone do not give, such as 1 when a check ran and failed.
    // Used by commands that run a check that can fail.
    #[allow(dead_code)]
    pub fn exit(mut self, code: u8) -> Self {
        self.exit = code;
        self
    }

    /// The worse of the set exit code and the diagnostics' exit code.
    /// The diagnostics a reader sees: the command's own, and under JSON the fields JSON cannot hold.
    pub fn all_diagnostics(&self, json: bool) -> Vec<Diagnostic> {
        let mut all = self.diagnostics.clone();
        if json {
            all.extend(self.field_errors.iter().cloned());
        }
        all
    }

    /// The worse of the set exit code and the diagnostics' exit code, in this output mode.
    pub fn exit_code(&self, json: bool) -> u8 {
        self.exit
            .max(fast_gate_diag::exit_code(&self.all_diagnostics(json)))
    }

    pub fn parts(&self) -> (&str, &Map<String, Value>, &[String]) {
        (&self.text, &self.fields, &self.next)
    }
}

/// The diagnostics that stopped a command. `?` turns a [`Diagnostic`] into one.
#[derive(Debug)]
pub struct Failure(pub Vec<Diagnostic>);

impl From<Diagnostic> for Failure {
    fn from(d: Diagnostic) -> Self {
        Self(vec![d])
    }
}

impl From<Box<Diagnostic>> for Failure {
    fn from(d: Box<Diagnostic>) -> Self {
        Self(vec![*d])
    }
}

impl From<Vec<Diagnostic>> for Failure {
    fn from(ds: Vec<Diagnostic>) -> Self {
        Self(ds)
    }
}

impl Failure {
    /// The diagnostics' exit code. A failure that holds no error is a bug in the command, and a
    /// command that stopped without saying why proved nothing, so it exits 3.
    pub fn exit_code(&self) -> u8 {
        match fast_gate_diag::exit_code(&self.0) {
            0 => fast_gate_diag::ExitClass::CouldNotRun.code(),
            c => c,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_envelope_key_is_refused() {
        let o = Outcome::new().field("ok", true);
        assert_eq!(o.exit_code(true), 3);
    }

    #[test]
    fn the_set_exit_and_the_diagnostics_take_the_worse() {
        let o = Outcome::new().exit(1);
        assert_eq!(o.exit_code(false), 1);
        let o = o.diagnostic(Diagnostic::error(&code::USAGE, "u"));
        assert_eq!(o.exit_code(false), 2);
    }

    #[test]
    fn a_failure_with_only_warnings_exits_3() {
        let f = Failure::from(Diagnostic::warning(&code::USAGE, "w"));
        assert_eq!(f.exit_code(), 3);
    }
}
