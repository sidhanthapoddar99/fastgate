//! Reclaim file cache in a pinned cgroup. Only a fresh admission plan can grant room.

use super::{current, field, maximum, open, parse};
use crate::bounded_io::{self, MonotonicDeadline};
use rustix::fd::OwnedFd;
use rustix::fs::{self, Mode, OFlags, ResolveFlags};
use std::io;
use std::path::Path;

const COUNTERS: [&str; 8] = [
    "anon",
    "file",
    "active_file",
    "inactive_file",
    "file_dirty",
    "file_writeback",
    "shmem",
    "kernel",
];

pub(crate) struct Sample {
    dir: OwnedFd,
    limit: Option<u64>,
    used: u64,
    stats: String,
}

pub(crate) fn sample(path: &Path) -> io::Result<Sample> {
    let path = path.to_owned();
    bounded_io::with_deadline(move || {
        let dir = open(&path)?;
        if fs::fstatfs(&dir)?.f_type != 0x6367_7270 {
            return Err(io::Error::other("the directory is outside cgroup v2"));
        }
        let limit = maximum(&dir)?;
        let used = current(&dir)?;
        let stats =
            field(&dir, "memory.stat")?.ok_or_else(|| io::Error::other("missing memory.stat"))?;
        Ok(Sample {
            dir,
            limit,
            used,
            stats,
        })
    })
}

impl Sample {
    pub(crate) fn report(&self) -> String {
        let values = COUNTERS.map(|name| {
            let value = parse::keyed(&self.stats, name)
                .map_or_else(|| "unknown".to_owned(), |value| value.to_string());
            format!("{name}={value}")
        });
        format!("memory.stat (bytes) {}", values.join(", "))
    }

    pub(crate) fn shortfall(&self, limit: u64, required: u64) -> Option<u64> {
        if self.limit != Some(limit) {
            return None;
        }
        let goal = limit.checked_sub(required)?;
        let short = self.used.checked_sub(goal)?;
        let read = |name| parse::keyed(&self.stats, name);
        let clean = read("file")?
            .saturating_sub(read("shmem")?)
            .saturating_sub(read("file_dirty")?)
            .saturating_sub(read("file_writeback")?);
        // Avoid reclaim work where even all clean cache cannot cover the shortage.
        (short > 0 && short <= clean).then_some(short)
    }

    pub(crate) fn reclaim(self, short: u64) -> io::Result<()> {
        let cap =
            MonotonicDeadline::after(bounded_io::READ_TIMEOUT).expect("bounded reclaim window");
        bounded_io::cache_before(cap, move || self.write_reclaim(short))
    }

    fn write_reclaim(self, short: u64) -> io::Result<()> {
        if maximum(&self.dir)? != self.limit {
            return Err(io::Error::other("memory.max changed before reclaim"));
        }
        let file = fs::openat2(
            &self.dir,
            "memory.reclaim",
            OFlags::WRONLY | OFlags::CLOEXEC | OFlags::NONBLOCK,
            Mode::empty(),
            ResolveFlags::BENEATH | ResolveFlags::NO_XDEV | ResolveFlags::NO_SYMLINKS,
        )?;
        let request = format!("{short} swappiness=0\n");
        let written = rustix::io::write(&file, request.as_bytes())?;
        if written != request.len() {
            return Err(io::Error::other(
                "the kernel did not accept the whole reclaim request",
            ));
        }
        Ok(())
    }
}
