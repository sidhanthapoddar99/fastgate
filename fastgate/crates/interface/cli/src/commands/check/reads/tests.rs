use super::{Outcome, ran, report, watchable};
use crate::frame::emit;
use fastgate_diag::{Diagnostic, codes::queue::COMMAND_NOT_RUN};
use fastgate_run::verdict_cache::Audit;
use fastgate_workspace::config::{Find, LoadOptions, Loaded, test_project};
use serde_json::json;

/// A system with no observer of file opens refuses with exit 3 and says why, never an empty list.
#[test]
fn no_observer_is_exit_3_with_the_reason() {
    assert!(watchable(true).is_ok());
    let failure = watchable(false).expect_err("no observer");
    assert_eq!(failure.exit_code(), 3);
    let cause = &failure.0[0].cause;
    assert!(cause.contains("only Linux"), "{cause}");
}

/// The project of `b.t`, a command with a secret among its variables.
fn project() -> (tempfile::TempDir, Loaded) {
    configured(
        "paths: ['**']\ncustom:\n  t:\n    type: test\n    run: ['true']\n    reads: []\n    \
         env: { TEST_TOKEN: private-fixture-value }\n",
    )
}

/// A project with the boundary `b`, and one Python test in each of two folders.
fn configured(boundary: &str) -> (tempfile::TempDir, Loaded) {
    let dir = tempfile::tempdir().unwrap();
    for folder in ["one", "two"] {
        let folder = dir.path().join(folder);
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("test_a.py"), "def test_a(): pass\n").unwrap();
    }
    test_project::write(dir.path(), &[("boundaries/b.yaml", boundary)]);
    let options = LoadOptions::files_only(Find::Upward(dir.path().to_owned()));
    let loaded = fastgate_workspace::config::load(&options).unwrap();
    (dir, loaded)
}

/// `b.unit` runs once in each of its two projects.
fn mixed_parts(failure: Option<(&str, bool)>) {
    let (_dir, loaded) =
        configured("language: python\npaths: ['**']\nroot: [one, two]\ntest: { unit: {} }\n");
    let mut audits = vec![Audit {
        target: "b.unit-one".into(),
        discovery_truncated: false,
        unwatched: None,
        files: vec![fastgate_run::verdict_cache::Unclaimed {
            path: "input".into(),
            own: Some("input".into()),
            listed: true,
            watched: false,
            program: false,
        }],
        unclassified: Vec::new(),
        protected: 0,
        roots: Default::default(),
        lost_events: false,
        gaps: vec![],
    }];
    if let Some((reason, lost_events)) = failure {
        audits.push(Audit {
            target: "b.unit-two".into(),
            discovery_truncated: false,
            unwatched: Some(reason.into()),
            files: vec![],
            unclassified: Vec::new(),
            protected: 0,
            roots: Default::default(),
            lost_events,
            gaps: vec![],
        });
    }
    let out = report(&loaded, "b.unit", json!({}), audits, vec![]).unwrap();
    let reads = &out.parts().1["reads"];
    assert_eq!(reads["files"][0]["path"], "input");
    assert_eq!(reads["complete"], false, "{reads}");
    let gaps = reads["gaps"].to_string();
    assert!(gaps.contains("`b.unit-two`"), "{gaps}");
    if let Some((reason, lost_events)) = failure {
        assert!(gaps.contains(reason), "{gaps}");
        assert_eq!(reads["lost_events"], lost_events);
    }
    assert_eq!(out.all_diagnostics(true)[0].code.id, "FG2056");
}

#[test]
fn a_failed_reader_beside_a_clean_part_cannot_look_complete() {
    mixed_parts(Some(("reader failed to start", false)));
}

#[test]
fn a_missing_part_beside_a_clean_part_cannot_look_complete() {
    mixed_parts(None);
}

#[test]
fn a_part_that_cannot_classify_reads_still_reports_lost_events() {
    mixed_parts(Some(("could not classify inputs", true)));
}

fn audit() -> Audit {
    Audit {
        target: "b.t".into(),
        unwatched: None,
        discovery_truncated: false,
        unclassified: Vec::new(),
        protected: 0,
        roots: Default::default(),
        lost_events: false,
        files: Vec::new(),
        gaps: Vec::new(),
    }
}

#[test]
fn cleanup_warns_without_exposing_secrets_or_changing_a_passed_verdict() {
    let inner = json!({"exit_code": 3, "targets": [{"status": "passed"}]});
    for json in [true, false] {
        let (_dir, loaded) = project();
        let cleanup = Diagnostic::error(&COMMAND_NOT_RUN, "could not retire private-fixture-value")
            .note("private-fixture-value still charged");
        let outcome = Outcome::supervised(emit::Printed::new(3, inner.to_string(), String::new()))
            .diagnostic(cleanup);
        let mut diagnostics = Vec::new();
        let run = ran(outcome, &loaded, &mut diagnostics);
        let result = report(&loaded, "b.t", run, vec![audit()], diagnostics);
        let printed = emit::result(json, "check", result);
        assert_eq!(printed.exit, 0);
        let shown = printed.stdout + &printed.stderr;
        assert!(shown.contains("passed"));
        assert!(shown.contains("could not retire"));
        assert!(shown.contains("still charged"));
        assert!(!shown.contains("private-fixture-value"));
    }
}

