//! What each target runs and each step does: the runner's own keys, the guard prefix, the
//! variables, the budget of one case and the steps it needs. A key that belongs to another runner
//! is an error, because a key that is read by nothing is a setting that silently does nothing.

use super::duration;
mod case_prefixes;
pub(in crate::config) mod data_readers;
mod go;
mod names;
mod per_file;
mod requests;
mod rooted;
mod suite;
use super::paths::Paths;
use super::resolve::location;
use super::settings::{BuildSettings, EffectiveSettings};
use super::values::command_fault;
use crate::config::de::Sourced;
use crate::config::keys::project::ProjectFile;
use crate::config::keys::target::{self, Runner, StepDef, TargetDef};
use crate::config::tree::source::Source;
use crate::select::Pattern;
use crate::select::matcher::PatternSet;
pub use data_readers::{DataReaders, Reader};
use fastgate_base::env::RETIRED_SEED_ENV;
use fastgate_diag::{Diagnostic, codes};
pub use names::Names;
pub use per_file::PerFile;
pub use requests::Requests;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::time::Duration;
pub(super) use suite::not_built;
pub(crate) use suite::suite_owns_flag;
pub use suite::{PytestWorkers, Suite, SuiteTool, WorkerDatabase};

/// What one target runs, and how.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    pub kind: RunKind,
    /// Effective requirements of this test launch.
    pub resources: Vec<String>,
    /// Variables of the tests whose text takes values from its services.
    pub resource_env: BTreeMap<String, String>,
    /// What each program of it gets for its own.
    pub requests: Requests,
    pub cwd: Option<PathBuf>,
    /// A prefix every child runs under, such as a memory guard. Empty for none.
    pub wrap: Vec<String>,
    /// Variables set for every child.
    pub env: BTreeMap<String, String>,
    /// The budget of one case. `None` only for a command with no JUnit file and no `budget` of its
    /// own, which is one case limited by the target's timeout alone.
    pub budget: Option<Duration>,
    /// The steps that run first, by name.
    pub needs: Vec<String>,
    /// The outer time limit of each process the target starts.
    pub timeout: Duration,
    /// Effective build and run settings in force for this target, keyed into passes and shown in
    /// `run --json`.
    pub settings: EffectiveSettings,
    /// Crates named in `[rust.test.profile.package.<name>]` from project, include, extra, local
    /// or `--set` layers, checked against Cargo metadata for `FG2039`. Never enters the pass or
    /// group key.
    pub strict_profile_packages: BTreeMap<String, Source>,
    /// True when a configuration layer explicitly set `rust.test.profile.debug` rather than
    /// relying on the built-in `0` default. Never enters the pass or group key.
    pub explicit_profile_debug: bool,
    /// Manifest paths of every Rust target in the project, used to validate
    /// `strict_profile_packages` across multi-workspace projects without false `FG2039`.
    pub rust_manifests: Vec<PathBuf>,
    /// The entries of the project's skip list for this target. Those that leave a case out today
    /// enter the pass key.
    pub skips: Vec<super::skips::Skip>,
    /// The `[database.<name>]` whose fresh copy each launch of the target gets: each native Rust
    /// case, the command, or each file of a per-file command. For pytest, the controller's
    /// database, which its worker-database path serves on its own.
    pub database: Option<String>,
    /// The connections each case may hold on `database`: its `connections-per-case`, or the
    /// default. `None` without a database.
    pub connections_per_case: Option<u32>,
}

/// The time limit of a process when its target or step sets none.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60 * 60);

/// The runner and its own settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunKind {
    /// A program and its arguments, run from the project root, and whether it writes a JUnit
    /// report to the path fastgate gives it.
    Command {
        argv: Vec<String>,
        junit: bool,
        /// Whether it reads its number of threads from `FASTGATE_LEASE_THREADS`. One that does not
        /// counts as one thread. `None` when nothing in the config says so.
        parallel: Option<bool>,
    },
    /// A command target with one case for each matching tracked file.
    PerFile(PerFile),
    /// Built-in per-case Rust tests over one Cargo manifest.
    Rust(RustTest),
    /// `go test` over one or more package patterns.
    Go(GoTest),
    /// A test tool that runs its own suite, such as pytest or Vitest. Everything but the tool's
    /// own language crate reads only what all of them share.
    Suite(Suite),
    /// An ordered selection of other targets, prepared and run one at a time.
    Parts(Vec<String>),
}

