//! Select native units and keep the exact Git scope the queue worker must verify.

use crate::frame::spec::Failure;
use fast_gate_config::{EXTRA_FILE, Loaded};
use fast_gate_diag::{Diagnostic, codes::lint as code};
use fast_gate_git::{Changed, Repo};
use fast_gate_lint::{Job, Scope};
use fast_gate_select::{Changes, Rung, for_rung_with_configs, select_checks};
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
    let whole = changed_configs(loaded, repo, &changed, &project_files)?;
    let units = match target {
        Some(target) => named(loaded, target)?,
        None => selected(loaded, &changed, &whole)?,
    };
    let units: Vec<_> = units
        .into_iter()
        .map(|name| {
            let scope = if !changed.outside.is_empty() || whole.contains_key(&name) {
                UnitScope::Full
            } else {
                UnitScope::Changed
            };
            UnitPick { name, scope }
        })
        .collect();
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

fn named(loaded: &Loaded, target: &str) -> Result<Vec<String>, Failure> {
    if !is_lint(loaded, target) || !loaded.config.checks.contains_key(target) {
        return Err(Diagnostic::error(
            &fast_gate_diag::codes::run::UNKNOWN_TARGET,
            format!("no native lint or format unit is named `{target}`"),
        )
        .into());
    }
    Ok(vec![target.to_owned()])
}

fn selected(
    loaded: &Loaded,
    changed: &Changed,
    whole: &BTreeMap<String, BTreeSet<String>>,
) -> Result<Vec<String>, Failure> {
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
        for name in lane.run_names() {
            if !loaded.config.checks.contains_key(name) {
                return Err(failure(format!(
                    "selected target `{name}` has no native lint runner"
                )));
            }
            selected.push(name.to_owned());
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

fn changed_configs(
    loaded: &Loaded,
    repo: &Repo,
    changed: &Changed,
    files: &[String],
) -> Result<BTreeMap<String, BTreeSet<String>>, Failure> {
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
    if paths.is_empty() {
        return Ok(BTreeMap::new());
    }
    let extra = loaded.file.with_file_name(EXTRA_FILE);
    let mut all: BTreeSet<_> = [&loaded.file, &extra]
        .into_iter()
        .chain(loaded.layers.iter().filter_map(|layer| layer.file.as_ref()))
        .map(|file| fast_gate_lint::inputs::configs::shown(&loaded.root, file))
        .filter(|file| paths.contains(file))
        .collect();
    for path in &changed.paths {
        if loaded.declares_include(Path::new(path))? {
            all.insert(path.clone());
        }
    }
    Ok(loaded
        .config
        .checks
        .iter()
        .filter(|(name, _)| is_lint(loaded, name))
        .filter_map(|(name, check)| {
            let mut unit = check.unit.clone();
            unit.root = fast_gate_lint::inputs::normalize(&unit.root).unwrap_or_default();
            let covered: Vec<_> = files
                .iter()
                .chain(&changed.paths)
                .filter(|file| unit.from_root(file).is_some())
                .cloned()
                .collect();
            let mut affected = all.clone();
            match fast_gate_lint::inputs::configs::resolve(&unit, &loaded.root, &covered) {
                Ok(configs) => affected.extend(configs.intersection(&paths).cloned()),
                Err(_) => affected.extend(paths.iter().cloned()),
            }
            (!affected.is_empty()).then(|| (name.clone(), affected))
        })
        .collect())
}

fn failure(why: impl Into<String>) -> Failure {
    Diagnostic::error(&code::NO_CHECK_CONFIG, why).into()
}
