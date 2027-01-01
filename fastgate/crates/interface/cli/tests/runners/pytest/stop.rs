//! A run ends at its first certain failure, and says what it left.

use super::{LIMIT, Ran, Suite, boundary, heavy};
use std::fs;

/// Ten cases that take `ms` milliseconds each, after `code`.
fn slow(code: &str, ms: usize) -> String {
    let cases = (0..10)
        .map(|n| format!("\ndef test_{n}():\n    import time\n    time.sleep({ms} / 1000)\n"));
    heavy(3, &format!("{code}\n{}", cases.collect::<String>()))
}

const OFFER: &str = "import sys\nimport types\ndef test_offer():\n    sys.modules['fg_offer'] = types.ModuleType('fg_offer')\n";
const TAKE: &str = "def test_take():\n    import fg_offer\n";

/// While the file `hold` is there, each case says that its file has started, goes on only after the
/// failure of [`HELD_RED`], and then takes a second, so a busy machine cannot end them all before
/// the stop.
const HELD: &str = "import os\nimport time\nimport pytest\n@pytest.fixture(autouse=True)\ndef held():\n    if os.path.exists('hold'):\n        open(__file__ + '.started', 'w').close()\n        while not os.path.exists('failed'):\n            time.sleep(0.01)\n        time.sleep(1)\n";

/// It fails once a case of each other file has started.
const HELD_RED: &str = "import os\nimport time\ndef test_0():\n    while not all(os.path.exists(f'tests/test_{name}.py.started') for name in 'bc'):\n        time.sleep(0.01)\n    open('failed', 'w').close()\n    assert 1 == 2\ndef test_1():\n    pass\n";

/// Three files that passed in a group each. They take the same time, so three groups stay the best
/// ones also when a busy machine starts pytest slowly.
fn passed(keys: &str, more: &[(&str, &str)]) -> Suite {
    let server = "@pytest.fixture(scope='session', autouse=True)\ndef server():\n    yield\n    open('closed', 'a').write('x')\n";
    let (a, b, c) = (
        slow("", 150),
        slow(HELD, 150),
        slow(&format!("{HELD}{server}"), 150),
    );
    let files = [
        ("tests/test_a.py", &*a),
        ("tests/test_b.py", &b),
        ("tests/test_c.py", &c),
    ];
    let suite = Suite::with(keys, &[&files, more].concat());
    suite.run(&[]).is(0, 3).cases(30, &[]);
    suite
}

/// The cases that the run says it left, or `None` when it cannot know them.
fn left(ran: &Ran) -> Option<Vec<String>> {
    let names = ran.doc["stopped"]["not_run"].as_array()?;
    let name = |id: &serde_json::Value| id.as_str().expect("an ID").to_owned();
    Some(names.iter().map(name).collect())
}

/// It fails once the cases of the other files have started.
const RED: &str =
    "import time\ndef test_0():\n    time.sleep(0.5)\n    assert 1 == 2\ndef test_1():\n    pass\n";

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_red_case_ends_the_other_groups_and_names_what_did_not_run() {
    let suite = passed("", &[]);
    let root = suite.0.dir.path();
    let groups = suite.records()["groups"].clone();
    fs::remove_file(root.join("closed")).expect("the fixture ended");
    suite.write("tests/test_a.py", HELD_RED);
    suite.write("hold", "");
    // The cases wait for each other, and how long that takes says how busy the machine is.
    suite.config(("", &boundary("case-limit: 1m", "")));
    let ran = suite.quick(&[]);
    assert_eq!(ran.exit, 1, "{:#}", ran.doc);
    let passed = ran.doc["cases"]["passed"].as_u64().expect("a count") as usize;
    ran.cases(passed, &["tests/test_a.py test_0"]);
    let left = left(&ran).expect("what did not run");
    assert_eq!(passed + left.len(), 21, "{:#}", ran.doc);
    assert!(left.len() > 8, "{left:?}");
    assert!(
        left.iter().all(|id| !id.starts_with("tests/test_a.py")),
        "{left:?}"
    );
    assert_eq!(ran.doc["stopped"]["first_case"], "tests/test_a.py test_0");
    assert!(root.join("closed").is_file(), "the fixture was torn down");
    // It taught nothing about the files it left, and kept no pass of them.
    assert_eq!(suite.records()["groups"], groups);
    fs::remove_file(root.join("hold")).expect("the held run ended");
    ran_every_case(&suite.quick(&["--no-fail-fast"]));
    suite.write("tests/test_a.py", "def test_0():\n    pass\n");
    let ran = suite.quick(&[]);
    assert_eq!(ran.exit, 0, "{:#}", ran.doc);
    ran.cases(21, &[]);
}

