//! The OOM kills in a scope fastgate placed: the scope ends as a whole on one, and its count is
//! read when its work is judged.
//!
//! Scopes start with `OOMPolicy=continue`, so systemd marks none failed with `oom-kill`, which a
//! desktop reports as an application it stopped for low memory. systemd then leaves the scope's
//! `memory.oom.group` at 0, and writes 0 back over the 1 fastgate sets whenever it applies the
//! unit's settings again, for example when a sibling unit starts with a CPU weight. So the bit is
//! only asked for. Each process watches the scopes it placed instead, and kills the whole scope
//! through `cgroup.kill` once the kernel counts a kill in it or systemd-oomd marks it.

use crate::isolation::systemd::cgroup;
use fastgate_base::deadline::MonotonicDeadline;
use fastgate_base::kernel_files;
use rustix::fd::OwnedFd;
use rustix::fs::{Mode, OFlags, fgetxattr, open, openat};
use rustix::io::Errno;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

const EVENTS: &str = "memory.events";
const POLL: Duration = Duration::from_millis(20);
const READ: Duration = Duration::from_secs(1);

/// Sets the scope at `dir` to end as a whole on an OOM kill, while its workload is still gated:
/// asks the kernel to through the group bit, and has this process watch the scope and kill all
/// of it once a kill is counted there. Only the watch is relied on.
pub(crate) fn end_whole(dir: &Path, deadline: Instant) -> Result<(), String> {
    // systemd can reset the bit at any time; the watch does not depend on it.
    let _ = cgroup::kill_as_group(dir, deadline);
    let fd = pin(dir)?;
    let (fd, kills) = fastgate_base::bounded_io::with_deadline(move || {
        let kills = kills_now(&fd)?;
        Ok((fd, kills))
    })
    .map_err(|e| unreadable(dir, &e))?;
    let scope = Watched {
        dir: dir.to_owned(),
        fd,
        kills,
        marked: false,
    };
    watching()?;
    lock(&SCOPES).push(scope);
    ADDED.notify_one();
    Ok(())
}

static SCOPES: Mutex<Vec<Watched>> = Mutex::new(Vec::new());
static ADDED: Condvar = Condvar::new();

/// Starts the process's one watcher on first use. A process that cannot watch places no scope.
fn watching() -> Result<(), String> {
    static STARTED: OnceLock<Result<(), String>> = OnceLock::new();
    STARTED
        .get_or_init(|| {
            std::thread::Builder::new()
                .name("fastgate-oom-watch".into())
                .spawn(watch)
                .map(drop)
                .map_err(|e| format!("could not start the OOM kill watcher: {e}"))
        })
        .clone()
}

fn watch() {
    loop {
        let mut scopes = {
            let mut held = lock(&SCOPES);
            while held.is_empty() {
                held = ADDED.wait(held).unwrap_or_else(PoisonError::into_inner);
            }
            std::mem::take(&mut *held)
        };
        // Poll outside the lock, so a slow read never holds up a scope being placed.
        scopes.retain_mut(Watched::poll);
        lock(&SCOPES).append(&mut scopes);
        std::thread::sleep(POLL);
    }
}

struct Watched {
    dir: PathBuf,
    fd: OwnedFd,
    /// The kill count the scope was last acted on at.
    kills: u64,
    marked: bool,
}

impl Watched {
    /// Kills the whole scope once a new kill is counted in it or systemd-oomd marked it, and
    /// says whether the scope is still there to watch. A read that fails is tried again on the
    /// next poll; the count read when the work is judged answers for any kill missed here.
    fn poll(&mut self) -> bool {
        let Some(cutoff) = MonotonicDeadline::after(READ) else {
            return true;
        };
        let kills = match cgroup::retirement_file(&self.fd, EVENTS, cutoff) {
            Ok(Some(events)) => kernel_files::keyed(&events, "oom_kill"),
            Ok(None) => return false,
            Err(_) => None,
        };
        let marked = oomd_marked(&self.fd, &self.dir) == Ok(true);
        let counted = kills.is_some_and(|kills| kills > self.kills);
        if counted || (marked && !self.marked) {
            // A failed kill leaves the counted kill for the judgment to fail the work on.
            let _ = kill(&self.fd);
            self.kills = kills.unwrap_or(self.kills).max(self.kills);
            self.marked |= marked;
        }
        true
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

/// A scope's OOM kills since it was held, read when its work is judged. Its own counters go when
/// systemd collects it. A target's slice outlives it and keeps counting every kill below it, and
/// every scope in that slice is the same target's, so the slice answers for a collected target
/// scope. The launcher's scope cannot be collected while the launcher reads it, and its slice
/// also counts the run's targets, so nothing answers for it once it is gone.
pub(crate) struct ScopeKills {
    scope: Count,
    slice: Option<Count>,
}

impl ScopeKills {
    /// Read before the scope's workload runs. `through_slice` is true only for a target's scope.
    pub(crate) fn hold(scope: &Path, through_slice: bool) -> Result<Self, String> {
        let slice = if through_slice {
            counts_below()?;
            Some(Count::hold(scope.parent().ok_or("a scope has no slice")?)?)
        } else {
            None
        };
        Ok(Self {
            scope: Count::hold(scope)?,
            slice,
        })
    }

    /// Whether the kernel killed a process for memory in the scope since it was held. A count
    /// that cannot be read, or a scope gone with nothing left to answer for it, rules out no
    /// kill.
    pub(crate) fn rose(&self) -> Result<bool, String> {
        if let Some(rose) = self.scope.rose()? {
            return Ok(rose);
        }
        let Some(slice) = &self.slice else {
            return Err(gone(&self.scope.dir));
        };
        slice.rose()?.ok_or_else(|| gone(&slice.dir))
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
    fn hold(dir: &Path) -> Result<Self, String> {
        let fd = Arc::new(pin(dir)?);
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

fn oom_kills(events: &str) -> io::Result<u64> {
    kernel_files::keyed(events, "oom_kill")
        .ok_or_else(|| io::Error::other(format!("{EVENTS} has no readable oom_kill counter")))
}

fn unreadable(dir: &Path, e: &dyn std::fmt::Display) -> String {
    format!("{} could not be read: {e}", dir.join(EVENTS).display())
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

/// Whether systemd-oomd marked the pinned cgroup, which it does before it kills there. The marks
/// stay readable through the pin after the cgroup is removed.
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

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests;
