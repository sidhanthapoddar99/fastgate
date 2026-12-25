use super::{SkipCounts, judged_cases, judged_rows};
use crate::case::{CaseId, CaseResult, Reported};
use crate::contract::Filter;
use SkipCounts::{AllAsked, AllFiltered, ByName};

fn id(name: &str) -> CaseId {
    CaseId(name.to_owned())
}

fn row(name: &str, reported: Reported) -> CaseResult {
    CaseResult::new(id(name), reported, None)
}

fn holds(text: &str) -> Option<Filter> {
    Some(Filter::Holds(vec![text.to_owned()]))
}

#[test]
fn a_skipped_case_counts_only_when_nothing_else_proves_what_was_asked() {
    let rows = [
        row("A x", Reported::Passed),
        row("A later", Reported::Skipped),
    ];
    let named = |name: &str| Some(Filter::Case(id(name)));
    for (filter, expected) in [
        (None, [1, 1, 1]),
        (holds("x"), [1, 1, 1]),
        (holds("a"), [1, 2, 2]),
        (named("A later"), [2, 2, 2]),
        (named("A x"), [2, 1, 1]),
    ] {
        let count = |when| judged_rows(&rows, filter.as_ref(), when).len();
        let counts = [ByName, AllFiltered, AllAsked].map(count);
        assert_eq!(counts, expected, "{filter:?}");
    }
}

#[test]
fn a_run_of_skips_alone_without_a_filter_counts_them_only_where_the_runner_says_so() {
    let rows = [row("A later", Reported::Skipped)];
    let count = |when| judged_rows(&rows, None, when).len();
    assert_eq!([ByName, AllFiltered, AllAsked].map(count), [0, 0, 1]);
}

#[test]
fn a_case_with_no_row_must_give_a_result() {
    let cases = [id("A x"), id("A later"), id("A cut")];
    let rows = [
        row("A x", Reported::Passed),
        row("A later", Reported::Skipped),
    ];
    let judged = judged_cases(&cases, &rows, None, ByName);
    assert_eq!(judged, [id("A x"), id("A cut")]);
}