/// The other process ends its present case, which takes long, and the red does not wait for that.
#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_certain_failure_is_told_while_another_process_ends_its_case() {
    let green = slow("", 100);
    let suite = Suite::new(&[("tests/test_a.py", &green), ("tests/test_b.py", &green)]);
    suite.run(&[]).is(0, 2).cases(20, &[]);
    let long = "import pathlib, time\ndef test_b():\n    time.sleep(4)\n    pathlib.Path('ended').touch()\n";
    suite.write("tests/test_a.py", RED);
    suite.write("tests/test_b.py", long);
    let ran = suite.quick(&[]);
    ran.is(1, 2).cases(2, &["tests/test_a.py test_0"]);
    let ended = fs::metadata(suite.0.dir.path().join("ended")).and_then(|file| file.modified());
    let ended = fastgate_base::time::unix_ms(ended.expect("its time")).expect("after 1970");
    let red = &ran.doc["targets"][0]["proof"]["first_red_ms"];
    let red = red.as_u64().expect("when it was red");
    assert!(red + 1_000 < ended, "red {red}, the other case {ended}");
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_project_that_never_stops_early_runs_every_case() {
    let suite = passed("", &[]);
    let never = "checks: { fail-fast: false }\n";
    suite.config((never, &boundary(LIMIT, "")));
    suite.write("tests/test_a.py", RED);
    let ran = suite.quick(&[]);
    ran_every_case(&ran);
    assert!(ran.doc["stopped"].is_null(), "{:#}", ran.doc);
}

