//! A little gate process waits for the final admission decision. Its close-on-exec socket
//! tells the launcher when executable lookup and exec have finished.

use crate::machine::units::systemd::client;
pub(crate) use crate::machine::units::systemd::client::{signal_child, stop};
use std::ffi::{OsStr, OsString};
use std::io::{self, Read, Write};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::process::{Child, Command};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub(crate) const PAYLOAD: &str = "--fastgate-payload";

/// The byte that lets a gate become its payload.
const GRANT: u8 = b'y';
/// As [`GRANT`], for a payload that gives way to the machine's other programs.
const LOW_GRANT: u8 = b'l';

/// Whether a launcher that leads its own process group keeps a witness of its members: it
/// reaps them itself, and recovery signals them by the witness after it dies.
pub(crate) const GROUP_WITNESS: bool = true;

/// The run's payload: the gate process, which execs the command once authorized.
pub(crate) type Payload = Child;

/// No policer runs here: the kernel holds the run's memory cap, and its kills are read from the
/// run's unit instead.
pub(crate) fn policed_kill(_payload: &Payload) -> Option<(u64, u64)> {
    None
}

/// The run's tree here is a slice or a process group, which keeps no proof of being empty.
pub(crate) fn note_empty(_payload: &Payload, _file: &std::path::Path) -> Result<(), String> {
    Ok(())
}

/// A run's unit the launcher makes itself. Here the starter makes the slice, or the launcher leads
/// its process group, so the launcher never makes one.
#[derive(Clone)]
pub(crate) enum LeaseUnit {}

/// The launcher makes no unit here, so `ask` is never read.
pub(crate) fn lease_unit(
    ask: impl FnOnce() -> Result<crate::machine::units::LeaseAsk, String>,
    deadline: Instant,
) -> Result<Option<LeaseUnit>, String> {
    let _ = (ask, deadline);
    Ok(None)
}

/// A launcher here names its tree by its slice or its process group, never by a unit handle.
pub(crate) fn own_unit() -> Option<fastgate_exec::isolation::handle::Handle> {
    None
}

pub(crate) const SPAWN_TIMEOUT: Duration = Duration::from_secs(3);
const POLL: Duration = Duration::from_millis(5);

pub(crate) fn spawn(cmd: Command, deadline: Option<Instant>) -> io::Result<Child> {
    spawn_if(cmd, deadline, || true)
}

pub(crate) fn spawn_if(
    cmd: Command,
    deadline: Option<Instant>,
    permitted: impl FnOnce() -> bool + Send + 'static,
) -> io::Result<Child> {
    let limit = Instant::now() + SPAWN_TIMEOUT;
    client::spawn_if(cmd, deadline.map_or(limit, |end| end.min(limit)), permitted)
}

/// A child that never received startup permission must exit before its slice is retired.
pub(crate) fn retire_unsubmitted(mut child: Child, deadline: Option<Instant>) -> io::Result<()> {
    let limit = deadline.map_or(SPAWN_TIMEOUT, |end| {
        SPAWN_TIMEOUT.min(end.saturating_duration_since(Instant::now()))
    });
    let pin = crate::machine::procs::pin(child.id()).map_err(io::Error::other)?;
    client::signal_child(&child, crate::machine::procs::Signal::KILL)?;
    if crate::machine::procs::exited_within(&pin, limit).map_err(io::Error::other)? {
        child.wait()?;
        Ok(())
    } else {
        let _ = std::thread::Builder::new().spawn(move || child.wait());
        Err(timeout())
    }
}

/// What `Foreground::answer` decided for a waiting launcher.
#[derive(Debug)]
pub(crate) enum ForegroundReply {
    /// The launcher has not connected yet.
    Waiting,
    /// Start was denied (interrupted before authorization).
    Denied,
    /// Start was granted; keeping `OwnerHold` alive keeps the starter-death link open.
    Granted(OwnerHold),
}

/// Starter-side handle of the foreground link. Dropping it or killing the starter closes the
/// socket and wakes the launcher immediately.
#[derive(Debug)]
pub(crate) struct OwnerHold(#[allow(dead_code)] UnixStream);

/// Launcher-side watch over the foreground starter and an optional private-queue test owner.
pub(crate) struct OwnerLife {
    stream: Option<UnixStream>,
    test_owner: Option<rustix::fd::OwnedFd>,
    already_gone: bool,
}

/// What woke the supervisor while waiting on the payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WaitEvent {
    ChildExited,
    OwnerGone,
    #[allow(dead_code)]
    OwnerWatchError(String),
    Timeout,
}

