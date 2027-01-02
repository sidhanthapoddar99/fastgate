//! The words that more than one kind of file uses, each with one type.

mod command;
mod need;
mod refresh;

pub use command::{CommandLine, Commands, Launch, Line, Program, Run};
pub use need::{ResourceOptions, ResourceUse, Several};
pub use refresh::{Fresh, FreshWord, Refresh, RefreshSteps};

/// Which earlier passes count.
pub use crate::config::keys::reuse::Reuse;

use crate::config::de::Sourced;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// One word with the place where it stands.
pub type Text = Sourced<String>;

/// A list of words or globs.
pub type Texts = Vec<Text>;

/// Values for `{name}` in the commands.
pub type Args = BTreeMap<String, Text>;

/// Variables of the programs that fastgate starts.
pub type Env = BTreeMap<String, Text>;

/// Globs mapped to the tests or packages that read matching non-built data files.
pub type DataReadersMap = BTreeMap<String, Sourced<Texts>>;

/// Puts the names of `wide` under `own`, whose values win.
pub(super) fn below<T: Clone>(own: &mut BTreeMap<String, T>, wide: &BTreeMap<String, T>) {
    for (name, value) in wide {
        own.entry(name.clone()).or_insert_with(|| value.clone());
    }
}

/// What must be different in each run, by the variable that gets it.
pub type Request = BTreeMap<String, Sourced<Requested>>;

/// One thing that fastgate gives out so that no two runs share it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum Requested {
    /// A free port of this computer.
    Port,
    /// A name that nobody else on this computer uses, of letters, digits and hyphens.
    Name,
    /// An empty folder, deleted afterwards.
    Folder,
}

impl Requested {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Port => "port",
            Self::Name => "name",
            Self::Folder => "folder",
        }
    }
}

/// The language of the code. It brings its lint, format and type check and its tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "lowercase")]
pub enum Language {
    /// Clippy, rustfmt and the tests of Cargo.
    Rust,
    /// Ruff, mypy or ty, and pytest.
    Python,
    /// oxlint, oxfmt, `bun check` or tsc, and Vitest, Jest or Bun. JavaScript files may be among
    /// them.
    TypeScript,
    /// As TypeScript, without a type check.
    JavaScript,
    /// The tests of `go test`.
    Go,
    /// C and C++, through CMake and CTest.
    C,
    /// `dotnet test`.
    CSharp,
}

impl Language {
    pub const ALL: [Self; 7] = [
        Self::Rust,
        Self::Python,
        Self::TypeScript,
        Self::JavaScript,
        Self::Go,
        Self::C,
        Self::CSharp,
    ];

    /// The word in a config, which is also the stem of the language's file.
    pub const fn word(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::Python => "python",
            Self::TypeScript => "typescript",
            Self::JavaScript => "javascript",
            Self::Go => "go",
            Self::C => "c",
            Self::CSharp => "csharp",
        }
    }

    pub fn of_word(word: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|language| language.word() == word)
    }
}

/// Which runs include a check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum When {
    /// Every run of the whole project, and every run with `--delta` whose changes reach it.
    #[default]
    Always,
    /// Only when a file that it reads changed: the same runs take it, and it answers from its last
    /// pass until then.
    Change,
    /// Only when someone names it, or with `--all`.
    Asked,
}
