use super::{Child, Kind, LockedRoot, Object};
use crate::lanes::RootIdentity;
use crate::lanes::fs::{directory, entry};
use rustix::fd::{AsFd, OwnedFd};
use rustix::fs::{self, AtFlags, Dir, FileType};
use rustix::io::Errno;
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

pub(super) fn object(
    controller: &LockedRoot,
    intent: &Object,
    inventory: &BTreeMap<PathBuf, Child>,
) -> io::Result<()> {
    intent.validate()?;
    let parent = intent.open_parent()?;
    if matches!(&intent.kind, Kind::Mount { .. } | Kind::MountPending { .. }) {
        crate::lanes::mirror::recover_mount(controller, intent)?;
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
    let identity = RootIdentity::durable(&root)?;
    let stat = fs::fstat(&root)?;
    if intent.bound != Some(identity) || stat.st_uid != rustix::process::geteuid().as_raw() {
        return Err(Errno::STALE.into());
    }
    let files = inspect(&root, inventory)?;
    for (path, identity) in files.into_iter().rev() {
        crate::lanes::mirror::recover_unlink(&root, &path, identity)?;
    }
    if RootIdentity::durable(entry(&parent, OsStr::new(name))?)? != identity {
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
    let pending: BTreeMap<_, _> = inventory
        .values()
        .filter_map(|child| {
            child
                .create
                .as_ref()
                .map(|claim| (claim.name.clone(), claim.identity))
        })
        .collect();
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
            if next
                .components()
                .any(|part| !matches!(part, Component::Normal(_)))
            {
                return Err(Errno::STALE.into());
            }
            let fd = entry(&at, name)?;
            let identity = RootIdentity::durable(&fd)?;
            let file_type = FileType::from_raw_mode(fs::fstat(fd)?.st_mode);
            if !inventory.get(&next).is_some_and(|expected| {
                expected.previous == Some(identity)
                    || expected
                        .create
                        .as_ref()
                        .is_some_and(|claim| claim.identity == Some(identity))
            }) && pending.get(&next) != Some(&Some(identity))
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
