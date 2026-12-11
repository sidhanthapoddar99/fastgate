use super::*;

fn marker(contents: Option<&[u8]>) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("a folder");
    let path = dir.path().join("target.guard0");
    if let Some(bytes) = contents {
        std::fs::write(&path, bytes).expect("the marker");
    }
    (dir, path)
}

#[test]
fn a_marker_start_is_confirmed_only_by_a_ready_marker_which_it_removes() {
    let (_dir, ready) = marker(Some(b"ready"));
    assert_eq!(confirm_started(Placement::Marker, &ready, true), Ok(()));
    assert!(!ready.exists(), "the marker is removed");
    let (_dir, failed) = marker(Some(b""));
    assert_eq!(
        confirm_started(Placement::Marker, &failed, false),
        Err(StartFault::NotExecuted)
    );
    assert!(!failed.exists(), "a failed exec's marker is removed too");
}

#[test]
fn a_missing_marker_is_refused_placement_in_a_unit_and_a_failed_start_without_one() {
    let (_dir, missing) = marker(None);
    assert!(matches!(
        confirm_started(Placement::Marker, &missing, true),
        Err(StartFault::Unplaced(_))
    ));
    assert!(matches!(
        confirm_started(Placement::Marker, &missing, false),
        Err(StartFault::Unstarted(_))
    ));
}

#[test]
fn a_suspended_or_atomic_start_never_reads_a_marker() {
    for placement in [Placement::Suspended, Placement::Atomic] {
        let (_dir, missing) = marker(None);
        assert_eq!(confirm_started(placement, &missing, true), Ok(()));
        let (_dir, stale) = marker(Some(b""));
        assert_eq!(confirm_started(placement, &stale, false), Ok(()));
        assert!(
            stale.exists(),
            "{placement:?} leaves a file it does not own"
        );
    }
}
