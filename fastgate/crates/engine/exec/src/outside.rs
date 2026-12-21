//! Moves a test that makes the kernel kill a process for memory out of the fastgate run that
//! started it. The run counts every such kill below its own slice, also one a test provokes in a
//! slice nested there, and then cannot judge its target.
//! A test that fills gigabytes goes out too, because the run around it may hold less.

use fastgate_base::env::{
    CASE_LEASE_ENV, LEASE_ENV, MEMORY_ENV, SLICE_ENV, SLOTS_ENV, THREADS_ENV,
};
use std::process::Command;

/// Whether this test ran again outside the run around it, where it passed, so its caller returns.
/// `false` when no fastgate run started this one case: the caller then is the test.
#[track_caller]
pub fn reran() -> bool {
    let one_case = std::env::args().any(|arg| arg == "--exact");
    if !cfg!(target_os = "linux") || !one_case || std::env::var_os(CASE_LEASE_ENV).is_none() {
        return false;
    }
    // The run reads this case's verdict from the log file, which only this process may write.
    let mut words: Vec<_> = std::env::args_os().collect();
    if let Some(at) = words.iter().position(|word| word == "--logfile") {
        words.drain(at..words.len().min(at + 2));
    }
    // The scope joins the user manager's own slice, and this process's group, which the run ends.
    let mut again = Command::new("systemd-run");
    again
        .args(["--user", "--scope", "--quiet", "--collect"])
        .args(["--expand-environment=no", "-p", "RuntimeMaxSec=120s", "--"])
        .args(words);
    for name in [
        CASE_LEASE_ENV,
        LEASE_ENV,
        MEMORY_ENV,
        SLICE_ENV,
        SLOTS_ENV,
        THREADS_ENV,
    ] {
        again.env_remove(name);
    }
    let output = again.output().expect("systemd-run starts");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed;"),
        "outside the run: {}\n{stdout}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    true
}
