//! What a target left running, and how long the run waited for it. The target's own time holds the
//! wait, and its log and its cases' times say nothing of it.

use super::rows;
use fastgate_exec::process::left::Left;
use serde_json::Value;
use std::cmp::Reverse;

/// The targets a view names. The report holds the others.
const MOST: usize = 3;

/// One line for each target that waited longest, unless a failure of its own says it already.
pub(crate) fn lines(doc: &Value) -> Vec<String> {
    let mut waited: Vec<(&str, Left)> = rows(doc, "targets")
        .filter_map(|target| {
            let left: Left = serde_json::from_value(target["left_running"].clone()).ok()?;
            let name = target["name"].as_str()?;
            let told = rows(doc, "failures").any(|failure| {
                failure["target"] == name
                    && left
                        .case
                        .as_deref()
                        .is_some_and(|case| failure["case"] == case)
            });
            (!told).then_some((name, left))
        })
        .collect();
    waited.sort_by_key(|(_, left)| Reverse(left.waited_ms));
    let more = waited.len().saturating_sub(MOST);
    let line = |(name, left): &(&str, Left)| {
        let whose = left.case.as_ref().map(|case| format!("its case `{case}`"));
        let said = left.said(whose.as_deref().unwrap_or("it"));
        super::verdict::single_line(&format!("target `{name}`: {said}"))
    };
    let mut lines: Vec<_> = waited.iter().take(MOST).map(line).collect();
    if more > 0 {
        lines.push(format!(
            "… {more} more target(s) waited; the report names each"
        ));
    }
    lines
}
