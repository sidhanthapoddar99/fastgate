//! The keys of `fastgate.toml`, as typed structs. These types are the one definition of the file:
//! the loader reads them, the JSON Schema is generated from them, and `config explain` prints
//! their doc comments and defaults.

use super::audit::Audit;
use crate::de::Sourced;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// `fastgate.toml`, at the project root. The root is the base of every path in it.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
#[schemars(title = "fastgate.toml")]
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
    /// Settings for auditing a target's observed inputs.
    #[serde(default)]
    pub audit: Audit,
    /// Directory exclusions for the declared results cache walk.
    #[serde(default)]
    pub cache: CacheSection,
    /// Where each run writes its log, `run.log`, and its report, `report.json`.
    #[serde(default)]
    pub log: LogSection,
    /// Named filesystem trees that can be read by targets outside Git's change list.
    #[serde(default)]
    #[schemars(extend("propertyNames" = {"pattern": NAME_PATTERN}))]
    pub external: BTreeMap<String, Sourced<ExternalDef>>,
    /// The most of fastgate's machine budget this project's runs may hold at once, across all
    /// its worktrees. Without it, a project may use the whole budget.
    #[serde(default)]
    pub share: ShareSection,
    /// Optional command, run from the project root in the final gate rung after
    /// fastgate's own check. The command runs even when the diff selects no work.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 1), extend("prefixItems" = [{"type": "string", "minLength": 1}]))]
    pub gate_check: Option<Sourced<Vec<String>>>,
    /// Reasoned exceptions to native source coverage in changed and delta gates.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gate_coverage_exempt: Vec<Sourced<GateCoverageExemption>>,
    /// Ownership rules, tried in order: a changed path takes the owner of the first rule whose
    /// `paths` match it and whose `except` does not. A path no rule matches runs every default
    /// target. Each target's `owns` adds a rule after all of these.
    #[serde(default)]
    pub rule: Vec<Sourced<RuleDef>>,
    /// Owners that are not targets, by name. A group reaches other names or selects targets.
    #[serde(default)]
    #[schemars(extend("propertyNames" = {"pattern": NAME_PATTERN}))]
    pub group: BTreeMap<String, Sourced<GroupDef>>,
    /// The checks fastgate can run, by name.
    #[serde(default)]
    #[schemars(extend("propertyNames" = {"pattern": NAME_PATTERN}))]
    pub target: BTreeMap<String, Sourced<TargetDef>>,
    /// Test databases, by name: a shared server, a template per migration set, and a fresh copy
    /// for each test case.
    #[serde(default)]
    #[schemars(extend("propertyNames" = {"pattern": NAME_PATTERN}))]
    pub database: BTreeMap<String, Sourced<crate::keys::database::DatabaseDef>>,
    /// Steps several targets share, by name, such as staging a build that their tests read. A
    /// target that `needs` a step runs after it, and a step runs at most once per run.
    #[serde(default)]
    #[schemars(extend("propertyNames" = {"pattern": NAME_PATTERN}))]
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
    "audit",
    "cache",
    "log",
    "external",
    "share",
    "gate-check",
    "gate-coverage-exempt",
    "rule",
    "group",
    "target",
    "database",
    "step",
];

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct GateCoverageExemption {
    /// Globs relative to the project root.
    #[schemars(length(min = 1))]
    pub paths: Vec<String>,
    /// The gate rungs that may omit coverage for these paths.
    #[schemars(length(min = 1))]
    pub rungs: Vec<GateCoverageRung>,
    /// Why these source files are intentionally outside the selected checks.
    #[schemars(extend("pattern" = r"\S"))]
    pub reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum GateCoverageRung {
    Lint,
    Typecheck,
}

impl GateCoverageExemption {
    pub fn matcher(&self) -> Result<globset::GlobSet, String> {
        if self.reason.trim().is_empty() {
            return Err("give the coverage exemption a nonblank reason".into());
        }
        if self.paths.is_empty() || self.rungs.is_empty() {
            return Err("the coverage exemption needs at least one path and rung".into());
        }
        let mut set = globset::GlobSetBuilder::new();
        for path in &self.paths {
            set.add(fastgate_select::matcher::project_glob(path)?);
        }
        set.build().map_err(|error| error.to_string())
    }
}

/// `[cache]`: settings for input walks and the inherited run environment.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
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
    #[schemars(extend("items" = {"type": "string", "pattern": r"^[^/\\*?\[\]{}\x00]+$", "not": {"enum": [".", ".."]}}))]
    pub exclude: Vec<Sourced<String>>,
    /// Additional exact inherited environment names to remove before launching workloads.
    #[serde(default)]
    #[schemars(schema_with = "crate::session_environment::schema")]
    pub strip_session_env: Vec<Sourced<String>>,
}

