use super::*;

#[test]
fn presubmit_parity_reaches_the_shared_toolchain_and_parity_inputs() {
    use fastgate_config::{Find, LoadOptions, load};
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(4)
        .unwrap();
    let mut loaded = load(&LoadOptions::files_only(Find::File(
        root.join("fastgate.toml"),
    )))
    .unwrap();
    for (path, expected) in [
        ("apps/fastgate/crates/cli/src/main.rs", false),
        ("apps/fastgate/VERSION", false),
        ("rust-toolchain.toml", true),
        ("apps/fastgate/crates/select/src/lib.rs", true),
        ("tools/parity/Cargo.lock", true),
    ] {
        let settings = settings(
            loaded.config.runs.get_mut("fastgate").unwrap(),
            &root.join("apps/fastgate"),
        )
        .unwrap();
        settings.presubmit = Some(RustPresubmit {
            changed: vec![root.join(path)],
            smoke: Vec::new(),
        });
        assert_eq!(requires_parity(&loaded).unwrap(), expected, "{path}");
    }
}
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
