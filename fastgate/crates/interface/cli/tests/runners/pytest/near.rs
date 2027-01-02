//! A run over a change keeps the project's own order in each group, so a failure is certain where
//! it stands.

use super::{Suite, heavy};
use crate::common::git;

/// Every file sleeps, so groups save time on each run, not only on the first guess, which the
/// filler makes.
const SLOW: &str = "import time\n\ndef test_slow(): time.sleep(0.4)\n";
/// `test_z.py` alone imports what changes.
const NEAR: &str = "from shop import price\n\ndef test_price(): assert price() == 1\n";

/// Seven files that passed in three groups, and then an edit of `shop.py` to `price`.
fn edited(price: &str) -> Suite {
    let (slow, near) = (heavy(1, SLOW), heavy(1, &format!("{NEAR}\n{SLOW}")));
    let names = [
        "test_a.py",
        "test_b.py",
        "test_c.py",
        "test_d.py",
        "test_e.py",
        "test_f.py",
    ];
    // An order of our own would come from a scan beside the processes. The pause lets it answer.
    let pause = "import time\n\ndef pytest_collection(session):\n    time.sleep(1)\n";
    let mut files = vec![
        ("shop.py", "def price():\n    return 1\n"),
        ("conftest.py", pause),
    ];
    files.extend(names.iter().map(|name| (*name, slow.as_str())));
    files.push(("test_z.py", &near));
    let suite = Suite::new(&files);
    suite.run(&[]).is(0, 3).cases(8, &[]);
    suite.write("shop.py", &format!("def price():\n    return {price}\n"));
    git(suite.0.dir.path(), &["commit", "-qam", "an edit"]);
    suite
}

/// The files of the last run's group that holds `test_z.py`, in the order they ran.
fn group(suite: &Suite) -> Vec<String> {
    let groups: Vec<Vec<String>> =
        serde_json::from_value(suite.records()["groups"].clone()).expect("the groups");
    let mut groups = groups.into_iter();
    let mine = groups.find(|group| group.iter().any(|file| file == "test_z.py"));
    let mine = mine.expect("a group with the importing file");
    // Alone in its group it would prove nothing about the order.
    assert!(mine.len() > 1, "{mine:?}");
    mine
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_run_over_a_change_keeps_the_projects_own_order() {
    let suite = edited("1  # cheaper soon");
    let ran = suite.changed("HEAD~1");
    ran.is(0, 3).cases(8, &[]);
    let group = group(&suite);
    assert!(group.is_sorted(), "{group:?}\n{}", ran.log);
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_test_that_the_change_breaks_is_red_without_a_second_look() {
    let suite = edited("2");
    group(&suite);
    let root = suite.0.dir.path();
    let ran = suite.launch(
        root,
        &["run", "--only", "tests", "--json", "--changed", "HEAD~1"],
    );
    assert_eq!(ran.exit, 1, "{:#}\n{}", ran.doc, ran.log);
    let failure = &ran.doc["failures"][0]["case"];
    assert_eq!(failure, "test_z.py test_price", "{:#}", ran.doc);
    assert!(!ran.log.contains("once more"), "{}", ran.log);
}
