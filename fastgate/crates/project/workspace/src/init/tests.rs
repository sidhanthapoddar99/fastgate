//! Trees shaped like real projects, and the targets each gives.

mod languages;
mod links;
mod own_folder;
mod scripts;

use super::{Found, LeftOut, scan_with};
use crate::config::keys::target::Runner;
use crate::config::{Find, LoadOptions, Loaded, PROJECT_FILE, load};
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

/// What `files` give when every runner is built.
fn all_built(files: &[(&str, &str)]) -> Found {
    given(files, &|_| true)
}

/// What `files` give with the runners that `built` names. Each text must load as it is written.
fn given(files: &[(&str, &str)], built: &dyn Fn(Runner) -> bool) -> Found {
    let dir = tree(files);
    let found = scan_with(dir.path(), &names(files), built);
    if found
        .targets
        .iter()
        .all(|target| crate::config::runner_is_built(target.config.runner))
    {
        check(dir.path(), &found, files);
    }
    found
}

/// The written config loads, and its rules give no error and no warning on the tree.
fn check(root: &Path, found: &Found, files: &[(&str, &str)]) -> Loaded {
    let file = root.join(PROJECT_FILE);
    fs::write(&file, found.config()).expect("config");
    super::project_folder::make(root, &found.boundary_files()).expect("boundaries");
    let loaded = load(&LoadOptions::files_only(Find::File(file)));
    let loaded = loaded.unwrap_or_else(|faults| panic!("{}{faults:#?}", whole(found)));
    let said = crate::select::check_tree(&loaded.compiled, &names(files));
    assert!(
        loaded.warnings.is_empty() && said.is_empty(),
        "{}{said:#?}",
        whole(found)
    );
    loaded
}

/// Every written file, one after the other.
fn whole(found: &Found) -> String {
    let files = found.boundary_files();
    let texts = files.iter().map(|file| file.text.as_str());
    found.config() + &texts.collect::<String>()
}

/// The tables of the targets, in the targets' own order, without what their boundaries say.
fn targets(found: &Found) -> String {
    let files = found.boundary_files();
    let tables = files
        .iter()
        .flat_map(|file| file.text.split("\n\n").skip(1));
    let tables: Vec<_> = tables.map(str::trim_end).collect();
    let table = |target: &super::Target| {
        let header = format!("[target.{}]\n", target.name);
        let found = tables.iter().find(|table| table.starts_with(&header));
        found
            .copied()
            .unwrap_or_else(|| panic!("no {header} in {tables:?}"))
    };
    let all: Vec<_> = found.targets.iter().map(table).collect();
    all.join("\n")
}

fn left(found: &Found) -> Vec<String> {
    found.left_out.iter().map(LeftOut::line).collect()
}

const GO_TEST: &str = "package x\n";
const RUST_TEST: &str = "#[test]\nfn it() {}\n";

