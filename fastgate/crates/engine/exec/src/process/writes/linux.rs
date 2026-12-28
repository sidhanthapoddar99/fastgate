//! Linux kernel write charges for an owned cgroup or the processes its supervisor reaps.

use fastgate_base::sync::lock;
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
        let mut waited = lock(&WAITED);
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
            let waited = lock(&WAITED);
            waited.active == 1 && waited.overlaps == self.overlaps
        };
        alone.then(work)
    }

    pub fn bytes(&self) -> Result<u64, &'static str> {
        let waited = lock(&WAITED);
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
        lock(&WAITED).active -= 1;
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

/// Bytes written so far by every process this one started that has ended, with what those started.
/// Two readings around some work give what that work wrote, when nothing else ended between them.
pub fn by_ended_children() -> Option<u64> {
    usage()?.checked_mul(512)
}

pub(crate) fn reaping<T, E>(wait: impl FnOnce() -> Result<Option<T>, E>) -> Result<Option<T>, E> {
    let mut waited = lock(&WAITED);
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

pub fn sampling_available() -> bool {
    std::fs::read_to_string("/proc/self/io")
        .ok()
        .and_then(|rows| proc_bytes(&rows))
        .is_some()
}

pub(crate) fn proc_bytes(rows: &str) -> Option<u64> {
    counter(rows, "write_bytes:")
}

fn counter(rows: &str, name: &str) -> Option<u64> {
    let mut writes = rows.lines().filter_map(|line| line.strip_prefix(name));
    let bytes = writes.next()?.trim().parse().ok()?;
    writes.next().is_none().then_some(bytes)
}

/// The process and all children it has waited for. Read only at the
/// boundaries of a job, never to attribute one of its concurrent commands.
#[derive(Clone, Copy)]
pub struct Worker {
    charged: u64,
    cancelled: u64,
}

impl Worker {
    pub fn read() -> Option<Self> {
        Self::parse(&std::fs::read_to_string("/proc/self/io").ok()?)
    }

    fn parse(rows: &str) -> Option<Self> {
        Some(Self {
            charged: proc_bytes(rows)?,
            cancelled: counter(rows, "cancelled_write_bytes:")?,
        })
    }

    /// A truncate can cancel pages dirtied by another process. A negative
    /// balance cannot be represented as a target's write count.
    pub fn since(self, before: Self) -> Option<u64> {
        let charged = self.charged.checked_sub(before.charged)?;
        let cancelled = self.cancelled.checked_sub(before.cancelled)?;
        charged.checked_sub(cancelled)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Reading {
    dev: u64,
    inode: u64,
    bytes: u64,
}

impl Reading {
    /// The write counter of the cgroup whose folder is `dir`, from its `io.stat`.
    pub fn of_cgroup(dir: &Path) -> Option<Self> {
        Self::read(&dir.join("io.stat"))
    }

    pub fn read(path: &Path) -> Option<Self> {
        let mut stat = File::open(path).ok()?;
        let info = stat.metadata().ok()?;
        let mut data = String::new();
        stat.read_to_string(&mut data).ok()?;
        Some(Self {
            dev: info.dev(),
            inode: info.ino(),
            bytes: cgroup_bytes(&data)?,
        })
    }

    pub fn since(self, before: Self) -> Option<u64> {
        if (self.dev, self.inode) != (before.dev, before.inode) {
            return None;
        }
        self.bytes.checked_sub(before.bytes)
    }
}

/// The counters of a row of `io.stat`, which the kernel prints all together.
const IO_COUNTERS: [&str; 6] = ["rbytes", "wbytes", "rios", "wios", "dbytes", "dios"];

/// The bytes a cgroup wrote, from its `io.stat` with a row for each device. The kernel leaves all
/// counters out for a device with no traffic yet, so a row without any counts 0. One with only some
/// of them is incomplete.
pub fn cgroup_bytes(stats: &str) -> Option<u64> {
    let mut devices = BTreeSet::new();
    stats.lines().try_fold(0_u64, |total, line| {
        let mut columns = line.split_whitespace();
        let device = columns.next()?;
        let (major, minor) = device.split_once(':')?;
        let device = (major.parse::<u32>().ok()?, minor.parse::<u32>().ok()?);
        if !devices.insert(device) {
            return None;
        }
        let counters: Vec<_> = columns
            .filter_map(|column| column.split_once('='))
            .filter(|(name, _)| IO_COUNTERS.contains(name))
            .collect();
        if counters.is_empty() {
            return Some(total);
        }
        let mut writes = counters.iter().filter(|(name, _)| *name == "wbytes");
        let bytes = writes.next()?.1.parse::<u64>().ok()?;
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
    fn worker_subtracts_only_cancellations_in_its_interval() {
        let read =
            |w, c| Worker::parse(&format!("write_bytes: {w}\ncancelled_write_bytes: {c}")).unwrap();
        let start = read(100, 40);
        assert_eq!(read(600, 140).since(start), Some(400));
        assert_eq!(read(200, 140).since(start), Some(0));
        assert_eq!(read(200, 141).since(start), None);
        assert_eq!(read(99, 40).since(start), None);
        assert_eq!(read(200, 39).since(start), None);
        assert!(Worker::parse("write_bytes: 2").is_none());
        assert!(
            Worker::parse("write_bytes: 2\ncancelled_write_bytes: 1\ncancelled_write_bytes: 0")
                .is_none()
        );
    }

    #[test]
    fn process_io_counts_only_the_kernel_write_counter() {
        assert_eq!(
            proc_bytes("wchar: 9\nwrite_bytes: 8\ncancelled_write_bytes: 2\n"),
            Some(8)
        );
        assert_eq!(proc_bytes("cancelled_write_bytes: 8\n"), None);
        assert_eq!(proc_bytes("write_bytes: 8\nwrite_bytes: 9\n"), None);
        assert_eq!(proc_bytes("write_bytes: -8\n"), None);
    }

    #[test]
    fn io_stat_counts_each_device_and_refuses_incomplete_rows() {
        assert_eq!(cgroup_bytes(""), Some(0));
        assert_eq!(
            cgroup_bytes("259:1 rbytes=954 wbytes=1024 rios=1\n7:1 wbytes=4096\n"),
            Some(5120)
        );
        // As the kernel prints a device with no traffic yet, alone and with a policy's own column.
        for idle in ["259:0 \n", "259:0  cost.usage=0\n"] {
            assert_eq!(cgroup_bytes(idle), Some(0), "{idle}");
            let beside =
                format!("{idle}259:1 rbytes=0 wbytes=4096 rios=0 wios=1 dbytes=0 dios=0\n");
            assert_eq!(cgroup_bytes(&beside), Some(4096), "{beside}");
        }
        for incomplete in [
            "259:1 rios=1",
            "259:1 wbytes=-2",
            "259:1 wbytes=1\n259:1 wbytes=2",
            "259:1 wbytes=18446744073709551615\n259:2 wbytes=1",
            "259:1 wbytes=4096 wbytes=4096",
        ] {
            assert_eq!(cgroup_bytes(incomplete), None, "{incomplete}");
        }
    }
}
