//! A target's process tree when the guard is off and no cgroup holds it. fastgate becomes a child
//! subreaper, so a process its children leave behind is re-parented to fastgate instead of to
//! init, and the tree can still be found by walking `/proc` from fastgate's own ID.
//!
//! While a tree is looked at, fastgate starts no unrelated process of its own beside it: `git`
//! runs before the targets, never beside them. So a target's tree is every live descendant of
//! fastgate, whatever its process group, because a process can join fastgate's own group and
//! must not escape by it. A process table that cannot be read whole gives no answer, never an
//! empty tree.

use nix::sys::wait::{Id, WaitPidFlag, waitid};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::RwLock;

static CHILD_OWNERSHIP: RwLock<()> = RwLock::new(());

/// Runs unrelated children alongside scoped captures, or waits for an exclusive fallback
/// capture to finish. The callback starts and reaps its own children before returning.
pub fn with_parallel_children<R>(run: impl FnOnce() -> R) -> Result<R, String> {
    let _lease = CHILD_OWNERSHIP
        .read()
        .map_err(|_| "a previous exclusive capture did not finish".to_owned())?;
    super::owned::hold_if_stopping();
    require_launches_open()?;
    Ok(run())
}

pub(super) fn with_exclusive_children<R>(run: impl FnOnce() -> R) -> Result<R, String> {
    let _lease = CHILD_OWNERSHIP
        .write()
        .map_err(|_| "a previous exclusive capture did not finish".to_owned())?;
    require_launches_open()?;
    require_no_children()?;
    let was_subreaper = nix::sys::prctl::get_child_subreaper()
        .map_err(|e| format!("the child subreaper setting could not be read: {e}"))?;
    become_subreaper()?;
    super::owned::launching(|| super::owned::own(None));
    let _ownership = ExclusiveChildren { was_subreaper };
    Ok(run())
}

