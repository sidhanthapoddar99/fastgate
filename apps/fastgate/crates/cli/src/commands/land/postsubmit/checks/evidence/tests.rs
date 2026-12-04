use super::*;
use std::path::PathBuf;

fn fixture() -> tempfile::TempDir {
    let target = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target");
    std::fs::create_dir_all(&target).unwrap();
    tempfile::tempdir_in(target).unwrap()
}

fn id(suite: Suite, binary: &str, case: &str) -> FailureId {
    FailureId {
        suite,
        binary: binary.to_owned(),
        case: case.to_owned(),
    }
}

#[test]
fn replay_expression_matches_a_whole_binary_and_literal_test_name() {
    let target = id(
        Suite::Parity,
        "fastgate::bin/fastgate",
        "checks::x[a+b]/end",
    );
    assert_eq!(
        RequestCase::new(&target).unwrap().expression,
        r"(all() & binary_id(=fastgate::bin/fastgate) & test(/^checks::x\[a\+b\]\/end$/))"
    );
}

#[test]
fn duplicate_replay_ids_and_unrequested_results_are_refused() {
    let temp = fixture();
    let report = temp.path().join("result.json");
    let wanted = BTreeSet::from([id(Suite::Parity, "fastgate-parity::oracle", "one")]);
    let row =
        r#"{"suite":"parity","binary":"fastgate-parity::oracle","case":"one","outcome":"passed"}"#;
    std::fs::write(&report, format!("[{row},{row}]")).unwrap();
    assert!(fixture_report(&report, Some(&wanted), Some(0)).is_err());
    std::fs::write(&report, format!("[{}]", row.replace("\"one\"", "\"more\""))).unwrap();
    assert!(fixture_report(&report, Some(&wanted), Some(0)).is_err());
    std::fs::write(&report, format!("[{}]", row.replace("passed", "absent"))).unwrap();
    let result = fixture_report(&report, Some(&wanted), Some(0)).unwrap();
    assert_eq!(result.absent, wanted);
    assert_eq!(result.verdict, PostsubmitVerdict::CouldNotRun);
}

#[test]
fn replay_distinguishes_missing_cases_from_passes_and_same_names_in_other_binaries() {
    let temp = fixture();
    let dir = temp.path();
    let present = id(Suite::Parity, "fastgate::integration", "same_name");
    let absent = id(Suite::Parity, "fastgate::bin/fastgate", "same_name");
    let expected = BTreeSet::from([present.clone(), absent.clone()]);
    let selected = serde_json::to_vec(&[&present]).unwrap();
    std::fs::write(dir.join("parity.selected.json"), selected).unwrap();
    let xml = r#"<testsuite tests="1" failures="0"><testcase classname="fastgate::integration" name="same_name"/></testsuite>"#;
    std::fs::write(dir.join("parity.xml"), xml).unwrap();
    std::fs::write(dir.join("parity.exit"), "0\n").unwrap();
    let result = replay_suite(dir, Suite::Parity, &expected).unwrap();
    assert_eq!(result.passed, BTreeSet::from([present]));
    assert_eq!(result.absent, BTreeSet::from([absent]));
    assert_eq!(result.verdict, PostsubmitVerdict::CouldNotRun);
    std::fs::write(
        dir.join("parity.xml"),
        xml.replace("::integration", "::bin/fastgate"),
    )
    .unwrap();
    assert!(replay_suite(dir, Suite::Parity, &expected).is_err());
}

#[test]
fn the_parity_adapter_requires_consistent_exact_and_aggregate_verdicts() {
    let temp = fixture();
    let dir = temp.path();
    let xml = r#"<testsuite tests="1" failures="1"><testcase classname="oracle::integration" name="identical"><failure>failure</failure></testcase></testsuite>"#;
    std::fs::write(dir.join("parity.xml"), xml).unwrap();
    std::fs::write(dir.join("parity.exit"), "0\n").unwrap();
    assert!(full_suite(dir, Suite::Parity).is_err());
    std::fs::write(dir.join("parity.exit"), "1\n").unwrap();
    let result = full_suite(dir, Suite::Parity).unwrap();
    assert_eq!(
        result.failures,
        BTreeSet::from([id(Suite::Parity, "oracle::integration", "identical")])
    );
    assert!(aggregate_failed(dir, "parity-docs", "parity doctests").is_err());
    std::fs::write(dir.join("parity-docs.exit"), "1\n").unwrap();
    assert!(aggregate_failed(dir, "parity-docs", "parity doctests").unwrap());
}
