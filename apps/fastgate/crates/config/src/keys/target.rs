//! The keys of one `[target.<name>]` and one `[step.<name>]`: what a check runs, how it is guarded
//! and timed, and the steps it needs first.

use crate::de::Sourced;
use schemars::JsonSchema;
use serde::de::{EnumAccess, Error, VariantAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeMap;
use std::num::{NonZeroU32, NonZeroU64};

/// An explicit input contract for result reuse.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum CacheInputs {
    Declared,
}

/// One check fastgate can run.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
#[schemars(extend(
    "required" = ["runner"],
    "not" = {"required": ["command", "per-file"]},
    "allOf" = [
        {"if": {"properties": {"runner": {"const": "command"}}}, "then": {
            "anyOf": [{"required": ["command"]}, {"required": ["per-file"]}]
        }},
        {"if": {"required": ["per-file"]}, "then": {"properties": {"runner": {"const": "command"}}}},
        {"if": {"required": ["presubmit"]}, "then": {
            "properties": {"runner": {"enum": ["rust", "command"]}, "rung": {"const": "test"}, "selection": {"not": {"const": "opt-in"}}},
            "allOf": [
                {"if": {"properties": {"runner": {"const": "rust"}}}, "then": {"properties": {"presubmit": {"required": ["mode"]}}}},
                {"if": {"properties": {"runner": {"const": "command"}}}, "then": {
                    "required": ["command"], "properties": {"presubmit": {"required": ["full-paths"]}}
                }}
            ]
        }},
        {"if": {"properties": {"runner": {"const": "parts"}}}, "then": {"required": ["parts"]}},
        {"if": {"properties": {"runner": {"enum": ["ruff", "oxlint", "oxfmt", "mypy", "ty", "tsc", "clippy", "rustfmt"]}}}, "then": {"required": ["version"]}},
    ]
))]
pub struct TargetDef {
    /// Settings for capturing and checking this target's observed inputs.
    #[serde(default)]
    pub audit: super::audit::TargetAudit,
    /// Declare that changed-path selection accounts for the target's complete checkout inputs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_inputs: Option<CacheInputs>,
    /// Allow the tree cache to share a pass across checkouts. The verdict must be independent
    /// of the spelling of checkout and scratch paths and of metadata the portable key omits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path_independent: Option<Sourced<bool>>,
    /// Override the project's Git-ignore policy for this target's declared inputs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_ignore: Option<Sourced<bool>>,
    /// Additional checkout-relative folders or globs to read even if Git ignores them.
    #[serde(default)]
    pub include_ignored: Vec<Sourced<String>>,
    /// The gate rung this target belongs to.
    #[serde(default)]
    pub rung: Rung,
    /// How the target runs. `rust` uses the project’s `defaults.rust-runner`.
    pub runner: Runner,
    /// For a tool runner: the working folder relative to the project root.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub root: Option<Sourced<String>>,
    /// For a tool runner: files, directories or globs relative to its working folder.
    #[serde(default)]
    pub paths: Vec<Sourced<String>>,
    /// For a tool runner: wrapper words before fastgate appends the tool.
    #[serde(default)]
    pub launcher: Vec<Sourced<String>>,
    /// For a tool runner: path to the tool binary.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub executable: Option<Sourced<String>>,
    /// For a tool runner: the exact version the project accepts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<Sourced<String>>,
    /// For tsc: the TypeScript project file, relative to the tool's working folder.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_file: Option<Sourced<String>>,
    /// Extra options for tools that report per-file coverage.
    #[serde(default)]
    pub args: Vec<Sourced<String>>,
    /// For a check rung: test targets, groups or check units whose selection selects this unit.
    #[serde(default)]
    pub follows: Vec<Sourced<String>>,
    /// Working directory for this target. Defaults to the project root.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<Sourced<String>>,
    /// For `runner = "parts"`: names of opt-in leaf targets, in execution order.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 1))]
    pub parts: Option<Sourced<Vec<Sourced<String>>>>,
    /// For a parts target: the generated directory shared by its preparation and readers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prepare_output: Option<Sourced<PrepareOutputDef>>,
    /// Checkout-relative build caches the reader's tool owns and coordinates.
    #[serde(default)]
    pub reader_build_cache: Vec<Sourced<String>>,
    /// For `runner = "command"`: the program and its arguments, run from the project root.
    /// Supply this or `per-file`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 1), extend("prefixItems" = [{"type": "string", "minLength": 1}]))]
    pub command: Option<Sourced<Vec<String>>>,
    /// For `runner = "command"`: launch one command per tracked file matched by the globs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub per_file: Option<Sourced<PerFileDef>>,
    /// For `runner = "command"`: the command writes a JUnit XML report, for one result per test
    /// case. fastgate names a fresh file for each run and passes its path in `FASTGATE_JUNIT` and
    /// in place of `{junit}` in the command's arguments. A per-file command gets a fresh
    /// report for each file. Without it, the exit status decides whether the launch passed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub junit: Option<Sourced<bool>>,
    /// For a Rust runner: the `Cargo.toml` of the workspace or package to test, relative to
    /// the project root. Defaults to `Cargo.toml`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub manifest: Option<Sourced<String>>,
    /// For Rust: packages as `cargo -p` takes them, or Cargo's default. For Go: package
    /// patterns as `go test` takes them, or `./...` when empty.
    #[serde(default)]
    pub packages: Vec<Sourced<String>>,
    /// For Go: trim source paths to share builds across worktrees. Defaults to true.
    /// A trimpath flag in GOFLAGS takes precedence.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trimpath: Option<Sourced<bool>>,
    /// For a Rust runner: Cargo features to turn on.
    #[serde(default)]
    pub features: Vec<Sourced<String>>,
    /// With the external or built-in nextest runner: a filterset that picks native cases, such as
    /// `not test(/slow/)`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 1))]
    pub filter: Option<Sourced<String>>,
    /// For a Rust runner: whether cases marked `#[ignore]` run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_ignored: Option<RunIgnored>,
    /// Case selection for this automatic Rust or command test target in presubmit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub presubmit: Option<Sourced<PresubmitDef>>,
    /// For a Rust runner: Cargo's build folder, relative to the project root. Defaults to
    /// what Cargo picks.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_dir: Option<Sourced<String>>,
    /// For a Rust target: select library tests.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lib: Option<Sourced<bool>>,
    /// For a Rust target: select all binary targets.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bins: Option<Sourced<bool>>,
    /// For a Rust target: select all test targets.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tests: Option<Sourced<bool>>,
    /// For a Rust target: select named integration test targets.
    #[serde(default)]
    pub test: Vec<Sourced<String>>,
    /// For a Rust target: select only documentation tests.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub doc: Option<Sourced<bool>>,
    /// For a Rust target: the Cargo build profile.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 1))]
    pub profile: Option<Sourced<String>>,
    /// For a command target: the exact CPU width to reserve when set.
    /// For a Rust target: the maximum number of test threads.
    /// For a Go target: the ceiling for package and test parallelism.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub threads: Option<Sourced<NonZeroU32>>,
    /// A command prefix every child of this target runs under, such as a memory guard:
    /// `["scripts/common/memory-scope.sh", "--"]`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 1), extend("prefixItems" = [{"type": "string", "minLength": 1}]))]
    pub wrap: Option<Sourced<Vec<String>>>,
    /// Variables set for every child of this target.
    #[serde(default)]
    pub env: BTreeMap<String, Sourced<String>>,
    /// The time budget of one test case. Defaults to `defaults.budget` in the fast tier; a
    /// heavy-tier target sets its own. A case over its budget fails.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(regex(pattern = crate::build::duration::PATTERN), length(min = 1))]
    pub budget: Option<Sourced<String>>,
    /// The outer time limit of each process the target starts, as a backstop for a runner that
    /// hangs outside any one case. Past it, the target's processes are stopped and the target has
    /// not run. Defaults to `60m`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(regex(pattern = crate::build::duration::PATTERN), length(min = 1))]
    pub timeout: Option<Sourced<String>>,
    /// Steps, by name, that run before this target, once per run.
    #[serde(default)]
    pub needs: Vec<Sourced<String>>,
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

/// The command template and its tracked file inventory.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct PerFileDef {
    /// Project-relative globs. Each matching tracked file is one case.
    #[schemars(length(min = 1), extend("items" = {"type": "string", "minLength": 1}))]
    pub files: Sourced<Vec<String>>,
    /// Program and arguments with a separate `{file}` argument for the selected file.
    #[schemars(length(min = 2), extend(
        "contains" = {"const": "{file}"},
        "prefixItems" = [{"type": "string", "minLength": 1, "not": {"const": "{file}"}}]
    ))]
    pub command: Sourced<Vec<String>>,
}

