//! A test tool reads its settings from the folder of the tests up to the main folder, so an edit
//! there brings its tests back. A file that is new there counts as much as one that is edited.

use super::Project;
use super::wrong_green::{ALL, each_edit_is_seen};
use crate::limits::RUN_MEMORY;
use std::path::Path;

/// The project on a machine that gives a run the memory of one test process.
fn roomy(files: &[(&str, &str)]) -> Project {
    let mut project = Project::new(files);
    project.env.push((RUN_MEMORY.0, "1536"));
    project
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn an_edit_of_pytests_settings_above_the_tests_brings_them_back() {
    let python = std::env::var("FG_PYTEST_PYTHON").expect("a Python with pytest");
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
    let programs = Path::new(&python).parent().and_then(Path::parent);
    let venv = project.root().join(".venv");
    std::os::unix::fs::symlink(programs.expect("a virtual environment"), venv).expect("a link");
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
    assert!(exit == 1 && report.to_string().contains("b.check.mjs"), "{report:#}");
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
    let python = std::env::var("FG_PYTEST_PYTHON").expect("a Python with pytest");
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
    let programs = Path::new(&python).parent().and_then(Path::parent);
    let venv = project.root().join(".venv");
    std::os::unix::fs::symlink(programs.expect("a virtual environment"), venv).expect("a link");
    let (report, exit) = project.ask(&["gate", "--all"]);
    assert_ne!(exit, 0, "nobody ran `api/check_b.py`: {report:#}");
}

/// The checks of one boundary share the answer only when they start the same tool.
#[test]
fn a_custom_beside_the_tests_does_not_answer_for_their_settings() {
    let project = roomy(&[
        (".fastgate/fastgate.yaml", ALL),
        (
            ".fastgate/boundaries/api.yaml",
            "paths: [api/**]\nlanguage: python\nlint: false\nformat: false\ncustom:\n  \
             a: { type: test, run: [sh, -c, 'true'], reads: [] }\n  \
             z: { type: test, run: [sh, -c, 'true'], reads: [] }\n",
        ),
        ("pyproject.toml", "[tool.pytest.ini_options]\n"),
        ("api/tests/test_a.py", "def test_a():\n    pass\n"),
    ]);
    project.write("pyproject.toml", "[tool.pytest.ini_options]\n# new\n");
    let (plan, _) = project.ask(&["plan", "--changed", "HEAD"]);
    let targets = plan["targets"].as_array().expect("the checks");
    let names: Vec<_> = targets.iter().map(|target| &target["name"]).collect();
    assert_eq!(names, ["api.unit"], "{plan:#}");
}
