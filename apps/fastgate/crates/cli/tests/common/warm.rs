//! Warm a fixture without losing the evidence from a missed attempt.

use serde_json::{Value, json};

#[track_caller]
pub fn until_hit(
    attempts: usize,
    mut check: impl FnMut() -> Value,
    hit: impl Fn(&Value) -> bool,
) -> Value {
    let mut history = Vec::with_capacity(attempts);
    for _ in 0..attempts {
        let report = check();
        if hit(&report) {
            return report;
        }
        history.push(cache_notes(&report));
    }
    panic!("no verified hit after {attempts} checks. Cache notes by attempt:\n{history:#?}");
}

fn cache_notes(report: &Value) -> Value {
    let rungs: Vec<_> = report["rungs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|rung| {
            let details = rung.get("details")?.as_object()?;
            Some(json!({
                "rung": rung["name"],
                "cache": details.get("cache"),
                "diagnostics": details.get("diagnostics"),
            }))
        })
        .collect();
    json!({
        "cache": report["cache"],
        "diagnostics": report["diagnostics"],
        "rungs": rungs,
    })
}
