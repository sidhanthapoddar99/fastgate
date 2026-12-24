//! Plant changes through the real run command and count actual producer executions.

mod absent;
#[cfg(target_os = "linux")]
mod blocks;
#[cfg(target_os = "linux")]
mod boundaries;
#[cfg(unix)]
mod boundary_settings;
mod cache_names;
#[cfg(target_os = "linux")]
mod check_reads;
#[cfg(not(target_os = "linux"))]
mod check_reads_elsewhere;
mod compared;
mod containers;
mod coordinator;
mod created;
mod environment;
mod filtered;
mod first_here;
mod git_calls;
#[cfg(unix)]
mod hidden;
mod holes;
mod last_round;
mod left_behind;
#[cfg(unix)]
mod linked_config;
#[cfg(target_os = "linux")]
mod lost_ends;
mod made_folders;
mod managers;
mod memory_cap;
mod mise_variables;
mod moved;
mod moving_names;
mod narrowed;
mod observed;
mod output_spellings;
#[cfg(unix)]
mod outside_link;
mod own_output;
#[cfg(unix)]
mod owned;
mod programs;
mod reads_table;
mod red_ends;
mod rewrites;
mod rooted;
#[cfg(unix)]
mod routes;
#[cfg(target_os = "linux")]
mod run_graph;
mod runners;
mod rust;
mod shadow;
mod shadow_builds;
mod shared_part;
mod stale_guard;
mod step_context;
mod step_reads;
mod unseen;
mod untold;
mod waited;
mod whole;
#[cfg(unix)]
mod whose;
mod writer;

use crate::common::{Sample, assert_moved, assert_reused, code, stdout, write_script};
use serde_json::Value;
use std::{
    ffi::OsString,
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Output, Stdio},
    time::{Duration, Instant},
};

const FIXTURE_PATH: &str = "/usr/bin:/bin";

struct Fixture {
    sample: Sample,
    search: OsString,
}

impl Fixture {
    fn new() -> Self {
        let fixture = Self {
            sample: Sample::new(),
            search: FIXTURE_PATH.into(),
        };
        fixture.configure(CONFIG);
        fixture.write(".gitignore", "/node_modules/\n");
        fixture.write("fixture.in", "stable");
        fixture.write("shared.in", "dependency one");
        fixture.write("package-lock.json", "{}");
        fixture.write("db-image.lock", "postgres@sha256:before");
        fixture.write("migrations/001.sql", "select 1;");
        fixture.tool("one");
        fixture
    }

    fn root(&self) -> &Path {
        self.sample.dir.path()
    }

    fn write(&self, name: &str, text: &str) {
        self.sample.write(name, text);
    }

    fn configure(&self, text: &str) {
        commit_config(self.root(), text);
    }

    fn git(&self, args: &[&str]) {
        crate::common::git(self.root(), args);
    }

    fn commit_inputs(&self) {
        crate::common::commit(self.root(), "Record the declared inputs");
    }

    fn tool(&self, version: &str) {
        let text = REPORTER.replace("FIXTURE_VERSION", version);
        write_script(&self.root().join("reporter"), &text);
    }

    fn command(&self, variant: &str) -> Command {
        let mut command = self.sample.command();
        let java_home = if variant == "one" {
            "/fixture/jdk-1"
        } else {
            "/fixture/jdk-2"
        };
        command
            .env("PATH", &self.search)
            .env("JAVA_HOME", java_home);
        command
    }

    fn invoke(&self, args: &[&str], variant: &str) -> Output {
        self.command(variant).args(args).output().unwrap()
    }

    fn run(&self, variant: &str) -> Value {
        passed(self.invoke(&["run", "--cache", "--json", "t"], variant))
    }

    fn count(&self) -> usize {
        fs::read_to_string(self.root().join(".git/executions"))
            .unwrap_or_default()
            .lines()
            .count()
    }

    fn prime(&self) {
        self.run("one");
        assert_eq!(self.count(), 1);
        self.assert_reused();
    }

    /// Runs the unchanged target, and checks that it reuses its pass and runs no command.
    fn assert_reused(&self) -> Value {
        let before = self.count();
        let report = self.run("one");
        assert_eq!(self.count(), before, "{report}");
        assert_reused(&report, &["t"]);
        report
    }

