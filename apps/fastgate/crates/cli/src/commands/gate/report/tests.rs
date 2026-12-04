use super::*;

#[test]
fn a_later_refusal_cannot_turn_a_verified_red_rung_into_a_replay() {
    let mut report = Report::new(&Mode::All);
    report.rungs[0] = Row::new(Status::Failed, Duration::ZERO, None, String::new());
    let report = report.refused(fault("the suite could not run"));
    assert_eq!(report.exit(), 1);
    assert!(report.stops_after_lane(Lane::Edit));
}
