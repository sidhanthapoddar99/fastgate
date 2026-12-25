//! `refresh`: how a service makes its data new, and how fresh a group of tests wants it.

use super::command::{CommandLine, Commands};
use crate::config::de::Sourced;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The `refresh` of a service: only its commands, or the long form.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename = "$shape", rename_all = "lowercase")]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(feature = "schema", schemars(untagged, rename = "Refresh"))]
pub enum Refresh {
    Words(CommandLine),
    List(Vec<Sourced<CommandLine>>),
    Table(Box<RefreshSteps>),
}

/// The long form of a service's `refresh`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct RefreshSteps {
    /// The commands that make the service's data new, or that make one copy of it.
    pub run: Sourced<Commands>,
    /// One call makes as many copies as `$FASTGATE_COPIES` says, and writes the variables of each
    /// one to `$FASTGATE_ENV.1`, `$FASTGATE_ENV.2` and so on, also when only one is asked for.
    /// Normal: `false`, one call for each copy.
    #[serde(default)]
    pub several: Sourced<bool>,
    /// Ends one copy after its test, with the variables of that copy. Normal: none, so the copies
    /// go with the service.
    pub cleanup: Option<Sourced<Commands>>,
}

impl Sourced<Refresh> {
    /// The long form, whichever way it was written.
    pub fn steps(&self) -> RefreshSteps {
        let short = |value| RefreshSteps {
            run: Sourced {
                value,
                source: self.source.clone(),
                key: self.key.clone(),
            },
            several: Sourced::default(),
            cleanup: None,
        };
        match &self.value {
            Refresh::Words(words) => short(Commands::Words(words.clone())),
            Refresh::List(lines) => short(Commands::List(lines.clone())),
            Refresh::Table(steps) => (**steps).clone(),
        }
    }
}

/// How fresh a group of tests wants a service.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename = "$shape", rename_all = "lowercase")]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(feature = "schema", schemars(untagged, rename = "Fresh"))]
pub enum Fresh {
    /// `true`: fresh once for the group, which has the service to itself.
    Switch(bool),
    /// `each-test`: a copy for each test.
    Word(FreshWord),
}

/// The word that `refresh` takes in a boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum FreshWord {
    EachTest,
}
