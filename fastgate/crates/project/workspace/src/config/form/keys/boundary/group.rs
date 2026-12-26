//! A group of tests, and a command of the project's own.

use crate::config::de::Sourced;
use crate::config::form::keys::words::{
    Args, CommandLine, DataReadersMap, Env, Request, ResourceUse, Reuse, Text, Texts, When,
};
use crate::config::keys::target::WebRuntime;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A group of tests: which tests, what they wait for and what they use.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Group {
    /// What the tests check. Normal: none.
    pub description: Option<Text>,
    /// `always`, `change` for runs where a file that it reads changed, or `asked` for only when
    /// someone names it. Normal: the boundary's.
    pub when: Option<Sourced<When>>,

    /// Packages whose tests run, for Rust and Go. Normal: every package of the boundary.
    #[serde(default)]
    pub packages: Texts,
    /// Test files, as globs from the project's main folder. A `!` leaves files out, and the last
    /// match wins. A folder means the tool's test files below it. For Python, TypeScript and
    /// JavaScript. Normal: every test of the boundary.
    #[serde(default)]
    pub files: Texts,
    /// Cargo features. Normal: the packages' own.
    #[serde(default)]
    pub features: Texts,
    /// For Rust: `lib`, `bins`, `tests` for all test files, `doc`, or the name of one test file.
    /// Normal: all.
    #[serde(default)]
    pub programs: Texts,
    /// Modules, such as `login::`, or parts of names: only these tests. Normal: all.
    #[serde(default)]
    pub only: Texts,
    /// Modules or parts of names that this group leaves out. Normal: none.
    #[serde(default)]
    pub except: Texts,
    /// For Rust, tests marked `#[ignore]`: `skip`, `only` or `all`. Normal: `skip`.
    pub ignored: Option<Sourced<Ignored>>,
    /// The test runner, for a language with a choice: `vitest`, `jest` or `bun`. Normal: the one of
    /// the language's file.
    pub tool: Option<Sourced<TestTool>>,

    /// Recipes that must be done first, besides those of the boundary. Normal: none.
    #[serde(default)]
    pub recipes: Texts,
    /// Services that the tests use, besides those of the boundary. Normal: none.
    #[serde(default)]
    pub resources: Vec<Sourced<ResourceUse>>,
    /// Groups that run first, when they are part of the run. Only the order. Normal: none.
    #[serde(default)]
    pub after: Texts,

    /// Files that count besides the boundary's `reads` and the ones that fastgate finds itself.
    /// Normal: none.
    #[serde(default)]
    pub reads: Texts,
    /// Paths where only it counts whether something is there. Normal: none.
    #[serde(default)]
    pub looks: Texts,
    /// Files in the project that the tests write again. Normal: none.
    #[serde(default)]
    pub writes: Texts,
    /// For Rust and C: files that only named tests read, as globs mapped to readers. In Rust a
    /// reader is `<package>` or `<package> --test <name>`, and `[]` means the package holding the
    /// file and packages built from it. In C a reader is a test name, and `[]` means no test reads
    /// it while running. Files matching no glob count for all tests. Normal: none.
    pub data_readers: Option<Sourced<DataReadersMap>>,
    /// What must be different in each run, by the variable that gets it: `port`, `name` or
    /// `folder`. Each program that fastgate starts gets its own, so each Rust test does, and all
    /// tests of one pytest or Vitest process share theirs. The doctests of a group share one set
    /// too, so two of them that take the port would meet. Normal: none.
    #[serde(default)]
    pub request: Request,
    /// Variables of the tests. `{NAME}` takes a value of `args`, `request` or an exported name of a
    /// service. They win over the boundary's, name by name. Normal: none.
    #[serde(default)]
    pub env: Env,
    /// Values for `{name}` in `env` and `flags`. Normal: none.
    #[serde(default)]
    pub args: Args,
    /// More words for the test program. Normal: none.
    #[serde(default)]
    pub flags: Texts,
    /// Images that the tests' own code starts, such as `redis:8`. Another image behind the name
    /// ends the pass.
    /// `[]` promises that all container commands are fakes. Normal: unknown.
    pub container_images: Option<Texts>,

    /// The folder where the tests start. Normal: the folder of the package.
    pub root: Option<Text>,
    /// Words that go before the test program. `[]` is none. Normal: the boundary's.
    pub wrap: Option<Sourced<Vec<String>>>,
    /// How long the whole group may take. Normal: the boundary's.
    #[cfg_attr(feature = "schema", schemars(regex(pattern = fastgate_base::duration::PATTERN), length(min = 1)))]
    pub limit: Option<Text>,
    /// How long one test may take. Normal: the boundary's.
    #[cfg_attr(feature = "schema", schemars(regex(pattern = fastgate_base::duration::PATTERN), length(min = 1)))]
    pub case_limit: Option<Text>,
    /// Whether the tests may run side by side. Normal: the boundary's, then `checks.parallel`.
    pub parallel: Option<Sourced<bool>>,
    /// Which earlier passes count: `true`, `whole` or `false`. Normal: the boundary's.
    pub reuse: Option<Sourced<Reuse>>,
    /// How the tests are built, such as `release`. For Rust, C and C#. Normal: the language's file.
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub build_type: Option<Text>,
    /// Cargo's build folder. Only for Rust. Normal: the boundary's.
    pub target_dir: Option<Text>,
    /// For C#: the solution or project to test. Normal: what .NET finds.
    pub project: Option<Text>,
    /// For Vitest: the program that runs it. Normal: the language's file.
    pub runtime: Option<Sourced<WebRuntime>>,
    /// For Bun: its settings file, from the folder where the tests run. Normal: the language's file.
    pub bunfig: Option<Text>,
    /// For Bun: each test file has its own globals. Normal: the language's file.
    pub isolate: Option<Sourced<bool>>,
    /// For pytest: run the test files in several groups side by side. Normal: the language's file.
    pub split: Option<Sourced<bool>>,
}

