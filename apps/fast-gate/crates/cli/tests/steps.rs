//! Steps and `needs`, and `run --changed`, end to end on command targets: a step runs once
//! however many targets need it, a failed step keeps its targets from running, and a run over a
//! change set runs exactly the targets `plan` names for it.

mod common;

use common::{Sample, code, git};
use serde_json::Value;
use std::path::Path;

fn names(doc: &Value, key: &str) -> Vec<String> {
    doc[key]
        .as_array()
        .unwrap_or_else(|| panic!("{key}: {doc}"))
        .iter()
        .map(|t| t["name"].as_str().unwrap_or_default().to_owned())
        .collect()
}

/// A config with one step that appends to `count` and exits `exit`, and two targets that need it.
fn needing(s: &Sample, count: &Path, exit: u8) -> String {
    let path = s.dir.path().join("steps.toml");
    let text = format!(
        "[step.prep]\ncommand = [\"sh\", \"-c\", \"echo ran >> '{}'; exit {exit}\"]\n\n\
         [target.a]\nrunner = \"command\"\ncommand = [\"true\"]\nneeds = [\"prep\"]\n\n\
         [target.b]\nrunner = \"command\"\ncommand = [\"true\"]\nneeds = [\"prep\"]\n",
        count.display()
    );
    std::fs::write(&path, text).expect("write");
    path.to_str().expect("UTF-8").to_owned()
}

fn runs(count: &Path) -> usize {
    std::fs::read_to_string(count).map_or(0, |t| t.lines().count())
}

#[test]
fn a_step_two_targets_need_runs_once_before_them() {
    let s = Sample::new();
    let count = s.dir.path().join("count");
    let config = needing(&s, &count, 0);
    let (doc, out) = s.json(&["run", "--config", &config]);
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(runs(&count), 1, "{doc}");
    assert_eq!(names(&doc, "steps"), ["prep"]);
    assert_eq!(doc["steps"][0]["passed"], true);
    assert_eq!(doc["cases"]["passed"], 2, "{doc}");
}

#[test]
fn a_failed_step_keeps_every_target_that_needs_it_from_running() {
    let s = Sample::new();
    let count = s.dir.path().join("count");
    let config = needing(&s, &count, 7);
    let (doc, out) = s.json(&["run", "--config", &config]);
    assert_eq!(code(&out), 3, "{doc}");
    assert_eq!(runs(&count), 1, "a failed step is not tried again: {doc}");
    assert_eq!(doc["steps"][0]["passed"], false);
    for t in doc["targets"].as_array().expect("targets") {
        assert_eq!(t["status"], "not_run", "{doc}");
    }
    let blocked = doc["diagnostics"]
        .as_array()
        .expect("diagnostics")
        .iter()
        .filter(|d| d["code"] == "FG6025")
        .count();
    assert_eq!(blocked, 2, "one for each target: {doc}");
}

#[test]
fn run_changed_runs_exactly_the_targets_plan_names() {
    let s = Sample::new();
    let dir = s.dir.path();
    let mark = |t: &str| dir.join(format!("ran-{t}"));
    let config = format!(
        "[[rule]]\npaths = [\"lib/**\"]\nowner = \"lib\"\n\n[group.lib]\nreaches = [\"api\"]\n\n\
         [target.api]\nrunner = \"command\"\ncommand = [\"touch\", \"{}\"]\nowns = [\"api/**\"]\n\n\
         [target.web]\nrunner = \"command\"\ncommand = [\"touch\", \"{}\"]\nowns = [\"web/**\"]\n",
        mark("api").display(),
        mark("web").display()
    );
    std::fs::write(dir.join("fast-gate.toml"), config).expect("write");
    std::fs::create_dir_all(dir.join("lib")).expect("mkdir");
    std::fs::write(dir.join("lib/a.rs"), "a").expect("write");
    std::fs::write(dir.join(".gitignore"), ".git-fixture-home/\nran-*\n").expect("write");
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "project"]);
    std::fs::write(dir.join("lib/a.rs"), "changed").expect("an edit");

    let (plan, out) = s.json(&["plan", "--changed", "main"]);
    assert_eq!(code(&out), 0, "{plan}");
    let (run, out) = s.json(&["run", "--changed", "main"]);
    assert_eq!(code(&out), 0, "{run}");
    assert_eq!(names(&plan, "targets"), ["api"]);
    assert_eq!(names(&run, "targets"), names(&plan, "targets"));
    assert!(mark("api").exists());
    assert!(
        !mark("web").exists(),
        "a target the change does not reach never runs"
    );
}
