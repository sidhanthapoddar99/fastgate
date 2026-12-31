//! Select native units and keep the exact Git scope the queue worker must verify.

use super::{Kind, coverage, no_tool::NoTool};
use crate::frame::spec::{self, Failure};
use crate::selection::older::Older;
use crate::selection::unseen::{Seen, Sight};
use fastgate_diag::{Diagnostic, codes::lint as code};
use fastgate_lint::{Job, Scope};
use fastgate_workspace::boundary::Tracking;
use fastgate_workspace::check::{Discovery, Tool};
use fastgate_workspace::config::keys::target::CacheInputs;
use fastgate_workspace::config::{Loaded, is_config_file};
use fastgate_workspace::git::{Changed, Hidden, Inventory, Repo};
use fastgate_workspace::select::{Changes, SelectionKind, UnverifiedInput};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

mod inventory;
mod lone;
mod same;
mod selection;
pub(in crate::commands) use lone::pick;
use selection::{Selected, selected};

#[cfg(test)]
#[path = "pick_tests.rs"]
mod tests;

/// Each native unit whose own config files a change reached, with those files.
pub(in crate::commands) type ChangedConfigs = BTreeMap<String, BTreeSet<String>>;

#[derive(PartialEq, Eq, Serialize)]
pub(in crate::commands) struct Pick {
    pub kind: Kind,
    pub base: String,
    pub paths: BTreeSet<String>,
    pub files: Vec<String>,
    pub tracked: Vec<String>,
    pub configuration: BTreeSet<String>,
    outside: Vec<String>,
    pub(super) units: Vec<UnitPick>,
    /// The command units the changes selected on this rung. The gate runs them through the test
    /// runner; a lone `fastgate lint` or `typecheck` cannot.
    pub(in crate::commands) commands: Vec<String>,
    /// Each native unit, of any rung, whose own config files the changes reached, with those
    /// files. A unit that follows one runs on its own rung, so the gate's command units take it.
    #[serde(skip)]
    pub(in crate::commands) changed_configs: ChangedConfigs,
    pub(super) gate_sources: Vec<String>,
    /// What the change set warns of, such as an index flag that can hide an edit from it.
    pub(super) warnings: Vec<Diagnostic>,
    /// Each TypeScript type-check unit's checker, as `selection::checkers` chose it.
    pub(crate) checkers: std::collections::BTreeMap<String, String>,
    /// Whether one command asked for this check alone. A gate says some things once for all of its.
    #[serde(skip)]
    pub(super) lone: bool,
    /// Whether the pick runs every unit, as `fastgate gate --all` does, rather than what a change
    /// reaches.
    whole: bool,
}

#[derive(PartialEq, Eq, Serialize)]
pub(super) struct UnitPick {
    pub name: String,
    scope: UnitScope,
    /// Since when the unit has not been green here, when no change leads to it.
    older: Option<i64>,
}

#[derive(PartialEq, Eq, Serialize)]
enum UnitScope {
    Full,
    Changed,
    /// The changed files, and those that the unit was not green over here.
    With(BTreeSet<String>),
}

impl UnitPick {
    fn new(name: String, full: bool) -> Self {
        let scope = if full {
            UnitScope::Full
        } else {
            UnitScope::Changed
        };
        let older = None;
        Self { name, scope, older }
    }
}

