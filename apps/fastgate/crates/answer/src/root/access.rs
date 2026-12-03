//! Effective access to a stamped label, searched from a pinned and link-free containing folder.

use super::{HANDLE, Root, check_label, label};
use crate::{Refused, Stamp};
use rustix::fd::{AsFd, BorrowedFd};
use rustix::fs::{Access, AtFlags, OFlags, accessat};
use std::path::Path;

impl Root {
    /// Checks effective permissions and mount execution policy on the object named by `stamp`.
    pub fn verify_access(
        &self,
        label: &Path,
        stamp: &Stamp,
        requested: Access,
    ) -> Result<(), Refused> {
        match label::split(check_label(label)?) {
            Some((Some(folder), name)) => {
                let parent = self.open(folder, HANDLE | OFlags::DIRECTORY)?;
                self.verify_at(parent.as_fd(), name, stamp, requested)
            }
            Some((None, name)) => self.verify_at(self.fd(), name, stamp, requested),
            None => self.verify_at(self.fd(), b".", stamp, requested),
        }
    }

    fn verify_at(
        &self,
        parent: BorrowedFd<'_>,
        name: &[u8],
        stamp: &Stamp,
        requested: Access,
    ) -> Result<(), Refused> {
        let current = || Stamp::at_on(parent, name, self.mount());
        if &current()? != stamp {
            return Err(Refused::Changed);
        }
        let flags = AtFlags::EACCESS | AtFlags::SYMLINK_NOFOLLOW;
        let result = accessat(parent, name, requested, flags).map_err(Refused::Errno);
        if &current()? != stamp {
            return Err(Refused::Changed);
        }
        result
    }
}
