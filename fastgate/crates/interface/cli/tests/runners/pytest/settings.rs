//! A project's own settings, a run of some cases, and a Python without pytest.

use super::{Suite, heavy};

const PASS: &str = "def test_ok(): pass\n";

/// Two files that a first run would put side by side.
fn heavy_suite(files: &[(&str, &str)]) -> Suite {
    let heavy = heavy(2, PASS);
    let mut all = vec![("test_a.py", heavy.as_str()), ("test_b.py", heavy.as_str())];
    all.extend(files);
    Suite::new(&all)
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_project_with_its_own_xdist_gets_one_pytest_with_its_own_arguments() {
    let hook = "def pytest_configure_node(node): node.workerinput['made_by'] = 'the controller'\n";
    let uses = "def test_given(request): assert request.config.workerinput['made_by'] == 'the controller'\n";
    let suite = heavy_suite(&[
        ("pytest.ini", "[pytest]\naddopts = -n 2\n"),
        ("conftest.py", hook),
        ("test_c.py", uses),
    ]);
    for _ in 0..2 {
        let ran = suite.run(&["--no-cache"]);
        ran.is(0, 1).cases(3, &[]);
        assert!(ran.log.contains("2 workers"), "{}", ran.log);
    }
    assert_eq!(suite.records()["alone"], "pytest-xdist runs them");
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn each_xdist_worker_keeps_only_the_filtered_files_and_names() {
    let nested = r#"from pathlib import Path

def test_nested(request, pytestconfig):
    assert request.config.workerinput["workercount"] == 2
    assert pytestconfig.rootpath == Path.cwd()
    assert request.node.nodeid == "tests/api/test_a.py::test_nested"
"#;
    let other = "def test_also(): pass\ndef test_unwanted(): assert False\n";
    let suite = Suite::with(
        "split: false, flags: ['-n', '2']",
        &[
            ("tests/api/test_a.py", nested),
            ("tests/api_old/test_b.py", other),
        ],
    );
    let run = |args: &[&str]| suite.run(&[&["--no-cache"][..], args].concat());
    run(&["--filter", "tests/api"]).is(0, 1).cases(1, &[]);
    run(&["--filter", "test_also"]).is(0, 1).cases(1, &[]);
    run(&["--filter", "tests/api", "--filter", "test_also"])
        .is(0, 1)
        .cases(2, &[]);
    let miss = run(&["--filter", "tests/absent"]);
    assert_eq!(miss.exit, 2, "{:#}\n{}", miss.doc, miss.log);
    miss.says("FG6030");
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_controllers_hook_or_one_report_file_means_one_process() {
    let hook = "def pytest_testnodedown(node): pass\n";
    for (name, text) in [
        ("conftest.py", hook),
        ("pytest.ini", "[pytest]\naddopts = --junitxml=out.xml\n"),
    ] {
        let suite = heavy_suite(&[(name, text), (".gitignore", "__pycache__/\nout.xml\n")]);
        suite.run(&[]).is(0, 1).cases(2, &[]);
        // Without the setting the files run side by side again, one run later.
        suite.write(name, "");
        suite.run(&[]).is(0, 1);
        assert!(suite.records()["alone"].is_null());
    }
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_coverage_limit_is_judged_over_the_whole_suite() {
    // The options and the exit of pytest-cov, which the fixture's Python need not have.
    let cov = "import pytest\n\n\
        def pytest_addoption(parser):\n    \
            parser.addoption('--cov', dest='cov_source', action='append')\n    \
            parser.addoption('--cov-fail-under', type=int)\n\n\
        @pytest.hookimpl(tryfirst=True)\n\
        def pytest_sessionfinish(session):\n    \
            if session.testscollected < session.config.option.cov_fail_under:\n        \
                session.exitstatus = 1\n";
    for (limit, exit) in [(2, 0), (3, 3)] {
        let ini = format!("[pytest]\naddopts = --cov=pkg --cov-fail-under={limit}\n");
        let ran = heavy_suite(&[("conftest.py", cov), ("pytest.ini", &ini)]).run(&[]);
        ran.is(exit, 1).cases(2, &[]);
    }
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_filter_and_a_case_run_what_they_name() {
    let names = "import pytest\n\n\
        @pytest.mark.parametrize('x', ['a b', 'c::d', ']', '\\n'])\ndef test_odd(x): pass\n\n\
        def test_wrong(): assert 1 == 2\n\ndef test_skips(): pytest.skip('no')\n";
    let suite = Suite::new(&[("a dir/test_a.py", names), ("test_b.py", PASS)]);
    suite.run(&["--filter", "test_odd"]).is(0, 1).cases(4, &[]);
    suite.run(&["--filter", "test_b.py"]).is(0, 1).cases(1, &[]);
    let mixed = ["--filter", "test_b.py", "--filter", "test_odd"];
    suite.run(&mixed).is(0, 1).cases(5, &[]);
    // Several texts take the cases of each, in one run, and one that takes none stops it.
    let both = ["--filter", "test_odd", "--filter", "test_ok"];
    suite.run(&both).is(0, 1).cases(5, &[]);
    let typo = suite.run(&["--filter", "test_odd", "--filter", "gone"]);
    assert_eq!(typo.exit, 2, "{:#}\n{}", typo.doc, typo.log);
    typo.says("`gone` matches no case");
    suite
        .run(&["--case", "a dir/test_a.py test_odd[a b]"])
        .is(0, 1)
        .cases(1, &[]);
    suite
        .run(&["--case", "a dir/test_a.py test_odd[c::d]"])
        .is(0, 1)
        .cases(1, &[]);
    suite
        .run(&["--case", "test_b.py test_ok"])
        .is(0, 1)
        .cases(1, &[]);
    for miss in [
        ["--case", "test_b.py test_gone"],
        ["--case", "gone.py test_ok"],
        ["--filter", "gone"],
    ] {
        let ran = suite.run(&miss);
        assert_eq!(ran.exit, 2, "{:#}\n{}", ran.doc, ran.log);
        ran.says("FG6030");
    }
    // A case that skips itself proves nothing when it was asked for, and else is counted apart.
    let asked = suite.run(&["--case", "a dir/test_a.py test_skips"]);
    assert_eq!(asked.exit, 3, "{:#}", asked.doc);
    let all = suite.run(&[]);
    all.is(1, 1).cases(5, &["a dir/test_a.py test_wrong"]);
    assert_eq!(all.doc["cases"]["skipped"], 1);
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_target_passes_beside_a_skipped_case_and_never_on_skips_alone() {
    let skips = "import pytest\n\ndef test_skips(): pytest.skip('no')\n";
    Suite::new(&[("test_a.py", skips), ("test_b.py", PASS)])
        .run(&[])
        .is(0, 1)
        .cases(1, &[]);
    let ran = Suite::new(&[("test_a.py", skips)]).run(&[]);
    ran.is(1, 1).cases(0, &[]).says("it selected no test case");
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_file_that_cannot_be_loaded_fails_and_the_others_run() {
    let suite = Suite::new(&[
        ("test_a.py", "import nothing_like_it\n"),
        ("test_b.py", PASS),
    ]);
    suite
        .run(&[])
        .is(1, 1)
        .cases(1, &["test_a.py"])
        .says("nothing_like_it");
}

#[test]
fn no_environment_and_no_pytest_name_the_command_that_helps() {
    let suite = Suite::plain(&[("uv.lock", ""), ("test_a.py", PASS)]);
    let ran = suite.run(&[]);
    assert_eq!(ran.exit, 3, "{:#}", ran.doc);
    ran.says("Run `uv sync`");
    assert_eq!(ran.doc["next_action"]["command"], "uv sync");
    // A Python that has no module at all.
    #[cfg(unix)]
    {
        let bin = suite.0.dir.path().join(".venv/bin");
        std::fs::create_dir_all(&bin).expect("fixture folder");
        crate::common::write_script(&bin.join("python"), "#!/bin/sh\nexit 97\n");
        let ran = suite.run(&[]);
        assert_eq!(ran.exit, 3, "{:#}", ran.doc);
        ran.says("has no pytest. Run `uv add --dev pytest`");
    }
}

/// A plugin that could run a case again is no retry. One that does is told by what pytest calls.
#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_retry_counts_whichever_plugin_makes_it() {
    let able = "def pytest_runtest_protocol(item, nextitem): return None\n";
    let silent = "import pytest\n\n\
        @pytest.hookimpl(hookwrapper=True)\n\
        def pytest_runtest_call(item):\n    \
            out = yield\n    \
            if out.excinfo:\n        \
                item.runtest()\n        \
                out.force_result(None)\n";
    let second = "seen = []\n\n\
        def test_second():\n    \
            seen.append(1)\n    \
            assert len(seen) == 2\n\n\
        def test_first(): pass\n";
    let suite = Suite::new(&[("test_a.py", second)]);
    suite.write("conftest.py", able);
    suite.run(&[]).cases(1, &["test_a.py test_second"]);
    suite.write("conftest.py", silent);
    let ran = suite.run(&[]);
    ran.cases(1, &["test_a.py test_second"])
        .says("passed after 1 retry");
    // A plugin that starts the case over, with a report for each attempt.
    let twice = "def pytest_runtest_protocol(item, nextitem):\n    \
            from _pytest.runner import runtestprotocol\n    \
            for _ in range(2):\n        \
                item.ihook.pytest_runtest_logstart(nodeid=item.nodeid, location=item.location)\n        \
                runtestprotocol(item, nextitem=nextitem)\n        \
                item.ihook.pytest_runtest_logfinish(nodeid=item.nodeid, location=item.location)\n    \
            return True\n";
    suite.write("conftest.py", twice);
    suite.write("test_a.py", "def test_first(): pass\n");
    suite.run(&[]).cases(0, &["test_a.py test_first"]);
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn pytest_before_the_first_test_file() {
    let suite = Suite::new(&[("example.py", "value = 1\n")]);
    let empty = suite.run(&[]);
    assert_eq!(empty.exit, 0, "{}", empty.doc);
    assert_eq!(empty.doc["targets"][0]["untested"], serde_json::json!([]));
    suite.write("test_first.py", "def test_first(): assert False\n");
    assert_eq!(suite.run(&[]).exit, 1);
    let miss = suite.run(&["--filter", "nothingmatches"]);
    assert_eq!(miss.exit, 2, "{}", miss.doc);
    miss.says("FG6030");
}
