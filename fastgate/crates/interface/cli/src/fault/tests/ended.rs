//! What the report of a command says by its end: a stop at a memory limit, and a bug.

use super::super::ended::stopped_with_room;
use super::super::{Found, Kind, all};
use super::{GIB, NONE, kinds, names_nothing, widths};
use fastgate_base::widths::Widths;
use serde_json::{Value, json};

/// A run that was stopped with two GiB after a minute, and got `second` bytes `after` milliseconds
/// later.
fn stopped(second: u64, after: u64) -> Option<Found> {
    let widths = widths(&[
        ("waited", 0, 0, Value::Null),
        ("started", 1_000, 2 * GIB, Value::Null),
        ("waited", 61_000, 0, Value::Null),
        ("started", 61_000 + after, second, Value::Null),
    ]);
    let doc = json!({"exit_code": 0, "diagnostics": [again()]});
    stopped_with_room(&doc, "run", Some(&widths))
}

fn again() -> Value {
    json!({"code": "FG8038", "severity": "warning", "cause": "the run payroll was stopped"})
}

#[test]
fn a_stop_at_fastgates_own_limit_with_more_memory_free_at_once_is_a_fault() {
    let found = stopped(4 * GIB, 500).expect("a fault");
    names_nothing(&found);
    let title = "A run was stopped at fastgate's own memory limit while the computer had room";
    assert_eq!(
        (found.kind, found.title.as_str()),
        (Kind::StoppedWithRoom, title)
    );
    let told = "It had begun with 2.0 GiB. fastgate began it once more with 4.0 GiB after a wait of \
                500ms, so that much was free, and then it came to a verdict. The first try cost \
                1m00s.";
    assert_eq!(found.happened, format!("{title}. {told}"));
}

#[test]
fn a_stop_for_memory_that_was_not_free_or_is_not_proven_is_no_fault() {
    assert_eq!(stopped(2 * GIB, 500), None, "no more than before");
    assert_eq!(stopped(4 * GIB, 8_000), None, "it waited for the room");
    let once = widths(&[("started", 0, GIB, Value::Null)]);
    let twice = widths(&[
        ("started", 0, GIB, Value::Null),
        ("started", 60_000, 2 * GIB, Value::Null),
    ]);
    let of = |exit: u8, rows: Value, widths: Option<&Widths>| {
        let doc = json!({"exit_code": exit, "diagnostics": rows});
        stopped_with_room(&doc, "run", widths).is_some()
    };
    assert!(
        of(1, json!([again()]), Some(&twice)),
        "the tests failed in the end"
    );
    assert!(!of(3, json!([again()]), Some(&twice)), "no verdict");
    assert!(!of(0, json!([]), Some(&twice)), "no stop");
    assert!(!of(0, json!([again()]), Some(&once)), "one start");
    assert!(!of(0, json!([again()]), None), "nothing recorded");
}

#[test]
fn a_crash_and_an_internal_error_are_faults_and_no_other_error_is() {
    let cause = "no file /home/ana/payroll/x";
    let error = |code: &str| json!({"code": code, "severity": "error", "cause": cause});
    let run = |row: Value| all(&json!({"exit_code": 3, "diagnostics": [row]}), None);
    let gate = |row: Value| {
        let rung = json!({"name": "test", "details": {"diagnostics": [row]}});
        all(
            &json!({"exit_code": 3, "diagnostics": [], "rungs": [rung]}),
            None,
        )
    };
    for found in [run(error("FG1900")), gate(error("FG1900"))] {
        names_nothing(&found[0]);
        assert_eq!(found[0].title, "fastgate crashed (FG1900)");
    }
    let found = run(error("FG1999"));
    names_nothing(&found[0]);
    assert_eq!(found[0].title, "fastgate hit an internal error (FG1999)");
    for code in ["FG6010", "FG8020", "FG1014"] {
        assert_eq!(kinds(&run(error(code))), NONE, "{code}");
    }
    let mut warning = error("FG1999");
    warning["severity"] = json!("warning");
    assert_eq!(kinds(&run(warning)), NONE);
}
