//! Plant changes through the real run command and count actual producer executions.

use crate::common::{LIGHT_JOBS, Sample, code, stdout};
use serde_json::Value;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Output, Stdio},
    time::{Duration, Instant},
};

struct Fixture(Sample);

impl Fixture {
    fn new() -> Self {
        let fixture = Self(Sample::new());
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
        self.0.dir.path()
    }

    fn write(&self, name: &str, text: &str) {
        let path = self.root().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn tool(&self, version: &str) {
        self.write("reporter", &REPORTER.replace("FIXTURE_VERSION", version));
        fs::set_permissions(
            self.root().join("reporter"),
            fs::Permissions::from_mode(0o700),
        )
        .unwrap();
    }

    fn run(&self, variant: &str) -> Value {
        let output = self.0.run_env(
            &["run", "--json", "t"],
            &[LIGHT_JOBS, ("FG_VERDICT_FIXTURE", variant)],
        );
        passed(output)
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
fn a_changed_allowlisted_environment_value_runs_fresh() {
    let f = Fixture::new();
    f.prime();
    f.run("two");
    assert_eq!(f.count(), 2);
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
    f.write("db-image.lock", "postgres@sha256:after");
    f.run("one");
    assert_eq!(f.count(), 2);
    f.write("migrations/001.sql", "select 2;");
    f.run("one");
    assert_eq!(f.count(), 3);
}

#[test]
fn a_change_during_the_run_cannot_supply_the_next_pass() {
    let f = Fixture::new();
    f.write(".git/hold", "");
    let mut child =
        f.0.command()
            .env(LIGHT_JOBS.0, LIGHT_JOBS.1)
            .env("FG_VERDICT_FIXTURE", "one")
            .args(["run", "--json", "t"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    while !f.root().join(".git/ready").is_file() {
        assert!(child.try_wait().unwrap().is_none() && Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    f.write("fixture.in", "changed during run");
    f.write(".git/release", "");
    passed(child.wait_with_output().unwrap());
    f.run("one");
    assert_eq!(f.count(), 2);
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
env = { VARIANT = '${FG_VERDICT_FIXTURE:-one}' }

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
printf '%s\n' "$VARIANT" >> .git/executions
cat fixture.in shared.in db-image.lock migrations/001.sql package-lock.json >/dev/null
if [ -f optional.in ]; then cat optional.in >/dev/null; fi
if [ -f node_modules/.package-lock.json ]; then cat node_modules/.package-lock.json >/dev/null; fi
if [ -f .git/hold ]; then
    touch .git/ready
    until [ -f .git/release ]; do sleep 0.02; done
fi
printf '%s\n' '<testsuite name="fixture"><testcase name="fixture" time="0"><properties><property name="fastgate.retries" value="0"/></properties></testcase></testsuite>' > "$FASTGATE_JUNIT"
"#;
