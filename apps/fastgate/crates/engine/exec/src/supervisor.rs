//! Portable supervision for an owned command and its descendants.

#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "macos")]
use macos as platform;
#[cfg(windows)]
use windows as platform;

use std::{
    ffi::{OsStr, OsString},
    io,
    process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, ExitCode, ExitStatus},
    time::{Duration, Instant},
};

/// A kernel process identifier and the time that process was born.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Identity {
    pub pid: u32,
    pub birth: u64,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Usage {
    pub cpu: Option<Duration>,
    /// Peak aggregate commit on Windows, sampled resident bytes on Darwin.
    pub peak_bytes: Option<u64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Retirement {
    /// The owned containment and every observed descendant have drained.
    Proved,
    /// An escape or unreadable evidence leaves possible work behind.
    Unknown,
}

pub struct Tree {
    inner: platform::Tree,
    pub stdin: Option<ChildStdin>,
    pub stdout: Option<ChildStdout>,
    pub stderr: Option<ChildStderr>,
}

struct Streams {
    stdin: Option<ChildStdin>,
    stdout: Option<ChildStdout>,
    stderr: Option<ChildStderr>,
}

impl Streams {
    fn take(child: &mut Child) -> Self {
        Self {
            stdin: child.stdin.take(),
            stdout: child.stdout.take(),
            stderr: child.stderr.take(),
        }
    }
}

impl Tree {
    /// The optional memory limit is the declared cap for this tree.
    ///
    /// On Windows, use the current fastgate executable or the trusted command
    /// returned by the command builder. Startup waits for membership in this exact Job.
    pub fn spawn(command: &mut Command, memory: Option<u64>) -> io::Result<Self> {
        #[cfg(windows)]
        {
            let mut tree = Self::spawn_held(command, "exec", memory)?;
            tree.release()?;
            Ok(tree)
        }
        #[cfg(target_os = "macos")]
        {
            let (inner, streams) = platform::Tree::spawn(command, memory)?;
            Ok(Self {
                inner,
                stdin: streams.stdin,
                stdout: streams.stdout,
                stderr: streams.stderr,
            })
        }
    }

    /// Starts `command` in a run Job named for `registration`, and holds it before it runs
    /// anything until [`Tree::release`], so the caller can record the tree first.
    #[cfg(windows)]
    pub fn spawn_held(
        command: &mut Command,
        registration: &str,
        memory: Option<u64>,
    ) -> io::Result<Self> {
        let (inner, streams) = platform::Tree::spawn(command, registration, memory)?;
        Ok(Self {
            inner,
            stdin: None,
            stdout: streams.stdout,
            stderr: streams.stderr,
        })
    }

    /// Lets a held tree run, and gives its standard input to the caller.
    #[cfg(windows)]
    pub fn release(&mut self) -> io::Result<()> {
        self.stdin = self.inner.release()?;
        Ok(())
    }

    pub fn id(&self) -> u32 {
        self.identity().pid
    }

    pub fn identity(&self) -> Identity {
        self.inner.identity()
    }

    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        self.inner.try_wait()
    }

    pub fn stop(&mut self) -> io::Result<()> {
        self.inner.stop()
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn stop_local(&mut self) -> io::Result<()> {
        self.inner.stop_local()
    }

    /// Wait for retirement after a normal exit or a request to stop.
    pub fn retire(&mut self, deadline: Instant) -> io::Result<Retirement> {
        self.inner.retire(deadline)
    }

    pub fn usage(&self) -> Usage {
        self.inner.usage()
    }

    /// True when the monitored tree had to be stopped at an advisory memory cap.
    pub fn memory_exceeded(&self) -> bool {
        self.inner.memory_exceeded()
    }

    pub fn contains(&self, identity: Identity) -> io::Result<bool> {
        verify_member(self.inner.membership_key(), identity)
    }

    /// A platform containment identifier. Authentication also needs the exact process birth.
    pub fn membership_key(&self) -> Option<&str> {
        Some(self.inner.membership_key())
    }
}

pub fn identity(pid: u32) -> io::Result<Identity> {
    platform::identity(pid)
}

pub fn verify_member(key: &str, identity: Identity) -> io::Result<bool> {
    platform::verify_member(key, identity)
}

/// Construct the command to supervise while keeping the caller's stdio and environment.
pub fn command(program: &OsStr, args: &[OsString]) -> io::Result<Command> {
    platform::command(program, args)
}

/// Bind the producer's executable to its explicit search path before the OS can add search roots.
pub fn command_with_path(
    program: &str,
    args: &[OsString],
    cwd: &std::path::Path,
    search: &OsStr,
) -> io::Result<Command> {
    let path = fastgate_base::executable::candidates(cwd, search, program)
        .find(|path| {
            !fastgate_base::forbidden(path) && fastgate_base::executable::is_executable(path)
        })
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "executable absent from workload PATH",
            )
        })?;
    let resolved = path.canonicalize()?;
    if fastgate_base::forbidden(&resolved) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "executable resolves through a private path",
        ));
    }
    command(path.as_os_str(), args)
}

/// On Windows the launcher checks exact membership before interpreting its arguments.
pub fn enter() -> io::Result<()> {
    platform::enter()
}

/// Run the trusted Windows bootstrap for an external program.
pub fn dispatch() -> Option<ExitCode> {
    platform::dispatch()
}
