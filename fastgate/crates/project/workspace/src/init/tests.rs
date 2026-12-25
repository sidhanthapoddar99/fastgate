//! Trees shaped like real projects, and the config each gives.

mod languages;
mod links;
mod own_folder;
mod parts;
mod scripts;
mod untold;

use super::{Found, LeftOut, scan};
use crate::config::form::keys::boundary::Boundary;
use crate::config::form::keys::project::Project;
use crate::config::form::testing::read;
use crate::config::{Find, LoadOptions, Loaded, load};
use fastgate_base::config_files::PROJECT;
use std::fs;
use std::path::Path;

/// A folder that holds `files`, as paths and contents.
fn tree(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("temp");
    for (path, text) in files {
        let path = dir.path().join(path);
        fs::create_dir_all(path.parent().expect("a folder")).expect("folder");
        fs::write(path, text).expect("file");
    }
    dir
}

fn names(files: &[(&str, &str)]) -> Vec<String> {
    files.iter().map(|(path, _)| (*path).to_owned()).collect()
}

/// What `files` give. Every written file must read back as its own type, and the whole must load.
fn given(files: &[(&str, &str)]) -> Found {
    let dir = tree(files);
    let found = scan(dir.path(), &names(files));
    read::<Project>(&found.project);
    for file in &found.boundaries {
        read::<Boundary>(&file.text);
    }
    if !found.parts.is_empty() {
        checked(dir.path(), &found, files);
    }
    found
}

/// The written config loads, and it gives no error and no warning on the tree.
fn checked(root: &Path, found: &Found, files: &[(&str, &str)]) -> Loaded {
    let main = root.join(PROJECT);
    super::project_folder::make(root, &found.boundaries).expect("boundaries");
    fs::write(&main, &found.project).expect("config");
    let loaded = load(&LoadOptions::files_only(Find::File(main)));
    let all = || found.project.clone() + &boundaries(found);
    let loaded = loaded.unwrap_or_else(|faults| panic!("{}{faults:#?}", all()));
    let said = crate::select::check_tree(&loaded.compiled, &names(files), &|_, _| false);
    assert!(
        loaded.warnings.is_empty() && said.is_empty(),
        "{}{:#?}{said:#?}",
        all(),
        loaded.warnings
    );
    loaded
}

/// The names of every check that the config has.
fn checks(loaded: &Loaded) -> Vec<&str> {
    loaded.project.target.keys().map(String::as_str).collect()
}

/// The files of the boundaries one after the other, each below a line with its name.
fn boundaries(found: &Found) -> String {
    let parts = found.parts.iter().zip(&found.boundaries);
    let texts = parts.map(|(part, file)| {
        assert_eq!(
            file.path,
            format!(".fastgate/boundaries/{}.yaml", part.name)
        );
        format!("== {}\n{}", part.name, file.text)
    });
    texts.collect()
}

/// The names of the parts, in the order found.
fn parts(found: &Found) -> Vec<&str> {
    found.parts.iter().map(|part| part.name.as_str()).collect()
}

fn left(found: &Found) -> Vec<String> {
    found.left_out.iter().map(LeftOut::line).collect()
}

const GO_TEST: &str = "package x\n";
const RUST_TEST: &str = "#[test]\nfn it() {}\n";

