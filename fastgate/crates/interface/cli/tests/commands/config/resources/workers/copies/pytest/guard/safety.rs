//! A complete batch needs normal discovery, one lifetime and proof of every worker exit.
use super::*;

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_late_worker_crash_retires_the_batch_and_the_next_run_starts_fresh() {
    let python = std::env::var("FG_PYTEST_PYTHON").unwrap();
    fixture(3, |p, root, log, env| {
        suite(p, log, &python, "2", false);
        common::write(
            p.dir.path(),
            "conftest.py",
            &format!(
                "{HOOK}\ndef pytest_sessionfinish(session):\n    if os.environ.get('PYTEST_XDIST_WORKER')=='gw0': os._exit(11)\n"
            ),
        );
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
            "def test_order(): pass\ndef test_bad(): assert False\n",
        );
        common::commit(p.dir.path(), "must discover both cases");
        let mut env = funded(env);
        env.push(("PYTEST_ADDOPTS", option));
        let (doc, out) = p.json(RUN, &env);
        assert!(
            !out.status.success() && doc.to_string().contains("resource batch"),
            "{option} {doc}"
        );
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
