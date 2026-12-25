//! What decides which tests pytest takes and what it loads can lie outside the boundary: an
//! installed package, or settings in a folder above the project.

use super::{project_in, state};
use crate::common::python_env::copy_without_plugins;
use crate::common::{Sample, write};
use std::path::Path;

const FILES: &[(&str, &str)] = &[
    ("test_ok.py", "def test_ok():\n    pass\n"),
    ("check_b.py", "def test_b():\n    pass\n"),
    ("helper.py", "def pytest_runtest_setup(item):\n    pass\n"),
];
const FAILS: &str = "def test_b():\n    raise AssertionError\n";

/// `install` puts something into the folder of the packages that loads `helper.py`.
fn a_loaded_helper_counts(install: impl FnOnce(&Path)) {
    let project = project_in(Sample::new(), "['**']", "", FILES);
    let site = copy_without_plugins(&project.root().join(".venv"));
    state(&project, "a plain environment", "fresh");
    state(&project, "nothing changed", "reused");
    install(&site);
    state(&project, "another package", "fresh");
    state(&project, "nothing changed since", "reused");
    let refuses = "def pytest_runtest_setup(item):\n    raise AssertionError\n";
    project.write("helper.py", refuses);
    let (report, exit) = project.ask(&["run", "py.unit"]);
    assert_eq!(exit, 1, "{report:#}");
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn an_edit_of_a_file_that_an_installed_plugin_loads_brings_the_tests_back() {
    a_loaded_helper_counts(|site| {
        let about = "Name: demo\nVersion: 1\n";
        write(site, "demo-1.dist-info/METADATA", about);
        let points = "[pytest11]\nh = helper\n";
        write(site, "demo-1.dist-info/entry_points.txt", points);
    });
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn an_edit_of_a_file_that_a_pth_file_names_as_a_plugin_brings_the_tests_back() {
    a_loaded_helper_counts(|site| {
        let line = "import os; os.environ['PYTEST_PLUGINS'] = 'helper'\n";
        write(site, "load.pth", line);
    });
}

/// The tests have a folder of the project for their own packages.
#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_user_base_in_the_project_leaves_every_file_of_the_boundary_in_the_key() {
    let more = "env: { PYTHONUSERBASE: extra }\n";
    let project = project_in(Sample::new(), "['**']", more, FILES);
    copy_without_plugins(&project.root().join(".venv"));
    state(&project, "a first run", "fresh");
    state(&project, "nothing changed", "reused");
    // Pytest does not take this file, and no test imports it.
    project.write("check_b.py", FAILS);
    state(&project, "a file that no test imports", "fresh");
}

/// Its settings name other test files, so pytest takes one that it would leave out by itself.
#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn an_edit_of_a_test_file_that_only_settings_above_the_project_name_brings_the_tests_back() {
    let above = tempfile::tempdir().expect("a folder");
    let settings = "[pytest]\npython_files = check_*.py\n";
    write(above.path(), "pytest.ini", settings);
    let project = project_in(Sample::on_disk_at(above.path()), "['**']", "", FILES);
    copy_without_plugins(&project.root().join(".venv"));
    state(&project, "a first run", "fresh");
    project.write("check_b.py", FAILS);
    let (report, exit) = project.ask(&["run", "py.unit"]);
    assert_eq!(exit, 1, "{report:#}");
}
