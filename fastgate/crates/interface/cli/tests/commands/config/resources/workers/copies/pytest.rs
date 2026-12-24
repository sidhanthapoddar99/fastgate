//! One pytest controller borrows all its copies through the last worker's exit.
use super::*;

const PUBLISH: &str = r#"import os,json,pathlib
if "FASTGATE_MANIFEST" in os.environ:
    rows = json.loads(pathlib.Path(os.environ["FASTGATE_MANIFEST"]).read_text())
    urls = [r["DATABASE_URL"] for r in rows]
    pathlib.Path(os.environ["FASTGATE_ENV"]).write_text("DATABASE_URL="+urls[0]+"\nWORKER_DATABASE_URLS="+" ".join(urls[1:])+"\n")
"#;

const HOOK: &str = r#"import os,pathlib
def pytest_configure(config):
    env = os.environ
    role=env.get("PYTEST_XDIST_WORKER", "controller")
    assert "PGSERVICE" not in env and "OLD_DATABASE_URL" not in env
    assert "PGOPTIONS" not in env and "SECRET_DSN" not in env
    assert not any(k in env for k in ("FASTGATE_MANIFEST","FASTGATE_COPY","BATCH_PATH","MAIL_TOKEN"))
    assert env["DATABASE_URL"]=="endpoint-0"
    assert env["WORKER_DATABASE_URLS"]=="endpoint-1 endpoint-2"
    if role=="controller":
        assert "PYTEST_XDIST_WORKER_COUNT" not in env and "PYTEST_XDIST_TESTRUNUID" not in env
    if role!="controller":
        env["DATABASE_URL"]=env["WORKER_DATABASE_URLS"].split()[int(role[2:])]
    with open(env["LOG"],"a") as log:
        print(role,env["DATABASE_URL"],file=log)
"#;

fn suite(p: &Project, log: &Path, python: &str, workers: &str, split: bool) {
    let root = p.dir.path();
    common::write(root, ".fastgate/resources/scripts/publish.py", PUBLISH);
    common::write(root, ".gitignore", "__pycache__/\n.pytest_cache/\n");
    common::write(root, "conftest.py", HOOK);
    common::write(
        root,
        "test_api.py",
        r#"import os
def test_order():
    assert os.environ["DATABASE_URL"] in ["endpoint-1","endpoint-2"]
def test_other():
    assert True
"#,
    );
    let file = root.join(".fastgate/boundaries/api.toml");
    let old = fs::read_to_string(&file).unwrap();
    let prefix = old.split_once("runner=").unwrap().0;
    fs::write(&file,format!("{prefix}runner='pytest'\npaths=['test_api.py']\nexecutable='{python}'\nsplit={split}\nargs=['--numprocesses={workers}']\nenv={{LOG='{}'}}",log.display())).unwrap();
    common::commit(root, "unsplit pool");
}

/// Two workers and their controller take a process of 1 GiB each.
#[test]
#[cfg(target_os = "linux")]
fn whole_pytest_checks_the_entire_batch_before_the_first_start() {
    fixture(3, |p, root, log, env| {
        suite(p, log, "/bin/false", "2", false);
        let small = [common::FIXED_QUEUE, (common::LIGHT_JOBS.0, "2048")];
        let (doc, out) = p.json(RUN, &[env, &small].concat());
        let why = "3 processes must run at once, and the run's memory funds 2";
        assert!(
            !out.status.success() && doc.to_string().contains(why),
            "{doc}"
        );
        assert!(!root.join("events").exists());
    });
}

