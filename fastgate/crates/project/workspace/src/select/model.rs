//! The selection model: ordered ownership rules, groups and targets, each with the place it was written.
//!
//! The config loader builds a [`Model`] and this crate validates it. A name in `owner`, `reaches`,
//! `selects` or `covered_by` must name a target or a group, or be [`DEFAULT_SET`]. Globs are
//! compiled with `/` as a literal separator: `*` stays inside one folder and `**` is a whole path
//! component.

use fastgate_diag::Location;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The name that stands for every target whose selection is [`SelectionKind::Default`].
pub const DEFAULT_SET: &str = "@default";

/// Everything selection needs from a project's config.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Model {
    /// Ownership rules in the order they are tried: every explicit `[[rule]]` in file order, then
    /// one rule per target `owns`, in target-name order. The first rule that matches a path wins.
    pub rules: Vec<Rule>,
    /// Owners that are not targets, by name.
    pub groups: BTreeMap<String, Group>,
    /// Targets, by name. A name is either a target or a group, never both.
    pub targets: BTreeMap<String, Target>,
    /// Untracked paths that never count as changed, such as installer output.
    pub ignore_untracked: Vec<Pattern>,
}

/// One glob and where it was written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pattern {
    pub glob: String,
    pub source: Location,
}

/// A name in `reaches`, `selects`, `covered_by` or `follows`, and where it was written. Layers merge, so
/// the place of the list's owner may be in another file than the name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Name {
    pub name: String,
    pub source: Location,
}

/// Where a rule came from, because two `owns` rules matching one path is an error, while
/// explicit rules resolve overlaps by order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleOrigin {
    /// A `[[rule]]` entry.
    Explicit,
    /// A target's `owns` list, sugar for a rule placed after every explicit one.
    Owns { target: String },
}

/// What a matched path does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleAction {
    /// The path belongs to this target or group.
    Owner(String),
    /// The path is read by no check, such as documentation. A target's `reads` still select it.
    Ignore,
}

/// One ownership rule. A path matches when one of `paths` matches it and none of `except` does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub paths: Vec<Pattern>,
    pub except: Vec<Pattern>,
    pub action: RuleAction,
    pub origin: RuleOrigin,
    /// Where the rule itself was written.
    pub source: Location,
}

/// An owner that is not a target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub edges: GroupEdges,
    pub description: Option<String>,
    pub source: Location,
}

/// A group either reaches names, which are followed until nothing new is added, or selects
/// targets directly, which are not followed further. Never both.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupEdges {
    Reaches(Vec<Name>),
    Selects(Vec<Name>),
}

/// The gate rung a target belongs to.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Deserialize, Serialize,
)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum Rung {
    Lint,
    Format,
    Typecheck,
    #[default]
    Test,
}

/// Which runs include a target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Deserialize, Serialize)]
#[cfg_attr(
    feature = "schema",
    derive(schemars::JsonSchema),
    schemars(rename = "Selection")
)]
#[serde(rename_all = "kebab-case")]
pub enum SelectionKind {
    /// In the full run, and selected by changes.
    #[default]
    Default,
    /// Selected by changes, but not part of the full run.
    Affected,
    /// Only by name: never selected by changes, never in the full run.
    OptIn,
}

/// The tier a target runs in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum Tier {
    #[default]
    Fast,
    Heavy,
}

/// A target: one check fastgate can run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub rung: Rung,
    pub selection: SelectionKind,
    pub tier: Tier,
    /// Names this target's own changes reach, followed until nothing new is added.
    pub reaches: Vec<Name>,
    /// Paths that select this target directly, whatever their owner, even when a rule ignores them.
    pub reads: Vec<Pattern>,
    /// Targets that run this one's work too. When one of them is selected, this one is not run,
    /// and the plan keeps it as covered, with its own reasons.
    pub covered_by: Vec<Name>,
    /// For a lint, format or typecheck target: the targets and groups whose selection selects it,
    /// such as the test target of the folder it lints. A check unit of another rung follows what
    /// the changes select, so the test plan stays as it is. Empty for a test target.
    pub follows: Vec<Name>,
    pub description: Option<String>,
    /// Where the target's table was written.
    pub source: Location,
}
