//! The keys of one `[target.<name>]` and one `[step.<name>]`: what a check runs, how it is guarded
//! and timed, and the steps it needs first.

use crate::check::Tool;
use crate::config::de::Sourced;
pub use crate::select::model::{Rung, SelectionKind as Selection, Tier};
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Runtime for a project's installed Vitest script.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "lowercase")]
pub enum WebRuntime {
    #[default]
    Node,
    Bun,
}

/// An exact Bun file selection, evaluated over Git-visible files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct TestFiles {
    /// Folder relative to the project root. Defaults to the test working folder.
    /// A prepared copy can run the same relative paths from a different working folder.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub root: Option<String>,
    /// Globs relative to this folder, in order. Include a match, or exclude it with a leading `!`.
    /// The last match wins. At least one file must match.
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub patterns: Vec<String>,
}

/// Which files decide whether a target's earlier pass still holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum CacheInputs {
    /// The target's boundary, dependencies, declared reads, and inputs named by the build tool.
    #[default]
    Auto,
    /// The target reads nothing in the checkout but what its rules, `reads` and packages name. A unit
    /// takes it as `auto`.
    Declared,
    /// No files can tell, such as for a test that calls a live service: the target always runs. Only
    /// a gate with nothing else to run reuses its green result, for a day and with a note.
    Never,
}

// Keep the field definitions, serde names and schema constraints in one place. Both tables
// accept the same settings, but only a target has a required runner after inheritance.
macro_rules! definitions {
    ($($settings:tt)*) => {
        /// One check fastgate can run. Its boundary supplies any settings left out here.
        #[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
        #[cfg_attr(feature = "schema", derive(JsonSchema))]
        #[serde(deny_unknown_fields, rename_all = "kebab-case")]
        #[cfg_attr(feature = "schema", schemars(extend(
            "required" = ["boundary"],
            "not" = {"required": ["command", "per-file"]},
            "allOf" = [
                {"if": {"required": ["per-file"]}, "then": {"properties": {"runner": {"const": "command"}}}}
            ]
        )))]
        pub struct TargetDef {
            /// The one project boundary this target belongs to.
            #[serde(skip_serializing_if = "Option::is_none")]
            #[cfg_attr(feature = "schema", schemars(regex(pattern = super::project::NAME_PATTERN)))]
            pub boundary: Option<Sourced<String>>,
            /// How the target runs. Required here when the boundary supplies no runner.
            pub runner: Runner,
            /// For a tool runner: files, directories or globs relative to its working folder. For pytest,
            /// Vitest, Jest and Bun: the test folders or files to run, as the tool takes them.
            #[serde(default)]
            pub paths: Vec<Sourced<String>>,
            /// Clippy also checks tests, examples and benches.
            #[serde(default, skip_serializing_if = "Option::is_none")]
            #[cfg_attr(feature = "schema", schemars(skip))]
            pub all_targets: Option<Sourced<bool>>,
            /// Clippy leaves out the packages of other people.
            #[serde(default, skip_serializing_if = "Option::is_none")]
            #[cfg_attr(feature = "schema", schemars(skip))]
            pub no_deps: Option<Sourced<bool>>,
            /// The words that pytest's own settings add to `args`, as the loader read them.
            #[serde(default, skip_serializing_if = "Vec::is_empty")]
            #[cfg_attr(feature = "schema", schemars(skip))]
            pub settings_args: Vec<Sourced<String>>,
            $($settings)*
        }

        /// Project paths owned together, with the settings their targets inherit.
        #[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
        #[cfg_attr(feature = "schema", derive(JsonSchema))]
        #[serde(deny_unknown_fields, rename_all = "kebab-case")]
        pub struct BoundaryDef {
            /// Project-relative globs for the paths of this boundary.
            #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
            pub paths: Vec<Sourced<String>>,
            /// Other boundaries that supply inputs to this one, transitively.
            #[serde(default)]
            pub uses: Vec<Sourced<String>>,
            /// Project-relative globs ignored in this boundary.
            #[serde(default)]
            pub ignore: Vec<Sourced<String>>,
            /// Globs that override the ignored paths in this boundary.
            #[serde(default)]
            pub include: Vec<Sourced<String>>,
            /// Whether documentation counts as an input of this boundary: `exclude` or
            /// `include`. Without it, the boundary takes `[boundaries] docs`, else `exclude`.
            #[serde(default, skip_serializing_if = "Option::is_none")]
            pub docs: Option<Sourced<super::boundaries::Docs>>,
            /// Runner to use when the target sets none.
            #[serde(skip_serializing_if = "Option::is_none")]
            pub runner: Option<Runner>,
            /// Default runner paths for targets that accept a `paths` setting.
            #[serde(default)]
            pub test_paths: Vec<Sourced<String>>,
            $($settings)*
        }
    };
}

