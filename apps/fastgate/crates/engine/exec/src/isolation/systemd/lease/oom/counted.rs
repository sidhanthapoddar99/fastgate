//! The kernel's OOM kill counts that stand in for a failed systemd result. fastgate's scopes start
//! with `OOMPolicy=continue`, so systemd never marks one failed with `oom-kill`, which a desktop
//! reports as an application it stopped for low memory; the kernel still counts every kill in
//! each ancestor's `memory.events`, which outlives a collected scope.

use crate::isolation::systemd::cgroup;
use fastgate_base::kernel_files;
use rustix::fd::OwnedFd;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// A scope's slice, pinned with the OOM kills the kernel had counted below it when the scope was
/// held. A scope starts with `OOMPolicy=continue`, so systemd keeps no failed result for it; it is
/// collected as soon as its last process ends, and its own counters with it. The slice outlives
/// it and keeps counting every kill below it.
pub(super) struct ParentKills {
    dir: PathBuf,
    fd: Arc<OwnedFd>,
    before: u64,
}

impl ParentKills {
    pub(super) fn hold(scope: &Path) -> Result<Self, String> {
        let dir = scope.parent().ok_or("a scope has no slice")?.to_owned();
        let fd = Arc::new(super::pin_dir(&dir)?);
        let before = Self::read(&fd)
            .and_then(|kills| kills.ok_or_else(|| io::Error::other("the slice was removed")))
            .map_err(|e| Self::unreadable(&dir, &e))?;
        Ok(Self { dir, fd, before })
    }

    /// Whether the kernel killed a process for memory below the slice since the scope was held.
    /// Every scope in the slice belongs to the same target, so a kill in a sibling is the
    /// target's too.
    pub(super) fn rose(&self) -> Result<bool, String> {
        match Self::read(&self.fd) {
            Ok(Some(now)) => Ok(now > self.before),
            // A target's slice is removed before its run ends only when fastgate kills it, and
            // that retirement faults the target on its own.
            Ok(None) => Ok(false),
            Err(e) => Err(Self::unreadable(&self.dir, &e)),
        }
    }

    fn read(fd: &Arc<OwnedFd>) -> io::Result<Option<u64>> {
        let pin = Arc::clone(fd);
        fastgate_base::bounded_io::with_deadline(move || match subtree_kills_now(&pin) {
            Ok(kills) => Ok(Some(kills)),
            Err(_) if cgroup::unlinked(&pin)? => Ok(None),
            Err(e) => Err(e),
        })
    }

    fn unreadable(dir: &Path, e: &io::Error) -> String {
        format!(
            "{} could not be read: {e}",
            dir.join("memory.events").display()
        )
    }
}

/// The OOM kills the kernel counted below the pinned slice that no child cgroup still there
/// accounts for, or `None` when a count could not be read, which proves nothing. Once the
/// launcher died its scope can be gone, and its own counters with it, but the slice keeps the
/// count of every kill below it. The run's own slices stay until the run stops them, so a kill
/// that no remaining child accounts for was in the launcher's scope, which is left out here
/// whether or not it is still there.
pub(super) fn unaccounted_kills(pin: &OwnedFd, launcher_scope: &str) -> Option<u64> {
    let pin = pin.try_clone().ok()?;
    let launcher_scope = launcher_scope.to_owned();
    fastgate_base::bounded_io::with_deadline(move || {
        let total = subtree_kills_now(&pin)?;
        let mut children = 0u64;
        for entry in rustix::fs::Dir::read_from(&pin)? {
            let entry = entry?;
            let name = entry.file_name().to_str().map_err(io::Error::other)?;
            if entry.file_type() != rustix::fs::FileType::Directory
                || matches!(name, "." | "..")
                || name == launcher_scope
            {
                continue;
            }
            let child = cgroup::child(&pin, name)?;
            children = children.saturating_add(subtree_kills_now(&child)?);
        }
        Ok(total.saturating_sub(children))
    })
    .ok()
}