impl RunKind {
    /// Native cases and files are selected after listing. Each launch needs a fresh binding.
    pub fn case_resources(&self) -> bool {
        matches!(
            self,
            Self::PerFile(_)
                | Self::Rust(RustTest {
                    doc_only: false,
                    ..
                })
        )
    }

    /// One resource batch can live through a single test invocation.
    /// The existing database controller owns a separate worker pool.
    pub fn whole_resource_launch(&self) -> bool {
        matches!(
            self,
            Self::Command { .. }
                | Self::Suite(Suite {
                    tool: SuiteTool::Pytest {
                        split: false,
                        database: None,
                        ..
                    },
                    ..
                })
        )
    }

    /// Whether a leaf can use more than one thread at once: a test tool, unless its config says that
    /// its tests may not run side by side, and a command that reads its number of threads.
    pub fn parallel(&self) -> bool {
        match self {
            Self::Command { parallel, .. } => *parallel == Some(true),
            Self::PerFile(PerFile { parallel, .. })
            | Self::Rust(RustTest { parallel, .. })
            | Self::Go(GoTest { parallel, .. })
            | Self::Suite(Suite { parallel, .. }) => *parallel,
            Self::Parts(_) => true,
        }
    }

    /// Whether a leaf never uses more than one thread. A build uses more also when the tests run one
    /// after another, and a command that says nothing gets all of a run that it has to itself.
    pub fn one_thread(&self) -> bool {
        match self {
            Self::Command { parallel, .. } => *parallel == Some(false),
            Self::PerFile(command) => !command.parallel,
            Self::Suite(suite) => !suite.parallel && !suite.tool.builds(),
            _ => false,
        }
    }

    /// The suite, when one test tool runs it.
    pub fn suite(&self) -> Option<&Suite> {
        match self {
            Self::Suite(suite) => Some(suite),
            _ => None,
        }
    }

    /// Whether a leaf keeps the width it starts with to its end, because its tool reads the number
    /// once. Only the tests of a Rust target each take a thread of the run as one comes free. A tool
    /// that never asks for the number has nothing to keep.
    pub fn keeps_width(&self) -> bool {
        match self {
            Self::Rust(_) | Self::Parts(_) => false,
            Self::Suite(suite) => suite.reads_width(),
            _ => true,
        }
    }

    /// Whether a leaf can use no more threads than it has tests: it starts one process for each
    /// thread and builds nothing before them. A build can use every thread for a single test.
    pub fn bounded_by_cases(&self) -> bool {
        match self {
            Self::PerFile(_) => true,
            Self::Suite(suite) => !suite.tool.builds(),
            _ => false,
        }
    }

    /// The words the config gives the runner, which can hold credentials: a command's argv, the
    /// Rust runner's filter, case wrapper and flags, or a suite's launcher and tool arguments.
    pub fn arguments(&self) -> impl Iterator<Item = &String> {
        let words: [&[String]; 3] = match self {
            Self::Command { argv, .. } => [argv, &[], &[]],
            Self::PerFile(command) => [&command.argv, &[], &[]],
            Self::Rust(rust) => [rust.filter.as_slice(), &rust.case_wrap, &rust.flags],
            Self::Suite(suite) => [&suite.launcher, &suite.args, suite.tool.arguments()],
            Self::Go(_) | Self::Parts(_) => [&[], &[], &[]],
        };
        words.into_iter().flatten()
    }
}

/// Cargo inputs for the Rust runner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RustBuild {
    pub manifest: String,
    pub manifest_declared: PathBuf,
    pub packages: Vec<String>,
    pub features: Vec<String>,
    pub target_dir: Option<String>,
    pub profile: Option<String>,
    pub targets: RustTargets,
    /// The build this target shares with the other targets of its group in this run, or `None`
    /// when it builds alone. The config never sets it; a run fills it in for its selection.
    pub group: Option<Box<RustGroup>>,
    /// Effective build settings (such as test-profile overrides) applied when the target uses
    /// Cargo's default test profile.
    pub settings: BuildSettings,
}

