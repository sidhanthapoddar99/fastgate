//! Supervisors that start under a target's wrap, so that the wrap starts once and every case after
//! it inherits what it set. A wrap may be any program, so the parent takes a supervisor only when
//! the kernel says that the process it started is the one that answers, and that this process runs
//! fastgate itself. A wrap that starts a child, or runs the program inside itself as an emulator or
//! a memory checker does, fails that and starts for each case.

use super::super::{Request, WORKER, WRAP, stopped, transport};
use super::Supervisor;
use crate::isolation::group::{retire, tree};
use crate::process::owned;
use fastgate_base::reaper;
use fastgate_base::sync::lock;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::MemfdFlags;
use rustix::process::{Pid, PidfdFlags, Signal, kill_process_group, pidfd_open};
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io;
use std::os::linux::fs::MetadataExt;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How long a wrap may take to start a supervisor. A slower one starts for each case, whose own
/// time limit then holds for it.
const START: Duration = Duration::from_secs(10);

/// [`START`], shortened only in test builds with `FG_TEST_SHORT_WRAP=1` under `FG_TEST_RUNTIME`.
fn start_limit() -> Duration {
    #[cfg(feature = "test-retirement")]
    if std::env::var_os("FG_TEST_RUNTIME").is_some()
        && std::env::var_os("FG_TEST_SHORT_WRAP").is_some_and(|value| value == "1")
    {
        return Duration::from_secs(1);
    }
    START
}

/// The wraps that cannot carry a supervisor, each with the folder it starts in, so no later case
/// asks them again.
static REFUSED: Mutex<BTreeSet<(Vec<String>, PathBuf)>> = Mutex::new(BTreeSet::new());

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
        let cwd = request.cwd.to_owned();
        if wrap.is_empty() {
            return None;
        }
        let place = (wrap, cwd);
        if lock(&REFUSED).contains(&place) {
            return None;
        }
        let (wrap, cwd) = place;
        Some(Self {
            wrap,
            cwd,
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
        let child = owned::launching(|| reaper::spawn(&mut command))?;
        let whole = start_limit();
        let limit = whole.min(request.cap);
        let answered = answer(&listener, &child, (limit, request.stop));
        let quiet = said.metadata().is_ok_and(|said| said.len() == 0);
        let refused = match answered {
            Ok(Answer::Supervisor(control)) if quiet => {
                return Ok(Some(Supervisor {
                    child: Some(child),
                    control,
                    setting: Some(self),
                }));
            }
            Ok(Answer::Supervisor(control)) => {
                // Without its socket the supervisor ends.
                drop(control);
                super::wait_exit(&child, super::CLEANUP);
                Ok(true)
            }
            // The socket of what answered is closed, so that ends, and then the wrap that waits.
            Ok(Answer::Other) => {
                super::wait_exit(&child, super::CLEANUP);
                Ok(true)
            }
            // A case near the end of its target's time leaves the wrap too little of it to judge.
            Ok(Answer::Silent) => Ok(limit == whole),
            Err(why) => Err(why),
        };
        end(child)?;
        if refused? {
            // The case's own start says what is wrong with the wrap.
            lock(&REFUSED).insert((self.wrap, self.cwd));
        }
        Ok(None)
    }

    /// The wrap as a case would start it, with a supervisor in the case's place. What the wrap
    /// leaves running stays below it, because [`enter`] ran first.
    fn command(&self, name: &str) -> io::Result<Command> {
        let own = transport::clean_supervisor()?;
        let mut command = Command::new(own.get_program());
        command
            .arg(WRAP)
            .args(&self.wrap)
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
    format!("fastgate-case-{}", fastgate_base::time::unique())
}

/// What came of a wrap that should start a supervisor.
enum Answer {
    /// The socket of the supervisor that the wrap became.
    Supervisor(UnixStream),
    /// The wrap ended, or something else answered.
    Other,
    /// Nothing answered in time.
    Silent,
}

fn answer(
    listener: &UnixListener,
    child: &Child,
    (within, stop): (Duration, Option<&dyn Fn() -> bool>),
) -> io::Result<Answer> {
    let pid = Pid::from_child(child);
    let ended = pidfd_open(pid, PidfdFlags::empty())?;
    let limit = Instant::now() + within;
    loop {
        if stop.is_some_and(|stop| stop()) {
            return Err(stopped());
        }
        let left = limit.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(Answer::Silent);
        }
        let wait = match stop {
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
            return Ok(match peer.pid == pid && is_own(pid) {
                true => Answer::Supervisor(control),
                false => Answer::Other,
            });
        }
        if ended {
            return Ok(Answer::Other);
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

/// Ends a wrap that holds no case, with all that is still in its process group. One that cannot be
/// shown gone blocks later launches.
fn end(child: Child) -> io::Result<()> {
    // Not reaped yet, so the number still names this group.
    let _ = kill_process_group(Pid::from_child(&child), Signal::KILL);
    owned::reap(child).map_err(|why| {
        owned::block_launches();
        io::Error::other(why)
    })
}

/// Turns this process into the wrap `words`, below which every process stays that it leaves
/// running, because Linux keeps a subreaper one across the start of another program. Gives why
/// that failed.
pub(in crate::process::native_case) fn enter(
    mut words: impl Iterator<Item = OsString>,
) -> io::Error {
    if let Err(why) = tree::become_subreaper() {
        return io::Error::other(why);
    }
    match words.next() {
        Some(program) => Command::new(program).args(words).exec(),
        None => io::ErrorKind::InvalidInput.into(),
    }
}

/// The supervisor's side: its end of the socket `name`. A library that every program loads, such as
/// one that fakes the time, would change the supervisor's own work, and what the wrap left running
/// would look like a case's, so then it does not answer.
pub(in crate::process::native_case) fn connect(name: &str) -> io::Result<UnixStream> {
    if tree::no_children() != Ok(true) {
        // Without this process they would be fastgate's own children.
        let _ = retire::tree(Duration::ZERO, || {}, |_| ());
        return Err(io::Error::other("the wrap left a process running"));
    }
    let loads = |name| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    if loads("LD_PRELOAD") || loads("LD_AUDIT") {
        return Err(io::Error::other(
            "the wrap loads a library into every program",
        ));
    }
    UnixStream::connect_addr(&SocketAddr::from_abstract_name(name)?)
}
