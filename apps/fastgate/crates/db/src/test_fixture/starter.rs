//! Wait for the session command's first milestone while owning its starter.

use super::{STARTUP_PREFIX, STARTUP_REPORT_ENV};
use rustix::process::{Pid, Signal, kill_process_group};
use std::fs::{self, OpenOptions};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

// The broker can spend 90 s on PostgreSQL readiness alone, after Docker admission and start.
const WAIT_LIMIT: Duration = Duration::from_secs(180);
const INTERRUPT_GRACE: Duration = Duration::from_secs(15);
const POLL: Duration = Duration::from_millis(25);

pub struct Starter {
    pub child: Child,
    stderr: PathBuf,
}

impl Starter {
    pub fn spawn(command: &mut Command, root: &Path) -> Self {
        let token = crate::wire::random_hex(8).expect("fixture log name");
        let stderr = root.join(format!("starter-{token}.stderr"));
        let log = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&stderr)
            .expect("open fixture stderr log");
        let child = command
            .env(STARTUP_REPORT_ENV, "1")
            .process_group(0)
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .expect("could not run the database fixture starter");
        Self { child, stderr }
    }

    pub fn wait_for(&mut self, marker: &Path, milestone: &str) {
        self.wait_for_state(milestone, || marker.is_file().then_some(()));
    }

    pub fn wait_for_state<T>(
        &mut self,
        milestone: &str,
        mut observe: impl FnMut() -> Option<T>,
    ) -> T {
        let child = &mut self.child;
        let log = &self.stderr;
        wait_until(
            || {
                if let Some(status) = child.try_wait().expect("database starter status") {
                    let why = format!("The starter exited with {status}.");
                    panic!("{}", failure(log, milestone, &why));
                }
                observe()
            },
            || failure(log, milestone, "The starter was still running."),
        )
    }

    pub fn finish(mut self) -> Output {
        let status = self.child.wait().expect("wait for the database fixture");
        Output {
            status,
            stdout: Vec::new(),
            stderr: fs::read(&self.stderr).expect("read fixture stderr log"),
        }
    }
}

/// Observe a named state under one hang limit. The observation provides any evidence it needs.
pub fn wait_until<T>(
    mut observe: impl FnMut() -> Option<T>,
    stalled: impl FnOnce() -> String,
) -> T {
    let deadline = Instant::now() + WAIT_LIMIT;
    loop {
        if let Some(value) = observe() {
            return value;
        }
        if Instant::now() >= deadline {
            panic!("{} Hang limit was {} s.", stalled(), WAIT_LIMIT.as_secs());
        }
        std::thread::sleep(POLL);
    }
}

fn failure(path: &Path, milestone: &str, reason: &str) -> String {
    let log = fs::read(path).expect("read fixture stderr log");
    let log = String::from_utf8_lossy(&log);
    let stage = log
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix(STARTUP_PREFIX))
        .unwrap_or("waiting for the broker's first startup report");
    format!(
        "could not run the database fixture while waiting for {milestone}. {reason} Last startup stage was {stage}.\n{log}"
    )
}

impl Drop for Starter {
    fn drop(&mut self) {
        if self.child.try_wait().is_ok_and(|status| status.is_some()) {
            return;
        }
        // Fastgate handles SIGINT by retiring its queue scope. Before admission, Docker CLI
        // children are in the starter's own process group and receive the same interrupt.
        let group = Pid::from_child(&self.child);
        let _ = kill_process_group(group, Signal::INT);
        let deadline = Instant::now() + INTERRUPT_GRACE;
        while Instant::now() < deadline {
            if self.child.try_wait().is_ok_and(|status| status.is_some()) {
                return;
            }
            std::thread::sleep(POLL);
        }
        // The unreaped starter still reserves this private group's ID.
        let _ = kill_process_group(group, Signal::KILL);
        let _ = self.child.wait();
    }
}
