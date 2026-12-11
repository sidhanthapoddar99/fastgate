//! The coordinator keys a reused pass by the run's Cargo plan, as a worker does: a pass `alpha`
//! stored while it built alone is never reused by a run in which `alpha` builds with its group,
//! and a pass stored from its group's build is never reused by a run that builds it alone, even
//! when both runs select as many targets and the coordinator is the one deciding.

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

/// The workspace where `alpha` builds with its group beside `beta` and alone beside `gamma`:
/// `gamma` builds with another profile, so it never joins `alpha`'s group.
fn workspace() -> Project {
    workspace_with(|name| match name {
        "gamma" => "profile = 'release'\n".to_owned(),
        _ => String::new(),
    })
}

/// Runs `names` once, which stores their passes as `alpha` builds there as `build`, then again
/// until the coordinator reuses every one of them, which starts no worker. Only a lookup drawn
/// for a verification sample runs its pass fresh, and then the run is repeated.
fn stored_and_reused(project: &Project, names: &[&str], build: &str) {
    let first = run(project, names);
    assert_eq!(row(&first, "alpha")["rust_build"], build, "{first}");
    let mut settled = Value::Null;
    for _ in 0..3 {
        settled = run(project, names);
        if !names.iter().any(|name| sampled(&settled, name)) {
            break;
        }
    }
    for name in names {
        assert!(reused(&settled, name), "{name} reused its pass: {settled}");
    }
    assert!(
        !a_worker_ran(&settled),
        "the coordinator decided the reuse: {settled}"
    );
}

/// Runs `names` and checks that `alpha` builds as `build`, matched none of its passes, and ran its
/// case.
fn ran_fresh(project: &Project, names: &[&str], build: &str) {
    let before = executions(project).len();
    let report = run(project, names);
    assert!(
        !reused(&report, "alpha") && !sampled(&report, "alpha"),
        "alpha built as {build} matched a pass built the other way: {report}"
    );
    assert_eq!(row(&report, "alpha")["rust_build"], build, "{report}");
    assert!(
        executions(project)[before..]
            .iter()
            .any(|name| name == "alpha"),
        "alpha ran its case: {report}"
    );
}

#[test]
fn a_pass_built_alone_is_never_reused_by_the_coordinator_for_a_group_build() {
    let project = workspace();
    stored_and_reused(&project, &["alpha", "gamma"], "alone");
    ran_fresh(&project, &["alpha", "beta"], "group");
}

#[test]
fn a_pass_from_the_group_build_is_never_reused_by_the_coordinator_for_an_alone_build() {
    let project = workspace();
    stored_and_reused(&project, &["alpha", "beta"], "group");
    ran_fresh(&project, &["alpha", "gamma"], "alone");
}
