//! The kernel's memory devices are answered by their identity, not by their directory's times.
//! The kernel adds and removes nodes in `/dev` whenever a device comes or goes, so a check that
//! wrote to `/dev/null` while a keyboard reconnected would otherwise be refused.

use fastgate_answer::{Kind, Root};
use std::path::{Component, Path};

/// The directory the kernel publishes its device nodes in.
const DEVICES: &str = "/dev";
/// The kernel's memory driver.
const MEMORY_MAJOR: u32 = 1;
/// null, zero, full, random and urandom. Whether a check that reads random or urandom may be
/// cached is decided elsewhere; this only keeps the directory's listing out of the answer.
const MEMORY_MINORS: [u32; 5] = [3, 5, 7, 8, 9];

/// The device directory, held open when it is a devtmpfs mount. Any other `/dev`, such as a
/// container's tmpfs, identifies nothing.
pub(super) struct Devices(Option<Root>);

impl Devices {
    pub(super) fn pin() -> Self {
        Self::at(Path::new(DEVICES))
    }

    fn at(path: &Path) -> Self {
        let root = Root::pin(path).ok();
        Self(root.filter(|root| root.file_system().name() == Some("devtmpfs")))
    }

    /// A directory taken as the device directory without its mount check, so a test can put
    /// an ordinary file where a device was.
    #[cfg(test)]
    pub(super) fn trusting(path: &Path) -> Self {
        Self(Some(Root::pin(path).unwrap()))
    }

    /// Whether `path` is a direct entry of the device directory that is one of the memory
    /// devices: `opened` is the character device number its open received, and the same name,
    /// resolved now without following a link or leaving the mount, is that character device.
    /// Any doubt answers false, so the caller keeps its ordinary rule.
    pub(super) fn identify(&self, path: &Path, opened: (u32, u32)) -> bool {
        let Some(root) = &self.0 else {
            return false;
        };
        let (major, minor) = opened;
        major == MEMORY_MAJOR
            && MEMORY_MINORS.contains(&minor)
            && entry(root.path(), path).is_some_and(|name| {
                root.stat(name).is_ok_and(|live| {
                    live.kind() == Kind::CharDevice && live.rdev() == Some(opened)
                })
            })
    }
}

/// The name of `path` when it is a direct entry of `directory`.
fn entry<'a>(directory: &Path, path: &'a Path) -> Option<&'a Path> {
    let name = path.strip_prefix(directory).ok()?;
    let mut parts = name.components();
    match (parts.next(), parts.next()) {
        (Some(Component::Normal(_)), None) => Some(name),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn devices() -> Devices {
        let devices = Devices::pin();
        assert!(devices.0.is_some(), "these checks need a devtmpfs /dev");
        devices
    }

    #[test]
    fn each_memory_device_is_identified_by_the_number_its_open_received() {
        let devices = devices();
        let memory = [
            ("null", 3),
            ("zero", 5),
            ("full", 7),
            ("random", 8),
            ("urandom", 9),
        ];
        for (name, minor) in memory {
            let path = Path::new(DEVICES).join(name);
            assert!(devices.identify(&path, (1, minor)), "{name}");
            let other = if minor == 3 { 5 } else { 3 };
            assert!(
                !devices.identify(&path, (1, other)),
                "{name} as another device"
            );
        }
    }

    #[test]
    fn another_device_or_name_is_not_identified() {
        let devices = devices();
        // The terminal, and a memory-driver device outside the five.
        assert!(!devices.identify(Path::new("/dev/tty"), (5, 0)));
        assert!(!devices.identify(Path::new("/dev/kmsg"), (1, 11)));
        // A name below another directory, one outside the directory, and the directory itself.
        assert!(!devices.identify(Path::new("/dev/pts/../null"), (1, 3)));
        assert!(!devices.identify(Path::new("/tmp/null"), (1, 3)));
        assert!(!devices.identify(Path::new("/dev"), (1, 3)));
    }

    #[test]
    fn a_device_directory_must_be_devtmpfs_and_hold_the_device_itself() {
        let directory = tempfile::tempdir().unwrap();
        let null = directory.path().join("null");
        fs::write(&null, "").unwrap();
        assert!(Devices::at(directory.path()).0.is_none());
        assert!(!Devices::trusting(directory.path()).identify(&null, (1, 3)));
    }
}
