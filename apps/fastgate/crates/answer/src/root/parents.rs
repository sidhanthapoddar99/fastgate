//! Stamps labels one `statx` each, keeping the last folder open, so labels that share a folder
//! share one open of it.

use super::{Root, label, sys};
use crate::{Refused, Stamp};
use rustix::fd::{AsFd, BorrowedFd, OwnedFd};
use rustix::fs::OFlags;
use std::path::Path;

pub(crate) struct Parents<'r> {
    root: &'r Root,
    open: Option<(Vec<u8>, Result<OwnedFd, Refused>)>,
}

impl<'r> Parents<'r> {
    pub(crate) fn new(root: &'r Root) -> Self {
        Self { root, open: None }
    }

    /// The stamp of `label`, following no link anywhere in it and refusing another mount. The
    /// folder is opened with no link allowed, so the name is looked up where the label says.
    pub(crate) fn stamp(&mut self, label: &Path) -> Result<Stamp, Refused> {
        let mount = self.root.mount();
        match label::split(label::check(label)?) {
            None => Stamp::of_on(self.root.fd(), mount),
            Some((None, name)) => Stamp::at_on(self.root.fd(), name, mount),
            Some((Some(folder), name)) => Stamp::at_on(self.folder(folder)?, name, mount),
        }
    }

    fn folder(&mut self, folder: &[u8]) -> Result<BorrowedFd<'_>, Refused> {
        if !matches!(&self.open, Some((open, _)) if open == folder) {
            let fd = sys::open(self.root.fd(), folder, OFlags::PATH | OFlags::DIRECTORY);
            self.open = Some((folder.to_vec(), fd));
        }
        match self.open.as_ref().map(|(_, fd)| fd) {
            Some(Ok(fd)) => Ok(fd.as_fd()),
            Some(Err(why)) => Err(*why),
            None => Err(Refused::NotALabel),
        }
    }
}
