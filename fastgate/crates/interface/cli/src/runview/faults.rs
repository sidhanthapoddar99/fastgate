//! What went wrong in a target when no test case can say it: code that does not compile, or a tool
//! that stopped. A reader who saw only "0 cases" would have to open a log to learn the first error.

use super::{rows, verdict::single_line};
use serde_json::Value;
use std::collections::BTreeSet;

/// The faults a plain-text view prints. The log holds the others.
const MOST: usize = 3;

/// One line per fault that neither the verdict line nor a failed case shows, and one line that
/// counts the faults left out.
pub(crate) fn lines(doc: &Value) -> Vec<String> {
    let mut faults: Vec<String> = untold(doc)
        .map(|fault| format!("✗ {}", text(fault)))
        .collect();
    let more = faults.len().saturating_sub(MOST);
    faults.truncate(MOST);
    if more > 0 {
        faults.push(format!("… {more} more error(s) in the log"));
    }
    faults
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
/// is named once. A fault without a tool's own error only sums up failed cases when there are any.
fn untold(doc: &Value) -> impl Iterator<Item = &Value> {
    let verdict = &doc["verdict"];
    let said = (verdict["state"] != "red").then(|| verdict["reason"].as_str());
    let no_case_failed = rows(doc, "failures").next().is_none();
    let mut seen = BTreeSet::new();
    rows(doc, "diagnostics").filter(move |fault| {
        let (cause, tool) = (fault["cause"].as_str(), fault["tool_error"].as_str());
        fault["severity"] == "error"
            && (no_case_failed || tool.is_some())
            && said != Some(cause)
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
    use super::{lines, of_target};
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
    fn a_compile_error_is_named_once_with_its_place() {
        let twice = [
            fault("x", "error[E0308]: no"),
            fault("x", "error[E0308]: no"),
        ];
        let doc = doc("red", "", &twice, &[]);
        let want =
            "target `x`: Cargo failed to build the tests: error[E0308]: no at src/lib.rs:1:21";
        assert_eq!(lines(&doc), [format!("✗ {want}")]);
        assert_eq!(of_target(&doc, "x").as_deref(), Some(want));
        assert_eq!(of_target(&doc, "y"), None);
    }

    #[test]
    fn what_another_line_says_is_not_repeated() {
        let plain = json!({"severity": "error", "cause": "target `x` failed"});
        let warning = json!({"severity": "warning", "cause": "slow"});
        assert!(lines(&doc("red", "", &[plain.clone(), warning], &[json!({})])).is_empty());
        let said = doc(
            "could_not_run",
            "target `x` failed",
            std::slice::from_ref(&plain),
            &[],
        );
        assert!(lines(&said).is_empty());
        assert_eq!(
            lines(&doc("red", "", &[plain], &[])),
            ["✗ target `x` failed"]
        );
    }

    #[test]
    fn many_faults_end_in_a_count() {
        let many: Vec<Value> = (0..5).map(|n| fault("x", &format!("error {n}"))).collect();
        let lines = lines(&doc("red", "", &many, &[]));
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[3], "… 2 more error(s) in the log");
    }
}
