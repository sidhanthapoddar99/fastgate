//! Reach the last part of an absolute path through open folder handles, one part at a time, never
//! following a link its user can change.
//!
//! Each folder is opened from the one before it with `O_NOFOLLOW`, so no step reads a path twice
//! and nothing can be swapped between a check and an open. A link is followed only when every
//! folder from `/` down to it belongs to root and grants no one else write: only root can replace
//! such a link, as `/bin` on Linux or `/var` on macOS. Any other link is refused. The last part is
//! never followed; the caller opens or inspects it from the folder reached.

use rustix::fd::OwnedFd;
use rustix::fs::{AtFlags, FileType, Mode, OFlags, Stat, fstat, openat, readlinkat, statat};
use rustix::io::Errno;
use std::collections::VecDeque;
use std::ffi::{OsStr, OsString};
use std::fs::{File, Metadata};
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

/// The most links a path may pass through, as the kernels allow.
const MAX_LINKS: usize = 40;

/// How a folder on the way is opened: only to look beneath it, so a folder its user may search but
/// not list is walked as the kernel walks it. Linux has `O_PATH` and macOS `O_SEARCH`.
#[cfg(target_os = "linux")]
const FOLDER: OFlags = OFlags::PATH.union(OFlags::DIRECTORY);
#[cfg(target_vendor = "apple")]
const FOLDER: OFlags = OFlags::from_bits_retain(libc::O_SEARCH.cast_unsigned());
#[cfg(not(any(target_os = "linux", target_vendor = "apple")))]
const FOLDER: OFlags = OFlags::RDONLY.union(OFlags::DIRECTORY);

/// How the last part is opened to read its metadata: never followed, never blocking on a pipe.
#[cfg(target_os = "linux")]
const ENTRY: OFlags = OFlags::PATH;
#[cfg(not(target_os = "linux"))]
const ENTRY: OFlags = OFlags::RDONLY.union(OFlags::NONBLOCK);

/// The folder that holds the last part of a path, reached without a link its user can change.
pub struct Reached {
    /// The folder, open, so the last part is looked up in it and nowhere else.
    pub folder: OwnedFd,
    /// Where the folder is, with each followed link resolved.
    pub folder_path: PathBuf,
    /// The last part, `.` when the path ends on a folder, or the first missing folder.
    pub name: OsString,
    /// Whether a folder on the way is missing, so `name` names it and not the last part.
    pub missing: bool,
}

/// Reach `path`, which must be absolute, from `/`.
pub fn reach(path: &Path) -> io::Result<Reached> {
    let bytes = path.as_os_str().as_bytes();
    let Some(relative) = bytes.strip_prefix(b"/") else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected an absolute path",
        ));
    };
    let root = rustix::fs::open("/", FOLDER | OFlags::CLOEXEC, Mode::empty())?;
    walk(root, Path::new("/"), relative, owned_by_root)
}

impl Reached {
    /// Opens the last part to read it. A link there is refused.
    pub fn read(&self) -> io::Result<File> {
        self.open(OFlags::RDONLY | OFlags::NONBLOCK).map(File::from)
    }