/// One Cargo build for several Rust targets that agree on everything but their packages, features
/// and target kinds, or the whole build of one target that a run narrows to a part of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RustGroup {
    /// The group's targets, by name.
    pub members: Vec<String>,
    /// Every member's declared packages, each once, in the order the members name them.
    pub packages: Vec<String>,
    /// Every member's features, each once and written `package/feature`, so each turns on in its
    /// own member's package; no other member names that package with other features.
    pub features: Vec<String>,
    /// Every target kind any member declares, which a narrower selection of one target in a run
    /// does not change.
    pub targets: RustTargets,
    /// Each member's own share of the build, in member order.
    pub shares: Vec<RustShare>,
    /// Targets that name their kinds, and whose packages the members test with Cargo's default
    /// kinds. In a run, those that take their tests from this build, which they add nothing to.
    pub guests: Vec<RustShare>,
    /// The agreed build settings every member of the group shares.
    pub build_settings: BuildSettings,
    /// Whether the target takes this build only when its build folder already holds it, and else
    /// builds its own packages alone.
    pub only_held: bool,
    /// Whether the target is a guest of this build. It takes part when `guests` holds any, and
    /// builds its own packages alone in every other run.
    pub guest: bool,
}

impl RustGroup {
    /// Whether the target's tests may come from this build or from its own packages alone, so that
    /// each has a pass of its own.
    pub fn either(&self) -> bool {
        self.only_held || self.guest
    }

    /// Whether other targets have a share in this build, whose features can then reach the tests of
    /// this one.
    pub fn is_shared(&self) -> bool {
        self.guest || self.members.len() + self.guests.len() > 1
    }
}

/// What one member of a group asks of the group's build.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct RustShare {
    /// The member's target name.
    pub name: String,
    /// The packages the member declares, as it spells them.
    pub packages: Vec<String>,
    /// Its features, each written `package/feature`.
    pub features: Vec<String>,
    /// The target kinds the member declares, which are the tests it takes from the build.
    pub targets: RustTargets,
}

/// An empty set takes Cargo's default selection, which includes documentation tests.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize)]
pub struct RustTargets {
    pub lib: bool,
    pub bins: bool,
    pub tests: bool,
    pub named: Vec<String>,
}

impl RustTargets {
    pub fn is_default(&self) -> bool {
        !self.lib && !self.bins && !self.tests && self.named.is_empty()
    }
}

/// A built-in Rust test target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RustTest {
    pub build: RustBuild,
    pub doc_only: bool,
    pub case_wrap: Vec<String>,
    pub filter: Option<String>,
    /// Sorted, disjoint module paths with their trailing `::`. Empty selects all modules.
    pub case_prefixes: Vec<String>,
    pub names: Names,
    /// More words for each of its test programs.
    pub flags: Vec<String>,
    pub run_ignored: target::RunIgnored,
    /// Whether its tests may run side by side.
    pub parallel: bool,
    /// Who reads the data files of the packages. `None` when the project does not say, so each such
    /// file can reach every package.
    pub data_readers: Option<DataReaders>,
}

impl RustTest {
    /// Whether the target runs the doctests of its packages, unless a filter or a schedule leaves
    /// them out.
    pub fn runs_doctests(&self) -> bool {
        self.doc_only || self.build.targets.is_default()
    }
}

/// A checked Cargo selection for an affected Rust target.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub enum RustScope {
    Packages(Vec<String>),
    Integration { package: String, test: String },
}

impl RustScope {
    /// The packages that all or a part of runs, as the target spells them.
    pub fn packages(&self) -> &[String] {
        match self {
            Self::Packages(packages) => packages,
            Self::Integration { package, .. } => std::slice::from_ref(package),
        }
    }

    pub fn apply_to(&self, build: &mut RustBuild) {
        match self {
            Self::Packages(packages) => build.packages.clone_from(packages),
            Self::Integration { package, test } => {
                build.packages = vec![package.clone()];
                build.targets = RustTargets {
                    named: vec![test.clone()],
                    ..RustTargets::default()
                };
            }
        }
    }
}

/// A Go target's settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoTest {
    pub packages: Vec<String>,
    pub trimpath: Option<bool>,
    /// Whether its tests may run side by side.
    pub parallel: bool,
}

/// A step several targets share.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub argv: Vec<String>,
    pub inputs: Vec<StepPath>,
    pub outputs: Vec<StepPath>,
    pub wrap: Vec<String>,
    pub env: BTreeMap<String, String>,
    /// The step's time limit.
    pub timeout: Duration,
}

/// One filesystem pattern and the spelling by which Git can see its links change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepPath {
    pub glob: String,
    pub declared: PathBuf,
    pub(in crate::config) spelling: String,
    pub source: fastgate_diag::Location,
}

