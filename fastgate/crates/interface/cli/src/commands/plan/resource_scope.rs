use super::*;
use fastgate_workspace::config::{Find, LoadOptions, RustScope, load, test_project};
use std::fs;

#[test]
fn a_service_widens_only_the_rust_group_that_uses_it() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fastgate_base::test_git::git(root, &["init", "-q"]);
    fs::create_dir_all(root.join("alpha/src")).unwrap();
    for (file, text) in [
        ("Cargo.toml", "[workspace]\nmembers = ['alpha']\n"),
        (
            "alpha/Cargo.toml",
            "[package]\nname = 'alpha'\nversion = '0.1.0'\nedition = '2024'\n",
        ),
        ("alpha/src/lib.rs", ""),
    ] {
        fs::write(root.join(file), text).unwrap();
    }
    test_project::write(
        root,
        &[
            (
                "resources/seed.yaml",
                "services:\n  main: { run: ['true'], cleanup: ['true'], reads: [alpha/seed.sql] }\n",
            ),
            (
                "boundaries/api.yaml",
                "language: rust\npaths: ['**/*.rs', '**/Cargo.toml']\n\
                 test:\n  bound: { resources: [seed] }\n  other: {}\n",
            ),
        ],
    );
    let loaded = load(&LoadOptions::files_only(Find::Upward(root.to_owned()))).unwrap();
    let repo = fastgate_workspace::git::Repo::open(root).unwrap();
    let candidates = selection::unseen::Candidates::new(&repo, &[]);
    let changes = Changes {
        paths: vec!["alpha/src/lib.rs".into(), "alpha/seed.sql".into()],
        ..Default::default()
    };
    let plan = select(&loaded.compiled, &changes).unwrap();
    let scope = RustScope::Packages(vec!["alpha".into()]);
    let mut scopes = ["api.bound", "api.other"]
        .map(|name| (name.to_owned(), scope.clone()))
        .into();
    let _ = with_unseen(
        &loaded,
        &candidates,
        &changes,
        (Rung::Test, None, Sight::ReadOnly),
        plan,
        &mut scopes,
    );
    assert!(!scopes.contains_key("api.bound"));
    assert!(scopes.contains_key("api.other"));
}

#[test]
fn a_script_reaches_each_service_that_names_it_even_on_deletion() {
    let dir = tempfile::tempdir().unwrap();
    let service = "services:\n  main: { run: [sh, .fastgate/scripts/gone.sh], cleanup: ['true'], reads: [] }\n";
    test_project::write(
        dir.path(),
        &[
            ("resources/one.yaml", service),
            ("resources/two.yaml", service),
            (
                "boundaries/api.yaml",
                "paths: ['src/**']\n\
                 custom:\n  a: { type: test, run: ['true'], reads: [], resources: [one, two] }\n",
            ),
        ],
    );
    let find = Find::Upward(dir.path().to_owned());
    let loaded = load(&LoadOptions::files_only(find)).unwrap();
    let moved =
        |path: &str| fastgate_run::verdict_cache::resource_changes(&loaded, &[path.to_owned()]);
    assert_eq!(moved(".fastgate/scripts/gone.sh").len(), 2);
    assert!(moved(".fastgate/scripts/gone.sh.old").is_empty());
}
