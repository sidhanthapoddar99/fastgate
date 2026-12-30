use super::{First, again, unsettled};
use fastgate_analytics::commands::Proof;
use fastgate_run::verdict_cache::{Answered, Moved};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// A report with each target's status, and with each thing said: its code, how severe it is, and
/// of which target.
fn report(rows: &[(&str, &str)], said: &[(&str, &str, &str)]) -> Value {
    let rows = rows
        .iter()
        .map(|(name, status)| json!({"name": name, "status": status}));
    let said = said.iter().map(|(code, severity, target)| {
        json!({"code": code, "severity": severity, "cause": again::answered(target)})
    });
    json!({
        "exit_code": 3,
        "targets": rows.collect::<Vec<_>>(),
        "diagnostics": said.collect::<Vec<_>>(),
    })
}

#[test]
fn a_confirming_round_needs_an_unambiguous_recovery_and_no_other_failure() {
    use fastgate_workspace::config::{Find, LoadOptions, load, test_project};

    let root = tempfile::tempdir().unwrap();
    let file = "paths: ['**']\ncustom: { t: { type: test, run: ['true'], reads: [] } }\n";
    test_project::write(root.path(), &[("boundaries/api.yaml", file)]);
    let options = LoadOptions::files_only(Find::Upward(root.path().into()));
    let config = load(&options).unwrap().config;
    let signal = ("FG6052", "error", "api.t");
    let waiting = ("api.t", "not_run");
    let confirm = |doc: &Value| super::Confirmation::of(doc, &config);
    let doc = report(&[waiting, ("ok", "passed")], &[signal]);
    let check = confirm(&doc).unwrap();
    let mut answered = Answered::default();
    check.require_fresh(&mut answered);
    assert_eq!(answered.sampled, ["api.t".to_owned()].into());
    assert_eq!(check.warnings[0].code.id, "FG6016");
    for doc in [
        report(&[waiting, ("other", "failed")], &[signal]),
        report(&[waiting], &[signal, ("FG8011", "error", "api.t")]),
        report(&[waiting], &[("FG6052", "warning", "api.t")]),
        report(&[("api.t", "passed")], &[signal]),
    ] {
        assert!(confirm(&doc).is_none(), "{doc}");
    }
    let mut mixed = doc;
    mixed["targets"][0]["cases"] = json!({"failed": 1});
    assert!(confirm(&mixed).is_none());
}

/// A red target that ran once more could be green by luck.
#[test]
fn only_an_answer_that_was_taken_back_gets_a_last_round() {
    let moved = ("FG6036", "error", "t");
    let all = [("w", "passed"), ("t", "not_run")];
    let warned = ("FG6038", "warning", "w");
    let first = First::of(&report(&all, &[moved, warned])).expect("a round");
    assert_eq!(first.moved, ["t".to_owned()].into());
    assert_eq!(first.ran.len(), 1);
    for (rows, said) in [
        (&[("w", "failed"), ("t", "not_run")][..], &[moved][..]),
        (&[("w", "no_tests"), ("t", "not_run")], &[moved]),
        (&all, &[moved, ("FG8011", "error", "t")]),
        (&[("w", "passed"), ("t", "passed")], &[moved]),
        // Nobody says why it has no result, or that is said of another one.
        (&all, &[]),
        (&all, &[("FG6036", "warning", "t")]),
        (&all, &[("FG6036", "error", "w")]),
        (&[("w", "not_run"), ("t", "not_run")], &[moved]),
    ] {
        assert!(
            First::of(&report(rows, said)).is_none(),
            "{rows:?} {said:?}"
        );
    }
}

/// A cacheable passed target that kept no pass in the first round may join the last round; one
/// that always runs (`reuse: false`) or one that stored a pass and already moved may not.
#[test]
fn cacheable_green_without_pass_may_join_the_last_round() {
    let doc = json!({
        "exit_code": 3,
        "targets": [
            {"name": "w", "status": "passed", "proof": {"checked": Proof::STORED}},
            {"name": "g", "status": "passed", "proof": {"checked": Proof::NOT_STORED, "checked_why": "moved"}},
            {"name": "a", "status": "passed", "proof": {"checked": Proof::NOT_STORED, "checked_why": "reuse: false"}},
            {"name": "t", "status": "not_run"},
        ],
        "diagnostics": [
            {"code": "FG6036", "severity": "error", "cause": again::answered("t")},
        ],
    });
    let first = First::of(&doc).expect("first round");
    let answered = Answered::default();
    let always = |name: &str| name == "a";
    assert!(first.allows(&["t".into(), "g".into()], &answered, &always));
    assert!(
        !first.allows(&["t".into(), "a".into()], &answered, &always),
        "always-run target must not join"
    );
    assert!(
        !first.allows(&["t".into(), "w".into()], &answered, &always),
        "target that stored a pass and already moved must not join"
    );
}

/// A last round that exits 0 is refused if any target it ran failed to store a pass or moved
/// before the round ended.
#[test]
fn a_last_round_over_a_moving_tree_is_refused() {
    let left = vec!["t".to_owned(), "g".to_owned()];
    let unstored = json!({
        "exit_code": 0,
        "targets": [
            {"name": "t", "status": "passed", "proof": {"checked": Proof::STORED}},
            {"name": "g", "status": "passed", "proof": {"checked": Proof::NOT_STORED, "checked_why": "out/made changed"}},
        ],
    });
    let (refused, diags) = unsettled(&unstored, &left, |_| BTreeMap::new()).expect("refused");
    assert_eq!(refused, ["g".to_owned()].into());
    assert_eq!(diags[0].code.id, "FG6036");

    let stored = json!({
        "exit_code": 0,
        "targets": [
            {"name": "t", "status": "passed", "proof": {"checked": Proof::STORED}},
            {"name": "g", "status": "passed", "proof": {"checked": Proof::STORED}},
        ],
    });
    assert!(unsettled(&stored, &left, |_| BTreeMap::new()).is_none());
    let (refused, diags) = unsettled(&stored, &left, |_| {
        BTreeMap::from([(
            "g".to_owned(),
            Moved {
                path: Some("out/made".into()),
                by: None,
                protected: false,
                forgotten: true,
                hint: None,
            },
        )])
    })
    .expect("moved at end of last round");
    assert_eq!(refused, ["g".to_owned()].into());
    assert_eq!(diags[0].code.id, "FG6036");
}
