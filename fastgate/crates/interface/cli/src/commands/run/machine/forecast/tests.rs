//! Which reports prove that a run did its whole work.

use super::Judged;
use serde_json::{Value, json};

fn target(status: &str, failed: u64, not_run: u64) -> Value {
    json!({"status": status, "cases": {"failed": failed, "not_run": not_run}})
}

fn judged(targets: &[Value], stopped: Value, exit: u8) -> Option<Judged> {
    Judged::read(&json!({"targets": targets, "stopped": stopped}), exit)
}

#[test]
fn a_red_run_counts_only_with_a_result_for_every_case() {
    let red = target("failed", 1, 0);
    let whole = Some(Judged {
        exit: 1,
        fresh: true,
        cached: false,
    });
    let passed = target("passed", 0, 0);
    assert_eq!(judged(&[passed, red.clone()], Value::Null, 1), whole);
    let built = target("failed", 0, 0);
    assert_eq!(judged(&[built], Value::Null, 1), None, "a failed build");
    let cut = target("failed", 1, 3);
    assert_eq!(judged(&[cut], Value::Null, 1), None, "cases left");
    let none_left = json!({"not_run": [], "untouched_targets": []});
    assert_eq!(judged(std::slice::from_ref(&red), none_left, 1), whole);
    for left in [
        json!({"not_run": ["b"], "untouched_targets": []}),
        json!({"not_run": [], "untouched_targets": ["b"]}),
        json!({"not_run": [], "untouched_targets": [], "untouched_parts": ["b"]}),
    ] {
        assert_eq!(judged(std::slice::from_ref(&red), left, 1), None);
    }
}

#[test]
fn a_run_that_could_not_run_or_was_cancelled_teaches_nothing() {
    let passed = target("passed", 0, 0);
    for exit in [2, 3, 130] {
        assert_eq!(
            judged(std::slice::from_ref(&passed), Value::Null, exit),
            None
        );
    }
}

#[test]
fn a_run_that_reused_a_pass_is_not_fresh() {
    let mut reused = target("passed", 0, 0);
    reused["reused"] = json!({"origin": "run-1"});
    let judged = judged(&[reused], Value::Null, 0).expect("a whole run");
    assert!(!judged.fresh);
}

/// A split target's own row names a pass only when every part reused one.
#[test]
fn a_target_with_one_reused_part_did_not_do_all_of_its_work() {
    let mut split = target("passed", 0, 0);
    split["parts"] = json!([{"reused": {"origin": "run-1"}}, {"reused": null}]);
    assert!(!super::used_all(&split));
    let read = judged(&[split], Value::Null, 0).expect("a whole run");
    assert!(!read.fresh);
}

/// Go's cached cases leave the run fresh, as before, but its memory is not that of all its work.
#[test]
fn cases_from_gos_cache_say_nothing_about_a_threads_memory() {
    let mut go = target("passed", 0, 0);
    assert!(super::used_all(&go));
    go["cached_by_go"] = json!({"cases": 3});
    assert!(!super::used_all(&go));
    let read = judged(&[go], Value::Null, 0).expect("a whole run");
    assert!(read.fresh && read.cached);
}
