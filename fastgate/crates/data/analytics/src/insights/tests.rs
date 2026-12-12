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
fn a_sample_takes_only_measured_numbers_and_refuses_unknown_fields() {
    let receipt = Receipt {
        peak_bytes: Some(900),
        ..Receipt::default()
    };
    let sample = MemorySample::from_receipt("unit", UnitKind::Test, 1_000, &receipt).unwrap();
    let mut packet = serde_json::to_value(&sample).unwrap();
    assert_eq!(packet["peak_bytes"], 900);
    assert_eq!(packet["grant_bytes"], 1_000);
    packet["first_unreadable_path"] = serde_json::json!("/sibling");
    assert!(serde_json::from_value::<MemorySample>(packet).is_err());
    let censored = Receipt {
        memory_censored: true,
        ..receipt
    };
    assert!(MemorySample::from_receipt("unit", UnitKind::Test, 1_000, &censored).is_none());
}
