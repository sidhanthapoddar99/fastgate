//! The keys of the model, as typed structs. `form::lower` writes them from the files of
//! `.fastgate/`, and the loader reads them back with the place that each value came from.

use crate::config::de::Sourced;
use crate::config::keys::reuse::Reuse;
use crate::config::keys::share_builds::ShareBuilds;
use crate::config::keys::skip::SkipDef;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The whole project in the model's words. The project root is the base of every path in it.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
#[cfg_attr(feature = "schema", schemars(title = "fastgate.toml", extend(
    "required" = ["boundary"],
    "allOf" = [
        {"if": {"properties": {"boundary": {"additionalProperties": {"not": {"required": ["runner"]}}}}},
         "then": {"properties": {"target": {"additionalProperties": {"required": ["runner"]}}}}},
        {"if": {"properties": {"boundary": {"additionalProperties": {"not": {"anyOf": [{"required": ["command"]}, {"required": ["per-file"]}]}}}}},
         "then": {"properties": {"target": {"additionalProperties": {
             "if": {"required": ["runner"], "properties": {"runner": {"const": "command"}}},
             "then": {"anyOf": [{"required": ["command"]}, {"required": ["per-file"]}]}
         }}}}},
        {"if": {"properties": {"boundary": {"additionalProperties": {"not": {"required": ["parts"]}}}}},
         "then": {"properties": {"target": {"additionalProperties": {
             "if": {"required": ["runner"], "properties": {"runner": {"const": "parts"}}},
             "then": {"required": ["parts"]}
         }}}}},
        {"if": {"properties": {"boundary": {"additionalProperties": {"not": {"required": ["version"]}}}}},
         "then": {"properties": {"target": {"additionalProperties": {
             "if": {"required": ["runner"], "properties": {"runner": {"enum": ["ruff", "oxlint", "oxfmt", "mypy", "ty", "tsc", "clippy", "rustfmt"]}}},
             "then": {"required": ["version"]}
         }}}}}
    ]
)))]
pub struct ProjectFile {
    /// The compiled rules of the project's .fastignore files.
    #[serde(skip)]
    pub fastignore: crate::config::FastIgnore,
    /// Project identity, minimum fastgate version and insights.
    #[serde(default)]
    pub general: GeneralSection,
    /// Cross-language test defaults. Also accepted as `[testing]`.
    #[serde(default)]
    pub test: TestSection,
    /// Cross-language lint defaults (`parallel`).
    #[serde(default)]
    pub lint: CategorySection,
    /// Cross-language format defaults (`parallel`).
    #[serde(default)]
    pub format: CategorySection,
    /// Cross-language typecheck defaults (`parallel`).
    #[serde(default)]
    pub typecheck: CategorySection,
    /// The rungs `fastgate gate` leaves out on purpose.
    #[serde(default)]
    pub gate: super::gate::GateSection,
    /// Where `fastgate merge` lands branches, and the project's commands around it.
    #[serde(default)]
    pub merge: super::merge::MergeSection,
    /// What this project does with a known vulnerability in its packages.
    #[serde(default)]
    pub vulnerabilities: super::vulnerabilities::VulnerabilitiesSection,
    /// How changed paths are found.
    #[serde(default)]
    pub selection: SelectionSection,
    /// Which passes runs reuse, what the search for their inputs skips, and which inherited
    /// variables tests get.
    #[serde(default)]
    pub cache: CacheSection,
    /// Where each run writes its log, `run.log`, and its report, `report.json`.
    #[serde(default)]
    pub log: LogSection,
    /// Rust language and Rust test settings.
    #[serde(default)]
    pub rust: RustSection,
    /// TypeScript and JavaScript language settings.
    #[serde(default)]
    pub typescript: TypeScriptSection,
    /// Python language settings.
    #[serde(default)]
    pub python: PythonSection,
    /// Go language and Go test settings.
    #[serde(default)]
    pub go: GoSection,
    /// The project root's `.fastignore` lines, in order, as written in the editor.
    #[serde(default)]
    pub ignore: Vec<Sourced<String>>,
    /// Named sets of project paths, defaults and dependencies. Each has a file of its own,
    /// `.fastgate/boundaries/<name>.toml`.
    #[cfg_attr(feature = "schema", schemars(extend("propertyNames" = {"pattern": NAME_PATTERN}, "minProperties" = 1)))]
    pub boundary: BTreeMap<String, Sourced<BoundaryDef>>,
    /// Warnings about the starting folder and files outside the declared boundaries.
    #[serde(default)]
    pub warnings: Warnings,
    /// The checks fastgate can run, by name. Each stands in the file of the boundary it tests.
    #[serde(default)]
    #[cfg_attr(feature = "schema", schemars(extend("propertyNames" = {"pattern": NAME_PATTERN})))]
    pub target: BTreeMap<String, Sourced<TargetDef>>,
    /// Services defined by the files in `.fastgate/resources/`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[cfg_attr(feature = "schema", schemars(extend("propertyNames" = {"pattern": NAME_PATTERN})))]
    pub resource: BTreeMap<String, Sourced<super::resource::ResourceDef>>,
    /// Test databases, by name: a shared server, a template per migration set, and a fresh copy
    /// for each test case.
    #[serde(default)]
    #[cfg_attr(feature = "schema", schemars(extend("propertyNames" = {"pattern": NAME_PATTERN})))]
    pub database: BTreeMap<String, Sourced<crate::config::keys::database::DatabaseDef>>,
    /// Steps several targets share, by name, such as staging a build that their tests read. A
    /// target that `needs` a step waits for it. Shared setup retries once if inputs move.
    #[serde(default)]
    #[cfg_attr(feature = "schema", schemars(extend("propertyNames" = {"pattern": NAME_PATTERN})))]
    pub step: BTreeMap<String, Sourced<StepDef>>,
    /// The blocks of the recipes, by their full names, such as `engine.wasm`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[cfg_attr(feature = "schema", schemars(skip))]
    pub recipe: BTreeMap<String, Sourced<super::recipe::BlockDef>>,
    /// Single cases that do not run until a day the project names. Every run that would have run
    /// one says so.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skip: Vec<Sourced<SkipDef>>,
}

