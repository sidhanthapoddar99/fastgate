//! Case trees below the scope that already holds the target's resource limits.

use super::{ByteBudget, CaseDeadline, CaseTrace, Failed, RawOutput, case, case_time::Timing};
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

mod pipes;
pub(super) use pipes::Pipes;
pub(super) mod recording;
pub use recording::{PressureWatch, RecorderGroup, RecorderMemory, RecorderUsage};

const FILE: OFlags = OFlags::CLOEXEC
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK);
const RETIRE_TIMEOUT: Duration = Duration::from_secs(5);
const CLASSIFY_TIMEOUT: Duration = Duration::from_secs(1);

pub struct CaseGroups {
    scope: OwnedFd,
    next: AtomicU64,
    recorder: Option<RecorderGroup>,
}

impl CaseGroups {
    /// The outer launcher has already witnessed this process inside its new target scope.
    pub fn open() -> io::Result<Self> {
        Self::open_with(None)
    }

    /// Split the delegated scope before any workload starts.
    pub fn recording(limit: u64) -> io::Result<Self> {
        Self::open_with(Some(limit))
    }

    pub fn recorder(&self) -> Option<&RecorderGroup> {
        self.recorder.as_ref()
    }

    fn open_with(limit: Option<u64>) -> io::Result<Self> {
        let membership = std::fs::read_to_string("/proc/self/cgroup")?;
        let scope = scope_path(&membership, None)?;
        let path = Path::new("/sys/fs/cgroup").join(scope);
        let scope = recording::open_root(&path)?;
        let (scope, recorder) = if let Some(limit) = limit {
            let (plain, recorder) = RecorderGroup::split(&scope, limit)?;
            (plain, Some(recorder))
        } else {
            (scope, None)
        };
        let groups = Self {
            scope,
            next: AtomicU64::new(0),
            recorder,
        };
        // Check delegation before any test binary is called.
        let probe = groups.create()?;
        let supported = probe.kill();
        probe.retire(Duration::ZERO)?;
        supported?;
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
        Self::capture_in(&group, command, Timing::Plain(deadline), grace, bytes).0
    }

    /// A recorder receives a token for a case that starts with a verified descriptor table.
    /// Returning no tracer runs the case as usual. The second result is the actual case deadline.
    pub fn capture_recorded(
        &self,
        command: Command,
        deadline: CaseDeadline,
        grace: Duration,
        bytes: ByteBudget,
        recorder: impl FnOnce(&Command, crate::ClosedLaunch, Instant) -> Option<CaseTrace>,
    ) -> (Result<RawOutput, Failed>, Instant) {
        let group = match self.create() {
            Ok(group) => group,
            Err(why) => return (Err(incomplete(why)), deadline.plain()),
        };
        let recording = self
            .recorder
            .as_ref()
            .filter(|group| group.pressure_fault().is_none())
            .and_then(|recorder| {
                deadline
                    .start_recording(Instant::now())
                    .map(|startup| (recorder, startup))
            });
        let timing = match recording {
            Some((scope, startup)) => {
                let trace = recorder(&command, crate::ClosedLaunch::issue(), startup.until)
                    .map(|trace| trace.with_group(scope.clone()));
                Timing::Recording(startup, trace)
            }
            None => Timing::Plain(deadline.plain()),
        };
        Self::capture_in(&group, command, timing, grace, bytes)
    }

    fn capture_in(
        group: &CaseGroup<'_>,
        command: Command,
        timing: Timing,
        grace: Duration,
        bytes: ByteBudget,
    ) -> (Result<RawOutput, Failed>, Instant) {
        let (result, deadline) = case::capture(command, timing, grace, bytes, Some(group));
        let result = (|| {
            if result.as_ref().is_ok_and(|output| output.leaked) {
                group.verify_killed().map_err(incomplete)?;
                return result;
            }
            let settle = result.as_ref().map_or(Duration::ZERO, |_| {
                grace.min(deadline.saturating_duration_since(Instant::now()))
            });
            let survivors = group.retire(settle).map_err(incomplete)?;
            result.map(|mut output| {
                output.survivors |= survivors;
                output
            })
        })();
        (result, deadline)
    }

    fn create(&self) -> io::Result<CaseGroup<'_>> {
        let name = format!("case-{:016x}", self.next.fetch_add(1, Ordering::Relaxed));
        CaseGroup::create(&self.scope, name)
    }
}

