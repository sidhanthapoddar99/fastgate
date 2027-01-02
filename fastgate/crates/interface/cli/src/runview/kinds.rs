//! What each kind of check of a run came to, and what the run says beside its checks. Every view of
//! a run takes the same lines from here.

use super::{reused, rows, verdict::single_line};
use crate::frame::events::skipped;
use crate::selection::step::Step;
use fastgate_run::TargetStatus;
use serde_json::{Value, json};
use std::time::Duration;

/// What a run tells beside its checks, in the order of the report. Each has a `line`.
const BESIDE: [&str; 8] = [
    "without_tool",
    "vulnerabilities",
    "secrets",
    "inspect",
    "always_run_reused",
    "only_when_asked",
    "always_run_again",
    "newer_fastgate",
];

/// Writes the `kinds` of a run whose checks were all the test runner's. A run of several kinds
/// wrote its own, in which each kind waited for the one before.
pub(crate) fn describe(doc: &mut Value) {
    if !doc["targets"].is_array() || doc["kinds"].is_array() {
        return;
    }
    let status = |kind: &str| {
        let of_it = rows(doc, "targets").filter(|row| row["kind"] == kind);
        let named = of_it.map(|row| row["status"].as_str().and_then(TargetStatus::named));
        named.reduce(worse).map(|status| match status {
            Some(TargetStatus::Passed | TargetStatus::NoTests) => "passed",
            Some(TargetStatus::Failed) => "failed",
            Some(TargetStatus::NotRun) | None if doc["exit_code"] == 130 => "interrupted",
            Some(TargetStatus::NotRun) | None => "could_not_run",
        })
    };
    let words = Step::ALL.into_iter().map(Step::word);
    let kinds = words.filter_map(|word| Some((word, status(word)?)));
    let kinds = kinds.map(|(word, status)| {
        json!({"name": word, "status": status, "exit_code": exit(status),
            "elapsed_ms": null, "lines": []})
    });
    doc["kinds"] = kinds.collect();
}

fn worse(a: Option<TargetStatus>, b: Option<TargetStatus>) -> Option<TargetStatus> {
    let rank = |status: &Option<TargetStatus>| match status {
        Some(TargetStatus::Passed | TargetStatus::NoTests) => 0,
        Some(TargetStatus::NotRun) | None => 1,
        Some(TargetStatus::Failed) => 2,
    };
    if rank(&b) > rank(&a) { b } else { a }
}

fn exit(status: &str) -> u8 {
    match status {
        "passed" => 0,
        "failed" => 1,
        "interrupted" => 130,
        _ => 3,
    }
}

/// Whether a kind of the run passed, or had nothing to check.
pub(crate) fn passes(kind: &Value) -> bool {
    matches!(kind["status"].as_str(), Some("passed" | "no_work"))
}

/// What a run of several kinds, or of one that has more to tell than its verdict, says of each: its
/// word, a line with what it came to, and then what it tells.
pub(crate) fn told(doc: &Value) -> Vec<(String, Vec<String>)> {
    let kinds: Vec<&Value> = rows(doc, "kinds").collect();
    let tells = |kind: &&Value| rows(kind, "lines").next().is_some();
    if kinds.len() < 2 && !kinds.iter().any(tells) {
        return Vec::new();
    }
    let all = kinds.into_iter().map(|kind| {
        let word = kind["name"].as_str().unwrap_or_default().to_owned();
        let more = rows(kind, "lines")
            .filter_map(Value::as_str)
            .map(single_line);
        (word, [line(doc, kind)].into_iter().chain(more).collect())
    });
    all.collect()
}

/// Whether the run took tests alone, or a kind that no row tells.
pub(crate) fn only_tests(doc: &Value) -> bool {
    rows(doc, "kinds").all(|kind| kind["name"] == Step::Test.word())
}

/// `passed (0.123 s) · 2 of 3 reused`.
fn line(doc: &Value, kind: &Value) -> String {
    let mut line = kind["status"]
        .as_str()
        .unwrap_or_default()
        .replace('_', " ");
    if let Some(elapsed) = kind["elapsed_ms"].as_u64() {
        let seconds = Duration::from_millis(elapsed).as_secs_f64();
        line.push_str(&format!(" ({seconds:.3} s)"));
    }
    let own: Value = (rows(doc, "targets").filter(|row| row["kind"] == kind["name"]))
        .cloned()
        .collect();
    let of_tests = (kind["name"] == Step::Test.word()).then(|| skipped(&doc["cases"]));
    for more in [of_tests.flatten(), reused::text(&own)]
        .into_iter()
        .flatten()
    {
        line.push_str(&format!(" · {more}"));
    }
    line
}

/// What the run found beside its checks, and what it left out because nobody asked for it.
pub(crate) fn beside(doc: &Value) -> Vec<String> {
    let said = BESIDE.iter().filter_map(|key| doc[key]["line"].as_str());
    let said = said.flat_map(str::lines).filter(|line| !line.is_empty());
    said.map(str::to_owned).collect()
}

/// The last line of a narrowed run: what it did not check.
pub(crate) fn narrowed(doc: &Value) -> Option<String> {
    doc["narrowed"]["line"].as_str().map(single_line)
}

/// Why a green run ran no test, when it was asked for the tests.
pub(crate) fn no_test_ran(doc: &Value) -> Option<&'static str> {
    let tests = rows(doc, "kinds").find(|kind| kind["name"] == Step::Test.word())?;
    (tests["status"] == "no_work").then(|| match tests["no_work"].as_str() {
        Some("nothing_changed") => "nothing changed, so no test ran",
        Some("no_tests") => super::untested::NONE,
        _ => "no change needs a test, so no test ran",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_of_one_kind_has_one_entry_and_tells_nothing_of_it() {
        let mut doc = json!({"exit_code": 1, "targets": [
            {"name": "api.unit", "kind": "tests", "status": "passed"},
            {"name": "web.unit", "kind": "tests", "status": "failed"},
        ]});
        describe(&mut doc);
        assert_eq!(doc["kinds"].as_array().map(Vec::len), Some(1));
        assert_eq!(doc["kinds"][0]["name"], "tests");
        assert_eq!(doc["kinds"][0]["status"], "failed");
        assert!(told(&doc).is_empty());
    }

    #[test]
    fn each_kind_of_several_has_a_line_with_what_it_tells() {
        let doc = json!({
            "cases": {"skipped": 2},
            "targets": [
                {"name": "api.lint", "kind": "lint", "status": "passed",
                    "reused": {"origin": "r"}},
                {"name": "api.unit", "kind": "tests", "status": "passed"},
            ],
            "kinds": [
                {"name": "lint", "status": "passed", "elapsed_ms": 123, "lines": ["api.lint: 4 files"]},
                {"name": "tests", "status": "could_not_run", "elapsed_ms": null, "lines": []},
            ],
        });
        let told = told(&doc);
        assert_eq!(told[0].0, "lint");
        assert!(told[0].1[0].starts_with("passed (0.123 s) · "), "{told:?}");
        assert_eq!(told[0].1[1], "api.lint: 4 files");
        let tests = vec!["could not run · 2 skipped".to_owned()];
        assert_eq!(told[1], ("tests".to_owned(), tests));
    }
}
