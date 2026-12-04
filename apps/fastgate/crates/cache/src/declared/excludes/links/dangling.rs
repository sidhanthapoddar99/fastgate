//! Prove a missing destination without following a link outside its dependency store.

use super::{private, revision::Revisions};
use crate::input as ordinary;
use fastgate_process::probe;
use rustix::{
    fd::OwnedFd,
    fs::{FileType, Mode, OFlags, fstat, open, openat, readlinkat},
    io::Errno,
};
use std::{
    collections::VecDeque,
    ffi::{OsStr, OsString},
    io,
    os::unix::ffi::OsStrExt,
    path::{Component, Path, PathBuf},
    time::Instant,
};

const MAX_LINKS: usize = 40;
const ENTRY: OFlags = OFlags::PATH.union(OFlags::NOFOLLOW).union(OFlags::CLOEXEC);

enum Part {
    Name(OsString),
    Parent,
}

struct Walk {
    dirs: Vec<OwnedFd>,
    directory: PathBuf,
    todo: VecDeque<Part>,
    links: Vec<(PathBuf, PathBuf)>,
    consulted: Revisions,
}

pub(super) fn stamp(
    store: &Path,
    source: &Path,
    checkout_path: PathBuf,
    until: Instant,
) -> io::Result<(ordinary::InputStamp, Revisions)> {
    let root = open(store, ENTRY | OFlags::DIRECTORY, Mode::empty())?;
    let mut walk = Walk {
        consulted: Revisions::from([(PathBuf::new(), fstat(&root)?.into())]),
        dirs: vec![root],
        directory: PathBuf::new(),
        todo: VecDeque::new(),
        links: Vec::new(),
    };
    walk.prepend(source)?;
    let (through, absent) = walk.until_missing(until)?;
    if walk.links.first().is_none_or(|(path, _)| path != source) {
        return Err(unproved());
    }
    let stamp = ordinary::declared_dangling_link(checkout_path, &walk.links, &through, &absent)?;
    Ok((stamp, walk.consulted))
}

impl Walk {
    fn prepend(&mut self, path: &Path) -> io::Result<()> {
        for part in path.components().rev() {
            let part = match part {
                Component::Normal(name) => Part::Name(name.to_owned()),
                Component::ParentDir => Part::Parent,
                Component::CurDir => continue,
                _ => return Err(unproved()),
            };
            self.todo.push_front(part);
        }
        Ok(())
    }

    fn until_missing(&mut self, until: Instant) -> io::Result<(PathBuf, PathBuf)> {
        while let Some(part) = self.todo.pop_front() {
            probe::remaining(until)?;
            let Part::Name(name) = part else {
                if !self.directory.pop() {
                    return Err(unproved());
                }
                self.dirs.pop();
                continue;
            };
            let at = self.directory.join(&name);
            if private(&at) {
                return Err(unproved());
            }
            let parent = self.dirs.last().expect("the store stays open");
            match openat(parent, &name, ENTRY, Mode::empty()) {
                Ok(entry) => self.follow(entry, at)?,
                Err(Errno::NOENT) => return self.absence(at),
                Err(error) => return Err(error.into()),
            }
        }
        Err(unproved())
    }

    fn follow(&mut self, entry: OwnedFd, at: PathBuf) -> io::Result<()> {
        let stat = fstat(&entry)?;
        match FileType::from_raw_mode(stat.st_mode) {
            FileType::Symlink if self.links.len() < MAX_LINKS => {
                // Read the pinned link itself, without resolving its name through the filesystem.
                let text = readlinkat(&entry, "", Vec::new())?;
                let target = PathBuf::from(OsStr::from_bytes(text.to_bytes()));
                self.prepend(&target)?;
                self.links.push((at, target));
                Ok(())
            }
            FileType::Directory if !self.todo.is_empty() => {
                let revision = stat.into();
                if self
                    .consulted
                    .get(&at)
                    .is_some_and(|before| *before != revision)
                {
                    return Err(unproved());
                }
                self.consulted.insert(at.clone(), revision);
                self.dirs.push(entry);
                self.directory = at;
                Ok(())
            }
            _ => Err(unproved()),
        }
    }

    fn absence(&self, first_missing: PathBuf) -> io::Result<(PathBuf, PathBuf)> {
        let mut target = first_missing.clone();
        for part in &self.todo {
            let Part::Name(name) = part else {
                return Err(unproved());
            };
            target.push(name);
        }
        if private(&target) {
            return Err(unproved());
        }
        Ok((first_missing, target))
    }
}

fn unproved() -> io::Error {
    io::ErrorKind::InvalidInput.into()
}