definitions! {
    /// Which files decide whether this target's earlier pass still holds, so a run can reuse it.
    /// `auto` uses the boundary and the runner's build inputs. `never` runs the target every time.
    /// Only a gate with nothing else to run reuses its green result, for up to 24 hours.
    #[serde(default)]
    pub cache_inputs: CacheInputs,
    /// Which earlier passes it may reuse, where that is not what `cache.reuse` says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(skip))]
    pub reuse: Option<Sourced<super::reuse::Reuse>>,
    /// Whether a pass made in one checkout serves the others of the repository. Set `false` when
    /// the checkout's own path can change the result. Default `true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path_independent: Option<Sourced<bool>>,
    /// Named test resources. A target list replaces its boundary's list. An empty list clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(extend("uniqueItems" = true, "items" = {"type": "string", "pattern": super::project::NAME_PATTERN})))]
    pub resources: Option<Vec<Sourced<String>>>,
    /// The images that this target's containers start from, such as `postgres:17`, by the names that
    /// Docker or Podman knows them by. Naming them promises that the containers keep nothing that
    /// changes a result, so the target can reuse a pass until an image has another ID. Without
    /// it, a target whose command or script starts containers always runs.
    #[serde(default)]
    pub container_images: Vec<Sourced<String>>,
    /// Does nothing any more, and stays so that an older config loads. fastgate decides which files
    /// that Git ignores a pass counts. `.fastignore`, `include` and `reads` change that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_ignore: Option<Sourced<bool>>,
    /// The gate rung this target belongs to.
    #[serde(default)]
    pub rung: Rung,
    /// For a tool runner: the working folder relative to the project root.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub root: Option<Sourced<String>>,
    /// For a tool runner, Vitest, Jest and Bun: words before fastgate appends the tool.
    /// End a web launcher with `{args}` to invoke a project command directly with the native
    /// paths, reporter and flags. A project driver selects its own inputs and always runs fresh.
    #[serde(default)]
    pub launcher: Vec<Sourced<String>>,
    /// For a tool runner: path to the tool binary. For pytest: the Python to run it with. For
    /// Vitest, Jest, Bun and Unity: the tool or the Editor, when the one fastgate finds is wrong.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub executable: Option<Sourced<String>>,
    /// For a tool runner: the exact version the project accepts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<Sourced<String>>,
    /// For tsc: the TypeScript project file, relative to the tool's working folder. For .NET: the
    /// solution or project to test, relative to the project root.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_file: Option<Sourced<String>>,
    /// Extra options for tools that report per-file coverage, and for pytest, Vitest, Jest, Bun,
    /// `dotnet test` and CTest.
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
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub parts: Option<Sourced<Vec<Sourced<String>>>>,
    /// For `runner = "command"`: the program and its arguments, run from the project root.
    /// Supply this or `per-file`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(length(min = 1), extend("prefixItems" = [{"type": "string", "minLength": 1}])))]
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
    /// Substring of the test names to run with the built-in Rust runner.
    /// A command-line `--filter` or `--case` overrides this default.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub filter: Option<Sourced<String>>,
    /// For native Rust cases: select module paths such as `api::read::`. A command-line
    /// filter can only narrow this set. Select a native harness with lib, bins, tests or test.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(length(min = 1), extend("items" = {
        "type": "string", "minLength": 3, "pattern": r"^([_\p{Alphabetic}][_\p{Alphabetic}\p{N}]*::)+$"
    })))]
    pub case_prefixes: Option<Sourced<Vec<String>>>,
    /// For a Rust runner: parts of names. A test that holds one runs, beside `case-prefixes`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "schema", schemars(skip))]
    pub only: Vec<Sourced<String>>,
    /// For a Rust runner: modules and parts of names whose tests do not run.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "schema", schemars(skip))]
    pub except: Vec<Sourced<String>>,
    /// For a Rust runner: whether cases marked `#[ignore]` run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_ignored: Option<RunIgnored>,
    /// For a Rust target: which other packages read a data file of a package, each glob with its
    /// readers. A reader is a package, as `"api"`, or one integration test of it, as
    /// `"api --test fixtures"`. Set, even empty, it promises that every other file in a package is
    /// read by that package and the packages built from it alone, so a run over a change that
    /// holds such files leaves the others out. Without it, such a change runs every package.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(extend("additionalProperties" = {
        "type": "array", "minItems": 1, "items": {"type": "string", "minLength": 1}
    })))]
    pub data_readers: Option<BTreeMap<String, Sourced<Vec<Sourced<String>>>>>,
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
    /// For a Rust target: the Cargo build profile. For CMake: the build type, such as `Release`.
    /// For .NET: the build configuration.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub profile: Option<Sourced<String>>,
    /// Whether the target can use more than one thread at once. A test runner's target can, unless
    /// this is `false`: its tests then run one after another. A command can when it reads its number
    /// of threads from `FASTGATE_LEASE_THREADS`. fastgate sees that where `command`, `env` or `wrap`
    /// names the variable, and `true` says it of a script that reads it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parallel: Option<Sourced<bool>>,
    /// For pytest: split the test files into groups that run side by side. Defaults to true.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub split: Option<Sourced<bool>>,
    /// For Vitest, the runtime that starts its installed script. Defaults to Node.
    #[serde(skip_serializing_if="Option::is_none")]
    pub runtime: Option<Sourced<WebRuntime>>,
    /// For Bun, choose an exact set of files in place of `paths`.
    #[serde(skip_serializing_if="Option::is_none")]
    pub test_files: Option<Sourced<TestFiles>>,
    /// For Bun, a config file relative to the working directory.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bunfig: Option<Sourced<String>>,
    /// For Bun: give each test file its own globals. Defaults to true.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub isolate: Option<Sourced<bool>>,
    /// For CMake: the folder of the top `CMakeLists.txt`, relative to the project root. Defaults
    /// to the project root.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<Sourced<String>>,
    /// For CMake: the configure preset to start from.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub preset: Option<Sourced<String>>,
    /// For CMake: extra words for the configure call, such as `-DBUILD_TESTING=ON`.
    #[serde(default)]
    pub configure: Vec<Sourced<String>>,
    /// For CMake: globs of the files that a program reads while the project is configured.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "schema", schemars(skip))]
    pub configure_reads: Vec<Sourced<String>>,
    /// For CMake: the paths where such a program only looks whether something is there.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "schema", schemars(skip))]
    pub configure_looks: Vec<Sourced<String>>,
    /// For CMake: share compiled C and C++ files between the project's worktrees through
    /// fastgate's own store. Defaults to true. A compiler launcher of the project's own always
    /// wins.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub share_compiles: Option<Sourced<bool>>,
    /// For Unity: the test platform. Defaults to `edit`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<UnityMode>,
    /// A command prefix every child of this target runs under, such as a memory guard:
    /// `["systemd-run", "--user", "--scope", "-p", "MemoryMax=8G", "--"]`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(length(min = 1), extend("prefixItems" = [{"type": "string", "minLength": 1}])))]
    pub wrap: Option<Sourced<Vec<String>>>,
    /// A command prefix for each built-in Rust test case, such as `["fastgate", "wrap-db"]`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(length(min = 1), extend("prefixItems" = [{"type": "string", "minLength": 1}])))]
    pub case_wrap: Option<Sourced<Vec<String>>>,
    /// The `[database.<name>]` whose fresh copy each launch of the target gets, used once and then
    /// dropped: each native Rust test case, the whole command, or each file of a per-file command.
    /// Every test the launch runs shares that one copy. The run opens one session for the target,
    /// and each launch finds its copy in the variables of that table's `env` and in
    /// `DATABASE_URL`, with no other variable that leads to a database. A changed migration, seed,
    /// build script or hook script selects the target and invalidates its pass. For pytest, the
    /// controller's database with worker-urls-env.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub database: Option<Sourced<String>>,
    /// For pytest with a database and split = false: the variable that receives the
    /// space-separated private PostgreSQL URLs, one per xdist worker in index order.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(regex(pattern = crate::config::session_environment::NAME), length(min = 1)))]
    pub worker_urls_env: Option<Sourced<String>>,
    /// Variables set for every child of this target. In a value, `{root}` becomes the absolute path
    /// of the checkout that runs. Any other word in braces stays as written.
    #[serde(default)]
    pub env: BTreeMap<String, Sourced<String>>,
    /// The time budget of one test case. Defaults to `test.budget` in the fast tier; a
    /// heavy-tier target sets its own. A case over its budget fails.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(regex(pattern = fastgate_base::duration::PATTERN), length(min = 1)))]
    pub budget: Option<Sourced<String>>,
    /// The outer time limit of each process the target starts, as a backstop for a runner that
    /// hangs outside any one case. Past it, the target's processes are stopped and the target has
    /// not run. Defaults to `60m`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(regex(pattern = fastgate_base::duration::PATTERN), length(min = 1)))]
    pub timeout: Option<Sourced<String>>,
    /// Steps, by name, that run before this target, once per run.
    #[serde(default)]
    pub needs: Vec<Sourced<String>>,
    /// The blocks of recipes whose files it reads, by their full names.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "schema", schemars(skip))]
    pub recipes: Vec<Sourced<String>>,
    /// The checks, by their full names, whose end its tests wait for when they are in the same run.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "schema", schemars(skip))]
    pub after: Vec<Sourced<String>>,
    /// Variables of its tests whose text names a variable of its services, such as
    /// `{DATABASE_URL}?schema=a`. Only the tests get them, with the values of their own copies.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[cfg_attr(feature = "schema", schemars(skip))]
    pub resource_env: BTreeMap<String, Sourced<String>>,
    /// What each program that it starts gets for its own, by the variable that gets it.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[cfg_attr(feature = "schema", schemars(skip))]
    pub request: BTreeMap<String, Sourced<super::recipe::Requested>>,
    /// Which runs include this target.
    #[serde(default)]
    pub selection: Selection,
    /// The tier this target runs in. Defaults to `general.tier`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tier: Option<Tier>,
    /// Targets or groups this target's own changes reach, followed until nothing new is added.
    #[serde(default)]
    pub reaches: Vec<Sourced<String>>,
    /// Globs of paths that select this target whatever their owner, even when a rule ignores them.
    #[serde(default)]
    pub reads: Vec<Sourced<String>>,
    /// Whether a `custom` says what its command opens, also when that is nothing. Other checks have
    /// no answer. A pass counts the files that follow from it, and not the answer.
    #[serde(default, skip_serializing)]
    #[cfg_attr(feature = "schema", schemars(skip))]
    pub says_reads: Option<bool>,
    /// Project-relative files or globs of files that the target writes again during its run,
    /// from its keyed inputs, such as a fixture that a test edits and puts back, or files a test
    /// generates again. Each file is an input, counted by its content at the start also where Git
    /// ignores it, and an edit to it selects the target. A fresh run whose file ends as it started
    /// keeps its pass. Only add a file when this target is the only writer of the file during its
    /// run. No `!` entry, absolute path, `.` or `..`. Like the boundaries, it must be committed.
    #[serde(default)]
    pub rewrites: Vec<Sourced<String>>,
    /// Targets that run this one's work too. When one of them is selected, this one is not run.
    #[serde(default)]
    pub covered_by: Vec<Sourced<String>>,
    /// What the target checks.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// The command template and its tracked file inventory.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct PerFileDef {
    /// Project-relative globs. Each matching tracked file is one case.
    #[cfg_attr(feature = "schema", schemars(length(min = 1), extend("items" = {"type": "string", "minLength": 1})))]
    pub files: Sourced<Vec<String>>,
    /// Program and arguments with a separate `{file}` argument for the selected file.
    #[cfg_attr(feature = "schema", schemars(length(min = 2), extend(
        "contains" = {"const": "{file}"},
        "prefixItems" = [{"type": "string", "minLength": 1, "not": {"const": "{file}"}}]
    )))]
    pub command: Sourced<Vec<String>>,
}

