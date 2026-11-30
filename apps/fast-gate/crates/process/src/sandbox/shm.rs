use rustix::fs::{self, Dir, Mode, OFlags, StatVfsMountFlags};
use std::{
    ffi::OsStr,
    fs::metadata,
    io,
    num::NonZeroU64,
    os::fd::OwnedFd,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
};

/// Captured by the launcher before asking the view provider to enter a fresh mount namespace.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct SharedMemoryBaseline {
    namespace: u64,
    device: u64,
}

impl SharedMemoryBaseline {
    pub fn capture() -> io::Result<Self> {
        Ok(Self {
            namespace: namespace()?,
            device: fs::fstat(open()?)?.st_dev,
        })
    }

    /// Check the provider's fresh tmpfs before the payload starts and retain its grant descriptor.
    pub fn verify_private(&self, limit: NonZeroU64) -> io::Result<OwnedFd> {
        self.verify_with_mount_points(limit, |_| false)
    }

    pub(crate) fn verify_with_mount_points(
        &self,
        limit: NonZeroU64,
        is_mount_point: impl Fn(&OsStr) -> bool,
    ) -> io::Result<OwnedFd> {
        let root = open()?;
        let mount = fs::fstatvfs(&root)?;
        let size = mount.f_blocks.checked_mul(mount.f_frsize);
        let required = StatVfsMountFlags::NODEV | StatVfsMountFlags::NOSUID;
        if namespace()? == self.namespace
            || fs::fstat(&root)?.st_dev == self.device
            || fs::fstatfs(&root)?.f_type != libc::TMPFS_MAGIC
            || !mount.f_flag.contains(required)
            || mount.f_flag.contains(StatVfsMountFlags::RDONLY)
            || !size.is_some_and(|bytes| bytes > 0 && bytes <= limit.get())
        {
            return Err(io::Error::other(
                "the job does not have a private bounded /dev/shm",
            ));
        }
        for entry in Dir::read_from(&root)? {
            let name = entry?;
            let name = name.file_name().to_bytes();
            if !matches!(name, b"." | b"..") && !is_mount_point(OsStr::from_bytes(name)) {
                return Err(io::Error::other("the job's /dev/shm is not empty"));
            }
        }
        Ok(root)
    }
}

fn open() -> io::Result<OwnedFd> {
    Ok(fs::open(
        "/dev/shm",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?)
}

fn namespace() -> io::Result<u64> {
    Ok(metadata("/proc/self/ns/mnt")?.ino())
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAP: NonZeroU64 = NonZeroU64::new(1024 * 1024).unwrap();

    #[test]
    fn an_existing_shared_memory_mount_cannot_supply_the_private_grant() {
        let host = SharedMemoryBaseline::capture().expect("outside shared memory");
        assert!(host.verify_private(CAP).is_err());
    }

    #[test]
    #[ignore = "requires a separate bounded /dev/shm mount"]
    fn a_fresh_bounded_tmpfs_supplies_the_private_grant() {
        let outside = std::env::var("FAST_GATE_TEST_HOST_SHM").expect("outside mount identity");
        let (namespace, device) = outside.split_once(':').expect("outside identity");
        let host = SharedMemoryBaseline {
            namespace: namespace.parse().expect("outside namespace"),
            device: device.parse().expect("outside device"),
        };
        let _private = host
            .verify_private(CAP)
            .expect("fresh tmpfs within the cap");
        let _entry = tempfile::NamedTempFile::new_in("/dev/shm").expect("private test file");
        assert!(
            host.verify_private(CAP)
                .unwrap_err()
                .to_string()
                .contains("not empty")
        );
        println!("private /dev/shm verified");
    }
}
