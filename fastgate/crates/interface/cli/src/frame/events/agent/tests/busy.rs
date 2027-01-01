//! What the last line says of the threads that a run was allowed and used.

use super::super::busy_text;
use serde_json::{Value, json};

/// 160 s of processor time in the 90 s past the line, with 4 threads for 30 s and 12 for 60 s. What
/// ran at once at most, and the time in line, are no part of that.
#[test]
fn a_run_says_what_it_was_allowed_and_the_part_of_it_that_worked() {
    let width = |kind: &str, at_ms: u64, threads: u32| {
        json!({
            "kind": kind, "at_ms": at_ms, "threads": threads,
            "memory_bytes": 1, "queue_saw": null,
        })
    };
    let entries = [width("started", 0, 4), width("changed", 30_000, 12)];
    let mut run = json!({
        "width": 12, "effective_width": 1.6, "waiting_share": 0.1,
        "threads_used": 1.78, "threads_allowed": 9.33, "threads_maximum": 12,
        "widths": {"entries": entries, "left_out": 0},
    });
    let said = "threads 4 to 12 of 12, 19% used · idle 10% of the time";
    assert_eq!(busy_text(&run), said);
    // Nobody knows how its threads changed, as in a run inside another run and in an old record.
    run["threads_allowed"] = Value::Null;
    assert_eq!(busy_text(&run), "width 1.6 · idle 10% of the time");
    // A target that ran was not measured.
    run["threads_allowed"] = json!(9.33);
    for field in ["threads_used", "effective_width", "waiting_share"] {
        run[field] = Value::Null;
    }
    assert_eq!(busy_text(&run), "threads 4 to 12 of 12, used unknown");
    run["threads_allowed"] = Value::Null;
    assert_eq!(busy_text(&run), "width unknown");
}
