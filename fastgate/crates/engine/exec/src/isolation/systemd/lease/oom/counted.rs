//! The kernel's OOM kill counts that stand in for a failed systemd result. fastgate's scopes start
//! with `OOMPolicy=continue`, so systemd never marks one failed with `oom-kill`, which a desktop
//! reports as an application it stopped for low memory; the kernel still counts every kill in
//! each ancestor's `memory.events`, which outlives a collected scope.

use crate::isolation::systemd::cgroup;
use crate::isolation::systemd::scope_kills::{counts_below, kills_now, oom_kills};
use rustix::fd::OwnedFd;
use rustix::io::Errno;
use std::io;

/// The OOM kills the kernel counted below the pinned slice that no child cgroup still there
/// accounts for. Once the launcher died its scope can be gone, and its own counters with it, but
/// the slice keeps the count of every kill below it, so a kill that no remaining child accounts
/// for is taken as the launcher scope's, which is left out here whether or not it is still there.
/// The children are read before the total, so a kill that lands between the reads can only be
/// counted against the launcher, never hide one of its own. A child removed before or while it is
/// read, such as a target's or a nested lease's slice, leaves its kills in the total, and they too are counted
/// against the launcher: a run is then retired for memory that some unit below it really lost to
/// an OOM kill. Any other count that cannot be read is an error, never no kill.
pub(super) fn unaccounted_kills(pin: &OwnedFd, launcher_scope: &str) -> Result<u64, String> {
    counts_below()?;
    let pin = pin.try_clone().map_err(|e| unread(&e))?;
    let launcher_scope = launcher_scope.to_owned();
    fastgate_base::bounded_io::with_deadline(move || {
        let mut children = 0u64;
        for entry in rustix::fs::Dir::read_from(&pin)? {
            let entry = entry?;
            let name = entry.file_name().to_str().map_err(io::Error::other)?;
            if !matches!(
                entry.file_type(),
                rustix::fs::FileType::Directory | rustix::fs::FileType::Unknown
            ) || matches!(name, "." | "..")
                || name == launcher_scope
            {
                continue;
            }
            let child = match cgroup::child(&pin, name) {
                Ok(child) => child,
                Err(Errno::NOENT | Errno::NODEV | Errno::NOTDIR) => continue,
                Err(e) => return Err(e.into()),
            };
            let Some(events) = cgroup::retirement_file_now(&child, "memory.events")? else {
                continue;
            };
            children = children.saturating_add(oom_kills(&events)?);
        }
        Ok(kills_now(&pin)?.saturating_sub(children))
    })
    .map_err(|e| unread(&e))
}

fn unread(e: &io::Error) -> String {
    format!("the OOM kills below the run's slice could not be read: {e}")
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
    use std::path::Path;

    fn kills(dir: &Path, count: u64) {
        let text = format!("low 0\nhigh 0\nmax 3\noom 1\noom_kill {count}\n");
        fs::write(dir.join("memory.events"), text).expect("fixture counters");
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
        assert_eq!(unaccounted(), Ok(0), "every kill was in the run's slice");
        kills(lease, 4);
        assert_eq!(unaccounted(), Ok(1), "the collected launcher scope's kill");
        let scope = lease.join("launcher.scope");
        fs::create_dir(&scope).expect("the launcher scope is still there");
        kills(&scope, 1);
        assert_eq!(
            unaccounted(),
            Ok(1),
            "the launcher's scope is never subtracted"
        );
        fs::remove_file(run.join("memory.events")).expect("an unreadable child");
        let unread = unaccounted().expect_err("an unread child is no proof of no kill");
        assert!(unread.contains("could not be read"), "{unread}");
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
