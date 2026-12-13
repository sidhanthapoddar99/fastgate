//! Plant changes through the real run command and count actual producer executions.

mod absent;
mod coordinator;
mod environment;
mod git_calls;
mod memory_cap;
mod rust;
mod shadow;
mod shadow_builds;
mod stale_guard;

use crate::common::{Sample, code, stdout};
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
        fixture.write("fastgate.toml", CONFIG);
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
        let path = self.root().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn git(&self, args: &[&str]) {
        let out = Command::new("git")
            .env("PATH", FIXTURE_PATH)
            .current_dir(self.root())
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn commit_inputs(&self) {
        self.git(&["add", "."]);
        self.git(&[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-m",
            "Record the declared inputs",
        ]);
    }

    fn tool(&self, version: &str) {
        self.write("reporter", &REPORTER.replace("FIXTURE_VERSION", version));
        fs::set_permissions(
            self.root().join("reporter"),
            fs::Permissions::from_mode(0o700),
        )
        .unwrap();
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

    fn assert_reused(&self) -> Value {
        // A verification sample runs fresh. There must be a real hit as well.
        for _ in 0..5 {
            let before = self.count();
            let report = self.run("one");
            if self.count() == before {
                assert!(
                    report["targets"][0]["reused"]["origin"].is_string(),
                    "{report}"
                );
                return report;
            }
        }
        panic!("the eligible target never reused its pass");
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

    fn changed(&self, change: impl FnOnce(&Self)) {
        self.prime();
        change(self);
        let before = self.count();
        self.run("one");
        assert_eq!(self.count(), before + 1);
    }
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

#[test]
fn a_changed_internal_dependency_runs_fresh() {
    Fixture::new().changed(|f| f.write("shared.in", "dependency two"));
}

#[test]
fn a_changed_root_config_runs_fresh() {
    Fixture::new().changed(|f| {
        f.write(
            "fastgate.toml",
            &format!("{CONFIG}\n# changed root config\n"),
        )
    });
}

#[test]
fn an_optional_input_appearing_runs_fresh() {
    Fixture::new().changed(|f| f.write("optional.in", "now present"));
}

#[test]
fn a_changed_install_marker_runs_fresh() {
    let f = Fixture::new();
    f.write("node_modules/.package-lock.json", "{}");
    f.changed(|f| f.write("node_modules/.package-lock.json", "{\"stale\":true}"));
}

#[test]
fn a_changed_lockfile_runs_fresh() {
    Fixture::new().changed(|f| f.write("package-lock.json", "{\"lockfileVersion\":3}"));
}

#[test]
fn a_changed_tool_version_runs_fresh() {
    Fixture::new().changed(|f| f.tool("two"));
}

#[test]
fn changed_database_image_and_migration_inputs_run_fresh() {
    let f = Fixture::new();
    f.prime();
    let before = f.count();
    f.write("db-image.lock", "postgres@sha256:after");
    f.run("one");
    assert_eq!(f.count(), before + 1);
    f.write("migrations/001.sql", "select 2;");
    f.run("one");
    assert_eq!(f.count(), before + 2);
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
    f.run_held(|f| {
        f.write("fixture.in", "changed during run");
        if restore {
            f.write("fixture.in", "stable");
        }
    });
    f.run("one");
    assert_eq!(f.count(), 2);
}

#[test]
fn retries_and_an_unknown_retry_count_stay_fresh() {
    for (proof, exit) in [
        ("", 0),
        ("<property name=\"fastgate.retries\" value=\"1\"/>", 1),
    ] {
        let f = Fixture::new();
        f.write(
            "reporter",
            &REPORTER.replace("<property name=\"fastgate.retries\" value=\"0\"/>", proof),
        );
        for _ in 0..2 {
            let out = f.invoke(&["run", "--cache", "--json", "t"], "one");
            assert_eq!(code(&out), exit, "{}", stdout(&out));
            let report: Value = serde_json::from_slice(&out.stdout).unwrap();
            assert!(report["targets"][0].get("reused").is_none(), "{report}");
        }
        assert_eq!(f.count(), 2);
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
    f.run("one");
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
    for _ in 0..5 {
        let report = passed(
            f.command("one")
                .current_dir(&tree)
                .args(["run", "--cache", "--json", "t"])
                .output()
                .unwrap(),
        );
        if report["targets"][0]["reused"]["origin"].is_string() {
            return;
        }
    }
    panic!("the second worktree never reused the first worktree's pass");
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
fn cache_is_off_by_default_even_after_a_pass_is_known() {
    let f = Fixture::new();
    f.prime();
    let before = f.count();
    let report = passed(f.invoke(&["run", "--json", "t"], "one"));
    assert_eq!(f.count(), before + 1);
    assert!(report["targets"][0].get("reused").is_none(), "{report}");
}

#[test]
fn the_gate_test_receipt_credits_a_reused_pass() {
    let f = Fixture::new();
    f.commit_inputs();
    for _ in 0..6 {
        let out = f.invoke(&["gate", "--test-all", "--cache", "--json"], "one");
        assert_eq!(
            code(&out),
            0,
            "{}\n{}",
            stdout(&out),
            String::from_utf8_lossy(&out.stderr)
        );
        let document: Value = serde_json::from_slice(&out.stdout).unwrap();
        let target = &document["rungs"][2]["details"]["targets"][0];
        assert_eq!(target["name"], "t", "{document}");
        if target["reused"]["origin"].is_string() {
            return;
        }
    }
    panic!("the gate never reused a pass for the unchanged test action");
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
        serde_json::json!(["declared inputs"])
    );
    let note = why(&[]);
    assert_eq!(note["state"], "fresh", "{note}");
    assert_eq!(
        note["changed"],
        serde_json::json!(["declared inputs"]),
        "{note}"
    );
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
    let unchanged = f.run("one");
    assert_eq!(
        unchanged["targets"][0]["cache"]["origin"], known["targets"][0]["reused"]["origin"],
        "{unchanged}"
    );
    f.write(
        "fastgate.toml",
        &CONFIG.replace("reads = [", "reads = [\"apps/*/VERSION\", "),
    );
    f.run("one");
    f.assert_reused();
    f.write("apps/fastgate/VERSION", "0.1.2");
    let before = f.count();
    let changed = f.run("one");
    assert_eq!(f.count(), before + 1);
    assert_eq!(
        changed["targets"][0]["cache"]["changed"],
        serde_json::json!(["declared inputs"]),
        "{changed}"
    );
}

const CONFIG: &str = r#"
[share]
cpu = "1"
memory = "512MiB"

[target.t]
runner = "command"
command = ["./reporter"]
junit = true
threads = 1
cache-inputs = "declared"
path-independent = true
reads = ["fixture.in", "optional.in", "node_modules/.package-lock.json", "db-image.lock", "migrations/**", "package-lock.json"]
env = { VARIANT = 'fixture' }

[target.library]
runner = "command"
selection = "opt-in"
command = ["true"]
owns = ["shared.in"]
reaches = ["t"]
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
