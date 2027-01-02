//! Count selected targets from the settled report.

use crate::runview::rows;
use fastgate_run::TargetStatus;
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Default, Serialize)]
pub(super) struct Counts {
    pub(super) selected: usize,
    pub(super) passed: usize,
    pub(super) failed: usize,
    pub(super) not_run: usize,
    pub(super) no_tests: usize,
    /// The passed ones that were answered from their last pass.
    pub(super) reused: usize,
}

impl Counts {
    pub(super) fn of(doc: &Value) -> Self {
        let mut counts = Self::default();
        let mut statuses: BTreeMap<&str, &str> = rows(doc, "targets")
            .filter_map(|row| Some((row["name"].as_str()?, row["status"].as_str()?)))
            .collect();
        for name in rows(&doc["stopped"], "untouched_targets") {
            if let Some(name) = name.as_str() {
                statuses.entry(name).or_insert(TargetStatus::NotRun.name());
            }
        }
        counts.selected = statuses.len();
        let reused = rows(doc, "targets").filter(|row| crate::runview::reused::is(row));
        counts.reused = reused.count();
        for status in statuses.into_values() {
            match TargetStatus::named(status) {
                Some(TargetStatus::Passed) => counts.passed += 1,
                Some(TargetStatus::Failed) => counts.failed += 1,
                Some(TargetStatus::NoTests) => counts.no_tests += 1,
                Some(TargetStatus::NotRun) | None => counts.not_run += 1,
            }
        }
        counts
    }

    pub(super) fn proved(&self, doc: &Value) -> bool {
        // A kind can pass with checks that no row stands for, those of fastgate itself.
        let passed = self.passed > 0
            || self.selected == 0 && rows(doc, "kinds").any(|kind| kind["status"] == "passed");
        passed
            && rows(doc, "kinds").all(crate::runview::kinds::passes)
            && self.failed == 0
            && self.not_run == 0
            && doc["cases"]["not_run"] == 0
            && doc["cases"]["unjudged"] == 0
            && doc["steps"]
                .as_array()
                .is_none_or(|steps| steps.iter().all(|step| step["passed"] == true))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn green_counts_require_passed_targets_and_refuse_required_unrun_work() {
        let mut doc = json!({
            "targets": [
                {"name": "unit", "status": "passed"},
                {"name": "suite", "status": "passed"}
            ],
            "cases": {"not_run": 0, "unjudged": 0},
        });
        let counts = Counts::of(&doc);
        assert!(counts.proved(&doc));
        assert_eq!((counts.passed, counts.selected), (2, 2));

        doc["stopped"] = json!({"untouched_targets": ["required"]});
        let counts = Counts::of(&doc);
        assert_eq!((counts.not_run, counts.selected), (1, 3));
        assert!(!counts.proved(&doc));
    }
}