/// An explicit cold budget for a generated directory.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct PrepareOutputDef {
    /// A directory relative to FASTGATE_RUN_DIR.
    #[schemars(length(min = 1))]
    pub root: Sourced<String>,
    /// Bytes for the staged directory and its disk mirror.
    pub bytes: Sourced<NonZeroU64>,
    /// Checkout-relative directories the producer may write besides its private output.
    #[serde(default)]
    pub producer_private: Vec<Sourced<String>>,
    /// Exact checkout-relative lock files the producer may open for writing.
    #[serde(default)]
    pub producer_private_files: Vec<Sourced<String>>,
}

/// A step several targets share, such as staging a build their tests read. It runs from the
/// project root, at most once per run, before the first target that needs it.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
#[schemars(extend("required" = ["command"]))]
pub struct StepDef {
    /// The program and its arguments.
    #[schemars(length(min = 1), extend("prefixItems" = [{"type": "string", "minLength": 1}]))]
    pub command: Sourced<Vec<String>>,
    /// Globs of files the step reads, rooted in the project or a declared external tree.
    #[serde(default)]
    pub inputs: Vec<Sourced<String>>,
    /// Globs of files the step writes, rooted in the project or a declared external tree.
    #[serde(default)]
    pub outputs: Vec<Sourced<String>>,
    /// The step's time limit. Past it, the step is stopped and has failed. Defaults to `60m`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(regex(pattern = crate::build::duration::PATTERN), length(min = 1))]
    pub timeout: Option<Sourced<String>>,
    /// A command prefix the step runs under, as a target's `wrap`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 1), extend("prefixItems" = [{"type": "string", "minLength": 1}]))]
    pub wrap: Option<Sourced<Vec<String>>>,
    /// Variables set for the step.
    #[serde(default)]
    pub env: BTreeMap<String, Sourced<String>>,
    /// What the step does.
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Runner {
    /// Runs `command` and judges it by its exit code, or by the JUnit file it writes.
    Command,
    /// Runs Rust tests with the project's `defaults.rust-runner`.
    Rust,
    /// Runs Go tests in the selected packages.
    Go,
    /// Runs named leaf targets in a fixed order as one target.
    Parts,
    Ruff,
    Oxlint,
    Oxfmt,
    Mypy,
    Ty,
    Tsc,
    Clippy,
    Rustfmt,
}

impl Runner {
    pub(crate) const fn tool(self) -> Option<fastgate_lint::Tool> {
        use fastgate_lint::Tool;
        match self {
            Self::Ruff => Some(Tool::Ruff),
            Self::Oxlint => Some(Tool::Oxlint),
            Self::Oxfmt => Some(Tool::Oxfmt),
            Self::Mypy => Some(Tool::Mypy),
            Self::Ty => Some(Tool::Ty),
            Self::Tsc => Some(Tool::Tsc),
            Self::Clippy => Some(Tool::Clippy),
            Self::Rustfmt => Some(Tool::Rustfmt),
            Self::Rust | Self::Go | Self::Command | Self::Parts => None,
        }
    }
}

impl<'de> Deserialize<'de> for Runner {
    fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        const NAMES: &[&str] = &[
            "command", "rust", "go", "parts", "ruff", "oxlint", "oxfmt", "mypy", "ty", "tsc",
            "clippy", "rustfmt",
        ];
        struct Choice;
        impl<'de> Visitor<'de> for Choice {
            type Value = Runner;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a target runner")
            }

