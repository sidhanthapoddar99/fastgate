use super::*;
use crate::runner::pretty;
use std::time::Duration;

const BUILD: &str = r#"{"reason":"build-finished","success":true}"#;
const PASS: &str =
    "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s";
const FAIL: &str = "test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s";
const EMPTY: &str =
    "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 2 filtered out; finished in 0.00s";

fn scan<'a>(lines: &[&str], selection: &'a [String], policy: RunIgnored) -> scan::Scan<'a> {
    static GROUP: std::sync::LazyLock<[String; 1]> =
        std::sync::LazyLock::new(|| ["rustdoc/example".to_owned()]);
    let mut scan = scan::Scan::new(&*GROUP, None, selection, policy);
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
    let outcome = scan(&lines, &[], RunIgnored::Default).finish(Some(0), false);
    let scan::Evidence::Cases(rows) = outcome else {
        panic!("expected complete doctests")
    };
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].reported, Reported::Skipped);
    assert_eq!(
        rows[2].id.0,
        "rustdoc/example src/lib.rs - docs (line 14) - compile fail"
    );
    // Each passed case is bounded by its suite's closing time, rounding included, which the judge
    // holds to a budget: 0.00s closes within 10 ms, 0.01s within 20 ms.
    let bounds: Vec<_> = rows[1..]
        .iter()
        .map(|row| (row.duration, row.at_most))
        .collect();
    let ms = |n| Some(Duration::from_millis(n));
    assert_eq!(bounds, [(None, ms(10)), (None, ms(20))]);
    assert_eq!(rows[2].retries, Some(0));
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
            scan(&lines, &[], RunIgnored::Default).finish(Some(0), false),
            scan::Evidence::Incomplete(..)
        ));
    }
    assert!(matches!(
        scan(
            &[r#"{"reason":"build-finished","success":false}"#],
            &[],
            RunIgnored::Default,
        )
        .finish(Some(101), false),
        scan::Evidence::BuildFailed
    ));
    assert!(matches!(
        scan(&[BUILD, "running 0 tests", EMPTY], &[], RunIgnored::Default).finish(Some(0), false),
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
        scan(&lines, &[], RunIgnored::Default).finish(Some(101), false),
        scan::Evidence::Cases(rows) if rows[0].reported == Reported::Failed
    ));
    assert!(matches!(
        scan(&lines, &[], RunIgnored::Default).finish(Some(0), false),
        scan::Evidence::Incomplete(..)
    ));
    assert!(matches!(
        scan(&lines, &[], RunIgnored::Default).finish(None, true),
        scan::Evidence::Incomplete(rows, _) if rows.len() == 1
    ));
}

#[test]
fn a_case_of_several_texts_holds_one_of_them() {
    let selection: &[String] = &["other".to_owned(), "example".to_owned()];
    let lines = [BUILD, "running 1 test", "test example ... ok", PASS];
    assert!(matches!(
        scan(&lines, selection, RunIgnored::Default).finish(Some(0), false),
        scan::Evidence::Cases(rows) if rows.len() == 1
    ));
}

#[test]
fn filters_and_ignored_policy_are_checked_against_the_rows() {
    let selection: &[String] = &["example".to_owned()];
    assert!(matches!(
        scan(
            &[BUILD, "running 1 test", "test unrelated ... ok", PASS],
            selection,
            RunIgnored::Default,
        )
        .finish(Some(0), false),
        scan::Evidence::Incomplete(..)
    ));
    assert!(matches!(
        scan(&[BUILD, "running 1 test", "test example ... ok", PASS], selection, RunIgnored::Only)
            .finish(Some(0), false),
        scan::Evidence::Cases(rows) if rows.len() == 1
    ));
}

/// What one call over the packages `a` and `b` proves from `lines`.
fn placed(lines: &[&str], exit: i32) -> scan::Evidence {
    let groups = ["rustdoc/a".to_owned(), "rustdoc/b".to_owned()];
    let omitted = BTreeSet::new();
    let mut scan = scan::Scan::new(&groups, Some(&omitted), &[], RunIgnored::Default);
    for line in lines {
        scan.line(line);
    }
    scan.finish(Some(exit), false)
}

