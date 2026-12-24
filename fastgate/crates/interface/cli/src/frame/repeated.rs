//! A warning that several processes or rungs of a run give, told once.

use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// What makes two diagnostics of a document the same one, and how long each says the run waited. The
/// time is no part of the first: a later process of the run knows a longer one.
fn same(entry: &Value) -> Option<(&str, u64)> {
    Some(match entry["waited_ms"].as_u64() {
        Some(ms) => (entry["cause"].as_str()?, ms),
        None => (entry["rendered"].as_str()?, 0),
    })
}

/// Whether the diagnostic `said` leaves nothing of `warning` to tell.
pub(crate) fn covers(said: &Value, warning: &Value) -> bool {
    let both = same(said).zip(same(warning));
    both.is_some_and(|(said, new)| said.0 == new.0 && said.1 >= new.1)
}

/// The diagnostics of several reports, each told once.
#[derive(Default)]
pub(crate) struct Once {
    longest: BTreeMap<String, u64>,
    told: BTreeSet<String>,
}

impl Once {
    /// Of all `entries` that may be told.
    pub(crate) fn of<'e>(entries: impl IntoIterator<Item = &'e Value>) -> Self {
        let mut once = Self::default();
        for (what, ms) in entries.into_iter().filter_map(same) {
            let longest = once.longest.entry(what.to_owned()).or_default();
            *longest = ms.max(*longest);
        }
        once
    }

    /// Whether `entry` is told: the first of those with the longest wait among all that are the same.
    pub(crate) fn tells(&mut self, entry: &Value) -> bool {
        same(entry).is_none_or(|(what, ms)| {
            self.longest.get(what).is_none_or(|longest| ms >= *longest)
                && self.told.insert(what.to_owned())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_diag::{Diagnostic, codes::select::TOOL_UNANSWERED};

    #[test]
    fn of_several_waits_for_one_tool_the_longest_is_told() {
        let waited = |tool: &str, ms| {
            let warning = Diagnostic {
                waited_ms: Some(ms),
                ..Diagnostic::warning(&TOOL_UNANSWERED, format!("`{tool}` did not answer"))
            };
            serde_json::to_value(crate::frame::render::json(&warning)).unwrap()
        };
        let [first, other, longer] =
            [("a", 1), ("b", 2), ("a", 3)].map(|(tool, s)| waited(tool, s));
        let all = [&first, &other, &longer, &longer];
        let mut once = Once::of(all);
        assert_eq!(
            all.map(|entry| once.tells(entry)),
            [false, true, true, false]
        );
        assert!(covers(&longer, &first) && covers(&first, &first));
        assert!(!covers(&first, &longer) && !covers(&other, &first));
        // A report of several targets says beside each warning whose it is.
        let warning = Diagnostic::warning(&TOOL_UNANSWERED, "`a` did not succeed");
        let warning = serde_json::to_value(crate::frame::render::json(&warning)).unwrap();
        let mut of_a_target = warning.clone();
        of_a_target["target"] = "web".into();
        assert!(covers(&of_a_target, &warning) && !covers(&first, &warning));
    }
}