/// What the steps `needs` read in the checkout. A path elsewhere is no path that Git can change.
pub(super) fn inputs(steps: &BTreeMap<String, Step>, needs: &[String]) -> Vec<Pattern> {
    let steps = needs.iter().filter_map(|name| steps.get(name));
    let inputs = steps.flat_map(|step| &step.inputs);
    let inside = inputs.filter(|path| !std::path::Path::new(&path.glob).is_absolute());
    let pattern = |path: &StepPath| Pattern {
        glob: path.glob.clone(),
        source: path.source.clone(),
    };
    inside.map(pattern).collect()
}

/// The run of one target. `fast_budget` is `defaults.budget`, which a fast-tier target takes when
/// it sets no budget of its own.
pub(super) fn run_of(
    target: &Sourced<TargetDef>,
    heavy: bool,
    fast_budget: Duration,
    paths: &Paths<'_>,
    faults: &mut Vec<Diagnostic>,
) -> Option<Run> {
    let def = &target.value;
    let before = faults.len();
    foreign_keys(target, faults);
    let images = def.container_images.iter();
    for image in images.filter(|image| !names_an_image(&image.value)) {
        let why = "name one image as Docker or Podman knows it, such as `postgres:17`";
        faults.push(image.diagnostic(&codes::config::BAD_VALUE, why));
    }
    if let Some(setting) = def.env.get(RETIRED_SEED_ENV) {
        faults.push(setting.diagnostic(
            &codes::config::BAD_VALUE,
            format!("{RETIRED_SEED_ENV} has been removed with cross-worktree Cargo dependency seeding. Remove this target environment setting."),
        ));
    }
    let cwd = def
        .cwd
        .as_ref()
        .and_then(|path| resolved(path, paths.literal(path), faults));
    let kind = match def.runner {
        Runner::Command => command_kind(target, faults),
        Runner::Rust => rust_kind(target, cwd.is_some(), paths, faults),
        Runner::Go => Some(go::kind(target, faults)),
        Runner::Parts => parts_kind(target, faults),
        runner if runner.is_suite() => suite::kind(target, paths, faults).map(RunKind::Suite),
        _ => unreachable!("tool runners resolve as checks"),
    };
    let per_case = !matches!(
        &kind,
        Some(RunKind::Command { junit: false, .. } | RunKind::Parts(_))
    );
    let budget = budget_of(target, heavy, per_case, fast_budget, faults);
    let wrap = wrap_of(def.wrap.as_ref(), faults);
    let (requests, resource_env) = Requests::of(def);
    let run = Run {
        kind: kind?.rooted(paths.root_text()),
        resources: def.resources.as_deref().map(strings).unwrap_or_default(),
        resource_env,
        requests,
        cwd,
        wrap,
        env: paths.rooted(&def.env),
        budget,
        needs: def.needs.iter().map(|n| n.value.clone()).collect(),
        timeout: timeout_of(def.timeout.as_ref(), faults),
        settings: EffectiveSettings::default(),
        strict_profile_packages: BTreeMap::new(),
        explicit_profile_debug: false,
        rust_manifests: Vec::new(),
        skips: Vec::new(),
        database: def.database.as_ref().map(|name| name.value.clone()),
        connections_per_case: None,
    };
    (faults.len() == before).then_some(run)
}

/// Every step, checked: a command with a program, and inputs and outputs that are valid globs.
pub(super) fn step_of(
    name: &str,
    step: &Sourced<StepDef>,
    paths: &Paths<'_>,
    faults: &mut Vec<Diagnostic>,
) -> Option<Step> {
    let def = &step.value;
    let before = faults.len();
    faults.extend(command_fault(&def.command));
    let inputs = step_paths(
        paths,
        &def.inputs,
        &format!("the inputs of step {name}"),
        faults,
    );
    let outputs = step_paths(
        paths,
        &def.outputs,
        &format!("the outputs of step {name}"),
        faults,
    );
    let wrap = wrap_of(def.wrap.as_ref(), faults);
    let _ = location(step, faults);
    let made = Step {
        argv: def.command.value.clone(),
        inputs,
        outputs,
        wrap,
        env: paths.rooted(&def.env),
        timeout: timeout_of(def.timeout.as_ref(), faults),
    };
    (faults.len() == before).then_some(made)
}

