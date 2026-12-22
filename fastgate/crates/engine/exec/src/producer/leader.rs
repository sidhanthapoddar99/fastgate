//! A producer's first process, watched for its end without being reaped, so its process ID, and on
//! Unix its group's, stay its own until the launcher reaps it after its whole tree retired.

use std::io::Read;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

/// One output stream of a producer, as its backend hands it over.
pub type Stream = Box<dyn Read + Send>;

/// A producer's first process, not yet reaped.
pub struct Leader {
    os: LeaderOs,
}

enum LeaderOs {
    /// A std child, watched with `waitid(WNOWAIT)`.
    #[cfg(unix)]
    Child(std::process::Child),
    /// A process in a Job, watched through its handle.
    #[cfg(windows)]
    Job(windows::JobLeader),
    /// A group leader in the run's session, kept unreaped by its group.
    #[cfg(target_os = "macos")]
    Darwin(macos::DarwinLeader),
}

/// How a leader ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ending {
    /// It exited with this code.
    Exited(i32),
    /// A signal of this number ended it.
    Signaled(i32),
}

/// A started producer: its leader and the output streams its backend gave.
pub struct Producer {
    pub(crate) leader: Leader,
    pub(crate) out: Option<Stream>,
    pub(crate) err: Option<Stream>,
    /// How long its start waited for its place, such as a systemd scope. No limit of its own and no
    /// measure of its run counts this.
    pub(crate) placing: std::time::Duration,
}

impl Producer {
    /// A producer whose leader is a std child, with the child's piped output.
    #[cfg(unix)]
    pub fn from_child(mut child: std::process::Child) -> Self {
        let out = child.stdout.take().map(|s| Box::new(s) as Stream);
        let err = child.stderr.take().map(|s| Box::new(s) as Stream);
        Self {
            leader: Leader {
                os: LeaderOs::Child(child),
            },
            out,
            err,
            placing: std::time::Duration::ZERO,
        }
    }

    /// A producer that went through its gate.
    #[cfg(target_os = "linux")]
    pub(crate) fn opened(started: crate::process::owned::Opened) -> Self {
        Self {
            placing: started.placing,
            ..Self::from_child(started.child)
        }
    }

    /// The process ID of its leader.
    pub fn id(&self) -> u32 {
        self.leader.id()
    }
}

impl Leader {
    pub fn id(&self) -> u32 {
        match self.os {
            #[cfg(unix)]
            LeaderOs::Child(ref child) => child.id(),
            #[cfg(windows)]
            LeaderOs::Job(ref job) => job.id(),
            #[cfg(target_os = "macos")]
            LeaderOs::Darwin(ref darwin) => darwin.id(),
        }
    }

    /// Blocks until the leader ended, and says how, leaving it unreaped.
    pub(crate) fn wait_ended(&self) -> Result<Ending, String> {
        match self.os {
            #[cfg(unix)]
            LeaderOs::Child(ref child) => wait_child(child.id()),
            #[cfg(windows)]
            LeaderOs::Job(ref job) => job.wait_ended(),
            #[cfg(target_os = "macos")]
            LeaderOs::Darwin(ref darwin) => darwin.wait_ended(),
        }
    }
}

#[cfg(unix)]
fn wait_child(pid: u32) -> Result<Ending, String> {
    use rustix::process::{Pid, WaitId, WaitIdOptions, waitid};
    let pid = i32::try_from(pid)
        .ok()
        .and_then(Pid::from_raw)
        .ok_or_else(|| format!("the child's exit could not be seen: {pid} is no process ID"))?;
    let flags = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT;
    loop {
        match waitid(WaitId::Pid(pid), flags) {
            Ok(Some(status)) => {
                if let Some(code) = status.exit_status() {
                    return Ok(Ending::Exited(code));
                }
                if let Some(signal) = status.terminating_signal() {
                    return Ok(Ending::Signaled(signal));
                }
            }
            Ok(None) | Err(rustix::io::Errno::INTR) => {}
            Err(e) => return Err(format!("the child's exit could not be seen: {e}")),
        }
    }
}

impl std::fmt::Debug for Leader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Leader").field("pid", &self.id()).finish()
    }
}

impl std::fmt::Debug for Exited {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Exited").field(&self.0).finish()
    }
}

/// A leader the drain let go of, not yet reaped: it ended, or a monitor failed and the kill was
/// asked for. Reaping it releases its process ID, so it is reaped only once its tree retired.
pub struct Exited(pub(crate) Leader);

impl Exited {
    pub fn id(&self) -> u32 {
        self.0.id()
    }

    /// The std child behind a Linux leader, for the callers that wait on it themselves.
    #[cfg(target_os = "linux")]
    pub(crate) fn into_child(self) -> std::process::Child {
        match self.0.os {
            LeaderOs::Child(child) => child,
        }
    }
}

/// Reaps a leader. On Linux the register of direct children releases its process ID under the
/// same lock its signals take.
pub fn reap(exited: Exited) -> Result<(), String> {
    match exited.0.os {
        #[cfg(target_os = "linux")]
        LeaderOs::Child(child) => crate::process::owned::reap(child),
        #[cfg(all(unix, not(target_os = "linux")))]
        LeaderOs::Child(mut child) => {
            let pid = child.id();
            child
                .wait()
                .map(|_| ())
                .map_err(|e| format!("child {pid} could not be reaped: {e}"))
        }
        #[cfg(windows)]
        LeaderOs::Job(job) => job.reap(),
        #[cfg(target_os = "macos")]
        LeaderOs::Darwin(darwin) => darwin.reap(),
    }
}
