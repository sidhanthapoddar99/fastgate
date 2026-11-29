//! nextest's list document: the cases the target selects.

use crate::case::CaseId;
use serde_json::Value;

/// What one list gives.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listed {
    /// The cases the target's filter selects, in list order.
    pub selected: Vec<CaseId>,
    /// Every case listed, selected or not, for the nearest-name hint.
    pub all: Vec<CaseId>,
}

/// Reads `cargo nextest list --message-format json` output. Strict, because a case lost here is a
/// case never judged: every suite is `listed` with its cases or `skipped` without them, every case
/// `matches` or `mismatch`, and the cases add up to the list's own `test-count`.
pub fn parse(text: &str) -> Result<Listed, String> {
    let doc: Value =
        serde_json::from_str(text.trim()).map_err(|e| format!("the list is not JSON: {e}"))?;
    let suites = doc
        .get("rust-suites")
        .and_then(Value::as_object)
        .ok_or("the list has no `rust-suites`")?;
    let mut out = Listed::default();
    for suite in suites.values() {
        let id = suite
            .get("binary-id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .ok_or("a suite in the list has no `binary-id`")?;
        match suite.get("status").and_then(Value::as_str) {
            Some("listed") => cases(suite, id, &mut out)?,
            // A test program the filter left out is not run to list it.
            Some("skipped") => {}
            other => {
                return Err(format!(
                    "suite `{id}` has status {other:?}, not listed or skipped"
                ));
            }
        }
    }
    let count = doc
        .get("test-count")
        .and_then(Value::as_u64)
        .ok_or("the list has no `test-count`")?;
    if usize::try_from(count).ok() != Some(out.all.len()) {
        return Err(format!(
            "the list says {count} cases but holds {}",
            out.all.len()
        ));
    }
    Ok(out)
}

fn cases(suite: &Value, id: &str, out: &mut Listed) -> Result<(), String> {
    let cases = suite
        .get("testcases")
        .and_then(Value::as_object)
        .ok_or_else(|| format!("suite `{id}` is listed but has no `testcases`"))?;
    for (name, case) in cases {
        let case_id = CaseId(format!("{id} {name}"));
        match case.pointer("/filter-match/status").and_then(Value::as_str) {
            Some("matches") => out.selected.push(case_id.clone()),
            Some("mismatch") => {}
            other => {
                return Err(format!(
                    "case `{case_id}` has filter-match status {other:?}, not matches or mismatch"
                ));
            }
        }
        out.all.push(case_id);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = r#"{"rust-build-meta":{"target-directory":"/t"},"test-count":3,
      "rust-suites":{
        "probe-pkg":{"package-name":"probe-pkg","binary-id":"probe-pkg","binary-name":"probe_pkg",
          "package-id":"p","kind":"lib","binary-path":"/t/debug/deps/probe","build-platform":"target",
          "cwd":"/w","status":"listed","testcases":{
            "tests::fast":{"kind":"test","ignored":false,"filter-match":{"status":"matches"}},
            "tests::ignored":{"kind":"test","ignored":true,"filter-match":{"status":"mismatch","reason":"ignored"}}}},
        "probe-pkg::my_it":{"package-name":"probe-pkg","binary-id":"probe-pkg::my_it","binary-name":"my_it",
          "package-id":"p","kind":"test","binary-path":"/t/debug/deps/my_it","build-platform":"target",
          "cwd":"/w","status":"listed","testcases":{
            "it_works":{"kind":"test","ignored":false,"filter-match":{"status":"matches"}}}}}}"#;

    #[test]
    fn the_list_gives_the_selected_cases() {
        let l = parse(LIST).expect("parses");
        let ids: Vec<&str> = l.selected.iter().map(|c| c.0.as_str()).collect();
        assert_eq!(ids, ["probe-pkg tests::fast", "probe-pkg::my_it it_works"]);
        assert_eq!(l.all.len(), 3);
    }

    #[test]
    fn a_broken_list_is_an_error() {
        assert!(parse("not json").is_err());
        assert!(parse("{}").is_err());
        let no_cases = LIST.replace(
            r#""status":"listed","testcases":{
            "it_works":{"kind":"test","ignored":false,"filter-match":{"status":"matches"}}}"#,
            r#""status":"listed""#,
        );
        assert_ne!(no_cases, LIST);
        assert!(
            parse(&no_cases)
                .expect_err("no testcases")
                .contains("no `testcases`")
        );
        let odd = LIST.replace(
            r#"{"status":"mismatch","reason":"ignored"}"#,
            r#"{"status":"maybe"}"#,
        );
        assert!(parse(&odd).expect_err("odd status").contains("maybe"));
        let short = LIST.replace(r#""test-count":3"#, r#""test-count":4"#);
        assert!(parse(&short).expect_err("count").contains("says 4"));
        let unknown = LIST.replace(
            r#""cwd":"/w","status":"listed""#,
            r#""cwd":"/w","status":"later""#,
        );
        assert!(parse(&unknown).is_err());
    }
}
