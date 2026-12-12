//! The sweep retires a run's slice record only on proof, and keeps the rest.

use super::*;

const NONCE: &str = "1cf5c180-eaf0-4b5f-86f1-08273c423c94";

/// A claimed run folder holding a `pending` slice record named `name`, stamped with this boot.
fn kept_run(root: &Path, run: &str, name: &str) -> PathBuf {
    let dir = claimed_run(root, run);
    let claim = serde_json::json!({"name": name, "nonce": NONCE, "phase": {"state": "pending"}});
    record(&dir, "scope", claim.to_string().as_bytes()).expect("scope record");
    dir
}

#[test]
fn a_sweep_retires_an_overlong_pending_slice_and_keeps_an_unconfirmed_one_it_cannot_address() {
    let root = tempfile::tempdir_in("/dev/shm").expect("root");
    let stem = "app-fastgate_1796051996413_646994_9df52_1a22d0a8f15_1-fastgate_1796051996413_646994-0-fastgate_tool_647041_18ecdbc93efe84bb_0-13-fastgate_1796052041131_661769_a1909_1a22d0b3dee_0-fastgate_1796052041131_661769-0";
    let overlong = kept_run(
        root.path(),
        "tool_662102_18ecdbd0f1b3f6da_0",
        &format!("{stem}-fastgate_tool_662102_18ecdbd0f1b3f6da_0.slice"),
    );
    let unconfirmed = kept_run(
        root.path(),
        "tool_old",
        "app-fastgate_1796050389327_4031798_3d8536_1a22cf20a37_1-fastgate_1796050389327_4031798-0-fastgate_tool_old.slice",
    );
    let mut warnings = Vec::new();
    let held = RootLock::take(root.path()).expect("root lock");
    sweep(&held, &mut warnings, open_run).expect("sweep");
    assert!(
        !overlong.exists(),
        "a slice that was never created kept its record"
    );
    assert!(
        unconfirmed.join("scope").is_file(),
        "an unconfirmed record was retired"
    );
    let [warning] = warnings.as_slice() else {
        panic!("one warning for the kept run: {warnings:?}");
    };
    assert!(
        warning
            .cause
            .contains("kept 1 run it could not retire: run `tool_old`")
    );
    assert!(!warning.cause.contains("tool_662102"), "{}", warning.cause);
}

#[test]
fn a_sweep_removes_a_placement_file_its_gone_writer_left_and_counts_what_it_cannot() {
    let root = tempfile::tempdir_in("/dev/shm").expect("root");
    let left = root.path().join(".placing-2rSPFV");
    std::fs::write(&left, "").expect("an interrupted placement's file");
    let foreign = root.path().join(".placing-dirXYZ");
    std::fs::create_dir(&foreign).expect("no placement makes a folder");
    let mut warnings = Vec::new();
    let held = RootLock::take(root.path()).expect("root lock");
    sweep(&held, &mut warnings, open_run).expect("sweep");
    assert!(
        !left.exists(),
        "the sweep kept a placement file whose writer is gone"
    );
    assert!(
        foreign.is_dir(),
        "the sweep removed what no placement makes"
    );
    let [warning] = warnings.as_slice() else {
        panic!("one warning for the entry it kept: {warnings:?}");
    };
    assert!(
        warning
            .cause
            .contains("kept 1 placement entry it could not remove: `.placing-dirXYZ`"),
        "{}",
        warning.cause
    );
}

#[test]
fn a_run_folder_without_a_claim_marker_is_told_and_never_opened() {
    let root = tempfile::tempdir_in("/dev/shm").expect("root");
    // The shape an older fastgate left: its own claim inside, no marker beside it.
    let old = private(&root.path().join("old-shape")).expect("run folder");
    std::fs::write(old.join(CLAIM), "").expect("its own claim only");
    let raw = private(&old.join("producer-old"))
        .expect("producer")
        .join("junit.xml");
    std::fs::write(&raw, "old output").expect("raw output");
    let mut warnings = Vec::new();
    let held = RootLock::take(root.path()).expect("root lock");
    sweep(&held, &mut warnings, open_run).expect("sweep");
    assert!(raw.is_file(), "the sweep opened a folder no marker claims");
    let [warning] = warnings.as_slice() else {
        panic!("one warning for the folder it left: {warnings:?}");
    };
    assert!(
        warning.cause.contains("run `old-shape`")
            && warning
                .cause
                .contains("no fastgate claim, so it is skipped"),
        "{}",
        warning.cause
    );
}
