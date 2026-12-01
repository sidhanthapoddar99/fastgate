use super::super::tree::{self, DIRECTORY, dot, identity, kind, node_stat, open_at};
use rustix::fd::OwnedFd;
use rustix::fs::{self, AtFlags, Dir, FileType, Mode, OFlags, ResolveFlags, Stat};
use std::ffi::{OsStr, OsString};
use std::io::{self, Read};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

const READ: OFlags = OFlags::RDONLY
    .union(OFlags::NONBLOCK)
    .union(OFlags::CLOEXEC);
const CARGO_CACHE: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55\n# This file is a cache directory tag created by cargo.\n";

pub(super) fn target(path: &Path) -> io::Result<OwnedFd> {
    let target = fs::openat2(
        fs::CWD,
        path,
        DIRECTORY,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )?;
    let tag = file(&target, "CACHEDIR.TAG")?;
    let mut bytes = [0; CARGO_CACHE.len()];
    std::fs::File::from(tag).read_exact(&mut bytes)?;
    if bytes != CARGO_CACHE {
        return Err(io::Error::other("no Cargo cache signature"));
    }
    Ok(target)
}

pub(super) fn file(dir: &OwnedFd, name: &str) -> io::Result<OwnedFd> {
    let file = open_at(dir, Path::new(name), READ | OFlags::NOFOLLOW)?;
    if kind(&fs::fstat(&file)?) != FileType::RegularFile {
        return Err(io::Error::other("expected a regular Cargo file"));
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
    Ok(open_at(dir, Path::new(name), DIRECTORY)?)
}

pub(super) fn remove(parent: &OwnedFd, name: &OsStr, dir: &OwnedFd) -> io::Result<()> {
    let expected = identity(&fs::fstat(dir)?);
    if identity(&node_stat(parent, name)?) != expected {
        return Err(io::Error::other("the incremental directory was replaced"));
    }
    tree::clear_deadlined(dir)?;
    tree::unlink(parent, name, expected, AtFlags::REMOVEDIR)
}

/// Estimate allocated blocks the removal can release. Other hard links can retain a file.
pub(super) fn reclaimable(dir: &OwnedFd, depth: u8) -> io::Result<u64> {
    if depth == 0 {
        return Err(io::Error::other("the incremental directory is too deep"));
    }
    let mut bytes = blocks(&fs::fstat(dir)?);
    for name in names(dir)? {
        let stat = node_stat(dir, &name)?;
        let amount = match kind(&stat) {
            FileType::Directory => reclaimable(&open_dir(dir, &name)?, depth - 1)?,
            FileType::RegularFile if stat.st_nlink == 1 => blocks(&stat),
            _ => 0,
        };
        bytes = super::super::sum(bytes, amount)?;
    }
    Ok(bytes)
}

fn blocks(stat: &Stat) -> u64 {
    u64::try_from(stat.st_blocks)
        .unwrap_or(0)
        .saturating_mul(512)
}
