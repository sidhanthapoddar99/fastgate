//! One block of a recipe: commands that make files which a check reads, and then end.

use crate::config::de::Sourced;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// One block of a recipe, by its full name, such as `engine.wasm`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct BlockDef {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Its commands, in order. When one fails, the later ones do not run.
    pub run: Vec<Sourced<Vec<String>>>,
    /// The folder where its commands start, below the project's main folder.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub root: Option<Sourced<String>>,
    /// Globs of the files it reads, from the project's main folder.
    pub reads: Vec<Sourced<String>>,
    /// Globs of the files it makes, from the project's main folder.
    pub writes: Vec<Sourced<String>>,
    /// The packages whose code it builds, with all that they use.
    pub packages: Vec<Sourced<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<Sourced<BlockLanguage>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub platform: Option<Sourced<String>>,
    /// The blocks it waits for, by their full names.
    pub depends_on: Vec<Sourced<String>>,
    /// Values for `{name}` in its commands and variables.
    pub args: BTreeMap<String, Sourced<String>>,
    pub env: BTreeMap<String, Sourced<String>>,
    /// The longest its commands may take together. The normal limit is 60 minutes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<Sourced<String>>,
    /// Free values that it gets for as long as it runs, by name.
    pub request: BTreeMap<String, Sourced<Requested>>,
    /// Commands that run at its end, also when it failed or was stopped.
    pub cleanup: Vec<Sourced<Vec<String>>>,
    /// `false` runs it each time a check needs it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reuse: Option<Sourced<bool>>,
    /// `false` runs it without the kernel's sandbox.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<Sourced<bool>>,
    /// A prefix that its commands run under.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wrap: Option<Sourced<Vec<String>>>,
}

/// The language of the code that a block builds or runs, whose files fastgate finds by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum BlockLanguage {
    Rust,
    Go,
    Python,
    TypeScript,
    JavaScript,
    C,
    CSharp,
}

impl BlockLanguage {
    /// Whether its code is named by `packages`.
    pub fn has_packages(self) -> bool {
        matches!(self, Self::Rust | Self::Go)
    }

    /// Whether fastgate follows the imports of a script that a command names.
    pub fn follows_scripts(self) -> bool {
        matches!(self, Self::Python | Self::TypeScript | Self::JavaScript)
    }
}

/// A value that no other run has at the same time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Requested {
    /// A free port on this computer.
    Port,
    /// A name of its own, such as that of a container or a database.
    Name,
    /// An empty folder.
    Folder,
}
