//! Wait for the session command's first milestone while owning its starter.

use fastgate_db::test_fixture::{STARTUP_PREFIX, STARTUP_REPORT_ENV};
use rustix::process::{Pid, Signal, kill_process_group};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

// The broker can spend 90 s on PostgreSQL readiness alone, after Docker admission and start.
const STARTUP_LIMIT: Duration = Duration::from_secs(180);
const INTERRUPT_GRACE: Duration = Duration::from_secs(15);
const POLL: Duration = Duration::from_millis(25);

pub(super) struct Starter {
    pub(super) child: Child,
    stderr: tempfile::NamedTempFile,
}

impl Starter {
    pub(super) fn spawn(command: &mut Command, root: &Path) -> Self {
        let stderr = tempfile::NamedTempFile::new_in(root).expect("fixture stderr log");
        let child = command
            .env(STARTUP_REPORT_ENV, "1")
            .process_group(0)
            .stdout(Stdio::null())
            .stderr(stderr.reopen().expect("open fixture stderr log"))
            .spawn()
            .expect("could not run the database fixture starter");
        Self { child, stderr }
    }

    pub(super) fn wait_for(&mut self, marker: &Path, milestone: &str) {
        let deadline = Instant::now() + STARTUP_LIMIT;
        loop {
            if let Some(status) = self.child.try_wait().expect("database starter status") {
                self.could_not_start(milestone, &format!("the starter exited with {status}"));
            }
            if marker.is_file() {
                return;
            }
            if Instant::now() >= deadline {
                self.could_not_start(
                    milestone,
                    &format!(
                        "the starter was still running after {} s",
                        STARTUP_LIMIT.as_secs()
                    ),
                );
            }
            std::thread::sleep(POLL);
        }
    }

    fn could_not_start(&self, milestone: &str, reason: &str) -> ! {
        let log = std::fs::read(self.stderr.path()).expect("read fixture stderr log");
        let log = String::from_utf8_lossy(&log);
        let stage = log
            .lines()
            .rev()
            .find_map(|line| line.strip_prefix(STARTUP_PREFIX))
            .unwrap_or("waiting for the broker's first startup report");
        panic!(
            "could not run the database fixture: {reason} while waiting for {milestone}; last startup stage: {stage}\n{log}"
        );
    }

    pub(super) fn finish(mut self) -> Output {
        let status = self.child.wait().expect("wait for the database fixture");
        Output {
            status,
            stdout: Vec::new(),
            stderr: std::fs::read(self.stderr.path()).expect("read fixture stderr log"),
        }
    }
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
