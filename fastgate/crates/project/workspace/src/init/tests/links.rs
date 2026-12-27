//! Which files each boundary has, and which others it uses.

use super::{GO_TEST, RUST_TEST, boundaries, checked, given, names, parts, tree};
use crate::config::form::keys::boundary::Boundary;
use crate::config::form::testing::read;
use crate::init::Found;
use crate::select::{Changes, select};

/// The boundary of the part `name`, as it is written.
fn of(found: &Found, name: &str) -> Boundary {
    let mut parts = found.parts.iter().zip(&found.boundaries);
    let part = parts.find(|(part, _)| part.name == name);
    read(&part.expect("a part of this name").1.text)
}

#[test]
fn a_dependency_through_a_package_without_tests_is_followed() {
    let found = given(&[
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
    let uses = of(&found, "a").uses;
    assert_eq!((uses.len(), uses[0].value.as_str()), (1, "c"));
}

#[test]
fn each_language_links_by_its_own_manifest() {
    let found = given(&[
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
    let uses = |name: &str| format!("{:?}", of(&found, name).uses);
    assert!(uses("go").contains("\"lib\""), "{}", uses("go"));
    assert!(uses("app").contains("\"core\""), "{}", uses("app"));
    assert!(uses("api").contains("\"sdk\""), "{}", uses("api"));
    assert!(!uses("core").contains("app"), "{}", uses("core"));
}

#[test]
fn a_folder_with_two_languages_is_in_both_boundaries() {
    let found = given(&[
        ("go.mod", "module x\n"),
        ("a_test.go", GO_TEST),
        ("web/go.mod", "module web\n"),
        ("web/a_test.go", GO_TEST),
        ("web/package.json", r#"{"scripts": {"test": "mocha"}}"#),
        ("tool/go.mod", "module tool\n"),
        ("tool/a_test.go", GO_TEST),
    ]);
    assert_eq!(parts(&found), ["go", "tool", "web", "web-javascript"]);
    let want = "\
== web
paths: [web/**]
language: go
== web-javascript
paths: [web/**]
language: javascript
";
    assert!(boundaries(&found).contains(want), "{}", boundaries(&found));
}

#[test]
fn an_edit_selects_its_boundary_even_at_the_root() {
    let files = [
        ("go.mod", "module x\n"),
        ("a_test.go", GO_TEST),
        ("tool/go.mod", "module tool\n"),
        ("tool/a_test.go", GO_TEST),
    ];
    let dir = tree(&files);
    let found = crate::init::scan(dir.path(), &names(&files));
    let loaded = checked(dir.path(), &found, &files);
    let run = |path: &str| -> Vec<String> {
        let changes = Changes {
            paths: vec![path.into()],
            ..Changes::default()
        };
        let plan = select(&loaded.compiled, &changes).expect("a plan");
        plan.run.into_iter().map(|target| target.name).collect()
    };
    assert_eq!(run("tool/a_test.go"), ["tool.unit"]);
    assert_eq!(run("a_test.go"), ["go.unit"]);
    assert!(run("README.md").is_empty());
}

#[test]
fn a_folder_with_sources_of_a_target_above_it_belongs_to_both() {
    let owns = |file: &str, root: (&str, &str), test: &str| {
        let found = given(&[
            root,
            (test, GO_TEST),
            ("web/package.json", r#"{"scripts": {"test": "jest"}}"#),
            (file, ""),
            ("web/gen/go.mod", "module gen\n"),
        ]);
        let nested = usize::from(file == "web/gen/main.go");
        assert_eq!(found.parts.len(), 2 + nested);
        let top = found.parts.iter().find(|p| p.source == root.0).unwrap();
        let paths = of(&found, &top.name).paths;
        !paths.iter().any(|path| path.value.starts_with("web/"))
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
