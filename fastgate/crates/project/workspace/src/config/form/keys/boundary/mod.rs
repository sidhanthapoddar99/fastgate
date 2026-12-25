//! `.fastgate/boundaries/<name>.yaml`: one part of the code with its checks.

mod checks;
mod group;

pub use checks::{Format, Lint, More, Switch, Typecheck};
pub use group::{Custom, Group, Ignored, Kind, Report, TestTool};

use super::words::{Env, Language, ResourceUse, Reuse, Text, Texts, When};
use crate::config::de::Sourced;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::Deserialize;
use std::collections::BTreeMap;

/// `.fastgate/boundaries/<name>.yaml`. With only `paths` and `language`, lint, format, type check
/// and all tests come by themselves. A group of tests is called `<file>.<group>`.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(title = ".fastgate/boundaries/<name>.yaml")
)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Boundary {
    /// What this part of the code is. Normal: none.
    pub description: Option<Text>,
    /// The files that belong to it, as globs from the project's main folder. A `!` leaves files
    /// out. The order counts: the last match wins.
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub paths: Texts,
    /// Other boundaries whose files its checks need too. Normal: none.
    #[serde(default)]
    pub uses: Texts,
    /// The one language of its code. Without one it has only `custom`.
    pub language: Option<Sourced<Language>>,
    /// The system that lint and type check look at, such as `wasm32-unknown-unknown`. Only for Rust.
    /// Normal: this computer.
    pub platform: Option<Text>,
    /// The folder of its `Cargo.toml`, `pyproject.toml` or `package.json`, or a list of them.
    /// Normal: every one that fastgate finds under `paths` or above them.
    pub root: Option<Sourced<Places>>,

    /// Recipes that every group of tests waits for. A group's own are added. Normal: none.
    #[serde(default)]
    pub recipes: Texts,
    /// Services that every group of tests uses. A group's own are added. Normal: none.
    #[serde(default)]
    pub resources: Vec<Sourced<ResourceUse>>,
    /// Files that count for every group of tests and every `custom`. A group's own are added.
    /// Normal: none.
    pub reads: Option<Texts>,
    /// Variables of all its tests and `custom`. They win over `checks.env`, name by name. Normal:
    /// none.
    #[serde(default)]
    pub env: Env,
    /// Words that go before every program of its tests and `custom`. `[]` is none. Normal: `checks.wrap`.
    pub wrap: Option<Sourced<Vec<String>>>,
    /// Which runs include its tests and `custom`: `always`, `change` or `asked`. Normal: `always`.
    pub when: Option<Sourced<When>>,
    /// How long one whole group of tests or `custom` may take. Normal: `checks.limit`.
    #[cfg_attr(feature = "schema", schemars(regex(pattern = fastgate_base::duration::PATTERN), length(min = 1)))]
    pub limit: Option<Text>,
    /// How long one single test may take. Normal: the language's file, then `checks.case-limit`.
    #[cfg_attr(feature = "schema", schemars(regex(pattern = fastgate_base::duration::PATTERN), length(min = 1)))]
    pub case_limit: Option<Text>,
    /// Whether its tests may run side by side, and its `custom` may use more than one thread. Normal:
    /// for the tests `checks.parallel`, and none for a `custom`, because only its command knows.
    pub parallel: Option<Sourced<bool>>,
    /// Which earlier passes count: `true`, `whole` or `false`. Normal: `checks.reuse`.
    pub reuse: Option<Sourced<Reuse>>,
    /// Variables of the shell that its tests and `custom` keep or remove, besides those of `checks`.
    #[serde(default)]
    pub variables: Kept,
    /// Cargo's build folder for its tests. Only for Rust. Normal: the language's file.
    pub target_dir: Option<Text>,

    /// The lint of its code. `false` turns it off. Normal: on, when the project has the tool.
    pub lint: Option<Sourced<Switch<Lint>>>,
    /// The format check of its code. `false` turns it off. Normal: on, when the project has the
    /// tool.
    pub format: Option<Sourced<Switch<Format>>>,
    /// The type check of its code. `false` turns it off. Normal: on, when the project has the tool.
    pub typecheck: Option<Sourced<Switch<Typecheck>>>,
    /// Groups of tests, by name. `false` says that fastgate runs none of its tests. Normal: one
    /// group, `unit`, with all tests.
    pub test: Option<Sourced<Switch<Groups>>>,
    /// Your own commands, by name, for what fastgate does not know. Normal: none.
    #[serde(default)]
    pub custom: BTreeMap<String, Sourced<Custom>>,
}

/// Groups of tests, by name.
pub type Groups = BTreeMap<String, Sourced<Group>>;

impl Boundary {
    /// The groups that the boundary names.
    pub fn groups(&self) -> impl Iterator<Item = (&String, &Sourced<Group>)> {
        let test = self.test.as_ref().map(|test| &test.value);
        let table = test.and_then(|test| match test {
            Switch::Table(groups) => Some(groups),
            Switch::Switch(_) => None,
        });
        table.into_iter().flatten()
    }
}

/// Which variables of the shell a boundary keeps or removes for its tests and `custom`.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Kept {
    /// Names that are handed on. Their values count for the pass. Normal: none.
    #[serde(default)]
    #[cfg_attr(
        feature = "schema",
        schemars(schema_with = "crate::config::session_environment::pass_env_schema")
    )]
    pub keep: Texts,
    /// Names taken away before its tests and `custom` start. Normal: none.
    #[serde(default)]
    #[cfg_attr(
        feature = "schema",
        schemars(schema_with = "crate::config::session_environment::schema")
    )]
    pub remove: Texts,
}

/// One path, or a list of paths.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename = "$shape", rename_all = "lowercase")]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(feature = "schema", schemars(untagged, rename = "Places"))]
pub enum Places {
    Word(String),
    Words(Texts),
}

impl Sourced<Places> {
    /// Every path, each with its place in the file.
    pub fn each(&self) -> Texts {
        match &self.value {
            Places::Word(path) => vec![Sourced {
                value: path.clone(),
                source: self.source.clone(),
                key: self.key.clone(),
            }],
            Places::Words(paths) => paths.clone(),
        }
    }
}
