//! What `fastgate init` writes for one small project of each language works at once: `fastgate run`
//! runs its tests, a second run has nothing left to do, and `fastgate gate` passes after an edit.

use super::fresh;
use crate::common::{LIGHT_JOBS, Sample, code, commit, fixture, go_seed, stderr, write};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// One project before it has a config.
struct Fresh<'a> {
    sample: Sample,
    env: Vec<(&'a str, &'a str)>,
    files: &'a [(&'a str, &'a str)],
    /// A source file with one more line.
    edit: (&'a str, &'a str),
}

impl Fresh<'_> {
    /// `check` is the name of the check that runs the project's one test.
    fn works(&self, check: &str) {
        let root = self.sample.dir.path();
        for (path, text) in self.files {
            write(root, path, text);
        }
        commit(root, "a project");
        let out = self.sample.run(&["init"]);
        assert_eq!(code(&out), 0, "{}", stderr(&out));
        commit(root, "its config");

        let first = self.passes("run");
        assert_eq!(states(&first), [(check, "fresh")]);
        assert_eq!(first["cases"]["passed"], 1, "{first:#}");
        assert_eq!(states(&self.passes("run")), [(check, "reused")]);
        write(root, self.edit.0, self.edit.1);
        let gate = self.passes("gate");
        let tests = rungs(&gate).find(|rung| rung["name"] == "test");
        let tests = &tests.expect("the tests of the gate")["details"];
        assert_eq!(states(tests), [(check, "fresh")]);
    }

    fn passes(&self, command: &str) -> Value {
        let mut run = self.sample.kept_command();
        run.args([command, "--json"]).envs(self.env.iter().copied());
        let out = run.output().expect("fastgate runs");
        let doc: Value = serde_json::from_slice(&out.stdout).expect("a document");
        let parts = rungs(&doc).map(|rung| &rung["details"]);
        let why: Vec<_> = parts.chain([&doc]).map(|one| &one["diagnostics"]).collect();
        assert_eq!(code(&out), 0, "{command}: {why:#?}");
        doc
    }
}

/// The parts of a gate; none for a run.
fn rungs(doc: &Value) -> impl Iterator<Item = &Value> {
    doc["rungs"].as_array().into_iter().flatten()
}

/// Each check that ran or was reused, and which of the two.
fn states(doc: &Value) -> Vec<(&str, &str)> {
    let rows = doc["targets"].as_array().into_iter().flatten();
    rows.map(|row| {
        let name = row["name"].as_str();
        let state = row["cache"]["state"].as_str();
        (name.unwrap_or_default(), state.unwrap_or_default())
    })
    .collect()
}

/// A fresh project, with memory for a build and a case of any language.
fn new<'a>(sample: Sample, files: &'a [(&'a str, &'a str)], edit: (&'a str, &'a str)) -> Fresh<'a> {
    Fresh {
        sample,
        env: vec![(LIGHT_JOBS.0, "6144")],
        files,
        edit,
    }
}

