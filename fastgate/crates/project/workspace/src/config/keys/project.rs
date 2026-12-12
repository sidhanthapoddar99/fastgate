//! The keys of `fastgate.toml`, as typed structs. These types are the one definition of the file:
//! the loader reads them, the JSON Schema is generated from them, and `config explain` prints
//! their doc comments and defaults.

use crate::config::de::Sourced;
use crate::config::keys::beta::BetaSection;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// `fastgate.toml`, at the project root. The root is the base of every path in it.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
#[cfg_attr(feature = "schema", schemars(title = "fastgate.toml"))]
pub struct ProjectFile {
    /// Directory of the machine settings, relative to the project, absolute, or under the
    /// user's home with `~/`. Setting it in a file gives a warning on every load.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_dir: Option<Sourced<String>>,
    /// The project's name and the files merged into this one.
    #[serde(default)]
    pub project: ProjectSection,
    /// Settings every target takes unless it sets its own.
    #[serde(default)]
    pub defaults: Defaults,
    /// How changed paths are found.
    #[serde(default)]
    pub selection: SelectionSection,
    /// Directory exclusions for the declared results cache walk.
    #[serde(default)]
    pub cache: CacheSection,
    /// Where each run writes its log, `run.log`, and its report, `report.json`.
    #[serde(default)]
    pub log: LogSection,
    /// Optional checks for this project.
    #[serde(default)]
    pub beta: BetaSection,
    /// Named filesystem trees that can be read by targets outside Git's change list.
    #[serde(default)]
    #[cfg_attr(feature = "schema", schemars(extend("propertyNames" = {"pattern": NAME_PATTERN})))]
    pub external: BTreeMap<String, Sourced<ExternalDef>>,
    /// The most of fastgate's machine budget this project's runs may hold at once, across all
    /// its worktrees. Without it, a project may use the whole budget.
    #[serde(default)]
    pub share: ShareSection,
    /// How the Rust test targets of one Cargo workspace build.
    #[serde(default)]
    pub rust: RustSection,
    /// Ownership rules, tried in order: a changed path takes the owner of the first rule whose
    /// `paths` match it and whose `except` does not. A path no rule matches runs every default
    /// target. Each target's `owns` adds a rule after all of these.
    #[serde(default)]
    pub rule: Vec<Sourced<RuleDef>>,
    /// Owners that are not targets, by name. A group reaches other names or selects targets.
    #[serde(default)]
    #[cfg_attr(feature = "schema", schemars(extend("propertyNames" = {"pattern": NAME_PATTERN})))]
    pub group: BTreeMap<String, Sourced<GroupDef>>,
    /// The checks fastgate can run, by name.
    #[serde(default)]
    #[cfg_attr(feature = "schema", schemars(extend("propertyNames" = {"pattern": NAME_PATTERN})))]
    pub target: BTreeMap<String, Sourced<TargetDef>>,
    /// Test databases, by name: a shared server, a template per migration set, and a fresh copy
    /// for each test case.
    #[serde(default)]
    #[cfg_attr(feature = "schema", schemars(extend("propertyNames" = {"pattern": NAME_PATTERN})))]
    pub database: BTreeMap<String, Sourced<crate::config::keys::database::DatabaseDef>>,
    /// Steps several targets share, by name, such as staging a build that their tests read. A
    /// target that `needs` a step runs after it, and a step runs at most once per run.
    #[serde(default)]
    #[cfg_attr(feature = "schema", schemars(extend("propertyNames" = {"pattern": NAME_PATTERN})))]
    pub step: BTreeMap<String, Sourced<StepDef>>,
}

/// The form of a target or group name: ASCII letters, digits, `-` and `_`, starting with a letter
/// or a digit. Names that start with `@` are reserved for fastgate's own sets.
pub const NAME_PATTERN: &str = "^[A-Za-z0-9][A-Za-z0-9_-]*$";

/// The top-level keys of [`ProjectFile`], in file order.
pub const PROJECT_KEYS: &[&str] = &[
    "config-dir",
    "project",
    "defaults",
    "selection",
    "cache",
    "log",
    "beta",
    "external",
    "share",
    "rust",
    "rule",
    "group",
    "target",
    "database",
    "step",
];

