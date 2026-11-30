//! Operations on a target's cgroup, resolved only beneath the verified parent slice.

use super::Slice;
use crate::{cgroup, io_pool};
use rustix::fd::OwnedFd;
use rustix::fs::{Mode, OFlags, openat};
use rustix::io::Errno;
use std::io::{self, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

const PROBE_LIMIT: Duration = Duration::from_secs(2);

impl Slice {
    /// The slice's cgroup folder, once a child has made it.
    pub fn locate(&self) -> Option<&Path> {
        let deadline = Instant::now() + PROBE_LIMIT;
        self.with_group(deadline, |group| Ok(group.is_some()))
            .is_ok_and(|found| found)
            .then_some(self.dir.as_path())
    }

    /// The most memory the slice's processes held at once, in bytes.
    pub fn peak_bytes(&self) -> Option<u64> {
        self.counter("memory.peak", Instant::now() + PROBE_LIMIT)
            .ok()
            .flatten()
    }

    /// Whether the pinned slice is empty or has already been collected.
    pub fn retired(&self) -> Result<bool, String> {
        self.retired_until(Instant::now() + PROBE_LIMIT)
            .map_err(|why| why.to_string())
    }

    pub(crate) fn retired_until(&self, deadline: Instant) -> io::Result<bool> {
        Ok(self.counter("pids.current", deadline)?.unwrap_or(0) == 0)
    }

    /// Kills every process in the slice, with a finite wait when no retirement deadline applies.
    pub fn kill(&self) -> bool {
        self.kill_until(Instant::now() + PROBE_LIMIT)
            .unwrap_or(false)
    }

    pub(crate) fn kill_until(&self, deadline: Instant) -> io::Result<bool> {
        self.with_group(deadline, move |group| {
            let Some(group) = group else { return Ok(false) };
            io_pool::check_time(deadline)?;
            let fd = openat(
                &group,
                "cgroup.kill",
                OFlags::WRONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            );
            let Ok(fd) = fd else { return Ok(false) };
            io_pool::check_time(deadline)?;
            Ok(std::fs::File::from(fd).write_all(b"1").is_ok())
        })
    }

    fn counter(&self, key: &'static str, deadline: Instant) -> io::Result<Option<u64>> {
        self.with_group(deadline, move |group| {
            let Some(group) = group else { return Ok(None) };
            cgroup::retirement_file(&group, key)?
                .map(|text| {
                    text.trim()
                        .parse()
                        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
                })
                .transpose()
        })
        .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", self.dir.join(key).display())))
    }

    fn with_group<T: Send + 'static>(
        &self,
        deadline: Instant,
        work: impl FnOnce(Option<OwnedFd>) -> io::Result<T> + Send + 'static,
    ) -> io::Result<T> {
        let parent = self
            .parent
            .as_ref()
            .map(Arc::clone)
            .ok_or_else(|| io::Error::other("the run has no verified cgroup ownership"))?;
        let name = self.name.clone();
        cgroup::within(deadline, move || work(child(&parent, &name)?))
    }
}

fn child(parent: &OwnedFd, name: &str) -> io::Result<Option<OwnedFd>> {
    match cgroup::child(parent, name) {
        Ok(group) => Ok(Some(group)),
        Err(Errno::NOENT) => Ok(None),
        Err(Errno::NODEV) if cgroup::unlinked(parent) => Ok(None),
        Err(e) => Err(e.into()),
    }
}
