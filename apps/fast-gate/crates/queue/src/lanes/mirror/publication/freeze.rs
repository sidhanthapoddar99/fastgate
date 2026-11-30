use super::super::manifest::{Entry, MirrorManifest};
use super::super::tree::Inventory;
use crate::lanes::fs::{RootIdentity, WITHIN, entry, mtime, parent};
use rustix::fd::OwnedFd;
use rustix::fs::{self, FileType, MemfdFlags, Mode, OFlags, SealFlags};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub(super) struct FrozenFile {
    pub offset: u64,
    pub len: u64,
}

pub(super) enum Data {
    Directory,
    File(FrozenFile),
    Link(PathBuf),
}

pub(super) struct FrozenNode {
    pub path: PathBuf,
    pub data: Data,
    pub mode: u16,
    pub mtime: SystemTime,
}

pub(super) struct FrozenTree {
    pub nodes: Vec<FrozenNode>,
    pub archive: File,
}

impl FrozenTree {
    pub fn capture(
        root: &OwnedFd,
        manifest: &MirrorManifest,
        inventory: &Inventory,
        limit: u64,
    ) -> io::Result<Self> {
        let archive = fs::memfd_create(
            c"fast-gate-source",
            MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
        )?;
        let mut archive = File::from(archive);
        let root_stat = fs::fstat(root)?;
        let mut nodes = Vec::with_capacity(manifest.entries.len() + 1);
        nodes.push(FrozenNode {
            path: PathBuf::new(),
            data: Data::Directory,
            mode: manifest
                .root_mode
                .unwrap_or((root_stat.st_mode & 0o777) as u16),
            mtime: mtime(&root_stat)?,
        });
        let mut offset = 0u64;
        for (path, description) in &manifest.entries {
            let claim = *inventory.get(path).ok_or(rustix::io::Errno::STALE)?;
            let (parent, name) = parent(root, path)?;
            let descriptor = entry(&parent, name)?;
            if RootIdentity::read(&descriptor)? != claim {
                return Err(rustix::io::Errno::STALE.into());
            }
            let stat = fs::fstat(&descriptor)?;
            let data = match description {
                Entry::Directory | Entry::DirectoryMode(_) => Data::Directory,
                Entry::Symlink(path) => {
                    let actual = fs::readlinkat(&descriptor, c"", Vec::new())?;
                    if actual.as_bytes() != path.as_os_str().as_encoded_bytes() {
                        return Err(rustix::io::Errno::STALE.into());
                    }
                    Data::Link(path.clone())
                }
                Entry::File { digest, size, mode } => {
                    if u64::try_from(stat.st_size).ok() != Some(*size)
                        || stat.st_mode & 0o7777 != *mode
                    {
                        return Err(rustix::io::Errno::STALE.into());
                    }
                    let next = offset
                        .checked_add(*size)
                        .filter(|sum| *sum <= limit)
                        .ok_or(rustix::io::Errno::FBIG)?;
                    let file = copy_file(&parent, name, claim, &stat, *digest, &mut archive)?;
                    let data = Data::File(FrozenFile { offset, len: file });
                    offset = next;
                    data
                }
            };
            nodes.push(FrozenNode {
                path: path.clone(),
                data,
                mode: match description {
                    Entry::DirectoryMode(mode) => *mode,
                    _ => (stat.st_mode & 0o777) as u16,
                },
                mtime: mtime(&stat)?,
            });
        }
        fs::fcntl_add_seals(
            &archive,
            SealFlags::WRITE | SealFlags::GROW | SealFlags::SHRINK | SealFlags::SEAL,
        )?;
        Ok(Self { nodes, archive })
    }
}

fn copy_file(
    parent: &OwnedFd,
    name: &std::ffi::OsStr,
    expected: RootIdentity,
    before: &fs::Stat,
    digest: [u8; 32],
    archive: &mut File,
) -> io::Result<u64> {
    let fd = fs::openat2(
        parent,
        Path::new(name),
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
        WITHIN,
    )?;
    let stat = fs::fstat(&fd)?;
    if RootIdentity::read(&fd)? != expected
        || FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile
        || stat.st_nlink != 1
        || stat.st_size != before.st_size
        || stat.st_mode != before.st_mode
        || mtime(&stat)? != mtime(before)?
    {
        return Err(rustix::io::Errno::STALE.into());
    }
    let size = u64::try_from(stat.st_size).map_err(|_| rustix::io::Errno::STALE)?;
    let mut source = File::from(fd).take(size.saturating_add(1));
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 8192];
    loop {
        let read = source.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        if source.limit() == 0 {
            return Err(rustix::io::Errno::STALE.into());
        }
        hash.update(&buffer[..read]);
        archive.write_all(&buffer[..read])?;
    }
    if source.limit() != 1 || <[u8; 32]>::from(hash.finalize()) != digest {
        return Err(rustix::io::Errno::STALE.into());
    }
    Ok(size)
}