/// `[cache]`: settings for input walks and the inherited run environment.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct CacheSection {
    /// Skip Git-ignored entries in declared input globs. Literal inputs still count.
    #[serde(default = "default_excludes")]
    pub git_ignore: Sourced<bool>,
    /// Checkout-relative folders or globs to read even if Git ignores them.
    #[serde(default)]
    pub include_ignored: Vec<Sourced<String>>,
    /// With git-ignore off, still skip the built-in list of Git-ignored directories in owner rules.
    #[serde(default = "default_excludes")]
    pub default_excludes: Sourced<bool>,
    /// Extra literal directory names to skip. A tracked path or an explicit input still counts.
    #[serde(default)]
    #[cfg_attr(feature = "schema", schemars(extend("items" = {"type": "string", "pattern": r"^[^/\\*?\[\]{}\x00]+$", "not": {"enum": [".", ".."]}})))]
    pub exclude: Vec<Sourced<String>>,
    /// Additional exact inherited environment names to remove before launching workloads.
    #[serde(default)]
    #[cfg_attr(
        feature = "schema",
        schemars(schema_with = "crate::config::session_environment::schema")
    )]
    pub strip_session_env: Vec<Sourced<String>>,
    /// How inherited environment variables reach tests: `inherit` keeps everything outside the
    /// session noise list (default); `strict` forwards only declared variables (`env` and
    /// `pass-env`) and the built-in tool list.
    #[serde(default)]
    pub env_mode: Sourced<EnvMode>,
    /// Exact inherited environment names kept for workloads: in `inherit` mode they override
    /// built-in session stripping; in `strict` mode they are forwarded beside `env` and the
    /// built-in tool list.
    #[serde(default)]
    #[cfg_attr(
        feature = "schema",
        schemars(schema_with = "crate::config::session_environment::pass_env_schema")
    )]
    pub pass_env: Vec<Sourced<String>>,
}

/// How inherited environment variables reach tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum EnvMode {
    /// Inherit fastgate's environment after session noise and locale normalization.
    #[default]
    Inherit,
    /// Forward only declared variables (`env` and `pass-env`) and the built-in tool list.
    Strict,
}

impl Default for CacheSection {
    fn default() -> Self {
        Self {
            git_ignore: default_excludes(),
            include_ignored: Vec::new(),
            default_excludes: default_excludes(),
            exclude: Vec::new(),
            strip_session_env: Vec::new(),
            env_mode: Sourced::default(),
            pass_env: Vec::new(),
        }
    }
}

fn default_excludes() -> Sourced<bool> {
    Sourced::default_value(true)
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct ProjectSection {
    /// The project's ID, which names its share of fastgate's home. Without one, the project is
    /// named by its git common folder, so every worktree of a repository shares one ID.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<Sourced<String>>,
    /// Globs of more TOML files merged in path order, such as `fastgate.d/*.toml`. A path
    /// starts from the project root, /, or the user's home with ~/. Each key may be set in
    /// one file only; `[[rule]]`
    /// lists join, this file's rules first.
    #[serde(default)]
    pub include: Vec<Sourced<String>>,
    /// Show new or worsening performance insights after a text run. Defaults to true.
    /// False silences the text suggestions while preserving the structured reports.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_insights: Option<Sourced<bool>>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Defaults {
    /// The tier a target runs in when it sets none.
    #[serde(default)]
    pub tier: Sourced<Tier>,
    /// The time budget of one test in the fast tier: whole numbers above zero with units `h`,
    /// `m`, `s` and `ms`, each once, largest first, such as `30s` or `1m30s`.
    #[serde(default = "default_budget")]
    #[cfg_attr(feature = "schema", schemars(regex(pattern = fastgate_base::duration::PATTERN), length(min = 1)))]
    pub budget: Sourced<String>,
    /// Stop the selection after the first failing case, then run its neighbours.
    #[serde(rename = "fail_fast", default = "default_fail_fast")]
    pub fail_fast: Sourced<bool>,
}

impl Default for Defaults {
    fn default() -> Self {
        Self {
            tier: Sourced::default(),
            budget: default_budget(),
            fail_fast: default_fail_fast(),
        }
    }
}

/// `[log]`: each run's log, the readable progress and results, and its report, the document
/// `--json` prints. `--log` names the file for one run, and `--headless` always writes one.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct LogSection {
    /// Write `run.log` and `report.json` for every run, in every output mode.
    #[serde(default = "default_log_enabled")]
    pub enabled: Sourced<bool>,
    /// The folder for per-run logs and reports. It must resolve beneath fastgate's home `logs/`
    /// folder. Defaults to the project's managed log directory.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub dir: Option<Sourced<String>>,
}

