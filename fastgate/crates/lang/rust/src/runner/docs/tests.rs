use super::*;
use crate::runner::pretty;
use std::time::Duration;

const BUILD: &str = r#"{"reason":"build-finished","success":true}"#;
const PASS: &str =
    "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s";
const FAIL: &str = "test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s";
const EMPTY: &str =
    "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 2 filtered out; finished in 0.00s";

fn scan<'a>(
    lines: &[&str],
    selection: Option<&'a str>,
    policy: RunIgnored,
    budget: Option<Duration>,
) -> scan::Scan<'a> {
    let mut scan = scan::Scan::new("rustdoc/example", selection, policy, budget);
    for line in lines {
        scan.line(line);
    }
    scan
}

#[test]
fn merged_rustdoc_suites_keep_their_verified_cases_and_budget_proof() {
    let lines = [
        BUILD,
        "running 2 tests",
        "test src/lib.rs - docs (line 9) ... ignored, example only",
        "test src/lib.rs - docs (line 3) ... ok",
        "test result: ok. 1 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.00s",
        "running 1 test",
        "test src/lib.rs - docs (line 14) - compile fail ... ok",
        PASS,
        "all doctests ran in 0.10s; merged doctests compilation took 0.08s",
    ];
    let outcome = scan(
        &lines,
        None,
        RunIgnored::Default,
        Some(Duration::from_millis(20)),
    )
    .finish(Some(0), false);
    let scan::Evidence::Cases(rows) = outcome else {
        panic!("expected complete doctests")
    };
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].reported, Reported::Skipped);
    assert_eq!(
        rows[2].id.0,
        "rustdoc/example src/lib.rs - docs (line 14) - compile fail"
    );
    assert!(
        rows[1..]
            .iter()
            .all(|row| row.duration.is_none() && row.within_budget)
    );
    assert_eq!(rows[2].retries, Some(0));

    let outcome = scan(
        &lines,
        None,
        RunIgnored::Default,
        Some(Duration::from_millis(19)),
    )
    .finish(Some(0), false);
    let scan::Evidence::Cases(rows) = outcome else {
        panic!("expected complete doctests")
    };
    assert!(!rows[2].within_budget);
}

#[test]
fn the_build_and_closed_counts_are_required_for_a_verdict() {
    for lines in [
        vec![BUILD, "running 1 test", "test example ... ok"],
        vec![BUILD, "running 2 tests", "test example ... ok", PASS],
        vec!["running 1 test", "test example ... ok", PASS],
        vec![
            BUILD,
            "running 2 tests",
            "test example ... ok",
            "test example ... ok",
            PASS,
        ],
        vec![BUILD],
    ] {
        assert!(matches!(
            scan(&lines, None, RunIgnored::Default, None).finish(Some(0), false),
            scan::Evidence::Incomplete(..)
        ));
    }
    assert!(matches!(
        scan(
            &[r#"{"reason":"build-finished","success":false}"#],
            None,
            RunIgnored::Default,
            None
        )
        .finish(Some(101), false),
        scan::Evidence::BuildFailed
    ));
    assert!(matches!(
        scan(&[BUILD, "running 0 tests", EMPTY], None, RunIgnored::Default, None).finish(Some(0), false),
        scan::Evidence::Cases(rows) if rows.is_empty()
    ));
}

#[test]
fn exit_must_match_validated_failure_rows() {
    let lines = [
        BUILD,
        "running 1 test",
        "test example ... FAILED",
        "failures:",
        "---- example stdout ----",
        "panic message",
        "test result: the test's own text",
        PASS,
        "failures:",
        "    example",
        FAIL,
    ];
    assert!(matches!(
        scan(&lines, None, RunIgnored::Default, None).finish(Some(101), false),
        scan::Evidence::Cases(rows) if rows[0].reported == Reported::Failed
    ));
    assert!(matches!(
        scan(&lines, None, RunIgnored::Default, None).finish(Some(0), false),
        scan::Evidence::Incomplete(..)
    ));
    assert!(matches!(
        scan(&lines, None, RunIgnored::Default, None).finish(None, true),
        scan::Evidence::Incomplete(rows, _) if rows.len() == 1
    ));
}

#[test]
fn filters_and_ignored_policy_are_checked_against_the_rows() {
    let selection = Some("example");
    assert!(matches!(
        scan(
            &[BUILD, "running 1 test", "test unrelated ... ok", PASS],
            selection,
            RunIgnored::Default,
            None
        )
        .finish(Some(0), false),
        scan::Evidence::Incomplete(..)
    ));
    assert!(matches!(
        scan(&[BUILD, "running 1 test", "test example ... ok", PASS], selection, RunIgnored::Only, None)
            .finish(Some(0), false),
        scan::Evidence::Cases(rows) if rows.len() == 1
    ));
}

#[test]
fn cargo_arguments_keep_the_exact_package_and_pass_literal_case_arguments() {
    let build = RustBuild {
        manifest: "Cargo.toml".to_owned(),
        manifest_declared: "Cargo.toml".into(),
        packages: vec!["all-old-packages".to_owned()],
        features: vec!["optional".to_owned()],
        profile: Some("checked".to_owned()),
        test_profile: Default::default(),
        target_dir: Some("custom-target".to_owned()),
        targets: Default::default(),
        group: None,
    };
    let words = command(
        &build,
        "one@1.2.3",
        RunIgnored::All,
        4,
        Some("--literal-case"),
    );
    assert_eq!(
        words,
        [
            "cargo",
            "test",
            "--doc",
            "--color",
            "never",
            "--message-format",
            "json-render-diagnostics",
            "--locked",
            "--manifest-path",
            "Cargo.toml",
            "-p",
            "one@1.2.3",
            "--features",
            "optional",
            "--target-dir",
            "custom-target",
            "--profile",
            "checked",
            "--",
            "--format=pretty",
            "--test-threads=4",
            "--include-ignored",
            "--",
            "--literal-case",
        ]
    );
}

#[test]
fn pretty_timing_retains_the_displayed_precision() {
    let result = pretty::summary(PASS).unwrap().unwrap();
    assert_eq!(result.elapsed, Duration::from_millis(10));
    assert_eq!(result.elapsed_upper, Duration::from_millis(20));
    assert_eq!(pretty::suite_size("running 1 test"), Ok(Some(1)));
    assert!(pretty::summary(&FAIL.replace("FAILED", "ok")).is_err());
    assert!(pretty::summary(&PASS.replace("0.01s", "NaNs")).is_err());
}