#[test]
fn split_pytest_is_still_blocked_before_a_resource_launch() {
    fixture(3, |p, root, log, env| {
        suite(p, log, "/bin/false", "2", true);
        let (doc, out) = p.json(RUN, env);
        assert!(
            !out.status.success() && doc.to_string().contains("not yet supported"),
            "{doc}"
        );
        assert!(!root.join("events").exists());
    });
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn whole_pytest_receives_the_controller_and_ordered_worker_urls() {
    let python = std::env::var("FG_PYTEST_PYTHON").unwrap();
    fixture(3, |p, root, log, env| {
        suite(p, log, &python, "2", false);
        let mut inherited = env.to_vec();
        inherited.push(common::FIXED_QUEUE);
        inherited.push((common::LIGHT_JOBS.0, "4096"));
        inherited.extend([
            ("DATABASE_URL", "wrong"),
            ("WORKER_DATABASE_URLS", "wrong"),
            ("PGSERVICE", "wrong"),
            ("OLD_DATABASE_URL", "wrong"),
            ("PGOPTIONS", "wrong"),
            ("SECRET_DSN", "host=wrong"),
            ("PYTEST_ADDOPTS", "-o log_cli=false"),
            ("PYTEST_XDIST_WORKER", "gw0"),
            ("PYTEST_XDIST_WORKER_COUNT", "7"),
            ("PYTEST_XDIST_TESTRUNUID", "stale"),
        ]);
        let env = &inherited[..];
        let (doc, out) = p.json(RUN, env);
        assert!(
            out.status.success(),
            "{} {}",
            doc["diagnostics"],
            doc["targets"][0]["log"]
                .as_str()
                .and_then(|p| fs::read_to_string(p).ok())
                .unwrap_or_default()
        );
        let mut rows = fs::read_to_string(log)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect::<Vec<_>>();
        rows.sort();
        assert_eq!(
            rows,
            ["controller endpoint-0", "gw0 endpoint-1", "gw1 endpoint-2"]
        );
        let events = || fs::read_to_string(root.join("events")).unwrap();
        let once = "start0\nstart1\nstart2\nstop2\nstop1\nstop0\n";
        assert_eq!(events(), once);
        common::assert_reused(&p.json(RUN, env).0, &["a"]);
        assert_eq!(events(), once);
        common::write(
            p.dir.path(),
            ".fastgate/resources/scripts/publish.py",
            &format!("{PUBLISH}\n# output projection v2\n"),
        );
        common::commit(p.dir.path(), "edit the projection");
        let (doc, out) = p.json(RUN, env);
        assert!(out.status.success(), "{doc}");
        assert_eq!(events(), once.repeat(2));
    });
}

#[test]
fn whole_pytest_reserves_memory_for_the_entire_batch_before_start() {
    fixture(3, |p, root, log, env| {
        suite(p, log, "/bin/false", "2", false);
        let mut limited = env.to_vec();
        limited.push(common::FIXED_QUEUE);
        limited.push((common::LIGHT_JOBS.0, "1024"));
        let (doc, out) = p.json(RUN, &limited);
        assert!(
            !out.status.success()
                && doc
                    .to_string()
                    .contains("3 processes must run at once, and the run's memory funds 1"),
            "{doc}"
        );
        assert!(!root.join("events").exists());
    });
}

#[test]
fn a_fixed_xdist_count_must_fit_the_copy_manifest() {
    for count in ["1", "3", "auto"] {
        fixture(3, |p, root, log, env| {
            suite(p, log, "/bin/false", count, false);
            let (doc, out) = p.json(&["check", "--json"], env);
            assert!(
                !out.status.success() && doc.to_string().contains("controller"),
                "{doc}"
            );
            assert!(!root.join("events").exists());
        });
    }
}

#[test]
fn guarded_python_discovery_has_no_private_exports() {
    fixture(3, |p, root, log, env| {
        suite(p, log, "/bin/false", "2", false);
        let dir = p.dir.path();
        let api = dir.join(".fastgate/boundaries/api.toml");
        fs::write(
            &api,
            fs::read_to_string(&api).unwrap().replace(
                "executable='/bin/false'",
                "wrap=['sh','wrap.sh']\ncache-inputs='never'",
            ),
        )
        .unwrap();
        common::write(dir, "poetry.lock", "");
        common::write(
            dir,
            "wrap.sh",
            r#"if test "$1" = poetry; then
    echo "probe=$DATABASE_URL" >> "$LOG"
    echo /bin/false
    exit 0
fi
echo "test=$DATABASE_URL" >> "$LOG"
exit 1
"#,
        );
        common::commit(dir, "guarded discovery");
        let mut fixed = env.to_vec();
        fixed.push(common::FIXED_QUEUE);
        fixed.push((common::LIGHT_JOBS.0, "4096"));
        let (doc, out) = p.json(RUN, &fixed);
        assert!(!out.status.success(), "{doc}");
        let events = fs::read_to_string(log).unwrap_or_else(|_| panic!("{doc}"));
        assert_eq!(events, "probe=\ntest=endpoint-0\n");
        assert_eq!(
            fs::read_to_string(root.join("events")).unwrap(),
            "start0\nstart1\nstart2\nstop2\nstop1\nstop0\n"
        );
    });
}

#[test]
fn a_filtered_xdist_batch_starts_no_copies() {
    fixture(3, |p, root, log, env| {
        suite(p, log, "/bin/false", "2", false);
        let mut fixed = env.to_vec();
        fixed.push(common::FIXED_QUEUE);
        fixed.push((common::LIGHT_JOBS.0, "4096"));
        let (doc, out) = p.json(&["run", "a", "--filter", "test_order", "--json"], &fixed);
        assert!(
            !out.status.success() && doc.to_string().contains("full test selection"),
            "{doc}"
        );
        assert!(!root.join("events").exists());
    });
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn one_pytest_process_can_filter_a_case_and_releases_after_failure() {
    let python = std::env::var("FG_PYTEST_PYTHON").unwrap();
    with_fixture(PRIVATE, |p, log, env| {
        common::write(
            p.dir.path(),
            ".fastgate/boundaries/api.toml",
            &format!(
                "paths=['test_api.py']\nresources=['web']\n[target.a]\nrunner='pytest'\nsplit=false\nparallel=false\nexecutable='{python}'\nenv={{LOG='{}'}}",
                log.display()
            ),
        );
        common::write(
            p.dir.path(),
            "test_api.py",
            r#"import os,pathlib
def test_order():
    data=pathlib.Path(os.environ['PRIVATE_FILE'])
    assert data.is_file()
    pathlib.Path(os.environ['LOG']).write_text(str(data))
def test_other():
    assert False
"#,
        );
        common::commit(p.dir.path(), "one pytest process");
        let mut fixed = env.to_vec();
        fixed.push(common::FIXED_QUEUE);
        fixed.push((common::LIGHT_JOBS.0, "1024"));
        let (doc, out) = p.json(&["run", "a", "--filter", "test_order", "--json"], &fixed);
        assert!(out.status.success(), "{doc}");
        let first = fs::read_to_string(log).unwrap();
        assert!(!Path::new(&first).exists());
        let (doc, out) = p.json(RUN, &fixed);
        assert_eq!(out.status.code(), Some(1), "{doc}");
        let next = fs::read_to_string(log).unwrap();
        assert_ne!(first, next);
        assert!(!Path::new(&next).exists());
    });
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_killed_pytest_process_cannot_hand_dirty_state_to_another_process() {
    let python = std::env::var("FG_PYTEST_PYTHON").unwrap();
    with_fixture(PRIVATE, |p, log, env| {
        common::write(
            p.dir.path(),
            ".fastgate/boundaries/api.toml",
            &format!(
                "paths=['*.py']\nresources=['web']\n[target.a]\nrunner='pytest'\nsplit=false\nparallel=false\nexecutable='{python}'\nenv={{LOG='{}'}}",
                log.display()
            ),
        );
        common::write(
            p.dir.path(),
            "test_a.py",
            r#"import os,pathlib
def test_die():
    pathlib.Path(os.environ["PRIVATE_FILE"]).write_text("dirty")
    pathlib.Path(os.environ["LOG"]).write_text("started")
    os._exit(11)
"#,
        );
        common::write(
            p.dir.path(),
            "test_b.py",
            r#"import os,pathlib
def test_other():
    pathlib.Path(os.environ["LOG"]).write_text(pathlib.Path(os.environ["PRIVATE_FILE"]).read_text())
"#,
        );
        common::commit(p.dir.path(), "controller death");
        let mut fixed = env.to_vec();
        fixed.push(common::FIXED_QUEUE);
        fixed.push((common::LIGHT_JOBS.0, "1024"));
        let (doc, out) = p.json(&["run", "a", "--json", "--no-fail-fast"], &fixed);
        assert!(!out.status.success(), "{doc}");
        assert_eq!(fs::read_to_string(log).unwrap(), "started");
    });
}

mod guard;

mod ranges;
