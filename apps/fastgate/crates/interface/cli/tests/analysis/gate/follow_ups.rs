use super::{CONFIG, Sample, code, fifo, fixture, gate, guard_off};
use crate::common::LIGHT_JOBS;
use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::Stdio,
    time::{Duration, Instant},
};

#[test]
fn gate_followup_human_test_failure_names_the_case_and_log() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    fs::write(sample.dir.path().join("verdict.txt"), "fail\n").unwrap();
    let out = sample.run_env(&["gate", "--all"], &[LIGHT_JOBS]);
    let text = String::from_utf8(out.stdout.clone()).unwrap();
    assert_eq!(code(&out), 1, "{text}");
    assert!(text.contains("test: failed"), "{text}");
    assert!(text.contains("failed case app-tests / app-tests"), "{text}");
    let log = text
        .lines()
        .find_map(|line| line.strip_prefix("  log: "))
        .unwrap();
    assert!(Path::new(log).is_file(), "{text}");
}

#[test]
fn gate_followup_admission_names_shared_external_build_and_target_directories() {
    if guard_off() {
        return;
    }
    let sample = Sample::on_disk();
    let outputs = tempfile::tempdir().unwrap();
    let build = outputs.path().join("build");
    let target = outputs.path().join("target");
    fs::create_dir(&build).unwrap();
    fs::create_dir(&target).unwrap();
    fs::write(
        sample.home.path().join("fastgate/fastgate.toml"),
        "[reserve]\ndisk-floor = '1KiB'\n",
    )
    .unwrap();
    let config = format!(
        r#"
[share]
memory = "1GiB"
cpu = "1"

[target.first]
runner = "command"
threads = 1
command = ["/bin/sh", "-ec", 'exec 3< .git/release; touch .git/first-ready; cat <&3']

[target.first.env]
CARGO_BUILD_BUILD_DIR = {build:?}
CARGO_TARGET_DIR = {target:?}

[target.second]
runner = "command"
threads = 1
command = ["/bin/sh", "-ec", 'mkdir -p "$CARGO_BUILD_BUILD_DIR/second" "$CARGO_TARGET_DIR/second"']

[target.second.env]
CARGO_BUILD_BUILD_DIR = {build:?}
CARGO_TARGET_DIR = {target:?}
"#
    );
    fs::write(sample.dir.path().join("fastgate.toml"), config).unwrap();
    let report = observe_second_output_refusal(&sample, &build);
    let test = &report["rungs"][2]["details"];
    assert_eq!(report["rungs"][2]["status"], "could-not-run", "{report}");
    assert!(
        test["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|diagnostic| {
                let cause = diagnostic["cause"].as_str().unwrap_or_default();
                cause.contains("disk space for ") && cause.contains(build.to_str().unwrap())
            }),
        "{report}"
    );
    assert!(!target.join("second").exists(), "{report}");
}

fn observe_second_output_refusal(sample: &Sample, build: &Path) -> Value {
    let git = sample.dir.path().join(".git");
    let release = git.join("release");
    fifo(&release);
    let barrier = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&release)
        .unwrap();
    let mut child = sample
        .command()
        .args(["gate", "--all", "--json"])
        .env(LIGHT_JOBS.0, LIGHT_JOBS.1)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let ready = git.join("first-ready");
    let deadline = Instant::now() + Duration::from_secs(30);
    while !ready.is_file() {
        assert!(child.try_wait().unwrap().is_none() && Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
    // Both jobs name this directory. The first job still holds the only test thread.
    fs::remove_dir(build).unwrap();
    std::os::unix::fs::symlink(build, build).unwrap();
    drop(barrier);
    let out = child.wait_with_output().unwrap();
    let doc = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(code(&out), 3, "{doc}");
    doc
}

#[test]
fn fresh_gate_insights_are_structured_and_schema_checked() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let mut config = CONFIG.to_owned();
    config.push_str(
        r#"
[target.noisy]
runner = "command"
cache-inputs = "declared"
command = ["/bin/cat", "noise.txt"]
owns = ["noise.txt"]
"#,
    );
    fs::write(sample.dir.path().join("fastgate.toml"), config).unwrap();
    fs::write(
        sample.dir.path().join("noise.txt"),
        "output from the test\n".repeat(60_000),
    )
    .unwrap();
    let doc = gate(&sample, &["--all"], 0);
    assert!(
        doc["insights"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| { item["code"] == "FG6916" && item["target"] == "noisy" }),
        "{doc}"
    );
    let (schema, out) = sample.json(&["schema", "gate"]);
    assert_eq!(code(&out), 0);
    jsonschema::validate(&schema["schema"], &doc).unwrap();
}
