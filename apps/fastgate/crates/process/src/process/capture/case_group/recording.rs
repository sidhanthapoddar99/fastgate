//! Two memory domains inside an otherwise empty delegated target scope.

use super::{FILE, open_file, scope_path, wait_empty};
use rustix::fd::OwnedFd;
use rustix::fs::{self, Mode, OFlags};
use std::ffi::{OsStr, OsString};
use std::io::{self, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, ExitCode};
use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicU64, Ordering},
};
use std::time::Duration;

mod pressure;
mod producer;
pub use pressure::PressureWatch;
pub(in crate::process::capture) use producer::RecorderCapture;

const PLAIN: &str = "verdict";
const RECORDER: &str = "rust-recorder";
const EXEC: &str = "__fastgate-rust-recorder-exec";

/// The optional producer and detached runtime recorders share one exact memory cgroup.
#[derive(Clone)]
pub struct RecorderGroup {
    recorder: Arc<OwnedFd>,
    verdict: Arc<OwnedFd>,
    limit: u64,
    pressure_fault: Arc<OnceLock<String>>,
    sampled_resident: Arc<AtomicU64>,
}

/// Counters read from the retired recorder child, excluding the verdict and parent groups.
pub struct RecorderMemory {
    pub max: u64,
    pub oom_kill: u64,
}

/// The usage of a retired recorder with its original hard cap still in place.
pub struct RecorderUsage {
    pub peak: u64,
    pub limit: u64,
    pub events: RecorderMemory,
    /// Highest sampled anon + file_mapped, a resident proxy rather than a kernel peak.
    pub sampled_resident_proxy: Option<u64>,
}

impl RecorderGroup {
    pub(super) fn split(root: &OwnedFd, limit: u64) -> io::Result<(OwnedFd, Self)> {
        let own = std::process::id();
        if read(root, "cgroup.procs")?.trim().parse::<u32>().ok() != Some(own) {
            return Err(io::Error::other(
                "the scheduler does not solely own its target scope",
            ));
        }
        let plain = create(root, PLAIN)?;
        let recorder = create(root, RECORDER)?;
        // Controller delegation requires an empty root. Move only this scheduler.
        place(&plain, own)?;
        write(root, "cgroup.subtree_control", "+memory")?;
        configure(&recorder, limit)?;
        write(&plain, "memory.oom.group", "1")?;
        let verdict = rustix::io::fcntl_dupfd_cloexec(&plain, 3)?;
        Ok((
            plain,
            Self {
                recorder: Arc::new(recorder),
                verdict: Arc::new(verdict),
                limit,
                pressure_fault: Arc::default(),
                sampled_resident: Arc::default(),
            },
        ))
    }

    pub fn watch_pressure(&self) -> io::Result<PressureWatch> {
        PressureWatch::start(
            Arc::clone(&self.recorder),
            Arc::clone(&self.pressure_fault),
            Arc::clone(&self.sampled_resident),
        )
    }

    pub fn pressure_fault(&self) -> Option<&str> {
        self.pressure_fault.get().map(String::as_str)
    }

    fn check_pressure(&self) -> io::Result<()> {
        self.pressure_fault()
            .map_or(Ok(()), |why| Err(io::Error::other(why.to_owned())))
    }

    /// Report the recorder's own hard-cap activity, leaving its verdict sibling independent.
    pub fn memory_events(&self) -> io::Result<RecorderMemory> {
        let mut population = open_file(&self.recorder, "cgroup.events", OFlags::RDONLY)?;
        if !wait_empty(&mut population, Duration::from_millis(100))? {
            return Err(io::Error::other("the recorder cgroup has not retired"));
        }
        let events = read(&self.recorder, "memory.events.local")?;
        Ok(RecorderMemory {
            max: count(&events, "max")?,
            oom_kill: count(&events, "oom_kill")?,
        })
    }

    /// Measure only this retired child, after verifying its installed cap did not change.
    pub fn retired_usage(&self) -> io::Result<RecorderUsage> {
        let events = self.memory_events()?;
        let limit = read(&self.recorder, "memory.max")?.trim().parse().ok();
        if limit != Some(self.limit)
            || read(&self.recorder, "memory.high")?.trim() != "max"
            || read(&self.recorder, "memory.oom.group")?.trim() != "1"
            || fs::fstat(self.recorder.as_ref())?.st_nlink == 0
        {
            return Err(io::Error::other("the recorder memory domain changed"));
        }
        let peak = read(&self.recorder, "memory.peak")?
            .trim()
            .parse()
            .map_err(io::Error::other)?;
        let sampled = self.sampled_resident.load(Ordering::Relaxed);
        Ok(RecorderUsage {
            peak,
            limit: self.limit,
            events,
            sampled_resident_proxy: (sampled > 0).then_some(sampled),
        })
    }

    /// The original verdict group-kill policy is kept within the verdict domain.
    pub fn verdict_oom(&self) -> io::Result<bool> {
        let events = read(&self.verdict, "memory.events")?;
        Ok(count(&events, "oom_kill")? > 0 || count(&events, "oom")? > 0)
    }

    /// Start a preparatory command inside the exact optional cgroup before it can do work.
    pub fn command(&self, program: impl AsRef<OsStr>) -> io::Result<Command> {
        self.check_pressure()?;
        let stat = fs::fstat(self.recorder.as_ref())?;
        let mut command = Command::new(std::env::current_exe()?);
        command.arg(EXEC).arg(stat.st_ino.to_string()).arg(program);
        Ok(command)
    }
}

