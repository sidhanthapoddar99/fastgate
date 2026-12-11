//! A dead launcher's whole tree: the processes in its process group, the ones its ledger named,
//! and every process descended from either, even those that run in a process group or session of
//! their own. The launcher was their subreaper, so once it dies a process whose parent exits is
//! handed to some other reaper, and only the ledger still names it.

use super::{Task, processes, task_of};
use crate::isolation::handle::{Presence, Swept};
use rustix::process::{Pid, PidfdFlags, Signal, pidfd_open, pidfd_send_signal};
use std::collections::BTreeMap;
use std::path::Path;

/// Whether `task` still runs something: a zombie whose other threads still run is not done.
fn live(task: &Task) -> bool {
    !task.zombie || task.threads > 1
}

/// The live processes of the tree a launcher, `leader` started at `start`, led, by process ID and
/// start: the members of its process group born no earlier than the leader, while that group is
/// bound to the launcher (see [`bound`]); the processes `known` names, still alive under the start
/// it gives and born no earlier than the leader; and every live process that descends from one of
/// them through parents each born no later than its child.
pub(crate) fn tree(
    leader: u32,
    start: u64,
    known: &BTreeMap<u32, u64>,
) -> Result<BTreeMap<u32, u64>, String> {
    let tasks = processes()?;
    let group = bound(leader, start, known, &tasks);
    let mut found: BTreeMap<u32, u64> = tasks
        .iter()
        .filter(|(_, t)| live(t) && t.started >= start)
        .filter(|&(pid, t)| {
            (group && t.group == leader as i32) || known.get(pid) == Some(&t.started)
        })
        .map(|(&pid, t)| (pid, t.started))
        .collect();
    let descended: Vec<(u32, u64)> = tasks
        .iter()
        .filter(|&(pid, t)| live(t) && !found.contains_key(pid))
        .filter(|&(_, t)| descends(t, &found, &tasks))
        .map(|(&pid, t)| (pid, t.started))
        .collect();
    found.extend(descended);
    Ok(found)
}

/// Whether the process group whose ID is `leader` is still the one the launcher born at `start`
/// made. A group ID is the ID of the process that made the group, and the kernel never hands that
/// ID to a new process while the group has a member, so a group with this ID is either wholly the
/// launcher's or wholly one an unrelated process made after the launcher's group emptied. It is
/// the launcher's while the leader's ID still names the launcher, alive or a zombie. Once the
/// leader is gone, only the ledger can tell: some member of the group is named by it under its
/// start, or was born in an earlier clock tick than the newest start it names, so was born while
/// the launcher was still alive to write it, before its ID could be reused. A start in the same
/// tick proves no order, so it binds nothing. A ledger that names nobody, or names members none of
/// which ties the group to the run, leaves the group unbound, because members born after the
/// launcher are what a group made under a reused ID holds too.
fn bound(leader: u32, start: u64, known: &BTreeMap<u32, u64>, tasks: &BTreeMap<u32, Task>) -> bool {
    match tasks.get(&leader) {
        Some(task) => task.started == start,
        None if known.is_empty() => false,
        None => {
            let newest = known.values().copied().max();
            tasks.iter().any(|(pid, t)| {
                t.group == leader as i32
                    && t.started >= start
                    && (known.get(pid) == Some(&t.started)
                        || newest.is_some_and(|newest| t.started < newest))
            })
        }
    }
}

/// Whether `task` descends from a process in `roots`, read through parents each born no later
/// than its child, so a parent whose ID was reused ends the walk.
fn descends(task: &Task, roots: &BTreeMap<u32, u64>, tasks: &BTreeMap<u32, Task>) -> bool {
    let mut task = *task;
    for _ in 0..tasks.len() {
        let Some(parent) = tasks.get(&task.parent) else {
            return false;
        };
        if parent.started > task.started {
            return false;
        }
        if roots.get(&task.parent) == Some(&parent.started) {
            return true;
        }
        task = *parent;
    }
    false
}

/// Whether the process group a launcher leads, named by its leader's ID and start, still holds a
/// process: a group probe, then the leader's start, because a leader alive under another start
/// means the group ended and its ID was reused. A start of 0 could not be read when the group was
/// named, so the group's being there is all that can be told. A probe that fails is unknown.
fn group_presence(pid: u32, start: u64) -> Presence {
    let Some(p) = Pid::from_raw(pid as i32) else {
        return Presence::Unknown(format!("{pid} is no process ID"));
    };
    match rustix::process::test_kill_process_group(p) {
        Err(rustix::io::Errno::SRCH) => Presence::Absent,
        Err(e) => Presence::Unknown(format!("process group {pid} cannot be probed: {e}")),
        Ok(()) => match super::leader_reused(pid, start) {
            Ok(true) => Presence::Absent,
            Ok(false) => Presence::Present,
            Err(why) => Presence::Unknown(why),
        },
    }
}

