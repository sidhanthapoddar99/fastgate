//! How many threads one pytest gets, by the workers that its flags ask for.

use super::super::{rust_group, rust_pool};
use super::{Suite, boundary, environment};
use crate::common::{FIXED_QUEUE, RUN_MEMORY, git, target, write};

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