/// An error for each `needs` entry that names no step.
pub(super) fn check_needs(
    targets: &BTreeMap<String, Sourced<TargetDef>>,
    steps: &BTreeMap<String, Sourced<StepDef>>,
    faults: &mut Vec<Diagnostic>,
) {
    for need in targets.values().flat_map(|t| &t.value.needs) {
        if !steps.contains_key(&need.value) {
            let declared: Vec<&str> = steps.keys().map(String::as_str).collect();
            let list = if declared.is_empty() {
                "none is declared".to_owned()
            } else {
                format!("declared: {}", declared.join(", "))
            };
            faults.push(need.diagnostic(
                &codes::run::UNKNOWN_STEP,
                format!("`{}` names no `[step.<name>]`; {list}", need.value),
            ));
        }
    }
}

fn wrap_of(wrap: Option<&Sourced<Vec<String>>>, faults: &mut Vec<Diagnostic>) -> Vec<String> {
    let Some(wrap) = wrap else {
        return Vec::new();
    };
    if wrap.value.is_empty() || wrap.value[0].is_empty() {
        faults.push(wrap.diagnostic(
            &codes::config::BAD_VALUE,
            "the prefix is empty; give the program and its arguments, or omit the setting",
        ));
    }
    wrap.value.clone()
}

fn command_kind(target: &Sourced<TargetDef>, faults: &mut Vec<Diagnostic>) -> Option<RunKind> {
    let def = &target.value;
    if let Some(per_file) = &def.per_file {
        if let Some(command) = &def.command {
            faults.push(command.diagnostic(
                &codes::config::BAD_VALUE,
                "give either `command` or `per-file`",
            ));
            return None;
        }
        return per_file::kind(target, per_file, faults);
    }
    let Some(argv) = &def.command else {
        faults.push(target.child_diagnostic(
            "command",
            &codes::config::MISSING_KEY,
            "give `command` or `per-file` when `runner = \"command\"`",
        ));
        return None;
    };
    if let Some(d) = command_fault(argv) {
        faults.push(d);
        return None;
    }
    Some(RunKind::Command {
        argv: argv.value.clone(),
        junit: def.junit.as_ref().is_some_and(|j| j.value),
        parallel: match &def.parallel {
            Some(parallel) => Some(parallel.value),
            None => def.names_its_threads().then_some(true),
        },
    })
}

fn parts_kind(target: &Sourced<TargetDef>, faults: &mut Vec<Diagnostic>) -> Option<RunKind> {
    let Some(parts) = &target.value.parts else {
        faults.push(target.child_diagnostic(
            "parts",
            &codes::config::MISSING_KEY,
            "`parts` is required for the parts runner",
        ));
        return None;
    };
    if parts.value.is_empty() {
        faults.push(parts.diagnostic(&codes::config::BAD_VALUE, "give at least one part"));
    }
    Some(RunKind::Parts(strings(&parts.value)))
}

/// Every named part is one opt-in leaf, and appears only once in a target.
pub(super) fn check_parts(
    targets: &BTreeMap<String, Sourced<TargetDef>>,
    faults: &mut Vec<Diagnostic>,
) {
    for parent in targets.values().filter(|t| t.value.runner == Runner::Parts) {
        let Some(parts) = &parent.value.parts else {
            continue;
        };
        let mut used = BTreeSet::new();
        for part in &parts.value {
            let why = match targets.get(&part.value) {
                None => "has no target declaration",
                Some(t) if t.value.runner == Runner::Parts => "is itself a target with parts",
                Some(t) if t.value.runner.tool().is_some() => "is a native check tool",
                Some(t) if t.value.selection != target::Selection::OptIn => {
                    "must have `selection = \"opt-in\"`"
                }
                Some(_) if !used.insert(&part.value) => "appears twice in this target",
                Some(_) => continue,
            };
            faults.push(part.diagnostic(
                &codes::config::BAD_VALUE,
                format!("part `{}` {why}", part.value),
            ));
        }
    }
}

/// Whether `image` can be the name or the ID of one image, and no option or pattern.
pub(super) fn names_an_image(image: &str) -> bool {
    image.starts_with(|c: char| c.is_ascii_alphanumeric())
        && image
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-/:@".contains(c))
}

fn database_error(file: &ProjectFile, def: &TargetDef, name: &str) -> Option<&'static str> {
    let Some(db) = file.database.get(name).map(|db| &db.value) else {
        return Some("names no `[database.<name>]` of the project");
    };
    if def.runner != Runner::Pytest {
        return None;
    }
    db.worker_error(&def.worker_urls_env.as_ref()?.value)
}

