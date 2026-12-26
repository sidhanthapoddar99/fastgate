//! The settings of a test tool that lie above its tests: the gate asks for the tests by the same
//! answer that their keys count.

use super::Project;
use crate::limits::RUN_MEMORY;
use std::path::Path;

const VITEST: &str = "import { it } from './shared.mjs';\n\
                      export default { test: { setupFiles: ['./set-up.mjs'] } };\n";
const PACKAGE: &str = "{\"name\": \"p\", \"devDependencies\": {\"vitest\": \"*\"}}\n";
const RUST: &str = "[package]\nname = 'app'\nversion = '0.1.0'\nedition = '2024'\n";

fn boundary(language: &str, paths: &str) -> String {
    format!(
        "language: {language}\npaths: [{paths}]\nlint: false\nformat: false\ntypecheck: false\n"
    )
}

/// Tests of each language, each in a folder below the main one.
fn project() -> Project {
    let groups = [
        ("c", "c", "native/c/**"),
        ("cs", "csharp", "cs/**"),
        ("go", "go", "go/**"),
        ("py", "python", "apps/*/tests/**"),
        ("rust", "rust", "rust/**"),
        ("web", "javascript", "web/**"),
    ];
    let groups = groups.map(|(name, language, paths)| {
        let file = format!(".fastgate/boundaries/{name}.yaml");
        (file, boundary(language, paths))
    });
    let mut files = vec![
        (".fastgate/fastgate.yaml", ""),
        ("apps/a/code.py", ""),
        ("apps/a/tests/test_a.py", "def test_a(): pass\n"),
        ("conftest.py", ""),
        ("CMakeLists.txt", "project(m C)\n"),
        ("native/c/a.c", ""),
        ("cs/A.csproj", "<Project/>\n"),
        ("Directory.Build.props", "<Project/>\n"),
        ("go.mod", "module m\n\ngo 1.24\n"),
        ("go/a_test.go", "package a\n"),
        ("Cargo.toml", "[workspace]\nmembers = ['rust']\n"),
        ("rust/Cargo.toml", RUST),
        ("rust/src/lib.rs", ""),
        ("package.json", PACKAGE),
        ("vitest.config.mjs", VITEST),
        ("shared.mjs", "export { it } from 'vitest';\n"),
        ("set-up.mjs", ""),
        ("web/a.test.mjs", ""),
        ("docs/conftest.py", ""),
        ("docs/a.md", ""),
    ];
    files.extend(groups.iter().map(|(file, text)| (&**file, &**text)));
    Project::new(&files)
}

/// The tests that the gate would ask for.
fn asked(project: &Project) -> Vec<String> {
    let (plan, exit) = project.ask(&["plan", "--changed", "HEAD"]);
    assert_eq!(exit, 0, "{plan:#}");
    let targets = plan["targets"].as_array().expect("targets");
    let names = targets.iter().map(|target| target["name"].as_str());
    names.map(|name| name.expect("a name").to_owned()).collect()
}

#[test]
fn the_gate_asks_for_the_tests_whose_tool_reads_a_changed_setting() {
    let project = project();
    let mut wrong = Vec::new();
    for (file, red) in [
        // New ones, in the main folder and between it and the tests.
        ("pytest.ini", "py.unit"),
        ("tox.ini", "py.unit"),
        ("apps/conftest.py", "py.unit"),
        ("apps/b/pyproject.toml", "py.unit"),
        ("tsconfig.json", "web.unit"),
        ("go.work", "go.unit"),
        ("Directory.Packages.props", "cs.unit"),
        ("Directory.Build.targets", "cs.unit"),
        ("global.json", "cs.unit"),
        ("nuget.config", "cs.unit"),
        ("CMakePresets.json", "c.unit"),
        ("native/CMakeLists.txt", "c.unit"),
        // Those that are there.
        ("conftest.py", "py.unit"),
        ("package.json", "web.unit"),
        ("vitest.config.mjs", "web.unit"),
        ("shared.mjs", "web.unit"),
        ("set-up.mjs", "web.unit"),
        ("go.mod", "go.unit"),
        ("Cargo.toml", "rust.unit"),
        ("Directory.Build.props", "cs.unit"),
        ("CMakeLists.txt", "c.unit"),
        // Beside the tests, and no setting at all.
        ("docs/conftest.py", ""),
        ("docs/pytest.ini", ""),
        ("docs/a.md", ""),
        ("apps/a/code.py", ""),
        ("other.mjs", ""),
    ] {
        let path = project.root().join(file);
        let before = std::fs::read_to_string(&path).ok();
        let mut see = |what: &str| {
            let asked = asked(&project).join(" ");
            if asked != red {
                wrong.push(format!("{file}, {what}: {asked:?} in place of {red:?}"));
            }
        };
        project.write(
            file,
            &format!("{}\n", before.as_deref().unwrap_or_default()),
        );
        see("written");
        std::fs::remove_file(&path).expect("removed");
        if let Some(before) = before {
            see("removed");
            project.write(file, &before);
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// pytest takes `-n auto` from its own settings. Beside another group it gets the threads that this
/// one cannot use, and starts a worker for each. The words of the group win, as on pytest's command
/// line.
#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_pytest_whose_own_settings_ask_for_workers_gets_threads_for_them() {
    let python = std::env::var("FG_PYTEST_PYTHON").expect("a Python with pytest");
    let programs = Path::new(&python).parent().and_then(Path::parent);
    let programs = programs.expect("a virtual environment");
    let auto = (
        "pyproject.toml",
        "[tool.pytest.ini_options]\naddopts = \"-n auto\"\n",
    );
    for (settings, group, workers) in [
        (auto, "", 3),
        (("tox.ini", "[pytest]\naddopts = -n 2\n"), "", 2),
        (auto, ", flags: [-n2]", 2),
        (auto, ", env: { PYTEST_ADDOPTS: '-n 2' }", 2),
    ] {
        let test = format!(
            "import os\n\n\ndef test_a():\n    \
             assert os.environ[\"PYTEST_XDIST_WORKER_COUNT\"] == \"{workers}\"\n"
        );
        let of = |paths: &str, more: &str| {
            boundary("python", paths) + &format!("test: {{ unit: {{ split: false{more} }} }}\n")
        };
        let mut project = Project::new(&[
            (".fastgate/fastgate.yaml", ""),
            (".fastgate/boundaries/api.yaml", &of("api/**", group)),
            (
                ".fastgate/boundaries/one.yaml",
                &of("one/**", ", flags: [-n0]"),
            ),
            (".gitignore", ".venv\n__pycache__\n.pytest_cache\n"),
            settings,
            ("api/test_a.py", &test),
            ("one/test_b.py", "def test_b():\n    pass\n"),
        ]);
        project
            .env
            .push((fastgate_queue::TEST_MACHINE_ENV, "cpu=4"));
        project.env.push(RUN_MEMORY);
        let venv = project.root().join(".venv");
        std::os::unix::fs::symlink(programs, venv).expect("a link");
        let (report, exit) = project.ask(&["gate", "--all"]);
        assert_eq!(exit, 0, "{settings:?} {group}: {report:#}");
    }
}
