use super::*;
use std::fmt::Write;
use std::time::Duration;

const PASSED: &str =
    r#"{"t":"case","file":"a.py","name":"test_a","outcome":"passed","ms":1,"attempts":1}"#;
const FAILS: &str =
    r#"{"t":"case","file":"a.py","name":"test_a","outcome":"failed","ms":1,"attempts":1}"#;
const BEGINS: &str = r#"{"t":"begin","file":"a.py","name":"test_a"}"#;

/// A process that wrote `lines` and, when `whole`, its end line.
fn ran(lines: &[&str], whole: bool, exit: Option<i32>) -> Ran {
    let dir = tempfile::tempdir().expect("a folder");
    let mut text = String::from(
        "{\"t\":\"start\",\"v\":1,\"tool\":\"pytest\",\"version\":\"9\",\"root\":\"/\"}\n",
    );
    lines
        .iter()
        .for_each(|line| writeln!(text, "{line}").expect("a line"));
    if whole {
        writeln!(
            text,
            "{{\"t\":\"end\",\"lines\":{},\"left\":0}}",
            lines.len() + 1
        )
        .expect("a line");
    }
    std::fs::write(dir.path().join("events"), text).expect("events");
    let mut ran = Ran::default();
    let ended = Ended {
        exit,
        signal: None,
        killed: false,
        left: false,
        wall: Duration::from_secs(1),
        said: "the last words\n".to_owned(),
    };
    ran.finish(
        &mut Events::follow(&dir.path().join("events")),
        ended,
        &mut |_| {},
    );
    ran
}

#[track_caller]
fn broken(ran: &Ran, why: &str) {
    match ran.outcome() {
        Outcome::Broken(said) => assert!(said.contains(why), "{said}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_process_counts_when_its_end_its_exit_and_its_cases_agree() {
    assert_eq!(ran(&[PASSED], true, Some(0)).outcome(), Outcome::Whole);
    assert_eq!(ran(&[FAILS], true, Some(1)).outcome(), Outcome::Whole);
    // A group may hold files that give no case.
    assert_eq!(ran(&[], true, Some(5)).outcome(), Outcome::Whole);
}

#[test]
fn a_process_that_contradicts_itself_proves_nothing() {
    broken(
        &ran(&[PASSED], false, Some(0)),
        "exited 0: the test tool stopped before it reported its end",
    );
    broken(
        &ran(&[FAILS], true, Some(0)),
        "exited 0, and 1 of its cases failed",
    );
    broken(
        &ran(&[PASSED], true, Some(1)),
        "0 of its cases failed\n  the last words",
    );
    broken(&ran(&[PASSED], true, Some(5)), "exited 5");
    broken(&ran(&[PASSED], true, None), "was ended by a signal");
    broken(&ran(&[], false, Some(4)), "did not take its arguments");
    let mut late = ran(&[PASSED], true, Some(0));
    late.ended.killed = true;
    broken(&late, "time limit");
    let mut left = ran(&[PASSED], true, Some(0));
    left.ended.left = true;
    broken(&left, "left processes running");
}

#[test]
fn a_process_that_dies_names_the_case_that_ran() {
    let died = ran(&[BEGINS], false, None);
    let Outcome::Crashed(cases) = died.outcome() else {
        panic!("{:?}", died.outcome());
    };
    let row = died.died(&cases[0]);
    assert_eq!(
        (row.id.0.as_str(), row.reported),
        ("a.py test_a", Reported::Failed)
    );
    let mut slow = ran(&[BEGINS], false, Some(1));
    slow.ended.said = "noise\nTimeout (0:00:03)!\n  in test_a\n".to_owned();
    let row = slow.died(&cases[0]);
    assert_eq!(
        (row.reported, row.output.as_str()),
        (Reported::TimedOut, "Timeout (0:00:03)!\n  in test_a\n")
    );
}

#[test]
fn no_pytest_is_told_apart_from_a_failed_test() {
    assert_eq!(
        ran(&[], false, Some(97)).outcome(),
        Outcome::NoPytest("has no pytest")
    );
    assert!(matches!(
        ran(&[], false, Some(98)).outcome(),
        Outcome::NoPytest(_)
    ));
}

#[test]
fn the_start_is_what_no_file_took() {
    let file = r#"{"t":"file","file":"a.py","ms":400,"finished":true,"fixtures":["db"]}"#;
    let ran = ran(&[BEGINS, PASSED, file], true, Some(0));
    assert_eq!((ran.start(), ran.files["a.py"]), (600.0, 400.0));
}

#[test]
fn a_file_of_which_no_case_started_is_still_one_of_its_files() {
    let file = |name: &str| format!(r#"{{"t":"file","file":"{name}","ms":1,"finished":true}}"#);
    let (skips, has_cases) = (file("_skips.py"), file("a.py"));
    let ran = ran(&[&skips, BEGINS, PASSED, &has_cases], true, Some(0));
    assert_eq!(ran.all_files(), ["a.py", "_skips.py"]);
}

#[test]
fn a_process_names_the_cases_it_was_told_to_leave_and_the_projects_own_limit() {
    let stops = r#"{"t":"stops","after":2}"#;
    let unrun = r#"{"t":"unrun","file":"b.py","names":["test_b","T::test_c[a b]"]}"#;
    let ran = ran(&[stops, unrun], true, Some(0));
    let names = ["b.py test_b", "b.py T::test_c[a b]"].map(|id| CaseId(id.to_owned()));
    assert_eq!((ran.limit, &*ran.unrun), (Some(2), &names[..]));
    assert!(!ran.cut_short());
}

#[test]
fn files_wait_only_in_a_process_that_has_begun_and_said_its_order() {
    const ORDER: &str = r#"{"t":"order","files":["a.py","b.py","c.py"]}"#;
    let waiting = |lines: &[&str]| ran(lines, true, Some(0)).waiting().len();
    assert_eq!(waiting(&[ORDER]), 0);
    assert_eq!(waiting(&[BEGINS, PASSED]), 0);
    assert_eq!(waiting(&[ORDER, BEGINS, PASSED]), 2);
    let folder = tempfile::tempdir().expect("a folder");
    let mut ran = ran(&[ORDER, BEGINS, PASSED], true, Some(0));
    assert_eq!(ran.give(1), None, "no folder for the claims");
    ran.claims = Some(folder.path().to_owned());
    assert_eq!(ran.give(4), None);
    assert_eq!(ran.give(1), Some(vec!["c.py".to_owned()]));
    assert_eq!(
        (ran.waiting().len(), ran.give(1)),
        (1, Some(vec!["b.py".to_owned()]))
    );
    assert!(ran.waiting().is_empty());
    ran.order.push("c.py".to_owned());
    assert!(ran.waiting().is_empty());
}
