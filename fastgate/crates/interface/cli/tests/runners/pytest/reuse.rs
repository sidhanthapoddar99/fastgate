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
