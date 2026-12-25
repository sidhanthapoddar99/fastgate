//! `gate`: what `fastgate gate` may leave out on purpose.

use crate::config::de::Sourced;
use crate::select::Rung;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// `gate`: the gate's own settings.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct GateSection {
    /// The rungs this project checks nothing in, on purpose. A gate whose config has no unit for
    /// a rung that is not listed here cannot pass, because a rung that checked nothing would read
    /// as green. A listed rung must have no unit.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub without: Vec<Sourced<GateRung>>,
    /// The paths each rung leaves unchecked on purpose: a changed source a glob here matches needs
    /// no unit's pass on that rung. The units still run, a finding in such a file still fails
    /// the rung, and selection does not change.
    #[serde(
        default,
        rename = "without-paths",
        skip_serializing_if = "WithoutPathsSection::is_empty"
    )]
    pub without_paths: WithoutPathsSection,
    /// The rungs that no boundary has a check for, although `without` doesn't name them. The files
    /// of `.fastgate/` say it, so no file has this key.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "schema", schemars(skip))]
    pub empty: Vec<Sourced<GateRung>>,
    /// The paths that no check looks at, because their boundary has none of the kind or leaves
    /// them out. The files of `.fastgate/` say it, so no file has this key.
    #[serde(default, skip_serializing_if = "WithoutPathsSection::is_empty")]
    #[cfg_attr(feature = "schema", schemars(skip))]
    pub unchecked: WithoutPathsSection,
    /// Whether a changed file that no boundary has makes the gate red. `strict` of
    /// `.fastgate/fastgate.yaml` says it, so no file has this key.
    #[serde(
        default,
        rename = "unowned-code",
        skip_serializing_if = "std::ops::Not::not"
    )]
    #[cfg_attr(feature = "schema", schemars(skip))]
    pub unowned_code: bool,
}

/// `[gate.without-paths]`: globs relative to the project root, per rung.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct WithoutPathsSection {
    /// Changed sources the lint rung need not prove, such as `scripts/**`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lint: Vec<Sourced<String>>,
    /// Changed sources the typecheck rung need not prove, such as `tests/fixtures/**`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub typecheck: Vec<Sourced<String>>,
}

impl WithoutPathsSection {
    pub fn is_empty(&self) -> bool {
        self.lint.is_empty() && self.typecheck.is_empty()
    }

    /// The globs for one rung.
    pub fn of(&self, rung: GateRung) -> &[Sourced<String>] {
        match rung {
            GateRung::Lint => &self.lint,
            GateRung::Typecheck => &self.typecheck,
        }
    }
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
    /// Both rungs, in gate order.
    pub const ALL: [Self; 2] = [Self::Lint, Self::Typecheck];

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
