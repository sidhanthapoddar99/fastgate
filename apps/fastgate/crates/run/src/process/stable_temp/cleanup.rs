//! Cleanup is limited to leftovers from a complete, retired recording.

use super::{DIRECTORY, Identity, SUBDIR, StableTemp};
use rustix::fd::OwnedFd;
use rustix::fs::{self, AtFlags, Dir, FileType, Mode, OFlags};
use rustix::io::Errno;
use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    io,
    os::unix::ffi::OsStrExt,
    path::{Component, Path},
};

const ENTRY: OFlags = OFlags::PATH.union(OFlags::NOFOLLOW).union(OFlags::CLOEXEC);
const MAX_ENTRIES: usize = 16_384;
const MAX_DEPTH: usize = 64;

/// One name relative to the root, proven to remain after the recorded target retired.
pub struct Output<'a> {
    pub path: &'a Path,
    pub kind: OutputKind<'a>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputKind<'a> {
    File,
    Directory,
    Symlink(&'a Path),
}

pub(super) fn clear(claim: &StableTemp, outputs: &[Output<'_>]) -> io::Result<()> {
    let mut expected = inventory(outputs)?;
    let owner = rustix::process::geteuid().as_raw();
    let entries = scan(&claim.lock, Path::new(""), owner, &mut expected)?;
    if !expected.is_empty() {
        return Err(disagreement());
    }
    claim.check_identity()?;
    remove_entries(&claim.lock, entries, owner)?;
    claim.check_empty()
}

fn inventory<'a>(outputs: &[Output<'a>]) -> io::Result<BTreeMap<&'a Path, OutputKind<'a>>> {
    if outputs.len() > MAX_ENTRIES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "too many scratch outputs",
        ));
    }
    let mut expected = BTreeMap::new();
    for output in outputs {
        let parts = output.path.components();
        if !(1..=MAX_DEPTH).contains(&parts.clone().count())
            || !parts
                .clone()
                .all(|part| matches!(part, Component::Normal(_)))
            || expected.insert(output.path, output.kind).is_some()
        {
            return Err(disagreement());
        }
    }
    Ok(expected)
}

struct Entry<'a> {
    name: OsString,
    identity: Identity,
    kind: OutputKind<'a>,
    children: Vec<Entry<'a>>,
}

fn scan<'a>(
    parent: &OwnedFd,
    relative: &Path,
    owner: u32,
    expected: &mut BTreeMap<&Path, OutputKind<'a>>,
) -> io::Result<Vec<Entry<'a>>> {
    let mut entries = Vec::new();
    for entry in Dir::read_from(parent)? {
        let entry = entry?;
        let bytes = entry.file_name().to_bytes();
        if matches!(bytes, b"." | b"..") {
            continue;
        }
        let name = OsStr::from_bytes(bytes);
        let path = relative.join(name);
        let kind = expected.remove(path.as_path()).ok_or_else(disagreement)?;
        let (held, identity) = inspect(parent, name, kind, owner)?;
        let children = if kind == OutputKind::Directory {
            scan(&open_directory(&held)?, &path, owner, expected)?
        } else {
            Vec::new()
        };
        entries.push(Entry {
            name: name.to_owned(),
            identity,
            kind,
            children,
        });
    }
    Ok(entries)
}

fn remove_entries(parent: &OwnedFd, entries: Vec<Entry<'_>>, owner: u32) -> io::Result<()> {
    for entry in entries {
        let (held, identity) = inspect(parent, &entry.name, entry.kind, owner)?;
        if identity != entry.identity {
            return Err(Errno::STALE.into());
        }
        let flags = if entry.kind == OutputKind::Directory {
            remove_entries(&open_directory(&held)?, entry.children, owner)?;
            let (_, named) = inspect(parent, &entry.name, entry.kind, owner)?;
            if named != identity {
                return Err(Errno::STALE.into());
            }
            AtFlags::REMOVEDIR
        } else {
            AtFlags::empty()
        };
        fs::unlinkat(parent, &entry.name, flags)?;
    }
    Ok(())
}