const A: &str = "fastgate: doctests of package 0";
const B: &str = "fastgate: doctests of package 1";
const ONE: &str = "running 1 test";
const CASE: &str = "test src/lib.rs - f (line 1) ... ok";

#[test]
fn one_call_gives_each_case_to_the_package_that_opened_its_suite() {
    let lines = [
        BUILD,
        B,
        ONE,
        CASE,
        PASS,
        "running 0 tests",
        EMPTY,
        A,
        ONE,
        CASE,
        PASS,
    ];
    let scan::Evidence::Cases(rows) = placed(&lines, 0) else {
        panic!("expected complete doctests")
    };
    let ids: Vec<&str> = rows.iter().map(|row| row.id.0.as_str()).collect();
    assert_eq!(
        ids,
        [
            "rustdoc/b src/lib.rs - f (line 1)",
            "rustdoc/a src/lib.rs - f (line 1)"
        ]
    );
}

#[test]
fn one_call_that_leaves_a_package_out_is_no_evidence() {
    for (why, lines) in [
        ("b never opened", vec![BUILD, A, ONE, CASE, PASS]),
        ("a closed no suite", vec![BUILD, A, B, ONE, CASE, PASS]),
        ("b closed no suite", vec![BUILD, A, ONE, CASE, PASS, B]),
        (
            "a is cut off",
            vec![BUILD, A, ONE, CASE, B, ONE, CASE, PASS],
        ),
        (
            "a opened twice",
            vec![
                BUILD,
                A,
                ONE,
                CASE,
                PASS,
                A,
                "running 0 tests",
                EMPTY,
                B,
                ONE,
                CASE,
                PASS,
            ],
        ),
        (
            "an unknown package",
            vec![
                BUILD,
                A,
                ONE,
                CASE,
                PASS,
                B,
                ONE,
                CASE,
                PASS,
                "fastgate: doctests of package 2",
            ],
        ),
    ] {
        assert!(
            matches!(placed(&lines, 0), scan::Evidence::Incomplete(..)),
            "{why}"
        );
    }
}

#[test]
fn suites_that_nothing_opened_are_not_placed() {
    let unopened = [BUILD, ONE, CASE, PASS];
    for lines in [&unopened[..], &[BUILD]] {
        assert!(matches!(placed(lines, 0), scan::Evidence::Unplaced));
    }
    // A build that failed started no rustdoc at all, so it needs no second look.
    let failed = r#"{"reason":"build-finished","success":false}"#;
    assert!(matches!(
        placed(&[failed], 101),
        scan::Evidence::BuildFailed
    ));
    assert!(matches!(placed(&[], 101), scan::Evidence::Incomplete(..)));
}

#[test]
fn cargo_arguments_keep_the_exact_package_and_pass_literal_case_arguments() {
    let build = RustBuild {
        manifest: "Cargo.toml".to_owned(),
        manifest_declared: "Cargo.toml".into(),
        packages: vec!["one@1.2.3".to_owned()],
        features: vec!["optional".to_owned()],
        profile: Some("checked".to_owned()),
        settings: Default::default(),
        target_dir: Some("custom-target".to_owned()),
        targets: Default::default(),
        group: None,
    };
    let several = [&[][..], &["a b".into(), "c".into()]];
    let several = command(&build, RunIgnored::Default, 1, several.into());
    assert_eq!(several[several.len() - 3..], ["--", "a b", "c"]);
    let more = ["--skip", "slow"].map(str::to_owned);
    let words = command(
        &build,
        RunIgnored::All,
        4,
        (&more, &["--literal-case".into()]),
    );
    assert_eq!(
        words,
        [
            "cargo",
            "test",
            "--doc",
            "--no-fail-fast",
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
            "--skip",
            "slow",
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
