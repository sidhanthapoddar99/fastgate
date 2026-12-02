use super::manifest::{Entry, MirrorManifest, Snapshot};
use crate::lanes::fs::{RootIdentity, WITHIN, directory, entry, parent};
use crate::lanes::journal::Child;
use rustix::fd::OwnedFd;
use rustix::fs::{self, AtFlags, Dir, FileType, Mode, OFlags, RenameFlags, ResolveFlags};
use rustix::io::{Errno, Result};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

pub(super) type Inventory = BTreeMap<PathBuf, RootIdentity>;

pub(super) fn verify(
    root: &OwnedFd,
    manifest: &MirrorManifest,
    inventory: &Inventory,
) -> Result<()> {
    if inventory.len() != manifest.entries.len() {
        return Err(Errno::STALE);
    }
    verify_inventory(root, inventory, |path, identity| {
        let expected = manifest.entries.get(path).ok_or(Errno::STALE)?;
        check_entry(root, path, expected, identity)?;
        Ok(matches!(
            expected,
            Entry::Directory | Entry::DirectoryMode(_)
        ))
    })
}

pub(super) fn verify_owned(root: &OwnedFd, inventory: &Inventory) -> Result<()> {
    verify_inventory(root, inventory, |path, identity| {
        let (parent, name) = parent(root, path)?;
        let stat = fs::fstat(checked_entry(&parent, name, identity)?)?;
        Ok(FileType::from_raw_mode(stat.st_mode) == FileType::Directory)
    })
}

fn verify_inventory(
    root: &OwnedFd,
    inventory: &Inventory,
    is_directory: impl Fn(&Path, RootIdentity) -> Result<bool>,
) -> Result<()> {
    let mut pending = vec![PathBuf::new()];
    let mut seen = 0;
    while let Some(dir) = pending.pop() {
        let fd = if dir.as_os_str().is_empty() {
            directory(root, Path::new("."))?
        } else {
            directory(root, &dir)?
        };
        for item in Dir::read_from(&fd)? {
            let item = item?;
            let name = item.file_name().to_bytes();
            if matches!(name, b"." | b"..") {
                continue;
            }
            let path = dir.join(OsStr::from_bytes(name));
            let identity = *inventory.get(&path).ok_or(Errno::STALE)?;
            if is_directory(&path, identity)? {
                pending.push(path);
            }
            seen += 1;
        }
    }
    if seen != inventory.len() {
        return Err(Errno::STALE);
    }
    Ok(())
}

fn check_entry(
    root: &OwnedFd,
    path: &Path,
    expected: &Entry,
    identity: RootIdentity,
) -> Result<()> {
    let (parent, name) = parent(root, path)?;
    let metadata = checked_entry(&parent, name, identity)?;
    let stat = fs::fstat(&metadata)?;
    match expected {
        Entry::Directory | Entry::DirectoryMode(_) => {
            if FileType::from_raw_mode(stat.st_mode) != FileType::Directory
                || stat.st_mode & 0o7777 != 0o755
            {
                return Err(Errno::STALE);
            }
        }
        Entry::File { digest, size, mode } => {
            if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile
                || stat.st_nlink != 1
                || stat.st_mode & 0o7777 != *mode
                || stat.st_size as u64 != *size
            {
                return Err(Errno::STALE);
            }
            check_file(&parent, Path::new(name), identity, *digest, *size)?
        }
        Entry::Symlink(expected) => {
            let actual = fs::readlinkat(&metadata, c"", Vec::new())?;
            if actual.as_bytes() != expected.as_os_str().as_bytes() {
                return Err(Errno::STALE);
            }
            fs::openat2(
                root,
                path,
                OFlags::PATH | OFlags::CLOEXEC,
                Mode::empty(),
                ResolveFlags::BENEATH | ResolveFlags::NO_MAGICLINKS | ResolveFlags::NO_XDEV,
            )?;
        }
    }
    Ok(())
}

