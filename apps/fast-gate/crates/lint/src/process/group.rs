//! Keep the leader waitable until its process group has finished, so its ID cannot be reused.

use rustix::io::Errno;
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid};
use std::io::{self, ErrorKind};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

static LIVE: Mutex<Vec<Pid>> = Mutex::new(Vec::new());

fn live() -> MutexGuard<'static, Vec<Pid>> {
    LIVE.lock().unwrap_or_else(|p| p.into_inner())
}

pub(super) struct Group(Pid);

impl Group {
    pub(super) fn new(child: &std::process::Child) -> Self {
        let pid = Pid::from_child(child);
        live().push(pid);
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
    Ok(group_id == group && state != b"Z" && state != b"X")
}

fn invalid_stat() -> io::Error {
    io::Error::other("a process status record could not be read")
}
