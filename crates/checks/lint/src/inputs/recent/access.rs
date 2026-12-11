//! Check the worker's mode-bit access using the stat already collected by the scan.

use rustix::fs::{FileType, Stat};
use rustix::process::{getegid, geteuid, getgroups};
use serde::{Deserialize, Serialize};
use std::io;

#[derive(Debug, Deserialize, Serialize)]
pub(super) struct Reader {
    uid: u32,
    groups: Vec<u32>,
}

impl Reader {
    pub(super) fn current() -> io::Result<Self> {
        let mut groups: Vec<_> = getgroups()?.into_iter().map(|id| id.as_raw()).collect();
        groups.push(getegid().as_raw());
        groups.sort_unstable();
        groups.dedup();
        Ok(Self {
            uid: geteuid().as_raw(),
            groups,
        })
    }

    pub(super) fn check(&self, stat: &Stat) -> io::Result<()> {
        if FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile
            && !self.readable(stat.st_uid, stat.st_gid, stat.st_mode)
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "a native input's mode denies the worker read access",
            ));
        }
        Ok(())
    }

    fn readable(&self, uid: u32, gid: u32, mode: u32) -> bool {
        let bit = if uid == self.uid {
            0o400
        } else if self.groups.binary_search(&gid).is_ok() {
            0o040
        } else {
            0o004
        };
        mode & bit != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_owner_then_group_then_other_class_decides_readability() {
        let worker = Reader {
            uid: 21,
            groups: vec![14, 28],
        };
        assert!(worker.readable(21, 14, 0o400));
        assert!(!worker.readable(21, 14, 0o044));
        assert!(worker.readable(100, 28, 0o040));
        assert!(!worker.readable(100, 28, 0o004));
        assert!(worker.readable(100, 29, 0o004));
        assert!(!worker.readable(100, 29, 0o440));
    }
}