impl Default for LogSection {
    fn default() -> Self {
        Self {
            enabled: default_log_enabled(),
            dir: None,
        }
    }
}

fn default_log_enabled() -> Sourced<bool> {
    Sourced::default_value(true)
}

fn default_budget() -> Sourced<String> {
    Sourced::default_value("30s".to_owned())
}

fn default_fail_fast() -> Sourced<bool> {
    Sourced::default_value(true)
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct SelectionSection {
    /// Globs of untracked paths that never count as changed, such as installer output.
    #[serde(default)]
    pub ignore_untracked: Vec<Sourced<String>>,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct ShareSection {
    /// Threads: a count, such as `8`, or a percentage of fastgate's thread budget, such as `50%`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(regex(pattern = fastgate_base::amount::THREADS_PATTERN)))]
    pub cpu: Option<Sourced<String>>,
    /// Memory: a size, such as `32GiB`, or a percentage of fastgate's memory budget.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(regex(pattern = fastgate_base::amount::MEMORY_PATTERN)))]
    pub memory: Option<Sourced<String>>,
}

/// `[rust]`: how the Rust test targets of one Cargo workspace build. Targets build together when
/// they agree on their folder, command wrapper, variables, steps, manifest, output folder and
/// profile, and each names its packages. A target with features builds with them when it names one
/// package by its name, each feature is that package's own, and every other such target that names
/// that package asks the same features of it. Cargo then turns them on in that package, and in
/// others only where its feature table carries them. Targets that name their kinds build with
/// those that name theirs, and targets that take Cargo's default kinds with each other.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct RustSection {
    /// Build a run's Rust targets that agree with one `cargo test --no-run` for all their
    /// declared packages, so Cargo compiles each crate once. `false` gives every target its own
    /// Cargo call.
    #[serde(default = "default_build_once")]
    pub build_once: Sourced<bool>,
    /// What a run that selects exactly one of those targets builds: `alone`, its own packages with
    /// their own features, or `group`, every target it agrees with, with the features they get
    /// together.
    #[serde(default)]
    pub one_target: Sourced<OneTarget>,
    /// Override selected fields of Cargo's default test profile.
    #[serde(default)]
    pub test_profile: super::test_profile::TestProfile,
}

impl Default for RustSection {
    fn default() -> Self {
        Self {
            build_once: default_build_once(),
            one_target: Sourced::default(),
            test_profile: Default::default(),
        }
    }
}

fn default_build_once() -> Sourced<bool> {
    Sourced::default_value(true)
}

/// What a run with exactly one Rust target of a build group builds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum OneTarget {
    /// The target's own packages, with their own features.
    #[default]
    Alone,
    /// The whole group, with the features its packages get together.
    Group,
}

/// An explicitly named filesystem tree, with the targets that read its files.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct ExternalDef {
    /// Directory relative to the project root, absolute, or prefixed with ~/ for the user's home.
    pub root: Sourced<String>,
    /// Targets that must run when the tree's earlier contents cannot be established.
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub targets: Vec<Sourced<String>>,
}

/// One ownership rule. It needs exactly one of `owner` and `ignore`.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
#[cfg_attr(feature = "schema", schemars(extend("oneOf" = [{"required": ["owner"]}, {"required": ["ignore"]}])))]
pub struct RuleDef {
    /// Globs, relative to the project root, that this rule matches. `*` stays inside one folder
    /// and `**` is a whole path component. At least one.
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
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
    #[cfg_attr(feature = "schema", schemars(extend("const" = true)))]
    pub ignore: Option<Sourced<bool>>,
}

/// An owner that is not a target. It needs exactly one of `reaches` and `selects`.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
#[cfg_attr(feature = "schema", schemars(extend("oneOf" = [{"required": ["reaches"]}, {"required": ["selects"]}])))]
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

pub use super::target::{RunIgnored, Rung, Runner, Selection, StepDef, TargetDef, Tier};
