//! Select native units and keep the exact Git scope the queue worker must verify.

use crate::frame::spec::Failure;
use fast_gate_config::{EXTRA_FILE, Loaded};
use fast_gate_diag::{Diagnostic, codes::lint as code};
use fast_gate_git::{Changed, Repo};
use fast_gate_lint::{Job, Scope};
use fast_gate_select::{Changes, Rung, Why, for_rung_with_configs, select_checks};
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
    let project_files = if changed.paths.is_empty() && changed.outside.is_empty() {
        Vec::new()
    } else {
        repo.files()?
    };
    let configs = changed_configs(loaded, repo, &changed, &project_files)?;
    let units = match target {
        Some(target) => {
            let name = named(loaded, target)?;
            let full = !changed.outside.is_empty() || configs.changed.contains_key(&name);
            vec![UnitPick::new(name, full)]
        }
        None => selected(loaded, &changed, &configs.changed)?,
    };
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
    pub(super) fn seal(&self, loaded: &Loaded) -> Result<String, Failure> {
        let content = serde_json::to_vec(&(&loaded.root, &loaded.project, self))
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
    changed: &Changed,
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
    let changes = Changes {
        paths: changed.paths.clone(),
        outside: changed.outside.clone(),
    };
    let plan = select_checks(compiled, &changes)?;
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
        let lane = for_rung_with_configs(compiled, plan.clone(), rung, whole)?;
        for unit in lane.run {
            if !loaded.config.checks.contains_key(&unit.name) {
                return Err(failure(format!(
                    "selected target `{}` has no native lint runner",
                    unit.name
                )));
            }
            let full = !changed.outside.is_empty()
                || unit.reasons.iter().any(|r| match r.why {
                    Why::Unowned
                    | Why::OutsideRoot
                    | Why::NoTargetReached { .. }
                    | Why::ToolConfig
                    | Why::FullRun => true,
                    Why::Reads { .. }
                    | Why::Owner { .. }
                    | Why::Selects { .. }
                    | Why::Follows { .. } => false,
                });
            selected.push(UnitPick::new(unit.name, full));
        }
    }
    Ok(selected)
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
    for path in &changed.paths {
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
