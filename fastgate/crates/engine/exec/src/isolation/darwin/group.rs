//! A process group this process starts and holds: a target's or a case's unit. The leader is
//! started in a group of its own, which places it there before it runs anything. Its exit is
//! seen through a wait that does not reap it, so the group's number cannot be reused while the
//! group is stopped and counted; it is reaped only once the census shows the group empty.

use super::census::Leader;
use super::source::{Native, Proc, ProcSource, Read, own_session};
use super::stop::Kernel;
use super::stop::Signals;
use super::tracker::Tracker;
use super::watch::Watch;
use crate::capabilities::Proof;
use crate::isolation::handle::Census;
use crate::isolation::stop::StopStep;
use fastgate_base::process::Identity;
use rustix::process::{Pid as WaitPid, WaitId, WaitIdOptions, waitid};
use std::collections::BTreeMap;
use std::io;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, Command, ExitStatus};
use std::time::{Duration, Instant};

/// How often a retirement looks at the group again.
const LOOK: Duration = Duration::from_millis(25);

/// A started group and the watch that follows its members.
pub struct Group {
    child: Option<Child>,
    leader: Identity,
    watch: Watch,
    ended: Option<ExitStatus>,
    /// Whether another fastgate leads the group, which asks what it started itself to end.
    pub(super) passes_a_stop_on: bool,
    /// Whether the leader alone was asked to end.
    rest_unasked: bool,
}

/// A start whose group began but whose leader could not be read: its group was killed, but nothing
/// shows that every process of it is gone.
#[derive(Debug)]
pub(crate) struct Unread(pub(crate) String);

impl std::fmt::Display for Unread {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Unread {}

impl Group {
    /// Starts `command` as the leader of a new process group, under the spawn lock and in the
    /// register of direct children, so no sweep for orphans reaps the leader before its group does.
    /// The leader's standard streams stay on the returned child for the caller to take.
    pub fn spawn(command: &mut Command, budget: Option<u64>) -> io::Result<Self> {
        Self::spawn_reading(command, budget, Box::new(Native))
    }

    /// As [`Group::spawn`], with the group's processes read through `source`.
    fn spawn_reading(
        command: &mut Command,
        budget: Option<u64>,
        source: Box<dyn ProcSource + Send>,
    ) -> io::Result<Self> {
        let session = own_session().map_err(io::Error::other)?;
        let mut child = fastgate_base::launch::spawn(command.process_group(0))?;
        let tracker = Tracker::new(session, false, std::process::id());
        let mut watch = watch_reading(source, tracker);
        watch.police(budget);
        let leader = match watch.source().read(child.id()) {
            Read::Live(proc) if proc.group == child.id() => Ok(proc),
            Read::Exited => exited_leader(&child, session),
            other => Err(io::Error::other(format!(
                "the group's leader could not be read at its start: {other:?}"
            ))),
        };
        let identity = match leader.and_then(|leader| {
            watch.add_group(&leader).map_err(io::Error::other)?;
            Ok(leader.identity)
        }) {
            Ok(identity) => identity,
            Err(why) => {
                let _ = nix::sys::signal::killpg(
                    nix::unistd::Pid::from_raw(child.id() as i32),
                    nix::sys::signal::Signal::SIGKILL,
                );
                let _ = child.wait();
                return Err(io::Error::other(Unread(why.to_string())));
            }
        };
        Ok(Self {
            child: Some(child),
            leader: identity,
            watch,
            ended: None,
            passes_a_stop_on: fastgate_base::own_program::runs_as(command.get_program()),
            rest_unasked: false,
        })
    }

    /// Names every member in `ledger`, now and whenever a new one is seen.
    #[cfg(any(target_os = "macos", test))]
    pub(super) fn keep_ledger(&mut self, ledger: super::ledger::Ledger) -> Result<(), String> {
        self.watch.keep_ledger(ledger)
    }

    /// The leader's process, while its streams are taken.
    pub fn child_mut(&mut self) -> Option<&mut Child> {
        self.child.as_mut()
    }

