use crate::common::{Sample, code, git, stderr, stdout};
use fast_gate_home::{Home, Located, ProjectId, Source, Store};
use fast_gate_timings::{Completion, RunRow, TargetRow};
use serde_json::Value;
use std::fs;
use std::path::Path;
use std::time::Duration;

#[test]
fn status_finds_each_targets_latest_result_in_this_checkout() {
    let sample = Sample::new();
    let root = sample.dir.path().canonicalize().unwrap();
    let home = home(&sample);
    let project = ProjectId::from_git_common_dir(&root.join(".git"));
    let commit = fast_gate_git::Repo::open(&root)
        .unwrap()
        .head()
        .unwrap()
        .unwrap();
    let mut store = Store::open(&home).unwrap();
    record(
        &mut store,
        &project,
        &root,
        "older",
        Some(&commit),
        "failed",
    );
    record(
        &mut store,
        &project,
        &root,
        "newer",
        Some(&commit),
        "passed",
    );
    record(
        &mut store,
        &project,
        &root.join("sibling"),
        "sibling",
        None,
        "failed",
    );
    fs::write(root.join("changed.txt"), "new").unwrap();

    let (doc, output) = sample.json(&["status"]);
    assert_eq!(code(&output), 0, "{}", stdout(&output));
    validate(&sample, "status", &doc);
    let latest = &doc["worktree"]["targets"]["t"];
    assert_eq!(latest["run_id"], "newer");
    assert_eq!(latest["status"], "passed");
    assert_eq!(
        doc["worktree"]["changes_by_commit"][commit]["paths"],
        serde_json::json!(["changed.txt"])
    );
    assert!(stdout(&sample.run(&["status"])).contains("changed.txt"));
    let (_, output) = sample.json(&["status", "--machine"]);
    assert_eq!(code(&output), 0, "{}", stdout(&output));
}

#[test]
fn status_reports_an_unrun_target_without_creating_a_home() {
    let sample = Sample::without_home();
    let (doc, output) = sample.json(&["status"]);
    assert_eq!(code(&output), 0, "{}", stdout(&output));
    assert!(doc["worktree"]["targets"].get("t").unwrap().is_null());
    assert!(!sample.home.path().join("fastgate").exists());
}

#[test]
fn last_can_find_a_failure_behind_a_newer_pass_in_one_worktree() {
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::write(
        root.join("fast-gate.toml"),
        "[target.t]\nrunner = \"command\"\ncommand = [\"sh\", \"-c\", \"echo broken >&2; exit 1\"]\n",
    )
    .unwrap();
    let result = sample.run(&["run", "t", "--headless"]);
    assert_eq!(code(&result), 1, "{}", stderr(&result));
    let (failed, out) = sample.json(&["last", "--failed"]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    assert_eq!(report(&failed)["exit_code"], 1);
    validate(&sample, "last", &failed);
    let failure_text = sample.run(&["last", "--failed"]);
    assert!(
        stdout(&failure_text).contains("the command exited 1"),
        "{}",
        stdout(&failure_text)
    );
    assert!(stdout(&failure_text).contains("run.log"));

    fs::write(
        root.join("fast-gate.toml"),
        "[target.t]\nrunner = \"command\"\ncommand = [\"true\"]\n",
    )
    .unwrap();
    let custom = root.join(".git/custom.log");
    let result = sample.run(&["run", "t", "--headless", "--log", custom.to_str().unwrap()]);
    assert_eq!(code(&result), 0, "{}", stderr(&result));
    let (latest, out) = sample.json(&["last"]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    assert_eq!(report(&latest)["exit_code"], 0);
    assert_eq!(latest["last"]["log_path"], custom.to_str().unwrap());
    assert_eq!(
        report(&sample.json(&["last", "--failed"]).0)["run_id"],
        report(&failed)["run_id"]
    );
}

#[test]
fn last_does_not_report_a_sibling_worktrees_run() {
    let sample = Sample::new();
    let sibling = sample.dir.path().join("linked");
    git(
        sample.dir.path(),
        &[
            "worktree",
            "add",
            "--detach",
            sibling.to_str().unwrap(),
            "HEAD",
        ],
    );
    let result = sample.run_in(&sibling, &["run", "t", "--headless"], &[]);
    assert_eq!(code(&result), 0, "{}", stderr(&result));
    let (doc, output) = sample.json(&["last"]);
    assert_eq!(code(&output), 0, "{}", stdout(&output));
    assert!(doc["last"].is_null());
}

fn report(doc: &Value) -> &Value {
    assert_eq!(doc["last"]["log_available"], true, "{doc:#}");
    let report = &doc["last"]["report"];
    assert_eq!(report["command"], "run", "{doc:#}");
    report
}

fn validate(sample: &Sample, name: &str, document: &Value) {
    let (schema, shown) = sample.json(&["schema", name]);
    assert_eq!(code(&shown), 0);
    let validator = jsonschema::validator_for(&schema["schema"]).unwrap();
    assert!(validator.is_valid(document), "{document:#}");
}

fn home(sample: &Sample) -> Home {
    Home::open(&Located {
        path: sample.home.path().join("fastgate"),
        source: Source::Variable,
    })
    .unwrap()
}

fn record(
    store: &mut Store,
    project: &ProjectId,
    root: &Path,
    id: &str,
    commit: Option<&str>,
    status: &str,
) {
    let started_ms = match id {
        "older" => 100,
        "newer" => 200,
        _ => 300,
    };
    let run = RunRow {
        id: id.into(),
        project: project.as_str().into(),
        started_ms,
        commit: commit.map(str::to_owned),
        worktree: root.display().to_string(),
        width: 1,
        load_max: None,
        over_full: false,
        fast_gate: "fixture".into(),
        filter: None,
    };
    let target = TargetRow {
        target: "t".into(),
        status: status.into(),
        completion: Completion::Complete,
        wall: Duration::from_secs(1),
        tool: None,
        peak_bytes: None,
        peak_scope: None,
        log: None,
    };
    fast_gate_timings::record(store, &run, &[target], &[], fast_gate_timings::KEEP_RUNS).unwrap();
}
