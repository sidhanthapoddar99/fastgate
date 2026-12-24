//! A first run knows no times. Files that wait behind a long one go to a process of their own.

use super::{Ran, Suite};
use std::path::Path;

/// Twelve files of one size, so each of three processes gets four, and the first one gets `test_a`,
/// `test_d`, `test_g` and `test_j`. Each file notes its process in `log`, once.
struct Twelve {
    log: tempfile::TempDir,
    files: Vec<(String, String)>,
}

impl Twelve {
    fn new() -> Self {
        let log = tempfile::tempdir().expect("a folder");
        let place = log.path().display();
        let test = |name: char| {
            let code = format!(
                "import os, pathlib, time\n\nLOG = pathlib.Path('{place}')\nWORKER = ['PYTEST_XDIST_WORKER', 'PYTEST_XDIST_WORKER_COUNT']\n\n\ndef test_ok():\n    \
                 note = ' of '.join(os.environ.get(name, '') for name in WORKER)\n    \
                 with open(LOG / '{name}', 'x') as file:\n        file.write(note)\n    time.sleep(0.6)\n"
            );
            (format!("test_{name}.py"), code)
        };
        let files = ('a'..='l').map(test).collect();
        Self { log, files }
    }

    /// `test_a` runs until `name` is there, or fails after ten seconds.
    fn waits_for(&mut self, name: &str) {
        self.files[0].1.push_str(&format!(
            "    for _ in range(100):\n        if (LOG / '{name}').exists(): return\n        \
             time.sleep(0.1)\n    raise AssertionError('no {name}')\n"
        ));
    }

    fn suite(&self, more: &[(&str, &str)]) -> Suite {
        let longest = self.files.iter().map(|(_, text)| text.len()).max();
        let size = longest.expect("files") + 100_000;
        let fill = |text: &String| format!("{text}#{}\n", "x".repeat(size - text.len()));
        let files: Vec<_> = self
            .files
            .iter()
            .map(|(name, text)| (name.as_str(), fill(text)))
            .collect();
        let files = files.iter().map(|(name, text)| (*name, text.as_str()));
        Suite::new(&files.chain(more.iter().copied()).collect::<Vec<_>>())
    }

    /// The process that ran this file.
    fn of(&self, name: &str) -> String {
        std::fs::read_to_string(self.log.path().join(name)).expect("it ran")
    }
}

fn processes(ran: &Ran) -> usize {
    ran.log.matches("test session starts").count()
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn files_behind_a_long_one_run_in_the_place_of_a_process_that_ended() {
    let mut twelve = Twelve::new();
    twelve.waits_for("j");
    let suite = twelve.suite(&[]);
    let ran = suite.run(&[]);
    assert_eq!(ran.exit, 0, "{:#}\n{}", ran.doc, ran.log);
    ran.cases(12, &[]);
    assert!(processes(&ran) > 3, "{}", ran.log);
    assert_eq!(twelve.of("a"), "gw0 of 3");
    // No two processes that run at once have one name, so the new one has that of an ended one.
    assert!(["gw1 of 3", "gw2 of 3"].contains(&&*twelve.of("j")));
    let groups = suite.records()["groups"].clone();
    let groups = groups.as_array().expect("groups");
    assert_eq!(groups[0].as_array().expect("files")[0], "test_a.py");
    let files: usize = groups
        .iter()
        .map(|group| group.as_array().expect("files").len())
        .sum();
    assert_eq!((groups.len(), files), (processes(&ran), 12));
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_file_that_was_taken_and_misses_its_neighbour_is_looked_at_again() {
    let mut twelve = Twelve::new();
    twelve.waits_for("j");
    let [first, .., last] = &mut twelve.files[..10] else {
        panic!("ten files");
    };
    first
        .1
        .push_str("\n\nimport builtins\nbuiltins.left_by_a = True\n");
    // The second look runs both files once more.
    let twice = |text: &mut String| *text = text.replace("'x')", "'w')");
    twice(&mut first.1);
    last.1
        .push_str("    import builtins\n    assert hasattr(builtins, 'left_by_a')\n");
    twelve.files.iter_mut().for_each(|file| twice(&mut file.1));
    let suite = twelve.suite(&[]);
    let ran = suite.run(&[]);
    assert_eq!(ran.exit, 0, "{:#}\n{}", ran.doc, ran.log);
    ran.cases(12, &[])
        .says("test_j.py failed in its group and passes after test_a.py");
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_process_that_dies_right_after_its_claim_leaves_no_green_run() {
    // `test_j` was taken, and `test_e` is in a process that lost nothing.
    for (name, dies) in [("j", true), ("e", false)] {
        let mut twelve = Twelve::new();
        twelve.waits_for("gone");
        let place = twelve.log.path().display().to_string();
        let conftest = format!(
            "import os, pathlib, pytest\n\n\n@pytest.hookimpl(hookwrapper=True)\n\
             def pytest_runtest_protocol(item):\n    if item.path.name == 'test_{name}.py':\n        \
             pathlib.Path('{place}', 'gone').touch()\n        os.kill(os.getpid(), 9)\n    yield\n"
        );
        let ran = twelve.suite(&[("conftest.py", &conftest)]).run(&[]);
        assert_eq!(ran.exit, 3, "{name}: {:#}\n{}", ran.doc, ran.log);
        ran.says(&format!("these test files did not run: test_{name}.py"));
        assert!(!Path::new(&place).join(name).exists());
        assert!(!dies || processes(&ran) > 3, "{}", ran.log);
    }
}