    pub fn leader(&self) -> &Identity {
        &self.leader
    }

    /// The group's number, which is its leader's ID.
    pub fn id(&self) -> u32 {
        self.leader.pid
    }

    pub fn watch(&self) -> &Watch {
        &self.watch
    }

    /// Follows the group, and gives the leader's exit status once it exited, without reaping it.
    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        self.watch.tick(Instant::now());
        self.poll_exit()?;
        Ok(self.ended)
    }

    fn poll_exit(&mut self) -> io::Result<()> {
        poll_leader_exit(self.leader.pid, self.child.is_some(), &mut self.ended).map(drop)
    }

    /// The leader as the census sees it. An exited leader is still held unreaped, so its ID names
    /// no other process, though Darwin can no longer read its record.
    fn held_leader(&mut self) -> io::Result<Leader> {
        self.poll_exit()?;
        Ok(Leader {
            pid: self.leader.pid,
            exited_unreaped: self.child.is_some() && self.ended.is_some(),
        })
    }

    /// Whether the group holds a process. Once the leader is reaped, the group's number may name
    /// other work, so only the census taken before that counts.
    pub fn census(&mut self) -> Census {
        if self.child.is_none() {
            return Census::Empty(Proof::Observed);
        }
        match self.held_leader() {
            Ok(leader) => self.watch.census(leader),
            Err(e) => Census::Unreadable(format!("the leader's exit: {e}")),
        }
    }

    /// Asks each member to end once: the leader alone when it asks the others itself.
    pub fn ask(&mut self) -> Result<(), String> {
        if !self.passes_a_stop_on {
            return self.stop(StopStep::Polite);
        }
        self.rest_unasked = true;
        self.signal_leader_polite()
    }

    /// Asks what such a leader left behind, once it has ended.
    pub fn ask_rest(&mut self) -> Result<(), String> {
        match self.rest_unasked && self.ended.is_some() {
            true => self.stop(StopStep::Polite),
            false => Ok(()),
        }
    }

    /// Sends one step of a stop to every member.
    pub fn stop(&mut self, step: StopStep) -> Result<(), String> {
        self.rest_unasked = false;
        if self.child.is_none() {
            return Ok(());
        }
        self.watch.stop(step)
    }

    /// Sends `SIGTERM` once to the held leader process alone, leaving descendant process groups
    /// for the leader to stop. Because the leader stays unreaped while `self.child` is held, its
    /// PID cannot name another process.
    pub fn signal_leader_polite(&mut self) -> Result<(), String> {
        if self.child.is_none() || self.ended.is_some() {
            return Ok(());
        }
        self.poll_exit()
            .map_err(|e| format!("the leader's exit: {e}"))?;
        if self.ended.is_some() {
            return Ok(());
        }
        Kernel.process(self.leader.pid, super::stop::Sig::Term)
    }

    /// Waits until the census shows the group empty, then reaps the leader. The inner error when
    /// `deadline` passed first, with the trouble that kept it in doubt.
    pub fn retire(&mut self, deadline: Instant) -> io::Result<Result<(), String>> {
        let leader_pid = self.leader.pid;
        let has_child = self.child.is_some();
        let ended = &mut self.ended;
        let result = retire_watch(&mut self.watch, deadline, |watch| {
            if !has_child {
                return Census::Empty(Proof::Observed);
            }
            match poll_leader_exit(leader_pid, has_child, ended) {
                Ok(exited_unreaped) => watch.census(Leader {
                    pid: leader_pid,
                    exited_unreaped,
                }),
                Err(e) => Census::Unreadable(format!("the leader's exit: {e}")),
            }
        });
        if result.is_ok()
            && let Some(mut child) = self.child.take()
        {
            self.ended = Some(child.wait()?);
        }
        Ok(result)
    }

    /// The processes now in the group beside its leader.
    pub fn others(&self) -> Vec<u32> {
        let members = self.watch.source().group(self.leader.pid);
        let beside = |pid: &u32| *pid != self.leader.pid;
        members.into_iter().flatten().filter(beside).collect()
    }

