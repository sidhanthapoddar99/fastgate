//! How a target's work ends: work that had to be killed is never green, output that is not UTF-8
//! never cuts a child off, a signal stops every process of the run, and the guard's swap limit
//! holds for every scope in the run, a wrapper's own included.
//!
//! Each case runs with the guard on, when this machine has one, and off, because each mode finds
//! and kills a tree its own way.

mod common;

use common::{Sample, code};
use serde_json::Value;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// The guard settings to try on this machine.
fn guards() -> Vec<&'static str> {
    if common::guard_off() {
        vec!["off"]
    } else {
        vec!["required", "off"]
    }
}

/// Runs one command target whose shell script is `script`, and returns its document, exit code and
/// time.
fn run(s: &Sample, script: &str, guard: &str) -> (Value, i32, Duration) {
    let path = s.dir.path().join("end.toml");
    let text = format!(
        "[target.e]\nrunner = \"command\"\ncommand = [\"sh\", \"-c\", \"{}\"]\nbudget = \"1m\"\n",
        script.replace('\\', "\\\\").replace('"', "\\\"")
    );
    std::fs::write(&path, text).expect("write");
    let started = Instant::now();
    let out = s.run_env(
        &["run", "--config", path.to_str().expect("UTF-8"), "--json"],
        &[("FASTGATE_GUARD", guard)],
    );
    let doc = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
    (doc, code(&out), started.elapsed())
}

fn alive(pid: i32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|s| {
        s.rsplit(')')
            .next()
            .is_some_and(|r| !r.trim_start().starts_with('Z'))
    })
}

fn read_pid(path: &std::path::Path) -> i32 {
    std::fs::read_to_string(path)
        .expect("the pid file")
        .trim()
        .parse()
        .expect("a pid")
}

#[test]
fn output_that_is_not_utf8_is_shown_and_never_cuts_the_child_off() {
    let s = Sample::new();
    for guard in guards() {
        let script = "printf 'ok\\n\\377\\376 bad\\n'; i=0; while [ $i -lt 2000 ]; do echo after; i=$((i+1)); done";
        let (doc, exit, _) = run(&s, script, guard);
        assert_eq!(exit, 0, "guard {guard}: {doc}");
        let log = std::fs::read_to_string(doc["targets"][0]["log"].as_str().expect("a log"))
            .expect("the log");
        assert!(log.contains("\u{fffd}\u{fffd} bad"), "guard {guard}: {log}");
        assert_eq!(
            log.lines().filter(|l| *l == "after").count(),
            2000,
            "guard {guard}"
        );
    }
}

#[test]
fn a_process_left_running_after_the_command_is_killed_and_never_green() {
    let s = Sample::new();
    for guard in guards() {
        let pid_file = s.dir.path().join(format!("left-{guard}"));
        let script = format!(
            "sleep 300 </dev/null >/dev/null 2>&1 & echo $! > {}; echo done",
            pid_file.display()
        );
        let (doc, exit, took) = run(&s, &script, guard);
        assert_eq!(exit, 3, "guard {guard}: {doc}");
        assert!(doc.to_string().contains("FG6027"), "guard {guard}: {doc}");
        assert!(
            took < Duration::from_secs(40),
            "guard {guard}: took {took:?}"
        );
        assert!(
            !alive(read_pid(&pid_file)),
            "guard {guard}: the leftover still runs"
        );
    }
}

#[test]
fn a_process_holding_the_output_open_is_killed_after_the_grace() {
    let s = Sample::new();
    for guard in guards() {
        let pid_file = s.dir.path().join(format!("held-{guard}"));
        // The background process keeps stderr, the pipe fast-gate reads, open.
        let script = format!(
            "sleep 300 </dev/null >/dev/null & echo $! > {}; echo done",
            pid_file.display()
        );
        let (doc, exit, took) = run(&s, &script, guard);
        assert_eq!(exit, 3, "guard {guard}: {doc}");
        assert!(
            took < Duration::from_secs(40),
            "guard {guard}: took {took:?}"
        );
        assert!(
            !alive(read_pid(&pid_file)),
            "guard {guard}: the holder still runs"
        );
    }
}

#[test]
fn a_signal_stops_every_process_of_the_run_and_exits_130() {
    let s = Sample::new();
    for guard in guards() {
        let pid_file = s.dir.path().join(format!("sig-{guard}"));
        let path = s.dir.path().join("sig.toml");
        let script = format!("sleep 300 & echo $! > {}; wait", pid_file.display());
        let text = format!(
            "[target.e]\nrunner = \"command\"\ncommand = [\"sh\", \"-c\", \"{script}\"]\nbudget = \"10m\"\n"
        );
        std::fs::write(&path, text).expect("write");
        let fastgate = s.home.path().join("fastgate");
        let mut child = Command::new(env!("CARGO_BIN_EXE_fast-gate"))
            .args(["run", "--config", path.to_str().expect("UTF-8")])
            .current_dir(s.dir.path())
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", s.home.path())
            .envs(
                ["XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS"]
                    .into_iter()
                    .filter_map(|k| std::env::var_os(k).map(|v| (k, v))),
            )
            .env("FASTGATE_HOME", &fastgate)
            .env("FASTGATE_GUARD", guard)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("starts");
        let started = Instant::now();
        let written = || std::fs::read_to_string(&pid_file).is_ok_and(|t| t.ends_with('\n'));
        while !written() && started.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let pid = read_pid(&pid_file);
        Command::new("kill")
            .args(["-INT", &child.id().to_string()])
            .status()
            .expect("kill runs");
        let status = child.wait().expect("waits");
        assert_eq!(status.code(), Some(130), "guard {guard}");
        let gone = Instant::now();
        while alive(pid) && gone.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            !alive(pid),
            "guard {guard}: the run's test still runs after the signal"
        );
    }
}

#[test]
fn a_wrappers_own_scope_in_the_targets_slice_has_swap_off() {
    if common::guard_off() {
        return;
    }
    let s = Sample::new();
    // The scope's grandparent is the run's slice, which holds the limit for everything below it.
    let script = "systemd-run --user --scope --quiet --collect --slice=$FASTGATE_SLICE -- sh -c 'p=$(cut -d: -f3 /proc/self/cgroup); test \"$(cat /sys/fs/cgroup$(dirname $(dirname $p))/memory.swap.max)\" = 0'";
    let (doc, exit, _) = run(&s, script, "required");
    assert_eq!(exit, 0, "{doc}");
}
