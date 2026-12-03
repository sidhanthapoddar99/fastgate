//! Effective access to a stamped label, searched from a pinned and link-free containing folder.

use super::{HANDLE, Root, check_label, label};
use crate::{Refused, Stamp};
use fastgate_tree::{AccessAnswers, AccessMode, Ask};
use rustix::fd::{AsFd, BorrowedFd};
use rustix::fs::{Access, AtFlags, OFlags, accessat};
use rustix::io::Errno;
use std::path::Path;

impl Root {
    /// Checks effective permissions and mount execution policy on the object named by `stamp`.
    pub fn verify_access(
        &self,
        label: &Path,
        stamp: &Stamp,
        requested: Access,
    ) -> Result<(), Refused> {
        self.access_with(label, stamp, requested, AtFlags::EACCESS)
    }

    /// Reads each exact permission result on this stamp. The projected answer is effective
    /// access, where real access agrees, so ordinary access and AT_EACCESS share it safely.
    pub fn access_queries(
        &self,
        label: &Path,
        stamp: &Stamp,
        ask: Ask,
    ) -> Result<AccessAnswers, Refused> {
        let mut answers = AccessAnswers::default();
        for mode in ask.accesses() {
            answers.set(mode, self.access_query(label, stamp, mode)?);
        }
        Ok(answers)
    }

    fn access_query(
        &self,
        label: &Path,
        stamp: &Stamp,
        mode: AccessMode,
    ) -> Result<Option<fastgate_tree::Errno>, Refused> {
        let requested = Access::from_bits(mode.bits().into()).expect("Linux access mode");
        let effective = self.verify_access(label, stamp, requested);
        let real = self.access_with(label, stamp, requested, AtFlags::empty());
        if effective != real {
            return Err(Refused::AccessContext);
        }
        match effective {
            Ok(()) => Ok(None),
            Err(Refused::Errno(errno @ (Errno::ACCESS | Errno::PERM | Errno::ROFS))) => Ok(Some(
                fastgate_tree::Errno::new(errno.raw_os_error()).expect("access denial"),
            )),
            Err(why) => Err(why),
        }
    }

    fn access_with(
        &self,
        label: &Path,
        stamp: &Stamp,
        requested: Access,
        flags: AtFlags,
    ) -> Result<(), Refused> {
        match label::split(check_label(label)?) {
            Some((Some(folder), name)) => {
                let parent = self.open(folder, HANDLE | OFlags::DIRECTORY)?;
                self.verify_at(parent.as_fd(), name, stamp, requested, flags)
            }
            Some((None, name)) => self.verify_at(self.fd(), name, stamp, requested, flags),
            None => self.verify_at(self.fd(), b".", stamp, requested, flags),
        }
    }

    fn verify_at(
        &self,
        parent: BorrowedFd<'_>,
        name: &[u8],
        stamp: &Stamp,
        requested: Access,
        flags: AtFlags,
    ) -> Result<(), Refused> {
        let current = || Stamp::at_on(parent, name, self.mount());
        if &current()? != stamp {
            return Err(Refused::Changed);
        }
        let flags = flags | AtFlags::SYMLINK_NOFOLLOW;
        let result = accessat(parent, name, requested, flags).map_err(Refused::Errno);
        if &current()? != stamp {
            return Err(Refused::Changed);
        }
        result
    }
}
