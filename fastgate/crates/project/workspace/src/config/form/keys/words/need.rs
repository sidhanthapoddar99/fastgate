//! How a boundary names a service: by its name, or by its name with options.

use super::Args;
use super::refresh::Fresh;
use crate::config::de::Sourced;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::num::NonZeroU32;

/// One entry of `resources`: `database.postgres`, or `database.postgres: { refresh: each-test }`.
/// The file's name alone means all services of the file.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename = "$shape", rename_all = "lowercase")]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(feature = "schema", schemars(untagged, rename = "ResourceUse"))]
pub enum ResourceUse {
    /// The service as it is.
    Word(String),
    /// One name with its options.
    Table(
        #[cfg_attr(feature = "schema", schemars(extend("minProperties" = 1, "maxProperties" = 1)))]
        BTreeMap<String, Sourced<ResourceOptions>>,
    ),
}

/// How this group of tests uses the service.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct ResourceOptions {
    /// `true`: fresh once, and this group has the service to itself. `each-test`: a copy for each
    /// test. Normal: the tests use the service as it is.
    pub refresh: Option<Sourced<Fresh>>,
    /// Other values for the service's `args`. They give a service of its own.
    #[serde(default)]
    pub args: Args,
    /// So many of this group's tests may use the service at the same time. Normal: as the service
    /// says.
    pub at_once: Option<Sourced<NonZeroU32>>,
}

/// An entry of `resources` that names more or less than one service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Several;

impl ResourceUse {
    /// The name with its options, or [`Several`] when the entry is a table with another number of
    /// names than one.
    pub fn parts(&self) -> Result<(&str, Option<&Sourced<ResourceOptions>>), Several> {
        match self {
            Self::Word(name) => Ok((name, None)),
            Self::Table(entries) => {
                let mut entries = entries.iter();
                match (entries.next(), entries.next()) {
                    (Some((name, options)), None) => Ok((name, Some(options))),
                    _ => Err(Several),
                }
            }
        }
    }
}
