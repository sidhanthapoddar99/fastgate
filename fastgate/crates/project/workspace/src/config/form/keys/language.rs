//! `.fastgate/languages/<language>.yaml`: what holds for every boundary of one language. Each
//! language has a type of its own, so a key of another language is found at load.

use super::boundary::{Format, Lint, Switch, Typecheck};
use super::words::{Text, Texts};
use crate::config::de::Sourced;
use crate::config::keys::share_builds::ShareBuilds;
use crate::config::keys::target::WebRuntime;
use crate::config::keys::test_profile::ProfileSection;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::Deserialize;

/// Every language file of a project, read. A file that is not there has only normal values.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "lowercase")]
pub struct Languages {
    pub rust: Rust,
    pub python: Python,
    pub typescript: TypeScript,
    pub javascript: JavaScript,
    pub go: Go,
    pub c: C,
    pub csharp: CSharp,
}

/// `.fastgate/languages/rust.yaml`, for every Rust boundary. Rust has only clippy, rustfmt and
/// Cargo, so it takes no `tools`.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(feature = "schema", schemars(title = ".fastgate/languages/rust.yaml"))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Rust {
    /// How long one single test of this language may take. Normal: `checks.case-limit`.
    #[cfg_attr(feature = "schema", schemars(regex(pattern = fastgate_base::duration::PATTERN), length(min = 1)))]
    pub case_limit: Option<Text>,
    /// Clippy also checks tests, examples and benches. Normal: `true`.
    pub all_targets: Option<Sourced<bool>>,
    /// Clippy leaves out the packages of other people. Normal: `true`.
    pub no_deps: Option<Sourced<bool>>,
    /// Cargo's build folder. Normal: what Cargo picks.
    pub target_dir: Option<Text>,
    /// Cargo's profile for the tests: `dev`, `release` or one of your own. Normal: `dev`.
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub build_type: Option<Text>,
    /// Whether the project's worktrees take turns on Cargo build folders in fastgate's home, so a
    /// new worktree compiles no outside crate again: `true`, `false` or `auto`. Normal: `auto`.
    pub share_builds: Option<Sourced<ShareBuilds>>,
    /// Allow a Linux checkout to keep test programs in RAM. Tests that find files relative to their
    /// executable can look in the wrong folder. Normal: `false`.
    pub ram_test_programs: Option<Sourced<bool>>,
    /// How the tests are compiled, in place of Cargo's own values for the profile.
    #[serde(default)]
    pub profile: ProfileSection,
    /// The lint of every boundary of the language, unless one says otherwise. Normal: on, when the
    /// project has the tool.
    pub lint: Option<Sourced<Switch<Lint>>>,
    /// The format check of every boundary of the language. Normal: on, when the project has the
    /// tool.
    pub format: Option<Sourced<Switch<Format>>>,
    /// The type check of every boundary of the language. Normal: on, when the project has the tool.
    pub typecheck: Option<Sourced<Switch<Typecheck>>>,
}

/// `.fastgate/languages/python.yaml`, for every Python boundary.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(title = ".fastgate/languages/python.yaml")
)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Python {
    /// How long one single test of this language may take. Normal: `checks.case-limit`.
    #[cfg_attr(feature = "schema", schemars(regex(pattern = fastgate_base::duration::PATTERN), length(min = 1)))]
    pub case_limit: Option<Text>,
    /// Which tools, and which version of them.
    #[serde(default)]
    pub tools: Tools,
    /// mypy keeps its own cache between runs. Normal: `false`.
    pub mypy_incremental: Option<Sourced<bool>>,
    /// Run the test files in several groups side by side. Normal: `true`.
    pub split: Option<Sourced<bool>>,
    /// The lint of every boundary of the language, unless one says otherwise. Normal: on, when the
    /// project has the tool.
    pub lint: Option<Sourced<Switch<Lint>>>,
    /// The format check of every boundary of the language. Normal: on, when the project has the
    /// tool.
    pub format: Option<Sourced<Switch<Format>>>,
    /// The type check of every boundary of the language. Normal: on, when the project has the tool.
    pub typecheck: Option<Sourced<Switch<Typecheck>>>,
}

