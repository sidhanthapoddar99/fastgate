//! What each target runs and each step does: the runner's own keys, the guard prefix, the
//! variables, the budget of one case and the steps it needs. A key that belongs to another runner
//! is an error, because a key that is read by nothing is a setting that silently does nothing.

use super::duration;
mod go;
mod per_file;
use super::paths::Paths;
use super::resolve::location;
use super::values::command_fault;
use crate::de::Sourced;
use crate::keys::project::RustRunner;
use crate::keys::target::{self, Runner, StepDef, TargetDef};
use fastgate_diag::{Diagnostic, codes};
use fastgate_select::Pattern;
use fastgate_select::matcher::PatternSet;
pub use per_file::PerFile;
use std::collections::{BTreeMap, BTreeSet};
use std::num::{NonZeroU32, NonZeroU64};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

/// What one target runs, and how.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    pub kind: RunKind,
    pub prepare_output: Option<PrepareOutput>,
    pub reader_build_cache: Vec<PathBuf>,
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
}

/// The directory a parts target stages and the bound used before a peak is measured.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrepareOutput {
    pub root: PathBuf,
    pub bytes: NonZeroU64,
    pub producer_private: Vec<PathBuf>,
    pub producer_private_files: Vec<PathBuf>,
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
        threads: Option<NonZeroU32>,
        presubmit: Option<CommandPresubmit>,
    },
    /// A command target with one case for each matching tracked file.
    PerFile(PerFile),
    /// `cargo nextest` over one Cargo manifest.
    Nextest(Nextest),
    /// `cargo test` over one Cargo manifest.
    CargoTest(CargoTest),
    /// `go test` over one or more package patterns.
    Go(GoTest),
    /// An ordered selection of other targets, prepared and run one at a time.
    Parts(Vec<String>),
}

/// A command's invocation-specific case policy, supplied by the presubmit selector.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum CommandPresubmit {
    Full,
    Smoke(Vec<String>),
}

impl RunKind {
    /// A command's exact CPU request. Rust runners take a share up to their ceiling.
    pub fn command_width(&self) -> Option<u32> {
        match self {
            Self::Command { threads, .. } | Self::PerFile(PerFile { threads, .. }) => {
                threads.map(NonZeroU32::get)
            }
            _ => None,
        }
    }
}

/// Cargo inputs shared by nextest, libtest and rustdoc.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RustBuild {
    pub manifest: String,
    pub manifest_declared: PathBuf,
    pub packages: Vec<String>,
    pub features: Vec<String>,
    pub target_dir: Option<String>,
    pub profile: Option<String>,
    pub targets: RustTargets,
}

/// An empty set takes Cargo's default selection, which includes documentation tests.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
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

/// A nextest target's settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Nextest {
    pub embedded: bool,
    pub build: RustBuild,
    pub filter: Option<String>,
    /// This invocation's presubmit selection, supplied by the coordinator.
    pub presubmit: Option<RustPresubmit>,
    pub run_ignored: target::RunIgnored,
    pub threads: Option<NonZeroU32>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RustPresubmit {
    pub project_root: PathBuf,
    pub changed: Vec<PathBuf>,
    pub mode: target::PresubmitMode,
    pub smoke: Vec<String>,
    #[serde(default)]
    pub heavy_binaries: Vec<String>,
    pub selected: bool,
}

/// A plain Cargo test target's settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CargoTest {
    pub build: RustBuild,
    pub run_ignored: target::RunIgnored,
    pub threads: Option<NonZeroU32>,
    pub scope: CargoTestScope,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CargoTestScope {
    /// Cargo's default selection or the configured native target selectors.
    Default,
    Doc,
}

/// A Go target's settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoTest {
    pub packages: Vec<String>,
    pub trimpath: Option<bool>,
    pub threads: Option<NonZeroU32>,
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
    pub(crate) spelling: String,
    pub source: fastgate_diag::Location,
}