/// The first run measured how long a worker takes to start. A slow start
/// can make two groups cheaper than three. Both must finish every case.
fn ran_every_case(ran: &Ran) {
    assert_eq!(ran.exit, 1, "{:#}", ran.doc);
    assert!(
        ran.log.matches("test session starts").count() >= 2,
        "{}",
        ran.log
    );
    ran.cases(21, &["tests/test_a.py test_0"]);
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn one_process_stops_after_the_file_of_its_first_failure() {
    let red = "def test_a():\n    assert 1 == 2\ndef test_b():\n    pass\n";
    let green = "def test_c():\n    import time\n    time.sleep(0.2)\ndef test_d():\n    import time\n    time.sleep(0.2)\n";
    let suite = Suite::with(
        "split: false",
        &[("tests/test_a.py", red), ("tests/test_b.py", green)],
    );
    let ran = suite.quick(&[]);
    assert_eq!(ran.exit, 1, "{:#}", ran.doc);
    let left = left(&ran).expect("what did not run");
    assert_eq!(
        left.last().map(String::as_str),
        Some("tests/test_b.py test_d")
    );
    suite
        .run(&[])
        .is(1, 1)
        .cases(3, &["tests/test_a.py test_a"]);
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_file_that_only_misses_another_ends_nothing() {
    let suite = Suite::new(&[
        ("tests/test_a.py", &heavy(3, OFFER)),
        ("tests/test_b.py", &heavy(2, TAKE)),
        ("tests/test_c.py", &slow("", 100)),
    ]);
    let ran = suite.quick(&[]);
    ran.is(0, 3).cases(12, &[]);
    assert!(ran.doc["stopped"].is_null(), "{:#}", ran.doc);
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_case_that_kills_pytest_ends_the_run() {
    let suite = passed("", &[]);
    suite.write(
        "tests/test_a.py",
        "import os\ndef test_a():\n    os.abort()\ndef test_b():\n    pass\n",
    );
    let ran = suite.quick(&[]);
    assert_eq!(ran.exit, 1, "{:#}", ran.doc);
    assert_eq!(left(&ran), None);
    assert_eq!(ran.doc["stopped"]["first_case"], "tests/test_a.py test_a");
    let passed = ran.doc["cases"]["passed"].as_u64().expect("a count");
    assert!(passed < 20, "{:#}", ran.doc);
}

/// Two files that fail, of which the first only misses another, in a group of their own.
fn hidden(option: &str) -> Suite {
    let suite = Suite::new(&[
        ("pytest.ini", &format!("[pytest]\naddopts = {option}\n")),
        ("tests/test_a.py", &heavy(6, OFFER)),
        ("tests/test_b.py", &heavy(3, TAKE)),
        (
            "tests/test_c.py",
            &heavy(3, "def test_c():\n    assert 1 == 2\n"),
        ),
    ]);
    suite.0.machine("cpu=2");
    suite
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn pytests_own_limit_hides_no_failure() {
    for option in ["-x", "--maxfail=2"] {
        hidden(option)
            .run(&[])
            .is(1, 2)
            .cases(2, &["tests/test_c.py test_c"]);
        hidden(option)
            .quick(&[])
            .is(1, 2)
            .cases(2, &["tests/test_c.py test_c"]);
    }
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_process_that_ends_itself_is_no_pass() {
    let stops = "def pytest_runtest_logreport(report):\n    if report.failed:\n        stop.append(1)\nstop = []\ndef pytest_runtest_teardown(item):\n    if stop:\n        item.session.shouldstop = 'enough'\n";
    let suite = hidden("-p no:cacheprovider");
    suite.write("conftest.py", stops);
    let ran = suite.run(&[]);
    assert_ne!(ran.exit, 0, "{:#}\n{}", ran.doc, ran.log);
}

/// Ten cases that start with the second failure and take a second each, so a busy machine cannot
/// finish them before the stop. The wait ends by itself when that failure never comes.
fn after_the_second_failure() -> String {
    let wait = "import os\nimport time\ndef take():\n    end = time.monotonic() + 30\n    while not os.path.exists('failed') and time.monotonic() < end:\n        time.sleep(0.01)\n    time.sleep(1)\n";
    let cases = (0..10).map(|n| format!("def test_{n}():\n    take()\n"));
    heavy(3, &format!("{wait}{}", cases.collect::<String>()))
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_project_that_stops_after_two_failures_still_does() {
    let suite = passed("", &[("pytest.ini", "[pytest]\naddopts = --maxfail=2\n")]);
    suite.write("tests/test_a.py", RED);
    let ran = suite.quick(&[]);
    ran_every_case(&ran);
    let second = "def test_2():\n    open('failed', 'w').close()\n    assert 3 == 4\n";
    suite.write("tests/test_a.py", &format!("{RED}{second}"));
    for file in ["tests/test_b.py", "tests/test_c.py"] {
        suite.write(file, &after_the_second_failure());
    }
    let ran = suite.quick(&[]);
    assert_eq!(ran.exit, 1);
    let left = left(&ran).expect("what did not run");
    assert!(left.len() > 8, "{left:?}\n{:#}\n{}", ran.doc, ran.log);
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_suite_at_its_time_limit_names_the_test_that_ran() {
    let hangs =
        "import time\ndef test_quick():\n    pass\ndef test_hangs():\n    time.sleep(300)\n";
    let suite = Suite::with("limit: 6s", &[("tests/test_a.py", hangs)]);
    let ran = suite.run(&[]);
    assert_ne!(ran.exit, 0, "{:#}", ran.doc);
    let said = "ran until the stop: tests/test_a.py test_hangs, for ";
    assert!(ran.doc.to_string().contains(said), "{:#}", ran.doc);
}
