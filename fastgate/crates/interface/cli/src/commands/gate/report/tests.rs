use super::*;

#[test]
fn a_later_refusal_cannot_turn_a_verified_red_rung_into_a_replay() {
    let mut report = Report::new(&Mode::All);
    let row = Row::new(
        Step::Lint,
        Status::Failed,
        Duration::ZERO,
        None,
        String::new(),
    );
    report.rungs.tell(row);
    let report = report.refused(fault("the worker could not retire"));
    assert_eq!(report.exit(), 1);
}

/// A worker that leaves no timings pending writes no such field, so a report keeps the same bytes on
/// a host whose runs record their own timings, and a report without the field reads back as none.
#[test]
fn a_report_with_no_pending_timings_writes_and_reads_no_such_field() {
    let mut report = Report::new(&Mode::All);
    for step in Step::ALL {
        let (status, took) = (Status::Passed, Duration::from_secs(1));
        report
            .rungs
            .tell(Row::new(step, status, took, None, String::new()));
    }
    let doc = serde_json::to_value(&report).expect("the worker's report");
    assert!(doc.get("pending_timings").is_none(), "{doc}");
    let read: Report = serde_json::from_value(doc).expect("the report reads back");
    assert!(read.pending_timings.is_none());
    let mut coordinator = Report::new(&Mode::All);
    coordinator
        .complete_worker(read, 0)
        .expect("a consistent worker report");
    assert!(coordinator.pending_timings.is_none());
}

/// What the verdict does not need goes part by part until the report fits.
#[test]
fn a_report_that_is_too_long_drops_its_extras_and_never_its_verdict() {
    let sample = serde_json::json!({
        "target": "t", "kind": "test", "grant_bytes": 1, "peak_bytes": 1
    });
    let mut report = Report::new(&Mode::All);
    report.trace = Some(Default::default());
    let sample = serde_json::from_value(sample).expect("a memory sample");
    report.leaf_insight_memory.push(sample);
    let whole = report.encoded(REPORT_LIMIT).expect("whole").len();
    assert!(report.encoded(whole - 1).is_err());
    assert!(report.drop_extra());
    assert!(report.trace.is_none(), "the stages go first");
    assert!(report.encoded(whole - 1).is_ok());
    while report.drop_extra() {}
    assert!(report.leaf_insight_memory.is_empty());
    assert_eq!(report.exit(), Report::new(&Mode::All).exit());
}

fn rows(ended: &[(Step, Status)]) -> Report {
    let mut report = Report::new(&Mode::All);
    for (step, status) in ended {
        let row = Row::new(*step, *status, Duration::ZERO, None, String::new());
        report.rungs.tell(row);
    }
    report
}

/// The one rule that a report being filled, a report read whole and an interrupt all go by.
#[test]
fn a_rung_stands_only_beside_rungs_that_let_it_start() {
    use Status::{CouldNotRun, Failed, Interrupted, NoWork, Passed};
    let next = |ended: &[(Step, Status)]| {
        let report = rows(ended);
        let mut steps = Step::ALL.into_iter().filter(|step| report.may_tell(*step));
        (steps.next(), steps.next())
    };
    assert_eq!(next(&[]), (Some(Step::Lint), None));
    for goes_on in [Passed, NoWork, CouldNotRun] {
        let after = next(&[(Step::Lint, goes_on)]);
        assert_eq!(after, (Some(Step::Typecheck), None), "{goes_on:?}");
    }
    for stops in [Failed, Interrupted] {
        assert_eq!(next(&[(Step::Lint, stops)]), (None, None), "{stops:?}");
    }
    let tests = Report {
        mode: "test".into(),
        ..rows(&[])
    };
    assert!(tests.may_tell(Step::Test) && !tests.may_tell(Step::Lint));
}

#[test]
fn a_report_holds_together_only_when_each_row_can_stand_beside_the_others() {
    use Status::{Failed, Passed};
    let passed = Step::ALL.map(|step| (step, Passed));
    assert!(rows(&passed).holds_together());
    let red = (Step::Typecheck, Failed);
    assert!(rows(&[passed[0], red]).holds_together());
    let after_red = rows(&[passed[0], red, passed[2]]);
    assert!(!after_red.holds_together(), "a row after a red one");
    let unsaid = rows(&[passed[0], passed[2], passed[3]]);
    assert!(!unsaid.holds_together(), "a row after one that is missing");
    let short = rows(&passed[..3]);
    assert!(
        !short.holds_together(),
        "a rung is missing and nothing says why"
    );
    let refused = short.refused(fault("why"));
    assert!(refused.holds_together());
    let mut misplaced = rows(&passed);
    misplaced.rungs[Step::Lint].step = Step::Check;
    assert!(!misplaced.holds_together(), "two rows of one name");
}
