//! What an edit in one target's folder reaches.

use super::{GO_TEST, RUST_TEST, all_built, check, given, targets, tree};
use crate::select::{Changes, select};

#[test]
fn a_dependency_through_a_package_without_tests_is_followed() {
    let found = all_built(&[
        (
            "a/package.json",
            r#"{"name": "a", "dependencies": {"b": "*"}, "scripts": {"test": "jest"}}"#,
        ),
        (
            "b/package.json",
            r#"{"name": "b", "devDependencies": {"c-lib": "file:../c"}}"#,
        ),
        (
            "c/package.json",
            r#"{"name": "c", "scripts": {"test": "jest"}}"#,
        ),
    ]);
    let c = targets(&found);
    assert!(
        super::whole(&found).contains("uses = [\"scope-js-c\"]"),
        "{c}"
    );
}

#[test]
fn each_language_links_by_its_own_manifest() {
    let found = all_built(&[
        ("go.mod", "module x\nreplace x/lib => ./lib\n"),
        ("a_test.go", GO_TEST),
        ("lib/go.mod", "module x/lib\n"),
        ("lib/a_test.go", GO_TEST),
        ("core/Cargo.toml", "[package]\nname = 'core'\n"),
        ("core/Cargo.lock", ""),
        ("core/src/lib.rs", RUST_TEST),
        (
            "app/Cargo.toml",
            "[package]\nname = 'app'\n[target.'cfg(unix)'.dependencies]\ncore = { path = '../core' }\n",
        ),
        ("app/Cargo.lock", ""),
        ("app/src/lib.rs", RUST_TEST),
        (
            "sdk/pyproject.toml",
            "[project]\nname = 'My_SDK'\n[tool.pytest]\n",
        ),
        ("sdk/test_a.py", ""),
        (
            "api/pyproject.toml",
            "[project]\nname = 'api'\ndependencies = ['my-sdk>=1']\n[tool.pytest]\n",
        ),
        ("api/test_a.py", ""),
    ]);
    let uses = |name: &str| {
        found
            .lanes
            .iter()
            .find(|lane| lane.name == format!("scope-{name}"))
            .unwrap()
            .uses
            .iter()
            .cloned()
            .collect::<Vec<_>>()
    };
    assert_eq!(uses("go"), ["scope-go-lib"]);
    assert_eq!(uses("rust-app"), ["scope-rust-core"]);
    assert_eq!(uses("python-api"), ["scope-python-sdk"]);
    assert!(uses("rust-core").is_empty());
}

#[test]
fn overlapping_boundaries_share_a_folder() {
    let files = [
        ("go.mod", "module x\n"),
        ("a_test.go", GO_TEST),
        ("web/go.mod", "module web\n"),
        ("web/a_test.go", GO_TEST),
        ("web/package.json", r#"{"scripts": {"test": "mocha"}}"#),
        ("tool/go.mod", "module tool\n"),
        ("tool/a_test.go", GO_TEST),
    ];
    let found = all_built(&files);
    let owners: Vec<_> = found
        .targets
        .iter()
        .filter(|target| target.at() == "web" && target.config.boundary.is_some())
        .map(|t| t.name.as_str())
        .collect();
    assert_eq!(owners.len(), 2);
}

#[test]
fn an_edit_selects_its_boundary_even_at_the_root() {
    let files = [
        ("go.mod", "module x\n"),
        ("a_test.go", GO_TEST),
        ("tool/go.mod", "module tool\n"),
        ("tool/a_test.go", GO_TEST),
    ];
    let found = given(&files, &|_| true);
    let dir = tree(&files);
    let loaded = check(dir.path(), &found, &files);
    let run = |path: &str| -> Vec<String> {
        let changes = Changes {
            paths: vec![path.into()],
            ..Changes::default()
        };
        let plan = select(&loaded.compiled, &changes).expect("a plan");
        plan.run.into_iter().map(|target| target.name).collect()
    };
    assert_eq!(run("tool/a_test.go"), ["go-tool"]);
    assert_eq!(run("a_test.go"), ["go"]);
    assert!(run("README.md").is_empty());
}

#[test]
fn a_single_target_has_its_own_boundary() {
    let found = all_built(&[
        ("tool/go.mod", "module tool\n"),
        ("tool/a_test.go", GO_TEST),
    ]);
    assert!(super::whole(&found).contains("paths = [\"tool/**\"]"));
    assert_eq!(
        targets(&found),
        "[target.go-tool]\nrunner = \"go\"\ncwd = \"tool\""
    );
}

#[test]
fn a_folder_with_sources_of_a_target_above_it_belongs_to_both() {
    let owns = |file: &str, root: (&str, &str), test: &str| {
        let found = all_built(&[
            root,
            (test, GO_TEST),
            ("web/package.json", r#"{"scripts": {"test": "jest"}}"#),
            (file, ""),
            ("web/gen/go.mod", "module gen\n"),
        ]);
        assert_eq!(found.targets.len(), 2);
        let shared = found
            .lanes
            .iter()
            .filter(|lane| lane.paths.contains("web/**"))
            .count();
        shared == 1
    };
    let go = ("go.mod", "module x\n");
    let python = ("pytest.ini", "");
    let js = ("package.json", r#"{"scripts": {"test": "jest"}}"#);
    assert!(owns("web/a.ts", go, "a_test.go"));
    assert!(!owns("web/server.go", go, "a_test.go"));
    // A module of its own is no part of the one above it.
    assert!(owns("web/gen/main.go", go, "a_test.go"));
    assert!(owns("web/a.ts", python, "test_a.py"));
    assert!(!owns("web/serve.py", python, "test_a.py"));
    // Jest at the root looks for tests in every folder below it.
    assert!(!owns("web/a.ts", js, "a.ts"));
}
