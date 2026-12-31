//! When a tracked tree is shown empty, and whether a session whose launcher died still holds work.
//!
//! Darwin cannot read the BSD record of a zombie, yet the zombie still answers a null signal. It
//! does keep the zombie's resource usage record, with its exit time stamped. A group's supervisor
//! also keeps its exited leader unreaped on purpose, so the group's number cannot be reused, which
//! makes that leader unreadable for the rest of the run. So the held leader counts as ended once
//! the supervisor's own wait saw it exit, and any other member only when the kernel shows it ended.

use super::source::{ProcSource, Read};
use super::tracker::Tracker;
use crate::capabilities::Proof;
use crate::isolation::handle::{Census, Presence};
use fastgate_base::process::Identity;
use std::collections::BTreeSet;

/// How a null signal to a process whose BSD record could not be read was answered.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NullSignal {
    Delivered,
    NoProcess,
    Refused,
}

/// What a process whose BSD record could not be read is.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Unread {
    /// No process holds the identifier.
    Gone,
    /// A zombie: the kernel stamped its exit, so it runs nothing more.
    Exited,
    /// Nothing proves it ended, so it may still be working.
    Unknown,
}

/// Decides from the null signal and the exit time in the usage record, when one was read. Only a
/// delivered signal with a stamped exit proves a zombie, because a refused signal or a missing
/// record says nothing about whether the process still runs.
pub fn unread_record(signal: NullSignal, exit_stamp: Option<u64>) -> Unread {
    match (signal, exit_stamp) {
        (NullSignal::NoProcess, _) => Unread::Gone,
        (NullSignal::Delivered, Some(stamp)) if stamp != 0 => Unread::Exited,
        _ => Unread::Unknown,
    }
}

/// A group's leader as its supervisor holds it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Leader {
    pub pid: u32,
    /// The supervisor saw the leader exit through a wait that did not reap it, and still holds it,
    /// so the identifier cannot name another process.
    pub exited_unreaped: bool,
}

impl Leader {
    /// No leader this process holds, as for a session another process leads.
    pub const NONE: Leader = Leader {
        pid: 0,
        exited_unreaped: false,
    };
}

/// Whether the members that could not be read leave the census incomplete. Only the held leader
/// that is known to have exited counts as ended without its record; every other unread process
/// stays a gap, because a wrong proof of retirement would free the run's room while its work still
/// runs.
pub fn unread_leaves_gap(unread: &[u32], leader: Leader) -> bool {
    unread
        .iter()
        .any(|pid| *pid != leader.pid || !leader.exited_unreaped)
}

/// One member as a census reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Seen {
    Running,
    Ended,
    /// It could not be read, and why.
    Unread(String),
}

/// Whether `member` still runs: its ID names a live process born when it was.
pub fn seen(source: &dyn ProcSource, member: &Identity, leader: Leader) -> Seen {
    match source.read(member.pid) {
        Read::Live(now) if now.identity == *member => Seen::Running,
        // The ID names a process born at another time, so the member ended.
        Read::Live(_) | Read::Exited | Read::Gone => Seen::Ended,
        Read::Unread(why) => {
            if unread_leaves_gap(&[member.pid], leader) {
                Seen::Unread(why)
            } else {
                Seen::Ended
            }
        }
    }
}

/// Whether the tree `tracker` follows holds a process. Every member it ever saw, escapees
/// included, must be shown ended, and a full scan made after that must find no new member,
/// because a member can fork between the tracker's last look and its exit.
pub fn census(tracker: &mut Tracker, source: &dyn ProcSource, leader: Leader) -> Census {
    if let Some(census) = members(tracker, source, leader) {
        return census;
    }
    if let Err(why) = tracker.scan(source) {
        return Census::Unreadable(format!("the full scan failed: {why}"));
    }
    members(tracker, source, leader).unwrap_or(Census::Empty(Proof::Observed))
}

/// The census of the members seen so far, or `None` when every one has ended.
fn members(tracker: &mut Tracker, source: &dyn ProcSource, leader: Leader) -> Option<Census> {
    let mut running = 0u32;
    let mut unread = None;
    for member in tracker.unended() {
        match seen(source, &member, leader) {
            Seen::Running => running += 1,
            Seen::Ended => tracker.ended(&member),
            Seen::Unread(why) => unread = Some(why),
        }
    }
    if let Some(why) = unread {
        return Some(Census::Unreadable(why));
    }
    (running > 0).then_some(Census::Populated {
        members: Some(running),
    })
}

/// Whether the ID of `leader` names another process now. The kernel gives no ID out again while a
/// group or a session has it as its number. So the group or session that `leader` led has ended
/// then, and one that has this number now belongs to somebody else.
pub fn given_out_again(source: &dyn ProcSource, leader: &Identity) -> bool {
    matches!(source.read(leader.pid), Read::Live(now) if now.identity != *leader)
}

/// Whether the session `session`, whose launcher is `launcher`, still holds work: whether it has
/// [`occupants`], or that cannot be told.
pub fn presence(
    source: &dyn ProcSource,
    launcher: &Identity,
    session: u32,
    ledger: Result<Option<Vec<Identity>>, String>,
) -> Presence {
    match occupants(source, launcher, session, ledger) {
        Ok(pids) if pids.is_empty() => Presence::Absent,
        Ok(_) => Presence::Present,
        Err(why) => Presence::Unknown(why),
    }
}

/// The processes that hold the session `session`, as a process that has only its record can tell:
/// its launcher while that runs, and once it is dead, each member its `ledger` names and each
/// process in the session. `ledger` is `Ok(None)` when no ledger was written. When none is found, a
/// launcher or a member that cannot be read, a ledger that cannot be read, or a scan that fails, is
/// an error, because it may hide one.
pub fn occupants(
    source: &dyn ProcSource,
    launcher: &Identity,
    session: u32,
    ledger: Result<Option<Vec<Identity>>, String>,
) -> Result<BTreeSet<u32>, String> {
    match seen(source, launcher, Leader::NONE) {
        Seen::Running => return Ok([launcher.pid].into()),
        Seen::Unread(why) => return Err(format!("the launcher: {why}")),
        Seen::Ended => {}
    }
    let members = ledger.map_err(|why| format!("the ledger: {why}"))?;
    let mut running = BTreeSet::new();
    let mut unread = None;
    for member in members.unwrap_or_default() {
        match seen(source, &member, Leader::NONE) {
            Seen::Running => {
                running.insert(member.pid);
            }
            Seen::Unread(why) => unread = Some(why),
            Seen::Ended => {}
        }
    }
    if !given_out_again(source, launcher)
        && let Err(why) = in_session(source, session, &mut running)
    {
        unread = Some(why);
    }
    match unread {
        Some(why) if running.is_empty() => Err(why),
        _ => Ok(running),
    }
}

/// Adds each live process in `session` to `found`. A process that cannot be read may be one, so it
/// is an error, once the others were read.
fn in_session(
    source: &dyn ProcSource,
    session: u32,
    found: &mut BTreeSet<u32>,
) -> Result<(), String> {
    let mut unread = Ok(());
    for pid in source.all()? {
        match source.read(pid) {
            Read::Live(proc) if proc.session == session => {
                found.insert(pid);
            }
            Read::Unread(why) => unread = Err(why),
            Read::Live(_) | Read::Exited | Read::Gone => {}
        }
    }
    unread
}

#[cfg(test)]
mod tests;
