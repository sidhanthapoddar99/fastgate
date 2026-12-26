//! A test tool reads its settings from the folder of the tests up to the main folder, so an edit
//! there brings its tests back. A file that is new there counts as much as one that is edited.

use super::Project;
use super::wrong_green::{ALL, each_edit_is_seen};
use crate::common::Sample;
use crate::limits::RUN_MEMORY;
use std::path::Path;

/// The project on a machine that gives a run the memory of one test process.
fn roomy(files: &[(&str, &str)]) -> Project {
    roomy_in(Sample::new(), files)
}

/// [`roomy`] with the folders of `sample`.
pub(super) fn roomy_in(sample: Sample, files: &[(&str, &str)]) -> Project {
    let mut project = Project::of(sample, files);
    project.env.push((RUN_MEMORY.0, "1536"));
    project
}

/// Gives the project the environment with pytest that the machine names.
pub(super) fn link_python(project: &Project) {
    let python = std::env::var("FG_PYTEST_PYTHON").expect("a Python with pytest");
    let programs = Path::new(&python).parent().and_then(Path::parent);
    let venv = project.root().join(".venv");
    std::os::unix::fs::symlink(programs.expect("a virtual environment"), venv).expect("a link");
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn an_edit_of_pytests_settings_above_the_tests_brings_them_back() {
    let tests = "import os\nimport warnings\n\n\ndef test_a():\n    \
                 warnings.warn(\"old\")\n    assert \"BAD\" not in os.environ\n";
    let project = roomy(&[
        (".fastgate/fastgate.yaml", ALL),
        (
            ".fastgate/boundaries/api.yaml",
            "paths: [api/**]\nlanguage: python\nlint: false\nformat: false\n",
        ),
        (".gitignore", ".venv\n__pycache__\n.pytest_cache\n"),
        (
            "pyproject.toml",
            "[tool.pytest.ini_options]\naddopts = \"-q\"\n",
        ),
        ("conftest.py", "\n"),
        ("api/tests/test_a.py", tests),
    ]);
    link_python(&project);
    let strict = "[tool.pytest.ini_options]\nfilterwarnings = [\"error\"]\n";
    let bad = "import os\n\nos.environ[\"BAD\"] = \"1\"\n";
    let new = "[pytest]\nfilterwarnings = error\n";
    let red: &[&str] = &["api.unit"];
    each_edit_is_seen(
        &project,
        &[
            ("the settings", "pyproject.toml", strict, red),
            ("a conftest", "conftest.py", bad, red),
            ("new settings", "pytest.ini", new, red),
        ],
    );
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn edits_to_project_plugins_loaded_by_pytest_bring_the_group_back() {
    let project = roomy(&[
        (".fastgate/fastgate.yaml", ALL),
        (
            ".fastgate/boundaries/api.yaml",
            "paths: [api/**]\nlanguage: python\nlint: false\nformat: false\n\
             typecheck: false\ntest: { unit: { flags: [-p, by_flag] } }\n",
        ),
        (".gitignore", ".venv\n__pycache__\n.pytest_cache\n"),
        ("pytest.ini", "[pytest]\npythonpath = .environment .cswap_tools\n"),
        ("conftest.py", "pytest_plugins = ['by_name']\n"),
        (".environment/by_flag.py", "def pytest_runtest_setup(item): pass\n"),
        (".cswap_tools/by_name.py", "def pytest_runtest_setup(item): pass\n"),
        ("api/test_a.py", "def test_a(): pass\n"),
    ]);
    link_python(&project);
    let (report, exit) = project.ask(&["run"]);
    assert_eq!(exit, 0, "{report:#}");
    assert!(
        report["diagnostics"].to_string().contains("FG2063"),
        "{report:#}"
    );
    let (again, exit) = project.ask(&["run"]);
    assert_eq!(exit, 0, "{again:#}");
    assert_eq!(again["targets"][0]["cache"]["state"], "reused", "{again:#}");
    let bad = "def pytest_runtest_setup(item): raise AssertionError\n";
    project.write(".environment/by_flag.py", bad);
    let (broken, exit) = project.ask(&["run"]);
    assert_eq!(exit, 1, "{broken:#}");
    project.write(
        ".environment/by_flag.py",
        "def pytest_runtest_setup(item): pass\n",
    );
    let red: &[&str] = &["api.unit"];
    each_edit_is_seen(
        &project,
        &[
            ("pytest_plugins", ".cswap_tools/by_name.py", bad, red),
            ("-p", ".environment/by_flag.py", bad, red),
        ],
    );
}

#[test]
#[ignore = "requires node and FG_WEB_VITEST, a node_modules folder with Vitest 3 or newer"]
fn a_test_file_with_a_name_from_vitests_settings_is_not_lost() {
    let packages = std::env::var("FG_WEB_VITEST").expect("a node_modules folder with Vitest");
    let test = |holds: bool| {
        format!(
            "import {{ expect, test }} from \"vitest\"\n\ntest(\"a\", () => \
             expect({holds}).toBe(true))\n"
        )
    };
    let project = roomy(&[
        (".fastgate/fastgate.yaml", ALL),
        (
            ".fastgate/boundaries/web.yaml",
            "paths: [web/**, '!web/made/**']\nlanguage: javascript\nlint: false\nformat: false\n",
        ),
        (".gitignore", "node_modules\n"),
        (
            "package.json",
            "{ \"devDependencies\": { \"vitest\": \"*\" } }\n",
        ),
        (
            "vitest.config.mjs",
            "export default { test: { include: [\"**/*.{check,test}.?(c|m)js\"] } }\n",
        ),
        ("web/made/code.mjs", "\n"),
        ("web/a.test.mjs", &test(true)),
        ("web/b.check.mjs", &test(false)),
    ]);
    let link = project.root().join("node_modules");
    std::os::unix::fs::symlink(packages, link).expect("a link");
    let (report, exit) = project.ask(&["gate", "--all"]);
    assert!(
        exit == 1 && report.to_string().contains("b.check.mjs"),
        "{report:#}"
    );
}

#[test]
#[ignore = "requires node and FG_WEB_VITEST, a node_modules folder with Vitest 3 or newer"]
fn an_edit_of_vitests_settings_above_the_tests_brings_them_back() {
    let packages = std::env::var("FG_WEB_VITEST").expect("a node_modules folder with Vitest");
    let tests = "import { expect, test } from \"vitest\"\n\ntest(\"a\", () => {\n  \
                 expect(process.env.BAD).toBeUndefined()\n})\n";
    let config = "export default { test: { setupFiles: [\"./set-up.mjs\"] } }\n";
    let project = roomy(&[
        (".fastgate/fastgate.yaml", ALL),
        (
            ".fastgate/boundaries/web.yaml",
            "paths: [web/**]\nlanguage: javascript\nlint: false\nformat: false\n",
        ),
        (".gitignore", "node_modules\n"),
        (
            "package.json",
            "{ \"devDependencies\": { \"vitest\": \"*\" } }\n",
        ),
        ("vitest.config.mjs", config),
        ("set-up.mjs", "export {}\n"),
        ("web/a.test.mjs", tests),
    ]);
    let link = project.root().join("node_modules");
    std::os::unix::fs::symlink(packages, link).expect("a link");
    let bad = "export default { test: { env: { BAD: \"1\" } } }\n";
    let red: &[&str] = &["web.unit"];
    each_edit_is_seen(
        &project,
        &[
            ("the settings", "vitest.config.mjs", bad, red),
            (
                "a file that they name",
                "set-up.mjs",
                "process.env.BAD = \"1\"\n",
                red,
            ),
        ],
    );
}

/// A line that takes files out makes fastgate name each test file to the tool, and the project may
/// call its test files as it likes.
#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_test_file_with_a_name_of_the_projects_own_is_not_lost() {
    let project = roomy(&[
        (".fastgate/fastgate.yaml", ALL),
        (
            ".fastgate/boundaries/api.yaml",
            "paths: [api/**, '!api/made/**']\nlanguage: python\nlint: false\nformat: false\n",
        ),
        (".gitignore", ".venv\n__pycache__\n.pytest_cache\n"),
        (
            "pyproject.toml",
            "[tool.pytest.ini_options]\npython_files = [\"check_*.py\", \"test_*.py\"]\n",
        ),
        ("api/made/code.py", "\n"),
        ("api/test_a.py", "def test_a():\n    pass\n"),
        (
            "api/check_b.py",
            "def test_b():\n    raise AssertionError\n",
        ),
    ]);
    link_python(&project);
    let (report, exit) = project.ask(&["gate", "--all"]);
    assert_ne!(exit, 0, "nobody ran `api/check_b.py`: {report:#}");
}
