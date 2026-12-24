//! A target's process tree when the guard is off and no cgroup holds it. fastgate becomes a child
//! subreaper, so a process its children leave behind is re-parented to fastgate instead of to
//! init, and the tree can still be found by walking `/proc` from fastgate's own ID.
//!
//! While a tree is looked at, fastgate starts no unrelated process of its own beside it: `git`
//! runs before the targets, never beside them. So a target's tree is every live descendant of
//! fastgate, whatever its process group, because a process can join fastgate's own group and
//! must not escape by it. A process table that cannot be read whole gives no answer, never an
//! empty tree.

mod counter;

use super::table::{self, Task};
use fastgate_base::proc::stat_path;
use nix::sys::wait::{Id, WaitPidFlag, waitid};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::RwLock;
use std::time::{Duration, Instant};

static CHILD_OWNERSHIP: RwLock<()> = RwLock::new(());

/// Runs unrelated children alongside scoped captures, or waits for an exclusive fallback
/// capture to finish. The callback starts and reaps its own children before returning.
pub fn with_parallel_children<R>(run: impl FnOnce() -> R) -> Result<R, String> {
    let _lease = CHILD_OWNERSHIP
        .read()
        .map_err(|_| "a previous exclusive capture did not finish".to_owned())?;
    crate::process::owned::hold_if_stopping();
    require_launches_open()?;
    Ok(run())
}

/// Runs an exclusive capture. It waits for `limit` at most until this process's own questions
/// ended, and does not start beside any other child.
pub(crate) fn with_exclusive_children<R>(
    limit: Duration,
    run: impl FnOnce() -> R,
) -> Result<R, String> {
    let _lease = CHILD_OWNERSHIP
        .write()
        .map_err(|_| "a previous exclusive capture did not finish".to_owned())?;
    require_launches_open()?;
    fastgate_base::questions::ended(limit);
    require_no_children()?;
    let was_subreaper = nix::sys::prctl::get_child_subreaper()
        .map_err(|e| format!("the child subreaper setting could not be read: {e}"))?;
    become_subreaper()?;
    crate::process::owned::launching(|| crate::process::owned::own(None));
    let _ownership = ExclusiveChildren { was_subreaper };
    Ok(run())
}

fn require_launches_open() -> Result<(), String> {
    if crate::process::owned::launches_blocked() {
        return Err("an earlier producer's retirement could not be confirmed".into());
    }
    Ok(())
}

struct ExclusiveChildren {
    was_subreaper: bool,
}

impl Drop for ExclusiveChildren {
    fn drop(&mut self) {
        // A stuck tree remains owned for signal cleanup. Both lock paths refuse further launches.
        if crate::process::owned::launches_blocked() {
            return;
        }
        crate::process::owned::release();
        if !self.was_subreaper {
            let _ = nix::sys::prctl::set_child_subreaper(false);
        }
    }
}

/// Check kernel ownership without consuming a child status another thread may still need.
fn require_no_children() -> Result<(), String> {
    let flags = WaitPidFlag::WEXITED | WaitPidFlag::WNOHANG | WaitPidFlag::WNOWAIT;
    loop {
        match waitid(Id::All, flags) {
            Err(nix::errno::Errno::ECHILD) => return Ok(()),
            Err(nix::errno::Errno::EINTR) => continue,
            Err(e) => {
                return Err(format!(
                    "exclusive child ownership could not be checked: {e}"
                ));
            }
            Ok(_) => return Err("fallback capture requires exclusive child ownership".into()),
        }
    }
}

/// Makes fastgate the reaper of every process its children leave behind.
pub fn become_subreaper() -> Result<(), String> {
    nix::sys::prctl::set_child_subreaper(true)
        .map_err(|e| format!("fastgate could not become a child subreaper: {e}"))
}

/// What one look at the process table found: every process it could read, and why any could not
/// be. A look with an error found only part of the table, so it proves nothing ended, but every
/// process it did find can still be killed.
struct Scan {
    own: u32,
    procs: BTreeMap<u32, Task>,
    errors: Vec<String>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Live {
    pub pid: u32,
    pub started: u64,
}

impl Scan {
    fn live(&self) -> Vec<Live> {
        self.descendants(self.own)
    }