/// `.fastgate/languages/typescript.yaml`, for every TypeScript boundary, and for every JavaScript
/// one too.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(title = ".fastgate/languages/typescript.yaml")
)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct TypeScript {
    /// How long one single test of this language may take. Normal: `checks.case-limit`.
    #[cfg_attr(feature = "schema", schemars(regex(pattern = fastgate_base::duration::PATTERN), length(min = 1)))]
    pub case_limit: Option<Text>,
    /// Which tools, and which version of them.
    #[serde(default)]
    pub tools: Tools,
    /// For Vitest: the program that runs it, `node` or `bun`. Normal: `node`.
    pub runtime: Option<Sourced<WebRuntime>>,
    /// For Bun: its settings file, from the folder of the tests. Normal: what Bun finds.
    pub bunfig: Option<Text>,
    /// For Bun: each test file has its own globals. Normal: `true`.
    pub isolate: Option<Sourced<bool>>,
    /// The lint of every boundary of the language, unless one says otherwise. Normal: on, when the
    /// project has the tool.
    pub lint: Option<Sourced<Switch<Lint>>>,
    /// The format check of every boundary of the language. Normal: on, when the project has the
    /// tool.
    pub format: Option<Sourced<Switch<Format>>>,
    /// The type check of every boundary of the language. Normal: on, when the project has the tool.
    pub typecheck: Option<Sourced<Switch<Typecheck>>>,
}

/// `.fastgate/languages/javascript.yaml`: only what differs from `typescript.yaml` for
/// `language: javascript`.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(title = ".fastgate/languages/javascript.yaml")
)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct JavaScript {
    /// How long one single test of this language may take. Normal: `checks.case-limit`.
    #[cfg_attr(feature = "schema", schemars(regex(pattern = fastgate_base::duration::PATTERN), length(min = 1)))]
    pub case_limit: Option<Text>,
    /// Which tools, and which version of them. JavaScript has no type check.
    #[serde(default)]
    pub tools: UntypedTools,
    /// For Vitest: the program that runs it, `node` or `bun`. Normal: as in `typescript.yaml`.
    pub runtime: Option<Sourced<WebRuntime>>,
    /// For Bun: its settings file, from the folder of the tests. Normal: as in `typescript.yaml`.
    pub bunfig: Option<Text>,
    /// For Bun: each test file has its own globals. Normal: as in `typescript.yaml`.
    pub isolate: Option<Sourced<bool>>,
    /// The lint of every boundary of the language, unless one says otherwise. Normal: as in
    /// `typescript.yaml`.
    pub lint: Option<Sourced<Switch<Lint>>>,
    /// The format check of every boundary of the language. Normal: as in
    /// `typescript.yaml`.
    pub format: Option<Sourced<Switch<Format>>>,
}

/// `.fastgate/languages/go.yaml`, for every Go boundary.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(feature = "schema", schemars(title = ".fastgate/languages/go.yaml"))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Go {
    /// How long one single test of this language may take. Normal: `checks.case-limit`.
    #[cfg_attr(feature = "schema", schemars(regex(pattern = fastgate_base::duration::PATTERN), length(min = 1)))]
    pub case_limit: Option<Text>,
    /// Leave the folder's path out of the build, so worktrees share it. Normal: `true`.
    pub trimpath: Option<Sourced<bool>>,
}

