//! What went wrong in a target when no test case can say it: code that does not compile, or a tool
//! that stopped. A reader who saw only "0 cases" would have to open a log to learn the first error.

use super::{rows, verdict::single_line};
use fastgate_diag::codes::run as code;
use serde_json::Value;
use std::collections::BTreeSet;

/// The faults a plain-text view prints. The log holds the others.
const MOST: usize = 3;

/// One line per fault that neither the verdict line nor a failed case shows, each followed by its
/// notes when `noted`, and one line that counts the faults left out.
pub(crate) fn lines(doc: &Value, noted: bool) -> Vec<String> {
    let faults: Vec<&Value> = untold(doc).collect();
    let mut lines = Vec::new();
    for fault in faults.iter().take(MOST) {
        lines.push(format!("✗ {}", text(fault)));
        lines.extend(notes(fault).filter(|_| noted));
    }
    let more = faults.len().saturating_sub(MOST);
    if more > 0 {
        lines.push(format!("… {more} more error(s) in the log"));
    }
    lines
}

/// The notes of the error the verdict line names, which often hold the cause itself, such as the
/// last lines a failed template build wrote and its log's path.
pub(crate) fn verdict_notes(doc: &Value) -> Vec<String> {
    let Some(said) = said(doc) else {
        return Vec::new();
    };
    rows(doc, "diagnostics")
        .find(|d| d["severity"] == "error" && d["cause"].as_str() == Some(said))
        .map(|d| notes(d).collect())
        .unwrap_or_default()
}

/// A diagnostic's notes, one line each, as `fastgate` prints them under an error.
pub(crate) fn notes(diagnostic: &Value) -> impl Iterator<Item = String> + '_ {
    rows(diagnostic, "notes")
        .filter_map(Value::as_str)
        .map(|note| format!("  = note: {}", single_line(note)))
}

/// The cause the verdict line shows, when the run was not red.
fn said(doc: &Value) -> Option<&str> {
    let verdict = &doc["verdict"];
    (verdict["state"] != "red")
        .then(|| verdict["reason"].as_str())
        .flatten()
}

/// The first fault of the target `name`.
pub(crate) fn of_target(doc: &Value, name: &str) -> Option<String> {
    let named = format!("target `{name}`");
    untold(doc)
        .find(|fault| {
            fault["cause"]
                .as_str()
                .is_some_and(|cause| cause.starts_with(&named))
        })
        .map(text)
}

/// The errors no other line shows. One compile error can stop several builds of a target, so it
/// is named once. A fault without a tool's own error only sums up failed cases when there are any,
/// except a stop: it is why cases have no result, and its notes name the tests that ran.
fn untold(doc: &Value) -> impl Iterator<Item = &Value> {
    let said = said(doc);
    let no_case_failed = rows(doc, "failures").next().is_none();
    let mut seen = BTreeSet::new();
    rows(doc, "diagnostics").filter(move |fault| {
        let (cause, tool) = (fault["cause"].as_str(), fault["tool_error"].as_str());
        fault["severity"] == "error"
            && (no_case_failed || tool.is_some() || fault["code"] == code::INTERRUPTED.id)
            && (said.is_none() || said != cause)
            && seen.insert(tool.or(cause))
    })
}

fn text(fault: &Value) -> String {
    let cause = fault["cause"].as_str().unwrap_or_default();
    let place = place(&fault["location"]).map(|place| format!(" at {place}"));
    single_line(&format!("{cause}{}", place.unwrap_or_default()))
}

/// `file:line:column`, as far as the location says.
pub(super) fn place(at: &Value) -> Option<String> {
    let file = at["file"].as_str()?;
    let numbers = ["line", "column"].map(|key| at[key].as_u64());
    let numbers = numbers
        .iter()
        .map_while(|number| number.map(|n| format!(":{n}")));
    Some(format!("{file}{}", numbers.collect::<String>()))
}

#[cfg(test)]
mod tests {
    use super::{lines, of_target, verdict_notes};
    use serde_json::{Value, json};

    fn fault(target: &str, tool: &str) -> Value {
        json!({
            "severity": "error", "code": "FG6012",
            "cause": format!("target `{target}`: Cargo failed to build the tests: {tool}"),
            "tool_error": tool,
            "location": {"file": "src/lib.rs", "line": 1, "column": 21, "key": null},
        })
    }