#[test]
fn a_tree_like_vite_keeps_its_own_script() {
    let found = all_built(&[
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
    assert_eq!(
        targets(&found),
        "[target.js]\nrunner = \"command\"\ncommand = [\"pnpm\", \"run\", \"test\"]"
    );
    assert_eq!(left(&found), [""; 0]);
}

#[test]
fn a_tree_like_ruff_gives_one_target_for_its_workspace() {
    let found = all_built(&[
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
    assert_eq!(targets(&found), "[target.rust]\nrunner = \"rust\"");
    assert_eq!(left(&found), [""; 0]);
}

#[test]
fn a_tree_like_prometheus_gives_its_modules_and_its_web_workspace() {
    let found = all_built(&[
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
    assert_eq!(
        targets(&found),
        r#"[target.go]
runner = "go"
[target.go-compliance]
runner = "go"
cwd = "compliance"
[target.js-web-ui]
runner = "command"
cwd = "web/ui"
command = ["pnpm", "run", "test"]"#
    );
    assert!(
        left(&found)[0].starts_with("web/ui/package.json: 2 `test` scripts below it"),
        "{:?}",
        left(&found)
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
        let found = all_built(&[("package.json", &manifest), ("yarn.lock", "")]);
        assert_eq!(
            targets(&found),
            "[target.js]\nrunner = \"command\"\ncommand = [\"yarn\", \"run\", \"test\"]",
            "{script}"
        );
    }
}

#[test]
fn a_runner_that_is_not_built_gives_the_projects_own_command_until_it_is() {
    let files = [
        ("pyproject.toml", "[tool.pytest.ini_options]\n"),
        ("uv.lock", ""),
        ("tests/test_a.py", ""),
        ("web/package.json", r#"{"scripts": {"test": "vitest run"}}"#),
        ("web/pnpm-lock.yaml", ""),
        ("native/CMakeLists.txt", "enable_testing()\n"),
    ];
    let found = given(&files, &|runner| {
        matches!(runner, Runner::Rust | Runner::Go)
    });
    assert_eq!(
        targets(&found),
        r#"[target.python]
runner = "command"
command = [".venv/bin/python", "-m", "pytest"]
[target.js-web]
runner = "command"
cwd = "web"
command = ["pnpm", "run", "test"]"#
    );
    assert!(
        left(&found)[0].contains("cannot run CTest"),
        "{:?}",
        left(&found)
    );

    let found = all_built(&files);
    assert_eq!(
        targets(&found),
        r#"[target.python]
runner = "pytest"
[target.js-web]
runner = "vitest"
cwd = "web"
[target.cmake-native]
runner = "cmake"
source = "native""#
    );
}

#[test]
fn the_list_the_loader_refuses_by_decides_what_is_written() {
    let test = ("test_a.py", "");
    let dir = tree(&[("pytest.ini", ""), test]);
    let found = super::scan(dir.path(), &names(&[("pytest.ini", ""), test]));
    let built = found.targets[0].config.runner == Runner::Pytest;
    assert_eq!(built, crate::config::runner_is_built(Runner::Pytest));

    let file = dir.path().join(PROJECT_FILE);
    for runner in [Runner::Pytest, Runner::Vitest, Runner::Cmake, Runner::Go] {
        let text = format!(
            "[boundary.app]\npaths=['**']\n[target.t]\nboundary='app'\nrunner = {:?}\n",
            runner.name()
        );
        crate::config::migrate::write_test_project(&file, text).expect("config");
        let loads = load(&LoadOptions::files_only(Find::File(file.clone()))).is_ok();
        assert_eq!(
            loads,
            crate::config::runner_is_built(runner),
            "{}",
            runner.name()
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
        let found = all_built(&files);
        assert_eq!(
            (found.targets.len(), found.left_out.len()),
            (0, 0),
            "{data}"
        );
    }
    assert_eq!(
        all_built(&[
            ("fixture/go.mod", "module x\n"),
            ("fixture/a_test.go", GO_TEST)
        ])
        .targets
        .len(),
        1
    );
}

#[test]
fn a_manifest_that_cannot_be_read_is_named_and_hides_no_other() {
    let found = all_built(&[
        ("go.mod", "module x\n"),
        ("a_test.go", GO_TEST),
        ("web/package.json", "{bad"),
        ("{{name}}/pyproject.toml", "[project\n"),
    ]);
    assert_eq!(targets(&found), "[target.go]\nrunner = \"go\"");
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
    let found = all_built(&[("a\n[target.evil]/package.json", "{bad")]);
    assert_eq!(left(&found).len(), 1);
    assert!(
        found
            .config()
            .lines()
            .all(|line| !line.starts_with("[target.evil]")),
        "{}",
        found.config()
    );
}

/// Every written config says that docs do not count, once, for every boundary.
#[test]
fn the_written_config_excludes_docs_for_every_boundary() {
    let files = [
        ("Cargo.toml", "[package]\nname='x'\n"),
        ("src/lib.rs", RUST_TEST),
    ];
    let found = all_built(&files);
    let text = found.config();
    assert!(
        text.contains("\n[boundaries]\ndocs = \"exclude\"\n"),
        "{text}"
    );
    let dir = tree(&files);
    let loaded = check(dir.path(), &found, &files);
    let docs = loaded.project.boundaries.docs.as_ref().map(|d| d.value);
    assert_eq!(docs, Some(crate::config::keys::boundaries::Docs::Exclude));
}
