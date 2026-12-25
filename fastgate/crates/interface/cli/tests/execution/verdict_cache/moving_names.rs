//! The one reuse in a hundred that a run checks, for a check whose runner names some cases anew at
//! each start: by where a value lies in memory, or by the order of a set.

use super::whole::{CHECK, CUSTOM, NOTE, Project};
use crate::common::{document, target};
use serde_json::Value;
use std::fs;

const FIRST: [&str; 3] = [
    "test_a[&lt;Foo object at 0x7173675a9160&gt;]",
    "test_b[{'2', 1, b'3'}]",
    "test_c",
];

/// A suite that is green with the cases `FIRST`, and then runs once more to check that pass with
/// the cases `then`, whose last one ends as `last` says.
fn checked(then: &[&str], last: &str, exit: i32) -> (Project, Value) {
    let project = Project::custom(&format!("{CUSTOM}    report: junit\n"));
    let script = "cat 'GIT/report' > \"$FASTGATE_JUNIT\"\n[ ! -e 'GIT/red' ]\n";
    project.write("note", &format!("{NOTE}{script}"));
    report(&project, &FIRST, "");
    run(&project, 0);
    assert!(!target(&run(&project, 0), CHECK)["reused"].is_null());
    report(&project, then, last);
    if exit != 0 {
        project.write(".git/red", "");
    }
    let draw = project.git.join("draw");
    fs::write(&draw, "").expect("a mark");
    let said = run(&project, exit);
    assert_eq!(target(&said, CHECK)["cache"]["state"], "sampled", "{said}");
    fs::remove_file(draw).expect("the mark");
    (project, said)
}

fn report(project: &Project, cases: &[&str], last: &str) {
    let mut xml = String::from("<testsuite>");
    for (at, name) in cases.iter().enumerate() {
        let inner = if at + 1 == cases.len() { last } else { "" };
        xml += &format!("<testcase classname=\"c\" name=\"{name}\" time=\"0\">{inner}</testcase>");
    }
    project.write(".git/report", &format!("{xml}</testsuite>"));
}

fn run(project: &Project, exit: i32) -> Value {
    let mut command = project.sample.kept_command();
    command.args(["run", "--json", CHECK]);
    let out = command
        .env("FG_TEST_DRAW_SAMPLES", project.git.join("draw"))
        .output();
    let (report, ended) = document(&out.expect("the binary runs"));
    assert_eq!(ended, exit, "{report}");
    report
}

#[test]
fn a_pass_whose_names_moved_by_themselves_holds() {
    let then = [
        "test_c",
        "test_b[{b'3', '2', 1}]",
        "test_a[&lt;Foo object at 0x73c4b47b5400&gt;]",
    ];
    let (project, said) = checked(&then, "", 0);
    let told = said["diagnostics"].to_string();
    assert!(!told.contains("FG6037"), "{said}");
    let next = run(&project, 0);
    assert!(!target(&next, CHECK)["reused"].is_null(), "{next}");
}

#[test]
fn a_case_that_is_missing_another_one_or_red_ends_the_pass() {
    let [a, b, c] = FIRST;
    for (then, last, exit) in [
        (&[a, b][..], "", 0),
        (&[a, "test_b[{'2', 1, b'4'}]", c], "", 0),
        (&[a, b, "test_d"], "", 0),
        (&[a, b, c], "<skipped/>", 0),
        (&[a, b, c], "<failure/>", 1),
    ] {
        let (project, said) = checked(then, last, exit);
        let told = said["diagnostics"].to_string();
        assert!(told.contains("FG6037"), "{then:?} {last}: {said}");
        let next = run(&project, exit);
        assert!(target(&next, CHECK)["reused"].is_null(), "{next}");
    }
}
