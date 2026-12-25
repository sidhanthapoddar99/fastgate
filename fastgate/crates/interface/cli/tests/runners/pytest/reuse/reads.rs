//! Which files a pass of pytest counts: all that the boundary holds, and what `reads` names.

use super::*;

/// Every file that the boundary's `paths` hold counts, whether a test imports it or not. So an edit
/// to `unused.py`, which no test imports, runs the check again, and so does a new untracked file the
/// paths hold; an edit to a file outside the paths, or to a tracked doc that no `reads` names, keeps
/// the pass. A project that wants such an edit to keep its pass splits the boundary.
#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_file_of_the_boundary_counts_without_an_import() {
    let suite = private(
        &boundary("parallel: false", "")
            .replace("['**']", "['app/**', 'test_*.py', 'unused.py', 'notes.md']"),
        &[
            (
                "test_a.py",
                "from app.api import value\ndef test_value(): assert value == 1\n",
            ),
            ("app/__init__.py", ""),
            ("app/api.py", "from .value import value\n"),
            ("app/value.py", "value = 1\n"),
            ("unused.py", "value = 2\n"),
            ("scripts/other.py", "value = 4\n"),
            ("notes.md", "old"),
        ],
    );
    suite.run(&[]).reused(false, "a fresh pass");
    suite.write("notes.md", "new");
    suite
        .run(&[])
        .reused(true, "a tracked doc that no `reads` names");
    suite.write("scripts/other.py", "value = 5\n");
    suite.run(&[]).reused(true, "a file outside the boundary");
    suite.write("unused.py", "value = 3\n");
    reruns_for_files(
        &suite.run(&[]),
        "a file of the boundary that no test imports",
    );
    suite.write("app/__init__.py", "flag = True\n");
    reruns_for_files(&suite.run(&[]), "an initializer");
    suite.write("test_new.py", "def test_new(): pass\n");
    reruns_for_files(&suite.run(&[]), "a new untracked file of the boundary");
    suite.write("app/value.py", "value = 100\n");
    assert_eq!(suite.run(&[]).exit, 1);
}

/// A module reads a data file behind an import. The boundary counts every file it holds, so the
/// data file, and a file no test imports, run the check again when edited.
#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_data_read_behind_an_import_is_counted_with_its_boundary() {
    let suite = plain(
        "",
        &[
            (
                "test_a.py",
                "from app import read\ndef test_data(): assert read() == 'ok'\n",
            ),
            ("app.py", "def read(): return open('data.txt').read()\n"),
            ("data.txt", "ok"),
            ("unused.py", "value = 1\n"),
            ("notes.md", "old"),
        ],
    );
    suite.run(&[]).reused(false, "a fresh pass");
    suite.run(&[]).reused(true, "no change");
    the_boundary_counts(&suite, "", "unused.py");
    suite.write("data.txt", "broken");
    assert_eq!(suite.run(&[]).exit, 1);
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_text_file_with_doctests_counts() {
    let suite = plain(
        "",
        &[
            ("test_a.py", "def test_a(): pass\n"),
            ("test-example.txt", ">>> 1 + 1\n2\n"),
        ],
    );
    suite.run(&[]).reused(false, "a fresh pass");
    suite.run(&[]).reused(true, "unchanged");
    suite.write("test-example.txt", ">>> 1 + 1\n3\n");
    let ran = suite.run(&[]);
    assert_eq!(ran.exit, 1, "{}", ran.doc);
}

/// The group's own `env` names a plugin. The boundary counts it with every file it holds, and an
/// edit of the plugin fails the run.
#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_plugin_the_environment_names_is_counted_with_its_boundary() {
    let plugins = "env: { PYTEST_PLUGINS: helper }";
    let suite = plain(
        plugins,
        &[
            ("test_a.py", "def test_a(): pass\n"),
            ("helper.py", "def pytest_sessionstart(session): pass\n"),
            ("unused.py", "value = 1\n"),
            ("notes.md", "old"),
        ],
    );
    suite.run(&[]).reused(false, "a fresh pass");
    suite.run(&[]).reused(true, "no change");
    the_boundary_counts(&suite, plugins, "unused.py");
    suite.write(
        "helper.py",
        "def pytest_sessionstart(session): raise Exception('broken')\n",
    );
    assert_ne!(suite.run(&[]).exit, 0);
}

/// A run that started the check again because a counted file changed.
#[track_caller]
fn reruns_for_files(ran: &Ran, what: &str) {
    ran.reused(false, what);
    let changed = ran.doc["targets"][0]["cache"]["changed"].as_array();
    let files = changed.is_some_and(|changed| changed.iter().any(|part| part == "files"));
    assert!(files, "{what}: {:#}", ran.doc);
}

/// After a pass of a group with `keys`: an edit to `probe`, a tracked file of the boundary that no
/// test imports, runs the check again, and so does a new untracked file of the boundary; an edit to
/// `notes.md`, a tracked doc that no `reads` names, keeps the pass; and once the boundary's `reads`
/// name the doc, an edit to it runs the check again.
#[track_caller]
fn the_boundary_counts(suite: &Suite, keys: &str, probe: &str) {
    suite.write(probe, "value = 'edited'\n");
    reruns_for_files(
        &suite.run(&[]),
        "a file of the boundary that no test imports",
    );
    suite.write("test_new.py", "def test_new(): pass\n");
    reruns_for_files(&suite.run(&[]), "a new untracked file of the boundary");
    suite.write("notes.md", "edited");
    suite
        .run(&[])
        .reused(true, "a tracked doc that no `reads` names");
    suite.config(("", &boundary("parallel: false\nreads: [notes.md]", keys)));
    git(suite.0.dir.path(), &["commit", "-qam", "read the doc"]);
    suite.run(&[]).reused(false, "a new config");
    suite.run(&[]).reused(true, "no change");
    suite.write("notes.md", "edited again");
    reruns_for_files(&suite.run(&[]), "a tracked doc that `reads` names");
}

