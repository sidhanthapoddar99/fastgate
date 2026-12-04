//! Bounded metadata samples below a pinned checkout. Never open a file's contents.

use fastgate_answer::{Refused, Stamp};
use fastgate_tree::{Label, Root, forbidden};
use rustix::fd::OwnedFd;
use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};
use rustix::io::Errno;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

const MAX_TRACKED: usize = 32_768;
const HANDLE: OFlags = OFlags::PATH.union(OFlags::NOFOLLOW).union(OFlags::CLOEXEC);
const BELOW: ResolveFlags = ResolveFlags::BENEATH
    .union(ResolveFlags::NO_SYMLINKS)
    .union(ResolveFlags::NO_XDEV);

pub(super) type Paths = BTreeSet<String>;
pub(super) type Snapshot = BTreeMap<String, Option<Stamp>>;

pub(super) struct Checkout {
    path: PathBuf,
    fd: OwnedFd,
    identity: Stamp,
}

impl Checkout {
    pub(super) fn pin(path: &Path) -> io::Result<Self> {
        let label = path
            .as_os_str()
            .as_bytes()
            .strip_prefix(b"/")
            .filter(|name| !name.is_empty());
        if forbidden(path) || label.is_none_or(|name| Label::new(Root::Checkout, name).is_err()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid pregate checkout path",
            ));
        }
        let fd = open_root(path)?;
        let identity = Stamp::of(&fd).map_err(io::Error::other)?;
        Ok(Self {
            path: path.to_owned(),
            fd,
            identity,
        })
    }

    pub(super) fn check(&self) -> io::Result<()> {
        let fd = open_root(&self.path)?;
        let named = Stamp::of(&fd).map_err(io::Error::other)?;
        if self.identity.same_stable_directory(&named) {
            Ok(())
        } else {
            Err(io::Error::other(
                "the pregate checkout directory changed identity",
            ))
        }
    }

    pub(super) fn directory(&self, parent: &Path) -> io::Result<OwnedFd> {
        let parent = if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        };
        Ok(openat2(
            &self.fd,
            parent,
            HANDLE | OFlags::DIRECTORY,
            Mode::empty(),
            BELOW,
        )?)
    }

    pub(super) fn stamp(&self, path: &Path) -> io::Result<Option<Stamp>> {
        match openat2(&self.fd, path, HANDLE, Mode::empty(), BELOW) {
            Ok(fd) => Stamp::of(&fd).map(Some).map_err(stamp_error),
            Err(Errno::NOENT | Errno::NOTDIR) => Ok(None),
            Err(why) => Err(why.into()),
        }
    }

    pub(super) fn snapshot<'a>(
        &self,
        paths: impl Iterator<Item = &'a String>,
    ) -> io::Result<Snapshot> {
        paths
            .map(|path| Ok((path.clone(), self.stamp(Path::new(path))?)))
            .collect()
    }
}

fn open_root(path: &Path) -> io::Result<OwnedFd> {
    Ok(openat2(
        CWD,
        path,
        HANDLE | OFlags::DIRECTORY,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )?)
}

fn stamp_error(why: Refused) -> io::Error {
    match why {
        Refused::Errno(errno) => errno.into(),
        why => io::Error::other(why),
    }
}

pub(super) fn paths(tracked: Vec<String>) -> io::Result<Paths> {
    if tracked.len() > MAX_TRACKED {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "too many tracked files for pregate",
        ));
    }
    for name in &tracked {
        if name.is_empty()
            || forbidden(Path::new(name))
            || Label::new(Root::Checkout, name.as_bytes()).is_err()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid tracked path for pregate",
            ));
        }
    }
    Ok(tracked.into_iter().collect())
}

pub(super) fn difference<'a>(
    previous: &'a Snapshot,
    next: &'a Snapshot,
) -> impl Iterator<Item = String> + 'a {
    let changed_or_removed = previous
        .iter()
        .filter(|(path, before)| next.get(*path) != Some(*before))
        .map(|(path, _)| path.clone());
    let added = next
        .keys()
        .filter(|path| !previous.contains_key(*path))
        .cloned();
    changed_or_removed.chain(added)
}