    /// The last part's own metadata, a link's included, or none when it is missing.
    pub fn metadata(&self) -> io::Result<Option<Metadata>> {
        match self.open(ENTRY) {
            Ok(entry) => File::from(entry).metadata().map(Some),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Whether nothing is at the last part now, looked up in the folder reached.
    pub fn absent(&self) -> io::Result<bool> {
        match statat(&self.folder, &self.name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(_) => Ok(false),
            Err(Errno::NOENT) => Ok(true),
            Err(error) => Err(error.into()),
        }
    }

    fn open(&self, flags: OFlags) -> io::Result<OwnedFd> {
        if self.missing {
            return Err(io::ErrorKind::NotFound.into());
        }
        let flags = flags | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        Ok(openat(&self.folder, &self.name, flags, Mode::empty())?)
    }
}

/// Walks `relative` beneath `root`, the folder at `root_path`. An absolute link starts again at
/// `root`, and `..` never leaves it. `trusted` says whether one folder lets only root write it.
fn walk(
    root: OwnedFd,
    root_path: &Path,
    relative: &[u8],
    trusted: fn(&Stat) -> bool,
) -> io::Result<Reached> {
    Walk::new(root, root_path, trusted)?.run(parts(relative))
}

/// The walk holds two handles however deep the path: the root, where an absolute link starts
/// again, and the folder reached. The trust of every folder above is kept as a flag, not a handle.
/// A step up from a folder only root can move opens its `..`, as the kernel does; from any other
/// folder it walks again from the root by name, because its user may have moved it since.
struct Walk<'a> {
    root: OwnedFd,
    /// The folder reached below the root, or none at the root itself.
    current: Option<OwnedFd>,
    /// One flag per folder from the root down to the one reached: whether it and every folder
    /// above it lets only root write it.
    trusted: Vec<bool>,
    path: PathBuf,
    root_path: &'a Path,
    links: usize,
    rule: fn(&Stat) -> bool,
}

impl<'a> Walk<'a> {
    fn new(root: OwnedFd, root_path: &'a Path, rule: fn(&Stat) -> bool) -> io::Result<Self> {
        Ok(Self {
            trusted: vec![rule(&fstat(&root)?)],
            root,
            current: None,
            path: root_path.to_path_buf(),
            root_path,
            links: 0,
            rule,
        })
    }

    fn folder(&self) -> &OwnedFd {
        self.current.as_ref().unwrap_or(&self.root)
    }

    fn trusted(&self) -> bool {
        self.trusted.last().copied().unwrap_or(false)
    }

    fn run(mut self, mut remaining: VecDeque<OsString>) -> io::Result<Reached> {
        while let Some(part) = remaining.pop_front() {
            match part.as_bytes() {
                b"." => {}
                b".." => self.up(&mut remaining)?,
                _ if remaining.is_empty() => return self.reached(part, false),
                _ => match step(self.folder(), &part)? {
                    Step::Folder(fd) => self.enter(fd, &part)?,
                    Step::Missing => return self.reached(part, true),
                    Step::Link => self.follow(&part, &mut remaining)?,
                },
            }
        }
        // The path ended on `.` or `..`, or had no parts: the folder reached is the last part.
        self.reached(".".into(), false)
    }

    /// Steps up once, and once more for each `..` that follows, never above the root.
    fn up(&mut self, remaining: &mut VecDeque<OsString>) -> io::Result<()> {
        let steps = following_steps_up(remaining).min(self.trusted.len() - 1);
        if self.trusted() {
            return self.up_by_handle(steps);
        }
        self.again_from_root(steps, remaining);
        Ok(())
    }

    /// Only root can move a folder whose every folder above lets only root write, so its `..` is
    /// the folder the walk came from.
    fn up_by_handle(&mut self, steps: usize) -> io::Result<()> {
        for _ in 0..steps {
            self.trusted.pop();
            self.path.pop();
            self.current = match self.trusted.len() {
                1 => None,
                _ => {
                    let flags = FOLDER | OFlags::NOFOLLOW | OFlags::CLOEXEC;
                    Some(openat(self.folder(), "..", flags, Mode::empty())?)
                }
            };
        }
        Ok(())
    }

    /// Its user may have moved the folder reached, so the folder `steps` above it is walked to
    /// again from the root, by the names the walk took, each checked as before.
    fn again_from_root(&mut self, steps: usize, remaining: &mut VecDeque<OsString>) {
        let names: Vec<OsString> = match self.path.strip_prefix(self.root_path) {
            Ok(below) => below.iter().map(OsStr::to_os_string).collect(),
            Err(_) => Vec::new(),
        };
        let keep = names.len().saturating_sub(steps);
        if remaining.is_empty() {
            remaining.push_back(".".into());
        }
        for name in names.into_iter().take(keep).rev() {
            remaining.push_front(name);
        }
        self.current = None;
        self.trusted.truncate(1);
        self.path = self.root_path.to_path_buf();
    }

