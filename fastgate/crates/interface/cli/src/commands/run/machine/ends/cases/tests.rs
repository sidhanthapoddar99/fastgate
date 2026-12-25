use super::*;
use serde_json::json;

fn some(names: &[&str]) -> Option<BTreeSet<String>> {
    Some(names.iter().map(|&name| name.to_owned()).collect())
}

fn not_green(doc: &Value) -> BTreeMap<String, Option<BTreeSet<String>>> {
    let targets = ended(doc).flat_map(|(_, end)| end.leaves);
    targets.map(|(name, leaf)| (name, leaf.not_green)).collect()
}

fn counts(failed: u64, not_run: u64) -> Value {
    json!({ "failed": failed, "not_run": not_run, "unjudged": 0 })
}

#[test]
fn a_leaf_names_its_cases_only_when_the_report_names_each() {
    let report = |status: &str, cases: Value, stopped: Value| {
        json!({
            "targets": [{ "name": "t", "status": status, "cases": cases }],
            "failures": [
                { "target": "t", "case": "a x", "same_cause": ["b x"] },
                { "target": "u", "case": "c x", "same_cause": [] },
            ],
            "stopped": stopped,
        })
    };
    let stopped = |left: Value| json!({ "target": "t", "not_run": left });
    for (doc, named) in [
        (
            report("failed", counts(2, 0), Value::Null),
            some(&["a x", "b x"]),
        ),
        (report("failed", counts(3, 0), Value::Null), None),
        (report("not_run", counts(2, 0), Value::Null), None),
        (
            report("failed", counts(2, 1), stopped(json!(["d x"]))),
            some(&["a x", "b x", "d x"]),
        ),
        (report("failed", counts(2, 0), stopped(Value::Null)), None),
    ] {
        assert_eq!(not_green(&doc)["t"], named, "{doc:#}");
    }
}

#[test]
fn a_part_names_its_own_cases() {
    let part = |name: &str, status: &str, cases: Value| json!({ "name": name, "status": status, "cases": cases });
    let doc = json!({
        "targets": [{
            "name": "all", "status": "failed", "cases": counts(1, 0),
            "parts": [
                part("one", "failed", counts(1, 0)),
                part("two", "passed", counts(0, 0)),
                part("three", "not_run", Value::Null),
                part("four", "filtered", Value::Null),
            ],
        }],
        "failures": [{ "target": "all", "case": "one::a x", "same_cause": [] }],
        "stopped": null,
    });
    let named = not_green(&doc);
    assert_eq!(named["one"], some(&["a x"]));
    assert_eq!((&named["two"], &named["three"]), (&None, &None));
    assert!(!named.contains_key("four"));
}