/// The OOM kills counted anywhere below the cgroup `group` opens, read inside the caller's
/// bounded read. A count that cannot be read is an error.
fn subtree_kills_now(group: &OwnedFd) -> io::Result<u64> {
    const FILE: &str = "memory.events";
    let events = cgroup::retirement_file_now(group, FILE)?
        .ok_or_else(|| io::Error::other("the cgroup was removed"))?;
    kernel_files::keyed(&events, "oom_kill")
        .ok_or_else(|| io::Error::other(format!("{FILE} has no readable oom_kill counter")))
}

/// A retained result that already proves a kill, or names another activation, stands. Only a
/// clean one leaves the answer to the kernel's counters.
pub(super) fn or_counted(
    recorded: Result<bool, String>,
    counted: impl FnOnce() -> Result<bool, String>,
) -> Result<bool, String> {
    match recorded {
        Ok(false) => counted(),
        judged => judged,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn kills(dir: &Path, count: u64) {
        let text = format!("low 0\nhigh 0\nmax 3\noom 1\noom_kill {count}\n");
        fs::write(dir.join("memory.events"), text).expect("fixture counters");
    }

    #[test]
    fn a_scope_kill_is_read_from_its_slice_after_the_scope_is_collected() {
        let root = tempfile::tempdir().expect("fixture");
        let slice = root.path().join("target.slice");
        let scope = slice.join("w.scope");
        fs::create_dir_all(&scope).expect("fixture scope");
        kills(&slice, 2);
        let held = ParentKills::hold(&scope).expect("baseline");
        fs::remove_dir(&scope).expect("collect the scope");
        assert_eq!(
            held.rose(),
            Ok(false),
            "a kill before the hold is not this scope's"
        );
        kills(&slice, 3);
        assert_eq!(held.rose(), Ok(true));
        fs::remove_file(slice.join("memory.events")).expect("lose the counter");
        assert!(held.rose().is_err(), "an unreadable count proves nothing");
        fs::remove_dir(&slice).expect("remove the slice");
        assert_eq!(
            held.rose(),
            Ok(false),
            "only fastgate's own kill removes a target's slice"
        );
    }

    #[test]
    fn a_scope_cannot_be_held_without_its_slices_count() {
        let root = tempfile::tempdir().expect("fixture");
        let scope = root.path().join("target.slice").join("w.scope");
        fs::create_dir_all(&scope).expect("fixture scope");
        assert!(ParentKills::hold(&scope).is_err());
    }

    #[test]
    fn a_lost_launchers_kill_is_the_slice_count_no_remaining_child_holds() {
        let root = tempfile::tempdir().expect("fixture");
        let lease = root.path();
        let run = lease.join("run.slice");
        fs::create_dir(&run).expect("run slice");
        kills(lease, 3);
        kills(&run, 3);
        let pin = OwnedFd::from(fs::File::open(lease).expect("pin"));
        let unaccounted = || unaccounted_kills(&pin, "launcher.scope");
        assert_eq!(unaccounted(), Some(0), "every kill was in the run's slice");
        kills(lease, 4);
        assert_eq!(
            unaccounted(),
            Some(1),
            "the collected launcher scope's kill"
        );
        let scope = lease.join("launcher.scope");
        fs::create_dir(&scope).expect("the launcher scope is still there");
        kills(&scope, 1);
        assert_eq!(
            unaccounted(),
            Some(1),
            "the launcher's scope is never subtracted"
        );
        fs::remove_file(run.join("memory.events")).expect("an unreadable child");
        assert_eq!(unaccounted(), None);
    }

    #[test]
    fn only_a_clean_result_is_answered_by_the_counters() {
        let unused = || -> Result<bool, String> { panic!("a judged result stands") };
        assert_eq!(or_counted(Ok(true), unused), Ok(true));
        let other = Err("another activation".to_owned());
        assert_eq!(or_counted(other.clone(), unused), other);
        assert_eq!(or_counted(Ok(false), || Ok(true)), Ok(true));
        assert_eq!(or_counted(Ok(false), || Ok(false)), Ok(false));
        let unread = Err("unread".to_owned());
        assert_eq!(or_counted(Ok(false), || unread.clone()), unread);
    }
}
