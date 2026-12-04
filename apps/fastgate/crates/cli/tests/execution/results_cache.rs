use crate::common::{Sample, code, stdout};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    time::SystemTime,
};

mod default_on;
mod locations;
mod redaction;
mod retries;
mod run_contract;
mod session_environment;
mod tree;

/// With the guard off, a run reuses nothing, and its note names the guard.
const GUARD_OFF: (&str, &str) = ("FASTGATE_GUARD", "off");

/// Snapshot names, lengths and mtimes without following symlinks.
fn listing(root: &Path) -> BTreeMap<PathBuf, (u64, SystemTime)> {
    let mut seen = BTreeMap::new();
    let mut pending = vec![root.to_owned()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let meta = fs::symlink_metadata(&path).unwrap();
            if meta.is_dir() {
                pending.push(path.clone());
            }
            seen.insert(path, (meta.len(), meta.modified().unwrap()));
        }
    }
    seen
}

#[test]
fn delta_runs_targets_without_observed_evidence_and_keeps_the_explanation() {
    let s = Sample::new();
    let (changed, first) = s.json_env(&["run", "--changed", "HEAD~1"], &[GUARD_OFF]);
    let (delta, next) = s.json_env(&["run", "--delta", "HEAD~1"], &[GUARD_OFF]);
    assert_eq!(code(&first), 0, "{}", stdout(&first));
    assert_eq!(code(&next), 0, "{}", stdout(&next));
    assert_eq!(changed["base"], delta["base"]);
    assert_eq!(delta["targets"][0]["status"], "passed");
    assert_eq!(
        delta["cache"],
        json!([{
            "target": "t",
            "decision": "unkeyable",
            "why": "reuse needs the memory guard, and FASTGATE_GUARD is off"
        }])
    );
    let dir = Path::new(delta["run_dir"].as_str().expect("run dir"));
    let bytes = std::fs::read(dir.join("cache.json")).expect("retained explanation");
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes).expect("json"),
        delta["cache"]
    );
}

#[test]
fn rerun_and_filtered_runs_bypass_reuse() {
    let s = Sample::new();
    for extra in [
        vec!["--rerun"],
        vec!["--no-cache"],
        vec!["--cache", "--no-cache"],
        vec!["--case", "t"],
        vec!["--filter", "t"],
    ] {
        let (doc, out) = s.json(&[vec!["run", "t"], extra].concat());
        assert_eq!(code(&out), 0, "{doc}");
        assert_eq!(doc["cache"][0]["decision"], "bypassed");
        assert_eq!(doc["targets"][0]["status"], "passed");
    }
}

