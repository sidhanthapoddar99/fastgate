//! One block of a recipe: commands that make files which a check reads, and then end.

use crate::config::de::Sourced;
pub use crate::config::form::keys::words::{Language, Requested};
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
    /// Globs of the files it reads, from the project's main folder. `None` says nothing, and an
    /// empty list says that it opens none beside those that its commands name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reads: Option<Vec<Sourced<String>>>,
    /// Globs of the files it makes, from the project's main folder.
    pub writes: Vec<Sourced<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ram_folder: Option<Sourced<String>>,
    /// The packages whose code it builds, with all that they use.
    pub packages: Vec<Sourced<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<Sourced<Language>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub platform: Option<Sourced<String>>,
    /// The blocks it waits for, by their full names.
    pub depends_on: Vec<Sourced<String>>,
    /// Values for `{name}` in its commands and variables.
    pub args: BTreeMap<String, Sourced<String>>,
    pub env: BTreeMap<String, Sourced<String>>,
    /// Names of its `env` that every check gets which names the block.
    pub export: Vec<Sourced<String>>,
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
    /// A prefix that its commands run under.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wrap: Option<Sourced<Vec<String>>>,
}
