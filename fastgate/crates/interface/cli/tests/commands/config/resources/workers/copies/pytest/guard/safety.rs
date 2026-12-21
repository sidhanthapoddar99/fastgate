//! A complete batch needs normal discovery, one lifetime and proof of every worker exit.
use super::*;

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_late_worker_crash_retires_the_batch_and_the_next_run_starts_fresh() {
    late_loss(
        "def pytest_sessionfinish(session):\n    if os.environ.get('PYTEST_XDIST_WORKER')=='gw0': os._exit(11)",
    );
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_worker_can_report_failure_even_after_its_last_green_case() {
    late_loss(
        r#"import pytest
@pytest.hookimpl(wrapper=True)
def pytest_runtestloop(session):
    yield
    if os.environ.get("PYTEST_XDIST_WORKER")=="gw0":
        raise session.Failed("private state check failed")
"#,
    );
}

fn late_loss(hook: &str) {
    let python = std::env::var("FG_PYTEST_PYTHON").unwrap();
    fixture(3, |p, root, log, env| {
        suite(p, log, &python, "2", false);
        common::write(p.dir.path(), "conftest.py", &format!("{HOOK}\n{hook}\n"));
        common::commit(p.dir.path(), "late worker loss");
        for n in 1..=2 {
            let (doc, out) = p.json(RUN, &funded(env));
            assert_eq!(
                fs::read_to_string(root.join("events")).unwrap(),
                "start0\nstart1\nstart2\nstop2\nstop1\nstop0\n".repeat(n)
            );
            assert!(
                !out.status.success() && doc.to_string().contains("worker gw0"),
                "{doc}"
            );
        }
    });
}

fn discovery(option: &str) {
    let python = std::env::var("FG_PYTEST_PYTHON").unwrap();
    fixture(3, |p, _, log, env| {
        suite(p, log, &python, "2", false);
        common::write(p.dir.path(), "tests/marker", "fixture");
        common::write(
            p.dir.path(),
            "test_api.py",
            "import pathlib\npathlib.Path('dispatched').touch()\ndef test_order(): pass\ndef test_bad(): assert False\n",
        );
        common::commit(p.dir.path(), "must discover both cases");
        let mut env = funded(env);
        env.push(("PYTEST_ADDOPTS", option));
        let (doc, out) = p.json(RUN, &env);
        assert!(
            !out.status.success() && doc.to_string().contains("resource batch"),
            "{option} {doc}"
        );
        assert!(!p.dir.path().join("dispatched").exists());
        assert!(!fs::read_to_string(log).unwrap_or_default().contains("gw"));
    });
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_worker_cannot_change_discovery_to_hide_a_failure() {
    for option in ["-o python_functions=test_order", "-o testpaths=tests"] {
        discovery(option);
    }
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn the_worker_binding_hook_cannot_be_turned_off() {
    for option in ["--noconftest", "--confcutdir=tests"] {
        discovery(option);
    }
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn looponfail_never_opens_a_second_interpreter_on_a_copy() {
    let python = std::env::var("FG_PYTEST_PYTHON").unwrap();
    for (args, opts) in [("'-f'", ""), ("", "--looponfail")] {
        with_fixture(PRIVATE, |p, log, env| {
            common::write(
                p.dir.path(),
                "test_a.py",
                "import os,pathlib\ndef test_dirty():\n    pathlib.Path(os.environ['LOG']).write_text('dirty')\n    assert False\n",
            );
            private_target(
                p,
                &python,
                args,
                &format!("timeout='5s'\nenv={{LOG='{}'}}", log.display()),
            );
            let mut env = funded(env);
            env.push(("PYTEST_ADDOPTS", opts));
            let (doc, out) = p.json(RUN, &env);
            assert!(
                !log.exists()
                    && !out.status.success()
                    && doc.to_string().contains("resource batch"),
                "{doc}"
            );
        });
    }
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn pyargs_cannot_replace_a_test_folder_with_an_importable_package() {
    let python = std::env::var("FG_PYTEST_PYTHON").unwrap();
    fixture(3, |p, _, log, env| {
        suite(p, log, &python, "2", false);
        let dir = p.dir.path();
        let api = dir.join(".fastgate/boundaries/api.toml");
        fs::write(
            &api,
            fs::read_to_string(&api)
                .unwrap()
                .replace("paths=['test_api.py']", "paths=['tests']"),
        )
        .unwrap();
        common::write(dir, "pytest.ini", "[pytest]\npythonpath = alt\n");
        common::write(dir, "tests/test_bad.py", "def test_bad(): assert False\n");
        common::write(dir, "alt/tests/__init__.py", "");
        common::write(dir, "alt/tests/test_green.py", "def test_ok(): pass\n");
        common::commit(dir, "two possible paths");
        let mut settings = funded(env);
        settings.push(("PYTEST_ADDOPTS", "--pyargs"));
        let (doc, out) = p.json(RUN, &settings);
        assert!(
            !out.status.success() && doc.to_string().contains("resource batch"),
            "{doc}"
        );
    });
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_test_failure_on_a_worker_still_names_the_case() {
    let python = std::env::var("FG_PYTEST_PYTHON").unwrap();
    fixture(3, |p, _, log, env| {
        suite(p, log, &python, "2", false);
        common::write(
            p.dir.path(),
            "test_api.py",
            "def test_wrong(): assert False\ndef test_ok(): pass\n",
        );
        common::commit(p.dir.path(), "ordinary test failure");
        let (doc, out) = p.json(RUN, &funded(env));
        assert_eq!(out.status.code(), Some(1), "{doc}");
        assert!(doc.to_string().contains("test_api.py test_wrong"), "{doc}");
        assert!(!doc.to_string().contains("resource worker gw"), "{doc}");
    });
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn dropping_a_collector_cannot_hide_the_only_failing_case() {
    let python = std::env::var("FG_PYTEST_PYTHON").unwrap();
    fixture(3, |p, _, log, env| {
        suite(p, log, &python, "2", false);
        let dir = p.dir.path();
        common::write(
            dir,
            "test_api.py",
            r#"import os,pathlib,unittest
pathlib.Path(os.environ["LOG"]+".dispatched").touch()
def test_ok(): pass
class BillingChecks(unittest.TestCase):
    def test_bad(self):
        self.fail("red")
"#,
        );
        common::commit(dir, "mixed pytest and unittest collection");
        let mut settings = funded(env);
        settings.push(("PYTEST_ADDOPTS", "-p no:unittest"));
        let (doc, out) = p.json(RUN, &settings);
        assert!(
            !out.status.success() && doc.to_string().contains("resource batch"),
            "{doc}"
        );
        let dispatched = log.with_extension("dispatched");
        assert!(!dispatched.exists());
        let (doc, out) = p.json(RUN, &funded(env));
        assert_eq!(out.status.code(), Some(1), "{doc}");
        assert!(
            dispatched.exists() && doc.to_string().contains("BillingChecks::test_bad"),
            "{doc}"
        );
    });
}
