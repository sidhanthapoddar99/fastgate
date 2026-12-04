//! Effective access to a stamped label, searched from a pinned and link-free containing folder.

use super::{HANDLE, Root, StampMatch, check_label, label};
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
        self.access_with(label, stamp, requested, AtFlags::EACCESS, Stamp::eq)
    }

    /// Reads each exact permission result on this stamp. The projected answer is effective
    /// access, where real access agrees, so ordinary access and AT_EACCESS share it safely.
    pub fn access_queries(
        &self,
        label: &Path,
        stamp: &Stamp,
        ask: Ask,
    ) -> Result<AccessAnswers, Refused> {
        self.access_queries_matching(label, stamp, ask, Stamp::eq)
    }

    /// Rechecks both real and effective permissions for a warm character-device answer.
    pub fn character_device_access_queries(
        &self,
        label: &Path,
        stamp: &Stamp,
        ask: Ask,
    ) -> Result<AccessAnswers, Refused> {
        let number = stamp.rdev().ok_or(Refused::Kind(stamp.kind()))?;
        if !self.device_node(label, stamp, number, Stamp::same_character_device)? {
            return Err(Refused::Changed);
        }
        self.access_queries_matching(label, stamp, ask, Stamp::same_character_device)
    }

    fn access_queries_matching(
        &self,
        label: &Path,
        stamp: &Stamp,
        ask: Ask,
        matches: StampMatch,
    ) -> Result<AccessAnswers, Refused> {
        let mut answers = AccessAnswers::default();
        for mode in ask.accesses() {
            answers.set(mode, self.access_query(label, stamp, mode, matches)?);
        }
        Ok(answers)
    }

    fn access_query(
        &self,
        label: &Path,
        stamp: &Stamp,
        mode: AccessMode,
        matches: StampMatch,
    ) -> Result<Option<fastgate_tree::Errno>, Refused> {
        let requested = Access::from_bits(mode.bits().into()).expect("Linux access mode");
        match self.agreeing_access(label, stamp, requested, matches) {
            Ok(()) => Ok(None),
            Err(Refused::Errno(errno @ (Errno::ACCESS | Errno::PERM | Errno::ROFS))) => Ok(Some(
                fastgate_tree::Errno::new(errno.raw_os_error()).expect("access denial"),
            )),
            Err(why) => Err(why),
        }
    }

    pub(super) fn agreeing_access(
        &self,
        label: &Path,
        stamp: &Stamp,
        requested: Access,
        matches: StampMatch,
    ) -> Result<(), Refused> {
        let effective = self.access_with(label, stamp, requested, AtFlags::EACCESS, matches);
        let real = self.access_with(label, stamp, requested, AtFlags::empty(), matches);
        if effective != real {
            return Err(Refused::AccessContext);
        }
        effective
    }

    fn access_with(
        &self,
        label: &Path,
        stamp: &Stamp,
        requested: Access,
        flags: AtFlags,
        matches: StampMatch,
    ) -> Result<(), Refused> {
        match label::split(check_label(label)?) {
            Some((Some(folder), name)) => {
                let parent = self.open(folder, HANDLE | OFlags::DIRECTORY)?;
                self.verify_at(parent.as_fd(), name, stamp, requested, flags, matches)
            }
            Some((None, name)) => self.verify_at(self.fd(), name, stamp, requested, flags, matches),
            None => self.verify_at(self.fd(), b".", stamp, requested, flags, matches),
        }
    }

    fn verify_at(
        &self,
        parent: BorrowedFd<'_>,
        name: &[u8],
        stamp: &Stamp,
        requested: Access,
        flags: AtFlags,
        matches: StampMatch,
    ) -> Result<(), Refused> {
        let current = || Stamp::at_on(parent, name, self.mount());
        if !matches(stamp, &current()?) {
            return Err(Refused::Changed);
        }
        let flags = flags | AtFlags::SYMLINK_NOFOLLOW;
        let result = accessat(parent, name, requested, flags).map_err(Refused::Errno);
        if !matches(stamp, &current()?) {
            return Err(Refused::Changed);
        }
        result
    }
}
