//! The targets of a run that were answered from their last pass, so nothing of them ran.

use crate::runview::model::human::count;
use fastgate_run::TargetStatus;
use serde_json::{Value, json};

/// How to run them all the same, for a person who does not trust the answer.
const FRESH: &str = "`--no-cache` runs fresh";

/// Whether the target in a report reused its pass, all of it.
pub(crate) fn is(target: &Value) -> bool {
    target["reused"]["origin"].is_string()
}

/// A whole pass includes the passes of all the parts. Otherwise each part and
/// each case a tool or a test program answered counts separately.
pub(crate) fn cases(target: &Value) -> u64 {
    if let Some(whole) = target["reused"]["passed"].as_u64() {
        return whole;
    }
    let parts = super::rows(target, "parts");
    let reused: u64 = parts.filter_map(|p| p["reused"]["passed"].as_u64()).sum();
    reused
        + target["cached_by_go"]["cases"].as_u64().unwrap_or(0)
        + target["reused_program_cases"].as_u64().unwrap_or(0)
}

/// What a report says of a target or a part that reused the pass of the run `origin`. It says in
/// words that nothing ran, because a green answer to a chosen case reads like a fresh run of it.
pub(crate) fn document(origin: &str, passed: u64) -> Value {
    json!({"origin": origin, "passed": passed, "says": nothing_ran()})
}

fn nothing_ran() -> String {
    format!("reused from the last pass, nothing ran, {FRESH}")
}

/// The split coordinator can spend wall time looking up passes even when no
/// part started a workload. A missing CPU sample then leaves no work uncounted. A part that has
/// none of the chosen cases started nothing either.
pub(crate) fn idle_split(target: &Value) -> bool {
    target["cpu_ms"].is_null()
        && target["status"] == TargetStatus::Passed.name()
        && is(target)
        && target["parts"].as_array().is_some_and(|parts| {
            !parts.is_empty()
                && parts.iter().all(|part| {
                    let passed = part["status"] == TargetStatus::Passed.name();
                    let reused = passed && is(part) && part["wall_ms"].as_f64() == Some(0.0);
                    reused || part["status"] == "filtered"
                })
        })
}

/// `reused from the last pass, so nothing ran, …` or `2 of 3 targets reused, …`, over the targets of
/// a report. `None` when each of them ran.
pub(crate) fn text(targets: &Value) -> Option<String> {
    let targets = targets.as_array().map_or(&[][..], Vec::as_slice);
    let reused = targets.iter().filter(|target| is(target)).count();
    let all = targets.len();
    match reused {
        0 => None,
        _ if reused == all => Some(nothing_ran()),
        _ => Some(format!(
            "{} of {} reused, {FRESH}",
            count(reused),
            count(all)
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::text;
    use serde_json::json;

    #[test]
    fn a_person_reads_that_a_pass_was_reused_and_how_to_run_fresh() {
        let ran = json!({"name": "a", "status": "passed"});
        let reused = json!({"name": "b", "reused": {"origin": "r", "passed": 1}});
        assert_eq!(text(&json!([ran])), None);
        assert_eq!(text(&json!(null)), None);
        let all = text(&json!([reused, reused])).expect("a text");
        assert_eq!(
            all,
            "reused from the last pass, nothing ran, `--no-cache` runs fresh"
        );
        let part = text(&json!([ran, reused])).expect("a text");
        assert_eq!(part, "1 of 2 reused, `--no-cache` runs fresh");
    }
}