/// A private copy of pytest with no automatic plugins. The shared fixture also
/// installs xdist, itself a pytest11 plugin. Leave the original environment alone.
fn plain(keys: &str, files: &[(&str, &str)]) -> Suite {
    private(&boundary("parallel: false", keys), files)
}

fn private(boundary: &str, files: &[(&str, &str)]) -> Suite {
    fixture(boundary, files).0
}

fn fixture(boundary: &str, files: &[(&str, &str)]) -> (Suite, PathBuf) {
    let suite = Suite::of(("", boundary), files);
    suite.write(".gitignore", "__pycache__/\n.venv/\n");
    let home = suite.0.dir.path().join(".venv");
    let site = copy_environment(&home);
    for entry in fs::read_dir(&site).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|ext| ext == "dist-info") {
            let points = path.join("entry_points.txt");
            if points.is_file() {
                fs::write(points, "").unwrap();
            }
        }
        if path.extension().is_some_and(|ext| ext == "pth") {
            fs::rename(&path, path.with_extension("disabled")).unwrap();
        }
    }
    (suite, site)
}

const FILES: &[(&str, &str)] = &[
    ("test_ok.py", "def test_ok(): pass\n"),
    ("check_b.py", "def test_b(): pass\n"),
    ("helper.py", "def pytest_runtest_setup(item): pass\n"),
    ("notes.md", "one"),
];

#[test]
#[ignore = "requires FG_PYTEST_PYTHON"]
fn the_env_of_a_group_can_change_collection() {
    let suite = plain("env: { PYTEST_ADDOPTS: '-c custom.ini' }", FILES);
    suite.write("custom.ini", "[pytest]\npython_files = check_*.py\n");
    suite.run(&[]).reused(false, "custom configuration");
    suite.write("check_b.py", "def test_b(): assert False\n");
    assert_eq!(suite.run(&[]).exit, 1);
}

/// A group sets its own user site. The boundary counts every file it holds, so `check_b.py`, which
/// pytest does not collect here and no test imports, runs the check again when edited.
#[test]
#[ignore = "requires FG_PYTEST_PYTHON"]
fn a_user_base_of_a_group_is_counted_with_its_boundary() {
    let base = "env: { PYTHONUSERBASE: extra }";
    let suite = plain(base, FILES);
    suite.run(&[]).reused(false, "custom environment");
    suite.run(&[]).reused(true, "no change");
    the_boundary_counts(&suite, base, "check_b.py");
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON"]
fn pytest_above_the_checkout_can_collect_an_unexpected_file() {
    let suite = plain("", FILES);
    let parent = tempfile::tempdir().unwrap();
    let tree = parent.path().join("checkout");
    git(
        suite.0.dir.path(),
        &["worktree", "add", "-q", "--detach", tree.to_str().unwrap()],
    );
    std::os::unix::fs::symlink(suite.0.dir.path().join(".venv"), tree.join(".venv")).unwrap();
    write(
        parent.path(),
        "pytest.ini",
        "[pytest]\npython_files = check_*.py\n",
    );
    suite.run_in(&tree, &[]).reused(false, "ancestor config");
    write(&tree, "check_b.py", "def test_b(): assert False\n");
    assert_eq!(suite.run_in(&tree, &[]).exit, 1);
}

fn hook(via_pth: bool) {
    let (suite, site) = fixture(&boundary("parallel: false", ""), FILES);
    suite.run(&[]).reused(false, "before installing hooks");
    suite.write("notes.md", "two");
    suite.run(&[]).reused(true, "plain environment");
    if via_pth {
        write(
            &site,
            "load.pth",
            "import os; os.environ['PYTEST_PLUGINS']='helper'\n",
        );
    } else {
        write(
            &site,
            "demo-1.dist-info/METADATA",
            "Name: demo\nVersion: 1\n",
        );
        write(
            &site,
            "demo-1.dist-info/entry_points.txt",
            "[pytest11]\nh = helper\n",
        );
    }
    suite.run(&[]).reused(false, "first pass");
    suite.run(&[]).reused(true, "unchanged");
    suite.write(
        "helper.py",
        "def pytest_runtest_setup(item): assert False\n",
    );
    let ran = suite.run(&[]);
    assert_eq!(ran.exit, 1, "{}", ran.doc);
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON"]
fn installed_entry_point_can_load_checkout_code() {
    hook(false);
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON"]
fn installed_pth_can_load_checkout_code() {
    hook(true);
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON"]
fn stdlib_read_in_a_helper_keeps_data_in_the_key() {
    let suite = plain("", FILES);
    suite.write(
        "test_ok.py",
        "from app import mode\ndef test_ok(): assert mode() == 'one'\n",
    );
    suite.write("app.py","from configparser import ConfigParser\ndef mode():\n    c = ConfigParser()\n    c.read('settings.ini')\n    return c['app']['mode']\n");
    suite.write("settings.ini", "[app]\nmode=one\n");
    suite.run(&[]).reused(false, "first pass");
    suite.write("settings.ini", "[app]\nmode=two\n");
    let ran = suite.run(&[]);
    assert_eq!(ran.exit, 1, "{}", ran.doc);
}
