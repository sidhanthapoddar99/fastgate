//! `fastgate gate` and `fastgate merge` on macOS, running under the darwin backend's policed
//! hard memory budget with no soft memory limit.

use fastgate_base::test_git::git;
use serde_json::Value;
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

struct Repo(tempfile::TempDir);

impl Repo {
    fn new(boundary: &str, files: &[(&str, &str)]) -> Self {
        let repo = Self(tempfile::tempdir().expect("test folder"));
        for folder in ["home", "queue", "project"] {
            fs::create_dir(repo.path(folder)).expect("fixture folder");
        }
        let base = [
            (".fastgate/fastgate.yaml", ""),
            (".fastgate/boundaries/api.yaml", boundary),
        ];
        for (name, text) in base.iter().chain(files) {
            repo.write(name, text);
        }
        let project = repo.path("project");
        git(&project, &["init", "-q", "-b", "main"]);
        git(&project, &["add", "-A"]);
        git(&project, &["commit", "-qm", "fixture"]);
        repo
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn write(&self, name: &str, text: &str) {
        let path = self.path("project").join(name);
        fs::create_dir_all(path.parent().expect("parent")).expect("fixture folder");
        fs::write(path, text).expect("fixture file");
    }

    fn fastgate(&self, args: &[&str], env: &[(&str, &str)]) -> Output {
        self.fastgate_in(&self.path("project"), args, env)
    }

    fn fastgate_in(&self, cwd: &std::path::Path, args: &[&str], env: &[(&str, &str)]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_fastgate"));
        crate::limits::fixture_admission(&mut command);
        command
            .args(args)
            .current_dir(cwd)
            .env("FASTGATE_HOME", self.path("home"))
            .env("FASTGATE_PRIVATE_QUEUE", self.path("queue"))
            .env("FG_TEST_RUNTIME", self.path("queue"))
            .envs(env.iter().copied())
            .output()
            .expect("fastgate starts")
    }

    fn json(&self, args: &[&str], env: &[(&str, &str)]) -> (Option<i32>, Value) {
        let out = self.fastgate(&[args, &["--json"]].concat(), env);
        let doc = serde_json::from_slice(&out.stdout).unwrap_or_else(|why| {
            let err = String::from_utf8_lossy(&out.stderr);
            panic!("{why}: {err}")
        });
        (out.status.code(), doc)
    }
}

fn statuses(doc: &Value) -> Vec<&str> {
    doc["rungs"]
        .as_array()
        .expect("rungs")
        .iter()
        .map(|rung| rung["status"].as_str().unwrap_or("?"))
        .collect()
}

const SIMPLE_BOUNDARY: &str = "\
paths: ['**']
custom:
  linted: { type: lint, run: [sh, -c, 'echo lint >> marks'], reads: [] }
  typed: { type: typecheck, run: ['true'], reads: [] }
  unit: { type: test, run: [sh, -c, 'test \"$(cat verdict.txt)\" = pass && echo test >> marks'], reads: [] }
";

#[test]
fn a_green_gate_runs_all_rungs_and_reuses_passes_on_the_next_gate() {
    let files = [
        ("verdict.txt", "pass\n"),
        (".gitignore", "/marks\n"),
        (".fastignore", "/marks\n"),
    ];
    let repo = Repo::new(SIMPLE_BOUNDARY, &files);
    let (code, doc) = repo.json(&["gate", "--all"], &[]);
    assert_eq!(code, Some(0), "{doc:#}");
    assert_eq!(statuses(&doc), ["passed"; 4], "{doc:#}");
    let marks = fs::read_to_string(repo.path("project/marks")).expect("marks");
    assert_eq!(marks.lines().collect::<Vec<_>>(), ["lint", "test"]);

    let (code, reused) = repo.json(&["gate", "--all"], &[]);
    assert_eq!(code, Some(0), "{reused:#}");
    assert_eq!(statuses(&reused), ["passed"; 4], "{reused:#}");
    let after = fs::read_to_string(repo.path("project/marks")).expect("marks");
    assert_eq!(after, marks, "second gate reused passes without rerunning");

    let (code, changed) = repo.json(&["gate", "--changed"], &[]);
    assert_eq!(code, Some(0), "{changed:#}");
    assert_eq!(
        statuses(&changed),
        ["no-work", "no-work", "no-work", "passed"]
    );
}

#[test]
fn a_red_gate_stops_at_the_failing_rung() {
    let files = [
        ("verdict.txt", "fail\n"),
        (".gitignore", "/marks\n"),
        (".fastignore", "/marks\n"),
    ];
    let repo = Repo::new(SIMPLE_BOUNDARY, &files);
    let (code, doc) = repo.json(&["gate", "--all"], &[]);
    assert_eq!(code, Some(1), "{doc:#}");
    assert_eq!(statuses(&doc), ["passed", "passed", "failed", "not-run"]);
}

/// Allocates `asked` MiB of incompressible pages. When that exceeds the lease's memory budget,
/// it holds the pages until the darwin policer kills the session (up to 30 s, so slow CI runners
/// never race the 1 s scan); when it fits, it exits cleanly after a short pause.
const TAKES_MEMORY: &str = r#"
import os, time
from pathlib import Path

budget = int(os.environ["FASTGATE_LEASE_MEMORY"])
asked = int(Path("asked").read_text().strip())
with open("tried", "a") as f:
    f.write(f"{budget}\n")
chunk = os.urandom(1 << 20)
held = []
for i in range(asked):
    b = bytearray(chunk)
    b[0] = i & 0xff
    held.append(b)
time.sleep(30.0 if (asked << 20) > budget else 0.3)
"#;

fn memory_repo(asked_mib: &str) -> Repo {
    let boundary = "\
paths: ['**']
custom:
  linted: { type: lint, run: [sh, -c, 'echo ran >> linted'], reads: [] }
  typed: { type: typecheck, run: ['true'], reads: [] }
  work: { type: test, run: [python3, takes.py], reads: [], limit: 60s }
";
    let ignored = "/linted\n/tried\n";
    let files = [
        ("takes.py", TAKES_MEMORY),
        ("asked", asked_mib),
        (".gitignore", ignored),
        (".fastignore", ignored),
    ];
    Repo::new(boundary, &files)
}

fn diag_count(doc: &Value, code: &str) -> usize {
    doc["diagnostics"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|d| d["code"] == code)
        .count()
}

fn read_tried(repo: &Repo) -> Vec<u64> {
    fs::read_to_string(repo.path("project/tried"))
        .expect("tried")
        .lines()
        .map(|l| l.parse().expect("bytes"))
        .collect()
}

#[test]
fn a_gate_stopped_at_its_memory_budget_retries_once_with_more_memory() {
    let repo = memory_repo("600");
    let env = [
        ("FG_TEST_MACHINE", "cpu=2 memory=4096MiB"),
        ("FG_TEST_COLD_MEMORY_MIB", "256"),
    ];
    let (code, doc) = repo.json(&["gate", "--all"], &env);
    assert_eq!(code, Some(0), "{doc:#}");
    assert_eq!(diag_count(&doc, "FG8038"), 1, "{doc:#}");
    let linted = fs::read_to_string(repo.path("project/linted")).expect("linted");
    assert_eq!(linted.lines().count(), 1, "passed lint was reused");
    let tried = read_tried(&repo);
    assert_eq!(tried.len(), 2, "{tried:?}");
    assert!(tried[1] > tried[0], "second try got more memory: {tried:?}");
}

#[test]
fn a_gate_stopped_at_its_memory_budget_twice_exits_3_with_fg8011() {
    let repo = memory_repo("900");
    let env = [
        ("FG_TEST_MACHINE", "cpu=2 memory=4096MiB"),
        ("FG_TEST_COLD_MEMORY_MIB", "256"),
    ];
    let (code, doc) = repo.json(&["gate", "--all", "--max-memory", "768MiB"], &env);
    assert_eq!(code, Some(3), "{doc:#}");
    assert_eq!(doc["ok"], false, "{doc:#}");
    assert_eq!(diag_count(&doc, "FG8038"), 1, "{doc:#}");
    assert_eq!(diag_count(&doc, "FG8011"), 1, "{doc:#}");
    let tried = read_tried(&repo);
    assert_eq!(tried.len(), 2, "{tried:?}");
    assert!(tried[1] > tried[0], "second try got more memory: {tried:?}");
}

#[test]
fn a_merge_gates_and_lands_the_branch_on_macos() {
    let files = [
        ("verdict.txt", "pass\n"),
        (".gitignore", "/marks\n"),
        (".fastignore", "/marks\n"),
    ];
    let repo = Repo::new(SIMPLE_BOUNDARY, &files);
    let project = repo.path("project");
    let slot = repo.path("slot-feature");
    git(
        &project,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feature",
            slot.to_str().unwrap(),
        ],
    );
    fs::write(slot.join("note.txt"), "hello\n").expect("change");
    git(&slot, &["add", "note.txt"]);
    git(&slot, &["commit", "-qm", "feature change"]);

    let out = repo.fastgate_in(
        &project,
        &["merge", "feature", "--into", "main", "--json"],
        &[],
    );
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|why| {
        let err = String::from_utf8_lossy(&out.stderr);
        panic!("{why}: {err}")
    });
    assert_eq!(out.status.code(), Some(0), "{doc:#}");
    assert!(project.join("note.txt").exists(), "feature landed on main");
}