#[test]
fn a_tree_like_vite_keeps_its_own_script() {
    let found = given(&[
        (
            "package.json",
            r#"{"scripts": {"test": "pnpm test-unit && pnpm test-e2e", "test-unit": "vitest run"}}"#,
        ),
        ("pnpm-lock.yaml", ""),
        ("pnpm-workspace.yaml", "packages:\n  - 'packages/*'\n"),
        ("vitest.config.ts", ""),
        (
            "packages/vite/package.json",
            r#"{"name": "vite", "scripts": {"build": "tsdown"}}"#,
        ),
        (
            "packages/vite/__tests__/fixtures/a/package.json",
            r#"{"scripts": {"test": "vitest"}}"#,
        ),
    ]);
    let want = "\
== typescript
paths: [\"**\"]
language: typescript
test: false  # the project's own command below runs them

custom:
  test:
    type: test
    run: [pnpm, run, test]
    reads: []  # more files that the tests read, outside of paths
";
    assert_eq!(boundaries(&found), want);
    assert_eq!(left(&found), [""; 0]);
}

#[test]
fn a_tree_like_ruff_gives_one_boundary_for_its_workspace() {
    let found = given(&[
        ("Cargo.toml", "[workspace]\nmembers = ['crates/*']\n"),
        ("Cargo.lock", ""),
        (
            "crates/ruff/Cargo.toml",
            "[package]\nname = 'ruff'\n[dependencies]\ncache = { path = '../cache' }\n",
        ),
        ("crates/ruff/src/lib.rs", RUST_TEST),
        ("crates/cache/Cargo.toml", "[package]\nname = 'cache'\n"),
        (
            "crates/ruff/resources/test/project/pyproject.toml",
            "[tool.ruff]\n",
        ),
        (
            "pyproject.toml",
            "[project]\nname = 'ruff'\n[dependency-groups]\ndev = ['pytest-mock', 'prek==0.5.9']\n",
        ),
        ("python/helper/test_helper.py", ""),
    ]);
    let want = "== rust\npaths: [\"**\"]\nlanguage: rust\n";
    assert_eq!(boundaries(&found), want);
    assert_eq!(left(&found), [""; 0]);
}

#[test]
fn a_tree_like_prometheus_gives_its_modules_and_its_web_workspace() {
    let found = given(&[
        ("go.mod", "module example.com/prom\n"),
        ("main_test.go", GO_TEST),
        ("tsdb/db_test.go", GO_TEST),
        ("compliance/go.mod", "module example.com/prom/compliance\n"),
        ("compliance/main_test.go", GO_TEST),
        ("internal/tools/go.mod", "module example.com/prom/tools\n"),
        (
            "web/ui/package.json",
            r#"{"workspaces": ["app"], "scripts": {"test": "pnpm -r run test"}}"#,
        ),
        ("web/ui/pnpm-lock.yaml", ""),
        (
            "web/ui/app/package.json",
            r#"{"scripts": {"test": "vitest"}}"#,
        ),
        (
            "web/ui/old/package.json",
            r#"{"scripts": {"test": "react-app-rewired test"}}"#,
        ),
    ]);
    let want = "\
== go
paths: [\"*\", internal/**, tsdb/**]
language: go
root: .
== compliance
paths: [compliance/**]
language: go
== web-ui
paths: [web/ui/**]
language: javascript

custom:
  test:
    type: test
    root: web/ui
    run: [pnpm, run, test]
    reads: []  # more files that the tests read, outside of paths
";
    assert_eq!(boundaries(&found), want);
    let left = left(&found);
    assert!(
        left[0].starts_with("web/ui/package.json: 2 `test` scripts below it"),
        "{left:?}"
    );
}

#[test]
fn a_build_before_the_tests_keeps_the_projects_own_command() {
    for script in [
        r#""build": "node scripts/build.js", "test": "yarn build && jest""#,
        r#""pretest": "node scripts/build.js", "test": "jest""#,
        r#""posttest": "node scripts/smoke.js", "test": "jest""#,
        // Without `--noEmit` this writes the files that the tests read.
        r#""test": "tsc && jest""#,
    ] {
        let manifest = format!(r#"{{"scripts": {{{script}}}}}"#);
        let found = given(&[("package.json", &manifest), ("yarn.lock", "")]);
        let text = boundaries(&found);
        assert!(
            text.contains("    run: [yarn, run, test]\n"),
            "{script}{text}"
        );
    }
}

#[test]
fn a_manifest_of_test_data_is_no_project() {
    for data in [
        "fixtures",
        "__fixtures__",
        "testdata",
        "test-data",
        "vendor",
        "third_party",
    ] {
        let files = [
            (format!("a/{data}/b/go.mod"), "module x\n"),
            (format!("a/{data}/b/x_test.go"), GO_TEST),
            (format!("{data}/package.json"), "not json"),
        ];
        let files: Vec<_> = files
            .iter()
            .map(|(path, text)| (path.as_str(), *text))
            .collect();
        let found = given(&files);
        assert_eq!((found.parts.len(), found.left_out.len()), (0, 0), "{data}");
    }
    let one = given(&[
        ("fixture/go.mod", "module x\n"),
        ("fixture/a_test.go", GO_TEST),
    ]);
    assert_eq!(parts(&one), ["fixture"]);
}

#[test]
fn a_manifest_that_cannot_be_read_is_named_and_hides_no_other() {
    let found = given(&[
        ("go.mod", "module x\n"),
        ("a_test.go", GO_TEST),
        ("web/package.json", "{bad"),
        ("{{name}}/pyproject.toml", "[project\n"),
    ]);
    assert_eq!(parts(&found), ["go"]);
    let left = left(&found);
    assert!(
        left[0].starts_with("{{name}}/pyproject.toml: is not valid TOML"),
        "{left:?}"
    );
    assert!(
        left[1].starts_with("web/package.json: is not valid JSON"),
        "{left:?}"
    );
}

#[test]
fn a_name_from_the_project_never_ends_a_comment() {
    let found = given(&[("a\nstrict: true/package.json", "{bad")]);
    assert_eq!(left(&found).len(), 1);
    let mut lines = found.project.lines();
    assert!(
        lines.all(|line| !line.starts_with("strict")),
        "{}",
        found.project
    );
}

/// A kind of check that the project has no tool for must not stop its gate, and one that it has a
/// tool for must not be waived.
#[test]
fn the_gate_goes_without_the_checks_that_no_tool_makes() {
    let go = [("go.mod", "module x\n"), ("a_test.go", GO_TEST)];
    let without = |more: &[(&str, &str)]| {
        let found = given(&[&go, more].concat());
        let read: Project = read(&found.project);
        let words = read.gate.without.into_iter().map(|word| word.value);
        format!("{:?}", words.collect::<Vec<_>>())
    };
    assert_eq!(without(&[]), "[Lint, Typecheck]");
    let ruff = [
        ("api/pyproject.toml", "[project]\ndependencies = ['ruff']\n"),
        ("api/a.py", ""),
    ];
    assert_eq!(without(&ruff), "[Typecheck]");
    let rust = [
        ("core/Cargo.toml", "[package]\nname = 'core'\n"),
        ("core/src/lib.rs", ""),
    ];
    assert_eq!(without(&rust), "[]");
}