    /// Runs the target once with its command held until `change` is made, and returns the run's
    /// report. The command waits for a file in `.git`, which no snapshot lists, so the change lands
    /// between the run's first look at its inputs and its look after the command.
    fn run_held(&self, change: impl FnOnce(&Self)) -> Value {
        self.write(".git/hold", "");
        let mut child = self
            .command("one")
            .args(["run", "--cache", "--json", "t"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(15);
        while !self.root().join(".git/ready").is_file() {
            assert!(child.try_wait().unwrap().is_none() && Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        change(self);
        self.write(".git/release", "");
        let report = passed(child.wait_with_output().unwrap());
        for mark in ["hold", "ready", "release"] {
            fs::remove_file(self.root().join(".git").join(mark)).unwrap();
        }
        report
    }

    /// Makes `change` beside a stored pass, and checks that the target runs again because `part` of
    /// its key changed.
    #[track_caller]
    fn changed(&self, part: &str, change: impl FnOnce(&Self)) {
        self.prime();
        change(self);
        let before = self.count();
        let report = self.run("one");
        assert_eq!(self.count(), before + 1);
        assert_moved(&report, "t", part);
    }
}

/// Commit only the sample's tracked contract, keeping pending input edits out of HEAD.
fn commit_config(root: &Path, text: &str) {
    crate::common::write_project(root.join("fastgate.toml"), text).unwrap();
    let files = ["--", "fastgate.toml", ".fastgate"];
    crate::common::git(root, &[&["add"], &files[..]].concat());
    let commit = ["commit", "--allow-empty", "-qm", "Set the test boundary"];
    crate::common::git(root, &[&commit[..], &files].concat());
}

/// Whether the run stored the pass it proved, which its cache note's why ends by saying.
fn stored(report: &Value) -> bool {
    report["targets"][0]["cache"]["why"]
        .as_str()
        .is_some_and(|why| why.ends_with("a verified pass was stored"))
}

fn passed(out: Output) -> Value {
    assert_eq!(
        code(&out),
        0,
        "{}\n{}",
        stdout(&out),
        String::from_utf8_lossy(&out.stderr)
    );
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["cases"]["passed"], 1, "{report}");
    report
}

/// `--cache` asks for the passes of command targets. It overrides neither switch that turns reuse
/// off.
#[test]
fn a_command_that_says_never_or_a_project_without_reuse_runs_every_time() {
    let never = CONFIG.replace("cache-inputs = \"declared\"", "cache-inputs = \"never\"");
    assert_ne!(never, CONFIG);
    for config in [never, format!("[cache]\nreuse = false\n{CONFIG}")] {
        let f = Fixture::new();
        f.configure(&config);
        f.run("one");
        let report = f.run("one");
        assert_eq!(f.count(), 2, "{config}: {report}");
        assert!(report["targets"][0]["reused"].is_null(), "{report}");
    }
}

/// Each run is compared with the one before it.
#[test]
fn a_change_to_any_part_of_the_key_runs_fresh_and_names_the_part() {
    let f = Fixture::new();
    f.write("node_modules/.package-lock.json", "{}");
    f.prime();
    let config = format!("{CONFIG}\n# changed root config\n");
    let changes: [(&str, &str, &str); 7] = [
        ("shared.in", "dependency two", "files"),
        ("optional.in", "now present", "files"),
        ("package-lock.json", "{\"lockfileVersion\":3}", "files"),
        ("db-image.lock", "postgres@sha256:after", "files"),
        ("migrations/001.sql", "select 2;", "files"),
        (
            "node_modules/.package-lock.json",
            "{\"stale\":true}",
            "installed packages",
        ),
        ("fastgate.toml", &config, "configuration"),
    ];
    let mut wrong = Vec::new();
    let mut runs = |what: &str, part: &str| {
        let before = f.count();
        let report = f.run("one");
        let changed = &report["targets"][0]["cache"]["changed"];
        let named = changed
            .as_array()
            .is_some_and(|all| all.contains(&part.into()));
        if f.count() != before + 1 || !named {
            let ran = f.count() - before;
            wrong.push(format!("{what}: {changed}, no {part}, ran {ran}"));
        }
    };
    for (path, text, part) in changes {
        f.write(path, text);
        runs(path, part);
    }
    f.tool("two");
    runs("the version of the tool", "tools");
    assert!(wrong.is_empty(), "{}", wrong.join("; "));
}

#[test]
fn a_change_during_the_run_cannot_supply_the_next_pass() {
    amended_during_run(false);
}

#[test]
fn changing_and_restoring_bytes_during_a_run_cannot_store_a_pass() {
    amended_during_run(true);
}

fn amended_during_run(restore: bool) {
    let f = Fixture::new();
    let held = f.run_held(|f| {
        f.write("fixture.in", "changed during run");
        if restore {
            f.write("fixture.in", "stable");
        }
    });
    assert!(!stored(&held), "{held}");
    f.run("one");
    assert_eq!(f.count(), 2);
}

#[test]
fn a_report_that_shows_a_retry_stores_no_pass_and_a_silent_one_does() {
    for (proof, exit, runs) in [
        ("", 0, 1),
        ("<property name=\"fastgate.retries\" value=\"1\"/>", 1, 2),
    ] {
        let f = Fixture::new();
        f.write(
            "reporter",
            &REPORTER.replace("<property name=\"fastgate.retries\" value=\"0\"/>", proof),
        );
        for _ in 0..2 {
            let out = f.invoke(&["run", "--json", "t"], "one");
            assert_eq!(code(&out), exit, "{}", stdout(&out));
        }
        assert_eq!(f.count(), runs, "{proof:?}");
    }
}

#[test]
fn missing_retained_junit_evidence_runs_fresh() {
    let f = Fixture::new();
    let report = f.run("one");
    let dir = Path::new(report["run_dir"].as_str().unwrap());
    fs::remove_file(dir.join("t/report.json")).unwrap();
    f.run("one");
    assert_eq!(f.count(), 2);
}

#[test]
fn a_revert_can_reuse_the_first_pass() {
    let f = Fixture::new();
    f.commit_inputs();
    f.prime();
    f.write("shared.in", "dependency two");
    assert_moved(&f.run("one"), "t", "files");
    f.git(&["restore", "shared.in"]);
    f.assert_reused();
}

#[test]
fn same_tree_in_a_second_worktree_can_reuse() {
    let f = Fixture::new();
    f.commit_inputs();
    f.prime();
    let sibling = tempfile::tempdir().unwrap();
    let tree = sibling.path().join("linked");
    f.git(&[
        "worktree",
        "add",
        "--detach",
        tree.to_str().unwrap(),
        "HEAD",
    ]);
    let report = passed(
        f.command("one")
            .current_dir(&tree)
            .args(["run", "--cache", "--json", "t"])
            .output()
            .unwrap(),
    );
    assert_reused(&report, &["t"]);
}

#[test]
fn a_second_repository_cannot_use_a_pass_from_the_same_explicit_project_id() {
    let f = Fixture::new();
    f.write(
        "fastgate.toml",
        &format!("[project]\nid = 'shared-id'\n{CONFIG}"),
    );
    f.commit_inputs();
    f.prime();
    let other = tempfile::tempdir().unwrap();
    let clone = other.path().join("clone");
    f.git(&["clone", "--quiet", ".", clone.to_str().unwrap()]);
    fs::set_permissions(clone.join("reporter"), fs::Permissions::from_mode(0o700)).unwrap();
    let report = passed(
        f.command("one")
            .current_dir(&clone)
            .args(["run", "--cache", "--json", "t"])
            .output()
            .unwrap(),
    );
    assert!(report["targets"][0].get("reused").is_none(), "{report}");
    assert_eq!(report["targets"][0]["cache"]["state"], "fresh", "{report}");
    assert!(clone.join(".git/executions").is_file());
}

#[test]
fn a_plain_run_reuses_the_last_pass_and_no_cache_runs_fresh() {
    let f = Fixture::new();
    f.prime();
    let before = f.count();
    let report = passed(f.invoke(&["run", "--json", "t"], "one"));
    assert_reused(&report, &["t"]);
    assert_eq!(f.count(), before);
    let report = passed(f.invoke(&["run", "--no-cache", "--json", "t"], "one"));
    assert_eq!(f.count(), before + 1);
    assert!(report["targets"][0].get("reused").is_none(), "{report}");
}

#[test]
fn the_gate_test_receipt_credits_a_reused_pass() {
    let f = Fixture::new();
    f.commit_inputs();
    let gate = || {
        let out = f.invoke(&["gate", "--test-all", "--cache", "--json"], "one");
        crate::common::assert_json_exit(&out, 0)
    };
    gate();
    let document = gate();
    assert_reused(&document["rungs"][2]["details"], &["t"]);
}

#[test]
fn why_shows_the_reuse_origin_and_the_changed_key_part() {
    let f = Fixture::new();
    f.run("one");
    let reused = f.assert_reused();
    let run = reused["run_id"].as_str().unwrap();
    let why = |options: &[&str]| {
        let mut args = vec!["why", "t", "--json"];
        args.extend(options);
        let out = f.invoke(&args, "one");
        assert_eq!(code(&out), 0, "{}", stdout(&out));
        serde_json::from_slice::<Value>(&out.stdout).unwrap()["explanation"]["cache"].clone()
    };
    for note in [why(&[]), why(&["--run", run])] {
        assert_eq!(note["state"], "reused", "{note}");
        assert_eq!(
            note["origin"], reused["targets"][0]["reused"]["origin"],
            "{note}"
        );
    }
    f.write("shared.in", "dependency two");
    let fresh = f.run("one");
    assert_eq!(
        fresh["targets"][0]["cache"]["changed"],
        serde_json::json!(["files"])
    );
    let note = why(&[]);
    assert_eq!(note["state"], "fresh", "{note}");
    assert_eq!(note["changed"], serde_json::json!(["files"]), "{note}");
}

#[test]
fn version_is_an_input_only_when_declared_like_other_files() {
    let f = Fixture::new();
    f.write("apps/fastgate/VERSION", "0.1.0");
    f.write("unowned.txt", "one");
    f.commit_inputs();
    f.prime();
    let known = f.assert_reused();
    f.write("apps/fastgate/VERSION", "0.1.1");
    f.write("unowned.txt", "two");
    let unchanged = f.assert_reused();
    assert_eq!(
        unchanged["targets"][0]["cache"]["origin"], known["targets"][0]["reused"]["origin"],
        "{unchanged}"
    );
    f.configure(&CONFIG.replace("reads = [", "reads = [\"apps/*/VERSION\", "));
    f.run("one");
    f.assert_reused();
    f.write("apps/fastgate/VERSION", "0.1.2");
    let before = f.count();
    let changed = f.run("one");
    assert_eq!(f.count(), before + 1);
    assert_eq!(
        changed["targets"][0]["cache"]["changed"],
        serde_json::json!(["files"]),
        "{changed}"
    );
}

const CONFIG: &str = r#"
[machine]
cpu = "1"
memory = "512MiB"

[boundary.suite]
paths = ["reporter", "suite.sh", "ambient", "compose.yaml"]
uses = ["support"]

[boundary.support]
paths = ["shared.in"]

[target.t]
boundary = "suite"
runner = "command"
command = ["./reporter"]
junit = true
parallel = false
cache-inputs = "declared"
path-independent = true
reads = ["fixture.in", "optional.in", "node_modules/.package-lock.json", "db-image.lock", "migrations/**", "package-lock.json"]
env = { VARIANT = 'fixture' }

[target.library]
boundary = "support"
runner = "command"
selection = "opt-in"
command = ["true"]
"#;

const REPORTER: &str = r#"#!/bin/sh
set -eu
if [ "${1:-}" = --version ]; then
    echo FIXTURE_VERSION
    exit 0
fi
git_dir=$(git rev-parse --absolute-git-dir)
printf '%s\n' "$VARIANT" >> "$git_dir/executions"
cat fixture.in shared.in db-image.lock migrations/001.sql package-lock.json >/dev/null
if [ -f optional.in ]; then cat optional.in >/dev/null; fi
if [ -f node_modules/.package-lock.json ]; then cat node_modules/.package-lock.json >/dev/null; fi
if [ -f "$git_dir/hold" ]; then
    touch "$git_dir/ready"
    until [ -f "$git_dir/release" ]; do sleep 0.02; done
fi
printf '%s\n' '<testsuite name="fixture"><testcase name="fixture" time="0"><properties><property name="fastgate.retries" value="0"/></properties></testcase></testsuite>' > "$FASTGATE_JUNIT"
"#;