fn check_file(
    parent: &OwnedFd,
    name: &Path,
    identity: RootIdentity,
    expected: [u8; 32],
    size: u64,
) -> Result<()> {
    let readable = fs::openat2(
        parent,
        name,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
        WITHIN,
    )?;
    if RootIdentity::durable(&readable)? != identity {
        return Err(Errno::STALE);
    }
    let mut hasher = Sha256::new();
    let mut reader = File::from(readable).take(size.saturating_add(1));
    let mut buffer = [0u8; 8192];
    loop {
        let read = reader.read(&mut buffer).map_err(io_error)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    if reader.limit() != 1 || <[u8; 32]>::from(hasher.finalize()) != expected {
        return Err(Errno::STALE);
    }
    Ok(())
}

pub(super) fn reconcile(
    root: &OwnedFd,
    old: &MirrorManifest,
    snapshot: &Snapshot<'_>,
    inventory: &mut Inventory,
    mut before_finish: impl FnMut(&Path) -> Result<()>,
) -> Result<()> {
    let new = snapshot.manifest();
    remove_changed(root, old, new, inventory)?;
    for (path, entry) in &new.entries {
        if old.entries.get(path) != Some(entry) {
            create_entry(
                root,
                path,
                (path, entry),
                snapshot,
                inventory,
                &mut before_finish,
            )?;
        }
    }
    Ok(())
}

fn remove_changed(
    root: &OwnedFd,
    old: &MirrorManifest,
    new: &MirrorManifest,
    inventory: &mut Inventory,
) -> Result<()> {
    for (path, entry) in old.entries.iter().rev() {
        if new.entries.get(path) == Some(entry) {
            continue;
        }
        let identity = *inventory.get(path).ok_or(Errno::STALE)?;
        remove_entry(root, path, identity)?;
        inventory.remove(path);
    }
    Ok(())
}

pub(super) fn prepare_claimed(
    root: &OwnedFd,
    snapshot: &Snapshot<'_>,
    children: &BTreeMap<PathBuf, Child>,
    inventory: &mut Inventory,
) -> Result<()> {
    for (path, child) in children {
        let Some(claim) = &child.create else {
            continue;
        };
        let entry = snapshot.manifest().entries.get(path).ok_or(Errno::STALE)?;
        allocate_entry(root, &claim.name, entry, inventory)?;
    }
    Ok(())
}

pub(super) fn fill_claimed(
    root: &OwnedFd,
    snapshot: &Snapshot<'_>,
    children: &BTreeMap<PathBuf, Child>,
    mut before_finish: impl FnMut(&Path) -> Result<()>,
) -> Result<()> {
    for (path, child) in children {
        let Some(claim) = &child.create else {
            continue;
        };
        before_finish(path)?;
        let Some(bytes) = snapshot.files.get(path) else {
            continue;
        };
        let fd = fs::openat2(
            root,
            &claim.name,
            OFlags::WRONLY | OFlags::CLOEXEC | OFlags::NONBLOCK,
            Mode::empty(),
            WITHIN,
        )?;
        if claim.identity != Some(RootIdentity::durable(&fd)?)
            || FileType::from_raw_mode(fs::fstat(&fd)?.st_mode) != FileType::RegularFile
        {
            return Err(Errno::STALE);
        }
        File::from(fd).write_all(bytes).map_err(io_error)?;
    }
    Ok(())
}

pub(super) fn promote_claimed(
    root: &OwnedFd,
    old: &MirrorManifest,
    new: &MirrorManifest,
    children: &BTreeMap<PathBuf, Child>,
    inventory: &mut Inventory,
) -> Result<()> {
    remove_changed(root, old, new, inventory)?;
    for (path, child) in children {
        let Some(claim) = &child.create else {
            continue;
        };
        let identity = claim.identity.ok_or(Errno::STALE)?;
        let _held = checked_entry(root, claim.name.as_os_str(), identity)?;
        let (destination, name) = parent(root, path)?;
        fs::renameat_with(root, &claim.name, destination, name, RenameFlags::NOREPLACE)?;
        inventory.remove(&claim.name);
        inventory.insert(path.clone(), identity);
    }
    Ok(())
}

fn create_entry(
    root: &OwnedFd,
    path: &Path,
    (logical, expected): (&Path, &Entry),
    snapshot: &Snapshot<'_>,
    inventory: &mut Inventory,
    before_finish: &mut impl FnMut(&Path) -> Result<()>,
) -> Result<()> {
    let file = allocate_entry(root, path, expected, inventory)?;
    before_finish(logical)?;
    if let Some(mut file) = file {
        let bytes = snapshot.files.get(logical).ok_or(Errno::INVAL)?;
        file.write_all(bytes).map_err(io_error)?;
    }
    Ok(())
}

fn allocate_entry(
    root: &OwnedFd,
    path: &Path,
    expected: &Entry,
    inventory: &mut Inventory,
) -> Result<Option<File>> {
    let (fd, name) = parent(root, path)?;
    match expected {
        Entry::Directory | Entry::DirectoryMode(_) => {
            fs::mkdirat(&fd, name, Mode::RWXU)?;
            let created = directory(fd, Path::new(name))?;
            remember(inventory, path, &created)?;
            fs::fchmod(&created, Mode::from_raw_mode(0o755))?;
        }
        Entry::File { mode, .. } => {
            let file = fs::openat2(
                fd,
                name,
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC,
                Mode::empty(),
                WITHIN,
            )?;
            remember(inventory, path, &file)?;
            fs::fchmod(&file, Mode::from_raw_mode(*mode))?;
            return Ok(Some(File::from(file)));
        }
        Entry::Symlink(target) => {
            fs::symlinkat(target, &fd, name)?;
            remember(inventory, path, &entry(fd, name)?)?;
        }
    }
    Ok(None)
}

fn remember(inventory: &mut Inventory, path: &Path, fd: &OwnedFd) -> Result<()> {
    let identity = RootIdentity::durable(fd)?;
    inventory.insert(path.to_owned(), identity);
    Ok(())
}

fn checked_entry(parent: &OwnedFd, name: &OsStr, identity: RootIdentity) -> Result<OwnedFd> {
    let fd = entry(parent, name)?;
    if RootIdentity::durable(&fd)? != identity {
        return Err(Errno::STALE);
    }
    Ok(fd)
}

pub(in crate::lanes) fn remove_entry(
    root: &OwnedFd,
    path: &Path,
    identity: RootIdentity,
) -> Result<()> {
    let (fd, name) = parent(root, path)?;
    let checked = checked_entry(&fd, name, identity)?;
    let flags = if FileType::from_raw_mode(fs::fstat(&checked)?.st_mode) == FileType::Directory {
        AtFlags::REMOVEDIR
    } else {
        AtFlags::empty()
    };
    fs::unlinkat(fd, name, flags)?;
    drop(checked);
    Ok(())
}

fn io_error(error: std::io::Error) -> Errno {
    Errno::from_io_error(&error).unwrap_or(Errno::IO)
}