/// Which tests marked `#[ignore]` run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum Ignored {
    /// Only tests without the mark.
    #[default]
    Skip,
    /// Only tests with the mark.
    Only,
    /// Both.
    All,
}

/// The test runner of a group, where the language has more than one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum TestTool {
    Pytest,
    Vitest,
    Jest,
    Bun,
}

/// A command of the project's own, for a language or a tool that fastgate does not know.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Custom {
    /// What kind of check it is, which is where it stands in the gate: `lint`, `format`,
    /// `typecheck`, `test` or `check`.
    #[serde(rename = "type")]
    pub kind: Sourced<Kind>,
    /// The command. With `each`, `{file}` is the file. With `report`, the command writes its list
    /// of tests to the file in `$FASTGATE_JUNIT`, which is also `{junit}`.
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub run: Sourced<CommandLine>,
    /// One run for each file that Git tracks and one of these globs matches. Normal: one run.
    #[serde(default)]
    pub each: Texts,
    /// `junit`: the command writes a list of its tests. Normal: none, and the exit code says
    /// whether it is green.
    pub report: Option<Sourced<Report>>,
    /// What the command checks. Normal: none.
    pub description: Option<Text>,
    /// `always`, `change` or `asked`. Normal: the boundary's.
    pub when: Option<Sourced<When>>,

    /// Recipes that must be done first. Normal: none.
    #[serde(default)]
    pub recipes: Texts,
    /// Services that it uses. Normal: none.
    #[serde(default)]
    pub resources: Vec<Sourced<ResourceUse>>,
    /// Checks that run first, when they are part of the run. Only the order. Normal: none.
    #[serde(default)]
    pub after: Texts,

    /// Files that count besides the boundary's own and those of `uses`. `[]` says that there is
    /// nothing else. Normal: not known, and then it runs every time.
    pub reads: Option<Texts>,
    /// Paths where only it counts whether something is there. Normal: none.
    #[serde(default)]
    pub looks: Texts,
    /// Files in the project that it writes again. Normal: none.
    #[serde(default)]
    pub writes: Texts,
    /// What must be different in each run, by the variable that gets it. Normal: none.
    #[serde(default)]
    pub request: Request,
    /// Variables of the command. They win over the boundary's, name by name. Normal: none.
    #[serde(default)]
    pub env: Env,
    /// Values for `{name}` in `run` and `env`. Normal: none.
    #[serde(default)]
    pub args: Args,
    /// Images that the command starts.
    /// `[]` promises that all container commands are fakes. Normal: unknown.
    pub container_images: Option<Texts>,

    /// The folder where the command starts. `reads` and `writes` start at the main folder all the
    /// same. Normal: the project's main folder.
    pub root: Option<Text>,
    /// Words that go before the command. `[]` is none. Normal: the boundary's.
    pub wrap: Option<Sourced<Vec<String>>>,
    /// How long it may take. Normal: the boundary's.
    #[cfg_attr(feature = "schema", schemars(regex(pattern = fastgate_base::duration::PATTERN), length(min = 1)))]
    pub limit: Option<Text>,
    /// How long one test of its `report`, or one file of `each`, may take. Normal: the boundary's,
    /// and none for a command without `report` and `each`.
    #[cfg_attr(feature = "schema", schemars(regex(pattern = fastgate_base::duration::PATTERN), length(min = 1)))]
    pub case_limit: Option<Text>,
    /// Whether it uses more than one thread, as many as `$FASTGATE_LEASE_THREADS` says. With `each` it
    /// runs for several files side by side, unless somebody says `false`. Without `each` it has one
    /// thread, unless somebody says `true` or the command names that variable. Normal: the
    /// boundary's.
    pub parallel: Option<Sourced<bool>>,
    /// `false`: it runs every time. Normal: the boundary's.
    pub reuse: Option<Sourced<Reuse>>,
}

/// The kind of a check, which is its place in the gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    Lint,
    Format,
    Typecheck,
    Test,
    Check,
}

/// How a command tells its tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum Report {
    /// A JUnit XML file.
    Junit,
}
