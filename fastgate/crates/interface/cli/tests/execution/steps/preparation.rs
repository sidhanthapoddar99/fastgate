//! Preparation inputs must stay current until each consumer takes its own staged files.
use super::*;

#[test]
fn shared_preparation_runs_once_then_consumers_overlap() {
    let sample = Sample::new();
    let path = sample.dir.path().join("prepared.toml");
    common::write_project(&path, r#"
[step.setup]
command = ["sh", "-ec", 'echo prepared; echo "$FASTGATE_RUN_DIR" > stage-path; mkfifo .git/barrier .git/ack']
[step.first]
command = ["sh", "-ec", 'mkdir "$FASTGATE_RUN_DIR/data"; echo ready > "$FASTGATE_RUN_DIR/data/state"']
[target.read]
runner = "command"
command = ["sh", "-ec", 'test "$(cat "$FASTGATE_RUN_DIR/data/state")" = ready; echo reader > "$FASTGATE_RUN_DIR/data/state"; read token < .git/barrier; echo ack > .git/ack; test "$(cat "$FASTGATE_RUN_DIR/data/state")" = reader']
needs = ["setup","first"]
timeout = "5s"
[target.write]
runner = "command"
command = ["sh", "-ec", 'test "$(cat "$FASTGATE_RUN_DIR/data/state")" = ready; echo writer > "$FASTGATE_RUN_DIR/data/state"; echo passed > .git/barrier; read ack < .git/ack; test "$(cat "$FASTGATE_RUN_DIR/data/state")" = writer']
needs = ["setup","first"]
timeout = "5s"
"#).unwrap();
    let out = sample.run_env(
        &[
            "run",
            "--config",
            path.to_str().unwrap(),
            "--no-cache",
            "--json",
        ],
        &[common::FIXED_QUEUE],
    );
    let doc = common::assert_json_exit(&out, 0);
    assert_eq!(names(&doc, "steps"), ["setup", "first"]);
    assert_eq!(prepare_calls(&doc), 1);
    assert_eq!(doc["cases"]["passed"], 2);
    assert!(!doc.to_string().contains("FG6015"));
    let path = std::fs::read_to_string(sample.dir.path().join("stage-path")).unwrap();
    assert!(
        !std::path::Path::new(path.trim()).exists(),
        "shared stage survived retirement"
    );
}

fn guarded_stage(parts: bool) -> Sample {
    let s = Sample::new();
    let mut text = String::from(
        "[boundary.fixture]\npaths=['seed','prepare','check']\n[step.stage]\ncommand=['sh','prepare']\ninputs=['seed','prepare']\ntimeout='15s'\n",
    );
    for name in ["a", "b"] {
        if parts {
            text.push_str(&format!("[target.{name}]\nrunner='parts'\nparts=['leaf-{name}']\nneeds=['stage']\n[target.leaf-{name}]\nselection='opt-in'\n"));
        } else {
            text.push_str(&format!("[target.{name}]\nneeds=['stage']\n"));
        }
        text.push_str(&format!("runner='command'\ncommand=['sh','check','{name}']\ncache-inputs='declared'\nreads=['check','{name}']\n"));
        s.write(name, "original");
    }
    common::write_project(s.dir.path().join("fastgate.toml"), text).unwrap();
    s.write(
        "prepare",
        r#"set -e
cp seed "$FASTGATE_RUN_DIR/copy"
echo copied
if test -p .git/barrier; then read token < .git/barrier; fi
"#,
    );
    s.write(
        "check",
        r#"cat "$1" >> ".git/ran-$1"
test "$(cat "$FASTGATE_RUN_DIR/copy")" = good
"#,
    );
    s.write("seed", "good");
    common::commit(s.dir.path(), "cacheable preparation");
    s
}

fn stage_edit(parts: bool) {
    let s = guarded_stage(parts);
    let root = s.dir.path();
    let barrier = root.join(".git/barrier");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&barrier)
            .status()
            .unwrap()
            .success()
    );
    let mut release = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&barrier)
        .unwrap();
    let mut child = s
        .command()
        .env(common::FIXED_QUEUE.0, common::FIXED_QUEUE.1)
        .args(["run", "--json", "--cache", "--no-fail-fast"])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let runs = s.home.path().join("fastgate/logs");
    super::super::graph_queue::await_prepare_log(&mut child, &runs, "stage", "copied")
        .expect("step staged seed");
    s.write("seed", "bad");
    std::io::Write::write_all(&mut release, b"go\n").unwrap();
    let first = child.wait_with_output().unwrap();
    std::fs::remove_file(barrier).unwrap();
    let blocked = common::assert_json_exit(&first, 3);
    assert!(
        blocked
            .to_string()
            .contains("inputs changed during shared preparation"),
        "{blocked}"
    );
    assert!(!root.join(".git/ran-a").exists() && !root.join(".git/ran-b").exists());
    let (doc, out) = s.json_env(
        &["run", "--cache", "--no-fail-fast"],
        &[common::FIXED_QUEUE],
    );
    assert_eq!(
        code(&out),
        1,
        "stale pass: {doc} (first {:?})",
        first.status
    );
    assert_eq!(doc["cases"]["failed"], 2, "{doc}");
}

#[test]
fn shared_preparation_never_stores_an_edit_under_stale_bytes() {
    stage_edit(false);
}

#[test]
fn shared_preparation_covers_parent_steps_of_parts() {
    stage_edit(true);
}

#[test]
fn shared_preparation_keeps_a_hit_when_only_one_consumer_changes() {
    for parts in [false, true] {
        one_miss(parts);
    }
}

fn one_miss(parts: bool) {
    let s = guarded_stage(parts);
    let run = || {
        let (doc, out) = s.json_env(&["run", "--cache"], &[common::FIXED_QUEUE]);
        assert!(out.status.success(), "{doc}");
        doc
    };
    let first = run();
    assert_eq!(names(&first, "steps"), ["stage"]);
    s.write("a", "changed");
    let next = run();
    assert_eq!(names(&next, "steps"), ["stage"]);
    let reused = |index: usize| {
        let target = &next["targets"][index];
        let row = if parts { &target["parts"][0] } else { target };
        !row["reused"].is_null()
    };
    assert!(!reused(0) && reused(1), "{next}");
    assert_eq!(
        std::fs::read_to_string(s.dir.path().join(".git/ran-b")).unwrap(),
        "original"
    );
}

#[test]
fn shared_preparation_keeps_special_files_serial() {
    let s = Sample::new();
    common::write_project(
        s.dir.path().join("fastgate.toml"),
        r#"
[step.stage]
command = ["sh", "-ec", 'mkfifo "$FASTGATE_RUN_DIR/pipe"']
[target.a]
runner = "command"
command = ["sh", "-ec", 'test -p "$FASTGATE_RUN_DIR/pipe"']
needs = ["stage"]
[target.b]
runner = "command"
command = ["sh", "-ec", 'test -p "$FASTGATE_RUN_DIR/pipe"']
needs = ["stage"]
"#,
    )
    .unwrap();
    let (doc, out) = s.json_env(&["run", "--no-cache"], &[common::FIXED_QUEUE]);
    assert!(out.status.success(), "{doc}");
    assert!(
        doc["targets"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["in_run_queue_reason"] == "serial"),
        "{doc}"
    );
    assert_eq!(names(&doc, "steps"), ["stage"]);
}
