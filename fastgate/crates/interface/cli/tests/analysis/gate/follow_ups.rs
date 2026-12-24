use super::{CONFIG, Sample, code, fifo, fixture, gate, guard_off};
use crate::common::{LIGHT_JOBS, conforms, stdout};
use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::Stdio,
    time::{Duration, Instant},
};

#[test]
fn a_failed_gate_shows_its_failure_as_run_does_and_last_knows_it() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let last = |args: &[&str]| {
        let words = [&["last"], args].concat();
        let (doc, out) = sample.json(&words);
        assert_eq!(code(&out), 0, "{doc:#}");
        conforms(&sample, &["last"], &doc);
        (doc, stdout(&sample.run(&words)))
    };
    let out = sample.run_env(&["gate", "--all"], &[LIGHT_JOBS]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    let (doc, text) = last(&[]);
    assert_eq!(doc["last"]["report"]["command"], "gate", "{doc:#}");
    let said = stdout(&out);
    let (progress, result) = said.split_once('\n').expect("its first line");
    assert!(progress.starts_with("fastgate gate: 1 target · "), "{said}");
    assert!(text.ends_with(result), "{text}");
    assert!(last(&["--failed"]).0["last"].is_null());

    let command = CONFIG.replace("= pass", "= pass || { echo wrong verdict; exit 1; }");
    crate::common::write_project(sample.dir.path().join("fastgate.toml"), command).unwrap();
    fs::write(sample.dir.path().join("verdict.txt"), "fail\n").unwrap();
    let out = sample.run_env(&["gate", "--all"], &[LIGHT_JOBS]);
    let text = stdout(&out);
    assert_eq!(code(&out), 1, "{text}");
    let run = stdout(&sample.run_env(&["run", "--no-cache"], &[LIGHT_JOBS]));
    let block = |text: &str| {
        let lines = text.lines().skip_while(|line| !line.starts_with('✗'));
        let ends = |line: &&str| !line.starts_with("log: ") && !line.starts_with("check: ");
        lines
            .take_while(ends)
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    assert!(
        block(&text)
            .iter()
            .any(|line| line.contains("wrong verdict")),
        "{text}"
    );
    assert_eq!(block(&text), block(&run), "{text}\n{run}");
    let log = text.lines().find_map(|line| line.strip_prefix("log: "));
    let log = fs::read_to_string(log.unwrap()).unwrap();
    assert!(log.contains("wrong verdict"), "{log}");
    let (doc, said) = last(&["--failed"]);
    assert_eq!(doc["last"]["report"]["command"], "run", "{doc:#}");
    sample.run_env(&["gate", "--all", "--json"], &[LIGHT_JOBS]);
    let (doc, again) = last(&["--failed"]);
    assert_eq!(doc["last"]["report"]["command"], "gate", "{doc:#}");
    assert!(again.contains("wrong verdict"), "{said}\n{again}");
}

#[test]
fn a_gate_that_ran_no_test_says_so_and_how_to_run_one() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let said = || {
        let out = sample.run_env(&["gate"], &[LIGHT_JOBS]);
        assert_eq!(code(&out), 0, "{}", stdout(&out));
        stdout(&out)
    };
    let text = said();
    let name = sample.dir.path().file_name().unwrap().to_str().unwrap();
    let place = format!(" · in {name} (main)\n");
    let last = "fastgate gate passed: nothing changed, so no test ran (exit 0)";
    let last = format!("{last}{place}next: fastgate gate --all ");
    assert!(text.contains(&last), "{text}");
    fs::write(sample.dir.path().join("verdict.txt"), "pass\n\n").unwrap();
    let text = said();
    let last = format!("fastgate gate passed (exit 0){place}");
    assert!(text.ends_with(&last), "{text}");
}

#[test]
fn a_gate_with_no_commit_says_to_commit_first() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    crate::common::git(sample.dir.path(), &["update-ref", "-d", "HEAD"]);
    let (doc, out) = sample.json_env(&["gate"], &[LIGHT_JOBS]);
    assert_eq!(code(&out), 3, "{doc:#}");
    let said = &doc["diagnostics"][0];
    assert!(
        said["cause"].as_str().unwrap().contains("Commit first"),
        "{doc:#}"
    );
    assert_eq!(said["next"], "fastgate gate --all");
    gate(&sample, &["--all"], 0);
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
[machine]
memory = "1GiB"
cpu = "1"

[target.first]
runner = "command"
parallel = false
command = ["/bin/sh", "-ec", 'exec 3< .git/release; touch .git/first-ready; cat <&3']

[target.first.env]
CARGO_BUILD_BUILD_DIR = {build:?}
CARGO_TARGET_DIR = {target:?}

[target.second]
runner = "command"
parallel = false
command = ["/bin/sh", "-ec", 'mkdir -p "$CARGO_BUILD_BUILD_DIR/second" "$CARGO_TARGET_DIR/second"']

[target.second.env]
CARGO_BUILD_BUILD_DIR = {build:?}
CARGO_TARGET_DIR = {target:?}
"#
    );
    crate::common::write_project(sample.dir.path().join("fastgate.toml"), config).unwrap();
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
[boundary.lane-noisy]
paths = ["noise.txt"]
[target.noisy]
runner = "command"
cache-inputs = "declared"
command = ["/bin/cat", "noise.txt"]
boundary = 'lane-noisy'
"#,
    );
    crate::common::write_project(sample.dir.path().join("fastgate.toml"), config).unwrap();
    sample.write("noise.txt", &"output from the test\n".repeat(60_000));
    let doc = gate(&sample, &["--all"], 0);
    assert!(
        doc["insights"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| { item["code"] == "FG6916" && item["target"] == "noisy" }),
        "{doc}"
    );
    conforms(&sample, &["gate"], &doc);
}
