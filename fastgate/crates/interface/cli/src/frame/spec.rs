//! What a command module gives the frame, and what its `run` returns.
//!
//! A module exports one `pub const SPEC: Spec`. The frame builds the parser from `command`, adds the
//! help sections from `docs`, prints what `run` returns, and maps it to the exit code. A command never
//! prints and never defines `--json`: the frame owns stdout, stderr and the global `--json`, so every
//! command's output has one shape.

use clap::{ArgMatches, Command};
use serde::Serialize;

// `Exit` is for commands that run checks, such as `check`.
pub(crate) use super::outcome::Exit;
pub(crate) use super::outcome::{Failure, Outcome};

/// The groups `fastgate --help` lists commands in, in this order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Group {
    /// The few commands to start with. At most three commands take this group.
    Start,
    Results,
    Lint,
    Setup,
    Reference,
    /// Commands few runs need, such as `uninstall`. Only the long help lists them, so `-h` stays
    /// within one screen.
    Rare,
}

impl Group {
    pub(crate) const ALL: [Group; 6] = [
        Self::Start,
        Self::Results,
        Self::Lint,
        Self::Setup,
        Self::Reference,
        Self::Rare,
    ];

    pub(crate) const fn title(self) -> &'static str {
        match self {
            Self::Start => "Start here",
            Self::Results => "See what happened",
            Self::Lint => "Lint and judge",
            Self::Setup => "Config, tools and storage",
            Self::Reference => "Help and reference",
            Self::Rare => "Rarely needed",
        }
    }

    /// Whether `-h` lists this group; the long help lists every group.
    pub(crate) const fn in_short_help(self) -> bool {
        !matches!(self, Self::Rare)
    }
}

/// One example: a command line an agent can run as it stands, and what it does.
#[derive(Debug, Clone, Copy, Serialize)]
pub(crate) struct Example {
    /// The whole command line, starting with `fastgate`. Plain words only: no pipe, quote or
    /// redirect, because a test runs each example as an argument list.
    pub run: &'static str,
    /// What it does, in one line.
    pub does: &'static str,
}

/// A `FASTGATE_*` variable a command reads. The name and the default come from the owning crate's
/// constants, so help, the catalog and the code name the same variable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub(crate) struct EnvVar {
    pub name: &'static str,
    /// What it sets, in one line.
    pub meaning: &'static str,
    /// The value when it is unset, or `None` when unset means "not given".
    pub default: Option<&'static str>,
}

/// The help sections of one command path, such as `config show`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Doc {
    /// The command path without `fastgate`, such as `config show`.
    pub path: &'static str,
    /// Two or three examples. Together they use every flag the command defines.
    pub examples: &'static [Example],
    /// Command lines that fail, at least one for a command with a schema, so a test checks the
    /// failure document against the schema too. Each may start with `NAME=value` words that set
    /// variables, such as `FASTGATE_HOME= fastgate home status`. They are in the catalog, not in
    /// help.
    pub failing: &'static [Example],
    /// Related command paths, such as `check`.
    pub related: &'static [&'static str],
    /// This command's own exit codes and their meaning. Empty means the codes every command uses.
    pub exit_codes: &'static [(u8, &'static str)],
    /// The JSON Schema of the command's `--json` document, beside the envelope every document shares,
    /// such as `include_str!("../../../../../schemas/commands/config-show.json")`. `None` only for a
    /// command that groups subcommands and does nothing alone.
    pub schema: Option<&'static str>,
    /// The `FASTGATE_*` variables this path reads, when they are fewer than its module's, such as
    /// none for a subcommand that loads no config. `None` means the module's whole list.
    pub env: Option<&'static [EnvVar]>,
    /// A pass-through wrapper, such as `wrap-db`: it runs a program for its caller, whose stdout,
    /// stderr and exit status belong to that program. The frame refuses `--json` for it, moves its
    /// own text to stderr, and lets only it return [`Exit::Child`](super::outcome::Exit::Child).
    pub wrapper: bool,
}

impl Doc {
    /// A base for `Doc { path, examples, ..Doc::EMPTY }`.
    pub(crate) const EMPTY: Doc = Doc {
        path: "",
        examples: &[],
        failing: &[],
        related: &[],
        exit_codes: &[],
        schema: None,
        env: None,
        wrapper: false,
    };
}

/// What `run` returns: the outcome to print, or the diagnostics that stopped the command.
pub(crate) type Run = fn(&Ctx<'_>, &ArgMatches) -> Result<Outcome, Failure>;

/// Whether the public command needs a project before it can start. A command that
/// chooses its own checkout resolves that location before the common lookup.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Project {
    Anywhere,
    Required,
    When(fn(&ArgMatches) -> bool),
    After(fn(&ArgMatches) -> Result<(), Failure>),
}

/// One command module's definition.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Spec {
    /// The top-level name, the same as `command().get_name()`.
    pub name: &'static str,
    pub group: Group,
    pub project: Project,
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
    pub(crate) fn doc(&self, path: &str) -> Option<&'static Doc> {
        self.docs.iter().find(|d| d.path == path)
    }

    /// The variables one command path reads: its doc's own list, or else the module's.
    pub(crate) fn env_of(&self, path: &str) -> &'static [EnvVar] {
        self.doc(path).and_then(|d| d.env).unwrap_or(self.env)
    }
}

/// What every command may read about this invocation.
#[derive(Debug, Clone)]
pub(crate) struct Ctx<'a> {
    pub(crate) admission: &'a super::admission::Waits,
    pub(crate) live: Option<&'a super::events::Live>,
    pub(crate) run_config: Option<&'a Result<crate::commands::run::Prepared, Failure>>,
    /// Where the runs inside a gate's worker leave their times, for the gate's own end.
    pub(crate) gate_times: Option<&'a std::sync::Mutex<Vec<crate::runview::record::Pending>>>,
    pub(crate) event_address: Option<&'a fastgate_link::events::Endpoint>,
    /// Where a command leaves the cleanup that follows its answer.
    pub(crate) after_answer:
        Option<&'a std::sync::OnceLock<crate::commands::cache::daily::AfterAnswer>>,
    /// `--json` was given: the frame prints one JSON document.
    pub json: bool,
    /// This invocation is the worker of an outer run; it must already be inside a lease.
    pub run_worker: Option<super::WorkerPlan>,
    /// The command path that runs, such as `["config", "show"]`.
    pub path: Vec<String>,
    /// The built parser, for commands that describe other commands, such as `help`.
    pub root: &'a Command,
}
