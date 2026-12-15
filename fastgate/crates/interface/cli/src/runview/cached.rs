//! What did not run in a target that did: the packages that Go answered from saved results of an
//! earlier run, and the test files and cases that kept their result.

use crate::runview::model::human::count;
use fastgate_run::Replay;
use fastgate_run::opened::Opened;
use fastgate_run::records::Told;
use fastgate_run::verdict::Judged;
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// How many reasons a report gives for the cases that ran. One edit can give many.
const REASONS: usize = 20;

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

/// The target's `kept_files`, or `None` for a tool that cannot tell what each test file opens.
pub(super) fn kept(opened: &Opened) -> Value {
    let cases: usize = opened.kept.values().map(|file| file.cases.len()).sum();
    json!({
        "files": opened.kept.len(),
        "cases": cases,
        "always": opened.always,
        "why": opened.why,
    })
}

/// The target's `kept_cases`.
pub(super) fn kept_cases(told: &Told) -> Value {
    let reasons = told.reasons();
    let more: usize = reasons.iter().skip(REASONS).map(|(_, count)| count).sum();
    let said = reasons.into_iter().take(REASONS);
    let said = said.chain((more > 0).then_some(("other reasons", more)));
    let ran: Vec<Value> = said
        .map(|(why, cases)| json!({"why": why, "cases": cases}))
        .collect();
    json!({"cases": told.kept, "always": told.always, "ran": ran, "off": told.off})
}

/// `12 packages cached by Go`, `3 test files reused` and `30 cases reused`, over the given targets
/// of a report.
pub(crate) fn text<'a>(targets: impl IntoIterator<Item = &'a Value>) -> Option<String> {
    let (mut packages, mut files, mut cases) = (0, 0, 0);
    for target in targets {
        packages += target["cached_by_go"]["packages"].as_u64().unwrap_or(0);
        files += target["kept_files"]["files"].as_u64().unwrap_or(0);
        cases += target["kept_cases"]["cases"].as_u64().unwrap_or(0);
    }
    let said = |n: u64, what: &str, end: &str| {
        let plural = if n == 1 { "" } else { "s" };
        (n > 0).then(|| format!("{} {what}{plural} {end}", count(n as usize)))
    };
    let said = [
        said(packages, "package", "cached by Go"),
        said(files, "test file", "reused"),
        said(cases, "case", "reused"),
    ];
    let said: Vec<_> = said.into_iter().flatten().collect();
    (!said.is_empty()).then(|| said.join(" · "))
}