/// Which boundary warnings a run prints. Each switch defaults to true.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct Warnings {
    /// Check the starting folder, both outside all boundaries and inside another one.
    pub project_dir_check: bool,
    /// Warn on a non-root starting folder outside every boundary.
    pub outside_boundaries: bool,
    /// Warn when a run selects only boundaries other than the starting folder's.
    pub other_boundary: bool,
    /// Warn when a tracked code file belongs to no boundary.
    pub unowned_code: bool,
    /// Warn about files tracked despite the built-in ignores.
    pub tracked_ignored: bool,
    /// Warn when a line of `.fastignore` restores a file ignored by default.
    pub force_include: bool,
    /// Warn when a test opens an ignored file that no input names, which joins the pass.
    pub ignored_read: bool,
    /// Warn when some ignored files could not be watched while a test runs.
    pub unwatched_folder: bool,
    /// Explain when the platform cannot observe opens outside a boundary.
    pub runtime_watch: bool,
}

impl Default for Warnings {
    fn default() -> Self {
        Self {
            project_dir_check: true,
            outside_boundaries: true,
            other_boundary: true,
            unowned_code: true,
            tracked_ignored: true,
            force_include: true,
            ignored_read: true,
            unwatched_folder: true,
            runtime_watch: true,
        }
    }
}

/// The form of the name of a target, a boundary or a service: ASCII letters, digits, `-` and `_`,
/// starting with a letter or a digit.
pub const NAME_PATTERN: &str = "^[A-Za-z0-9][A-Za-z0-9_-]*$";

/// The top-level keys of [`ProjectFile`], in file order.
pub const PROJECT_KEYS: &[&str] = &[
    "general",
    "test",
    "lint",
    "format",
    "typecheck",
    "gate",
    "merge",
    "vulnerabilities",
    "selection",
    "cache",
    "log",
    "rust",
    "typescript",
    "python",
    "go",
    "ignore",
    "boundary",
    "warnings",
    "target",
    "resource",
    "database",
    "step",
    "recipe",
    "skip",
];

