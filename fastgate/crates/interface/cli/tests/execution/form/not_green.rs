//! A check that was not green in a checkout stays asked there until it is, whatever the changed files
//! lead to. So a commit over a red check does not turn the next gate green.

use super::Project;
use crate::common::kinds::{kind, kinds};
use crate::common::{Sample, code, commit, document, write};
use serde_json::{Value, json};

fn boundary(name: &str, reuse: &str) -> String {
    format!(
        "paths: [{name}/**]\ncustom:\n  t: {{ type: test, reads: [], {reuse}run: [sh, {name}/t.sh] }}\n"
    )
}

fn project(reuse: &str) -> Project {
    let project = Project::new(&[
        (".fastgate/fastgate.yaml", ""),
        (".fastgate/boundaries/a.yaml", &boundary("a", reuse)),
        (".fastgate/boundaries/b.yaml", &boundary("b", reuse)),
        ("a/t.sh", "exit 0\n"),
        ("b/t.sh", "exit 0\n"),
    ]);
    let (report, exit) = project.ask(&["run"]);
    assert_eq!(exit, 0, "{report:#}");
    project
}

/// The exit of a gate, the tests that it ran or reused, and those that it calls older failures.
fn gate(project: &Project) -> (i32, Vec<String>, Vec<String>) {
    let (report, exit) = project.ask(&["run", "--delta", "HEAD"]);
    let tests = kinds(&report)
        .into_iter()
        .find(|kind| kind["name"] == "tests");
    let names = |key: &str| {
        let all = tests.as_ref().and_then(|tests| tests[key].as_array());
        let names = all.into_iter().flatten().map(|one| &one["name"]);
        names.filter_map(Value::as_str).map(str::to_owned).collect()
    };
    (exit, names("targets"), names("older_failures"))
}

fn some(names: &[&str]) -> Vec<String> {
    names.iter().map(|&name| name.to_owned()).collect()
}

#[test]
fn a_red_check_stays_asked_until_it_is_green() {
    for (reuse, more) in [
        ("", &[][..]),
        ("reuse: false, ", &[]),
        ("", &["--no-cache"]),
    ] {
        let project = project(reuse);
        project.write("b/t.sh", "exit 1\n");
        let mut words = vec!["run", "b.t"];
        words.extend(more);
        assert_eq!(project.ask(&words).1, 1, "{words:?}");
        let own = (1, some(&["b.t"]), some(&[]));
        assert_eq!(gate(&project), own, "the change can be why");
        project.commit("over a red check");
        let older = (1, some(&["b.t"]), some(&["b.t"]));
        assert_eq!(gate(&project), older, "{reuse:?}");
        project.write("a/t.sh", "exit 0 # edited\n");
        let both = (1, some(&["a.t", "b.t"]), some(&["b.t"]));
        assert_eq!(gate(&project), both, "{reuse:?}");
        project.write("b/t.sh", "exit 0 # repaired\n");
        // The red check may have ended the gate before the other one was done.
        words[1] = "a.t";
        words.push("b.t");
        assert_eq!(project.ask(&words).1, 0, "{words:?}");
        project.commit("repaired");
        let nothing = (0, some(&[]), some(&[]));
        assert_eq!(gate(&project), nothing, "{reuse:?} {more:?}");
    }
}

#[test]
fn a_gate_says_that_a_failure_is_older_than_its_change() {
    let project = project("");
    project.write("b/t.sh", "exit 1\n");
    project.commit("a red check that nobody asked");
    assert_eq!(gate(&project).0, 0, "nobody saw it red here");
    assert_eq!(project.ask(&["run", "b.t"]).1, 1);
    project.write("a/t.sh", "exit 0 # edited\n");
    let mut command = project.sample.kept_command();
    let out = command
        .args(["run", "--delta", "HEAD"])
        .output()
        .expect("the binary runs");
    assert_eq!(code(&out), 1);
    let text = String::from_utf8_lossy(&out.stdout);
    let line = "b.t is an older failure: not green in this checkout since 20";
    assert!(text.contains(line), "{text}");
    let (plan, _) = project.ask(&["plan", "--changed", "HEAD"]);
    let targets = plan["targets"].as_array().expect("targets").iter();
    let names: Vec<_> = targets.map(|target| &target["name"]).collect();
    assert_eq!(
        names,
        ["a.t"],
        "a run of the changes asks for no older failure"
    );
}

/// The exit of a gate, the files that its linter names, and its older failures.
fn lint(sample: &Sample) -> (i32, Vec<String>, Value) {
    let out = sample
        .kept_command()
        .args(["run", "--delta", "HEAD", "--json"])
        .output();
    let (report, exit) = document(&out.expect("the binary runs"));
    let details = &kind(&report, "lint");
    let units = details["targets"].as_array().into_iter().flatten();
    let found = units.flat_map(|unit| unit["findings"].as_array().into_iter().flatten());
    let files = found.filter_map(|found| found["file"].as_str());
    let files = files.map(str::to_owned).collect();
    (exit, files, details["older_failures"][0]["name"].clone())
}

/// A linter goes over the changed files alone, so it is asked again over those that it was not green
/// over, and not over older findings that no change asked for.
#[test]
fn a_linter_stays_asked_over_the_files_that_it_was_red_over() {
    let sample = Sample::of_the_python_examples();
    let root = sample.dir.path();
    write(root, "app/old.py", "bad\n");
    commit(root, "an older finding");
    write(root, "app/pkg/a.py", "bad\n");
    let own = || some(&["app/pkg/a.py"]);
    assert_eq!(lint(&sample), (1, own(), Value::Null));
    commit(root, "over a red linter");
    assert_eq!(lint(&sample), (1, own(), json!("api.lint")));
    write(root, "app/pkg/a.py", "value: int = 3\n");
    assert_eq!(lint(&sample), (0, some(&[]), Value::Null));
    commit(root, "repaired");
    assert_eq!(lint(&sample), (0, some(&[]), Value::Null));
}
