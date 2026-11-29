//! What a command module gives the frame, and what its `run` returns.
//!
//! A module exports one `pub const SPEC: Spec`. The frame builds the parser from `command`, adds the
//! help sections from `docs`, prints what `run` returns, and maps it to the exit code. A command never
//! prints and never defines `--json`: the frame owns stdout, stderr and the global `--json`, so every
//! command's output has one shape.

use clap::{ArgMatches, Command};
use fast_gate_diag::{Diagnostic, ExitClass, Severity, codes::cli as code};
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

/// A `FASTGATE_*` variable a command reads. The name and the default come from the owning crate's
/// constants, so help, the catalog and the code name the same variable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct EnvVar {
    pub name: &'static str,
    /// What it sets, in one line.
    pub meaning: &'static str,
    /// The value when it is unset, or `None` when unset means "not given".
    pub default: Option<&'static str>,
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
    /// The `FASTGATE_*` variables this path reads, when they are fewer than its module's, such as
    /// none for a subcommand that loads no config. `None` means the module's whole list.
    pub env: Option<&'static [EnvVar]>,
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
        env: None,
    };
}

/// What `run` returns: the outcome to print, or the diagnostics that stopped the command.
pub type Run = fn(&Ctx<'_>, &ArgMatches) -> Result<Outcome, Failure>;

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
    /// Every `FASTGATE_*` variable the module's commands read. Help prints a path's own list (see
    /// [`Doc::env`]), and the catalog lists them; this whole list feeds the unknown-variable warning.
    pub env: &'static [EnvVar],
}

impl Spec {
    /// The help sections for one command path, such as `config show`.
    pub fn doc(&self, path: &str) -> Option<&'static Doc> {
        self.docs.iter().find(|d| d.path == path)
    }

    /// The variables one command path reads: its doc's own list, or else the module's.
    pub fn env_of(&self, path: &str) -> &'static [EnvVar] {
        self.doc(path).and_then(|d| d.env).unwrap_or(self.env)
    }
}

/// What every command may read about this invocation.
#[derive(Debug, Clone)]
pub struct Ctx<'a> {
    /// `--json` was given: the frame prints one JSON document.
    pub json: bool,
    /// The command path that runs, such as `["config", "show"]`.
    pub path: Vec<String>,
    /// The built parser, for commands that describe other commands, such as `help`.
    pub root: &'a Command,
}

/// The exit a command that ran can claim beyond its diagnostics. A crash is not here: only the
/// frame's panic handling exits 70.
// The failing variants are used by commands that run checks, such as `check`.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Exit {
    #[default]
    Passed,
    /// A check ran and failed.
    Failed,
    /// The command line or a config file is wrong.
    Usage,
    /// A check could not run or could not be judged.
    CouldNotRun,
}

impl Exit {
    pub const fn code(self) -> u8 {
        match self {
            Self::Passed => 0,
            Self::Failed => ExitClass::Failed.code(),
            Self::Usage => ExitClass::Usage.code(),
            Self::CouldNotRun => ExitClass::CouldNotRun.code(),
        }
    }
}

/// What a command produced. The frame prints `text` for a person, or `fields` inside the JSON
/// document, and the diagnostics on stderr or inside the document.
#[derive(Debug, Default)]
pub struct Outcome {
    exit: Exit,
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

    /// An exit the diagnostics alone do not give, such as [`Exit::Failed`] when a check ran and
    /// failed.
    // Used by commands that run a check that can fail.
    #[allow(dead_code)]
    pub fn exit(mut self, exit: Exit) -> Self {
        self.exit = exit;
        self
    }

    /// The diagnostics a reader sees: the command's own, and under JSON the fields JSON cannot hold.
    pub fn all_diagnostics(&self, json: bool) -> Vec<Diagnostic> {
        let mut all = self.diagnostics.clone();
        if json {
            all.extend(self.field_errors.iter().cloned());
        }
        if self.exit.code() >= ExitClass::Usage.code() && !has_error(&all) {
            all.push(unexplained());
        }
        all
    }

    /// The worse of the set exit and the diagnostics' exit code, in this output mode.
    pub fn exit_code(&self, json: bool) -> u8 {
        self.exit
            .code()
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
    /// The diagnostics to print. A failure that holds no error is a bug in the command, and a
    /// command that stopped without saying why proved nothing, so the frame adds `FG1999`.
    pub fn diagnostics(&self) -> Vec<Diagnostic> {
        let mut all = self.0.clone();
        if !has_error(&all) {
            all.push(unexplained());
        }
        all
    }

    /// The exit code of [`Failure::diagnostics`]: never 0.
    pub fn exit_code(&self) -> u8 {
        fast_gate_diag::exit_code(&self.diagnostics())
    }
}

fn has_error(ds: &[Diagnostic]) -> bool {
    ds.iter().any(|d| d.severity == Severity::Error)
}

/// The error the frame adds when a command stopped, or claimed a failing exit, without one.
fn unexplained() -> Diagnostic {
    Diagnostic::error(
        &code::INTERNAL,
        "the command stopped without an error that says why",
    )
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
        let o = Outcome::new().exit(Exit::Failed);
        assert_eq!(o.exit_code(false), 1);
        let o = o.diagnostic(Diagnostic::error(&code::USAGE, "u"));
        assert_eq!(o.exit_code(false), 2);
    }

    #[test]
    fn a_failing_exit_with_no_error_gets_fg1999() {
        let o = Outcome::new().exit(Exit::Usage);
        assert_eq!(o.exit_code(false), 3);
        assert_eq!(o.all_diagnostics(false)[0].code.id, "FG1999");
    }

    #[test]
    fn a_failure_with_no_error_gets_fg1999_and_exits_3() {
        for f in [
            Failure::from(Diagnostic::warning(&code::USAGE, "w")),
            Failure::from(Vec::new()),
        ] {
            assert_eq!(f.exit_code(), 3);
            assert!(f.diagnostics().iter().any(|d| d.code.id == "FG1999"));
        }
    }
}