pub(in crate::process::capture) fn dispatch() -> Option<ExitCode> {
    let mut args = std::env::args_os().skip(1);
    if args.next()? != EXEC {
        return None;
    }
    if let Err(why) = start(&mut args) {
        eprintln!("fastgate: the optional Rust recorder could not start: {why}");
    }
    Some(ExitCode::from(125))
}

fn start(args: &mut impl Iterator<Item = OsString>) -> io::Result<()> {
    let inode = args
        .next()
        .and_then(|arg| arg.to_str()?.parse::<u64>().ok())
        .filter(|id| *id != 0)
        .ok_or(io::ErrorKind::InvalidInput)?;
    let program = args.next().ok_or(io::ErrorKind::InvalidInput)?;
    let root = own_root()?;
    let recorder = crate::cgroup::child(&root, RECORDER)?;
    let stat = fs::fstat(&recorder)?;
    if inode != stat.st_ino || stat.st_nlink == 0 {
        return Err(io::Error::other(
            "the optional recorder cgroup was replaced",
        ));
    }
    place(&recorder, std::process::id())?;
    Err(Command::new(program).args(args).exec())
}

fn own_root() -> io::Result<OwnedFd> {
    let membership = std::fs::read_to_string("/proc/self/cgroup")?;
    let scope = scope_path(&membership, Some(PLAIN))?;
    let path = Path::new("/sys/fs/cgroup").join(scope);
    let root = open_root(&path)?;
    let plain = crate::cgroup::child(&root, PLAIN)?;
    if !read(&plain, "cgroup.procs")?
        .lines()
        .any(|pid| pid.parse::<u32>().ok() == Some(std::process::id()))
    {
        return Err(io::Error::other(
            "the startup helper is outside the expected verdict cgroup",
        ));
    }
    Ok(root)
}

pub(super) fn open_root(path: &Path) -> io::Result<OwnedFd> {
    let scope = fs::open(path, FILE | OFlags::PATH | OFlags::DIRECTORY, Mode::empty())?;
    if fs::fstatfs(&scope)?.f_type != libc::CGROUP2_SUPER_MAGIC {
        return Err(io::Error::other("the target scope is outside cgroup v2"));
    }
    Ok(scope)
}

fn create(root: &OwnedFd, name: &str) -> io::Result<OwnedFd> {
    fs::mkdirat(root, name, Mode::RWXU)?;
    Ok(crate::cgroup::child(root, name)?)
}

fn configure(group: &OwnedFd, limit: u64) -> io::Result<()> {
    write(group, "memory.max", &limit.to_string())?;
    write(group, "memory.oom.group", "1")?;
    let observed = read(group, "memory.max")?.trim().parse::<u64>().ok();
    // Early throttling here would charge prolonged recorder stalls to the enclosing job.
    if observed != Some(limit) || read(group, "memory.high")?.trim() != "max" {
        return Err(io::Error::other(
            "the optional recorder has no verified unthrottled hard memory limit",
        ));
    }
    Ok(())
}

fn count(events: &str, name: &str) -> io::Result<u64> {
    let mut matched = events.lines().filter_map(|line| {
        let (key, value) = line.split_once(' ')?;
        (key == name).then_some(value)
    });
    matched
        .next()
        .and_then(|count| count.parse().ok())
        .filter(|_| matched.next().is_none())
        .ok_or_else(|| io::Error::other(format!("no unique memory event counter for {name}")))
}

fn place(group: &OwnedFd, pid: u32) -> io::Result<()> {
    write(group, "cgroup.procs", &pid.to_string())
}

fn write(group: &OwnedFd, file: &str, data: &str) -> io::Result<()> {
    open_file(group, file, OFlags::WRONLY)?.write_all(data.as_bytes())
}

fn read(group: &OwnedFd, file: &str) -> io::Result<String> {
    let mut value = String::new();
    open_file(group, file, OFlags::RDONLY)?
        .take(64 * 1024)
        .read_to_string(&mut value)?;
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recorder_estimate_reads_the_exact_retired_child_at_its_original_cap() {
        let dir = tempfile::tempdir().unwrap();
        let write = |name, value| std::fs::write(dir.path().join(name), value).unwrap();
        write("cgroup.events", "populated 0");
        write("memory.events.local", "max 3\noom_kill 2");
        write("memory.peak", "960");
        write("memory.max", "1024");
        write("memory.high", "max");
        write("memory.oom.group", "1");
        let fd = || fs::open(dir.path(), OFlags::DIRECTORY, Mode::empty()).unwrap();
        let group = RecorderGroup {
            recorder: Arc::new(fd()),
            verdict: Arc::new(fd()),
            limit: 1024,
            pressure_fault: Arc::default(),
            sampled_resident: Arc::new(AtomicU64::new(420)),
        };
        let measured = group.retired_usage().unwrap();
        assert_eq!(measured.peak, 960);
        assert_eq!(measured.limit, 1024);
        assert_eq!(measured.events.max, 3);
        assert_eq!(measured.events.oom_kill, 2);
        assert_eq!(measured.sampled_resident_proxy, Some(420));
        write("memory.max", "2048");
        assert!(group.retired_usage().is_err());
        write("memory.max", "1024");
        write("cgroup.events", "populated 1");
        assert!(group.retired_usage().is_err());
    }
}
