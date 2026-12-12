use super::*;

#[test]
fn a_later_refusal_cannot_turn_a_verified_red_rung_into_a_replay() {
    let mut report = Report::new(&Mode::All);
    report.rungs[0] = Row::new(Status::Failed, Duration::ZERO, None, String::new());
    let report = report.refused(fault("the worker could not retire"));
    assert_eq!(report.exit(), 1);
}

/// A worker that leaves no timings pending writes no such field, so a report keeps the same bytes on
/// a host whose runs record their own timings, and a report without the field reads back as none.
#[test]
fn a_report_with_no_pending_timings_writes_and_reads_no_such_field() {
    let mut report = Report::new(&Mode::All);
    report.rungs = std::array::from_fn(|_| {
        Row::new(Status::Passed, Duration::from_secs(1), None, String::new())
    });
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

#[cfg(all(test, target_os = "linux"))]
mod profiles;
