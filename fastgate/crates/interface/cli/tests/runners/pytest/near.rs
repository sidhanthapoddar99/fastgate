//! A run over a change starts the test files nearest it first in each group.

use super::{Suite, heavy};
use crate::common::git;

/// Every file sleeps, so groups save time on each run, not only on the first guess, which the
/// filler makes.
const SLOW: &str = "import time\n\ndef test_slow(): time.sleep(0.4)\n";

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_test_that_imports_the_changed_module_runs_first_in_its_group() {
    let slow = heavy(1, SLOW);
    let near = heavy(
        1,
        &format!("from shop import price\n\n{SLOW}\ndef test_price(): assert price() == 1\n"),
    );
    // The scan runs beside the processes, and one that finishes collecting first keeps its order.
    // A pause at the start of collection gives the scan the time it needs on a loaded machine.
    let mut files = vec![
        ("shop.py", "def price():\n    return 1\n"),
        (
            "conftest.py",
            "import time\n\ndef pytest_collection(session):\n    time.sleep(1)\n",
        ),
    ];
    let names = [
        "test_a.py",
        "test_b.py",
        "test_c.py",
        "test_d.py",
        "test_e.py",
        "test_f.py",
    ];
    files.extend(names.iter().map(|name| (*name, slow.as_str())));
    files.push(("test_z.py", &near));
    let suite = Suite::new(&files);
    suite.run(&[]).is(0, 3).cases(8, &[]);
    suite.write("shop.py", "def price():\n    return 1  # cheaper soon\n");
    git(suite.0.dir.path(), &["commit", "-qam", "an edit"]);
    let ran = suite.changed("HEAD~1");
    ran.is(0, 3).cases(8, &[]);
    let groups = suite.records()["groups"].clone();
    let groups = groups.as_array().expect("the groups of the last run");
    let names = |group: &serde_json::Value| {
        let files = group.as_array().expect("a group").iter();
        files
            .map(|file| file.as_str().expect("a file").to_owned())
            .collect::<Vec<_>>()
    };
    let mine = groups
        .iter()
        .map(names)
        .find(|group| group.contains(&"test_z.py".to_owned()));
    let mine = mine.expect("a group with the importing file");
    // Alone in its group it would prove nothing about the order.
    assert!(mine.len() > 1, "{groups:?}");
    assert_eq!(mine[0], "test_z.py", "{groups:?}\n{}", ran.log);
}