/// A target whose watch never ran gives exit 3 with the reason, not an empty report.
#[test]
fn a_target_that_was_not_watched_is_exit_3() {
    let (_dir, loaded) = project();
    let mut audit = audit();
    audit.unwatched = Some("the target did not start".into());
    let run = json!({"exit_code": 3, "diagnostics": []});
    let Err(failure) = report(&loaded, "b.t", run, vec![audit], Vec::new()) else {
        panic!("a target with no watch gave a report");
    };
    assert_eq!(failure.exit_code(), 3);
    assert!(
        failure.0[0].cause.contains("did not start"),
        "{:?}",
        failure.0
    );
}

#[test]
fn truncated_totals_stay_lower_bounds_when_another_gap_sorts_first() {
    let (_dir, loaded) = project();
    let audit = serde_json::from_value(json!({
        "target": "b.t", "unwatched": null, "files": [],
        "roots": {".": {"listed": 23, "eligible": 17, "watched": 11}},
        "discovery_truncated": true,
        "gaps": ["reached the directory discovery limit", "cannot list a folder"]
    }))
    .unwrap();
    let out = report(&loaded, "b.t", json!({}), vec![audit], Vec::new()).unwrap();
    let (text, doc, _) = out.parts();
    assert!(
        out.all_diagnostics(true)[0]
            .cause
            .contains("cannot list a folder")
    );
    assert!(
        text.contains("at least 23 folders, at least 17 eligible, 11 watched"),
        "{text}"
    );
    assert_eq!(doc["reads"]["discovery_truncated"], true);
    assert_eq!(doc["reads"]["complete"], false);
}

#[test]
fn both_registration_and_event_loss_give_fg2056_but_only_one_lost_events() {
    let (_dir, loaded) = project();
    for (reason, lost_events) in [("watch denied", false), ("queue overflow", true)] {
        let audit = Audit {
            target: "b.t".into(),
            unwatched: None,
            discovery_truncated: false,
            unclassified: Vec::new(),
            protected: 0,
            roots: Default::default(),
            lost_events,
            files: Vec::new(),
            gaps: vec![reason.to_owned()],
        };
        let out = report(&loaded, "b.t", json!({}), vec![audit], Vec::new()).unwrap();
        let (text, doc, _) = out.parts();
        assert!(!text.contains("opened no uncounted file"));
        assert_eq!(doc["reads"]["complete"], false);
        assert_eq!(doc["reads"]["lost_events"], lost_events);
        assert_eq!(doc["reads"]["gaps"], json!([reason]));
        assert_eq!(out.all_diagnostics(true)[0].code.id, "FG2056");
    }
}

#[test]
fn a_retired_audit_run_reports_its_missing_report_and_reason() {
    let (_dir, loaded) = project();
    let retired = Diagnostic::error(
        &COMMAND_NOT_RUN,
        "machine memory low for private-fixture-value",
    );
    let outcome = Outcome::new().diagnostic(retired);
    let mut diagnostics = Vec::new();
    let run = ran(outcome, &loaded, &mut diagnostics);
    let out = report(&loaded, "b.t", run, vec![audit()], diagnostics).unwrap();
    let (_, doc, _) = out.parts();
    assert_eq!(doc["reads"]["complete"], false, "{doc:?}");
    let gaps = doc["reads"]["gaps"].to_string();
    assert!(gaps.contains("the run gave no report"), "{gaps}");
    assert!(gaps.contains("machine memory low"), "{gaps}");
    assert!(!gaps.contains("private-fixture-value"), "{gaps}");
    let diags = out.all_diagnostics(true);
    assert!(diags.iter().any(|d| d.code.id == "FG2056"), "{diags:?}");
    assert!(
        diags.iter().any(|d| d.cause.contains("machine memory low")),
        "{diags:?}"
    );
    assert!(
        diags
            .iter()
            .all(|d| !d.cause.contains("private-fixture-value")),
        "{diags:?}"
    );
}

#[test]
fn an_unreadable_supervised_report_marks_the_audit_incomplete() {
    let (_dir, loaded) = project();
    let outcome = Outcome::supervised(emit::Printed::new(0, String::new(), String::new()));
    let mut diagnostics = Vec::new();
    let run = ran(outcome, &loaded, &mut diagnostics);
    let out = report(&loaded, "b.t", run, vec![audit()], diagnostics).unwrap();
    let (_, doc, _) = out.parts();
    assert_eq!(doc["reads"]["complete"], false, "{doc:?}");
    let gaps = doc["reads"]["gaps"].to_string();
    assert!(gaps.contains("the run gave no report"), "{gaps}");
    assert!(
        out.all_diagnostics(true)
            .iter()
            .any(|d| d.code.id == "FG2056")
    );
}
