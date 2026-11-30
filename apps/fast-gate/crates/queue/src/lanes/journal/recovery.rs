use super::{Child, Kind, Object};
use crate::lanes::RootIdentity;
use crate::lanes::fs::{directory, entry};
use crate::model::Registration;
use crate::store::{Liveness, Presence};
use rustix::fd::{AsFd, OwnedFd};
use rustix::fs::{self, AtFlags, Dir, FileType};
use rustix::io::Errno;
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

pub(super) fn retired(store: &crate::Store, owner: &Registration, boot: &str) -> io::Result<()> {
    let launch = store
        .launch_record(&owner.run)
        .map_err(io::Error::other)?
        .ok_or(Errno::STALE)?;
    if launch.boot_id.as_deref() != Some(boot) || launch.registered != Some(owner.seq) {
        return Err(Errno::STALE.into());
    }
    let lock_in_use = !matches!(
        store.lease_liveness(&store.lease_path(&owner.run)),
        Liveness::Dead | Liveness::Gone
    );
    if lock_in_use || launch.presence() != Presence::Absent {
        return Err(Errno::BUSY.into());
    }
    Ok(())
}

pub(super) fn object(intent: &Object, inventory: &BTreeMap<PathBuf, Child>) -> io::Result<()> {
    intent.validate()?;
    let parent = intent.open_parent()?;
    if let Kind::Mount { label } = &intent.kind {
        crate::lanes::mirror::recover_mount(intent, label)?;
    }
    remove_root(&parent, intent, inventory)?;
    fs::fsync(&parent)?;
    Ok(())
}

fn remove_root(
    parent: impl AsFd,
    intent: &Object,
    inventory: &BTreeMap<PathBuf, Child>,
) -> io::Result<()> {
    let live = optional_directory(&parent, &intent.name)?;
    let old = match &intent.temporary_name {
        Some(name) => optional_directory(&parent, name)?,
        None => None,
    };
    let (name, root) = match (live, old) {
        (Some(root), None) => (&intent.name, root),
        (None, Some(root)) => (intent.temporary_name.as_ref().ok_or(Errno::STALE)?, root),
        (None, None) => return Ok(()),
        (Some(_), Some(_)) => return Err(Errno::STALE.into()),
    };
    let identity = RootIdentity::read(&root)?;
    let stat = fs::fstat(&root)?;
    if intent.bound.is_some_and(|bound| bound != identity)
        || stat.st_uid != rustix::process::geteuid().as_raw()
    {
        return Err(Errno::STALE.into());
    }
    let files = inspect(&root, inventory)?;
    for (path, identity) in files.into_iter().rev() {
        crate::lanes::mirror::recover_unlink(&root, &path, identity)?;
    }
    if RootIdentity::read(entry(&parent, OsStr::new(name))?)? != identity {
        return Err(Errno::STALE.into());
    }
    fs::unlinkat(parent, name, AtFlags::REMOVEDIR)?;
    Ok(())
}

fn optional_directory(parent: impl AsFd, name: &str) -> io::Result<Option<OwnedFd>> {
    match directory(parent, Path::new(name)) {
        Ok(fd) => Ok(Some(fd)),
        Err(Errno::NOENT) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn inspect(
    root: &OwnedFd,
    inventory: &BTreeMap<PathBuf, Child>,
) -> io::Result<BTreeMap<PathBuf, RootIdentity>> {
    let mut files = BTreeMap::new();
    let mut dirs = vec![PathBuf::new()];
    while let Some(path) = dirs.pop() {
        let at = directory(
            root,
            if path.as_os_str().is_empty() {
                Path::new(".")
            } else {
                &path
            },
        )?;
        for child in Dir::read_from(&at)? {
            let child = child?;
            let name = child.file_name().to_bytes();
            if matches!(name, b"." | b"..") {
                continue;
            }
            let name = OsStr::from_bytes(name);
            let next = path.join(name);
            let expected = inventory.get(&next).ok_or(Errno::STALE)?;
            if next
                .components()
                .any(|part| !matches!(part, Component::Normal(_)))
            {
                return Err(Errno::STALE.into());
            }
            let fd = entry(&at, name)?;
            let identity = RootIdentity::read(&fd)?;
            let stat = fs::fstat(fd)?;
            let file_type = FileType::from_raw_mode(stat.st_mode);
            if expected.previous != Some(identity)
                && !legal_creation(expected.create.as_ref(), &stat, file_type)
            {
                return Err(Errno::STALE.into());
            }
            if file_type == FileType::Directory {
                dirs.push(next.clone());
            }
            files.insert(next, identity);
        }
    }
    Ok(files)
}

fn legal_creation(kind: Option<&Kind>, stat: &fs::Stat, actual: FileType) -> bool {
    stat.st_uid == rustix::process::geteuid().as_raw()
        && match (kind, actual) {
            (Some(Kind::Directory), FileType::Directory) => true,
            (Some(Kind::File), FileType::RegularFile)
            | (Some(Kind::Symlink), FileType::Symlink) => stat.st_nlink == 1,
            _ => false,
        }
}
