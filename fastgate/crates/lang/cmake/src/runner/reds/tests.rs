use super::*;
use fastgate_reuse::program::{Facts, Look, Mode};

/// Which ends leave the older pass of a test, for a budget of one second.
#[test]
fn only_a_pass_at_the_first_try_within_the_budget_and_a_skip_leave_the_older_pass() {
    let dir = tempfile::tempdir().expect("a folder");
    let passes = Passes::open(dir.path());
    let reds = Reds {
        target: "c",
        passes: Passes::new(dir.path()),
        any: AtomicBool::new(false),
        unmarked: dir.path().join("older"),
        asked: RefCell::default(),
    };
    let row = |reported, took: u64, retries| {
        let took = Some(Duration::from_millis(took));
        let mut row = CaseResult::new(CaseId("a".into()), reported, took);
        row.retries = Some(retries);
        row
    };
    for (what, row, stays) in [
        ("passed", row(Reported::Passed, 900, 0), true),
        ("skipped", row(Reported::Skipped, 0, 0), true),
        ("over the budget", row(Reported::Passed, 1100, 0), false),
        ("at a second try", row(Reported::Passed, 900, 1), false),
        ("failed", row(Reported::Failed, 900, 0), false),
        ("timed out", row(Reported::TimedOut, 900, 0), false),
    ] {
        let test = test("c", &row.id);
        let look = || passes.look(Facts::default().key(), &test, Mode::On, &mut || false);
        passes.store(&look().1).expect("stored");
        reds.hear(&row);
        reds.hear_last(&[row], Some(Duration::from_secs(1)));
        assert_eq!(look().0 == Look::Kept, stays, "{what}");
    }
}
