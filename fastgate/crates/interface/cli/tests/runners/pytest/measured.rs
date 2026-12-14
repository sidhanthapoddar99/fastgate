//! What a run of pytest reserves, and what it says of its time.

use super::*;

const PASS: &str = "def test_ok(): pass\n";

/// Every stage of the run by its name, with its target.
fn stages(doc: &Value) -> Vec<(&str, &str)> {
    let all = doc["stages"].as_array().expect("stages").iter();
    all.map(|stage| {
        let text = |key: &str| stage[key].as_str().unwrap_or_default();
        (text("name"), text("target"))
    })
    .collect()
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_run_reserves_its_own_threads_and_reports_when_it_tested() {
    let suite = Suite::new(&[("test_a.py", PASS), ("test_b.py", PASS)]);
    let ran = suite.run(&[]);
    assert_eq!(ran.exit, 0, "{:#}", ran.doc);
    assert_eq!(ran.doc["width"], 3, "{:#}", ran.doc);
    assert!(
        stages(&ran.doc).contains(&("pytest", "py")),
        "{:#}",
        ran.doc
    );
}
