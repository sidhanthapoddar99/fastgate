use super::*;
use crate::Reported::{Failed, Passed};
use crate::events::tests::samples::{loaded, pytest_sample};
use serde_json::json;

#[test]
#[ignore = "requires FG_EVENTS_PYTHON, a Python with pytest 7 or newer, on a system with fork"]
fn pytest_reports_each_case() {
    let project = Project::new(&[
        (
            "tests/conftest.py",
            include_str!("../samples/pytest_conftest.py"),
        ),
        (
            "tests/test_cases.py",
            include_str!("../samples/pytest_cases.py"),
        ),
        ("tests/test_lost.py", "import lost_module"),
    ]);
    let ran = project.run_pytest(json!({}), &[]);
    assert_eq!((ran.end, ran.success), (Ok(ran_end(&ran.events)), false));
    pytest_sample(&ran.events);
}

#[test]
#[ignore = "requires FG_EVENTS_PYTHON, a Python with pytest 7 or newer"]
fn a_pytest_that_stops_early_is_a_fault() {
    let stop = |line: &str| {
        let text = format!(
            "import os, pytest\ndef test_a(): ...\ndef test_b(): {line}\ndef test_c(): ...\n"
        );
        Project::new(&[("test_a.py", &text)]).run_pytest(json!({}), &[])
    };
    // A test that ends the process with success.
    let ran = stop("os._exit(0)");
    assert!(ran.success);
    assert_eq!(ran.end, Err(Fault::NoEnd));
    assert_eq!(ran.running, ["test_a.py test_b"]);
    let ran = stop("pytest.exit('enough', returncode=0)");
    assert!(ran.success);
    ran.faulty("stopped early, in test_a.py test_b");
    // A test that closes the event file. The reporter cannot write, so nothing can pass.
    let ran = stop("os.closerange(3, 99)");
    assert_eq!(ran.end, Err(Fault::NoEnd));
    assert!(!ran.success);
}

#[test]
#[ignore = "requires FG_EVENTS_PYTHON, a Python with pytest 7 or newer"]
fn two_pytest_processes_share_the_files_and_lose_none() {
    let test = "import time\ndef test_x(): time.sleep(0.2)\n";
    let project = Project::new(&[
        ("a/__init__.py", ""),
        ("a/test_one.py", test),
        ("a/test_two.py", test),
        ("b/test_new.py", test),
    ]);
    let first = project.pytest("first", json!({ "mine": ["a/test_one.py"] }), &[]);
    let rest = project.pytest("rest", json!({ "others": ["a/test_one.py"] }), &[]);
    let (first, rest) = (ended(first), ended(rest));
    assert!(first.end.is_ok() && rest.end.is_ok() && first.success && rest.success);
    first.has(&[("a/test_one.py test_x", Passed, Some(0))]);
    rest.has(&[
        ("a/test_two.py test_x", Passed, Some(0)),
        ("b/test_new.py test_x", Passed, Some(0)),
    ]);
}

#[test]
#[ignore = "requires FG_EVENTS_PYTHON, a Python with pytest 7 or newer"]
fn pytest_runs_exactly_the_cases_that_were_asked_for() {
    let test =
        "import pytest\n@pytest.mark.parametrize('x', ['a::b', 'c d', 'e'])\ndef test_x(x): ...\n";
    let project = Project::new(&[("test_a.py", test), ("test_b.py", test)]);
    let asked = json!({ "cases": ["test_a.py test_x[a::b]", "test_b.py test_x[c d]"] });
    let ran = project.run_pytest(asked, &[]);
    assert!(ran.end.is_ok());
    ran.has(&[
        ("test_a.py test_x[a::b]", Passed, Some(0)),
        ("test_b.py test_x[c d]", Passed, Some(0)),
    ]);
    let ran = project.run_pytest(
        json!({ "cases": ["test_a.py test_x[e]", "test_a.py test_gone"] }),
        &[],
    );
    ran.has(&[("test_a.py test_x[e]", Passed, Some(0))]);
    ran.faulty("found no case test_a.py test_gone");
}

