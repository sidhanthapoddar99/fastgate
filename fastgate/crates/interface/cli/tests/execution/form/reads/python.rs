//! Every file of the boundary counts for pytest, whether a test imports it or not, because a test, a
//! plugin or pytest itself can open one that no import names.

use super::super::wrong_green::{ALL, each_edit_is_seen};
use super::super::wrong_green_settings::{link_python, roomy_in};
use super::Project;
use crate::common::Sample;

mod installed;

const IGNORED: &str = "__pycache__\n.pytest_cache\n.venv\n";
/// One group, whose tests run in one process.
const ONE: &str = "test: { unit: { split: false } }\n";

/// [`project_in`] with settings for pytest and the environment that the machine names.
fn project(paths: &str, more: &str, files: &[(&str, &str)]) -> Project {
    let settings = ("pyproject.toml", "[tool.pytest.ini_options]\n");
    let files = [&[settings], files].concat();
    let project = project_in(Sample::new(), paths, more, &files);
    link_python(&project);
    project
}

/// A project in the folders of `sample`, without an environment. Its boundary `py` has `paths` and
/// the further lines `more`.
fn project_in(sample: Sample, paths: &str, more: &str, files: &[(&str, &str)]) -> Project {
    let boundary = format!(
        "language: python\npaths: {paths}\nlint: false\nformat: false\ntypecheck: false\n{more}{ONE}"
    );
    let mut all = vec![
        (".fastgate/fastgate.yaml", ALL),
        (".fastgate/boundaries/py.yaml", boundary.as_str()),
        (".gitignore", IGNORED),
    ];
    all.extend(files);
    roomy_in(sample, &all)
}

#[track_caller]
fn state(project: &Project, what: &str, state: &str) {
    let (report, exit) = project.ask(&["run", "py.unit"]);
    assert_eq!(exit, 0, "{what}: {report:#}");
    assert_eq!(
        report["targets"][0]["cache"]["state"], state,
        "{what}: {report:#}"
    );
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_file_of_the_boundary_counts_though_no_test_imports_it() {
    let test = "from app.api import value\n\n\ndef test_value():\n    assert value == 1\n";
    let project = project(
        "[src/**]",
        "",
        &[
            ("src/test_a.py", test),
            ("src/app/__init__.py", ""),
            ("src/app/api.py", "from .value import value\n"),
            ("src/app/value.py", "value = 1\n"),
            ("src/unused.py", "value = 2\n"),
            ("src/notes.md", "old"),
            ("scripts/other.py", "value = 4\n"),
        ],
    );
    state(&project, "a first run", "fresh");
    state(&project, "nothing changed", "reused");
    let new = "def test_new():\n    pass\n";
    for (file, text, want) in [
        ("src/notes.md", "new", "reused"),
        ("scripts/other.py", "value = 5\n", "reused"),
        ("src/unused.py", "value = 3\n", "fresh"),
        ("src/app/__init__.py", "flag = True\n", "fresh"),
        ("src/test_new.py", new, "fresh"),
    ] {
        project.write(file, text);
        state(&project, file, want);
        state(&project, "nothing changed since", "reused");
    }
    project.write("src/app/value.py", "value = 100\n");
    let (report, exit) = project.ask(&["run", "py.unit"]);
    assert_eq!(exit, 1, "{report:#}");
}

/// No import shows any of these files: the code opens it, the standard library reads it as settings,
/// a variable names it as a plugin, or pytest takes its examples as tests.
#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn an_edit_of_a_file_that_is_opened_and_not_imported_brings_the_tests_back() {
    let app = "from configparser import ConfigParser\n\n\ndef data():\n    \
               return open(\"data.txt\").read()\n\n\ndef mode():\n    \
               settings = ConfigParser()\n    settings.read(\"settings.ini\")\n    \
               return settings[\"app\"][\"mode\"]\n";
    let test = "from app import data, mode\n\n\ndef test_data():\n    assert data() == \"ok\"\n\n\n\
                def test_mode():\n    assert mode() == \"one\"\n";
    let project = project(
        "['**']",
        "env: { PYTEST_PLUGINS: helper }\n",
        &[
            ("test_a.py", test),
            ("app.py", app),
            ("data.txt", "ok"),
            ("settings.ini", "[app]\nmode=one\n"),
            ("helper.py", "def pytest_runtest_setup(item):\n    pass\n"),
            ("test-example.txt", ">>> 1 + 1\n2\n"),
        ],
    );
    let red: &[&str] = &["py.unit"];
    let refuses = "def pytest_runtest_setup(item):\n    raise AssertionError\n";
    each_edit_is_seen(
        &project,
        &[
            ("a data file", "data.txt", "broken", red),
            ("settings", "settings.ini", "[app]\nmode=two\n", red),
            ("a plugin", "helper.py", refuses, red),
            ("an example", "test-example.txt", ">>> 1 + 1\n3\n", red),
        ],
    );
}

/// A variable of the tests names other settings, so pytest takes files with other names.
#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn an_edit_of_a_test_file_that_only_other_settings_name_brings_the_tests_back() {
    let project = project(
        "['**']",
        "env: { PYTEST_ADDOPTS: '-c custom.ini' }\n",
        &[
            ("custom.ini", "[pytest]\npython_files = check_*.py\n"),
            ("test_ok.py", "def test_ok():\n    pass\n"),
            ("check_b.py", "def test_b():\n    pass\n"),
        ],
    );
    let red: &[&str] = &["py.unit"];
    let bad = "def test_b():\n    raise AssertionError\n";
    each_edit_is_seen(&project, &[("a test file", "check_b.py", bad, red)]);
}
