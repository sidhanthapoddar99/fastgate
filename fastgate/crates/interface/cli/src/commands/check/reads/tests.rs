use super::{Outcome, ran, report, watchable};
use crate::frame::emit;
use fastgate_diag::{Diagnostic, codes::db};
use fastgate_run::verdict_cache::Audit;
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

fn fixture() -> (fastgate_workspace::config::Loaded, Audit) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("fastgate.toml");
    fastgate_workspace::config::migrate::write_test_project(&file, "[boundary.b]\npaths = ['**']\n[target.t]\nboundary = 'b'\nrunner = 'command'\ncommand = ['true']\nenv = { TEST_TOKEN = 'private-fixture-value' }\n").unwrap();
    let options = fastgate_workspace::config::LoadOptions::files_only(
        fastgate_workspace::config::Find::File(file),
    );
    let loaded = fastgate_workspace::config::load(&options).unwrap();
    let audit = Audit {
        target: "t".into(),
        unwatched: None,
        protected: 0,
        files: Vec::new(),
        gaps: Vec::new(),
    };
    (loaded, audit)
}

#[test]
fn cleanup_warns_without_exposing_secrets_or_changing_a_passed_verdict() {
    let inner = json!({"exit_code": 3, "targets": [{"status": "passed"}]});
    for json in [true, false] {
        let (loaded, audit) = fixture();
        let cleanup = Diagnostic::error(&db::BAD_STATE, "could not retire private-fixture-value")
            .note("private-fixture-value still charged");
        let outcome = Outcome::supervised(emit::Printed::new(3, inner.to_string(), String::new()))
            .diagnostic(cleanup);
        let mut diagnostics = Vec::new();
        let run = ran(outcome, &loaded, &mut diagnostics);
        let result = report(&loaded, "t", run, vec![audit], diagnostics);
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
    let (loaded, mut audit) = fixture();
    audit.unwatched = Some("the target did not start".into());
    let run = json!({"exit_code": 3, "diagnostics": []});
    let Err(failure) = report(&loaded, "t", run, vec![audit], Vec::new()) else {
        panic!("a target with no watch gave a report");
    };
    assert_eq!(failure.exit_code(), 3);
    assert!(
        failure.0[0].cause.contains("did not start"),
        "{:?}",
        failure.0
    );
}
