//! Select native units and keep the exact Git scope the queue worker must verify.

use crate::frame::spec::Failure;
use fast_gate_config::{EXTRA_FILE, Loaded};
use fast_gate_diag::{Diagnostic, codes::lint as code};
use fast_gate_git::{Changed, Repo};
use fast_gate_lint::{Job, Scope};
use fast_gate_select::{
    Changes, Outcome, Plan, Planned, Rung, UnverifiedInput, Why, for_changed_link,
    for_rung_with_inputs_and_configs, select_checks,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const RUNGS: [Rung; 2] = [Rung::Lint, Rung::Format];

#[derive(Serialize)]
pub(super) struct Pick {
    pub base: String,
    pub paths: BTreeSet<String>,
    pub files: Vec<String>,
    pub tracked: Vec<String>,
    pub configuration: BTreeSet<String>,
    outside: Vec<String>,
    pub units: Vec<UnitPick>,
}

#[derive(Serialize)]
pub(super) struct UnitPick {
    pub name: String,
    scope: UnitScope,
}

#[derive(Serialize)]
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

pub(super) fn pick(
    loaded: &Loaded,
    repo: &Repo,
    changed: Changed,
    target: Option<&str>,
) -> Result<Pick, Failure> {
    let mut project_files = if changed.paths.is_empty() && changed.outside.is_empty() {
        Vec::new()
    } else {
        repo.files()?
    };
    let configs = changed_configs(loaded, repo, &changed, &project_files)?;
    let changes = Changes {
        paths: changed.paths.clone(),
        outside: changed.outside.clone(),
    };
    let unverified = crate::selection::inputs::unverified(loaded, repo, &changes);
    let units = match target {
        Some(target) => {
            let name = named(loaded, target)?;
            let full = !changed.outside.is_empty()
                || changed.tracked_link.is_some()
                || configs.changed.contains_key(&name)
                || unverified.iter().any(|input| input.targets.contains(&name))
                || matches!(
                    select_checks(&loaded.compiled, &changes)?.outcome,
                    Outcome::Unowned | Outcome::NoTargetReached
                );
            vec![UnitPick::new(name, full)]
        }
        None => selected(
            loaded,
            &changes,
            changed.tracked_link.as_deref(),
            &unverified,
            &configs.changed,
        )?,
    };
    if project_files.is_empty()
        && units
            .iter()
            .any(|pick| matches!(pick.scope, UnitScope::Full))
    {
        project_files = repo.files()?;
    }
    let tracked = if units.is_empty() {
        Vec::new()
    } else {
        repo.tracked()?
    };
    Ok(Pick {
        base: changed.base,
        paths: changed.paths.into_iter().collect(),
        files: project_files,
        tracked,
        configuration: configs.watched,
        outside: changed.outside,
        units,
    })
}

impl Pick {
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
        baseline: &fast_gate_lint::run::CommandBaseline,
    ) -> Result<String, Failure> {
        let content = serde_json::to_vec(&(&loaded.root, &loaded.project, self, baseline))
            .map_err(|error| failure(format!("could not seal the lint selection: {error}")))?;
        use std::fmt::Write as _;
        let mut seal = String::with_capacity(64);
        for byte in Sha256::digest(content) {
            write!(seal, "{byte:02x}").expect("writing to a string");
        }
        Ok(seal)
    }
}

fn named(loaded: &Loaded, target: &str) -> Result<String, Failure> {
    if !is_lint(loaded, target) || !loaded.config.checks.contains_key(target) {
        return Err(Diagnostic::error(
            &fast_gate_diag::codes::run::UNKNOWN_TARGET,
            format!("no native lint or format unit is named `{target}`"),
        )
        .into());
    }
    Ok(target.to_owned())
}

fn selected(
    loaded: &Loaded,
    changes: &Changes,
    link: Option<&str>,
    unverified: &[UnverifiedInput],
    whole: &BTreeMap<String, BTreeSet<String>>,
) -> Result<Vec<UnitPick>, Failure> {
    if !loaded
        .config
        .checks
        .keys()
        .any(|name| is_lint(loaded, name))
    {
        return Err(failure("the config declares no native lint or format unit"));
    }
    let compiled = &loaded.compiled;
    let plan = link
        .is_none()
        .then(|| select_checks(compiled, changes))
        .transpose()?;
    let mut selected = Vec::new();
    for rung in RUNGS {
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
            (_, Some(plan)) => {
                for_rung_with_inputs_and_configs(compiled, plan.clone(), rung, unverified, whole)?
            }
            (None, None) => return Err(failure("no project selection was verified")),
        };
        selected.extend(runnable(loaded, lane, !changes.outside.is_empty())?);
    }
    Ok(selected)
}

fn runnable(loaded: &Loaded, lane: Plan, outside: bool) -> Result<Vec<UnitPick>, Failure> {
    let mut run: BTreeMap<_, _> = lane
        .run
        .into_iter()
        .map(|unit| {
            let pick = planned(loaded, unit, outside)?;
            Ok((pick.name.clone(), pick))
        })
        .collect::<Result<_, Failure>>()?;
    for covered in lane.covered {
        let pick = planned(loaded, covered.target, outside)?;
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

fn planned(loaded: &Loaded, unit: Planned, outside: bool) -> Result<UnitPick, Failure> {
    if !loaded.config.checks.contains_key(&unit.name) {
        return Err(failure(format!(
            "selected target `{}` has no native lint runner",
            unit.name
        )));
    }
    let full = outside
        || unit.reasons.iter().any(|r| match r.why {
            Why::Unowned
            | Why::OutsideRoot
            | Why::NoTargetReached { .. }
            | Why::ToolConfig
            | Why::FullRun
            | Why::UnverifiedInput
            | Why::TrackedLinkChanged => true,
            Why::Reads { .. } | Why::Owner { .. } | Why::Selects { .. } | Why::Follows { .. } => {
                false
            }
        });
    Ok(UnitPick::new(unit.name, full))
}

fn is_lint(loaded: &Loaded, name: &str) -> bool {
    loaded
        .config
        .model
        .targets
        .get(name)
        .is_some_and(|target| RUNGS.contains(&target.rung))
}

#[derive(Default)]
struct ConfigInputs {
    changed: BTreeMap<String, BTreeSet<String>>,
    watched: BTreeSet<String>,
}

fn changed_configs(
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
    let extra = loaded.file.with_file_name(EXTRA_FILE);
    let mut inputs = ConfigInputs {
        watched: [&loaded.file, &extra]
            .into_iter()
            .chain(loaded.layers.iter().filter_map(|layer| layer.file.as_ref()))
            .map(|file| fast_gate_lint::inputs::configs::shown(&loaded.root, file))
            .collect(),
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
    for (name, check) in loaded
        .config
        .checks
        .iter()
        .filter(|(name, _)| is_lint(loaded, name))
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

fn native_configs(
    loaded: &Loaded,
    unit: &fast_gate_lint::Unit,
    files: &[String],
    changes: &[String],
) -> Result<BTreeSet<String>, String> {
    let mut unit = unit.clone();
    unit.root = fast_gate_lint::inputs::normalize(&unit.root)?;
    let covered: Vec<_> = files
        .iter()
        .chain(changes)
        .filter(|file| unit.from_root(file).is_some())
        .cloned()
        .collect();
    fast_gate_lint::inputs::configs::resolve(&unit, &loaded.root, &covered)
}

fn failure(why: impl Into<String>) -> Failure {
    Diagnostic::error(&code::NO_CHECK_CONFIG, why).into()
}