/// The gate's pick of one rung, which may borrow: a rung with no unit of its own, whose coverage
/// a unit on another rung of the gate lends, is picked with no unit.
pub(in crate::commands) fn gate_pick(
    kind: Kind,
    place: (&Loaded, &Repo, Sight<'_>),
    changed: &Changed,
    inventory: &Inventory,
) -> Result<Pick, Failure> {
    let ([pick], _) = picks([kind], place, changed, inventory, None, true)?;
    Ok(pick)
}

/// Form the native rungs from the gate's one Git inventory.
pub(in crate::commands) fn pair(
    place: (&Loaded, &Repo, Sight<'_>),
    changed: &Changed,
    inventory: &Inventory,
) -> Result<[Pick; 2], Failure> {
    let kinds = [Kind::Lint, Kind::Typecheck];
    Ok(picks(kinds, place, changed, inventory, None, true)?.0)
}

/// Each native unit, of any rung, whose own config files `changed` reached, with those files: what
/// [`Pick::changed_configs`] holds, for a selection that makes no pick.
pub(in crate::commands) fn changed_configs_of(
    loaded: &Loaded,
    repo: &Repo,
    changed: &Changed,
    inventory: &Inventory,
) -> Result<ChangedConfigs, Failure> {
    if changed.paths.is_empty() && changed.outside.is_empty() {
        return Ok(BTreeMap::new());
    }
    let files = inventory.present(repo)?;
    let [inputs] = changed_configs([Kind::Lint], loaded, repo, changed, &files, None)?;
    Ok(inputs.changed)
}

fn picks<const N: usize>(
    kinds: [Kind; N],
    (loaded, repo, sight): (&Loaded, &Repo, Sight<'_>),
    changed: &Changed,
    inventory: &Inventory,
    target: Option<&str>,
    borrow: bool,
) -> Result<([Pick; N], Option<Seen>), Failure> {
    let has_paths = !changed.paths.is_empty() || !changed.outside.is_empty();
    let mut files = if has_paths {
        inventory.present(repo)?
    } else {
        Vec::new()
    };
    let configs = changed_configs(kinds, loaded, repo, changed, &files, target)?;
    let changes = Changes {
        paths: changed.paths.clone(),
        outside: changed.outside.clone(),
        untracked: changed.untracked.clone(),
        content_only: changed.content_only.clone(),
    };
    let candidates = crate::selection::unseen::Candidates::new(repo, &changed.links);
    let unverified = crate::selection::inputs::unverified_with_tracked(
        loaded,
        Some(&inventory.tracked),
        &changes,
        &candidates,
    );
    let look = || crate::selection::unseen::unseen(loaded, &candidates, &changes, sight);
    let seen = target.is_none().then(look);
    let none = Seen::default();
    let found = seen.as_ref().unwrap_or(&none);
    let unlisted = selection::Unlisted {
        unverified: &unverified.all,
        unseen: &found.reasons(),
        settled: &found.settled,
    };
    let mut widen = None;
    let unsure = changed.unsure();
    let picked = kinds
        .into_iter()
        .zip(configs)
        .map(|(kind, configs)| {
            let units = if borrow && !has_units(kind, loaded) && coverage::has_lender(kind, loaded)
            {
                Ok(Selected::default())
            } else if let Some(target) = target {
                named(
                    kind,
                    loaded,
                    target,
                    &changes,
                    unsure.is_some(),
                    &unverified.all,
                    &configs,
                )
            } else {
                selected(
                    kind,
                    loaded,
                    &changes,
                    repo,
                    unsure.as_ref(),
                    unlisted,
                    &configs,
                    &mut widen,
                )
            }?;
            Ok((kind, configs, units))
        })
        .collect::<Result<Vec<_>, Failure>>()?;
    if files.is_empty()
        && picked
            .iter()
            .flat_map(|(_, _, selected)| &selected.units)
            .any(|unit| !matches!(unit.scope, UnitScope::Changed))
    {
        files = inventory.present(repo)?;
    }
    let mut picked = picked.into_iter();
    let picks = std::array::from_fn(|_| {
        let (kind, configs, selected) = picked.next().expect("one pick per requested rung");
        let Selected { units, commands } = selected;
        let include_files = has_paths
            || units
                .iter()
                .any(|unit| !matches!(unit.scope, UnitScope::Changed));
        Pick {
            kind,
            base: changed.base.clone(),
            paths: changes.paths.iter().cloned().collect(),
            files: if include_files {
                files.clone()
            } else {
                Vec::new()
            },
            tracked: if units.is_empty() {
                Vec::new()
            } else {
                inventory.tracked.clone()
            },
            configuration: configs.watched,
            outside: changed.outside.clone(),
            units,
            commands,
            changed_configs: configs.changed,
            gate_sources: Vec::new(),
            warnings: changed.hidden.iter().map(Hidden::warning).collect(),
            checkers: Default::default(),
            lone: !borrow && target.is_none(),
            whole: false,
        }
        .project_inventory(loaded)
        .with_changed()
    });
    Ok((picks, seen))
}

/// Every automatic unit of the rung, each on its whole scope. [`require_automatic`] says first
/// whether there is one.
pub(in crate::commands) fn full(
    kind: Kind,
    loaded: &Loaded,
    files: &[String],
    tracked: &[String],
) -> Pick {
    let (native, commands): (Vec<&String>, Vec<&String>) = loaded
        .config
        .model
        .targets
        .iter()
        .filter(|(_, target)| {
            kind.rungs().contains(&target.rung)
                && target.selection != fastgate_workspace::select::SelectionKind::OptIn
        })
        .map(|(name, _)| name)
        .partition(|name| loaded.config.checks.contains_key(*name));
    Pick {
        kind,
        base: String::new(),
        paths: BTreeSet::new(),
        files: files.to_vec(),
        tracked: tracked.to_vec(),
        configuration: watched_configs(loaded),
        outside: Vec::new(),
        units: native
            .into_iter()
            .map(|name| UnitPick::new(name.clone(), true))
            .collect(),
        commands: commands.into_iter().cloned().collect(),
        changed_configs: BTreeMap::new(),
        gate_sources: Vec::new(),
        warnings: Vec::new(),
        checkers: Default::default(),
        lone: false,
        whole: true,
    }
    .project_inventory(loaded)
}

/// Refuses a config with no unit of `kind`, native or command, that a change or a full run can
/// select, and no unit on another rung of the gate that lends to it.
pub(in crate::commands) fn require_automatic(kind: Kind, loaded: &Loaded) -> Result<(), Failure> {
    let mut any = false;
    for (name, target) in &loaded.config.model.targets {
        if on_rung(kind, loaded, name) {
            any = true;
            if target.selection != fastgate_workspace::select::SelectionKind::OptIn {
                return Ok(());
            }
        }
    }
    if coverage::has_lender(kind, loaded) {
        return Ok(());
    }
    let why = if any {
        format!(
            "every {} check is opt-in, so none runs automatically",
            kind.label()
        )
    } else {
        format!(
            "the config has no {} check that runs automatically",
            kind.label()
        )
    };
    Err(failure(why))
}

/// The gate rung's answer when the config has no unit for it, or `None` when it has one, also one
/// that only runs by name, or when a unit on another rung lends it coverage. A rung that
/// `gate.without` names checked nothing on purpose, and one that no boundary has a check for tells
/// the code that no tool looked at. Any other rung that checked nothing could not run, because a
/// gate that passes with it would read as green for that code.
pub(in crate::commands) fn no_unit(kind: Kind, loaded: &Loaded) -> Option<spec::Outcome> {
    let mut targets = loaded.config.model.targets.values();
    if targets.any(|target| kind.rungs().contains(&target.rung)) {
        return None;
    }
    let outcome = spec::Outcome::new()
        .field("outcome", "no-work")
        .field("no_unit", true);
    let rung = kind.gate_rung();
    if loaded.config.gate_without.contains(&rung) {
        return Some(outcome.field("left_out", true));
    }
    if loaded.config.gate_empty.contains(&rung) {
        return Some(outcome);
    }
    if coverage::has_lender(kind, loaded) {
        return None;
    }
    let why = format!(
        "the config has no {} check, so nothing was checked; add one, or write `gate: {{ without: [{}] }}` in `.fastgate/fastgate.yaml` when the project has none on purpose",
        kind.label(),
        rung.name()
    );
    Some(outcome.diagnostic(Diagnostic::error(&code::NO_CHECK_CONFIG, why)))
}

impl Pick {
    pub(in crate::commands) fn require_gate_coverage(
        mut self,
        loaded: &Loaded,
    ) -> Result<Self, Failure> {
        self.gate_sources = super::coverage::required(self.kind, loaded, &self.paths, &self.files)?;
        Ok(self)
    }

    /// The changed code that no tool looks at, for a command that asked for this check alone.
    pub(super) fn no_tool(&self, loaded: &Loaded) -> NoTool {
        if !self.lone {
            return NoTool::default();
        }
        let files = self
            .paths
            .iter()
            .map(|path| (path.as_str(), Tracking::Untracked));
        NoTool::among(loaded, files).only(self.kind)
    }

    pub(in crate::commands) fn no_work(&self, loaded: &Loaded) -> bool {
        self.units.is_empty()
            || (self.jobs(loaded).iter())
                .all(|job| matches!(job.scope, Scope::Changed(paths) if paths.is_empty()))
    }

    /// The units that no change leads to.
    pub(in crate::commands) fn older(&self) -> Older {
        let older = self
            .units
            .iter()
            .filter_map(|unit| Some((unit.name.clone(), unit.older?)));
        older.collect()
    }

    /// Gives each unit that was not green over some files the changed ones beside them.
    fn with_changed(mut self) -> Self {
        for unit in &mut self.units {
            if let UnitScope::With(files) = &mut unit.scope {
                files.extend(self.paths.iter().cloned());
            }
        }
        self
    }

    /// Whether stored passes could answer every unit: each runs whole and may keep a pass.
    pub(in crate::commands) fn may_be_answered(&self, loaded: &Loaded) -> bool {
        let keeps = |job: &Job<'_>| {
            let unit = loaded.project.target.get(&job.unit.name);
            matches!(job.scope, Scope::Full)
                && fastgate_lint::tools::keeps_pass(job.unit.tool)
                && unit.is_none_or(|unit| unit.value.cache_inputs != CacheInputs::Never)
        };
        self.no_work(loaded) || self.jobs(loaded).iter().all(keeps)
    }

    /// Whether a whole run picked no unit of this rung, so only a pass another rung of the gate
    /// lent can speak for it.
    pub(super) fn borrows_whole(&self) -> bool {
        self.whole && self.units.is_empty() && self.commands.is_empty()
    }

    pub(super) fn short_capture_batch(&self, jobs: &[Job<'_>]) -> bool {
        let short = |job: &Job<'_>| !matches!(job.scope, Scope::Changed(paths) if paths.len() > 1);
        self.paths.len() == 1
            && self.outside.is_empty()
            && jobs.iter().all(short)
            && short_capture_jobs(jobs)
    }

    /// The names of the units this pick checks.
    pub(crate) fn names(&self) -> Vec<String> {
        self.units.iter().map(|unit| unit.name.clone()).collect()
    }

    pub(super) fn jobs<'a>(&'a self, loaded: &'a Loaded) -> Vec<Job<'a>> {
        self.units
            .iter()
            .map(|picked| {
                let check = &loaded.config.checks[&picked.name];
                Job {
                    unit: &check.unit,
                    limit: check.timeout,
                    scope: match &picked.scope {
                        UnitScope::Full => Scope::Full,
                        UnitScope::Changed => Scope::Changed(&self.paths),
                        UnitScope::With(files) => Scope::Changed(files),
                    },
                }
            })
            .collect()
    }

    pub(super) fn outside_paths(&self, repo: &Repo) -> impl Iterator<Item = String> {
        self.outside
            .iter()
            .map(move |name| repo.top.join(name).display().to_string())
    }

    /// A queue handoff checks its original plan. This value is never kept or used to reuse results.
    pub(super) fn binding(
        &self,
        loaded: &Loaded,
        baseline: &fastgate_lint::run::CommandBaseline,
        cached_loose: Option<&std::collections::HashSet<String>>,
        reference: &str,
    ) -> Result<String, Failure> {
        // A lister may discard an ignored candidate (keep its name, skip its stamp).
        // A project-file tool finds its own files, so loose ignored candidates count neither
        // with their stamp nor with their name in `baseline.units`.
        let lists = |name: &String| {
            matches!(
                loaded.config.checks[name].unit.tool.discovery(),
                Discovery::Lists(_)
            )
        };
        let project_file = |name: &String| {
            fastgate_lint::run::has_loose_candidates(loaded.config.checks[name].unit.tool)
        };
        let has_lists = baseline.units.keys().any(lists);
        let has_project_file = baseline.units.keys().any(project_file);
        let mut loose_names: std::collections::HashSet<&str> = std::collections::HashSet::new();
        if has_project_file {
            let mut loose = fastgate_lint::run::Loose::of(
                loaded,
                &self.files,
                &self.tracked,
                &self.configuration,
            );
            if let Some(cached) = cached_loose {
                loose = loose.with_cached(cached);
            }
            for (name, set) in &baseline.units {
                if !project_file(name) {
                    continue;
                }
                for path in set {
                    if !loose_names.contains(path.as_str())
                        && loose.is_loose(path, Some(baseline), None)
                    {
                        loose_names.insert(path.as_str());
                    }
                }
            }
        }
        let stamps = (has_lists || !loose_names.is_empty()).then(|| {
            baseline.identities.only(|p| {
                if loose_names.contains(p) {
                    return false;
                }
                if !has_lists {
                    return true;
                }
                let named = |v: &[String]| v.binary_search_by(|x| x.as_str().cmp(p)).is_ok();
                named(&self.files)
                    || named(&self.tracked)
                    || self.configuration.contains(p)
                    || loaded.compiled.readers(p).next().is_some()
                    || !baseline.units.values().any(|set| set.contains(p))
                    || baseline
                        .units
                        .iter()
                        .any(|(n, set)| set.contains(p) && !lists(n))
                    || baseline.configs.values().any(|set| set.contains(p))
            })
        });
        let units = (!loose_names.is_empty()).then(|| {
            baseline
                .units
                .iter()
                .map(|(name, set)| {
                    let kept = set
                        .iter()
                        .filter(|p| !loose_names.contains(p.as_str()))
                        .cloned()
                        .collect::<BTreeSet<_>>();
                    (name.clone(), kept)
                })
                .collect::<BTreeMap<_, _>>()
        });
        let content = serde_json::to_vec(&(
            &loaded.root,
            &loaded.project,
            loaded.project.fastignore.digest(),
            reference,
            self,
            stamps.as_ref().unwrap_or(&baseline.identities),
            units.as_ref().unwrap_or(&baseline.units),
            &baseline.configs,
        ))
        .map_err(|error| {
            failure(format!(
                "could not bind the {} selection: {error}",
                self.kind.name()
            ))
        })?;
        Ok(fastgate_base::hex::encode(Sha256::digest(content)))
    }
}

fn short_capture_jobs(jobs: &[Job<'_>]) -> bool {
    let [first, second] = jobs else {
        return jobs.len() == 1;
    };
    let changed = |job: &Job<'_>| matches!(job.scope, Scope::Changed(_));
    let rust_pair = |clippy: &Job<'_>, format: &Job<'_>| {
        clippy.unit.tool == Tool::Clippy && format.unit.tool == Tool::Rustfmt && changed(format)
    };
    // Clippy uses a full unit scope even when one file selected it. Both
    // checks run serially and retire their trees under the same lease.
    (changed(first) && changed(second)) || rust_pair(first, second) || rust_pair(second, first)
}

fn named(
    kind: Kind,
    loaded: &Loaded,
    target: &str,
    changes: &Changes,
    unsure: bool,
    unverified: &[UnverifiedInput],
    configs: &ConfigInputs,
) -> Result<Selected, Failure> {
    if !on_rung(kind, loaded, target) {
        return Err(Diagnostic::error(
            &fastgate_diag::codes::run::UNKNOWN_TARGET,
            format!("no {} check is named `{target}`", kind.label()),
        )
        .into());
    }
    let Some(check) = loaded.config.checks.get(target) else {
        if !loaded.config.runs.contains_key(target) {
            return Err(Diagnostic::error(
                &fastgate_diag::codes::run::UNKNOWN_TARGET,
                format!("no {} check is named `{target}`", kind.label()),
            )
            .into());
        }
        let full = unsure
            || !configs.global.is_empty()
            || unverified
                .iter()
                .any(|input| input.targets.contains(target));
        let commands = if !full && changes.paths.is_empty() {
            Vec::new()
        } else {
            vec![target.to_owned()]
        };
        return Ok(Selected {
            units: Vec::new(),
            commands,
        });
    };
    let tool = check.unit.tool;
    let full = unsure
        || !configs.global.is_empty()
        || (tool != fastgate_workspace::check::Tool::Rustfmt
            && configs.changed.contains_key(target))
        || unverified
            .iter()
            .any(|input| input.targets.contains(target));
    if !full && changes.paths.is_empty() {
        return Ok(Selected::default());
    }
    Ok(Selected {
        units: vec![UnitPick::new(
            target.to_owned(),
            full || kind.whole_unit() || tool == fastgate_workspace::check::Tool::Clippy,
        )],
        commands: Vec::new(),
    })
}

/// Whether the rung has a unit to pick: a native one, or a command unit that a change or a full
/// run can select, which the gate runs and a lone command refuses by name.
pub(super) fn has_units(kind: Kind, loaded: &Loaded) -> bool {
    let native = loaded
        .config
        .checks
        .keys()
        .any(|name| on_rung(kind, loaded, name));
    native
        || kind
            .rungs()
            .iter()
            .any(|&rung| crate::runview::automatic(loaded, rung).next().is_some())
}

fn on_rung(kind: Kind, loaded: &Loaded, name: &str) -> bool {
    loaded
        .config
        .model
        .targets
        .get(name)
        .is_some_and(|target| kind.rungs().contains(&target.rung))
}

#[derive(Default, Clone)]
struct ConfigInputs {
    changed: BTreeMap<String, BTreeSet<String>>,
    watched: BTreeSet<String>,
    global: BTreeSet<String>,
}

fn changed_configs<const N: usize>(
    kinds: [Kind; N],
    loaded: &Loaded,
    repo: &Repo,
    changed: &Changed,
    files: &[String],
    target: Option<&str>,
) -> Result<[ConfigInputs; N], Failure> {
    let paths: BTreeSet<_> = changed
        .paths
        .iter()
        .cloned()
        .chain(
            changed
                .outside
                .iter()
                .map(|path| repo.top.join(path).display().to_string()),
        )
        .collect();
    let mut watched = watched_configs(loaded);
    let mut global: BTreeSet<_> = watched.intersection(&paths).cloned().collect();
    for path in &paths {
        if is_config_file(Path::new(path)) {
            global.insert(path.clone());
            watched.insert(path.clone());
        }
    }
    let base = ConfigInputs {
        watched,
        global,
        ..ConfigInputs::default()
    };
    if paths.is_empty() {
        return Ok(kinds.map(|_| base.clone()));
    }
    let units = |kind: Option<Kind>| {
        loaded
            .config
            .checks
            .iter()
            .filter(move |(name, _)| kind.is_none_or(|kind| on_rung(kind, loaded, name)))
            .filter(move |(name, _)| match target {
                Some(target) => target == name.as_str(),
                None => loaded.config.model.targets[*name].selection != SelectionKind::OptIn,
            })
            .map(|(name, check)| (name, &check.unit))
    };
    let mut discovery = Vec::new();
    // Every rung's units, because a unit on one rung may follow a unit on another: each rung
    // projects from the same changed configs, and adds a config reason only to its own units.
    let every = config_units(
        units(None),
        loaded,
        (changed, files, &paths),
        &mut discovery,
        base.clone(),
    );
    Ok(kinds.map(|kind| {
        let own = config_units(
            units(Some(kind)),
            loaded,
            (changed, files, &paths),
            &mut discovery,
            base.clone(),
        );
        ConfigInputs {
            changed: every.changed.clone(),
            ..own
        }
    }))
}

type ConfigDiscovery<'a> = Vec<(
    &'a fastgate_workspace::check::Unit,
    Result<BTreeSet<String>, String>,
)>;

fn config_units<'a>(
    units: impl Iterator<Item = (&'a String, &'a fastgate_workspace::check::Unit)>,
    loaded: &'a Loaded,
    (changed, files, paths): (&Changed, &[String], &BTreeSet<String>),
    discovery: &mut ConfigDiscovery<'a>,
    mut inputs: ConfigInputs,
) -> ConfigInputs {
    for (name, unit) in units {
        let index = discovery
            .iter()
            .position(|(known, _)| known.same_invocation(unit))
            .unwrap_or_else(|| {
                let configs = native_configs(loaded, unit, files, &changed.paths);
                discovery.push((unit, configs));
                discovery.len() - 1
            });
        let mut affected = inputs.global.clone();
        match &discovery[index].1 {
            Ok(configs) => {
                affected.extend(configs.intersection(paths).cloned());
                inputs.watched.extend(configs.iter().cloned());
            }
            Err(_) => affected.extend(paths.iter().cloned()),
        }
        if !affected.is_empty() {
            inputs.changed.insert(name.clone(), affected);
        }
    }
    inputs
}

fn watched_configs(loaded: &Loaded) -> BTreeSet<String> {
    loaded
        .config_files()
        .map(|file| fastgate_lint::inputs::configs::shown(&loaded.root, file))
        .chain(loaded.project.fastignore.files().map(str::to_owned))
        .collect()
}

fn native_configs(
    loaded: &Loaded,
    unit: &fastgate_workspace::check::Unit,
    files: &[String],
    changes: &[String],
) -> Result<BTreeSet<String>, String> {
    let mut unit = unit.clone();
    unit.root = fastgate_workspace::check::paths::normalize(&unit.root)?;
    let covered: Vec<_> = files
        .iter()
        .chain(changes)
        .filter(|file| {
            unit.tool == fastgate_workspace::check::Tool::Clippy || unit.from_root(file).is_some()
        })
        .cloned()
        .collect();
    fastgate_lint::inputs::configs::resolve(&unit, &loaded.root, &covered)
}

fn failure(why: impl Into<String>) -> Failure {
    Diagnostic::error(&code::NO_CHECK_CONFIG, why).into()
}
