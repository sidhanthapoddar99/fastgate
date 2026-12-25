//! Files in groups: the same cases as in one process, whoever lists them and whatever dies.

use super::{Suite, heavy};
#[cfg(unix)]
use crate::common::git;

const PASS: &str = "def test_ok(tmp_path): pass\n";

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn heavy_files_run_side_by_side_and_a_short_suite_in_one_process() {
    let code =
        "import os\n\ndef test_ok():\n    assert os.environ['PYTEST_XDIST_WORKER_COUNT'] == '3'\n";
    let heavy = heavy(2, code);
    let suite = Suite::new(&[
        ("test_a.py", &heavy),
        ("test_b.py", &heavy),
        ("test_c.py", &heavy),
    ]);
    suite.run(&[]).is(0, 3);
    // The files took no time, so one process is as fast as three.
    for name in ["test_a.py", "test_b.py", "test_c.py"] {
        suite.write(name, PASS);
    }
    suite.run(&[]).is(0, 1);
}

/// pytest names a file by the link it came through, and Git by the folder that the link leads to.
#[test]
#[cfg(unix)]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn the_files_behind_a_link_are_spread_from_the_first_run_on() {
    let code = |worker: &str| {
        let ok = format!("assert os.environ['PYTEST_XDIST_WORKER'] == '{worker}'");
        format!("import os\n\ndef test_ok(): {ok}\n")
    };
    let suite = Suite::new(&[
        ("pytest.ini", "[pytest]\ntestpaths = tests\n"),
        ("core/tests/test_a.py", &heavy(3, &code("gw0"))),
        ("core/tests/test_b.py", &heavy(2, &code("gw1"))),
        ("tests/note.md", ""),
    ]);
    let link = suite.0.dir.path().join("tests/core");
    std::os::unix::fs::symlink("../core/tests", link).expect("a link");
    git(suite.0.dir.path(), &["add", "."]);
    git(suite.0.dir.path(), &["commit", "-qm", "a link"]);
    suite.run(&[]).is(0, 2);
    let mut files: Vec<_> = suite.records()["files"]
        .as_object()
        .expect("files")
        .keys()
        .cloned()
        .collect();
    files.sort();
    assert_eq!(files, ["tests/core/test_a.py", "tests/core/test_b.py"]);
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_file_that_no_list_names_still_runs() {
    let heavy = heavy(2, PASS);
    let odd = "[pytest]\npython_files = test_*.py check_*.py\n";
    let suite = Suite::new(&[
        ("pytest.ini", odd),
        ("test_a.py", &heavy),
        ("test_b.py", &heavy),
        ("check_c.py", "def test_wrong(): assert 1 == 2\n"),
    ]);
    suite.run(&[]).is(1, 2).cases(2, &["check_c.py test_wrong"]);
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_crash_fails_its_case_and_the_other_files_still_run() {
    let crash = "import os\n\ndef test_before(): pass\n\ndef test_dies(): os.abort()\n";
    let files = [
        ("test_a.py", heavy(3, crash)),
        ("test_b.py", heavy(2, PASS)),
        ("test_c.py", heavy(2, PASS)),
        ("test_d.py", heavy(1, PASS)),
        ("test_e.py", PASS.to_owned()),
    ];
    let files: Vec<_> = files
        .iter()
        .map(|(name, text)| (*name, text.as_str()))
        .collect();
    for split in ["", "split = false"] {
        let ran = Suite::with(split, &files).run(&[]);
        assert_eq!(ran.exit, 1, "{:#}\n{}", ran.doc, ran.log);
        ran.cases(5, &["test_a.py test_dies"])
            .says("Fatal Python error");
        // The file that died is followed by one process for the others, in each group it was in.
        let side_by_side = ran.log.matches("test session starts").count() > 2;
        assert_eq!(side_by_side, split.is_empty(), "{}", ran.log);
    }
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_case_past_three_budgets_ends_its_process_and_no_other_file() {
    let slow = "import time\n\ndef test_hangs(): time.sleep(60)\n";
    let suite = Suite::with("", &[("test_a.py", slow), ("test_b.py", PASS)]);
    let config =
        crate::common::project_text(suite.0.dir.path().join("fastgate.toml")).expect("config");
    suite.write(
        "fastgate.toml",
        &crate::common::bounded(config.replace("'5s'", "'500ms'")),
    );
    let ran = suite.run(&[]);
    ran.cases(1, &["test_a.py test_hangs"])
        .says("three times its `case-limit`")
        .says("in test_hangs");
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_socket_fits_below_the_temporary_folder_and_nothing_is_left_in_the_checkout() {
    let code = "import socket\n\ndef test_a_rather_long_name(tmp_path):\n    \
                socket.socket(socket.AF_UNIX).bind(str(tmp_path / 'a-rather-long-name.sock'))\n";
    let suite = Suite::new(&[("test_a.py", code)]);
    suite.run(&[]).is(0, 1);
    let status = fastgate_base::test_git::command(suite.0.dir.path())
        .args(["status", "--short"])
        .output();
    assert_eq!(
        String::from_utf8(status.expect("git").stdout).expect("text"),
        ""
    );
    assert!(!suite.0.dir.path().join(".pytest_cache").exists());
}