fn inspect(
    parent: &OwnedFd,
    name: &OsStr,
    kind: OutputKind<'_>,
    owner: u32,
) -> io::Result<(OwnedFd, Identity)> {
    // O_PATH and O_NOFOLLOW pin the symlink itself. NO_XDEV also rejects a bind mount.
    let entry = fs::openat2(parent, name, ENTRY, Mode::empty(), SUBDIR)?;
    let stat = fs::fstat(&entry)?;
    if stat.st_uid != owner {
        return Err(disagreement());
    }
    let matches = match (kind, FileType::from_raw_mode(stat.st_mode)) {
        (OutputKind::File, FileType::RegularFile) => stat.st_nlink == 1,
        (OutputKind::Directory, FileType::Directory) => true,
        (OutputKind::Symlink(target), FileType::Symlink) => {
            stat.st_nlink == 1
                && fs::readlinkat(&entry, "", Vec::new())?.to_bytes()
                    == target.as_os_str().as_bytes()
        }
        _ => false,
    };
    if !matches {
        return Err(disagreement());
    }
    Ok((entry, (stat.st_dev, stat.st_ino)))
}

fn open_directory(held: &OwnedFd) -> io::Result<OwnedFd> {
    Ok(fs::openat2(held, ".", DIRECTORY, Mode::empty(), SUBDIR)?)
}

fn disagreement() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "the scratch entries differ from the retired recording",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::stable_temp::tests::fixture;
    use std::fs;
    use std::os::unix::fs::symlink;

    #[test]
    fn cleanup_removes_only_the_proven_nested_outputs_and_keeps_the_root() {
        let home = fixture();
        let checkout = fixture();
        let claim = StableTemp::claim(home.path(), checkout.path(), "tests").unwrap();
        let root = claim.path().to_owned();
        let identity = claim.root_identity();
        let outside = checkout.path().join("input");
        fs::write(&outside, "keep").unwrap();
        fs::create_dir(root.join("dir")).unwrap();
        fs::write(root.join("dir/file"), "output").unwrap();
        symlink(&outside, root.join("link")).unwrap();
        drop(claim);

        let outputs = [
            Output {
                path: Path::new("dir"),
                kind: OutputKind::Directory,
            },
            Output {
                path: Path::new("dir/file"),
                kind: OutputKind::File,
            },
            Output {
                path: Path::new("link"),
                kind: OutputKind::Symlink(&outside),
            },
        ];
        StableTemp::clean_owned(home.path(), checkout.path(), "tests", identity, &outputs).unwrap();

        assert_eq!(fs::read_to_string(outside).unwrap(), "keep");
        assert!(fs::read_dir(&root).unwrap().next().is_none());
        assert_eq!(
            StableTemp::existing(home.path(), checkout.path(), "tests")
                .unwrap()
                .root_identity(),
            identity
        );
    }

    #[test]
    fn an_unknown_entry_prevents_cleanup_of_every_output() {
        let home = fixture();
        let checkout = fixture();
        let claim = StableTemp::claim(home.path(), checkout.path(), "tests").unwrap();
        let root = claim.path().to_owned();
        let identity = claim.root_identity();
        fs::write(root.join("a-proven"), "owned").unwrap();
        fs::write(root.join("z-unknown"), "foreign").unwrap();
        drop(claim);

        let outputs = [Output {
            path: Path::new("a-proven"),
            kind: OutputKind::File,
        }];
        assert!(
            StableTemp::clean_owned(home.path(), checkout.path(), "tests", identity, &outputs)
                .is_err()
        );
        assert_eq!(fs::read_to_string(root.join("a-proven")).unwrap(), "owned");
        assert_eq!(
            fs::read_to_string(root.join("z-unknown")).unwrap(),
            "foreign"
        );
    }

    #[test]
    fn a_file_with_an_external_hard_link_is_not_removed() {
        let home = fixture();
        let checkout = fixture();
        let claim = StableTemp::claim(home.path(), checkout.path(), "tests").unwrap();
        let root = claim.path().to_owned();
        let identity = claim.root_identity();
        let outside = checkout.path().join("shared");
        fs::write(&outside, "shared").unwrap();
        fs::hard_link(&outside, root.join("claimed")).unwrap();
        drop(claim);

        let outputs = [Output {
            path: Path::new("claimed"),
            kind: OutputKind::File,
        }];
        let result =
            StableTemp::clean_owned(home.path(), checkout.path(), "tests", identity, &outputs);
        assert!(result.is_err());
        assert_eq!(fs::read_to_string(root.join("claimed")).unwrap(), "shared");
        assert_eq!(fs::read_to_string(outside).unwrap(), "shared");
    }
}
