use crate::common::{LIGHT_JOBS, Sample, code, fixture, git, stdout};
use serde_json::Value;
use std::fs;

#[test]
fn a_native_rust_case_does_not_inherit_landing_routing() {
    run_with_landing_environment("rust");
}

#[test]
fn a_command_test_does_not_inherit_landing_routing() {
    run_with_landing_environment("wrapper");
}

#[test]
fn an_ordinary_run_keeps_the_targets_configured_environment() {
    let sample = Sample::without_repo(
        r#"[target.wrapper]
runner = "command"
command = ["bash", "-ec", "test \"$FG_LANDING_QUEUE\" = fixture && test \"$CTL_MERGE\" = 0"]

[target.wrapper.env]
FG_LANDING_QUEUE = "fixture"
"#,
    );
    let (doc, output) = sample.json_env(&["run", "wrapper"], &[("CTL_MERGE", "0")]);
    assert_eq!(code(&output), 0, "{doc:#}");
    assert_eq!(doc["cases"]["passed"], 1, "{doc:#}");
}

fn run_with_landing_environment(target: &str) {
    let sample = sample();
    let root = sample.dir.path();
    let base = fastgate_git::Repo::open(root)
        .unwrap()
        .head()
        .unwrap()
        .unwrap();
    let env = [
        ("CTL_MERGE", "1"),
        ("GATE_NATIVE", "1"),
        ("FASTGATE_SEED_BUILDS", "0"),
        ("FG_LANDING_QUEUE", "landing"),
        ("FG_LANDING_TIMINGS", "1"),
        ("FG_LANDING_IDLE", "1"),
        ("FG_LANDING_PRESUBMIT_BASE", base.as_str()),
        ("FG_LANDING_PRESUBMIT_ROOT", root.to_str().unwrap()),
        ("FG_LANDING_POSTSUBMIT_REPORT", "report.json"),
        ("PAYLOAD_INPUT", "present"),
        (LIGHT_JOBS.0, "1024"),
    ];
    let output = fixture::run(
        root,
        &sample.home.path().join("fastgate"),
        &["run", "--no-cache", target, "--json"],
        &env,
    );
    assert_eq!(code(&output), 0, "{}", stdout(&output));
    let doc: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(doc["cases"]["passed"], 1, "{doc:#}");
}

fn sample() -> Sample {
    let sample = Sample::in_target_dir();
    let root = sample.dir.path();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\n\n[package]\nname = 'landing-env'\nversion = '0.1.0'\nedition = '2024'\n",
    )
    .unwrap();
    fixture::lock(root, "landing-env");
    fs::write(root.join("src/lib.rs"), RUST_CASES).unwrap();
    fs::write(root.join("wrapper.sh"), WRAPPER).unwrap();
    fs::write(root.join("fastgate.toml"), CONFIG).unwrap();
    fs::write(
        root.join("smoke.cases"),
        "landing-env reads_only_payload_environment\n",
    )
    .unwrap();
    git(root, &["add", "-A"]);
    git(
        root,
        &["commit", "-qm", "configure landing environment test"],
    );
    sample
}

const CONFIG: &str = r#"
[defaults]
rust-runner = "fastgate"

[target.rust]
runner = "rust"
threads = 1

[target.rust.presubmit]
smoke = "smoke.cases"
mode = "changed-members"

[target.rust.env]
CARGO_TARGET_DIR = "target"

[target.wrapper]
runner = "command"
command = ["bash", "wrapper.sh"]

[target.wrapper.env]
FG_LANDING_QUEUE = "fixture override"
"#;

const RUST_CASES: &str = r#"
#[test]
fn reads_only_payload_environment() {
    for name in ["CTL_MERGE", "FG_LANDING_QUEUE", "FG_LANDING_TIMINGS", "FG_LANDING_IDLE",
                 "FG_LANDING_PRESUBMIT_BASE", "FG_LANDING_PRESUBMIT_ROOT"] {
        assert!(std::env::var_os(name).is_none(), "{name} reached the Rust case");
    }
    assert_eq!(std::env::var("PAYLOAD_INPUT").as_deref(), Ok("present"));
    assert_eq!(std::env::var("FG_LANDING_POSTSUBMIT_REPORT").as_deref(), Ok("report.json"));
}

#[test]
fn excluded_by_presubmit() {
    panic!("the runner lost the presubmit filter");
}
"#;

const WRAPPER: &str = r#"
set -euo pipefail
for name in CTL_MERGE FG_LANDING_QUEUE FG_LANDING_TIMINGS FG_LANDING_IDLE \
    FG_LANDING_PRESUBMIT_BASE FG_LANDING_PRESUBMIT_ROOT; do
  if [[ -v $name ]]; then
    printf '%s reached the wrapper\n' "$name" >&2
    exit 1
  fi
done
[[ $PAYLOAD_INPUT == present ]]
[[ $FG_LANDING_POSTSUBMIT_REPORT == report.json ]]
"#;