fn scope_path<'a>(membership: &'a str, leaf: Option<&str>) -> io::Result<&'a Path> {
    membership
        .lines()
        .find_map(|line| line.strip_prefix("0::/"))
        .map(Path::new)
        .and_then(|path| match leaf {
            None => Some(path),
            Some(leaf) if path.file_name().is_some_and(|name| name == leaf) => path.parent(),
            Some(_) => None,
        })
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

impl<'a> CaseGroup<'a> {
    fn create(parent: &'a OwnedFd, name: String) -> io::Result<Self> {
        fs::mkdirat(parent, &name, Mode::RWXU)?;
        match crate::cgroup::child(parent, &name) {
            Ok(dir) => Ok(Self { parent, name, dir }),
            Err(why) => {
                let _ = fs::unlinkat(parent, &name, AtFlags::REMOVEDIR);
                Err(why.into())
            }
        }
    }

    pub(super) fn place(&self, pid: u32) -> io::Result<()> {
        write!(self.open("cgroup.procs", OFlags::WRONLY)?, "{pid}")
    }

    fn kill(&self) -> io::Result<()> {
        self.open("cgroup.kill", OFlags::WRONLY)?.write_all(b"1")
    }

    pub(super) fn kill_classified(&self, pipes: &Pipes) -> io::Result<bool> {
        let deadline = Instant::now() + CLASSIFY_TIMEOUT;
        let mut freeze_requested = false;
        let classified = (|| {
            let mut events = self.open("cgroup.events", OFlags::RDONLY)?;
            if !flag(&mut events, b"populated ")? {
                return Ok(false);
            }
            freeze_requested = true;
            self.classify(&mut events, pipes, deadline)
        })();
        // An unreadable snapshot still needs cleanup. Its result cannot pass.
        let signalled = self.kill();
        let thawed = if freeze_requested {
            self.freeze(false)
        } else {
            Ok(())
        };
        signalled?;
        thawed?;
        classified
    }

    fn classify(&self, events: &mut File, pipes: &Pipes, deadline: Instant) -> io::Result<bool> {
        self.freeze(true)?;
        if !wait_flag(events, b"frozen ", true, deadline)? {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the case cgroup did not freeze for retirement",
            ));
        }
        pipes.detached(self, deadline)
    }

    fn freeze(&self, state: bool) -> io::Result<()> {
        self.open("cgroup.freeze", OFlags::WRONLY)?
            .write_all(if state { b"1" } else { b"0" })
    }

    fn retire(&self, grace: Duration) -> io::Result<bool> {
        let mut events = self.open("cgroup.events", OFlags::RDONLY)?;
        // A case that already retired pays one population read. If teardown is
        // still running, allow the same grace as for inherited output streams.
        let survivors = flag(&mut events, b"populated ")?
            && (grace.is_zero() || !wait_empty(&mut events, grace)?);
        if survivors {
            self.kill()?;
            self.verify_killed()?;
        } else {
            self.remove()?;
        }
        Ok(survivors)
    }

    fn verify_killed(&self) -> io::Result<()> {
        let mut events = self.open("cgroup.events", OFlags::RDONLY)?;
        if !wait_empty(&mut events, RETIRE_TIMEOUT)? {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the case cgroup stayed populated",
            ));
        }
        self.remove()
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
        open_file(&self.dir, name, flags)
    }
}

fn open_file(dir: &OwnedFd, name: &str, flags: OFlags) -> io::Result<File> {
    Ok(File::from(fs::openat(
        dir,
        name,
        flags | FILE,
        Mode::empty(),
    )?))
}

fn flag(events: &mut File, key: &[u8]) -> io::Result<bool> {
    let mut data = [0; 256];
    let count = events.read(&mut data)?;
    data[..count]
        .split(|byte| *byte == b'\n')
        .find_map(|line| match line.strip_prefix(key) {
            Some(b"0") => Some(false),
            Some(b"1") => Some(true),
            _ => None,
        })
        .ok_or_else(|| io::Error::other("the case cgroup did not report its state"))
}

fn wait_empty(events: &mut File, limit: Duration) -> io::Result<bool> {
    wait_flag(events, b"populated ", false, Instant::now() + limit)
}

fn wait_flag(events: &mut File, key: &[u8], state: bool, end: Instant) -> io::Result<bool> {
    loop {
        events.seek(SeekFrom::Start(0))?;
        if flag(events, key)? == state {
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
