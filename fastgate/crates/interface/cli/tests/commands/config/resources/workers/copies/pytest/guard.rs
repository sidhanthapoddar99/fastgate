//! A worker must never run outside its batch or narrow a whole pass.
use super::*;

fn private_target(p: &Project, python: &str, args: &str, extra: &str) {
    common::write(
        p.dir.path(),
        ".fastgate/boundaries/api.toml",
        &format!(
            "paths=['*.py']\nresources=['web']\n[target.a]\nrunner='pytest'\nsplit=false\nparallel=false\nexecutable='{python}'\nargs=[{args}]\npaths=['test_a.py']\n{extra}"
        ),
    );
    common::commit(p.dir.path(), "one private copy");
}

#[test]
fn one_private_copy_cannot_supply_an_xdist_pool() {
    for args in [
        "'-n','2'",
        "'-nauto'",
        "'--tx=popen'",
        "'--numprocesses=1','--numprocesses=0'",
    ] {
        with_fixture(PRIVATE, |p, _, env| {
            private_target(p, "/bin/false", args, "");
            let (doc, out) = p.json(&["check", "--json"], env);
            assert!(
                !out.status.success() && doc.to_string().contains("controller"),
                "{doc}"
            );
        });
    }
}

fn funded<'a>(env: &[(&'a str, &'a str)]) -> Vec<(&'a str, &'a str)> {
    let mut settings = env.to_vec();
    settings.extend([common::FIXED_QUEUE, (common::LIGHT_JOBS.0, "4096")]);
    settings
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_matching_sibling_cannot_excuse_a_crash_before_collection() {
    let python = std::env::var("FG_PYTEST_PYTHON").unwrap();
    with_fixture(PRIVATE, |p, _, env| {
        let root = p.dir.path();
        common::write(root, "test_a.py", "def test_other(): pass\n");
        common::write(root, "test_b.py", "def test_ok(): pass\n");
        private_target(
            p,
            &python,
            "",
            &format!(
                "env={{FIRST='yes'}}\n[target.b]\nrunner='pytest'\nsplit=false\nparallel=false\nexecutable='{python}'\npaths=['test_b.py']"
            ),
        );
        let run = || {
            p.json(
                &[
                    "run",
                    "a",
                    "b",
                    "--filter",
                    "test_ok",
                    "--no-fail-fast",
                    "--json",
                ],
                &funded(env),
            )
        };
        let (doc, out) = run();
        assert!(out.status.success(), "{doc}");
        common::write(
            root,
            "conftest.py",
            "import os\ndef pytest_configure(config):\n    if 'FIRST' in os.environ:\n        assert os.environ['PRIVATE_FILE']\n        os._exit(11)\n",
        );
        common::commit(root, "crash during setup");
        let (doc, out) = run();
        assert!(
            !out.status.success() && doc.to_string().contains("exited 11"),
            "{doc}"
        );
    });
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn the_controller_checks_the_effective_selection_and_layout_before_dispatch() {
    let python = std::env::var("FG_PYTEST_PYTHON").unwrap();
    for (options, ini) in [
        ("-k test_order", ""),
        ("", "--maxprocesses=1"),
        ("", "--max-worker-restart=1"),
        ("", "-m smoke"),
    ] {
        fixture(3, |p, _, log, env| {
            suite(p, log, &python, "2", false);
            common::write(
                p.dir.path(),
                "pytest.ini",
                &format!("[pytest]\naddopts = {ini}\n"),
            );
            common::write(
                p.dir.path(),
                "test_api.py",
                "def test_order(): pass\ndef test_bad(): assert False\n",
            );
            common::commit(p.dir.path(), "hidden options");
            let mut env = funded(env);
            env.push(("PYTEST_ADDOPTS", options));
            let (doc, out) = p.json(RUN, &env);
            assert!(
                !out.status.success() && doc.to_string().contains("resource batch"),
                "{doc}"
            );
            assert!(!fs::read_to_string(log).unwrap_or_default().contains("gw"));
        });
    }
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn xdist_never_replaces_a_worker_in_a_private_batch() {
    let python = std::env::var("FG_PYTEST_PYTHON").unwrap();
    fixture(3, |p, root, log, env| {
        suite(p, log, &python, "2", false);
        common::write(
            p.dir.path(),
            "conftest.py",
            r#"import os
def pytest_configure(config):
    with open(os.environ["LOG"],"a") as log:
        print(os.environ.get("PYTEST_XDIST_WORKER","controller"),file=log)
"#,
        );
        common::write(
            p.dir.path(),
            "test_api.py",
            r#"import os
def test_die():
    with open(os.environ["LOG"],"a") as log:
        print("dirty",file=log)
    os._exit(11)
def test_other(): pass
"#,
        );
        common::commit(p.dir.path(), "worker dies");
        let (doc, out) = p.json(&["run", "a", "--no-fail-fast", "--json"], &funded(env));
        assert!(!out.status.success(), "{doc}");
        let log = fs::read_to_string(log).unwrap();
        assert!(log.contains("dirty") && !log.contains("gw2"), "{log}");
        assert_eq!(
            fs::read_to_string(root.join("events")).unwrap(),
            "start0\nstart1\nstart2\nstop2\nstop1\nstop0\n"
        );
    });
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_clean_stop_keeps_the_unrun_list_without_reopening_the_copy() {
    let python = std::env::var("FG_PYTEST_PYTHON").unwrap();
    with_fixture(PRIVATE, |p, log, env| {
        let root = p.dir.path();
        common::write(
            root,
            "conftest.py",
            "import os\ndef pytest_configure(config):\n    with open(os.environ['LOG'],'a') as f: print('started',file=f)\n",
        );
        common::write(root, "test_a.py", "def test_red(): assert False\n");
        common::write(
            root,
            "test_b.py",
            "import pytest\n@pytest.mark.parametrize('i', range(800))\ndef test_other(i): pass\n",
        );
        private_target(p, &python, "", &format!("env={{LOG='{}'}}", log.display()));
        let api = root.join(".fastgate/boundaries/api.toml");
        fs::write(
            &api,
            fs::read_to_string(&api)
                .unwrap()
                .replace("paths=['test_a.py']", "paths=['test_a.py','test_b.py']"),
        )
        .unwrap();
        common::commit(root, "failure before the last file");
        let (doc, out) = p.json(RUN, &funded(env));
        assert_eq!(out.status.code(), Some(1), "{doc}");
        assert!(
            doc["stopped"]["not_run"]
                .as_array()
                .is_some_and(|rows| !rows.is_empty()),
            "{}",
            doc["stopped"]
        );
        assert_eq!(fs::read_to_string(log).unwrap(), "started\n");
    });
}

#[test]
fn every_private_resource_must_match_but_a_run_service_is_shared() {
    fixture(3, |p, _, log, env| {
        suite(p, log, "/bin/false", "2", false);
        let root = p.dir.path();
        let api = root.join(".fastgate/boundaries/api.toml");
        fs::write(
            &api,
            fs::read_to_string(&api)
                .unwrap()
                .replace("['web']", "['web','mail']"),
        )
        .unwrap();
        for shared in [false, true] {
            let share = if shared { "run" } else { "per-worker" };
            common::write(
                root,
                ".fastgate/resources/mail.yaml",
                &format!("inputs: []\nshare: {share}\nstart:\n  - run: [truecmd]\nstop: []\n"),
            );
            common::commit(root, "second service");
            let (doc, out) = p.json(&["check", "--json"], env);
            assert_eq!(out.status.success(), shared, "{doc}");
        }
    });
}

mod safety;
