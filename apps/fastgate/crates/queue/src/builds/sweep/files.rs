use super::super::tree::{DIRECTORY, dot, ensure_owner, identity, kind, node_stat, open_at};
use rustix::fd::OwnedFd;
use rustix::fs::{self, AtFlags, Dir, FileType, Mode, OFlags, ResolveFlags, Stat};
use rustix::io::Errno;
use std::ffi::{OsStr, OsString};
use std::io::{self, Read};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

const READ: OFlags = OFlags::RDONLY
    .union(OFlags::NONBLOCK)
    .union(OFlags::CLOEXEC);
const CARGO_CACHE: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55\n# This file is a cache directory tag created by cargo.\n";

pub(super) fn target(path: &Path) -> io::Result<OwnedFd> {
    let target = root(path)?;
    let bytes = cache_tag(&target, path)?;
    if !bytes.starts_with(CARGO_CACHE)
        && !(super::checkout::retained_path(path) && bytes == super::checkout::RETAINED_TAG)
    {
        return Err(io::Error::other("no Cargo cache signature"));
    }
    Ok(target)
}

pub(super) fn cache_tag(dir: &OwnedFd, path: &Path) -> io::Result<Vec<u8>> {
    let tag = file(dir, "CACHEDIR.TAG", &path.join("CACHEDIR.TAG"))?;
    let mut bytes = Vec::new();
    let max = CARGO_CACHE.len().max(super::checkout::RETAINED_TAG.len()) + 1;
    std::fs::File::from(tag)
        .take(max as u64)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

pub(super) fn root(path: &Path) -> io::Result<OwnedFd> {
    let root = fs::openat2(
        fs::CWD,
        path,
        DIRECTORY,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )?;
    ensure_owner(&fs::fstat(&root)?, path)?;
    Ok(root)
}

pub(super) fn file(dir: &OwnedFd, name: &str, path: &Path) -> io::Result<OwnedFd> {
    let expected = stat(dir, OsStr::new(name), path)?;
    if kind(&expected) != FileType::RegularFile {
        return Err(io::Error::other("expected a regular Cargo file"));
    }
    let file = open_at(dir, Path::new(name), READ | OFlags::NOFOLLOW)?;
    let opened = fs::fstat(&file)?;
    ensure_owner(&opened, path)?;
    if identity(&opened) != identity(&expected) {
        return Err(Errno::STALE.into());
    }
    Ok(file)
}

pub(super) fn names(dir: &OwnedFd) -> io::Result<Vec<OsString>> {
    let mut names = Vec::new();
    for entry in Dir::read_from(dir)? {
        super::super::check_deadline()?;
        let entry = entry?;
        if !dot(entry.file_name()) {
            names.push(OsStr::from_bytes(entry.file_name().to_bytes()).to_owned());
        }
    }
    Ok(names)
}

pub(super) fn directories(dir: &OwnedFd) -> io::Result<Vec<OsString>> {
    let mut directories = Vec::new();
    for entry in names(dir)? {
        if kind(&fs::statat(dir, &entry, AtFlags::SYMLINK_NOFOLLOW)?) == FileType::Directory {
            directories.push(entry);
        }
    }
    Ok(directories)
}

pub(super) fn open_dir(dir: &OwnedFd, name: &OsStr) -> io::Result<OwnedFd> {
    let path = Path::new(name);
    let child = open_at(dir, path, DIRECTORY)?;
    let opened = fs::fstat(&child)?;
    ensure_owner(&opened, path)?;
    if fs::fstat(dir)?.st_dev != opened.st_dev {
        return Err(Errno::XDEV.into());
    }
    Ok(child)
}

pub(super) fn stat(dir: &OwnedFd, name: &OsStr, path: &Path) -> io::Result<Stat> {
    let stat = node_stat(dir, name)?;
    ensure_owner(&stat, path)?;
    Ok(stat)
}
