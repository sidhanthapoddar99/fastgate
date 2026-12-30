use super::*;

#[test]
fn a_module_of_which_every_test_is_left_out_has_none() {
    let paths = ["api::".to_owned(), "db::".to_owned()];
    let mut modules = prefixes::Modules::new(&paths);
    let choice = Choice {
        prefixes: &paths,
        names: &Names {
            except: vec!["health".to_owned()],
            ..Names::default()
        },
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

/// What makes a guest run again on a slot of its own. A fault stands: a second run proves nothing of it.
#[test]
fn only_a_failed_or_timed_out_guest_runs_again() {
    for (reported, seconds, missed) in [
        (Reported::Passed, 2, false),
        (Reported::Passed, 3, false),
        (Reported::Failed, 1, true),
        (Reported::TimedOut, 1, true),
    ] {
        let took = Some(Duration::from_secs(seconds));
        let mut done = Completed {
            row: Some(CaseResult::new(CaseId("a".into()), reported, took)),
            faults: Vec::new(),
        };
        assert_eq!(done.failed(), missed, "{reported:?} {seconds}");
        assert_eq!(done.may_clash(), missed);
        done.row.as_mut().unwrap().message = Some("the test crashed".into());
        assert_eq!(done.may_clash(), reported == Reported::TimedOut);
        done.row.as_mut().unwrap().message = None;
        done.faults = vec![Diagnostic::error(
            &fastgate_diag::codes::run::INTERRUPTED,
            "a fault",
        )];
        assert!(!done.failed());
        assert!(!done.may_clash());
    }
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

/// A nested harness prints its own summary on the case's stdout, and a wrapper may cut the case's
/// own one off, so more than one summary gives no time, and the case is held to its wall time.
#[test]
fn nested_harness_output_cannot_replace_the_outer_outcome_or_supply_its_time() {
    let outer = "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 2 filtered out; finished in 0.03s";
    let nested = "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s";
    for noise in [
        format!(
            "running 1 test\ntest outer ... \nrunning 1 test\ntest nested ... ok\n{nested}\nok\n{outer}\n"
        ),
        // Two short summaries of children, and the case's own cut off by a wrapper.
        format!("running 1 test\ntest outer ... \n{nested}\n{nested}\n"),
    ] {
        assert!(case_summary(&noise, Reported::Passed).is_none(), "{noise}");
    }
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
