//! The keys of `fastgate.toml`, as typed structs. These types are the one definition of the file:
//! the loader reads them, the JSON Schema is generated from them, and `config explain` prints
//! their doc comments and defaults.

use crate::config::de::Sourced;
use crate::config::keys::beta::BetaSection;
use crate::config::keys::boundaries::BoundariesSection;
use crate::config::keys::reuse::Reuse;
use crate::config::keys::share_builds::ShareBuilds;
use crate::config::keys::skip::SkipDef;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// `fastgate.toml`, at the project root. The root is the base of every path in it.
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
    /// Directory of the machine settings, relative to the project, absolute, or under the
    /// user's home with `~/`. Setting it in a file gives a warning on every load.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_dir: Option<Sourced<String>>,
    /// Project identity, included files, minimum fastgate version, insights and default tier.
    #[serde(default)]
    pub general: GeneralSection,
    /// Cross-language test defaults. Also accepted as `[testing]`.
    #[serde(default)]
    pub test: TestSection,
    /// Cross-language lint defaults (`threads`).
    #[serde(default)]
    pub lint: CategoryThreadsSection,
    /// Cross-language format defaults (`threads`).
    #[serde(default)]
    pub format: CategoryThreadsSection,
    /// Cross-language typecheck defaults (`threads`).
    #[serde(default)]
    pub typecheck: CategoryThreadsSection,
    /// The rungs `fastgate gate` leaves out on purpose.
    #[serde(default)]
    pub gate: super::gate::GateSection,
    /// Where `fastgate merge` lands branches, and the project's commands around it.
    #[serde(default)]
    pub merge: super::merge::MergeSection,
    /// How changed paths are found.
    #[serde(default)]
    pub selection: SelectionSection,
    /// Which passes runs reuse, what the search for their inputs skips, and which inherited
    /// variables tests get.
    #[serde(default)]
    pub cache: CacheSection,
    /// How much space this project's stored passes may use.
    #[serde(default)]
    pub retention: ProjectRetention,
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
    /// The paths every boundary leaves out unless an `include` names them. `.fastgate/.fastignore`
    /// holds them, one per line, as in a `.gitignore` at the project root.
    #[serde(default)]
    pub ignore: Vec<Sourced<String>>,
    /// Project-relative globs that override the built-in and configured ignore lists.
    #[serde(default)]
    pub include: Vec<Sourced<String>>,
    /// Settings every boundary inherits, such as `docs`. It names no paths.
    #[serde(default)]
    pub boundaries: BoundariesSection,
    /// Named sets of project paths, defaults and dependencies. Each has a file of its own,
    /// `.fastgate/boundaries/<name>.toml`.
    #[cfg_attr(feature = "schema", schemars(extend("propertyNames" = {"pattern": NAME_PATTERN}, "minProperties" = 1)))]
    pub boundary: BTreeMap<String, Sourced<BoundaryDef>>,
    /// Warnings about the starting folder and files outside the declared boundaries.
    #[serde(default)]
    pub warnings: Warnings,
    /// Ownership rules for the paths no active boundary owns, tried in order. A boundary that owns a
    /// path always wins over a rule.
    #[serde(default)]
    pub rule: Vec<Sourced<RuleDef>>,
    /// Owners that are not targets, by name. A group reaches other names or selects targets.
    #[serde(default)]
    #[cfg_attr(feature = "schema", schemars(extend("propertyNames" = {"pattern": NAME_PATTERN})))]
    pub group: BTreeMap<String, Sourced<GroupDef>>,
    /// The checks fastgate can run, by name. Each stands in the file of the boundary it tests.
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
    /// Warn when an include restores a file ignored by default.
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

/// The form of a target or group name: ASCII letters, digits, `-` and `_`, starting with a letter
/// or a digit. Names that start with `@` are reserved for fastgate's own sets.
pub const NAME_PATTERN: &str = "^[A-Za-z0-9][A-Za-z0-9_-]*$";

/// The top-level keys of [`ProjectFile`], in file order.
pub const PROJECT_KEYS: &[&str] = &[
    "config-dir",
    "general",
    "test",
    "lint",
    "format",
    "typecheck",
    "gate",
    "merge",
    "selection",
    "cache",
    "retention",
    "log",
    "beta",
    "external",
    "share",
    "rust",
    "typescript",
    "python",
    "go",
    "ignore",
    "include",
    "boundaries",
    "boundary",
    "warnings",
    "rule",
    "group",
    "target",
    "database",
    "step",
    "skip",
];

