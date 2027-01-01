//! What the last line says of the threads that a run used.

use super::super::busy_text;
use serde_json::{Value, json};

/// 160 s of processor time in the 90 s past the line, with 4 threads for 30 s and 12 for 60 s. What
/// ran at once at most, and the time in line, are no part of that.
#[test]
fn the_width_of_a_run_is_held_against_the_threads_it_was_allowed_on_average() {
    let mut run = json!({
        "width": 12, "effective_width": 1.6, "waiting_share": 0.1,
        "threads_used": 1.78, "threads_allowed": 9.33,
    });
    assert_eq!(busy_text(&run), "width 1.8 of 9.3 · idle 10%");
    // Nobody knows how its threads changed, as in a run inside another run.
    run["threads_allowed"] = Value::Null;
    assert_eq!(busy_text(&run), "width 1.6 · idle 10%");
    // A target that ran was not measured.
    run["threads_allowed"] = json!(9.33);
    for field in ["threads_used", "effective_width", "waiting_share"] {
        run[field] = Value::Null;
    }
    assert_eq!(busy_text(&run), "width unknown");
}
