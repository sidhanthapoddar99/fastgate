//! Kernel write charges for an owned cgroup or the processes its supervisor reaps.

use std::collections::BTreeSet;
use std::fs::File;
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::{Mutex, OnceLock, RwLock};

/// Owns the read-wait-read transaction for every supervised reap in this process.
static WAITED: Mutex<Waited> = Mutex::new(Waited {
    bytes: Some(0),
    active: 0,
    overlaps: 0,
});

// Opening another launcher must wait while an exclusive owner consumes adopted children.
static ADOPTION: RwLock<()> = RwLock::new(());

struct Waited {
    bytes: Option<u64>,
    active: usize,
    overlaps: u64,
}

/// The waited-child counter can be attributed only while this is the sole live launcher.
pub struct Window {
    before: Option<u64>,
    overlaps: u64,
}

impl Window {
    pub fn open() -> Self {
        let _start = ADOPTION
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut waited = super::lock(&WAITED);
        let overlaps = waited.overlaps;
        if waited.active != 0 {
            waited.overlaps += 1;
        }
        waited.active += 1;
        Self {
            before: waited.bytes,
            overlaps,
        }
    }

    pub fn if_exclusive<T>(&self, work: impl FnOnce() -> T) -> Option<T> {
        let _adoption = ADOPTION
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let alone = {
            let waited = super::lock(&WAITED);
            waited.active == 1 && waited.overlaps == self.overlaps
        };
        alone.then(work)
    }

    pub fn bytes(&self) -> Result<u64, &'static str> {
        let waited = super::lock(&WAITED);
        if waited.active != 1 || waited.overlaps != self.overlaps {
            return Err("another launcher overlapped the waited-child counter");
        }
        waited
            .bytes
            .zip(self.before)
            .and_then(|(after, before)| after.checked_sub(before))
            .ok_or("the waited-child counter could not be read")
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        super::lock(&WAITED).active -= 1;
    }
}

fn usage() -> Option<u64> {
    use nix::sys::resource::{UsageWho, getrusage};
    static SUPPORTED: OnceLock<bool> = OnceLock::new();
    if !SUPPORTED.get_or_init(|| {
        std::fs::read_to_string("/proc/self/io")
            .is_ok_and(|rows| rows.lines().any(|row| row.starts_with("write_bytes:")))
    }) {
        return None;
    }
    let usage = getrusage(UsageWho::RUSAGE_CHILDREN).ok()?;
    u64::try_from(usage.as_ref().ru_oublock).ok()
}

pub(super) fn reaping<T, E>(wait: impl FnOnce() -> Result<Option<T>, E>) -> Result<Option<T>, E> {
    let mut waited = super::lock(&WAITED);
    let before = usage();
    let result = wait();
    if matches!(result, Ok(Some(_))) {
        waited.bytes =
            waited
                .bytes
                .zip(usage().zip(before))
                .and_then(|(total, (after, before))| {
                    total.checked_add(after.checked_sub(before)?.checked_mul(512)?)
                });
    }
    result
}

pub(super) fn wait(pid: nix::unistd::Pid) -> nix::Result<Option<nix::unistd::Pid>> {
    use nix::sys::wait::{WaitPidFlag, WaitStatus, waitpid};
    reaping(|| {
        loop {
            match waitpid(pid, Some(WaitPidFlag::WNOHANG)) {
                Ok(WaitStatus::Exited(pid, _) | WaitStatus::Signaled(pid, _, _)) => {
                    return Ok(Some(pid));
                }
                Ok(WaitStatus::StillAlive) => return Ok(None),
                Ok(_) | Err(nix::errno::Errno::EINTR) => {}
                Err(error) => return Err(error),
            }
        }
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Usage {
    pub bytes: u64,
    pub source: &'static str,
}

impl Usage {
    /// Sum observations only when both were measured by the same counter.
    pub fn combine(self, other: Self) -> Option<Self> {
        (self.source == other.source).then_some(Self {
            bytes: self.bytes.checked_add(other.bytes)?,
            source: self.source,
        })
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Reading {
    dev: u64,
    inode: u64,
    bytes: u64,
}

impl Reading {
    pub fn read(path: &Path) -> Option<Self> {
        let mut stat = File::open(path).ok()?;
        let info = stat.metadata().ok()?;
        let mut data = String::new();
        stat.read_to_string(&mut data).ok()?;
        Some(Self {
            dev: info.dev(),
            inode: info.ino(),
            bytes: parse(&data)?,
        })
    }

    pub fn since(self, before: Self) -> Option<u64> {
        if (self.dev, self.inode) != (before.dev, before.inode) {
            return None;
        }
        self.bytes.checked_sub(before.bytes)
    }
}

fn parse(stats: &str) -> Option<u64> {
    let mut devices = BTreeSet::new();
    stats.lines().try_fold(0_u64, |total, line| {
        let mut columns = line.split_whitespace();
        let device = columns.next()?;
        let (major, minor) = device.split_once(':')?;
        let device = (major.parse::<u32>().ok()?, minor.parse::<u32>().ok()?);
        if !devices.insert(device) {
            return None;
        }
        let mut writes = columns.filter_map(|column| column.strip_prefix("wbytes="));
        let bytes = writes.next()?.parse::<u64>().ok()?;
        if writes.next().is_some() {
            return None;
        }
        total.checked_add(bytes)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn io_stat_counts_each_device_and_refuses_incomplete_rows() {
        assert_eq!(parse(""), Some(0));
        assert_eq!(
            parse("259:1 rbytes=954 wbytes=1024 rios=1\n7:1 wbytes=4096\n"),
            Some(5120)
        );
        for incomplete in [
            "259:1 rios=1",
            "259:1 wbytes=-2",
            "259:1 wbytes=1\n259:1 wbytes=2",
            "259:1 wbytes=18446744073709551615\n259:2 wbytes=1",
            "259:1 wbytes=4096 wbytes=4096",
        ] {
            assert_eq!(parse(incomplete), None, "{incomplete}");
        }
    }
}
