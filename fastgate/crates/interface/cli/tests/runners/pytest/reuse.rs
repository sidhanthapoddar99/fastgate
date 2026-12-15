//! A pass that answers for a later run, also in another worktree.

use super::*;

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

/// Copies a folder, with each link as what it leads to.
fn copy(from: &Path, to: &Path) {
    fs::create_dir_all(to).expect("a folder");
    for entry in fs::read_dir(from).expect("a folder") {
        let entry = entry.expect("an entry");
        let (from, to) = (entry.path(), to.join(entry.file_name()));
        if from.is_dir() {
            copy(&from, &to);
        } else {
            fs::copy(&from, &to).expect("a copy");
        }
    }
}

#[cfg(unix)]
#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn another_package_in_the_environment_runs_the_suite_again() {
    let python = PathBuf::from(std::env::var("FG_PYTEST_PYTHON").expect(NEEDS));
    // Beside the checkout, as Poetry and others keep it, so no look at the checkout finds it.
    let beside = tempfile::tempdir().expect("a folder");
    let home = beside.path().join("venv");
    let given = python.ancestors().nth(2).expect("an environment");
    copy(&given.join("lib"), &home.join("lib"));
    fs::copy(given.join("pyvenv.cfg"), home.join("pyvenv.cfg")).expect("a copy");
    fs::create_dir(home.join("bin")).expect("a folder");
    let real = python.canonicalize().expect("a Python");
    std::os::unix::fs::symlink(real, home.join("bin/python")).expect("a link");
    let keys = format!("executable = '{}'\n", home.join("bin/python").display());
    let suite = Suite::of(&keys, &[("test_a.py", "def test_one():\n    pass\n")]);
    let lib = fs::read_dir(home.join("lib")).expect("a folder").next();
    let site = lib
        .expect("a version")
        .expect("an entry")
        .path()
        .join("site-packages");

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

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn reads_table_counts_transitive_imports_and_package_initializers() {
    let suite = Suite::new(&[
        (".fastgate/reads.toml", "[python]\npy = []\n"),
        (
            "test_a.py",
            "from app.api import value\ndef test_value(): assert value == 1\n",
        ),
        ("app/__init__.py", ""),
        ("app/api.py", "from .value import value\n"),
        ("app/value.py", "value = 1\n"),
        ("unused.py", "value = 2\n"),
        ("notes.md", "old"),
    ]);
    suite.run(&[]).reused(false, "a fresh pass");
    suite.write("notes.md", "new");
    suite.write("unused.py", "value = 3\n");
    suite.run(&[]).reused(true, "no test reaches the edit");
    suite.write("app/__init__.py", "flag = True\n");
    suite.run(&[]).reused(false, "an initializer");
    suite.write("app/value.py", "value = 100\n");
    assert_eq!(suite.run(&[]).exit, 1);
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn reads_table_never_hides_a_data_read_behind_an_import() {
    let suite = Suite::new(&[
        (".fastgate/reads.toml", "[python]\n'*' = []\n"),
        (
            "test_a.py",
            "from app import read\ndef test_data(): assert read() == 'ok'\n",
        ),
        ("app.py", "def read(): return open('data.txt').read()\n"),
        ("data.txt", "ok"),
        ("notes.md", "old"),
    ]);
    suite.run(&[]).reused(false, "a fresh pass");
    suite.run(&[]).reused(true, "no change");
    suite.write("notes.md", "new");
    suite.run(&[]).reused(false, "an uncertain read");
    suite.write("data.txt", "broken");
    assert_eq!(suite.run(&[]).exit, 1);
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn reads_table_keeps_pytest_text_doctests() {
    let suite = Suite::new(&[
        (".fastgate/reads.toml", "[python]\npy = []\n"),
        ("test_a.py", "def test_a(): pass\n"),
        ("test-example.txt", ">>> 1 + 1\n2\n"),
    ]);
    suite.run(&[]).reused(false, "a fresh pass");
    suite.run(&[]).reused(true, "unchanged");
    suite.write("test-example.txt", ">>> 1 + 1\n3\n");
    let ran = suite.run(&[]);
    assert_eq!(ran.exit, 1, "{}", ran.doc);
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn reads_table_plugin_environment_can_load_another_file() {
    let suite = Suite::with(
        "env = { PYTEST_PLUGINS = 'helper' }",
        &[
            (".fastgate/reads.toml", "[python]\npy = []\n"),
            ("test_a.py", "def test_a(): pass\n"),
            ("helper.py", "def pytest_sessionstart(session): pass\n"),
            ("notes.md", "old"),
        ],
    );
    suite.run(&[]).reused(false, "a fresh pass");
    suite.write("notes.md", "new");
    suite.run(&[]).reused(false, "custom plugin");
    suite.write(
        "helper.py",
        "def pytest_sessionstart(session): raise Exception('broken')\n",
    );
    assert_ne!(suite.run(&[]).exit, 0);
}
