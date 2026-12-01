use super::{LIGHT_JOBS, Sample, code, fixture, fs, records, stdout, verify_stream};
use crate::common::{self, interrupt};
use rustix::process::{Pid, PidfdFlags, Signal, pidfd_open, pidfd_send_signal};
use serde_json::Value;
use std::{
    process::Stdio,
    time::{Duration, Instant},
};

#[test]
fn a_red_build_points_to_the_failed_targets_build_log() {
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::write(
        root.join("fast-gate.toml"),
        "[target.rust]\nrunner = 'rust'\nmanifest = 'Cargo.toml'\n",
    )
    .unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = 'event-fixture'\nversion = '0.1.0'\nedition = '2024'\n",
    )
    .unwrap();
    fixture::lock(root, "event-fixture");
    fs::create_dir(root.join("src")).unwrap();
    fs::write(
        root.join("src/lib.rs"),
        "compile_error!(\"fixture compiler failure\");\n",
    )
    .unwrap();
    let out = fixture::run(
        root,
        &sample.home.path().join("fastgate"),
        &["run", "rust", "--events"],
        &[LIGHT_JOBS],
    );
    let stream = records(&out);
    let terminal = verify_stream(&sample, &stream);
    assert_eq!(code(&out), 1, "{terminal}");
    assert_eq!(terminal["verdict"]["state"], "red", "{terminal}");
    assert!(terminal["verdict"]["first_failure"].is_null(), "{terminal}");
    let log = terminal["targets"][0]["log"].as_str().expect("build log");
    assert_eq!(
        terminal["next_action"],
        serde_json::json!({"kind": "fix", "location": log})
    );
    assert!(
        fs::read_to_string(log)
            .expect("retained build output")
            .contains("fixture compiler failure")
    );
}

#[test]
fn an_interrupted_guarded_run_emits_one_terminal_summary() {
    if common::guard_off() {
        return;
    }
    let sample = crate::queue::sample();
    hold_target(&sample);
    let out = interrupt::interrupt_when_ready(
        sample
            .command()
            .args(["run", "t", "--events"])
            .stderr(Stdio::piped()),
        &sample.dir.path().join("workload-ready"),
    );
    assert_eq!(code(&out), 130, "{}", stdout(&out));
    assert_interrupted(verify_stream(&sample, &records(&out)));
}

#[test]
fn the_unguarded_foreground_inside_an_enclosing_lease_finishes_its_stream() {
    let sample = crate::queue::sample();
    hold_target(&sample);
    let mut child = sample.command().args([
        "queue", "exec", "--edit", "--threads", "1", "--memory", "256MiB", "--",
        "sh", "-ec", r#"printf "%s\n" "$$" > inner.pid; FASTGATE_GUARD=off exec "$1" run t --events > stream.jsonl"#,
        "fixture", env!("CARGO_BIN_EXE_fast-gate"),
    ]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().expect("enclosing lease");
    let root = sample.dir.path();
    let deadline = Instant::now() + Duration::from_secs(30);
    while !root.join("workload-ready").is_file() {
        if child.try_wait().expect("queue status").is_some() {
            let out = child.wait_with_output().unwrap();
            panic!(
                "enclosing lease ended before the workload started: {}\n{}",
                stdout(&out),
                common::stderr(&out)
            );
        }
        assert!(
            Instant::now() < deadline,
            "the unguarded target did not start"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let inner = fs::read_to_string(root.join("inner.pid")).unwrap();
    let pid = Pid::from_raw(inner.trim().parse().unwrap()).unwrap();
    let pin = pidfd_open(pid, PidfdFlags::empty()).expect("the foreground still owns the workload");
    pidfd_send_signal(pin, Signal::INT).expect("interrupt only the unguarded foreground");
    let out = child
        .wait_with_output()
        .expect("the enclosing lease retired");
    let stream = fs::read_to_string(root.join("stream.jsonl")).unwrap();
    let records = stream
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect::<Vec<Value>>();
    let report = verify_stream(&sample, &records);
    assert_interrupted(report);
    assert_eq!(report["diagnostics"][0]["code"], "FG6027", "{report}");
    assert!(
        report["verdict"]["reason"]
            .as_str()
            .unwrap()
            .starts_with("the run was interrupted"),
        "{report}\n{}",
        common::stderr(&out),
    );
}

pub(super) fn hold_target(sample: &Sample) {
    fs::write(
        sample.dir.path().join("fast-gate.toml"),
        r#"
[target.t]
runner = "command"
timeout = "30s"
command = ["sh", "-ec", "printf '%s\\n' \"$$\" > workload-ready; exec sleep 25"]
"#,
    )
    .unwrap();
}

fn assert_interrupted(report: &Value) {
    assert_eq!(report["exit_code"], 130, "{report}");
    assert_eq!(report["verdict"]["state"], "could_not_run", "{report}");
    assert_eq!(report["ok"], false, "{report}");
}