fn require_launches_open() -> Result<(), String> {
    if super::owned::launches_blocked() {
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
        if super::owned::launches_blocked() {
            return;
        }
        super::owned::release();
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

/// One process as `/proc/<pid>/stat` gives it.
struct Proc {
    parent: i32,
    group: i32,
    session: i32,
    started: u64,
    /// Its leader has ended and no thread of it still runs.
    zombie: bool,
    dead: bool,
}

/// What one look at the process table found: every process it could read, and why any could not
/// be. A look with an error found only part of the table, so it proves nothing ended, but every
/// process it did find can still be killed.
struct Scan {
    own: i32,
    procs: BTreeMap<i32, Proc>,
    errors: Vec<String>,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Live {
    pub pid: i32,
    pub started: u64,
}

impl Scan {
    fn live(&self) -> Vec<Live> {
        self.descendants(self.own)
    }

    fn descendants(&self, pid: i32) -> Vec<Live> {
        descendants(pid, &self.procs)
            .into_iter()
            .filter_map(|pid| {
                let process = self.procs.get(&pid)?;
                (!process.zombie).then_some(Live {
                    pid,
                    started: process.started,
                })
            })
            .collect()
    }
}

/// Sample the calling subreaper and its descendants, parents first. A parent's counter includes
/// children it has reaped. A child that exits during a sample may first appear in the next one.
pub fn sample_writes() -> Result<u64, String> {
    let Scan { own, procs, errors } = scan();
    if let Some(why) = errors.into_iter().next() {
        return Err(why);
    }
    let mut children = BTreeMap::<i32, Vec<i32>>::new();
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
        if let Some(bytes) = sample_process_writes(pid, expected)? {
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

fn sample_process_writes(pid: i32, expected: &Proc) -> Result<Option<u64>, String> {
    use rustix::fs::{Mode, OFlags, open, openat};
    use std::fs::File;
    use std::io::{self, Read};

    let read = || -> io::Result<Option<u64>> {
        let dir = open(
            format!("/proc/{pid}"),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        let file = |name: &str| -> io::Result<Vec<u8>> {
            let fd = openat(
                &dir,
                name,
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )?;
            let mut data = Vec::new();
            File::from(fd).take(4096).read_to_end(&mut data)?;
            Ok(data)
        };
        let malformed = || io::Error::new(io::ErrorKind::InvalidData, "malformed process counter");
        let still_owned = || -> io::Result<bool> {
            let stat = parse_stat(&file("stat")?).ok_or_else(malformed)?;
            // wait() can transfer a dead child's charge to the parent before proc unlinks it.
            Ok(!stat.dead && (stat.started, stat.parent) == (expected.started, expected.parent))
        };
        if !still_owned()? {
            return Ok(None);
        }
        let rows = file("io")?;
        let bytes = std::str::from_utf8(&rows)
            .ok()
            .and_then(super::writes::proc_bytes)
            .ok_or_else(malformed)?;
        Ok(still_owned()?.then_some(bytes))
    };
    match read() {
        Err(e) if gone(&e) => Ok(None),
        other => other.map_err(|e| format!("process {pid} write counter could not be read: {e}")),
    }
}

/// Every live process seen and the scan's first observation error. A partial scan
/// still has enough information to signal the processes it did find.
pub(super) fn leftovers() -> (Vec<Live>, Option<String>) {
    let scan = scan();
    (scan.live(), scan.errors.into_iter().next())
}

/// Once known groups are signalled or seen to have ended, reap adopted children and
/// confirm there is no live child with the kernel, including an unobserved daemon.
pub fn no_children() -> Result<bool, String> {
    super::reaper::no_children()
}

pub(super) fn zombie_children() -> Vec<rustix::process::Pid> {
    let scan = scan();
    scan.procs
        .into_iter()
        .filter(|(_, task)| task.parent == scan.own && task.zombie)
        .filter_map(|(pid, _)| rustix::process::Pid::from_raw(pid))
        .collect()
}

pub(super) fn kill_seen(pids: &[Live], fault: &mut Option<String>) {
    for process in pids {
        if let Err(why) = signal(*process) {
            fault.get_or_insert(why);
        }
    }
}

fn signal(process: Live) -> Result<(), String> {
    use rustix::process::{Pid, PidfdFlags, Signal, pidfd_open, pidfd_send_signal};
    let pid =
        Pid::from_raw(process.pid).ok_or_else(|| format!("invalid process ID {}", process.pid))?;
    let fd = match pidfd_open(pid, PidfdFlags::empty()) {
        Ok(fd) => fd,
        Err(rustix::io::Errno::SRCH) => return Ok(()),
        Err(e) => return Err(format!("process {} could not be opened: {e}", process.pid)),
    };
    let path = std::path::PathBuf::from(format!("/proc/{}/stat", process.pid));
    if read_stat(&path)?.is_none_or(|current| current.started != process.started) {
        return Ok(());
    }
    match pidfd_send_signal(fd, Signal::KILL) {
        Ok(()) | Err(rustix::io::Errno::SRCH) => Ok(()),
        Err(e) => Err(format!("process {} could not be stopped: {e}", process.pid)),
    }
}

pub(crate) fn group_start(pid: i32) -> Result<Option<(i32, u64)>, String> {
    let stat = std::path::PathBuf::from(format!("/proc/{pid}/stat"));
    Ok(read_stat(&stat)?.map(|process| (process.group, process.started)))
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
    let gone = super::scope::wait(std::time::Duration::from_secs(5), || {
        let seen = scan();
        if let Some(why) = seen.errors.first() {
            fault.get_or_insert_with(|| why.clone());
        }
        // Only the recorded leader and its observed descendants have signal authority.
        if group_start(pid) == Ok(Some((pid, start))) {
            let mut live = seen.descendants(pid);
            if live.is_empty() {
                live.push(Live {
                    pid,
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

/// Kill a probe and members of the private session it created before exec. The caller still
/// owns the unreaped session leader, so neither the session nor the leader ID can be reused.
pub fn kill_child_session(child: &std::process::Child) -> Result<(), String> {
    let session = child.id() as i32;
    let seen = scan();
    if !seen
        .procs
        .get(&session)
        .is_some_and(|proc| proc.session == session)
    {
        return Err(format!("probe {session} has no verified private session"));
    }
    let mut fault = seen.errors.into_iter().next();
    for (pid, proc) in seen.procs {
        if proc.session == session
            && !proc.zombie
            && let Err(why) = signal(Live {
                pid,
                started: proc.started,
            })
        {
            fault.get_or_insert(why);
        }
    }
    fault.map_or(Ok(()), Err)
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
            super::owned::kill_children();
            let _ = super::reaper::sweep();
            scan()
        },
        &mut signal,
        &mut |pass| super::scope::wait(std::time::Duration::from_secs(5), pass),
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

/// Every process in `/proc`. A process that ended between the listing and the read is left out,
/// because it is gone; any other failure, a listing or a stat that cannot be read, is kept as an
/// error, and the rest of the table is still read.
fn scan() -> Scan {
    let own = std::process::id() as i32;
    let mut scan = Scan {
        own,
        procs: BTreeMap::new(),
        errors: Vec::new(),
    };
    let listing = match std::fs::read_dir("/proc") {
        Ok(l) => l,
        Err(e) => {
            scan.errors.push(format!("/proc could not be listed: {e}"));
            return scan;
        }
    };
    for entry in listing {
        let entry = match entry {
            Ok(e) => e,
            Err(e) => {
                scan.errors.push(format!("/proc could not be listed: {e}"));
                continue;
            }
        };
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<i32>().ok())
        else {
            continue;
        };
        match read_proc(&entry.path()) {
            Ok(Some(p)) => {
                scan.procs.insert(pid, p);
            }
            Ok(None) => {}
            Err(why) => scan.errors.push(why),
        }
    }
    scan
}

/// One process, from its folder in `/proc`, `None` when it has already ended. A leader that ended
/// while other threads of it still run is live, because its work goes on.
fn read_proc(dir: &std::path::Path) -> Result<Option<Proc>, String> {
    let Some(mut p) = read_stat(&dir.join("stat"))? else {
        return Ok(None);
    };
    if p.zombie {
        p.zombie = !threads_run(dir)?;
    }
    Ok(Some(p))
}

/// Whether any thread of the process at `dir` still runs.
fn threads_run(dir: &std::path::Path) -> Result<bool, String> {
    let tasks = dir.join("task");
    let listing = match std::fs::read_dir(&tasks) {
        Ok(l) => l,
        Err(e) if gone(&e) => return Ok(false),
        Err(e) => return Err(format!("{} could not be listed: {e}", tasks.display())),
    };
    for entry in listing {
        let entry = entry.map_err(|e| format!("{} could not be listed: {e}", tasks.display()))?;
        if read_stat(&entry.path().join("stat"))?.is_some_and(|t| !t.zombie) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// One process's or thread's stat, `None` when it has already ended.
fn read_stat(path: &std::path::Path) -> Result<Option<Proc>, String> {
    match std::fs::read(path) {
        Ok(bytes) => parse_stat(&bytes)
            .map(Some)
            .ok_or_else(|| format!("{} has malformed process fields", path.display())),
        Err(e) if gone(&e) => Ok(None),
        Err(e) => Err(format!("{} could not be read: {e}", path.display())),
    }
}

/// Whether a read failed because the process ended: its folder is gone, or the kernel says no
/// such process.
pub(super) fn gone(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::NotFound
        || e.raw_os_error() == Some(nix::errno::Errno::ESRCH as i32)
}

/// The fields after the command name, which may hold spaces and parentheses, so the text is cut at
/// the last `)`: state, parent, process group.
fn parse_stat(bytes: &[u8]) -> Option<Proc> {
    let end = bytes.iter().rposition(|b| *b == b')')?;
    let rest = std::str::from_utf8(&bytes[end + 1..]).ok()?;
    let mut f = rest.split_whitespace();
    let state = f.next()?;
    Some(Proc {
        parent: f.next()?.parse().ok()?,
        group: f.next()?.parse().ok()?,
        session: f.next()?.parse().ok()?,
        started: f.nth(15)?.parse().ok()?,
        zombie: state == "Z",
        dead: state == "X",
    })
}

fn descendants(root: i32, procs: &BTreeMap<i32, Proc>) -> BTreeSet<i32> {
    let mut found = BTreeSet::new();
    let mut frontier = vec![root];
    while let Some(parent) = frontier.pop() {
        for (pid, p) in procs {
            if p.parent == parent
                && procs
                    .get(&parent)
                    .is_none_or(|parent| parent.started <= p.started)
                && found.insert(*pid)
            {
                frontier.push(*pid);
            }
        }
    }
    found
}

#[cfg(test)]
mod tests;
