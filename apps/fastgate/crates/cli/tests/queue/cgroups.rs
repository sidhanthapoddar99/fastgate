//! A caller under a cgroup limit: its run's slice is capped at the run's own grant, and a limit
//! lowered below a waiting run's ask ends the wait.

mod reclaim;

use super::*;
use crate::common::{Sample, stderr};
use std::os::unix::fs::PermissionsExt;
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

/// A transient user scope with a memory limit, stopped on drop.
struct Capped(String);

impl Capped {
    fn new() -> Self {
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        Self(format!("fgtest-cap-{}-{n}.scope", std::process::id()))
    }

    /// `fastgate args` inside this scope, under `max`, with the sample's environment.
    fn command(&self, s: &Sample, max: &str, args: &[&str]) -> Command {
        self.with_env(s, max, args, &[])
    }

    fn with_env(&self, s: &Sample, max: &str, args: &[&str], env: &[(&str, &str)]) -> Command {
        let mut cmd = self.payload(s, max, env, &[]);
        cmd.arg(env!("CARGO_BIN_EXE_fastgate")).args(args);
        cmd
    }

    fn payload(&self, s: &Sample, max: &str, env: &[(&str, &str)], properties: &[&str]) -> Command {
        let mut cmd = Command::new("systemd-run");
        cmd.args([
            "--user",
            "--scope",
            "--quiet",
            "--collect",
            "--expand-environment=no",
        ])
        .arg(format!("--unit={}", self.0))
        .arg(format!("--property=MemoryMax={max}"))
        .args(
            properties
                .iter()
                .map(|property| format!("--property={property}")),
        )
        .args(["--", "env", "-i"])
        .arg(format!(
            "PATH={}",
            std::env::var("PATH").unwrap_or_default()
        ))
        .arg(format!("HOME={}", s.home.path().display()))
        .arg(format!(
            "FASTGATE_HOME={}",
            s.home.path().join("fastgate").display()
        ))
        .arg(format!("XDG_RUNTIME_DIR={}", s.runtime().display()))
        .arg("FASTGATE_PRIVATE_QUEUE=1")
        .args(env.iter().map(|(key, value)| format!("{key}={value}")))
        .current_dir(s.dir.path());
        cmd
    }

    fn set(&self, max: &str) {
        let ok = Command::new("systemctl")
            .args(["--user", "set-property", "--runtime", &self.0])
            .arg(format!("MemoryMax={max}"))
            .status()
            .expect("systemctl runs");
        assert!(ok.success(), "the scope's limit changes");
    }
}

impl Drop for Capped {
    fn drop(&mut self) {
        let _ = Command::new("systemctl")
            .args(["--user", "stop", &self.0])
            .output();
    }
}

fn systemd() {
    // Every machine fastgate is built on has a user systemd; a test that could not run here must
    // not pass.
    let ok = Command::new("systemctl")
        .args(["--user", "is-system-running"])
        .output()
        .is_ok_and(|o| !o.stdout.is_empty());
    assert!(ok, "no user systemd: the cgroup tests cannot run");
}

#[test]
fn a_run_under_a_callers_limit_gets_a_slice_capped_at_its_own_grant() {
    systemd();
    let s = sample();
    let cap = Capped::new();
    let line = format!("{OWNED_EXEC_SCOPE}\nprintf '%s\\n' \"$own\"; cat \"$group/memory.max\"");
    let args = [
        "queue", "exec", "--json", "--edit", "--run", "c", "--memory", "256MiB", "--", "sh", "-c",
        &line,
    ];
    let out: Output = cap.command(&s, "2G", &args).output().expect("runs");
    assert!(
        out.status.success(),
        "{}{}",
        crate::common::stdout(&out),
        stderr(&out)
    );
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("one JSON document");
    let log = doc["exec"]["output"].as_str().expect("the log's path");
    let text = std::fs::read_to_string(log).expect("the log");
    let lines: Vec<&str> = text.lines().collect();
    assert!(
        !lines[0].contains(&cap.0),
        "the run has a slice of its own: {text}"
    );
    assert_eq!(
        lines[1],
        (256u64 << 20).to_string(),
        "its slice enforces the grant across all its scopes"
    );
    assert!(
        doc["exec"]["measured"]["peak"].is_u64(),
        "the run was measured: {doc}"
    );
}

#[test]
fn an_impossible_exec_names_the_settings_and_never_enters_the_queue() {
    systemd();
    let s = Sample::new();
    let args = [
        "queue",
        "exec",
        "--json",
        "--run",
        "impossible",
        "--memory",
        "9GiB",
        "--",
        "touch",
        "ran",
    ];
    let out = Capped::new()
        .command(&s, "8G", &args)
        .output()
        .expect("runs");
    let doc: Value = serde_json::from_slice(&out.stdout).expect("one JSON document");
    assert_eq!(code(&out), 2, "{doc}");
    let diagnostic = &doc["diagnostics"][0];
    assert_eq!(diagnostic["code"], "FG8006", "{doc}");
    let cause = diagnostic["cause"].as_str().expect("cause");
    assert!(
        cause.contains("needs 9.0 GiB") && cause.contains("at most 8.0 GiB"),
        "{doc}"
    );
    let notes = diagnostic["notes"].to_string();
    assert!(
        notes.contains("--memory") && notes.contains("--threads"),
        "{doc}"
    );
    let status = queue(&s);
    assert_eq!(status["waiting"], serde_json::json!([]), "{status}");
    assert!(!s.dir.path().join("ran").exists());
}

