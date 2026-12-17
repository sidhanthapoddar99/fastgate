//! Files that fail in a group while plain pytest passes, and files that truly fail.

use super::{Suite, heavy};

/// `test_b.py` passes only after `test_a.py`, and no guess puts the two together.
fn needy() -> Suite {
    let a = heavy(
        2,
        "import os, pathlib\n\ndef test_a(): os.environ['FG_READY'] = '1'\n",
    );
    let b = heavy(
        2,
        "import os\n\ndef test_b(): assert os.environ.get('FG_READY')\n",
    );
    let c = heavy(2, "def test_c(): pass\n");
    Suite::new(&[("test_a.py", &a), ("test_b.py", &b), ("test_c.py", &c)])
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_file_that_needs_another_is_green_with_a_warning_and_then_runs_after_it() {
    let suite = needy();
    let first = suite.run(&[]);
    first
        .is(0, 3)
        .says("test_b.py failed in its group and passes after test_a.py");
    assert!(
        first.log.contains("test_b.py run once more"),
        "{}",
        first.log
    );
    first.cases(3, &[]);
    let second = suite.run(&[]);
    assert_eq!(second.exit, 0, "{:#}", second.doc);
    assert!(!second.log.contains("once more"), "{}", second.log);
}

/// Files that take so long that two groups pay, before and after the one that needs another.
fn slow_ones(suite: &Suite) {
    let slow = "import time\n\ndef test_slow(): time.sleep(1)\n";
    for name in ["test_aa.py", "test_ab.py", "test_ac.py", "test_d.py"] {
        suite.write(name, &heavy(2, slow));
    }
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_file_that_needs_a_much_earlier_one_finds_it() {
    let suite = needy();
    slow_ones(&suite);
    let first = suite.run(&[]);
    first
        .cases(7, &[])
        .says("test_b.py failed in its group and passes after test_a.py");
    assert_eq!(first.exit, 0, "{:#}", first.doc);
    let second = suite.run(&[]);
    assert_eq!(second.exit, 0, "{:#}", second.doc);
    assert!(!second.log.contains("once more"), "{}", second.log);
    assert!(!second.log.contains("in 1 pytest"), "{}", second.log);
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_file_that_needs_two_others_gets_one_process() {
    let suite = needy();
    slow_ones(&suite);
    suite.write(
        "test_ab.py",
        &heavy(
            2,
            "import os, time\n\ndef test_ab():\n    time.sleep(1)\n    os.environ['FG_TOO'] = '1'\n",
        ),
    );
    suite.write(
        "test_b.py",
        &heavy(
            2,
            "import os\n\ndef test_b(): assert os.environ.get('FG_READY') and os.environ.get('FG_TOO')\n",
        ),
    );
    let first = suite.run(&[]);
    first.cases(7, &[]).says("Set `split = false`");
    assert_eq!(first.exit, 0, "{:#}", first.doc);
    suite.run(&["--no-cache"]).is(0, 1).cases(7, &[]);
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_true_failure_is_looked_at_twice_at_most_once() {
    let pass = heavy(2, "def test_ok(): pass\n");
    let fail = heavy(2, "def test_ok(): assert 1 == 2\n");
    let suite = Suite::new(&[
        ("test_a.py", &pass),
        ("test_b.py", &pass),
        ("test_c.py", &fail),
    ]);
    let first = suite.run(&[]);
    first.is(1, 3).cases(2, &["test_c.py test_ok"]);
    assert!(
        first.log.contains("test_c.py run once more"),
        "{}",
        first.log
    );
    let second = suite.run(&[]);
    second.cases(2, &["test_c.py test_ok"]);
    assert!(!second.log.contains("once more"), "{}", second.log);
}

/// The first run guesses by size and puts `test_c.py` after `test_a.py`. Their times then part them.
fn parted(test: &str) -> Suite {
    let code = |size: usize, seconds: f64, test: &str| {
        heavy(
            size,
            &format!("import os, time\n\n{test}\n    time.sleep({seconds})\n"),
        )
    };
    let pass = "def test_ok():";
    let set = "def test_a():\n    os.environ['FG_READY'] = '1'";
    let suite = Suite::new(&[
        ("test_a.py", &code(3, 1.6, set)),
        ("test_b.py", &code(4, 0.1, pass)),
        ("test_c.py", &code(2, 1.0, test)),
        ("test_d.py", &code(4, 0.1, pass)),
    ]);
    suite.run(&[]).is(0, 3).cases(4, &[]);
    let groups = &suite.records()["groups"];
    assert!(
        groups.to_string().contains(r#"["test_a.py","test_c.py"]"#),
        "{groups}"
    );
    suite
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_failure_in_another_group_is_red_without_the_whole_suite_again() {
    let suite = parted("def test_ok():");
    suite.write("test_c.py", "def test_ok(): assert 1 == 2\n");
    let ran = suite.run(&[]);
    assert_eq!(ran.exit, 1, "{:#}\n{}", ran.doc, ran.log);
    ran.cases(3, &["test_c.py test_ok"]);
    assert!(
        ran.log.contains("the files they last passed with"),
        "{}",
        ran.log
    );
    assert!(!ran.log.contains("once more in one process"), "{}", ran.log);
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_file_that_lost_the_one_it_needs_to_another_group_is_green() {
    let suite = parted("def test_ok():\n    assert os.environ.get('FG_READY')");
    let ran = suite.run(&["--no-cache"]);
    assert_eq!(ran.exit, 0, "{:#}\n{}", ran.doc, ran.log);
    ran.cases(4, &[])
        .says("test_c.py failed in its group and passes after test_a.py");
    assert!(
        ran.log.contains("the files they last passed with"),
        "{}",
        ran.log
    );
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_file_that_passed_beside_the_same_files_is_red_after_one_attempt() {
    let slow = |check: &str| {
        heavy(
            2,
            &format!("import time\n\ndef test_ok():\n    time.sleep(0.6)\n    assert {check}\n"),
        )
    };
    let pass = slow("True");
    let suite = Suite::new(&[
        ("test_a.py", &pass),
        ("test_b.py", &pass),
        ("test_c.py", &pass),
    ]);
    suite.run(&[]).is(0, 3);
    suite.write("test_c.py", &slow("False"));
    let ran = suite.run(&[]);
    ran.is(1, 3).cases(2, &["test_c.py test_ok"]);
    assert!(!ran.log.contains("once more"), "{}", ran.log);
}

/// The files that a dead process left run alone, and the second look comes after them.
#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_failure_beside_a_process_that_died_is_still_judged() {
    let dies = "import os\n\ndef test_dies(): os._exit(3)\n\ndef test_left(): pass\n";
    let suite = Suite::new(&[
        ("test_a.py", &heavy(1, dies)),
        ("test_aa.py", &heavy(1, "def test_ok(): pass\n")),
        ("test_b.py", &heavy(2, "def test_ok(): pass\n")),
        ("test_c.py", &heavy(2, "def test_red(): assert 1 == 2\n")),
    ]);
    let ran = suite.run(&[]);
    assert_eq!(ran.exit, 1, "{:#}\n{}", ran.doc, ran.log);
    ran.cases(2, &["test_a.py test_dies", "test_c.py test_red"]);
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn files_that_want_one_port_stop_running_side_by_side() {
    let free = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
    let port = free.local_addr().expect("an address").port();
    drop(free);
    let code = heavy(
        2,
        &format!(
            "import socket, time\n\ndef test_ok():\n    s = socket.socket()\n    \
             s.bind(('127.0.0.1', {port}))\n    time.sleep(1)\n    s.close()\n"
        ),
    );
    let suite = Suite::new(&[("test_a.py", &code), ("test_b.py", &code)]);
    // Either file may lose the port. What it teaches is one process both ways.
    suite.run(&[]).is(0, 2).says("from now on");
    let second = suite.run(&[]);
    second.is(0, 1).cases(2, &[]);
    assert!(!second.log.contains("once more"), "{}", second.log);
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_case_that_fails_in_the_projects_own_order_is_never_a_pass() {
    // `test_c.py` breaks `test_d.py`, which a group of its own does not show. `test_e.py` needs the
    // first file, so the project's own order runs and shows it.
    let set = "import os\n\ndef test_a(): os.environ['FG_READY'] = '1'\n";
    let breaks = "import os\n\ndef test_c(): os.environ['FG_BROKEN'] = '1'\n";
    let broken = "import os\n\ndef test_d(): assert 'FG_BROKEN' not in os.environ\n";
    let needs = "import os\n\ndef test_e(): assert os.environ.get('FG_READY')\n";
    let files = [set, breaks, broken, needs].map(|code| heavy(2, code));
    let names = ["test_a.py", "test_c.py", "test_d.py", "test_e.py"];
    let files: Vec<_> = names
        .into_iter()
        .zip(files.iter().map(String::as_str))
        .collect();
    let suite = Suite::new(&files);
    let config =
        crate::common::project_text(suite.0.dir.path().join("fastgate.toml")).expect("config");
    suite.write(
        "fastgate.toml",
        &crate::common::bounded(config.replace("threads = 3", "threads = 4")),
    );
    let first = suite.run(&[]);
    assert_eq!(first.exit, 3, "{:#}\n{}", first.doc, first.log);
    first.says("fails in the project's own order");
    suite.run(&[]).is(1, 1).cases(3, &["test_d.py test_d"]);
}
