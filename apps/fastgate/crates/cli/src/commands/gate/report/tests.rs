use super::*;

#[test]
fn cached_verdicts_and_a_config_check_do_not_schedule_maintenance() {
    let mut report = Report::new(&Mode::All);
    report.rungs[0] = passed(json!({
        "units": [{"name":"lint", "status":"passed"}],
        "cache": [{"target":"lint", "decision":"hit"}],
    }));
    report.rungs[2] = passed(json!({
        "targets": [{"name":"test", "status":"passed"}],
        "cache": [{"target":"test", "decision":"hit"}],
        "steps": [{"passed":false, "wall_ms":0}],
    }));
    report.rungs[3] = passed(json!({"outcome":"checked"}));
    assert!(!report.ran_work());
}

#[test]
fn a_fresh_unit_target_preparation_or_hook_schedules_maintenance() {
    for (row, details) in [
        (0, json!({"units": [{"name":"lint", "status":"passed"}]})),
        (1, json!({"units": [{"name":"types", "status":"failed"}]})),
        (2, json!({"targets": [{"name":"test", "status":"passed"}]})),
        (2, json!({"steps": [{"passed":true}]})),
        (2, json!({"steps": [{"passed":false, "wall_ms":1.0}]})),
        (3, json!({"hook_body_ms": 0})),
    ] {
        let mut report = Report::new(&Mode::All);
        report.rungs[row] = passed(details);
        assert!(report.ran_work());
    }
}

#[test]
fn a_later_refusal_cannot_turn_a_verified_red_rung_into_a_replay() {
    let mut report = Report::new(&Mode::All);
    report.rungs[0] = Row::new(Status::Failed, Duration::ZERO, None, String::new());
    let report = report.refused(fault("the suite could not run"));
    assert_eq!(report.exit(), 1);
    assert!(report.stops_after_lane(Lane::Edit, true));
}

#[test]
fn only_a_landing_continues_after_a_failed_edit_lane() {
    for (lane, landing, status, stops) in [
        (Lane::Edit, true, Status::Failed, false),
        (Lane::Edit, false, Status::Failed, true),
        (Lane::Suite, true, Status::Failed, true),
        (Lane::Edit, true, Status::Interrupted, true),
    ] {
        let mut report = Report::new(&Mode::All);
        report.rungs[lane.rungs().start] = Row::new(status, Duration::ZERO, None, String::new());
        assert_eq!(report.stops_after_lane(lane, landing), stops);
    }
}

fn passed(details: Value) -> Row {
    Row::new(Status::Passed, Duration::ZERO, Some(details), String::new())
}

#[test]
fn the_text_rung_keeps_retired_case_counts_and_elapsed_time() {
    let mut out = String::new();
    let row = Row::new(
        Status::Passed,
        Duration::from_millis(1340),
        Some(json!({
            "targets": [
                {"name":"rust", "case_reuse": {"ran":43, "credited":19, "hedged":2}},
                {"name":"parity", "cases": {"passed":1}},
            ],
        })),
        String::new(),
    );
    timing::rung(&mut out, "test", &row);
    assert_eq!(
        out,
        "test: passed (1.340 s)\n  rust: 43 Rust cases ran, 19 reused, 2 hedged\n"
    );
}
