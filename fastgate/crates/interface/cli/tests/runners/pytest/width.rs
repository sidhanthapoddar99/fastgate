//! How many threads one pytest gets, by the workers that its flags ask for.

use super::super::{rust_group, rust_pool};
use super::{Suite, boundary, environment};
use crate::common::{FIXED_QUEUE, RUN_MEMORY, git, target, write};

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn loadfile_starts_one_worker_and_imports_only_the_chosen_test_file() {
    let mark = "from pathlib import Path\nPath(__file__).with_suffix('.loaded').touch()\n";
    let chosen = format!(
        "{mark}def test_one(request, local, plugin):\n    \
         assert request.config.workerinput['workercount'] == 1\n"
    );
    let fixture = |name| format!("import pytest\n@pytest.fixture\ndef {name}(): return True\n");
    let skipped = format!("{mark}def test_skipped(): assert False\n");
    let suite = Suite::with(
        "split: false, flags: ['--numprocesses=auto', '--dist=loadfile']",
        &[
            ("conftest.py", "pytest_plugins = ['support']\n"),
            ("support.py", &fixture("plugin")),
            ("here/conftest.py", &fixture("local")),
            ("beside/conftest.py", mark),
            ("here/test_one.py", &chosen),
            ("here/test_two.py", &skipped),
            ("beside/test_three.py", &skipped),
        ],
    );
    let run = |text| suite.run(&["--no-cache", "--filter", text]);
    run("here/test_one.py").is(0, 1).cases(1, &[]);
    let root = suite.0.dir.path();
    let loaded = |file: &str| root.join(file).with_extension("loaded").exists();
    assert!(loaded("here/test_one.py"));
    assert!(loaded("beside/conftest.py"));
    assert!(!loaded("here/test_two.py"));
    assert!(!loaded("beside/test_three.py"));
    let miss = run("no_such_test");
    assert_eq!(miss.exit, 2, "{:#}\n{}", miss.doc, miss.log);
    miss.says("FG6030");
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn the_default_distribution_can_give_three_workers_tests_from_one_file() {
    let selected = "from pathlib import Path\n\n\
                    def test_one(request):\n    \
                    Path('workers').write_text(str(request.config.workerinput['workercount']))\n\
                    def test_two(): pass\ndef test_three(): pass\n";
    let suite = Suite::with(
        "split: false, flags: ['--numprocesses=auto']",
        &[
            ("test_selected.py", selected),
            ("test_other.py", "def test_other(): pass\n"),
        ],
    );
    suite.0.machine("cpu=4");
    let workers = || std::fs::read_to_string(suite.0.dir.path().join("workers")).unwrap();
    suite.run(&[]).is(0, 1).cases(4, &[]);
    assert_eq!(workers(), "4");
    suite
        .run(&["--filter", "test_selected.py"])
        .is(0, 1)
        .cases(3, &[]);
    assert_eq!(workers(), "3");
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_lone_suite_with_two_known_tests_gets_two_threads_from_the_queue() {
    let tests = "def test_one(): pass\ndef test_two(): pass\n";
    let suite = Suite::with(
        "split: false, flags: ['--numprocesses=auto']",
        &[("test_pair.py", tests)],
    );
    suite.0.machine("cpu=8");
    suite.run(&["--no-cache"]).is(0, 1).cases(2, &[]);
    let second = suite.run(&["--no-cache"]);
    second.is(0, 1).cases(2, &[]);
    assert_eq!(second.doc["width"], 2, "{:#}", second.doc);
}

/// The tests of three Rust groups get threads while a pytest runs that started before them. pytest
/// ends only when each of them has run, so it would wait for ever if it held all four threads. Without
/// workers it holds one, and then all four tests run at once.
#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn the_tests_of_rust_groups_run_beside_one_pytest_that_started_first() {
    let python = environment();
    let crates = ["alpha", "beta", "gamma"];
    for (flags, at_once) in [("", 4), (", flags: ['--numprocesses=auto']", 2)] {
        let rust = crates.map(|name| format!("{name}: {{ packages: [{name}] }}\n"));
        let py = boundary("", &format!("split: false{flags}"));
        let config: [(&str, &str); 3] = [
            ("fastgate.yaml", "checks: { case-limit: 2m }\n"),
            ("boundaries/py.yaml", &py),
            ("boundaries/rust.yaml", &rust_pool::boundary(&rust.concat())),
        ];
        // pytest's mark is there first, because the three have to be built.
        let sources = crates.map(|name| {
            let meets = format!("marks::mark_and_wait(\"{name}\", {at_once});");
            (name, format!("#[test] fn meets() {{ {meets} }}\n"))
        });
        let sources: Vec<_> = (sources.iter())
            .map(|(name, text)| (*name, text.as_str()))
            .collect();
        let sample = rust_pool::workspace_of(&config, &sources);
        sample.machine("cpu=4");
        let root = sample.dir.path();
        let meets = "import pathlib, time\n\ndef test_meets():\n    \
                     marks = pathlib.Path(__file__).with_name('case-marks')\n    \
                     marks.mkdir(exist_ok=True)\n    (marks / 'py').touch()\n    \
                     while len(list(marks.iterdir())) < 4: time.sleep(0.02)\n";
        write(root, "test_meets.py", meets);
        write(
            root,
            "pytest.ini",
            "[pytest]\naddopts = -p no:cacheprovider\n",
        );
        git(root, &["add", "."]);
        git(root, &["commit", "-qm", "a pytest"]);
        let path = std::env::var("PATH").expect("a PATH");
        let names = ["py.unit", "rust.alpha", "rust.beta", "rust.gamma"];
        let env = [
            ("PATH", &*path),
            ("VIRTUAL_ENV", python.to_str().expect("a plain path")),
            FIXED_QUEUE,
            RUN_MEMORY,
        ];
        let (doc, exit) = rust_group::run_with(&sample, &names, &env);
        assert_eq!(exit, 0, "{flags}: {doc:#}");
        for name in names {
            let passed = &target(&doc, name)["cases"]["passed"];
            assert_eq!(passed, 1, "{flags} {name}: {doc:#}");
        }
    }
}

/// `auto` and `logical` are one worker for each thread that the check got. A number of the project's
/// own wins, in the flags and in the variable that xdist reads.
#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn one_pytest_starts_the_workers_that_its_flags_ask_for() {
    let own = ", env: { PYTEST_XDIST_AUTO_NUM_WORKERS: '2' }";
    for (words, keys, workers) in [
        ("'--numprocesses=auto'", "", 3),
        ("'-n', 'logical'", "", 3),
        ("'-nauto', '--maxprocesses=2'", "", 2),
        ("'-n2'", "", 2),
        ("'--numprocesses=auto'", own, 2),
    ] {
        let test = format!(
            "import os\n\ndef test_ok():\n    \
             assert os.environ['PYTEST_XDIST_WORKER_COUNT'] == '{workers}'\n"
        );
        let keys = format!("split: false, flags: [{words}]{keys}");
        let ran = Suite::with(&keys, &[("test_a.py", &test)]).run(&[]);
        assert_eq!(ran.exit, 0, "{words}: {:#}\n{}", ran.doc, ran.log);
        ran.cases(1, &[]);
    }
}
