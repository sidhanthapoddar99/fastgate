use super::*;

/// Which ends leave the older pass of a test, for a budget of one second.
#[test]
fn only_a_pass_at_the_first_try_within_the_budget_and_a_skip_leave_the_older_pass() {
    let row = |reported, took: u64, retries| {
        let took = Some(Duration::from_millis(took));
        let mut row = CaseResult::new(CaseId("a".into()), reported, took);
        row.retries = Some(retries);
        row
    };
    let budget = Some(Duration::from_secs(1));
    for (what, row, stays) in [
        ("passed", row(Reported::Passed, 900, 0), true),
        ("skipped", row(Reported::Skipped, 0, 0), true),
        ("over the budget", row(Reported::Passed, 1100, 0), false),
        ("at a second try", row(Reported::Passed, 900, 1), false),
        ("failed", row(Reported::Failed, 900, 0), false),
        ("timed out", row(Reported::TimedOut, 900, 0), false),
    ] {
        let ended = super::super::failed(&row) || !overdue_or_retried(&[row], budget).is_empty();
        assert_eq!(!ended, stays, "{what}");
    }
}
