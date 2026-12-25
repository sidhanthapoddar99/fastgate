//! `lint`, `format` and `typecheck`, of a boundary or of a whole language.

use super::Places;
use crate::config::de::Sourced;
use crate::config::form::keys::words::{Text, Texts};
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::Deserialize;
use std::collections::BTreeMap;

/// A check that comes by itself: `false` turns it off, a table changes it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename = "$shape", rename_all = "lowercase")]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(feature = "schema", schemars(untagged, rename = "{T}OrOff"))]
pub enum Switch<T> {
    /// `false`: there is none.
    Switch(bool),
    Table(T),
}

impl<T: Default + Clone> Switch<T> {
    /// The check's settings, or `None` when it is off.
    pub fn on(&self) -> Option<T> {
        match self {
            Self::Switch(false) => None,
            Self::Switch(true) => Some(T::default()),
            Self::Table(table) => Some(table.clone()),
        }
    }
}

/// The lint of the code. It waits for nothing. Only clippy, which checks the types on its way,
/// waits for the recipes of `typecheck`.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Lint {
    /// Files that are not checked. They still count for the tests. Normal: none.
    #[serde(default)]
    pub except: Texts,
    /// More words for the tool, such as `[--no-default-features]`. Normal: none.
    #[serde(default)]
    pub flags: Texts,
    /// The system it looks at. Only for Rust. Normal: the boundary's.
    pub platform: Option<Text>,
    /// Cargo features. Only for Rust. Normal: the packages' own.
    #[serde(default)]
    pub features: Texts,
    /// Clippy also checks tests, examples and benches. Only for Rust. Normal: the language's file.
    pub all_targets: Option<Sourced<bool>>,
    /// Clippy leaves out the packages of other people. Only for Rust. Normal: the language's file.
    pub no_deps: Option<Sourced<bool>>,
    /// Run this check in a tool call of its own instead of sharing one with other boundaries.
    /// Normal: false.
    pub alone: Option<Sourced<bool>>,
    /// More runs of this check, by name, with other flags or for another system. One is called
    /// `<boundary>.lint-<name>`. Normal: none.
    #[serde(default)]
    pub also: BTreeMap<String, Sourced<More>>,
}

/// The format check of the code. It waits for nothing.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Format {
    /// Files that are not checked. They still count for the tests. Normal: none.
    #[serde(default)]
    pub except: Texts,
    /// More words for the tool. Normal: none.
    #[serde(default)]
    pub flags: Texts,
    /// Run this check in a tool call of its own instead of sharing one with other boundaries.
    /// Normal: false.
    pub alone: Option<Sourced<bool>>,
}

/// The type check of the code.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Typecheck {
    /// Files that are not checked. They still count for the tests. Normal: none.
    #[serde(default)]
    pub except: Texts,
    /// More words for the tool. Normal: none.
    #[serde(default)]
    pub flags: Texts,
    /// The system it looks at. Only for Rust. Normal: the boundary's.
    pub platform: Option<Text>,
    /// Cargo features. Only for Rust. Normal: the packages' own.
    #[serde(default)]
    pub features: Texts,
    /// Clippy also checks tests, examples and benches. Only for Rust. Normal: the language's file.
    pub all_targets: Option<Sourced<bool>>,
    /// Clippy leaves out the packages of other people. Only for Rust. Normal: the language's file.
    pub no_deps: Option<Sourced<bool>>,
    /// Run this check in a tool call of its own instead of sharing one with other boundaries.
    /// Normal: false.
    pub alone: Option<Sourced<bool>>,
    /// The project file of TypeScript, such as `web/tsconfig.check.json`, or a list of them. Each is
    /// checked. Normal: the `tsconfig.json` at the root of the code or above it.
    pub project: Option<Sourced<Places>>,
    /// Recipes that make files which the type check reads. The boundary's own `recipes` are for its
    /// tests only. Normal: none.
    #[serde(default)]
    pub recipes: Texts,
    /// More runs of this check, by name, with other flags or for another system. One is called
    /// `<boundary>.typecheck-<name>`. Normal: none.
    #[serde(default)]
    pub also: BTreeMap<String, Sourced<More>>,
}

/// One more run of a lint or a type check. It takes nothing from the first run.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct More {
    /// More words for the tool. Normal: none.
    #[serde(default)]
    pub flags: Texts,
    /// The system it looks at. Only for Rust. Normal: the boundary's.
    pub platform: Option<Text>,
    /// Cargo features. Only for Rust. Normal: the packages' own.
    #[serde(default)]
    pub features: Texts,
    /// Run this check in a tool call of its own instead of sharing one with other boundaries.
    /// Normal: false.
    pub alone: Option<Sourced<bool>>,
}
