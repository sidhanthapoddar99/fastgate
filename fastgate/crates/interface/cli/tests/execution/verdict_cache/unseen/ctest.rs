//! A `command` target that calls CTest is warned of, because no header that its build read counts.

use super::super::whole::Project;
use crate::common::{commit, document, write_script};
use serde_json::Value;

/// `t` calls CTest itself and `stepped` through its step. `plain` never does.
const CONFIG: &str = "[boundary.lane]\npaths = ['ctest']\n\
     [step.unit]\ncommand = ['./ctest']\ninputs = ['ctest']\n\
     [target.t]\nboundary = 'lane'\nrunner = 'command'\ncommand = ['sh', '-c', 'true && ./ctest']\n\
     [target.stepped]\nboundary = 'lane'\nrunner = 'command'\ncommand = ['true']\nneeds = ['unit']\n\
     [target.plain]\nboundary = 'lane'\nrunner = 'command'\ncommand = ['true']\n";

/// The FG2064 warnings of one command, and its report.
fn said(project: &Project, args: &[&str]) -> (Vec<String>, Value) {
    let mut command = project.sample.kept_command();
    let out = command.args(args).arg("--json").output();
    let (report, _) = document(&out.expect("the binary runs"));
    let all = report["diagnostics"].as_array().into_iter().flatten();
    let ours = all.filter(|item| item["code"] == "FG2064");
    (ours.map(|item| item.to_string()).collect(), report)
}

fn lane(config: &str) -> Project {
    let project = Project::command(config);
    write_script(&project.root().join("ctest"), "#!/bin/sh\nexit 0\n");
    commit(project.root(), "a stand-in for CTest");
    project
}

#[test]
fn check_and_each_run_that_rests_on_such_a_pass_say_once_that_headers_do_not_count() {
    let project = lane(CONFIG);
    let every = ["run", "--all"];
    for args in [&["check"][..], &every, &every, &["run", "t"]] {
        let (warnings, report) = said(&project, args);
        assert_eq!(warnings.len(), 1, "{args:?}: {report}");
        assert!(
            warnings[0].contains("runs CTest in `stepped`, `t`,"),
            "{report}"
        );
    }
    let (_, report) = said(&project, &every);
    let targets = report["targets"].as_array().expect("targets");
    let reused = |target: &Value| !target["reused"].is_null();
    assert!(targets.iter().all(reused), "{report}");
    let (warnings, report) = said(&project, &["run", "plain"]);
    assert!(warnings.is_empty(), "{report}");
}

#[test]
fn a_target_that_keeps_no_pass_gets_no_warning() {
    let config = CONFIG.replace(
        "boundary = 'lane'\n",
        "boundary = 'lane'\ncache-inputs = 'never'\n",
    );
    let project = lane(&config);
    for args in [&["check"][..], &["run", "--all"]] {
        let (warnings, report) = said(&project, args);
        assert!(warnings.is_empty(), "{args:?}: {report}");
    }
}
