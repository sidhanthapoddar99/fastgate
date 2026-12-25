//! What a run of pytest reserves, and what it says of its time.

use super::*;
use fastgate_analytics::timings::{TestTimes, insights};
use std::time::{Duration, Instant};

const PASS: &str = "def test_ok(): pass\n";

/// Every stage of the run by its name, with its target.
fn stages(doc: &Value) -> Vec<(&str, &str)> {
    let all = doc["stages"].as_array().expect("stages").iter();
    all.map(|stage| {
        let text = |key: &str| stage[key].as_str().unwrap_or_default();
        (text("name"), text("target"))
    })
    .collect()
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_run_reserves_its_own_threads_and_reports_when_it_tested() {
    let suite = Suite::new(&[("test_a.py", PASS), ("test_b.py", PASS)]);
    let ran = suite.run(&[]);
    assert_eq!(ran.exit, 0, "{:#}", ran.doc);
    assert_eq!(ran.doc["width"], 3, "{:#}", ran.doc);
    assert!(
        stages(&ran.doc).contains(&("pytest", "py.unit")),
        "{:#}",
        ran.doc
    );
}

/// Two files run at once, and the long test ends only a while after the last short one.
#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_run_keeps_which_test_ended_last_and_what_the_setup_took() {
    let beside = tempfile::tempdir().expect("temp");
    let done = beside.path().join("done");
    let done = done.display();
    let long = format!(
        "import os, time\ndef test_long():\n    end = time.monotonic() + 60\n    \
         while not os.path.exists('{done}') and time.monotonic() < end: time.sleep(0.01)\n    \
         time.sleep(0.6)\n"
    );
    let short = format!(
        "import pytest, time\n@pytest.fixture\ndef app(): time.sleep(0.1)\n\
         def test_a(app): ...\ndef test_b(app): open('{done}', 'w').close()\n"
    );
    let suite = Suite::new(&[
        ("test_long.py", &heavy(2, &long)),
        ("test_short.py", &heavy(2, &short)),
    ]);
    let ran = suite.run(&[]);
    assert_eq!(ran.exit, 0, "{:#}", ran.doc);

    let (home, project) = suite.kept();
    let until = Instant::now() + Duration::from_secs(10);
    let kept = insights::read(home.root(), project.as_str(), until, false, &[]).expect("history");
    let [target] = &kept.targets[..] else {
        panic!("one target");
    };
    // Those with any outcome: a machine that is too full gives no full run.
    let TestTimes { last, setup } = &target.log_runs[0].tests;
    let (case, alone) = last.as_ref().expect("the last test");
    assert_eq!(case, "test_long.py test_long");
    let least = Duration::from_millis(300);
    assert!(
        (least..Duration::from_secs(30)).contains(alone),
        "{alone:?}"
    );
    let setup = setup.as_ref().expect("its setup");
    assert!(setup.setup >= Duration::from_millis(200), "{setup:?}");
    assert!(setup.tests >= Duration::from_millis(600), "{setup:?}");
    let most = setup.most.as_ref().expect("a fixture");
    assert_eq!((most.name.as_str(), most.times), ("the fixture `app`", 2));
}