impl OwnerLife {
    /// Attaches the test harness's owner process when running under a private test runtime.
    pub(crate) fn with_test_owner(owner: Option<Self>) -> Result<Option<Self>, String> {
        let Some((pid, birth)) = test_owner_from_env() else {
            return Ok(owner);
        };
        let (test_owner, already_gone) = match fastgate_base::process::linux::pin(pid) {
            Ok(fd) if fastgate_base::process::linux::start_ticks(pid) == Some(birth) => {
                (Some(fd), false)
            }
            Ok(_) => (None, true),
            Err(_) if fastgate_base::process::linux::start_ticks(pid) != Some(birth) => {
                (None, true)
            }
            Err(why) => return Err(format!("could not watch test owner {pid}: {why}")),
        };
        let mut life = owner.unwrap_or(Self {
            stream: None,
            test_owner: None,
            already_gone: false,
        });
        life.test_owner = test_owner;
        life.already_gone |= already_gone;
        Ok(Some(life))
    }
}

fn test_owner_from_env() -> Option<(u32, u64)> {
    std::env::var_os("FG_TEST_RUNTIME")?;
    let raw = std::env::var("FG_TEST_OWNER").ok()?;
    let (pid, birth) = raw.split_once(':')?;
    Some((pid.parse().ok()?, birth.parse().ok()?))
}

/// Waits for either the payload's pidfd or an owner death event (foreground starter socket close
/// or test-owner exit), up to `wait`.
pub(crate) fn wait_child_or_owner(
    pidfd: &rustix::fd::OwnedFd,
    owner: Option<&OwnerLife>,
    wait: Duration,
) -> Result<WaitEvent, String> {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    if owner.is_some_and(|life| life.already_gone) {
        return Ok(WaitEvent::OwnerGone);
    }
    let dummy = PollFd::new(pidfd, PollFlags::IN);
    let mut fds = [dummy.clone(), dummy.clone(), dummy];
    let mut len = 1;
    if let Some(life) = owner {
        if let Some(stream) = &life.stream {
            fds[len] = PollFd::new(stream, PollFlags::IN | PollFlags::HUP | PollFlags::ERR);
            len += 1;
        }
        if let Some(test_owner) = &life.test_owner {
            fds[len] = PollFd::new(test_owner, PollFlags::IN);
            len += 1;
        }
    }
    let timeout = Timespec::try_from(wait).map_err(|e| e.to_string())?;
    match poll(&mut fds[..len], Some(&timeout)) {
        Ok(0) => Ok(WaitEvent::Timeout),
        Ok(_) => {
            if !fds[0].revents().is_empty() {
                Ok(WaitEvent::ChildExited)
            } else if fds[1..len].iter().any(|fd| !fd.revents().is_empty()) {
                Ok(WaitEvent::OwnerGone)
            } else {
                Ok(WaitEvent::Timeout)
            }
        }
        Err(rustix::io::Errno::INTR) => Ok(WaitEvent::Timeout),
        Err(e) => Err(e.to_string()),
    }
}

/// An observed launch obtains its last permission from the process that catches the user's
/// interrupt. The per-receipt socket has no authority over an enclosing lease.
#[derive(Debug)]
pub(crate) struct Foreground {
    pub(crate) name: String,
    listener: UnixListener,
    asked: Arc<AtomicBool>,
}

impl Foreground {
    pub(crate) fn listen(ack: &std::path::Path, asked: Arc<AtomicBool>) -> io::Result<Self> {
        let (_, nonce) = crate::launch::ack_name(ack)
            .split_once('+')
            .ok_or_else(|| io::Error::other("the receipt has no launch nonce"))?;
        let name = format!("fastgate-start-{}-{nonce}", std::process::id());
        let listener = UnixListener::bind_addr(&address(OsStr::new(&name))?)?;
        listener.set_nonblocking(true)?;
        Ok(Self {
            name,
            listener,
            asked,
        })
    }

