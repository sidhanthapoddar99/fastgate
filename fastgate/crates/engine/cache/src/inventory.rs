use crate::Unkeyable;
use fastgate_workspace::select::{Changes, Compiled};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

/// The declared reach of the units over the Git inventory and the paths their owners add.
/// `untracked` names those of `git` that Git does not track; an observed path Git does not list
/// is not tracked either.
pub(crate) fn map_paths(
    compiled: &Compiled,
    units: &BTreeSet<&str>,
    observed: impl Iterator<Item = PathBuf>,
    git: Vec<String>,
    mut untracked: BTreeSet<String>,
) -> Result<BTreeSet<PathBuf>, Unkeyable> {
    let mut paths: BTreeSet<String> = git.into_iter().collect();
    for path in observed {
        let path = text(path)?;
        if !paths.contains(&path) {
            untracked.insert(path.clone());
            paths.insert(path);
        }
    }
    Ok(unit_paths(&reached_by(compiled, paths, untracked)?, units))
}

/// An observed path as the text the selection rules match.
pub(crate) fn text(path: PathBuf) -> Result<String, Unkeyable> {
    path.into_os_string()
        .into_string()
        .map_err(|_| Unkeyable::new("an observed path is not UTF-8".into()))
}

/// Every unit that `paths` reach through the model's rules, with the paths that reach it.
pub(crate) type Reached = BTreeMap<String, BTreeSet<String>>;

/// What `paths` reach through the selection model's rules, where Git does not track those of
/// them in `untracked`. Each path is mapped on its own, so what two sets reach together is what
/// each of them reaches, joined.
pub(crate) fn reached_by(
    compiled: &Compiled,
    paths: BTreeSet<String>,
    untracked: BTreeSet<String>,
) -> Result<Reached, Unkeyable> {
    #[cfg(test)]
    tests::MAPPED.with(|mapped| mapped.set(mapped.get() + paths.len()));
    let changes = Changes {
        paths: paths.into_iter().collect(),
        outside: Vec::new(),
        untracked,
    };
    let plan = fastgate_workspace::select::select_checks(compiled, &changes).map_err(|_| {
        Unkeyable::new("the selection model could not map the unit's inputs".into())
    })?;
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
        /// How many paths this thread mapped through the selection rules.
        pub(crate) static MAPPED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }
    use fastgate_workspace::config::{Find, LoadOptions, load};

    #[test]
    fn owners_readers_and_covered_units_share_the_selection_rules() {
        let dir = tempfile::tempdir().expect("fixture");
        let root = dir.path();
        fastgate_workspace::config::migrate::write_test_project(root.join("fastgate.toml"), CONFIG)
            .expect("config");
        let loaded = load(&LoadOptions::files_only(Find::Upward(root.into()))).expect("loaded");
        let units = BTreeSet::from(["api", "base"]);
        let git = [
            "api.rs",
            "base.rs",
            "docs.md",
            "fixtures.md",
            "other.rs",
            "unowned",
        ];
        let git = git.map(str::to_owned).to_vec();
        let exact = map_paths(
            &loaded.compiled,
            &units,
            [PathBuf::from("future.fixture")].into_iter(),
            git,
            BTreeSet::new(),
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
        fastgate_workspace::config::migrate::write_test_project(
            root.join("fastgate.toml"),
            r#"
[boundary.suite]
paths = ["src/**"]
[target.python]
boundary = "suite"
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
            BTreeSet::new(),
        )
        .unwrap();
        // Nothing owns app.py, so the reach is empty; the declared walk adds the target's reads.
        assert!(paths.is_empty(), "{paths:?}");
    }

    const CONFIG: &str = r#"
[[rule]]
paths = ["*.md"]
ignore = true

[boundary.base-lane]
paths = ["base.rs"]
[target.base]
boundary = "base-lane"
runner = "command"
command = ["true"]
covered-by = ["api"]

[boundary.api-lane]
paths = ["api.rs"]
[target.api]
boundary = "api-lane"
runner = "command"
command = ["true"]
reads = ["fixtures.md", "*.fixture"]

[boundary.other-lane]
paths = ["other.rs"]
[target.other]
boundary = "other-lane"
runner = "command"
command = ["true"]
"#;
}