impl Default for CacheSection {
    fn default() -> Self {
        Self {
            git_ignore: default_excludes(),
            include_ignored: Vec::new(),
            default_excludes: default_excludes(),
            exclude: Vec::new(),
            strip_session_env: Vec::new(),
        }
    }
}

fn default_excludes() -> Sourced<bool> {
    Sourced::default_value(true)
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize, JsonSchema)]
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
    /// Declare that results do not depend on untraced native state such as entropy. `fastgate run`
    /// then traces targets with no `cache-inputs`, as `--cache` does, so their passes can be
    /// reused. With `result-cache-clock-ttl`, a `./` command target runs with only the environment
    /// it declares, which keys its pass.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deterministic_apart_from_traced_inputs: Option<Sourced<bool>>,
    /// Maximum age of a result that may depend on the live clock. Omit to keep the clock unbound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(regex(pattern = crate::build::duration::PATTERN), length(min = 1))]
    pub result_cache_clock_ttl: Option<Sourced<String>>,
    /// Show new or worsening performance insights after a text run. Defaults to true.
    /// False silences the text suggestions while preserving the structured reports.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_insights: Option<Sourced<bool>>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Defaults {
    /// Rust test engine. Defaults to bundled nextest (`fastgate`). Set `nextest` for
    /// external cargo-nextest or `cargo-test` for Cargo’s test harness.
    #[serde(default)]
    pub rust_runner: Sourced<RustRunner>,
    /// The tier a target runs in when it sets none.
    #[serde(default)]
    pub tier: Sourced<Tier>,
    /// The time budget of one test in the fast tier: whole numbers above zero with units `h`,
    /// `m`, `s` and `ms`, each once, largest first, such as `30s` or `1m30s`.
    #[serde(default = "default_budget")]
    #[schemars(regex(pattern = crate::build::duration::PATTERN), length(min = 1))]
    pub budget: Sourced<String>,
    /// Stop the selection after the first failing case, then run its neighbours.
    #[serde(rename = "fail_fast", default = "default_fail_fast")]
    pub fail_fast: Sourced<bool>,
}

impl Default for Defaults {
    fn default() -> Self {
        Self {
            rust_runner: Sourced::default(),
            tier: Sourced::default(),
            budget: default_budget(),
            fail_fast: default_fail_fast(),
        }
    }
}

/// `[log]`: each run's log, the readable progress and results, and its report, the document
/// `--json` prints. `--log` names the file for one run, and `--headless` always writes one.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct LogSection {
    /// Write `run.log` and `report.json` for every run, in every output mode.
    #[serde(default = "default_log_enabled")]
    pub enabled: Sourced<bool>,
    /// The folder that keeps one folder per run, named by the run's ID: relative to the project,
    /// absolute, such as `/tmp/fastgate`, or under the user's home with `~/`. Without it, the
    /// project's runs folder in fastgate's home keeps them, in `logs/`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 1))]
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

/// The engine for all Rust targets in a project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum RustRunner {
    Nextest,
    #[default]
    #[serde(rename = "fastgate")]
    FastGate,
    CargoTest,
}

fn default_budget() -> Sourced<String> {
    Sourced::default_value("30s".to_owned())
}

fn default_fail_fast() -> Sourced<bool> {
    Sourced::default_value(true)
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
    /// Threads: a count, such as `8`, or a percentage of fastgate's thread budget, such as `50%`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(regex(pattern = crate::build::amount::THREADS_PATTERN))]
    pub cpu: Option<Sourced<String>>,
    /// Memory: a size, such as `32GiB`, or a percentage of fastgate's memory budget.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(regex(pattern = crate::build::amount::MEMORY_PATTERN))]
    pub memory: Option<Sourced<String>>,
}

/// An explicitly named filesystem tree, with the targets that read its files.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct ExternalDef {
    /// Directory relative to the project root, absolute, or prefixed with ~/ for the user's home.
    pub root: Sourced<String>,
    /// Targets that must run when the tree's earlier contents cannot be established.
    #[schemars(length(min = 1))]
    pub targets: Vec<Sourced<String>>,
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

pub use super::target::{RunIgnored, Rung, Runner, Selection, StepDef, TargetDef, Tier};