#[test]
#[ignore = "requires FG_EVENTS_PYTHON, a Python with pytest 7 or newer"]
fn pytest_tells_retries_whichever_plugin_makes_them() {
    // A plugin that reports each attempt, as pytest-rerunfailures does.
    let plugin = "import pytest\nfrom _pytest.runner import runtestprotocol\n\
        def pytest_runtest_protocol(item, nextitem):\n    item.ihook.pytest_runtest_logstart(nodeid=item.nodeid, location=item.location)\n    \
        for left in (1, 0):\n        reports = runtestprotocol(item, nextitem=nextitem, log=False)\n        failed = any(r.failed for r in reports)\n        \
        for r in reports:\n            if r.failed and left: r.outcome = 'rerun'\n            item.ihook.pytest_runtest_logreport(report=r)\n        \
        if not failed: break\n    item.ihook.pytest_runtest_logfinish(nodeid=item.nodeid, location=item.location)\n    return True\n";
    let test = "runs = []\ndef test_flaky():\n    runs.append(1)\n    assert len(runs) > 1\ndef test_clean(): ...\n";
    let files = [
        ("pytest_rerunfailures.py", plugin),
        ("silent.py", plugin),
        ("test_a.py", test),
    ];
    let project = Project::new(&files);
    // The second name is one that the reporter does not know.
    for plugin in ["pytest_rerunfailures", "silent"] {
        let ran = project.run_pytest(json!({}), &["-p", plugin]);
        ran.has(&[
            ("test_a.py test_flaky", Passed, Some(1)),
            ("test_a.py test_clean", Passed, Some(0)),
        ]);
    }
}

#[test]
#[ignore = "requires FG_EVENTS_PYTHON, a Python with pytest 7 or newer and pytest-xdist"]
fn the_projects_own_xdist_is_reported_by_its_controller() {
    let tests = "import os, pytest\n@pytest.mark.parametrize('x', range(6))\ndef test_x(x): ...\ndef test_dies(): os._exit(1)\n";
    let project = Project::new(&[("tests/test_a.py", tests)]);
    let ran = project.run_pytest(json!({}), &["-n", "2"]);
    assert!(ran.end.is_ok(), "{:?}", ran.end);
    let mut found = results(&ran.events);
    found.sort_by(|a, b| a.0.cmp(&b.0));
    let mut expected: Vec<_> = (0..6)
        .map(|x| (format!("tests/test_a.py test_x[{x}]"), Passed, Some(0)))
        .collect();
    expected.insert(0, ("tests/test_a.py test_dies".to_owned(), Failed, Some(0)));
    assert_eq!(found, expected);
    assert!(loaded(&ran.events).is_empty());
    let ran = project.run_pytest(json!({ "mine": ["tests/test_a.py"] }), &["-n", "2"]);
    assert!(!ran.success && results(&ran.events).is_empty());
}

#[test]
#[ignore = "requires FG_EVENTS_PYTHON, a Python with pytest 7 or newer"]
fn a_group_is_a_worker_to_the_tests_and_not_while_pytest_is_configured() {
    let conftest = "import pytest\ndef pytest_configure(config): config.early = hasattr(config, 'workerinput')\n";
    let test = "def test_a(request):\n    assert request.config.workerinput['workerid'] == 'gw3'\n    assert not request.config.early\n";
    let project = Project::new(&[("conftest.py", conftest), ("test_a.py", test)]);
    let job = json!({ "worker": { "workerid": "gw3", "workercount": 4, "testrunuid": "x" } });
    project
        .run_pytest(job, &[])
        .has(&[("test_a.py test_a", Passed, Some(0))]);
}

#[test]
#[ignore = "requires FG_EVENTS_PYTHON, a Python with pytest 7 or newer"]
fn pytest_tells_the_setup_of_a_case_from_its_test() {
    let test = "import pytest, time\n\
        @pytest.fixture\ndef base(): time.sleep(0.05)\n\
        @pytest.fixture\ndef app(request):\n    request.getfixturevalue('base')\n    yield\n    time.sleep(0.05)\n\
        def test_a(app): ...\ndef test_b(app): time.sleep(0.06)\n";
    let ran = Project::new(&[("test_a.py", test)]).run_pytest(json!({}), &[]);
    let times: Vec<_> = ran
        .events
        .iter()
        .filter_map(|event| match event {
            Event::Case(case) => Some((case.ms.unwrap(), case.setup_ms.unwrap())),
            _ => None,
        })
        .collect();
    let [(a, a_setup), (b, b_setup)] = times[..] else {
        panic!("{times:?}");
    };
    assert!(a_setup >= 100.0 && a - a_setup < 40.0, "{a} {a_setup}");
    assert!(b_setup >= 100.0 && b - b_setup >= 60.0, "{b} {b_setup}");
    let parts: Vec<_> = ran
        .events
        .iter()
        .filter_map(|event| match event {
            Event::Setup { name, ms, times } => Some((name.as_str(), *ms, *times)),
            _ => None,
        })
        .collect();
    // What `app` asked for while it ran is not its own.
    let [(first, base, 2), (second, app, 2)] = parts[..] else {
        panic!("{parts:?}");
    };
    assert_eq!((first, second), ("the fixture `base`", "the fixture `app`"));
    assert!(base >= 100.0 && app < 40.0, "{base} {app}");
}
