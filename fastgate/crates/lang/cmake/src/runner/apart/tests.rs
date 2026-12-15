use super::*;
use crate::listing::Tests;
use std::path::Path;

fn row(name: &str, reported: Reported) -> CaseResult {
    let mut row = CaseResult::new(CaseId(name.into()), reported, None);
    row.retries = Some(0);
    row
}

fn ended(exit: Option<i32>, rows: &[(&str, Reported)]) -> Ended {
    let rows = rows.iter().map(|(name, reported)| row(name, *reported));
    Ended {
        end: RunEnd {
            exit,
            killed: exit.is_none(),
            report: Report::Read(rows.collect()),
            crashed: false,
            no_cases: false,
        },
        others_failed: false,
    }
}

/// The exit status, and each row with its outcome and its retries.
fn settled(first: &Ended, second: Ended) -> (Option<i32>, Vec<(String, Reported, usize)>) {
    let doubt = CaseId("b".into());
    let folder = tempfile::tempdir().expect("a folder");
    let tests = Tests::read(r#"{"kind": "ctestInfo", "tests": []}"#, folder.path());
    let tests = tests.expect("a list");
    let mut clashes = Clashes::load(folder.path(), "c", &tests, [folder.path(); 3]);
    let (end, cured) = settle(
        first,
        second,
        &BTreeSet::from([&doubt]),
        &BTreeSet::new(),
        &mut clashes,
    );
    let rows = end.report.rows().expect("the rows").iter();
    let rows = rows.map(|row| (row.id.0.clone(), row.reported, row.retries.unwrap_or(9)));
    let rows: Vec<_> = rows.collect();
    let retried = rows.iter().filter(|row| row.2 > 0).count();
    assert_eq!(retried, cured.len());
    (end.exit, rows)
}

use Reported::{Failed, Passed, Skipped};

/// A test apart that failed beside the others in a call of its own and passed alone runs after
/// the others from then on, so it passes at its first attempt again.
#[test]
fn a_test_apart_that_lost_beside_the_others_again_runs_after_them() {
    let folder = tempfile::tempdir().expect("a folder");
    let list = r#"{"kind": "ctestInfo", "tests": [
        {"name": "keeper", "command": ["/b/t", "k"]}, {"name": "sweeper", "command": ["/b/t", "s"]}]}"#;
    let tests = Tests::read(list, Path::new("/b")).expect("a list");
    let ids = tests.ids();
    let keeper = ids
        .iter()
        .find(|id| id.0.contains("keeper"))
        .expect("keeper");
    let mut clashes = Clashes::load(folder.path(), "c", &tests, [folder.path(); 3]);
    clashes.add(keeper, Why::Clashes);
    assert!(clashes.joins(keeper));
    let name = keeper.0.as_str();
    let first = ended(Some(8), &[(name, Failed), ("t sweeper", Passed)]);
    let apart = BTreeSet::from([keeper]);
    settle(
        &first,
        ended(Some(0), &[(name, Passed)]),
        &apart,
        &apart,
        &mut clashes,
    );
    assert!(!clashes.joins(keeper));
    // Passing after the others keeps it there.
    learn(&ended(Some(0), &[(name, Passed)]), &apart, &mut clashes);
    clashes.passed(keeper);
    assert!(clashes.has(keeper) && !clashes.joins(keeper));
}

#[test]
fn a_test_that_passes_alone_is_green_and_says_it_was_no_first_attempt() {
    let first = ended(Some(8), &[("a", Passed), ("b", Failed)]);
    let second = ended(Some(0), &[("b", Passed), ("known", Passed)]);
    let (exit, rows) = settled(&first, second);
    assert_eq!(exit, Some(0));
    let expected = [("a", Passed, 0), ("b", Passed, 1), ("known", Passed, 0)];
    assert_eq!(
        rows,
        expected.map(|(id, was, tries)| (id.into(), was, tries))
    );
}

#[test]
fn a_test_that_does_not_pass_alone_keeps_its_first_failure() {
    let first = ended(Some(8), &[("a", Passed), ("b", Failed)]);
    let stays = |second: Ended, exit: Option<i32>| {
        let (got, rows) = settled(&first, second);
        assert_eq!(got, exit);
        assert_eq!(rows[1], ("b".into(), Failed, 0));
    };
    stays(ended(Some(8), &[("b", Failed)]), Some(8));
    stays(ended(Some(0), &[("b", Skipped)]), Some(8));
    stays(ended(Some(0), &[]), Some(8));
    // A run that was stopped proves nothing.
    stays(ended(None, &[("b", Passed)]), None);
    // Nor does one whose clean-up failed.
    let mut second = ended(Some(8), &[("b", Passed)]);
    second.others_failed = true;
    stays(second, Some(8));
}

/// Such as a clean-up that CTest added, or a fault of CTest itself.
#[test]
fn an_exit_that_no_judged_test_explains_stays() {
    let passed = || ended(Some(0), &[("b", Passed)]);
    let mut first = ended(Some(8), &[("a", Passed), ("b", Failed)]);
    first.others_failed = true;
    assert_eq!(settled(&first, passed()).0, Some(8));
    let first = ended(Some(1), &[("a", Passed), ("b", Failed)]);
    assert_eq!(settled(&first, passed()).0, Some(1));
    let first = ended(Some(0), &[("a", Passed)]);
    let mut second = ended(Some(8), &[("known", Passed)]);
    second.others_failed = true;
    assert_eq!(settled(&first, second).0, Some(8));
}
