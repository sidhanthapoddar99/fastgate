//! Select native units and keep the exact Git scope the queue worker must verify.

use super::Kind;
use crate::frame::spec::Failure;
use fastgate_config::{EXTRA_FILE, Loaded};
use fastgate_diag::{Diagnostic, codes::lint as code};
use fastgate_git::{Changed, Inventory, Repo};
use fastgate_lint::{Job, Scope};
use fastgate_select::{
    Changes, Outcome, Plan, Planned, UnverifiedInput, Why, for_changed_link,
    for_rung_with_inputs_and_configs, select_checks,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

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
}

#[derive(PartialEq, Eq, Serialize)]
pub(super) struct UnitPick {
    pub name: String,
    scope: UnitScope,
}

#[derive(PartialEq, Eq, Serialize)]
enum UnitScope {
    Full,
    Changed,
}

impl UnitPick {
    fn new(name: String, full: bool) -> Self {
        let scope = if full {
            UnitScope::Full
        } else {
            UnitScope::Changed
        };
        Self { name, scope }
    }
}

pub(in crate::commands) fn pick(
    kind: Kind,
    loaded: &Loaded,
    repo: &Repo,
    changed: &Changed,
    inventory: &Inventory,
    target: Option<&str>,
) -> Result<Pick, Failure> {
    let mut project_files = if changed.paths.is_empty() && changed.outside.is_empty() {
        Vec::new()
    } else {
        inventory.present(repo)?
    };
    let configs = changed_configs(kind, loaded, repo, changed, &project_files)?;
    let changes = Changes {
        paths: changed.paths.clone(),
        outside: changed.outside.clone(),
    };
    let unverified = crate::selection::inputs::unverified_with_tracked(
        loaded,
        Some(&inventory.tracked),
        &changes,
    );
    let units = match target {
        Some(target) => named(
            kind,
            loaded,
            target,
            &changes,
            changed.tracked_link.is_some(),
            &unverified,
            &configs,
        )?,
        None => selected(
            kind,
            loaded,
            &changes,
            repo,
            changed.tracked_link.as_deref(),
            &unverified,
            &configs,
        )?,
    };
    if project_files.is_empty()
        && units
            .iter()
            .any(|pick| matches!(pick.scope, UnitScope::Full))
    {
        project_files = inventory.present(repo)?;
    }
    let tracked = if units.is_empty() {
        Vec::new()
    } else {
        inventory.tracked.clone()
    };
    Ok(Pick {
        kind,
        base: changed.base.clone(),
        paths: changed.paths.iter().cloned().collect(),
        files: project_files,
        tracked,
        configuration: configs.watched,
        outside: changed.outside.clone(),
        units,
    })
}

pub(in crate::commands) fn full(
    kind: Kind,
    loaded: &Loaded,
    files: &[String],
    tracked: &[String],
) -> Result<Pick, Failure> {
    let units = loaded
        .config
        .model
        .targets
        .iter()
        .filter(|(_, target)| {
            kind.rungs().contains(&target.rung)
                && target.selection != fastgate_select::SelectionKind::OptIn
        })
        .map(|(name, _)| {
            if loaded.config.checks.contains_key(name) {
                Ok(UnitPick::new(name.clone(), true))
            } else {
                Err(failure(format!(
                    "selected target `{name}` has no native {} runner",
                    kind.label()
                )))
            }
        })
        .collect::<Result<Vec<_>, _>>()?;
    if units.is_empty() {
        return Err(failure(format!(
            "the config declares no native {} unit for the gate",
            kind.label()
        )));
    }
    Ok(Pick {
        kind,
        base: String::new(),
        paths: BTreeSet::new(),
        files: files.to_vec(),
        tracked: tracked.to_vec(),
        configuration: watched_configs(loaded),
        outside: Vec::new(),
        units,
    })
}

pub(in crate::commands) fn require_automatic(kind: Kind, loaded: &Loaded) -> Result<(), Failure> {
    if loaded.config.checks.keys().any(|name| {
        on_rung(kind, loaded, name)
            && loaded.config.model.targets[name].selection != fastgate_select::SelectionKind::OptIn
    }) {
        Ok(())
    } else {
        Err(failure(format!(
            "the config declares no default or affected {} unit",
            kind.label()
        )))
    }
}

impl Pick {
    pub(in crate::commands) fn no_work(&self, loaded: &Loaded) -> bool {
        self.units.is_empty()
            || (self.paths.is_empty()
                && self
                    .jobs(loaded)
                    .iter()
                    .all(|job| matches!(job.scope, Scope::Changed(_))))
    }

