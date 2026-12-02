//! Case trees below the scope that already holds the target's resource limits.

use super::{ByteBudget, Failed, RawOutput, case};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fd::OwnedFd;
use rustix::fs::{self, AtFlags, Mode, OFlags};
use rustix::io::Errno;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

const FILE: OFlags = OFlags::CLOEXEC
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK);
const RETIRE_TIMEOUT: Duration = Duration::from_secs(5);

pub struct CaseGroups {
    scope: OwnedFd,
    next: AtomicU64,
}

impl CaseGroups {
    /// The outer launcher has already witnessed this process inside its new target scope.
    pub fn open() -> io::Result<Self> {
        let membership = std::fs::read_to_string("/proc/self/cgroup")?;
        let scope = scope_path(&membership)?;
        let path = Path::new("/sys/fs/cgroup").join(scope);
        let scope = fs::open(path, FILE | OFlags::PATH | OFlags::DIRECTORY, Mode::empty())?;
        if fs::fstatfs(&scope)?.f_type != libc::CGROUP2_SUPER_MAGIC {
            return Err(io::Error::other("the target scope is outside cgroup v2"));
        }
        let groups = Self {
            scope,
            next: AtomicU64::new(0),
        };
        // Check delegation before any test binary is called.
        groups.create()?.retire(Duration::ZERO)?;
        Ok(groups)
    }

    pub fn capture(
        &self,
        command: Command,
        deadline: Instant,
        grace: Duration,
        bytes: ByteBudget,
    ) -> Result<RawOutput, Failed> {
        let group = self.create().map_err(incomplete)?;
        let result = case::capture(command, deadline, grace, bytes, Some(&group));
        let settle = result.as_ref().map_or(Duration::ZERO, |_| {
            grace.min(deadline.saturating_duration_since(Instant::now()))
        });
        let survivors = group.retire(settle).map_err(incomplete)?;
        result.map(|mut output| {
            output.survivors = survivors;
            output
        })
    }

    fn create(&self) -> io::Result<CaseGroup<'_>> {
        let name = format!("case-{:016x}", self.next.fetch_add(1, Ordering::Relaxed));
        fs::mkdirat(&self.scope, &name, Mode::RWXU)?;
        match crate::cgroup::child(&self.scope, &name) {
            Ok(dir) => Ok(CaseGroup {
                parent: &self.scope,
                name,
                dir,
            }),
            Err(why) => {
                let _ = fs::unlinkat(&self.scope, &name, AtFlags::REMOVEDIR);
                Err(why.into())
            }
        }
    }
}

fn scope_path(membership: &str) -> io::Result<&Path> {
    membership
        .lines()
        .find_map(|line| line.strip_prefix("0::/"))
        .map(Path::new)
        .filter(|path| {
            path.components()
                .all(|part| matches!(part, Component::Normal(_)))
                && path.extension().is_some_and(|ext| ext == "scope")
        })
        .ok_or_else(|| io::Error::other("the scheduler is not in its target scope"))
}

pub(super) struct CaseGroup<'a> {
    parent: &'a OwnedFd,
    name: String,
    dir: OwnedFd,
}

impl CaseGroup<'_> {
    pub(super) fn place(&self, pid: u32) -> io::Result<()> {
        write!(self.open("cgroup.procs", OFlags::WRONLY)?, "{pid}")
    }

    pub(super) fn kill(&self) -> io::Result<()> {
        self.open("cgroup.kill", OFlags::WRONLY)?.write_all(b"1")
    }

    fn retire(self, grace: Duration) -> io::Result<bool> {
        let mut events = self.open("cgroup.events", OFlags::RDONLY)?;
        // A case that already retired pays one population read. If teardown is
        // still running, allow the same grace as for inherited output streams.
        let survivors =
            populated(&mut events)? && (grace.is_zero() || !wait_empty(&mut events, grace)?);
        if survivors {
            self.kill()?;
            if !wait_empty(&mut events, RETIRE_TIMEOUT)? {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "the case cgroup stayed populated",
                ));
            }
        }
        self.remove()?;
        Ok(survivors)
    }

    fn remove(&self) -> io::Result<()> {
        let current = crate::cgroup::child(self.parent, &self.name)?;
        if fs::fstat(&current)?.st_ino != fs::fstat(&self.dir)?.st_ino {
            return Err(io::Error::other(
                "the case cgroup was replaced before removal",
            ));
        }
        fs::unlinkat(self.parent, &self.name, AtFlags::REMOVEDIR)?;
        Ok(())
    }

    fn open(&self, name: &str, flags: OFlags) -> io::Result<File> {
        Ok(File::from(fs::openat(
            &self.dir,
            name,
            flags | FILE,
            Mode::empty(),
        )?))
    }
}

fn populated(events: &mut File) -> io::Result<bool> {
    let mut data = [0; 256];
    let count = events.read(&mut data)?;
    data[..count]
        .split(|byte| *byte == b'\n')
        .find_map(|line| match line {
            b"populated 0" => Some(false),
            b"populated 1" => Some(true),
            _ => None,
        })
        .ok_or_else(|| io::Error::other("the case cgroup did not report its population"))
}

fn wait_empty(events: &mut File, limit: Duration) -> io::Result<bool> {
    let end = Instant::now() + limit;
    loop {
        events.seek(SeekFrom::Start(0))?;
        if !populated(events)? {
            return Ok(true);
        }
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(false);
        }
        let timeout = Timespec::try_from(left).expect("the remaining timeout fits");
        match poll(&mut [PollFd::new(&events, PollFlags::PRI)], Some(&timeout)) {
            Ok(_) | Err(Errno::INTR) => {}
            Err(why) => return Err(why.into()),
        }
    }
}

fn incomplete(why: io::Error) -> Failed {
    Failed::Incomplete(format!("the case cgroup could not be verified: {why}"))
}
