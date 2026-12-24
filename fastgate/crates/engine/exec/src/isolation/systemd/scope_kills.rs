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

mod tree;

pub(crate) use tree::{counts_below, memory_kills_below};

use crate::isolation::systemd::{cgroup, sweep};
use fastgate_base::kernel_files;
use fastgate_base::sync::lock;
use rustix::fd::OwnedFd;
use rustix::fs::{Mode, OFlags, fgetxattr, openat};
use rustix::io::Errno;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

const EVENTS: &str = "memory.events";
const POLL: Duration = Duration::from_millis(20);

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
    lock(&SCOPES).push(Arc::clone(&scope));
    ADDED.notify_one();
    // The caller places no scope it cannot watch, so a scope no watch runs for is not kept.
    running().inspect_err(|_| forget(&[scope]))
}

static SCOPES: Mutex<Vec<Arc<Watched>>> = Mutex::new(Vec::new());
static ADDED: Condvar = Condvar::new();
static RUNNING: Mutex<bool> = Mutex::new(false);
/// What the watch read of systemd-oomd's marks on scopes it saw marked or removed, kept after the
/// scope is gone so the run it belonged to can still refuse its passes.
static LEFT: Mutex<Vec<Left>> = Mutex::new(Vec::new());

#[derive(Clone)]
enum Left {
    Marked(PathBuf),
    /// A removed scope whose marks could not be read, so a kill there cannot be ruled out.
    Unread(PathBuf, String),
}

impl Left {
    fn dir(&self) -> &Path {
        match self {
            Self::Marked(dir) | Self::Unread(dir, _) => dir,
        }
    }
}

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
        forget(&gone);
        scopes = lock(&SCOPES);
        if !scopes.is_empty() {
            // A new scope ends the wait at once.
            scopes = ADDED
                .wait_timeout(scopes, POLL)
                .map_or_else(|e| e.into_inner().0, |(scopes, _)| scopes);
        }
    }
}

