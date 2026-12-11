//! The coordinator keys a reused pass by the run's Cargo plan, as a worker does: a pass `alpha`
//! stored while it built alone is never reused by a run in which `alpha` builds with its group,
//! even when both runs select as many targets and the coordinator is the one deciding.

use super::{Project, a_worker_ran, executions, reused, row, run_targets, workspace_with};
use serde_json::Value;

/// A run of `names`, started as a shell starts it, with `PWD` naming its folder.
fn run(project: &Project, names: &[&str]) -> Value {
    let root = project
        .sample
        .dir
        .path()
        .to_str()
        .expect("a UTF-8 fixture path");
    let (exit, report) = run_targets(project, &[], names, &[("PWD", root)]);
    assert_eq!(exit, 0, "{report}");
    report
}

/// Whether the decision drew `name`'s matching pass for a verification sample, which runs fresh.
fn sampled(report: &Value, name: &str) -> bool {
    row(report, name)["cache"]["state"] == "sampled"
}

#[test]
fn a_pass_built_alone_is_never_reused_by_the_coordinator_for_a_group_build() {
    // `gamma` builds with another profile, so it never joins `alpha`'s group: a run of `alpha`
    // and `gamma` builds `alpha` alone.
    let project = workspace_with(|name| match name {
        "gamma" => "profile = 'release'\n".to_owned(),
        _ => String::new(),
    });
    let first = run(&project, &["alpha", "gamma"]);
    assert_eq!(row(&first, "alpha")["rust_build"], "alone", "{first}");
    // The first run stored both passes. Only a lookup drawn for a verification sample runs its
    // pass fresh, and then the run is repeated.
    let mut settled = Value::Null;
    for _ in 0..3 {
        settled = run(&project, &["alpha", "gamma"]);
        if !sampled(&settled, "alpha") && !sampled(&settled, "gamma") {
            break;
        }
    }
    for name in ["alpha", "gamma"] {
        assert!(reused(&settled, name), "{name} reused its pass: {settled}");
    }
    assert!(
        !a_worker_ran(&settled),
        "the coordinator decided the reuse: {settled}"
    );
    let before = executions(&project).len();
    let report = run(&project, &["alpha", "beta"]);
    assert!(
        !reused(&report, "alpha") && !sampled(&report, "alpha"),
        "a group build matched alpha's pass built alone: {report}"
    );
    assert_eq!(row(&report, "alpha")["rust_build"], "group", "{report}");
    assert!(
        executions(&project)[before..]
            .iter()
            .any(|name| name == "alpha"),
        "alpha ran its case in the group build: {report}"
    );
}
