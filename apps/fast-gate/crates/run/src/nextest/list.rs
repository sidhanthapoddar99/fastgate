//! nextest's list document: the cases the target selects, the names its streamed events use, and
//! the binaries metadata the run step reuses, so listing and running build once.

use crate::case::CaseId;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

/// What one list gives.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listed {
    /// The cases the target's filter selects, in list order.
    pub selected: Vec<CaseId>,
    /// Every case listed, selected or not, for the nearest-name hint.
    pub all: Vec<CaseId>,
    /// A streamed event's suite prefix, `<package>::<binary name>`, to the binary ID.
    pub suites: BTreeMap<String, String>,
    /// The binaries metadata document for `--binaries-metadata`.
    pub binaries: Value,
}

/// Reads `cargo nextest list --message-format json` output.
pub fn parse(text: &str) -> Result<Listed, String> {
    let doc: Value =
        serde_json::from_str(text.trim()).map_err(|e| format!("the list is not JSON: {e}"))?;
    let suites = doc
        .get("rust-suites")
        .and_then(Value::as_object)
        .ok_or("the list has no `rust-suites`")?;
    let mut out = Listed::default();
    let mut binaries = Map::new();
    for suite in suites.values() {
        let s = |k: &str| {
            suite
                .get(k)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        let id = s("binary-id");
        if id.is_empty() {
            return Err("a suite in the list has no `binary-id`".into());
        }
        out.suites.insert(
            format!("{}::{}", s("package-name"), s("binary-name")),
            id.clone(),
        );
        let mut bin = Map::new();
        for k in [
            "binary-id",
            "binary-name",
            "package-id",
            "kind",
            "binary-path",
            "build-platform",
        ] {
            if let Some(v) = suite.get(k) {
                bin.insert(k.into(), v.clone());
            }
        }
        binaries.insert(id.clone(), Value::Object(bin));
        cases(suite, &id, &mut out)?;
    }
    let meta = doc
        .get("rust-build-meta")
        .ok_or("the list has no `rust-build-meta`")?;
    out.binaries = json!({ "rust-build-meta": meta, "rust-binaries": binaries });
    Ok(out)
}

fn cases(suite: &Value, id: &str, out: &mut Listed) -> Result<(), String> {
    let Some(cases) = suite.get("testcases").and_then(Value::as_object) else {
        return Ok(());
    };
    for (name, case) in cases {
        let case_id = CaseId(format!("{id} {name}"));
        let status = case
            .pointer("/filter-match/status")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("case `{case_id}` has no filter-match status"))?;
        if status == "matches" {
            out.selected.push(case_id.clone());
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
    fn the_list_gives_selected_cases_suites_and_binaries() {
        let l = parse(LIST).expect("parses");
        let ids: Vec<&str> = l.selected.iter().map(|c| c.0.as_str()).collect();
        assert_eq!(ids, ["probe-pkg tests::fast", "probe-pkg::my_it it_works"]);
        assert_eq!(l.all.len(), 3);
        assert_eq!(l.suites["probe-pkg::my_it"], "probe-pkg::my_it");
        assert_eq!(l.suites["probe-pkg::probe_pkg"], "probe-pkg");
        assert_eq!(
            l.binaries["rust-binaries"]["probe-pkg::my_it"]["binary-path"],
            "/t/debug/deps/my_it"
        );
        assert!(
            l.binaries["rust-binaries"]["probe-pkg"]
                .get("testcases")
                .is_none()
        );
    }

    #[test]
    fn a_broken_list_is_an_error() {
        assert!(parse("not json").is_err());
        assert!(parse("{}").is_err());
    }
}
