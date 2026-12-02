//! Count selected targets from the settled report.

use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Default, Serialize)]
pub(super) struct Counts {
    pub(super) selected: usize,
    pub(super) passed: usize,
    pub(super) failed: usize,
    pub(super) cached: usize,
    pub(super) not_run: usize,
    pub(super) no_tests: usize,
}

impl Counts {
    pub(super) fn of(doc: &Value) -> Self {
        let mut counts = Self::default();
        let mut statuses: BTreeMap<&str, &str> = doc["targets"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|row| Some((row["name"].as_str()?, row["status"].as_str()?)))
            .collect();
        for name in doc["stopped"]["untouched_targets"]
            .as_array()
            .into_iter()
            .flatten()
        {
            if let Some(name) = name.as_str() {
                statuses.entry(name).or_insert("not_run");
            }
        }
        counts.selected = statuses.len();
        for (name, status) in statuses {
            match status {
                "passed" if has_hit(doc, name) => counts.cached += 1,
                "passed" => counts.passed += 1,
                "failed" => counts.failed += 1,
                "no_tests" => counts.no_tests += 1,
                _ => counts.not_run += 1,
            }
        }
        counts
    }

    pub(super) fn proved(&self, doc: &Value) -> bool {
        self.passed + self.cached > 0
            && self.failed == 0
            && self.not_run == 0
            && doc["cases"]["not_run"] == 0
            && doc["cases"]["unjudged"] == 0
            && doc["steps"]
                .as_array()
                .is_none_or(|steps| steps.iter().all(|step| step["passed"] == true))
    }
}

fn has_hit(doc: &Value, target: &str) -> bool {
    doc["cache"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|note| note["target"] == target && note["decision"] == "hit")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn green_counts_credit_verified_hits_and_refuse_required_unrun_work() {
        let mut doc = json!({
            "targets": [
                {"name": "fresh", "status": "passed"},
                {"name": "reused", "status": "passed"}
            ],
            "cases": {"not_run": 0, "unjudged": 0},
            "cache": [{"target": "reused", "decision": "hit"}],
        });
        let counts = Counts::of(&doc);
        assert!(counts.proved(&doc));
        assert_eq!((counts.passed, counts.cached, counts.selected), (1, 1, 2));

        doc["stopped"] = json!({"untouched_targets": ["required"]});
        let counts = Counts::of(&doc);
        assert_eq!((counts.not_run, counts.selected), (1, 3));
        assert!(!counts.proved(&doc));
    }
}