    /// Whether `who` is a live member of the group by its group number and birth.
    pub fn holds(&self, who: &Identity) -> bool {
        matches!(self.watch.source().read(who.pid),
            Read::Live(proc) if proc.identity == *who && proc.group == self.leader.pid)
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = self.watch.stop(StopStep::Hard);
            let _ = std::thread::Builder::new()
                .name("fastgate-process-reap".into())
                .spawn(move || child.wait());
        }
    }
}

/// A leader that ended before the group's first read: the command ran and ended, which is a
/// started group, not a failed start. It is this process's unreaped child, so its ID names no
/// other process, and its group keeps the leader's ID as its number: the spawn placed it there
/// before it ran anything, and a `setsid` would have kept that number too. Its own birth is read
/// while it stays unreaped. The group is still followed, because what the leader started can
/// outlive it there.
fn exited_leader(child: &Child, session: u32) -> io::Result<Proc> {
    let pid = child.id();
    let identity = Identity::of(pid)?.ok_or_else(|| {
        io::Error::other("the group's leader ended and its record is gone before it was named")
    })?;
    Ok(Proc {
        identity,
        parent: std::process::id(),
        group: pid,
        session,
    })
}

fn poll_leader_exit(
    leader_pid: u32,
    has_child: bool,
    ended: &mut Option<ExitStatus>,
) -> io::Result<bool> {
    if !has_child {
        return Ok(false);
    }
    if ended.is_some() {
        return Ok(true);
    }
    let pid = WaitPid::from_raw(leader_pid as i32)
        .ok_or_else(|| io::Error::other("the leader has no process ID"))?;
    let flags = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT | WaitIdOptions::NOHANG;
    *ended = match waitid(WaitId::Pid(pid), flags) {
        Ok(Some(status)) => status
            .exit_status()
            .map(|code| ExitStatus::from_raw(code << 8))
            .or_else(|| {
                let signal = status.terminating_signal()?;
                Some(ExitStatus::from_raw(
                    signal | (i32::from(status.dumped()) << 7),
                ))
            }),
        Ok(None) | Err(rustix::io::Errno::INTR) => None,
        Err(error) => return Err(error.into()),
    };
    Ok(ended.is_some())
}

/// Runs the group retirement census/watch loop up to `deadline`. Always checks `deadline` before
/// looping for newly registered watches so continuous process churn can never bypass the deadline.
fn retire_watch(
    watch: &mut Watch,
    deadline: Instant,
    mut census: impl FnMut(&mut Watch) -> Census,
) -> Result<(), String> {
    let mut watched = BTreeMap::new();
    loop {
        watch.tick(Instant::now());
        match census(watch) {
            Census::Empty(_) => return Ok(()),
            Census::Populated { .. } => {}
            Census::Unreadable(why) if Instant::now() >= deadline => return Err(why),
            Census::Unreadable(_) => {}
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("the group still held a process".into());
        }
        if watch.sync_watches(&mut watched) {
            continue;
        }
        if !watch.wait_event(remaining) {
            std::thread::sleep(remaining.min(LOOK));
        }
    }
}

/// This platform's watch: libproc and kqueue fork events on macOS, `/proc` on Linux.
pub fn native_watch(tracker: Tracker) -> Watch {
    watch_reading(Box::new(Native), tracker)
}

/// This platform's watch, with processes read through `source`.
fn watch_reading(source: Box<dyn ProcSource + Send>, tracker: Tracker) -> Watch {
    #[cfg(target_os = "macos")]
    let events = super::events::Kqueue::new()
        .ok()
        .map(|events| Box::new(events) as Box<dyn super::watch::ForkEvents>);
    #[cfg(not(target_os = "macos"))]
    let events = None;
    Watch::new(source, Box::new(Kernel), events, tracker)
}

/// A live process by its ID, through this platform's reader.
pub fn read(pid: u32) -> Option<Proc> {
    match Native.read(pid) {
        Read::Live(proc) => Some(proc),
        Read::Exited | Read::Gone | Read::Unread(_) => None,
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
