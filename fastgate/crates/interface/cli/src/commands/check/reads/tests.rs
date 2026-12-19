use super::{report, watchable};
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

/// A target whose watch never ran gives exit 3 with the reason, not an empty report.
#[test]
fn a_target_that_was_not_watched_is_exit_3() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("fastgate.toml");
    fastgate_workspace::config::migrate::write_test_project(&file, "[boundary.b]\npaths = ['**']\n[target.t]\nboundary = 'b'\nrunner = 'command'\ncommand = ['true']\n").unwrap();
    let options = fastgate_workspace::config::LoadOptions::files_only(
        fastgate_workspace::config::Find::File(file),
    );
    let loaded = fastgate_workspace::config::load(&options).unwrap();
    let audit = Audit {
        target: "t".into(),
        unwatched: Some("the target did not start".into()),
        protected: 0,
        files: Vec::new(),
        unclassified: Vec::new(),
        gaps: Vec::new(),
    };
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