/// Whether these words start fastgate's own database session: the program `fastgate`, by its
/// name or a path, right before `wrap-db` or `db session`. The body of a shell's `-c` is read word
/// by word, because the shell splits it; any other argument is one word, so a suite's filter or a
/// literal argument that holds the same words starts nothing.
fn opens_session(words: &[String]) -> bool {
    let direct: Vec<&str> = words.iter().map(String::as_str).collect();
    starts_session(&direct)
        || shell_body(words).is_some_and(|body| {
            let words: Vec<&str> = body.split_whitespace().collect();
            starts_session(&words)
        })
}

/// The program `fastgate` right before `wrap-db` or `db session` in `words`.
fn starts_session(words: &[&str]) -> bool {
    let program = |word: &str| {
        let word = word.trim_matches(|c| c == '\'' || c == '"');
        std::path::Path::new(word).file_name() == Some("fastgate".as_ref())
    };
    words.windows(2).any(|w| program(w[0]) && w[1] == "wrap-db")
        || words
            .windows(3)
            .any(|w| program(w[0]) && w[1] == "db" && w[2] == "session")
}

/// The line a POSIX shell runs: the word after `-c` when the program is one.
fn shell_body(words: &[String]) -> Option<&str> {
    let (program, rest) = words.split_first()?;
    let name = std::path::Path::new(program).file_name()?.to_str()?;
    if !matches!(name, "sh" | "bash" | "dash" | "zsh" | "ksh") {
        return None;
    }
    let at = rest.iter().position(|word| word == "-c")?;
    rest.get(at + 1).map(String::as_str)
}

/// Every `database` names a table of the project, and nothing else in its target opens a session or
/// hands out copies, because a case would then have two databases.
pub(super) fn check_databases(file: &ProjectFile, faults: &mut Vec<Diagnostic>) {
    let targets = file.target.values().map(|target| &target.value);
    let served =
        |def: &&TargetDef| matches!(def.runner, Runner::Rust | Runner::Pytest | Runner::Command);
    for def in targets.filter(served) {
        let Some(name) = &def.database else {
            continue;
        };
        let opens = |words: &Sourced<Vec<String>>| opens_session(&words.value);
        let why = if let Some(reason) = database_error(file, def, &name.value) {
            reason
        } else if def.case_wrap.is_some() {
            "already gives each case its copy; remove `case-wrap`"
        } else if def.wrap.as_ref().is_some_and(opens) {
            "already opens the target's session; remove it from `wrap`"
        } else if def.command.as_ref().is_some_and(opens)
            || def
                .per_file
                .as_ref()
                .is_some_and(|each| opens(&each.value.command))
        {
            "already opens the target's session; remove it from `command`"
        } else if def.doc.as_ref().is_some_and(|doc| doc.value) {
            "serves native test cases, and `doc` runs none"
        } else {
            continue;
        };
        let why = format!("`database = \"{}\"` {why}", name.value);
        faults.push(name.diagnostic(&codes::config::BAD_VALUE, why));
    }
}

fn resolved<T>(
    key: &Sourced<String>,
    result: Result<T, String>,
    faults: &mut Vec<Diagnostic>,
) -> Option<T> {
    result
        .inspect_err(|why| faults.push(key.diagnostic(&codes::config::BAD_VALUE, why.clone())))
        .ok()
}

fn step_paths(
    paths: &Paths<'_>,
    values: &[Sourced<String>],
    what: &str,
    faults: &mut Vec<Diagnostic>,
) -> Vec<StepPath> {
    let patterns: Vec<_> = values
        .iter()
        .filter_map(|value| {
            Some(StepPath {
                glob: resolved(value, paths.glob(&value.value), faults)?,
                declared: resolved(value, paths.written(value), faults)?,
                spelling: value.value.clone(),
                source: location(value, faults),
            })
        })
        .collect();
    let relative: Vec<_> = patterns
        .iter()
        .map(|pattern| Pattern {
            glob: pattern.glob.trim_start_matches('/').to_owned(),
            source: pattern.source.clone(),
        })
        .collect();
    PatternSet::new(&relative, what, faults);
    patterns
}

fn strings(list: &[Sourced<String>]) -> Vec<String> {
    list.iter().map(|s| s.value.clone()).collect()
}

