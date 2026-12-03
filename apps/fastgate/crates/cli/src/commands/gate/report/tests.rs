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

fn passed(details: Value) -> Row {
    Row::new(Status::Passed, Duration::ZERO, Some(details), String::new())
}
