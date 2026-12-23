use super::*;
use fastgate_workspace::config::{Find, LoadOptions, RustScope, load};
use std::fs;
#[test]
fn resource_membership_widens_only_the_bound_rust_part() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fastgate_base::test_git::git(root, &["init", "-q"]);
    let folder = root.join(".fastgate");
    fs::create_dir_all(folder.join("resources")).unwrap();
    fs::create_dir_all(folder.join("boundaries")).unwrap();
    fs::write(root.join("fastgate.toml"), "").unwrap();
    fs::write(
        folder.join("resources/seed.yaml"),
        "inputs: [alpha/seed.sql]\nstart: [{run: ['true']}]\nstop: []",
    )
    .unwrap();
    fs::write(folder.join("boundaries/api.toml"),"paths=['**/*.rs']\n[target.bound]\nrunner='rust'\nselection='opt-in'\nresources=['seed']\n[target.other]\nrunner='rust'\nselection='opt-in'\n[target.suite]\nrunner='parts'\nparts=['bound','other']").unwrap();
    let loaded = load(&LoadOptions::files_only(Find::File(
        root.join("fastgate.toml"),
    )))
    .unwrap();
    let repo = fastgate_workspace::git::Repo::open(root).unwrap();
    let candidates = selection::unseen::Candidates::new(&repo, &[]);
    let changes = Changes {
        paths: vec!["alpha/src/lib.rs".into(), "alpha/seed.sql".into()],
        ..Default::default()
    };
    let plan = select(&loaded.compiled, &changes).unwrap();
    let scope = RustScope::Packages(vec!["alpha".into()]);
    let mut scopes = [("bound".into(), scope.clone()), ("other".into(), scope)].into();
    let _ = with_unseen(
        &loaded,
        &candidates,
        &changes,
        (Rung::Test, None, super::Settle::ReadOnly),
        plan,
        &mut scopes,
    );
    assert!(!scopes.contains_key("bound"));
    assert!(scopes.contains_key("other"));
}

#[test]
fn resource_helpers_reach_all_resource_bindings_even_on_deletion() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join(".fastgate/resources")).unwrap();
    fs::write(root.join("fastgate.toml"), "").unwrap();
    fs::create_dir(root.join(".fastgate/boundaries")).unwrap();
    fs::write(
        root.join(".fastgate/boundaries/api.toml"),
        "paths=['src/**']\n[target.a]\nrunner='command'\ncommand=['true']\nresources=['one','two']",
    )
    .unwrap();
    for name in ["one", "two"] {
        fs::write(
            root.join(format!(".fastgate/resources/{name}.yaml")),
            "inputs: []\nstart: [{run: ['true']}]\nstop: []",
        )
        .unwrap();
    }
    let loaded = load(&LoadOptions::files_only(Find::File(
        root.join("fastgate.toml"),
    )))
    .unwrap();
    let moved =
        |path: &str| fastgate_run::verdict_cache::resource_changes(&loaded, &[path.to_owned()]);
    assert_eq!(moved(".fastgate/resources/scripts/deep/gone.sh").len(), 2);
    assert!(moved(".fastgate/resources/scripts-extra/gone.sh").is_empty());
}
