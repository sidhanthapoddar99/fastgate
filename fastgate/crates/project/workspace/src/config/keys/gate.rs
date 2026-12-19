//! `[gate]`: what `fastgate gate` may leave out on purpose.

use crate::config::de::Sourced;
use crate::select::Rung;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// `[gate]`: the gate's own settings.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct GateSection {
    /// The rungs this project checks nothing in, on purpose. A gate whose config has no unit for
    /// a rung that is not listed here cannot pass, because a rung that checked nothing would read
    /// as green. A listed rung must have no unit.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub without: Vec<Sourced<GateRung>>,
}

/// A gate rung that a project's config can leave empty.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum GateRung {
    /// Lint and format units.
    Lint,
    /// Typecheck units.
    Typecheck,
}

impl GateRung {
    /// The rung's name in the gate's report.
    pub fn name(self) -> &'static str {
        match self {
            Self::Lint => "lint",
            Self::Typecheck => "typecheck",
        }
    }

    /// The unit rungs this gate rung runs: the lint rung runs lint and format units.
    pub fn units(self) -> &'static [Rung] {
        match self {
            Self::Lint => &[Rung::Lint, Rung::Format],
            Self::Typecheck => &[Rung::Typecheck],
        }
    }
}
