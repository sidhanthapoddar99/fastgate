//! The sweep retires a record from an older build only on proof, and keeps the rest.

use super::*;

const NONCE: &str = "1cf5c180-eaf0-4b5f-86f1-08273c423c94";

/// A claimed run folder holding a `pending` slice record named `name`, stamped with this boot.
fn kept_run(root: &Path, run: &str, name: &str) -> PathBuf {
    let dir = private(&root.join(run)).expect("run folder");
    std::fs::write(dir.join(CLAIM), "").expect("claim");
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
    sweep(root.path(), &mut warnings, open_run).expect("sweep");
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
