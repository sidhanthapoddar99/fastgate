//! A pass that answers for a later run, also in another worktree.

mod reads;

use super::*;
use crate::common::manager::Manager;
use crate::common::python_env::copy_environment;

const PASSES: &str = "def test_one():\n    assert open('data.txt').read() == 'one'\n";

impl Ran {
    #[track_caller]
    fn reused(&self, reused: bool, what: &str) {
        let target = &self.doc["targets"][0];
        assert_eq!(self.exit, 0, "{what}: {:#}", self.doc);
        assert_eq!(!target["reused"].is_null(), reused, "{what}: {target:#}");
    }
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn an_unchanged_suite_is_answered_from_its_pass_in_every_worktree() {
    let suite = Suite::new(&[
        ("test_a.py", PASSES),
        ("test_b.py", "def test_two():\n    pass\n"),
        ("data.txt", "one"),
    ]);
    // The sample's own folder, which no other worktree has.
    let settings = suite.0.dir.path().join(".fastgate-settings");
    fs::remove_dir_all(settings).expect("removed");
    suite.run(&[]).reused(false, "the first run");
    // The first run wrote compiled files and pytest's own cache, which are no inputs.
    suite.run(&[]).reused(true, "nothing changed");
    suite
        .run(&["--no-cache"])
        .reused(false, "asked for a fresh run");

    suite.write("data.txt", "two");
    assert_eq!(suite.run(&[]).exit, 1, "a file a test reads");
    suite.write("data.txt", "one");
    suite.run(&[]).reused(true, "the edit was undone");
    suite.write("conftest.py", "");
    suite.run(&[]).reused(false, "a new conftest.py");

    git(suite.0.dir.path(), &["add", "."]);
    git(suite.0.dir.path(), &["commit", "-qm", "a conftest"]);
    let beside = tempfile::tempdir().expect("a folder");
    let tree = beside.path().join("linked");
    let path = tree.to_str().expect("a plain path");
    git(
        suite.0.dir.path(),
        &["worktree", "add", "-q", "--detach", path],
    );
    let ran = suite.run_in(&tree, &[]);
    ran.reused(true, "another worktree");
}

#[cfg(unix)]
#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn another_package_in_the_environment_runs_the_suite_again() {
    // Beside the checkout, as Poetry and others keep it, so no look at the checkout finds it.
    let beside = tempfile::tempdir().expect("a folder");
    let home = beside.path().join("venv");
    let site = copy_environment(&home);
    let mut suite = Suite::plain(&[("test_a.py", "def test_one():\n    pass\n")]);
    suite.1 = Some(home);

    suite.run(&[]).reused(false, "the first run");
    suite.run(&[]).reused(true, "nothing changed");
    let package = site.join("added-1.0.dist-info");
    fs::create_dir(&package).expect("a folder");
    fs::write(package.join("RECORD"), "added.py,sha256=aa,1\n").expect("a file");
    suite.run(&[]).reused(false, "a new package");
    suite.run(&[]).reused(true, "nothing changed since");
    // An edit there would leave no sign, so no run is answered.
    let away = tempfile::tempdir().expect("a folder");
    let away = away.path().canonicalize().expect("a path");
    fs::write(site.join("away.pth"), format!("{}\n", away.display())).expect("a file");
    suite.run(&[]).reused(false, "code from elsewhere");
    let ran = suite.run(&[]);
    ran.reused(false, "still from elsewhere");
    ran.says("outside the checkout");
}

/// In strict mode the tests get none of fastgate's own variables, so the environment fastgate was
/// started in names no Python for them: the key names the Python the tests find on `PATH`.
#[cfg(unix)]
#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_strict_check_is_keyed_by_the_python_its_tests_run() {
    let beside = tempfile::tempdir().expect("a folder");
    let (active, found) = (beside.path().join("active"), beside.path().join("found"));
    copy_environment(&active);
    let site = copy_environment(&found);
    std::os::unix::fs::symlink("python", found.join("bin/python3")).expect("a link");
    let strict = "checks: { case-limit: 5s, variables: { mode: strict } }\n";
    let test = "def test_one():\n    pass\n";
    let suite = Suite::of((strict, &boundary("", "")), &[("test_a.py", test)]);
    let search = format!("{}:/usr/bin:/bin", found.join("bin").display());
    let env = [
        ("VIRTUAL_ENV", active.as_path()),
        ("PATH", Path::new(&search)),
    ];
    let run = |args: &[&str]| {
        let words = [&["run", "py.unit", "--json", "--no-fail-fast"], args].concat();
        suite.launch_with(suite.0.dir.path(), &words, &env)
    };
    run(&[]).reused(false, "the first run");
    run(&[]).reused(true, "nothing changed");
    // The Python on PATH now stops as it starts.
    fs::write(site.join("stop.pth"), "import os; os._exit(3)\n").expect("a file");
    let fresh = run(&["--no-cache"]);
    assert_ne!(fresh.exit, 0, "the tests' Python stops: {:#}", fresh.doc);
    let ran = run(&[]);
    assert_ne!(
        ran.exit, 0,
        "no pass of the other Python answers: {:#}",
        ran.doc
    );
}