#[test]
fn a_limit_lowered_below_a_waiting_ask_ends_the_wait() {
    systemd();
    let s = sample();
    let _full = fill(&s);
    let cap = Capped::new();
    let width = waiter_width();
    let args = [
        "queue",
        "exec",
        "--edit",
        "--run",
        "w",
        "--threads",
        &width,
        "--memory",
        "2GiB",
        "--",
        "true",
    ];
    let mut waiter = cap.command(&s, "4G", &args);
    waiter
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped());
    let mut child = waiter.spawn().expect("starts");
    settles(&s, 1, 1);
    cap.set("1G");
    let end = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = child.try_wait().expect("waits") {
            break status;
        }
        if Instant::now() >= end {
            let _ = child.kill();
            panic!("the run still waits for room it can never have");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let mut err = String::new();
    std::io::Read::read_to_string(&mut child.stderr.take().expect("stderr"), &mut err)
        .expect("reads");
    assert!(!status.success());
    assert!(err.contains("FG8006"), "{err}");
}

/// Both the CLI starter and the wrapper are owned until the early-launch check ends.
struct PendingCap {
    gate: held::Gate,
    child: Option<Child>,
}

impl Drop for PendingCap {
    fn drop(&mut self) {
        self.gate.stop();
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[test]
fn a_run_cap_is_installed_even_if_the_caller_first_gets_a_limit_during_startup() {
    systemd();
    let s = sample();
    let cap = Capped::new();
    let shim = s.dir.path().join("systemd-run");
    // Hold the real launcher before systemd can start it. Closing the test's socket without
    // the authorization line exits the wrapper without starting a scope.
    std::fs::write(
        &shim,
        format!(
            r#"#!/bin/bash
for arg in "$@"; do
    case "$arg" in
        '--description=fast-gate launch late-limit+'*.ack)
            {}
            break ;;
    esac
done
PATH="$FG_REAL_PATH" exec systemd-run "$@"
"#,
            held::barrier_script()
        ),
    )
    .expect("launcher barrier");
    std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o700))
        .expect("executable shim");
    let real = std::env::var("PATH").expect("PATH");
    let path = format!("{}:{real}", s.dir.path().display());
    let args = [
        "queue",
        "exec",
        "--json",
        "--edit",
        "--run",
        "late-limit",
        "--memory",
        "256MiB",
        "--",
        "sh",
        "-c",
        r#"d=/sys/fs/cgroup$(cut -d: -f3 /proc/self/cgroup); cat "${d%/*}/memory.max""#,
    ];
    let (gate, input) = held::Gate::new();
    let child = cap
        .with_env(
            &s,
            "infinity",
            &args,
            &[("PATH", &path), ("FG_REAL_PATH", &real)],
        )
        .stdin(input)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("runs");
    let mut pending = PendingCap {
        gate,
        child: Some(child),
    };
    pending.gate.ready();
    cap.set("2G");
    pending.gate.send(b"limit-set\n");
    let out = pending
        .child
        .take()
        .expect("starter")
        .wait_with_output()
        .expect("finished");
    assert!(out.status.success(), "{}", stderr(&out));
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("JSON");
    let log = doc["exec"]["output"].as_str().expect("log");
    assert_eq!(
        std::fs::read_to_string(log).expect("cap").trim(),
        "268435456"
    );
}

#[test]
fn a_whole_group_kill_cannot_be_hidden_by_a_wrapper() {
    systemd();
    let s = sample();
    let wrapper = OWNED_EXEC_SCOPE.to_owned()
        + r#"
launcher_scope=$own
status=0
systemd-run --user --scope --quiet --collect --expand-environment=no --slice="${group##*/}" -- sh -ec '
    own=/sys/fs/cgroup$(cut -d: -f3 /proc/self/cgroup)
    test "${own%/*}" = "$2"
    case "${own##*/}" in *.scope) ;; *) exit 5;; esac
    if [ "$1" = whole ]; then
        test "${3%/*}" = "$2"
        test "$(cat "$3/memory.oom.group")" = 1
        own=$3
    fi
    : > "$1-kill-attempted"
    printf 1 > "$own/cgroup.kill"
' fixture "$1" "$group" "$launcher_scope" || status=$?
if [ "$1" = leaf ]; then test "$status" -eq 137; fi
: > "$1-wrapper-returned-zero"
"#;
    for (mode, expected) in [("leaf", 0), ("whole", 3)] {
        let run = format!("oomd-proof-{mode}");
        let out = s.run(&[
            "queue", "exec", "--edit", "--run", &run, "--memory", "64MiB", "--", "sh", "-ec",
            &wrapper, "fixture", mode,
        ]);
        assert!(
            s.dir
                .path()
                .join(format!("{mode}-kill-attempted"))
                .is_file(),
            "{mode} did not reach the verified cgroup: {}",
            stderr(&out)
        );
        assert_eq!(code(&out), expected, "{mode}: {}", stderr(&out));
        if mode == "whole" {
            assert!(
                stderr(&out).contains("how run oomd-proof-whole ended cannot be told"),
                "{}",
                stderr(&out)
            );
        }
        assert_eq!(
            s.dir
                .path()
                .join(format!("{mode}-wrapper-returned-zero"))
                .is_file(),
            mode == "leaf",
        );
    }
}
