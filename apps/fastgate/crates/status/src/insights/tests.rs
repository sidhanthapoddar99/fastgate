use super::*;

#[test]
fn a_missing_and_an_unreadable_checkpoint_give_different_results() {
    let dir = tempfile::tempdir().unwrap();
    let project = ProjectId::explicit("project").unwrap();
    assert!(preview(dir.path(), &project).unwrap().is_none());

    let path = fastgate_store::Area::Store.path(dir.path());
    std::fs::write(path, b"this is not a SQLite checkpoint").unwrap();
    assert!(preview(dir.path(), &project).is_err());
}

#[test]
fn the_private_receipt_transports_only_numeric_memory_evidence() {
    use fastgate_queue::{history::Measured, launch::Ended};
    #[cfg(unix)]
    use std::os::unix::process::ExitStatusExt;
    #[cfg(windows)]
    use std::os::windows::process::ExitStatusExt;

    let receipt = Finished {
        ended: Ended::Exited(std::process::ExitStatus::from_raw(0)),
        wall_ms: 1,
        payload_timing: None,
        measured: Some(Measured {
            at_ms: 1,
            peak: 900,
            cpu_usec: None,
            wall_ms: 1,
        }),
        left: 0,
        warnings: vec!["unreadable /other/worktree/private".into()],
        cap_at_peak: None,
        hard_memory_limit: false,
        memory_max_events: 0,
        payload_status: None,
        kernel_memory_peak: None,
        temp: None,
        handoff_wait: None,
        write_cap: None,
        unmeasured: None,
    };
    let sample = MemorySample::from_finished("unit", UnitKind::Test, 1_000, &receipt).unwrap();
    let mut packet = serde_json::to_value(&sample).unwrap();
    assert_eq!(packet["peak_bytes"], 900);
    assert_eq!(packet["grant_bytes"], 1_000);
    assert!(!packet.to_string().contains("private"));
    packet["first_unreadable_path"] = serde_json::json!("/sibling");
    assert!(serde_json::from_value::<MemorySample>(packet).is_err());
}
