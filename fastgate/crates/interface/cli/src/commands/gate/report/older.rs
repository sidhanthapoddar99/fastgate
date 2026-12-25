//! What a rung that is not green says of the failures that the change did not cause.

use super::Row;
use crate::runview::{rows, verdict};
use crate::selection::older::{Older, words};
use serde_json::json;

/// The most checks that a rung names so. Its report lists every one.
const NAMED: usize = 3;

impl Row {
    /// Tells of each check that failed here and that is in `older`: since when it has not been green,
    /// and that no change of this gate leads to it.
    pub(in crate::commands::gate) fn telling(mut self, older: &Older) -> Self {
        if self.status.passes() || older.is_empty() {
            return self;
        }
        let Some(details) = self.details.as_mut() else {
            return self;
        };
        let ended = rows(details, "targets").chain(rows(details, "units"));
        let failed = ended.filter(|row| row["status"] != "passed");
        let found: Vec<(String, i64)> = failed
            .filter_map(|row| older.get_key_value(row["name"].as_str()?))
            .map(|(name, since)| (name.clone(), *since))
            .collect();
        if found.is_empty() {
            return self;
        }
        if !self.text.is_empty() && !self.text.ends_with('\n') {
            self.text.push('\n');
        }
        for (name, since) in found.iter().take(NAMED) {
            let (name, since) = (verdict::single_line(name), words(*since));
            self.text.push_str(&format!(
                "  {name} is an older failure: {since}, and no change here leads to it\n"
            ));
        }
        if let Some(more) = found.len().checked_sub(NAMED).filter(|more| *more > 0) {
            self.text
                .push_str(&format!("  and {more} more older failures\n"));
        }
        let listed = found
            .iter()
            .map(|(name, since_ms)| json!({"name": name, "since_ms": since_ms}));
        details["older_failures"] = listed.collect();
        self
    }
}