#[test]
fn landing_explicitly_bypasses_result_reuse() {
    let s = Sample::new();
    let out = s.run_env(&["run", "t", "--json"], &[("CTL_MERGE", "1")]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    let doc: Value = serde_json::from_slice(&out.stdout).expect("run document");
    assert_eq!(doc["targets"][0]["status"], "passed");
    assert_eq!(
        doc["cache"][0],
        json!({
            "target": "t",
            "decision": "bypassed",
            "why": "landing checks use the full selection"
        })
    );
}

#[test]
fn why_shows_the_reason_even_with_only_summary_output() {
    let s = Sample::new();
    let out = s.run_env(&["run", "t", "--quiet", "--why"], &[GUARD_OFF]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    assert!(
        stdout(&out).contains("cache t — reuse needs the memory guard, and FASTGATE_GUARD is off"),
        "{}",
        stdout(&out)
    );
}

// The ordinary path runs with the real kernel guard, including on its sampled rerun.
#[test]
#[ignore = "requires supported strace and the user systemd manager"]
fn an_ordinary_hit_reports_its_origin_and_a_sampled_verdict_can_disable_reuse() {
    let fixture = Sample::new();
    configure_ordinary_fixture(&fixture);
    let (first, result) = run_with_sample_rate(&fixture, "0");
    assert_eq!(code(&result), 0, "{first}");
    assert_eq!(first["cache"][0]["decision"], "miss", "{first}");

    let (again, result) = run_with_sample_rate(&fixture, "0");
    assert_eq!(code(&result), 0, "{again}");
    assert_eq!(again["cache"][0]["decision"], "hit", "{again}");
    assert!(
        again["cache"][0]["why"]
            .as_str()
            .unwrap()
            .contains(first["run_id"].as_str().unwrap())
    );

    let (sampled, result) = run_with_sample_rate(&fixture, "10000");
    assert_eq!(code(&result), 1, "{sampled}");
    assert!(
        sampled["cache"][0]["why"]
            .as_str()
            .unwrap()
            .contains("cache is disabled"),
        "{sampled}"
    );

    let (disabled, result) = run_with_sample_rate(&fixture, "0");
    assert_eq!(code(&result), 0, "{disabled}");
    assert_eq!(disabled["cache"][0]["decision"], "unkeyable", "{disabled}");
    assert!(
        disabled["cache"][0]["why"]
            .as_str()
            .unwrap()
            .contains("cache is disabled")
    );
}

fn configure_ordinary_fixture(fixture: &Sample) {
    std::fs::write(
        fixture.dir.path().join("fastgate.toml"),
        r#"[target.t]
runner = "command"
command = ["/bin/sh", "-c", 'test "$FASTGATE_CACHE_SAMPLE_BPS" = 0']
"#,
    )
    .unwrap();
}

fn run_with_sample_rate(fixture: &Sample, rate: &str) -> (Value, std::process::Output) {
    fixture.json_env(
        &["run", "--cache", "t"],
        &[
            ("FASTGATE_GUARD", "required"),
            ("FASTGATE_CACHE_SAMPLE_BPS", rate),
            crate::common::LIGHT_JOBS,
        ],
    )
}

#[test]
#[ignore = "requires the user systemd manager"]
fn declared_mode_reuses_a_pass_and_rechecks_the_entire_selection() {
    let fixture = Sample::new();
    configure_ordinary_fixture(&fixture);
    std::fs::write(
        fixture.dir.path().join("fastgate.toml"),
        r#"[target.t]
runner = "command"
cache-inputs = "declared"
command = ["/bin/sh", "-c", "exit 0"]
owns = ["*.txt"]
"#,
    )
    .unwrap();
    std::fs::write(fixture.dir.path().join("existing.txt"), "before").unwrap();
    let (first, result) = run_with_sample_rate(&fixture, "0");
    assert_eq!(code(&result), 0, "{first}");
    assert_eq!(first["cache"][0]["decision"], "miss", "{first}");
    assert!(
        first["cache"][0]["why"]
            .as_str()
            .unwrap()
            .contains("declared")
    );
    let (again, result) = run_with_sample_rate(&fixture, "0");
    assert_eq!(code(&result), 0, "{again}");
    assert_eq!(again["cache"][0]["decision"], "hit", "{again}");

    std::fs::write(fixture.dir.path().join("new.txt"), "now present").unwrap();
    let (added, result) = run_with_sample_rate(&fixture, "0");
    assert_eq!(code(&result), 0, "{added}");
    assert_eq!(added["cache"][0]["decision"], "miss", "{added}");
}

#[test]
#[ignore = "requires supported strace and the user systemd manager"]
fn a_graph_reuses_each_ready_pass_across_worktrees() {
    let fixture = Sample::new();
    let root = fixture.dir.path();
    let slots = tempfile::tempdir().unwrap();
    let other = slots.path().join("other");
    prepare_graph(root, &other);

    let (prime, exit) = graph_run(&fixture, root);
    assert_eq!(exit, 0, "{prime}");
    assert_eq!(prime["cache"][0]["decision"], "miss", "{prime}");
    assert_eq!(prime["cache"][1]["decision"], "miss", "{prime}");
    let (hit, exit) = graph_run(&fixture, &other);
    assert_eq!(exit, 0, "{hit}");
    assert_eq!(hit["width"], 0, "{hit}");
    assert_eq!(hit["cache"][0]["decision"], "hit", "{hit}");
    assert_eq!(hit["cache"][1]["decision"], "hit", "{hit}");

    std::fs::write(other.join("b.txt"), "red\n").unwrap();
    let (edited, exit) = graph_run(&fixture, &other);
    assert_eq!(exit, 1, "{edited}");
    assert_eq!(edited["cache"][0]["decision"], "hit", "{edited}");
    assert_eq!(edited["targets"][1]["status"], "failed", "{edited}");
    let why = fixture.run_in(
        &other,
        &["why", "a", "--run", edited["run_id"].as_str().unwrap()],
        &[],
    );
    assert_eq!(code(&why), 0, "{}", stdout(&why));
    assert!(stdout(&why).contains("reused a declared passing result"));
}

fn prepare_graph(root: &Path, other: &Path) {
    std::fs::write(
        root.join("fastgate.toml"),
        r#"[target.a]
runner = "command"
cache-inputs = "declared"
command = ["/bin/sh", "-c", 'test "$(/usr/bin/cat a.txt)" = green']
owns = ["a.txt"]

[target.b]
runner = "command"
command = ["/bin/sh", "-c", 'test "$(/usr/bin/cat b.txt)" = green']
owns = ["b.txt"]
"#,
    )
    .unwrap();
    for path in ["a.txt", "b.txt"] {
        std::fs::write(root.join(path), "green\n").unwrap();
    }
    crate::common::git(root, &["add", "fastgate.toml", "a.txt", "b.txt"]);
    crate::common::git(root, &["commit", "-qm", "cache graph"]);
    crate::common::git(
        root,
        &["worktree", "add", "--detach", other.to_str().unwrap()],
    );
}

fn graph_run(fixture: &Sample, root: &Path) -> (Value, i32) {
    let out = fixture.run_in(
        root,
        &["run", "--cache", "a", "b", "--json"],
        &[
            ("FASTGATE_GUARD", "required"),
            ("FASTGATE_CACHE_SAMPLE_BPS", "0"),
            crate::common::LIGHT_JOBS,
        ],
    );
    (serde_json::from_slice(&out.stdout).unwrap(), code(&out))
}

mod rust;

mod junit;

mod parts;

mod needs;

mod go;

mod final_review;
