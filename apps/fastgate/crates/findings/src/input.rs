//! Check inputs have plain directory ancestors and a regular file at the last component.

use std::fs::{Metadata, symlink_metadata};
use std::io::{self, ErrorKind};
use std::path::{Component, Path};

/// Inspects a project-relative path without following any component that is a link.
/// A missing component is the absence of the input. All other failures name the requested path.
pub fn metadata(root: &Path, relative: &Path) -> io::Result<Option<Metadata>> {
    let mut path = root.to_path_buf();
    let mut parts = relative.components().peekable();
    while let Some(part) = parts.next() {
        match part {
            Component::CurDir => continue,
            Component::Normal(name) => path.push(name),
            _ => return Err(io::Error::other("path escapes the project")),
        }
        let entry = match symlink_metadata(&path) {
            Ok(entry) => entry,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        if parts.peek().is_none() {
            return Ok(Some(entry));
        }
        if !entry.is_dir() {
            return Err(io::Error::other(
                "an ancestor is a link or is not a directory",
            ));
        }
    }
    Err(io::Error::other("expected a path within the project"))
}

/// Refuses every existing input that is a link, directory, pipe, socket, or device.
pub fn regular(root: &Path, relative: &Path) -> io::Result<bool> {
    match metadata(root, relative)? {
        Some(entry) if entry.is_file() => Ok(true),
        Some(_) => Err(io::Error::other(
            "expected a regular file without symbolic links",
        )),
        None => Ok(false),
    }
}

/// Linux file identity and change times. A restored timestamp leaves ctime evidence.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Identity {
    device: u64,
    inode: u64,
    size: u64,
    modified: (i64, i64),
    changed: (i64, i64),
    mode: u32,
}

impl From<&Metadata> for Identity {
    fn from(meta: &Metadata) -> Self {
        use std::os::unix::fs::MetadataExt;
        Self {
            device: meta.dev(),
            inode: meta.ino(),
            size: meta.size(),
            modified: (meta.mtime(), meta.mtime_nsec()),
            changed: (meta.ctime(), meta.ctime_nsec()),
            mode: meta.mode(),
        }
    }
}

pub fn identity(root: &Path, relative: &Path) -> io::Result<Option<Identity>> {
    match metadata(root, relative)? {
        Some(entry) if entry.is_file() => Ok(Some(Identity::from(&entry))),
        Some(_) => Err(io::Error::other(
            "expected a regular file without symbolic links",
        )),
        None => Ok(None),
    }
}

/// Directory identity stays stable when an unrelated sibling is created or removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectoryIdentity(u64, u64);

/// Record the identities of the directories that lead to selected files.
pub fn directories<'a>(
    root: &Path,
    paths: impl IntoIterator<Item = &'a String>,
) -> io::Result<std::collections::BTreeMap<String, Option<DirectoryIdentity>>> {
    let mut dirs = std::collections::BTreeSet::new();
    for path in paths {
        let full = root.join(path);
        for dir in full
            .ancestors()
            .skip(1)
            .take_while(|dir| dir.starts_with(root))
        {
            if !dirs.insert(dir.to_path_buf()) {
                break;
            }
        }
    }
    dirs.into_iter()
        .map(|dir| {
            let stamp = match symlink_metadata(&dir) {
                Ok(meta) if meta.is_dir() => {
                    use std::os::unix::fs::MetadataExt;
                    Some(DirectoryIdentity(meta.dev(), meta.ino()))
                }
                Ok(_) => {
                    return Err(io::Error::other(
                        "a project input directory is not a plain directory",
                    ));
                }
                Err(e) if e.kind() == ErrorKind::NotFound => None,
                Err(e) => return Err(e),
            };
            let path = dir.strip_prefix(root).unwrap_or(&dir).display().to_string();
            Ok((
                if path.is_empty() {
                    ".".to_owned()
                } else {
                    path
                },
                stamp,
            ))
        })
        .collect()
}