/// The run of one target. `fast_budget` is `defaults.budget`, which a fast-tier target takes when
/// it sets no budget of its own.
pub(super) fn run_of(
    target: &Sourced<TargetDef>,
    rust_runner: RustRunner,
    heavy: bool,
    fast_budget: Duration,
    paths: &Paths<'_>,
    faults: &mut Vec<Diagnostic>,
) -> Option<Run> {
    let def = &target.value;
    let before = faults.len();
    foreign_keys(target, faults);
    let cwd = def
        .cwd
        .as_ref()
        .and_then(|path| resolved(path, paths.literal(path), faults));
    let kind = match def.runner {
        Runner::Command => command_kind(target, faults),
        Runner::Rust => rust_kind(target, rust_runner, cwd.is_some(), paths, faults),
        Runner::Go => Some(go::kind(target, faults)),
        Runner::Parts => parts_kind(target, faults),
        _ => unreachable!("tool runners resolve as checks"),
    };
    let per_case = !matches!(
        &kind,
        Some(RunKind::Command { junit: false, .. } | RunKind::Parts(_))
    );
    let budget = budget_of(target, heavy, per_case, fast_budget, faults);
    let wrap = wrap_of(def.wrap.as_ref(), faults);
    let run = Run {
        kind: kind?,
        prepare_output: prepare_output_of(target, faults),
        reader_build_cache: reader_caches(target, faults),
        cwd,
        wrap,
        env: values(&def.env),
        budget,
        needs: def.needs.iter().map(|n| n.value.clone()).collect(),
        timeout: timeout_of(def.timeout.as_ref(), faults),
    };
    (faults.len() == before).then_some(run)
}

fn prepare_output_of(
    target: &Sourced<TargetDef>,
    faults: &mut Vec<Diagnostic>,
) -> Option<PrepareOutput> {
    let config = target.value.prepare_output.as_ref()?;
    Some(PrepareOutput {
        root: relative_write_path(
            &config.value.root,
            "the prepare-output root must be a relative directory below FASTGATE_RUN_DIR",
            faults,
        )?,
        bytes: config.value.bytes.value,
        producer_private: declared_write_paths(&config.value.producer_private, faults),
        producer_private_files: declared_write_paths(&config.value.producer_private_files, faults),
    })
}

fn reader_caches(target: &Sourced<TargetDef>, faults: &mut Vec<Diagnostic>) -> Vec<PathBuf> {
    let cache = &target.value.reader_build_cache;
    if !matches!(
        target.value.runner,
        Runner::Command | Runner::Rust | Runner::Go
    ) && let Some(first) = cache.first()
    {
        faults.push(first.diagnostic(
            &codes::config::BAD_VALUE,
            "reader-build-cache belongs to a leaf runner",
        ));
    }
    declared_write_paths(cache, faults)
}

fn declared_write_paths(paths: &[Sourced<String>], faults: &mut Vec<Diagnostic>) -> Vec<PathBuf> {
    paths
        .iter()
        .filter_map(|raw| {
            relative_write_path(
                raw,
                "a writable path must be relative to the project",
                faults,
            )
        })
        .collect()
}

