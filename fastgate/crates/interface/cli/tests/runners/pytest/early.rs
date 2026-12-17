//! The project's own order, checked in one process while other groups still run.

use super::{Ran, Suite, heavy};

const EARLY: &str = "run once more in one process, which began beside the last groups";
/// Takes longer in the check, which has no worker's name, so the next file there begins after the
/// groups have ended, on a busy machine too.
const SET: &str = "import os, time\n\ndef test_set():\n    \
                   time.sleep(2 if 'PYTEST_XDIST_WORKER' in os.environ else 4)\n    \
                   os.environ['FG_READY'] = '1'\n";
const NEEDS: &str = "import os\n\ndef test_needs(): assert os.environ.get('FG_READY')\n";

/// Three files that a first run puts in a process each.
fn suite(files: [(&str, &str); 3]) -> Suite {
    let files = files.map(|(name, code)| (name, heavy(2, code)));
    let files: Vec<_> = files
        .iter()
        .map(|(name, code)| (*name, code.as_str()))
        .collect();
    Suite::new(&files)
}

fn looks(ran: &Ran) -> usize {
    ran.log.matches("once more").count()
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn the_check_runs_beside_the_last_group_and_stops_after_the_file_in_doubt() {
    // A process of its own has no worker's name, so only the check would leave the file behind.
    let last = "import os, pathlib\n\ndef test_last():\n    \
                if 'PYTEST_XDIST_WORKER' not in os.environ: pathlib.Path('reached').touch()\n";
    let suite = suite([
        ("test_a.py", SET),
        ("test_b.py", NEEDS),
        ("test_c.py", last),
    ]);
    let first = suite.run(&[]);
    first
        .is(0, 3)
        .cases(3, &[])
        .says("test_b.py failed in its group and passes after test_a.py");
    assert!(first.log.contains(EARLY), "{}", first.log);
    assert_eq!(looks(&first), 1, "{}", first.log);
    assert!(!suite.0.dir.path().join("reached").exists());
    let second = suite.run(&[]);
    assert_eq!(
        (second.exit, looks(&second)),
        (0, 0),
        "{:#}\n{}",
        second.doc,
        second.log
    );
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_true_failure_is_red_after_the_early_check_alone() {
    let suite = suite([
        ("test_a.py", SET),
        ("test_b.py", "def test_red(): assert 1 == 2\n"),
        ("test_c.py", "def test_c(): pass\n"),
    ]);
    let ran = suite.run(&[]);
    ran.is(1, 3).cases(2, &["test_b.py test_red"]);
    assert!(ran.log.contains(EARLY), "{}", ran.log);
    assert_eq!(looks(&ran), 1, "{}", ran.log);
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn the_early_check_shows_a_case_that_fails_in_the_projects_own_order() {
    // `test_a.py` breaks `test_b.py`, which a group of its own does not show.
    let broken = "import os\n\ndef test_b(): assert 'FG_READY' not in os.environ\n";
    let suite = suite([
        ("test_a.py", SET),
        ("test_b.py", broken),
        ("test_c.py", NEEDS),
    ]);
    let first = suite.run(&[]);
    assert_eq!(first.exit, 3, "{:#}\n{}", first.doc, first.log);
    first.says("fails in the project's own order");
    assert!(first.log.contains(EARLY), "{}", first.log);
    suite.run(&[]).is(1, 1).cases(2, &["test_b.py test_b"]);
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_check_that_fails_beside_a_group_is_dropped_and_runs_again_alone() {
    // Two processes cannot hold the folder at once, and the group takes it first. Each process
    // makes a folder of its own too, which only its teardown takes away.
    let holds = "import os, pytest, time\n\n@pytest.fixture(scope='module', autouse=True)\n\
                 def own():\n    name = f'own-{os.getpid()}'\n    os.mkdir(name)\n    yield\n    \
                 os.rmdir(name)\n\ndef test_holds():\n    os.mkdir('held')\n    time.sleep(3)\n    \
                 os.rmdir('held')\n    os.environ['FG_READY'] = '1'\n\ndef test_more(): time.sleep(0.1)\n";
    let suite = suite([
        ("test_a.py", holds),
        ("test_b.py", NEEDS),
        ("test_c.py", "def test_c(): pass\n"),
    ]);
    let first = suite.run(&[]);
    first
        .is(0, 3)
        .cases(4, &[])
        .says("test_b.py failed in its group and passes after test_a.py");
    assert!(!first.log.contains(EARLY), "{}", first.log);
    assert_eq!(looks(&first), 1, "{}", first.log);
    let names = std::fs::read_dir(suite.0.dir.path()).expect("the suite");
    let names = names.map(|entry| entry.expect("a name").file_name());
    let left: Vec<_> = names
        .filter(|name| name.to_string_lossy().starts_with("own-"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_file_that_fails_only_beside_the_check_is_kept_with_no_other() {
    // In its group the first file fails once another process runs it too.
    let shy = "import os, time\n\ndef test_shy():\n    os.environ['FG_READY'] = '1'\n    \
               if 'PYTEST_XDIST_WORKER' not in os.environ:\n        \
               os.mkdir('held')\n        time.sleep(1)\n        os.rmdir('held')\n        return\n    \
               until = time.monotonic() + 10\n    while time.monotonic() < until:\n        \
               assert not os.path.exists('held')\n        time.sleep(0.01)\n";
    let suite = suite([
        ("test_a.py", shy),
        ("test_b.py", NEEDS),
        ("test_c.py", "def test_c(): pass\n"),
    ]);
    let keys =
        crate::common::project_text(suite.0.dir.path().join("fastgate.toml")).expect("config");
    suite.write(
        "fastgate.toml",
        &crate::common::bounded(keys.replace("budget = '5s'", "budget = '20s'")),
    );
    let first = suite.run(&[]);
    first
        .is(0, 3)
        .cases(3, &[])
        .says("test_a.py failed beside a process that ran the same file, and passes without it")
        .says("test_b.py failed in its group and passes after test_a.py");
    let records = suite.records();
    assert!(
        records["files"]["test_a.py"]["needs"].is_null(),
        "{records}"
    );
    assert!(records["clash"].is_null(), "{records}");
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_file_that_needs_one_of_another_folder_finds_it() {
    let ok = heavy(2, "import time\n\ndef test_ok(): time.sleep(0.5)\n");
    let set = heavy(
        2,
        "import os\n\ndef test_set(): os.environ['FG_READY'] = '1'\n",
    );
    let needs = heavy(2, NEEDS);
    let suite = Suite::new(&[
        ("tests/one/test_1.py", &ok),
        ("tests/one/test_2.py", &set),
        ("tests/one/test_3.py", &ok),
        ("tests/two/test_4.py", &ok),
        ("tests/two/test_5.py", &ok),
        ("tests/two/test_6.py", &needs),
    ]);
    let first = suite.run(&[]);
    assert_eq!(first.exit, 0, "{:#}\n{}", first.doc, first.log);
    first
        .cases(6, &[])
        .says("tests/two/test_6.py failed in its group and passes after tests/one/test_2.py");
}