/// A step several targets share, such as staging a build their tests read. It runs from the
/// project root before its consumers. A shared recipe can retry once in fresh staging.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
#[cfg_attr(feature = "schema", schemars(extend("required" = ["command"])))]
pub struct StepDef {
    /// The program and its arguments.
    #[cfg_attr(feature = "schema", schemars(length(min = 1), extend("prefixItems" = [{"type": "string", "minLength": 1}])))]
    pub command: Sourced<Vec<String>>,
    /// Globs of files the step reads, rooted in the project or a declared external tree.
    #[serde(default)]
    pub inputs: Vec<Sourced<String>>,
    /// Globs of files the step writes, rooted in the project or a declared external tree.
    #[serde(default)]
    pub outputs: Vec<Sourced<String>>,
    /// The step's time limit. Past it, the step is stopped and has failed. Defaults to `60m`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(regex(pattern = fastgate_base::duration::PATTERN), length(min = 1)))]
    pub timeout: Option<Sourced<String>>,
    /// A command prefix the step runs under, as a target's `wrap`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(length(min = 1), extend("prefixItems" = [{"type": "string", "minLength": 1}])))]
    pub wrap: Option<Sourced<Vec<String>>>,
    /// Variables set for the step, with `{root}` replaced as in a target's `env`.
    #[serde(default)]
    pub env: BTreeMap<String, Sourced<String>>,
    /// What the step does.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// How a target runs. Each runner arrives with the stage that builds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum Runner {
    /// Runs `command` and judges it by its exit code, or by the JUnit file it writes.
    Command,
    /// Runs Rust tests with the built-in per-case runner.
    Rust,
    /// Runs Go tests in the selected packages.
    Go,
    /// Runs a Python project's tests with pytest.
    Pytest,
    /// Runs TypeScript and JavaScript tests with Vitest.
    Vitest,
    /// Runs TypeScript and JavaScript tests with Jest.
    Jest,
    /// Runs TypeScript and JavaScript tests with `bun test`.
    Bun,
    /// Builds a C or C++ project with CMake and runs its tests with CTest.
    Cmake,
    /// Builds a .NET solution and runs its tests with `dotnet test`.
    Dotnet,
    /// Runs a Unity project's tests in the Editor.
    Unity,
    /// Runs named leaf targets in a fixed order as one target.
    Parts,
    Ruff,
    Oxlint,
    Oxfmt,
    Mypy,
    Ty,
    Tsc,
    BunCheck,
    Clippy,
    Rustfmt,
}

