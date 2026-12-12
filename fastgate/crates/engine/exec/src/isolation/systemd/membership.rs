//! Verify membership through the kernel hierarchy and the owning launch's namespaces.

use fastgate_base::bounded_io;
use rustix::fd::OwnedFd;
use rustix::fs::{self, Mode, OFlags, ResolveFlags};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path};

const DIR: OFlags = OFlags::PATH
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);
const CGROUP2: i64 = 0x6367_7270;

/// Proves this process is a member of the cgroup `anchor` pins, below the cgroup it runs in,
/// while the enclosing supervisor named by its ID and start time still runs in its namespaces.
pub fn prove(anchor: OwnedFd, supervisor: (u32, u64)) -> Result<OwnedFd, String> {
    let own = super::cgroup::own()?;
    bounded_io::with_deadline(move || {
        shared_namespaces(supervisor)?;
        let relative = own
            .strip_prefix(super::cgroup::ROOT)
            .map_err(|_| io::Error::other("the current cgroup is outside the cgroup mount"))?;
        if !relative
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
        {
            return Err(io::Error::other(
                "the namespace reports a cgroup outside its mount root",
            ));
        }
        let root = fs::open(super::cgroup::ROOT, DIR, Mode::empty())?;
        let current = fs::openat2(
            &root,
            if relative.as_os_str().is_empty() {
                Path::new(".")
            } else {
                relative
            },
            DIR,
            Mode::empty(),
            ResolveFlags::BENEATH | ResolveFlags::NO_XDEV | ResolveFlags::NO_SYMLINKS,
        )?;
        if fs::fstatfs(&current)?.f_type != CGROUP2 || fs::fstatfs(&anchor)?.f_type != CGROUP2 {
            return Err(io::Error::other(
                "the current and enclosing directories need the cgroup v2 filesystem",
            ));
        }
        let pid = rustix::process::getpid().as_raw_nonzero().get();
        let members = bounded_io::text_at(&current, Path::new("cgroup.procs"))?;
        if !members.lines().any(|line| line.parse() == Ok(pid))
            || !under(current, &anchor, relative.components().count() + 1)?
        {
            return Err(io::Error::other(
                "the kernel could not prove membership in the enclosing cgroup",
            ));
        }
        shared_namespaces(supervisor)?;
        Ok(anchor)
    })
    .map_err(|error| error.to_string())
}

fn shared_namespaces((pid, birth): (u32, u64)) -> io::Result<()> {
    if !crate::isolation::group::members::leader_running(pid, birth).map_err(io::Error::other)? {
        return Err(io::Error::other("the enclosing supervisor changed"));
    }
    for namespace in ["cgroup", "mnt", "pid"] {
        let ours = std::fs::metadata(format!("/proc/self/ns/{namespace}"))?;
        let launcher = std::fs::metadata(format!("/proc/{pid}/ns/{namespace}"))?;
        if (ours.dev(), ours.ino()) != (launcher.dev(), launcher.ino()) {
            return Err(io::Error::other(format!(
                "the enclosing supervisor is in another {namespace} namespace"
            )));
        }
    }
    Ok(())
}

pub(super) fn under(mut current: OwnedFd, anchor: &OwnedFd, levels: usize) -> io::Result<bool> {
    let parent = fs::fstat(anchor)?;
    for _ in 0..levels {
        let here = fs::fstat(&current)?;
        if here.st_dev != parent.st_dev || super::cgroup::unlinked(&current)? {
            return Ok(false);
        }
        if here.st_ino == parent.st_ino {
            return Ok(true);
        }
        current = fs::openat(&current, "..", DIR, Mode::empty())?;
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_replacement_at_the_same_path_cannot_supply_membership() {
        let dir = tempfile::tempdir().unwrap();
        let name = dir.path().join("parent");
        std::fs::create_dir_all(name.join("child")).unwrap();
        let pin = fs::open(&name, DIR, Mode::empty()).unwrap();
        let child = fs::open(name.join("child"), DIR, Mode::empty()).unwrap();
        assert!(under(child, &pin, 2).unwrap());
        std::fs::rename(&name, dir.path().join("old")).unwrap();
        std::fs::create_dir_all(name.join("child")).unwrap();
        let replacement = fs::open(name.join("child"), DIR, Mode::empty()).unwrap();
        assert!(!under(replacement, &pin, 2).unwrap());
    }
}