            fn visit_enum<A: EnumAccess<'de>>(self, data: A) -> Result<Runner, A::Error> {
                let (value, variant) = data.variant::<String>()?;
                variant.unit_variant()?;
                match value.as_str() {
                    "command" => Ok(Runner::Command),
                    "rust" => Ok(Runner::Rust),
                    "go" => Ok(Runner::Go),
                    "parts" => Ok(Runner::Parts),
                    "ruff" => Ok(Runner::Ruff),
                    "oxlint" => Ok(Runner::Oxlint),
                    "oxfmt" => Ok(Runner::Oxfmt),
                    "mypy" => Ok(Runner::Mypy),
                    "ty" => Ok(Runner::Ty),
                    "tsc" => Ok(Runner::Tsc),
                    "clippy" => Ok(Runner::Clippy),
                    "rustfmt" => Ok(Runner::Rustfmt),
                    "nextest" | "cargo-test" => Err(A::Error::custom(format!(
                        "`{value}` is no longer a target runner; use `runner = \"rust\"` here and set `[defaults] rust-runner` for the project or globally"
                    ))),
                    _ => Err(A::Error::unknown_variant(&value, NAMES)),
                }
            }
        }
        de.deserialize_enum("Runner", NAMES, Choice)
    }
}

/// A checked-in smoke list and the other cases, if any, included in presubmit.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
#[schemars(extend("oneOf" = [
    {"required": ["mode"], "not": {"required": ["full-paths"]}},
    {"required": ["full-paths"], "not": {"anyOf": [{"required": ["mode"]}, {"required": ["heavy-binaries"]}]}}
]))]
pub struct PresubmitDef {
    /// A project-relative file with one exact `binary-id case-name` or `classname case-name` per line.
    #[schemars(length(min = 1))]
    pub smoke: Sourced<String>,
    /// For Rust: how to extend the smoke set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<PresubmitMode>,
    /// For a command: checkout-relative globs that select a full presubmit run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub full_paths: Option<Vec<Sourced<String>>>,
    /// For Rust: exact binary IDs whose changed members add only cases from changed test files.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub heavy_binaries: Option<Vec<String>>,
}

/// How a native Rust presubmit adds cases to its smoke list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum PresubmitMode {
    /// Run the smoke cases and the tests of changed Cargo workspace members.
    ChangedMembers,
    /// Run only the smoke cases, when changes reach the target.
    SmokeOnly,
}

/// Which cases marked `#[ignore]` a Rust target runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum RunIgnored {
    /// Only cases not marked `#[ignore]`.
    #[default]
    Default,
    /// Only cases marked `#[ignore]`.
    Only,
    /// Both.
    All,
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
