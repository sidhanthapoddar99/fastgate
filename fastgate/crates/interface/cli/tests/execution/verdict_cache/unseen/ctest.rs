//! A `command` target that calls CTest is warned of, because no header that its build read counts.

use super::super::whole::Project;
use crate::common::{commit, document, write_script};
use serde_json::Value;

/// `lane.t` calls CTest itself and `lane.stepped` through its recipe. `lane.plain` never does.
fn write_lane(root: &std::path::Path, reuse: &str) {
    crate::common::write(root, ".fastgate/fastgate.yaml", "");
    crate::common::write(
        root,
        ".fastgate/recipes/unit.yaml",
        "run: ['./ctest']\nreads: [ctest]\nwrites: [made/unit.out]\n",
    );
    crate::common::write(
        root,
        ".fastgate/boundaries/lane.yaml",
        &format!(
            "paths: [ctest]\ncustom:\n  t:\n    type: test\n    run: [sh, -c, 'true && ./ctest']\n    \
             reads: [ctest]\n{reuse}  stepped:\n    type: test\n    run: ['true']\n    \
             reads: []\n    recipes: [unit]\n{reuse}  plain:\n    type: test\n    run: ['true']\n    \
             reads: []\n{reuse}"
        ),
    );
}

/// The FG2064 warnings of one command, and its report.
fn said(project: &Project, args: &[&str]) -> (Vec<String>, Value) {
    let mut command = project.sample.kept_command();
    let out = command.args(args).arg("--json").output();
    let (report, _) = document(&out.expect("the binary runs"));
    let all = report["diagnostics"].as_array().into_iter().flatten();
    let ours = all.filter(|item| item["code"] == "FG2064");
    (ours.map(|item| item.to_string()).collect(), report)
}

fn lane(reuse: &str) -> Project {
    let project = Project::yaml(&[(".gitignore", "/made/\n")], "lane.t");
    write_lane(project.root(), reuse);
    write_script(
        &project.root().join("ctest"),
        "#!/bin/sh\nmkdir -p made && touch made/unit.out\nexit 0\n",
    );
    commit(project.root(), "a stand-in for CTest");
    project
}

#[test]
fn check_and_each_run_that_rests_on_such_a_pass_say_once_that_headers_do_not_count() {
    let project = lane("");
    let every = ["run", "--all"];
    for args in [&["check"][..], &every, &every, &["run", "lane.t"]] {
        let (warnings, report) = said(&project, args);
        assert_eq!(warnings.len(), 1, "{args:?}: {report}");
        assert!(
            warnings[0].contains("runs CTest in `lane.stepped`, `lane.t`,"),
            "{report}"
        );
    }
    let (_, report) = said(&project, &every);
    let targets = report["targets"].as_array().expect("targets");
    let reused = |target: &Value| !target["reused"].is_null();
    assert!(targets.iter().all(reused), "{report}");
    let (warnings, report) = said(&project, &["run", "lane.plain"]);
    assert!(warnings.is_empty(), "{report}");
}

#[test]
fn a_target_that_keeps_no_pass_gets_no_warning() {
    let project = lane("    reuse: false\n");
    for args in [&["check"][..], &["run", "--all"]] {
        let (warnings, report) = said(&project, args);
        assert!(warnings.is_empty(), "{args:?}: {report}");
    }
}
