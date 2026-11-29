//! The processes of a cgroup tree, and signals sent to each of them by identity. A process ID read
//! from `cgroup.procs` is pinned with a pidfd, its cgroup is checked again through that pin, and
//! the signal goes to the pidfd, so a process that exited and whose ID was reused is never
//! signalled. Every read that fails is an error, never an empty tree.

use super::{cgroup_dir, parse};
use rustix::process::{Pid, PidfdFlags, Signal};
use std::collections::BTreeSet;
use std::path::Path;

/// How many times the tree is walked for processes forked while it was being signalled.
const PASSES: usize = 16;

/// The process IDs in the cgroup at `dir` and every cgroup below it. A cgroup that is gone holds
/// none.
pub fn members(dir: &Path) -> Result<BTreeSet<u32>, String> {
    let owned = dir.to_owned();
    crate::bounded_io::with_deadline(move || members_now(&owned).map_err(std::io::Error::other))
        .map_err(|e| format!("{} could not be scanned: {e}", dir.display()))
}

fn members_now(dir: &Path) -> Result<BTreeSet<u32>, String> {
    let mut out = BTreeSet::new();
    match std::fs::symlink_metadata(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(e) => return Err(format!("{} cannot be read: {e}", dir.display())),
        Ok(_) => {}
    }
    walk(dir, &mut out)?;
    Ok(out)
}

fn walk(dir: &Path, out: &mut BTreeSet<u32>) -> Result<(), String> {
    let procs = dir.join("cgroup.procs");
    match crate::bounded_io::text_now(&procs) {
        Ok(text) => {
            for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
                let pid = line
                    .parse()
                    .map_err(|_| format!("{} holds `{line}`", procs.display()))?;
                out.insert(pid);
            }
        }
        // A child cgroup removed while the tree was walked held nothing.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !dir.exists() => return Ok(()),
        Err(e) => return Err(format!("{} cannot be read: {e}", procs.display())),
    }
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("{} cannot be listed: {e}", dir.display())),
    };
    for entry in entries {
        let entry = entry.map_err(|e| format!("{} cannot be listed: {e}", dir.display()))?;
        let is_dir = entry
            .file_type()
            .map_err(|e| format!("{} cannot be read: {e}", entry.path().display()))?
            .is_dir();
        if is_dir {
            walk(&entry.path(), out)?;
        }
    }
    Ok(())
}

/// Sends `sig` to every process in the cgroup tree at `dir` but `except`, once each, walking the
/// tree again for processes forked meanwhile. Returns how many were signalled. A process that
/// exits first is skipped; any other failure is an error, because then the tree is not known to
/// have been reached.
pub fn signal(dir: &Path, sig: Signal, except: Option<u32>) -> Result<usize, String> {
    let mut seen = BTreeSet::new();
    let mut reached = 0;
    for _ in 0..PASSES {
        let fresh: Vec<u32> = members(dir)?
            .into_iter()
            .filter(|p| Some(*p) != except && !seen.contains(p))
            .collect();
        if fresh.is_empty() {
            return Ok(reached);
        }
        for pid in fresh {
            // A process that is gone, or has left the tree, is never looked at again either.
            reached += usize::from(signal_one(pid, dir, sig)?);
            seen.insert(pid);
        }
    }
    Err(format!(
        "{} kept forking new processes while it was signalled",
        dir.display()
    ))
}

/// Signals `pid` through a pidfd when it is in the tree at `dir`. `false` when it is gone or has
/// left the tree.
fn signal_one(pid: u32, dir: &Path, sig: Signal) -> Result<bool, String> {
    let Some(p) = Pid::from_raw(pid as i32) else {
        return Err(format!("{pid} is no process ID"));
    };
    let pinned = match rustix::process::pidfd_open(p, PidfdFlags::empty()) {
        Ok(fd) => fd,
        Err(rustix::io::Errno::SRCH) => return Ok(false),
        Err(e) => return Err(format!("process {pid} cannot be pinned: {e}")),
    };
    // Read through the pin: while the pidfd's process lives, the ID is its own.
    let text = match crate::bounded_io::text(Path::new(&format!("/proc/{pid}/cgroup"))) {
        Ok(text) => text,
        Err(e) if crate::machine::procs::vanished(&e) => return Ok(false),
        Err(e) => return Err(format!("the cgroup of process {pid} cannot be read: {e}")),
    };
    let inside = parse::cgroup_path(&text).is_some_and(|rel| cgroup_dir(rel).starts_with(dir));
    if !inside {
        return Ok(false);
    }
    match rustix::process::pidfd_send_signal(&pinned, sig) {
        Ok(()) => Ok(true),
        Err(rustix::io::Errno::SRCH) => Ok(false),
        Err(e) => Err(format!("process {pid} could not be signalled: {e}")),
    }
}

/// Kills every process in the cgroup tree at `dir` at once, through its `cgroup.kill`, which also
/// reaches processes forked meanwhile. A cgroup that is gone holds nothing to kill.
pub fn kill_all(dir: &Path) -> Result<(), String> {
    let file = dir.join("cgroup.kill");
    match std::fs::write(&file, "1") {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !dir.exists() => Ok(()),
        Err(e) => Err(format!("{} cannot be written: {e}", file.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tree_that_is_gone_holds_nothing_and_one_that_cannot_be_read_is_an_error() {
        let dir = tempfile::tempdir().expect("temp");
        assert_eq!(members(&dir.path().join("gone")), Ok(BTreeSet::new()));
        let fake = dir.path().join("cg");
        std::fs::create_dir_all(fake.join("child")).expect("folders");
        std::fs::write(fake.join("cgroup.procs"), "1\n").expect("write");
        assert!(members(&fake).is_err(), "a child with no cgroup.procs");
        std::fs::write(fake.join("child/cgroup.procs"), "2\nx\n").expect("write");
        assert!(members(&fake).is_err(), "a line that is no process ID");
        std::fs::write(fake.join("child/cgroup.procs"), "2\n3\n").expect("write");
        assert_eq!(members(&fake), Ok(BTreeSet::from([1, 2, 3])));
    }

    #[test]
    fn a_process_outside_the_tree_is_never_signalled() {
        let dir = tempfile::tempdir().expect("temp");
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("sleep");
        let fake = dir.path().join("cg");
        std::fs::create_dir(&fake).expect("folder");
        std::fs::write(fake.join("cgroup.procs"), format!("{}\n", child.id())).expect("write");
        assert_eq!(
            signal(&fake, Signal::TERM, None),
            Ok(0),
            "its cgroup is elsewhere"
        );
        assert_eq!(child.try_wait().expect("waits"), None, "still running");
        child.kill().expect("kill");
        child.wait().expect("reaped");
    }
}