fn rust_kind(
    target: &Sourced<TargetDef>,
    different_cwd: bool,
    paths: &Paths<'_>,
    faults: &mut Vec<Diagnostic>,
) -> Option<RunKind> {
    let def = &target.value;
    let (manifest, manifest_declared, target_dir) =
        cargo_paths(target, different_cwd, paths, faults)?;
    let build = RustBuild {
        manifest,
        manifest_declared,
        packages: strings(&def.packages),
        features: strings(&def.features),
        target_dir,
        profile: def.profile.as_ref().map(|v| v.value.clone()),
        settings: BuildSettings::default(),
        targets: RustTargets {
            lib: def.lib.as_ref().is_some_and(|v| v.value),
            bins: def.bins.as_ref().is_some_and(|v| v.value),
            tests: def.tests.as_ref().is_some_and(|v| v.value),
            named: strings(&def.test),
        },
        group: None,
    };
    let case_prefixes = case_prefixes::read(def, &build.targets, faults);
    let names = names::read(def, &build.targets, faults);
    faults.extend(suite::libtest::check(&def.args));
    let doc_only = def.doc.as_ref().is_some_and(|doc| doc.value);
    if let Some(doc) = def
        .doc
        .as_ref()
        .filter(|doc| doc.value && !build.targets.is_default())
    {
        faults.push(doc.diagnostic(
            &codes::config::BAD_VALUE,
            "`doc` selects documentation tests alone; remove `lib`, `bins`, `tests` and `test`",
        ));
    }
    if let Some(value) = def.case_wrap.as_ref().filter(|_| doc_only) {
        faults.push(value.diagnostic(
            &codes::run::FOREIGN_KEY,
            "`case-wrap` requires built-in native Rust test cases",
        ));
    }
    Some(RunKind::Rust(RustTest {
        build,
        doc_only,
        case_wrap: wrap_of(def.case_wrap.as_ref(), faults),
        filter: def.filter.as_ref().map(|f| f.value.clone()),
        case_prefixes,
        names,
        flags: strings(&def.args),
        run_ignored: def.run_ignored.unwrap_or_default(),
        parallel: side_by_side(def),
        data_readers: def
            .data_readers
            .as_ref()
            .map(|entries| DataReaders::new(entries, &target.key, faults)),
    }))
}

fn cargo_paths(
    target: &Sourced<TargetDef>,
    different_cwd: bool,
    paths: &Paths<'_>,
    faults: &mut Vec<Diagnostic>,
) -> Option<(String, PathBuf, Option<String>)> {
    let def = &target.value;
    let default = Sourced {
        value: "Cargo.toml".into(),
        key: format!("{}.manifest", target.key),
        source: target.source.clone(),
    };
    let key = def.manifest.as_ref().unwrap_or(&default);
    let manifest = resolved(key, paths.runner_path(key, different_cwd), faults)?;
    let manifest_declared = resolved(key, paths.written(key), faults)?;
    let target_dir = def
        .target_dir
        .as_ref()
        .and_then(|key| resolved(key, paths.runner_path(key, different_cwd), faults));
    Some((manifest, manifest_declared, target_dir))
}

/// Whether a target's tests may run side by side: they may, unless its own `parallel` says no.
pub(super) fn side_by_side(def: &TargetDef) -> bool {
    def.parallel.as_ref().is_none_or(|parallel| parallel.value)
}

/// A `timeout` key's value, or the default; a value that does not parse is a fault.
pub(super) fn timeout_of(key: Option<&Sourced<String>>, faults: &mut Vec<Diagnostic>) -> Duration {
    key.and_then(|key| duration_of(key, faults))
        .unwrap_or(DEFAULT_TIMEOUT)
}

fn duration_of(key: &Sourced<String>, faults: &mut Vec<Diagnostic>) -> Option<Duration> {
    fastgate_base::duration::parse(&key.value)
        .inspect_err(|_| faults.extend(duration::fault(&key.value, &key.source, &key.key)))
        .ok()
}

/// The case budget: the target's own, else `defaults.budget` for a fast-tier target whose runner
/// reports cases. A heavy target that reports cases must set its own, because the fast budget
/// would fail it and no other number is written down.
fn budget_of(
    target: &Sourced<TargetDef>,
    heavy: bool,
    per_case: bool,
    fast_budget: Duration,
    faults: &mut Vec<Diagnostic>,
) -> Option<Duration> {
    if let Some(budget) = &target.value.budget {
        return duration_of(budget, faults);
    }
    if !per_case {
        return None;
    }
    if heavy {
        faults.push(target.child_diagnostic(
            "budget",
            &codes::run::HEAVY_WITHOUT_BUDGET,
            "a heavy-tier target needs its own `budget`",
        ));
        return None;
    }
    Some(fast_budget)
}

