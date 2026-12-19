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

fn project() -> (tempfile::TempDir, fastgate_workspace::config::Loaded) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("fastgate.toml");
    fastgate_workspace::config::migrate::write_test_project(&file, "[boundary.b]\npaths = ['**']\n[target.t]\nboundary = 'b'\nrunner = 'command'\ncommand = ['true']\n").unwrap();
    let options = fastgate_workspace::config::LoadOptions::files_only(
        fastgate_workspace::config::Find::File(file),
    );
    let loaded = fastgate_workspace::config::load(&options).unwrap();
    (dir, loaded)
}

/// A target whose watch never ran gives exit 3 with the reason, not an empty report.
#[test]
fn a_target_that_was_not_watched_is_exit_3() {
    let (_dir, loaded) = project();
    let audit = Audit {
        target: "t".into(),
        unwatched: Some("the target did not start".into()),
        protected: 0,
        roots: Default::default(),
        lost_events: false,
        files: Vec::new(),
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

#[test]
fn both_registration_and_event_loss_give_fg2056_but_only_one_lost_events() {
    let (_dir, loaded) = project();
    for (reason, lost_events) in [("watch denied", false), ("queue overflow", true)] {
        let audit = Audit {
            target: "t".into(),
            unwatched: None,
            protected: 0,
            roots: Default::default(),
            lost_events,
            files: Vec::new(),
            gaps: vec![reason.to_owned()],
        };
        let out = report(&loaded, "t", json!({}), vec![audit], Vec::new()).unwrap();
        let (text, doc, _) = out.parts();
        assert!(!text.contains("opened no file"));
        assert_eq!(doc["reads"]["complete"], false);
        assert_eq!(doc["reads"]["lost_events"], lost_events);
        assert_eq!(doc["reads"]["gaps"], json!([reason]));
        assert_eq!(out.all_diagnostics(true)[0].code.id, "FG2056");
    }
}