/// The part of the home's retention policy a project may override.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct ProjectRetention {
    /// Bytes of stored passes to keep across this project's worktrees at prune time.
    /// Defaults to the machine setting (512 MiB unless changed). Zero removes every pass.
    pub max_pass_bytes: u64,
}

impl Default for ProjectRetention {
    fn default() -> Self {
        Self {
            max_pass_bytes: super::global::RetentionSection::default().max_pass_bytes,
        }
    }
}

/// `[cache]`: settings for reuse, input walks and the inherited run environment.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct CacheSection {
    /// Exact filenames used as data in each project-relative script. A parsed command still counts.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub data_names: BTreeMap<String, Sourced<Vec<String>>>,
    /// Which earlier passes a run reuses. `false` is `--no-cache` for every run.
    #[serde(default)]
    pub reuse: Sourced<Reuse>,
    /// Skip Git-ignored entries in declared input globs. Literal inputs still count. It has no
    /// effect on a target that declares no inputs.
    #[serde(default = "default_excludes")]
    pub git_ignore: Sourced<bool>,
    /// Checkout-relative folders or globs to read even if Git ignores them.
    #[serde(default)]
    pub include_ignored: Vec<Sourced<String>>,
    /// With git-ignore off, still skip the built-in list of Git-ignored directories in owner rules.
    #[serde(default = "default_excludes")]
    pub default_excludes: Sourced<bool>,
    /// File and folder names to leave out of every key, such as a report that a test writes, and
    /// out of the scan by which lint and typecheck see a file change while they check, such as a
    /// database volume that no check reads. A path that Git tracks and an input that a target names
    /// in full still count.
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

impl CacheSection {
    /// Whether `exclude` takes `name`: one literal file or folder name.
    pub fn takes_exclusion(name: &str) -> bool {
        !name.is_empty()
            && !matches!(name, "." | "..")
            && !name.contains(['/', '\\', '*', '?', '[', ']', '{', '}', '\0'])
    }
}

