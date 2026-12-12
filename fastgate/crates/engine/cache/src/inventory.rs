use crate::Unkeyable;
use fastgate_workspace::git::Repo;
use fastgate_workspace::select::{Changes, Compiled};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// The checkout that holds `root` and every file under it git tracks or would add. An `opened`
/// checkout is used when it is the one at `root`, so no `git` call is spent finding it again.
pub(crate) fn project_inventory(
    root: &Path,
    opened: Option<&Repo>,
) -> Result<(Repo, Vec<String>), Unkeyable> {
    let repo = match opened.filter(|repo| repo.top.join(&repo.prefix) == root) {
        Some(repo) => repo.clone(),
        None => {
            #[cfg(test)]
            tests::OPENS.with(|opens| opens.set(opens.get() + 1));
            Repo::open(root)
                .map_err(|_| Unkeyable("git could not identify the unit's checkout".into()))?
        }
    };
    let paths = repo
        .file_candidates()
        .map_err(|_| Unkeyable("git could not list the unit's project inputs".into()))?;
    Ok((repo, paths))
}

/// The declared reach of the units over the Git inventory and the paths their owners add.
pub(crate) fn map_paths(
    compiled: &Compiled,
    units: &BTreeSet<&str>,
    observed: impl Iterator<Item = PathBuf>,
    git: Vec<String>,
) -> Result<BTreeSet<PathBuf>, Unkeyable> {
    let mut paths: BTreeSet<String> = git.into_iter().collect();
    for path in observed {
        paths.insert(text(path)?);
    }
    Ok(unit_paths(&reached_by(compiled, paths)?, units))
}

/// An observed path as the text the selection rules match.
pub(crate) fn text(path: PathBuf) -> Result<String, Unkeyable> {
    path.into_os_string()
        .into_string()
        .map_err(|_| Unkeyable("an observed path is not UTF-8".into()))
}

/// Every unit that `paths` reach through the model's rules, with the paths that reach it.
pub(crate) type Reached = BTreeMap<String, BTreeSet<String>>;

/// What `paths` reach through the selection model's rules. Each path is mapped on its own, so what
/// two sets reach together is what each of them reaches, joined.
pub(crate) fn reached_by(
    compiled: &Compiled,
    paths: BTreeSet<String>,
) -> Result<Reached, Unkeyable> {
    #[cfg(test)]
    tests::MAPPED.with(|mapped| mapped.set(mapped.get() + paths.len()));
    let changes = Changes {
        paths: paths.into_iter().collect(),
        outside: Vec::new(),
    };
    let plan = fastgate_workspace::select::select_checks(compiled, &changes)
        .map_err(|_| Unkeyable("the selection model could not map the unit's inputs".into()))?;
    Ok(plan.reached)
}

/// The paths that reach any of `units`.
pub(crate) fn unit_paths(reached: &Reached, units: &BTreeSet<&str>) -> BTreeSet<PathBuf> {
    units
        .iter()
        .filter_map(|name| reached.get(*name))
        .flatten()
        .map(PathBuf::from)
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    thread_local! {
        /// How many times this thread opened a checkout to list a unit's inputs.
        pub(crate) static OPENS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        /// How many paths this thread mapped through the selection rules.
        pub(crate) static MAPPED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }
    use fastgate_workspace::config::{Find, LoadOptions, load};
    use std::fs;
    use std::process::Command;

    #[test]
    fn owners_readers_and_covered_units_share_the_selection_rules() {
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
        let git = project_inventory(root, None).unwrap().1;
        let exact = map_paths(
            &loaded.compiled,
            &units,
            [PathBuf::from("future.fixture")].into_iter(),
            git,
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
    fn a_declared_native_check_maps_without_a_default_test_runner() {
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
        )
        .unwrap();
        // Nothing owns app.py, so the reach is empty; the declared walk adds the target's reads.
        assert!(paths.is_empty(), "{paths:?}");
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