    pub(super) fn short_capture_batch(&self) -> bool {
        self.paths.len() == 1
            && self.outside.is_empty()
            && (self.units.len() == 1
                || self.units.len() == 2
                    && self.units.iter().all(|u| u.scope == UnitScope::Changed))
    }

    pub(super) fn jobs<'a>(&'a self, loaded: &'a Loaded) -> Vec<Job<'a>> {
        self.units
            .iter()
            .map(|picked| {
                let check = &loaded.config.checks[&picked.name];
                Job {
                    unit: &check.unit,
                    limit: check.timeout,
                    scope: match picked.scope {
                        UnitScope::Full => Scope::Full,
                        UnitScope::Changed => Scope::Changed(&self.paths),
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
    pub(super) fn seal(
        &self,
        loaded: &Loaded,
        baseline: &fastgate_lint::run::CommandBaseline,
        reference: &str,
    ) -> Result<String, Failure> {
        let content =
            serde_json::to_vec(&(&loaded.root, &loaded.project, reference, self, baseline))
                .map_err(|error| {
                    failure(format!(
                        "could not seal the {} selection: {error}",
                        self.kind.name()
                    ))
                })?;
        use std::fmt::Write as _;
        let mut seal = String::with_capacity(64);
        for byte in Sha256::digest(content) {
            write!(seal, "{byte:02x}").expect("writing to a string");
        }
        Ok(seal)
    }
}

fn named(
    kind: Kind,
    loaded: &Loaded,
    target: &str,
    changes: &Changes,
    tracked_link: bool,
    unverified: &[UnverifiedInput],
    configs: &ConfigInputs,
) -> Result<Vec<UnitPick>, Failure> {
    if !on_rung(kind, loaded, target) || !loaded.config.checks.contains_key(target) {
        return Err(Diagnostic::error(
            &fastgate_diag::codes::run::UNKNOWN_TARGET,
            format!("no native {} unit is named `{target}`", kind.label()),
        )
        .into());
    }
    let tool = loaded.config.checks[target].unit.tool;
    let full = !changes.outside.is_empty()
        || tracked_link
        || !configs.global.is_empty()
        || (tool != fastgate_lint::Tool::Rustfmt && configs.changed.contains_key(target))
        || unverified
            .iter()
            .any(|input| input.targets.contains(target))
        || matches!(
            select_checks(&loaded.compiled, changes)?.outcome,
            Outcome::Unowned | Outcome::NoTargetReached
        );
    if !full && changes.paths.is_empty() {
        return Ok(Vec::new());
    }
    Ok(vec![UnitPick::new(
        target.to_owned(),
        full || kind.whole_unit() || tool == fastgate_lint::Tool::Clippy,
    )])
}

fn selected(
    kind: Kind,
    loaded: &Loaded,
    changes: &Changes,
    repo: &Repo,
    link: Option<&str>,
    unverified: &[UnverifiedInput],
    configs: &ConfigInputs,
) -> Result<Vec<UnitPick>, Failure> {
    if !loaded
        .config
        .checks
        .keys()
        .any(|name| on_rung(kind, loaded, name))
    {
        return Err(failure(format!(
            "the config declares no native {} unit",
            kind.label()
        )));
    }
    let compiled = &loaded.compiled;
    let plan = link
        .is_none()
        .then(|| select_checks(compiled, changes))
        .transpose()?
        .map(|plan| crate::selection::cargo::widen(loaded, changes, Some(&repo.top), plan, false));
    let mut selected = Vec::new();
    for &rung in kind.rungs() {
        if !compiled
            .model()
            .targets
            .values()
            .any(|target| target.rung == rung)
        {
            continue;
        }
        let lane = match (link, &plan) {
            (Some(link), _) => for_changed_link(compiled, changes, rung, link)?,
            (_, Some(plan)) => for_rung_with_inputs_and_configs(
                compiled,
                plan.clone(),
                rung,
                unverified,
                &configs.changed,
            )?,
            (None, None) => return Err(failure("no project selection was verified")),
        };
        selected.extend(runnable(
            kind,
            loaded,
            lane,
            !changes.outside.is_empty(),
            &configs.global,
        )?);
    }
    Ok(selected)
}

fn runnable(
    kind: Kind,
    loaded: &Loaded,
    lane: Plan,
    outside: bool,
    global: &BTreeSet<String>,
) -> Result<Vec<UnitPick>, Failure> {
    let mut run: BTreeMap<_, _> = lane
        .run
        .into_iter()
        .map(|unit| {
            let pick = planned(kind, loaded, unit, outside, global)?;
            Ok((pick.name.clone(), pick))
        })
        .collect::<Result<_, Failure>>()?;
    for covered in lane.covered {
        let pick = planned(kind, loaded, covered.target, outside, global)?;
        // A declared cover can only replace full native evidence when its own invocation
        // can establish the same check across the full set.
        if matches!(pick.scope, UnitScope::Full)
            && !run.get(&covered.by).is_some_and(|by| {
                matches!(by.scope, UnitScope::Full)
                    && loaded.config.checks[&by.name]
                        .unit
                        .same_invocation(&loaded.config.checks[&pick.name].unit)
            })
        {
            run.insert(pick.name.clone(), pick);
        }
    }
    Ok(run.into_values().collect())
}

fn planned(
    kind: Kind,
    loaded: &Loaded,
    unit: Planned,
    outside: bool,
    global: &BTreeSet<String>,
) -> Result<UnitPick, Failure> {
    if !loaded.config.checks.contains_key(&unit.name) {
        return Err(failure(format!(
            "selected target `{}` has no native {} runner",
            unit.name,
            kind.name()
        )));
    }
    let tool = loaded.config.checks[&unit.name].unit.tool;
    let full = kind.whole_unit()
        || tool == fastgate_lint::Tool::Clippy
        || outside
        || unit.reasons.iter().any(|r| match r.why {
            Why::Unowned
            | Why::OutsideRoot
            | Why::NoTargetReached { .. }
            | Why::FullRun
            | Why::UnverifiedInput
            | Why::TrackedLinkChanged
            | Why::CargoGraphUnavailable => true,
            Why::ToolConfig => {
                tool != fastgate_lint::Tool::Rustfmt
                    || r.path.as_ref().is_some_and(|path| global.contains(path))
            }
            Why::Reads { .. }
            | Why::Owner { .. }
            | Why::Selects { .. }
            | Why::Follows { .. }
            | Why::CargoGraph { .. } => false,
        });
    Ok(UnitPick::new(unit.name, full))
}

fn on_rung(kind: Kind, loaded: &Loaded, name: &str) -> bool {
    loaded
        .config
        .model
        .targets
        .get(name)
        .is_some_and(|target| kind.rungs().contains(&target.rung))
}

#[derive(Default)]
struct ConfigInputs {
    changed: BTreeMap<String, BTreeSet<String>>,
    watched: BTreeSet<String>,
    global: BTreeSet<String>,
}

fn changed_configs(
    kind: Kind,
    loaded: &Loaded,
    repo: &Repo,
    changed: &Changed,
    files: &[String],
) -> Result<ConfigInputs, Failure> {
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
    let mut inputs = ConfigInputs {
        watched: watched_configs(loaded),
        ..ConfigInputs::default()
    };
    if paths.is_empty() {
        return Ok(inputs);
    }
    let mut all: BTreeSet<_> = inputs.watched.intersection(&paths).cloned().collect();
    for path in &paths {
        if loaded.declares_include(Path::new(path))? {
            all.insert(path.clone());
            inputs.watched.insert(path.clone());
        }
    }
    inputs.global.clone_from(&all);
    for (name, check) in loaded
        .config
        .checks
        .iter()
        .filter(|(name, _)| on_rung(kind, loaded, name))
    {
        let mut affected = all.clone();
        match native_configs(loaded, &check.unit, files, &changed.paths) {
            Ok(configs) => {
                affected.extend(configs.intersection(&paths).cloned());
                inputs.watched.extend(configs);
            }
            Err(_) => affected.extend(paths.iter().cloned()),
        }
        if !affected.is_empty() {
            inputs.changed.insert(name.clone(), affected);
        }
    }
    Ok(inputs)
}

fn watched_configs(loaded: &Loaded) -> BTreeSet<String> {
    let extra = loaded.file.with_file_name(EXTRA_FILE);
    [&loaded.file, &extra]
        .into_iter()
        .chain(loaded.layers.iter().filter_map(|layer| layer.file.as_ref()))
        .map(|file| fastgate_lint::inputs::configs::shown(&loaded.root, file))
        .collect()
}

fn native_configs(
    loaded: &Loaded,
    unit: &fastgate_lint::Unit,
    files: &[String],
    changes: &[String],
) -> Result<BTreeSet<String>, String> {
    let mut unit = unit.clone();
    unit.root = fastgate_lint::inputs::normalize(&unit.root)?;
    let covered: Vec<_> = files
        .iter()
        .chain(changes)
        .filter(|file| unit.tool == fastgate_lint::Tool::Clippy || unit.from_root(file).is_some())
        .cloned()
        .collect();
    fastgate_lint::inputs::configs::resolve(&unit, &loaded.root, &covered)
}

fn failure(why: impl Into<String>) -> Failure {
    Diagnostic::error(&code::NO_CHECK_CONFIG, why).into()
}