impl Default for CacheSection {
    fn default() -> Self {
        Self {
            data_names: BTreeMap::new(),
            reuse: Sourced::default(),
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

/// `[general]`: project identity, includes, minimum version, insights and default tier.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct GeneralSection {
    /// Minimum fastgate version required to read this file (`MAJOR.MINOR.PATCH`), such as
    /// `"0.2.0"`. Checked before any other key in `fastgate.toml`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(regex(pattern = fastgate_base::version::VERSION_PATTERN)))]
    pub min_version: Option<Sourced<String>>,
    /// The project's ID, which names its share of fastgate's home. Without one, the project is
    /// named by its git common folder, so every worktree of a repository shares one ID.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<Sourced<String>>,
    /// Globs of more TOML files merged in path order, such as `fastgate.d/*.toml`. A path
    /// starts from the project root, /, or the user's home with ~/. Each key may be set in
    /// one file only; `[[rule]]` lists join, this file's rules first.
    #[serde(default)]
    pub include: Vec<Sourced<String>>,
    /// Show new or worsening performance insights after a text run. Defaults to true.
    /// False silences the text suggestions while preserving the structured reports.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_insights: Option<Sourced<bool>>,
    /// The tier a target runs in when it sets none.
    #[serde(default)]
    pub tier: Sourced<Tier>,
}

/// `[test]` (also accepted as `[testing]`): cross-language test defaults.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct TestSection {
    /// The time budget of one test in the fast tier: whole numbers above zero with units `h`,
    /// `m`, `s` and `ms`, each once, largest first, such as `30s` or `1m30s`.
    #[serde(default = "default_budget")]
    #[cfg_attr(feature = "schema", schemars(regex(pattern = fastgate_base::duration::PATTERN), length(min = 1)))]
    pub budget: Sourced<String>,
    /// Stop the selection after the first failing case, then run its neighbours.
    #[serde(default = "default_fail_fast")]
    pub fail_fast: Sourced<bool>,
    /// Ceiling on concurrent test cases per target. Never applies to `command` targets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threads: Option<Sourced<std::num::NonZeroU32>>,
}

impl Default for TestSection {
    fn default() -> Self {
        Self {
            budget: default_budget(),
            fail_fast: default_fail_fast(),
            threads: None,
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

/// `[rust]`: Rust language settings and `[rust.test]`, `[rust.lint]`, `[rust.typecheck]` settings.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct RustSection {
    /// Ceiling on threads across Rust categories.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threads: Option<Sourced<std::num::NonZeroU32>>,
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
    /// Ceiling on Clippy's `-j` parallelism.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threads: Option<Sourced<std::num::NonZeroU32>>,
}

/// `[rust.format]`: reserved table for rustfmt settings (takes no keys yet).
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct RustFormatSection {}

/// `[rust.test]`: how Rust test targets of one Cargo workspace build and run.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct RustTestSection {
    /// Ceiling on concurrent test cases per Rust target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threads: Option<Sourced<std::num::NonZeroU32>>,
    /// Per-case time budget for fast-tier Rust targets, overriding `[test] budget`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(regex(pattern = fastgate_base::duration::PATTERN), length(min = 1)))]
    pub budget: Option<Sourced<String>>,
    /// Build a run's Rust targets that agree with one `cargo test --no-run` for all their
    /// declared packages, so Cargo compiles each crate once. `false` gives every target its own
    /// Cargo call.
    #[serde(default = "default_build_once")]
    pub build_once: Sourced<bool>,
    /// What a run that selects exactly one of those targets builds: `alone`, its own packages with
    /// their own features; `group`, every target it agrees with, with the features they get
    /// together; or `auto`, the group when the build folder already holds its build, else alone.
    #[serde(default)]
    pub one_target: Sourced<OneTarget>,
    /// Which of this project's checkouts take turns on Cargo build folders in fastgate's home, so
    /// a new one compiles no outside crate again. A run that cannot share safely builds in its
    /// checkout's own folder, and its report says why. Linux only.
    #[serde(default)]
    pub share_builds: Sourced<ShareBuilds>,
    /// Override selected fields of Cargo's default test profile.
    #[serde(default)]
    pub profile: super::test_profile::ProfileSection,
}

impl Default for RustTestSection {
    fn default() -> Self {
        Self {
            threads: None,
            budget: None,
            build_once: default_build_once(),
            one_target: Sourced::default(),
            share_builds: Sourced::default(),
            profile: Default::default(),
        }
    }
}

/// A category or tool table that takes only a `threads` ceiling (`[lint]`, `[format]`,
/// `[typecheck]`, `[typescript.lint]`, `[typescript.format]`, `[typescript.typecheck]`,
/// `[python.lint]`).
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct CategoryThreadsSection {
    /// Ceiling on the tool's thread parallelism, where the tool has a thread setting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threads: Option<Sourced<std::num::NonZeroU32>>,
}

/// `[typescript.typecheck]`: the TypeScript type check.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct TypeScriptTypecheckSection {
    /// Ceiling on the checker's thread parallelism.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threads: Option<Sourced<std::num::NonZeroU32>>,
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
    /// Ceiling on threads across TypeScript and JavaScript categories.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threads: Option<Sourced<std::num::NonZeroU32>>,
    /// oxlint settings (`threads`).
    #[serde(default)]
    pub lint: CategoryThreadsSection,
    /// oxfmt settings (`threads`).
    #[serde(default)]
    pub format: CategoryThreadsSection,
    /// The type check's settings (`threads`, `checker`).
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
    /// Ceiling on threads across Python categories.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threads: Option<Sourced<std::num::NonZeroU32>>,
    /// Ruff settings (`threads`).
    #[serde(default)]
    pub lint: CategoryThreadsSection,
    /// Python typecheck settings (`threads` for ty, `[python.typecheck.mypy]` for mypy).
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
    /// Ceiling on ty's parallelism (`TY_MAX_PARALLELISM`). mypy runs on one thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threads: Option<Sourced<std::num::NonZeroU32>>,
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
    /// Ceiling on threads across Go categories.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threads: Option<Sourced<std::num::NonZeroU32>>,
    /// Go test settings.
    #[serde(default)]
    pub test: LanguageTestSection,
}

/// `[go.test]`, `[python.test]` and `[typescript.test]`: the test defaults of one language.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct LanguageTestSection {
    /// Ceiling on concurrent test cases per target of this language.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threads: Option<Sourced<std::num::NonZeroU32>>,
    /// Per-case time budget for this language's fast-tier targets, overriding `[test] budget`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(regex(pattern = fastgate_base::duration::PATTERN), length(min = 1)))]
    pub budget: Option<Sourced<String>>,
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
    Alone,
    /// The whole group, with the features its packages get together.
    Group,
    /// The whole group when the build folder already holds its build, so Cargo compiles only what
    /// changed since; else the target's own packages, as with `alone`.
    #[default]
    Auto,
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

pub use super::target::{
    BoundaryDef, RunIgnored, Rung, Runner, Selection, StepDef, TargetDef, Tier, UnityMode,
};
