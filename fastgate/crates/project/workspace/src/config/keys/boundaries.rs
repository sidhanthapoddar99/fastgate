//! `[boundaries]`: the settings every boundary inherits unless it sets its own.

use crate::config::de::Sourced;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// `[boundaries]`: settings every boundary inherits. It names no paths; each boundary's own file,
/// `.fastgate/boundaries/<name>.toml`, does, and a setting there wins over the same setting here.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct BoundariesSection {
    /// Whether documentation counts as an input of every boundary: `exclude`, the default, leaves
    /// Markdown, README, LICENSE, CHANGELOG and what is no code in a `docs/` folder out; `include`
    /// counts them like any other file. A boundary's own `docs` wins.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub docs: Option<Sourced<Docs>>,
}

/// Whether documentation counts as an input of a boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum Docs {
    /// Leave documentation out: an edit to it selects no test and keeps every pass. An `include`
    /// or a target's `reads` still counts the doc it names.
    #[default]
    Exclude,
    /// Count documentation like any other file of the boundary.
    Include,
}

impl BoundariesSection {
    /// The docs setting of a boundary that sets `own`: its own, else this block's, else `exclude`.
    pub fn docs(&self, own: Option<&Sourced<Docs>>) -> Docs {
        own.or(self.docs.as_ref())
            .map_or(Docs::Exclude, |docs| docs.value)
    }
}
