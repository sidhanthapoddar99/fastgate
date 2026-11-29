//! The keys of `fast-gate.toml`, as typed structs. These types are the one definition of the file:
//! the loader reads them, the JSON Schema is generated from them, and `config explain` prints
//! their doc comments and defaults.

use crate::de::Sourced;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// `fast-gate.toml`, at the project root. The root is the base of every path in it.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
#[schemars(title = "fast-gate.toml")]
pub struct ProjectFile {
    /// The project's name and the files merged into this one.
    #[serde(default)]
    pub project: ProjectSection,
    /// Settings every target takes unless it sets its own.
    #[serde(default)]
    pub defaults: Defaults,
    /// How changed paths are found.
    #[serde(default)]
    pub selection: SelectionSection,
    /// The most of fast-gate's machine budget this project's runs may hold at once, across all
    /// its worktrees. Without it, a project may use the whole budget.
    #[serde(default)]
    pub share: ShareSection,
    /// Ownership rules, tried in order: a changed path takes the owner of the first rule whose
    /// `paths` match it and whose `except` does not. A path no rule matches runs every default
    /// target. Each target's `owns` adds a rule after all of these.
    #[serde(default)]
    pub rule: Vec<Sourced<RuleDef>>,
    /// Owners that are not targets, by name. A group reaches other names or selects targets.
    #[serde(default)]
    #[schemars(extend("propertyNames" = {"pattern": NAME_PATTERN}))]
    pub group: BTreeMap<String, Sourced<GroupDef>>,
    /// The checks fast-gate can run, by name.
    #[serde(default)]
    #[schemars(extend("propertyNames" = {"pattern": NAME_PATTERN}))]
    pub target: BTreeMap<String, Sourced<TargetDef>>,
}

/// The form of a target or group name: ASCII letters, digits, `-` and `_`, starting with a letter
/// or a digit. Names that start with `@` are reserved for fast-gate's own sets.
pub const NAME_PATTERN: &str = "^[A-Za-z0-9][A-Za-z0-9_-]*$";

/// The top-level keys of [`ProjectFile`], in file order.
pub const PROJECT_KEYS: &[&str] = &[
    "project",
    "defaults",
    "selection",
    "share",
    "rule",
    "group",
    "target",
];

#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct ProjectSection {
    /// The project's ID, which names its share of fast-gate's home. Without one, the project is
    /// named by its git common folder, so every worktree of a repository shares one ID.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<Sourced<String>>,
    /// Globs, relative to the project root, of more TOML files merged into this one in path
    /// order, such as `fast-gate.d/*.toml`. Each key may be set in one file only; `[[rule]]`
    /// lists join, this file's rules first.
    #[serde(default)]
    pub include: Vec<Sourced<String>>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Defaults {
    /// The tier a target runs in when it sets none.
    #[serde(default)]
    pub tier: Sourced<Tier>,
    /// The time budget of one test in the fast tier: whole numbers above zero with units `h`,
    /// `m`, `s` and `ms`, each once, largest first, such as `30s` or `1m30s`.
    #[serde(default = "default_budget")]
    #[schemars(regex(pattern = crate::build::duration::PATTERN), length(min = 1))]
    pub budget: Sourced<String>,
}

impl Default for Defaults {
    fn default() -> Self {
        Self {
            tier: Sourced::default(),
            budget: default_budget(),
        }
    }
}

fn default_budget() -> Sourced<String> {
    Sourced::default_value("30s".to_owned())
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct SelectionSection {
    /// Globs of untracked paths that never count as changed, such as installer output.
    #[serde(default)]
    pub ignore_untracked: Vec<Sourced<String>>,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct ShareSection {
    /// Threads: a count, such as `8`, or a percentage of fast-gate's thread budget, such as `50%`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(regex(pattern = crate::build::amount::THREADS_PATTERN))]
    pub cpu: Option<Sourced<String>>,
    /// Memory: a size, such as `32GiB`, or a percentage of fast-gate's memory budget.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(regex(pattern = crate::build::amount::MEMORY_PATTERN))]
    pub memory: Option<Sourced<String>>,
}

/// One ownership rule. It needs exactly one of `owner` and `ignore`.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
#[schemars(extend("oneOf" = [{"required": ["owner"]}, {"required": ["ignore"]}]))]
pub struct RuleDef {
    /// Globs, relative to the project root, that this rule matches. `*` stays inside one folder
    /// and `**` is a whole path component. At least one.
    #[schemars(length(min = 1))]
    pub paths: Vec<Sourced<String>>,
    /// Globs a path must not match for this rule to take it.
    #[serde(default)]
    pub except: Vec<Sourced<String>>,
    /// The target or group a matching path belongs to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<Sourced<String>>,
    /// `true`: a matching path is read by no check, such as documentation. A target's `reads`
    /// still select it.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("const" = true))]
    pub ignore: Option<Sourced<bool>>,
}

/// An owner that is not a target. It needs exactly one of `reaches` and `selects`.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
#[schemars(extend("oneOf" = [{"required": ["reaches"]}, {"required": ["selects"]}]))]
pub struct GroupDef {
    /// Targets or groups this group's changes reach, followed until nothing new is added.
    /// `@default` stands for every default target.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reaches: Option<Vec<Sourced<String>>>,
    /// Targets this group selects directly; their own `reaches` are not followed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selects: Option<Vec<Sourced<String>>>,
    /// What the group stands for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// One check fast-gate can run.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
#[schemars(extend("required" = ["runner", "command"]))]
pub struct TargetDef {
    /// The gate rung this target belongs to.
    #[serde(default)]
    pub rung: Rung,
    /// How the target runs.
    pub runner: Runner,
    /// For `runner = "command"`: the program and its arguments, run from the project root.
    /// Required for that runner.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 1), extend("prefixItems" = [{"type": "string", "minLength": 1}]))]
    pub command: Option<Sourced<Vec<String>>>,
    /// Which runs include this target.
    #[serde(default)]
    pub selection: Selection,
    /// The tier this target runs in. Defaults to `defaults.tier`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tier: Option<Tier>,
    /// Globs of paths this target owns. Each target's `owns` becomes a rule after every
    /// `[[rule]]`; a path that two targets' `owns` match is an error.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 1))]
    pub owns: Option<Sourced<Vec<Sourced<String>>>>,
    /// Targets or groups this target's own changes reach, followed until nothing new is added.
    #[serde(default)]
    pub reaches: Vec<Sourced<String>>,
    /// Globs of paths that select this target whatever their owner, even when a rule ignores them.
    #[serde(default)]
    pub reads: Vec<Sourced<String>>,
    /// Targets that run this one's work too. When one of them is selected, this one is not run.
    #[serde(default)]
    pub covered_by: Vec<Sourced<String>>,
    /// What the target checks.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// The gate rung a target belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Rung {
    Lint,
    Format,
    Typecheck,
    #[default]
    Test,
}

/// How a target runs. Each runner arrives with the stage that builds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Runner {
    /// Runs `command` and judges it by its exit code.
    Command,
}

/// Which runs include a target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Selection {
    /// In the full run, and selected by changes.
    #[default]
    Default,
    /// Selected by changes, but not part of the full run.
    Affected,
    /// Only by name: never selected by changes, never in the full run.
    OptIn,
}

/// The tier a target runs in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Tier {
    #[default]
    Fast,
    Heavy,
}
