//! Attribute live processes before killing a group with an overdue output stream.

use super::{CaseGroup, open_file};
use crate::io_pool::check_time;
use rustix::fd::{AsFd, AsRawFd, OwnedFd};
use rustix::fs::{OFlags, fstat};
use std::fs;
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::Child;
use std::time::Instant;

pub(in crate::process::capture) struct Pipes([Option<String>; 2]);

impl Pipes {
    pub(in crate::process::capture) fn of(child: &Child) -> io::Result<Self> {
        Ok(Self([
            child.stdout.as_ref().map(pipe).transpose()?,
            child.stderr.as_ref().map(pipe).transpose()?,
        ]))
    }

    pub(super) fn detached(&self, group: &CaseGroup<'_>, deadline: Instant) -> io::Result<bool> {
        self.detached_in(&group.dir, deadline)
    }

    fn detached_in(&self, group: &OwnedFd, deadline: Instant) -> io::Result<bool> {
        let pids = BufReader::new(open_file(group, "cgroup.procs", OFlags::RDONLY)?);
        for id in pids.lines() {
            check_time(deadline)?;
            let id: u32 = id?.parse().map_err(io::Error::other)?;
            if !self.has_writer(id, deadline)? {
                return Ok(true);
            }
        }
        let path = format!("/proc/self/fd/{}", group.as_raw_fd());
        for entry in fs::read_dir(path)? {
            check_time(deadline)?;
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                let name = entry.file_name();
                let dir = rustix::fs::openat(
                    group,
                    name.as_os_str(),
                    OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                    rustix::fs::Mode::empty(),
                )?;
                if self.detached_in(&dir, deadline)? {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    fn has_writer(&self, pid: u32, deadline: Instant) -> io::Result<bool> {
        // Tasks can have separate descriptor tables even in one process.
        for task in fs::read_dir(format!("/proc/{pid}/task"))? {
            check_time(deadline)?;
            let task = task?.path();
            for fd in fs::read_dir(task.join("fd"))? {
                check_time(deadline)?;
                if self.writer(&task, fd?.path())? {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    fn writer(&self, task: &Path, fd: PathBuf) -> io::Result<bool> {
        let link = fs::read_link(&fd)?;
        if !self
            .0
            .iter()
            .flatten()
            .any(|pipe| link.as_os_str() == pipe.as_str())
        {
            return Ok(false);
        }
        let fd = fd.file_name().ok_or(io::ErrorKind::InvalidData)?;
        let info = fs::read_to_string(task.join("fdinfo").join(fd))?;
        let flags = info
            .lines()
            .find_map(|line| line.strip_prefix("flags:"))
            .and_then(|raw| u32::from_str_radix(raw.trim(), 8).ok())
            .ok_or_else(|| io::Error::other("the output descriptor has no access flags"))?;
        let access = flags & (libc::O_ACCMODE as u32);
        Ok(access == libc::O_WRONLY as u32 || access == libc::O_RDWR as u32)
    }
}

fn pipe(fd: impl AsFd) -> io::Result<String> {
    Ok(format!("pipe:[{}]", fstat(fd)?.st_ino))
}