/// pytest looks for its settings above the checkout when the checkout has none.
#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn settings_above_the_checkout_count_until_it_has_its_own() {
    let suite = Suite::new(&[("test_a.py", "def test_one():\n    pass\n")]);
    let above = tempfile::tempdir().expect("a folder");
    let tree = above.path().join("linked");
    let path = tree.to_str().expect("a plain path");
    let root = suite.0.dir.path();
    git(root, &["worktree", "add", "-q", "--detach", path]);
    let put = |path: &str, text: &str| fs::write(above.path().join(path), text).expect("written");
    suite.run_in(&tree, &[]);
    suite.run_in(&tree, &[]).reused(true, "nothing changed");
    put("setup.cfg", "[flake8]\n");
    suite
        .run_in(&tree, &[])
        .reused(true, "settings of another tool");
    put("pytest.ini", "[pytest]\n");
    suite.run_in(&tree, &[]).reused(false, "settings above");
    put("conftest.py", "");
    suite
        .run_in(&tree, &[])
        .reused(false, "what pytest loads beside them");
    put("conftest.py", "raise ValueError\n");
    assert_ne!(suite.run_in(&tree, &[]).exit, 0);
    fs::write(tree.join("pytest.ini"), "[pytest]\n").expect("written");
    suite.run_in(&tree, &[]).reused(false, "its own settings");
    put("pytest.ini", "[pytest]\naddopts = --none\n");
    suite
        .run_in(&tree, &[])
        .reused(true, "nobody reads those above now");
}

/// Record the launch order outside the checkout. The interpreter speaks the reporter
/// protocol so a successful run reaches the after-run lookup.
#[cfg(unix)]
fn poetry_fixture(root: &Path) {
    use crate::common::write_script;
    fs::create_dir_all(root.join("venv/bin")).unwrap();
    write(
        root,
        "venv/pyvenv.cfg",
        "include-system-site-packages = false\n",
    );
    write_script(
        &root.join("poetry"),
        r#"#!/bin/sh
[ "$#" = 3 ] || exit 2
echo "$*" >> "${0%/*}/calls"
echo "${0%/*}/venv/bin/python"
"#,
    );
    write_script(
        &root.join("venv/bin/python"),
        r#"#!/bin/sh
[ "$VIRTUAL_ENV/bin/python" = "$0" ] || exit 2
echo pytest >> "$VIRTUAL_ENV/../calls"
cat > "$FASTGATE_EVENTS" <<'END'
{"t":"start","v":1,"tool":"pytest","version":"9","root":"/"}
{"t":"case","file":"test_a.py","name":"test_a","outcome":"passed","ms":1,"attempts":1}
{"t":"end","lines":2,"left":0}
END
"#,
    );
}

#[cfg(unix)]
#[test]
fn poetry_is_asked_once_before_pytest_and_again_before_storing_the_pass() {
    for mode in ["inherit", "strict"] {
        let tools = tempfile::tempdir().unwrap();
        let root = tools.path();
        poetry_fixture(root);
        let project = format!("checks: {{ variables: {{ mode: {mode} }} }}\n");
        let suite = Suite::of(
            (&project, &boundary("parallel: false", "")),
            &[("poetry.lock", ""), ("test_a.py", "def test_a(): pass\n")],
        );
        let path = format!("{}:/usr/bin:/bin", root.display());
        let env = [
            ("PATH", Path::new(&path)),
            ("UV_PROJECT_ENVIRONMENT", Path::new("")),
        ];
        let args = ["run", "py.unit", "--json", "--no-fail-fast"];
        let ran = suite.launch_with(suite.0.dir.path(), &args, &env);
        ran.reused(false, mode);
        ran.cases(1, &[]).says("a verified pass was stored");
        let calls = fs::read_to_string(root.join("calls")).unwrap();
        assert_eq!(
            calls, "env info --executable\npytest\nenv info --executable\n",
            "{mode}"
        );
    }
}