#[test]
fn a_rust_project_works_at_once() {
    let sample = fresh();
    fixture::lock(sample.dir.path(), "shop");
    let files = [
        (
            "Cargo.toml",
            "[package]\nname = \"shop\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        ),
        (".gitignore", "/target\n"),
        (
            "src/lib.rs",
            "#[test]\nfn it_adds() {\n    assert_eq!(1 + 1, 2);\n}\n",
        ),
    ];
    let edit = (
        "src/lib.rs",
        "// Sums.\n#[test]\nfn it_adds() {\n    assert_eq!(1 + 1, 2);\n}\n",
    );
    new(sample, &files, edit).works("rust.unit");
}

/// `cargo new` makes no test, and `fastgate run` alone would have nothing to do.
#[test]
fn a_project_without_a_test_is_told_what_to_run_first() {
    let sample = fresh();
    let root = sample.dir.path();
    fixture::lock(root, "app");
    let manifest = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n";
    write(root, "Cargo.toml", manifest);
    write(root, "src/main.rs", "fn main() {}\n");
    commit(root, "a project");
    let (doc, out) = sample.json(&["init"]);
    assert_eq!(code(&out), 0, "{doc:#}");
    let hints = doc["hints"].as_array().expect("hints");
    let said = |hint: &Value| {
        hint.as_str()
            .is_some_and(|hint| hint.contains("no check here runs tests"))
    };
    assert!(hints.iter().any(said), "{hints:?}");

    let next = doc["next"].as_array().and_then(|all| all.last());
    assert_eq!(next.expect("a next step"), "fastgate gate --all");
    commit(root, "its config");
    let mut gate = sample.kept_command();
    gate.args(["gate", "--all", "--json"])
        .env(LIGHT_JOBS.0, "6144");
    let gate = gate.output().expect("fastgate runs").stdout;
    let gate: Value = serde_json::from_slice(&gate).expect("a document");
    let states = rungs(&gate).map(|rung| (rung["name"].as_str(), rung["status"].as_str()));
    let states: Vec<_> = states.collect();
    assert!(
        states.contains(&(Some("lint"), Some("passed"))),
        "{states:?}"
    );
}

/// A fresh Rust project without `Cargo.lock` is told to generate it before running fastgate.
#[test]
fn a_rust_project_without_cargo_lock_is_told_to_generate_it() {
    let sample = fresh();
    let root = sample.dir.path();
    let manifest = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n";
    write(root, "Cargo.toml", manifest);
    write(
        root,
        "src/lib.rs",
        "#[test]\nfn it_works() { assert_eq!(2 + 2, 4); }\n",
    );
    commit(root, "a new rust project without Cargo.lock");
    let (doc, out) = sample.json(&["init"]);
    assert_eq!(code(&out), 0, "{doc:#}");
    let next: Vec<&str> = doc["next"]
        .as_array()
        .expect("next")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let lock_step = next
        .iter()
        .position(|step| *step == "cargo generate-lockfile")
        .unwrap_or_else(|| panic!("expected cargo generate-lockfile in next: {next:?}"));
    let run = next
        .iter()
        .position(|step| *step == "fastgate run")
        .unwrap_or_else(|| panic!("expected fastgate run in next: {next:?}"));
    assert!(
        lock_step < run,
        "generate-lockfile must come before run: {next:?}"
    );
}

#[test]
fn a_go_project_works_at_once() {
    let sample = go_seed::sample();
    super::without_config(&sample);
    go_seed::fill_project(&sample);
    let test = "package shop\n\nimport \"testing\"\n\nfunc TestSum(t *testing.T) {}\n";
    let more = format!("{test}\nfunc TestMore(t *testing.T) {{}}\n");
    let files = [
        ("go.mod", "module example.test/shop\n\ngo 1.24\n"),
        ("shop_test.go", test),
    ];
    let mut project = new(sample, &files, ("shop_test.go", &more));
    project.env.push(("GOTOOLCHAIN", "local"));
    project.works("go.unit");
}

#[test]
fn a_c_project_works_at_once() {
    let installed = |tool: &str| {
        let version = std::process::Command::new(tool).arg("--version").output();
        version.is_ok_and(|out| out.status.success())
    };
    if !["cmake", "ctest", "cc"].iter().all(|tool| installed(tool)) {
        eprintln!("ignored: CMake or a compiler is not installed here");
        return;
    }
    let lists = "cmake_minimum_required(VERSION 3.15)\nproject(shop C)\nenable_testing()\n\
                 add_executable(sum sum.c)\nadd_test(NAME sum COMMAND sum)\n";
    let files = [
        ("CMakeLists.txt", lists),
        ("sum.c", "int main(void) { return 0; }\n"),
    ];
    let edit = ("sum.c", "/* Sums. */\nint main(void) { return 0; }\n");
    new(fresh(), &files, edit).works("c.unit");
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_python_project_works_at_once() {
    let python = PathBuf::from(std::env::var_os("FG_PYTEST_PYTHON").expect("a Python"));
    let environment = python
        .parent()
        .and_then(Path::parent)
        .expect("its environment");
    let sample = fresh();
    std::os::unix::fs::symlink(environment, sample.dir.path().join(".venv")).unwrap();
    let files = [
        (".gitignore", ".venv\n__pycache__/\n"),
        (
            "pyproject.toml",
            "[project]\nname = \"shop\"\nversion = \"0.1.0\"\n\n[tool.pytest.ini_options]\n",
        ),
        ("test_shop.py", "def test_sum():\n    assert 1 + 1 == 2\n"),
    ];
    let edit = (
        "test_shop.py",
        "# Sums.\ndef test_sum():\n    assert 1 + 1 == 2\n",
    );
    new(sample, &files, edit).works("python.unit");
}

#[test]
#[ignore = "requires node and FG_WEB_VITEST, a node_modules folder with Vitest 3 or newer"]
fn a_javascript_project_works_at_once() {
    let sample = fresh();
    let modules = std::env::var_os("FG_WEB_VITEST").expect("the packages");
    let mut copy = std::process::Command::new("cp");
    copy.arg("-a")
        .arg(modules)
        .arg(sample.dir.path().join("node_modules"));
    assert!(copy.status().expect("cp").success());
    let manifest = r#"{"private": true, "scripts": {"test": "vitest run"}, "devDependencies": {"vitest": "*"}}"#;
    let test =
        "import { expect, test } from 'vitest';\ntest('sum', () => { expect(1 + 1).toBe(2); });\n";
    let more = format!("// Sums.\n{test}");
    let files = [
        (".gitignore", "node_modules\n"),
        ("package.json", manifest),
        ("sum.test.js", test),
    ];
    new(sample, &files, ("sum.test.js", &more)).works("javascript.unit");
}

/// The project's own command runs as it is, and a second run keeps its pass.
#[test]
fn a_test_command_that_init_cannot_take_apart_works_at_once() {
    let manifest = r#"{"private": true, "scripts": {"test": "true && true"}}"#;
    let files = [
        ("package.json", manifest),
        ("sum.js", "export const sum = 2;\n"),
    ];
    let edit = ("sum.js", "export const sum = 3;\n");
    new(fresh(), &files, edit).works("javascript.test");
}