    /// Delivers the one launch decision and keeps the connected socket open when granted so
    /// starter death wakes the launcher immediately.
    pub(crate) fn answer(&self, launcher: u32) -> io::Result<ForegroundReply> {
        let mut stream = match self.listener.accept() {
            Ok((stream, _)) => stream,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                return Ok(ForegroundReply::Waiting);
            }
            Err(e) => return Err(e),
        };
        verify_peer(&stream, launcher)?;
        stream.set_write_timeout(Some(SPAWN_TIMEOUT))?;
        if self.asked.load(Ordering::Relaxed) {
            stream.write_all(b"n")?;
            return Ok(ForegroundReply::Denied);
        }
        stream.write_all(b"y")?;
        Ok(ForegroundReply::Granted(OwnerHold(stream)))
    }

    /// Wake on either the launcher's exit or its request for permission.
    pub(crate) fn exited_within(
        &self,
        pidfd: &rustix::fd::OwnedFd,
        wait: Duration,
    ) -> io::Result<bool> {
        use rustix::event::{PollFd, PollFlags, Timespec, poll};
        let mut fds = [
            PollFd::new(pidfd, PollFlags::IN),
            PollFd::new(&self.listener, PollFlags::IN),
        ];
        let timeout = Timespec::try_from(wait).map_err(io::Error::other)?;
        match poll(&mut fds, Some(&timeout)) {
            Ok(_) => Ok(!fds[0].revents().is_empty()),
            Err(rustix::io::Errno::INTR) => Ok(false),
            Err(e) => Err(e.into()),
        }
    }
}

pub(crate) const FOREGROUND: &str = "--fastgate-foreground";

pub(crate) fn foreground_permits(
    name: &str,
    deadline: Option<Instant>,
) -> io::Result<Option<OwnerLife>> {
    let starter = name
        .strip_prefix("fastgate-start-")
        .and_then(|suffix| suffix.split_once('-'))
        .and_then(|(pid, _)| pid.parse().ok())
        .ok_or_else(|| io::Error::other("the foreground starter identity is invalid"))?;
    let limit = deadline.map_or(SPAWN_TIMEOUT, |end| {
        SPAWN_TIMEOUT.min(end.saturating_duration_since(Instant::now()))
    });
    if limit.is_zero() {
        return Err(timeout());
    }
    let mut stream = UnixStream::connect_addr(&address(OsStr::new(name))?)?;
    verify_peer(&stream, starter)?;
    stream.set_read_timeout(Some(limit))?;
    let mut reply = [0];
    stream.read_exact(&mut reply)?;
    match reply {
        [b'y'] => Ok(Some(OwnerLife {
            stream: Some(stream),
            test_owner: None,
            already_gone: false,
        })),
        [b'n'] => Ok(None),
        _ => Err(io::Error::other("invalid foreground authorization")),
    }
}

fn verify_peer(stream: &UnixStream, expected: u32) -> io::Result<()> {
    let peer = rustix::net::sockopt::socket_peercred(stream)?;
    if peer.pid.as_raw_nonzero().get() as u32 != expected || peer.uid != rustix::process::geteuid()
    {
        return Err(io::Error::other("unexpected peer on the launch handoff"));
    }
    Ok(())
}

pub(crate) struct Handoff {
    listener: UnixListener,
    name: String,
    low: bool,
}

impl Handoff {
    /// The gate of a payload, which gives way to the machine's other programs when it is `low`.
    pub(crate) fn prepare(
        receipt: &std::path::Path,
        unit: Option<LeaseUnit>,
        low: bool,
    ) -> io::Result<Self> {
        if let Some(unit) = unit {
            match unit {}
        }
        let (_, name) = crate::launch::ack_name(receipt)
            .split_once('+')
            .ok_or_else(|| io::Error::other("the receipt has no launch nonce"))?;
        let name = format!("fastgate-exec-{}-{name}", std::process::id());
        let listener = UnixListener::bind_addr(&address(OsStr::new(&name))?)?;
        listener.set_nonblocking(true)?;
        Ok(Self {
            listener,
            name,
            low,
        })
    }

    pub(crate) fn command(&self, launcher: &[OsString], argv: &[OsString]) -> Command {
        let mut cmd = Command::new(&launcher[0]);
        cmd.args(&launcher[1..])
            .arg(PAYLOAD)
            .arg(&self.name)
            .args(argv);
        cmd
    }

    /// Starts the gate process.
    pub(crate) fn spawn(&self, cmd: Command, deadline: Option<Instant>) -> io::Result<Payload> {
        spawn(cmd, deadline)
    }