fn relative_write_path(
    raw: &Sourced<String>,
    why: &str,
    faults: &mut Vec<Diagnostic>,
) -> Option<PathBuf> {
    let path = Path::new(&raw.value);
    if raw.value.is_empty()
        || !path.components().all(|part| {
            matches!(
                part,
                Component::Normal(name) if name != ".git" && name != ".cswap"
                    && name != ".env" && !name.as_encoded_bytes().starts_with(b".env.")
            )
        })
    {
        faults.push(raw.diagnostic(&codes::config::BAD_VALUE, why));
        return None;
    }
    Some(path.to_path_buf())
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
        env: values(&def.env),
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

fn values(env: &BTreeMap<String, Sourced<String>>) -> BTreeMap<String, String> {
    env.iter()
        .map(|(k, v)| (k.clone(), v.value.clone()))
        .collect()
}

fn wrap_of(wrap: Option<&Sourced<Vec<String>>>, faults: &mut Vec<Diagnostic>) -> Vec<String> {
    let Some(wrap) = wrap else {
        return Vec::new();
    };
    if wrap.value.is_empty() || wrap.value[0].is_empty() {
        faults.push(wrap.diagnostic(
            &codes::config::BAD_VALUE,
            "the prefix is empty; give the program and its arguments, or leave `wrap` out",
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
        let mut d = target.diagnostic(
            &codes::config::MISSING_KEY,
            "give `command` or `per-file` when `runner = \"command\"`",
        );
        if let Some(loc) = &mut d.location {
            loc.key = Some(format!("{}.command", target.key));
        }
        faults.push(d);
        return None;
    };
    if let Some(d) = command_fault(argv) {
        faults.push(d);
        return None;
    }
    Some(RunKind::Command {
        argv: argv.value.clone(),
        junit: def.junit.as_ref().is_some_and(|j| j.value),
        threads: def.threads.as_ref().map(|threads| threads.value),
        presubmit: None,
    })
}

fn parts_kind(target: &Sourced<TargetDef>, faults: &mut Vec<Diagnostic>) -> Option<RunKind> {
    let Some(parts) = &target.value.parts else {
        let mut d = target.diagnostic(
            &codes::config::MISSING_KEY,
            "`parts` is required for the parts runner",
        );
        if let Some(loc) = &mut d.location {
            loc.key = Some(format!("{}.parts", target.key));
        }
        faults.push(d);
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
    runner: RustRunner,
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
        targets: RustTargets {
            lib: def.lib.as_ref().is_some_and(|v| v.value),
            bins: def.bins.as_ref().is_some_and(|v| v.value),
            tests: def.tests.as_ref().is_some_and(|v| v.value),
            named: strings(&def.test),
        },
    };
    let scope = rust_scope(def, &build.targets, faults);
    let run_ignored = def.run_ignored.unwrap_or_default();
    let threads = def.threads.as_ref().map(|v| v.value);
    if let Some(filter) = &def.filter
        && (scope == CargoTestScope::Doc || runner == RustRunner::CargoTest)
    {
        faults.push(filter.diagnostic(&codes::run::FOREIGN_KEY,
            "`filter` is a nextest filterset for native tests; remove it or use `defaults.rust-runner = \"nextest\"` with a native selection"));
    }
    Some(match (runner, scope) {
        (RustRunner::Nextest | RustRunner::FastGate, CargoTestScope::Default) => {
            RunKind::Nextest(Nextest {
                embedded: runner == RustRunner::FastGate,
                build,
                filter: def.filter.as_ref().map(|f| f.value.clone()),
                presubmit: None,
                run_ignored,
                threads,
            })
        }
        _ => RunKind::CargoTest(CargoTest {
            build,
            run_ignored,
            threads,
            scope,
        }),
    })
}

fn rust_scope(
    def: &TargetDef,
    targets: &RustTargets,
    faults: &mut Vec<Diagnostic>,
) -> CargoTestScope {
    let Some(doc) = def.doc.as_ref().filter(|doc| doc.value) else {
        return CargoTestScope::Default;
    };
    if !targets.is_default() {
        faults.push(doc.diagnostic(
            &codes::config::BAD_VALUE,
            "`doc` selects documentation tests alone; remove `lib`, `bins`, `tests` and `test`",
        ));
    }
    CargoTestScope::Doc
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

/// The case budget: the target's own, else `defaults.budget` for a fast-tier target whose runner
/// reports cases. A heavy target that reports cases must set its own, because the fast budget
/// would fail it and no other number is written down.
/// A `timeout` key's value, or the default; a value that does not parse is a fault.
pub(super) fn timeout_of(key: Option<&Sourced<String>>, faults: &mut Vec<Diagnostic>) -> Duration {
    let Some(t) = key else {
        return DEFAULT_TIMEOUT;
    };
    duration::parse(&t.value).unwrap_or_else(|_| {
        faults.extend(duration::fault(&t.value, &t.source, &t.key));
        DEFAULT_TIMEOUT
    })
}

fn budget_of(
    target: &Sourced<TargetDef>,
    heavy: bool,
    per_case: bool,
    fast_budget: Duration,
    faults: &mut Vec<Diagnostic>,
) -> Option<Duration> {
    if let Some(b) = &target.value.budget {
        return match duration::parse(&b.value) {
            Ok(d) => Some(d),
            Err(_) => {
                faults.extend(duration::fault(&b.value, &b.source, &b.key));
                None
            }
        };
    }
    if !per_case {
        return None;
    }
    if heavy {
        let mut d = target.diagnostic(
            &codes::run::HEAVY_WITHOUT_BUDGET,
            "a heavy-tier target needs its own `budget`",
        );
        if let Some(loc) = &mut d.location {
            loc.key = Some(format!("{}.budget", target.key));
        }
        faults.push(d);
        return None;
    }
    Some(fast_budget)
}

pub(super) fn check_presubmit(
    target: &Sourced<TargetDef>,
    runner: RustRunner,
    faults: &mut Vec<Diagnostic>,
) {
    let def = &target.value;
    let Some(presubmit) = &def.presubmit else {
        return;
    };
    if def.rung != target::Rung::Test || def.selection == target::Selection::OptIn {
        faults.push(presubmit.diagnostic(
            &codes::config::BAD_VALUE,
            "presubmit requires an automatic test target",
        ));
    }
    let spec = &presubmit.value;
    let problem = match def.runner {
        Runner::Rust
            if runner == RustRunner::FastGate && !def.doc.as_ref().is_some_and(|d| d.value) =>
        {
            (spec.mode.is_none() || spec.full_paths.is_some())
                .then_some("Rust presubmit requires `mode` and accepts `heavy-binaries`")
        }
        Runner::Command if def.command.is_some() && def.per_file.is_none() => {
            if let Some(paths) = &spec.full_paths {
                command_presubmit_paths(paths, faults);
            }
            (spec.full_paths.is_none() || spec.mode.is_some() || spec.heavy_binaries.is_some())
                .then_some("command presubmit requires `full-paths`")
        }
        _ => Some("presubmit requires the bundled Rust runner or a whole command"),
    };
    if let Some(problem) = problem {
        faults.push(presubmit.diagnostic(&codes::config::BAD_VALUE, problem));
    }
    let smoke = &presubmit.value.smoke;
    if smoke.value.is_empty()
        || !Path::new(&smoke.value)
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
    {
        faults.push(smoke.diagnostic(
            &codes::config::BAD_VALUE,
            "a smoke list must be a file path relative to the project root",
        ));
    }
}

/// Compile command presubmit paths with the same path rules as target selection.
pub fn command_presubmit_paths(
    paths: &[Sourced<String>],
    faults: &mut Vec<Diagnostic>,
) -> Option<fastgate_select::matcher::PatternSet> {
    let patterns = paths
        .iter()
        .map(|at| fastgate_select::Pattern {
            glob: at.value.clone(),
            source: super::resolve::location(at, faults),
        })
        .collect::<Vec<_>>();
    fastgate_select::matcher::PatternSet::new(&patterns, "presubmit full paths", faults)
}

/// An error for each key set on a target whose runner does not read it.
fn foreign_keys(target: &Sourced<TargetDef>, faults: &mut Vec<Diagnostic>) {
    let def = &target.value;
    let (runner, set): (&str, Vec<(&str, bool)>) = match def.runner {
        Runner::Command => (
            "command",
            vec![
                ("manifest", def.manifest.is_some()),
                ("packages", !def.packages.is_empty()),
                ("features", !def.features.is_empty()),
                ("filter", def.filter.is_some()),
                ("run-ignored", def.run_ignored.is_some()),
                ("target-dir", def.target_dir.is_some()),
            ],
        ),
        Runner::Rust => (
            "rust",
            vec![
                ("command", def.command.is_some()),
                ("junit", def.junit.is_some()),
            ],
        ),
        Runner::Go => (
            "go",
            vec![
                ("command", def.command.is_some()),
                ("junit", def.junit.is_some()),
                ("manifest", def.manifest.is_some()),
                ("features", !def.features.is_empty()),
                ("filter", def.filter.is_some()),
                ("run-ignored", def.run_ignored.is_some()),
                ("target-dir", def.target_dir.is_some()),
            ],
        ),
        Runner::Parts => (
            "parts",
            vec![
                ("command", def.command.is_some()),
                ("junit", def.junit.is_some()),
                ("manifest", def.manifest.is_some()),
                ("packages", !def.packages.is_empty()),
                ("features", !def.features.is_empty()),
                ("filter", def.filter.is_some()),
                ("run-ignored", def.run_ignored.is_some()),
                ("target-dir", def.target_dir.is_some()),
                ("wrap", def.wrap.is_some()),
                ("cwd", def.cwd.is_some()),
                ("env", !def.env.is_empty()),
                ("budget", def.budget.is_some()),
                ("timeout", def.timeout.is_some()),
                ("threads", def.threads.is_some()),
            ],
        ),
        _ => unreachable!("tool runners resolve as checks"),
    };
    let rust_only = [
        ("lib", def.lib.is_some()),
        ("bins", def.bins.is_some()),
        ("tests", def.tests.is_some()),
        ("test", !def.test.is_empty()),
        ("doc", def.doc.is_some()),
        ("profile", def.profile.is_some()),
    ];
    let foreign = set
        .into_iter()
        .chain(super::checks::keys(def))
        .chain([("parts", def.runner != Runner::Parts && def.parts.is_some())])
        .chain([(
            "per-file",
            def.runner != Runner::Command && def.per_file.is_some(),
        )])
        .chain([(
            "trimpath",
            def.runner != Runner::Go && def.trimpath.is_some(),
        )])
        .chain(rust_only.into_iter().filter(|_| def.runner != Runner::Rust));
    for (key, _) in foreign.filter(|(_, is_set)| *is_set) {
        let mut d = target.diagnostic(
            &codes::run::FOREIGN_KEY,
            format!(
                "`{key}` is not read by `runner = \"{runner}\"`; remove it or change the runner"
            ),
        );
        if let Some(loc) = &mut d.location {
            loc.key = Some(format!("{}.{key}", target.key));
        }
        faults.push(d);
    }
}