    fn doc(state: &str, reason: &str, faults: &[Value], failures: &[Value]) -> Value {
        json!({
            "verdict": {"state": state, "reason": reason},
            "diagnostics": faults, "failures": failures,
        })
    }

    #[test]
    fn a_stop_at_the_time_limit_is_told_beside_the_cases_with_no_result() {
        let cause = "target `x`: its process tree was killed at its time cap";
        let ran = "ran until the stop: a::hangs, for 14m02s, usually within 400ms";
        let killed = json!({
            "severity": "error", "code": fastgate_diag::codes::run::INTERRUPTED.id,
            "cause": cause, "tool_error": null, "notes": [ran],
        });
        let summed = json!({
            "severity": "error", "code": "FG6020", "tool_error": null, "notes": [],
            "cause": "target `x`: 2 case(s) were selected but have no result",
        });
        let faults = [summed.clone(), summed, killed];
        let doc = doc("could_not_run", "x", &faults, &[json!({}), json!({})]);
        let lines = lines(&doc, true);
        assert_eq!(lines, [format!("✗ {cause}"), format!("  = note: {ran}")]);
    }

    #[test]
    fn a_compile_error_is_named_once_with_its_place() {
        let twice = [
            fault("x", "error[E0308]: no"),
            fault("x", "error[E0308]: no"),
        ];
        let doc = doc("red", "", &twice, &[]);
        let want =
            "target `x`: Cargo failed to build the tests: error[E0308]: no at src/lib.rs:1:21";
        assert_eq!(lines(&doc, true), [format!("✗ {want}")]);
        assert_eq!(of_target(&doc, "x").as_deref(), Some(want));
        assert_eq!(of_target(&doc, "y"), None);
    }

    #[test]
    fn what_another_line_says_is_not_repeated() {
        let plain = json!({"severity": "error", "cause": "target `x` failed"});
        let warning = json!({"severity": "warning", "cause": "slow"});
        assert!(
            lines(
                &doc("red", "", &[plain.clone(), warning], &[json!({})]),
                true
            )
            .is_empty()
        );
        let said = doc(
            "could_not_run",
            "target `x` failed",
            std::slice::from_ref(&plain),
            &[],
        );
        assert!(lines(&said, true).is_empty());
        assert_eq!(
            lines(&doc("red", "", &[plain], &[]), true),
            ["✗ target `x` failed"]
        );
    }

    /// A template build that failed says why only in its notes: the build's log and the last lines
    /// it wrote. The verdict line names the error, so its notes follow; a fault line's notes follow
    /// that line.
    #[test]
    fn the_notes_of_a_shown_error_follow_it() {
        let build = json!({
            "severity": "error", "code": "FG7007",
            "cause": "`sh migrate.sh` failed for schema app",
            "notes": [
                "`sh migrate.sh` exited with exit status: 3; its log is /h/db/x/templates/fgt_a.log",
                "ERROR:  permission denied to create extension \"vector\"",
            ],
        });
        let said = doc(
            "could_not_run",
            "`sh migrate.sh` failed for schema app",
            std::slice::from_ref(&build),
            &[],
        );
        let notes = [
            "  = note: `sh migrate.sh` exited with exit status: 3; its log is /h/db/x/templates/fgt_a.log",
            "  = note: ERROR:  permission denied to create extension \"vector\"",
        ];
        assert_eq!(verdict_notes(&said), notes);
        assert!(lines(&said, true).is_empty(), "the verdict line names it");
        let untold = doc("red", "", &[build], &[]);
        assert!(verdict_notes(&untold).is_empty());
        let mut shown = vec!["✗ `sh migrate.sh` failed for schema app".to_owned()];
        shown.extend(notes.map(str::to_owned));
        assert_eq!(lines(&untold, true), shown);
        assert_eq!(
            lines(&untold, false),
            shown[..1],
            "stderr prints them whole"
        );
    }

    #[test]
    fn many_faults_end_in_a_count() {
        let many: Vec<Value> = (0..5).map(|n| fault("x", &format!("error {n}"))).collect();
        let lines = lines(&doc("red", "", &many, &[]), true);
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[3], "… 2 more error(s) in the log");
    }
}
