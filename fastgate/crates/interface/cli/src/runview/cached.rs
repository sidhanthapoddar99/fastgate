//! What did not run in a target that did: the packages that Go answered from saved results of an
//! earlier run.

use crate::runview::model::human::count;
use fastgate_run::Replay;
use fastgate_run::verdict::Judged;
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// The target's `cached_by_go`, or `None` when every case ran.
pub(super) fn document(cases: &[Judged]) -> Option<Value> {
    let replayed = || {
        cases
            .iter()
            .filter(|case| case.result.replayed == Replay::Tool)
    };
    let packages: BTreeSet<_> = replayed().map(|case| case.result.id.group()).collect();
    (!packages.is_empty()).then(|| json!({"packages": packages.len(), "cases": replayed().count()}))
}

/// The `cached_by_go` of a split target, from those of its parts.
pub(crate) fn joined<'a>(parts: impl Iterator<Item = &'a Value> + Clone) -> Option<Value> {
    let sum = |key: &str| -> u64 { parts.clone().filter_map(|part| part[key].as_u64()).sum() };
    let packages = sum("packages");
    (packages > 0).then(|| json!({"packages": packages, "cases": sum("cases")}))
}

/// `12 packages cached by Go`, over the given targets of a report.
pub(crate) fn text<'a>(targets: impl IntoIterator<Item = &'a Value>) -> Option<String> {
    let packages: u64 = targets
        .into_iter()
        .map(|target| target["cached_by_go"]["packages"].as_u64().unwrap_or(0))
        .sum();
    let plural = if packages == 1 { "" } else { "s" };
    (packages > 0).then(|| format!("{} package{plural} cached by Go", count(packages as usize)))
}
