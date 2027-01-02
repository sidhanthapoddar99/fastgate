mod reused;
mod timing_history;
mod unreported;

use crate::common::{Sample, code, conforms, git, stderr, stdout, target};
use fastgate_analytics::Store;
use fastgate_analytics::timings::{Completion, RunRow, TargetRow};
use fastgate_store::{Home, Located, ProjectId, Source};
use serde_json::Value;
use std::path::Path;
use std::time::Duration;
use std::{fs, process::Stdio};

/// What `status` says of the check `api.unit` in this checkout. It names each check, also one that
/// never ran.
fn unit(status: &Value) -> &Value {
    let targets = &status["worktree"]["targets"];
    targets.get("api.unit").expect("the check is named")
}

#[test]
fn status_finds_each_targets_latest_result_in_this_checkout() {
    let sample = Sample::of_the_examples();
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
    conforms(&sample, &["status"], &doc);
    let latest = unit(&doc);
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
    sample.config(&[(
        "boundaries/api.yaml",
        "paths: ['**']\ncustom:\n  unit: { type: test, run: ['true'], reads: [] }\n",
    )]);
    let (doc, output) = sample.json(&["status"]);
    assert_eq!(code(&output), 0, "{}", stdout(&output));
    assert!(unit(&doc).is_null(), "{doc}");
    assert!(!sample.home.path().join("fastgate").exists());
}

#[test]
fn a_run_refused_by_the_coordinator_cannot_add_a_pass_to_status() {
    let sample = crate::queue::sample();
    let settings = [crate::common::LIGHT_JOBS];
    // Give the passing target the sole project slot before the later ticket becomes runnable.
    sample.machine("cpu=1");
    sample.config(&[(
        "boundaries/api.yaml",
        "paths: ['**']\ncustom:\n  \
         unit: { type: test, run: ['true'], reads: [] }\n  \
         zz-missing: { type: test, run: ['true'], reads: [], report: junit }\n",
    )]);
    let (run, output) = sample.json_env(
        &["run", "api.unit", "api.zz-missing", "--no-fail-fast"],
        &settings,
    );
    assert_eq!(code(&output), 3, "{run}");
    assert_eq!(target(&run, "api.unit")["status"], "passed", "{run}");

    let (status, output) = sample.json(&["status"]);
    assert_eq!(code(&output), 0, "{status}");
    assert!(unit(&status).is_null(), "{status}");

    let (_, output) = sample.json_env(&["run", "api.unit"], &settings);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    let (status, output) = sample.json(&["status"]);
    assert_eq!(code(&output), 0, "{status}");
    assert_eq!(unit(&status)["status"], "passed");
}

#[test]
fn stdout_failure_retains_the_refused_verdict_in_last() {
    let sample = Sample::of_the_examples();
    let (mut command, _runtime) =
        crate::common::fixture::command(sample.dir.path(), &sample.home.path().join("fastgate"));
    let full = fs::OpenOptions::new()
        .write(true)
        .open("/dev/full")
        .unwrap();
    let output = command
        .args(["run", "api.unit", "--json"])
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
    assert!(unit(&status).is_null(), "{status}");
}

#[test]
fn last_can_find_a_failure_behind_a_newer_pass_in_one_worktree() {
    let running = |words: &str| {
        format!("paths: ['**']\ncustom:\n  unit: {{ type: test, run: {words}, reads: [] }}\n")
    };
    let broken = running("[sh, -c, 'echo broken >&2; exit 1']");
    let sample = Sample::with_config(&[("boundaries/api.yaml", &broken)]);
    let result = sample.run(&["run", "api.unit", "--headless"]);
    assert_eq!(code(&result), 1, "{}", stderr(&result));
    let (failed, out) = sample.json(&["last", "--failed"]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    assert_eq!(report(&failed)["exit_code"], 1);
    conforms(&sample, &["last"], &failed);
    let managed = sample.home.path().join("fastgate/logs");
    let failure_text = sample.run(&["last", "--failed"]);
    assert!(
        stdout(&failure_text).contains("the command exited 1"),
        "{}",
        stdout(&failure_text)
    );
    assert!(stdout(&failure_text).contains("run.log"));

    sample.config(&[("boundaries/api.yaml", &running("['true']"))]);
    let custom = managed.join("custom.log");
    let result = sample.run(&[
        "run",
        "api.unit",
        "--headless",
        "--log",
        custom.to_str().unwrap(),
    ]);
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
    let sample = Sample::of_the_examples();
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
    let result = sample.run_in(&sibling, &["run", "api.unit", "--headless"], &[]);
    assert_eq!(code(&result), 0, "{}", stderr(&result));
    let (doc, output) = sample.json(&["last"]);
    assert_eq!(code(&output), 0, "{}", stdout(&output));
    assert!(doc["last"].is_null());
}

#[test]
fn status_and_last_resolve_aliases_to_the_same_worktree() {
    let sample = Sample::of_the_examples();
    let root = sample.dir.path().canonicalize().unwrap();
    let alias = sample.home.path().join("checkout-link");
    std::os::unix::fs::symlink(&root, &alias).unwrap();
    let config = alias.join(".fastgate/fastgate.yaml");
    let config = config.to_str().unwrap();
    let run = sample.run(&["run", "api.unit", "--headless"]);
    assert_eq!(code(&run), 0, "{}", stderr(&run));

    let (status, out) = sample.json(&["status", "--config", config]);
    assert_eq!(code(&out), 0, "{status:#}");
    assert_eq!(status["worktree"]["root"], root.to_str().unwrap());
    assert_eq!(unit(&status)["status"], "passed");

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
        target: "api.unit".into(),
        status: status.into(),
        completion: Completion::Complete,
        wall: Duration::from_secs(1),
        waits: Default::default(),
        tests: Default::default(),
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

/// A previous report identifies the run, but its details belong to a different schema.
#[test]
fn the_last_run_of_an_older_fastgate_needs_a_new_report() {
    let sample = Sample::with_config(&[(
        "boundaries/api.yaml",
        "paths: ['**']\ncustom:\n  unit: { type: test, run: ['false'], reads: [] }\n",
    )]);
    let failed = || {
        let (doc, out) = sample.json(&["run", "api.unit"]);
        assert_eq!(code(&out), 1, "{doc}");
        doc
    };
    let before = failed();
    let old = failed();
    let id = old["short_id"].as_str().unwrap();
    let path = old["log"]["report"].as_str().unwrap();
    let header = serde_json::json!({
        "schema_version": 1, "run_id": old["run_id"], "short_id": id,
        "root": old["root"], "command": "run", "exit_code": 1,
    });
    fs::write(path, header.to_string()).unwrap();
    let (doc, out) = sample.json(&["last"]);
    assert_eq!(code(&out), 0, "{doc}");
    assert!(doc["last"].is_null());
    conforms(&sample, &["last"], &doc);
    let (failed, _) = sample.json(&["last", "--failed"]);
    assert_eq!(report(&failed)["run_id"], before["run_id"]);
    for args in [
        &["last"][..],
        &["analyze", "run", id],
        &[
            "report", "draft", "--title", "t", "--what", "w", "--run", id,
        ],
    ] {
        let out = sample.run(args);
        assert_eq!(code(&out), 0, "{}", stderr(&out));
        assert!(stdout(&out).contains("older fastgate"), "{}", stdout(&out));
    }
}
