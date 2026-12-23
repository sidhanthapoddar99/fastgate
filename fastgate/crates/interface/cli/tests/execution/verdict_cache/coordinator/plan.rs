//! The coordinator keys a reused pass by the run's Cargo plan, as a worker does: a pass `alpha`
//! stored while it built alone is never reused by a run in which `alpha` builds with its group,
//! and a pass stored from its group's build is never reused by a run that builds it alone, even
//! when both runs select as many targets and the coordinator is the one deciding.

use super::{a_worker_ran, executions, run_targets, workspace_with};
use crate::common::{Sample, assert_moved, assert_reused, target};
use serde_json::Value;

/// A run of `names`, started as a shell starts it, with `PWD` naming its folder.
fn run(project: &Sample, names: &[&str]) -> Value {
    let root = project.dir.path().to_str().expect("a UTF-8 fixture path");
    let (exit, report) = run_targets(project, &[], names, &[("PWD", root)]);
    assert_eq!(exit, 0, "{report}");
    report
}

/// The workspace where `alpha` builds with its group beside `beta` and alone beside `gamma`:
/// `gamma` builds with another profile, so it never joins `alpha`'s group.
fn workspace() -> Sample {
    workspace_with(|name| match name {
        "gamma" => "profile = 'release'\n".to_owned(),
        _ => String::new(),
    })
}

/// Runs `names` once, which stores their passes as `alpha` builds there as `build`, then again,
/// where the coordinator reuses every one of them, which starts no worker.
fn stored_and_reused(project: &Sample, names: &[&str], build: &str) {
    let first = run(project, names);
    assert_eq!(target(&first, "alpha")["rust_build"], build, "{first}");
    let settled = run(project, names);
    assert_reused(&settled, names);
    assert!(
        !a_worker_ran(&settled),
        "the coordinator decided the reuse: {settled}"
    );
}

/// Runs `names` and checks that `alpha` builds as `build`, matched none of its passes, and ran its
/// case.
fn ran_fresh(project: &Sample, names: &[&str], build: &str) {
    let before = executions(project).len();
    let report = run(project, names);
    assert_eq!(
        target(&report, "alpha")["cache"]["state"],
        "fresh",
        "alpha built as {build} matched a pass built the other way: {report}"
    );
    assert_moved(&report, "alpha", "action");
    assert_eq!(target(&report, "alpha")["rust_build"], build, "{report}");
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