/// The order a tool's unread keys are reported in. A test runner's go in the order of the list.
const TOOL_KEYS: &str = "command per-file junit manifest packages trimpath features filter \
    case-prefixes run-ignored data-readers target-dir wrap case-wrap resources database worker-urls-env env container-images budget needs parts parallel lib bins tests test doc \
    profile split isolate runtime test-files bunfig source preset configure share-compiles mode";

/// An error for each key set on a target whose runner does not read it.
pub(super) fn foreign_keys(target: &Sourced<TargetDef>, faults: &mut Vec<Diagnostic>) {
    let def = &target.value;
    let runner = def.runner;
    let (command, rust) = (runner == Runner::Command, runner == Runner::Rust);
    let (go, parts) = (runner == Runner::Go, runner == Runner::Parts);
    let tool = runner.tool().is_some();
    let clippy = runner == Runner::Clippy;
    let tests = command || rust || go;
    // Each key, whether the target sets it, and whether its runner reads it. A tool reads no `cwd`,
    // and is not refused one. What a suite's tool reads stands beside that tool.
    let keys = [
        ("command", def.command.is_some(), command),
        ("junit", def.junit.is_some(), command),
        ("manifest", def.manifest.is_some(), rust),
        ("packages", !def.packages.is_empty(), rust || go),
        ("features", !def.features.is_empty(), rust),
        ("filter", def.filter.is_some(), rust),
        ("case-prefixes", def.case_prefixes.is_some(), rust),
        ("run-ignored", def.run_ignored.is_some(), rust),
        ("data-readers", def.data_readers.is_some(), rust),
        ("target-dir", def.target_dir.is_some(), rust),
        ("wrap", def.wrap.is_some(), tests),
        ("cwd", def.cwd.is_some(), tests || tool),
        ("env", !def.env.is_empty(), tests),
        ("container-images", !def.container_images.is_empty(), tests),
        ("budget", def.budget.is_some(), tests),
        ("timeout", def.timeout.is_some(), tests || tool),
        ("parallel", def.parallel.is_some(), tests),
        ("needs", !def.needs.is_empty(), tests || parts),
        ("root", def.root.is_some(), tool),
        ("paths", !def.paths.is_empty(), tool),
        ("launcher", !def.launcher.is_empty(), tool),
        ("executable", def.executable.is_some(), tool),
        ("version", def.version.is_some(), tool),
        ("project-file", def.project_file.is_some(), tool),
        ("args", !def.args.is_empty(), tool || rust),
        ("settings-args", !def.settings_args.is_empty(), false),
        ("all-targets", def.all_targets.is_some(), clippy),
        ("no-deps", def.no_deps.is_some(), clippy),
        ("parts", def.parts.is_some(), parts),
        ("per-file", def.per_file.is_some(), command),
        ("trimpath", def.trimpath.is_some(), go),
        ("lib", def.lib.is_some(), rust),
        ("bins", def.bins.is_some(), rust),
        ("tests", def.tests.is_some(), rust),
        ("test", !def.test.is_empty(), rust),
        ("doc", def.doc.is_some(), rust),
        ("case-wrap", def.case_wrap.is_some(), rust),
        (
            "resources",
            def.resources.is_some(),
            runner.runs_tests() && def.rung == target::Rung::Test,
        ),
        ("database", def.database.is_some(), rust || command),
        ("worker-urls-env", def.worker_urls_env.is_some(), false),
        ("profile", def.profile.is_some(), rust),
        ("split", def.split.is_some(), false),
        ("isolate", def.isolate.is_some(), false),
        ("runtime", def.runtime.is_some(), false),
        ("bunfig", def.bunfig.is_some(), false),
        ("test-files", def.test_files.is_some(), false),
        ("source", def.source.is_some(), false),
        ("preset", def.preset.is_some(), false),
        ("configure", !def.configure.is_empty(), false),
        ("share-compiles", def.share_compiles.is_some(), false),
        ("mode", def.mode.is_some(), false),
    ];
    let unread = keys
        .iter()
        .filter(|(key, set, read)| *set && !read && !suite::reads(runner, key));
    let mut unread: Vec<&str> = unread.map(|(key, ..)| *key).collect();
    if tool {
        unread.sort_by_key(|key| TOOL_KEYS.split(' ').position(|k| k == *key));
    }
    let fix = if tool {
        ""
    } else {
        "; remove it or change the runner"
    };
    for key in unread {
        let why = format!(
            "`{key}` is not read by `runner = \"{}\"`{fix}",
            runner.name()
        );
        faults.push(target.child_diagnostic(key, &codes::run::FOREIGN_KEY, why));
    }
}
