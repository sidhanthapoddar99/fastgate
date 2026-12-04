//! Two memory domains inside an otherwise empty delegated target scope.

use super::{FILE, open_file, scope_path, wait_empty};
use rustix::fd::OwnedFd;
use rustix::fs::{self, Mode, OFlags};
use std::ffi::{OsStr, OsString};
use std::io::{self, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, ExitCode};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

mod pressure;
pub use pressure::PressureWatch;

const PLAIN: &str = "verdict";
const RECORDER: &str = "rust-recorder";
const EXEC: &str = "__fastgate-rust-recorder-exec";

/// The optional producer and detached runtime recorders share one exact memory cgroup.
#[derive(Clone)]
pub struct RecorderGroup {
    recorder: Arc<OwnedFd>,
    verdict: Arc<OwnedFd>,
    pressure_fault: Arc<OnceLock<String>>,
}

/// Counters read from the retired recorder child, excluding the verdict and parent groups.
pub struct RecorderMemory {
    pub max: u64,
    pub oom_kill: u64,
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
                pressure_fault: Arc::default(),
            },
        ))
    }

    /// Called by the startup gate before the child can exec a recorder or any Cargo work.
    pub(in crate::process::capture) fn place(&self, pid: u32) -> io::Result<()> {
        self.check_pressure()?;
        place(&self.recorder, pid)
    }

    pub fn watch_pressure(&self) -> io::Result<PressureWatch> {
        PressureWatch::start(Arc::clone(&self.recorder), Arc::clone(&self.pressure_fault))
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
