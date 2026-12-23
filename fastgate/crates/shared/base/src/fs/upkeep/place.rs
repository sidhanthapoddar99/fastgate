//! Where the checkout of a folder is: its path, the file system that holds it, and the machine or
//! container that saw it there. A path tells only on the same one whether a checkout is gone.

use sha2::{Digest, Sha256};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The file system of a checkout about which the system says nothing that lasts, as of most shares
/// on a network. Such a checkout is never looked for, because a share that is away can hold up
/// whoever looks.
const NOT_TOLD: u64 = 0;

pub(super) struct Place {
    disk: u64,
    machine: String,
    pub(super) root: PathBuf,
}

impl Place {
    /// `None` for a path that no text can hold.
    pub(super) fn of(root: &Path) -> Option<Self> {
        root.to_str()?;
        Some(Self {
            disk: disk(root),
            machine: machine().to_owned(),
            root: root.to_owned(),
        })
    }

    pub(super) fn parse(note: &str) -> Option<Self> {
        let mut lines = note.splitn(3, '\n');
        Some(Self {
            disk: lines.next()?.parse().ok()?,
            machine: lines.next()?.to_owned(),
            root: lines.next()?.into(),
        })
    }

    pub(super) fn note(&self) -> String {
        format!("{}\n{}\n{}", self.disk, self.machine, self.root.display())
    }

    /// Whether the checkout is gone: this is the machine that saw it, nothing is there now, and the
    /// nearest folder above that is there is on the same file system. Whatever cannot be told or
    /// read is not gone.
    pub(super) fn is_gone(&self) -> bool {
        if self.disk == NOT_TOLD || self.machine.is_empty() || self.machine != machine() {
            return false;
        }
        for path in self.root.ancestors() {
            match path.symlink_metadata() {
                Ok(_) => return path != self.root && disk(path) == self.disk,
                Err(why) if why.kind() == io::ErrorKind::NotFound => {}
                Err(_) => return false,
            }
        }
        false
    }
}

/// What tells the file system that holds `path` from any other one, the same after a restart.
fn disk(path: &Path) -> u64 {
    #[cfg(unix)]
    let named = rustix::fs::statvfs(path).ok().map(|about| about.f_fsid);
    #[cfg(not(unix))]
    let named = crate::fs::file::id_following(path).ok().map(|id| id.device);
    named.unwrap_or(NOT_TOLD)
}

/// What tells this machine or container from any other one that may share the home, the same after a
/// restart. Empty when the system does not say.
fn machine() -> &'static str {
    static ID: OnceLock<String> = OnceLock::new();
    ID.get_or_init(|| {
        let told = told().filter(|told| !told.is_empty()).unwrap_or_default();
        match &*told {
            "" => told,
            _ => crate::hex::encode(&Sha256::digest(told)[..16]),
        }
    })
}

/// A container can have the name and the ID of its host, but the file system at its root is its own.
#[cfg(target_os = "linux")]
fn told() -> Option<String> {
    let mounts = std::fs::read_to_string("/proc/self/mountinfo").ok()?;
    let root = root_mount(&mounts)?;
    let read = |path| std::fs::read_to_string(path).unwrap_or_default();
    let (name, id) = (read("/proc/sys/kernel/hostname"), read("/etc/machine-id"));
    Some(format!("{name}{id}{root}"))
}

/// What is mounted at `/`, without the numbers of this boot: the folder of it, its kind, its source
/// and its settings, among which an overlay names its own layers. The last mount there covers the
/// others. `None` for an overlay that does not name its own layer, as in a container without root's
/// rights, because nothing tells it from the next one.
#[cfg(target_os = "linux")]
fn root_mount(mounts: &str) -> Option<String> {
    let (folder, what) = mounts.lines().rev().find_map(|line| {
        let (place, what) = line.split_once(" - ")?;
        let mut place = place.split(' ').skip(3);
        let folder = place.next()?;
        (place.next()? == "/").then_some((folder, what))
    })?;
    let kind = what.split(' ').next()?;
    let is_told = !kind.contains("overlay") || what.contains("upperdir=");
    is_told.then(|| format!("{folder} {what}"))
}

#[cfg(all(unix, not(target_os = "linux")))]
fn told() -> Option<String> {
    Some(rustix::system::uname().nodename().to_str().ok()?.to_owned())
}

#[cfg(windows)]
fn told() -> Option<String> {
    std::env::var("COMPUTERNAME").ok()
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn a_container_is_told_from_its_host_and_from_another_one_by_its_root() {
        let host = "28 1 259:2 / / rw,relatime shared:1 - ext4 /dev/nvme0n1p2 rw\n\
                    36 28 0:32 / /dev/shm rw - tmpfs tmpfs rw\n";
        let layer = |id: &str, numbers: &str| {
            format!(
                "{numbers} / / rw,relatime - overlay overlay rw,lowerdir=/l/A,upperdir=/o/{id}/diff\n\
                 910 900 259:2 /home/me/.fastgate /home/me/.fastgate rw - ext4 /dev/nvme0n1p2 rw\n"
            )
        };
        assert_eq!(
            root_mount(host).as_deref(),
            Some("/ ext4 /dev/nvme0n1p2 rw")
        );
        let one = root_mount(&layer("one", "900 800 0:55"));
        assert!(one.is_some() && one != root_mount(host));
        assert_ne!(one, root_mount(&layer("two", "900 800 0:55")));
        assert_eq!(
            one,
            root_mount(&layer("one", "950 811 0:71")),
            "started again"
        );
        assert!(!machine().is_empty());
        // Without root's rights an overlay does not name its own layer, so two of them look alike.
        for kind in ["fuse.fuse-overlayfs fuse-overlayfs", "overlay overlay"] {
            let mounts = format!("{host}900 800 0:55 / / rw,relatime - {kind} rw,lowerdir=/l/A\n");
            assert_eq!(root_mount(&mounts), None, "{kind}");
        }
    }
}
