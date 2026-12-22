//! Supervisors that start under a target's wrap, so that the wrap starts once and every case after
//! it inherits what it set. A wrap may be any program, so the parent takes a supervisor only when
//! the kernel says that the process it started is the one that answers, and that this process runs
//! fastgate itself. A wrap that starts a child, or runs the program inside itself as an emulator or
//! a memory checker does, fails that and starts for each case.

use super::super::{Request, WORKER, stopped, transport};
use super::Supervisor;
use crate::process::owned;
use fastgate_base::reaper;
use fastgate_base::sync::lock;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::MemfdFlags;
use rustix::process::{Pid, PidfdFlags, Signal, kill_process_group, pidfd_open};
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io;
use std::os::linux::fs::MetadataExt;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

/// The wraps that cannot carry a supervisor, so no later case asks them again.
static REFUSED: Mutex<BTreeSet<Vec<String>>> = Mutex::new(BTreeSet::new());

/// All that a case gets from the wrap and before it. Cases with equal ones can share a supervisor.
#[derive(PartialEq, Eq)]
pub(super) struct Setting {
    wrap: Vec<String>,
    cwd: PathBuf,
    environment: Vec<(String, String)>,
    isolated: bool,
    removed: Vec<String>,
}

impl Setting {
    /// The setting of a case whose wrap may start a supervisor.
    pub(super) fn of(request: &Request<'_>) -> Option<Self> {
        let wrap = request.argv.get(..request.wrap)?.to_vec();
        if wrap.is_empty() || lock(&REFUSED).contains(&wrap) {
            return None;
        }
        Some(Self {
            wrap,
            cwd: request.cwd.to_owned(),
            environment: request.environment.to_vec(),
            isolated: request.isolated,
            removed: request.removed.iter().map(ToString::to_string).collect(),
        })
    }

    /// Starts a supervisor under the wrap, or gives none when the wrap cannot carry one.
    pub(super) fn start(self, request: &Request<'_>) -> io::Result<Option<Supervisor>> {
        let name = name();
        let listener = UnixListener::bind_addr(&SocketAddr::from_abstract_name(&name)?)?;
        let said = File::from(rustix::fs::memfd_create("wrap", MemfdFlags::CLOEXEC)?);
        let mut command = self.command(&name)?;
        command
            .stdin(Stdio::null())
            .stdout(Stdio::from(said.try_clone()?))
            .stderr(Stdio::from(said.try_clone()?))
            .process_group(0);
        fastgate_base::trace::record_child_process();
        let Ok(child) = owned::launching(|| reaper::spawn(&mut command)) else {
            // The case's own start says what is wrong with the wrap.
            return Ok(self.refuse());
        };
        let answered = answer(&listener, &child, request);
        let quiet = said.metadata().is_ok_and(|said| said.len() == 0);
        match answered {
            Ok(Some(control)) if quiet => Ok(Some(Supervisor {
                child: Some(child),
                control,
                setting: Some(self),
            })),
            answered => {
                // Without its socket a supervisor ends, and then a wrap that waited for it.
                let stop = answered.err();
                drop(listener);
                end(child)?;
                match stop {
                    Some(why) => Err(why),
                    None => Ok(self.refuse()),
                }
            }
        }
    }

    fn refuse(self) -> Option<Supervisor> {
        lock(&REFUSED).insert(self.wrap);
        None
    }

    /// The wrap as a case would start it, with a supervisor in the case's place.
    fn command(&self, name: &str) -> io::Result<Command> {
        let own = transport::clean_supervisor()?;
        let mut command = Command::new(&self.wrap[0]);
        command
            .args(&self.wrap[1..])
            .arg(own.get_program())
            .args([WORKER, name])
            .current_dir(&self.cwd);
        if self.isolated {
            command.env_clear();
        } else {
            for (key, value) in own.get_envs() {
                if value.is_none() {
                    command.env_remove(key);
                }
            }
            for name in &self.removed {
                command.env_remove(name);
            }
        }
        let environment = self.environment.iter().map(|(name, value)| (name, value));
        command.envs(environment);
        Ok(command)
    }
}

/// A name no other supervisor of this machine has.
fn name() -> String {
    static STARTED: AtomicU64 = AtomicU64::new(0);
    let start = STARTED.fetch_add(1, Ordering::Relaxed);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let now = now.map_or(0, |now| now.as_nanos());
    format!("fastgate-case-{}-{start}-{now}", std::process::id())
}

/// The socket of the supervisor that `child` became, or none when the wrap ended, took the case's
/// whole time, or something else answered.
fn answer(
    listener: &UnixListener,
    child: &Child,
    request: &Request<'_>,
) -> io::Result<Option<UnixStream>> {
    let pid = Pid::from_child(child);
    let ended = pidfd_open(pid, PidfdFlags::empty())?;
    let limit = Instant::now() + request.cap;
    loop {
        if request.stop.is_some_and(|stop| stop()) {
            return Err(stopped());
        }
        let left = limit.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(None);
        }
        let wait = match request.stop {
            Some(_) => left.min(super::exchange::STOP_POLL),
            None => left,
        };
        let wait = Timespec::try_from(wait).map_err(io::Error::other)?;
        let mut fds = [
            PollFd::new(listener, PollFlags::IN),
            PollFd::new(&ended, PollFlags::IN),
        ];
        match poll(&mut fds, Some(&wait)) {
            Ok(_) | Err(rustix::io::Errno::INTR) => {}
            Err(why) => return Err(why.into()),
        }
        let [asks, ended] = fds.map(|fd| !fd.revents().is_empty());
        if asks {
            let (control, _) = listener.accept()?;
            let peer = rustix::net::sockopt::socket_peercred(&control)?;
            return Ok((peer.pid == pid && is_own(pid)).then_some(control));
        }
        if ended {
            return Ok(None);
        }
    }
}

/// Whether the process runs this very program, and no other that has it as its guest.
fn is_own(pid: Pid) -> bool {
    let file = |path: String| {
        let found = fs::metadata(path).ok()?;
        Some((found.st_dev(), found.st_ino()))
    };
    let runs = file(format!("/proc/{}/exe", pid.as_raw_nonzero()));
    runs.is_some() && runs == file("/proc/self/exe".into())
}

/// Ends a wrap that holds no case, with all that is still in its process group.
fn end(child: Child) -> io::Result<()> {
    super::wait_exit(&child, super::CLEANUP);
    // Not reaped yet, so the number still names this group.
    let _ = kill_process_group(Pid::from_child(&child), Signal::KILL);
    owned::reap(child).map_err(io::Error::other)
}

/// The supervisor's side: its end of the socket `name`. A library that every program loads, such as
/// one that fakes the time, would change the supervisor's own work, and what the wrap left running
/// would look like a case's, so then it does not answer.
pub(in crate::process::native_case) fn connect(name: &str) -> io::Result<UnixStream> {
    let loads = |name| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    if loads("LD_PRELOAD") || loads("LD_AUDIT") {
        return Err(io::Error::other(
            "the wrap loads a library into every program",
        ));
    }
    if crate::isolation::group::tree::no_children() != Ok(true) {
        return Err(io::Error::other("the wrap left a process running"));
    }
    UnixStream::connect_addr(&SocketAddr::from_abstract_name(name)?)
}
