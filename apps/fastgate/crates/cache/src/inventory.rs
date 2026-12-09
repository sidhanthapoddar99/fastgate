use crate::Unkeyable;
use fastgate_workspace::git::Repo;
use fastgate_workspace::select::{Changes, Compiled, Fate, Plan, Rung};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

pub(crate) enum PathMapping {
    Conservative,
    Declared,
}

pub(crate) fn project_inventory(root: &Path) -> Result<(Repo, Vec<String>), Unkeyable> {
    let repo = Repo::open(root)
        .map_err(|_| Unkeyable("git could not identify the unit's checkout".into()))?;
    let paths = repo
        .file_candidates()
        .map_err(|_| Unkeyable("git could not list the unit's project inputs".into()))?;
    Ok((repo, paths))
}

pub(crate) fn map_paths(
    compiled: &Compiled,
    units: &BTreeSet<&str>,
    observed: impl Iterator<Item = PathBuf>,
    git: Vec<String>,
    mapping: PathMapping,
) -> Result<BTreeSet<PathBuf>, Unkeyable> {
    let mut paths: BTreeSet<String> = git.into_iter().collect();
    for path in observed {
        let Ok(path) = path.into_os_string().into_string() else {
            return Err(Unkeyable("an observed path is not UTF-8".into()));
        };
        paths.insert(path);
    }
    let changes = Changes {
        paths: paths.into_iter().collect(),
        outside: Vec::new(),
    };
    if let PathMapping::Declared = mapping {
        return declared_reach(compiled, units, &changes);
    }
    let checks = !units.is_empty()
        && units.iter().all(|name| {
            compiled
                .model()
                .targets
                .get(*name)
                .is_some_and(|unit| unit.rung != Rung::Test)
        });
    if checks {
        let (paths, fallback) = check_paths(compiled, &changes)?;
        return Ok(units
            .iter()
            .filter_map(|name| paths.get(*name))
            .flatten()
            .chain(&fallback)
            .map(PathBuf::from)
            .collect());
    }
    fastgate_workspace::select::select(compiled, &changes)
        .map(|plan| paths_for(&plan, units))
        .map_err(|_| Unkeyable("the selection model could not map the unit's inputs".into()))
}

fn declared_reach(
    compiled: &Compiled,
    units: &BTreeSet<&str>,
    changes: &Changes,
) -> Result<BTreeSet<PathBuf>, Unkeyable> {
    let plan = fastgate_workspace::select::select_checks(compiled, changes)
        .map_err(|_| Unkeyable("the selection model could not map the unit's inputs".into()))?;
    Ok(units
        .iter()
        .filter_map(|name| plan.reached.get(*name))
        .flatten()
        .map(PathBuf::from)
        .collect())
}

pub(crate) type CheckPaths = (
    std::collections::BTreeMap<String, BTreeSet<String>>,
    BTreeSet<String>,
);

pub(crate) fn check_paths(compiled: &Compiled, changes: &Changes) -> Result<CheckPaths, Unkeyable> {
    let mut plan = fastgate_workspace::select::select_checks(compiled, changes)
        .map_err(|_| Unkeyable("the selection model could not map the unit's inputs".into()))?;
    let inputs = fastgate_workspace::select::check_input_paths(compiled, &mut plan);
    let unowned = plan
        .paths
        .into_iter()
        .filter(|path| path.fate == Fate::Unowned)
        .map(|path| path.path)
        .collect();
    Ok((inputs, unowned))
}

fn paths_for(plan: &Plan, units: &BTreeSet<&str>) -> BTreeSet<PathBuf> {
    let mut covered = units.clone();
    for target in &plan.covered {
        if units.contains(target.by.as_str()) {
            covered.insert(target.target.name.as_str());
        }
    }
    let directly_reached = covered
        .iter()
        .filter_map(|unit| plan.reached.get(*unit))
        .flatten();
    let named = plan
        .run
        .iter()
        .chain(plan.covered.iter().map(|c| &c.target));
    let planned = named
        .filter(|t| covered.contains(t.name.as_str()))
        .flat_map(|t| t.reasons.iter().filter_map(|r| r.path.as_ref()));
    // Named tests can read unowned files even when a changed-only run would
    // schedule only default targets for those files.
    let fallback = plan
        .paths
        .iter()
        .filter(|input| input.fate == Fate::Unowned)
        .map(|input| &input.path);
    directly_reached
        .chain(planned)
        .chain(fallback)
        .map(PathBuf::from)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_workspace::config::{Find, LoadOptions, load};
    use std::fs;
    use std::process::Command;

    #[test]
    fn owners_readers_fallbacks_and_covered_units_share_the_selection_rules() {
        let dir = tempfile::tempdir().expect("fixture");
        let root = dir.path();
        assert!(
            Command::new("git")
                .args(["init", "-q"])
                .current_dir(root)
                .status()
                .expect("git")
                .success()
        );
        fs::write(root.join("fastgate.toml"), CONFIG).expect("config");
        for path in [
            "api.rs",
            "base.rs",
            "fixtures.md",
            "docs.md",
            "other.rs",
            "unowned",
        ] {
            fs::write(root.join(path), path).expect("input");
        }
        let loaded = load(&LoadOptions::files_only(Find::Upward(root.into()))).expect("loaded");
        let units = BTreeSet::from(["api", "base"]);
        let observed = [PathBuf::from("future.fixture")].into_iter();
        let git = project_inventory(root).unwrap().1;
        let paths = map_paths(
            &loaded.compiled,
            &units,
            observed,
            git.clone(),
            PathMapping::Conservative,
        )
        .expect("declared");
        assert_eq!(
            paths,
            [
                "api.rs",
                "base.rs",
                "fastgate.toml",
                "fixtures.md",
                "future.fixture",
                "unowned"
            ]
            .into_iter()
            .map(PathBuf::from)
            .collect()
        );
        let exact = map_paths(
            &loaded.compiled,
            &units,
            [PathBuf::from("future.fixture")].into_iter(),
            git,
            PathMapping::Declared,
        )
        .unwrap();
        assert_eq!(
            exact,
            ["api.rs", "base.rs", "fixtures.md", "future.fixture"]
                .map(PathBuf::from)
                .into()
        );
    }

    #[test]
    fn a_declared_native_check_needs_no_default_test_runner() {
        let dir = tempfile::tempdir().expect("fixture");
        let root = dir.path();
        fs::write(
            root.join("fastgate.toml"),
            r#"
[target.python]
rung = "typecheck"
runner = "mypy"
version = "1.15"
paths = ["app.py"]
reads = ["app.py"]
"#,
        )
        .unwrap();
        let loaded = load(&LoadOptions::files_only(Find::Upward(root.into()))).unwrap();
        let paths = map_paths(
            &loaded.compiled,
            &BTreeSet::from(["python"]),
            std::iter::empty(),
            vec!["app.py".into(), "otherwise-unowned".into()],
            PathMapping::Conservative,
        )
        .unwrap();
        assert_eq!(
            paths,
            ["app.py", "otherwise-unowned"].map(PathBuf::from).into()
        );
    }

    const CONFIG: &str = r#"
[[rule]]
paths = ["*.md"]
ignore = true

[target.base]
runner = "command"
command = ["true"]
owns = ["base.rs"]
covered-by = ["api"]

[target.api]
runner = "command"
command = ["true"]
owns = ["api.rs"]
reads = ["fixtures.md", "*.fixture"]

[target.other]
runner = "command"
command = ["true"]
owns = ["other.rs"]
"#;
}
