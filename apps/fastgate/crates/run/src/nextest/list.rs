//! nextest's list document: the cases the target selects.

use super::script::Files;
use crate::case::CaseId;
use crate::contract::RunCtx;
use serde::{Deserialize, Deserializer, de};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

/// What one list gives.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listed {
    /// The cases the target's filter selects, in list order.
    pub selected: Vec<CaseId>,
    /// Every case listed, selected or not, for the nearest-name hint.
    pub all: Vec<CaseId>,
    pub(super) binary_paths: BTreeMap<String, Option<PathBuf>>,
}

/// Reads `cargo nextest list --message-format json` output. Strict, because a case lost here is a
/// case never judged: every suite is `listed` with its cases or `skipped` without them, every case
/// `matches` or `mismatch`, and the cases add up to the list's own `test-count`.
pub fn parse(text: &str) -> Result<Listed, String> {
    let doc: List = serde_json::from_str(text.trim())
        .map_err(|e| format!("the list is not valid JSON evidence: {e}"))?;
    let suites = doc.suites.ok_or("the list has no `rust-suites`")?;
    let mut out = Listed::default();
    let mut ids = BTreeSet::new();
    for suite in suites.0.values() {
        let id = suite
            .id
            .as_deref()
            .filter(|id| !id.is_empty())
            .ok_or("a suite in the list has no `binary-id`")?;
        if !ids.insert(id) {
            return Err(format!("the list repeats binary ID `{id}`"));
        }
        out.binary_paths
            .insert(id.to_owned(), suite.binary_path.clone());
        match suite.status.as_deref() {
            Some("listed") => cases(suite, id, &mut out)?,
            // A test program the filter left out is not run to list it.
            Some("skipped")
                if suite
                    .testcases
                    .as_ref()
                    .is_none_or(|cases| cases.0.is_empty()) => {}
            other => {
                return Err(format!(
                    "suite `{id}` has status {other:?}, not listed or skipped"
                ));
            }
        }
    }
    let count = doc.count.ok_or("the list has no `test-count`")?;
    if usize::try_from(count).ok() != Some(out.all.len()) {
        return Err(format!(
            "the list says {count} cases but holds {}",
            out.all.len()
        ));
    }
    Ok(out)
}

fn cases(suite: &Suite, id: &str, out: &mut Listed) -> Result<(), String> {
    let cases = suite
        .testcases
        .as_ref()
        .ok_or_else(|| format!("suite `{id}` is listed but has no `testcases`"))?;
    for (name, case) in &cases.0 {
        if name.trim().is_empty() {
            return Err(format!("suite `{id}` listed a case without a name"));
        }
        let case_id = CaseId(format!("{id} {name}"));
        match case.filter_match.as_ref().and_then(|m| m.status.as_deref()) {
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

#[derive(Deserialize)]
struct List {
    #[serde(rename = "rust-suites")]
    suites: Option<Unique<Suite>>,
    #[serde(rename = "test-count")]
    count: Option<u64>,
}

#[derive(Deserialize)]
struct Suite {
    #[serde(rename = "binary-id")]
    id: Option<String>,
    #[serde(rename = "binary-path")]
    binary_path: Option<PathBuf>,
    status: Option<String>,
    testcases: Option<Unique<TestCase>>,
}

#[derive(Deserialize)]
struct TestCase {
    #[serde(rename = "filter-match")]
    filter_match: Option<FilterMatch>,
}

#[derive(Deserialize)]
struct FilterMatch {
    status: Option<String>,
}

/// JSON objects carrying private IDs must never let a repeated key replace its first value.
pub(super) struct Unique<T>(pub BTreeMap<String, T>);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Unique<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visit<T>(std::marker::PhantomData<T>);
        impl<'de, T: Deserialize<'de>> de::Visitor<'de> for Visit<T> {
            type Value = Unique<T>;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("an object whose keys are unique")
            }

            fn visit_map<M: de::MapAccess<'de>>(
                self,
                mut input: M,
            ) -> Result<Self::Value, M::Error> {
                let mut entries = BTreeMap::new();
                while let Some((key, value)) = input.next_entry::<String, T>()? {
                    if entries.contains_key(&key) {
                        return Err(de::Error::custom(format!("repeated key `{key}`")));
                    }
                    entries.insert(key, value);
                }
                Ok(Unique(entries))
            }
        }
        deserializer.deserialize_map(Visit(std::marker::PhantomData))
    }
}

pub(super) fn read(ctx: &RunCtx<'_>, files: &Files<'_>) -> Result<Option<Listed>, String> {
    let Some(bytes) = files.read(&files.list)? else {
        return Ok(None);
    };
    let text = std::str::from_utf8(&bytes).map_err(|e| e.to_string())?;
    if text.trim().is_empty() {
        Ok(None)
    } else {
        let list = parse(text)?;
        let value = |ids: &[CaseId]| {
            ids.iter()
                .map(|id| ctx.launcher.redact(&id.0))
                .collect::<Vec<_>>()
        };
        let kept =
            serde_json::json!({ "selected": value(&list.selected), "all": value(&list.all) });
        super::keep_fault(ctx, "", "list.json", &kept.to_string());
        Ok(Some(list))
    }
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
    fn a_duplicate_json_key_does_not_replace_a_case() {
        let text = LIST.replace(
            r#""it_works":{"kind":"test","ignored":false,"filter-match":{"status":"matches"}}"#,
            r#""it_works":{},"it_works":{"kind":"test","ignored":false,"filter-match":{"status":"matches"}}"#,
        );
        assert!(
            parse(&text)
                .expect_err("repeated case")
                .contains("repeated key")
        );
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