/// The Python and its packages stay the same, and only the settings of the `wrap` say another value.
#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn another_value_that_the_wrap_sets_runs_the_suite_again() {
    let manager = Manager::new("FLAVOUR=one");
    let test = "import os\n\ndef test_one():\n    assert os.environ['FLAVOUR'] == 'one'\n";
    let wrap = format!("wrap: ['{}']", manager.dir().join("manager").display());
    let suite = Suite::with(&wrap, &[("test_a.py", test)]);
    suite.run(&[]).reused(false, "the first run");
    suite.run(&[]).reused(true, "nothing changed");
    manager.sets("FLAVOUR=two");
    let ran = suite.run(&[]);
    assert_eq!(ran.exit, 1, "{:#}", ran.doc);
}

/// The part of an ID before a space can be a file that is there, and still not the case's own.
#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn one_case_of_a_file_whose_name_begins_like_another_runs_as_it_is_reused() {
    let suite = Suite::new(&[
        (
            "pytest.ini",
            "[pytest]\npython_files = *.py\naddopts = --import-mode=importlib\n",
        ),
        ("test_a.py", "def test_short():\n    pass\n"),
        ("test_a.py extra.py", "def test_long():\n    pass\n"),
    ]);
    suite.run(&[]).reused(false, "the whole suite");
    let case = ["--case", "test_a.py extra.py test_long"];
    suite.run(&case).reused(true, "the case is in the pass");
    let fresh = suite.run(&[&case[..], &["--no-cache"]].concat());
    fresh.reused(false, "the same case by itself");
    assert_eq!(fresh.doc["cases"]["passed"], 1, "{:#}", fresh.doc);
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_path_filter_keeps_the_suites_root_conftest_and_node_ids_without_an_ini() {
    let fixture = "import pytest\n@pytest.fixture\ndef answer(): return 42\n";
    let nested = r#"from pathlib import Path

def test_nested(answer, pytestconfig, request):
    assert answer == 42
    assert pytestconfig.rootpath == Path.cwd()
    assert request.node.nodeid == "tests/nested/test_a.py::test_nested"
    assert not any(arg.endswith("test_a.py") for arg in pytestconfig.invocation_params.args)
"#;
    let suite = Suite::new(&[
        ("conftest.py", fixture),
        ("tests/nested/test_a.py", nested),
        ("tests/test_other.py", "def test_other(): pass\n"),
    ]);
    suite.run(&[]).is(0, 1).cases(2, &[]);
    let filter = ["--filter", "tests/nested"];
    let recalled = suite.run(&filter);
    recalled.reused(true, "the nested case from the full run");
    recalled.cases(1, &[]);
    suite
        .run(&["--filter", "tests/nested", "--no-cache"])
        .is(0, 1)
        .cases(1, &[]);

    // The other file must not even be imported when the path is selected.
    suite.write(
        "tests/test_other.py",
        "raise AssertionError('not selected')\n",
    );
    suite
        .run(&["--filter", "test_a.py", "--no-cache"])
        .is(0, 1)
        .cases(1, &[]);
}

#[cfg(unix)]
#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_stored_pass_of_the_whole_suite_answers_for_a_linked_file_in_the_folder() {
    let suite = Suite::new(&[
        ("tests/api/test_a.py", "def test_a(): pass\n"),
        ("elsewhere/test_b.py", "def test_b(): pass\n"),
        ("elsewhere/c.txt", "def test_c(): pass\n"),
    ]);
    std::os::unix::fs::symlink(
        "../../elsewhere",
        suite.0.dir.path().join("tests/api/linked"),
    )
    .expect("linked folder");
    std::os::unix::fs::symlink(
        "../../elsewhere/c.txt",
        suite.0.dir.path().join("tests/api/test_c.py"),
    )
    .expect("linked file");
    git(suite.0.dir.path(), &["add", "."]);
    git(suite.0.dir.path(), &["commit", "-qm", "links"]);

    suite.run(&[]).reused(false, "the whole suite");
    let folder = suite.run(&["--filter", "tests/api"]);
    folder.reused(true, "the folder from the whole pass");
    folder.cases(3, &[]);
    let linked = suite.run(&["--filter", "tests/api/test_c.py"]);
    linked.reused(true, "the linked file from the whole pass");
    linked.cases(1, &[]);
}
