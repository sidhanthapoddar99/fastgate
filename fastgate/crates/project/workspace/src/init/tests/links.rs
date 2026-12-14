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
        c.ends_with("owns = [\"c/**\"]\nreaches = [\"js-a\"]"),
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
    let reaches = |name: &str| -> Vec<String> {
        let target = found
            .targets
            .iter()
            .find(|target| target.name == name)
            .expect(name);
        target
            .config
            .reaches
            .iter()
            .map(|name| name.value.clone())
            .collect()
    };
    assert_eq!(reaches("go-lib"), ["go"]);
    assert_eq!(reaches("rust-core"), ["rust-app"]);
    assert_eq!(reaches("python-sdk"), ["python-api"]);
    assert_eq!(reaches("rust-app"), [""; 0]);
}

#[test]
fn two_targets_in_one_folder_share_it_and_neither_owns_it() {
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
        .filter(|target| target.config.owns.is_some())
        .map(|t| t.name.as_str())
        .collect();
    assert_eq!(owners, ["go-tool"]);
}

#[test]
fn an_edit_selects_its_owner_and_a_root_file_selects_every_target() {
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
            outside: Vec::new(),
        };
        let plan = select(&loaded.compiled, &changes).expect("a plan");
        plan.run.into_iter().map(|target| target.name).collect()
    };
    assert_eq!(run("tool/a_test.go"), ["go-tool"]);
    assert_eq!(run("a_test.go"), ["go", "go-tool"]);
}

#[test]
fn a_single_target_owns_nothing() {
    let found = all_built(&[
        ("tool/go.mod", "module tool\n"),
        ("tool/a_test.go", GO_TEST),
    ]);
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
        found
            .targets
            .iter()
            .any(|target| target.config.owns.is_some())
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
