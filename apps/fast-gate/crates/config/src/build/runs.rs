//! What each target runs and each step does: the runner's own keys, the guard prefix, the
//! variables, the budget of one case and the steps it needs. A key that belongs to another runner
//! is an error, because a key that is read by nothing is a setting that silently does nothing.

use super::duration;
use super::paths::Paths;
use super::resolve::location;
use super::values::command_fault;
use crate::de::Sourced;
use crate::keys::target::{self, Runner, StepDef, TargetDef};
use fast_gate_diag::{Diagnostic, codes};
use fast_gate_select::Pattern;
use fast_gate_select::matcher::PatternSet;
use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::time::Duration;

/// What one target runs, and how.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    pub kind: RunKind,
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

/// The time limit of a process when its target or step sets none.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60 * 60);

/// The runner and its own settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunKind {
    /// A program and its arguments, run from the project root, and whether it writes a JUnit
    /// report to the path fast-gate gives it.
    Command { argv: Vec<String>, junit: bool },
    /// `cargo nextest` over one Cargo manifest.
    Nextest(Nextest),
    /// `cargo test` over one Cargo manifest.
    CargoTest(CargoTest),
    /// An ordered selection of other targets, prepared and run one at a time.
    Parts(Vec<String>),
}

/// A nextest target's settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Nextest {
    /// The `Cargo.toml` to test, relative to the project root.
    pub manifest: String,
    pub manifest_declared: PathBuf,
    pub packages: Vec<String>,
    pub features: Vec<String>,
    /// A nextest filterset.
    pub filter: Option<String>,
    pub run_ignored: target::RunIgnored,
    /// Cargo's build folder, relative to the project root.
    pub target_dir: Option<String>,
}

/// A plain Cargo test target's settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CargoTest {
    pub manifest: String,
    pub manifest_declared: PathBuf,
    pub packages: Vec<String>,
    pub features: Vec<String>,
    pub run_ignored: target::RunIgnored,
    pub target_dir: Option<String>,
    pub profile: Option<String>,
    pub threads: Option<NonZeroU32>,
    pub selection: CargoTestSelection,
}

/// Cargo admits documentation tests alone or binary targets in any combination.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CargoTestSelection {
    Doc,
    Binaries {
        lib: bool,
        bins: bool,
        tests: bool,
        named: Vec<String>,
    },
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
    pub source: fast_gate_diag::Location,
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
    let cwd = def
        .cwd
        .as_ref()
        .and_then(|path| resolved(path, paths.literal(path), faults));
    let kind = match def.runner {
        Runner::Command => command_kind(target, faults),
        Runner::Nextest => nextest_kind(target, cwd.is_some(), paths, faults),
        Runner::CargoTest => cargo_test_kind(target, cwd.is_some(), paths, faults),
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
        cwd,
        wrap,
        env: values(&def.env),
        budget,
        needs: def.needs.iter().map(|n| n.value.clone()).collect(),
        timeout: timeout_of(def.timeout.as_ref(), faults),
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
    let Some(argv) = &def.command else {
        let mut d = target.diagnostic(
            &codes::config::MISSING_KEY,
            "`command` is required when `runner = \"command\"`",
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

fn nextest_kind(
    target: &Sourced<TargetDef>,
    different_cwd: bool,
    paths: &Paths<'_>,
    faults: &mut Vec<Diagnostic>,
) -> Option<RunKind> {
    let def = &target.value;
    let (manifest, manifest_declared, target_dir) =
        cargo_paths(target, different_cwd, paths, faults)?;
    Some(RunKind::Nextest(Nextest {
        manifest,
        manifest_declared,
        packages: strings(&def.packages),
        features: strings(&def.features),
        filter: def.filter.as_ref().map(|f| f.value.clone()),
        run_ignored: def.run_ignored.unwrap_or_default(),
        target_dir,
    }))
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

fn cargo_test_kind(
    target: &Sourced<TargetDef>,
    different_cwd: bool,
    paths: &Paths<'_>,
    faults: &mut Vec<Diagnostic>,
) -> Option<RunKind> {
    let def = &target.value;
    let (manifest, manifest_declared, target_dir) =
        cargo_paths(target, different_cwd, paths, faults)?;
    let lib = def.lib.as_ref().is_some_and(|v| v.value);
    let bins = def.bins.as_ref().is_some_and(|v| v.value);
    let tests = def.tests.as_ref().is_some_and(|v| v.value);
    let selection = if let Some(doc) = def.doc.as_ref().filter(|doc| doc.value) {
        if lib || bins || tests || !def.test.is_empty() {
            faults.push(doc.diagnostic(
                &codes::config::BAD_VALUE,
                "`doc` selects documentation tests alone; remove `lib`, `bins`, `tests` and `test`",
            ));
        }
        CargoTestSelection::Doc
    } else {
        CargoTestSelection::Binaries {
            lib,
            bins,
            tests,
            named: strings(&def.test),
        }
    };
    Some(RunKind::CargoTest(CargoTest {
        manifest,
        manifest_declared,
        packages: strings(&def.packages),
        features: strings(&def.features),
        run_ignored: def.run_ignored.unwrap_or_default(),
        target_dir,
        profile: def.profile.as_ref().map(|v| v.value.clone()),
        threads: def.threads.as_ref().map(|v| v.value),
        selection,
    }))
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
        Runner::Nextest => (
            "nextest",
            vec![
                ("command", def.command.is_some()),
                ("junit", def.junit.is_some()),
            ],
        ),
        Runner::CargoTest => (
            "cargo-test",
            vec![
                ("command", def.command.is_some()),
                ("junit", def.junit.is_some()),
                ("filter", def.filter.is_some()),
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
            ],
        ),
        _ => unreachable!("tool runners resolve as checks"),
    };
    let plain_cargo = [
        ("lib", def.lib.is_some()),
        ("bins", def.bins.is_some()),
        ("tests", def.tests.is_some()),
        ("test", !def.test.is_empty()),
        ("doc", def.doc.is_some()),
        ("profile", def.profile.is_some()),
        ("threads", def.threads.is_some()),
    ];
    let foreign = set
        .into_iter()
        .chain(super::checks::keys(def))
        .chain([("parts", def.runner != Runner::Parts && def.parts.is_some())])
        .chain(
            plain_cargo
                .into_iter()
                .filter(|_| def.runner != Runner::CargoTest),
        );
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