    fn enter(&mut self, fd: OwnedFd, name: &OsStr) -> io::Result<()> {
        let trusted = self.trusted() && (self.rule)(&fstat(&fd)?);
        self.trusted.push(trusted);
        self.current = Some(fd);
        self.path.push(name);
        Ok(())
    }

    /// Puts the parts the link `name` holds before the ones still to walk. Only root can change
    /// the link when every folder down to it is trusted; any other link is refused.
    fn follow(&mut self, name: &OsStr, remaining: &mut VecDeque<OsString>) -> io::Result<()> {
        if !self.trusted() || self.links == MAX_LINKS {
            return Err(io::Error::other(
                "an ancestor is a link its user can change",
            ));
        }
        self.links += 1;
        let target = readlinkat(self.folder(), name, Vec::new())?.into_bytes();
        let relative = match target.strip_prefix(b"/") {
            Some(absolute) => {
                self.current = None;
                self.trusted.truncate(1);
                self.path = self.root_path.to_path_buf();
                absolute
            }
            None => &target,
        };
        for part in parts(relative).into_iter().rev() {
            remaining.push_front(part);
        }
        Ok(())
    }

    fn reached(self, name: OsString, missing: bool) -> io::Result<Reached> {
        // A followed link can lead to a private file, so the path reached is checked as asked.
        if crate::forbidden(&self.path) || crate::forbidden(Path::new(&name)) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "a link leads to a private path",
            ));
        }
        let folder = self.current.unwrap_or(self.root);
        Ok(Reached {
            folder,
            folder_path: self.path,
            name,
            missing,
        })
    }
}

/// One for the `..` just met, and one for each that follows it, `.` skipped; those are taken.
fn following_steps_up(remaining: &mut VecDeque<OsString>) -> usize {
    let mut steps = 1;
    while let Some(next) = remaining.front() {
        match next.as_bytes() {
            b".." => steps += 1,
            b"." => {}
            _ => break,
        }
        remaining.pop_front();
    }
    steps
}

enum Step {
    Folder(OwnedFd),
    Missing,
    Link,
}

/// Opens `name` in `folder` as a folder, never through a link. Only when that fails is the entry
/// looked at, to tell a link from a missing entry or one that is not a folder.
fn step(folder: &OwnedFd, name: &OsStr) -> io::Result<Step> {
    let flags = FOLDER | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let error = match openat(folder, name, flags, Mode::empty()) {
        Ok(fd) => return Ok(Step::Folder(fd)),
        Err(Errno::NOENT) => return Ok(Step::Missing),
        Err(error) => error,
    };
    match statat(folder, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(entry) => match FileType::from_raw_mode(entry.st_mode) {
            FileType::Symlink => Ok(Step::Link),
            FileType::Directory => Err(error.into()),
            _ => Err(io::Error::other("an ancestor is not a directory")),
        },
        Err(Errno::NOENT) => Ok(Step::Missing),
        Err(error) => Err(error.into()),
    }
}

/// The parts of a path below its root, `.` and `..` kept. A trailing `/` asks for a folder, as
/// the kernel reads it, so it ends with `.`.
fn parts(relative: &[u8]) -> VecDeque<OsString> {
    let mut parts: VecDeque<OsString> = relative
        .split(|byte| *byte == b'/')
        .filter(|part| !part.is_empty())
        .map(|part| OsString::from_vec(part.to_vec()))
        .collect();
    if relative.ends_with(b"/") {
        parts.push_back(".".into());
    }
    parts
}

/// A folder only root can write: owned by root, with no group or other write.
fn owned_by_root(folder: &Stat) -> bool {
    folder.st_uid == 0 && only_its_owner_writes(folder)
}

fn only_its_owner_writes(folder: &Stat) -> bool {
    !Mode::from_raw_mode(folder.st_mode).intersects(Mode::WGRP | Mode::WOTH)
}

#[cfg(test)]
mod tests;