    fn descendants(&self, pid: u32) -> Vec<Live> {
        descendants(pid, &self.procs)
            .into_iter()
            .filter_map(|pid| {
                let process = self.procs.get(&pid)?;
                process.runs().then_some(Live {
                    pid,
                    started: process.started,
                })
            })
            .collect()
    }
}

/// Sample the calling subreaper and its descendants, parents first. A parent's counter includes
/// children it has reaped. A child that exits during a sample may first appear in the next one.
pub fn sample_writes(final_read: bool) -> Result<u64, String> {
    // After the payload was reaped, drain adopted zombies too. Never
    // accept a final total while any child's charge may still be pending.
    if final_read && !super::reaper::drained(no_children)? {
        return Err("a child's final write charge is still pending".to_owned());
    }
    let Scan { own, procs, errors } = scan();
    if let Some(why) = errors.into_iter().next() {
        return Err(why);
    }
    let mut children = BTreeMap::<u32, Vec<u32>>::new();
    for (&pid, proc) in &procs {
        if procs
            .get(&proc.parent)
            .is_some_and(|parent| parent.started <= proc.started)
        {
            children.entry(proc.parent).or_default().push(pid);
        }
    }
    let mut total = 0_u64;
    let mut pending = vec![own];
    while let Some(pid) = pending.pop() {
        let expected = procs
            .get(&pid)
            .ok_or("the write meter's process is missing")?;
        if let Some(bytes) = counter::sample(pid, expected)? {
            total = total
                .checked_add(bytes)
                .ok_or("the write counter overflowed")?;
            pending.extend(children.remove(&pid).into_iter().flatten());
        } else if pid == own {
            return Err("the write meter's process could not be verified".into());
        }
    }
    Ok(total)
}

pub(crate) fn pids(live: &[Live]) -> Vec<u32> {
    live.iter().map(|process| process.pid).collect()
}

/// Every live process seen and the scan's first observation error. A partial scan
/// still has enough information to signal the processes it did find.
pub(crate) fn leftovers() -> (Vec<Live>, Option<String>) {
    let scan = scan();
    (scan.live(), scan.errors.into_iter().next())
}

/// What one look at this process's children and their trees found.
#[derive(Debug, Default)]
pub(crate) struct Look {
    /// Each after its parent, whose ID can be the higher one once the IDs began again from the start.
    pub live: Vec<u32>,
    /// The direct children that ended and were not collected yet.
    pub ended: BTreeSet<u32>,
    /// Every process could be read.
    pub whole: bool,
}

impl Look {
    /// What `scan` shows, until it is `late`. A look cut short is not whole.
    fn at(scan: &Scan, late: impl Fn() -> bool) -> Self {
        let (found, walked) = walk(scan.own, &scan.procs, late);
        let runs = |pid: &u32| scan.procs.get(pid).is_some_and(Task::runs);
        let own = |pid: &u32| {
            scan.procs
                .get(pid)
                .is_some_and(|task| task.parent == scan.own)
        };
        let (live, ended): (Vec<u32>, Vec<u32>) = found.into_iter().partition(runs);
        Self {
            live,
            ended: ended.into_iter().filter(own).collect(),
            whole: walked && scan.errors.is_empty(),
        }
    }
}

impl Look {
    /// `found`, each after its parent. What this look did not show comes last. A shell that waits for
    /// its child would else see it end before its own signal came, and go on without its clean-up.
    pub(crate) fn parents_first(&self, mut found: BTreeSet<u32>) -> Vec<u32> {
        let seen = self.live.iter().copied();
        let mut order: Vec<u32> = seen.filter(|pid| found.remove(pid)).collect();
        order.extend(found);
        order
    }
}

/// `found`, each after its parent, by a look of its own at the process table.
pub(crate) fn parents_first(found: BTreeSet<u32>) -> Vec<u32> {
    look_until(Instant::now() + fastgate_base::bounded_io::READ_TIMEOUT).parents_first(found)
}

/// Looks until `end`, off this thread. A look that ran out of time is not whole.
pub(crate) fn look_until(end: Instant) -> Look {
    fastgate_base::bounded_io::with_deadline(move || {
        Ok(Look::at(&scan_until(Some(end)), || Instant::now() >= end))
    })
    .unwrap_or_default()
}

/// Once known groups are signalled or seen to have ended, reap adopted children and
/// confirm there is no live child with the kernel, including an unobserved daemon.
pub fn no_children() -> Result<bool, String> {
    super::reaper::no_children()
}

/// With a retained, independently supervised child, waitid(All) cannot
/// report ECHILD. Account for the leaders and any adopted helpers in
/// their scopes. Repeat the strict check after the last supervisor exits.
pub(crate) fn only_children(leaders: &BTreeSet<i32>, retained: impl Fn(u32, u64) -> bool) -> bool {
    let scan = scan();
    if !scan.errors.is_empty() {
        return false;
    }
    let mut count = 0;
    for (pid, task) in scan.procs {
        if task.parent == scan.own {
            if !task.runs() || !retained(pid, task.started) {
                return false;
            }
            count += usize::from(leaders.contains(&(pid as i32)));
        }
    }
    count == leaders.len()
}

pub(crate) fn zombie_children() -> Vec<rustix::process::Pid> {
    let scan = scan();
    scan.procs
        .into_iter()
        .filter(|(_, task)| task.parent == scan.own && !task.runs())
        .filter_map(|(pid, _)| rustix::process::Pid::from_raw(pid as i32))
        .collect()
}

pub(crate) fn kill_seen(pids: &[Live], fault: &mut Option<String>) {
    for process in pids {
        if let Err(why) = signal(*process) {
            fault.get_or_insert(why);
        }
    }
}

fn signal(process: Live) -> Result<(), String> {
    use rustix::process::{Pid, PidfdFlags, Signal, pidfd_open, pidfd_send_signal};
    let pid = Pid::from_raw(process.pid as i32)
        .ok_or_else(|| format!("invalid process ID {}", process.pid))?;
    let fd = match pidfd_open(pid, PidfdFlags::empty()) {
        Ok(fd) => fd,
        Err(rustix::io::Errno::SRCH) => return Ok(()),
        Err(e) => return Err(format!("process {} could not be opened: {e}", process.pid)),
    };
    if read_stat(process.pid as i32)?.is_none_or(|current| current.started != process.started) {
        return Ok(());
    }
    match pidfd_send_signal(fd, Signal::KILL) {
        Ok(()) | Err(rustix::io::Errno::SRCH) => Ok(()),
        Err(e) => Err(format!("process {} could not be stopped: {e}", process.pid)),
    }
}

pub(crate) fn group_start(pid: i32) -> Result<Option<(i32, u64)>, String> {
    Ok(read_stat(pid)?.map(|process| (process.group, process.started)))
}

/// Recover a previously recorded group only when the leader still has the same identity.
/// Signal individual group members through pidfds so numeric reuse during the sweep is harmless.
pub(crate) fn recover_group(pid: i32, group: i32, start: u64) -> Result<(), String> {
    if group != pid || pid <= 1 {
        return Err("invalid scratch group identity".into());
    }
    if group_start(pid)? == Some((group, start)) {
        return retire_verified_group(pid, start);
    }
    confirm_group_gone(pid, start)
}

fn retire_verified_group(pid: i32, start: u64) -> Result<(), String> {
    let mut fault = None;
    let gone = crate::isolation::poll::wait(std::time::Duration::from_secs(5), || {
        let seen = scan();
        if let Some(why) = seen.errors.first() {
            fault.get_or_insert_with(|| why.clone());
        }
        // Only the recorded leader and its observed descendants have signal authority.
        if group_start(pid) == Ok(Some((pid, start))) {
            let mut live = seen.descendants(pid as u32);
            if live.is_empty() {
                live.push(Live {
                    pid: pid as u32,
                    started: start,
                });
            }
            kill_seen(&live, &mut fault);
        }
        confirm_group_gone(pid, start).is_ok()
    });
    match fault {
        Some(why) => Err(why),
        None if gone => Ok(()),
        None => confirm_group_gone(pid, start),
    }
}

/// Numeric reuse with a new leader proves the old group has gone. Otherwise only the kernel's
/// group-existence check can prove absence: a process-table scan can miss a concurrent fork.
fn confirm_group_gone(group: i32, start: u64) -> Result<(), String> {
    if group_start(group)?.is_some_and(|(_, current)| current != start) {
        return Ok(());
    }
    match nix::sys::signal::killpg(nix::unistd::Pid::from_raw(group), None) {
        Err(nix::errno::Errno::ESRCH) => Ok(()),
        Ok(()) | Err(nix::errno::Errno::EPERM) => Err(format!(
            "old producer group {group} still has members or cannot be verified"
        )),
        Err(e) => Err(format!(
            "old producer group {group} could not be checked: {e}"
        )),
    }
}

/// Kills every live process of the targets' trees, pass after pass, because a process can start
/// another while the pass before kills it. The direct children fastgate still owns are
/// signalled separately, so a failed process table read cannot hide them.
/// A pass that cannot read the whole table still kills what it found, and the passes go on until
/// the deadline. `Ok(true)` once a whole look finds none left, `Ok(false)` when some outlive the
/// wait, or why the table could not be read when no whole look was had at the end.
pub fn kill_all() -> Result<bool, String> {
    kill_passes(
        &mut || {
            crate::process::owned::kill_children();
            let _ = super::reaper::sweep();
            scan()
        },
        &mut signal,
        &mut |pass| crate::isolation::poll::wait(std::time::Duration::from_secs(5), pass),
    )
}

/// The passes of [`kill_all`], apart from the process table: `look` reads it, `kill` kills one
/// process, and `until` runs a pass until it says the tree is gone or the deadline passes.
fn kill_passes(
    look: &mut dyn FnMut() -> Scan,
    kill: &mut dyn FnMut(Live) -> Result<(), String>,
    until: &mut dyn FnMut(&mut dyn FnMut() -> bool) -> bool,
) -> Result<bool, String> {
    let mut first_error = None;
    let gone = until(&mut || {
        let scan = look();
        let left = scan.live();
        for process in &left {
            if let Err(why) = kill(*process) {
                first_error.get_or_insert(why);
            }
        }
        if let Some(why) = scan.errors.first() {
            first_error.get_or_insert_with(|| why.clone());
        }
        scan.errors.is_empty() && left.is_empty()
    });
    first_error.map_or(Ok(gone), Err)
}

/// Every process that can be read, and why any other could not.
fn scan() -> Scan {
    scan_until(None)
}

/// As [`scan`], until `end`: what it had no time to read is one of its errors.
fn scan_until(end: Option<Instant>) -> Scan {
    let mut scan = Scan {
        own: std::process::id(),
        procs: BTreeMap::new(),
        errors: Vec::new(),
    };
    match table::entries(|path| std::fs::read(path)) {
        Ok(entries) => {
            for entry in entries {
                if end.is_some_and(|end| Instant::now() >= end) {
                    scan.errors.push("no time was left to read /proc".into());
                    break;
                }
                match entry {
                    Ok((pid, task)) => drop(scan.procs.insert(pid, task)),
                    Err(why) => scan.errors.push(why),
                }
            }
        }
        Err(why) => scan.errors.push(why),
    }
    scan
}

fn read_stat(pid: i32) -> Result<Option<Task>, String> {
    Task::read(&stat_path(pid), |path| std::fs::read(path))
}

fn descendants(root: u32, procs: &BTreeMap<u32, Task>) -> BTreeSet<u32> {
    walk(root, procs, || false).0.into_iter().collect()
}

/// Every process below `root`, each after its parent, and whether the walk ended before it was
/// `late`.
fn walk(root: u32, procs: &BTreeMap<u32, Task>, late: impl Fn() -> bool) -> (Vec<u32>, bool) {
    let (mut found, mut seen) = (Vec::new(), BTreeSet::new());
    let mut children = BTreeMap::<u32, Vec<u32>>::new();
    for (&pid, task) in procs {
        if late() {
            return (found, false);
        }
        children.entry(task.parent).or_default().push(pid);
    }
    let mut frontier = vec![root];
    while let Some(parent) = frontier.pop() {
        let born = procs.get(&parent).map(|parent| parent.started);
        for &pid in children.get(&parent).into_iter().flatten() {
            if late() {
                return (found, false);
            }
            if born.is_none_or(|born| born <= procs[&pid].started) && seen.insert(pid) {
                found.push(pid);
                frontier.push(pid);
            }
        }
    }
    (found, true)
}

#[cfg(test)]
mod tests;