/// `[cache]`: settings for reuse, input walks and the inherited run environment.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct CacheSection {
    /// Exact filenames used as data in each project-relative script. A parsed command still counts.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub data_names: BTreeMap<String, Sourced<Vec<String>>>,
    /// Which earlier passes a run reuses. `false` is `--no-cache` for every run.
    #[serde(default)]
    pub reuse: Sourced<Reuse>,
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

/// `[general]`: project identity, minimum version and insights.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct GeneralSection {
    /// The fastgate release this file was written for (`MAJOR.MINOR.PATCH`), such as `"0.4.2"`.
    /// Checked before any other key: an older fastgate stops (FG2035).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(regex(pattern = fastgate_base::version::VERSION_PATTERN)))]
    pub min_version: Option<Sourced<String>>,
    /// The project's ID, which names its share of fastgate's home. Without one, the project is
    /// named by its git common folder, so every worktree of a repository shares one ID.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<Sourced<String>>,
    /// Show new or worsening performance insights after a text run. Defaults to true.
    /// False silences the text suggestions while preserving the structured reports.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_insights: Option<Sourced<bool>>,
}

/// `[test]` (also accepted as `[testing]`): cross-language test defaults.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct TestSection {
    /// The time budget of one test: whole numbers above zero with units `h`,
    /// `m`, `s` and `ms`, each once, largest first, such as `30s` or `1m30s`.
    #[serde(default = "default_budget")]
    #[cfg_attr(feature = "schema", schemars(regex(pattern = fastgate_base::duration::PATTERN), length(min = 1)))]
    pub budget: Sourced<String>,
    /// Stop the selection after the first failing case, then run its neighbours.
    #[serde(default = "default_fail_fast")]
    pub fail_fast: Sourced<bool>,
    /// Whether tests may run side by side. Defaults to true. Never applies to `command` targets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parallel: Option<Sourced<bool>>,
}

impl Default for TestSection {
    fn default() -> Self {
        Self {
            budget: default_budget(),
            fail_fast: default_fail_fast(),
            parallel: None,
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

/// `[rust]`: Rust language settings and `[rust.test]`, `[rust.lint]`, `[rust.typecheck]` settings.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct RustSection {
    /// Whether Rust tests and tools may use more than one thread at once. Defaults to true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parallel: Option<Sourced<bool>>,
    /// Pass `--all-targets` to Clippy for both lint and typecheck (project file only). Defaults to
    /// true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub all_targets: Option<Sourced<bool>>,
    /// Pass `--no-deps` to Clippy for both lint and typecheck (project file only). Defaults to
    /// true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_deps: Option<Sourced<bool>>,
    /// How Rust test targets of one Cargo workspace build and run.
    #[serde(default)]
    pub test: RustTestSection,
    /// Settings for Clippy targets in the lint rung.
    #[serde(default)]
    pub lint: RustClippySection,
    /// Settings for Clippy targets in the typecheck rung.
    #[serde(default)]
    pub typecheck: RustClippySection,
    /// Settings for rustfmt targets (takes no keys yet).
    #[serde(default)]
    pub format: RustFormatSection,
}

/// `[rust.lint]` and `[rust.typecheck]`: Clippy scope and parallelism settings.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct RustClippySection {
    /// Pass `--all-targets` to Clippy so tests, examples and benches are checked too (project file
    /// only). Defaults to true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub all_targets: Option<Sourced<bool>>,
    /// Pass `--no-deps` to Clippy so local path dependencies outside the unit are not linted
    /// (project file only). Defaults to true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_deps: Option<Sourced<bool>>,
    /// Whether Clippy may use more than one thread at once. Defaults to true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parallel: Option<Sourced<bool>>,
}

/// `[rust.format]`: reserved table for rustfmt settings (takes no keys yet).
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct RustFormatSection {}

/// `[rust.test]`: how Rust test targets of one Cargo workspace build and run.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct RustTestSection {
    /// Whether the cases of a Rust target may run side by side. Defaults to true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parallel: Option<Sourced<bool>>,
    /// Per-case time budget for Rust targets, overriding `[test] budget`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(regex(pattern = fastgate_base::duration::PATTERN), length(min = 1)))]
    pub budget: Option<Sourced<String>>,
    /// Which of this project's checkouts take turns on Cargo build folders in fastgate's home, so
    /// a new one compiles no outside crate again. A run that cannot share safely builds in its
    /// checkout's own folder, and its report says why. Linux only.
    #[serde(default)]
    pub share_builds: Sourced<ShareBuilds>,
    /// Override selected fields of Cargo's default test profile.
    #[serde(default)]
    pub profile: super::test_profile::ProfileSection,
}

