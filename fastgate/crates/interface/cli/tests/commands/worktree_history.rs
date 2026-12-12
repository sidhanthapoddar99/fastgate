mod timing_history;

use crate::common::{Sample, code, git, stderr, stdout};
use fastgate_analytics::Store;
use fastgate_analytics::timings::{Completion, RunRow, TargetRow};
use fastgate_store::{Home, Located, ProjectId, Source};
use serde_json::Value;
use std::path::Path;
use std::time::Duration;
use std::{fs, process::Stdio};

#[test]
fn status_finds_each_targets_latest_result_in_this_checkout() {
    let sample = Sample::new();
    let root = sample.dir.path().canonicalize().unwrap();
    let home = home(&sample);
    let project = ProjectId::from_git_common_dir(&root.join(".git"));
    let commit = fastgate_workspace::git::Repo::open(&root)
        .unwrap()
        .head()
        .unwrap()
        .unwrap();
    let mut store = Store::open(&home).unwrap();
    let alias = sample.home.path().join("legacy-checkout");
    std::os::unix::fs::symlink(&root, &alias).unwrap();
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
        &alias,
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
fn a_run_refused_by_the_coordinator_cannot_add_a_pass_to_status() {
    let sample = crate::queue::sample();
    let settings = [crate::common::LIGHT_JOBS];
    // Give the passing target the sole project slot before the later ticket becomes runnable.
    fs::write(
        sample.dir.path().join("fastgate.toml"),
        r#"
[share]
cpu = "1"

[target.t]
runner = "command"
command = ["true"]

[target.zz-missing]
runner = "command"
junit = true
command = ["true"]
"#,
    )
    .unwrap();
    let (run, output) = sample.json_env(&["run", "t", "zz-missing", "--no-fail-fast"], &settings);
    assert_eq!(code(&output), 3, "{run}");
    assert!(
        run["targets"]
            .as_array()
            .unwrap()
            .iter()
            .any(|target| { target["name"] == "t" && target["status"] == "passed" }),
        "{run}"
    );

    let (status, output) = sample.json(&["status"]);
    assert_eq!(code(&output), 0, "{status}");
    assert!(status["worktree"]["targets"]["t"].is_null(), "{status}");

    let (_, output) = sample.json_env(&["run", "t"], &settings);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    let (status, output) = sample.json(&["status"]);
    assert_eq!(code(&output), 0, "{status}");
    assert_eq!(status["worktree"]["targets"]["t"]["status"], "passed");
}

#[test]
fn stdout_failure_retains_the_refused_verdict_in_last() {
    let sample = Sample::new();
    let (mut command, _runtime) =
        crate::common::fixture::command(sample.dir.path(), &sample.home.path().join("fastgate"));
    let full = fs::OpenOptions::new()
        .write(true)
        .open("/dev/full")
        .unwrap();
    let output = command
        .args(["run", "t", "--json"])
        .stdout(Stdio::from(full))
        .output()
        .unwrap();
    assert_eq!(code(&output), 3, "{}", stderr(&output));
    assert!(stderr(&output).contains("writing the output failed"));
    let (last, output) = sample.json(&["last"]);
    assert_eq!(code(&output), 0, "{last}");
    let retained = report(&last);
    assert_eq!(retained["exit_code"], 3);
    assert_eq!(retained["ok"], false);
    assert_eq!(retained["verdict"]["state"], "could_not_run");
    let (status, output) = sample.json(&["status"]);
    assert_eq!(code(&output), 0, "{status}");
    assert!(status["worktree"]["targets"]["t"].is_null(), "{status}");
}

#[test]
fn last_can_find_a_failure_behind_a_newer_pass_in_one_worktree() {
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::write(
        root.join("fastgate.toml"),
        "[target.t]\nrunner = \"command\"\ncommand = [\"sh\", \"-c\", \"echo broken >&2; exit 1\"]\n",
    )
    .unwrap();
    let result = sample.run(&["run", "t", "--headless"]);
    assert_eq!(code(&result), 1, "{}", stderr(&result));
    let (failed, out) = sample.json(&["last", "--failed"]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    assert_eq!(report(&failed)["exit_code"], 1);
    validate(&sample, "last", &failed);
    let managed = sample.home.path().join("fastgate/logs");
    let saved = std::path::Path::new(failed["last"]["report_path"].as_str().unwrap())
        .parent()
        .unwrap();
    let historical = managed
        .with_file_name("runs")
        .join(saved.strip_prefix(&managed).unwrap());
    fs::create_dir_all(historical.parent().unwrap()).unwrap();
    fs::rename(saved, &historical).unwrap();
    let failure_text = sample.run(&["last", "--failed"]);
    assert!(
        stdout(&failure_text).contains("the command exited 1"),
        "{}",
        stdout(&failure_text)
    );
    assert!(stdout(&failure_text).contains("run.log"));

    fs::write(
        root.join("fastgate.toml"),
        "[target.t]\nrunner = \"command\"\ncommand = [\"true\"]\n",
    )
    .unwrap();
    let custom = managed.join("custom.log");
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

#[test]
fn status_and_last_resolve_aliases_to_the_same_worktree() {
    let sample = Sample::new();
    let root = sample.dir.path().canonicalize().unwrap();
    let alias = sample.home.path().join("checkout-link");
    std::os::unix::fs::symlink(&root, &alias).unwrap();
    let config = alias.join("fastgate.toml");
    let config = config.to_str().unwrap();
    let run = sample.run(&["run", "t", "--headless"]);
    assert_eq!(code(&run), 0, "{}", stderr(&run));

    let (status, out) = sample.json(&["status", "--config", config]);
    assert_eq!(code(&out), 0, "{status:#}");
    assert_eq!(status["worktree"]["root"], root.to_str().unwrap());
    assert_eq!(status["worktree"]["targets"]["t"]["status"], "passed");

    let (latest, out) = sample.json(&["last", "--config", config]);
    assert_eq!(code(&out), 0, "{latest:#}");
    let mut saved = report(&latest).clone();
    assert_eq!(saved["root"], root.to_str().unwrap());
    let path = latest["last"]["report_path"].as_str().unwrap();
    saved["root"] = serde_json::json!(alias);
    fs::write(path, serde_json::to_vec(&saved).unwrap()).unwrap();
    let (legacy, out) = sample.json(&["last"]);
    assert_eq!(code(&out), 0, "{legacy:#}");
    assert_eq!(report(&legacy)["run_id"], saved["run_id"]);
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
        fastgate: "fixture".into(),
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
    fastgate_analytics::timings::record(
        store,
        &run,
        &[target],
        &[],
        fastgate_analytics::timings::KEEP_RUNS,
    )
    .unwrap();
}
