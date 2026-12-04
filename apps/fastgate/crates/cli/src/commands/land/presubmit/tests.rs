use super::*;
use sha2::{Digest, Sha256};

#[test]
fn approved_smoke_manifest_keeps_the_two_cli_binaries_and_all_rows() {
    assert_eq!(smoke(SMOKE).unwrap().len(), 327);
    let hash = fastgate_tree::Digest(Sha256::digest(SMOKE.as_bytes()).into()).to_string();
    assert_eq!(
        hash,
        "490a0ac529e9dfac28ce22234f42aec5a6e97f51b418e267cc06c0ab05f05e97"
    );
}

#[test]
fn rejects_a_duplicate_case_and_a_manifest_missing_a_binary() {
    let duplicate =
        "fastgate::integration one\nfastgate::integration one\nfastgate::bin/fastgate two\n";
    assert!(smoke(duplicate).unwrap_err().cause.contains("repeated"));
    assert!(
        smoke("fastgate::integration one\n")
            .unwrap_err()
            .cause
            .contains("both")
    );
}

#[test]
fn an_old_log_marker_cannot_attest_to_a_second_gate_tree() {
    let scratch = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
    let dir = tempfile::tempdir_in(scratch).unwrap();
    let log = dir.path().join("gate.log");
    std::fs::write(&log, "fastgate-presubmit-verified base previous\n").unwrap();
    assert!(!verified(&log, "base", "current").unwrap());
    std::fs::write(&log, "fastgate-presubmit-verified base current\n").unwrap();
    assert!(verified(&log, "base", "current").unwrap());
}
