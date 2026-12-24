use super::*;

fn ranged(p: &Project, log: &Path, python: &str) {
    suite(p, log, python, "2", false);
    let root = p.dir.path();
    // Changing the fixture's queue budget must not also change the environment the suite sees.
    common::write(root, "fastgate.toml", "[cache]\nenv-mode='strict'\n");
    for (name, text) in [("acquire", BEGIN), ("retire", END)] {
        common::write(
            root,
            &format!(".fastgate/resources/scripts/{name}.sh"),
            &text.replace(
                "test \"$FASTGATE_COPIES\" = 3",
                "test \"$FASTGATE_COPY\" -lt \"$FASTGATE_COPIES\"",
            ),
        );
    }
    common::write(root, ".fastgate/resources/scripts/publish.py", &PUBLISH.replace(
        "    urls =", "    assert len(rows)==int(os.environ['FASTGATE_COPIES'])==int(os.environ['FASTGATE_COPY'])+1\n    urls ="
    ));
    common::write(root, "conftest.py", &HOOK.replace(
        "    assert env[\"WORKER_DATABASE_URLS\"]==\"endpoint-1 endpoint-2\"",
        "    urls=env['WORKER_DATABASE_URLS'].split()\n    assert urls==['endpoint-%d'%(i+1) for i in range(len(urls))]\n    if role!='controller': assert int(env['PYTEST_XDIST_WORKER_COUNT'])==len(urls)"
    ));
    common::write(
        root,
        "test_api.py",
        "import os\ndef test_copy():\n    assert os.environ['DATABASE_URL'] != 'endpoint-0'\n",
    );

    let file = root.join(".fastgate/boundaries/api.toml");
    let text = fs::read_to_string(&file).unwrap();
    fs::write(
        file,
        text.replace("args=['--numprocesses=2']", "").replace(
            "paths=['client.sh']",
            "paths=['client.sh','conftest.py','test_api.py']",
        ),
    )
    .unwrap();
    let file = root.join(".fastgate/resources/team/web.yaml");
    let text = fs::read_to_string(&file).unwrap();
    fs::write(
        file,
        text.replace("copies: 3", "copies: { min: 2, max: 5 }"),
    )
    .unwrap();
    common::commit(root, "size the pool from the grant");
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn ranged_pytest_runs_at_granted_width_and_reuses_across_widths() {
    let python = std::env::var("FG_PYTEST_PYTHON").unwrap();
    fixture(4, |p, root, log, env| {
        ranged(p, log, &python);
        let env = [env, &[common::FIXED_QUEUE]].concat();
        let tight = [&env[..], &[(common::LIGHT_JOBS.0, "4096")]].concat();
        let wide = [&env[..], &[(common::LIGHT_JOBS.0, "8192")]].concat();
        let (doc, out) = p.json(RUN, &tight);
        assert!(out.status.success(), "{doc}");
        let events = || fs::read_to_string(root.join("events")).unwrap();
        let once = "start0\nstart1\nstart2\nstop2\nstop1\nstop0\n";
        assert_eq!(events(), once);
        let rows = fs::read_to_string(log).unwrap();
        for row in ["controller endpoint-0", "gw0 endpoint-1", "gw1 endpoint-2"] {
            assert!(rows.lines().any(|r| r == row), "{rows}");
        }
        common::assert_reused(&p.json(RUN, &wide).0, &["a"]);
        assert_eq!(events(), once);
        fs::write(log, "").unwrap();
        let (doc, out) = p.json(&["run", "a", "--no-cache", "--json"], &wide);
        assert!(out.status.success(), "{doc}");
        assert_eq!(
            events(),
            format!(
                "{once}start0\nstart1\nstart2\nstart3\nstart4\nstop4\nstop3\nstop2\nstop1\nstop0\n"
            )
        );
        let rows = fs::read_to_string(log).unwrap();
        assert_eq!(rows.lines().count(), 5, "{rows}");
        for i in 0..4 {
            assert!(
                rows.lines()
                    .any(|r| r == format!("gw{i} endpoint-{}", i + 1)),
                "{rows}"
            );
        }
    });
}

#[test]
fn killed_ranged_batch_recovers_recorded_count() {
    fixture(4, |p, root, log, env| {
        ranged(p, log, "/bin/false");
        let tight = [env, &[common::FIXED_QUEUE, (common::LIGHT_JOBS.0, "4096")]].concat();
        kill_and_recover_three(p, root, log, &tight, env);
    });
}

/// The target `holder` needs one of the run's four threads and ends once the pool's first copy has
/// started. So three workers run beside it, with a copy each and one for their controller.
#[test]
fn a_range_starts_on_the_threads_that_are_free_with_a_copy_for_each() {
    fixture(4, |p, root, log, env| {
        ranged(p, log, "/bin/false");
        let events = root.join("events");
        let until = format!("until [ -s {} ]; do sleep 0.05; done", events.display());
        let holder = "paths=['beside.txt']\n[target.holder]\nrunner='command'\nparallel=false\n";
        let holder = format!("{holder}timeout='20s'\ncommand=['sh','-c','{until}']\n");
        common::write(p.dir.path(), ".fastgate/boundaries/beside.toml", &holder);
        common::write(p.dir.path(), "beside.txt", "");
        common::write(
            p.dir.path(),
            "fastgate.toml",
            "[machine]\ncpu='4'\n[cache]\nenv-mode='strict'\n",
        );
        common::commit(p.dir.path(), "a target beside the pool");
        let grant = [env, &[common::FIXED_QUEUE, (common::LIGHT_JOBS.0, "8192")]].concat();
        let (doc, _) = p.json(&["run", "a", "holder", "--no-fail-fast", "--json"], &grant);
        let holder = doc["targets"]
            .as_array()
            .and_then(|all| all.iter().find(|t| t["name"] == "holder"))
            .unwrap_or_else(|| panic!("{doc}"));
        assert_eq!(holder["status"], "passed", "{doc}");
        assert_eq!(holder["in_run_queue_reason"], "setup", "{doc}");
        let events = fs::read_to_string(events).unwrap();
        assert_eq!(events.matches("start").count(), 4, "{events}");
        assert_eq!(events.matches("stop").count(), 4, "{events}");
    });
}

/// Two Rust cases hold two of the run's five threads until the pool's first copy has started. The
/// pool could use four and needs three. The three targets before it hold those until both cases run,
/// so it is ready with three threads free.
#[test]
fn a_range_starts_on_the_threads_that_rust_cases_leave_free() {
    fixture(4, |p, root, log, env| {
        ranged(p, log, "/bin/false");
        let checkout = p.dir.path();
        let pool = checkout.join(".fastgate/resources/team/web.yaml");
        let text = fs::read_to_string(&pool).unwrap();
        fs::write(pool, text.replace("min: 2", "min: 4")).unwrap();
        let events = root.join("events");
        fs::write(&events, "").unwrap();
        let on = |name: &str| root.join(name).display().to_string();
        let case = |name: &str| {
            format!(
                "#[test]\nfn {name}() {{\n    std::fs::write({:?}, \"\").unwrap();\n    \
                 while std::fs::read({:?}).unwrap().is_empty() {{\n        \
                 std::thread::sleep(std::time::Duration::from_millis(20));\n    }}\n}}\n",
                on(name),
                events.display()
            )
        };
        let cases = format!("#![cfg(test)]\n{}{}", case("one"), case("two"));
        common::cargo::write_workspace(checkout, &[("cases", "", &cases)]);
        common::cargo::generate_lockfile(checkout);
        let mut targets = String::from(
            "paths=['cases','Cargo.toml','Cargo.lock']\n\
             [target.cases]\nrunner='rust'\npackages=['cases']\ntimeout='60s'\n",
        );
        let until = format!("until [ -e {} ] && [ -e {} ]", on("one"), on("two"));
        for name in ["x", "y", "z"] {
            targets += &format!(
                "[target.{name}]\nrunner='command'\ntimeout='60s'\n\
                 command=['sh','-c','{until}; do sleep 0.05; done']\n"
            );
        }
        common::write(checkout, ".fastgate/boundaries/beside.toml", &targets);
        let config = "[machine]\ncpu='5'\n[cache]\nenv-mode='strict'\n";
        common::write(checkout, "fastgate.toml", config);
        common::commit(checkout, "Rust cases beside the pool");
        let homes = common::fixture::tool_homes();
        let homes = homes
            .iter()
            .map(|(key, home)| (*key, home.to_str().unwrap()));
        let queue = [common::FIXED_QUEUE, (common::LIGHT_JOBS.0, "16384")];
        let grant: Vec<_> = env.iter().copied().chain(queue).chain(homes).collect();
        let args = "run x y z a cases --no-fail-fast --json";
        let (doc, _) = p.json(&args.split(' ').collect::<Vec<_>>(), &grant);
        let targets = doc["targets"].as_array();
        let targets = targets.unwrap_or_else(|| panic!("{doc}"));
        let cases = targets.iter().find(|t| t["name"] == "cases").unwrap();
        assert_eq!(cases["status"], "passed", "{doc}");
        let events = fs::read_to_string(events).unwrap();
        assert_eq!(events.matches("start").count(), 4, "{events}");
        assert_eq!(events.matches("stop").count(), 4, "{events}");
    });
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn one_worker_runs_with_a_controller_and_late_loss_earns_no_pass() {
    let python = std::env::var("FG_PYTEST_PYTHON").unwrap();
    fixture(1, |p, root, log, env| {
        ranged(p, log, &python);
        let grant = [env, &[common::FIXED_QUEUE, (common::LIGHT_JOBS.0, "4096")]].concat();
        let (doc, out) = p.json(RUN, &grant);
        assert!(out.status.success(), "{doc}");
        let once = "start0\nstart1\nstop1\nstop0\n";
        let events = || fs::read_to_string(root.join("events")).unwrap();
        assert_eq!(events(), once);
        let file = p.dir.path().join(".fastgate/resources/team/web.yaml");
        let recipe = fs::read_to_string(&file).unwrap();
        fs::write(file, recipe.replace("max: 5", "max: 4")).unwrap();
        common::commit(p.dir.path(), "change only the declared upper bound");
        let (doc, out) = p.json(RUN, &grant);
        assert!(out.status.success(), "{doc}");
        assert_eq!(events(), once.repeat(2));
        let file = p.dir.path().join("conftest.py");
        let hook = fs::read_to_string(&file).unwrap();
        fs::write(file, format!("{hook}\ndef pytest_sessionfinish(session):\n    if os.environ.get('PYTEST_XDIST_WORKER')=='gw0': os._exit(11)\n")).unwrap();
        common::commit(p.dir.path(), "kill the only worker on its way out");
        for n in 3..=4 {
            let (doc, out) = p.json(RUN, &grant);
            assert!(
                !out.status.success() && doc.to_string().contains("worker gw0"),
                "{doc}"
            );
            assert_eq!(events(), once.repeat(n));
        }
    });
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn two_ranged_suites_can_use_the_same_read_only_service() {
    let python = std::env::var("FG_PYTEST_PYTHON").unwrap();
    fixture(2, |p, root, log, env| {
        ranged(p, log, &python);
        let dir = p.dir.path();
        common::write(
            dir,
            ".fastgate/resources/catalog.yaml",
            "inputs: []\nshare: run\nstart: [{run: [sh, -c, 'echo CATALOG=$FASTGATE_ID > \"$FASTGATE_ENV\"']}]\nstop: []",
        );
        let file = dir.join(".fastgate/boundaries/api.toml");
        let text = fs::read_to_string(&file)
            .unwrap()
            .replace("resources=['web']", "resources=['web','catalog']");
        let (_, suite) = text.split_once("[target.a]").unwrap();
        fs::write(file, format!("{text}\n[target.b]{suite}")).unwrap();
        common::write(
            dir,
            "test_api.py",
            "import os\ndef test_catalog():\n    assert os.environ['CATALOG']\n",
        );
        common::commit(dir, "share a catalog between two private pools");
        let grant = [env, &[common::FIXED_QUEUE, (common::LIGHT_JOBS.0, "8192")]].concat();
        let (doc, out) = p.json(&["run", "a", "b", "--json"], &grant);
        assert!(out.status.success(), "{doc}");
        let events = fs::read_to_string(root.join("events")).unwrap();
        for i in 0..3 {
            assert_eq!(
                events.matches(&format!("start{i}\n")).count(),
                2,
                "{events}"
            );
            assert_eq!(events.matches(&format!("stop{i}\n")).count(), 2, "{events}");
        }
    });
}
