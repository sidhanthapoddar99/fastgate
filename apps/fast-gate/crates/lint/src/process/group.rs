//! Keep the leader waitable until its process group has finished, so its ID cannot be reused.

use rustix::io::Errno;
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid};
use std::io::{self, ErrorKind};
use std::process::Child;
use std::sync::{Mutex, MutexGuard, mpsc};
use std::time::{Duration, Instant};

static LIVE: Mutex<Vec<Pid>> = Mutex::new(Vec::new());
type ReapJob = (Group, Child);
static WAITING: Mutex<Vec<ReapJob>> = Mutex::new(Vec::new());

fn live() -> MutexGuard<'static, Vec<Pid>> {
    LIVE.lock().unwrap_or_else(|p| p.into_inner())
}

pub(super) struct Group(Pid);

impl Group {
    pub(super) fn new(child: &std::process::Child) -> Self {
        let pid = Pid::from_child(child);
        live().push(pid);
        retry_pending();
        Self(pid)
    }

    pub(super) fn leader_exited(&self) -> io::Result<bool> {
        let options = WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT | WaitIdOptions::EXITED;
        match waitid(WaitId::Pid(self.0), options) {
            Ok(status) => Ok(status.is_some()),
            Err(Errno::INTR) => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    /// Zombies have stopped executing and hold no descriptors. The unreaped launcher is one too.
    pub(super) fn active(&self) -> io::Result<bool> {
        for entry in std::fs::read_dir("/proc")? {
            let entry = entry?;
            if !entry
                .file_name()
                .as_encoded_bytes()
                .iter()
                .all(u8::is_ascii_digit)
            {
                continue;
            }
            let stat = match std::fs::read(entry.path().join("stat")) {
                Ok(bytes) => bytes,
                Err(e)
                    if e.kind() == ErrorKind::NotFound
                        || e.raw_os_error() == Some(Errno::SRCH.raw_os_error()) =>
                {
                    continue;
                }
                Err(e) => return Err(e),
            };
            if active_member(&stat, self.0.as_raw_pid())? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(super) fn shutdown(&self, grace: Duration) -> io::Result<()> {
        kill(self.0)?;
        let until = Instant::now() + grace;
        while self.active()? {
            if Instant::now() >= until {
                return Err(io::Error::other(
                    "a member of the process group did not stop",
                ));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        live().retain(|pid| *pid != self.0);
    }
}

pub fn stop_all() {
    for &pid in live().iter() {
        let _ = kill(pid);
    }
}

fn kill(pid: Pid) -> io::Result<()> {
    match kill_process_group(pid, Signal::KILL) {
        Ok(()) | Err(Errno::SRCH) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// Hold the leader's ID even when cleanup needs longer than the synchronous grace period.
pub(super) fn finish(group: Group, child: Child, stopped: bool) -> io::Result<Option<i32>> {
    if stopped && let Err(e) = group.shutdown(super::GRACE) {
        defer(group, child);
        return Err(e);
    }
    reap(group, child)
}

fn reap(group: Group, mut child: Child) -> io::Result<Option<i32>> {
    // The group is idle and the leader still holds the ID during deregistration.
    drop(group);
    child.wait().map(|status| status.code())
}

fn defer(group: Group, child: Child) {
    submit((group, child));
}

fn retry_pending() {
    let pending = WAITING.lock().unwrap_or_else(|p| p.into_inner()).pop();
    if let Some(job) = pending {
        submit(job);
    }
}

fn submit(job: ReapJob) {
    let started = try_start(job, |receive| {
        std::thread::Builder::new()
            .name("tool-group-cleanup".into())
            .spawn(move || {
                if let Ok((group, child)) = receive.recv() {
                    reap_when_idle(group, child);
                }
            })
            .map(drop)
    });
    if let Err(job) = started {
        // Shutdown already attempted SIGKILL. Keep the leader waitable and retry scheduling
        // at the next launch. Retrying inline could hold up a completed or timed-out command.
        WAITING.lock().unwrap_or_else(|p| p.into_inner()).push(job);
    }
}

fn try_start(
    job: ReapJob,
    start: impl FnOnce(mpsc::Receiver<ReapJob>) -> io::Result<()>,
) -> Result<(), ReapJob> {
    let (send, receive) = mpsc::sync_channel(1);
    if start(receive).is_err() {
        return Err(job);
    }
    send.send(job).map_err(|error| error.0)
}

fn reap_when_idle(group: Group, child: Child) {
    while group.shutdown(super::GRACE).is_err() {
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = reap(group, child);
}

fn active_member(stat: &[u8], group: i32) -> io::Result<bool> {
    // The comm field can include spaces, closing parentheses and non-UTF-8 bytes.
    let end = stat
        .iter()
        .rposition(|b| *b == b')')
        .ok_or_else(invalid_stat)?;
    let mut fields = stat[end + 1..]
        .split(|b| b.is_ascii_whitespace())
        .filter(|s| !s.is_empty());
    let state = fields.next().ok_or_else(invalid_stat)?;
    let group_id = fields
        .nth(1)
        .and_then(|field| std::str::from_utf8(field).ok())
        .and_then(|field| field.parse::<i32>().ok())
        .ok_or_else(invalid_stat)?;
    if group_id != group {
        return Ok(false);
    }
    if state != b"Z" && state != b"X" {
        return Ok(true);
    }
    // /proc lists thread-group leaders. A leader can be a zombie while siblings still run.
    let threads = fields
        .nth(14)
        .and_then(|field| std::str::from_utf8(field).ok())
        .and_then(|field| field.parse::<usize>().ok())
        .ok_or_else(invalid_stat)?;
    Ok(threads > 1)
}

fn invalid_stat() -> io::Error {
    io::Error::other("a process status record could not be read")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::CommandExt;
    use std::process::Command;

    #[test]
    fn a_failed_reaper_launch_returns_ownership_to_the_caller() {
        let child = Command::new("true")
            .process_group(0)
            .spawn()
            .expect("child");
        let id = child.id();
        let group = Group::new(&child);
        let job = try_start((group, child), |_| Err(io::Error::other("thread limit")))
            .err()
            .expect("caller still owns the group");
        assert_eq!(job.1.id(), id);
        assert_eq!(reap(job.0, job.1).expect("wait"), Some(0));
    }
}
