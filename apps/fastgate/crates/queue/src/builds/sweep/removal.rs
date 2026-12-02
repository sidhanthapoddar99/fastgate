use super::super::{Identity, check_deadline, sum, tree};
use super::files;
use rustix::fd::OwnedFd;
use rustix::fs::{self, AtFlags, FileType, Stat};
use rustix::io::Errno;
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::Path;

/// The entries proved safe to remove, with identities pinned to this inventory. A compiler
/// starting outside Cargo can add new entries even while we hold every existing lock.
pub(super) struct Removal {
    pub(super) id: Identity,
    pub(super) bytes: u64,
    pub(super) children: Option<Vec<(OsString, Self)>>,
}

impl Removal {
    pub(super) fn plan(dir: &OwnedFd, path: &Path) -> io::Result<Self> {
        let stat = fs::fstat(dir)?;
        tree::ensure_owner(&stat, path)?;
        Self::directory(dir, path, &stat, 64)
    }

    fn directory(dir: &OwnedFd, path: &Path, directory: &Stat, depth: u8) -> io::Result<Self> {
        if depth == 0 {
            return Err(io::Error::other("the incremental directory is too deep"));
        }
        let mut bytes = blocks(directory);
        let mut children = Vec::new();
        for name in files::names(dir)? {
            let path = path.join(&name);
            let stat = files::stat(dir, &name, &path)?;
            if stat.st_dev != directory.st_dev {
                return Err(Errno::XDEV.into());
            }
            let id = tree::identity(&stat);
            let child = match tree::kind(&stat) {
                FileType::Directory => {
                    let child = open_unchanged(dir, &name, id)?;
                    Self::directory(&child, &path, &stat, depth - 1)?
                }
                FileType::RegularFile => Self {
                    id,
                    // Other hard links can retain the allocation.
                    bytes: if stat.st_nlink == 1 { blocks(&stat) } else { 0 },
                    children: None,
                },
                _ => {
                    return Err(io::Error::other(format!(
                        "unexpected entry {}",
                        path.display()
                    )));
                }
            };
            bytes = sum(bytes, child.bytes)?;
            children.push((name, child));
        }
        // Remove session directories before unlinking their lock names.
        children.sort_by_key(|(_, child)| child.children.is_none());
        Ok(Self {
            id: tree::identity(directory),
            bytes,
            children: Some(children),
        })
    }

    pub(super) fn verify(&self, parent: &OwnedFd, name: &OsStr, path: &Path) -> io::Result<()> {
        if tree::identity(&files::stat(parent, name, path)?) != self.id {
            return Err(Errno::STALE.into());
        }
        Ok(())
    }

    pub(super) fn remove(&self, parent: &OwnedFd, name: &OsStr, path: &Path) -> io::Result<()> {
        self.verify(parent, name, path)?;
        let flags = if let Some(children) = &self.children {
            let dir = open_unchanged(parent, name, self.id)?;
            for (name, child) in children {
                child.remove(&dir, name, &path.join(name))?;
            }
            self.verify(parent, name, path)?;
            AtFlags::REMOVEDIR
        } else {
            AtFlags::empty()
        };
        check_deadline()?;
        fs::unlinkat(parent, name, flags)?;
        Ok(())
    }
}

pub(super) fn open_unchanged(
    parent: &OwnedFd,
    name: &OsStr,
    expected: Identity,
) -> io::Result<OwnedFd> {
    let dir = files::open_dir(parent, name)?;
    if tree::identity(&fs::fstat(&dir)?) != expected {
        return Err(Errno::STALE.into());
    }
    Ok(dir)
}

fn blocks(stat: &Stat) -> u64 {
    u64::try_from(stat.st_blocks)
        .unwrap_or(0)
        .saturating_mul(512)
}