/// `.fastgate/languages/c.yaml`, for every C and C++ boundary, through CMake.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(feature = "schema", schemars(title = ".fastgate/languages/c.yaml"))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct C {
    /// How long one single test of this language may take. Normal: `checks.case-limit`.
    #[cfg_attr(feature = "schema", schemars(regex(pattern = fastgate_base::duration::PATTERN), length(min = 1)))]
    pub case_limit: Option<Text>,
    /// The configure preset in `CMakePresets.json`. Normal: none.
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub preset: Option<Text>,
    /// How CMake is configured.
    #[serde(default)]
    pub configure: Configure,
    /// The build type, such as `Debug` or `Release`. Normal: what CMake picks.
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub build_type: Option<Text>,
    /// Worktrees share compiled files through fastgate's own store. Normal: `true`.
    pub share_compiles: Option<Sourced<bool>>,
}

/// How CMake is configured.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Configure {
    /// More words for the configure call, such as `-DBUILD_TESTING=ON`. Normal: none.
    #[serde(default)]
    pub flags: Texts,
    /// Files that a program reads while CMake is configured, which fastgate can't see. Normal: none.
    #[serde(default)]
    pub reads: Texts,
    /// Paths where only it counts whether something is there. Normal: none.
    #[serde(default)]
    pub looks: Texts,
}

/// `.fastgate/languages/csharp.yaml`, for every C# boundary, through .NET.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(title = ".fastgate/languages/csharp.yaml")
)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct CSharp {
    /// How long one single test of this language may take. Normal: `checks.case-limit`.
    #[cfg_attr(feature = "schema", schemars(regex(pattern = fastgate_base::duration::PATTERN), length(min = 1)))]
    pub case_limit: Option<Text>,
    /// The build configuration, such as `Debug` or `Release`. Normal: what .NET picks.
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub build_type: Option<Text>,
}

/// The tools of a language, where there is a choice or a version to fix.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Tools {
    /// The linter, such as `ruff@0.14.1`. Normal: the one of the language, any version.
    pub lint: Option<Sourced<Tool>>,
    /// The formatter. Normal: the one of the language, any version.
    pub format: Option<Sourced<Tool>>,
    /// The type checker: `mypy` or `ty` for Python, `bun` or `tsc` for TypeScript. Normal: the one
    /// that the project has.
    pub typecheck: Option<Sourced<Tool>>,
    /// The test runner: `pytest` for Python; `vitest`, `jest` or `bun` for TypeScript. Normal: the
    /// one that the project has.
    pub test: Option<Sourced<Tool>>,
}

/// The tools of a language without a type check.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct UntypedTools {
    /// The linter, such as `oxlint@1.30.0`. Normal: as in `typescript.yaml`.
    pub lint: Option<Sourced<Tool>>,
    /// The formatter. Normal: as in `typescript.yaml`.
    pub format: Option<Sourced<Tool>>,
    /// The test runner: `vitest`, `jest` or `bun`. Normal: as in `typescript.yaml`.
    pub test: Option<Sourced<Tool>>,
}

/// One tool: its name, `name@version`, or a table for a tool that fastgate can't find by itself.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename = "$shape", rename_all = "lowercase")]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(feature = "schema", schemars(untagged, rename = "Tool"))]
pub enum Tool {
    /// `ruff`, or `ruff@0.14.1`: another version then stops the check.
    Word(String),
    Table(Box<ToolWithRun>),
}

/// A tool with the command that starts it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct ToolWithRun {
    /// The tool, such as `pytest`.
    pub name: Text,
    /// The only version that may run. Normal: any, and the version counts for the pass.
    pub version: Option<Text>,
    /// How the tool starts, such as `[uv, run, pytest]`. Normal: fastgate finds it in
    /// `node_modules/.bin` or `.venv/bin`, then on `PATH`.
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub run: Option<Sourced<Vec<String>>>,
}

impl Tool {
    pub fn name(&self) -> &str {
        match self {
            Self::Word(word) => word.split_once('@').map_or(word, |(name, _)| name),
            Self::Table(tool) => &tool.name.value,
        }
    }

    pub fn version(&self) -> Option<&str> {
        match self {
            Self::Word(word) => word.split_once('@').map(|(_, version)| version),
            Self::Table(tool) => tool.version.as_ref().map(|version| version.value.as_str()),
        }
    }
}