/// A category or tool table that takes only `parallel` (`[lint]`, `[format]`,
/// `[typecheck]`, `[typescript.lint]`, `[typescript.format]`, `[typescript.typecheck]`,
/// `[python.lint]`).
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct CategorySection {
    /// Whether the tool may use more than one thread at once. Defaults to true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parallel: Option<Sourced<bool>>,
}

/// `[typescript.typecheck]`: the TypeScript type check.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct TypeScriptTypecheckSection {
    /// Whether the checker may use more than one thread at once. Defaults to true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parallel: Option<Sourced<bool>>,
    /// Which program checks a `tsc` target. Unset, `bun check` checks it when Bun 1.5 or later
    /// can be found for the project, and tsc otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checker: Option<Sourced<TypeScriptChecker>>,
}

/// The program that checks a `tsc` target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum TypeScriptChecker {
    /// `bun check`, when Bun 1.5 or later can be found; tsc otherwise.
    BunCheck,
    /// tsc, always.
    Tsc,
}

/// `[typescript]`: TypeScript and JavaScript language settings.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct TypeScriptSection {
    /// Whether TypeScript and JavaScript tests and tools may use more than one thread at once.
    /// Defaults to true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parallel: Option<Sourced<bool>>,
    /// oxlint settings (`parallel`).
    #[serde(default)]
    pub lint: CategorySection,
    /// oxfmt settings (`parallel`).
    #[serde(default)]
    pub format: CategorySection,
    /// The type check's settings (`parallel`, `checker`).
    #[serde(default)]
    pub typecheck: TypeScriptTypecheckSection,
    /// Vitest, Jest and Bun test settings.
    #[serde(default)]
    pub test: LanguageTestSection,
}

/// `[python]`: Python language settings.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct PythonSection {
    /// Whether Python tests and tools may use more than one thread at once. Defaults to true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parallel: Option<Sourced<bool>>,
    /// Ruff settings (`parallel`).
    #[serde(default)]
    pub lint: CategorySection,
    /// Python typecheck settings (`parallel` for ty, `[python.typecheck.mypy]` for mypy).
    #[serde(default)]
    pub typecheck: PythonTypecheckSection,
    /// pytest settings.
    #[serde(default)]
    pub test: LanguageTestSection,
}

/// `[python.typecheck]`: Python typecheck parallelism (`ty`) and mypy settings.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct PythonTypecheckSection {
    /// Whether ty may use more than one thread at once. Defaults to true. mypy runs on one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parallel: Option<Sourced<bool>>,
    /// mypy incremental cache settings (`incremental`).
    #[serde(default)]
    pub mypy: PythonMypySection,
}

/// `[python.typecheck.mypy]`: mypy caching settings.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct PythonMypySection {
    /// Keep mypy's cache in fastgate's home between runs. Defaults to `false`.
    #[serde(default)]
    pub incremental: Sourced<bool>,
}

/// `[go]`: Go language settings and `[go.test]` test settings.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct GoSection {
    /// Whether Go tests may use more than one thread at once. Defaults to true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parallel: Option<Sourced<bool>>,
    /// Go test settings.
    #[serde(default)]
    pub test: LanguageTestSection,
}

/// `[go.test]`, `[python.test]` and `[typescript.test]`: the test defaults of one language.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct LanguageTestSection {
    /// Whether the tests of a target of this language may run side by side. Defaults to true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parallel: Option<Sourced<bool>>,
    /// Per-case time budget for this language's targets, overriding `[test] budget`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(regex(pattern = fastgate_base::duration::PATTERN), length(min = 1)))]
    pub budget: Option<Sourced<String>>,
}

pub use super::target::{
    BoundaryDef, RunIgnored, Rung, Runner, Selection, StepDef, TargetDef, UnityMode,
};
