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
    let target = id(Suite::Cli, "fastgate::bin/fastgate", "checks::x[a+b]/end");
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
    let present = id(Suite::Cli, "fastgate::integration", "same_name");
    let absent = id(Suite::Cli, "fastgate::bin/fastgate", "same_name");
    let expected = BTreeSet::from([present.clone(), absent.clone()]);
    let selected = serde_json::to_vec(&[&present]).unwrap();
    std::fs::write(dir.join("cli.selected.json"), selected).unwrap();
    let xml = r#"<testsuite tests="1" failures="0"><testcase classname="fastgate::integration" name="same_name"/></testsuite>"#;
    std::fs::write(dir.join("cli.xml"), xml).unwrap();
    std::fs::write(dir.join("cli.exit"), "0\n").unwrap();
    let result = replay_rust(dir, &expected).unwrap();
    assert_eq!(result.passed, BTreeSet::from([present]));
    assert_eq!(result.absent, BTreeSet::from([absent]));
    assert_eq!(result.verdict, PostsubmitVerdict::CouldNotRun);
    std::fs::write(
        dir.join("cli.xml"),
        xml.replace("::integration", "::bin/fastgate"),
    )
    .unwrap();
    assert!(replay_rust(dir, &expected).is_err());
}

#[test]
fn structured_nextest_failure_is_qualified_by_binary_and_suite() {
    let temp = fixture();
    let dir = temp.path();
    let cli = r#"<testsuite tests="1" failures="0"><testcase classname="fastgate::integration" name="identical"/></testsuite>"#;
    let parity = r#"<testsuite tests="1" failures="1"><testcase classname="fastgate-parity::integration" name="identical"><failure>failure</failure></testcase></testsuite>"#;
    std::fs::write(dir.join("cli.xml"), cli).unwrap();
    std::fs::write(dir.join("cli.exit"), "0\n").unwrap();
    std::fs::write(dir.join("parity.xml"), parity).unwrap();
    std::fs::write(dir.join("parity.exit"), "1\n").unwrap();
    for (name, _) in AGGREGATE_SUITES {
        std::fs::write(dir.join(format!("{name}.exit")), "0\n").unwrap();
    }
    let result = full_rust(dir).unwrap();
    assert_eq!(result.verdict, PostsubmitVerdict::Red);
    assert_eq!(
        result.failures,
        BTreeSet::from([id(
            Suite::Parity,
            "fastgate-parity::integration",
            "identical"
        )])
    );
    assert!(reconcile_exit(Some(0), &result).is_err());
}

#[test]
fn red_doctests_are_reported_even_with_exact_failures_from_other_binaries() {
    let temp = fixture();
    let dir = temp.path();
    let xml = r#"<testsuite tests="1" failures="1"><testcase classname="fastgate-select" name="known"><failure>failed</failure></testcase></testsuite>"#;
    std::fs::write(dir.join("cli.xml"), xml).unwrap();
    std::fs::write(dir.join("cli.exit"), "1\n").unwrap();
    let ok = r#"<testsuite tests="1" failures="0"><testcase classname="fastgate-parity" name="ok"/></testsuite>"#;
    std::fs::write(dir.join("parity.xml"), ok).unwrap();
    std::fs::write(dir.join("parity.exit"), "0\n").unwrap();
    std::fs::write(dir.join("workspace-docs.exit"), "1\n").unwrap();
    std::fs::write(dir.join("parity-docs.exit"), "0\n").unwrap();
    assert!(full_rust(dir).is_err(), "the wrapper verdict is missing");
    std::fs::write(dir.join("wrappers.exit"), "0\n").unwrap();
    let result = full_rust(dir).unwrap();
    assert_eq!(result.verdict, PostsubmitVerdict::Red);
    assert_eq!(result.aggregate_failures, ["workspace doctests"]);
    assert_eq!(result.failures.len(), 1);
    reconcile_exit(Some(1), &result).unwrap();

    std::fs::write(
        dir.join("cli.xml"),
        ok.replace("fastgate-parity", "fastgate-select"),
    )
    .unwrap();
    std::fs::write(dir.join("cli.exit"), "0\n").unwrap();
    let result = full_rust(dir).unwrap();
    assert_eq!(result.verdict, PostsubmitVerdict::Red);
    assert!(result.failures.is_empty());
    reconcile_exit(Some(1), &result).unwrap();
}

#[test]
fn incomplete_other_suite_keeps_identified_failures_without_an_attributable_verdict() {
    let temp = fixture();
    let dir = temp.path();
    let xml = r#"<testsuite tests="1" failures="1"><testcase classname="fastgate::integration" name="red"><failure>failed</failure></testcase></testsuite>"#;
    std::fs::write(dir.join("cli.xml"), xml).unwrap();
    std::fs::write(dir.join("cli.exit"), "1\n").unwrap();
    std::fs::write(dir.join("parity.exit"), "3\n").unwrap();
    let result = partial_rust(dir, None);
    assert_eq!(result.verdict, PostsubmitVerdict::CouldNotRun);
    assert_eq!(
        result.failures,
        BTreeSet::from([id(Suite::Cli, "fastgate::integration", "red")])
    );
    assert!(result.passed.is_empty());
}
