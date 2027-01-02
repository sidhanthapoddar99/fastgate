//! A `command` target that calls CTest is warned of, because no header that its build read counts.

use super::super::whole::{CHECK, Project};
use crate::common::{commit, document, write_script};
use serde_json::Value;

/// `unit` calls CTest itself, and `plain` never does. `more` belongs to each of them.
fn checks(more: &str) -> String {
    format!(
        "paths: [ctest]\ncustom:\n  \
         unit: {{ type: test, run: [sh, -c, 'true && ./ctest'], {more} }}\n  \
         plain: {{ type: test, run: ['true'], {more} }}\n"
    )
}

/// `lane.t` calls CTest through its recipe.
const UNIT_RECIPE: &str = "run: ['./ctest']\nreads: ['ctest']\nwrites: ['out.txt']\n";
const LANE: &str = "\
paths: ['ctest']
custom:
  t:
    type: test
    run: ['true']
    reads: []
    recipes: [unit]
";

/// The FG2064 warnings of one command, and its report.
fn said(project: &Project, args: &[&str]) -> (Vec<String>, Value) {
    let mut command = project.sample.kept_command();
    let out = command.args(args).arg("--json").output();
    let (report, _) = document(&out.expect("the binary runs"));
    let all = report["diagnostics"].as_array().into_iter().flatten();
    let ours = all.filter(|item| item["code"] == "FG2064");
    (ours.map(|item| item.to_string()).collect(), report)
}

fn lane(project: Project) -> Project {
    write_script(&project.root().join("ctest"), "#!/bin/sh\nexit 0\n");
    commit(project.root(), "a stand-in for CTest");
    project
}

#[test]
fn check_and_each_run_that_rests_on_such_a_pass_say_once_that_headers_do_not_count() {
    let project = lane(Project::custom(&checks("reads: []")));
    let every = ["run", "--only", "tests", "--all"];
    for args in [&["check"][..], &every, &every, &["run", CHECK]] {
        let (warnings, report) = said(&project, args);
        assert_eq!(warnings.len(), 1, "{args:?}: {report}");
        assert!(
            warnings[0].contains("runs CTest in `app.unit`,"),
            "{report}"
        );
    }
    let (_, report) = said(&project, &every);
    let targets = report["targets"].as_array().expect("targets");
    let reused = |target: &Value| !target["reused"].is_null();
    assert!(targets.iter().all(reused), "{report}");
    let (warnings, report) = said(&project, &["run", "app.plain"]);
    assert!(warnings.is_empty(), "{report}");
}

#[test]
fn a_target_that_keeps_no_pass_gets_no_warning() {
    let project = lane(Project::custom(&checks("reads: [], reuse: false")));
    for args in [&["check"][..], &["run", "--only", "tests", "--all"]] {
        let (warnings, report) = said(&project, args);
        assert!(warnings.is_empty(), "{args:?}: {report}");
    }
}

#[test]
fn a_target_that_calls_ctest_through_its_step_is_warned_of_too() {
    let project = lane(Project::custom_with(&[
        ("recipes/unit.yaml", UNIT_RECIPE),
        ("boundaries/lane.yaml", LANE),
    ]));
    let (warnings, report) = said(&project, &["check"]);
    assert_eq!(warnings.len(), 1, "{report}");
    assert!(warnings[0].contains("runs CTest in `lane.t`,"), "{report}");
}