impl TargetDef {
    /// Whether the config itself shows that the command reads its number of threads.
    pub fn names_its_threads(&self) -> bool {
        let words = [&self.command, &self.wrap].into_iter().flatten();
        let words = words.flat_map(|words| &words.value);
        let mut all = words.chain(self.env.values().map(|value| &value.value));
        all.any(|word| word.contains(fastgate_base::env::THREADS_ENV))
    }
}

impl Runner {
    /// The name the config gives it.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Command => "command",
            Self::Rust => "rust",
            Self::Go => "go",
            Self::Pytest => "pytest",
            Self::Vitest => "vitest",
            Self::Jest => "jest",
            Self::Bun => "bun",
            Self::Cmake => "cmake",
            Self::Dotnet => "dotnet",
            Self::Unity => "unity",
            Self::Parts => "parts",
            Self::Ruff => "ruff",
            Self::Oxlint => "oxlint",
            Self::Oxfmt => "oxfmt",
            Self::Mypy => "mypy",
            Self::Ty => "ty",
            Self::Tsc => "tsc",
            Self::BunCheck => "bun-check",
            Self::Clippy => "clippy",
            Self::Rustfmt => "rustfmt",
        }
    }

    pub(in crate::config) const fn tool(self) -> Option<Tool> {
        match self {
            Self::Ruff => Some(Tool::Ruff),
            Self::Oxlint => Some(Tool::Oxlint),
            Self::Oxfmt => Some(Tool::Oxfmt),
            Self::Mypy => Some(Tool::Mypy),
            Self::Ty => Some(Tool::Ty),
            Self::Tsc => Some(Tool::Tsc),
            Self::BunCheck => Some(Tool::BunCheck),
            Self::Clippy => Some(Tool::Clippy),
            Self::Rustfmt => Some(Tool::Rustfmt),
            Self::Rust | Self::Go | Self::Command | Self::Parts => None,
            Self::Pytest
            | Self::Vitest
            | Self::Jest
            | Self::Bun
            | Self::Cmake
            | Self::Dotnet
            | Self::Unity => None,
        }
    }

    /// Whether it starts tests itself, unlike a check tool and a list of parts.
    pub(in crate::config) const fn runs_tests(self) -> bool {
        self.tool().is_none() && !matches!(self, Self::Parts)
    }

    /// Whether a test tool runs its whole suite for this runner, as [`Suite`] holds it.
    ///
    /// [`Suite`]: crate::config::Suite
    pub(in crate::config) const fn is_suite(self) -> bool {
        matches!(
            self,
            Self::Pytest
                | Self::Vitest
                | Self::Jest
                | Self::Bun
                | Self::Cmake
                | Self::Dotnet
                | Self::Unity
        )
    }
}

/// Where a Unity project's tests run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum UnityMode {
    /// In the Editor itself.
    #[default]
    Edit,
    /// In play mode.
    Play,
}

/// Which cases marked `#[ignore]` a Rust target runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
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
