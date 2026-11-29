//! A caller under a cgroup limit: its run stays under that limit with it, and a limit lowered
//! below a waiting run's ask ends the wait.

use crate::common::{Sample, stderr, stdout};
use crate::*;
use std::process::{Command, Output};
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

    /// `fast-gate args` inside this scope, under `max`, with the sample's environment.
    fn command(&self, s: &Sample, max: &str, args: &[&str]) -> Command {
        let mut cmd = Command::new("systemd-run");
        cmd.args(["--user", "--scope", "--quiet", "--collect"])
            .arg(format!("--unit={}", self.0))
            .args(["-p", &format!("MemoryMax={max}"), "--", "env", "-i"])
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
            .arg(env!("CARGO_BIN_EXE_fast-gate"))
            .args(args)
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
    // Every machine fast-gate is built on has a user systemd; a test that could not run here must
    // not pass.
    let ok = Command::new("systemctl")
        .args(["--user", "is-system-running"])
        .output()
        .is_ok_and(|o| !o.stdout.is_empty());
    assert!(ok, "no user systemd: the cgroup tests cannot run");
}

#[test]
fn a_run_under_a_callers_limit_stays_in_the_callers_cgroup() {
    systemd();
    let s = sample();
    let cap = Capped::new();
    let args = [
        "queue",
        "exec",
        "--edit",
        "--run",
        "c",
        "--memory",
        "8MiB",
        "--",
        "cat",
        "/proc/self/cgroup",
    ];
    let out: Output = cap.command(&s, "2G", &args).output().expect("runs");
    assert!(out.status.success(), "{}", stderr(&out));
    let cgroup = stdout(&out);
    assert!(
        cgroup.contains(&cap.0) && !cgroup.contains("app-fastgate"),
        "the run escaped the caller's limit into a slice of its own: {cgroup}"
    );
    assert!(
        stderr(&out).contains("limits its memory or CPU"),
        "it says why the run is not measured: {}",
        stderr(&out)
    );
}

#[test]
fn a_limit_lowered_below_a_waiting_ask_ends_the_wait() {
    systemd();
    let s = sample();
    let _full = fill(&s);
    let cap = Capped::new();
    let args = [
        "queue",
        "exec",
        "--edit",
        "--run",
        "w",
        "--threads",
        "2",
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
