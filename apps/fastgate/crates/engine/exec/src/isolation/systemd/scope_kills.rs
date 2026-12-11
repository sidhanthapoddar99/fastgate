//! The OOM kills in a scope fastgate placed: the scope ends as a whole on one, and its kills are
//! read when its work is judged.
//!
//! Scopes start with `OOMPolicy=continue`, so systemd marks none failed with `oom-kill`, which a
//! desktop reports as an application it stopped for low memory. systemd then leaves the scope's
//! `memory.oom.group` at 0, and writes 0 back over the 1 fastgate sets whenever it applies the
//! unit's settings again, for example when a sibling unit starts with a CPU weight. So the bit is
//! only asked for. Each process watches the scopes it placed instead, and kills the whole scope
//! once the kernel counts a kill in it or systemd-oomd marks it. systemd-oomd kills with a signal,
//! which the kernel does not count, so its marks are read wherever a count is.

use crate::isolation::systemd::{cgroup, sweep};
use fastgate_base::kernel_files;
use rustix::fd::OwnedFd;
use rustix::fs::{Dir, FileType, Mode, OFlags, fgetxattr, open, openat};
use rustix::io::Errno;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

const EVENTS: &str = "memory.events";
const POLL: Duration = Duration::from_millis(20);
/// The most cgroups a run's tree is searched through for systemd-oomd marks.
const TREE_LIMIT: usize = 4096;

/// Sets the scope at `dir` to end as a whole on an OOM kill, while its workload is still gated:
/// asks the kernel to through the group bit, and has this process watch the scope and kill all
/// of it once a kill is counted or marked there. Only the watch is relied on.
pub(crate) fn end_whole(dir: &Path, deadline: Instant) -> Result<(), String> {
    // systemd can reset the bit at any time; the watch does not depend on it.
    let _ = cgroup::kill_as_group(dir, deadline);
    let fd = pin(dir)?;
    let (fd, kills) = fastgate_base::bounded_io::with_deadline(move || {
        let kills = kills_now(&fd)?;
        Ok((fd, kills))
    })
    .map_err(|e| unreadable(dir, &e))?;
    watch_from(dir, fd, kills)
}

/// Has this process watch a scope that another process placed, through a pin the caller proved is
/// that scope. The scope was made for this run, so every kill counted in it since then is acted
/// on.
pub(crate) fn watch_pinned(dir: &Path, fd: &OwnedFd) -> Result<(), String> {
    let fd = fd.try_clone().map_err(|e| unreadable(dir, &e))?;
    watch_from(dir, fd, 0)
}

fn watch_from(dir: &Path, fd: OwnedFd, kills: u64) -> Result<(), String> {
    let scope = Arc::new(Watched {
        dir: dir.to_owned(),
        fd,
        seen: Mutex::new(Seen {
            kills,
            marked: false,
            ending: false,
        }),
    });
    lock(&SCOPES).push(scope);
    ADDED.notify_one();
    running()
}

static SCOPES: Mutex<Vec<Arc<Watched>>> = Mutex::new(Vec::new());
static ADDED: Condvar = Condvar::new();
static RUNNING: Mutex<bool> = Mutex::new(false);
/// Scopes the watch saw marked by systemd-oomd, kept after the scope is gone so the run they
/// belong to can still refuse its passes.
static MARKED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// Starts the process's one watch unless it runs. A start that fails is tried again by the next
/// scope placed, and the caller places no scope it cannot watch.
fn running() -> Result<(), String> {
    let mut running = lock(&RUNNING);
    if !*running {
        std::thread::Builder::new()
            .name("fastgate-oom-watch".into())
            .spawn(|| {
                let _alive = Alive;
                watch();
            })
            .map_err(|e| format!("could not start the OOM kill watch: {e}"))?;
        *running = true;
    }
    Ok(())
}

/// Clears the running flag when the watch ends for any reason, such as a panic, and starts
/// another for the scopes still listed, so a dead watch never reads as alive.
struct Alive;

impl Drop for Alive {
    fn drop(&mut self) {
        *lock(&RUNNING) = false;
        if !lock(&SCOPES).is_empty() {
            let _ = running();
        }
    }
}