    pub(crate) fn peer(self, payload: &Payload, deadline: Option<Instant>) -> io::Result<Pending> {
        let expected = payload.id();
        let limit = Instant::now() + SPAWN_TIMEOUT;
        let deadline = deadline.map_or(limit, |end| end.min(limit));
        let stream = loop {
            match self.listener.accept() {
                Ok((stream, _)) => break stream,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                    fastgate_base::trace::record_poll_wakeup();
                    std::thread::sleep(POLL);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Err(timeout()),
                Err(e) => return Err(e),
            }
        };
        verify_peer(&stream, expected)?;
        stream.set_read_timeout(Some(SPAWN_TIMEOUT))?;
        stream.set_write_timeout(Some(SPAWN_TIMEOUT))?;
        Ok(Pending {
            stream,
            grant: if self.low { LOW_GRANT } else { GRANT },
        })
    }
}

/// The verified gate is still waiting for a byte. Dropping it revokes the start.
pub(crate) struct Pending {
    stream: UnixStream,
    grant: u8,
}

impl Pending {
    pub(crate) fn authorize(self) -> io::Result<ExecProof> {
        (&self.stream).write_all(&[self.grant])?;
        Ok(ExecProof(self.stream))
    }
}

pub(crate) struct ExecProof(UnixStream);

impl ExecProof {
    pub(crate) fn confirm(mut self) -> io::Result<bool> {
        let limit = self.0.read_timeout()?.unwrap_or(SPAWN_TIMEOUT);
        confirm_exec(Instant::now() + limit, |left, state| {
            self.0.set_read_timeout(Some(left))?;
            self.0.read(state)
        })
    }
}

fn confirm_exec(
    deadline: Instant,
    mut read: impl FnMut(Duration, &mut [u8; 1]) -> io::Result<usize>,
) -> io::Result<bool> {
    let mut state = [0];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(timeout());
        }
        match read(left, &mut state) {
            Ok(0) => return Ok(true),
            Ok(_) if state == *b"f" => return Ok(false),
            Ok(_) => return Err(io::Error::other("invalid exec receipt")),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
}

pub(crate) fn run(args: &[OsString]) -> i32 {
    let [name, executable, argv @ ..] = args else {
        return 3;
    };
    let mut proof = match address(name).and_then(|addr| UnixStream::connect_addr(&addr)) {
        Ok(proof) => proof,
        Err(_) => return 3,
    };
    let mut grant = [0];
    if proof.read_exact(&mut grant).is_err() {
        return 3;
    }
    match grant {
        [GRANT] => {}
        // Linux keeps a priority for each thread, so only this one, which becomes the payload, can
        // lower it.
        [LOW_GRANT] => crate::machine::procs::give_way(None),
        _ => return 3,
    }
    yield_to_the_launcher_in_an_oom();
    let _ = fastgate_base::launch::replace(Command::new(executable).args(argv));
    let _ = proof.write_all(b"f");
    3
}

/// The kernel's highest `oom_score_adj`: a process with it is killed for memory before one with a
/// lower score, whatever their sizes, unless that one holds nearly all the memory under the cap.
const OOM_SCORE_ADJ_MAX: &str = "1000";

/// Has the kernel kill the payload, and every process it starts, before its launcher when the run
/// runs out of memory. The launcher shares the run's scope, and its watch is what ends the scope
/// whole on a kill and its receipt what records the run's end. Ranked by size alone, the launcher
/// can be the largest process left: right after a kill, the victim's memory is still charged while
/// it exits, so any read the launcher makes is charged to the full scope and has the kernel choose
/// again, and the launcher then dies before its watch ends the rest. Any process may raise its own
/// score, and what it starts inherits it. A host that refuses the write keeps the kernel's order,
/// and the waiter's watch outside the scope still ends the scope.
fn yield_to_the_launcher_in_an_oom() {
    let _ = std::fs::OpenOptions::new()
        .write(true)
        .open("/proc/self/oom_score_adj")
        .and_then(|mut score| score.write_all(OOM_SCORE_ADJ_MAX.as_bytes()));
}

fn address(name: &OsStr) -> io::Result<SocketAddr> {
    SocketAddr::from_abstract_name(name.as_encoded_bytes())
}