/// Whether the tree of the group unit `pid` led from `start` still holds a process. While its
/// process group is there, it does. Once the group is gone, a process the `ledger` named, or one
/// descended from it, still holds the unit; a ledger that cannot be read leaves it unknown. With
/// no ledger, the group alone is all that can be told.
pub fn presence(pid: u32, start: u64, ledger: Option<&Path>) -> Presence {
    match (group_presence(pid, start), ledger) {
        (Presence::Absent, Some(ledger)) if start != 0 => {
            match crate::isolation::group::ledger::read(ledger)
                .and_then(|known| tree(pid, start, &known))
            {
                Ok(left) if left.is_empty() => Presence::Absent,
                Ok(_) => Presence::Present,
                Err(why) => Presence::Unknown(why),
            }
        }
        (presence, _) => presence,
    }
}

/// Ends the tree of the group unit a launcher, `leader` started at `start`, led until it died,
/// from a process outside that tree: its process group, what its `ledger` names, and every
/// process descended from them. Only a ledger this launcher wrote in this boot ties anything to
/// the run, so with none the sweep fails and nothing is ended: the unit's room stays held until
/// its tree ends. The group counts only while it is bound to the launcher: once the leader is
/// gone, a group that its ledger does not tie to the run may be one an unrelated process made
/// under the same ID, so its processes are left alone and the sweep fails. Each pass
/// reads the leader's death and the tree again, then
/// kills each member through its pidfd once it is read again alive under the start the pass
/// found, so a reused process ID is never signalled. Passes run until the tree reads empty or
/// the sweep's time is up. Gone means nothing was left to stop and the group is gone; a stop
/// sent, or a group left holding only exits its reaper has not collected, is Sent.
pub fn sweep(leader: u32, start: u64, ledger: Option<&Path>) -> Result<Swept, String> {
    use crate::isolation::sweep::{PASS_EVERY, sweep_end};
    if start == 0 {
        return Err(format!(
            "process group {leader} was named with no start time"
        ));
    }
    let end = sweep_end();
    let me = std::process::id();
    let mut sent = false;
    loop {
        if !super::ended(leader, start)? {
            return Err(format!("the leader of process group {leader} still runs"));
        }
        let known = match ledger {
            Some(ledger) => crate::isolation::group::ledger::read_for(ledger, (leader, start))?,
            None => None,
        };
        let Some(known) = known else {
            return Err(format!(
                "process group {leader} has no ledger its launcher wrote, so nothing ties it to \
                 the run"
            ));
        };
        let left = tree(leader, start, &known)?;
        if left.contains_key(&me) {
            return Err("this process runs inside the unit, so it does not sweep it".into());
        }
        if left.is_empty() {
            return match group_presence(leader, start) {
                Presence::Absent if !sent => Ok(Swept::Gone(crate::capabilities::Proof::Observed)),
                Presence::Unknown(why) => Err(why),
                Presence::Present if !sent => Err(format!(
                    "process group {leader} still holds processes, and nothing shows they are \
                     the run's: its leader is gone and its ledger names none of them"
                )),
                _ => Ok(Swept::Sent),
            };
        }
        for (pid, born) in left {
            kill_known(pid, born)?;
        }
        sent = true;
        if std::time::Instant::now() >= end {
            return Ok(Swept::Sent);
        }
        std::thread::sleep(PASS_EVERY);
    }
}

/// Sends SIGKILL to `pid` through its pidfd, once it is read again alive under start `born`.
fn kill_known(pid: u32, born: u64) -> Result<(), String> {
    let p = Pid::from_raw(pid as i32).ok_or("no process ID")?;
    let fd = match pidfd_open(p, PidfdFlags::empty()) {
        Ok(fd) => fd,
        Err(rustix::io::Errno::SRCH) => return Ok(()),
        Err(e) => return Err(format!("process {pid} cannot be pinned: {e}")),
    };
    match task_of(pid)? {
        Some(task) if live(&task) && task.started == born => {
            match pidfd_send_signal(&fd, Signal::KILL) {
                Ok(()) | Err(rustix::io::Errno::SRCH) => Ok(()),
                Err(e) => Err(format!("process {pid} could not be killed: {e}")),
            }
        }
        _ => Ok(()),
    }
}