fn watch() {
    let mut scopes = lock(&SCOPES);
    loop {
        while scopes.is_empty() {
            scopes = ADDED.wait(scopes).unwrap_or_else(PoisonError::into_inner);
        }
        let polled = scopes.clone();
        drop(scopes);
        // Poll outside the lock, so a scope being placed never waits on a read. A scope stays
        // listed until it is proved gone, so a run's final check still finds it.
        let gone: Vec<_> = polled.into_iter().filter(|scope| !scope.poll()).collect();
        scopes = lock(&SCOPES);
        scopes.retain(|scope| !gone.iter().any(|done| Arc::ptr_eq(done, scope)));
        if !scopes.is_empty() {
            // A new scope ends the wait at once.
            scopes = ADDED
                .wait_timeout(scopes, POLL)
                .map_or_else(|e| e.into_inner().0, |(scopes, _)| scopes);
        }
    }
}

struct Watched {
    dir: PathBuf,
    fd: OwnedFd,
    seen: Mutex<Seen>,
}

struct Seen {
    /// The kill count the scope was last acted on at.
    kills: u64,
    marked: bool,
    /// A kill or mark was seen and the scope still held a process at the last look.
    ending: bool,
}

impl Watched {
    /// Ends the whole scope once a new kill is counted in it or systemd-oomd marked it, and says
    /// whether the scope is still there to watch. Each read is one call that does not wait. A
    /// read that fails is tried again on the next poll; the count read when the work is judged
    /// answers for any kill missed here.
    fn poll(&self) -> bool {
        let kills = match read_now(&self.fd, EVENTS) {
            Ok(Some(events)) => kernel_files::keyed(&events, "oom_kill"),
            Ok(None) => {
                // The marks stay readable through the pin after the scope is gone.
                if oomd_marked(&self.fd, &self.dir) == Ok(true) {
                    remember_marked(&self.dir);
                }
                return false;
            }
            Err(_) => None,
        };
        let marked = oomd_marked(&self.fd, &self.dir) == Ok(true);
        let mut seen = lock(&self.seen);
        if let Some(kills) = kills.filter(|kills| *kills > seen.kills) {
            seen.kills = kills;
            seen.ending = true;
        }
        if marked && !seen.marked {
            seen.marked = true;
            seen.ending = true;
            remember_marked(&self.dir);
        }
        // The kill is tried again on every poll until the scope reads empty, so one that fails
        // is never taken as done.
        if seen.ending {
            seen.ending = !self.end();
        }
        true
    }

    /// Kills every process in the scope and below it, and says whether it already read empty.
    fn end(&self) -> bool {
        if matches!(populated_now(&self.fd), Ok(false)) {
            return true;
        }
        match kill(&self.fd) {
            Ok(()) => {}
            // A kernel before 5.14 has no `cgroup.kill`; a cgroup already removed has none either,
            // and holds nothing to kill.
            Err(e) if e.raw_os_error() == Some(Errno::NOENT.raw_os_error()) => {
                let _ = sweep::kill_members(&self.dir, &self.fd);
            }
            Err(_) => {}
        }
        false
    }
}

fn remember_marked(dir: &Path) {
    let mut marked = lock(&MARKED);
    if !marked.iter().any(|seen| seen == dir) {
        marked.push(dir.to_owned());
    }
}