fn timeout() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "launch handoff deadline elapsed")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn foreground_refuses_the_gate_after_its_own_interrupt() {
        let flag = Arc::new(AtomicBool::new(false));
        let nonce = format!("t+approval-{}", std::process::id());
        let approval =
            Foreground::listen(std::path::Path::new(&nonce), flag.clone()).expect("listen");
        let addr = approval.name.clone();
        let worker = std::thread::spawn(move || foreground_permits(&addr, None));
        flag.store(true, Ordering::Relaxed);
        let deadline = Instant::now() + SPAWN_TIMEOUT;
        while matches!(
            approval
                .answer(std::process::id())
                .expect("reply to launch gate"),
            ForegroundReply::Waiting
        ) {
            assert!(
                Instant::now() < deadline,
                "launcher did not ask for permission"
            );
            std::thread::sleep(POLL);
        }
        assert!(worker.join().unwrap().expect("valid refusal").is_none());
    }

    #[test]
    fn dropping_owner_hold_wakes_wait_with_owner_gone() {
        let flag = Arc::new(AtomicBool::new(false));
        let nonce = format!("t+owner-life-{}", std::process::id());
        let approval = Foreground::listen(std::path::Path::new(&nonce), flag).expect("listen");
        let addr = approval.name.clone();
        let worker = std::thread::spawn(move || foreground_permits(&addr, None));
        let deadline = Instant::now() + SPAWN_TIMEOUT;
        let hold = loop {
            match approval.answer(std::process::id()).expect("reply") {
                ForegroundReply::Waiting => {
                    assert!(Instant::now() < deadline);
                    std::thread::sleep(POLL);
                }
                ForegroundReply::Granted(hold) => break hold,
                ForegroundReply::Denied => panic!("expected grant"),
            }
        };
        let life = worker.join().unwrap().expect("grant").expect("owner life");
        let me = fastgate_base::process::linux::pin(std::process::id()).expect("pin self");
        assert_eq!(
            wait_child_or_owner(&me, Some(&life), Duration::from_millis(10)).expect("poll"),
            WaitEvent::Timeout
        );
        drop(hold);
        assert_eq!(
            wait_child_or_owner(&me, Some(&life), Duration::from_secs(1)).expect("poll"),
            WaitEvent::OwnerGone
        );
    }

    #[test]
    fn a_revoked_pending_handoff_cannot_execute_late() {
        let d = tempfile::tempdir().expect("temp");
        let ready = d.path().join("ran");
        let gate =
            Handoff::prepare(&d.path().join("test+revoked.ack"), None, false).expect("handoff");
        let name = gate.name.clone().into();
        drop(gate);
        assert_eq!(
            run(&[name, "touch".into(), ready.clone().into_os_string()]),
            3
        );
        assert!(!ready.exists());
    }
}

#[cfg(test)]
mod proof_tests {
    use super::*;

    #[test]
    fn an_interrupted_read_retries_with_the_original_exec_deadline() {
        let (mut reader, writer) = UnixStream::pair().expect("pair");
        drop(writer);
        let deadline = Instant::now() + SPAWN_TIMEOUT;
        let mut first_timeout = None;
        let confirmed = confirm_exec(deadline, |left, state| {
            if let Some(first) = first_timeout {
                assert!(left <= first);
                reader.set_read_timeout(Some(left))?;
                reader.read(state)
            } else {
                first_timeout = Some(left);
                Err(io::ErrorKind::Interrupted.into())
            }
        });
        assert!(confirmed.expect("EOF after an interrupted read"));
    }

    #[test]
    fn placement_alone_does_not_confirm_exec() {
        let (reader, _parked) = UnixStream::pair().expect("pair");
        reader
            .set_read_timeout(Some(Duration::from_millis(20)))
            .expect("deadline");
        assert!(
            ExecProof(reader).confirm().is_err(),
            "the exec descriptor remains open"
        );
    }

    #[test]
    fn an_explicit_exec_failure_and_exec_eof_are_distinct() {
        let (reader, mut writer) = UnixStream::pair().expect("pair");
        writer.write_all(b"f").expect("exec failed");
        assert!(!ExecProof(reader).confirm().expect("valid phase"));
        let (reader, writer) = UnixStream::pair().expect("pair");
        drop(writer);
        assert!(ExecProof(reader).confirm().expect("closed on exec"));
    }
}