/// Drops scopes from the list. A removed scope's marks are kept in [`LEFT`] by its last poll,
/// before this, so a reader that lists the scopes first and reads [`LEFT`] second finds every
/// scope in one or the other.
fn forget(gone: &[Arc<Watched>]) {
    if !gone.is_empty() {
        lock(&SCOPES).retain(|scope| !gone.iter().any(|done| Arc::ptr_eq(done, scope)));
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
                // The marks stay readable through the pin after the scope is gone. What they say
                // is kept before the scope leaves the list, and one that cannot be read is kept
                // too, so the run's last check fails closed on it.
                match oomd_marked(&self.fd, &self.dir) {
                    Ok(true) => remember(Left::Marked(self.dir.clone())),
                    Ok(false) => {}
                    Err(why) => remember(Left::Unread(self.dir.clone(), why)),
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
            remember(Left::Marked(self.dir.clone()));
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

fn remember(left: Left) {
    let mut kept = lock(&LEFT);
    let same = |kept: &Left| match (kept, &left) {
        (Left::Marked(a), Left::Marked(b)) => a == b,
        (Left::Unread(a, x), Left::Unread(b, y)) => a == b && x == y,
        _ => false,
    };
    if !kept.iter().any(same) {
        kept.push(left);
    }
}

/// Has the kernel kill every process in the pinned cgroup and below it.
pub(super) fn kill(group: &OwnedFd) -> io::Result<()> {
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
    match cgroup::control_file(group, name) {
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

/// Whether a process is in the pinned cgroup or below it. One that is gone holds none.
pub(super) fn populated_now(group: &OwnedFd) -> io::Result<bool> {
    let Some(events) = read_now(group, "cgroup.events")? else {
        return Ok(false);
    };
    cgroup::populated(&events)
        .ok_or_else(|| io::Error::other("cgroup.events says nothing of `populated`"))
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
            Some(pin(scope.parent().ok_or("a scope has no slice")?)?)
        } else {
            None
        };
        Self::from_pins(scope, fd, slice)
    }

    /// The parent has not reaped its gated child, so no other process can have its PID.
    /// Prove membership through the same pin that will supply the scope's kill evidence.
    pub(super) fn command(scope: &Path, target: Arc<OwnedFd>, pid: u32) -> Result<Self, String> {
        let name = scope
            .file_name()
            .ok_or("the command scope has no name")?
            .to_owned();
        let (slice, fd) = fastgate_base::bounded_io::with_deadline(move || {
            // A verified target is an O_PATH pin. The marks need readable descriptors.
            let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            let slice = openat(&*target, ".", flags, Mode::empty())?;
            let fd = openat(&slice, name, flags, Mode::empty())?;
            let procs = fastgate_base::bounded_io::text_at(&fd, Path::new("cgroup.procs"))?;
            if !procs.lines().any(|line| line.trim().parse() == Ok(pid)) {
                return Err(io::Error::other(format!(
                    "producer {pid} is not in its scope"
                )));
            }
            Ok((slice, fd))
        })
        .map_err(|e| format!("could not pin {} for memory evidence: {e}", scope.display()))?;
        Self::from_pins(scope, Arc::new(fd), Some(slice))
    }

    fn from_pins(scope: &Path, fd: Arc<OwnedFd>, slice: Option<OwnedFd>) -> Result<Self, String> {
        let slice = slice
            .map(|pin| {
                counts_below()?;
                Count::hold(scope.parent().ok_or("a scope has no slice")?, Arc::new(pin))
            })
            .transpose()?;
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

    /// The slice counts every kill below it, so it answers whenever the scope's own count cannot
    /// be read. That waits for no proof that the scope was removed: a counter goes before its
    /// folder, and on a busy machine the folder can follow much later.
    fn counted(&self) -> Result<bool, String> {
        let scope = self.scope.rose();
        match &self.slice {
            Some(slice) if scope.is_err() => slice.rose(),
            _ => scope,
        }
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

struct Count {
    dir: PathBuf,
    fd: Arc<OwnedFd>,
    before: u64,
}

impl Count {
    fn hold(dir: &Path, fd: Arc<OwnedFd>) -> Result<Self, String> {
        let before = read(&fd).map_err(|e| unreadable(dir, &e))?;
        Ok(Self {
            dir: dir.to_owned(),
            fd,
            before,
        })
    }

    /// Whether the count rose. One that cannot be read, also because the cgroup is gone, is an
    /// error.
    fn rose(&self) -> Result<bool, String> {
        read(&self.fd).map(|now| now > self.before).map_err(|e| {
            let why = unreadable(&self.dir, &e);
            format!("{why}, so an OOM kill cannot be ruled out")
        })
    }
}

fn read(fd: &Arc<OwnedFd>) -> io::Result<u64> {
    let pin = Arc::clone(fd);
    fastgate_base::bounded_io::with_deadline(move || {
        oom_kills(&cgroup::control_file(&pin, EVENTS)?)
    })
}

/// The OOM kills counted in and below the cgroup `group` opens, read inside the caller's bounded
/// read. A count that cannot be read, or a cgroup that is gone, is an error.
pub(crate) fn kills_now(group: &OwnedFd) -> io::Result<u64> {
    oom_kills(&events_now(group)?)
}

fn events_now(group: &OwnedFd) -> io::Result<String> {
    cgroup::retirement_file_now(group, EVENTS)?
        .ok_or_else(|| io::Error::other("the cgroup was removed"))
}

pub(crate) fn oom_kills(events: &str) -> io::Result<u64> {
    kernel_files::keyed(events, "oom_kill")
        .ok_or_else(|| io::Error::other(format!("{EVENTS} has no readable oom_kill counter")))
}

fn unreadable(dir: &Path, e: &dyn std::fmt::Display) -> String {
    format!("{} could not be read: {e}", dir.join(EVENTS).display())
}

/// Pins a cgroup folder for its counters and marks, which stay readable through the pin.
pub(crate) fn pin(dir: &Path) -> Result<OwnedFd, String> {
    let path = dir.to_path_buf();
    fastgate_base::bounded_io::with_deadline(move || Ok(cgroup::open_dir(&path)?))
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

#[cfg(test)]
mod tests;