fn kill(group: &OwnedFd) -> io::Result<()> {
    let fd = openat(
        group,
        "cgroup.kill",
        OFlags::WRONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    rustix::io::write(&fd, b"1")?;
    Ok(())
}

/// Reads a control file of a pinned cgroup once. `None` proves the cgroup was removed; a read
/// that fails while that is not proved is an error, never a wait.
fn read_now(group: &OwnedFd, name: &str) -> io::Result<Option<String>> {
    let read = || -> io::Result<String> {
        let fd = openat(
            group,
            name,
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        let mut text = String::new();
        std::fs::File::from(fd)
            .take(4096)
            .read_to_string(&mut text)?;
        Ok(text)
    };
    match read() {
        Ok(text) => Ok(Some(text)),
        Err(e)
            if matches!(Errno::from_io_error(&e), Some(Errno::NODEV | Errno::NOENT))
                && cgroup::unlinked(group)? =>
        {
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

fn populated_now(group: &OwnedFd) -> io::Result<bool> {
    let Some(events) = read_now(group, "cgroup.events")? else {
        return Ok(false);
    };
    match events
        .lines()
        .find_map(|line| line.trim().strip_prefix("populated "))
    {
        Some("0") => Ok(false),
        Some("1") => Ok(true),
        _ => Err(io::Error::other(
            "cgroup.events says nothing of `populated`",
        )),
    }
}

/// A scope's OOM kills since it was held, read when its work is judged: the kernel's count and
/// systemd-oomd's marks. Its own counters go when systemd collects it. A target's slice outlives
/// it and keeps counting every kill below it, and every scope in that slice is the same target's,
/// so the slice answers for a collected target scope. The launcher's scope cannot be collected
/// while the launcher reads it, and its slice also counts the run's targets, so nothing answers
/// for it once it is gone. The marks stay readable through the pins.
pub(crate) struct ScopeKills {
    scope: Count,
    slice: Option<Count>,
}

impl ScopeKills {
    /// As [`Self::hold`], through a pin of its own.
    pub(crate) fn pinned(scope: &Path, through_slice: bool) -> Result<Self, String> {
        Self::hold(scope, Arc::new(pin(scope)?), through_slice)
    }

    /// Read before the scope's workload runs, through `fd`, the caller's pin of the scope.
    /// `through_slice` is true only for a target's scope.
    pub(crate) fn hold(
        scope: &Path,
        fd: Arc<OwnedFd>,
        through_slice: bool,
    ) -> Result<Self, String> {
        let slice = if through_slice {
            counts_below()?;
            let dir = scope.parent().ok_or("a scope has no slice")?;
            Some(Count::hold(dir, Arc::new(pin(dir)?))?)
        } else {
            None
        };
        Ok(Self {
            scope: Count::hold(scope, fd)?,
            slice,
        })
    }

    /// Whether a process of the scope was killed for memory since it was held: by the kernel, or
    /// by systemd-oomd, which marks the cgroup it kills in. A count or mark that cannot be read,
    /// or a scope gone with nothing left to answer for it, rules out no kill.
    pub(crate) fn killed(&self) -> Result<bool, String> {
        let counted = self.counted();
        if counted == Ok(true) {
            return counted;
        }
        let marked = self.marked();
        if marked == Ok(true) {
            return marked;
        }
        counted.and(marked)
    }

    fn counted(&self) -> Result<bool, String> {
        if let Some(rose) = self.scope.rose()? {
            return Ok(rose);
        }
        let Some(slice) = &self.slice else {
            return Err(gone(&self.scope.dir));
        };
        slice.rose()?.ok_or_else(|| gone(&slice.dir))
    }

    fn marked(&self) -> Result<bool, String> {
        let scope = oomd_marked(&self.scope.fd, &self.scope.dir);
        let Some(slice) = &self.slice else {
            return scope;
        };
        if scope == Ok(true) {
            return scope;
        }
        let slice = oomd_marked(&slice.fd, &slice.dir);
        if slice == Ok(true) {
            return slice;
        }
        scope.and(slice)
    }
}

fn gone(dir: &Path) -> String {
    format!(
        "{} was removed before its OOM kills were read, so a kill cannot be ruled out",
        dir.display()
    )
}

struct Count {
    dir: PathBuf,
    fd: Arc<OwnedFd>,
    before: u64,
}

impl Count {
    fn hold(dir: &Path, fd: Arc<OwnedFd>) -> Result<Self, String> {
        let before = read(&fd)
            .and_then(|kills| kills.ok_or_else(|| io::Error::other("the cgroup was removed")))
            .map_err(|e| unreadable(dir, &e))?;
        Ok(Self {
            dir: dir.to_owned(),
            fd,
            before,
        })
    }

    /// Whether the count rose, or `None` once the cgroup is proved gone.
    fn rose(&self) -> Result<Option<bool>, String> {
        read(&self.fd)
            .map(|now| now.map(|now| now > self.before))
            .map_err(|e| unreadable(&self.dir, &e))
    }
}

fn read(fd: &Arc<OwnedFd>) -> io::Result<Option<u64>> {
    let pin = Arc::clone(fd);
    fastgate_base::bounded_io::with_deadline(move || {
        cgroup::retirement_file_now(&pin, EVENTS)?
            .map(|events| oom_kills(&events))
            .transpose()
    })
}

/// The OOM kills counted in and below the cgroup `group` opens, read inside the caller's bounded
/// read. A count that cannot be read, or a cgroup that is gone, is an error.
pub(crate) fn kills_now(group: &OwnedFd) -> io::Result<u64> {
    let events = cgroup::retirement_file_now(group, EVENTS)?
        .ok_or_else(|| io::Error::other("the cgroup was removed"))?;
    oom_kills(&events)
}

pub(crate) fn oom_kills(events: &str) -> io::Result<u64> {
    kernel_files::keyed(events, "oom_kill")
        .ok_or_else(|| io::Error::other(format!("{EVENTS} has no readable oom_kill counter")))
}

fn unreadable(dir: &Path, e: &dyn std::fmt::Display) -> String {
    format!("{} could not be read: {e}", dir.join(EVENTS).display())
}

/// Why no pass of a run whose unit is the slice at `dir` may be stored, if a process anywhere
/// below the slice was killed for memory: the kernel's count over the whole tree, the marks
/// systemd-oomd left on the slice or on any cgroup still below it, and the marks this process's
/// watch saw on scopes below it, which outlive those scopes. systemd-oomd marks only the cgroup it
/// kills, so the slice's own marks alone would miss a scope it killed. An error where any of them
/// cannot be read.
pub(crate) fn memory_kills_below(dir: &Path) -> Result<Option<String>, String> {
    counts_below()?;
    let root = pin(dir)?;
    let kills = {
        let root = root.try_clone().map_err(|e| unreadable(dir, &e))?;
        fastgate_base::bounded_io::with_deadline(move || kills_now(&root))
            .map_err(|e| unreadable(dir, &e))?
    };
    if kills > 0 {
        return Ok(Some(format!(
            "the kernel killed {kills} process(es) for memory under {}",
            dir.display()
        )));
    }
    if let Some(marked) = marked_tree(dir, root)? {
        return Ok(Some(oomd_killed(&marked)));
    }
    if let Some(marked) = marked_below(dir)? {
        return Ok(Some(oomd_killed(&marked)));
    }
    Ok(None)
}

fn oomd_killed(dir: &Path) -> String {
    format!("systemd-oomd killed processes in {}", dir.display())
}

/// The first cgroup at or below the pinned `root` that systemd-oomd marked. A cgroup removed
/// while the tree is read is passed over: its marks went with it, and only a pin taken earlier,
/// such as the watch's, could still show them.
fn marked_tree(dir: &Path, root: OwnedFd) -> Result<Option<PathBuf>, String> {
    let top = dir.to_owned();
    fastgate_base::bounded_io::with_deadline(move || {
        let mut queue = vec![(top, root)];
        let mut seen = 0usize;
        while let Some((dir, fd)) = queue.pop() {
            seen += 1;
            if seen > TREE_LIMIT {
                return Err(io::Error::other(format!(
                    "more than {TREE_LIMIT} cgroups are below the run's unit"
                )));
            }
            if oomd_marked(&fd, &dir).map_err(io::Error::other)? {
                return Ok(Some(dir));
            }
            let entries = match Dir::read_from(&fd) {
                Ok(entries) => entries,
                Err(_) if cgroup::unlinked(&fd)? => continue,
                Err(e) => return Err(e.into()),
            };
            for entry in entries {
                let entry = entry?;
                let Ok(name) = entry.file_name().to_str() else {
                    continue;
                };
                if !matches!(entry.file_type(), FileType::Directory | FileType::Unknown)
                    || matches!(name, "." | "..")
                {
                    continue;
                }
                // Opened for reading, because its marks and entries are read through it.
                let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
                match openat(&fd, name, flags, Mode::empty()) {
                    Ok(child) => queue.push((dir.join(name), child)),
                    Err(Errno::NOENT | Errno::NODEV | Errno::NOTDIR) => {}
                    Err(e) => return Err(e.into()),
                }
            }
        }
        Ok(None)
    })
    .map_err(|e| {
        format!(
            "the systemd-oomd marks below {} could not be read: {e}",
            dir.display()
        )
    })
}

/// A scope below `dir` that this process's watch saw marked by systemd-oomd, read again now for
/// each one it still watches.
pub(crate) fn marked_below(dir: &Path) -> Result<Option<PathBuf>, String> {
    if let Some(marked) = lock(&MARKED).iter().find(|marked| marked.starts_with(dir)) {
        return Ok(Some(marked.clone()));
    }
    let watched: Vec<_> = lock(&SCOPES)
        .iter()
        .filter(|scope| scope.dir.starts_with(dir))
        .cloned()
        .collect();
    for scope in watched {
        if oomd_marked(&scope.fd, &scope.dir)? {
            return Ok(Some(scope.dir.clone()));
        }
    }
    Ok(None)
}

/// Pins a cgroup folder for its counters and marks, which stay readable through the pin.
pub(crate) fn pin(dir: &Path) -> Result<OwnedFd, String> {
    let path = dir.to_path_buf();
    fastgate_base::bounded_io::with_deadline(move || {
        open(
            path,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(Into::into)
    })
    .map_err(|e| format!("could not pin {} for memory evidence: {e}", dir.display()))
}

/// Whether systemd-oomd marked the pinned cgroup, which it does when it kills there. The marks
/// stay readable through the pin after the cgroup is removed. A mark that is absent reads as
/// none; one that cannot be read is an error.
pub(crate) fn oomd_marked(fd: &OwnedFd, dir: &Path) -> Result<bool, String> {
    let attempted = marked(fd, dir, "user.oomd_ooms");
    let killed = marked(fd, dir, "user.oomd_kill");
    if attempted == Ok(true) || killed == Ok(true) {
        return Ok(true);
    }
    attempted.and(killed)
}

fn marked(fd: &OwnedFd, dir: &Path, name: &str) -> Result<bool, String> {
    let mut buf = [0u8; 32];
    let invalid = |why: &str| format!("{} {name} could not be read: {why}", dir.display());
    match fgetxattr(fd, name, &mut buf[..]) {
        Ok(n) => std::str::from_utf8(&buf[..n])
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .map(|n| n > 0)
            .ok_or_else(|| invalid("invalid counter")),
        Err(Errno::NODATA) => Ok(false),
        Err(e) => Err(invalid(&e.to_string())),
    }
}

/// Fails unless a slice's `memory.events` counts the OOM kills in the cgroups below it, which is
/// how a collected scope's kills are read. A cgroup2 mount with `memory_localevents` counts each
/// cgroup's own only.
pub(crate) fn counts_below() -> Result<(), String> {
    static MOUNT: OnceLock<Result<(), String>> = OnceLock::new();
    MOUNT
        .get_or_init(|| {
            let text = fastgate_base::bounded_io::text(Path::new("/proc/self/mountinfo"))
                .map_err(|e| format!("/proc/self/mountinfo could not be read: {e}"))?;
            hierarchical(&text)
        })
        .clone()
}

fn hierarchical(mountinfo: &str) -> Result<(), String> {
    // The last mount at a point is the one in view.
    let options = mountinfo
        .lines()
        .rev()
        .find_map(|line| {
            let (mount, filesystem) = line.split_once(" - ")?;
            let point = mount.split(' ').nth(4)?;
            let mut filesystem = filesystem.split(' ');
            (point == cgroup::ROOT && filesystem.next()? == "cgroup2")
                .then(|| filesystem.nth(1).unwrap_or_default())
        })
        .ok_or_else(|| format!("no cgroup2 mount was found at {}", cgroup::ROOT))?;
    if options
        .split(',')
        .any(|option| option == "memory_localevents")
    {
        return Err(format!(
            "the cgroup2 mount at {} counts memory events locally (memory_localevents), so a \
             slice does not count the OOM kills of its scopes",
            cgroup::ROOT
        ));
    }
    Ok(())
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests;
