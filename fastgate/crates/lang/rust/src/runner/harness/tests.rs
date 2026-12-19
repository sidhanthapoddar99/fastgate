use super::*;

#[test]
fn native_database_prefixes_must_survive_the_configured_filter() {
    let paths = ["api::".to_owned(), "db::".to_owned()];
    let mut modules = prefixes::Modules::new(&paths);
    let choice = Choice {
        prefixes: &paths,
        configured_filter: Some("db_only"),
        mode: RunIgnored::Only,
        filter: None,
        left_out: &[],
    };
    assert!(!choice.selects(&mut modules, "api::health", true));
    assert!(choice.selects(&mut modules, "db::db_only", true));
    assert_eq!(modules.missing(), Some("api::"));
}

#[test]
fn inventory_keeps_qualified_labels_and_rejects_duplicate_rows() {
    let inventory = names(b"a::b: test\nlong bench: benchmark\n").unwrap();
    assert_eq!(inventory, BTreeSet::from(["a::b".to_owned()]));
    assert!(names(b"a: test\na: test\n").is_err());
    assert!(names(b"running 0 tests\n").is_err());
}

#[test]
fn rounded_time_cannot_pass_a_budget_inside_its_uncertainty() {
    let line = "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.03s";
    let summary = pretty::summary(line).unwrap().unwrap();
    let wall = Duration::from_millis(55);
    let elapsed = Duration::from_millis(30);
    assert_eq!(
        measured(&summary, wall, Some(Duration::from_millis(35))),
        None
    );
    assert_eq!(
        measured(&summary, wall, Some(Duration::from_millis(45))),
        Some(elapsed)
    );
    assert_eq!(
        measured(&summary, wall, Some(Duration::from_millis(15))),
        Some(elapsed)
    );
    assert_eq!(measured(&summary, elapsed, Some(elapsed)), Some(elapsed));
}

#[test]
fn a_natural_exit_requires_one_complete_outcome_for_the_exact_case() {
    assert_eq!(
        witness("foo::bar", b"ok foo::bar\n", Some(0)),
        Ok(Reported::Passed)
    );
    assert_eq!(
        witness("foo::bar", b"failed foo::bar\n", Some(101)),
        Ok(Reported::Failed)
    );
    assert!(witness("foo::bar", b"", Some(0)).is_err());
    assert!(witness("foo::bar", b"ok foo::bar", Some(0)).is_err());
    assert!(witness("foo::bar", b"ignored foo::bar\n", Some(0)).is_err());
    assert!(witness("foo::bar", b"failed foo::bar\n", Some(0)).is_err());
    assert!(witness("foo", b"ok foo::bar\n", Some(0)).is_err());
    assert!(witness("foo::bar", b"ok foo::bar\nok another\n", Some(0)).is_err());
}

#[test]
fn a_should_panic_case_that_fails_with_a_reason_is_a_failure() {
    for record in [
        "failed: test did not panic as expected at src/lib.rs:1:28 foo::bar\n",
        "failed: panic did not contain expected string\n      panic message: \"one\"\n expected substring: \"a b\" foo::bar\n",
    ] {
        let record = record.as_bytes();
        assert_eq!(witness("foo::bar", record, Some(101)), Ok(Reported::Failed));
        assert!(witness("foo::bar", record, Some(0)).is_err());
        assert!(witness("bar", record, Some(101)).is_err());
        assert!(witness("foo::bar", &record[..record.len() - 1], Some(101)).is_err());
    }
}

/// A nested harness prints its own summary on the case's stdout, before the case's own or after
/// it; the case's time is the longest of them, so a short nested one never stands for it.
#[test]
fn nested_harness_output_cannot_replace_the_outer_outcome_or_shorten_its_time() {
    let outer = "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 2 filtered out; finished in 0.03s";
    let nested = "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s";
    for noise in [
        format!(
            "running 1 test\ntest outer ... \nrunning 1 test\ntest nested ... ok\n{nested}\nok\n{outer}\n"
        ),
        format!("running 1 test\ntest outer ... ok\n{outer}\n{nested}\n"),
    ] {
        let summary = case_summary(&noise, Reported::Passed).expect("a time");
        assert_eq!(summary.elapsed, Duration::from_millis(30), "{noise}");
    }
    let failed = "test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.05s";
    let mixed = format!("{failed}\n{outer}\n");
    assert!(
        case_summary(&mixed, Reported::Passed).is_none(),
        "no other outcome's time"
    );
    assert_eq!(
        witness("outer", b"ok outer\n", Some(0)),
        Ok(Reported::Passed)
    );
    assert!(witness("outer", b"", Some(0)).is_err());
    assert_eq!(
        case_summary(outer, Reported::Passed).unwrap().elapsed,
        Duration::from_millis(30)
    );
}
