//! Wait for the session command's first milestone while owning its starter.

use super::{STARTUP_PREFIX, STARTUP_REPORT_ENV};
use fastgate_queue::machine::procs;
use rustix::fd::{AsFd, OwnedFd};
use rustix::io::Errno;
use rustix::process::{
    Pid, PidfdFlags, Signal, WaitId, WaitIdOptions, WaitIdStatus, kill_process_group, pidfd_open,
    waitid,
};
use std::fs::{self, OpenOptions};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::time::{Duration, Instant};

// The broker can spend 90 s on PostgreSQL readiness alone, after Docker admission and start.
pub const WAIT_LIMIT: Duration = Duration::from_secs(180);
const INTERRUPT_GRACE: Duration = Duration::from_secs(15);
const KILL_GRACE: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(25);
const OBSERVE_EXIT: WaitIdOptions = WaitIdOptions::EXITED
    .union(WaitIdOptions::NOHANG)
    .union(WaitIdOptions::NOWAIT);

pub struct Starter {
    pub child: Child,
    pub(super) interrupt_grace: Duration,
    pidfd: OwnedFd,
    stderr: PathBuf,
}

impl Starter {
    pub fn spawn(command: &mut Command, root: &Path) -> Self {
        Self::with_stdout(command, root, Stdio::null())
    }

    /// A command whose result is available only on stdout can leave it in a fixture file.
    pub fn with_stdout(command: &mut Command, root: &Path, stdout: Stdio) -> Self {
        let token = crate::wire::random_hex(8).expect("fixture log name");
        let stderr = root.join(format!("starter-{token}.stderr"));
        let log = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&stderr)
            .expect("open fixture stderr log");
        command
            .env(STARTUP_REPORT_ENV, "1")
            .process_group(0)
            .stdout(stdout)
            .stderr(log);
        let mut child = fastgate_base::launch::spawn(command)
            .expect("could not run the database fixture starter");
        let group = Pid::from_child(&child);
        let pidfd = pidfd_open(group, PidfdFlags::empty()).unwrap_or_else(|e| {
            let _ = kill_process_group(group, Signal::KILL);
            let _ = child.wait();
            panic!(
                "could not run the database fixture because its starter could not be pinned: {e}"
            );
        });
        Self {
            child,
            interrupt_grace: INTERRUPT_GRACE,
            pidfd,
            stderr,
        }
    }

    pub fn wait_for(&mut self, marker: &Path, milestone: &str) {
        self.wait_for_state(milestone, || marker.is_file().then_some(()));
    }

    pub fn wait_for_state<T>(
        &mut self,
        milestone: &str,
        mut observe: impl FnMut() -> Option<T>,
    ) -> T {
        wait_until(
            || {
                if let Some(status) = self.exit_observed().expect("database starter status") {
                    let why = match status.exit_status() {
                        Some(code) => format!("The starter exited with exit status: {code}."),
                        None => format!("The starter was terminated: {status:?}."),
                    };
                    panic!("{}", failure(&self.stderr, milestone, &why));
                }
                observe()
            },
            || failure(&self.stderr, milestone, "The starter was still running."),
        )
    }

    pub fn running(&self) -> bool {
        self.exit_observed()
            .expect("database starter status")
            .is_none()
    }

    pub fn finish(mut self) -> Output {
        wait_until(
            || self.exit_observed().expect("database starter status"),
            || {
                failure(
                    &self.stderr,
                    "the database fixture to exit",
                    "The starter was still running.",
                )
            },
        );
        let status = self
            .reap_group()
            .expect("retire the database fixture process group")
            .expect("the starter has an unreaped exit");
        Output {
            status,
            stdout: Vec::new(),
            stderr: fs::read(&self.stderr).expect("read fixture stderr log"),
        }
    }

    fn exit_observed(&self) -> rustix::io::Result<Option<WaitIdStatus>> {
        loop {
            match waitid(WaitId::PidFd(self.pidfd.as_fd()), OBSERVE_EXIT) {
                Err(Errno::INTR) => continue,
                result => return result,
            }
        }
    }

    fn reap_group(&mut self) -> Result<Option<ExitStatus>, String> {
        match self.exit_observed() {
            Ok(_) => {}
            Err(Errno::CHILD) => return Ok(None),
            Err(e) => {
                return Err(format!(
                    "the database starter's identity could not be verified: {e}"
                ));
            }
        }
        // Keep the leader unreaped so the group ID cannot be reused during retirement.
        let group = Pid::from_child(&self.child);
        if !self.group_exited() {
            // Fastgate retires its admitted scope on SIGINT. Before admission, Docker
            // commands are in this process group and receive the same interrupt.
            signal_group(group, Signal::INT)?;
            if !self.wait_for_group_exit(self.interrupt_grace) {
                signal_group(group, Signal::KILL)?;
                if !self.wait_for_group_exit(KILL_GRACE) {
                    return Err(format!(
                        "database fixture process group {group} was still live or unverified after SIGKILL"
                    ));
                }
            }
        }
        self.child
            .wait()
            .map(Some)
            .map_err(|e| format!("could not reap the database starter: {e}"))
    }

    fn group_exited(&self) -> bool {
        matches!(self.exit_observed(), Ok(Some(_)))
            && matches!(procs::group_has_live_members(self.child.id()), Ok(false))
    }

    fn wait_for_group_exit(&self, grace: Duration) -> bool {
        let deadline = Instant::now() + grace;
        loop {
            if self.group_exited() {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(POLL);
        }
    }
}

fn signal_group(group: Pid, signal: Signal) -> Result<(), String> {
    match kill_process_group(group, signal) {
        Ok(()) | Err(Errno::SRCH) => Ok(()),
        Err(e) => Err(format!(
            "could not signal database fixture process group {group}: {e}"
        )),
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
        if let Err(why) = self.reap_group() {
            if std::thread::panicking() {
                eprintln!("{why}");
            } else {
                panic!("{why}");
            }
        }
    }
}
